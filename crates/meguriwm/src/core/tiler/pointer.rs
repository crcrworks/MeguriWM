//! The pointer's focus, and focusing windows: off the core thread through the focus
//! thread, and within an app already in front through its own.

use super::Tiler;
use super::dress::stacked;
use crate::{
    core::inbox::{Action, Inbox, Move},
    observe::app::AppHandle,
    place::Companions,
};
use meguri_core::{
    FocusTrigger, Hovered, Pid, Point, Tiling, WindowId, World, in_front_at, workspace::hidden,
};
use meguri_sys::{
    process,
    thread::{Qos, set_current_qos},
};
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    thread,
    time::Instant,
};

impl Tiler {
    /// Not while a drag goes on (Hyprland keeps the focus while a button is held).
    /// The window under the pointer is the one in front as Hyprland has them
    /// ([`in_front_at`]).
    pub(in crate::core) fn follow_mouse(
        &mut self,
        world: &World,
        moves: &[Move],
        actions: &mut Vec<Action>,
    ) {
        let mut moved = false;
        for &(at, to, _) in moves {
            moved |= self.hover.moved(to, at);
        }
        let Some(&(_, at, under)) = moves.last() else {
            return;
        };
        if self.stopping.is_some() {
            return;
        }
        // The display under the pointer is focused, even while a drag goes on.
        if self.tiling.pointer_moved(world, at)
            && let Some(m) = self.tiling.focused_monitor()
        {
            actions.push(Action::MonitorFocused(m));
        }
        if !moved || !self.hover.settings().wants_moves() || self.tiling.dragging().is_some() {
            return;
        }
        // A column the camera carries under the pointer is not one it went to.
        if !self.camera_still(Instant::now()) {
            return;
        }
        // A launcher, Control Center or an authentication dialog in front keeps
        // the keyboard (as Hyprland keeps it on a layer that holds it): moving the
        // pointer over a tile would close it.
        if world
            .frontmost()
            .and_then(|pid| world.app(pid))
            .is_some_and(|a| a.info.policy != meguri_core::ActivationPolicy::Regular)
        {
            return;
        }
        let under = under.and_then(|id| self.hovered_at(world, at, id));
        // A popup key (a Chromium bubble, which closes as its window gets the focus
        // back) counts as the focus of the window it opened from, as Hyprland's do.
        // Until the key window is read, what it belongs to is not known: deciding
        // then would take a popup's window for another one.
        if world.focus_unread() {
            return;
        }
        let focused = world.focused_toplevel();
        // Without `follow_mouse = 1`, only going between a tile and a floating
        // window focuses; with a popup key, nothing does, as Hyprland changes no
        // focus while a popup holds the pointer.
        if self.hover.settings().mode != meguri_core::FollowMouse::Follow
            && focused != world.focused_window()
        {
            return;
        }
        let tiling = &self.tiling;
        let pick = self.hover.decide(at, under, focused, |id| {
            hovered(tiling, world, id).map(|h| h.floating)
        });
        if let Some(id) = pick {
            actions.push(Action::FollowedMouse(id));
            self.reraise = None;
            self.request_focus(world, id, false, true, actions);
            // Its tape brings it into view as far as `scrolling.follow_focus` says
            // for the pointer's focus.
            if self
                .tiling
                .focus_scrolling_window(id, FocusTrigger::Soft, world)
            {
                self.lay_out_again();
            }
        }
    }

    /// The window the pointer at `at` is over, with `under` WindowServer's.
    ///
    /// Without sublevels, a raised tile stays over a floating window until
    /// [`Tiler::keep_floats_in_front`] raises it again, and WindowServer finds the
    /// tile there meanwhile: focusing it would send the focus back and forth while the
    /// pointer moves (likewise a floating window over a pinned one). With sublevels
    /// WindowServer's window is the one shown; frames hold points a window does not
    /// show (rounded corners, its part on a display whose Space it is not on).
    fn hovered_at(&self, world: &World, at: Point, under: WindowId) -> Option<Hovered> {
        let tiling = &self.tiling;
        let u = hovered(tiling, world, under)?;
        if !self.placer.raises() || self.placer.layers() {
            return Some(u);
        }
        let shown = tiling.floating().filter(|&id| {
            id != u.id
                && hovered(tiling, world, id).is_some()
                && world
                    .window(id)
                    .is_some_and(|w| w.on_screen && !w.minimized())
        });
        let stacked = |id| stacked(tiling, world.window(id)?);
        hovered(
            tiling,
            world,
            in_front_at(at, stacked(u.id)?, shown.filter_map(stacked))?,
        )
    }

    /// Makes it key, but a window of the app already in front stays where it is
    /// among the windows ([`Tiler::focus_and_raise`] brings it forward).
    pub(super) fn focus(&mut self, world: &World, id: WindowId, actions: &mut Vec<Action>) {
        self.reraise = None;
        self.request_focus(world, id, false, false, actions);
    }

