//! Which windows are tiled where, and the commands that change it. Every Space has
//! [`workspace::COUNT`] virtual workspaces and shows one of them; each workspace has
//! its own [`Dwindle`] tree. [`Tiling::update`] brings the trees in line with the
//! [`World`] and computes the frame every window it places should have: the tiles of
//! the workspaces shown on current Spaces at their place in the layout, and every
//! window of the other workspaces of those Spaces parked in a corner
//! ([`workspace::park`]).
//!
//! Only windows of apps in the [`Scope`] are ever placed: by default every regular
//! app but the excluded ones, or only the apps named explicitly.

use crate::border::outset;
use crate::event::{ActivationPolicy, AppInfo, Display, Pid, SpaceId, WindowId};
use crate::geometry::Rect;
use crate::layout::{Direction, Dwindle, Gaps, neighbor};
use crate::workspace::{self, hidden, park};
use crate::world::{Manage, World};
use std::collections::{BTreeMap, BTreeSet};

/// Apps whose windows may be laid out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Only these apps, by bundle id.
    Bundles(Vec<String>),
    /// Every regular app (one with a Dock icon) except these bundle ids and the
    /// process `own` (MeguriWM itself, whose border windows are never tiled).
    All { exclude: Vec<String>, own: Pid },
}

impl Scope {
    pub fn bundles(bundles: impl IntoIterator<Item = String>) -> Self {
        Self::Bundles(bundles.into_iter().collect())
    }

    pub fn all(exclude: impl IntoIterator<Item = String>, own: Pid) -> Self {
        Self::All {
            exclude: exclude.into_iter().collect(),
            own,
        }
    }

    pub fn contains(&self, app: &AppInfo) -> bool {
        match self {
            Self::Bundles(bundles) => app
                .bundle_id
                .as_ref()
                .is_some_and(|b| bundles.iter().any(|s| s == b)),
            Self::All { exclude, own } => {
                app.pid != *own
                    && app.policy == ActivationPolicy::Regular
                    && !app
                        .bundle_id
                        .as_ref()
                        .is_some_and(|b| exclude.iter().any(|s| s == b))
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub gaps: Gaps,
    /// Points kept around every tiled window for its border: a window's frame is
    /// its share of the layout less this on every side ([`crate::border`]).
    pub border: f64,
    /// Lay out only in this rectangle, on the display that contains its centre;
    /// windows on other displays are left alone. For development and tests, so a run
    /// stays in a corner of one screen.
    pub area: Option<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Focus(Direction),
    Swap(Direction),
    ToggleFloat,
    /// Shows this workspace (from 1) on the Space of the subject: with an area, the
    /// Space of its display.
    Workspace(u8),
    /// Moves the subject to this workspace of its Space and shows it there, as
    /// Hyprland's `movetoworkspace` does.
    MoveToWorkspace(u8),
}

/// What the platform layer has to do after [`Tiling::command`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Nothing changed: no subject, the subject is out of scope or parked, nothing
    /// lies in that direction, or the workspace is already shown.
    None,
    Focus(WindowId),
    /// The trees changed; call [`Tiling::update`] and apply the new targets.
    Relayout,
    /// Another workspace is shown: relayout as for [`Effect::Relayout`], and focus
    /// this window, if any. One is given only when the focused window was in the
    /// workspace that is now hidden.
    Switched(Option<WindowId>),
}

/// The frame a tiled window should have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub id: WindowId,
    pub pid: Pid,
    pub frame: Rect,
}

/// A virtual workspace: its Space and its number there, from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Workspace {
    pub space: SpaceId,
    pub number: u8,
}

#[derive(Debug, Default)]
struct Tree {
    dwindle: Dwindle,
    /// Where the next window goes: the window of the tree inserted or focused last,
    /// whichever came later. Once that one has left, the last window in layout order.
    anchor: Option<WindowId>,
}

#[derive(Debug)]
pub struct Tiling {
    scope: Scope,
    settings: Settings,
    trees: BTreeMap<Workspace, Tree>,
    /// Tiled windows and the workspace whose tree holds them.
    placed: BTreeMap<WindowId, Workspace>,
    /// Floating windows in scope and their workspace. They are parked with it, and
    /// placed only on their way back from their corner while it is shown.
    floating: BTreeMap<WindowId, Workspace>,
    /// Windows that left their workspace without closing (minimized, their app
    /// hidden, on another Space): they rejoin it when they come back on its Space.
    away: BTreeMap<WindowId, Workspace>,
    /// The workspace each Space shows; 1 if it has none here.
    shown: BTreeMap<SpaceId, u8>,
    /// Per workspace, its window focused or moved there last: the one focused when
    /// it is shown.
    recent: BTreeMap<Workspace, WindowId>,
    /// Where floating windows were when their workspace was hidden; they go back
    /// there when it is shown again.
    restore: BTreeMap<WindowId, Restore>,
    /// The focused window as the last update saw it. Focus moving to a window of a
    /// hidden workspace (the user switched to its app) shows that workspace.
    seen_focus: Option<WindowId>,
    /// Windows the last update parked.
    parked: BTreeSet<WindowId>,
    /// Workspaces shown since [`Tiling::take_switches`].
    switches: Vec<Workspace>,
    /// Tileable windows the user floated, and floating ones the user tiled.
    floated: BTreeSet<WindowId>,
    tiled: BTreeSet<WindowId>,
    targets: Vec<Target>,
    // Reused per update.
    frames: Vec<(WindowId, Rect)>,
    others: Vec<Rect>,
}

