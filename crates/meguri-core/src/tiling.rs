//! Which windows are tiled where, and the commands that change it. Each Space has
//! its own [`Dwindle`] tree; [`Tiling::update`] brings the trees in line with the
//! [`World`] and computes the frame every tiled window on a current Space should have.
//!
//! Only windows of apps in the [`Scope`] are ever placed. During development the
//! scope names a few apps explicitly, so MeguriWM cannot move anyone else's windows.

use crate::border::outset;
use crate::event::{AppInfo, Pid, SpaceId, WindowId};
use crate::geometry::Rect;
use crate::layout::{Direction, Dwindle, Gaps, neighbor};
use crate::world::{Manage, World};
use std::collections::{BTreeMap, BTreeSet};

/// Apps whose windows may be laid out, by bundle id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    bundles: Vec<String>,
}

impl Scope {
    pub fn bundles(bundles: impl IntoIterator<Item = String>) -> Self {
        Self {
            bundles: bundles.into_iter().collect(),
        }
    }

    pub fn contains(&self, app: &AppInfo) -> bool {
        app.bundle_id
            .as_ref()
            .is_some_and(|b| self.bundles.iter().any(|s| s == b))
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
}

/// What the platform layer has to do after [`Tiling::command`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Nothing changed: no subject, the subject is out of scope, or nothing lies in
    /// that direction.
    None,
    Focus(WindowId),
    /// The trees changed; call [`Tiling::update`] and apply the new targets.
    Relayout,
}

/// The frame a tiled window should have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub id: WindowId,
    pub pid: Pid,
    pub frame: Rect,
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
    trees: BTreeMap<SpaceId, Tree>,
    /// Tiled windows and the Space whose tree holds them.
    placed: BTreeMap<WindowId, SpaceId>,
    /// Tileable windows the user floated, and floating ones the user tiled.
    floated: BTreeSet<WindowId>,
    tiled: BTreeSet<WindowId>,
    targets: Vec<Target>,
    // Reused per update.
    frames: Vec<(WindowId, Rect)>,
    laid_out: Vec<SpaceId>,
}

