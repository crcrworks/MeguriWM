//! `sys.cpu` / `sys.memory` / `sys.disk` / `sys.gpu` / `sys.network`: none of
//! these have a change notification, so each runs a sampler thread at utility
//! QoS that reads on a fixed period and emits only when the value changed.
//! Memory, disk and GPU emit their first value before `start_*` returns; CPU
//! and network are rates of two readings, so their first arrives `CPU_SOON` /
//! `NETWORK_SOON` later. Periods come from
//! `bar.config({ intervals = ... })` and change without a restart.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::Emit;
use super::cf::{self, CFTypeRef, CfOwned};
use crate::model::{
    CpuData, DiskData, GpuData, MemoryData, MemoryPressure, NetworkData, ProviderEvent,
};

/// CPU load is a difference of two readings, so the first one (and a retry
/// when `host_statistics` had nothing new) waits this long instead of a period.
pub const CPU_SOON: Duration = Duration::from_millis(250);
/// Like [`CPU_SOON`], for the first network rate and after the interface changed.
pub const NETWORK_SOON: Duration = Duration::from_millis(500);

type MachPort = u32;
type KernReturn = c_int;
type IoObject = MachPort;

const KERN_SUCCESS: KernReturn = 0;
const HOST_CPU_LOAD_INFO: c_int = 3;
const HOST_VM_INFO64: c_int = 4;
const CPU_STATE_USER: usize = 0;
const CPU_STATE_SYSTEM: usize = 1;
const CPU_STATE_IDLE: usize = 2;
const CPU_STATE_NICE: usize = 3;

/// `struct vm_statistics64` from `<mach/vm_statistics.h>`.
#[repr(C, align(8))]
#[derive(Default)]
struct VmStatistics64 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
}

/// `struct xsw_usage` from `<sys/sysctl.h>`.
#[repr(C)]
#[derive(Default)]
struct XswUsage {
    total: u64,
    avail: u64,
    used: u64,
    pagesize: u32,
    /// `boolean_t`.
    encrypted: u32,
}

unsafe extern "C" {
    static mach_task_self_: MachPort;
    fn mach_host_self() -> MachPort;
    fn mach_port_deallocate(task: MachPort, name: MachPort) -> KernReturn;
    fn host_statistics(
        host: MachPort,
        flavor: c_int,
        info: *mut c_int,
        count: *mut u32,
    ) -> KernReturn;
    fn host_statistics64(
        host: MachPort,
        flavor: c_int,
        info: *mut c_int,
        count: *mut u32,
    ) -> KernReturn;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFTypeRef;
    fn IOServiceGetMatchingServices(
        main_port: MachPort,
        matching: CFTypeRef,
        existing: *mut IoObject,
    ) -> KernReturn;
    fn IOIteratorNext(iterator: IoObject) -> IoObject;
    fn IOObjectRelease(object: IoObject) -> KernReturn;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CFTypeRef,
        allocator: CFTypeRef,
        options: u32,
    ) -> CFTypeRef;
}

/// A host port right, released on drop.
struct Host(MachPort);

impl Host {
    fn new() -> Self {
        // SAFETY: returns a send right we own.
        Self(unsafe { mach_host_self() })
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // SAFETY: we own one user reference to this right.
        unsafe { mach_port_deallocate(mach_task_self_, self.0) };
    }
}

// --- sampler thread --------------------------------------------------------

struct Ctl {
    stopped: bool,
    period: Duration,
}

