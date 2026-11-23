//! Flat hit-test map built after layout (`docs/design/bar.md` §5.4).

use crate::model::{ClickButton, InteractiveFlags, Rect};

#[derive(Debug, Clone, PartialEq)]
pub struct HitEntry {
    pub widget_id: u64,
    pub generation: u64,
    pub node_key: String,
    /// Hit rect in panel-local points: clipped by every `overflow: Hidden`
    /// ancestor and the panel, then extended to the screen edge (Fitts).
    pub rect: Rect,
    /// Clipped rect before the Fitts extension (what is actually drawn).
    pub visible_rect: Rect,
    pub interactive: InteractiveFlags,
    pub has_hover_style: bool,
}

/// Panel edge that sits against the physical screen edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FittsEdge {
    Top,
    Bottom,
}

/// The margin band between the panel and the screen edge.
///
/// Points in `y ∈ [-band, 0)` (top) or `y ∈ [h, h + band)` (bottom) are hit
/// tested as if they were on the panel edge row, so an item reached by
/// slamming the pointer into the screen edge still receives the click.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FittsBand {
    pub edge: FittsEdge,
    pub band: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HitMap {
    /// Back-to-front; the last match wins.
    entries: Vec<HitEntry>,
    width: f64,
    height: f64,
    fitts: Option<FittsBand>,
}

impl HitMap {
    /// `entries` must be back-to-front with `rect == visible_rect`; the Fitts
    /// extension is applied here.
    pub fn new(mut entries: Vec<HitEntry>, size: (f64, f64), fitts: Option<FittsBand>) -> Self {
        entries.retain(|e| !e.visible_rect.is_empty());
        if let Some(f) = fitts {
            extend_to_edge(&mut entries, size.1, f.edge);
        }
        Self {
            entries,
            width: size.0,
            height: size.1,
            fitts,
        }
    }

    pub fn entries(&self) -> &[HitEntry] {
        &self.entries
    }

    pub fn fitts(&self) -> Option<FittsBand> {
        self.fitts
    }

    pub fn hit_click(&self, x: f64, y: f64, button: ClickButton) -> Option<&HitEntry> {
        self.hit(x, y, |e| match button {
            ClickButton::Left => e.interactive.click,
            ClickButton::Right => e.interactive.right_click,
            ClickButton::Middle => e.interactive.middle_click,
        })
    }

    pub fn hit_scroll(&self, x: f64, y: f64) -> Option<&HitEntry> {
        self.hit(x, y, |e| e.interactive.scroll)
    }

    pub fn hit_hover(&self, x: f64, y: f64) -> Option<&HitEntry> {
        self.hit(x, y, |e| e.interactive.hover || e.has_hover_style)
    }

    /// Topmost entry containing the point that satisfies `pred`.
    pub fn hit(&self, x: f64, y: f64, pred: impl Fn(&HitEntry) -> bool) -> Option<&HitEntry> {
        let (x, y) = self.normalize(x, y)?;
        self.entries
            .iter()
            .rev()
            .find(|e| pred(e) && e.rect.contains(x, y))
    }

    /// Maps a point in the Fitts band onto the panel's edge row.
    fn normalize(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if !(0.0..self.width).contains(&x) {
            return None;
        }
        if (0.0..self.height).contains(&y) {
            return Some((x, y));
        }
        let f = self.fitts?;
        match f.edge {
            FittsEdge::Top if y < 0.0 && y >= -f.band => Some((x, 0.0)),
            // Rects are half-open, so the last row inside is just below `height`.
            FittsEdge::Bottom if y >= self.height && y < self.height + f.band => {
                Some((x, (self.height - 1e-6).max(0.0)))
            }
            _ => None,
        }
    }
}

/// Grows each interactive rect toward the screen edge until it meets another
/// entry above (top) / below (bottom) it in an overlapping column, so the
/// nearest item under the edge owns the edge without stealing clicks from a
/// stacked neighbour. Ancestors never block (they contain the entry).
fn extend_to_edge(entries: &mut [HitEntry], height: f64, edge: FittsEdge) {
    let originals: Vec<Rect> = entries.iter().map(|e| e.visible_rect).collect();
    for (i, entry) in entries.iter_mut().enumerate() {
        if !entry.interactive.any() && !entry.has_hover_style {
            continue;
        }
        let r = originals[i];
        let overlaps_x = |o: &Rect| o.x < r.right() && o.right() > r.x;
        match edge {
            FittsEdge::Top => {
                let limit = originals
                    .iter()
                    .enumerate()
                    .filter(|&(j, o)| j != i && overlaps_x(o) && o.bottom() <= r.y)
                    .map(|(_, o)| o.bottom())
                    .fold(0.0_f64, f64::max);
                entry.rect = Rect::new(r.x, limit, r.w, r.bottom() - limit);
            }
            FittsEdge::Bottom => {
                let limit = originals
                    .iter()
                    .enumerate()
                    .filter(|&(j, o)| j != i && overlaps_x(o) && o.y >= r.bottom())
                    .map(|(_, o)| o.y)
                    .fold(height, f64::min);
                entry.rect = Rect::new(r.x, r.y, r.w, limit - r.y);
            }
        }
    }
}
