//! One `CADisplayLink`, of the screen with the highest refresh rate, serves every
//! display: motions are computed from the time, so a slower display only drops frames.
//!
//! Each frame is sent half a frame after the vertical blank the link calls after. Sent
//! at once, the transforms Dock commits came 0.2 ms after the blank: past
//! WindowServer's decision at each blank whether the display changed, and before its
//! update about 0.6 ms later, so every other frame was never shown (30 fps on a 60 Hz
//! display, 72 on a 144 Hz one; `docs/development/animation.md`). A screen recording
//! hid this: WindowServer then updates the display at every blank.
//!
//! A run loop timer fires too late for this (2.5 to 3.3 ms on average, up to 4.2:
//! past the next blank at 144 Hz), so a strict dispatch timer runs on a queue of its
//! own and only signals the run loop.

use crate::observe::runloop::Waker;
use meguri_sys::timer::StrictTimer;
use objc2::{
    AllocAnyThread, DefinedClass, define_class, msg_send, rc::Retained, runtime::NSObject, sel,
};
use objc2_app_kit::NSScreen;
use objc2_foundation::{MainThreadMarker, NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{CACurrentMediaTime, CADisplayLink, CAFrameRateRange};
use std::{
    cell::{Cell, OnceCell},
    ffi::c_void,
    sync::Arc,
    time::{Duration, Instant},
};

pub type Tick = unsafe fn(info: *mut c_void, at: Instant);

const PHASE: f64 = 0.5;

pub struct Screen {
    screen: Retained<NSScreen>,
    fps: isize,
}

// SAFETY: off the main thread only `displayLinkWithTarget:selector:` is called on the
// screen, as PoC 4 did from its frame thread, and it is released there (the core
// thread drops it after installing the clock); retain and release are thread-safe,
// and AppKit keeps its own reference to every screen.
unsafe impl Send for Screen {}

impl Screen {
    pub fn fastest(mtm: MainThreadMarker) -> Option<Self> {
        NSScreen::screens(mtm)
            .iter()
            .max_by_key(|s| s.maximumFramesPerSecond())
            .map(|screen| Self {
                fps: screen.maximumFramesPerSecond(),
                screen,
            })
    }
}

struct Target {
    info: *mut c_void,
    tick: Tick,
    pacer: OnceCell<Pacer>,
    due: Cell<Option<Instant>>,
}

struct Pacer {
    timer: StrictTimer,
    waker: Arc<Waker>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class does not
    // implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "MeguriFrameTarget"]
    #[ivars = Target]
    struct FrameTarget;

    impl FrameTarget {
        #[unsafe(method(tick:))]
        fn tick(&self, link: &CADisplayLink) {
            // When the frame reaches the display, in the clock of Instant:
            // CACurrentMediaTime and Instant both count mach absolute time.
            let now = CACurrentMediaTime();
            let ahead = finite_or_zero(link.targetTimestamp() - now).clamp(0.0, 0.1);
            let at = Instant::now() + Duration::from_secs_f64(ahead);
            let target = self.ivars();
            let Some(pacer) = target.pacer.get() else {
                // SAFETY: `info` is valid while the link can fire (`Clock::install`).
                unsafe { (target.tick)(target.info, at) };
                return;
            };
            // From the blank the link calls after: a link the core thread held back
            // past that point sends at once (a frame it calls for anew replaces the
            // one waiting).
            let frame = finite_or_zero(link.targetTimestamp() - link.timestamp()).clamp(0.0, 0.1);
            let since = finite_or_zero(now - link.timestamp()).max(0.0);
            target.due.set(Some(at));
            pacer
                .timer
                .arm(Duration::from_secs_f64((frame * PHASE - since).max(0.0)));
        }
    }
);

fn finite_or_zero(seconds: f64) -> f64 {
    if seconds.is_finite() { seconds } else { 0.0 }
}

unsafe extern "C-unwind" fn perform(info: *mut c_void) {
    // SAFETY: the waker's `info` is the clock's frame target, alive while the waker's
    // source can run (`Clock::install`, `Clock::drop`).
    let target = unsafe { &*info.cast::<FrameTarget>() }.ivars();
    if let Some(at) = target.due.take() {
        // SAFETY: `info` is valid while the source can run, as while the link can.
        unsafe { (target.tick)(target.info, at) };
    }
}

pub struct Clock {
    link: Retained<CADisplayLink>,
    /// The waker's `info`, kept until the clock invalidates it.
    target: Retained<FrameTarget>,
    running: Cell<bool>,
}

impl Clock {
    /// # Safety
    /// `info` must stay valid while the run loop can still fire the link.
    pub unsafe fn install(screen: &Screen, info: *mut c_void, tick: Tick) -> Self {
        let target = FrameTarget::alloc().set_ivars(Target {
            info,
            tick,
            pacer: OnceCell::new(),
            due: Cell::new(None),
        });
        // SAFETY: NSObject's designated initializer.
        let target: Retained<FrameTarget> = unsafe { msg_send![super(target), init] };
        // SAFETY: the clock keeps `target` and invalidates the waker when dropped.
        let waker = unsafe { Waker::install(Retained::as_ptr(&target).cast_mut().cast(), perform) };
        let pacer = waker.map(Arc::new).and_then(|waker| {
            match StrictTimer::new(c"meguriwm.frame", waker.clone(), |w| w.wake()) {
                Some(timer) => Some(Pacer { timer, waker }),
                None => {
                    waker.invalidate();
                    None
                }
            }
        });
        match pacer {
            Some(pacer) => {
                let _ = target.ivars().pacer.set(pacer);
            }
            None => eprintln!(
                "meguriwm: could not create the frame timer; frames are sent as the display link calls, and WindowServer may show every other one"
            ),
        }
        // SAFETY: `target` implements `tick:` with the signature the link calls.
        let link = unsafe {
            screen
                .screen
                .displayLinkWithTarget_selector(&target, sel!(tick:))
        };
        link.setPaused(true);
        let fps = screen.fps as f32;
        link.setPreferredFrameRateRange(CAFrameRateRange {
            minimum: fps,
            maximum: fps,
            preferred: fps,
        });
        // SAFETY: the run loop of the current thread, which the link then fires on;
        // the mode is a Foundation constant.
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::currentRunLoop(), NSRunLoopCommonModes) };
        Self {
            link,
            target,
            running: Cell::new(false),
        }
    }

    /// Only the thread that installed it may call this.
    pub fn run(&self, on: bool) {
        if self.running.replace(on) != on {
            self.link.setPaused(!on);
            if !on {
                let target = self.target.ivars();
                target.due.set(None);
                if let Some(pacer) = target.pacer.get() {
                    pacer.timer.disarm();
                }
            }
        }
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        self.link.invalidate();
        if let Some(pacer) = self.target.ivars().pacer.get() {
            pacer.timer.disarm();
            pacer.waker.invalidate();
        }
    }
}
