//! `sys.audio`: CoreAudio property listeners on the default output device.
//!
//! Listener client data is an instance id looked up in a static registry
//! rather than a pointer, so a callback that races with removal can never
//! touch freed memory. CoreAudio calls are never made while the registry
//! lock is held, because the HAL may hold its own lock while dispatching.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use super::Emit;
use super::cf::{self, CFTypeRef};
use crate::model::{AudioData, ProviderEvent};

type AudioObjectId = u32;
type OsStatus = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

type ListenerProc =
    extern "C" fn(AudioObjectId, u32, *const PropertyAddress, *mut c_void) -> OsStatus;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectHasProperty(object: AudioObjectId, address: *const PropertyAddress) -> u8;
    fn AudioObjectIsPropertySettable(
        object: AudioObjectId,
        address: *const PropertyAddress,
        settable: *mut u8,
    ) -> OsStatus;
    fn AudioObjectGetPropertyData(
        object: AudioObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: *mut u32,
        data: *mut c_void,
    ) -> OsStatus;
    fn AudioObjectSetPropertyData(
        object: AudioObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        data_size: u32,
        data: *const c_void,
    ) -> OsStatus;
    fn AudioObjectAddPropertyListener(
        object: AudioObjectId,
        address: *const PropertyAddress,
        listener: ListenerProc,
        client_data: *mut c_void,
    ) -> OsStatus;
    fn AudioObjectRemovePropertyListener(
        object: AudioObjectId,
        address: *const PropertyAddress,
        listener: ListenerProc,
        client_data: *mut c_void,
    ) -> OsStatus;
}

// `kAudioHardwareServiceDeviceProperty_VirtualMainVolume` is an AudioToolbox
// constant served by the HAL itself; linking keeps the service available.
#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {}

const fn fourcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const SYSTEM_OBJECT: AudioObjectId = 1;
const UNKNOWN_OBJECT: AudioObjectId = 0;
const SCOPE_GLOBAL: u32 = fourcc(b"glob");
const SCOPE_OUTPUT: u32 = fourcc(b"outp");
const ELEMENT_MAIN: u32 = 0;

const DEFAULT_OUTPUT: PropertyAddress = PropertyAddress {
    selector: fourcc(b"dOut"),
    scope: SCOPE_GLOBAL,
    element: ELEMENT_MAIN,
};
const VIRTUAL_MAIN_VOLUME: PropertyAddress = PropertyAddress {
    selector: fourcc(b"vmvc"),
    scope: SCOPE_OUTPUT,
    element: ELEMENT_MAIN,
};
const MUTE: PropertyAddress = PropertyAddress {
    selector: fourcc(b"mute"),
    scope: SCOPE_OUTPUT,
    element: ELEMENT_MAIN,
};
const NAME: PropertyAddress = PropertyAddress {
    selector: fourcc(b"lnam"),
    scope: SCOPE_GLOBAL,
    element: ELEMENT_MAIN,
};
const DEVICE_PROPS: [PropertyAddress; 3] = [VIRTUAL_MAIN_VOLUME, MUTE, NAME];

struct Instance {
    emit: Emit,
    device: AudioObjectId,
}

static REGISTRY: Mutex<BTreeMap<usize, Instance>> = Mutex::new(BTreeMap::new());
static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

fn registry() -> std::sync::MutexGuard<'static, BTreeMap<usize, Instance>> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

fn has(object: AudioObjectId, addr: &PropertyAddress) -> bool {
    // SAFETY: valid address pointer.
    object != UNKNOWN_OBJECT && unsafe { AudioObjectHasProperty(object, addr) } != 0
}

fn settable(object: AudioObjectId, addr: &PropertyAddress) -> bool {
    let mut out = 0u8;
    // SAFETY: valid pointers.
    let status = unsafe { AudioObjectIsPropertySettable(object, addr, &mut out) };
    status == 0 && out != 0
}

fn get<T: Copy + Default>(object: AudioObjectId, addr: &PropertyAddress) -> Option<T> {
    if !has(object, addr) {
        return None;
    }
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    // SAFETY: `value` is a `size`-byte POD out buffer.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            addr,
            0,
            std::ptr::null(),
            &mut size,
            (&raw mut value).cast(),
        )
    };
    (status == 0 && size as usize == size_of::<T>()).then_some(value)
}

fn set<T: Copy>(object: AudioObjectId, addr: &PropertyAddress, value: T) -> bool {
    if !has(object, addr) || !settable(object, addr) {
        return false;
    }
    // SAFETY: `value` is a POD of the declared size.
    let status = unsafe {
        AudioObjectSetPropertyData(
            object,
            addr,
            0,
            std::ptr::null(),
            size_of::<T>() as u32,
            (&raw const value).cast(),
        )
    };
    status == 0
}

pub fn default_output_device() -> AudioObjectId {
    get::<AudioObjectId>(SYSTEM_OBJECT, &DEFAULT_OUTPUT).unwrap_or(UNKNOWN_OBJECT)
}

