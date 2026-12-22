//! The looks given per window as it stands: sublevels, alphas, shadows, borders,
//! and the order of floating windows over tiles.

use super::Tiler;
use crate::{
    border::{self, Borders},
    core::inbox::Action,
    place::{Companions, Rest, Shadow, Want},
};
use meguri_core::{
    Change, Command, Effect, Layer, Manage, Pid, Rect, Stacked, Tiling, Window, WindowId, World,
    floats_to_raise, workspace::hidden,
};
use meguri_sys::skylight::{self, ConnectionId};
use std::time::Instant;

impl Tiler {
    /// A tile a move drag carries goes with the floating windows, as Hyprland floats
    /// the tile it drags. A window away from its workspace keeps its sublevel, so
    /// that it comes back behind the floating windows. Not when stopping: closing the
    /// bridge's connection gives every window 0 back.
    pub(in crate::core) fn layer_windows(&mut self, world: &World, companions: &impl Companions) {
        if self.stopping.is_some() || !self.placer.layers() {
            return;
        }
        let Tiler { tiling, placer, .. } = self;
        let carried = tiling.carrying();
        let want = |id: WindowId| match standing(tiling, world, id) {
            Standing::Released => Want::Release,
            Standing::Kept => Want::Keep,
            Standing::Placed(_) => {
                let layer = layer(tiling, id);
                let layer = if carried == Some(id) {
                    layer.max(Layer::Floating)
                } else {
                    layer
                };
                Want::Layer(layer.sublevel())
            }
        };
        placer.layer(placed(tiling, world), want, companions);
    }

    /// The focus is that of the toplevel, so that a popup open leaves its window as
    /// it is. A window away from its workspace keeps its alpha, so that it comes back
    /// at it. Not when stopping: closing the bridge's connection gives every window 1
    /// back.
    pub(in crate::core) fn rest_windows(&mut self, world: &World) {
        if self.stopping.is_some() || !self.placer.rests() {
            return;
        }
        let Tiler {
            tiling,
            placer,
            opacity,
            ..
        } = self;
        let focused = world.focused_toplevel();
        let want = |id: WindowId| match standing(tiling, world, id) {
            Standing::Kept => Rest::Keep,
            Standing::Placed(w) if managed(tiling, world, w) => Rest::At(if focused == Some(id) {
                opacity.active
            } else {
                opacity.inactive
            }),
            Standing::Released | Standing::Placed(_) => Rest::Release,
        };
        placer.rest(placed(tiling, world), want);
    }

    /// A window away from its workspace keeps what it has. Not when stopping:
    /// closing the bridge's connection gives every window its shadow back.
    pub(in crate::core) fn shade_windows(&mut self, world: &World) {
        if self.stopping.is_some() || !self.placer.shades() {
            return;
        }
        let Tiler {
            tiling,
            placer,
            shadows,
            ..
        } = self;
        let focused = world.focused_toplevel();
        let want = |id: WindowId| match standing(tiling, world, id) {
            Standing::Kept => Shadow::Keep,
            Standing::Placed(w) if managed(tiling, world, w) => {
                if !*shadows || tiling.no_shadow(world, id, focused) {
                    Shadow::Off
                } else {
                    Shadow::On
                }
            }
            Standing::Released | Standing::Placed(_) => Shadow::On,
        };
        placer.shade(placed(tiling, world), want);
    }

