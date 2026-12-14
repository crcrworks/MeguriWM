//! Floating windows: their targets, sizes, and where they go back to.

use super::Tiling;
use super::types::{Effect, Toggle};
use crate::event::{Display, WindowId, WindowTags};
use crate::geometry::{Rect, Size};
use crate::workspace::{display_at, hidden, lift, park};
use crate::world::{Manage, Window, World};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Default)]
pub(super) struct Floats {
    pub(super) restore: BTreeMap<WindowId, Restore>,
    pub(super) resized: BTreeMap<WindowId, Resized>,
    /// The size each window last floated at, for the next time it floats.
    pub(super) sizes: BTreeMap<WindowId, Size>,
    /// Where floating windows of shown workspaces were at the last update, from the
    /// origin of their display: macOS has moved them by the time a display going away
    /// is seen. Made again at each layout, in place (a hash map keeps its room as it
    /// is cleared).
    pub(super) anchors: HashMap<WindowId, Rect>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Restore {
    /// From the origin of the display of its workspace, as Hyprland moves floating
    /// windows by the difference of the displays' origins.
    pub(super) frame: Rect,
    /// Whether it has been seen in its corner since. Until then the move there may
    /// still land, so it is not taken for back where it was.
    pub(super) seen_parked: bool,
    pub(super) given: bool,
}

/// Stays the window's target until the window is seen there and something else
/// moves or resizes it, so its motion runs to the end. An app that keeps the window
/// at another size (its minimum) leaves the target in place.
#[derive(Clone, Copy, Debug)]
pub(super) struct Resized {
    pub(super) frame: Rect,
    pub(super) seen_origin: bool,
    pub(super) seen_frame: bool,
}

const AT_TARGET: f64 = 1.0;

/// The smallest a floating window is shrunk to on each axis (Hyprland's
/// `MIN_WINDOW_SIZE`). Apps keep their own minimum.
pub(super) const MIN_FLOATING: f64 = 20.0;

impl Resized {
    /// Returns whether the frame is still its target.
    pub(super) fn follow(&mut self, frame: Rect) -> bool {
        let at_origin = (frame.origin.x - self.frame.origin.x).abs() <= AT_TARGET
            && (frame.origin.y - self.frame.origin.y).abs() <= AT_TARGET;
        if frame.approx_eq(&self.frame, AT_TARGET) {
            self.seen_origin = true;
            self.seen_frame = true;
            return true;
        }
        if self.seen_frame || (self.seen_origin && !at_origin) {
            return false;
        }
        self.seen_origin |= at_origin;
        true
    }
}

/// As Hyprland resizes floating windows, but no larger than `visible`, and a side
/// that was inside it stays inside.
pub(super) fn grown(frame: Rect, dx: f64, dy: f64, visible: Rect) -> Rect {
    let (x, width) = grown_along(
        frame.origin.x,
        frame.size.width,
        dx,
        visible.origin.x,
        visible.max_x(),
    );
    let (y, height) = grown_along(
        frame.origin.y,
        frame.size.height,
        dy,
        visible.origin.y,
        visible.max_y(),
    );
    Rect::new(x, y, width, height)
}

fn grown_along(start: f64, length: f64, delta: f64, low: f64, high: f64) -> (f64, f64) {
    let new = if delta >= 0.0 {
        (length + delta).min(length.max(high - low))
    } else {
        (length + delta).max(length.min(MIN_FLOATING))
    };
    if (new - length).abs() < 0.5 {
        return (start, length);
    }
    let new = new.round();
    let mut at = (start - (new - length) / 2.0).round();
    if new > length {
        if start >= low - AT_TARGET && at < low {
            at = low;
        }
        if start + length <= high + AT_TARGET && at + new > high {
            at = (high - new).max(low);
        }
    }
    (at, new)
}

/// As Hyprland takes a last floating size. A smaller one (a window not drawn yet)
/// would float out of sight.
pub(super) fn floats_at(size: Size) -> bool {
    size.width >= 5.0 && size.height >= 5.0
}

pub(super) fn kept_in(frame: Rect, visible: Rect) -> Rect {
    let along = |start: f64, length: f64, low: f64, high: f64| {
        let length = length.min(high - low);
        (start.min(high - length).max(low), length)
    };
    let (x, width) = along(
        frame.origin.x,
        frame.size.width,
        visible.origin.x,
        visible.max_x(),
    );
    let (y, height) = along(
        frame.origin.y,
        frame.size.height,
        visible.origin.y,
        visible.max_y(),
    );
    Rect::new(x, y, width, height)
}

/// Apps move a window parked by WindowServer up until its title bar is on the screen
/// (AppKit, 31 points for the fixture's), keeping it a point across; that stands, and
/// is noted in `lifts` so that it is parked there from the start the next time.
pub(super) fn parked(
    id: WindowId,
    frame: Rect,
    display: &Display,
    displays: &[Display],
    others: &[Rect],
    lifts: &mut BTreeMap<WindowId, f64>,
) -> Rect {
    if hidden(frame, displays) {
        if let Some(l) = lift(display, frame) {
            lifts.insert(id, l);
        }
        frame
    } else {
        let lift = lifts.get(&id).copied().unwrap_or(0.0);
        park(display, frame.size, others, lift)
    }
}

impl Tiling {
    /// A size too small to float at ([`floats_at`]) is not noted: the window's next
    /// one is.
    pub(super) fn note_float_sizes(&mut self, world: &World) {
        self.floats
            .sizes
            .retain(|id, _| world.window(*id).is_some());
        for w in world.windows() {
            if !self.floats.sizes.contains_key(&w.id)
                && floats_at(w.frame.size)
                && matches!(world.manage(w.id), Some(Manage::Tile | Manage::Float(_)))
                && self.in_scope(world, w.pid)
            {
                self.floats.sizes.insert(w.id, w.frame.size);
            }
        }
    }

