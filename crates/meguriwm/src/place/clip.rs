//! Resizes shown without scaling (`docs/design/non-stretch-resize.md`): a window whose
//! size changes is shown at its own size, translated against the sides that stay, and
//! cut by WindowServer to the rectangle it is shown at. Its app is resized at once
//! (once its stand-in is pictured), and the stand-in, shown the same way, covers it
//! until it is drawn.

use super::EPSILON;
use crate::cover::Edges;
use meguri_core::{Rect, Size, WindowId};
use meguri_dock::{Anchor, Axes, Clip, Corners, Fit, Show, WindowUpdate};
use std::time::{Duration, Instant};

/// The corner radius until the border or the stand-in thread gives the window's own.
pub(super) const FALLBACK_RADIUS: f64 = 9.0;

/// Whether a shrinking window resized without motions waits for its stand-in to be
/// seen, as one on its way does. Not yet: the stand-in shows 15 to 30 ms after the
/// resize goes, and an app that is blank until it draws (kitty) shows so meanwhile;
/// whether that is seen enough to wait 40 to 55 ms is to be counted
/// (`docs/design/non-stretch-resize.md`, 5.2).
pub(super) const UNMOVING_SHRINK_WAITS_FOR_STAND_IN: bool = false;

/// How long a held window shown by its size is shown again at every frame once its
/// app was told a size, if the window never gets that size ([`Episode::reshifts`]).
pub(super) const RESHIFT_PATIENCE: Duration = Duration::from_millis(500);

/// How a window whose size changes is shown, from the first frame that clips it
/// until its reset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Episode {
    /// Kept once decided on an axis: changing it would make the content jump.
    pub(super) anchor: Anchor,
    /// The axes the anchor is decided on: those the rectangle changed size on, and
    /// those it began at another length than the window on (a slide's). Until then,
    /// an axis is shifted against its left or top, where the rectangle and the window
    /// have the same length, so deciding it later moves nothing.
    pub(super) decided: Axes,
    pub(super) radius: f64,
    /// The backing scale of its display: the steps of the clip's corners.
    pub(super) scale: f64,
    /// The window's size when it began, which its stand-in has.
    pub(super) from: Size,
    /// The size it heads for.
    pub(super) to: Size,
    /// The axes it grows on past `from` (or past its size at a new target): the only
    /// ones it is ever stretched on, and those its background plate fills.
    pub(super) grows: Axes,
    /// Stretched on `grows` where it is smaller than the rectangle, so as to leave no
    /// hole: only while no plate shows under it ([`Episode::refresh`]).
    pub(super) fill: bool,
    /// Its app was told a size: a window stretched by the bridge while its app resizes
    /// it shows the new content by the old factor until the next frame, so it is not
    /// stretched again unless no plate can come.
    pub(super) told: bool,
    /// The size its app was told last, and when.
    pub(super) asked: Option<(Size, Instant)>,
    /// Told while stretched, as no plate showed in time: stretched until one does.
    pub(super) stretched: bool,
    /// Shown by a motion: a window shrinking on some axis is resized only once its
    /// stand-in is seen, as the motion's rectangle is larger than its target until the
    /// end. Held where a drag has it, it is shown at the size it is resized to.
    pub(super) animates: bool,
    /// Its stand-in fades out once its window is drawn (animations on). Without, it
    /// goes in a frame.
    pub(super) fades: bool,
    /// The display's bounds its window is cut to as well (a window peeking in, or on
    /// a moving camera): its clips are cut there too, square where they are.
    pub(super) viewport: Option<Rect>,
}

impl Episode {
    /// From the rectangle the window is seen at, `from` (its own size `own`), to `to`.
    pub(super) fn new(
        from: Rect,
        own: Size,
        to: Rect,
        radius: f64,
        scale: f64,
        animates: bool,
    ) -> Self {
        let grows = grows(own, to.size);
        let (resized, cut) = (
            resized_axes(from.size, to.size),
            resized_axes(own, from.size),
        );
        Self {
            anchor: anchor_for(from, to),
            decided: Axes {
                x: resized.x || cut.x,
                y: resized.y || cut.y,
            },
            radius: if radius.is_finite() {
                radius.max(0.0)
            } else {
                FALLBACK_RADIUS
            },
            scale: if scale.is_finite() {
                scale.clamp(1.0, 4.0)
            } else {
                1.0
            },
            from: own,
            to: to.size,
            grows,
            fill: grows.any(),
            told: false,
            asked: None,
            stretched: false,
            animates,
            fades: animates,
            viewport: None,
        }
    }