    /// As Hyprland always has them: floating windows over tiles, a special
    /// workspace open over the one under it, pinned windows over floating ones. Not
    /// while the windows have the sublevels of their layers
    /// ([`Tiler::layer_windows`]), which keep them in that order.
    pub(in crate::core) fn keep_floats_in_front(
        &mut self,
        world: &World,
        cid: ConnectionId,
        companions: &impl Companions,
        restack: &[WindowId],
        changes: &[Change],
        actions: &[Action],
    ) {
        if self.placer.layers()
            || !world.is_synced()
            || self.tiling.dragging().is_some()
            || self.stopping.is_some()
            || !self.may_be_out_of_order(world, restack, changes, actions)
        {
            return;
        }
        let tiling = &self.tiling;
        let in_scope = |id: WindowId| {
            let w = world.window(id)?;
            tiling.workspace_of(id)?;
            if !w.on_screen
                || w.minimized()
                || tiling.is_physically_parked(id)
                || hidden(w.frame, world.displays())
            {
                return None;
            }
            stacked(tiling, w)
        };
        // Only a floating window needs a tile to be raised over it.
        if !world
            .windows()
            .any(|w| in_scope(w.id).is_some_and(|s| s.layer != Layer::Tile))
        {
            return;
        }
        let mut spaces: Vec<u64> = world
            .displays()
            .iter()
            .filter_map(|d| d.current_space.map(|s| s.0))
            .collect();
        spaces.sort_unstable();
        spaces.dedup();
        let Some(ids) = skylight::list_windows(cid, &spaces) else {
            return;
        };
        let order: Vec<Stacked> = ids
            .into_iter()
            .filter_map(|id| in_scope(WindowId(id)))
            .collect();
        let raise: Vec<_> = floats_to_raise(&order)
            .into_iter()
            .map(|id| (id, companions.companion(id)))
            .collect();
        self.placer.raise_all(&raise);
    }

    /// Whether the batch may have put a window in front of one it belongs behind.
    fn may_be_out_of_order(
        &self,
        world: &World,
        restack: &[WindowId],
        changes: &[Change],
        actions: &[Action],
    ) -> bool {
        let tiling = &self.tiling;
        // A tile that moved or grew (a swap, a close, a drop, a resize) may now
        // overlap a floating window; not while the left button is held for an app's
        // drag, which moves it at every event.
        let dragged = self.press().is_some();
        // With a window pinned, a floating window may come in front of it, or it
        // behind one: when one of them was raised or moved over the other. Others
        // cannot get out of order, and are not looked at.
        let pinned: Vec<Rect> = tiling
            .pinned()
            .filter_map(|id| world.window(id).map(|w| w.frame))
            .collect();
        let near_pinned = |id: WindowId| {
            if pinned.is_empty() || tiling.is_tiled(id) || tiling.workspace_of(id).is_none() {
                return false;
            }
            let Some(frame) = world.window(id).map(|w| w.frame) else {
                return false;
            };
            if tiling.is_pinned(id) {
                world.windows().any(|o| {
                    o.id != id
                        && !tiling.is_tiled(o.id)
                        && !tiling.is_pinned(o.id)
                        && tiling.workspace_of(o.id).is_some()
                        && o.frame.intersects(&frame)
                })
            } else {
                pinned.iter().any(|p| p.intersects(&frame))
            }
        };
        // With a special workspace open on its display, any window may come in
        // front of it.
        let under_open = |id: WindowId| {
            tiling
                .workspace_of(id)
                .and_then(|ws| tiling.monitor_of(ws))
                .is_some_and(|m| tiling.open_special(m).is_some())
        };
        let below = |id: WindowId| tiling.is_tiled(id) || near_pinned(id) || under_open(id);
        restack.iter().any(|&id| below(id))
            || changes.iter().any(|c| match c {
                Change::WindowAdded(_) | Change::Synced => true,
                Change::WindowFrame(id) => below(*id) && !dragged,
                _ => false,
            })
            || actions.iter().any(|a| {
                matches!(
                    a,
                    Action::Command {
                        command: Command::Float(_) | Command::Pin(_),
                        effect: Effect::Relayout,
                        ..
                    } | Action::DragEnded(..)
                )
            })
    }

    /// Every border is grouped again once the bridge is back
    /// ([`crate::place::Placer::take_regroup`]): while it is down, nothing is sent, and none waits.
    pub(in crate::core) fn update_borders(
        &mut self,
        borders: &mut Borders,
        world: &World,
        restack: &[WindowId],
        now: Instant,
    ) {
        self.placer
            .warn_group_failures(|id| world.window(id).is_some());
        if world.is_synced() {
            borders.update(world, &BorderView { tiler: self, world }, restack, now);
        } else {
            borders.tick(now);
        }
        if self.placer.take_regroup() {
            borders.regroup();
        }
        if borders.has_ungrouped() {
            self.placer.group(&borders.take_ungrouped());
        }
    }
}

