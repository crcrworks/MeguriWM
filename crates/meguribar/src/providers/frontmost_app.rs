//! `sys.frontmost_app`: `NSWorkspaceDidActivateApplicationNotification`.
//!
//! The notification is only posted on `NSWorkspace`'s own notification
//! center, never on `NSNotificationCenter.defaultCenter`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSRunningApplication, NSWorkspace, NSWorkspaceApplicationKey,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::NSNotification;

use super::{Emit, Observer};
use crate::model::{FrontmostAppData, ProviderEvent};

fn app_data(app: &NSRunningApplication) -> FrontmostAppData {
    FrontmostAppData {
        pid: app.processIdentifier(),
        bundle_id: app.bundleIdentifier().map(|s| s.to_string()),
        name: app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default(),
    }
}

pub fn read_frontmost() -> Option<FrontmostAppData> {
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|app| app_data(&app))
    })
}

fn from_notification(note: &NSNotification) -> Option<FrontmostAppData> {
    autoreleasepool(|_| {
        let info = note.userInfo()?;
        // SAFETY: extern static provided by AppKit.
        let key = unsafe { NSWorkspaceApplicationKey };
        let app = info.objectForKey(key)?;
        let app = app.downcast::<NSRunningApplication>().ok()?;
        Some(app_data(&app))
    })
}

pub struct FrontmostAppProvider {
    active: Arc<AtomicBool>,
    observer: Option<Observer>,
}

impl FrontmostAppProvider {
    pub fn start(emit: Emit) -> Self {
        let active = Arc::new(AtomicBool::new(true));
        // Held across read and emit, so the first read cannot be emitted after
        // a notification that came in meanwhile.
        let publishing = Arc::new(Mutex::new(()));

        let flag = Arc::clone(&active);
        let turn = Arc::clone(&publishing);
        let note_emit = Arc::clone(&emit);
        // SAFETY: extern static provided by AppKit.
        let name = unsafe { NSWorkspaceDidActivateApplicationNotification };
        let observer = autoreleasepool(|_| {
            let center = NSWorkspace::sharedWorkspace().notificationCenter();
            Observer::add(center, name, move |note| {
                let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
                if !flag.load(Ordering::Acquire) {
                    return;
                }
                let data = from_notification(note).or_else(read_frontmost);
                note_emit.as_ref()(ProviderEvent::FrontmostApp(data));
            })
        });
        // Read after the observer is in place, so an activation while starting
        // is either in this read or notified after it.
        {
            let _turn = publishing.lock().unwrap_or_else(PoisonError::into_inner);
            emit.as_ref()(ProviderEvent::FrontmostApp(read_frontmost()));
        }
        Self {
            active,
            observer: Some(observer),
        }
    }
}

impl Drop for FrontmostAppProvider {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        self.observer = None;
    }
}