    /// The episode of a window held where a drag has it: it is shown at the size its
    /// app is to give it, so its resize does not wait for its stand-in to be seen, but
    /// that fades out as on its way if `fades`.
    pub(super) fn held(self, fades: bool) -> Self {
        Self {
            animates: false,
            fades,
            ..self
        }
    }

    /// The episode of a window shown at its target at once (animations off), not by a
    /// drag: shifted against its left and top on both axes, which its app's resize
    /// does not move. Against its right or bottom, the bridge would shift it by the
    /// size it read, and the core learns of the app's resize up to 110 ms late (a
    /// window just opened, on the E2E), showing the new size off its target
    /// meanwhile. Its app lays its content out from there too, so the old content is
    /// where the new one comes.
    pub(super) fn still(self) -> Self {
        Self {
            anchor: Anchor::default(),
            decided: Axes { x: true, y: true },
            ..self
        }
    }

    /// Whether how the bridge shows it depends on its size, which its app changes:
    /// shifted against the right or the bottom, or stretched.
    pub(super) fn shown_by_size(&self) -> bool {
        self.anchor.right || self.anchor.bottom || self.fill
    }

    /// Decides the anchor on the axes not decided yet that the rectangle changes size
    /// on from `from` (where it was shown last) to `to`, by that step alone: a drag's
    /// first steps may move one side only, or none.
    pub(super) fn decide(&mut self, from: Rect, to: Rect) {
        let anchor = anchor_for(from, to);
        let now = resized_axes(from.size, to.size);
        if now.x && !self.decided.x {
            self.anchor.right = anchor.right;
            self.decided.x = true;
        }
        if now.y && !self.decided.y {
            self.anchor.bottom = anchor.bottom;
            self.decided.y = true;
        }
    }

    /// Heads for `to` now, the window being `own` in size: the anchor stays where it
    /// is decided. Returns the axes it grows on from now on that it did not before.
    pub(super) fn retarget(&mut self, own: Option<Size>, to: Rect) -> Axes {
        let past = |own: Size| grows(own, to.size);
        let now = past(self.from);
        let now = own.map_or(now, |own| {
            let by = past(own);
            Axes {
                x: now.x || by.x,
                y: now.y || by.y,
            }
        });
        let new = Axes {
            x: now.x && !self.grows.x,
            y: now.y && !self.grows.y,
        };
        self.grows.x |= now.x;
        self.grows.y |= now.y;
        self.to = to.size;
        new
    }

    /// The axes its target is smaller than it was on.
    pub(super) fn shrinks(&self) -> Axes {
        Axes {
            x: self.to.width + EPSILON < self.from.width,
            y: self.to.height + EPSILON < self.from.height,
        }
    }

    /// Whether its resize waits for its stand-in to be seen: on its way, it shrinks on
    /// some axis, and its app could leave a hole around it before the stand-in shows.
    /// Held, it is shown at the size its app is to give it; one shifted against its
    /// right or bottom is shown again at every frame instead ([`Episode::reshifts`]).
    pub(super) fn sees_first(&self, unmoving_waits: bool) -> bool {
        self.shrinks().any() && (self.animates || unmoving_waits)
    }

    /// Whether a frame at `at` shows it again, held still, its frame of size `seen`:
    /// the bridge shifts (or stretches) it by the size it reads as it takes a frame,
    /// so from its app's resize until the next frame, its new size is shown by the old
    /// one, and the core learns of that resize late at times. Once its app is told a
    /// size, every frame shows it again until the window has that size (the frame
    /// that finds it so shows it again as its size changed), so it is off at most
    /// until the next frame; [`RESHIFT_PATIENCE`] at most, if it never gets that size.
    pub(super) fn reshifts(&self, seen: Option<Size>, at: Instant) -> bool {
        self.shown_by_size()
            && self.asked.is_some_and(|(size, since)| {
                at < since + RESHIFT_PATIENCE && seen.is_none_or(|seen| resizes(seen, size))
            })
    }

    /// The edges its plate is coloured along: those that move out.
    pub(super) fn edges(&self) -> Edges {
        Edges {
            left: self.grows.x && self.anchor.right,
            right: self.grows.x && !self.anchor.right,
            top: self.grows.y && self.anchor.bottom,
            bottom: self.grows.y && !self.anchor.bottom,
        }
    }

    /// Whether it is stretched, by its plate: `None` without one (none can come, or it
    /// failed), else whether it is seen. Stretched without one; with one coming, only
    /// until its app is told a size, or past that if told while stretched.
    pub(super) fn refresh(&mut self, plate: Option<bool>) {
        self.fill = self.grows.any()
            && match plate {
                None => true,
                Some(true) => false,
                Some(false) => !self.told || self.stretched,
            };
    }