    /// Floating at about the size of its tile (less than 5 points off on both axes)
    /// would not show it floated, so it is 10 points larger. Unlike Hyprland, it is
    /// kept in the visible frame of its display ([`kept_in`]): apps push a window out
    /// of the menu bar back below it, which would leave it short of its target.
    ///
    /// The tile is its target, not its frame: a tile a move just let go of is only
    /// shown at its tile yet, and is still at the frame it was picked up at.
    fn floated_frame(&self, world: &World, window: &Window, tile: Rect) -> Rect {
        let size = if window.tags.has(WindowTags::TILE_CAPABLE) {
            let saved = self
                .floats
                .sizes
                .get(&window.id)
                .copied()
                .unwrap_or(window.frame.size);
            let close = |a: f64, b: f64| (a - b).abs() < 5.0;
            if close(saved.width, tile.size.width) && close(saved.height, tile.size.height) {
                Size {
                    width: saved.width + 10.0,
                    height: saved.height + 10.0,
                }
            } else {
                saved
            }
        } else {
            window.frame.size
        };
        let c = tile.center();
        let frame = Rect::new(
            (c.x - size.width / 2.0).round(),
            (c.y - size.height / 2.0).round(),
            size.width,
            size.height,
        );
        match display_at(world.displays(), tile) {
            Some(d) => kept_in(frame, self.free_area(d)),
            None => frame,
        }
    }

    pub(super) fn resize(&mut self, world: &World, subject: WindowId, dx: f64, dy: f64) -> Effect {
        if let Some(effect) = self.scroll_resize(world, subject, dx, dy) {
            return effect;
        }
        if let Some(&ws) = self.placed.get(&subject) {
            let Some(area) = self.area_of_ws(world, ws) else {
                return Effect::None;
            };
            let gaps = self.gaps_of(ws);
            let Some(tree) = self.trees.get_mut(&ws).and_then(|t| t.dwindle_mut()) else {
                return Effect::None;
            };
            return if tree.resize(subject, area, gaps, &self.config.dwindle, dx, dy) {
                Effect::Relayout
            } else {
                Effect::None
            };
        }
        let Some(w) = self.resizable_floating(world, subject) else {
            return Effect::None;
        };
        let Some(display) = display_at(world.displays(), w.frame) else {
            return Effect::None;
        };
        // Repeated presses add up, even before the window has caught up.
        let from = self
            .floats
            .resized
            .get(&subject)
            .map_or(w.frame, |r| r.frame);
        let frame = grown(from, dx, dy, self.free_area(display));
        if frame == from {
            return Effect::None;
        }
        self.resize_floating(subject, frame);
        Effect::Relayout
    }

