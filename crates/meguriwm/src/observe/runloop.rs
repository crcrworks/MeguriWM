//! Cross-thread wakeups for threads that sit in `CFRunLoopRun`.

use objc2_core_foundation::{
    CFAbsoluteTimeGetCurrent, CFRetained, CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext,
    CFRunLoopTimer, CFRunLoopTimerContext, kCFRunLoopCommonModes,
};
use std::{ffi::c_void, sync::Mutex, time::Duration};

pub type Perform = unsafe extern "C-unwind" fn(info: *mut c_void);
pub type Fire = unsafe extern "C-unwind" fn(timer: *mut CFRunLoopTimer, info: *mut c_void);

pub struct Waker {
    source: CFRetained<CFRunLoopSource>,
    run_loop: CFRetained<CFRunLoop>,
}

// SAFETY: only CFRunLoopSourceSignal, CFRunLoopWakeUp and CFRunLoopStop are called
// from other threads, and CoreFoundation documents all three as thread-safe.
unsafe impl Send for Waker {}
// SAFETY: see above.
unsafe impl Sync for Waker {}

impl Waker {
    /// Adds a source to the current thread's run loop that calls `perform(info)` on this
    /// thread after [`Waker::wake`].
    ///
    /// # Safety
    /// `info` must stay valid while the run loop can still run the source.
    pub unsafe fn install(info: *mut c_void, perform: Perform) -> Option<Self> {
        let run_loop = CFRunLoop::current()?;
        let mut context = CFRunLoopSourceContext {
            version: 0,
            info,
            retain: None,
            release: None,
            copyDescription: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(perform),
        };
        // SAFETY: CFRunLoopSourceCreate copies the context; `info` validity is the
        // caller's contract.
        let source = unsafe { CFRunLoopSource::new(None, 0, &mut context) }?;
        // SAFETY: live run loop and source; the mode is a CF constant.
        unsafe { run_loop.add_source(Some(&source), kCFRunLoopCommonModes) };
        Some(Self { source, run_loop })
    }

    pub fn wake(&self) {
        self.source.signal();
        self.run_loop.wake_up();
    }

    /// Detaches the source so `perform` can no longer run, even if the run loop is
    /// entered again. Later [`Waker::wake`] calls become no-ops.
    pub fn invalidate(&self) {
        self.source.invalidate();
    }
}

/// A queue drained on the thread that installed its [`Waker`]. Senders only signal
/// the run loop when the queue goes from empty to non-empty, so a burst of messages
/// costs one wakeup.
pub struct Mailbox<T> {
    queue: Mutex<Vec<T>>,
    waker: Waker,
}

impl<T> Mailbox<T> {
    pub fn new(waker: Waker) -> Self {
        Self {
            queue: Mutex::new(Vec::new()),
            waker,
        }
    }