    /// Its app is told `size` at `at`.
    pub(super) fn tell(&mut self, size: Size, at: Instant) {
        self.stretched |= self.fill;
        self.told = true;
        self.asked = Some((size, at));
    }

    fn fit(&self, fill: bool) -> Fit {
        Fit::Shift {
            anchor: self.anchor,
            fill: if fill { self.grows } else { Axes::NONE },
        }
    }

    /// The clip to `r`, its corners rounded, cut by [`Episode::viewport`] too: the
    /// corners on a side the display cuts are square. Nothing of it shows outside
    /// the display.
    pub(super) fn clip(&self, r: Rect) -> Clip {
        let to = |r: Rect| Clip::To {
            x: r.origin.x,
            y: r.origin.y,
            width: r.size.width.max(1.0),
            height: r.size.height.max(1.0),
            radius: self.radius.max(0.0),
            scale: self.scale,
        };
        let Some(v) = self.viewport else {
            return to(r);
        };
        if !r.intersects(&v) {
            // Off the display: a pixel beside it, which shows nothing of it.
            return to(Rect::new(r.origin.x - 2.0, r.origin.y - 2.0, 1.0, 1.0));
        }
        let c = r.intersection(&v);
        let cut = |a: f64, b: f64| a > b + 0.01;
        let mut rounded = Corners::ALL;
        if cut(r.max_x(), c.max_x()) {
            rounded = rounded.and(Corners::LEFT);
        }
        if cut(c.origin.x, r.origin.x) {
            rounded = rounded.and(Corners::RIGHT);
        }
        if cut(c.origin.y, r.origin.y) {
            rounded = rounded.and(Corners::BOTTOM);
        }
        if cut(r.max_y(), c.max_y()) {
            rounded = rounded.and(Corners::TOP);
        }
        to(c).with_corners(rounded)
    }

    /// The window `id` shown at `rect`.
    pub(super) fn window(
        &self,
        id: WindowId,
        rect: Rect,
        alpha: Option<f32>,
        move_to: Option<(f64, f64)>,
        sublevel: Option<i32>,
    ) -> WindowUpdate {
        WindowUpdate {
            window: id.0,
            move_to,
            show: super::show_with(rect, alpha),
            fit: self.fit(self.fill),
            clip: self.clip(rect),
            sublevel,
        }
    }

    /// Its stand-in shown with `show`, which is onto `rect`: at its own size, never
    /// stretched.
    pub(super) fn stand_in(
        &self,
        stand_in: u32,
        rect: Rect,
        show: Show,
        sublevel: Option<i32>,
    ) -> WindowUpdate {
        WindowUpdate {
            window: stand_in,
            move_to: None,
            show,
            fit: self.fit(false),
            clip: self.clip(rect),
            sublevel,
        }
    }

    /// Its plate shown with `show`, which is onto `rect`: scaled to it (one colour),
    /// its corners cut as the window's.
    pub(super) fn plate(
        &self,
        plate: u32,
        rect: Rect,
        show: Show,
        sublevel: Option<i32>,
    ) -> WindowUpdate {
        WindowUpdate {
            window: plate,
            move_to: None,
            show,
            fit: Fit::Scale,
            clip: self.clip(rect),
            sublevel,
        }
    }
}

fn grows(from: Size, to: Size) -> Axes {
    Axes {
        x: to.width > from.width + EPSILON,
        y: to.height > from.height + EPSILON,
    }
}

fn resized_axes(a: Size, b: Size) -> Axes {
    Axes {
        x: (a.width - b.width).abs() > EPSILON,
        y: (a.height - b.height).abs() > EPSILON,
    }
}

/// Whether `a` and `b` differ in size.
pub(super) fn resizes(a: Size, b: Size) -> bool {
    resized_axes(a, b).any()
}

/// On each axis, the side that moves less; left and top when both move alike (the
/// app's resize does not move them) or the size stays.
pub(super) fn anchor_for(from: Rect, to: Rect) -> Anchor {
    let side = |from_lo: f64, from_len: f64, to_lo: f64, to_len: f64| {
        if (to_len - from_len).abs() <= EPSILON {
            return false;
        }
        let lo = (to_lo - from_lo).abs();
        let hi = ((to_lo + to_len) - (from_lo + from_len)).abs();
        hi + EPSILON < lo
    };
    Anchor {
        right: side(from.origin.x, from.size.width, to.origin.x, to.size.width),
        bottom: side(from.origin.y, from.size.height, to.origin.y, to.size.height),
    }
}