struct BorderView<'a> {
    tiler: &'a Tiler,
    world: &'a World,
}

impl border::Placement for BorderView<'_> {
    fn in_scope(&self, pid: Pid) -> bool {
        self.tiler.tiling.in_scope(self.world, pid)
    }

    fn away(&self, id: WindowId) -> bool {
        self.tiler.placer.shown_elsewhere(id)
    }

    /// Parked, or still in (or already in) the corner on the way; as its slide with
    /// its workspace has it, if it slides.
    fn parked(&self, id: WindowId) -> bool {
        let world = self.world;
        let parked = self.tiler.tiling.is_physically_parked(id)
            || world
                .window(id)
                .is_some_and(|w| hidden(w.frame, world.displays()));
        self.tiler.placer.keeps_border_out(id, parked)
    }

    fn sublevel(&self, id: WindowId) -> i32 {
        self.tiler.placer.sublevel(id)
    }

    fn dock_layered(&self) -> bool {
        self.tiler.placer.layers()
    }

    fn shown(&self, id: WindowId) -> Option<(meguri_core::Size, Option<meguri_core::Size>)> {
        let own = self.world.window(id).map(|w| w.frame.size);
        self.tiler.placer.held_shown(id, own)
    }

    fn rule(
        &self,
        id: WindowId,
        focused: Option<WindowId>,
    ) -> Option<meguri_core::window_rule::BorderColor> {
        self.tiler.tiling.border(self.world, id, focused)
    }

    /// A column of a tape cut at an edge adjoining another display: None on a single
    /// display, where nothing leaks off screen and no cut is needed.
    fn viewport_clip(&self, id: WindowId) -> Option<Rect> {
        self.tiler.placer.viewport_wanted(id)
    }

    fn companion_clipped(&self, id: WindowId) -> bool {
        self.tiler.placer.companion_clipped(id)
    }

    fn peeks(&self, id: WindowId) -> bool {
        self.tiler.placer.peeks(id)
    }
    fn border_kind(&self, id: WindowId) -> meguri_core::BorderKind {
        self.tiler.tiling.border_kind(id)
    }
}

fn layer(tiling: &Tiling, id: WindowId) -> Layer {
    match (tiling.is_tiled(id), tiling.in_special(id)) {
        (true, false) => Layer::Tile,
        (true, true) => Layer::SpecialTile,
        _ if tiling.is_pinned(id) => Layer::Pinned,
        (false, false) => Layer::Floating,
        (false, true) => Layer::SpecialFloating,
    }
}

pub(super) fn stacked(tiling: &Tiling, w: &Window) -> Option<Stacked> {
    Some(Stacked {
        id: w.id,
        frame: w.frame,
        layer: layer(tiling, w.id),
        level: w.level,
    })
}

/// Where a window stands for the looks given per window (sublevel, alpha, shadow).
enum Standing<'a> {
    /// Gone, or out of every workspace: it gets back what it had.
    Released,
    /// Away from its workspace (hidden, minimized) in scope: it comes back as it was.
    Kept,
    Placed(&'a Window),
}

fn standing<'a>(tiling: &Tiling, world: &'a World, id: WindowId) -> Standing<'a> {
    let Some(w) = world.window(id) else {
        return Standing::Released;
    };
    if tiling.workspace_of(id).is_some() {
        Standing::Placed(w)
    } else if tiling.is_away(id) && tiling.in_scope(world, w.pid) {
        Standing::Kept
    } else {
        Standing::Released
    }
}

fn managed(tiling: &Tiling, world: &World, w: &Window) -> bool {
    tiling.in_scope(world, w.pid)
        && matches!(world.manage(w.id), Some(Manage::Tile | Manage::Float(_)))
}

fn placed<'a>(tiling: &'a Tiling, world: &'a World) -> impl Iterator<Item = WindowId> + 'a {
    world
        .windows()
        .map(|w| w.id)
        .filter(|&id| tiling.workspace_of(id).is_some())
}