/// Stopped and joined on drop.
pub struct Sampler {
    ctl: Arc<(Mutex<Ctl>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl Sampler {
    /// Calls `sample` every `period`, emitting what it returns unless it equals
    /// the previous value (`last` at first). With `soon`, the first call and
    /// each one after a `None` come that long after the previous instead.
    pub(super) fn spawn(
        name: &str,
        emit: Emit,
        period: Duration,
        soon: Option<Duration>,
        mut last: Option<ProviderEvent>,
        mut sample: impl FnMut() -> Option<ProviderEvent> + Send + 'static,
    ) -> Self {
        let ctl = Arc::new((
            Mutex::new(Ctl {
                stopped: false,
                period,
            }),
            Condvar::new(),
        ));
        let shared = Arc::clone(&ctl);
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                // SAFETY: only changes this thread's own scheduling class.
                unsafe {
                    libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0)
                };
                let (lock, cv) = &*shared;
                let mut sampled_at = Instant::now();
                // `Some` while the next call is a `soon` one, which a period change leaves alone.
                let mut short = soon;
                loop {
                    let mut c = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    loop {
                        if c.stopped {
                            return;
                        }
                        let due = sampled_at + short.map_or(c.period, |s| s.min(c.period));
                        let now = Instant::now();
                        if now >= due {
                            break;
                        }
                        c = cv
                            .wait_timeout(c, due - now)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0;
                    }
                    drop(c);
                    sampled_at = Instant::now();
                    match sample() {
                        // Nothing new yet: look again soon rather than a period later.
                        None => short = soon,
                        Some(ev) => {
                            short = None;
                            if last.as_ref() != Some(&ev) {
                                emit.as_ref()(ev.clone());
                                last = Some(ev);
                            }
                        }
                    }
                }
            })
            .expect("spawn stats thread");
        Self {
            ctl,
            thread: Some(thread),
        }
    }

    /// Emits the first reading now, then reads every `period` on the thread.
    fn with_initial<T: Send + 'static>(
        name: &str,
        emit: Emit,
        period: Duration,
        mut read: impl FnMut() -> T + Send + 'static,
        event: fn(T) -> ProviderEvent,
    ) -> Self {
        let initial = event(read());
        emit.as_ref()(initial.clone());
        Self::spawn(name, emit, period, None, Some(initial), move || {
            Some(event(read()))
        })
    }

    /// Takes effect at once: the next reading comes `period` after the last one
    /// (or right away, if that is past).
    pub fn set_period(&self, period: Duration) {
        let (lock, cv) = &*self.ctl;
        let mut c = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if c.period != period {
            c.period = period;
            cv.notify_all();
        }
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let (lock, cv) = &*self.ctl;
        lock.lock().unwrap_or_else(PoisonError::into_inner).stopped = true;
        cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn start_cpu(emit: Emit, period: Duration) -> Sampler {
    let mut cpu = CpuSampler::new();
    Sampler::spawn(
        "meguribar-cpu",
        emit,
        period,
        Some(CPU_SOON),
        None,
        move || cpu.sample().map(ProviderEvent::Cpu),
    )
}

pub fn start_memory(emit: Emit, period: Duration) -> Sampler {
    let host = Host::new();
    Sampler::with_initial(
        "meguribar-memory",
        emit,
        period,
        move || read_memory(&host),
        ProviderEvent::Memory,
    )
}

pub fn start_disk(emit: Emit, period: Duration) -> Sampler {
    Sampler::with_initial(
        "meguribar-disk",
        emit,
        period,
        read_disk,
        ProviderEvent::Disk,
    )
}

pub fn start_gpu(emit: Emit, period: Duration) -> Sampler {
    let mut gpu = GpuReader::default();
    Sampler::with_initial(
        "meguribar-gpu",
        emit,
        period,
        move || gpu.read(),
        ProviderEvent::Gpu,
    )
}

pub fn start_network(emit: Emit, period: Duration) -> Sampler {
    let mut net = NetworkSampler::new();
    Sampler::spawn(
        "meguribar-network",
        emit,
        period,
        Some(NETWORK_SOON),
        None,
        move || net.sample().map(ProviderEvent::Network),
    )
}

// --- CPU -------------------------------------------------------------------

pub(super) struct CpuSampler {
    host: Host,
    prev: [u32; 4],
    cores: u32,
}

impl CpuSampler {
    pub(super) fn new() -> Self {
        let host = Host::new();
        let prev = cpu_ticks(&host).unwrap_or_default();
        Self {
            host,
            prev,
            cores: sysctl::<i32>(c"hw.logicalcpu").map_or(0, |n| n.max(0) as u32),
        }
    }

    /// Load since the previous reading (or since `new`); `None` when there is
    /// no new reading. `host_statistics` answers only a few times a second per
    /// process and repeats its last reading in between, which would read as idle.
    pub(super) fn sample(&mut self) -> Option<CpuData> {
        let now = cpu_ticks(&self.host)?;
        // Tick counters are 32-bit and wrap.
        let d = |i: usize| f64::from(now[i].wrapping_sub(self.prev[i]));
        let user = d(CPU_STATE_USER) + d(CPU_STATE_NICE);
        let system = d(CPU_STATE_SYSTEM);
        let idle = d(CPU_STATE_IDLE);
        let total = user + system + idle;
        if total <= 0.0 {
            return None;
        }
        self.prev = now;
        let pct = |v: f64| (v / total * 100.0).clamp(0.0, 100.0);
        Some(CpuData {
            percent: pct(user + system),
            user: pct(user),
            system: pct(system),
            idle: pct(idle),
            cores: self.cores,
        })
    }
}

fn cpu_ticks(host: &Host) -> Option<[u32; 4]> {
    let mut ticks = [0u32; 4];
    let mut count = 4u32;
    // SAFETY: `host_cpu_load_info` is four `natural_t`s.
    let kr = unsafe {
        host_statistics(
            host.0,
            HOST_CPU_LOAD_INFO,
            ticks.as_mut_ptr().cast(),
            &mut count,
        )
    };
    (kr == KERN_SUCCESS).then_some(ticks)
}

// --- memory ----------------------------------------------------------------

fn read_memory(host: &Host) -> MemoryData {
    let total = sysctl::<u64>(c"hw.memsize").unwrap_or(0);
    let page = sysctl::<i32>(c"vm.pagesize").map_or(16384, |p| p.max(1) as u64);
    let mut vm = VmStatistics64::default();
    let mut count = (size_of::<VmStatistics64>() / size_of::<c_int>()) as u32;
    // SAFETY: the buffer is a `vm_statistics64` and `count` its size in `integer_t`s.
    let kr = unsafe { host_statistics64(host.0, HOST_VM_INFO64, (&raw mut vm).cast(), &mut count) };
    let swap = sysctl::<XswUsage>(c"vm.swapusage").unwrap_or_default();
    let pressure = match sysctl::<i32>(c"kern.memorystatus_vm_pressure_level") {
        Some(4) => MemoryPressure::Critical,
        Some(2) => MemoryPressure::Warn,
        _ => MemoryPressure::Normal,
    };
    if kr != KERN_SUCCESS {
        return MemoryData {
            total,
            free: total,
            swap_total: swap.total,
            swap_used: swap.used,
            pressure,
            ..MemoryData::default()
        };
    }
    memory_from_vm(&vm, page, total, swap.total, swap.used, pressure)
}

fn memory_from_vm(
    vm: &VmStatistics64,
    page: u64,
    total: u64,
    swap_total: u64,
    swap_used: u64,
    pressure: MemoryPressure,
) -> MemoryData {
    let pages = |n: u32| u64::from(n) * page;
    let app = pages(vm.internal_page_count.saturating_sub(vm.purgeable_count));
    let wired = pages(vm.wire_count);
    let compressed = pages(vm.compressor_page_count);
    let cached = pages(vm.external_page_count) + pages(vm.purgeable_count);
    let used = (app + wired + compressed).min(total);
    MemoryData {
        total,
        used,
        app,
        wired,
        compressed,
        cached,
        free: total - used,
        percent: if total == 0 {
            0.0
        } else {
            used as f64 / total as f64 * 100.0
        },
        swap_total,
        swap_used,
        pressure,
    }
}

// --- disk ------------------------------------------------------------------

pub fn read_disk() -> Option<DiskData> {
    // SAFETY: zeroed `statfs` is a valid out buffer.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: valid path and out pointer.
    if unsafe { libc::statfs(c"/".as_ptr(), &mut st) } != 0 {
        return None;
    }
    let block = u64::from(st.f_bsize);
    let total = st.f_blocks * block;
    let free = st.f_bavail * block;
    if total == 0 {
        return None;
    }
    let used = total.saturating_sub(free);
    Some(DiskData {
        total,
        used,
        free,
        percent: used as f64 / total as f64 * 100.0,
    })
}

// --- GPU -------------------------------------------------------------------

/// How long to wait before looking for a GPU again when none reported statistics.
const GPU_RETRY: Duration = Duration::from_secs(30);

/// Keeps the `IOAccelerator` service that answered last, looking it up again
/// only when it stops answering.
#[derive(Default)]
pub struct GpuReader {
    service: Option<IoObject>,
    retry_at: Option<Instant>,
}

impl GpuReader {
    pub fn read(&mut self) -> Option<GpuData> {
        if let Some(s) = self.service {
            if let Some(d) = read_gpu(s) {
                return Some(d);
            }
            self.release();
        }
        let now = Instant::now();
        if self.retry_at.is_some_and(|t| now < t) {
            return None;
        }
        let found = find_gpu();
        self.retry_at = found.is_none().then(|| now + GPU_RETRY);
        let (s, d) = found?;
        self.service = Some(s);
        Some(d)
    }

    fn release(&mut self) {
        if let Some(s) = self.service.take() {
            // SAFETY: the service carries one reference from `IOIteratorNext`.
            unsafe { IOObjectRelease(s) };
        }
    }
}

impl Drop for GpuReader {
    fn drop(&mut self) {
        self.release();
    }
}

/// The first `IOAccelerator` reporting statistics (Apple silicon has one), with
/// its reading; its reference is the caller's.
fn find_gpu() -> Option<(IoObject, GpuData)> {
    // SAFETY: `IOServiceGetMatchingServices` consumes the matching dictionary;
    // the iterator and every entry it yields except the returned one are released.
    unsafe {
        let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matching.is_null() {
            return None;
        }
        let mut iter: IoObject = 0;
        if IOServiceGetMatchingServices(0, matching, &mut iter) != KERN_SUCCESS {
            return None;
        }
        let mut found = None;
        loop {
            let s = IOIteratorNext(iter);
            if s == 0 {
                break;
            }
            if found.is_none()
                && let Some(d) = read_gpu(s)
            {
                found = Some((s, d));
                continue;
            }
            IOObjectRelease(s);
        }
        IOObjectRelease(iter);
        found
    }
}

/// `None` if `service` reports no `PerformanceStatistics`.
fn read_gpu(service: IoObject) -> Option<GpuData> {
    let key = cf::cfstr("PerformanceStatistics");
    // SAFETY: `service` is a live service; the property follows the Create rule.
    let stats = unsafe {
        CfOwned::from_create(IORegistryEntryCreateCFProperty(
            service,
            key.as_ptr(),
            std::ptr::null(),
            0,
        ))
    }?;
    // SAFETY: a non-null property is a valid CF object; `dict_get` needs a
    // dictionary, which `PerformanceStatistics` always is.
    let num = |k: &str| unsafe { cf::number_i64(cf::dict_get(stats.as_ptr(), k)) };
    let pct = |k: &str| num(k).map(|v| (v as f64).clamp(0.0, 100.0));
    let bytes = |k: &str| num(k).filter(|&v| v >= 0).map(|v| v as u64);
    Some(GpuData {
        percent: pct("Device Utilization %")?,
        renderer: pct("Renderer Utilization %"),
        tiler: pct("Tiler Utilization %"),
        memory_used: bytes("In use system memory"),
        memory_allocated: bytes("Alloc system memory"),
    })
}

// --- network ---------------------------------------------------------------

/// The primary interface is looked up again at the first reading this long
/// after the last lookup; a switch (Wi-Fi to Ethernet, a VPN coming up) shows
/// that much later at most, plus one period.
const PRIMARY_RECHECK: Duration = Duration::from_secs(5);

#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCDynamicStoreCreate(
        allocator: CFTypeRef,
        name: CFTypeRef,
        callout: *const c_void,
        context: *mut c_void,
    ) -> CFTypeRef;
    fn SCDynamicStoreCopyValue(store: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
}