/// Where a floating window goes back to when its workspace is shown.
#[derive(Clone, Copy, Debug)]
struct Restore {
    frame: Rect,
    /// Whether it has been seen in its corner since. Until then the move there may
    /// still land, so it is not taken for back where it was.
    seen_parked: bool,
}

impl Tiling {
    pub fn new(scope: Scope, settings: Settings) -> Self {
        Self {
            scope,
            settings,
            trees: BTreeMap::new(),
            placed: BTreeMap::new(),
            floating: BTreeMap::new(),
            away: BTreeMap::new(),
            shown: BTreeMap::new(),
            recent: BTreeMap::new(),
            restore: BTreeMap::new(),
            seen_focus: None,
            parked: BTreeSet::new(),
            switches: Vec::new(),
            floated: BTreeSet::new(),
            tiled: BTreeSet::new(),
            targets: Vec::new(),
            frames: Vec::new(),
            others: Vec::new(),
        }
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Whether the app's windows may be placed.
    pub fn in_scope(&self, world: &World, pid: Pid) -> bool {
        world.app(pid).is_some_and(|a| self.scope.contains(&a.info))
    }

    pub fn is_tiled(&self, id: WindowId) -> bool {
        self.placed.contains_key(&id)
    }

    /// Whether the last update parked `id`: its workspace is hidden.
    pub fn is_parked(&self, id: WindowId) -> bool {
        self.parked.contains(&id)
    }

    /// The workspace a window in scope belongs to (tiled or floating).
    pub fn workspace_of(&self, id: WindowId) -> Option<Workspace> {
        self.placed
            .get(&id)
            .or_else(|| self.floating.get(&id))
            .copied()
    }

    /// The number of the workspace `space` shows.
    pub fn shown(&self, space: SpaceId) -> u8 {
        self.shown.get(&space).copied().unwrap_or(1)
    }

    /// The workspaces shown since the last call, in order.
    pub fn take_switches(&mut self) -> Vec<Workspace> {
        std::mem::take(&mut self.switches)
    }

    /// The targets computed by the last [`Tiling::update`].
    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    fn wants_tile(&self, world: &World, id: WindowId) -> bool {
        let Some(w) = world.window(id) else {
            return false;
        };
        if !self.in_scope(world, w.pid) {
            return false;
        }
        match world.manage(id) {
            Some(Manage::Tile) => !self.floated.contains(&id),
            Some(Manage::Float(_)) => self.tiled.contains(&id),
            _ => false,
        }
    }

    /// A window in scope that is managed but not tiled.
    fn wants_float(&self, world: &World, id: WindowId) -> bool {
        world
            .window(id)
            .is_some_and(|w| self.in_scope(world, w.pid))
            && matches!(world.manage(id), Some(Manage::Tile | Manage::Float(_)))
            && !self.wants_tile(world, id)
    }

    /// The current Space of the display a window is on: the one containing its
    /// centre, else the one it overlaps most. A window on no display has none.
    fn space_of(world: &World, frame: Rect) -> Option<SpaceId> {
        let displays = world.displays();
        let center = frame.center();
        displays
            .iter()
            .find(|d| d.bounds.contains(center))
            .or_else(|| {
                displays
                    .iter()
                    .map(|d| (d, d.bounds.intersection(&frame).area()))
                    .filter(|(_, overlap)| *overlap > 0.0)
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(d, _)| d)
            })
            .and_then(|d| d.current_space)
    }

    /// The workspace a window that just appeared on `frame` joins: the one it left
    /// without closing, if that is on its Space, else the one shown there.
    fn arriving(&mut self, world: &World, id: WindowId, frame: Rect) -> Option<Workspace> {
        let space = Self::space_of(world, frame)?;
        match self.away.remove(&id) {
            Some(ws) if ws.space == space => Some(ws),
            _ => Some(Workspace {
                space,
                number: self.shown(space),
            }),
        }
    }

