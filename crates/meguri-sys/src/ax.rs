//! Every call is a synchronous IPC to the target app, so elements are kept on the
//! app's own observer thread and never touched from the frame loop.

use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXIsProcessTrustedWithOptions, AXValue, AXValueType,
};
pub use objc2_application_services::{AXObserver, AXUIElement};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFRetained, CFRunLoop, CFString, CFType, CGPoint, CGSize,
    kCFRunLoopCommonModes,
};
use std::{
    ffi::c_void,
    fmt,
    hash::{Hash, Hasher},
    ptr::NonNull,
    sync::OnceLock,
};

unsafe extern "C" {
    fn _AXUIElementGetWindow(element: &AXUIElement, window: *mut u32) -> AXError;
}

pub struct StaticCfString(CFRetained<CFString>);

// SAFETY: these strings are created once and never mutated; immutable CF objects may
// be used from any thread.
unsafe impl Send for StaticCfString {}
// SAFETY: see above.
unsafe impl Sync for StaticCfString {}

macro_rules! cf_strings {
    ($($(#[$m:meta])* $name:ident = $value:literal;)*) => {
        $(
            $(#[$m])*
            pub fn $name() -> &'static CFString {
                static S: OnceLock<StaticCfString> = OnceLock::new();
                &S.get_or_init(|| StaticCfString(CFString::from_static_str($value))).0
            }
        )*
    };
}

/// `kAX…Attribute` are C macros, so they are not in the bindings.
pub mod attr {
    use super::*;
    cf_strings! {
        windows = "AXWindows";
        focused_window = "AXFocusedWindow";
        role = "AXRole";
        subrole = "AXSubrole";
        title = "AXTitle";
        minimized = "AXMinimized";
        fullscreen = "AXFullScreen";
        position = "AXPosition";
        size = "AXSize";
        /// Not every app has it.
        minimum_size = "AXMinimumSize";
        enhanced_user_interface = "AXEnhancedUserInterface";
        main = "AXMain";
        window = "AXWindow";
        children = "AXChildren";
        close_button = "AXCloseButton";
    }
}

pub mod action {
    use super::*;
    cf_strings! {
        raise = "AXRaise";
        press = "AXPress";
    }
}

pub mod notification {
    use super::*;
    cf_strings! {
        window_created = "AXWindowCreated";
        focused_window_changed = "AXFocusedWindowChanged";
        main_window_changed = "AXMainWindowChanged";
        element_destroyed = "AXUIElementDestroyed";
        title_changed = "AXTitleChanged";
        window_miniaturized = "AXWindowMiniaturized";
        window_deminiaturized = "AXWindowDeminiaturized";
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AxError(pub i32);

impl AxError {
    pub const FAILURE: Self = Self(-25200);
    pub const ILLEGAL_ARGUMENT: Self = Self(-25201);
    pub const INVALID_ELEMENT: Self = Self(-25202);
    pub const INVALID_OBSERVER: Self = Self(-25203);
    pub const CANNOT_COMPLETE: Self = Self(-25204);
    pub const ATTRIBUTE_UNSUPPORTED: Self = Self(-25205);
    pub const NOTIFICATION_UNSUPPORTED: Self = Self(-25207);
    pub const NOT_IMPLEMENTED: Self = Self(-25208);
    pub const NOTIFICATION_ALREADY_REGISTERED: Self = Self(-25209);
    pub const NOTIFICATION_NOT_REGISTERED: Self = Self(-25210);
    pub const API_DISABLED: Self = Self(-25211);
    pub const NO_VALUE: Self = Self(-25212);

    fn name(self) -> &'static str {
        match self {
            Self::FAILURE => "Failure",
            Self::ILLEGAL_ARGUMENT => "IllegalArgument",
            Self::INVALID_ELEMENT => "InvalidUIElement",
            Self::INVALID_OBSERVER => "InvalidUIElementObserver",
            Self::CANNOT_COMPLETE => "CannotComplete",
            Self::ATTRIBUTE_UNSUPPORTED => "AttributeUnsupported",
            Self::NOTIFICATION_UNSUPPORTED => "NotificationUnsupported",
            Self::NOT_IMPLEMENTED => "NotImplemented",
            Self::NOTIFICATION_ALREADY_REGISTERED => "NotificationAlreadyRegistered",
            Self::NOTIFICATION_NOT_REGISTERED => "NotificationNotRegistered",
            Self::API_DISABLED => "APIDisabled",
            Self::NO_VALUE => "NoValue",
            _ => "Unknown",
        }
    }

    fn check(e: AXError) -> std::result::Result<(), Self> {
        if e.0 == 0 { Ok(()) } else { Err(Self(e.0)) }
    }
}

impl fmt::Debug for AxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.name(), self.0)
    }
}

