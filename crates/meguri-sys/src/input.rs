//! Tap callbacks run on the run loop of the thread that installed them. The key and
//! drag taps decide at once whether to swallow the event, so they must not block (no
//! AX, no IPC, no WindowServer calls: WindowServer waits for the tap). Taps live for
//! the rest of the process and fail without Accessibility (or Input Monitoring) access.

use objc2_core_foundation::{
    CFMachPort, CFRetained, CFRunLoop, CGPoint, CGRect, kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventTapProxy, CGEventType, CGMomentumScrollPhase, CGScrollPhase,
};
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Caps Lock, Fn and the numeric-pad flag are not part of a binding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers(pub u8);

impl Modifiers {
    pub const SHIFT: Self = Self(1);
    pub const CONTROL: Self = Self(2);
    pub const OPTION: Self = Self(4);
    pub const COMMAND: Self = Self(8);

    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Every modifier of `other` is held (and maybe more).
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn from_flags(flags: u64) -> Self {
        let mut m = Self::default();
        for (mask, bit) in [
            (CGEventFlags::MaskShift, Self::SHIFT),
            (CGEventFlags::MaskControl, Self::CONTROL),
            (CGEventFlags::MaskAlternate, Self::OPTION),
            (CGEventFlags::MaskCommand, Self::COMMAND),
        ] {
            if flags & mask.0 != 0 {
                m = m.with(bit);
            }
        }
        m
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPress {
    /// Virtual key code: a physical key, whatever the keyboard layout.
    pub keycode: u16,
    pub modifiers: Modifiers,
    pub repeat: bool,
    pub up: bool,
}

impl KeyPress {
    pub fn from_event(event: &CGEvent) -> Self {
        let field = |f| CGEvent::integer_value_field(Some(event), f);
        Self {
            keycode: field(CGEventField::KeyboardEventKeycode) as u16,
            modifiers: Modifiers::from_flags(CGEvent::flags(Some(event)).0),
            repeat: field(CGEventField::KeyboardEventAutorepeat) != 0,
            up: CGEvent::r#type(Some(event)) == CGEventType::KeyUp,
        }
    }
}

/// `true` swallows the key going down or up, so the focused app never sees it.
pub type KeyHandler = Box<dyn FnMut(KeyPress) -> bool + Send>;

struct State {
    handler: KeyHandler,
    port: Option<CFRetained<CFMachPort>>,
}

pub fn install_key_tap(handler: KeyHandler) -> Result<(), String> {
    let state = Box::into_raw(Box::new(State {
        handler,
        port: None,
    }));
    let mask = 1u64 << CGEventType::KeyDown.0 | 1u64 << CGEventType::KeyUp.0;
    // SAFETY: `state` is leaked, so it outlives the tap; the callback is below.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(on_event),
            state.cast(),
        )
    };
    let Some(port) = port else {
        // SAFETY: the tap was not created, so nothing else holds `state`.
        drop(unsafe { Box::from_raw(state) });
        return Err("CGEventTapCreate failed (Accessibility access missing?)".into());
    };
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
        .ok_or("CFMachPortCreateRunLoopSource failed")?;
    let run_loop = CFRunLoop::current().ok_or("no run loop")?;
    // SAFETY: live run loop and source; the mode is a CF constant.
    unsafe { run_loop.add_source(Some(&source), kCFRunLoopCommonModes) };
    CGEvent::tap_enable(&port, true);
    // SAFETY: callbacks only run on this thread's run loop, which is not running yet.
    unsafe { (*state).port = Some(port) };
    Ok(())
}

unsafe extern "C-unwind" fn on_event(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the leaked `State`; callbacks of one run loop never overlap.
    let state = unsafe { &mut *info.cast::<State>() };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        // The system disables a tap whose callback was too slow; turn it back on.
        if let Some(port) = &state.port {
            CGEvent::tap_enable(port, true);
        }
        return event.as_ptr();
    }
    if kind != CGEventType::KeyDown && kind != CGEventType::KeyUp {
        return event.as_ptr();
    }
    // SAFETY: the tap passes a live event for the duration of the call.
    let press = KeyPress::from_event(unsafe { event.as_ref() });
    // A panic must not unwind into the event system; let the key through.
    let swallow = catch_unwind(AssertUnwindSafe(|| (state.handler)(press))).unwrap_or(false);
    if swallow {
        std::ptr::null_mut()
    } else {
        event.as_ptr()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}

impl Button {
    fn index(self) -> usize {
        self as usize
    }

    fn of(kind: CGEventType) -> Option<(Button, Phase)> {
        Some(match kind {
            CGEventType::LeftMouseDown => (Button::Left, Phase::Down),
            CGEventType::LeftMouseDragged => (Button::Left, Phase::Dragged),
            CGEventType::LeftMouseUp => (Button::Left, Phase::Up),
            CGEventType::RightMouseDown => (Button::Right, Phase::Down),
            CGEventType::RightMouseDragged => (Button::Right, Phase::Dragged),
            CGEventType::RightMouseUp => (Button::Right, Phase::Up),
            _ => return None,
        })
    }

    fn is_down(self) -> bool {
        use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGMouseButton};
        let button = match self {
            Button::Left => CGMouseButton::Left,
            Button::Right => CGMouseButton::Right,
        };
        CGEventSource::button_state(CGEventSourceStateID::CombinedSessionState, button)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Down,
    Dragged,
    Up,
}

/// One goes on at a time. Points are global top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MouseDrag {
    Press(Button, Modifiers, CGPoint),
    Move(CGPoint),
    /// Its button came up, or the other button pressed during it did (as in Hyprland).
    /// `clicked`: it never went [`DRAG_SLOP`] from the press, so press and release went
    /// on to the app (a click, as for a context menu). A release lost while the tap was
    /// off is reported at the last point, unclicked, once the button is seen up or
    /// pressed again.
    Release {
        at: CGPoint,
        clicked: bool,
    },
}

pub type DragHandler = Box<dyn FnMut(MouseDrag) + Send>;

/// Whether a press with these modifiers starts a drag of the tap's.
pub type DragFilter = Box<dyn Fn(Button, Modifiers) -> bool + Send>;

/// How far (points) the pointer must go from a press before it drags: a click that
/// shakes a little is still a click.
pub const DRAG_SLOP: f64 = 3.0;

struct DragState {
    handler: DragHandler,
    takes: DragFilter,
    port: Option<CFRetained<CFMachPort>>,
    drag: Option<Button>,
    /// Per button: a press of ours is down, and its release is ours too.
    down: [bool; 2],
    /// The left entry of `down`, for other threads ([`install_drag_tap`]).
    left: Arc<AtomicBool>,
    /// Where the drag was pressed, and the last point reported since.
    pressed_at: CGPoint,
    last: CGPoint,
    /// The drag's press, held back until the button comes up.
    press: Option<CFRetained<CGEvent>>,
    moved: bool,
}

/// A press `takes` accepts, and its drag until the button comes up, are swallowed and
/// handed to `handler`, whatever window is under the pointer (the tap cannot ask
/// WindowServer). One released within [`DRAG_SLOP`] goes on to the app then, press
/// and release together (as yabai), so a click still works.
///
/// `left` is set, before `handler` sees the press, from a left press until that button
/// comes up, whenever the drag ends: no app sees the button held meanwhile.
pub fn install_drag_tap(
    takes: DragFilter,
    left: Arc<AtomicBool>,
    handler: DragHandler,
) -> Result<(), String> {
    let state = Box::into_raw(Box::new(DragState {
        handler,
        takes,
        port: None,
        drag: None,
        down: [false; 2],
        left,
        pressed_at: CGPoint::ZERO,
        last: CGPoint::ZERO,
        press: None,
        moved: false,
    }));
    let mask = [
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseDragged,
        CGEventType::LeftMouseUp,
        CGEventType::RightMouseDown,
        CGEventType::RightMouseDragged,
        CGEventType::RightMouseUp,
    ]
    .iter()
    .fold(0u64, |m, t| m | 1 << t.0);
    // SAFETY: `state` is leaked, so it outlives the tap; the callback is below.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(on_mouse),
            state.cast(),
        )
    };
    let Some(port) = port else {
        // SAFETY: the tap was not created, so nothing else holds `state`.
        drop(unsafe { Box::from_raw(state) });
        return Err("CGEventTapCreate failed (Accessibility access missing?)".into());
    };
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
        .ok_or("CFMachPortCreateRunLoopSource failed")?;
    let run_loop = CFRunLoop::current().ok_or("no run loop")?;
    // SAFETY: live run loop and source; the mode is a CF constant.
    unsafe { run_loop.add_source(Some(&source), kCFRunLoopCommonModes) };
    CGEvent::tap_enable(&port, true);
    // SAFETY: callbacks only run on this thread's run loop, which is not running yet.
    unsafe { (*state).port = Some(port) };
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Pass,
    Swallow,
    /// Swallow the press of a drag, and hold it back until the button comes up.
    Hold,
    /// Swallow it, and hand on the held-back press and then this event.
    GiveBack,
}

impl DragState {
    fn set_down(&mut self, button: Button, down: bool) {
        self.down[button.index()] = down;
        if button == Button::Left {
            self.left.store(down, Ordering::Release);
        }
    }

    fn decide(&mut self, kind: CGEventType, at: CGPoint, flags: u64) -> Verdict {
        let Some((button, phase)) = Button::of(kind) else {
            return Verdict::Pass;
        };
        let ours = self.down[button.index()];
        match phase {
            Phase::Down => {
                // Another press of a button of ours: its release went missing.
                if ours {
                    self.set_down(button, false);
                    if self.drag == Some(button) {
                        self.lost();
                    }
                }
                let modifiers = Modifiers::from_flags(flags);
                if !(self.takes)(button, modifiers) {
                    return Verdict::Pass;
                }
                self.set_down(button, true);
                // Pressed during a drag: swallowed, and it starts nothing.
                if self.drag.is_none() {
                    self.drag = Some(button);
                    self.moved = false;
                    self.pressed_at = at;
                    self.last = at;
                    (self.handler)(MouseDrag::Press(button, modifiers, at));
                    return Verdict::Hold;
                }
                Verdict::Swallow
            }
            Phase::Dragged if ours => {
                if self.drag.is_none() {
                    return Verdict::Swallow;
                }
                let (dx, dy) = (at.x - self.pressed_at.x, at.y - self.pressed_at.y);
                if !self.moved && dx.hypot(dy) < DRAG_SLOP {
                    return Verdict::Swallow;
                }
                self.moved = true;
                self.last = at;
                (self.handler)(MouseDrag::Move(at));
                Verdict::Swallow
            }
            Phase::Up if ours => {
                self.set_down(button, false);
                let Some(drag) = self.drag.take() else {
                    return Verdict::Swallow;
                };
                let clicked = drag == button && !self.moved;
                (self.handler)(MouseDrag::Release { at, clicked });
                if clicked {
                    Verdict::GiveBack
                } else {
                    self.press = None;
                    Verdict::Swallow
                }
            }
            _ => Verdict::Pass,
        }
    }