impl Tiling {
    pub fn new(scope: Scope, settings: Settings) -> Self {
        Self {
            scope,
            settings,
            trees: BTreeMap::new(),
            placed: BTreeMap::new(),
            floated: BTreeSet::new(),
            tiled: BTreeSet::new(),
            targets: Vec::new(),
            frames: Vec::new(),
            laid_out: Vec::new(),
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
                    .map(|d| (d, area(intersection(d.bounds, frame))))
                    .filter(|(_, overlap)| *overlap > 0.0)
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(d, _)| d)
            })
            .and_then(|d| d.current_space)
    }

    /// Brings the trees in line with the world and returns the frame of every tiled
    /// window on a current Space. Windows that stopped being tileable (closed,
    /// minimized, hidden, floated, gone off screen) leave their tree; new ones are
    /// inserted next to the focused window of their tree.
    pub fn update(&mut self, world: &World) -> &[Target] {
        self.floated.retain(|id| world.window(*id).is_some());
        self.tiled.retain(|id| world.window(*id).is_some());
        let gone: Vec<WindowId> = self
            .placed
            .keys()
            .copied()
            .filter(|&id| !self.wants_tile(world, id))
            .collect();
        for id in gone {
            if let Some(space) = self.placed.remove(&id)
                && let Some(tree) = self.trees.get_mut(&space)
            {
                tree.dwindle.remove(id);
                if tree.anchor == Some(id) {
                    tree.anchor = None;
                }
            }
        }
        let focused = world.focused_window();
        let new: Vec<WindowId> = world
            .windows()
            .map(|w| w.id)
            .filter(|id| !self.placed.contains_key(id) && self.wants_tile(world, *id))
            .collect();
        for id in new {
            let Some(space) = world
                .window(id)
                .and_then(|w| Self::space_of(world, w.frame))
            else {
                continue;
            };
            let tree = self.trees.entry(space).or_default();
            let near = focused
                .filter(|f| tree.dwindle.contains(*f))
                .or(tree.anchor);
            tree.dwindle.insert(id, near);
            tree.anchor = Some(id);
            self.placed.insert(id, space);
        }
        if let Some(f) = focused
            && let Some(space) = self.placed.get(&f)
            && let Some(tree) = self.trees.get_mut(space)
        {
            tree.anchor = Some(f);
        }
        self.trees.retain(|_, t| !t.dwindle.is_empty());
        self.targets.clear();
        self.laid_out.clear();
        for d in world.displays() {
            let Some(space) = d.current_space else {
                continue;
            };
            // Displays share a Space when they do not have separate Spaces (a
            // system setting); its tree is laid out on the first one only, or each
            // window would get a target on every display.
            if self.laid_out.contains(&space) {
                continue;
            }
            let Some(tree) = self.trees.get(&space) else {
                continue;
            };
            let area = match self.settings.area {
                Some(a) if d.bounds.contains(a.center()) => a,
                Some(_) => continue,
                None => d.visible,
            };
            self.laid_out.push(space);
            self.frames.clear();
            tree.dwindle
                .layout(area, self.settings.gaps, &mut self.frames);
            for &(id, frame) in &self.frames {
                if let Some(w) = world.window(id) {
                    self.targets.push(Target {
                        id,
                        pid: w.pid,
                        frame: outset(frame, -self.settings.border),
                    });
                }
            }
        }
        &self.targets
    }

    /// Applies a command to `subject`, or to the focused window when `None`. A
    /// subject outside the scope is never acted on.
    pub fn command(
        &mut self,
        world: &World,
        command: Command,
        subject: Option<WindowId>,
    ) -> Effect {
        let Some(subject) = subject.or_else(|| world.focused_window()) else {
            return Effect::None;
        };
        let Some(window) = world.window(subject) else {
            return Effect::None;
        };
        if !self.in_scope(world, window.pid) {
            return Effect::None;
        }
        match command {
            Command::Focus(dir) => {
                let from = self.frame_of(world, subject);
                neighbor(from, dir, self.candidates(world, subject))
                    .map_or(Effect::None, Effect::Focus)
            }
            Command::Swap(dir) => {
                let Some(&space) = self.placed.get(&subject) else {
                    return Effect::None;
                };
                let from = self.frame_of(world, subject);
                let same_tree = self
                    .targets
                    .iter()
                    .filter(|t| t.id != subject && self.placed.get(&t.id) == Some(&space))
                    .map(|t| (t.id, t.frame));
                let Some(other) = neighbor(from, dir, same_tree) else {
                    return Effect::None;
                };
                let tree = self
                    .trees
                    .get_mut(&space)
                    .expect("placed windows have a tree");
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

    /// Windows focus can move to: tiled ones on current Spaces at their targets, and
    /// shown floating windows in scope at their frames.
    fn candidates(&self, world: &World, subject: WindowId) -> Vec<(WindowId, Rect)> {
        let mut out: Vec<(WindowId, Rect)> = self
            .targets
            .iter()
            .filter(|t| t.id != subject)
            .map(|t| (t.id, t.frame))
            .collect();
        out.extend(
            world
                .windows()
                .filter(|w| {
                    w.id != subject
                        && !self.is_tiled(w.id)
                        && self.in_scope(world, w.pid)
                        && matches!(world.manage(w.id), Some(Manage::Float(_)))
                })
                .map(|w| (w.id, w.frame)),
        );
        out
    }
}

fn intersection(a: Rect, b: Rect) -> Rect {
    let x0 = a.origin.x.max(b.origin.x);
    let y0 = a.origin.y.max(b.origin.y);
    let x1 = a.max_x().min(b.max_x());
    let y1 = a.max_y().min(b.max_y());
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

fn area(r: Rect) -> f64 {
    r.size.width * r.size.height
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
}