    pub(super) fn resizable_floating<'w>(
        &self,
        world: &'w World,
        id: WindowId,
    ) -> Option<&'w Window> {
        let w = world.window(id)?;
        let ws = self.floating.get(&id)?;
        let laid_out = self.area_of_ws(world, *ws).is_some();
        (laid_out
            && w.tags.has(WindowTags::TILE_CAPABLE)
            && !self.floats.restore.contains_key(&id)
            && !hidden(w.frame, world.displays()))
        .then_some(w)
    }

    pub(super) fn resize_floating(&mut self, id: WindowId, frame: Rect) {
        self.floats.resized.insert(
            id,
            Resized {
                frame,
                seen_origin: false,
                seen_frame: false,
            },
        );
    }
}

impl Tiling {
    pub(super) fn set_float(
        &mut self,
        world: &World,
        subject: WindowId,
        window: &Window,
        toggle: Toggle,
    ) -> Effect {
        let tileable = matches!(world.manage(subject), Some(Manage::Tile));
        let floating = matches!(world.manage(subject), Some(Manage::Float(_)));
        let tiled = self.is_tiled(subject);
        if (toggle == Toggle::On && !tiled) || (toggle == Toggle::Off && tiled) {
            return Effect::None;
        }
        if tiled {
            self.tiled.remove(&subject);
            if tileable {
                self.floated.insert(subject);
            }
            // A tile of a tape from its place there, not the corner it is parked in.
            let tile = self.tape_tile_rect(subject).or_else(|| {
                self.targets
                    .iter()
                    .find(|t| t.id == subject)
                    .map(|t| t.frame)
            });
            if let Some(tile) = tile {
                let frame = self.floated_frame(world, window, tile);
                if frame != window.frame {
                    self.resize_floating(subject, frame);
                }
            }
        } else if tileable || floating {
            // A rule may have floated a window that floats anyway.
            self.floated.remove(&subject);
            if !tileable {
                self.tiled.insert(subject);
            }
            // Its size is kept for the next time it floats; where it is, not.
            let size = self
                .floats
                .resized
                .get(&subject)
                .map_or(window.frame, |r| r.frame)
                .size;
            if floats_at(size) {
                self.floats.sizes.insert(subject, size);
            }
        } else {
            return Effect::None;
        }
        if !tiled {
            self.pinned.remove(&subject);
        }
        // Its group with it: the next update moves every member, the one showing
        // where it floats or into the layout, the rest parked.
        self.choose_group_kind(world, subject, !tiled);
        Effect::Relayout
    }

    pub(super) fn set_pin(&mut self, subject: WindowId, toggle: Toggle) -> Effect {
        // Only a floating window qualifies, as in Hyprland; not a tile a move
        // carries, which floats only until it is let go.
        if !self.floating.contains_key(&subject)
            || self.carried_tile() == Some(subject)
            || self.groups.is_grouped(subject)
        {
            return Effect::None;
        }
        let pinned = self.pinned.contains(&subject);
        let pin = match toggle {
            Toggle::Toggle => !pinned,
            Toggle::On => true,
            Toggle::Off => false,
        };
        if pin == pinned {
            return Effect::None;
        }
        if pin {
            self.pinned.insert(subject);
        } else {
            self.pinned.remove(&subject);
        }
        // Either way it joins the workspace shown, as Hyprland's `pinWindow`
        // does: unpinned in a hidden one, it would be parked at once. Pinned,
        // the numbered one (pinned windows belong to those, and go along as
        // they switch); unpinned, the special one open, if any, as Hyprland
        // has it.
        if let Some(&ws) = self.floating.get(&subject)
            && let Some(m) = self.monitor_of(ws)
        {
            let to = if pin {
                self.numbered(m)
            } else {
                self.active(m)
            };
            if let Some(to) = to {
                self.floating.insert(subject, to);
            }
        }
        Effect::Relayout
    }
}
