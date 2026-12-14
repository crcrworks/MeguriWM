//! Window rules applied as windows arrive, workspace gap rules and shadow rules.

use super::Tiling;
use super::floating::{Resized, Restore, floats_at};
use super::types::Workspace;
use crate::event::{AppInfo, WindowId};
use crate::geometry::Rect;
use crate::layout::Gaps;
use crate::rule;
use crate::scrolling::ColumnWidth;
use crate::window_rule::{self, Scene, Statics, Subject};
use crate::world::{Manage, World};
use std::collections::BTreeMap;

/// Which dynamic effects the window rules have, read once a configuration: without
/// a rule saying one, no window is matched for it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Says {
    no_shadow: bool,
    dim_around: bool,
    border: bool,
}

impl Says {
    pub(super) fn of(rules: &[window_rule::WindowRule]) -> Self {
        use window_rule::Dynamic;
        let mut says = Self::default();
        for d in rules.iter().flat_map(|r| &r.dynamics) {
            match d {
                Dynamic::NoShadow(_) => says.no_shadow = true,
                Dynamic::DimAround(_) => says.dim_around = true,
                Dynamic::BorderSize(_) | Dynamic::BorderColor(_) => says.border = true,
            }
        }
        says
    }
}

#[derive(Debug, Default)]
pub(super) struct Rules {
    /// The title each managed window had when it was first seen.
    pub(super) mapped: BTreeMap<WindowId, String>,
    /// The static effects of the rules still to apply to a window that arrived.
    pub(super) arrivals: BTreeMap<WindowId, Statics>,
}

pub fn class_of(app: &AppInfo) -> &str {
    app.bundle_id.as_deref().unwrap_or(&app.name)
}

impl Tiling {
    /// A window seen at the first update was open before MeguriWM started: it joins
    /// the workspace with the focus on its own display, not on the focused one.
    pub(super) fn arriving(
        &mut self,
        world: &World,
        id: WindowId,
        frame: Rect,
    ) -> Option<Workspace> {
        let here = self.monitor_at(world, frame)?;
        if let Some(ws) = self.away.remove(&id) {
            if self.monitor_of(ws).is_none() {
                self.homes.insert(ws, here);
            }
            return Some(ws);
        }
        let monitor = match self.focused {
            Some(m) if self.updated && self.area_of(world, m).is_some() => m,
            _ => here,
        };
        let active = self.active(monitor)?;
        let ruled = self
            .rules
            .arrivals
            .get(&id)
            .and_then(|a| a.workspace)
            .and_then(|(to, silent)| Some((self.resolve(world, monitor, to)?, silent)));
        let Some((ws, silent)) = ruled else {
            return Some(active);
        };
        if ws == active {
            return Some(ws);
        }
        let home = self.home_for(world, ws, monitor);
        // A numbered workspace opens quietly under a special one open, as in
        // Hyprland. Windows open before MeguriWM started switch nothing.
        let forced = ws.as_special().is_none() && self.open_special(home).is_some();
        let front = world
            .window(id)
            .is_some_and(|w| world.frontmost() == Some(w.pid));
        if !self.updated {
            return Some(ws);
        }
        if silent || forced {
            // macOS focuses a window of the app in front as it opens; not one of an
            // app behind, which the user may switch to later.
            if front {
                let back = self
                    .focus
                    .last
                    .filter(|&b| self.workspace_of(b).is_some() && world.window(b).is_some())
                    .or_else(|| self.preferred(world, active));
                self.focus.quiet.insert(id, back);
            }
        } else {
            self.switch_to(world, ws, monitor);
            if !front {
                self.focus.next = Some(id);
            }
        }
        Some(ws)
    }

    /// A window rule ranks above a workspace rule, as in Hyprland.
    pub fn no_shadow(&self, world: &World, id: WindowId, focused: Option<WindowId>) -> bool {
        let dynamic = self.says.no_shadow;
        let Some(ws) = self
            .workspace_of(id)
            .filter(|_| dynamic || !self.config.shadow_rules.is_empty())
        else {
            return false;
        };
        if dynamic
            && let Some(b) = self
                .said(world, id, Some(ws), focused, window_rule::no_shadow)
                .flatten()
        {
            return b;
        }
        rule::no_shadow(&self.config.shadow_rules, &self.facts(ws))
    }

    /// Whether a window rule gives it Hyprland's `dim_around`, which only window rules
    /// can.
    pub fn dim_around(&self, world: &World, id: WindowId, focused: Option<WindowId>) -> bool {
        if !self.dims_around() {
            return false;
        }
        self.workspace_of(id)
            .and_then(|ws| self.said(world, id, Some(ws), focused, window_rule::dim_around))
            .flatten()
            .unwrap_or(false)
    }

    /// Whether any window rule says `dim_around`: without one, no window is looked at.
    pub fn dims_around(&self) -> bool {
        self.says.dim_around
    }

    /// The window's border by the window rules: `None` for none (`border_size` 0 or
    /// less), else the colours they give it. One not yet in a workspace (a new window
    /// waiting for the layout, every window while displays settle) is matched too, so
    /// that it does not get a border first; a `workspace` match holds for it only once
    /// it is in one.
    pub fn border(
        &self,
        world: &World,
        id: WindowId,
        focused: Option<WindowId>,
    ) -> Option<window_rule::BorderColor> {
        let none = Some(window_rule::BorderColor::default());
        if !self.says.border {
            return none;
        }
        self.said(
            world,
            id,
            self.workspace_of(id),
            focused,
            window_rule::border,
        )
        .unwrap_or(none)
    }