    fn lost(&mut self) {
        self.drag = None;
        self.press = None;
        (self.handler)(MouseDrag::Release {
            at: self.last,
            clicked: false,
        });
    }

    fn recheck(&mut self) {
        for button in [Button::Left, Button::Right] {
            if self.down[button.index()] && !button.is_down() {
                self.set_down(button, false);
                if self.drag == Some(button) {
                    self.lost();
                }
            }
        }
    }
}

unsafe extern "C-unwind" fn on_mouse(
    proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the leaked `DragState`; callbacks of one run loop never
    // overlap.
    let state = unsafe { &mut *info.cast::<DragState>() };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(port) = &state.port {
            CGEvent::tap_enable(port, true);
        }
        // A release may have gone by while the tap was off. Read once it is on
        // again: a release after that comes to the tap.
        let _ = catch_unwind(AssertUnwindSafe(|| state.recheck()));
        return event.as_ptr();
    }
    // SAFETY: the tap passes a live event for the duration of the call.
    let e = unsafe { event.as_ref() };
    let at = CGEvent::location(Some(e));
    let flags = CGEvent::flags(Some(e)).0;
    // A panic must not unwind into the event system; let the event through.
    let verdict =
        catch_unwind(AssertUnwindSafe(|| state.decide(kind, at, flags))).unwrap_or(Verdict::Pass);
    match verdict {
        Verdict::Pass => event.as_ptr(),
        Verdict::Swallow => std::ptr::null_mut(),
        Verdict::Hold => {
            state.press = CGEvent::new_copy(Some(e));
            std::ptr::null_mut()
        }
        Verdict::GiveBack => {
            // SAFETY: `proxy` is this callback's; both events are live. Posted from
            // the tap, they go on past it, in order.
            unsafe {
                if let Some(press) = state.press.take() {
                    CGEvent::tap_post_event(proxy, Some(&press));
                }
                CGEvent::tap_post_event(proxy, Some(e));
            }
            std::ptr::null_mut()
        }
    }
}

/// Hands on a move of the pointer with no button held: where it went (global
/// top-left points), and the window WindowServer found under it (0 for none). It
/// runs in the tap's callback.
pub type MoveHandler = Box<dyn FnMut(CGPoint, u32) + Send>;

struct MoveState {
    handler: MoveHandler,
    port: Option<CFRetained<CFMachPort>>,
}

/// The tap sits where WindowServer has annotated the events with the window under
/// the pointer, so finding that window costs no call; and being listen-only, no event
/// waits for it.
pub fn install_move_tap(handler: MoveHandler) -> Result<(), String> {
    let state = Box::into_raw(Box::new(MoveState {
        handler,
        port: None,
    }));
    // SAFETY: `state` is leaked, so it outlives the tap; the callback is below.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::AnnotatedSessionEventTap,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            1u64 << CGEventType::MouseMoved.0,
            Some(on_move),
            state.cast(),
        )
    };
    let Some(port) = port else {
        // SAFETY: the tap was not created, so nothing else holds `state`.
        drop(unsafe { Box::from_raw(state) });
        return Err("CGEventTapCreate failed (Accessibility access missing?)".into());
    };
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
        .ok_or("CFMachPortCreateRunLoopSource failed")?;
    let run_loop = CFRunLoop::current().ok_or("no run loop")?;
    // SAFETY: live run loop and source; the mode is a CF constant.
    unsafe { run_loop.add_source(Some(&source), kCFRunLoopCommonModes) };
    CGEvent::tap_enable(&port, true);
    // SAFETY: callbacks only run on this thread's run loop, which is not running yet.
    unsafe { (*state).port = Some(port) };
    Ok(())
}

unsafe extern "C-unwind" fn on_move(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the leaked `MoveState`; callbacks of one run loop never
    // overlap.
    let state = unsafe { &mut *info.cast::<MoveState>() };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(port) = &state.port {
            CGEvent::tap_enable(port, true);
        }
        return event.as_ptr();
    }
    if kind != CGEventType::MouseMoved {
        return event.as_ptr();
    }
    // SAFETY: the tap passes a live event for the duration of the call.
    let e = unsafe { event.as_ref() };
    let at = CGEvent::location(Some(e));
    let under =
        CGEvent::integer_value_field(Some(e), CGEventField::MouseEventWindowUnderMousePointer);
    let under = u32::try_from(under).unwrap_or(0);
    // A panic must not unwind into the event system.
    let _ = catch_unwind(AssertUnwindSafe(|| (state.handler)(at, under)));
    event.as_ptr()
}

/// A left press and its release, for telling a click from a drag. Points are global
/// top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Click {
    Down(CGPoint),
    /// `dragged`: the pointer went more than [`DRAG_SLOP`] from the press at some
    /// point before the release.
    Up {
        at: CGPoint,
        dragged: bool,
    },
}

pub type ClickHandler = Box<dyn FnMut(Click) + Send>;

/// Whether a press with these modifiers is left out (no `Down`, no `Up`), as one the
/// drag tap takes.
pub type ClickFilter = Box<dyn Fn(Modifiers) -> bool + Send>;

/// The left button as a click watcher sees it; kept apart from the tap so tests can
/// drive it.
struct ClickTracker {
    skips: ClickFilter,
    pressed_at: Option<CGPoint>,
    dragged: bool,
    /// Where the pointer was last seen with the button down.
    last: CGPoint,
}

impl ClickTracker {
    fn new(skips: ClickFilter) -> Self {
        Self {
            skips,
            pressed_at: None,
            dragged: false,
            last: CGPoint::ZERO,
        }
    }

    /// After the tap was off: a press whose release went by unseen (`down` false)
    /// ends here, at `at` or where it was last seen, as a drag (it is not known not
    /// to be one).
    fn recheck(&mut self, down: bool, at: Option<CGPoint>) -> Option<Click> {
        if down {
            return None;
        }
        self.pressed_at.take()?;
        self.dragged = false;
        Some(Click::Up {
            at: at.unwrap_or(self.last),
            dragged: true,
        })
    }

    fn on(&mut self, kind: CGEventType, at: CGPoint, flags: u64) -> Option<Click> {
        match kind {
            CGEventType::LeftMouseDown => {
                // A release lost while the tap was off is dropped: the new press
                // starts over.
                if (self.skips)(Modifiers::from_flags(flags)) {
                    self.pressed_at = None;
                    return None;
                }
                self.pressed_at = Some(at);
                self.dragged = false;
                self.last = at;
                Some(Click::Down(at))
            }
            CGEventType::LeftMouseDragged => {
                let from = self.pressed_at?;
                self.last = at;
                if (at.x - from.x).hypot(at.y - from.y) > DRAG_SLOP {
                    self.dragged = true;
                }
                None
            }
            CGEventType::LeftMouseUp => {
                let from = self.pressed_at.take()?;
                let dragged = self.dragged || (at.x - from.x).hypot(at.y - from.y) > DRAG_SLOP;
                Some(Click::Up { at, dragged })
            }
            _ => None,
        }
    }
}

struct ClickState {
    handler: ClickHandler,
    tracker: ClickTracker,
    port: Option<CFRetained<CFMachPort>>,
}

/// Listen-only, after the active taps: it never holds up or swallows an event, and
/// presses another tap swallowed never reach it. `skips` leaves out presses with
/// those modifiers (the drag tap's, which it may hand back as a click).
pub fn install_click_tap(skips: ClickFilter, handler: ClickHandler) -> Result<(), String> {
    let state = Box::into_raw(Box::new(ClickState {
        handler,
        tracker: ClickTracker::new(skips),
        port: None,
    }));
    let mask = [
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseDragged,
        CGEventType::LeftMouseUp,
    ]
    .iter()
    .fold(0u64, |m, t| m | 1 << t.0);
    // SAFETY: `state` is leaked, so it outlives the tap; the callback is below.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            mask,
            Some(on_click),
            state.cast(),
        )
    };
    let Some(port) = port else {
        // SAFETY: the tap was not created, so nothing else holds `state`.
        drop(unsafe { Box::from_raw(state) });
        return Err("CGEventTapCreate failed (Accessibility access missing?)".into());
    };
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
        .ok_or("CFMachPortCreateRunLoopSource failed")?;
    let run_loop = CFRunLoop::current().ok_or("no run loop")?;
    // SAFETY: live run loop and source; the mode is a CF constant.
    unsafe { run_loop.add_source(Some(&source), kCFRunLoopCommonModes) };
    CGEvent::tap_enable(&port, true);
    // SAFETY: callbacks only run on this thread's run loop, which is not running yet.
    unsafe { (*state).port = Some(port) };
    Ok(())
}

unsafe extern "C-unwind" fn on_click(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the leaked `ClickState`; callbacks of one run loop never
    // overlap.
    let state = unsafe { &mut *info.cast::<ClickState>() };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(port) = &state.port {
            CGEvent::tap_enable(port, true);
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(click) = state.tracker.recheck(left_button_down(), pointer()) {
                (state.handler)(click);
            }
        }));
        return event.as_ptr();
    }
    // SAFETY: the tap passes a live event for the duration of the call.
    let e = unsafe { event.as_ref() };
    let at = CGEvent::location(Some(e));
    let flags = CGEvent::flags(Some(e)).0;
    // A panic must not unwind into the event system.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(click) = state.tracker.on(kind, at, flags) {
            (state.handler)(click);
        }
    }));
    event.as_ptr()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollPhase {
    None,
    MayBegin,
    Began,
    Changed,
    Ended,
    Cancelled,
}