impl fmt::Display for AxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for AxError {}

pub type Result<T> = std::result::Result<T, AxError>;

/// Never prompts.
pub fn is_trusted() -> bool {
    // SAFETY: `None` options are allowed.
    unsafe { AXIsProcessTrustedWithOptions(None) }
}

#[derive(Clone)]
pub struct Element(CFRetained<AXUIElement>);

impl PartialEq for Element {
    fn eq(&self, other: &Self) -> bool {
        *self.0 == *other.0
    }
}

impl Eq for Element {}

impl Hash for Element {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (*self.0).hash(state)
    }
}

impl fmt::Debug for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Element({:p})", &*self.0)
    }
}

impl Element {
    pub fn application(pid: i32) -> Self {
        // SAFETY: creating an element for any pid is valid; calls fail if it is gone.
        Self(unsafe { AXUIElement::new_application(pid) })
    }

    /// # Safety
    /// `element` must point to a live `AXUIElement`.
    pub unsafe fn retain(element: NonNull<AXUIElement>) -> Self {
        // SAFETY: caller guarantees a live element.
        Self(unsafe { CFRetained::retain(element) })
    }

    pub fn raw(&self) -> &AXUIElement {
        &self.0
    }

    /// Bounds how long each call on this element (and, for an application element,
    /// its windows) may block.
    pub fn set_messaging_timeout(&self, seconds: f32) -> Result<()> {
        // SAFETY: plain call on a live element.
        AxError::check(unsafe { self.0.set_messaging_timeout(seconds) })
    }

    pub fn copy(&self, name: &CFString) -> Result<Option<CFRetained<CFType>>> {
        let mut value: *const CFType = std::ptr::null();
        // SAFETY: `value` is a valid out-pointer; a returned value is +1.
        let e = unsafe { self.0.copy_attribute_value(name, NonNull::from(&mut value)) };
        match AxError::check(e) {
            // SAFETY: non-null copies are owned by us.
            Ok(()) => {
                Ok(NonNull::new(value.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) }))
            }
            Err(AxError::NO_VALUE | AxError::ATTRIBUTE_UNSUPPORTED) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn string(&self, name: &CFString) -> Result<Option<String>> {
        Ok(self.copy(name)?.and_then(value_string))
    }

    pub fn bool(&self, name: &CFString) -> Result<Option<bool>> {
        Ok(self.copy(name)?.and_then(value_bool))
    }

    /// The process the element belongs to.
    pub fn pid(&self) -> Option<i32> {
        let mut pid: i32 = 0;
        // SAFETY: `pid` is a valid out-pointer.
        AxError::check(unsafe { self.0.pid(NonNull::from(&mut pid)) }).ok()?;
        Some(pid)
    }

    pub fn role(&self) -> Option<String> {
        self.string(attr::role()).ok().flatten()
    }

    /// The window `self` is in, or `self` when it is one.
    pub fn window(&self) -> Option<Element> {
        if self.role().as_deref() == Some("AXWindow") {
            return Some(self.clone());
        }
        self.element(attr::window()).ok().flatten()
    }

