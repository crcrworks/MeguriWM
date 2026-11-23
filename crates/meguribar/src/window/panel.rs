//! `MeguriBarPanel`: the non-activating, never-key bar window
//! (`docs/design/bar.md` §3.1, `docs/research/bar-appkit-probe.md` §1–§3).

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSBackingStoreType, NSColor, NSPanel,
    NSResponder, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSRect};

use crate::model::{BarAnchor, BarConfig, BarLevel, BarPosition, Rect};

/// Fade starts when the pointer is this close to the screen's top edge.
pub const FADE_ENTER_PT: f64 = 2.0;
/// The macOS 26 menu-bar band (`frame.maxY − visibleFrame.maxY`, probe §5);
/// the bar returns once the pointer leaves it (or the panel, if taller).
pub const MENUBAR_BAND_PT: f64 = 30.0;
const FADE_DURATION_S: f64 = 0.15;

/// `CanJoinAllSpaces | Stationary | IgnoresCycle`, plus `FullScreenAuxiliary`
/// only when the bar should stay on full-screen Spaces.
///
/// Never includes `MoveToActiveSpace`: combined with `CanJoinAllSpaces` it
/// throws `NSInternalInconsistencyException`, which aborts through objc2.
pub fn collection_behavior_for(hide_in_fullscreen: bool) -> NSWindowCollectionBehavior {
    let mut b = NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::IgnoresCycle;
    if !hide_in_fullscreen {
        b |= NSWindowCollectionBehavior::FullScreenAuxiliary;
    }
    b
}

/// Whether `fade_on_menubar_hover` can apply: only a top bar on the screen
/// edge below the menu bar is ever covered by the descending menu bar.
pub fn fade_applies(config: &BarConfig) -> bool {
    config.fade_on_menubar_hover
        && config.anchor == BarAnchor::Screen
        && config.level == BarLevel::BelowMenubar
        && config.position == BarPosition::Top
}

/// Hysteresis for the menu-bar fade, in global top-left points.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MenubarFade {
    faded: bool,
}

impl MenubarFade {
    pub fn is_faded(self) -> bool {
        self.faded
    }

    /// `pointer` is the global pointer, `screen` the bar's monitor bounds and
    /// `panel` the bar's frame. Returns the new state when it changes.
    pub fn update(
        &mut self,
        enabled: bool,
        pointer: Option<(f64, f64)>,
        screen: Rect,
        panel: Rect,
    ) -> Option<bool> {
        let next = match pointer {
            Some((x, y)) if enabled && screen.contains(x, y) => {
                let from_top = y - screen.y;
                if self.faded {
                    from_top <= MENUBAR_BAND_PT.max(panel.bottom() - screen.y)
                } else {
                    from_top <= FADE_ENTER_PT
                }
            }
            _ => false,
        };
        (next != self.faded).then(|| {
            self.faded = next;
            next
        })
    }
}

pub struct PanelIvars {
    occluded: Cell<bool>,
    self_hidden: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MeguriBarPanel"]
    #[ivars = PanelIvars]
    pub struct MeguriBarPanel;

    impl MeguriBarPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            false
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

impl MeguriBarPanel {
    /// Creates the panel hidden; call [`Self::show`] to put it on screen.
    ///
    /// `NonactivatingPanel` must be in the init style mask: added later with
    /// `setStyleMask:` it reads back the same but clicks activate the app.
    pub fn new(mtm: MainThreadMarker, ns_frame: NSRect, config: &BarConfig) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PanelIvars {
            occluded: Cell::new(false),
            self_hidden: Cell::new(true),
        });
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        // SAFETY: the designated initializer of NSPanel with valid arguments.
        let this: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: ns_frame,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ]
        };
        // SAFETY: we own the panel through `Retained`; AppKit must not release it on close.
        unsafe { this.setReleasedWhenClosed(false) };
        // Without this, clicks on transparent pixels and on glass fall through (probe §2).
        this.setIgnoresMouseEvents(false);
        this.setHidesOnDeactivate(false);
        this.setHasShadow(false);
        this.setOpaque(false);
        this.setBackgroundColor(Some(&NSColor::clearColor()));
        this.apply_config(config);
        this
    }

    pub fn apply_config(&self, config: &BarConfig) {
        self.setLevel(config.level.window_level());
        self.setCollectionBehavior(collection_behavior_for(config.hide_in_fullscreen));
    }

    /// Marks the panel drawable before it is on screen, so the caller can
    /// paint the current layout first and [`Self::order_front`] never shows
    /// stale layers. Occlusion is cleared optimistically: the flag is from
    /// before the panel was hidden, and AppKit posts a fresh one once the
    /// panel is ordered in.
    pub fn prepare_show(&self) {
        self.ivars().self_hidden.set(false);
        self.ivars().occluded.set(false);
    }

    /// Never `makeKeyAndOrderFront:` or `activate`: the bar must not steal focus.
    pub fn order_front(&self) {
        self.orderFrontRegardless();
    }

    pub fn show(&self) {
        self.prepare_show();
        self.order_front();
    }

    pub fn hide(&self) {
        self.ivars().self_hidden.set(true);
        self.orderOut(None);
    }

    pub fn set_occluded(&self, occluded: bool) {
        self.ivars().occluded.set(occluded);
    }

    pub fn is_occluded(&self) -> bool {
        self.ivars().occluded.get()
    }

    pub fn is_self_hidden(&self) -> bool {
        self.ivars().self_hidden.get()
    }

    /// Occlusion alone is not enough: `alphaValue = 0` posts nothing (probe §3).
    pub fn is_visible_for_drawing(&self) -> bool {
        !self.is_occluded() && !self.is_self_hidden()
    }

    /// Fades out (and lets clicks through to the menu bar) or back in.
    pub fn set_menubar_faded(&self, faded: bool) {
        self.setIgnoresMouseEvents(faded);
        let alpha = if faded { 0.0 } else { 1.0 };
        NSAnimationContext::beginGrouping();
        NSAnimationContext::currentContext().setDuration(FADE_DURATION_S);
        self.animator().setAlphaValue(alpha);
        NSAnimationContext::endGrouping();
    }
}
