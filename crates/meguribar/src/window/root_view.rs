//! `BarRootView`: the single input entry point of a bar panel
//! (`docs/design/bar.md` §5.4, `docs/research/bar-appkit-probe.md` §1, §6).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSEvent, NSEventModifierFlags, NSEventPhase, NSResponder, NSTrackingArea,
    NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{NSObject, NSPoint, NSRect};

use super::input::{HoverDelta, HoverTracker, ScrollAccumulator, ScrollInput, ScrollPhase};
use crate::layout::HitMap;
use crate::model::{ClickButton, InputEvent, Modifiers};

pub type InputCallback = Rc<dyn Fn(InputEvent)>;
/// `(monitor_uuid, hovered (widget_id, node_key))`, fired as soon as the
/// hovered node changes so main re-applies `base_style ⊕ hover_style` without
/// waiting for Lua.
pub type HoverVisualCallback = Rc<dyn Fn(&str, Option<(u64, String)>)>;

struct RootState {
    monitor_uuid: String,
    hit_map: HitMap,
    hover: HoverTracker,
    scroll: ScrollAccumulator,
}

pub struct RootIvars {
    state: RefCell<RootState>,
    content_offset_y: Cell<f64>,
    on_input: RefCell<InputCallback>,
    on_hover_visual_change: RefCell<HoverVisualCallback>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MeguriBarRootView"]
    #[ivars = RootIvars]
    pub struct BarRootView;

    impl BarRootView {
        /// Top-left origin, matching Taffy and `HitMap`.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// Every click on a never-key panel is a first mouse.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        /// Claims every point in bounds, so the backdrop and content subviews
        /// never become the hit view (probe §1: otherwise `ContentHostView` is).
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            // SAFETY: reading the superview of a live view on the main thread.
            let superview = unsafe { self.superview() };
            let local = self.convertPoint_fromView(point, superview.as_deref());
            let b = self.bounds();
            let inside = local.x >= b.origin.x
                && local.x < b.origin.x + b.size.width
                && local.y >= b.origin.y
                && local.y < b.origin.y + b.size.height;
            if inside {
                // +0 return, like AppKit's own `hitTest:`.
                (self as *const Self).cast_mut().cast::<NSView>()
            } else {
                std::ptr::null_mut()
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.handle_click(event, ClickButton::Left);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.handle_click(event, ClickButton::Right);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            if event.buttonNumber() == 2 {
                self.handle_click(event, ClickButton::Middle);
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.handle_move(event);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.handle_move(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            let delta = self.ivars().state.borrow_mut().hover.on_pointer_exit();
            self.dispatch(delta, true);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let (x, y) = self.local_point(event);
            let input = scroll_input(event);
            let ev = {
                let mut s = self.ivars().state.borrow_mut();
                let s = &mut *s;
                s.scroll.feed(s.hit_map.hit_scroll(x, y), &input)
            };
            if let Some(ev) = ev {
                self.emit(ev);
            }
        }
    }
);

impl BarRootView {
    pub fn new(
        mtm: MainThreadMarker,
        monitor_uuid: &str,
        frame: NSRect,
        scroll_threshold: f64,
        scroll_momentum: bool,
    ) -> Retained<Self> {
        let noop_input: InputCallback = Rc::new(|_| {});
        let noop_visual: HoverVisualCallback = Rc::new(|_, _| {});
        let this = Self::alloc(mtm).set_ivars(RootIvars {
            state: RefCell::new(RootState {
                monitor_uuid: monitor_uuid.to_owned(),
                hit_map: HitMap::default(),
                hover: HoverTracker::new(monitor_uuid),
                scroll: ScrollAccumulator::new(monitor_uuid, scroll_threshold, scroll_momentum),
            }),
            content_offset_y: Cell::new(0.0),
            on_input: RefCell::new(noop_input),
            on_hover_visual_change: RefCell::new(noop_visual),
        });
        // SAFETY: NSView's designated initializer.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        // `InVisibleRect` keeps the area matched to the view, so no
        // `updateTrackingAreas` churn; `ActiveAlways` works on a non-key panel.
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let owner: &AnyObject = &this;
        // SAFETY: the owner is this view, which owns (and outlives) the area.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(owner),
                None,
            )
        };
        this.addTrackingArea(&area);
        this
    }

    pub fn set_on_input(&self, f: InputCallback) {
        *self.ivars().on_input.borrow_mut() = f;
    }

    pub fn set_on_hover_visual_change(&self, f: HoverVisualCallback) {
        *self.ivars().on_hover_visual_change.borrow_mut() = f;
    }

    pub fn monitor_uuid(&self) -> String {
        self.ivars().state.borrow().monitor_uuid.clone()
    }

    /// Installs a new layout and re-hit-tests the last pointer position.
    ///
    /// `on_hover` events go to `on_input`; the visual callback is *not*
    /// fired, since the caller is applying this layout and gets the answer
    /// as the return value (true when the hovered node changed).
    pub fn set_hit_map(&self, hit_map: HitMap) -> bool {
        let delta = {
            let mut s = self.ivars().state.borrow_mut();
            s.hit_map = hit_map;
            let s = &mut *s;
            s.hover.retest(&s.hit_map)
        };
        let changed = delta.visual_changed;
        self.dispatch(delta, false);
        changed
    }