    /// Its position and size, in global top-left points.
    pub fn frame(&self) -> Option<(CGPoint, CGSize)> {
        let position = self.copy(attr::position()).ok().flatten()?;
        let size = self.copy(attr::size()).ok().flatten()?;
        Some((value_point(position)?, value_size(size)?))
    }

    pub fn element(&self, name: &CFString) -> Result<Option<Element>> {
        Ok(self.copy(name)?.and_then(value_element))
    }

    pub fn elements(&self, name: &CFString) -> Result<Vec<Element>> {
        let Some(value) = self.copy(name)? else {
            return Ok(Vec::new());
        };
        let Ok(array) = value.downcast::<CFArray>() else {
            return Ok(Vec::new());
        };
        // SAFETY: CFArray elements are CF objects; each is type-checked by downcast.
        let items = unsafe { array.cast_unchecked::<CFType>() };
        Ok(items.iter().filter_map(value_element).collect())
    }

    /// One IPC for all of `names`.
    pub fn copy_multiple(&self, names: &[&CFString]) -> Result<Vec<Option<CFRetained<CFType>>>> {
        let array = CFArray::from_objects(names);
        let mut values: *const CFArray = std::ptr::null();
        // SAFETY: `values` is a valid out-pointer; the returned array is +1.
        let e = unsafe {
            self.0.copy_multiple_attribute_values(
                array.as_opaque(),
                AXCopyMultipleAttributeOptions(0),
                NonNull::from(&mut values),
            )
        };
        AxError::check(e)?;
        let Some(values) = NonNull::new(values.cast_mut()) else {
            return Ok(vec![None; names.len()]);
        };
        // SAFETY: owned copy, see above.
        let values = unsafe { CFRetained::from_raw(values) };
        // SAFETY: CFArray elements are CF objects.
        let items = unsafe { values.cast_unchecked::<CFType>() };
        let mut out: Vec<_> = items
            .iter()
            .map(|v| if is_ax_error_value(&v) { None } else { Some(v) })
            .collect();
        out.resize(names.len(), None);
        Ok(out)
    }

    pub fn is_settable(&self, name: &CFString) -> Result<bool> {
        let mut settable: u8 = 0;
        // SAFETY: valid out-pointer.
        let e = unsafe {
            self.0
                .is_attribute_settable(name, NonNull::from(&mut settable))
        };
        AxError::check(e)?;
        Ok(settable != 0)
    }

    pub fn set(&self, name: &CFString, value: &CFType) -> Result<()> {
        // SAFETY: plain call on live objects; AX copies the value.
        AxError::check(unsafe { self.0.set_attribute_value(name, value) })
    }

    pub fn set_bool(&self, name: &CFString, value: bool) -> Result<()> {
        self.set(name, CFBoolean::new(value))
    }

    pub fn perform(&self, action: &CFString) -> Result<()> {
        // SAFETY: plain call on live objects.
        AxError::check(unsafe { self.0.perform_action(action) })
    }

    /// The app re-lays out and keeps the top-left corner of the frame as it knows it.
    pub fn set_size(&self, size: CGSize) -> Result<()> {
        let mut size = size;
        // SAFETY: the pointer matches the CGSize type; AXValueCreate copies it.
        let value = unsafe { AXValue::new(AXValueType::CGSize, NonNull::from(&mut size).cast()) }
            .ok_or(AxError::FAILURE)?;
        self.set(attr::size(), &value)
    }

    /// Windows are moved by WindowServer; this tells the app where its window already
    /// is, before a resize.
    pub fn set_position(&self, origin: CGPoint) -> Result<()> {
        let mut origin = origin;
        // SAFETY: as for `set_size`.
        let value =
            unsafe { AXValue::new(AXValueType::CGPoint, NonNull::from(&mut origin).cast()) }
                .ok_or(AxError::FAILURE)?;
        self.set(attr::position(), &value)
    }

