//! Every Accessibility call is a blocking IPC into the app, so each app gets its own
//! thread and a hung app only stalls that thread; the core never calls AX.

use super::runloop::{Mailbox, Waker};
use crate::core::Inbox;
use meguri_core::{Event, Pid, Rect, WindowId};
use meguri_sys::{
    ax::{self, AXObserver, AXUIElement, AxError, Element, Observer, attr, notification},
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CFRunLoop, CFString, CGPoint, CGSize};
use std::{
    collections::HashMap,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const MESSAGING_TIMEOUT: f32 = 1.0;
/// Freshly launched apps refuse registration until their AX server is up.
const RETRY_FIRST: Duration = Duration::from_millis(20);
const RETRY_MAX: Duration = Duration::from_secs(1);
const RETRY_GIVE_UP: Duration = Duration::from_secs(5);

enum Command {
    Rescan,
    ReadFocus,
    Raise(WindowId),
    Resize(WindowId, Rect),
    Close(WindowId),
    Stop,
}

/// Dropping it does not stop the thread; call [`stop`].
///
/// [`stop`]: AppHandle::stop
pub struct AppHandle {
    generation: u64,
    mailbox: Arc<Mailbox<Command>>,
    stopping: Arc<AtomicBool>,
}

impl AppHandle {
    /// Every event the thread sends carries `generation`, so the core can drop events
    /// from an observer it has replaced.
    pub fn spawn(pid: Pid, generation: u64, sink: Arc<Inbox>) -> std::io::Result<Self> {
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let stopping = Arc::new(AtomicBool::new(false));
        let flag = stopping.clone();
        thread::Builder::new()
            .name(format!("meguri-ax-{pid}"))
            .spawn(move || run(pid, generation, sink, flag, ready_tx))?;
        let mailbox = ready_rx
            .recv()
            .map_err(|_| std::io::Error::other("app thread exited during setup"))?;
        Ok(Self {
            generation,
            mailbox,
            stopping,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// After a Space switch: `AXWindows` only lists windows on the active Spaces.
    pub fn rescan(&self) {
        self.mailbox.send(Command::Rescan);
    }

    /// Reports `FocusedWindowChanged` also when it did not change: after the app is
    /// activated, the core's is the one it had when last in front until then.
    pub fn read_focus(&self) {
        self.mailbox.send(Command::ReadFocus);
    }

    /// AX `AXMain` + `AXRaise` (as yabai and rift do): within an app already in front,
    /// WindowServer's focus alone does not change its key window.
    pub fn raise(&self, id: WindowId) {
        self.mailbox.send(Command::Raise(id));
    }

    /// The window must already be at `frame`'s origin (moved by WindowServer).
    pub fn resize(&self, id: WindowId, frame: Rect) {
        self.mailbox.send(Command::Resize(id, frame));
    }

    /// Presses its close button (`AXCloseButton`), as a click on it does.
    pub fn close(&self, id: WindowId) {
        self.mailbox.send(Command::Close(id));
    }

    /// Does not wait: the thread may be blocked in an AX call for up to
    /// [`MESSAGING_TIMEOUT`].
    pub fn stop(self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.mailbox.send(Command::Stop);
    }
}

struct AppThread {
    /// The boxed state itself. Callbacks get this original pointer (not one derived
    /// from a later `&mut self`), so every access goes through the same provenance.
    this: *mut AppThread,
    pid: Pid,
    generation: u64,
    app: Element,
    observer: Option<Observer>,
    /// Apps may hand out several elements for one window, so several keys can map to
    /// the same id.
    windows: HashMap<Element, WindowId>,
    elements: HashMap<WindowId, Element>,
    sink: Arc<Inbox>,
    mailbox: Option<Arc<Mailbox<Command>>>,
    stopping: Arc<AtomicBool>,
}

fn run(
    pid: Pid,
    generation: u64,
    sink: Arc<Inbox>,
    stopping: Arc<AtomicBool>,
    ready: mpsc::SyncSender<Arc<Mailbox<Command>>>,
) {
    set_current_qos(Qos::UserInitiated);
    let state = Box::into_raw(Box::new(AppThread {
        this: std::ptr::null_mut(),
        pid,
        generation,
        app: Element::application(pid.0),
        observer: None,
        windows: HashMap::new(),
        elements: HashMap::new(),
        sink,
        mailbox: None,
        stopping,
    }));
    // SAFETY: `state` outlives the run loop below and the source is invalidated
    // before it is freed.
    let Some(waker) = (unsafe { Waker::install(state.cast(), perform) }) else {
        // SAFETY: never shared.
        drop(unsafe { Box::from_raw(state) });
        return;
    };
    let mailbox = Arc::new(Mailbox::new(waker));
    // SAFETY: no callback can run yet; this thread is the only user of `state`.
    unsafe {
        (*state).this = state;
        (*state).mailbox = Some(mailbox.clone());
    }
    if ready.send(mailbox.clone()).is_ok() {
        // SAFETY: as above; callbacks only start once the run loop runs.
        let started = guard(pid, || unsafe { (*state).start() });
        match started {
            Some(Ok(())) => CFRunLoop::run(),
            // SAFETY: as above.
            Some(Err(reason)) => unsafe {
                // A stopped observer was asked to go away; its failure is noise and
                // could land on a successor with the same pid.
                if !(*state).stopping.load(Ordering::Relaxed) {
                    (*state).send(Event::AppObservationFailed { pid, reason });
                }
            },
            None => {}
        }
    }
    mailbox.waker().invalidate();
    // SAFETY: the run loop has returned and the source is invalidated, so no
    // callback can observe `state` any more. Dropping it releases the observer.
    drop(unsafe { Box::from_raw(state) });
}

impl AppThread {
    fn send(&self, event: Event) {
        self.sink.app_event(self.pid, self.generation, event);
    }

    fn refcon(&self) -> *mut c_void {
        self.this.cast()
    }

    fn start(&mut self) -> Result<(), String> {
        let _ = self.app.set_messaging_timeout(MESSAGING_TIMEOUT);
        let observer = Observer::new(self.pid.0, on_notification)
            .map_err(|e| format!("AXObserverCreate: {e}"))?;
        let refcon = self.refcon();
        let app = self.app.clone();
        let stopping = self.stopping.clone();
        // SAFETY: `refcon` is this boxed state, which outlives the observer.
        retry(&stopping, || unsafe {
            observer.add(&app, notification::focused_window_changed(), refcon)
        })
        .map_err(|e| format!("register {}: {e}", notification::focused_window_changed()))?;
        // New windows only need it for their title observer.
        // SAFETY: as above.
        if let Err(e) = unsafe { observer.add(&app, notification::window_created(), refcon) } {
            warn(
                self.pid,
                format_args!("title changes of new windows unavailable: {e}"),
            );
        }
        observer.schedule_on_current_run_loop();
        self.observer = Some(observer);
        self.attach_all();
        let focused = match self.app.element(attr::focused_window()) {
            Ok(Some(element)) => element.window_id().map(WindowId),
            _ => None,
        };
        self.send(Event::AppObserved {
            pid: self.pid,
            focused,
        });
        Ok(())
    }

    /// A failure only loses title change notices; the windows are tracked from
    /// WindowServer.
    fn attach_all(&mut self) {
        match self.app.elements(attr::windows()) {
            Ok(elements) => {
                for element in elements {
                    self.attach(element);
                }
            }
            Err(e) => warn(self.pid, format_args!("read {}: {e}", attr::windows())),
        }
    }

    fn attach(&mut self, element: Element) -> Option<WindowId> {
        if self.windows.contains_key(&element) {
            return None;
        }
        let id = element.window_id().map(WindowId)?;
        let _ = element.set_messaging_timeout(MESSAGING_TIMEOUT);
        let refcon = self.refcon();
        if let Some(observer) = &self.observer {
            for name in [
                notification::title_changed(),
                notification::element_destroyed(),
            ] {
                // SAFETY: `refcon` is this boxed state, which outlives the observer.
                if let Err(e) = unsafe { observer.add(&element, name, refcon) } {
                    warn(self.pid, format_args!("window {id}: register {name}: {e}"));
                }
            }
        }
        // Read once per window as it is first seen, so a column of a tape is never laid
        // out narrower than the app goes. Most apps do not say; that is no error.
        if let Some(min) = element.minimum_size()
            && min.width > 0.0
        {
            self.sink
                .min_width(self.pid, self.generation, id, min.width);
        }
        self.elements.insert(id, element.clone());
        self.windows.insert(element, id);
        Some(id)
    }

    fn on_notification(&mut self, element: Element, name: &CFString) {
        if name == notification::window_created() {
            if let Some(id) = self.attach(element) {
                self.send(Event::WindowElementCreated(id));
            }
        } else if name == notification::focused_window_changed() {
            let id = element.window_id().map(WindowId);
            self.send(Event::FocusedWindowChanged { pid: self.pid, id });
        } else if name == notification::element_destroyed() {
            if let Some(id) = self.windows.remove(&element)
                && self.elements.get(&id) == Some(&element)
            {
                self.elements.remove(&id);
                self.send(Event::WindowElementDestroyed(id));
            }
        } else if name == notification::title_changed()
            && let Some(&id) = self.windows.get(&element)
        {
            self.send(Event::WindowTitleChanged(id));
        }
    }

    fn on_commands(&mut self) {
        let Some(mailbox) = self.mailbox.clone() else {
            return;
        };
        let mut resizes: Vec<(WindowId, Rect)> = Vec::new();
        let mut read_focus = false;
        let mut raise = None;
        let mut close = Vec::new();
        for command in mailbox.take() {
            match command {
                Command::Rescan => self.attach_all(),
                Command::ReadFocus => read_focus = true,
                Command::Raise(id) => raise = Some(id),
                Command::Close(id) => {
                    if !close.contains(&id) {
                        close.push(id);
                    }
                }
                Command::Resize(id, frame) => match resizes.iter_mut().find(|(w, _)| *w == id) {
                    Some(queued) => queued.1 = frame,
                    None => resizes.push((id, frame)),
                },
                Command::Stop => {
                    if let Some(run_loop) = CFRunLoop::current() {
                        run_loop.stop();
                    }
                    return;
                }
            }
        }
        if let Some(id) = raise {
            // An element the app has since replaced is invalid; look it up again once.
            if self.raise(id) == Err(AxError::INVALID_ELEMENT) {
                self.forget_element(id);
                let _ = self.raise(id);
            }
        }
        if read_focus {
            // Unread (the app does not answer), the core keeps waiting: its next
            // focus notice confirms the focus instead.
            if let Ok(element) = self.app.element(attr::focused_window()) {
                let id = element.and_then(|e| e.window_id()).map(WindowId);
                self.send(Event::FocusedWindowChanged { pid: self.pid, id });
            }
        }
        if !resizes.is_empty() {
            self.resize(&resizes);
        }
        for id in close {
            if self.close(id) == Err(AxError::INVALID_ELEMENT) {
                self.forget_element(id);
                let _ = self.close(id);
            }
        }
    }

    fn close(&mut self, id: WindowId) -> ax::Result<()> {
        if !self.elements.contains_key(&id) {
            self.attach_all();
        }
        let Some(element) = self.elements.get(&id) else {
            warn(
                self.pid,
                format_args!("window {id}: no AX element to close"),
            );
            return Ok(());
        };
        let result = element.close();
        if let Err(e) = result
            && e != AxError::INVALID_ELEMENT
        {
            warn(self.pid, format_args!("window {id}: close: {e}"));
        }
        result
    }

    /// The app fits a new size below the origin it has cached and
    /// keeps the frame on screen, but it has not seen the move WindowServer just
    /// made: a window grown after moving up would be cut at the bottom of the screen
    /// (examples/move_resize.rs, `tall`: every growing trial). So the position goes
    /// first, set to where the window already is: nothing changes on screen, and the
    /// app's cache is current.
    ///
    /// AXEnhancedUserInterface (turned on by assistive apps) makes some apps animate
    /// every resize, so it is off while sizes are set (yabai, rift).
    fn resize(&mut self, resizes: &[(WindowId, Rect)]) {
        let eui = attr::enhanced_user_interface();
        let restore =
            matches!(self.app.bool(eui), Ok(Some(true))) && self.app.set_bool(eui, false).is_ok();
        for &(id, frame) in resizes {
            if self.set_frame(id, frame) == Err(AxError::INVALID_ELEMENT) {
                self.forget_element(id);
                let _ = self.set_frame(id, frame);
            }
            self.sink.resized(self.pid, self.generation, id, frame);
        }
        if restore && let Err(e) = self.app.set_bool(eui, true) {
            warn(self.pid, format_args!("restore {eui}: {e}"));
        }
    }

    fn set_frame(&mut self, id: WindowId, frame: Rect) -> ax::Result<()> {
        if !self.elements.contains_key(&id) {
            // Created before the observer, or on a Space AX did not list yet.
            self.attach_all();
        }
        let Some(element) = self.elements.get(&id) else {
            warn(
                self.pid,
                format_args!("window {id}: no AX element to resize"),
            );
            return Ok(());
        };
        let pid = self.pid;
        let check = |name: &CFString, result: ax::Result<()>| {
            if let Err(e) = result
                && e != AxError::INVALID_ELEMENT
            {
                warn(pid, format_args!("window {id}: set {name}: {e}"));
            }
            result
        };
        check(
            attr::position(),
            element.set_position(CGPoint::new(frame.origin.x, frame.origin.y)),
        )?;
        let size = CGSize::new(frame.size.width, frame.size.height);
        check(attr::size(), element.set_size(size))?;
        // A window reaching to or past the bottom of the screen (grown while the menu
        // bar was hidden, then put back below it) keeps its size when told to shrink
        // a little: AppKit and Electron apps alike, until it shrinks far enough. Told
        // to shrink further first, then to grow back, it takes the size.
        if let Some(kept) = element.size()
            && let Some(step) = shrink_step(size, kept)
        {
            check(attr::size(), element.set_size(step))?;
            check(attr::size(), element.set_size(size))?;
        }
        Ok(())
    }

    fn raise(&mut self, id: WindowId) -> ax::Result<()> {
        if !self.elements.contains_key(&id) {
            self.attach_all();
        }
        let Some(element) = self.elements.get(&id) else {
            warn(
                self.pid,
                format_args!("window {id}: no AX element to raise"),
            );
            return Ok(());
        };
        // Not every app lets it be set; the raise still makes it key.
        let _ = element.set_bool(attr::main(), true);
        let result = element.perform(ax::action::raise());
        if let Err(e) = result
            && e != AxError::INVALID_ELEMENT
        {
            warn(
                self.pid,
                format_args!("window {id}: {}: {e}", ax::action::raise()),
            );
        }
        result
    }

    fn forget_element(&mut self, id: WindowId) {
        if let Some(element) = self.elements.remove(&id) {
            self.windows.remove(&element);
        }
    }
}

fn retry(stopping: &AtomicBool, mut f: impl FnMut() -> ax::Result<()>) -> ax::Result<()> {
    let begin = Instant::now();
    let mut delay = RETRY_FIRST;
    loop {
        match f() {
            Ok(()) => return Ok(()),
            Err(e @ AxError::API_DISABLED) => return Err(e),
            Err(e) if stopping.load(Ordering::Relaxed) || begin.elapsed() >= RETRY_GIVE_UP => {
                return Err(e);
            }
            Err(_) => {
                thread::sleep(delay);
                delay = (delay * 2).min(RETRY_MAX);
            }
        }
    }
}

/// A panic must never unwind into CoreFoundation.
fn guard<R>(pid: Pid, f: impl FnOnce() -> R) -> Option<R> {
    let result = catch_unwind(AssertUnwindSafe(f));
    if result.is_err() {
        warn(pid, format_args!("panic in app thread; event dropped"));
    }
    result.ok()
}

fn warn(pid: Pid, message: std::fmt::Arguments<'_>) {
    eprintln!("meguriwm: app {pid}: {message}");
}

unsafe extern "C-unwind" fn on_notification(
    _observer: NonNull<AXObserver>,
    element: NonNull<AXUIElement>,
    name: NonNull<CFString>,
    refcon: *mut c_void,
) {
    // SAFETY: `refcon` is the boxed `AppThread`, alive while the run loop runs, and
    // callbacks of one run loop never overlap.
    let state = unsafe { &mut *refcon.cast::<AppThread>() };
    // SAFETY: AX passes live objects for the duration of the callback.
    let (element, name) = unsafe { (Element::retain(element), name.as_ref()) };
    let pid = state.pid;
    guard(pid, || state.on_notification(element, name));
}

unsafe extern "C-unwind" fn perform(info: *mut c_void) {
    // SAFETY: as for `on_notification`; `info` is the same boxed state.
    let state = unsafe { &mut *info.cast::<AppThread>() };
    let pid = state.pid;
    guard(pid, || state.on_commands());
}

/// A size to shrink to before `asked` when the app `kept` its window larger than
/// that: half of it on every edge kept too long, far enough for any app tried. `None`
/// when it took the size (to a point, as apps round).
fn shrink_step(asked: CGSize, kept: CGSize) -> Option<CGSize> {
    const SLACK: f64 = 1.0;
    let step = |asked: f64, kept: f64| {
        if kept > asked + SLACK {
            (asked / 2.0).floor()
        } else {
            asked
        }
    };
    let s = CGSize::new(
        step(asked.width, kept.width),
        step(asked.height, kept.height),
    );
    (s.width != asked.width || s.height != asked.height).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_taken_needs_no_step() {
        let asked = CGSize::new(1407.0, 1387.0);
        assert_eq!(shrink_step(asked, asked), None);
        assert_eq!(shrink_step(asked, CGSize::new(1407.0, 1386.0)), None);
        assert_eq!(shrink_step(asked, CGSize::new(1407.5, 1388.0)), None);
    }

    #[test]
    fn a_window_kept_taller_shrinks_by_half_first() {
        let asked = CGSize::new(1407.0, 1387.0);
        let kept = CGSize::new(1407.0, 1417.0);
        assert_eq!(shrink_step(asked, kept), Some(CGSize::new(1407.0, 693.0)));
    }

    #[test]
    fn each_edge_kept_too_long_steps() {
        let asked = CGSize::new(1000.0, 800.0);
        let kept = CGSize::new(1100.0, 900.0);
        assert_eq!(shrink_step(asked, kept), Some(CGSize::new(500.0, 400.0)));
    }
}