impl ScrollPhase {
    fn from_raw(raw: i64) -> Self {
        match CGScrollPhase(raw as u32) {
            CGScrollPhase::Began => Self::Began,
            CGScrollPhase::Changed => Self::Changed,
            CGScrollPhase::Ended => Self::Ended,
            CGScrollPhase::Cancelled => Self::Cancelled,
            CGScrollPhase::MayBegin => Self::MayBegin,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MomentumPhase {
    None,
    Begin,
    Continue,
    End,
}

impl MomentumPhase {
    fn from_raw(raw: i64) -> Self {
        match CGMomentumScrollPhase(raw as u32) {
            CGMomentumScrollPhase::Begin => Self::Begin,
            CGMomentumScrollPhase::Continue => Self::Continue,
            CGMomentumScrollPhase::End => Self::End,
            _ => Self::None,
        }
    }
}

/// One scroll-wheel event. `delta_x` / `delta_y` are point deltas as macOS gives them
/// (natural scrolling already applied); `location` is global top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollEvent {
    /// A trackpad (or Magic Mouse) gesture, not wheel notches.
    pub continuous: bool,
    pub phase: ScrollPhase,
    pub momentum: MomentumPhase,
    pub delta_x: f64,
    pub delta_y: f64,
    pub modifiers: Modifiers,
    pub location: CGPoint,
    pub at: Instant,
}

impl ScrollEvent {
    fn from_event(event: &CGEvent, at: Instant) -> Self {
        let int = |f| CGEvent::integer_value_field(Some(event), f);
        let double = |f| CGEvent::double_value_field(Some(event), f);
        let mut delta_x = double(CGEventField::ScrollWheelEventPointDeltaAxis2);
        let mut delta_y = double(CGEventField::ScrollWheelEventPointDeltaAxis1);
        if delta_x == 0.0 && delta_y == 0.0 {
            // A slow swipe moves less than a whole point per event, which only the
            // fixed-point deltas show.
            delta_x = double(CGEventField::ScrollWheelEventFixedPtDeltaAxis2);
            delta_y = double(CGEventField::ScrollWheelEventFixedPtDeltaAxis1);
        }
        if delta_x == 0.0 && delta_y == 0.0 {
            // Some wheels only fill in the line deltas.
            delta_x = int(CGEventField::ScrollWheelEventDeltaAxis2) as f64;
            delta_y = int(CGEventField::ScrollWheelEventDeltaAxis1) as f64;
        }
        Self {
            continuous: int(CGEventField::ScrollWheelEventIsContinuous) != 0,
            phase: ScrollPhase::from_raw(int(CGEventField::ScrollWheelEventScrollPhase)),
            momentum: MomentumPhase::from_raw(int(CGEventField::ScrollWheelEventMomentumPhase)),
            delta_x,
            delta_y,
            modifiers: Modifiers::from_flags(CGEvent::flags(Some(event)).0),
            location: CGEvent::location(Some(event)),
            at,
        }
    }
}

/// What the scroll tap may take: the displays showing a scrolling layout (global
/// top-left bounds), the modifier that starts a gesture, and which inputs are on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScrollTapTarget {
    pub bounds: Vec<CGRect>,
    pub super_mod: Modifiers,
    pub trackpad_enabled: bool,
    pub wheel_enabled: bool,
}

impl ScrollTapTarget {
    /// `super_mod` is held. No modifier set means none is taken, not every one.
    pub fn takes(&self, held: Modifiers) -> bool {
        !self.super_mod.is_empty() && held.contains(self.super_mod)
    }

