//! A one-shot timer that fires on time: a libdispatch timer source made with
//! `DISPATCH_TIMER_STRICT`, on a serial queue of its own at user-interactive QoS.
//!
//! The system lets the timers of a process fire late to fire several at once. Armed
//! for half a frame after a display link callback, a run loop timer,
//! `mach_wait_until` and `nanosleep` on a user-interactive thread all fired 2.5 to
//! 3.3 ms late on average, up to 4.2 ms, also with a run loop timer's tolerance at 0
//! and with `NSActivityLatencyCritical`; this one fired 0.04 ms late on average, up
//! to 0.12 ms (macOS 26, Apple M5).

use std::{
    ffi::{CStr, c_char, c_void},
    time::Duration,
};

/// `dispatch_source_type_s`, only ever used by address.
#[repr(C)]
struct SourceType {
    _private: [u8; 0],
}

type Object = *mut c_void;
type Function = unsafe extern "C" fn(context: *mut c_void);

unsafe extern "C" {
    static _dispatch_source_type_timer: SourceType;
    fn dispatch_queue_attr_make_with_qos_class(attr: Object, qos: u32, relative: i32) -> Object;
    fn dispatch_queue_create(label: *const c_char, attr: Object) -> Object;
    fn dispatch_source_create(
        kind: *const SourceType,
        handle: usize,
        mask: usize,
        queue: Object,
    ) -> Object;
    fn dispatch_set_context(object: Object, context: *mut c_void);
    fn dispatch_set_finalizer_f(object: Object, finalizer: Function);
    fn dispatch_source_set_event_handler_f(source: Object, handler: Function);
    fn dispatch_source_set_timer(source: Object, start: u64, interval: u64, leeway: u64);
    fn dispatch_time(when: u64, delta: i64) -> u64;
    fn dispatch_resume(object: Object);
    fn dispatch_source_cancel(source: Object);
    fn dispatch_release(object: Object);
}

const DISPATCH_TIMER_STRICT: usize = 1;
const DISPATCH_TIME_NOW: u64 = 0;
const DISPATCH_TIME_FOREVER: u64 = !0;
/// `QOS_CLASS_USER_INTERACTIVE`.
const USER_INTERACTIVE: u32 = 0x21;

/// What the timer calls with, owned by its source.
struct Context<T> {
    value: T,
    handler: fn(&T),
}

/// The source's event handler. A panic in `handler` aborts.
unsafe extern "C" fn fire<T>(context: *mut c_void) {
    // SAFETY: the source's context is the `Context<T>` `StrictTimer::new` made, which
    // lives until the finalizer, and the finalizer runs after the last call.
    let context = unsafe { &*context.cast::<Context<T>>() };
    (context.handler)(&context.value);
}

/// The source's finalizer: called on its queue once the source is cancelled and
/// released and no handler runs.
unsafe extern "C" fn finalize<T>(context: *mut c_void) {
    // SAFETY: as in `fire`; nothing uses the context after this.
    drop(unsafe { Box::from_raw(context.cast::<Context<T>>()) });
}

pub struct StrictTimer {
    source: Object,
}

// SAFETY: dispatch objects may be used from any thread.
unsafe impl Send for StrictTimer {}
// SAFETY: see above.
unsafe impl Sync for StrictTimer {}

impl StrictTimer {
    /// A timer, not armed, that calls `handler(&context)` on a serial queue of its
    /// own each time it fires. `context` is dropped on that queue once the timer is
    /// dropped and the last call has returned.
    pub fn new<T: Send + Sync + 'static>(
        label: &CStr,
        context: T,
        handler: fn(&T),
    ) -> Option<Self> {
        // SAFETY: a NULL attribute is the serial queue's; the queue copies the label.
        let queue = unsafe {
            let attr =
                dispatch_queue_attr_make_with_qos_class(std::ptr::null_mut(), USER_INTERACTIVE, 0);
            dispatch_queue_create(label.as_ptr(), attr)
        };
        if queue.is_null() {
            return None;
        }
        // SAFETY: the timer source type with its documented flag, on a live queue,
        // which the source then retains: the queue's own reference is not needed.
        let source = unsafe {
            let source = dispatch_source_create(
                &raw const _dispatch_source_type_timer,
                0,
                DISPATCH_TIMER_STRICT,
                queue,
            );
            dispatch_release(queue);
            source
        };
        if source.is_null() {
            return None;
        }
        let context = Box::into_raw(Box::new(Context {
            value: context,
            handler,
        }));
        // SAFETY: a new, suspended source; the context lives until the finalizer.
        // Not armed, it does not fire once resumed.
        unsafe {
            dispatch_set_context(source, context.cast());
            dispatch_set_finalizer_f(source, finalize::<T>);
            dispatch_source_set_event_handler_f(source, fire::<T>);
            dispatch_source_set_timer(source, DISPATCH_TIME_FOREVER, DISPATCH_TIME_FOREVER, 0);
            dispatch_resume(source);
        }
        Some(Self { source })
    }

    /// Fires once, `after` from now. Re-arming replaces the previous date.
    pub fn arm(&self, after: Duration) {
        let after = i64::try_from(after.as_nanos()).unwrap_or(i64::MAX);
        // SAFETY: a live source.
        unsafe {
            dispatch_source_set_timer(
                self.source,
                dispatch_time(DISPATCH_TIME_NOW, after),
                DISPATCH_TIME_FOREVER,
                0,
            )
        };
    }

    /// Takes back the date [`StrictTimer::arm`] gave, if it has not come.
    pub fn disarm(&self) {
        // SAFETY: a live source.
        unsafe {
            dispatch_source_set_timer(self.source, DISPATCH_TIME_FOREVER, DISPATCH_TIME_FOREVER, 0)
        };
    }
}

impl Drop for StrictTimer {
    fn drop(&mut self) {
        // SAFETY: the source made in `new`, resumed. Cancelled, it calls its handler
        // no more once a call running now returns; then the finalizer drops the
        // context.
        unsafe {
            dispatch_source_cancel(self.source);
            dispatch_release(self.source);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{
            Arc, Condvar, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Instant,
    };

    #[derive(Default)]
    struct Fired {
        count: AtomicUsize,
        at: Mutex<Option<Instant>>,
        signal: Condvar,
    }

    fn fired(f: &Arc<Fired>) {
        f.count.fetch_add(1, Ordering::SeqCst);
        *f.at.lock().unwrap() = Some(Instant::now());
        f.signal.notify_all();
    }

    #[test]
    fn fires_once_when_armed() {
        let f = Arc::new(Fired::default());
        let timer = StrictTimer::new(c"test", f.clone(), fired).expect("timer");
        let start = Instant::now();
        timer.arm(Duration::from_millis(5));
        let at = f
            .signal
            .wait_timeout_while(f.at.lock().unwrap(), Duration::from_secs(2), |at| {
                at.is_none()
            })
            .unwrap()
            .0
            .expect("fired");
        assert!(at - start >= Duration::from_millis(5));
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(f.count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn disarmed_does_not_fire() {
        let f = Arc::new(Fired::default());
        let timer = StrictTimer::new(c"test", f.clone(), fired).expect("timer");
        timer.arm(Duration::from_millis(20));
        timer.disarm();
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(f.count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn dropping_the_timer_drops_its_context() {
        let f = Arc::new(Fired::default());
        drop(StrictTimer::new(c"test", f.clone(), fired).expect("timer"));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(&f) > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(Arc::strong_count(&f), 1);
    }
}
