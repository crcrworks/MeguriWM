//! The frame clock of animations: a `CADisplayLink` of one screen
//! (`NSScreen.displayLinkWithTarget:selector:`, macOS 14+), on the core thread's run
//! loop. PoC 4 ran it this way, on a thread of its own at user-interactive QoS, and
//! it missed no frame at 144 Hz under load (`docs/research/probes/poc1b/dl_thread.m`).
//! It runs only while windows move.
//!
//! One link serves every display, from the screen with the highest refresh rate,
//! chosen at start; motions are computed from the time, so a window on a slower
//! display still moves at the right speed, only with frames it may not show.

use objc2::{
    AllocAnyThread, DefinedClass, define_class, msg_send, rc::Retained, runtime::NSObject, sel,
};
use objc2_app_kit::NSScreen;
use objc2_foundation::{MainThreadMarker, NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{CACurrentMediaTime, CADisplayLink, CAFrameRateRange};
use std::{
    cell::Cell,
    ffi::c_void,
    time::{Duration, Instant},
};

/// Called on the core thread for every display frame, with when it will be shown.
pub type Tick = unsafe fn(info: *mut c_void, at: Instant);

/// The screen to take frames from, chosen on the main thread.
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
    /// The screen with the highest refresh rate.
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
            let ahead = link.targetTimestamp() - CACurrentMediaTime();
            let ahead = if ahead.is_finite() { ahead.clamp(0.0, 0.1) } else { 0.0 };
            let at = Instant::now() + Duration::from_secs_f64(ahead);
            let target = self.ivars();
            // SAFETY: `info` is valid while the link can fire (`Clock::install`).
            unsafe { (target.tick)(target.info, at) };
        }
    }
);

/// A display link on the current thread's run loop, paused until [`Clock::run`].
pub struct Clock {
    link: Retained<CADisplayLink>,
    running: Cell<bool>,
}

impl Clock {
    /// Adds a display link of `screen` to the current thread's run loop, which calls
    /// `tick(info, at)` on this thread while it runs.
    ///
    /// # Safety
    /// `info` must stay valid while the run loop can still fire the link.
    pub unsafe fn install(screen: &Screen, info: *mut c_void, tick: Tick) -> Self {
        let target = FrameTarget::alloc().set_ivars(Target { info, tick });
        // SAFETY: NSObject's designated initializer.
        let target: Retained<FrameTarget> = unsafe { msg_send![super(target), init] };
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
            running: Cell::new(false),
        }
    }

    /// Runs or pauses the link. Only the thread that installed it may call this.
    pub fn run(&self, on: bool) {
        if self.running.replace(on) != on {
            self.link.setPaused(!on);
        }
    }
}