fn device_name(device: AudioObjectId) -> String {
    if !has(device, &NAME) {
        return String::new();
    }
    let mut value: CFTypeRef = std::ptr::null();
    let mut size = size_of::<CFTypeRef>() as u32;
    // SAFETY: the HAL returns a +1 `CFStringRef`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            &NAME,
            0,
            std::ptr::null(),
            &mut size,
            (&raw mut value).cast(),
        )
    };
    if status != 0 || value.is_null() {
        return String::new();
    }
    // SAFETY: we own `value`.
    unsafe {
        let name = cf::string_from_cf(value).unwrap_or_default();
        cf::CFRelease(value);
        name
    }
}

pub fn read_device(device: AudioObjectId) -> AudioData {
    if device == UNKNOWN_OBJECT {
        return AudioData::default();
    }
    let volume = get::<f32>(device, &VIRTUAL_MAIN_VOLUME);
    let settable = volume.is_some() && settable(device, &VIRTUAL_MAIN_VOLUME);
    AudioData {
        percent: volume.map(|v| (v.clamp(0.0, 1.0) * 100.0).round() as u32),
        muted: get::<u32>(device, &MUTE).is_some_and(|m| m != 0),
        settable,
        device_name: device_name(device),
    }
}

pub fn read_default() -> AudioData {
    read_device(default_output_device())
}

pub fn toggle_mute() {
    let device = default_output_device();
    if let Some(muted) = get::<u32>(device, &MUTE) {
        set::<u32>(device, &MUTE, u32::from(muted == 0));
    }
}

pub fn set_percent(percent: u32) {
    let device = default_output_device();
    let scalar = percent.min(100) as f32 / 100.0;
    set::<f32>(device, &VIRTUAL_MAIN_VOLUME, scalar);
}

pub fn step(delta_percent: i32) {
    let Some(current) = read_default().percent else {
        return;
    };
    let next = (i64::from(current) + i64::from(delta_percent)).clamp(0, 100);
    set_percent(next as u32);
}

fn add_device_listeners(device: AudioObjectId, id: usize) {
    for addr in &DEVICE_PROPS {
        if has(device, addr) {
            // SAFETY: `id` is an opaque token, never dereferenced.
            unsafe { AudioObjectAddPropertyListener(device, addr, listener, id as *mut c_void) };
        }
    }
}

fn remove_device_listeners(device: AudioObjectId, id: usize) {
    if device == UNKNOWN_OBJECT {
        return;
    }
    for addr in &DEVICE_PROPS {
        // SAFETY: removing a listener that was never added is a harmless error.
        unsafe { AudioObjectRemovePropertyListener(device, addr, listener, id as *mut c_void) };
    }
}

extern "C" fn listener(
    object: AudioObjectId,
    count: u32,
    addrs: *const PropertyAddress,
    client: *mut c_void,
) -> OsStatus {
    let id = client as usize;
    // SAFETY: the HAL passes `count` addresses.
    let addrs = unsafe { std::slice::from_raw_parts(addrs, count as usize) };
    if object == SYSTEM_OBJECT && addrs.iter().any(|a| a.selector == DEFAULT_OUTPUT.selector) {
        rebind(id);
    }
    publish(id);
    0
}

fn rebind(id: usize) {
    let Some(old) = registry().get(&id).map(|i| i.device) else {
        return;
    };
    let new = default_output_device();
    if new == old {
        return;
    }
    remove_device_listeners(old, id);
    add_device_listeners(new, id);
    let still_active = match registry().get_mut(&id) {
        Some(inst) => {
            inst.device = new;
            true
        }
        None => false,
    };
    if !still_active {
        // Stopped while we were re-attaching: undo our own registration.
        remove_device_listeners(new, id);
    }
}

fn publish(id: usize) {
    let Some((emit, device)) = registry()
        .get(&id)
        .map(|i| (std::sync::Arc::clone(&i.emit), i.device))
    else {
        return;
    };
    let data = read_device(device);
    if registry().contains_key(&id) {
        emit.as_ref()(ProviderEvent::Audio(data));
    }
}

pub struct AudioProvider {
    id: usize,
}

impl AudioProvider {
    pub fn start(emit: Emit) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let device = default_output_device();
        registry().insert(id, Instance { emit, device });
        // SAFETY: `id` is an opaque token, never dereferenced.
        unsafe {
            AudioObjectAddPropertyListener(
                SYSTEM_OBJECT,
                &DEFAULT_OUTPUT,
                listener,
                id as *mut c_void,
            )
        };
        add_device_listeners(device, id);
        // The default device may have changed between the read and the listener.
        rebind(id);
        publish(id);
        Self { id }
    }
}

impl Drop for AudioProvider {
    fn drop(&mut self) {
        let removed = registry().remove(&self.id);
        // SAFETY: see `start`.
        unsafe {
            AudioObjectRemovePropertyListener(
                SYSTEM_OBJECT,
                &DEFAULT_OUTPUT,
                listener,
                self.id as *mut c_void,
            )
        };
        if let Some(inst) = removed {
            remove_device_listeners(inst.device, self.id);
        }
    }
}
