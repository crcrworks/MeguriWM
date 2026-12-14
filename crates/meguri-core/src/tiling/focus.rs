//! Following the focus macOS reports, against the focus MeguriWM asked for.

use super::Tiling;
use super::types::Workspace;
use crate::event::WindowId;
use crate::world::World;
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub(super) struct FocusState {
    /// The focused window at the last update.
    pub(super) seen: Option<WindowId>,
    /// The focused window at the last update its app confirmed.
    pub(super) confirmed: Option<WindowId>,
    /// Focus asked of the platform and not seen yet, oldest first.
    pub(super) asked: Vec<WindowId>,
    /// The last window focused that was not opened quietly.
    pub(super) last: Option<WindowId>,
    /// The window the rules want focused ([`Tiling::take_focus`]).
    pub(super) next: Option<WindowId>,
    /// Windows a rule opened quietly (` silent`), and the window to give the focus
    /// back to: macOS focuses one as it opens, which must show nothing.
    pub(super) quiet: BTreeMap<WindowId, Option<WindowId>>,
}

impl Tiling {
    /// MeguriWM asked the platform to focus `id` (for a command, a drag or the
    /// pointer). Until its focus is seen, a switch may hide its workspace; its focus
    /// then shows nothing back. The focus of the pointer and the keys asked for just
    /// before a switch would otherwise bring the old workspace back for a moment.
    pub fn focus_asked(&mut self, id: WindowId) {
        self.focus.asked.retain(|&a| a != id);
        self.focus.asked.push(id);
        // At most a couple are under way; the oldest can only be stale.
        if self.focus.asked.len() > 4 {
            self.focus.asked.remove(0);
        }
    }

    pub fn focus_failed(&mut self, id: WindowId) {
        self.focus.asked.retain(|&a| a != id);
    }

    pub fn focused_window(&self, world: &World) -> Option<WindowId> {
        world
            .focused_window()
            .filter(|&id| !self.focus_elsewhere(world, id))
    }

    pub(super) fn focus_elsewhere(&self, world: &World, id: WindowId) -> bool {
        if self.settings.area.is_some() {
            return false;
        }
        let Some(focused) = self.focused.filter(|&m| self.area_of(world, m).is_some()) else {
            return false;
        };
        self.workspace_of(id)
            .and_then(|ws| self.monitor_of(ws))
            .is_some_and(|m| m != focused)
    }

    /// The window the rules want focused: the one the focus was taken from by a
    /// window a rule opened quietly, or a window a rule opened in a workspace it
    /// switched to while its app was not in front (macOS focuses it otherwise).
    pub fn take_focus(&mut self) -> Option<WindowId> {
        self.focus.next.take()
    }

    pub(super) fn follow_focus(&mut self, world: &World, focused: Option<WindowId>) {
        // Right after an app is activated, its focused window is the one it had when
        // last in front, until the app reports or MeguriWM reads the new one: a
        // click on another window of it (or a focus asked for one) would otherwise
        // show the workspace of the old one for a moment.
        let confirmed = world.focus_confirmed();
        if let Some(f) = focused
            && confirmed
            && let Some(mut ws) = self.workspace_of(f)
        {
            // A pinned window focused in a hidden workspace (it shows anyway) joins
            // the numbered one shown, as Hyprland's does, rather than showing its own.
            let pinned = self.pinned.contains(&f);
            if pinned
                && !self.is_shown(ws)
                && let Some(shown) = self.monitor_of(ws).and_then(|m| self.numbered(m))
            {
                ws = shown;
                self.floating.insert(f, ws);
            }
            self.recent.insert(ws, f);
            // The focus of a window asked for came: so did (or never will) that of
            // the ones asked for before it, which the focus thread carries out in
            // order, skipping all but the last waiting.
            let asked = self.focus.asked.iter().position(|&a| a == f);
            if let Some(i) = asked {
                self.focus.asked.drain(..=i);
            }
            // Focus moved there: the user switched to it (Cmd-Tab, the Dock), or its
            // app activated it. A carried window goes where it is let go instead. Not
            // a window MeguriWM asked to focus, whose workspace was hidden since
            // (the focus comes tens of milliseconds after it is asked for): the
            // switch that hid it focused another window after it. Nor another window
            // of the app of a window asked for, whose focus is still to come.
            let pid = |id| world.window(id).map(|w| w.pid);
            let pending = asked.is_some() || self.focus.asked.iter().any(|&a| pid(a) == pid(f));
            // A window opened quietly in a workspace without the focus, focused by
            // macOS as it opens: the focus goes back to the window it was taken from.
            let home = self.monitor_of(ws);
            let quiet = match self.focus.quiet.remove(&f) {
                Some(back) if home.and_then(|m| self.active(m)) != Some(ws) && !pinned => {
                    self.focus.next = back.filter(|&b| b != f && world.window(b).is_some());
                    true
                }
                _ => false,
            };
            if !quiet {
                self.focus.last = Some(f);
            }
            if focused != self.focus.confirmed && self.carrying() != Some(f) && !pending && !quiet {
                // A member of a group that did not show (Cmd-Tab, the Dock) shows in
                // its group's place.
                self.activate_member(world, f);
                // A window of a numbered workspace focused closes the special one
                // open over it, as in Hyprland; not a pinned one, which shows over
                // it, nor with `fallthrough`.
                if ws.as_special().is_none()
                    && !pinned
                    && !self.config.special.fallthrough
                    && let Some(m) = home
                    && let Some(s) = self.open_special(m)
                {
                    self.hide_special(m, s);
                }
                // Its tape brings it into view, before its workspace slides in.
                self.follow_scroll(world, f);
                // A special workspace opens, as Hyprland opens one with a window
                // focused in it; its window has the focus already.
                if !self.is_shown(ws)
                    && let Some(m) = home
                {
                    match ws {
                        Workspace::Number(_) => self.show_on(ws, m, true),
                        Workspace::Special(_) => {
                            self.open(world, ws, m);
                        }
                    }
                }
                if home.is_some() {
                    self.focused = home;
                }
            }
        }
        if confirmed {
            // The focus went to another window managed here: windows opened quietly
            // that it never came to are left be when it comes later (the user chose
            // them). Not to none, or to a window not managed yet, as while an app
            // starts.
            if focused != self.focus.confirmed
                && let Some(f) = focused
                && self.workspace_of(f).is_some()
                && !self.focus.quiet.contains_key(&f)
            {
                self.focus.quiet.clear();
            }
            self.focus.confirmed = focused;
        }
    }
}
