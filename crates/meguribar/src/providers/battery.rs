//! `sys.battery`: IOKit power-source notifications on a private `CFRunLoop`
//! thread, plus Low Power Mode via `NSProcessInfoPowerStateDidChangeNotification`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use objc2::rc::autoreleasepool;
use objc2_foundation::{
    NSNotificationCenter, NSProcessInfo, NSProcessInfoPowerStateDidChangeNotification,
};

use super::cf::{self, CFTypeRef, CfOwned};
use super::{Emit, Observer};
use crate::model::{BatteryData, ProviderEvent};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
    fn IOPSCopyPowerSourcesList(blob: CFTypeRef) -> CFTypeRef;
    fn IOPSGetPowerSourceDescription(blob: CFTypeRef, ps: CFTypeRef) -> CFTypeRef;
    fn IOPSNotificationCreateRunLoopSource(
        callback: extern "C" fn(*mut c_void),
        context: *mut c_void,
    ) -> CFTypeRef;
}

struct Shared {
    emit: Emit,
    active: AtomicBool,
    /// Held across read and emit: the IOKit run loop and the Low Power Mode
    /// notification publish from different threads, and an older read must
    /// never be emitted after a newer one.
    publishing: Mutex<()>,
}

impl Shared {
    fn publish(&self) {
        let _turn = self
            .publishing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let low_power_mode = low_power_mode();
        let battery = read_battery(low_power_mode);
        self.emit.as_ref()(ProviderEvent::Battery {
            battery,
            low_power_mode,
        });
    }
}

pub fn low_power_mode() -> bool {
    autoreleasepool(|_| NSProcessInfo::processInfo().isLowPowerModeEnabled())
}

/// Reads the internal battery, or `None` on Macs without one.
pub fn read_battery(low_power_mode: bool) -> Option<BatteryData> {
    // SAFETY: every CF object is either owned via `CfOwned` or borrowed from `blob`.
    unsafe {
        let blob = CfOwned::from_create(IOPSCopyPowerSourcesInfo())?;
        let list = CfOwned::from_create(IOPSCopyPowerSourcesList(blob.as_ptr()))?;
        for i in 0..cf::CFArrayGetCount(list.as_ptr()) {
            let ps = cf::CFArrayGetValueAtIndex(list.as_ptr(), i);
            let desc = IOPSGetPowerSourceDescription(blob.as_ptr(), ps);
            if desc.is_null() {
                continue;
            }
            let get = |k: &str| cf::dict_get(desc, k);
            if cf::string_from_cf(get("Type")).as_deref() != Some("InternalBattery") {
                continue;
            }
            if cf::boolean(get("Is Present")) == Some(false) {
                continue;
            }
            let current = cf::number_i64(get("Current Capacity"))?;
            let max = cf::number_i64(get("Max Capacity")).filter(|&m| m > 0)?;
            let charging = cf::boolean(get("Is Charging")).unwrap_or(false);
            let plugged_in =
                cf::string_from_cf(get("Power Source State")).as_deref() == Some("AC Power");
            let minutes_key = if charging {
                "Time to Full Charge"
            } else {
                "Time to Empty"
            };
            let time_remaining_min = cf::number_i64(get(minutes_key))
                .filter(|&m| m > 0)
                .map(|m| m as u32);
            return Some(BatteryData {
                percent: (current as f64 / max as f64 * 100.0).clamp(0.0, 100.0),
                charging,
                plugged_in,
                time_remaining_min,
                low_power_mode,
            });
        }
        None
    }
}

#[derive(Clone, Copy)]
struct CfPtr(CFTypeRef);
// SAFETY: `CFRunLoopStop` / `CFRunLoopWakeUp` / `CFRunLoopSourceSignal` are thread-safe.
unsafe impl Send for CfPtr {}

pub struct BatteryProvider {
    shared: Arc<Shared>,
    observer: Option<Observer>,
    run_loop: CfPtr,
    stop_source: CfPtr,
    thread: Option<JoinHandle<()>>,
}

extern "C" fn on_power_change(ctx: *mut c_void) {
    // SAFETY: the context is `Arc<Shared>` owned by the run-loop thread, which
    // invalidates this source before dropping it.
    let shared = unsafe { &*ctx.cast::<Shared>() };
    shared.publish();
}

extern "C" fn on_stop(_info: *mut c_void) {
    // SAFETY: runs on the provider thread's own run loop.
    unsafe { cf::CFRunLoopStop(cf::CFRunLoopGetCurrent()) };
}

impl BatteryProvider {
    pub fn start(emit: Emit) -> Self {
        let shared = Arc::new(Shared {
            emit,
            active: AtomicBool::new(true),
            publishing: Mutex::new(()),
        });

        let s = Arc::clone(&shared);
        // SAFETY: extern static provided by Foundation.
        let name = unsafe { NSProcessInfoPowerStateDidChangeNotification };
        let observer = autoreleasepool(|_| {
            Observer::add(NSNotificationCenter::defaultCenter(), name, move |_| {
                s.publish();
            })
        });

        let (tx, rx) = std::sync::mpsc::sync_channel::<(CfPtr, CfPtr)>(1);
        let thread_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("meguribar-battery".into())
            .spawn(move || run_loop_thread(&thread_shared, &tx))
            .expect("spawn battery thread");
        let (run_loop, stop_source) = rx.recv().expect("battery thread setup");
        // Read once both sources are in place, so a change while starting is
        // either in this read or notified after it.
        shared.publish();

        Self {
            shared,
            observer: Some(observer),
            run_loop,
            stop_source,
            thread: Some(thread),
        }
    }
}

fn run_loop_thread(shared: &Arc<Shared>, tx: &std::sync::mpsc::SyncSender<(CfPtr, CfPtr)>) {
    // SAFETY: all objects are created, scheduled, invalidated and released on this thread
    // (the caller holds its own retain on the run loop and the stop source).
    unsafe {
        let rl = cf::CFRunLoopGetCurrent();
        let mode = cf::kCFRunLoopDefaultMode;
        let mut ctx = cf::CFRunLoopSourceContext {
            version: 0,
            info: std::ptr::null_mut(),
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(on_stop),
        };
        let stop = cf::CFRunLoopSourceCreate(std::ptr::null(), 0, &mut ctx);
        cf::CFRunLoopAddSource(rl, stop, mode);

        let ps = IOPSNotificationCreateRunLoopSource(
            on_power_change,
            Arc::as_ptr(shared).cast_mut().cast(),
        );
        if !ps.is_null() {
            cf::CFRunLoopAddSource(rl, ps, mode);
        }

        cf::CFRetain(rl);
        cf::CFRetain(stop);
        let _ = tx.send((CfPtr(rl), CfPtr(stop)));

        // A signalled-but-unhandled stop source stays pending, so a stop
        // requested before this point is never lost.
        cf::CFRunLoopRun();

        if !ps.is_null() {
            cf::CFRunLoopSourceInvalidate(ps);
            cf::CFRelease(ps);
        }
        cf::CFRunLoopSourceInvalidate(stop);
        cf::CFRelease(stop);
    }
}

impl Drop for BatteryProvider {
    fn drop(&mut self) {
        self.shared.active.store(false, Ordering::Release);
        self.observer = None;
        // SAFETY: both pointers carry a retain taken for us by the thread.
        unsafe {
            cf::CFRunLoopSourceSignal(self.stop_source.0);
            cf::CFRunLoopWakeUp(self.run_loop.0);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // SAFETY: balance the retains taken in `run_loop_thread`.
        unsafe {
            cf::CFRelease(self.stop_source.0);
            cf::CFRelease(self.run_loop.0);
        }
    }
}
