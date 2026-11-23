//! `sys.clock.second` / `sys.clock.minute`: wall-clock GCD timers re-armed on
//! exact boundaries, plus `bar.format_time`.

use std::cell::RefCell;
use std::ffi::{c_char, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
use objc2_foundation::{
    NSDate, NSDateFormatter, NSLocale, NSNotificationCenter, NSString,
    NSSystemClockDidChangeNotification, NSSystemTimeZoneDidChangeNotification, NSTimeZone,
};

use super::{Emit, Observer};
use crate::model::{ClockData, ProviderEvent};

type DispatchObject = *mut c_void;

const DISPATCH_TIME_FOREVER: u64 = !0;
const NSEC_PER_SEC: i64 = 1_000_000_000;

unsafe extern "C" {
    fn tzset();
    static _dispatch_source_type_timer: c_void;

    fn dispatch_queue_create(label: *const c_char, attr: DispatchObject) -> DispatchObject;
    fn dispatch_source_create(
        kind: *const c_void,
        handle: usize,
        mask: usize,
        queue: DispatchObject,
    ) -> DispatchObject;
    fn dispatch_source_set_timer(source: DispatchObject, start: u64, interval: u64, leeway: u64);
    fn dispatch_source_set_event_handler_f(
        source: DispatchObject,
        handler: extern "C" fn(*mut c_void),
    );
    fn dispatch_source_set_cancel_handler_f(
        source: DispatchObject,
        handler: extern "C" fn(*mut c_void),
    );
    fn dispatch_source_cancel(source: DispatchObject);
    fn dispatch_set_context(object: DispatchObject, context: *mut c_void);
    fn dispatch_resume(object: DispatchObject);
    fn dispatch_release(object: DispatchObject);
    fn dispatch_async_f(
        queue: DispatchObject,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
    fn dispatch_walltime(when: *const libc::timespec, delta: i64) -> u64;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Granularity {
    Second,
    Minute,
}

impl Granularity {
    fn period_s(self) -> i64 {
        match self {
            Self::Second => 1,
            Self::Minute => 60,
        }
    }

    fn leeway_ns(self) -> u64 {
        match self {
            Self::Second => 1_000_000,
            Self::Minute => 10_000_000,
        }
    }

    fn event(self, data: ClockData) -> ProviderEvent {
        match self {
            Self::Second => ProviderEvent::ClockSecond(data),
            Self::Minute => ProviderEvent::ClockMinute(data),
        }
    }
}

struct Shared {
    granularity: Granularity,
    emit: Emit,
    active: AtomicBool,
    /// Wall-clock nanoseconds of the boundary the timer is armed for; only
    /// touched from the serial queue.
    target_ns: std::sync::atomic::AtomicI64,
    source: DispatchObject,
}

// SAFETY: the dispatch source is only used through thread-safe libdispatch calls.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: `Shared` owns the creation reference of the source, so a
        // late `refire` never touches a released source.
        unsafe { dispatch_release(self.source) };
    }
}

impl Shared {
    /// Emits the current time and arms the timer for the next boundary.
    /// Runs on the serial queue (or before the source is resumed).
    fn tick(&self) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        // The timer may fire a hair before the boundary; never report the previous unit.
        let now = now_ns().max(self.target_ns.load(Ordering::Relaxed));
        let unix = now.div_euclid(NSEC_PER_SEC);
        self.emit.as_ref()(self.granularity.event(clock_data(unix)));

        let period = self.granularity.period_s();
        let next = (unix.div_euclid(period) + 1) * period;
        self.target_ns.store(next * NSEC_PER_SEC, Ordering::Relaxed);
        let ts = libc::timespec {
            tv_sec: next as libc::time_t,
            tv_nsec: 0,
        };
        // SAFETY: valid source and timespec.
        unsafe {
            let start = dispatch_walltime(&ts, 0);
            dispatch_source_set_timer(
                self.source,
                start,
                DISPATCH_TIME_FOREVER,
                self.granularity.leeway_ns(),
            );
        }
    }
}

pub struct ClockProvider {
    shared: Arc<Shared>,
    queue: DispatchObject,
    observers: Vec<Observer>,
}

// SAFETY: see `Shared`; the queue is only retained/released and used for `dispatch_async_f`.
unsafe impl Send for ClockProvider {}

extern "C" fn on_timer(ctx: *mut c_void) {
    // SAFETY: the context is an `Arc<Shared>` kept alive until the cancel handler.
    let shared = unsafe { &*ctx.cast::<Shared>() };
    shared.tick();
}

extern "C" fn on_cancel(ctx: *mut c_void) {
    // SAFETY: balances the `Arc::into_raw` in `start`.
    drop(unsafe { Arc::from_raw(ctx.cast::<Shared>().cast_const()) });
}

extern "C" fn on_refire(ctx: *mut c_void) {
    // SAFETY: balances the `Arc::into_raw` in `refire`.
    let shared = unsafe { Arc::from_raw(ctx.cast::<Shared>().cast_const()) };
    shared.target_ns.store(0, Ordering::Relaxed);
    shared.tick();
}

#[derive(Clone, Copy)]
struct QueuePtr(DispatchObject);
// SAFETY: dispatch queues are thread-safe.
unsafe impl Send for QueuePtr {}
unsafe impl Sync for QueuePtr {}