    /// What the window rules say of the window through `say`.
    fn said<T>(
        &self,
        world: &World,
        id: WindowId,
        ws: Option<Workspace>,
        focused: Option<WindowId>,
        say: fn(&[window_rule::WindowRule], &Subject) -> T,
    ) -> Option<T> {
        let w = world.window(id)?;
        let app = world.app(w.pid)?;
        let title = w.title.as_deref().unwrap_or_default();
        let subject = Subject {
            class: class_of(&app.info),
            title,
            initial_title: self.rules.mapped.get(&id).map_or(title, String::as_str),
            floating: self.floating.contains_key(&id),
            pinned: self.pinned.contains(&id),
            focused: focused == Some(id),
            grouped: self.groups.is_grouped(id),
            workspace: ws.map(|ws| self.facts(ws)),
        };
        Some(say(&self.config.window_rules, &subject))
    }

    /// Not those of the session taken up, which go back to where they were.
    pub(super) fn map_new(&mut self, world: &World) {
        self.rules
            .mapped
            .retain(|id, _| world.window(*id).is_some());
        let placed = &self.placed;
        self.rules
            .arrivals
            .retain(|id, _| world.window(*id).is_some() && !placed.contains_key(id));
        self.focus.quiet.retain(|id, _| world.window(*id).is_some());
        let new: Vec<WindowId> = world
            .windows()
            .filter(|w| {
                !self.rules.mapped.contains_key(&w.id)
                    && self.in_scope(world, w.pid)
                    && matches!(world.manage(w.id), Some(Manage::Tile | Manage::Float(_)))
            })
            .map(|w| w.id)
            .collect();
        for id in new {
            let title = world.window(id).and_then(|w| w.title.clone());
            self.rules.mapped.insert(id, title.unwrap_or_default());
            if self.config.window_rules.is_empty()
                || self.placed.contains_key(&id)
                || self.floating.contains_key(&id)
                || self.away.contains_key(&id)
            {
                continue;
            }
            let (Some(w), Some(manage)) = (world.window(id), world.manage(id)) else {
                continue;
            };
            let Some(app) = world.app(w.pid) else {
                continue;
            };
            let floating = matches!(manage, Manage::Float(_));
            let title = w.title.as_deref().unwrap_or_default();
            let statics = window_rule::statics(
                &self.config.window_rules,
                &Subject {
                    class: class_of(&app.info),
                    title,
                    initial_title: title,
                    floating,
                    // Not yet, as in Hyprland, where a window is matched before it is
                    // focused.
                    pinned: false,
                    focused: false,
                    grouped: false,
                    workspace: self
                        .monitor_at(world, w.frame)
                        .and_then(|m| self.active(m))
                        .map(|ws| self.facts(ws)),
                },
            );
            // Kept whether or not the window floats now, as Hyprland keeps it: a
            // window that floats as it opens may become one that tiles (an app that
            // turns its small window into a resizable one), and it floats still.
            match statics.float {
                Some(true) => {
                    self.floated.insert(id);
                }
                Some(false) => {
                    self.tiled.insert(id);
                }
                None => {}
            }
            if !statics.is_empty() {
                self.rules.arrivals.insert(id, statics);
            }
        }
    }

    pub(super) fn arrived(&mut self, world: &World, id: WindowId) {
        self.apply_group_rule(id);
        self.apply_always(id);
        if !self.floating.contains_key(&id) {
            self.rules.arrivals.remove(&id);
            return;
        }
        let Some(statics) = self.rules.arrivals.get_mut(&id) else {
            return;
        };
        statics.workspace = None;
        // Never pinned and grouped at once.
        if statics.pin.take() == Some(true) && !self.groups.is_grouped(id) {
            self.pinned.insert(id);
        }
        self.place_arrived(world, id);
    }

    /// Once it has a size to place it by: an app may show a window tiny before it
    /// draws it.
    pub(super) fn place_arrived(&mut self, world: &World, id: WindowId) {
        let (Some(w), Some(&ws)) = (world.window(id), self.floating.get(&id)) else {
            return;
        };
        if !floats_at(w.frame.size) {
            return;
        }
        let Some(statics) = self.rules.arrivals.remove(&id) else {
            return;
        };
        let (Some(monitor), Some(home)) = (self.area_of_ws(world, ws), self.monitor_of(ws)) else {
            return;
        };
        let scene = Scene {
            monitor,
            window: w.frame,
            cursor: (self.pointer.0)(),
        };
        let Some(frame) = window_rule::placed(&statics, scene) else {
            return;
        };
        if self.is_shown(ws) || self.pinned.contains(&id) {
            self.floats.resized.insert(
                id,
                Resized {
                    frame,
                    seen_origin: false,
                    seen_frame: false,
                },
            );
        } else if let Some(o) = Self::origin(world, home) {
            self.floats.restore.insert(
                id,
                Restore {
                    frame: frame.offset(-o.x, -o.y),
                    seen_parked: false,
                    given: true,
                },
            );
        }
    }

    /// The `scrolling_width` a window rule gives `id` as it enters a tape of `ws`:
    /// the one it arrived with, else as the rules say of it now.
    pub(super) fn scrolling_width_of(
        &self,
        world: &World,
        id: WindowId,
        ws: Workspace,
    ) -> Option<ColumnWidth> {
        if let Some(a) = self.rules.arrivals.get(&id) {
            return a.scrolling_width;
        }
        if self.config.window_rules.is_empty() {
            return None;
        }
        self.said(world, id, Some(ws), None, |rules, s| {
            window_rule::statics(rules, s).scrolling_width
        })
        .flatten()
    }

    /// Rules are matched every time, as Hyprland does, so a rule on the number of
    /// windows follows them.
    pub(super) fn gaps_of(&self, ws: Workspace) -> Gaps {
        if self.config.gap_rules.is_empty() {
            return self.config.gaps;
        }
        rule::gaps(&self.config.gap_rules, self.config.gaps, &self.facts(ws))
    }
}