/// A configd session, used only for lookups (no callout, no run loop).
struct Store(CfOwned);

// SAFETY: an `SCDynamicStore` without a callout may be used from any thread,
// and the sampler uses it from one at a time.
unsafe impl Send for Store {}

impl Store {
    fn new() -> Option<Self> {
        let name = cf::cfstr("meguribar");
        // SAFETY: valid name; null callout and context; Create rule.
        unsafe {
            CfOwned::from_create(SCDynamicStoreCreate(
                std::ptr::null(),
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
            ))
        }
        .map(Self)
    }

    /// The interface of the default route, IPv4 first; `None` when offline.
    fn primary_interface(&self) -> Option<String> {
        ["State:/Network/Global/IPv4", "State:/Network/Global/IPv6"]
            .into_iter()
            .find_map(|key| {
                let key = cf::cfstr(key);
                // SAFETY: live store and key; Copy rule.
                let v = unsafe {
                    CfOwned::from_create(SCDynamicStoreCopyValue(self.0.as_ptr(), key.as_ptr()))
                }?;
                // SAFETY: `v` is a live CF object, checked to be a dictionary.
                unsafe {
                    if cf::CFGetTypeID(v.as_ptr()) != cf::CFDictionaryGetTypeID() {
                        return None;
                    }
                    cf::string_from_cf(cf::dict_get(v.as_ptr(), "PrimaryInterface"))
                }
                .filter(|s| !s.is_empty())
            })
    }
}