    /// The size the app has its window at now. One IPC.
    pub fn size(&self) -> Option<CGSize> {
        value_size(self.copy(attr::size()).ok()??)
    }

    /// The smallest size the app says its window takes, if it says. One IPC; an app
    /// without the attribute, or an answer that is no size, gives `None`.
    pub fn minimum_size(&self) -> Option<CGSize> {
        let size = self.copy(attr::minimum_size()).ok()??;
        value_size(size).filter(|s| plausible_minimum_size(*s))
    }

    /// Presses the window's close button, as a click on it does: the app may ask
    /// first (unsaved changes). A window without one is left open.
    pub fn close(&self) -> Result<()> {
        let button = self
            .element(attr::close_button())?
            .ok_or(AxError::ATTRIBUTE_UNSUPPORTED)?;
        button.perform(action::press())
    }

    pub fn window_id(&self) -> Option<u32> {
        let mut id = 0u32;
        // SAFETY: valid out-pointer on a live element.
        let e = unsafe { _AXUIElementGetWindow(&self.0, &mut id) };
        (e.0 == 0 && id != 0).then_some(id)
    }
}

/// How long a query at a press waits for a busy app before giving up. It runs off the
/// input thread (`meguriwm`'s input), so this only bounds how late a classification
/// can arrive, not a press.
const HIT_TIMEOUT: f32 = 0.25;

/// The element at `at` (global top-left points), or `None` if accessibility cannot
/// tell within [`HIT_TIMEOUT`].
pub fn element_at(at: CGPoint) -> Option<Element> {
    // SAFETY: creating the system-wide element is always valid.
    let system = unsafe { AXUIElement::new_system_wide() };
    // SAFETY: plain call on a live element.
    let _ = unsafe { system.set_messaging_timeout(HIT_TIMEOUT) };
    let mut found: *const AXUIElement = std::ptr::null();
    // SAFETY: `found` is a valid out-pointer for a +1 element.
    let e = unsafe {
        system.copy_element_at_position(at.x as f32, at.y as f32, NonNull::from(&mut found))
    };
    AxError::check(e).ok()?;
    let element = NonNull::new(found.cast_mut())?;
    // SAFETY: the call returned a +1 element.
    let element = unsafe { Element::retain(element) };
    let _ = element.set_messaging_timeout(HIT_TIMEOUT);
    Some(element)
}

/// The app at `at` and whether it draws the window's title bar itself: a child element
/// covering the whole window means a full-size content view, where the strip a native
/// title bar would take is the app's own (browsers, Electron apps, Music). `None` when
/// accessibility cannot tell.
pub fn self_drawn_title_bar(at: CGPoint) -> Option<(i32, bool)> {
    let element = element_at(at)?;
    let pid = element.pid()?;
    let window = element.window()?;
    let (origin, size) = window.frame()?;
    let children = window.elements(attr::children()).ok()?;
    let full = children.iter().any(|child| {
        child.frame().is_some_and(|(at, extent)| {
            (at.x - origin.x).abs() < 1.0
                && (at.y - origin.y).abs() < 1.0
                && (extent.width - size.width).abs() < 1.0
                && (extent.height - size.height).abs() < 1.0
        })
    });
    Some((pid, full))
}

pub fn value_string(v: CFRetained<CFType>) -> Option<String> {
    v.downcast::<CFString>().ok().map(|s| s.to_string())
}

pub fn value_bool(v: CFRetained<CFType>) -> Option<bool> {
    v.downcast::<CFBoolean>().ok().map(|b| b.as_bool())
}

pub fn value_element(v: CFRetained<CFType>) -> Option<Element> {
    v.downcast::<AXUIElement>().ok().map(Element)
}

pub fn value_point(v: CFRetained<CFType>) -> Option<CGPoint> {
    let v = v.downcast::<AXValue>().ok()?;
    let mut p = CGPoint::default();
    // SAFETY: the out-pointer matches the requested CGPoint type.
    unsafe { v.value(AXValueType::CGPoint, NonNull::from(&mut p).cast()) }.then_some(p)
}