fn refire(queue: QueuePtr, shared: &Arc<Shared>) {
    if !shared.active.load(Ordering::Acquire) {
        return;
    }
    let ctx = Arc::into_raw(Arc::clone(shared))
        .cast_mut()
        .cast::<c_void>();
    // SAFETY: the queue outlives every observer (they are dropped first in `Drop`).
    unsafe { dispatch_async_f(queue.0, ctx, on_refire) };
}

impl ClockProvider {
    pub fn start(granularity: Granularity, emit: Emit) -> Self {
        // SAFETY: plain libdispatch object creation; the source starts suspended.
        let (queue, source) = unsafe {
            let queue = dispatch_queue_create(c"meguribar.clock".as_ptr(), std::ptr::null_mut());
            let source = dispatch_source_create(
                (&raw const _dispatch_source_type_timer).cast(),
                0,
                0,
                queue,
            );
            (queue, source)
        };
        assert!(
            !queue.is_null() && !source.is_null(),
            "libdispatch allocation failed"
        );

        let shared = Arc::new(Shared {
            granularity,
            emit,
            active: AtomicBool::new(true),
            target_ns: std::sync::atomic::AtomicI64::new(0),
            source,
        });
        // Initial value synchronously; this also arms the first boundary.
        shared.tick();

        // SAFETY: the context Arc is released by the cancel handler.
        unsafe {
            dispatch_set_context(source, Arc::into_raw(Arc::clone(&shared)).cast_mut().cast());
            dispatch_source_set_event_handler_f(source, on_timer);
            dispatch_source_set_cancel_handler_f(source, on_cancel);
            dispatch_resume(source);
        }

        let q = QueuePtr(queue);
        let mut observers = Vec::with_capacity(3);
        autoreleasepool(|_| {
            let ws_center = NSWorkspace::sharedWorkspace().notificationCenter();
            let default_center = NSNotificationCenter::defaultCenter();
            let s = Arc::clone(&shared);
            // SAFETY: extern statics provided by AppKit / Foundation.
            let (wake, clock_changed, tz_changed) = unsafe {
                (
                    NSWorkspaceDidWakeNotification,
                    NSSystemClockDidChangeNotification,
                    NSSystemTimeZoneDidChangeNotification,
                )
            };
            observers.push(Observer::add(ws_center, wake, move |_| refire(q, &s)));
            let s = Arc::clone(&shared);
            observers.push(Observer::add(
                default_center.clone(),
                clock_changed,
                move |_| refire(q, &s),
            ));
            let s = Arc::clone(&shared);
            observers.push(Observer::add(default_center, tz_changed, move |_| {
                // SAFETY: `tzset` re-reads the zone for `localtime_r`.
                unsafe { tzset() };
                NSTimeZone::resetSystemTimeZone();
                refire(q, &s);
            }));
        });

        Self {
            shared,
            queue,
            observers,
        }
    }
}

impl Drop for ClockProvider {
    fn drop(&mut self) {
        self.shared.active.store(false, Ordering::Release);
        self.observers.clear();
        // SAFETY: we own the queue reference; libdispatch keeps the queue alive
        // for pending `dispatch_async_f` work and the source holds its own.
        unsafe {
            dispatch_source_cancel(self.shared.source);
            dispatch_release(self.queue);
        }
    }
}

fn now_ns() -> i64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: valid out pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts) };
    ts.tv_sec * NSEC_PER_SEC + ts.tv_nsec
}

pub fn clock_data(unix: i64) -> ClockData {
    // SAFETY: zeroed `tm` is a valid out buffer.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = unix as libc::time_t;
    // SAFETY: valid pointers.
    unsafe { libc::localtime_r(&t, &mut tm) };
    ClockData {
        unix,
        year: tm.tm_year + 1900,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
        weekday: tm.tm_wday as u32,
    }
}

struct CachedFormatter {
    formatter: Retained<NSDateFormatter>,
    pattern: String,
}

thread_local! {
    // `NSDateFormatter` is not thread-safe, and `setDateFormat:` is costly.
    static FORMATTER: RefCell<Option<CachedFormatter>> = const { RefCell::new(None) };
}

pub fn format_time(unix: i64, pattern: &str) -> String {
    autoreleasepool(|_| {
        FORMATTER.with_borrow_mut(|cache| {
            let cached = cache.get_or_insert_with(|| {
                let formatter = NSDateFormatter::new();
                formatter.setLocale(Some(&NSLocale::autoupdatingCurrentLocale()));
                formatter.setTimeZone(Some(&NSTimeZone::localTimeZone()));
                formatter.setDateFormat(Some(&NSString::from_str(pattern)));
                CachedFormatter {
                    formatter,
                    pattern: pattern.to_owned(),
                }
            });
            if cached.pattern != pattern {
                cached
                    .formatter
                    .setDateFormat(Some(&NSString::from_str(pattern)));
                pattern.clone_into(&mut cached.pattern);
            }
            let date = NSDate::dateWithTimeIntervalSince1970(unix as f64);
            cached.formatter.stringFromDate(&date).to_string()
        })
    })
}