    pub fn contains_point(&self, p: CGPoint) -> bool {
        self.bounds.iter().any(|r| {
            p.x >= r.origin.x
                && p.x < r.origin.x + r.size.width
                && p.y >= r.origin.y
                && p.y < r.origin.y + r.size.height
        })
    }
}

/// Shares a [`ScrollTapTarget`] with the tap. The tap reads its own copy and only
/// takes the lock (without waiting) after an update, so it never blocks on a writer.
#[derive(Clone, Debug, Default)]
pub struct ScrollTapHandle {
    target: Arc<RwLock<ScrollTapTarget>>,
    generation: Arc<AtomicU64>,
}

impl ScrollTapHandle {
    pub fn new(target: ScrollTapTarget) -> Self {
        Self {
            target: Arc::new(RwLock::new(target)),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn update(&self, target: ScrollTapTarget) {
        match self.target.write() {
            Ok(mut t) => *t = target,
            Err(poisoned) => *poisoned.into_inner() = target,
        }
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn get(&self) -> ScrollTapTarget {
        match self.target.read() {
            Ok(t) => t.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// The tap's copy, refreshed when a newer target can be read without waiting.
    fn refresh(&self, cached: &mut ScrollTapTarget, seen: &mut u64) {
        let generation = self.generation.load(Ordering::Acquire);
        if generation == *seen {
            return;
        }
        if let Ok(t) = self.target.try_read() {
            cached.clone_from(&t);
            *seen = generation;
        }
    }
}

/// Runs in the tap's callback, for each scroll event the tap swallows.
pub type ScrollHandler = Box<dyn FnMut(ScrollEvent) + Send>;

/// Moved this far (`|dx| + |dy|`, points) or this many events into a gesture, its
/// axis is settled; or, while it has not moved at all (a slow swipe's whole-point
/// deltas stay 0 for a while), this many.
pub const AXIS_LOCK_DISTANCE: f64 = 10.0;
pub const AXIS_LOCK_EVENTS: u32 = 3;
pub const AXIS_LOCK_MAX_EVENTS: u32 = 12;
/// After a horizontal gesture ends, how long a quiet spell means no momentum follows.
pub const SCROLL_END_TIMEOUT: Duration = Duration::from_millis(150);

#[derive(Debug, PartialEq)]
enum ScrollVerdict {
    Pass,
    Swallow,
    /// Swallow it and keep a copy: the gesture's axis is not settled yet.
    Hold,
    /// Hand on the held copies, then this event: the gesture went vertical.
    GiveBack,
}

#[derive(Debug, PartialEq)]
enum Gesture {
    Idle,
    /// Touched (`MayBegin`) or began with the modifier on a scrolling display; the
    /// events so far are held. `began`: past a `MayBegin`; `moves`: events but
    /// `MayBegin`.
    Deciding {
        held: Vec<ScrollEvent>,
        dx: f64,
        dy: f64,
        moves: u32,
        began: bool,
    },
    /// Ours to its end, modifier or not. `ended`: the fingers lifted; `last`: the
    /// latest event, for the quiet-spell timeout.
    Horizontal {
        ended: bool,
        last: Instant,
        location: CGPoint,
    },
    /// What is left of a gesture of ours the tap lost track of (it was off): swallowed
    /// until its momentum ends, a quiet spell, or a new touch.
    Draining {
        last: Instant,
    },
    /// Not ours (vertical, or begun without the modifier or elsewhere) until the next
    /// one begins.
    Passing,
}

/// The scroll tap's decisions, apart from the tap so tests can drive it.
struct ScrollGate {
    gesture: Gesture,
    /// Counts the `Deciding`s begun, so the tap knows when its held copies are of one
    /// that is gone.
    epoch: u64,
}

impl ScrollGate {
    fn new() -> Self {
        Self {
            gesture: Gesture::Idle,
            epoch: 0,
        }
    }

    fn is_deciding(&self) -> bool {
        matches!(self.gesture, Gesture::Deciding { .. })
    }

    fn decide(
        &mut self,
        target: &ScrollTapTarget,
        e: ScrollEvent,
        emit: &mut dyn FnMut(ScrollEvent),
    ) -> ScrollVerdict {
        if !e.continuous {
            return Self::wheel(target, e, emit);
        }
        match self.gesture {
            Gesture::Horizontal {
                ended: true, last, ..
            }
            | Gesture::Draining { last }
                if e.at.saturating_duration_since(last) > SCROLL_END_TIMEOUT
                    // A new touch: the last gesture's momentum is not coming.
                    || e.phase == ScrollPhase::MayBegin =>
            {
                self.gesture = Gesture::Idle;
            }
            _ => {}
        }
        match e.phase {
            ScrollPhase::Began => {
                match self.gesture {
                    Gesture::Deciding { began: false, .. } => {
                        return self.touch_began(target, e, emit);
                    }
                    // The last one never ended (its end went by while the tap was off).
                    Gesture::Horizontal {
                        ended: false,
                        location,
                        ..
                    } => emit(cancelled(e.at, location)),
                    _ => {}
                }
                return self.begin(target, e, emit);
            }
            ScrollPhase::MayBegin if matches!(self.gesture, Gesture::Idle | Gesture::Passing) => {
                // Held with what follows, so the app sees all of a gesture or none.
                if !Self::ours(target, &e) {
                    self.gesture = Gesture::Passing;
                    return ScrollVerdict::Pass;
                }
                self.start_deciding(false);
                return ScrollVerdict::Hold;
            }
            _ => {}
        }
        match &mut self.gesture {
            Gesture::Idle | Gesture::Passing => ScrollVerdict::Pass,
            Gesture::Horizontal {
                ended,
                last,
                location,
            } => {
                *last = e.at;
                *location = e.location;
                if matches!(e.phase, ScrollPhase::Ended | ScrollPhase::Cancelled) {
                    *ended = true;
                }
                let done = e.momentum == MomentumPhase::End;
                emit(e);
                if done {
                    self.gesture = Gesture::Idle;
                }
                ScrollVerdict::Swallow
            }
            Gesture::Draining { last } => {
                *last = e.at;
                if e.momentum == MomentumPhase::End {
                    self.gesture = Gesture::Idle;
                }
                ScrollVerdict::Swallow
            }
            Gesture::Deciding { .. } => self.deciding(e, emit),
        }
    }

    /// The tap was off, so events went by unseen. A gesture of ours is cancelled for
    /// the handler and the rest of it swallowed. True: the held copies go on to the
    /// app (the gesture being decided is its now).
    fn interrupted(&mut self, now: Instant, emit: &mut dyn FnMut(ScrollEvent)) -> bool {
        match self.gesture {
            Gesture::Horizontal { location, .. } => {
                emit(cancelled(now, location));
                self.gesture = Gesture::Draining { last: now };
                false
            }
            Gesture::Draining { .. } => {
                self.gesture = Gesture::Draining { last: now };
                false
            }
            Gesture::Deciding { .. } => {
                self.gesture = Gesture::Passing;
                true
            }
            Gesture::Idle | Gesture::Passing => {
                self.gesture = Gesture::Idle;
                false
            }
        }
    }

    fn deciding(&mut self, e: ScrollEvent, emit: &mut dyn FnMut(ScrollEvent)) -> ScrollVerdict {
        let Gesture::Deciding {
            held,
            dx,
            dy,
            moves,
            ..
        } = &mut self.gesture
        else {
            return ScrollVerdict::Pass;
        };
        *dx += e.delta_x;
        *dy += e.delta_y;
        *moves += 1;
        let ending = matches!(e.phase, ScrollPhase::Ended | ScrollPhase::Cancelled);
        let moved = dx.abs() + dy.abs();
        let settled = moved >= AXIS_LOCK_DISTANCE
            || (*moves >= AXIS_LOCK_EVENTS && moved > 0.0)
            || *moves >= AXIS_LOCK_MAX_EVENTS;
        if !settled && !ending {
            held.push(e);
            return ScrollVerdict::Hold;
        }
        // An end before anything moved is no swipe.
        let horizontal = dx.abs() >= dy.abs() && *dx != 0.0;
        if !horizontal {
            self.gesture = Gesture::Passing;
            return ScrollVerdict::GiveBack;
        }
        for h in held.drain(..) {
            emit(h);
        }
        emit(e);
        self.gesture = Gesture::Horizontal {
            ended: ending,
            last: e.at,
            location: e.location,
        };
        ScrollVerdict::Swallow
    }

    fn start_deciding(&mut self, began: bool) {
        self.epoch += 1;
        self.gesture = Gesture::Deciding {
            held: Vec::with_capacity(AXIS_LOCK_EVENTS as usize),
            dx: 0.0,
            dy: 0.0,
            moves: 0,
            began,
        };
    }

    fn ours(target: &ScrollTapTarget, e: &ScrollEvent) -> bool {
        target.trackpad_enabled && target.contains_point(e.location) && target.takes(e.modifiers)
    }

    fn begin(
        &mut self,
        target: &ScrollTapTarget,
        e: ScrollEvent,
        emit: &mut dyn FnMut(ScrollEvent),
    ) -> ScrollVerdict {
        if !Self::ours(target, &e) {
            self.gesture = Gesture::Passing;
            return ScrollVerdict::Pass;
        }
        self.start_deciding(true);
        self.deciding(e, emit)
    }

    /// The `Began` after a held `MayBegin`: decided on as one gesture with it, or, the
    /// modifier gone, handed back with it.
    fn touch_began(
        &mut self,
        target: &ScrollTapTarget,
        e: ScrollEvent,
        emit: &mut dyn FnMut(ScrollEvent),
    ) -> ScrollVerdict {
        if !Self::ours(target, &e) {
            self.gesture = Gesture::Passing;
            return ScrollVerdict::GiveBack;
        }
        if let Gesture::Deciding { began, .. } = &mut self.gesture {
            *began = true;
        }
        self.deciding(e, emit)
    }

    fn wheel(
        target: &ScrollTapTarget,
        e: ScrollEvent,
        emit: &mut dyn FnMut(ScrollEvent),
    ) -> ScrollVerdict {
        if target.wheel_enabled && target.contains_point(e.location) && target.takes(e.modifiers) {
            emit(e);
            ScrollVerdict::Swallow
        } else {
            ScrollVerdict::Pass
        }
    }
}

/// For the handler, the end of a gesture of ours whose own end it will not see.
fn cancelled(at: Instant, location: CGPoint) -> ScrollEvent {
    ScrollEvent {
        continuous: true,
        phase: ScrollPhase::Cancelled,
        momentum: MomentumPhase::None,
        delta_x: 0.0,
        delta_y: 0.0,
        modifiers: Modifiers::default(),
        location,
        at,
    }
}

/// The tap's copies of the events a `Deciding` holds back, kept to that one
/// `Deciding`: a wheel notch in between leaves them be, a new one drops them.
struct HeldEvents<T> {
    events: Vec<T>,
    epoch: u64,
}

impl<T> HeldEvents<T> {
    fn new() -> Self {
        Self {
            events: Vec::new(),
            epoch: 0,
        }
    }

    /// After the gate's verdict on an event (`copy` makes its copy): what to post
    /// before the event itself, for a `GiveBack`.
    fn settle(
        &mut self,
        gate: &ScrollGate,
        verdict: &ScrollVerdict,
        copy: impl FnOnce() -> Option<T>,
    ) -> Vec<T> {
        if self.epoch != gate.epoch {
            self.events.clear();
            self.epoch = gate.epoch;
        }
        match verdict {
            ScrollVerdict::Pass | ScrollVerdict::Swallow => {
                if !gate.is_deciding() {
                    self.events.clear();
                }
                Vec::new()
            }
            ScrollVerdict::Hold => {
                self.events.extend(copy());
                Vec::new()
            }
            ScrollVerdict::GiveBack => std::mem::take(&mut self.events),
        }
    }

    fn take(&mut self) -> Vec<T> {
        std::mem::take(&mut self.events)
    }
}

struct ScrollState {
    handler: ScrollHandler,
    handle: ScrollTapHandle,
    target: ScrollTapTarget,
    generation: u64,
    gate: ScrollGate,
    held: HeldEvents<CFRetained<CGEvent>>,
    port: Option<CFRetained<CFMachPort>>,
}

/// Swallows, and hands to `handler`, the scroll events of a horizontal trackpad
/// gesture begun with `super_mod` on a display in the target's bounds (until it and
/// its momentum end, even if the modifier comes up during it), and wheel notches with
/// `super_mod` there. A gesture that goes vertical in its first events is handed on
/// to the app whole.
pub fn install_scroll_tap(handle: ScrollTapHandle, handler: ScrollHandler) -> Result<(), String> {
    let target = handle.get();
    let generation = handle.generation.load(Ordering::Acquire);
    let state = Box::into_raw(Box::new(ScrollState {
        handler,
        handle,
        target,
        generation,
        gate: ScrollGate::new(),
        held: HeldEvents::new(),
        port: None,
    }));
    // SAFETY: `state` is leaked, so it outlives the tap; the callback is below.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            1u64 << CGEventType::ScrollWheel.0,
            Some(on_scroll),
            state.cast(),
        )
    };
    let Some(port) = port else {
        // SAFETY: the tap was not created, so nothing else holds `state`.
        drop(unsafe { Box::from_raw(state) });
        return Err("CGEventTapCreate failed (Accessibility access missing?)".into());
    };
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
        .ok_or("CFMachPortCreateRunLoopSource failed")?;
    let run_loop = CFRunLoop::current().ok_or("no run loop")?;
    // SAFETY: live run loop and source; the mode is a CF constant.
    unsafe { run_loop.add_source(Some(&source), kCFRunLoopCommonModes) };
    CGEvent::tap_enable(&port, true);
    // SAFETY: callbacks only run on this thread's run loop, which is not running yet.
    unsafe { (*state).port = Some(port) };
    Ok(())
}

unsafe extern "C-unwind" fn on_scroll(
    proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the leaked `ScrollState`; callbacks of one run loop never
    // overlap.
    let state = unsafe { &mut *info.cast::<ScrollState>() };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(port) = &state.port {
            CGEvent::tap_enable(port, true);
        }
        // Events went by while the tap was off. A gesture being decided on goes to
        // the app as it came; one of ours ends for the handler, and the rest of it,
        // momentum and all, is swallowed rather than leak to the app.
        let handler = &mut state.handler;
        let gate = &mut state.gate;
        let replay = catch_unwind(AssertUnwindSafe(|| {
            gate.interrupted(Instant::now(), &mut |s| handler(s))
        }))
        .unwrap_or(true);
        let held = state.held.take();
        if replay {
            // SAFETY: `proxy` is this callback's; the events are live.
            unsafe {
                for e in &held {
                    CGEvent::tap_post_event(proxy, Some(e));
                }
            }
        }
        return event.as_ptr();
    }
    if kind != CGEventType::ScrollWheel {
        return event.as_ptr();
    }
    // SAFETY: the tap passes a live event for the duration of the call.
    let e = unsafe { event.as_ref() };
    let verdict = catch_unwind(AssertUnwindSafe(|| {
        state
            .handle
            .refresh(&mut state.target, &mut state.generation);
        let scroll = ScrollEvent::from_event(e, Instant::now());
        let handler = &mut state.handler;
        state
            .gate
            .decide(&state.target, scroll, &mut |s| handler(s))
    }))
    // A panic must not unwind into the event system; let the event through.
    .unwrap_or(ScrollVerdict::Pass);
    let replay = state
        .held
        .settle(&state.gate, &verdict, || CGEvent::new_copy(Some(e)));
    match verdict {
        ScrollVerdict::Pass => event.as_ptr(),
        ScrollVerdict::Swallow | ScrollVerdict::Hold => std::ptr::null_mut(),
        ScrollVerdict::GiveBack => {
            // SAFETY: `proxy` is this callback's; the events are live. Posted from
            // the tap, they go on past it, in order.
            unsafe {
                for held in &replay {
                    CGEvent::tap_post_event(proxy, Some(held));
                }
                CGEvent::tap_post_event(proxy, Some(e));
            }
            std::ptr::null_mut()
        }
    }
}

/// A press or a scroll the group bar tap hands on. Points are global top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GroupBarEvent {
    LeftClick {
        at: CGPoint,
        modifiers: Modifiers,
    },
    /// The middle button (button number 2).
    MiddleClick {
        at: CGPoint,
    },
    Scroll(ScrollEvent),
}

/// `true` takes the event: no app sees it, nor, for a press, the drags and the
/// release of its button that follow. It runs in the tap's callback.
pub type GroupBarHandler = Box<dyn FnMut(GroupBarEvent) -> bool + Send>;

struct GroupBarState {
    handler: GroupBarHandler,
    /// Set from a left press taken until that button comes up ([`install_drag_tap`]'s
    /// `left`).
    left: Arc<AtomicBool>,
    port: Option<CFRetained<CFMachPort>>,
    /// The left and the middle button: a press taken is down, and its drags and
    /// release are taken too.
    taken: [bool; 2],
}

const MIDDLE_BUTTON: i64 = 2;

impl GroupBarState {
    fn take_left(&mut self, taken: bool) {
        if std::mem::replace(&mut self.taken[0], taken) != taken {
            self.left.store(taken, Ordering::Release);
        }
    }

    /// Whether to swallow the event. `button`: its button number; `scroll`: read
    /// for a scroll only.
    fn decide(
        &mut self,
        kind: CGEventType,
        at: CGPoint,
        flags: u64,
        button: i64,
        scroll: impl FnOnce() -> ScrollEvent,
    ) -> bool {
        match kind {
            CGEventType::LeftMouseDown => {
                // A press taken before it lost its release.
                self.take_left(false);
                let modifiers = Modifiers::from_flags(flags);
                let take = (self.handler)(GroupBarEvent::LeftClick { at, modifiers });
                self.take_left(take);
                take
            }
            CGEventType::LeftMouseDragged => self.taken[0],
            CGEventType::LeftMouseUp => {
                let taken = self.taken[0];
                self.take_left(false);
                taken
            }
            CGEventType::OtherMouseDown => {
                self.taken[1] =
                    button == MIDDLE_BUTTON && (self.handler)(GroupBarEvent::MiddleClick { at });
                self.taken[1]
            }
            CGEventType::OtherMouseDragged => self.taken[1],
            CGEventType::OtherMouseUp => std::mem::take(&mut self.taken[1]),
            CGEventType::ScrollWheel => (self.handler)(GroupBarEvent::Scroll(scroll())),
            _ => false,
        }
    }