pub fn value_size(v: CFRetained<CFType>) -> Option<CGSize> {
    let v = v.downcast::<AXValue>().ok()?;
    let mut s = CGSize::default();
    // SAFETY: the out-pointer matches the requested CGSize type.
    unsafe { v.value(AXValueType::CGSize, NonNull::from(&mut s).cast()) }.then_some(s)
}

fn is_ax_error_value(v: &CFType) -> bool {
    v.downcast_ref::<AXValue>()
        // SAFETY: plain getter on a live AXValue.
        .is_some_and(|v| unsafe { v.r#type() } == AXValueType::AXError)
}

pub type ObserverCallback = unsafe extern "C-unwind" fn(
    observer: NonNull<AXObserver>,
    element: NonNull<AXUIElement>,
    notification: NonNull<CFString>,
    refcon: *mut c_void,
);

/// Callbacks run on the run loop the observer is scheduled on, so each app thread
/// owns its observer.
pub struct Observer(CFRetained<AXObserver>);

impl Observer {
    pub fn new(pid: i32, callback: ObserverCallback) -> Result<Self> {
        let mut out: *mut AXObserver = std::ptr::null_mut();
        // SAFETY: valid out-pointer; the returned observer is +1.
        let e = unsafe { AXObserver::create(pid, Some(callback), NonNull::from(&mut out)) };
        AxError::check(e)?;
        let out = NonNull::new(out).ok_or(AxError::FAILURE)?;
        // SAFETY: owned (+1) observer.
        Ok(Self(unsafe { CFRetained::from_raw(out) }))
    }

    /// # Safety
    /// `refcon` is passed back to the callback and must be valid whenever it can fire.
    pub unsafe fn add(
        &self,
        element: &Element,
        name: &CFString,
        refcon: *mut c_void,
    ) -> Result<()> {
        // SAFETY: caller upholds the refcon contract.
        let e = unsafe { self.0.add_notification(element.raw(), name, refcon) };
        match AxError::check(e) {
            Err(AxError::NOTIFICATION_ALREADY_REGISTERED) => Ok(()),
            r => r,
        }
    }

    pub fn remove(&self, element: &Element, name: &CFString) -> Result<()> {
        // SAFETY: plain call on live objects.
        AxError::check(unsafe { self.0.remove_notification(element.raw(), name) })
    }

    pub fn schedule_on_current_run_loop(&self) {
        let Some(run_loop) = CFRunLoop::current() else {
            return;
        };
        // SAFETY: the source belongs to a live observer; the mode is a CF constant.
        unsafe {
            let source = self.0.run_loop_source();
            run_loop.add_source(Some(&source), kCFRunLoopCommonModes);
        }
    }
}

/// Larger than any display arrangement; an answer past it (or not positive, or not
/// finite) is the app's mistake and would break layout and the Dock's coordinate
/// checks.
const MAX_MINIMUM_SIZE: f64 = 100_000.0;

fn plausible_minimum_size(s: CGSize) -> bool {
    let ok = |v: f64| v.is_finite() && 0.0 < v && v <= MAX_MINIMUM_SIZE;
    ok(s.width) && ok(s.height)
}

#[cfg(test)]
mod minimum_size_tests {
    use super::*;

    #[test]
    fn only_positive_bounded_minimum_sizes_count() {
        let s = CGSize::new;
        assert!(plausible_minimum_size(s(200.0, 100.0)));
        assert!(plausible_minimum_size(s(MAX_MINIMUM_SIZE, 1.0)));
        for bad in [
            s(0.0, 100.0),
            s(100.0, -1.0),
            s(100_000.5, 10.0),
            s(f64::NAN, 10.0),
            s(10.0, f64::INFINITY),
        ] {
            assert!(!plausible_minimum_size(bad), "{bad:?}");
        }
    }
}
