//! What the decorations show after a batch ([`crate::decor`]): the dims of the
//! special workspaces open and of the windows with `dim_around`, the bars of the
//! groups shown, and where the notifications go.

use super::Tiler;
use crate::decor::{
    GroupBarHitMap, Scene,
    dim::{Facts, Place, Stacked, plan},
    groupbar::{GroupBarSpec, GroupBarTab},
};
use meguri_core::{
    Display, GroupBarConfig, Rect, WindowId, Workspace, World,
    workspace::{display_at, hidden},
};
use meguri_sys::skylight::{self, ConnectionId};
use std::{cell::OnceCell, collections::HashMap};

impl Tiler {
    /// `restack`: windows reordered, shown again or moved to another Space; the
    /// dims shown then go where they belong again.
    pub(in crate::core) fn decorate(
        &mut self,
        world: &World,
        cid: ConnectionId,
        restack: &[WindowId],
    ) {
        if self.stopping.is_some() {
            self.publish_groupbar_hits(GroupBarHitMap::default());
            return;
        }
        if self.decorations.is_none() || !world.is_synced() {
            return;
        }
        let scene = self.scene(world, cid);
        self.publish_groupbar_hits(self.groupbar_hits(world, &scene, cid));
        let focus = world.focused_toplevel();
        let restacked = reorders(restack, self.decorated_focus, focus) && scene.has_overlays();
        self.decorated_focus = focus;
        if !restacked && self.decorated.as_ref() == Some(&scene) {
            return;
        }
        if let Some(decorations) = &self.decorations {
            decorations.show(scene.clone(), restacked);
        }
        self.decorated = Some(scene);
    }

    pub(super) fn groupbar_hits(
        &self,
        world: &World,
        scene: &Scene,
        cid: ConnectionId,
    ) -> GroupBarHitMap {
        // Front to back as WindowServer has them, asked for once a floating bar has
        // a window of its level and sublevel over it. Connection 0 is none.
        let depth = OnceCell::new();
        let depth = || {
            depth.get_or_init(|| {
                if cid == 0 {
                    return None;
                }
                let mut spaces: Vec<u64> = scene.groupbars.iter().filter_map(|b| b.space).collect();
                spaces.sort_unstable();
                spaces.dedup();
                skylight::list_windows(cid, &spaces).map(|ids| {
                    ids.into_iter()
                        .enumerate()
                        .map(|(i, wid)| (wid, i))
                        .collect::<HashMap<u32, usize>>()
                })
            })
        };
        GroupBarHitMap::new(&scene.groupbars, &scene.groupbar_config, |bar| {
            self.covering(world, bar, &depth)
        })
    }

    pub(super) fn publish_groupbar_hits(&mut self, hits: GroupBarHitMap) {
        if hits == self.groupbar_hits {
            return;
        }
        *self
            .handles
            .groupbars
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = hits.clone();
        self.groupbar_hits = hits;
    }