struct Iface {
    name: String,
    index: u32,
}

/// Byte rates of the primary interface. Counting only it keeps a VPN's
/// traffic from showing twice (once on `utun`, once on the link under it).
pub(super) struct NetworkSampler {
    /// `None` if configd could not be reached; tried again at each lookup.
    store: Option<Store>,
    iface: Option<Iface>,
    looked_up_at: Option<Instant>,
    /// When the counters were read, and `(received, sent)`.
    prev: Option<(Instant, u64, u64)>,
}

impl NetworkSampler {
    pub(super) fn new() -> Self {
        let mut s = Self {
            store: None,
            iface: None,
            looked_up_at: None,
            prev: None,
        };
        let _ = s.sample();
        s
    }

    /// `Some(None)` while offline; `None` when this is the first reading of an
    /// interface, so there is no rate yet.
    pub(super) fn sample(&mut self) -> Option<Option<NetworkData>> {
        if self
            .looked_up_at
            .is_none_or(|t| t.elapsed() >= PRIMARY_RECHECK)
        {
            self.look_up();
        }
        let mut bytes = self.iface.as_ref().and_then(|i| if_bytes(i.index));
        if self.iface.is_some() && bytes.is_none() {
            // Gone since the last lookup: find the one in its place now.
            self.iface = None;
            self.look_up();
            bytes = self.iface.as_ref().and_then(|i| if_bytes(i.index));
        }
        // After the lookup, whose IPC time must not count as traffic time.
        let now = Instant::now();
        let (Some(iface), Some((rx, tx))) = (&self.iface, bytes) else {
            self.prev = None;
            return Some(None);
        };
        let (down, up) = rates(self.prev.replace((now, rx, tx))?, (now, rx, tx))?;
        Some(Some(NetworkData {
            interface: iface.name.clone(),
            up,
            down,
            received: rx,
            sent: tx,
        }))
    }