    /// The displays laid out on, with their current Space and the rectangle tiles
    /// go in. Displays share a Space when they do not have separate Spaces (a system
    /// setting); its trees are laid out on the first one only, or each window would
    /// get a target on every display.
    fn surfaces<'a>(&self, displays: &'a [Display]) -> Vec<(&'a Display, SpaceId, Rect)> {
        let mut out: Vec<(&Display, SpaceId, Rect)> = Vec::new();
        for d in displays {
            let Some(space) = d.current_space else {
                continue;
            };
            if out.iter().any(|(_, s, _)| *s == space) {
                continue;
            }
            let area = match self.settings.area {
                Some(a) if d.bounds.contains(a.center()) => a,
                Some(_) => continue,
                None => d.visible,
            };
            out.push((d, space, area));
        }
        out
    }

    /// Brings the trees in line with the world and returns the targets: the frame of
    /// every tiled window of a shown workspace, of every floating one coming back
    /// with its workspace, and the parked frame of every window of the other
    /// workspaces, on current Spaces. Windows that stopped being tileable (closed,
    /// minimized, hidden, floated) leave their tree; new ones are inserted next to
    /// the focused window of the shown tree of their Space, and ones that left
    /// without closing into their own workspace's tree.
    pub fn update(&mut self, world: &World) -> &[Target] {
        self.floated.retain(|id| world.window(*id).is_some());
        self.tiled.retain(|id| world.window(*id).is_some());
        self.away.retain(|id, _| world.window(*id).is_some());
        let gone: Vec<WindowId> = self
            .placed
            .keys()
            .copied()
            .filter(|&id| !self.wants_tile(world, id))
            .collect();
        for id in gone {
            let Some(ws) = self.placed.remove(&id) else {
                continue;
            };
            if let Some(tree) = self.trees.get_mut(&ws) {
                tree.dwindle.remove(id);
                if tree.anchor == Some(id) {
                    tree.anchor = None;
                }
            }
            // A tile floated stays in its workspace, and so does one that is away.
            if self.wants_float(world, id) {
                self.floating.insert(id, ws);
            } else if world.window(id).is_some() {
                self.away.insert(id, ws);
            }
        }
        // Floating windows tiled again keep their workspace until they are inserted.
        let stale: Vec<WindowId> = self
            .floating
            .keys()
            .copied()
            .filter(|&id| !self.wants_float(world, id) && !self.wants_tile(world, id))
            .collect();
        for id in stale {
            if let Some(ws) = self.floating.remove(&id)
                && world.window(id).is_some()
            {
                self.away.insert(id, ws);
            }
        }
        let focused = world.focused_window();
        let new: Vec<WindowId> = world
            .windows()
            .map(|w| w.id)
            .filter(|id| !self.placed.contains_key(id) && self.wants_tile(world, *id))
            .collect();
        for id in new {
            let ws = match self.floating.remove(&id) {
                Some(ws) => ws,
                None => {
                    let Some(frame) = world.window(id).map(|w| w.frame) else {
                        continue;
                    };
                    let Some(ws) = self.arriving(world, id, frame) else {
                        continue;
                    };
                    ws
                }
            };
            let tree = self.trees.entry(ws).or_default();
            let near = focused
                .filter(|f| tree.dwindle.contains(*f))
                .or(tree.anchor);
            tree.dwindle.insert(id, near);
            tree.anchor = Some(id);
            self.placed.insert(id, ws);
        }
        let new: Vec<(WindowId, Rect)> = world
            .windows()
            .filter(|w| {
                !self.placed.contains_key(&w.id)
                    && !self.floating.contains_key(&w.id)
                    && self.wants_float(world, w.id)
            })
            .map(|w| (w.id, w.frame))
            .collect();
        for (id, frame) in new {
            if let Some(ws) = self.arriving(world, id, frame) {
                self.floating.insert(id, ws);
            }
        }
        let (floating, away) = (&self.floating, &self.away);
        self.restore
            .retain(|id, _| floating.contains_key(id) || away.contains_key(id));
        if let Some(f) = focused
            && let Some(ws) = self.workspace_of(f)
        {
            self.recent.insert(ws, f);
            if let Some(tree) = self.trees.get_mut(&ws)
                && tree.dwindle.contains(f)
            {
                tree.anchor = Some(f);
            }
            // Focus moved there: the user switched to it (Cmd-Tab, the Dock), or its
            // app activated it.
            if focused != self.seen_focus && self.shown(ws.space) != ws.number {
                self.show(ws);
            }
        }
        self.seen_focus = focused;
        self.trees.retain(|_, t| !t.dwindle.is_empty());
        self.lay_out(world);
        &self.targets
    }

    /// Computes the targets on every current Space.
    fn lay_out(&mut self, world: &World) {
        self.targets.clear();
        self.parked.clear();
        let displays = world.displays();
        let mut back = Vec::new();
        for (d, space, area) in self.surfaces(displays) {
            let number = self.shown(space);
            if let Some(tree) = self.trees.get(&Workspace { space, number }) {
                self.frames.clear();
                tree.dwindle
                    .layout(area, self.settings.gaps, &mut self.frames);
                push_tiles(world, &self.frames, self.settings.border, &mut self.targets);
            }
            self.others.clear();
            self.others
                .extend(displays.iter().filter(|o| o.id != d.id).map(|o| o.bounds));
            for (ws, tree) in &self.trees {
                if ws.space != space || ws.number == number {
                    continue;
                }
                for id in tree.dwindle.windows() {
                    if let Some(w) = world.window(id) {
                        self.targets.push(Target {
                            id,
                            pid: w.pid,
                            frame: parked(w.frame, d, displays, &self.others),
                        });
                        self.parked.insert(id);
                    }
                }
            }
            for (&id, &ws) in &self.floating {
                if ws.space != space {
                    continue;
                }
                let Some(w) = world.window(id) else {
                    continue;
                };
                let in_corner = hidden(w.frame, displays);
                if ws.number == number {
                    // Back to where it was while it is still in its corner; then it is
                    // left alone.
                    let Some(r) = self.restore.get_mut(&id) else {
                        continue;
                    };
                    if in_corner {
                        r.seen_parked = true;
                        self.targets.push(Target {
                            id,
                            pid: w.pid,
                            frame: r.frame,
                        });
                    } else if r.seen_parked {
                        back.push(id);
                    }
                    continue;
                }
                if in_corner {
                    if let Some(r) = self.restore.get_mut(&id) {
                        r.seen_parked = true;
                    }
                } else {
                    self.restore.insert(
                        id,
                        Restore {
                            frame: w.frame,
                            seen_parked: false,
                        },
                    );
                }
                self.targets.push(Target {
                    id,
                    pid: w.pid,
                    frame: parked(w.frame, d, displays, &self.others),
                });
                self.parked.insert(id);
            }
        }
        for id in back {
            self.restore.remove(&id);
        }
    }

    /// Where the parked windows go when MeguriWM stops: every hidden workspace laid
    /// out as if shown (so windows of different workspaces overlap), and floating
    /// windows where they were. Only parked windows get a target.
    pub fn unparked(&self, world: &World) -> Vec<Target> {
        let mut out = Vec::new();
        let mut frames = Vec::new();
        for (_, space, area) in self.surfaces(world.displays()) {
            let number = self.shown(space);
            for (ws, tree) in &self.trees {
                if ws.space != space || ws.number == number {
                    continue;
                }
                frames.clear();
                tree.dwindle.layout(area, self.settings.gaps, &mut frames);
                push_tiles(world, &frames, self.settings.border, &mut out);
            }
        }
        for (&id, r) in &self.restore {
            if self.floating.contains_key(&id)
                && let Some(w) = world.window(id)
            {
                out.push(Target {
                    id,
                    pid: w.pid,
                    frame: r.frame,
                });
            }
        }
        out.retain(|t| self.parked.contains(&t.id));
        out
    }

    /// Applies a command to `subject`, or to the focused window when `None`. A
    /// subject outside the scope is never acted on, nor is a parked one.
    pub fn command(
        &mut self,
        world: &World,
        command: Command,
        subject: Option<WindowId>,
    ) -> Effect {
        if let Command::Workspace(number) = command {
            return self.switch(world, number, subject);
        }
        let Some(subject) = subject.or_else(|| world.focused_window()) else {
            return Effect::None;
        };
        let Some(window) = world.window(subject) else {
            return Effect::None;
        };
        if !self.in_scope(world, window.pid) || self.is_parked(subject) {
            return Effect::None;
        }
        match command {
            Command::Focus(dir) => {
                let from = self.frame_of(world, subject);
                neighbor(from, dir, self.candidates(world, subject))
                    .map_or(Effect::None, Effect::Focus)
            }
            Command::Swap(dir) => {
                let Some(&ws) = self.placed.get(&subject) else {
                    return Effect::None;
                };
                let from = self.frame_of(world, subject);
                let same_tree = self
                    .targets
                    .iter()
                    .filter(|t| t.id != subject && self.placed.get(&t.id) == Some(&ws))
                    .map(|t| (t.id, t.frame));
                let Some(other) = neighbor(from, dir, same_tree) else {
                    return Effect::None;
                };
                let tree = self.trees.get_mut(&ws).expect("placed windows have a tree");
                if tree.dwindle.swap(subject, other) {
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            Command::ToggleFloat => {
                let tileable = matches!(world.manage(subject), Some(Manage::Tile));
                let floating = matches!(world.manage(subject), Some(Manage::Float(_)));
                if self.is_tiled(subject) {
                    if tileable {
                        self.floated.insert(subject);
                    } else {
                        self.tiled.remove(&subject);
                    }
                } else if tileable {
                    self.floated.remove(&subject);
                } else if floating {
                    self.tiled.insert(subject);
                } else {
                    return Effect::None;
                }
                Effect::Relayout
            }
            Command::MoveToWorkspace(number) => self.move_to(world, subject, number),
            Command::Workspace(_) => unreachable!("handled above"),
        }
    }

    /// Shows workspace `number` of the Space the command acts on.
    fn switch(&mut self, world: &World, number: u8, subject: Option<WindowId>) -> Effect {
        if !(1..=workspace::COUNT).contains(&number) {
            return Effect::None;
        }
        let Some(space) = self.command_space(world, subject) else {
            return Effect::None;
        };
        self.switch_to(world, Workspace { space, number })
    }

    /// The Space a workspace command acts on: with an area, the one of its display;
    /// otherwise the subject's (or the focused window's), else the first display's.
    fn command_space(&self, world: &World, subject: Option<WindowId>) -> Option<SpaceId> {
        let displays = world.displays();
        if let Some(area) = self.settings.area {
            return displays
                .iter()
                .find(|d| d.bounds.contains(area.center()))
                .and_then(|d| d.current_space);
        }
        subject
            .or_else(|| world.focused_window())
            .and_then(|id| {
                self.workspace_of(id).map(|ws| ws.space).or_else(|| {
                    world
                        .window(id)
                        .and_then(|w| Self::space_of(world, w.frame))
                })
            })
            .or_else(|| displays.first().and_then(|d| d.current_space))
    }

    /// Shows `to` on its Space. If the focused window was in the workspace hidden
    /// for it, focus goes to the window `to` focused last, else its first tile, else
    /// one of its floating windows; with `to` empty, it stays.
    fn switch_to(&mut self, world: &World, to: Workspace) -> Effect {
        let from = Workspace {
            space: to.space,
            number: self.shown(to.space),
        };
        if from == to {
            return Effect::None;
        }
        let leaving = world
            .focused_window()
            .is_some_and(|f| self.workspace_of(f) == Some(from));
        self.show(to);
        Effect::Switched(if leaving {
            self.preferred(world, to)
        } else {
            None
        })
    }

    fn show(&mut self, ws: Workspace) {
        self.shown.insert(ws.space, ws.number);
        self.switches.push(ws);
    }

    fn preferred(&self, world: &World, ws: Workspace) -> Option<WindowId> {
        self.recent
            .get(&ws)
            .copied()
            .filter(|&id| self.workspace_of(id) == Some(ws) && world.window(id).is_some())
            .or_else(|| {
                self.trees
                    .get(&ws)
                    .and_then(|t| t.dwindle.windows().first().copied())
            })
            .or_else(|| {
                self.floating
                    .iter()
                    .find(|(_, w)| **w == ws)
                    .map(|(id, _)| *id)
            })
    }

    /// Moves `subject` to workspace `number` of its Space (into its tree next to the
    /// window inserted or focused there last, when tiled), then shows it.
    fn move_to(&mut self, world: &World, subject: WindowId, number: u8) -> Effect {
        let Some(from) = self.workspace_of(subject) else {
            return Effect::None;
        };
        if !(1..=workspace::COUNT).contains(&number) || from.number == number {
            return Effect::None;
        }
        let to = Workspace {
            space: from.space,
            number,
        };
        if self.placed.contains_key(&subject) {
            if let Some(tree) = self.trees.get_mut(&from) {
                tree.dwindle.remove(subject);
                if tree.anchor == Some(subject) {
                    tree.anchor = None;
                }
            }
            let tree = self.trees.entry(to).or_default();
            let near = tree.anchor;
            tree.dwindle.insert(subject, near);
            tree.anchor = Some(subject);
            self.placed.insert(subject, to);
        } else {
            self.floating.insert(subject, to);
        }
        self.recent.insert(to, subject);
        match self.switch_to(world, to) {
            Effect::None => Effect::Relayout,
            effect => effect,
        }
    }

    fn frame_of(&self, world: &World, id: WindowId) -> Rect {
        self.targets
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.frame)
            .or_else(|| world.window(id).map(|w| w.frame))
            .unwrap_or_default()
    }

    /// Windows focus can move to: tiled ones of shown workspaces at their targets,
    /// and shown floating windows in scope at their frames.
    fn candidates(&self, world: &World, subject: WindowId) -> Vec<(WindowId, Rect)> {
        let mut out: Vec<(WindowId, Rect)> = self
            .targets
            .iter()
            .filter(|t| t.id != subject && !self.is_parked(t.id) && self.is_tiled(t.id))
            .map(|t| (t.id, t.frame))
            .collect();
        out.extend(
            world
                .windows()
                .filter(|w| {
                    w.id != subject
                        && !self.is_tiled(w.id)
                        && !self.is_parked(w.id)
                        && self.in_scope(world, w.pid)
                        && matches!(world.manage(w.id), Some(Manage::Float(_)))
                        && !hidden(w.frame, world.displays())
                })
                .map(|w| (w.id, w.frame)),
        );
        out
    }
}