    /// The frames of the windows in front of `bar` where they overlap it: those of a
    /// higher level or sublevel, and with the same, the floating windows in front of
    /// a tile, or those in front of the floating window it is over. The child
    /// windows (popups, menus) count by their level.
    fn covering<'a>(
        &self,
        world: &World,
        bar: &GroupBarSpec,
        depth: &dyn Fn() -> &'a Option<HashMap<u32, usize>>,
    ) -> Vec<Rect> {
        let tiling = &self.tiling;
        let over_tile = tiling.is_tiled(bar.anchor);
        let ours = (bar.level, bar.sublevel);
        let windows = world
            .windows()
            .filter(|w| {
                w.id != bar.anchor
                    && w.on_screen
                    && !w.minimized()
                    && w.frame.intersects(&bar.frame)
            })
            .filter(|w| {
                let at = (w.level, self.placer.sublevel(w.id));
                at > ours
                    || (at == ours
                        && if over_tile {
                            !tiling.is_tiled(w.id) && tiling.workspace_of(w.id).is_some()
                        } else {
                            self.in_front(world, w.id, bar.anchor, depth())
                        })
            })
            .map(|w| w.frame);
        let children = world
            .children()
            .filter(|c| c.on_screen && c.frame.intersects(&bar.frame) && (c.level, 0) > ours)
            .map(|c| c.frame);
        windows
            .chain(children)
            .map(|frame| frame.intersection(&bar.frame))
            .collect()
    }

    /// Whether `a` shows in front of `b` of the same level and sublevel: as
    /// WindowServer orders them (`depth`, front to back), or else the one focused,
    /// or the one focused last.
    fn in_front(
        &self,
        world: &World,
        a: WindowId,
        b: WindowId,
        depth: &Option<HashMap<u32, usize>>,
    ) -> bool {
        if let Some(depth) = depth
            && let (Some(da), Some(db)) = (depth.get(&a.0), depth.get(&b.0))
        {
            return da < db;
        }
        match world.focused_toplevel() {
            Some(f) if f == b => false,
            Some(f) if f == a => true,
            _ => self.history.focused_after(a, b),
        }
    }

    pub(super) fn scene(&self, world: &World, cid: ConnectionId) -> Scene {
        self.scene_with(world, cid, &|wid| skylight::window_spaces(cid, wid))
    }

    /// `spaces`: the Spaces a window is on ([`skylight::window_spaces`]).
    pub(super) fn scene_with(
        &self,
        world: &World,
        cid: ConnectionId,
        spaces: &dyn Fn(u32) -> Vec<u64>,
    ) -> Scene {
        let tiling = &self.tiling;
        let dim = &self.dim;
        let focused = world.focused_toplevel();
        let stacked = |id: WindowId| {
            let w = world.window(id)?;
            Some(Stacked {
                wid: id.0,
                level: w.level,
                sublevel: self.placer.sublevel(id),
            })
        };
        let around = dim.around > 0.0 && tiling.dims_around();
        let mut facts: Vec<Facts> = world
            .displays()
            .iter()
            .map(|d| {
                // Those still coming from their corner count: the dim goes behind them.
                // A blur shows without a tint (`dim_special = 0`, `blur.special`).
                let special = tiling
                    .open_special(d.monitor)
                    .filter(|_| dim.special > 0.0 || dim.blur > 0.0)
                    .map(|s| {
                        tiling
                            .special_windows(Workspace::special(s))
                            .into_iter()
                            .filter(|&id| !tiling.is_pinned(id))
                            .filter(|&id| world.window(id).is_some_and(|w| !w.minimized()))
                            .collect::<Vec<_>>()
                    })
                    .filter(|windows| on_its_space(world, d, windows, spaces))
                    .map(|windows| windows.into_iter().filter_map(stacked).collect());
                let around = if around {
                    world
                        .windows()
                        .filter(|w| {
                            w.on_screen
                                && !w.minimized()
                                && !tiling.is_physically_parked(w.id)
                                && !hidden(w.frame, world.displays())
                                && tiling
                                    .workspace_of(w.id)
                                    .and_then(|ws| tiling.monitor_of(ws))
                                    == Some(d.monitor)
                                && tiling.dim_around(world, w.id, focused)
                        })
                        .filter_map(|w| stacked(w.id))
                        .collect()
                } else {
                    Vec::new()
                };
                Facts {
                    id: d.id.0,
                    frame: d.bounds,
                    scale: d.scale,
                    space: d.current_space.map(|s| s.0),
                    special,
                    around,
                }
            })
            .collect();
        let layered = self.placer.layers();
        // Back to front as WindowServer has them, where more than one could be the
        // backmost.
        let unsure = facts.iter().any(|f| {
            f.around.len() > 1 || (!layered && f.special.as_ref().is_some_and(|s| s.len() > 1))
        });
        if unsure {
            let mut spaces: Vec<u64> = facts.iter().filter_map(|f| f.space).collect();
            spaces.sort_unstable();
            spaces.dedup();
            if let Some(ids) = skylight::list_windows(cid, &spaces) {
                let depth: HashMap<u32, usize> =
                    ids.iter().enumerate().map(|(i, &wid)| (wid, i)).collect();
                for f in &mut facts {
                    for windows in f.special.iter_mut().chain([&mut f.around]) {
                        back_to_front(windows, &depth);
                    }
                }
            }
        }
        let hud = tiling
            .focused_monitor()
            .and_then(|m| world.displays().iter().find(|d| d.monitor == m))
            .or(world.displays().first())
            .map(|d| Place {
                display: d.id.0,
                // Clear of what a bar reserves, as the windows are.
                area: tiling.work_area_of_display(d).map_or_else(
                    || meguri_core::work_area(d, tiling.reserved().of(d.monitor)).rect,
                    |a| a.rect,
                ),
                scale: d.scale,
                space: d.current_space.map(|s| s.0),
            });
        let groupbars = self.groupbars(world, focused);
        let groupbar_config = if groupbars.is_empty() {
            GroupBarConfig::default()
        } else {
            tiling.config().group.groupbar.clone()
        };
        Scene {
            displays: plan(dim, layered, &facts),
            hud,
            fade_in: dim.fade_in,
            fade_out: dim.fade_out,
            groupbars,
            groupbar_config,
        }
    }

    fn groupbars(&self, world: &World, focused: Option<WindowId>) -> Vec<GroupBarSpec> {
        let tiling = &self.tiling;
        tiling
            .group_bars()
            .iter()
            .filter(|bar| !self.placer.shown_elsewhere(bar.current))
            .filter_map(|bar| {
                let g = tiling.group(bar.group_id)?;
                let anchor = world.window(bar.current)?;
                if anchor.minimized() || anchor.fullscreen() {
                    return None;
                }
                let display = display_at(world.displays(), bar.rect)?;
                Some(GroupBarSpec {
                    group_id: g.id(),
                    anchor: bar.current,
                    frame: bar.rect,
                    scale: display.scale,
                    space: display.current_space.map(|s| s.0),
                    level: anchor.level,
                    sublevel: self.placer.sublevel(bar.current),
                    locked: tiling.groups().is_locked(g.id(), false),
                    focused: focused == Some(bar.current),
                    tabs: g
                        .members()
                        .iter()
                        .map(|&m| GroupBarTab {
                            window: m,
                            title: title(world, m),
                            active: m == bar.current,
                        })
                        .collect(),
                })
            })
            .collect()
    }
}