    /// Picks up the current primary interface; a new one starts without a
    /// previous reading.
    fn look_up(&mut self) {
        self.looked_up_at = Some(Instant::now());
        if self.store.is_none() {
            self.store = Store::new();
        }
        let name = self.store.as_ref().and_then(Store::primary_interface);
        if name.as_deref() == self.iface.as_ref().map(|i| i.name.as_str()) {
            return;
        }
        self.prev = None;
        self.iface = name.and_then(|name| {
            let c = std::ffi::CString::new(name.as_str()).ok()?;
            // SAFETY: NUL-terminated name.
            let index = unsafe { libc::if_nametoindex(c.as_ptr()) };
            (index != 0).then_some(Iface { name, index })
        });
    }
}

/// `(down, up)` in bytes per second between two `(at, received, sent)`
/// readings; `None` when no time passed or a counter went back (the interface
/// was reset).
pub(super) fn rates(prev: (Instant, u64, u64), now: (Instant, u64, u64)) -> Option<(f64, f64)> {
    let secs = now.0.checked_duration_since(prev.0)?.as_secs_f64();
    if secs <= 0.0 {
        return None;
    }
    let down = now.1.checked_sub(prev.1)?;
    let up = now.2.checked_sub(prev.2)?;
    Some((down as f64 / secs, up as f64 / secs))
}