/// The target of a window at `frame` that is parked on `display`:
/// its corner ([`park`]), or where it is if it shows no more than a sliver anyway.
/// Apps move a window parked by WindowServer up until its title bar is on the screen
/// (AppKit, 31 points for the fixture's), keeping it a point across; that stands.
fn parked(frame: Rect, display: &Display, displays: &[Display], others: &[Rect]) -> Rect {
    if hidden(frame, displays) {
        frame
    } else {
        park(display, frame.size, others)
    }
}

/// Targets for laid-out tiles, less the border.
fn push_tiles(world: &World, frames: &[(WindowId, Rect)], border: f64, out: &mut Vec<Target>) {
    for &(id, frame) in frames {
        if let Some(w) = world.window(id) {
            out.push(Target {
                id,
                pid: w.pid,
                frame: outset(frame, -border),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{ActivationPolicy, Display, DisplayId, Event, ServerWindow, WindowTags};

    const STANDARD: u64 = WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE;
    const VISIBLE: Rect = Rect::new(0.0, 30.0, 1000.0, 600.0);
    const GAPS: Gaps = Gaps {
        inner: 10.0,
        outer: 0.0,
    };

    #[test]
    fn the_whole_scope_takes_regular_apps_but_the_excluded_ones_and_its_own() {
        let app = |pid, bundle: Option<&str>, policy| AppInfo {
            pid: Pid(pid),
            bundle_id: bundle.map(Into::into),
            name: String::new(),
            policy,
            hidden: false,
        };
        let scope = Scope::all(["com.example.excluded".to_owned()], Pid(99));
        let regular = ActivationPolicy::Regular;
        assert!(scope.contains(&app(1, Some("com.example.app"), regular)));
        assert!(scope.contains(&app(2, None, regular)));
        assert!(!scope.contains(&app(3, Some("com.example.excluded"), regular)));
        assert!(!scope.contains(&app(99, None, regular)));
        assert!(!scope.contains(&app(
            4,
            Some("com.example.agent"),
            ActivationPolicy::Accessory
        )));
    }

    fn world() -> World {
        let mut world = World::new();
        world.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(1),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: VISIBLE,
            current_space: Some(SpaceId(7)),
            scale: 1.0,
        }]));
        for (pid, bundle) in [(10, "dev.meguri.fixture"), (20, "com.example.other")] {
            world.apply(Event::AppLaunched {
                app: AppInfo {
                    pid: Pid(pid),
                    bundle_id: Some(bundle.into()),
                    name: bundle.into(),
                    policy: ActivationPolicy::Regular,
                    hidden: false,
                },
                initial: true,
            });
        }
        world.apply(Event::InitialAppsListed);
        world
    }

    fn open(world: &mut World, id: u32, pid: i32, tags: u64) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(id),
                pid: Pid(pid),
                bounds: Rect::new(100.0, 100.0, 300.0, 200.0),
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(tags),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
    }

    fn tiling() -> Tiling {
        Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                area: None,
                border: 0.0,
            },
        )
    }

    fn frames(t: &mut Tiling, world: &World) -> Vec<(u32, Rect)> {
        t.update(world).iter().map(|t| (t.id.0, t.frame)).collect()
    }

    #[test]
    fn tiled_windows_keep_their_border_inside_their_share() {
        let mut world = world();
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                border: 2.0,
                area: None,
            },
        );
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        // Shares of 495 + 10 + 495; the borders' outer edges keep the gap.
        assert_eq!(
            frames(&mut t, &world),
            [
                (1, Rect::new(2.0, 32.0, 491.0, 596.0)),
                (2, Rect::new(507.0, 32.0, 491.0, 596.0)),
            ]
        );
    }

    #[test]
    fn only_tileable_windows_of_apps_in_scope_are_placed() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 20, STANDARD);
        open(&mut world, 3, 10, WindowTags::DOCUMENT); // fixed size: floats
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    }

    #[test]
    fn windows_leave_and_rejoin_the_tree() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        let both = frames(&mut t, &world);
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].1, Rect::new(0.0, 30.0, 495.0, 600.0));
        open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
        open(&mut world, 2, 10, STANDARD);
        assert_eq!(frames(&mut t, &world), both);
        world.apply(Event::Server {
            notice: crate::ServerNotice::Destroyed,
            id: WindowId(1),
        });
        assert_eq!(frames(&mut t, &world), [(2, VISIBLE)]);
    }

    #[test]
    fn a_layout_area_overrides_the_visible_frame_of_its_display() {
        let mut world = world();
        let area = Rect::new(600.0, 300.0, 300.0, 200.0);
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                area: Some(area),
                border: 0.0,
            },
        );
        open(&mut world, 1, 10, STANDARD);
        assert_eq!(frames(&mut t, &world), [(1, area)]);
        // Windows on another display are not laid out at all.
        let mut world2 = World::new();
        world2.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(2),
            bounds: Rect::new(2000.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(2000.0, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(8)),
            scale: 1.0,
        }]));
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                area: Some(area),
                border: 0.0,
            },
        );
        launch_fixture(&mut world2);
        open_at(&mut world2, 1, Rect::new(2100.0, 100.0, 300.0, 200.0));
        assert_eq!(frames(&mut t, &world2), []);
    }

    fn launch_fixture(world: &mut World) {
        world.apply(Event::AppLaunched {
            app: AppInfo {
                pid: Pid(10),
                bundle_id: Some("dev.meguri.fixture".into()),
                name: "fixture".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: true,
        });
        world.apply(Event::InitialAppsListed);
    }

    fn open_at(world: &mut World, id: u32, bounds: Rect) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(id),
                pid: Pid(10),
                bounds,
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(STANDARD),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
    }

    fn open_with(world: &mut World, id: u32, tags: u64, bounds: Rect) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(id),
                pid: Pid(10),
                bounds,
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(tags),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
    }

    #[test]
    fn displays_sharing_a_space_lay_its_tree_out_once() {
        let mut world = World::new();
        let visible = |x| Rect::new(x, 30.0, 1000.0, 600.0);
        world.apply(Event::DisplaysChanged(vec![
            Display {
                id: DisplayId(1),
                bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
                visible: visible(0.0),
                current_space: Some(SpaceId(7)),
                scale: 1.0,
            },
            Display {
                id: DisplayId(2),
                bounds: Rect::new(1000.0, 0.0, 1000.0, 630.0),
                visible: visible(1000.0),
                current_space: Some(SpaceId(7)),
                scale: 1.0,
            },
        ]));
        launch_fixture(&mut world);
        open_at(&mut world, 1, Rect::new(100.0, 100.0, 300.0, 200.0));
        open_at(&mut world, 2, Rect::new(1100.0, 100.0, 300.0, 200.0));
        let mut t = tiling();
        let targets = frames(&mut t, &world);
        assert_eq!(targets.len(), 2, "one target per window: {targets:?}");
        assert!(targets.iter().all(|(_, f)| f.max_x() <= 1000.0));
    }

    #[test]
    fn a_window_on_no_display_is_not_tiled() {
        let mut world = world();
        let mut t = tiling();
        open_with(
            &mut world,
            1,
            STANDARD,
            Rect::new(5000.0, 5000.0, 300.0, 200.0),
        );
        assert_eq!(frames(&mut t, &world), []);
        // Half on screen: tiled on that display.
        open_with(
            &mut world,
            1,
            STANDARD,
            Rect::new(900.0, 100.0, 300.0, 200.0),
        );
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    }

    #[test]
    fn new_windows_split_the_focused_window() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        world.apply(Event::AppActivated(Pid(10)));
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: Some(WindowId(1)),
        });
        t.update(&world);
        open(&mut world, 3, 10, STANDARD);
        let after = frames(&mut t, &world);
        let frame = |id| after.iter().find(|(w, _)| *w == id).unwrap().1;
        // 1 over 3 on the left, 2 on the right.
        assert_eq!(frame(1), Rect::new(0.0, 30.0, 495.0, 295.0));
        assert_eq!(frame(3), Rect::new(0.0, 335.0, 495.0, 295.0));
        assert_eq!(frame(2), Rect::new(505.0, 30.0, 495.0, 600.0));
    }

    #[test]
    fn focus_reaches_floating_windows_in_scope() {
        let mut world = world();
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                area: Some(Rect::new(0.0, 30.0, 500.0, 600.0)),
                border: 0.0,
            },
        );
        open(&mut world, 1, 10, STANDARD);
        open_with(
            &mut world,
            2,
            WindowTags::DOCUMENT,
            Rect::new(600.0, 100.0, 300.0, 200.0),
        );
        t.update(&world);
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Right), Some(WindowId(1))),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Left), Some(WindowId(2))),
            Effect::Focus(WindowId(1))
        );
    }

    #[test]
    fn commands_never_act_on_windows_out_of_scope() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 20, STANDARD);
        t.update(&world);
        for command in [
            Command::ToggleFloat,
            Command::Swap(Direction::Left),
            Command::Focus(Direction::Left),
        ] {
            assert_eq!(t.command(&world, command, Some(WindowId(2))), Effect::None);
        }
        // No focused window: nothing to act on.
        assert_eq!(t.command(&world, Command::ToggleFloat, None), Effect::None);
    }

    #[test]
    fn toggling_float_removes_and_restores_a_tile() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        let both = frames(&mut t, &world);
        assert_eq!(
            t.command(&world, Command::ToggleFloat, Some(WindowId(2))),
            Effect::Relayout
        );
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
        assert_eq!(
            t.command(&world, Command::ToggleFloat, Some(WindowId(2))),
            Effect::Relayout
        );
        assert_eq!(frames(&mut t, &world), both);
        // A fixed-size window floats until the user tiles it.
        open(&mut world, 3, 10, WindowTags::DOCUMENT);
        assert_eq!(
            t.command(&world, Command::ToggleFloat, Some(WindowId(3))),
            Effect::Relayout
        );
        assert_eq!(frames(&mut t, &world).len(), 3);
        assert_eq!(
            t.command(&world, Command::ToggleFloat, Some(WindowId(3))),
            Effect::Relayout
        );
        assert_eq!(frames(&mut t, &world), both);
    }

    #[test]
    fn swap_and_focus_follow_the_layout() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        open(&mut world, 3, 10, STANDARD);
        // 1 | 2 over 3, since 3 splits the last window inserted.
        let before = frames(&mut t, &world);
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Right), Some(WindowId(1))),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Up), Some(WindowId(3))),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(
            t.command(&world, Command::Swap(Direction::Left), Some(WindowId(3))),
            Effect::Relayout
        );
        let after = frames(&mut t, &world);
        let frame = |list: &[(u32, Rect)], id| list.iter().find(|(w, _)| *w == id).unwrap().1;
        assert_eq!(frame(&after, 3), frame(&before, 1));
        assert_eq!(frame(&after, 1), frame(&before, 3));
        assert_eq!(
            t.command(&world, Command::Swap(Direction::Up), Some(WindowId(2))),
            Effect::None
        );
    }

    /// Where `open` windows (300×200) park on the test display.
    const PARKED: Rect = Rect::new(999.0, 629.0, 300.0, 200.0);
    const SPACE: SpaceId = SpaceId(7);

    fn focus(world: &mut World, id: u32) {
        world.apply(Event::AppActivated(Pid(10)));
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: Some(WindowId(id)),
        });
    }

    fn sorted(mut v: Vec<(u32, Rect)>) -> Vec<(u32, Rect)> {
        v.sort_by_key(|(id, _)| *id);
        v
    }

    #[test]
    fn a_hidden_workspace_parks_its_windows_and_new_ones_join_the_shown_one() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        let first = sorted(frames(&mut t, &world));
        assert_eq!(
            t.command(&world, Command::Workspace(2), None),
            Effect::Switched(None)
        );
        assert_eq!(
            t.take_switches(),
            [Workspace {
                space: SPACE,
                number: 2
            }]
        );
        assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, PARKED)]);
        assert!(t.is_parked(WindowId(1)));
        open(&mut world, 3, 10, STANDARD);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, PARKED), (2, PARKED), (3, VISIBLE)]
        );
        // The app lifts its parked window until its title bar is on the screen: it
        // still shows only a point across, and stays there.
        let lifted = Rect::new(999.0, 598.0, 300.0, 200.0);
        open_with(&mut world, 1, STANDARD, lifted);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, lifted), (2, PARKED), (3, VISIBLE)]
        );
        assert_eq!(
            t.command(&world, Command::Workspace(1), None),
            Effect::Switched(None)
        );
        let mut back = first.clone();
        back.push((3, PARKED));
        assert_eq!(sorted(frames(&mut t, &world)), back);
        // Already shown, or out of range: nothing.
        for n in [1, 0, workspace::COUNT + 1] {
            assert_eq!(t.command(&world, Command::Workspace(n), None), Effect::None);
        }
    }

    #[test]
    fn focus_moves_with_the_switch_only_if_its_window_is_hidden() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, Command::Workspace(2), None);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        open(&mut world, 3, 10, STANDARD);
        focus(&mut world, 3);
        t.update(&world);
        focus(&mut world, 2);
        t.update(&world);
        // Focus on 2 in workspace 2; 1 is alone in workspace 1.
        assert_eq!(
            t.command(&world, Command::Workspace(1), None),
            Effect::Switched(Some(WindowId(1)))
        );
        t.update(&world);
        // Focus is still on 2 (not on screen): back on 2, it stays there; workspace 2
        // focuses the window focused there last.
        assert_eq!(
            t.command(&world, Command::Workspace(2), None),
            Effect::Switched(None)
        );
        // Focus moving to 1 shows workspace 1 again; the switch to 2 then hides 1,
        // and 2 was focused there last.
        focus(&mut world, 1);
        t.update(&world);
        assert_eq!(t.shown(SPACE), 1);
        assert_eq!(
            t.command(&world, Command::Workspace(2), None),
            Effect::Switched(Some(WindowId(2)))
        );
        focus(&mut world, 2);
        t.update(&world);
        // An empty workspace leaves focus where it is.
        assert_eq!(
            t.command(&world, Command::Workspace(5), None),
            Effect::Switched(None)
        );
    }

    #[test]
    fn focus_moving_to_a_window_of_a_hidden_workspace_shows_it() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        focus(&mut world, 1);
        t.update(&world);
        // Switched away with 1 focused: focus stays on 1, which shows nothing back.
        t.command(&world, Command::Workspace(2), None);
        assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
        assert_eq!(t.shown(SPACE), 2);
        // Focus leaves and comes back to 1, as when the user switches to its app.
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: None,
        });
        t.update(&world);
        assert_eq!(t.shown(SPACE), 2);
        focus(&mut world, 1);
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
        assert_eq!(t.shown(SPACE), 1);
        assert_eq!(t.take_switches().len(), 2);
    }

    #[test]
    fn a_window_moved_to_a_workspace_goes_there_and_is_shown_with_it() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 1);
        t.update(&world);
        // 1 is focused and stays behind: focus goes along with 2.
        assert_eq!(
            t.command(&world, Command::MoveToWorkspace(3), Some(WindowId(2))),
            Effect::Switched(Some(WindowId(2)))
        );
        assert_eq!(t.shown(SPACE), 3);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, VISIBLE)]);
        // Moving the focused window keeps the focus on it.
        focus(&mut world, 2);
        t.update(&world);
        assert_eq!(
            t.command(&world, Command::MoveToWorkspace(1), None),
            Effect::Switched(None)
        );
        let both = sorted(frames(&mut t, &world));
        assert_eq!(both.len(), 2);
        assert!(both.iter().all(|(_, f)| *f != PARKED));
        // Into its own workspace, or out of range: nothing.
        for n in [1, workspace::COUNT + 1] {
            assert_eq!(
                t.command(&world, Command::MoveToWorkspace(n), None),
                Effect::None
            );
        }
    }

    #[test]
    fn parked_windows_take_no_commands_and_draw_no_focus() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, Command::Workspace(2), None);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        for command in [
            Command::ToggleFloat,
            Command::Swap(Direction::Right),
            Command::Focus(Direction::Right),
            Command::MoveToWorkspace(2),
        ] {
            assert_eq!(t.command(&world, command, Some(WindowId(1))), Effect::None);
        }
        for dir in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            assert_eq!(
                t.command(&world, Command::Focus(dir), Some(WindowId(2))),
                Effect::None
            );
        }
    }

    #[test]
    fn floating_windows_are_parked_with_their_workspace_and_come_back_where_they_were() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        assert_eq!(frames(&mut t, &world), []);
        t.command(&world, Command::Workspace(2), None);
        assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
        open_with(&mut world, 1, WindowTags::DOCUMENT, PARKED);
        assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
        assert_eq!(
            t.unparked(&world),
            [Target {
                id: WindowId(1),
                pid: Pid(10),
                frame: float
            }]
        );
        t.command(&world, Command::Workspace(1), None);
        // Back where it was while it is still parked; then it is left alone.
        assert_eq!(frames(&mut t, &world), [(1, float)]);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        assert_eq!(frames(&mut t, &world), []);
        assert!(!t.is_parked(WindowId(1)));
    }

    #[test]
    fn stopping_lays_out_every_hidden_workspace_where_it_would_be_shown() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        let first = sorted(frames(&mut t, &world));
        t.command(&world, Command::Workspace(2), None);
        t.update(&world);
        open(&mut world, 3, 10, STANDARD);
        t.update(&world);
        let restored: Vec<(u32, Rect)> = t
            .unparked(&world)
            .iter()
            .map(|t| (t.id.0, t.frame))
            .collect();
        assert_eq!(sorted(restored), first);
        // The targets are as before.
        assert_eq!(
            sorted(t.targets().iter().map(|t| (t.id.0, t.frame)).collect()),
            [(1, PARKED), (2, PARKED), (3, VISIBLE)]
        );
    }

    #[test]
    fn windows_coming_back_rejoin_the_workspace_they_left() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open(&mut world, 1, 10, STANDARD);
        open_with(&mut world, 2, WindowTags::DOCUMENT, float);
        t.update(&world);
        t.command(&world, Command::Workspace(2), None);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, PARKED)]);
        // In their corner, then minimized (as when their app is hidden, or they are
        // on another Space): they leave workspace 1.
        open_at(&mut world, 1, PARKED);
        open_with(&mut world, 2, WindowTags::DOCUMENT, PARKED);
        t.update(&world);
        world.apply(Event::ServerWindows {
            windows: [(1, STANDARD), (2, WindowTags::DOCUMENT)]
                .map(|(id, tags)| ServerWindow {
                    id: WindowId(id),
                    pid: Pid(10),
                    bounds: PARKED,
                    level: 0,
                    alpha: 1.0,
                    parent: None,
                    tags: WindowTags(tags | WindowTags::MINIATURIZED),
                    on_screen: true,
                    title: None,
                })
                .to_vec(),
            titles: true,
        });
        assert_eq!(frames(&mut t, &world), []);
        open(&mut world, 4, 10, STANDARD);
        assert_eq!(frames(&mut t, &world), [(4, VISIBLE)]);
        // Back: still parked, in workspace 1, and the floating one still knows where
        // it was.
        open_at(&mut world, 1, PARKED);
        open_with(&mut world, 2, WindowTags::DOCUMENT, PARKED);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, PARKED), (2, PARKED), (4, VISIBLE)]
        );
        assert_eq!(
            sorted(
                t.unparked(&world)
                    .iter()
                    .map(|t| (t.id.0, t.frame))
                    .collect()
            ),
            [(1, VISIBLE), (2, float)]
        );
        t.command(&world, Command::Workspace(1), None);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, float), (4, PARKED)]
        );
    }

    #[test]
    fn a_floating_window_shown_again_before_it_reaches_its_corner_still_comes_back() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        t.update(&world);
        t.command(&world, Command::Workspace(2), None);
        assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
        // Shown again before the move to its corner is seen: nothing to do yet.
        t.command(&world, Command::Workspace(1), None);
        assert_eq!(frames(&mut t, &world), []);
        // The move lands after all: it goes back.
        open_with(&mut world, 1, WindowTags::DOCUMENT, PARKED);
        assert_eq!(frames(&mut t, &world), [(1, float)]);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        assert_eq!(frames(&mut t, &world), []);
        // Moved by the user later, it is left alone.
        open_with(
            &mut world,
            1,
            WindowTags::DOCUMENT,
            Rect::new(50.0, 60.0, 300.0, 200.0),
        );
        assert_eq!(frames(&mut t, &world), []);
    }
}
