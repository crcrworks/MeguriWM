//! macOS 26 only delivers Space notifications to a process that runs `NSApplication`,
//! so this owns the main thread.

use crate::{clock::Screen, core::Inbox};
use block2::RcBlock;
use meguri_core::{
    ActivationPolicy, AppInfo, Display, DisplayId, Event, Monitor, Pid, Rect, SpaceId,
};
use meguri_sys::{
    display,
    skylight::{self, ConnectionId},
};
use objc2::{MainThreadMarker, rc::Retained, runtime::ProtocolObject};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy,
    NSApplicationDidChangeScreenParametersNotification, NSRunningApplication, NSScreen,
    NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceApplicationKey,
    NSWorkspaceDidActivateApplicationNotification, NSWorkspaceDidHideApplicationNotification,
    NSWorkspaceDidLaunchApplicationNotification, NSWorkspaceDidTerminateApplicationNotification,
    NSWorkspaceDidUnhideApplicationNotification, NSWorkspaceDidWakeNotification,
    NSWorkspaceScreensDidWakeNotification,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSNotificationName, NSNumber, NSObjectProtocol, NSRect,
    ns_string,
};
use std::{
    cell::RefCell,
    collections::HashSet,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
};

type Token = Retained<ProtocolObject<dyn NSObjectProtocol>>;

/// Only regular apps are observed; one that becomes regular later is picked up when
/// it is activated.
#[derive(Default)]
struct Reported(HashSet<i32>);

pub fn run(mtm: MainThreadMarker, cid: ConnectionId, inbox: Arc<Inbox>) -> ! {
    let app = NSApplication::sharedApplication(mtm);
    // A WM never takes focus or shows a Dock icon.
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);

    let workspace = NSWorkspace::sharedWorkspace();
    let reported = Rc::new(RefCell::new(Reported::default()));
    let _tokens = observe(mtm, cid, &workspace, &inbox, &reported);

    // Before macOS moves windows for a display coming or going, so the core holds
    // the layout from the start of the change.
    let i = inbox.clone();
    if !display::on_reconfiguration(move |begins| {
        if begins {
            i.displays_changing();
        }
    }) {
        eprintln!("meguriwm: display changes are not watched before they happen");
    }
    inbox.event(Event::DisplaysChanged(displays(mtm, cid)));
    for running in workspace.runningApplications() {
        report_launch(&running, true, &inbox, &reported);
    }
    inbox.event(Event::InitialAppsListed);
    if let Some(front) = workspace.frontmostApplication() {
        activate(&front, &inbox, &reported);
    }

    app.run();
    // `run` only returns after `stop:`, which MeguriWM never sends.
    std::process::exit(0)
}

fn observe(
    mtm: MainThreadMarker,
    cid: ConnectionId,
    workspace: &NSWorkspace,
    inbox: &Arc<Inbox>,
    reported: &Rc<RefCell<Reported>>,
) -> Vec<Token> {
    let center = workspace.notificationCenter();
    let mut tokens = Vec::new();
    let mut on = |center: &NSNotificationCenter,
                  name: &NSNotificationName,
                  f: Box<dyn Fn(&NSNotification)>| {
        let block = RcBlock::new(move |n: NonNull<NSNotification>| {
            // SAFETY: the center passes a live notification for the call.
            let n = unsafe { n.as_ref() };
            // A panic must not unwind into NSNotificationCenter; drop the event.
            if catch_unwind(AssertUnwindSafe(|| f(n))).is_err() {
                eprintln!("meguriwm: panic in a workspace notification handler; event dropped");
            }
        });
        // SAFETY: a nil queue runs the block synchronously on the posting thread,
        // which is the main thread for workspace and application notifications.
        tokens.push(unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
        });
    };
    // SAFETY (all statics below): AppKit exports these constants for the process.
    let names = unsafe {
        (
            NSWorkspaceDidLaunchApplicationNotification,
            NSWorkspaceDidTerminateApplicationNotification,
            NSWorkspaceDidActivateApplicationNotification,
            NSWorkspaceDidHideApplicationNotification,
            NSWorkspaceDidUnhideApplicationNotification,
            NSWorkspaceActiveSpaceDidChangeNotification,
            NSApplicationDidChangeScreenParametersNotification,
            NSWorkspaceDidWakeNotification,
            NSWorkspaceScreensDidWakeNotification,
        )
    };
    let (launch, terminate, activated, hide, unhide, space, screens, woke, screens_woke) = names;

    let (i, r) = (inbox.clone(), reported.clone());
    on(
        &center,
        launch,
        Box::new(move |n| {
            if let Some(app) = running_app(n) {
                report_launch(&app, false, &i, &r);
            }
        }),
    );
    let (i, r) = (inbox.clone(), reported.clone());
    on(
        &center,
        terminate,
        Box::new(move |n| {
            if let Some(app) = running_app(n) {
                let pid = app.processIdentifier();
                if r.borrow_mut().0.remove(&pid) {
                    i.event(Event::AppTerminated(Pid(pid)));
                }
            }
        }),
    );
    let (i, r) = (inbox.clone(), reported.clone());
    on(
        &center,
        activated,
        Box::new(move |n| {
            if let Some(app) = running_app(n) {
                activate(&app, &i, &r);
            }
        }),
    );
    for (name, hidden) in [(hide, true), (unhide, false)] {
        let (i, r) = (inbox.clone(), reported.clone());
        on(
            &center,
            name,
            Box::new(move |n| {
                if let Some(app) = running_app(n) {
                    let pid = app.processIdentifier();
                    if r.borrow().0.contains(&pid) {
                        i.event(if hidden {
                            Event::AppHidden(Pid(pid))
                        } else {
                            Event::AppShown(Pid(pid))
                        });
                    }
                }
            }),
        );
    }
    let i = inbox.clone();
    on(
        &center,
        space,
        Box::new(move |_| {
            i.event(Event::ActiveSpaceChanged);
            i.event(Event::DisplaysChanged(displays(mtm, cid)));
        }),
    );
    let i = inbox.clone();
    on(
        &NSNotificationCenter::defaultCenter(),
        screens,
        Box::new(move |_| {
            i.event(Event::DisplaysChanged(displays(mtm, cid)));
            i.refresh_clock(Screen::fastest(mtm));
        }),
    );
    for name in [woke, screens_woke] {
        let i = inbox.clone();
        on(
            &center,
            name,
            Box::new(move |_| i.refresh_clock(Screen::fastest(mtm))),
        );
    }
    tokens
}