    /// The raise goes out at once, and again once the focus thread has focused it:
    /// an app brought to the front may stack its windows meanwhile.
    pub(super) fn focus_and_raise(
        &mut self,
        world: &World,
        id: WindowId,
        companions: &impl Companions,
        actions: &mut Vec<Action>,
    ) {
        let reported = self.request_focus(world, id, true, false, actions);
        self.reraise = reported.then_some(id);
        self.placer.raise(id, companions.companion(id));
    }

    pub(in crate::core) fn focused(&mut self, id: WindowId, companions: &impl Companions) {
        if self.reraise == Some(id) {
            self.reraise = None;
            if self.tiling.carrying() == Some(id) {
                self.placer.raise(id, companions.companion(id));
            }
        }
    }

    pub(in crate::core) fn focus_failed(&mut self, id: WindowId) {
        self.tiling.focus_failed(id);
        self.hover.failed(id);
        if self.followed == Some(id) {
            self.followed = None;
        }
        if self.reraise == Some(id) {
            self.reraise = None;
        }
    }

    /// Returns whether it went to the focus thread. Without the thread there is no
    /// report: it would come before anything else. With `followed`, the focus is the
    /// pointer's once it comes, unless asking for it fails.
    fn request_focus(
        &mut self,
        world: &World,
        id: WindowId,
        report: bool,
        followed: bool,
        actions: &mut Vec<Action>,
    ) -> bool {
        self.followed = None;
        let Some(w) = world.window(id) else {
            return false;
        };
        // Before asking: a focus failing at once forgets it ([`Tiler::focus_failed`]).
        if followed {
            self.followed = Some(id);
        }
        // Within the app in front (or the app of the window key now, as far as it is
        // known: a focus asked for may not have come yet), WindowServer's focus
        // leaves its key window as it is; the app's own thread raises it (AX). The
        // focus is the one the pointer decides from (a popup's is its window's), so
        // that what was asked for is told apart from it the same way.
        let focused = world.focused_toplevel();
        let key_app = self
            .hover
            .focused(focused)
            .and_then(|f| world.window(f))
            .map(|k| k.pid);
        if world.frontmost() == Some(w.pid) || key_app == Some(w.pid) {
            self.raise_in_app.push((w.pid, id));
        }
        self.hover.focusing(id, focused);
        self.tiling.focus_asked(id);
        if self
            .focuser
            .as_ref()
            .is_some_and(|f| f.0.send((w.pid, id, report)).is_ok())
        {
            return true;
        }
        if let Err(reason) = process::focus_window(w.pid.0, id.0) {
            self.focus_failed(id);
            actions.push(Action::FocusFailed { id, reason });
        }
        false
    }

    pub(in crate::core) fn raise_in_apps(&mut self, apps: &HashMap<Pid, AppHandle>) {
        for (pid, id) in self.raise_in_app.drain(..) {
            if let Some(handle) = apps.get(&pid) {
                handle.raise(id);
            }
        }
    }
}

/// A window of a workspace the pointer can focus: under a special workspace open,
/// one is passed over, as Hyprland's hit test does.
fn hovered(tiling: &Tiling, world: &World, id: WindowId) -> Option<Hovered> {
    let w = world.window(id)?;
    tiling.workspace_of(id)?;
    if tiling.is_physically_parked(id)
        || hidden(w.frame, world.displays())
        || tiling.under_special(id)
    {
        return None;
    }
    Some(Hovered {
        id,
        floating: !tiling.is_tiled(id),
        frame: w.frame,
    })
}

/// Windows are focused off the core thread: activating an app that is not frontmost
/// takes tens of milliseconds (`process::focus_window`; 30 ms for the fixture, 1 to
/// 5 ms once it is frontmost), in which the core would show no frame.
pub(super) type FocusRequest = (Pid, WindowId, bool);

pub(in crate::core) struct Focuser(pub(super) mpsc::Sender<FocusRequest>);

impl Focuser {
    pub(in crate::core) fn spawn(inbox: Arc<Inbox>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<FocusRequest>();
        thread::Builder::new()
            .name("meguri-focus".into())
            .spawn(move || {
                set_current_qos(Qos::UserInteractive);
                while let Ok(mut next) = rx.recv() {
                    while let Ok(later) = rx.try_recv() {
                        next = later;
                    }
                    let (pid, id, report) = next;
                    match process::focus_window(pid.0, id.0) {
                        Ok(()) if report => inbox.focused(id),
                        Ok(()) => {}
                        Err(reason) => inbox.focus_failed(id, reason),
                    }
                }
            })?;
        Ok(Self(tx))
    }
}