    /// After the tap was off: a release may have gone by meanwhile.
    fn recheck(&mut self) {
        use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGMouseButton};
        if self.taken[0] && !Button::Left.is_down() {
            self.take_left(false);
        }
        let middle = CGEventSource::button_state(
            CGEventSourceStateID::CombinedSessionState,
            CGMouseButton::Center,
        );
        if self.taken[1] && !middle {
            self.taken[1] = false;
        }
    }
}

/// Hands `handler` the left and middle presses and the scrolls, before any app sees
/// them; those it takes (on a group bar) go no further. The tap cannot ask
/// WindowServer what is under the pointer, so `handler` knows where the bars are.
pub fn install_groupbar_tap(left: Arc<AtomicBool>, handler: GroupBarHandler) -> Result<(), String> {
    let state = Box::into_raw(Box::new(GroupBarState {
        handler,
        left,
        port: None,
        taken: [false; 2],
    }));
    let mask = [
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseDragged,
        CGEventType::LeftMouseUp,
        CGEventType::OtherMouseDown,
        CGEventType::OtherMouseDragged,
        CGEventType::OtherMouseUp,
        CGEventType::ScrollWheel,
    ]
    .iter()
    .fold(0u64, |m, t| m | 1 << t.0);
    // SAFETY: `state` is leaked, so it outlives the tap; the callback is below.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(on_groupbar),
            state.cast(),
        )
    };
    let Some(port) = port else {
        // SAFETY: the tap was not created, so nothing else holds `state`.
        drop(unsafe { Box::from_raw(state) });
        return Err("CGEventTapCreate failed (Accessibility access missing?)".into());
    };
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
        .ok_or("CFMachPortCreateRunLoopSource failed")?;
    let run_loop = CFRunLoop::current().ok_or("no run loop")?;
    // SAFETY: live run loop and source; the mode is a CF constant.
    unsafe { run_loop.add_source(Some(&source), kCFRunLoopCommonModes) };
    CGEvent::tap_enable(&port, true);
    // SAFETY: callbacks only run on this thread's run loop, which is not running yet.
    unsafe { (*state).port = Some(port) };
    Ok(())
}

unsafe extern "C-unwind" fn on_groupbar(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the leaked `GroupBarState`; callbacks of one run loop never
    // overlap.
    let state = unsafe { &mut *info.cast::<GroupBarState>() };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(port) = &state.port {
            CGEvent::tap_enable(port, true);
        }
        let _ = catch_unwind(AssertUnwindSafe(|| state.recheck()));
        return event.as_ptr();
    }
    // SAFETY: the tap passes a live event for the duration of the call.
    let e = unsafe { event.as_ref() };
    let at = CGEvent::location(Some(e));
    let flags = CGEvent::flags(Some(e)).0;
    let button = CGEvent::integer_value_field(Some(e), CGEventField::MouseEventButtonNumber);
    // A panic must not unwind into the event system; let the event through.
    let swallow = catch_unwind(AssertUnwindSafe(|| {
        state.decide(kind, at, flags, button, || {
            ScrollEvent::from_event(e, Instant::now())
        })
    }))
    .unwrap_or(false);
    if swallow {
        std::ptr::null_mut()
    } else {
        event.as_ptr()
    }
}

/// Reads the combined session state, so it costs no IPC to any app.
pub fn left_button_down() -> bool {
    Button::Left.is_down()
}

/// Global top-left points.
pub fn pointer() -> Option<objc2_core_foundation::CGPoint> {
    let event = CGEvent::new(None)?;
    Some(CGEvent::location(Some(&event)))
}