    pub fn send(&self, message: T) {
        let was_empty = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            queue.push(message);
            queue.len() == 1
        };
        if was_empty {
            self.waker.wake();
        }
    }

    /// Takes everything queued so far. Called from the run-loop thread.
    pub fn take(&self) -> Vec<T> {
        std::mem::take(&mut *self.queue.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Moves the queued messages into `buffer`, which must be empty, and leaves the
    /// queue `buffer`'s allocation: a steady stream of messages (a frame's reply per
    /// display frame) then allocates nothing.
    pub fn take_into(&self, buffer: &mut Vec<T>) {
        debug_assert!(buffer.is_empty());
        std::mem::swap(
            &mut *self.queue.lock().unwrap_or_else(|e| e.into_inner()),
            buffer,
        );
    }

    pub fn waker(&self) -> &Waker {
        &self.waker
    }
}

/// A re-armable one-shot timer on the run loop of the thread that installed it. Only
/// that thread may arm it.
pub struct Timer(CFRetained<CFRunLoopTimer>);

/// Seconds far enough ahead that an unarmed timer never fires in practice.
const IDLE: f64 = 1.0e9;

impl Timer {
    /// # Safety
    /// `info` must stay valid while the run loop can still fire the timer.
    pub unsafe fn install(info: *mut c_void, fire: Fire) -> Option<Self> {
        let run_loop = CFRunLoop::current()?;
        let mut context = CFRunLoopTimerContext {
            version: 0,
            info,
            retain: None,
            release: None,
            copyDescription: None,
        };
        // Repeating with a huge interval, so firing never invalidates it; `arm`
        // moves the next fire date forward when needed.
        // SAFETY: CFRunLoopTimerCreate copies the context; `info` is the caller's
        // contract.
        let timer = unsafe {
            CFRunLoopTimer::new(
                None,
                CFAbsoluteTimeGetCurrent() + IDLE,
                IDLE,
                0,
                0,
                Some(fire),
                &mut context,
            )
        }?;
        // SAFETY: live run loop and timer; the mode is a CF constant.
        unsafe { run_loop.add_timer(Some(&timer), kCFRunLoopCommonModes) };
        Some(Self(timer))
    }

    /// Fires once, `after` from now. Re-arming replaces the previous date.
    pub fn arm(&self, after: Duration) {
        self.0
            .set_next_fire_date(CFAbsoluteTimeGetCurrent() + after.as_secs_f64());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::kCFRunLoopDefaultMode;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    unsafe extern "C-unwind" fn count(info: *mut c_void) {
        // SAFETY: the tests pass a live AtomicUsize.
        unsafe { &*info.cast::<AtomicUsize>() }.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C-unwind" fn count_fire(_timer: *mut CFRunLoopTimer, info: *mut c_void) {
        // SAFETY: as above.
        unsafe { count(info) };
    }

    fn spin(seconds: f64) {
        // SAFETY: reading a CF constant.
        let mode = unsafe { kCFRunLoopDefaultMode };
        CFRunLoop::run_in_mode(mode, seconds, false);
    }

    #[test]
    fn a_burst_wakes_once_and_invalidation_stops_delivery() {
        let performs = AtomicUsize::new(0);
        let info = (&performs as *const AtomicUsize).cast_mut().cast();
        // SAFETY: `performs` outlives every run of this thread's run loop below.
        let mailbox = Arc::new(Mailbox::new(
            unsafe { Waker::install(info, count) }.unwrap(),
        ));
        let sender = mailbox.clone();
        std::thread::spawn(move || (0..100).for_each(|i| sender.send(i)))
            .join()
            .unwrap();
        spin(0.05);
        assert_eq!(performs.load(Ordering::SeqCst), 1);
        assert_eq!(mailbox.take(), (0..100).collect::<Vec<_>>());
        mailbox.send(100);
        spin(0.05);
        assert_eq!(performs.load(Ordering::SeqCst), 2);
        mailbox.take();
        mailbox.waker().invalidate();
        mailbox.send(101);
        spin(0.05);
        assert_eq!(performs.load(Ordering::SeqCst), 2);
        assert_eq!(mailbox.take(), vec![101], "messages still queue");
    }

    #[test]
    fn taking_into_a_buffer_hands_its_allocation_to_the_queue() {
        let performs = AtomicUsize::new(0);
        let info = (&performs as *const AtomicUsize).cast_mut().cast();
        // SAFETY: `performs` outlives every run of this thread's run loop below.
        let mailbox = Mailbox::new(unsafe { Waker::install(info, count) }.unwrap());
        let mut buffer = Vec::with_capacity(8);
        let spare = buffer.as_ptr();
        mailbox.send(1);
        mailbox.send(2);
        mailbox.take_into(&mut buffer);
        assert_eq!(buffer, [1, 2]);
        buffer.clear();
        // The queue now holds the spare buffer: the next message goes there.
        mailbox.send(3);
        let mut next = Vec::new();
        mailbox.take_into(&mut next);
        assert_eq!((next.as_slice(), next.as_ptr()), (&[3][..], spare));
        mailbox.waker().invalidate();
        spin(0.01);
    }

    #[test]
    fn a_timer_fires_only_when_armed() {
        let fires = AtomicUsize::new(0);
        let info = (&fires as *const AtomicUsize).cast_mut().cast();
        // SAFETY: `fires` outlives every run of this thread's run loop below.
        let timer = unsafe { Timer::install(info, count_fire) }.unwrap();
        spin(0.03);
        assert_eq!(fires.load(Ordering::SeqCst), 0);
        timer.arm(Duration::from_millis(5));
        spin(0.05);
        assert_eq!(fires.load(Ordering::SeqCst), 1);
        timer.arm(Duration::from_millis(5));
        timer.arm(Duration::from_millis(10));
        spin(0.05);
        assert_eq!(
            fires.load(Ordering::SeqCst),
            2,
            "re-arming replaces the date"
        );
        // Leave nothing scheduled on this test thread's run loop.
        timer.0.invalidate();
    }
}