fn title(world: &World, id: WindowId) -> String {
    let Some(w) = world.window(id) else {
        return String::new();
    };
    match w.title.as_deref().filter(|t| !t.is_empty()) {
        Some(t) => t.to_owned(),
        None => world
            .app(w.pid)
            .map(|a| a.info.name.clone())
            .unwrap_or_default(),
    }
}

/// Whether `d` shows the Space the special workspace open on it is on: not after
/// switching to a native fullscreen app's Space, or to another desktop, where its
/// windows are not. Its windows tell, any of them on the Space shown (or of no Space
/// known); an empty one shows unless a fullscreen window fills that Space.
fn on_its_space(
    world: &World,
    d: &Display,
    windows: &[WindowId],
    spaces: &dyn Fn(u32) -> Vec<u64>,
) -> bool {
    let Some(current) = d.current_space.map(|s| s.0) else {
        return true;
    };
    let on = |id: WindowId| {
        let s = spaces(id.0);
        (!s.is_empty()).then(|| s.contains(&current))
    };
    if !windows.is_empty() {
        return windows.iter().any(|&id| on(id) != Some(false));
    }
    !world.windows().any(|w| {
        w.fullscreen()
            && !w.minimized()
            && d.bounds.contains(w.frame.center())
            && on(w.id) == Some(true)
    })
}

/// Whether the dims shown are ordered again. Also when the focus moved: macOS brings
/// the window focused in front of the one in front before, and when that one has a
/// lower sublevel (a tile), it goes to the back of its own sublevel, behind a
/// `dim_around` there, with no reorder of it told.
fn reorders(restack: &[WindowId], was: Option<WindowId>, focus: Option<WindowId>) -> bool {
    !restack.is_empty() || was != focus
}

/// By level, then sublevel, then as WindowServer orders them (`depth`: front to
/// back). Those it does not list keep their order, behind those it does.
fn back_to_front(windows: &mut [Stacked], depth: &HashMap<u32, usize>) {
    windows.sort_by_key(|w| {
        (
            w.level,
            w.sublevel,
            std::cmp::Reverse(depth.get(&w.wid).copied().unwrap_or(usize::MAX)),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dims_are_ordered_again_after_a_restack_or_a_focus_moved() {
        let (a, b) = (WindowId(1), WindowId(2));
        assert!(!reorders(&[], Some(a), Some(a)), "nothing moved");
        assert!(reorders(&[b], Some(a), Some(a)), "a window reordered");
        assert!(
            reorders(&[], Some(a), Some(b)),
            "the window focused may have gone to the back of its sublevel"
        );
        assert!(reorders(&[], None, Some(a)));
        assert!(reorders(&[], Some(a), None));
    }

    #[test]
    fn windows_go_back_to_front_by_level_sublevel_and_depth() {
        let w = |wid, level, sublevel| Stacked {
            wid,
            level,
            sublevel,
        };
        let mut windows = [w(1, 0, 0), w(2, 0, 0), w(3, 0, -20), w(4, 3, 0), w(5, 0, 0)];
        let depth = HashMap::from([(1, 0), (2, 5), (3, 1), (4, 2)]);
        back_to_front(&mut windows, &depth);
        assert_eq!(
            windows.map(|w| w.wid),
            [3, 5, 2, 1, 4],
            "the tile's sublevel behind; one not listed behind its sublevel; the floating panel's level in front"
        );
    }
}
