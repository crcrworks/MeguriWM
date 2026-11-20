//! Tap callbacks run on the run loop of the thread that installed them. The key and
//! drag taps decide at once whether to swallow the event, so they must not block (no
//! AX, no IPC, no WindowServer calls: WindowServer waits for the tap). Taps live for
//! the rest of the process and fail without Accessibility (or Input Monitoring) access.

use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, CGPoint, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventTapProxy, CGEventType,
};
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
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
}