fn running_app(n: &NSNotification) -> Option<Retained<NSRunningApplication>> {
    // SAFETY: AppKit exports this constant for the process.
    let key = unsafe { NSWorkspaceApplicationKey };
    n.userInfo()?.objectForKey(key)?.downcast().ok()
}

fn app_info(app: &NSRunningApplication) -> AppInfo {
    let policy = app.activationPolicy();
    AppInfo {
        pid: Pid(app.processIdentifier()),
        bundle_id: app.bundleIdentifier().map(|s| s.to_string()),
        name: app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default(),
        policy: if policy == NSApplicationActivationPolicy::Regular {
            ActivationPolicy::Regular
        } else if policy == NSApplicationActivationPolicy::Accessory {
            ActivationPolicy::Accessory
        } else {
            ActivationPolicy::Prohibited
        },
        hidden: app.isHidden(),
    }
}

fn report_launch(
    app: &NSRunningApplication,
    initial: bool,
    inbox: &Inbox,
    reported: &RefCell<Reported>,
) {
    let info = app_info(app);
    if info.policy != ActivationPolicy::Regular || info.pid.0 == std::process::id() as i32 {
        return;
    }
    if reported.borrow_mut().0.insert(info.pid.0) {
        inbox.event(Event::AppLaunched { app: info, initial });
    }
}

fn activate(app: &NSRunningApplication, inbox: &Inbox, reported: &RefCell<Reported>) {
    report_launch(app, false, inbox, reported);
    inbox.event(Event::AppActivated(Pid(app.processIdentifier())));
}

/// Displays in global top-left coordinates. The visible area comes from `NSScreen`
/// (bottom-left origin relative to the primary display) and is flipped here.
fn displays(mtm: MainThreadMarker, cid: ConnectionId) -> Vec<Display> {
    let screens = NSScreen::screens(mtm);
    let primary_height = screens.firstObject().map_or(0.0, |s| s.frame().size.height);
    let key = ns_string!("NSScreenNumber");
    let visible: Vec<(u32, NSRect, f64, String)> = screens
        .iter()
        .filter_map(|screen| {
            let number = screen.deviceDescription().objectForKey(key)?;
            let number = number.downcast::<NSNumber>().ok()?;
            Some((
                number.unsignedIntValue(),
                screen.visibleFrame(),
                screen.backingScaleFactor(),
                screen.localizedName().to_string(),
            ))
        })
        .collect();
    display::active_displays(cid)
        .into_iter()
        .map(|d| {
            let bounds = Rect::new(
                d.bounds.origin.x,
                d.bounds.origin.y,
                d.bounds.size.width,
                d.bounds.size.height,
            );
            let screen = visible.iter().find(|(id, ..)| *id == d.id);
            let visible = screen.map_or(bounds, |(_, f, ..)| {
                Rect::new(
                    f.origin.x,
                    primary_height - (f.origin.y + f.size.height),
                    f.size.width,
                    f.size.height,
                )
            });
            Display {
                id: DisplayId(d.id),
                // Without a UUID (never seen), the id stands in for it.
                monitor: Monitor::named(&d.uuid.unwrap_or_else(|| format!("id:{}", d.id))),
                name: screen.map(|(.., name)| name.clone()).unwrap_or_default(),
                bounds,
                visible,
                current_space: d.current_space.map(SpaceId),
                scale: screen.map_or(1.0, |(_, _, scale, _)| *scale),
                fullscreen_space: d
                    .current_space
                    .is_some_and(|sid| skylight::space_is_fullscreen(cid, sid)),
            }
        })
        .collect()
}