/// `(received, sent)` byte counters of interface `index`, as `netstat -ib`
/// reads them. The routing socket's `RTM_IFINFO2` (`NET_RT_IFLIST2`) and
/// `getifaddrs` give unprivileged callers counts rounded to 1 KiB and, for
/// received bytes, cut to 32 bits.
fn if_bytes(index: u32) -> Option<(u64, u64)> {
    let mut mib = [
        libc::CTL_NET,
        libc::PF_LINK,
        libc::NETLINK_GENERIC,
        libc::IFMIB_IFDATA,
        index as c_int,
        libc::IFDATA_GENERAL,
    ];
    // SAFETY: zeroed `ifmibdata` is a valid out buffer.
    let mut d: libc::ifmibdata = unsafe { std::mem::zeroed() };
    let mut len = size_of::<libc::ifmibdata>();
    // SAFETY: `d` is writable for `len` bytes.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as u32,
            (&raw mut d).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && len == size_of::<libc::ifmibdata>())
        .then_some((d.ifmd_data.ifi_ibytes, d.ifmd_data.ifi_obytes))
}

// --- sysctl ----------------------------------------------------------------

/// Types whose every bit pattern is valid, so the kernel may fill them.
///
/// # Safety
/// Implementors must be plain integers or `repr(C)` structs of them.
unsafe trait Plain: Default {}
// SAFETY: plain integers and an all-integer `repr(C)` struct.
unsafe impl Plain for i32 {}
unsafe impl Plain for u64 {}
unsafe impl Plain for XswUsage {}

/// A fixed-size sysctl value; `None` if the name is unknown or the size differs.
fn sysctl<T: Plain>(name: &CStr) -> Option<T> {
    let mut out = T::default();
    let mut len = size_of::<T>();
    // SAFETY: `out` is a writable buffer of `len` bytes.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&raw mut out).cast::<c_void>(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && len == size_of::<T>()).then_some(out)
}

#[cfg(test)]
pub(super) fn memory_for_test(
    internal: u32,
    purgeable: u32,
    wired: u32,
    compressed: u32,
    external: u32,
    page: u64,
    total: u64,
) -> MemoryData {
    let vm = VmStatistics64 {
        internal_page_count: internal,
        purgeable_count: purgeable,
        wire_count: wired,
        compressor_page_count: compressed,
        external_page_count: external,
        ..VmStatistics64::default()
    };
    memory_from_vm(&vm, page, total, 0, 0, MemoryPressure::Normal)
}

#[cfg(test)]
pub(super) fn loopback_bytes() -> Option<(u64, u64)> {
    // SAFETY: NUL-terminated name.
    if_bytes(unsafe { libc::if_nametoindex(c"lo0".as_ptr()) })
}

#[cfg(test)]
pub(super) fn read_memory_now() -> MemoryData {
    read_memory(&Host::new())
}