    pub fn hovered_node(&self) -> Option<(u64, String)> {
        self.ivars().state.borrow().hover.hovered_node()
    }

    /// Vertical offset of the rendered bar content inside this view (non-zero
    /// when a top Fitts band grows the panel upward).
    pub fn set_content_offset_y(&self, y: f64) {
        self.ivars().content_offset_y.set(y);
    }

    /// Takes the pointer position from the window (after a frame change the
    /// last event's local point is stale) for the next re-test. A pointer
    /// outside the bounds counts as gone.
    pub fn refresh_pointer(&self) {
        let offset_y = self.ivars().content_offset_y.get();
        let point = self.window().map(|w| {
            let p = self.convertPoint_fromView(w.mouseLocationOutsideOfEventStream(), None);
            (p.x, p.y)
        });
        let b = self.bounds();
        let inside = point
            .filter(|&(x, y)| {
                x >= b.origin.x
                    && x < b.origin.x + b.size.width
                    && y >= b.origin.y
                    && y < b.origin.y + b.size.height
            })
            .map(|(x, y)| (x, y - offset_y));
        self.ivars().state.borrow_mut().hover.set_pointer(inside);
    }

    /// Drops the hover as if the pointer left (the panel stopped taking
    /// mouse events, so no `mouseExited:` will come).
    pub fn clear_hover(&self) {
        let delta = self.ivars().state.borrow_mut().hover.on_pointer_exit();
        self.dispatch(delta, true);
    }

    pub fn set_scroll_config(&self, threshold: f64, momentum: bool) {
        self.ivars()
            .state
            .borrow_mut()
            .scroll
            .set_config(threshold, momentum);
    }

    fn local_point(&self, event: &NSEvent) -> (f64, f64) {
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        (p.x, p.y - self.ivars().content_offset_y.get())
    }

    fn handle_click(&self, event: &NSEvent, button: ClickButton) {
        let (x, y) = self.local_point(event);
        let ev = {
            let s = self.ivars().state.borrow();
            s.hit_map
                .hit_click(x, y, button)
                .map(|e| InputEvent::Click {
                    monitor_uuid: s.monitor_uuid.clone(),
                    widget_id: e.widget_id,
                    generation: e.generation,
                    node_key: e.node_key.clone(),
                    button,
                    modifiers: modifiers(event.modifierFlags()),
                })
        };
        if let Some(ev) = ev {
            self.emit(ev);
        }
    }

    fn handle_move(&self, event: &NSEvent) {
        let (x, y) = self.local_point(event);
        let delta = {
            let mut s = self.ivars().state.borrow_mut();
            let s = &mut *s;
            s.hover.on_pointer_move(x, y, &s.hit_map)
        };
        self.dispatch(delta, true);
    }

    /// Runs callbacks with no `RefCell` borrow held, so they may call back in.
    fn dispatch(&self, delta: HoverDelta, notify_visual: bool) {
        for ev in delta.events {
            self.emit(ev);
        }
        if notify_visual && delta.visual_changed {
            let (uuid, hovered) = {
                let s = self.ivars().state.borrow();
                (s.monitor_uuid.clone(), s.hover.hovered_node())
            };
            let f = self.ivars().on_hover_visual_change.borrow().clone();
            f(&uuid, hovered);
        }
    }

    fn emit(&self, ev: InputEvent) {
        let f = self.ivars().on_input.borrow().clone();
        f(ev);
    }
}

pub(crate) fn modifiers(flags: NSEventModifierFlags) -> Modifiers {
    Modifiers {
        shift: flags.contains(NSEventModifierFlags::Shift),
        control: flags.contains(NSEventModifierFlags::Control),
        option: flags.contains(NSEventModifierFlags::Option),
        command: flags.contains(NSEventModifierFlags::Command),
    }
}

pub(crate) fn scroll_phase(phase: NSEventPhase) -> ScrollPhase {
    if phase.intersects(NSEventPhase::Began | NSEventPhase::MayBegin) {
        ScrollPhase::Began
    } else if phase.intersects(NSEventPhase::Ended | NSEventPhase::Cancelled) {
        ScrollPhase::Ended
    } else if phase.intersects(NSEventPhase::Changed | NSEventPhase::Stationary) {
        ScrollPhase::Changed
    } else {
        ScrollPhase::None
    }
}

fn scroll_input(event: &NSEvent) -> ScrollInput {
    ScrollInput {
        delta_x: event.scrollingDeltaX(),
        delta_y: event.scrollingDeltaY(),
        precise: event.hasPreciseScrollingDeltas(),
        phase: scroll_phase(event.phase()),
        momentum: !event.momentumPhase().is_empty(),
        inverted: event.isDirectionInvertedFromDevice(),
        modifiers: modifiers(event.modifierFlags()),
    }
}