/// Global top-left points.
pub fn left_button_press() -> Option<objc2_core_foundation::CGPoint> {
    if !left_button_down() {
        return None;
    }
    pointer()
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_graphics::CGEventSource;
    use std::sync::{Arc, Mutex};

    fn drag_state() -> (DragState, Arc<Mutex<Vec<MouseDrag>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let state = DragState {
            handler: Box::new(move |d| log.lock().unwrap().push(d)),
            takes: Box::new(|_, m| m == Modifiers::OPTION),
            port: None,
            drag: None,
            down: [false; 2],
            left: Arc::new(AtomicBool::new(false)),
            pressed_at: CGPoint::ZERO,
            last: CGPoint::ZERO,
            press: None,
            moved: false,
        };
        (state, seen)
    }

    fn groupbar_state(on_bar: bool) -> (GroupBarState, Arc<Mutex<Vec<GroupBarEvent>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let state = GroupBarState {
            handler: Box::new(move |e| {
                log.lock().unwrap().push(e);
                on_bar
            }),
            left: Arc::new(AtomicBool::new(false)),
            port: None,
            taken: [false; 2],
        };
        (state, seen)
    }

    fn no_scroll() -> ScrollEvent {
        unreachable!("not a scroll")
    }

    #[test]
    fn a_press_taken_on_a_bar_takes_its_drags_and_release() {
        let (mut state, seen) = groupbar_state(true);
        let p = CGPoint::new(3.0, 4.0);
        let shift = CGEventFlags::MaskShift.0;
        assert!(state.decide(CGEventType::LeftMouseDown, p, shift, 0, no_scroll));
        assert!(
            state.left.load(Ordering::Acquire),
            "no app sees the button held"
        );
        assert!(state.decide(CGEventType::LeftMouseDragged, p, 0, 0, no_scroll));
        assert!(state.decide(CGEventType::LeftMouseUp, p, 0, 0, no_scroll));
        assert!(!state.left.load(Ordering::Acquire));
        assert!(
            !state.decide(CGEventType::LeftMouseUp, p, 0, 0, no_scroll),
            "not ours"
        );
        assert!(
            !state.decide(CGEventType::OtherMouseDown, p, 0, 3, no_scroll),
            "button 4"
        );
        assert!(state.decide(CGEventType::OtherMouseDown, p, 0, MIDDLE_BUTTON, no_scroll));
        assert!(state.decide(CGEventType::OtherMouseUp, p, 0, MIDDLE_BUTTON, no_scroll));
        assert!(!state.decide(CGEventType::OtherMouseUp, p, 0, MIDDLE_BUTTON, no_scroll));
        assert_eq!(
            *seen.lock().unwrap(),
            [
                GroupBarEvent::LeftClick {
                    at: p,
                    modifiers: Modifiers::SHIFT
                },
                GroupBarEvent::MiddleClick { at: p },
            ]
        );
    }

    #[test]
    fn presses_and_scrolls_off_a_bar_go_on_to_the_app() {
        let (mut state, seen) = groupbar_state(false);
        let p = CGPoint::new(3.0, 4.0);
        for kind in [
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseDragged,
            CGEventType::LeftMouseUp,
            CGEventType::OtherMouseDown,
            CGEventType::OtherMouseUp,
        ] {
            assert!(!state.decide(kind, p, 0, MIDDLE_BUTTON, no_scroll));
        }
        assert!(!state.left.load(Ordering::Acquire));
        let scroll = ScrollEvent {
            continuous: false,
            phase: ScrollPhase::None,
            momentum: MomentumPhase::None,
            delta_x: 0.0,
            delta_y: -1.0,
            modifiers: Modifiers::default(),
            location: p,
            at: Instant::now(),
        };
        assert!(!state.decide(CGEventType::ScrollWheel, p, 0, 0, || scroll));
        assert_eq!(
            seen.lock().unwrap().last(),
            Some(&GroupBarEvent::Scroll(scroll))
        );
    }

    const OPTION: u64 = CGEventFlags::MaskAlternate.0;

    #[test]
    fn a_drag_with_the_modifiers_is_swallowed_and_reported() {
        for (button, down, dragged, up) in [
            (
                Button::Right,
                CGEventType::RightMouseDown,
                CGEventType::RightMouseDragged,
                CGEventType::RightMouseUp,
            ),
            (
                Button::Left,
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseDragged,
                CGEventType::LeftMouseUp,
            ),
        ] {
            let (mut state, seen) = drag_state();
            let option = OPTION | CGEventFlags::MaskAlphaShift.0;
            let p = |x| CGPoint::new(x, 10.0);
            assert_eq!(state.decide(down, p(1.0), option), Verdict::Hold);
            // The modifiers may go while dragging. Within the slop, nothing moves.
            assert_eq!(state.decide(dragged, p(2.0), 0), Verdict::Swallow);
            assert_eq!(state.decide(dragged, p(5.0), 0), Verdict::Swallow);
            assert_eq!(state.decide(dragged, p(4.0), 0), Verdict::Swallow);
            assert_eq!(state.decide(up, p(4.0), 0), Verdict::Swallow);
            assert_eq!(state.drag, None);
            assert_eq!(
                *seen.lock().unwrap(),
                [
                    MouseDrag::Press(button, Modifiers::OPTION, p(1.0)),
                    MouseDrag::Move(p(5.0)),
                    MouseDrag::Move(p(4.0)),
                    MouseDrag::Release {
                        at: p(4.0),
                        clicked: false
                    },
                ]
            );
            assert_eq!(state.decide(dragged, p(4.0), option), Verdict::Pass);
            assert_eq!(state.decide(up, p(4.0), option), Verdict::Pass);
        }
    }

    #[test]
    fn other_modifiers_pass_and_a_click_is_given_back() {
        let (mut state, seen) = drag_state();
        let option_shift = OPTION | CGEventFlags::MaskShift.0;
        let p = CGPoint::new(5.0, 5.0);
        for kind in [CGEventType::RightMouseDown, CGEventType::LeftMouseDown] {
            for flags in [0, option_shift, CGEventFlags::MaskCommand.0] {
                assert_eq!(state.decide(kind, p, flags), Verdict::Pass);
            }
        }
        assert_eq!(
            state.decide(CGEventType::OtherMouseDown, p, OPTION),
            Verdict::Pass
        );
        assert!(seen.lock().unwrap().is_empty());
        state.decide(CGEventType::LeftMouseDown, p, OPTION);
        let shaken = CGPoint::new(7.0, 6.0);
        state.decide(CGEventType::LeftMouseDragged, shaken, 0);
        assert_eq!(
            state.decide(CGEventType::LeftMouseUp, shaken, OPTION),
            Verdict::GiveBack
        );
        assert_eq!(
            seen.lock().unwrap().last(),
            Some(&MouseDrag::Release {
                at: shaken,
                clicked: true
            })
        );
    }

    #[test]
    fn the_other_button_pressed_during_a_drag_starts_nothing_and_its_release_ends_it() {
        let (mut state, seen) = drag_state();
        let p = |x| CGPoint::new(x, 10.0);
        state.decide(CGEventType::LeftMouseDown, p(1.0), OPTION);
        state.decide(CGEventType::LeftMouseDragged, p(20.0), OPTION);
        assert_eq!(
            state.decide(CGEventType::RightMouseDown, p(20.0), 0),
            Verdict::Pass
        );
        assert_eq!(
            state.decide(CGEventType::RightMouseUp, p(20.0), 0),
            Verdict::Pass
        );
        assert_eq!(
            state.decide(CGEventType::RightMouseDown, p(20.0), OPTION),
            Verdict::Swallow
        );
        assert_eq!(
            state.decide(CGEventType::RightMouseDragged, p(30.0), OPTION),
            Verdict::Swallow
        );
        assert_eq!(
            state.decide(CGEventType::RightMouseUp, p(30.0), OPTION),
            Verdict::Swallow
        );
        assert_eq!(state.drag, None);
        assert!(state.left.load(Ordering::Acquire));
        assert_eq!(
            state.decide(CGEventType::LeftMouseDragged, p(40.0), OPTION),
            Verdict::Swallow
        );
        assert!(state.left.load(Ordering::Acquire));
        assert_eq!(
            state.decide(CGEventType::LeftMouseUp, p(40.0), OPTION),
            Verdict::Swallow
        );
        assert!(!state.left.load(Ordering::Acquire));
        assert_eq!(
            *seen.lock().unwrap(),
            [
                MouseDrag::Press(Button::Left, Modifiers::OPTION, p(1.0)),
                MouseDrag::Move(p(20.0)),
                MouseDrag::Move(p(30.0)),
                MouseDrag::Release {
                    at: p(30.0),
                    clicked: false
                },
            ]
        );
        assert_eq!(state.down, [false; 2]);
    }

    #[test]
    fn the_left_button_is_ours_from_its_press_until_it_comes_up() {
        let (mut state, _) = drag_state();
        let flag = state.left.clone();
        state.handler = Box::new(move |d| {
            if let MouseDrag::Press(Button::Left, _, _) = d {
                assert!(
                    flag.load(Ordering::Acquire),
                    "set before the press goes out"
                );
            }
        });
        let p = CGPoint::new(5.0, 5.0);
        state.decide(CGEventType::RightMouseDown, p, OPTION);
        assert!(!state.left.load(Ordering::Acquire));
        state.decide(CGEventType::RightMouseUp, p, OPTION);
        state.decide(CGEventType::LeftMouseDown, p, OPTION);
        assert!(state.left.load(Ordering::Acquire));
        assert_eq!(
            state.decide(CGEventType::LeftMouseUp, p, OPTION),
            Verdict::GiveBack
        );
        assert!(!state.left.load(Ordering::Acquire));
        state.decide(CGEventType::LeftMouseDown, p, 0);
        assert!(!state.left.load(Ordering::Acquire));
    }

    /// Reads the real buttons, which are up while the tests run.
    #[test]
    fn a_tap_back_on_ends_the_drags_whose_button_came_up_meanwhile() {
        for (button, down, dragged) in [
            (
                Button::Left,
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseDragged,
            ),
            (
                Button::Right,
                CGEventType::RightMouseDown,
                CGEventType::RightMouseDragged,
            ),
        ] {
            let (mut state, seen) = drag_state();
            let p = |x| CGPoint::new(x, 10.0);
            state.decide(down, p(1.0), OPTION);
            state.decide(dragged, p(20.0), OPTION);
            state.recheck();
            assert_eq!(state.drag, None);
            assert_eq!(state.down, [false; 2]);
            assert!(!state.left.load(Ordering::Acquire));
            assert!(state.press.is_none());
            assert_eq!(
                *seen.lock().unwrap(),
                [
                    MouseDrag::Press(button, Modifiers::OPTION, p(1.0)),
                    MouseDrag::Move(p(20.0)),
                    MouseDrag::Release {
                        at: p(20.0),
                        clicked: false
                    },
                ]
            );
            state.recheck();
            assert_eq!(seen.lock().unwrap().len(), 3);
        }
    }

    #[test]
    fn a_lost_release_ends_the_drag_where_it_was_at_the_next_press() {
        let (mut state, seen) = drag_state();
        let p = |x| CGPoint::new(x, 10.0);
        state.decide(CGEventType::RightMouseDown, p(1.0), OPTION);
        state.decide(CGEventType::RightMouseDragged, p(20.0), 0);
        // The release went by while the tap was off; the app's next press ends the
        // drag, and goes to the app with what follows.
        assert_eq!(
            state.decide(CGEventType::RightMouseDown, p(50.0), 0),
            Verdict::Pass
        );
        assert_eq!(state.drag, None);
        assert_eq!(
            state.decide(CGEventType::RightMouseDragged, p(60.0), 0),
            Verdict::Pass
        );
        assert_eq!(
            state.decide(CGEventType::RightMouseUp, p(60.0), 0),
            Verdict::Pass
        );
        assert_eq!(
            seen.lock().unwrap()[2..],
            [MouseDrag::Release {
                at: p(20.0),
                clicked: false
            }]
        );
        // So does a press of ours, which starts a new drag.
        state.decide(CGEventType::RightMouseDown, p(1.0), OPTION);
        assert_eq!(
            state.decide(CGEventType::RightMouseDown, p(2.0), OPTION),
            Verdict::Hold
        );
        assert_eq!(state.drag, Some(Button::Right));
        assert_eq!(
            seen.lock().unwrap()[3..],
            [
                MouseDrag::Press(Button::Right, Modifiers::OPTION, p(1.0)),
                MouseDrag::Release {
                    at: p(1.0),
                    clicked: false
                },
                MouseDrag::Press(Button::Right, Modifiers::OPTION, p(2.0)),
            ]
        );
    }

    #[test]
    fn key_presses_decode_keycode_modifiers_and_repeat() {
        let event = CGEvent::new_keyboard_event(None::<&CGEventSource>, 4, true).unwrap();
        CGEvent::set_flags(
            Some(&event),
            CGEventFlags(
                CGEventFlags::MaskAlternate.0
                    | CGEventFlags::MaskShift.0
                    | CGEventFlags::MaskAlphaShift.0,
            ),
        );
        assert_eq!(
            KeyPress::from_event(&event),
            KeyPress {
                keycode: 4,
                modifiers: Modifiers::OPTION.with(Modifiers::SHIFT),
                repeat: false,
                up: false,
            }
        );
        CGEvent::set_integer_value_field(Some(&event), CGEventField::KeyboardEventAutorepeat, 1);
        assert!(KeyPress::from_event(&event).repeat);
        let up = CGEvent::new_keyboard_event(None::<&CGEventSource>, 4, false).unwrap();
        assert!(KeyPress::from_event(&up).up);
    }

    fn target() -> ScrollTapTarget {
        ScrollTapTarget {
            bounds: vec![CGRect::new(
                CGPoint::new(0.0, 0.0),
                objc2_core_foundation::CGSize::new(100.0, 100.0),
            )],
            super_mod: Modifiers::OPTION,
            trackpad_enabled: true,
            wheel_enabled: true,
        }
    }

    struct Swipe {
        gate: ScrollGate,
        target: ScrollTapTarget,
        start: Instant,
        seen: Vec<ScrollEvent>,
    }

    impl Swipe {
        fn new() -> Self {
            Self {
                gate: ScrollGate::new(),
                target: target(),
                start: Instant::now(),
                seen: Vec::new(),
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn send(
            &mut self,
            continuous: bool,
            phase: ScrollPhase,
            momentum: MomentumPhase,
            (dx, dy): (f64, f64),
            modifiers: Modifiers,
            location: CGPoint,
            ms: u64,
        ) -> ScrollVerdict {
            let e = ScrollEvent {
                continuous,
                phase,
                momentum,
                delta_x: dx,
                delta_y: dy,
                modifiers,
                location,
                at: self.start + Duration::from_millis(ms),
            };
            let seen = &mut self.seen;
            self.gate.decide(&self.target, e, &mut |s| seen.push(s))
        }

        fn pad(
            &mut self,
            phase: ScrollPhase,
            d: (f64, f64),
            m: Modifiers,
            ms: u64,
        ) -> ScrollVerdict {
            self.send(
                true,
                phase,
                MomentumPhase::None,
                d,
                m,
                CGPoint::new(50.0, 50.0),
                ms,
            )
        }

        fn momentum(&mut self, momentum: MomentumPhase, d: (f64, f64), ms: u64) -> ScrollVerdict {
            self.send(
                true,
                ScrollPhase::None,
                momentum,
                d,
                Modifiers::default(),
                CGPoint::new(50.0, 50.0),
                ms,
            )
        }
    }

    use ScrollPhase::{Began, Changed, Ended};

    #[test]
    fn a_swipe_outside_the_scrolling_displays_passes() {
        let mut s = Swipe::new();
        let outside = CGPoint::new(150.0, 50.0);
        for (i, phase) in [Began, Changed, Changed, Ended].into_iter().enumerate() {
            let v = s.send(
                true,
                phase,
                MomentumPhase::None,
                (20.0, 0.0),
                Modifiers::OPTION,
                outside,
                i as u64,
            );
            assert_eq!(v, ScrollVerdict::Pass);
        }
        // Nor does the modifier pressed mid-swipe take the rest of it.
        assert_eq!(
            s.pad(Changed, (20.0, 0.0), Modifiers::OPTION, 5),
            ScrollVerdict::Pass
        );
        // A wheel notch there passes too.
        let v = s.send(
            false,
            ScrollPhase::None,
            MomentumPhase::None,
            (0.0, 1.0),
            Modifiers::OPTION,
            outside,
            6,
        );
        assert_eq!(v, ScrollVerdict::Pass);
        assert!(s.seen.is_empty());
    }

    #[test]
    fn a_swipe_without_the_modifier_passes() {
        let mut s = Swipe::new();
        let none = Modifiers::default();
        assert_eq!(s.pad(Began, (20.0, 0.0), none, 0), ScrollVerdict::Pass);
        assert_eq!(
            s.pad(Changed, (20.0, 0.0), Modifiers::OPTION, 1),
            ScrollVerdict::Pass
        );
        assert_eq!(s.pad(Ended, (0.0, 0.0), none, 2), ScrollVerdict::Pass);
        // Other modifiers alongside are fine; the trackpad switch is not.
        s.target.trackpad_enabled = false;
        let more = Modifiers::OPTION.with(Modifiers::SHIFT);
        assert_eq!(s.pad(Began, (20.0, 0.0), more, 3), ScrollVerdict::Pass);
        s.target.trackpad_enabled = true;
        assert_eq!(s.pad(Began, (20.0, 0.0), more, 4), ScrollVerdict::Swallow);
        assert_eq!(s.seen.len(), 1);
    }

    #[test]
    fn a_vertical_swipe_is_handed_back_whole() {
        let mut s = Swipe::new();
        let o = Modifiers::OPTION;
        assert_eq!(s.pad(Began, (0.0, 2.0), o, 0), ScrollVerdict::Hold);
        assert_eq!(s.pad(Changed, (1.0, 3.0), o, 1), ScrollVerdict::Hold);
        assert_eq!(s.pad(Changed, (0.0, 2.0), o, 2), ScrollVerdict::GiveBack);
        assert_eq!(s.pad(Changed, (8.0, 0.0), o, 3), ScrollVerdict::Pass);
        assert_eq!(s.pad(Ended, (0.0, 0.0), o, 4), ScrollVerdict::Pass);
        assert_eq!(
            s.momentum(MomentumPhase::Begin, (0.0, 4.0), 5),
            ScrollVerdict::Pass
        );
        assert_eq!(
            s.momentum(MomentumPhase::End, (0.0, 0.0), 6),
            ScrollVerdict::Pass
        );
        assert!(s.seen.is_empty());
    }

    #[test]
    fn a_horizontal_swipe_is_ours_through_its_momentum_after_the_modifier_comes_up() {
        let mut s = Swipe::new();
        let o = Modifiers::OPTION;
        let none = Modifiers::default();
        assert_eq!(s.pad(Began, (3.0, 1.0), o, 0), ScrollVerdict::Hold);
        // 10 points settle it before the third event.
        assert_eq!(s.pad(Changed, (7.0, 0.0), o, 8), ScrollVerdict::Swallow);
        assert_eq!(s.seen.len(), 2, "the held event is handed on too");
        assert_eq!(s.seen[0].phase, Began);
        // The modifier comes up; the vertical part no longer matters.
        assert_eq!(s.pad(Changed, (5.0, 9.0), none, 16), ScrollVerdict::Swallow);
        assert_eq!(s.pad(Ended, (0.0, 0.0), none, 24), ScrollVerdict::Swallow);
        assert_eq!(
            s.momentum(MomentumPhase::Begin, (6.0, 0.0), 30),
            ScrollVerdict::Swallow
        );
        // Momentum goes on longer than the quiet-spell timeout, event after event.
        for ms in (130..=530).step_by(100) {
            assert_eq!(
                s.momentum(MomentumPhase::Continue, (2.0, 0.0), ms),
                ScrollVerdict::Swallow
            );
        }
        assert_eq!(
            s.momentum(MomentumPhase::End, (0.0, 0.0), 600),
            ScrollVerdict::Swallow
        );
        assert_eq!(s.seen.last().unwrap().momentum, MomentumPhase::End);
        assert_eq!(s.seen.len(), 11);
        // It is over: the next scroll without the modifier is the app's.
        assert_eq!(s.pad(Began, (5.0, 0.0), none, 610), ScrollVerdict::Pass);
        assert_eq!(
            s.momentum(MomentumPhase::Continue, (5.0, 0.0), 611),
            ScrollVerdict::Pass
        );
    }

    #[test]
    fn a_horizontal_swipe_with_no_momentum_lets_go_after_a_quiet_spell() {
        let mut s = Swipe::new();
        let o = Modifiers::OPTION;
        let none = Modifiers::default();
        assert_eq!(s.pad(Began, (1.0, 0.0), o, 0), ScrollVerdict::Hold);
        assert_eq!(s.pad(Changed, (1.0, 0.5), o, 8), ScrollVerdict::Hold);
        // The third event settles it.
        assert_eq!(s.pad(Changed, (1.0, 0.0), none, 16), ScrollVerdict::Swallow);
        assert_eq!(s.pad(Ended, (0.0, 0.0), none, 24), ScrollVerdict::Swallow);
        // Within the timeout, a stray event is still the gesture's.
        assert_eq!(
            s.momentum(MomentumPhase::None, (1.0, 0.0), 24 + 150),
            ScrollVerdict::Swallow
        );
        assert_eq!(s.seen.len(), 5);
        // Past it, the gate lets go.
        assert_eq!(
            s.momentum(MomentumPhase::None, (1.0, 0.0), 174 + 151),
            ScrollVerdict::Pass
        );
        assert_eq!(s.pad(Changed, (4.0, 0.0), none, 400), ScrollVerdict::Pass);
        assert_eq!(s.seen.len(), 5);
    }

    #[test]
    fn a_swipe_that_ends_before_settling_goes_by_its_axis() {
        let mut s = Swipe::new();
        let o = Modifiers::OPTION;
        assert_eq!(s.pad(Began, (2.0, 0.0), o, 0), ScrollVerdict::Hold);
        assert_eq!(s.pad(Ended, (0.0, 0.0), o, 8), ScrollVerdict::Swallow);
        assert_eq!(s.seen.len(), 2);
        let mut s = Swipe::new();
        assert_eq!(s.pad(Began, (0.0, 0.0), o, 0), ScrollVerdict::Hold);
        assert_eq!(s.pad(Ended, (0.0, 0.0), o, 8), ScrollVerdict::GiveBack);
        assert!(s.seen.is_empty());
    }

    #[test]
    fn a_wheel_notch_with_the_modifier_on_a_scrolling_display_is_swallowed() {
        let mut s = Swipe::new();
        let at = CGPoint::new(10.0, 10.0);
        let notch = |s: &mut Swipe, m, ms| {
            s.send(
                false,
                ScrollPhase::None,
                MomentumPhase::None,
                (0.0, -1.0),
                m,
                at,
                ms,
            )
        };
        assert_eq!(notch(&mut s, Modifiers::OPTION, 0), ScrollVerdict::Swallow);
        assert_eq!(s.seen.len(), 1);
        assert!(!s.seen[0].continuous);
        assert_eq!(s.seen[0].delta_y, -1.0);
        assert_eq!(notch(&mut s, Modifiers::default(), 1), ScrollVerdict::Pass);
        s.target.wheel_enabled = false;
        assert_eq!(notch(&mut s, Modifiers::OPTION, 2), ScrollVerdict::Pass);
        assert_eq!(s.seen.len(), 1);
    }

    #[test]
    fn a_scroll_tap_handle_hands_on_updates() {
        let handle = ScrollTapHandle::new(ScrollTapTarget::default());
        let mut cached = handle.get();
        let mut seen = handle.generation.load(Ordering::Acquire);
        handle.refresh(&mut cached, &mut seen);
        assert!(!cached.contains_point(CGPoint::new(1.0, 1.0)));
        handle.update(target());
        handle.refresh(&mut cached, &mut seen);
        assert_eq!(cached, target());
        assert!(cached.contains_point(CGPoint::new(0.0, 99.9)));
        assert!(!cached.contains_point(CGPoint::new(100.0, 50.0)));
        // Held by a writer, the tap keeps its copy rather than wait.
        let guard = handle.target.write().unwrap();
        handle.generation.fetch_add(1, Ordering::Release);
        let before = seen;
        handle.refresh(&mut cached, &mut seen);
        assert_eq!(seen, before);
        drop(guard);
        handle.refresh(&mut cached, &mut seen);
        assert_ne!(seen, before);
    }

    #[test]
    fn modifiers_contain_their_parts() {
        let os = Modifiers::OPTION.with(Modifiers::SHIFT);
        assert!(os.contains(Modifiers::OPTION));
        assert!(os.contains(os));
        assert!(!Modifiers::OPTION.contains(os));
        assert!(!Modifiers::default().contains(Modifiers::OPTION));
    }

    #[test]
    fn a_release_within_the_slop_is_a_click_and_beyond_it_a_drag() {
        let mut t = ClickTracker::new(Box::new(|m| m.contains(Modifiers::OPTION)));
        let p = |x| CGPoint::new(x, 10.0);
        assert_eq!(
            t.on(CGEventType::LeftMouseDown, p(0.0), 0),
            Some(Click::Down(p(0.0)))
        );
        assert_eq!(t.on(CGEventType::LeftMouseDragged, p(2.0), 0), None);
        assert_eq!(
            t.on(CGEventType::LeftMouseUp, p(DRAG_SLOP), 0),
            Some(Click::Up {
                at: p(DRAG_SLOP),
                dragged: false
            })
        );
        // Beyond it and back again is still a drag.
        t.on(CGEventType::LeftMouseDown, p(0.0), 0);
        t.on(CGEventType::LeftMouseDragged, p(3.5), 0);
        assert_eq!(
            t.on(CGEventType::LeftMouseUp, p(0.0), 0),
            Some(Click::Up {
                at: p(0.0),
                dragged: true
            })
        );
        // A release far off with no drag event in between.
        t.on(CGEventType::LeftMouseDown, p(0.0), 0);
        assert_eq!(
            t.on(CGEventType::LeftMouseUp, p(10.0), 0),
            Some(Click::Up {
                at: p(10.0),
                dragged: true
            })
        );
        // A release with no press seen, and presses with the modifier, go unreported.
        assert_eq!(t.on(CGEventType::LeftMouseUp, p(0.0), 0), None);
        assert_eq!(t.on(CGEventType::LeftMouseDown, p(0.0), OPTION), None);
        assert_eq!(t.on(CGEventType::LeftMouseUp, p(0.0), OPTION), None);
        assert_eq!(t.on(CGEventType::RightMouseDown, p(0.0), 0), None);
    }

    use ScrollPhase::{Cancelled, MayBegin};

    /// Swallowed until it settles horizontal at the third event.
    fn swipe_on(s: &mut Swipe, ms: u64) {
        let o = Modifiers::OPTION;
        assert_eq!(s.pad(Began, (1.0, 0.0), o, ms), ScrollVerdict::Hold);
        assert_eq!(s.pad(Changed, (1.0, 0.0), o, ms + 8), ScrollVerdict::Hold);
        assert_eq!(
            s.pad(Changed, (1.0, 0.0), o, ms + 16),
            ScrollVerdict::Swallow
        );
    }

    #[test]
    fn a_tap_off_mid_swipe_cancels_it_and_drains_the_rest() {
        let mut s = Swipe::new();
        swipe_on(&mut s, 0);
        let now = s.start + Duration::from_millis(20);
        let seen = &mut s.seen;
        assert!(!s.gate.interrupted(now, &mut |e| seen.push(e)));
        let last = s.seen.last().unwrap();
        assert_eq!((last.phase, last.delta_x), (Cancelled, 0.0));
        assert_eq!(s.seen.len(), 4);
        // What is left of it, and its momentum, goes to no one.
        let none = Modifiers::default();
        assert_eq!(s.pad(Changed, (4.0, 0.0), none, 30), ScrollVerdict::Swallow);
        assert_eq!(s.pad(Ended, (0.0, 0.0), none, 40), ScrollVerdict::Swallow);
        assert_eq!(
            s.momentum(MomentumPhase::Continue, (3.0, 0.0), 100),
            ScrollVerdict::Swallow
        );
        assert_eq!(
            s.momentum(MomentumPhase::End, (0.0, 0.0), 200),
            ScrollVerdict::Swallow
        );
        assert_eq!(s.seen.len(), 4);
        assert_eq!(s.pad(Changed, (4.0, 0.0), none, 210), ScrollVerdict::Pass);
    }

    #[test]
    fn a_drain_ends_after_a_quiet_spell_or_at_a_new_gesture() {
        let mut s = Swipe::new();
        swipe_on(&mut s, 0);
        s.gate
            .interrupted(s.start + Duration::from_millis(20), &mut |_| {});
        let none = Modifiers::default();
        assert_eq!(s.pad(Changed, (4.0, 0.0), none, 30), ScrollVerdict::Swallow);
        assert_eq!(s.pad(Changed, (4.0, 0.0), none, 200), ScrollVerdict::Pass);
        // A new swipe of the app's starts right away.
        let mut s = Swipe::new();
        swipe_on(&mut s, 0);
        s.gate
            .interrupted(s.start + Duration::from_millis(20), &mut |_| {});
        assert_eq!(s.pad(Began, (4.0, 0.0), none, 30), ScrollVerdict::Pass);
        let mut s = Swipe::new();
        swipe_on(&mut s, 0);
        s.gate
            .interrupted(s.start + Duration::from_millis(20), &mut |_| {});
        assert_eq!(s.pad(MayBegin, (0.0, 0.0), none, 30), ScrollVerdict::Pass);
    }

    #[test]
    fn a_tap_off_while_deciding_hands_the_held_events_back() {
        let mut s = Swipe::new();
        let o = Modifiers::OPTION;
        assert_eq!(s.pad(Began, (1.0, 0.0), o, 0), ScrollVerdict::Hold);
        assert!(s.gate.interrupted(s.start, &mut |_| {}));
        assert!(s.seen.is_empty());
        // The rest of it is the app's.
        assert_eq!(s.pad(Changed, (9.0, 0.0), o, 8), ScrollVerdict::Pass);
        assert_eq!(s.pad(Ended, (0.0, 0.0), o, 16), ScrollVerdict::Pass);
        assert!(s.seen.is_empty());
    }

    #[test]
    fn a_new_swipe_before_the_last_one_ended_cancels_it() {
        let mut s = Swipe::new();
        swipe_on(&mut s, 0);
        assert_eq!(
            s.pad(Began, (1.0, 0.0), Modifiers::OPTION, 30),
            ScrollVerdict::Hold
        );
        assert_eq!(s.seen.len(), 4);
        assert_eq!(s.seen[3].phase, Cancelled);
        // One that did end gets no second end.
        let mut s = Swipe::new();
        swipe_on(&mut s, 0);
        s.pad(Ended, (0.0, 0.0), Modifiers::default(), 20);
        s.pad(Began, (1.0, 0.0), Modifiers::OPTION, 30);
        assert!(s.seen.iter().all(|e| e.phase != Cancelled));
    }

    #[test]
    fn held_copies_belong_to_one_deciding() {
        let mut s = Swipe::new();
        let mut held = HeldEvents::new();
        let o = Modifiers::OPTION;
        let mut n = 0;
        let mut step = |s: &mut Swipe, held: &mut HeldEvents<u32>, v: ScrollVerdict| {
            n += 1;
            let k = n;
            held.settle(&s.gate, &v, || Some(k))
        };
        let v = s.pad(Began, (1.0, 0.0), o, 0);
        step(&mut s, &mut held, v);
        // A wheel notch in between, swallowed or passed, leaves them be.
        let at = CGPoint::new(50.0, 50.0);
        let none = MomentumPhase::None;
        let v = s.send(false, ScrollPhase::None, none, (0.0, 1.0), o, at, 1);
        assert_eq!(v, ScrollVerdict::Swallow);
        step(&mut s, &mut held, v);
        let v = s.send(
            false,
            ScrollPhase::None,
            none,
            (0.0, 1.0),
            Modifiers::default(),
            at,
            2,
        );
        assert_eq!(v, ScrollVerdict::Pass);
        step(&mut s, &mut held, v);
        assert_eq!(held.events, [1]);
        // A new Began drops them: a vertical one gives back only its own.
        let v = s.pad(Began, (0.0, 2.0), o, 3);
        step(&mut s, &mut held, v);
        assert_eq!(held.events, [4]);
        let v = s.pad(Changed, (0.0, 20.0), o, 4);
        assert_eq!(v, ScrollVerdict::GiveBack);
        assert_eq!(step(&mut s, &mut held, v), [4]);
        assert!(held.events.is_empty());
        // Replaced by a Began that settles at once, nothing is left.
        let v = s.pad(Began, (0.0, 2.0), o, 10);
        step(&mut s, &mut held, v);
        let v = s.pad(Began, (0.0, 20.0), o, 11);
        assert_eq!(step(&mut s, &mut held, v), Vec::<u32>::new());
    }

    #[test]
    fn a_touch_with_the_modifier_is_held_with_its_gesture() {
        let o = Modifiers::OPTION;
        let none = Modifiers::default();
        // Gone horizontal: the handler sees it from its Began.
        let mut s = Swipe::new();
        assert_eq!(s.pad(MayBegin, (0.0, 0.0), o, 0), ScrollVerdict::Hold);
        assert_eq!(s.pad(Began, (4.0, 0.0), o, 8), ScrollVerdict::Hold);
        assert_eq!(s.pad(Changed, (8.0, 0.0), o, 16), ScrollVerdict::Swallow);
        assert_eq!(s.seen[0].phase, Began);
        assert!(s.seen.iter().all(|e| e.phase != MayBegin));
        // Vertical, or the modifier up by its Began: the app gets it all.
        let mut s = Swipe::new();
        s.pad(MayBegin, (0.0, 0.0), o, 0);
        assert_eq!(s.pad(Began, (0.0, 20.0), o, 8), ScrollVerdict::GiveBack);
        let mut s = Swipe::new();
        s.pad(MayBegin, (0.0, 0.0), o, 0);
        assert_eq!(s.pad(Began, (4.0, 0.0), none, 8), ScrollVerdict::GiveBack);
        assert_eq!(s.pad(Changed, (8.0, 0.0), o, 16), ScrollVerdict::Pass);
        // Only a touch.
        let mut s = Swipe::new();
        s.pad(MayBegin, (0.0, 0.0), o, 0);
        assert_eq!(s.pad(Cancelled, (0.0, 0.0), o, 8), ScrollVerdict::GiveBack);
        // Without the modifier, a touch passes.
        let mut s = Swipe::new();
        assert_eq!(s.pad(MayBegin, (0.0, 0.0), none, 0), ScrollVerdict::Pass);
        assert!(s.seen.is_empty());
    }

    #[test]
    fn a_new_touch_after_a_swipe_ends_its_momentum_window() {
        let mut s = Swipe::new();
        swipe_on(&mut s, 0);
        let none = Modifiers::default();
        assert_eq!(s.pad(Ended, (0.0, 0.0), none, 20), ScrollVerdict::Swallow);
        let seen = s.seen.len();
        // Another finger, without the modifier, within the 150 ms: the app's.
        assert_eq!(s.pad(MayBegin, (0.0, 0.0), none, 60), ScrollVerdict::Pass);
        assert_eq!(s.pad(Began, (3.0, 0.0), none, 70), ScrollVerdict::Pass);
        assert_eq!(s.pad(Changed, (3.0, 0.0), none, 80), ScrollVerdict::Pass);
        assert_eq!(s.seen.len(), seen);
    }

    #[test]
    fn a_slow_swipe_that_has_not_moved_waits_to_settle() {
        let mut s = Swipe::new();
        let o = Modifiers::OPTION;
        assert_eq!(s.pad(Began, (0.0, 0.0), o, 0), ScrollVerdict::Hold);
        for i in 1..6 {
            assert_eq!(s.pad(Changed, (0.0, 0.0), o, i), ScrollVerdict::Hold);
        }
        // Its first motion is sideways: it settles horizontal.
        assert_eq!(s.pad(Changed, (0.4, 0.0), o, 6), ScrollVerdict::Swallow);
        assert_eq!(s.seen.len(), 7);
        // One that never moves settles at the cap, as no swipe.
        let mut s = Swipe::new();
        s.pad(Began, (0.0, 0.0), o, 0);
        for i in 1..AXIS_LOCK_MAX_EVENTS - 1 {
            assert_eq!(s.pad(Changed, (0.0, 0.0), o, i.into()), ScrollVerdict::Hold);
        }
        assert_eq!(s.pad(Changed, (0.0, 0.0), o, 20), ScrollVerdict::GiveBack);
    }

    #[test]
    fn no_modifier_set_takes_nothing() {
        let mut s = Swipe::new();
        s.target.super_mod = Modifiers::default();
        let none = Modifiers::default();
        assert_eq!(s.pad(Began, (20.0, 0.0), none, 0), ScrollVerdict::Pass);
        assert_eq!(s.pad(MayBegin, (0.0, 0.0), none, 1), ScrollVerdict::Pass);
        let at = CGPoint::new(10.0, 10.0);
        let v = s.send(
            false,
            ScrollPhase::None,
            MomentumPhase::None,
            (0.0, 1.0),
            none,
            at,
            2,
        );
        assert_eq!(v, ScrollVerdict::Pass);
        assert!(s.seen.is_empty());
        assert!(Modifiers::default().is_empty() && !Modifiers::OPTION.is_empty());
    }

    #[test]
    fn a_release_lost_while_the_click_tap_was_off_ends_the_press() {
        let mut t = ClickTracker::new(Box::new(|_| false));
        let p = |x| CGPoint::new(x, 10.0);
        t.on(CGEventType::LeftMouseDown, p(0.0), 0);
        assert_eq!(t.recheck(true, Some(p(9.0))), None);
        t.on(CGEventType::LeftMouseDragged, p(2.0), 0);
        assert_eq!(
            t.recheck(false, None),
            Some(Click::Up {
                at: p(2.0),
                dragged: true
            })
        );
        assert_eq!(t.recheck(false, Some(p(9.0))), None);
        assert_eq!(t.on(CGEventType::LeftMouseUp, p(2.0), 0), None);
        t.on(CGEventType::LeftMouseDown, p(0.0), 0);
        assert_eq!(
            t.recheck(false, Some(p(7.0))),
            Some(Click::Up {
                at: p(7.0),
                dragged: true
            })
        );
    }
}
