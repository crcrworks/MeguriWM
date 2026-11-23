//! Minimal raw CoreFoundation FFI shared by the IOKit and CoreAudio providers.

use std::ffi::{c_char, c_void};

pub type CFTypeRef = *const c_void;
pub type CFIndex = isize;
pub type CFTypeID = usize;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: CFIndex = 4;

#[repr(C)]
pub struct CFRunLoopSourceContext {
    pub version: CFIndex,
    pub info: *mut c_void,
    pub retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    pub release: Option<extern "C" fn(*const c_void)>,
    pub copy_description: Option<extern "C" fn(*const c_void) -> CFTypeRef>,
    pub equal: Option<extern "C" fn(*const c_void, *const c_void) -> u8>,
    pub hash: Option<extern "C" fn(*const c_void) -> usize>,
    pub schedule: Option<extern "C" fn(*mut c_void, CFTypeRef, CFTypeRef)>,
    pub cancel: Option<extern "C" fn(*mut c_void, CFTypeRef, CFTypeRef)>,
    pub perform: Option<extern "C" fn(*mut c_void)>,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFRunLoopDefaultMode: CFTypeRef;

    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;

    pub fn CFArrayGetCount(array: CFTypeRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(array: CFTypeRef, idx: CFIndex) -> CFTypeRef;
    pub fn CFDictionaryGetTypeID() -> CFTypeID;
    pub fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;

    pub fn CFNumberGetTypeID() -> CFTypeID;
    pub fn CFNumberGetValue(number: CFTypeRef, the_type: CFIndex, value_ptr: *mut c_void) -> u8;
    pub fn CFBooleanGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;

    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        num_bytes: CFIndex,
        encoding: u32,
        is_external_representation: u8,
    ) -> CFTypeRef;
    pub fn CFStringGetLength(s: CFTypeRef) -> CFIndex;
    pub fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    pub fn CFStringGetCString(
        s: CFTypeRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: u32,
    ) -> u8;

    pub fn CFRunLoopGetCurrent() -> CFTypeRef;
    pub fn CFRunLoopRun();
    pub fn CFRunLoopStop(rl: CFTypeRef);
    pub fn CFRunLoopWakeUp(rl: CFTypeRef);
    pub fn CFRunLoopAddSource(rl: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    pub fn CFRunLoopSourceCreate(
        alloc: CFTypeRef,
        order: CFIndex,
        context: *mut CFRunLoopSourceContext,
    ) -> CFTypeRef;
    pub fn CFRunLoopSourceSignal(source: CFTypeRef);
    pub fn CFRunLoopSourceInvalidate(source: CFTypeRef);
}

/// Owned (+1) CoreFoundation reference released on drop.
pub struct CfOwned(CFTypeRef);

impl CfOwned {
    /// Wraps a `Create`/`Copy` rule result; `None` when null.
    ///
    /// # Safety
    /// `ptr` must be null or a +1 CoreFoundation reference.
    pub unsafe fn from_create(ptr: CFTypeRef) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    pub fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        // SAFETY: we own one reference.
        unsafe { CFRelease(self.0) }
    }
}

pub fn cfstr(s: &str) -> CfOwned {
    // SAFETY: bytes are valid UTF-8 for the given length.
    let ptr = unsafe {
        CFStringCreateWithBytes(
            std::ptr::null(),
            s.as_ptr(),
            s.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
            0,
        )
    };
    // SAFETY: `CFStringCreateWithBytes` follows the Create rule.
    unsafe { CfOwned::from_create(ptr) }.expect("CFStringCreateWithBytes failed")
}

/// Reads a borrowed `CFString` into a Rust `String`.
///
/// # Safety
/// `s` must be null or a valid CoreFoundation object.
pub unsafe fn string_from_cf(s: CFTypeRef) -> Option<String> {
    if s.is_null() || unsafe { CFGetTypeID(s) != CFStringGetTypeID() } {
        return None;
    }
    let len = unsafe { CFStringGetLength(s) };
    let cap = unsafe { CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) } + 1;
    let mut buf = vec![0u8; cap.max(1) as usize];
    let ok = unsafe {
        CFStringGetCString(
            s,
            buf.as_mut_ptr().cast(),
            buf.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    buf.truncate(end);
    String::from_utf8(buf).ok()
}

/// # Safety
/// `dict` must be a valid `CFDictionary`.
pub unsafe fn dict_get(dict: CFTypeRef, key: &str) -> CFTypeRef {
    let key = cfstr(key);
    unsafe { CFDictionaryGetValue(dict, key.as_ptr()) }
}

/// # Safety
/// `v` must be null or a valid CoreFoundation object.
pub unsafe fn number_i64(v: CFTypeRef) -> Option<i64> {
    if v.is_null() || unsafe { CFGetTypeID(v) != CFNumberGetTypeID() } {
        return None;
    }
    let mut out = 0i64;
    let ok =
        unsafe { CFNumberGetValue(v, K_CF_NUMBER_SINT64_TYPE, (&raw mut out).cast::<c_void>()) };
    (ok != 0).then_some(out)
}

/// # Safety
/// `v` must be null or a valid CoreFoundation object.
pub unsafe fn boolean(v: CFTypeRef) -> Option<bool> {
    if v.is_null() || unsafe { CFGetTypeID(v) != CFBooleanGetTypeID() } {
        return None;
    }
    Some(unsafe { CFBooleanGetValue(v) } != 0)
}
