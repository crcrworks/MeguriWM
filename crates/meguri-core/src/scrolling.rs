//! Niri's scrolling layout behind Hyprland's `scrolling` settings: windows on an
//! endless tape of columns, a camera on it kept relative to the active column, so
//! that what opens, closes or resizes left of it does not move what is shown.
//!
//! Coordinates: `area` is a display less the menu bar, the Dock and reserves;
//! `work` is `area` less `gaps_out` on all four sides and the struts left and right;
//! the tape starts at 0 at the left of its first column, and `camera_x` is the tape
//! position shown at `work.x`.

use crate::event::WindowId;
use crate::geometry::{Point, Rect};
use crate::layout::{Direction, Gaps};
use crate::tiling::Toggle;
use std::collections::BTreeMap;

pub const MIN_COL_RATIO: f64 = 0.05;
pub const MIN_COL_PX: f64 = 100.0;
pub const MIN_HEIGHT_WEIGHT: f64 = 0.05;
/// A window showing this many points across or fewer counts as hidden, as
/// `workspace::hidden` does (rift's `VISIBLE_THRESHOLD_PX`).
pub use crate::workspace::HIDDEN_WITHIN;
/// How far ahead a released swipe is projected, in seconds.
pub const DECEL_TIME: f64 = 0.14;
/// Faster than this (points per second), a released swipe goes at least a column on.
pub const FLICK_SPEED: f64 = 400.0;
/// The share of a column at each side where a dropped window opens a column of its own.
pub const DROP_EDGE: f64 = 0.3;

/// Slack for comparing edges laid out from sums of widths.
const SLACK: f64 = 0.5;
/// A camera that moved less than this did not move.
const STILL: f64 = 1e-6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnWidth {
    /// `(work.w + col_gap) * p - col_gap`, so that columns of shares adding up to 1
    /// fill `work` with their gaps.
    Proportion(f64),
    /// In points, at least [`MIN_COL_PX`]; may be wider than `work`.
    Fixed(f64),
}

impl ColumnWidth {
    /// Within [`MIN_COL_RATIO`]`..=1` or at least [`MIN_COL_PX`]; what is not a
    /// number is the default share.
    pub fn clamped(self) -> Self {
        match self {
            Self::Proportion(p) if p.is_finite() => Self::Proportion(p.clamp(MIN_COL_RATIO, 1.0)),
            Self::Proportion(_) => Self::Proportion(0.5),
            Self::Fixed(px) if px.is_finite() => Self::Fixed(px.max(MIN_COL_PX)),
            Self::Fixed(_) => Self::Fixed(MIN_COL_PX),
        }
    }

    pub fn resolve(self, work_w: f64, col_gap: f64) -> f64 {
        match self {
            Self::Proportion(p) => ((work_w + col_gap) * p - col_gap).max(MIN_COL_PX),
            Self::Fixed(px) => px.max(MIN_COL_PX),
        }
    }

    /// The share of `work` a column `px` wide takes, the inverse of [`Self::resolve`].
    pub fn share_of(px: f64, work_w: f64, col_gap: f64) -> f64 {
        (px + col_gap) / (work_w + col_gap).max(1.0)
    }

    /// `p<share>` or `f<points>`, as the session writes it.
    pub fn to_spec(self) -> String {
        match self {
            Self::Proportion(p) => format!("p{p}"),
            Self::Fixed(px) => format!("f{px}"),
        }
    }

    pub fn parse_spec(s: &str) -> Option<Self> {
        let value = |v: &str| v.parse::<f64>().ok().filter(|v| v.is_finite());
        if let Some(p) = s.strip_prefix('p') {
            return Some(Self::Proportion(value(p)?).clamped());
        }
        if let Some(px) = s.strip_prefix('f') {
            return Some(Self::Fixed(value(px)?).clamped());
        }
        None
    }
}

/// How the camera follows the active column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusFitMethod {
    /// Still while the column is in view; else as [`Self::Fit`] when it fits beside
    /// the column focus came from, and [`Self::Center`] when not (Niri's default).
    #[default]
    OnOverflow,
    /// Hyprland's `1`: still while in view, else the least way to an edge.
    Fit,
    /// Hyprland's `0`: in the middle, the first and the last column too.
    Center,
    /// Hyprland's `2`: in the middle as far as the ends of the tape allow.
    ClampedCenter,
}

impl FocusFitMethod {
    /// Hyprland's `scrolling.focus_fit_method`.
    pub fn from_number(n: i64) -> Self {
        match n {
            0 => Self::Center,
            2 => Self::ClampedCenter,
            _ => Self::Fit,
        }
    }

    /// `meguriwm.scrolling.focus_fit`.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "on_overflow" => Some(Self::OnOverflow),
            "fit" => Some(Self::Fit),
            "center" => Some(Self::Center),
            "clamped_center" => Some(Self::ClampedCenter),
            _ => None,
        }
    }
}

/// Hyprland's `scrolling.follow_focus`, for focus that follows the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowFocusMode {
    Off,
    /// Only to a window showing at least `follow_min_visible` of its width.
    Conditional,
    Always,
}

impl FollowFocusMode {
    pub fn from_number(n: i64) -> Self {
        if n <= 0 {
            Self::Off
        } else if n == 1 {
            Self::Conditional
        } else {
            Self::Always
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollDirection {
    #[default]
    Right,
}

/// Why focus moved to a window, which decides whether the camera follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusTrigger {
    /// A binding, a layout message, IPC, a new window, Cmd+Tab, the Dock, `focuswindow`.
    Hard,
    /// Focus following the mouse.
    Soft,
    /// A click (not a drag) released on a window partly out of view.
    Click,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollingConfig {
    pub column_width: ColumnWidth,
    pub explicit_widths: Vec<ColumnWidth>,
    pub focus_fit: FocusFitMethod,
    pub fullscreen_on_one_column: bool,
    pub center_single_column: bool,
    pub follow_focus: FollowFocusMode,
    pub follow_min_visible: f64,
    pub wrap_focus: bool,
    pub wrap_swapcol: bool,
    pub restore_prev_on_close: bool,
    pub respect_min_width: bool,
    pub move_snap_to_grid: bool,
    pub move_snap_cursor: bool,
    pub struts_left: f64,
    pub struts_right: f64,
    pub direction: ScrollDirection,
}

impl Default for ScrollingConfig {
    fn default() -> Self {
        Self {
            column_width: ColumnWidth::Proportion(0.5),
            explicit_widths: [0.333, 0.5, 0.667, 1.0]
                .into_iter()
                .map(ColumnWidth::Proportion)
                .collect(),
            focus_fit: FocusFitMethod::OnOverflow,
            fullscreen_on_one_column: true,
            center_single_column: true,
            follow_focus: FollowFocusMode::Conditional,
            follow_min_visible: 0.4,
            wrap_focus: true,
            wrap_swapcol: true,
            restore_prev_on_close: true,
            respect_min_width: true,
            move_snap_to_grid: true,
            move_snap_cursor: true,
            struts_left: 0.0,
            struts_right: 0.0,
            direction: ScrollDirection::Right,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollTile {
    pub id: WindowId,
    /// Its share of the column's height against the others', at least
    /// [`MIN_HEIGHT_WEIGHT`]; 1 when alone.
    pub height_weight: f64,
    /// The narrowest its app was seen to let it be, border included; not saved.
    pub observed_min_width: Option<f64>,
}

impl ScrollTile {
    pub fn new(id: WindowId) -> Self {
        Self {
            id,
            height_weight: 1.0,
            observed_min_width: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub tiles: Vec<ScrollTile>,
    pub active_tile: usize,
    pub width: ColumnWidth,
    /// While maximized (`togglemax`), the width to go back to.
    pub maximized_restore: Option<ColumnWidth>,
}

impl Column {
    pub fn new(id: WindowId, width: ColumnWidth) -> Self {
        Self {
            tiles: vec![ScrollTile::new(id)],
            active_tile: 0,
            width: width.clamped(),
            maximized_restore: None,
        }
    }

    pub fn active_window(&self) -> WindowId {
        self.tiles[self.active_tile.min(self.tiles.len() - 1)].id
    }

    pub fn windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.tiles.iter().map(|t| t.id)
    }

    fn min_width(&self) -> f64 {
        self.tiles
            .iter()
            .filter_map(|t| t.observed_min_width)
            .fold(0.0, f64::max)
    }

    fn position(&self, id: WindowId) -> Option<usize> {
        self.tiles.iter().position(|t| t.id == id)
    }

    fn take(&mut self, t: usize) -> ScrollTile {
        let tile = self.tiles.remove(t);
        if t < self.active_tile || self.active_tile >= self.tiles.len() {
            self.active_tile = self.active_tile.saturating_sub(1);
        }
        self.normalize();
        tile
    }

    fn normalize(&mut self) {
        if self.tiles.len() == 1 {
            self.tiles[0].height_weight = 1.0;
        }
        self.active_tile = self.active_tile.min(self.tiles.len().saturating_sub(1));
    }
}

/// Where the camera was before a column opened right of the active one, to go back
/// to when that column closes again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RestorePrev {
    pub prev_col: usize,
    pub prev_view_offset: f64,
}

/// Where a window away (minimized, hidden, on another Space) was on the tape.
#[derive(Clone, Debug, PartialEq)]
pub struct AwaySlot {
    /// The other windows of its column, top to bottom, those away too among them:
    /// it rejoins the column of the first of them on the tape.
    pub col_siblings: Vec<WindowId>,
    pub col_idx: usize,
    /// Its place among `col_siblings`: those before it are above it.
    pub tile_idx: usize,
    pub width: ColumnWidth,
    pub height_weight: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileVisibility {
    /// All of it within the display.
    Visible,
    /// Partly past an edge of the display, cut there.
    Peeking,
    /// Parked off the display.
    Offscreen,
}

/// The display a tape is laid out on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayContext {
    pub area: Rect,
    pub bounds: Rect,
    /// Whether another display adjoins the left (right) edge of `bounds`.
    pub adjacent_left: bool,
    pub adjacent_right: bool,
    /// Whether windows can be clipped to `bounds` (the Dock does `MG_CAP_CLIP`).
    pub can_clip: bool,
    /// Whether a window can be shown somewhere other than its frame (the Dock's
    /// transform): with `can_clip`, a tile peeking at rest that must not be put
    /// there is parked and shown at its place, cut to `bounds`.
    pub can_transform: bool,
    /// The border taken off each side of a tile's frame: a window peeking shows more
    /// than [`HIDDEN_WITHIN`] even with it off, so that it never counts as hidden.
    pub border: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollingPlacement {
    pub id: WindowId,
    /// Where it is on the display, border not taken off.
    pub logical: Rect,
    pub visibility: TileVisibility,
    /// Whether to clip it to the display's bounds.
    pub needs_clip: bool,
    /// With `Offscreen`: parked, but shown at `logical` cut to the display's bounds.
    pub peek_transform: bool,
    pub col_idx: usize,
    pub tile_idx: usize,
}

/// `win.layout` of Hyprland for a window on a tape.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowLayoutInfo {
    /// From 0.
    pub column_index: usize,
    /// Of `work`'s width.
    pub width: f64,
    pub windows: Vec<WindowId>,
    /// From 0.
    pub index_in_column: usize,
}

/// `focus` and moves that may stop at an end of the tape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    /// To focus `window`; `camera` when the camera moved for it.
    Moved {
        window: WindowId,
        camera: bool,
    },
    /// At an end, for the caller to go on to the display that way.
    Edge,
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollFocusArg {
    Dir(Direction),
    First,
    Last,
    /// From 1.
    Col(u16),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollMove {
    NextCol,
    PrevCol,
    /// Hyprland's `move ±N`: `+N` moves the tape right, the camera left.
    DeltaPx(f64),
    /// `move ±Nw`: as `DeltaPx` by that share of `work`'s width.
    DeltaRatio(f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColResize {
    ExactRatio(f64),
    DeltaRatio(f64),
    ExactPx(f64),
    DeltaPx(f64),
    /// The next of `explicit_widths` wider (higher) than now, round to the first.
    NextConf,
    PrevConf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitMode {
    Active,
    All,
    ToEnd,
    ToBeg,
    Visible,
    Expand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveColTarget {
    Left,
    Right,
    First,
    Last,
    /// From 1.
    Index(u16),
}

/// Where a dropped window goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// A column of its own at this index.
    NewColumn(usize),
    /// Into column `col` at `slot`.
    IntoColumn { col: usize, slot: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
}

/// The active window, the view offset and whether scrolling is inhibited.
pub type CameraState = (Option<WindowId>, f64, bool);

/// A tape as the session keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedTape {
    pub active_col: usize,
    pub view_offset: f64,
    pub inhibit_scroll: bool,
    pub columns: Vec<SavedColumn>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedColumn {
    pub width: ColumnWidth,
    pub maximized_restore: Option<ColumnWidth>,
    pub active_tile: usize,
    /// Each window and its height weight.
    pub tiles: Vec<(WindowId, f64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scrolling {
    cols: Vec<Column>,
    active_col: usize,
    /// `camera_x - col_x(active_col)`.
    view_offset: f64,
    inhibit_scroll: bool,
    restore_on_close: Option<RestorePrev>,
    away_slots: BTreeMap<WindowId, AwaySlot>,
    /// `area`'s width and `work`'s at the last [`Scrolling::area_changed`].
    last_area_w: Option<(f64, f64)>,
}

#[derive(Clone, Copy, Debug)]
struct Geo {
    work: Rect,
    col_gap: f64,
    row_gap: f64,
}

impl Geo {
    fn new(area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> Self {
        Self {
            work: work_rect(area, gaps, cfg),
            col_gap: gaps.inner.left + gaps.inner.right,
            row_gap: gaps.inner.top + gaps.inner.bottom,
        }
    }

    fn ww(&self) -> f64 {
        self.work.size.width
    }
}

/// `area` less `gaps_out` on every side and the struts left and right.
pub fn work_rect(area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> Rect {
    let o = gaps.outer;
    let (sl, sr) = (cfg.struts_left.max(0.0), cfg.struts_right.max(0.0));
    Rect::new(
        area.origin.x + o.left + sl,
        area.origin.y + o.top,
        (area.size.width - o.left - o.right - sl - sr).max(1.0),
        (area.size.height - o.top - o.bottom).max(1.0),
    )
}

fn in_view(x: f64, w: f64, cam: f64, ww: f64) -> bool {
    x >= cam - SLACK && x + w <= cam + ww + SLACK
}

impl Scrolling {
    pub fn new() -> Self {
        Self::default()
    }

    // ---- Inspection ------------------------------------------------------------

    pub fn is_empty(&self) -> bool {
        self.cols.is_empty()
    }

    /// The number of columns.
    pub fn len(&self) -> usize {
        self.cols.len()
    }

    pub fn tile_count(&self) -> usize {
        self.cols.iter().map(|c| c.tiles.len()).sum()
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.column_of(id).is_some()
    }

    /// Column by column from the left, each top to bottom.
    pub fn windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.cols.iter().flat_map(Column::windows)
    }

    pub fn columns(&self) -> &[Column] {
        &self.cols
    }

    pub fn active_col(&self) -> usize {
        self.active_col
    }

    pub fn active_window(&self) -> Option<WindowId> {
        self.cols.get(self.active_col).map(Column::active_window)
    }

    pub fn view_offset(&self) -> f64 {
        self.view_offset
    }

    pub fn inhibit_scroll(&self) -> bool {
        self.inhibit_scroll
    }

    pub fn restore_on_close(&self) -> Option<RestorePrev> {
        self.restore_on_close
    }

    pub fn away_slots(&self) -> &BTreeMap<WindowId, AwaySlot> {
        &self.away_slots
    }

    /// `area`'s width at the last [`Self::area_changed`].
    pub fn last_area_w(&self) -> Option<f64> {
        self.last_area_w.map(|(a, _)| a)
    }

    /// Its column and its place in it.
    pub fn column_of(&self, id: WindowId) -> Option<(usize, usize)> {
        self.cols
            .iter()
            .enumerate()
            .find_map(|(c, col)| col.position(id).map(|t| (c, t)))
    }

    /// Its place in its column and how many tiles the column has: an edge drag moves
    /// its top only against the tile above it and its bottom only against the one
    /// below, so these say whether either is there ([`Self::drag_resize_edge`]).
    pub fn column_place(&self, id: WindowId) -> Option<(usize, usize)> {
        let (c, t) = self.column_of(id)?;
        Some((t, self.cols[c].tiles.len()))
    }

    /// Whether focus can go no farther `dir` on the tape (without wrapping).
    pub fn at_edge(&self, dir: Direction) -> bool {
        let Some(col) = self.cols.get(self.active_col) else {
            return true;
        };
        match dir {
            Direction::Left => self.active_col == 0,
            Direction::Right => self.active_col + 1 >= self.cols.len(),
            Direction::Up => col.active_tile == 0,
            Direction::Down => col.active_tile + 1 >= col.tiles.len(),
        }
    }

    pub fn window_layout_info(
        &self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> Option<WindowLayoutInfo> {
        let (c, t) = self.column_of(id)?;
        let g = Geo::new(area, gaps, cfg);
        Some(WindowLayoutInfo {
            column_index: c,
            width: self.width_share(c, &g, cfg),
            windows: self.cols[c].windows().collect(),
            index_in_column: t,
        })
    }

    /// The tape position shown at the left of `work`.
    pub fn camera_x(&self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> f64 {
        self.cam(&Geo::new(area, gaps, cfg), cfg)
    }

    /// The camera positions it may rest at, from the first column at the left of
    /// `work` (or in the middle, where the camera centres columns) to the last at the
    /// right (or in the middle): beyond them a swipe is pulled back.
    pub fn camera_range(&self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> (f64, f64) {
        self.resting_range(&Geo::new(area, gaps, cfg), cfg)
    }

    /// How wide column `c` is laid out.
    pub fn column_width(&self, c: usize, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> f64 {
        if c >= self.cols.len() {
            return 0.0;
        }
        self.width(c, &Geo::new(area, gaps, cfg), cfg)
    }

    /// Where column `c` starts on the tape.
    pub fn column_x(&self, c: usize, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> f64 {
        self.col_x(c.min(self.cols.len()), &Geo::new(area, gaps, cfg), cfg)
    }

    // ---- Geometry --------------------------------------------------------------

    fn width(&self, c: usize, g: &Geo, cfg: &ScrollingConfig) -> f64 {
        let col = &self.cols[c];
        let base = if (self.cols.len() == 1 && cfg.fullscreen_on_one_column)
            || col.maximized_restore.is_some()
        {
            g.ww()
        } else {
            col.width.resolve(g.ww(), g.col_gap)
        };
        if cfg.respect_min_width {
            base.max(col.min_width())
        } else {
            base
        }
    }

    /// Hyprland's `win.layout.column.width`: the share asked for, 1 filling `work`.
    fn width_share(&self, c: usize, g: &Geo, cfg: &ScrollingConfig) -> f64 {
        let col = &self.cols[c];
        let fills = (self.cols.len() == 1 && cfg.fullscreen_on_one_column)
            || col.maximized_restore.is_some();
        let asked = if fills {
            g.ww()
        } else {
            col.width.resolve(g.ww(), g.col_gap)
        };
        match col.width {
            _ if fills && self.width(c, g, cfg) <= asked + SLACK => 1.0,
            ColumnWidth::Proportion(p) if self.width(c, g, cfg) <= asked + SLACK => p,
            _ => self.width(c, g, cfg) / g.ww(),
        }
    }

    /// See [`Self::camera_range`].
    fn resting_range(&self, g: &Geo, cfg: &ScrollingConfig) -> (f64, f64) {
        let n = self.cols.len();
        let ww = g.ww();
        if n == 0 {
            return (0.0, 0.0);
        }
        if n == 1 {
            return self.single_range(g, cfg);
        }
        let mut lo: f64 = 0.0;
        let mut hi = (self.total_w(g, cfg) - ww).max(0.0);
        let centred = |c: usize| {
            let w = self.width(c, g, cfg);
            self.col_x(c, g, cfg) - ((ww - w) / 2.0).max(0.0)
        };
        // `OnOverflow` centres an end column only when it does not fit beside the
        // one next to it.
        let alone = |c: usize, next: usize| {
            self.width(c, g, cfg) + self.width(next, g, cfg) + g.col_gap > ww + SLACK
        };
        let (first, last) = match cfg.focus_fit {
            FocusFitMethod::Center => (true, true),
            FocusFitMethod::OnOverflow => (alone(0, 1), alone(n - 1, n - 2)),
            FocusFitMethod::Fit | FocusFitMethod::ClampedCenter => (false, false),
        };
        if first {
            lo = lo.min(centred(0));
        }
        if last {
            hi = hi.max(centred(n - 1));
        }
        (lo, hi)
    }

    /// Where the camera may be with a column alone: where the one-column settings put
    /// it, or anywhere showing it whole (all of `work` for one wider).
    fn single_range(&self, g: &Geo, cfg: &ScrollingConfig) -> (f64, f64) {
        let w = self.width(0, g, cfg);
        let ww = g.ww();
        if w >= ww {
            return (0.0, w - ww);
        }
        let at = self.offset_for(0, 0.0, None, FocusFitMethod::Fit, g, cfg);
        (at, at)
    }

    /// Keeps a column alone in view, as [`Self::single_range`] has it.
    fn clamp_single(&mut self, g: &Geo, cfg: &ScrollingConfig) {
        if self.cols.len() == 1 {
            let (lo, hi) = self.single_range(g, cfg);
            self.view_offset = self.view_offset.clamp(lo, hi);
        }
    }

    fn col_x(&self, c: usize, g: &Geo, cfg: &ScrollingConfig) -> f64 {
        (0..c).map(|j| self.width(j, g, cfg) + g.col_gap).sum()
    }

    fn total_w(&self, g: &Geo, cfg: &ScrollingConfig) -> f64 {
        match self.cols.len() {
            0 => 0.0,
            n => self.col_x(n - 1, g, cfg) + self.width(n - 1, g, cfg),
        }
    }

    fn cam(&self, g: &Geo, cfg: &ScrollingConfig) -> f64 {
        if self.cols.is_empty() {
            return self.view_offset;
        }
        self.col_x(self.active_col, g, cfg) + self.view_offset
    }

    /// Calls `f` with each tile of column `c` laid out `w` wide from `x`.
    fn each_tile(
        &self,
        c: usize,
        x: f64,
        w: f64,
        g: &Geo,
        mut f: impl FnMut(usize, &ScrollTile, Rect),
    ) {
        let col = &self.cols[c];
        let m = col.tiles.len();
        let avail = (g.work.size.height - g.row_gap * (m.saturating_sub(1)) as f64).max(1.0);
        let sum: f64 = col
            .tiles
            .iter()
            .map(|t| t.height_weight)
            .sum::<f64>()
            .max(1e-9);
        let mut y = g.work.origin.y;
        for (t, tile) in col.tiles.iter().enumerate() {
            let h = if t + 1 == m {
                (g.work.max_y() - y).max(1.0)
            } else {
                avail * tile.height_weight / sum
            };
            f(t, tile, Rect::new(x, y, w, h));
            y += h + g.row_gap;
        }
    }

    /// How much of column `c` is in view, of its own width.
    fn visible_ratio(&self, c: usize, g: &Geo, cfg: &ScrollingConfig) -> f64 {
        let w = self.width(c, g, cfg);
        if w <= 0.0 {
            return 1.0;
        }
        let l = self.col_x(c, g, cfg) - self.cam(g, cfg);
        let shown = ((l + w).min(g.ww()) - l.max(0.0)).max(0.0);
        (shown / w).clamp(0.0, 1.0)
    }

    /// Each window where it is shown, and whether it is in view, partly or not at
    /// all. At rest (no `camera_override`) a window is only partly shown when its
    /// centre and most of it are on its display, past an edge no other display
    /// adjoins: else it is parked. Moving, with `camera_override`, any is shown
    /// partly that can be clipped, or is past an edge no other display adjoins.
    pub fn layout(
        &self,
        ctx: DisplayContext,
        gaps: Gaps,
        cfg: &ScrollingConfig,
        camera_override: Option<f64>,
        out: &mut Vec<ScrollingPlacement>,
    ) {
        if self.cols.is_empty() {
            return;
        }
        let g = Geo::new(ctx.area, gaps, cfg);
        let camera_override = camera_override.filter(|c| c.is_finite());
        let resting = camera_override.is_none();
        let cam = camera_override.unwrap_or_else(|| self.cam(&g, cfg));
        let mut tape = 0.0;
        for c in 0..self.cols.len() {
            let w = self.width(c, &g, cfg);
            let x = g.work.origin.x + tape - cam;
            let held = resting && c == self.active_col && w >= g.ww() - SLACK;
            self.each_tile(c, x, w, &g, |t, tile, logical| {
                let (mut logical, (mut visibility, mut needs_clip, mut peek_transform)) =
                    (logical, classify(logical, &ctx, resting));
                // The active column, too wide for `work`, is never parked while any of
                // it shows: it is held within the display, its width kept on the tape.
                if held
                    && visibility == TileVisibility::Offscreen
                    && let Some(r) = held_within(logical, &ctx)
                {
                    let whole = (r.size.width - logical.size.width).abs() <= SLACK;
                    logical = r;
                    (visibility, needs_clip, peek_transform) = if whole {
                        (TileVisibility::Visible, false, false)
                    } else {
                        (TileVisibility::Peeking, ctx.can_clip, false)
                    };
                }
                out.push(ScrollingPlacement {
                    id: tile.id,
                    logical,
                    visibility,
                    needs_clip,
                    peek_transform,
                    col_idx: c,
                    tile_idx: t,
                });
            });
            tape += w + g.col_gap;
        }
    }

    /// Every window put back within `work`, no wider than it, for windows that are
    /// to stay where they can be reached (on quitting).
    pub fn rest_frames(
        &self,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
        out: &mut Vec<(WindowId, Rect)>,
    ) {
        if self.cols.is_empty() {
            return;
        }
        let g = Geo::new(area, gaps, cfg);
        let cam = self.cam(&g, cfg);
        let mut tape = 0.0;
        for c in 0..self.cols.len() {
            let w = self.width(c, &g, cfg);
            let shown = w.min(g.ww());
            let x = (g.work.origin.x + tape - cam).clamp(g.work.origin.x, g.work.max_x() - shown);
            self.each_tile(c, x, shown, &g, |_, tile, r| out.push((tile.id, r)));
            tape += w + g.col_gap;
        }
    }

    // ---- Camera work ------------------------------------------------------------

    /// The view offset for column `t` active, from `anchored` (the camera where it is).
    fn offset_for(
        &self,
        t: usize,
        anchored: f64,
        from: Option<usize>,
        method: FocusFitMethod,
        g: &Geo,
        cfg: &ScrollingConfig,
    ) -> f64 {
        let n = self.cols.len();
        let w = self.width(t, g, cfg);
        let ww = g.ww();
        if n == 1 {
            return if !cfg.fullscreen_on_one_column && cfg.center_single_column && w < ww {
                -(ww - w) / 2.0
            } else {
                0.0
            };
        }
        if w >= ww {
            return 0.0;
        }
        let center = -(ww - w) / 2.0;
        match method {
            FocusFitMethod::Fit => self.fit_offset(t, anchored, g, cfg),
            FocusFitMethod::Center => center,
            FocusFitMethod::ClampedCenter => {
                let x = self.col_x(t, g, cfg);
                let total = self.total_w(g, cfg);
                let clamped = if total > ww {
                    (x + center).clamp(0.0, total - ww)
                } else {
                    0.0
                };
                clamped - x
            }
            FocusFitMethod::OnOverflow => {
                let x = self.col_x(t, g, cfg);
                if in_view(x, w, x + anchored, ww) {
                    return anchored;
                }
                match from.filter(|&p| p != t && p < n) {
                    Some(p) => {
                        let neighbour = if p < t { t - 1 } else { t + 1 };
                        if w + self.width(neighbour, g, cfg) + g.col_gap <= ww + SLACK {
                            self.fit_offset(t, anchored, g, cfg)
                        } else {
                            center
                        }
                    }
                    None => self.fit_offset(t, anchored, g, cfg),
                }
            }
        }
    }

    fn fit_offset(&self, t: usize, anchored: f64, g: &Geo, cfg: &ScrollingConfig) -> f64 {
        let w = self.width(t, g, cfg);
        let ww = g.ww();
        if w >= ww {
            return 0.0;
        }
        let x = self.col_x(t, g, cfg);
        let cam = x + anchored;
        if in_view(x, w, cam, ww) {
            anchored
        } else if x < cam {
            0.0
        } else {
            w - ww
        }
    }

    /// Makes `target` active with the camera at `cam` on the tape, then lets it
    /// follow by `method` unless scrolling is inhibited (or `force`).
    #[allow(clippy::too_many_arguments)]
    fn settle_on(
        &mut self,
        target: usize,
        cam: f64,
        from: Option<usize>,
        method: FocusFitMethod,
        force: bool,
        g: &Geo,
        cfg: &ScrollingConfig,
    ) {
        if self.cols.is_empty() {
            self.active_col = 0;
            self.view_offset = 0.0;
            return;
        }
        let target = target.min(self.cols.len() - 1);
        self.active_col = target;
        let anchored = cam - self.col_x(target, g, cfg);
        self.view_offset = if self.inhibit_scroll && !force {
            anchored
        } else {
            self.offset_for(target, anchored, from, method, g, cfg)
        };
        self.single_column(g, cfg);
    }

    /// A column alone filling the display stays at its left whatever else asked.
    fn single_column(&mut self, g: &Geo, cfg: &ScrollingConfig) {
        if self.cols.len() == 1 && cfg.fullscreen_on_one_column {
            self.view_offset = 0.0;
        } else if self.cols.len() == 1 && !self.inhibit_scroll {
            self.view_offset =
                self.offset_for(0, self.view_offset, None, FocusFitMethod::Fit, g, cfg);
        }
    }

    fn focus_col(&mut self, target: usize, g: &Geo, cfg: &ScrollingConfig) -> bool {
        let before = self.cam(g, cfg);
        if target != self.active_col {
            self.restore_on_close = None;
        }
        let from = Some(self.active_col);
        self.settle_on(target, before, from, cfg.focus_fit, false, g, cfg);
        (self.cam(g, cfg) - before).abs() > STILL
    }

    /// Lets the camera follow the active column by `Fit`, unless inhibited.
    fn refit(&mut self, g: &Geo, cfg: &ScrollingConfig) {
        if self.cols.is_empty() {
            return;
        }
        let cam = self.cam(g, cfg);
        let from = Some(self.active_col);
        self.settle_on(
            self.active_col,
            cam,
            from,
            FocusFitMethod::Fit,
            false,
            g,
            cfg,
        );
    }

    // ---- Windows coming and going -------------------------------------------

    /// A new column right of the active one, made active (the first column of an
    /// empty tape). `width` is a window rule's `scrolling_width`. False for one already in.
    pub fn insert(
        &mut self,
        id: WindowId,
        width: Option<ColumnWidth>,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        if self.contains(id) {
            return false;
        }
        self.insert_column(
            Column::new(id, width.unwrap_or(cfg.column_width)),
            area,
            gaps,
            cfg,
        )
    }

    /// A whole column (as [`Self::take_active_column`] gave it) right of the active
    /// one, made active, as [`Self::insert`] puts one window. Windows already on the
    /// tape are left out of it; false when none is left.
    pub fn insert_column(
        &mut self,
        mut col: Column,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        col.tiles.retain(|t| !self.contains(t.id));
        if col.tiles.is_empty() {
            return false;
        }
        for t in &col.tiles {
            self.away_slots.remove(&t.id);
        }
        col.width = col.width.clamped();
        col.normalize();
        let g = Geo::new(area, gaps, cfg);
        if self.cols.is_empty() {
            self.cols.push(col);
            self.restore_on_close = None;
            self.settle_on(0, 0.0, None, cfg.focus_fit, false, &g, cfg);
            return true;
        }
        let old = self.active_col;
        self.cols.insert(old + 1, col);
        self.restore_on_close = cfg.restore_prev_on_close.then_some(RestorePrev {
            prev_col: old,
            prev_view_offset: self.view_offset,
        });
        // The active column keeps its offset, so its place: nothing left of it changed.
        let cam = self.cam(&g, cfg);
        self.settle_on(old + 1, cam, Some(old), cfg.focus_fit, false, &g, cfg);
        true
    }

    /// For a drop: a new column at an index, or into a column at a slot, made active.
    pub fn insert_at(
        &mut self,
        id: WindowId,
        target: DropTarget,
        width: Option<ColumnWidth>,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        self.insert_tile_at(ScrollTile::new(id), target, width, area, gaps, cfg)
    }

    /// As [`Self::insert_at`], the tile's height and the width its app allows kept.
    fn insert_tile_at(
        &mut self,
        tile: ScrollTile,
        target: DropTarget,
        width: Option<ColumnWidth>,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        let id = tile.id;
        if self.contains(id) {
            return false;
        }
        self.away_slots.remove(&id);
        if self.cols.is_empty() {
            let mut col = Column::new(id, width.unwrap_or(cfg.column_width));
            col.tiles[0].observed_min_width = tile.observed_min_width;
            return self.insert_column(col, area, gaps, cfg);
        }
        let g = Geo::new(area, gaps, cfg);
        self.restore_on_close = None;
        match target {
            DropTarget::NewColumn(i) => {
                let i = i.min(self.cols.len());
                let mut col = Column::new(id, width.unwrap_or(cfg.column_width));
                col.tiles[0].observed_min_width = tile.observed_min_width;
                self.cols.insert(i, col);
                // With its offset kept, the active column stays where it was on the display.
                if i <= self.active_col {
                    self.active_col += 1;
                }
                self.focus_col(i, &g, cfg);
            }
            DropTarget::IntoColumn { col, slot } => {
                let c = col.min(self.cols.len() - 1);
                let column = &mut self.cols[c];
                let s = slot.min(column.tiles.len());
                column.tiles.insert(
                    s,
                    ScrollTile {
                        height_weight: if tile.height_weight.is_finite() {
                            tile.height_weight.max(MIN_HEIGHT_WEIGHT)
                        } else {
                            1.0
                        },
                        ..tile
                    },
                );
                column.active_tile = s;
                self.focus_col(c, &g, cfg);
            }
        }
        true
    }

    /// Appends a column at the right end without moving the camera, as when making a
    /// tape of another layout's windows.
    pub fn append(&mut self, id: WindowId, width: ColumnWidth) -> bool {
        if self.contains(id) {
            return false;
        }
        self.cols.push(Column::new(id, width));
        true
    }

    /// The active column off the tape whole, its width and heights kept, the camera
    /// as when a column closes.
    pub fn take_active_column(
        &mut self,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> Option<Column> {
        let a = self.active_col;
        let col = self.cols.get(a)?.clone();
        let first = col.tiles[0].id;
        self.cols[a].tiles.truncate(1);
        self.cols[a].active_tile = 0;
        self.detach(first, area, gaps, cfg);
        Some(col)
    }

    /// `new` takes the place of `old` on the tape: its column's width, its share of
    /// the column's height, the active column and the camera stay. False when `old`
    /// is not on the tape or `new` is.
    pub fn replace(&mut self, old: WindowId, new: WindowId) -> bool {
        if old == new || self.contains(new) {
            return false;
        }
        let Some((c, t)) = self.column_of(old) else {
            return false;
        };
        let tile = &mut self.cols[c].tiles[t];
        tile.id = new;
        tile.observed_min_width = None;
        for slot in self.away_slots.values_mut() {
            for s in &mut slot.col_siblings {
                if *s == old {
                    *s = new;
                }
            }
        }
        true
    }

    /// The window closed (or left the workspace). False for one not in.
    pub fn remove(&mut self, id: WindowId, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        let removed = self.detach(id, area, gaps, cfg);
        self.forget_away(id);
        for slot in self.away_slots.values_mut() {
            if let Some(p) = slot.col_siblings.iter().position(|&s| s == id) {
                slot.col_siblings.remove(p);
                if p < slot.tile_idx {
                    slot.tile_idx -= 1;
                }
            }
        }
        removed
    }

    /// Column `c` top to bottom, with the windows of it away put back among them
    /// where they were.
    fn column_group(&self, c: usize) -> Vec<WindowId> {
        let mut order: Vec<WindowId> = self.cols[c].windows().collect();
        let mut pending: Vec<(WindowId, Vec<WindowId>)> = self
            .away_slots
            .iter()
            .map(|(&a, slot)| {
                let mut theirs = slot.col_siblings.clone();
                theirs.insert(slot.tile_idx.min(theirs.len()), a);
                (a, theirs)
            })
            .collect();
        // Each joins once one it went along with is in, after the one above it or
        // before the one below.
        loop {
            let at = pending.iter().position(|(a, theirs)| {
                !order.contains(a) && theirs.iter().any(|s| order.contains(s))
            });
            let Some(i) = at else {
                break;
            };
            let (a, theirs) = pending.swap_remove(i);
            let me = theirs.iter().position(|&s| s == a).unwrap_or(0);
            let above = theirs[..me]
                .iter()
                .rev()
                .find_map(|s| order.iter().position(|o| o == s))
                .map(|p| p + 1);
            let below = || {
                theirs[me + 1..]
                    .iter()
                    .find_map(|s| order.iter().position(|o| o == s))
            };
            let p = above.or_else(below).unwrap_or(order.len());
            order.insert(p, a);
        }
        order
    }

    /// Takes `id` off the tape, keeping the camera as Niri does.
    fn detach(&mut self, id: WindowId, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        let Some((c, t)) = self.column_of(id) else {
            return false;
        };
        let g = Geo::new(area, gaps, cfg);
        if self.cols[c].tiles.len() > 1 {
            self.cols[c].take(t);
            if c == self.active_col {
                self.refit(&g, cfg);
            }
            return true;
        }
        let before = self.cam(&g, cfg);
        let removed_x = self.col_x(c, &g, cfg);
        self.cols.remove(c);
        let n = self.cols.len();
        if n == 0 {
            self.active_col = 0;
            self.view_offset = 0.0;
            self.restore_on_close = None;
            return true;
        }
        if c < self.active_col {
            self.active_col -= 1;
            self.restore_on_close = None;
            self.single_column(&g, cfg);
        } else if c > self.active_col {
            self.single_column(&g, cfg);
        } else if let Some(r) = self.restore_on_close.take().filter(|r| r.prev_col < n) {
            self.active_col = r.prev_col;
            self.view_offset = r.prev_view_offset;
            let cam = self.cam(&g, cfg);
            self.settle_on(r.prev_col, cam, None, FocusFitMethod::Fit, false, &g, cfg);
        } else {
            self.restore_on_close = None;
            let new = c.min(n - 1);
            // The column right of it slides into its place; the last one's left
            // neighbour stays where it is.
            let cam = if new == c {
                self.col_x(new, &g, cfg) + (before - removed_x)
            } else {
                before
            };
            self.settle_on(new, cam, None, cfg.focus_fit, false, &g, cfg);
        }
        true
    }

    /// Takes a window gone away off the tape, remembering where it was.
    pub fn mark_away(
        &mut self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        let Some((c, t)) = self.column_of(id) else {
            return false;
        };
        let mut col_siblings = self.column_group(c);
        let tile_idx = col_siblings.iter().position(|&s| s == id).unwrap_or(0);
        col_siblings.remove(tile_idx);
        let col = &self.cols[c];
        let slot = AwaySlot {
            col_siblings,
            col_idx: c,
            tile_idx,
            width: col.maximized_restore.unwrap_or(col.width),
            height_weight: col.tiles[t].height_weight,
        };
        self.detach(id, area, gaps, cfg);
        self.away_slots.insert(id, slot);
        true
    }

    /// Puts a window back from away where it was: into its anchor's column while
    /// that is on the tape, else a column of its own at its old index and width.
    /// False with nowhere remembered (for the caller to [`Self::insert`] it).
    pub fn restore_away(
        &mut self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        if self.contains(id) {
            self.away_slots.remove(&id);
            return false;
        }
        let Some(slot) = self.away_slots.remove(&id) else {
            return false;
        };
        let g = Geo::new(area, gaps, cfg);
        let anchored = slot.col_siblings.iter().find_map(|&a| self.column_of(a));
        if let Some((c, _)) = anchored {
            let me = slot.tile_idx.min(slot.col_siblings.len());
            let (above, below) = slot.col_siblings.split_at(me);
            let col = &mut self.cols[c];
            let s = col
                .tiles
                .iter()
                .rposition(|t| above.contains(&t.id))
                .map(|p| p + 1)
                .or_else(|| col.tiles.iter().position(|t| below.contains(&t.id)))
                .unwrap_or(col.tiles.len());
            col.tiles.insert(
                s,
                ScrollTile {
                    id,
                    height_weight: slot.height_weight.max(MIN_HEIGHT_WEIGHT),
                    observed_min_width: None,
                },
            );
            if s <= col.active_tile && col.tiles.len() > 1 {
                col.active_tile += 1;
            }
            return true;
        }
        if self.cols.is_empty() {
            self.cols.push(Column::new(id, slot.width));
            self.settle_on(0, 0.0, None, cfg.focus_fit, false, &g, cfg);
            return true;
        }
        let alone = self.cols.len() == 1;
        let i = slot.col_idx.min(self.cols.len());
        self.cols.insert(i, Column::new(id, slot.width));
        if i <= self.active_col {
            self.active_col += 1;
            self.restore_on_close = None;
        }
        if alone {
            // A column alone was laid out by the one-column settings: both in view
            // if they fit, else the active one.
            let cam = if self.total_w(&g, cfg) <= g.ww() + SLACK {
                0.0
            } else {
                self.col_x(i, &g, cfg)
            };
            let a = self.active_col;
            self.settle_on(a, cam, Some(i), FocusFitMethod::Fit, true, &g, cfg);
        }
        true
    }

    /// The window closed while away.
    pub fn forget_away(&mut self, id: WindowId) -> bool {
        self.away_slots.remove(&id).is_some()
    }

    /// Keeps only the away windows `keep` says are still there.
    pub fn retain_away(&mut self, mut keep: impl FnMut(WindowId) -> bool) {
        self.away_slots.retain(|&id, _| keep(id));
    }

    // ---- Focus -----------------------------------------------------------------

    /// Focus moved to `id`; returns whether the camera moved for it.
    pub fn focus_window(
        &mut self,
        id: WindowId,
        trigger: FocusTrigger,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        let Some((c, t)) = self.column_of(id) else {
            return false;
        };
        let g = Geo::new(area, gaps, cfg);
        self.cols[c].active_tile = t;
        let follow = !self.inhibit_scroll
            && match trigger {
                FocusTrigger::Hard => true,
                // Only to one not wholly in view, as it would not be clicked otherwise.
                FocusTrigger::Click => self.visible_ratio(c, &g, cfg) < 1.0 - 1e-6,
                FocusTrigger::Soft => {
                    let ratio = self.visible_ratio(c, &g, cfg);
                    match cfg.follow_focus {
                        FollowFocusMode::Off => false,
                        FollowFocusMode::Conditional => ratio >= cfg.follow_min_visible,
                        FollowFocusMode::Always => ratio > 0.0,
                    }
                }
            };
        let before = self.cam(&g, cfg);
        if c != self.active_col {
            self.restore_on_close = None;
        }
        let from = Some(self.active_col);
        let method = match trigger {
            FocusTrigger::Soft => FocusFitMethod::Fit,
            _ => cfg.focus_fit,
        };
        if follow {
            self.settle_on(c, before, from, method, true, &g, cfg);
        } else {
            self.active_col = c;
            self.view_offset = before - self.col_x(c, &g, cfg);
        }
        (self.cam(&g, cfg) - before).abs() > STILL
    }

    /// `focus` of the layout messages.
    pub fn focus(
        &mut self,
        arg: ScrollFocusArg,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> Nav {
        let n = self.cols.len();
        if n == 0 {
            return Nav::Nothing;
        }
        let g = Geo::new(area, gaps, cfg);
        let target = match arg {
            ScrollFocusArg::Dir(dir @ (Direction::Up | Direction::Down)) => {
                if self.at_edge(dir) {
                    return Nav::Edge;
                }
                let col = &mut self.cols[self.active_col];
                if dir == Direction::Up {
                    col.active_tile -= 1;
                } else {
                    col.active_tile += 1;
                }
                return Nav::Moved {
                    window: col.active_window(),
                    camera: false,
                };
            }
            ScrollFocusArg::Dir(Direction::Left) => match self.active_col {
                0 if cfg.wrap_focus && n > 1 => n - 1,
                0 => return Nav::Edge,
                a => a - 1,
            },
            ScrollFocusArg::Dir(Direction::Right) => match self.active_col {
                a if a + 1 < n => a + 1,
                _ if cfg.wrap_focus && n > 1 => 0,
                _ => return Nav::Edge,
            },
            ScrollFocusArg::First => 0,
            ScrollFocusArg::Last => n - 1,
            ScrollFocusArg::Col(k) if k >= 1 && usize::from(k) <= n => usize::from(k) - 1,
            ScrollFocusArg::Col(_) => return Nav::Nothing,
        };
        let camera = self.focus_col(target, &g, cfg);
        Nav::Moved {
            window: self.cols[target].active_window(),
            camera,
        }
    }

    // ---- Camera, by hand ----------------------------------------------------

    /// `move` of the layout messages. `±col` stops at the ends unless `wrap_focus`.
    pub fn move_camera(
        &mut self,
        arg: ScrollMove,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> Nav {
        if self.cols.is_empty() {
            return Nav::Nothing;
        }
        let g = Geo::new(area, gaps, cfg);
        let delta = match arg {
            ScrollMove::NextCol => {
                return self.focus(ScrollFocusArg::Dir(Direction::Right), area, gaps, cfg);
            }
            ScrollMove::PrevCol => {
                return self.focus(ScrollFocusArg::Dir(Direction::Left), area, gaps, cfg);
            }
            ScrollMove::DeltaPx(px) => px,
            ScrollMove::DeltaRatio(r) => r * g.ww(),
        };
        if !delta.is_finite() || delta == 0.0 {
            return Nav::Nothing;
        }
        self.restore_on_close = None;
        let before = self.view_offset;
        self.view_offset -= delta;
        self.clamp_single(&g, cfg);
        if (self.view_offset - before).abs() <= STILL {
            return Nav::Nothing;
        }
        Nav::Moved {
            window: self.cols[self.active_col].active_window(),
            camera: true,
        }
    }

    /// `hl.set_scrolling_offset`, a swipe following the fingers: false for what is
    /// not a number. Works while scrolling is inhibited.
    pub fn set_camera_x(&mut self, cx: f64, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        if !cx.is_finite() {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        self.restore_on_close = None;
        self.view_offset = if self.cols.is_empty() {
            0.0
        } else {
            cx - self.col_x(self.active_col, &g, cfg)
        };
        self.clamp_single(&g, cfg);
        true
    }

    pub fn get_camera_x(&self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> f64 {
        self.camera_x(area, gaps, cfg)
    }

    /// `center`: the active column in the middle, even while inhibited.
    pub fn center(&mut self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        if self.cols.is_empty() {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        let w = self.width(self.active_col, &g, cfg);
        let before = self.view_offset;
        self.view_offset = if w >= g.ww() {
            0.0
        } else {
            -(g.ww() - w) / 2.0
        };
        self.single_column(&g, cfg);
        self.restore_on_close = None;
        (self.view_offset - before).abs() > STILL
    }

    /// `centervisible`: the columns wholly in view together in the middle.
    pub fn center_visible(&mut self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        let Some((first, last)) = self.fully_visible(&Geo::new(area, gaps, cfg), cfg) else {
            return self.center(area, gaps, cfg);
        };
        let g = Geo::new(area, gaps, cfg);
        let x0 = self.col_x(first, &g, cfg);
        let x1 = self.col_x(last, &g, cfg) + self.width(last, &g, cfg);
        let cam = x0 - (g.ww() - (x1 - x0)) / 2.0;
        let before = self.view_offset;
        self.view_offset = cam - self.col_x(self.active_col, &g, cfg);
        self.restore_on_close = None;
        (self.view_offset - before).abs() > STILL
    }

    /// `fit_into_view`: the active column into view by `Fit`, even while inhibited.
    pub fn fit_into_view(&mut self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        if self.cols.is_empty() {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        let before = self.cam(&g, cfg);
        self.settle_on(
            self.active_col,
            before,
            None,
            FocusFitMethod::Fit,
            true,
            &g,
            cfg,
        );
        (self.cam(&g, cfg) - before).abs() > STILL
    }

    pub fn set_inhibit_scroll(&mut self, toggle: Toggle) -> bool {
        self.inhibit_scroll = match toggle {
            Toggle::Toggle => !self.inhibit_scroll,
            Toggle::On => true,
            Toggle::Off => false,
        };
        self.inhibit_scroll
    }

    /// The display's `work` changed width (another resolution, display or reserve):
    /// the camera keeps its share of the way and the active column is brought into
    /// view. The first call only notes the width. Returns whether anything moved.
    ///
    /// Only `area` counts: gaps that change with the number of windows (`w[tv1]`)
    /// change `work` alone, and are no new display.
    pub fn area_changed(&mut self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        let g = Geo::new(area, gaps, cfg);
        let new_w = g.ww();
        let Some((old_area, old_w)) = self.last_area_w.replace((area.size.width, new_w)) else {
            return false;
        };
        if (old_area - area.size.width).abs() < SLACK || self.cols.is_empty() {
            return false;
        }
        let ratio = new_w / old_w;
        if !ratio.is_finite() || ratio <= 0.0 {
            self.restore_on_close = None;
        } else {
            self.view_offset *= ratio;
            if let Some(r) = &mut self.restore_on_close {
                r.prev_view_offset *= ratio;
            }
        }
        let cam = self.cam(&g, cfg);
        self.settle_on(
            self.active_col,
            cam,
            None,
            FocusFitMethod::Fit,
            true,
            &g,
            cfg,
        );
        true
    }

    /// Notes `area` as already laid out for, as after restoring a session.
    pub fn set_last_area(&mut self, area: Option<Rect>, gaps: Gaps, cfg: &ScrollingConfig) {
        self.last_area_w = area.map(|a| (a.size.width, Geo::new(a, gaps, cfg).ww()));
    }

    /// Where a swipe released at `current_cx` moving `vx` (points per second, of
    /// the camera) comes to rest: the nearest column aligned left, right or in the
    /// middle to where it would coast, at least a column on for a flick. Makes that
    /// column active and the camera rest there; returns the camera and the column.
    pub fn snap_camera_after_swipe(
        &mut self,
        current_cx: f64,
        vx: f64,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> (f64, usize) {
        if self.cols.is_empty() {
            return (0.0, 0);
        }
        let g = Geo::new(area, gaps, cfg);
        let vx = if vx.is_finite() { vx } else { 0.0 };
        let current = if current_cx.is_finite() {
            current_cx
        } else {
            self.cam(&g, cfg)
        };
        let projected = current + vx * DECEL_TIME;
        let ww = g.ww();
        let (lo, hi) = self.resting_range(&g, cfg);
        self.restore_on_close = None;
        if self.cols.len() == 1 {
            let target = projected.clamp(lo, hi);
            self.active_col = 0;
            self.view_offset = target;
            return (target, 0);
        }
        let mut candidates: Vec<(f64, usize)> = Vec::with_capacity(self.cols.len() * 3);
        let mut x = 0.0;
        for c in 0..self.cols.len() {
            let w = self.width(c, &g, cfg);
            let center = if w >= ww { x } else { x - (ww - w) / 2.0 };
            if cfg.focus_fit == FocusFitMethod::Center {
                candidates.push((center.clamp(lo, hi), c));
            } else {
                candidates.push((x.clamp(0.0, hi), c));
                candidates.push(((x + w - ww).clamp(0.0, hi), c));
                candidates.push((center.clamp(lo, hi), c));
            }
            x += w + g.col_gap;
        }
        let nearest = |to: f64, among: &mut dyn Iterator<Item = (f64, usize)>| {
            among.min_by(|a, b| (a.0 - to).abs().total_cmp(&(b.0 - to).abs()))
        };
        let (target, col) = if !cfg.move_snap_to_grid {
            let cx = projected.clamp(lo, hi);
            // The column most in view there.
            let col = nearest(cx, &mut candidates.iter().copied()).map_or(self.active_col, |c| c.1);
            (cx, col)
        } else {
            let mut best = nearest(projected, &mut candidates.iter().copied())
                .unwrap_or((current, self.active_col));
            if vx.abs() > FLICK_SPEED {
                let base = nearest(current, &mut candidates.iter().copied())
                    .map_or(self.active_col, |c| c.1);
                let ahead = |c: usize| if vx > 0.0 { c > base } else { c < base };
                if !ahead(best.1)
                    && let Some(b) = nearest(
                        projected,
                        &mut candidates.iter().copied().filter(|c| ahead(c.1)),
                    )
                {
                    best = b;
                }
            }
            best
        };
        self.active_col = col;
        self.view_offset = target - self.col_x(col, &g, cfg);
        (target, col)
    }

    // ---- Widths and heights -------------------------------------------------

    /// The app would not go narrower than `min_w` (border included). Returns whether
    /// that widens its column.
    pub fn report_min_width(
        &mut self,
        id: WindowId,
        min_w: f64,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        let Some((c, t)) = self.column_of(id) else {
            return false;
        };
        if !min_w.is_finite() || min_w <= 0.0 {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        let before = self.width(c, &g, cfg);
        let tile = &mut self.cols[c].tiles[t];
        if tile
            .observed_min_width
            .is_some_and(|m| (m - min_w).abs() < SLACK)
        {
            return false;
        }
        tile.observed_min_width = Some(min_w);
        let widened = (self.width(c, &g, cfg) - before).abs() > STILL;
        if widened && c == self.active_col {
            self.refit(&g, cfg);
        }
        widened
    }

    fn set_width(&mut self, c: usize, width: ColumnWidth, g: &Geo, cfg: &ScrollingConfig) {
        let before = self.width(c, g, cfg);
        let col = &mut self.cols[c];
        col.width = width.clamped();
        col.maximized_restore = None;
        // Asked for narrower than the app allowed: let it try once more.
        if col.width.resolve(g.ww(), g.col_gap) < before - SLACK {
            for tile in &mut col.tiles {
                tile.observed_min_width = None;
            }
        }
    }

    fn resized(&self, c: usize, arg: ColResize, g: &Geo, cfg: &ScrollingConfig) -> ColumnWidth {
        let col = &self.cols[c];
        let now = self.width(c, g, cfg);
        let share = |px: f64| ColumnWidth::share_of(px, g.ww(), g.col_gap);
        match arg {
            ColResize::ExactRatio(r) => ColumnWidth::Proportion(r),
            ColResize::DeltaRatio(d) => ColumnWidth::Proportion(share(now) + d),
            ColResize::ExactPx(px) => ColumnWidth::Fixed(px),
            ColResize::DeltaPx(d) => match col.width {
                ColumnWidth::Proportion(_) if share(now + d) <= 1.0 => {
                    ColumnWidth::Proportion(share(now + d))
                }
                _ => ColumnWidth::Fixed(now + d),
            },
            ColResize::NextConf | ColResize::PrevConf => {
                let mut presets: Vec<(f64, ColumnWidth)> = cfg
                    .explicit_widths
                    .iter()
                    .map(|w| (w.clamped().resolve(g.ww(), g.col_gap), w.clamped()))
                    .collect();
                presets.sort_by(|a, b| a.0.total_cmp(&b.0));
                let pick = if arg == ColResize::NextConf {
                    presets
                        .iter()
                        .find(|p| p.0 > now + SLACK)
                        .or_else(|| presets.first())
                } else {
                    presets
                        .iter()
                        .rev()
                        .find(|p| p.0 < now - SLACK)
                        .or_else(|| presets.last())
                };
                pick.map_or(col.width, |p| p.1)
            }
        }
    }

    /// `colresize`, of the active column or of `all`; then the active one into view.
    pub fn colresize(
        &mut self,
        arg: ColResize,
        all: bool,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        if self.cols.is_empty() {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        let targets = if all {
            0..self.cols.len()
        } else {
            self.active_col..self.active_col + 1
        };
        for c in targets {
            let w = self.resized(c, arg, &g, cfg);
            self.set_width(c, w, &g, cfg);
        }
        self.refit(&g, cfg);
        true
    }

    /// `togglemax`: the active column as wide as `work`, and back.
    pub fn toggle_max(&mut self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        if self.cols.is_empty() {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        let col = &mut self.cols[self.active_col];
        match col.maximized_restore.take() {
            Some(w) => col.width = w,
            None => col.maximized_restore = Some(col.width),
        }
        self.refit(&g, cfg);
        true
    }

    /// The columns wholly in view, as a range.
    fn fully_visible(&self, g: &Geo, cfg: &ScrollingConfig) -> Option<(usize, usize)> {
        let cam = self.cam(g, cfg);
        let mut range: Option<(usize, usize)> = None;
        let mut x = 0.0;
        for c in 0..self.cols.len() {
            let w = self.width(c, g, cfg);
            if in_view(x, w, cam, g.ww()) {
                range = Some(range.map_or((c, c), |(a, _)| (a, c)));
            }
            x += w + g.col_gap;
        }
        range
    }

    /// The columns at least partly in view, as a range.
    fn partly_visible(&self, g: &Geo, cfg: &ScrollingConfig) -> Option<(usize, usize)> {
        let cam = self.cam(g, cfg);
        let mut range: Option<(usize, usize)> = None;
        let mut x = 0.0;
        for c in 0..self.cols.len() {
            let w = self.width(c, g, cfg);
            let shown = (x + w).min(cam + g.ww()) - x.max(cam);
            if shown > HIDDEN_WITHIN {
                range = Some(range.map_or((c, c), |(a, _)| (a, c)));
            }
            x += w + g.col_gap;
        }
        range
    }

    /// `fit`: columns sized to share `work`, the camera on the first of them.
    pub fn fit(&mut self, mode: FitMode, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        let n = self.cols.len();
        if n == 0 {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        let a = self.active_col;
        let (first, last) = match mode {
            FitMode::Active => (a, a),
            FitMode::All => (0, n - 1),
            FitMode::ToEnd => (a, n - 1),
            FitMode::ToBeg => (0, a),
            FitMode::Visible => self.partly_visible(&g, cfg).unwrap_or((a, a)),
            FitMode::Expand => return self.expand(&g, cfg),
        };
        let k = (last - first + 1) as f64;
        for c in first..=last {
            self.set_width(c, ColumnWidth::Proportion(1.0 / k), &g, cfg);
        }
        self.restore_on_close = None;
        let cam = self.col_x(first, &g, cfg);
        self.view_offset = cam - self.col_x(a, &g, cfg);
        self.single_column(&g, cfg);
        true
    }

    /// Niri's `expand-column-to-available-width`: the active column takes the room the
    /// others wholly in view leave, never squeezing them.
    fn expand(&mut self, g: &Geo, cfg: &ScrollingConfig) -> bool {
        let a = self.active_col;
        let (first, last) = match self.fully_visible(g, cfg) {
            Some((f, l)) if f <= a && a <= l => (f, l),
            _ => (a, a),
        };
        let others: f64 = (first..=last)
            .filter(|&c| c != a)
            .map(|c| self.width(c, g, cfg) + g.col_gap)
            .sum();
        let room = g.ww() - others;
        if room <= self.width(a, g, cfg) + SLACK {
            return false;
        }
        let w = ColumnWidth::Proportion(ColumnWidth::share_of(room, g.ww(), g.col_gap));
        self.set_width(a, w, g, cfg);
        let cam = self.col_x(first, g, cfg);
        self.view_offset = cam - self.col_x(a, g, cfg);
        true
    }

    /// `resetheight`: every window of the active column alike.
    pub fn reset_height(&mut self) -> bool {
        let Some(col) = self.cols.get_mut(self.active_col) else {
            return false;
        };
        for tile in &mut col.tiles {
            tile.height_weight = 1.0;
        }
        true
    }

    /// `rowresize`: the active window's share of its column's height; nothing alone.
    pub fn rowresize(
        &mut self,
        arg: ColResize,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        let g = Geo::new(area, gaps, cfg);
        let Some(col) = self.cols.get_mut(self.active_col) else {
            return false;
        };
        let m = col.tiles.len();
        if m < 2 {
            return false;
        }
        let avail = (g.work.size.height - g.row_gap * (m - 1) as f64).max(1.0);
        let t = col.active_tile;
        let sum: f64 = col.tiles.iter().map(|t| t.height_weight).sum();
        let others = sum - col.tiles[t].height_weight;
        let now = col.tiles[t].height_weight / sum;
        let px = |p: f64| p / avail;
        let share = match arg {
            ColResize::ExactRatio(r) => r,
            ColResize::DeltaRatio(d) => now + d,
            ColResize::ExactPx(p) => px(p),
            ColResize::DeltaPx(d) => now + px(d),
            ColResize::NextConf | ColResize::PrevConf => {
                let mut presets: Vec<f64> = cfg
                    .explicit_widths
                    .iter()
                    .map(|w| match w.clamped() {
                        ColumnWidth::Proportion(p) => p,
                        ColumnWidth::Fixed(f) => px(f),
                    })
                    .collect();
                presets.sort_by(f64::total_cmp);
                let pick = if arg == ColResize::NextConf {
                    presets
                        .iter()
                        .find(|&&p| p > now + 1e-3)
                        .or(presets.first())
                } else {
                    presets
                        .iter()
                        .rev()
                        .find(|&&p| p < now - 1e-3)
                        .or(presets.last())
                };
                pick.copied().unwrap_or(now)
            }
        };
        if !share.is_finite() {
            return false;
        }
        let share = share.clamp(0.05, 0.95);
        col.tiles[t].height_weight = (share * others / (1.0 - share)).max(MIN_HEIGHT_WEIGHT);
        true
    }

    // ---- Moving columns and windows -----------------------------------------

    /// Moves column `from` to index `to`; the camera stays (as Niri's
    /// `move_column_to`), then follows the column as focus would.
    fn relocate(&mut self, from: usize, to: usize, g: &Geo, cfg: &ScrollingConfig) {
        let cam = self.cam(g, cfg);
        let col = self.cols.remove(from);
        self.cols.insert(to, col);
        self.restore_on_close = None;
        self.settle_on(to, cam, Some(from), cfg.focus_fit, false, g, cfg);
    }

    /// `swapcol`: the active column with its left (right) neighbour, round the ends
    /// with `wrap_swapcol`.
    pub fn swapcol(&mut self, right: bool, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        let n = self.cols.len();
        if n < 2 {
            return false;
        }
        let a = self.active_col;
        let b = match (right, a) {
            (true, a) if a + 1 < n => a + 1,
            (true, _) if cfg.wrap_swapcol => 0,
            (false, 0) if cfg.wrap_swapcol => n - 1,
            (false, a) if a > 0 => a - 1,
            _ => return false,
        };
        let g = Geo::new(area, gaps, cfg);
        let cam = self.cam(&g, cfg);
        self.cols.swap(a, b);
        self.restore_on_close = None;
        self.settle_on(b, cam, Some(a), cfg.focus_fit, false, &g, cfg);
        true
    }

    /// `movecol`: the active column to another place, stopping at the ends.
    pub fn movecol(
        &mut self,
        to: MoveColTarget,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        let n = self.cols.len();
        if n < 2 {
            return false;
        }
        let a = self.active_col;
        let target = match to {
            MoveColTarget::Left => a.saturating_sub(1),
            MoveColTarget::Right => (a + 1).min(n - 1),
            MoveColTarget::First => 0,
            MoveColTarget::Last => n - 1,
            MoveColTarget::Index(k) if k >= 1 => (usize::from(k) - 1).min(n - 1),
            MoveColTarget::Index(_) => return false,
        };
        if target == a {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        self.relocate(a, target, &g, cfg);
        true
    }

    /// Takes the active window out of a column of several into one of its own at
    /// `at`, `width` wide, made active.
    fn split_off(&mut self, at: usize, width: ColumnWidth, g: &Geo, cfg: &ScrollingConfig) {
        let a = self.active_col;
        let cam = self.cam(g, cfg);
        let shift = self.col_x(a, g, cfg);
        let t = self.cols[a].active_tile;
        let tile = self.cols[a].take(t);
        let mut col = Column::new(tile.id, width);
        col.tiles[0].observed_min_width = tile.observed_min_width;
        self.cols.insert(at, col);
        self.restore_on_close = None;
        let source = if at <= a { a + 1 } else { a };
        // The source column stays where it was on the display.
        let cam = cam + self.col_x(source, g, cfg) - shift;
        self.settle_on(at, cam, Some(source), cfg.focus_fit, false, g, cfg);
    }

    /// `promote`: the active window of a column of several into a column of its own
    /// right of it, the default width. Nothing for a window alone.
    pub fn promote(&mut self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        if self
            .cols
            .get(self.active_col)
            .is_none_or(|c| c.tiles.len() < 2)
        {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        self.split_off(self.active_col + 1, cfg.column_width, &g, cfg);
        true
    }

    /// `expel`: the active window of a column of several into a column of its own
    /// left (right) of it, as wide. Nothing for a window alone.
    pub fn expel(&mut self, right: bool, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        let Some(col) = self.cols.get(self.active_col) else {
            return false;
        };
        if col.tiles.len() < 2 {
            return false;
        }
        let width = col.maximized_restore.unwrap_or(col.width);
        let g = Geo::new(area, gaps, cfg);
        let at = if right {
            self.active_col + 1
        } else {
            self.active_col
        };
        self.split_off(at, width, &g, cfg);
        true
    }

    /// `consume`: the first window of the column left (right) to the bottom of the
    /// active one, which stays focused.
    pub fn consume(&mut self, right: bool, area: Rect, gaps: Gaps, cfg: &ScrollingConfig) -> bool {
        let a = self.active_col;
        let Some(n) = (if right {
            a.checked_add(1)
        } else {
            a.checked_sub(1)
        })
        .filter(|&n| n < self.cols.len()) else {
            return false;
        };
        let g = Geo::new(area, gaps, cfg);
        let mut tile = self.cols[n].take(0);
        tile.height_weight = 1.0;
        self.cols[a].tiles.push(tile);
        self.restore_on_close = None;
        if self.cols[n].tiles.is_empty() {
            self.cols.remove(n);
            if n < a {
                // What is left of it changed: it stays where it is on the display.
                self.active_col -= 1;
            }
        }
        self.refit(&g, cfg);
        true
    }

    /// `consume_or_expel`: a window of a column of several out to that side, a
    /// window alone into the bottom of the column on that side. Going back left into
    /// the column it opened from, the camera goes back to where it was.
    pub fn consume_or_expel(
        &mut self,
        right: bool,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        let a = self.active_col;
        let Some(col) = self.cols.get(a) else {
            return false;
        };
        if col.tiles.len() > 1 {
            return self.expel(right, area, gaps, cfg);
        }
        let Some(n) = (if right {
            a.checked_add(1)
        } else {
            a.checked_sub(1)
        })
        .filter(|&n| n < self.cols.len()) else {
            return false;
        };
        let g = Geo::new(area, gaps, cfg);
        let cam = self.cam(&g, cfg);
        let shift = self.col_x(n, &g, cfg);
        let restore = self
            .restore_on_close
            .take()
            .filter(|r| !right && r.prev_col == n);
        let mut tile = self.cols.remove(a).tiles.remove(0);
        tile.height_weight = 1.0;
        let n = if n > a { n - 1 } else { n };
        let target = &mut self.cols[n];
        target.tiles.push(tile);
        target.active_tile = target.tiles.len() - 1;
        if let Some(r) = restore {
            self.active_col = n;
            self.view_offset = r.prev_view_offset;
            let cam = self.cam(&g, cfg);
            self.settle_on(n, cam, None, FocusFitMethod::Fit, false, &g, cfg);
        } else {
            // The column it went into stays where it was on the display.
            let cam = cam + self.col_x(n, &g, cfg) - shift;
            self.settle_on(n, cam, Some(a), cfg.focus_fit, false, &g, cfg);
        }
        true
    }

    /// `window.move` of a direction, as Niri: left and right a window alone takes its
    /// column along and one of several goes out into a column of its own; up and down
    /// it trades places in its column. [`Nav::Edge`] at an end, for the display beyond.
    pub fn window_move_dir(
        &mut self,
        dir: Direction,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> Nav {
        let Some(col) = self.cols.get(self.active_col) else {
            return Nav::Nothing;
        };
        let alone = col.tiles.len() == 1;
        let moved = match dir {
            Direction::Left | Direction::Right if alone => {
                if self.at_edge(dir) {
                    return Nav::Edge;
                }
                let to = if dir == Direction::Left {
                    MoveColTarget::Left
                } else {
                    MoveColTarget::Right
                };
                self.movecol(to, area, gaps, cfg)
            }
            Direction::Left | Direction::Right => {
                self.expel(dir == Direction::Right, area, gaps, cfg)
            }
            Direction::Up | Direction::Down => {
                if self.at_edge(dir) {
                    return Nav::Edge;
                }
                let col = &mut self.cols[self.active_col];
                let t = col.active_tile;
                let o = if dir == Direction::Up { t - 1 } else { t + 1 };
                col.tiles.swap(t, o);
                // Heights stay with the places.
                let (wt, wo) = (col.tiles[t].height_weight, col.tiles[o].height_weight);
                col.tiles[t].height_weight = wo;
                col.tiles[o].height_weight = wt;
                col.active_tile = o;
                true
            }
        };
        if !moved {
            return Nav::Nothing;
        }
        Nav::Moved {
            window: self.cols[self.active_col].active_window(),
            camera: true,
        }
    }

    /// `window.swap` of a direction: with the active window of the column that way
    /// (as `swapcol` when both are alone), or within its column up and down.
    pub fn window_swap_dir(
        &mut self,
        dir: Direction,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> Nav {
        let a = self.active_col;
        if a >= self.cols.len() {
            return Nav::Nothing;
        }
        if self.at_edge(dir) {
            return Nav::Edge;
        }
        match dir {
            Direction::Up | Direction::Down => self.window_move_dir(dir, area, gaps, cfg),
            Direction::Left | Direction::Right => {
                let b = if dir == Direction::Left { a - 1 } else { a + 1 };
                if self.cols[a].tiles.len() == 1 && self.cols[b].tiles.len() == 1 {
                    self.swapcol(dir == Direction::Right, area, gaps, cfg);
                } else {
                    let g = Geo::new(area, gaps, cfg);
                    let (ta, tb) = (self.cols[a].active_tile, self.cols[b].active_tile);
                    // The windows trade places; heights stay with the places.
                    let ka = self.cols[a].tiles[ta].clone();
                    let kb = self.cols[b].tiles[tb].clone();
                    let (ra, rb) = (&mut self.cols[a].tiles[ta], kb);
                    ra.id = rb.id;
                    ra.observed_min_width = rb.observed_min_width;
                    let rb = &mut self.cols[b].tiles[tb];
                    rb.id = ka.id;
                    rb.observed_min_width = ka.observed_min_width;
                    self.focus_col(b, &g, cfg);
                    self.restore_on_close = None;
                }
                Nav::Moved {
                    window: self.cols[self.active_col].active_window(),
                    camera: true,
                }
            }
        }
    }

    /// `window.resize`: the active column `dx` wider (past `work` too) and the active
    /// window `dy` taller in a column of several.
    pub fn window_resize_delta(
        &mut self,
        dx: f64,
        dy: f64,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        let mut changed = false;
        if dx.is_finite() && dx != 0.0 {
            changed |= self.colresize(ColResize::DeltaPx(dx), false, area, gaps, cfg);
        }
        if dy.is_finite() && dy != 0.0 {
            changed |= self.rowresize(ColResize::DeltaPx(dy), area, gaps, cfg);
        }
        changed
    }

    /// Where a window dropped at `p` would go: within a column, its left and right
    /// [`DROP_EDGE`] open a column of its own that side, its middle joins it at the
    /// slot `p.y` is at; past the columns, a column at that end.
    pub fn drop_target(
        &self,
        p: Point,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> DropTarget {
        if self.cols.is_empty() {
            return DropTarget::NewColumn(0);
        }
        let g = Geo::new(area, gaps, cfg);
        let cam = self.cam(&g, cfg);
        let mut tape = 0.0;
        for c in 0..self.cols.len() {
            let w = self.width(c, &g, cfg);
            let x = g.work.origin.x + tape - cam;
            if p.x < x {
                return DropTarget::NewColumn(c);
            }
            if p.x < x + w {
                let rel = (p.x - x) / w;
                if rel < DROP_EDGE {
                    return DropTarget::NewColumn(c);
                }
                if rel > 1.0 - DROP_EDGE {
                    return DropTarget::NewColumn(c + 1);
                }
                let mut slot = 0;
                self.each_tile(c, x, w, &g, |t, _, r| {
                    if r.center().y < p.y {
                        slot = t + 1;
                    }
                });
                return DropTarget::IntoColumn { col: c, slot };
            }
            tape += w + g.col_gap;
        }
        DropTarget::NewColumn(self.cols.len())
    }

    /// Drops `id` at `p` (taking it off the tape first if it is still on).
    pub fn drag_drop_at(
        &mut self,
        p: Point,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        // Where the pointer is now: taking the window off may move the camera
        // (back where it was, or to centre another column).
        let target = self.drop_target(p, area, gaps, cfg);
        let Some((c, t)) = self.column_of(id) else {
            return self.insert_at(id, target, None, area, gaps, cfg);
        };
        let col = &self.cols[c];
        let alone = col.tiles.len() == 1;
        let width = alone.then(|| col.maximized_restore.unwrap_or(col.width));
        let tile = col.tiles[t].clone();
        // The same place once it is off.
        let target = match target {
            DropTarget::NewColumn(i) if alone && i > c => DropTarget::NewColumn(i - 1),
            DropTarget::IntoColumn { col, .. } if alone && col == c => DropTarget::NewColumn(c),
            DropTarget::IntoColumn { col, slot } if alone && col > c => {
                DropTarget::IntoColumn { col: col - 1, slot }
            }
            DropTarget::IntoColumn { col, slot } if col == c && slot > t => {
                DropTarget::IntoColumn {
                    col,
                    slot: slot - 1,
                }
            }
            target => target,
        };
        self.detach(id, area, gaps, cfg);
        self.insert_tile_at(tile, target, width, area, gaps, cfg)
    }

    /// Dragging an edge of `id` by `delta` points (right and down positive): its right
    /// edge keeps the left one still, its left edge the right one; the top and bottom
    /// edges trade height with the window across them.
    pub fn drag_resize_edge(
        &mut self,
        id: WindowId,
        edge: ResizeEdge,
        delta: f64,
        area: Rect,
        gaps: Gaps,
        cfg: &ScrollingConfig,
    ) -> bool {
        let Some((c, t)) = self.column_of(id) else {
            return false;
        };
        if !delta.is_finite() || delta == 0.0 {
            return false;
        }
        let g = Geo::new(area, gaps, cfg);
        match edge {
            ResizeEdge::Left | ResizeEdge::Right => {
                let cam = self.cam(&g, cfg);
                let screen = self.col_x(c, &g, cfg) - cam;
                let before = self.width(c, &g, cfg);
                let grow = if edge == ResizeEdge::Right {
                    delta
                } else {
                    -delta
                };
                let w = self.resized(c, ColResize::DeltaPx(grow), &g, cfg);
                self.set_width(c, w, &g, cfg);
                let after = self.width(c, &g, cfg);
                // The edge not dragged stays where it is on the display.
                let screen = if edge == ResizeEdge::Right {
                    screen
                } else {
                    screen - (after - before)
                };
                self.view_offset =
                    self.col_x(c, &g, cfg) - screen - self.col_x(self.active_col, &g, cfg);
                true
            }
            ResizeEdge::Top | ResizeEdge::Bottom => {
                let col = &mut self.cols[c];
                let m = col.tiles.len();
                let other = match edge {
                    ResizeEdge::Top if t > 0 => t - 1,
                    ResizeEdge::Bottom if t + 1 < m => t + 1,
                    _ => return false,
                };
                let avail = (g.work.size.height - g.row_gap * (m - 1) as f64).max(1.0);
                let sum: f64 = col.tiles.iter().map(|t| t.height_weight).sum();
                let per_px = sum / avail;
                let pair = col.tiles[t].height_weight + col.tiles[other].height_weight;
                let grow = if edge == ResizeEdge::Bottom {
                    delta
                } else {
                    -delta
                };
                let mine = (col.tiles[t].height_weight + grow * per_px).clamp(
                    MIN_HEIGHT_WEIGHT,
                    (pair - MIN_HEIGHT_WEIGHT).max(MIN_HEIGHT_WEIGHT),
                );
                col.tiles[t].height_weight = mine;
                col.tiles[other].height_weight = (pair - mine).max(MIN_HEIGHT_WEIGHT);
                true
            }
        }
    }

    // ---- Session ---------------------------------------------------------------

    pub fn camera_state(&self) -> CameraState {
        (self.active_window(), self.view_offset, self.inhibit_scroll)
    }

    /// This tape, taken up from a session, keeps what `live` (the tape built as its
    /// windows came) learned that a session does not keep: the widths apps allow,
    /// where windows away were, the width laid out for. With `camera` (the tape as it
    /// was before), also its active window, camera and inhibition.
    pub fn adopt(&mut self, live: &Scrolling, camera: Option<&Scrolling>) {
        for tile in self.cols.iter_mut().flat_map(|c| c.tiles.iter_mut()) {
            if let Some((c, t)) = live.column_of(tile.id) {
                tile.observed_min_width = live.cols[c].tiles[t].observed_min_width;
            }
        }
        let on: Vec<WindowId> = self.windows().collect();
        self.away_slots = live.away_slots.clone();
        self.away_slots.retain(|id, _| !on.contains(id));
        self.last_area_w = live.last_area_w;
        let Some(before) = camera else {
            return;
        };
        self.inhibit_scroll = before.inhibit_scroll;
        if let Some((c, t)) = before.active_window().and_then(|a| self.column_of(a)) {
            self.active_col = c;
            self.cols[c].active_tile = t;
            self.view_offset = before.view_offset;
        }
    }

    pub fn save(&self) -> SavedTape {
        SavedTape {
            active_col: self.active_col,
            view_offset: self.view_offset,
            inhibit_scroll: self.inhibit_scroll,
            columns: self
                .cols
                .iter()
                .map(|c| SavedColumn {
                    width: c.width,
                    maximized_restore: c.maximized_restore,
                    active_tile: c.active_tile,
                    tiles: c.tiles.iter().map(|t| (t.id, t.height_weight)).collect(),
                })
                .collect(),
        }
    }

    /// A saved tape of the windows `alive` says are still there, the empty columns
    /// gone, active where its active window is, else at the nearest column left.
    pub fn restore(saved: &SavedTape, mut alive: impl FnMut(WindowId) -> bool) -> Self {
        let active_window = saved
            .columns
            .get(saved.active_col)
            .and_then(|c| c.tiles.get(c.active_tile).or(c.tiles.first()))
            .map(|t| t.0);
        let mut cols = Vec::with_capacity(saved.columns.len());
        let mut seen = std::collections::BTreeSet::new();
        let mut active_col = None;
        let mut before_active = 0;
        for (i, sc) in saved.columns.iter().enumerate() {
            let active_id = sc.tiles.get(sc.active_tile).map(|t| t.0);
            let tiles: Vec<ScrollTile> = sc
                .tiles
                .iter()
                .filter(|&&(id, _)| alive(id) && seen.insert(id))
                .map(|&(id, weight)| ScrollTile {
                    id,
                    height_weight: if weight.is_finite() {
                        weight.max(MIN_HEIGHT_WEIGHT)
                    } else {
                        1.0
                    },
                    observed_min_width: None,
                })
                .collect();
            if tiles.is_empty() {
                continue;
            }
            if i <= saved.active_col {
                before_active = cols.len();
            }
            if active_window.is_some_and(|w| tiles.iter().any(|t| t.id == w)) {
                active_col = Some(cols.len());
            }
            let active_tile = active_id
                .and_then(|w| tiles.iter().position(|t| t.id == w))
                .unwrap_or(sc.active_tile.min(tiles.len() - 1));
            let mut col = Column {
                tiles,
                active_tile,
                width: sc.width.clamped(),
                maximized_restore: sc.maximized_restore.map(ColumnWidth::clamped),
            };
            col.normalize();
            cols.push(col);
        }
        let active_col = active_col
            .unwrap_or(before_active)
            .min(cols.len().saturating_sub(1));
        Self {
            view_offset: if cols.is_empty() || !saved.view_offset.is_finite() {
                0.0
            } else {
                saved.view_offset
            },
            cols,
            active_col,
            inhibit_scroll: saved.inhibit_scroll,
            restore_on_close: None,
            away_slots: BTreeMap::new(),
            last_area_w: None,
        }
    }
}

/// Tile `r` of the active column, wider than `work`, moved and cut to within the
/// display's bounds; None when none of it shows.
fn held_within(r: Rect, ctx: &DisplayContext) -> Option<Rect> {
    let b = ctx.bounds;
    let on = b.intersection(&r);
    if on.size.width <= HIDDEN_WITHIN + ctx.border.max(0.0) {
        return None;
    }
    let x = if r.size.width <= b.size.width {
        r.origin.x.clamp(b.origin.x, b.max_x() - r.size.width)
    } else {
        r.origin.x.clamp(b.max_x() - r.size.width, b.origin.x)
    };
    let moved = Rect::new(x, r.origin.y, r.size.width, r.size.height);
    let r = b.intersection(&moved);
    (r.size.width > 0.0).then_some(Rect::new(
        r.origin.x,
        moved.origin.y,
        r.size.width,
        moved.size.height,
    ))
}

/// How a tile `r` shows on its display; whether to clip it there; and whether,
/// parked, it is still shown at `r` cut to the display's bounds.
fn classify(r: Rect, ctx: &DisplayContext, resting: bool) -> (TileVisibility, bool, bool) {
    let b = ctx.bounds;
    let left = r.origin.x < b.origin.x - SLACK;
    let right = r.max_x() > b.max_x() + SLACK;
    let top = r.origin.y < b.origin.y - SLACK;
    let bottom = r.max_y() > b.max_y() + SLACK;
    if !(left || right || top || bottom) {
        return (TileVisibility::Visible, false, false);
    }
    let on = b.intersection(&r);
    // Its border off, a window shows that much less on the side in view.
    let hidden = HIDDEN_WITHIN + ctx.border.max(0.0);
    if on.size.width <= hidden || on.size.height <= hidden {
        return (TileVisibility::Offscreen, false, false);
    }
    let toward_neighbour = (left && ctx.adjacent_left) || (right && ctx.adjacent_right);
    if resting {
        // At rest a frame put there would be moved by macOS (to the display holding
        // its centre or most of it, or back from an edge it crosses): parked instead,
        // it is shown there by the Dock if it can.
        if !toward_neighbour && b.contains(r.center()) && on.area() * 2.0 > r.area() {
            (TileVisibility::Peeking, ctx.can_clip, false)
        } else if ctx.can_transform && ctx.can_clip {
            (TileVisibility::Offscreen, true, true)
        } else {
            (TileVisibility::Offscreen, false, false)
        }
    } else if toward_neighbour && !ctx.can_clip {
        (TileVisibility::Offscreen, false, false)
    } else {
        (TileVisibility::Peeking, ctx.can_clip, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0.0, 0.0, 1440.0, 900.0);
    // work = (20, 20, 1400, 860), columns 10 apart.
    const GAPS: Gaps = Gaps::even(5.0, 20.0);

    fn w(n: u32) -> WindowId {
        WindowId(n)
    }

    fn ctx() -> DisplayContext {
        DisplayContext {
            area: AREA,
            bounds: AREA,
            adjacent_left: false,
            adjacent_right: false,
            can_clip: true,
            can_transform: true,
            border: 0.0,
        }
    }

    fn placements(
        s: &Scrolling,
        cfg: &ScrollingConfig,
        ctx: DisplayContext,
    ) -> Vec<ScrollingPlacement> {
        let mut out = Vec::new();
        s.layout(ctx, GAPS, cfg, None, &mut out);
        out
    }

    fn at(s: &Scrolling, cfg: &ScrollingConfig, id: WindowId) -> Rect {
        placements(s, cfg, ctx())
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
            .logical
    }

    fn cam(s: &Scrolling, cfg: &ScrollingConfig) -> f64 {
        s.camera_x(AREA, GAPS, cfg)
    }

    /// A tape of windows 1..=n opened one after another, each a column.
    fn tape(n: u32, cfg: &ScrollingConfig) -> Scrolling {
        let mut s = Scrolling::new();
        for i in 1..=n {
            assert!(s.insert(w(i), None, AREA, GAPS, cfg));
        }
        s
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn a_window_replaced_takes_its_place_on_the_tape() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        assert!(s.consume(false, AREA, GAPS, &cfg));
        let before = placements(&s, &cfg, ctx());
        let camera = cam(&s, &cfg);
        let active = s.active_col();
        assert!(s.replace(w(2), w(9)));
        assert!(!s.contains(w(2)) && s.contains(w(9)));
        assert_eq!(cam(&s, &cfg), camera);
        assert_eq!(s.active_col(), active);
        let after = placements(&s, &cfg, ctx());
        for (a, b) in before.iter().zip(&after) {
            assert_eq!(a.logical, b.logical);
            assert_eq!(b.id, if a.id == w(2) { w(9) } else { a.id });
        }
        assert!(!s.replace(w(2), w(5)));
        assert!(!s.replace(w(9), w(1)));
    }

    // ---- Gaps and widths -----------------------------------------------------

    #[test]
    fn two_halves_fill_the_work_area_with_one_gap_between() {
        let cfg = ScrollingConfig::default();
        let s = tape(2, &cfg);
        let (a, b) = (at(&s, &cfg, w(1)), at(&s, &cfg, w(2)));
        assert_eq!((a.origin.x, a.size.width), (20.0, 695.0));
        assert_eq!((b.origin.x, b.size.width), (725.0, 695.0));
        assert_eq!(b.max_x(), 1420.0);
        assert_eq!((a.origin.y, a.size.height), (20.0, 860.0));
        assert!(close(
            ColumnWidth::Proportion(1.0).resolve(1400.0, 10.0),
            1400.0
        ));
        assert_eq!(
            ColumnWidth::Proportion(0.01).clamped(),
            ColumnWidth::Proportion(MIN_COL_RATIO)
        );
        assert_eq!(ColumnWidth::Fixed(3.0).resolve(1400.0, 10.0), MIN_COL_PX);
    }

    #[test]
    fn a_window_alone_fills_the_work_area_and_struts_narrow_it() {
        let cfg = ScrollingConfig::default();
        let s = tape(1, &cfg);
        assert_eq!(at(&s, &cfg, w(1)), Rect::new(20.0, 20.0, 1400.0, 860.0));
        let cfg = ScrollingConfig {
            struts_left: 50.0,
            struts_right: 30.0,
            ..ScrollingConfig::default()
        };
        assert_eq!(
            work_rect(AREA, GAPS, &cfg),
            Rect::new(70.0, 20.0, 1320.0, 860.0)
        );
    }

    #[test]
    fn windows_of_a_column_share_its_height_by_weight() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(2, &cfg);
        assert!(s.consume(false, AREA, GAPS, &cfg));
        assert_eq!(s.len(), 1);
        // The first window went to the bottom of the second's column.
        let (a, b) = (at(&s, &cfg, w(2)), at(&s, &cfg, w(1)));
        assert_eq!(
            (a.size.height, b.origin.y, b.max_y()),
            (425.0, 455.0, 880.0)
        );
        s.cols[0].tiles[0].height_weight = 3.0;
        let a = at(&s, &cfg, w(2));
        assert!(close(a.size.height, 850.0 * 0.75));
        assert!(s.reset_height());
        assert_eq!(at(&s, &cfg, w(2)).size.height, 425.0);
    }

    // ---- The camera stays with the active column -----------------------------

    #[test]
    fn what_changes_left_of_the_active_column_does_not_move_it() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(4, &cfg);
        let shown = |s: &Scrolling| (at(s, &cfg, w(4)).origin.x, at(s, &cfg, w(3)).origin.x);
        let before = shown(&s);
        // Gone away and back left of it.
        assert!(s.mark_away(w(1), AREA, GAPS, &cfg));
        assert_eq!(shown(&s), before);
        assert!(s.restore_away(w(1), AREA, GAPS, &cfg));
        assert_eq!(shown(&s), before);
        // Closed left of it.
        assert!(s.remove(w(1), AREA, GAPS, &cfg));
        assert_eq!(s.active_window(), Some(w(4)));
        assert_eq!(shown(&s), before);
        // Wider left of it.
        assert!(s.report_min_width(w(2), 900.0, AREA, GAPS, &cfg));
        assert_eq!(shown(&s), before);
    }

    // ---- How the camera follows --------------------------------------------

    #[test]
    fn on_overflow_fits_a_neighbour_that_fits_beside_and_centres_one_that_does_not() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        // The third came in at the right edge beside the second.
        assert_eq!(at(&s, &cfg, w(3)).max_x(), 1420.0);
        assert_eq!(at(&s, &cfg, w(2)).origin.x, 20.0);
        // Back to the first: fits beside the second, aligned left.
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        assert_eq!(cam(&s, &cfg), 0.0);
        // In view: the camera stays.
        assert!(matches!(
            s.focus(ScrollFocusArg::Dir(Direction::Right), AREA, GAPS, &cfg),
            Nav::Moved { camera: false, .. }
        ));

        let wide = ScrollingConfig {
            column_width: ColumnWidth::Proportion(0.7),
            ..ScrollingConfig::default()
        };
        let s = tape(3, &wide);
        // 0.7 beside 0.7 is too wide: in the middle.
        let r = at(&s, &wide, w(3));
        assert!(close(r.origin.x - 20.0, (1400.0 - r.size.width) / 2.0));
    }

    #[test]
    fn on_overflow_without_a_source_takes_the_least_way() {
        let cfg = ScrollingConfig {
            column_width: ColumnWidth::Proportion(0.7),
            ..ScrollingConfig::default()
        };
        let mut s = tape(3, &cfg);
        s.focus(ScrollFocusArg::Col(2), AREA, GAPS, &cfg);
        s.restore_on_close = None;
        let width = s.column_width(1, AREA, GAPS, &cfg);
        // The second column closes, the third slides into its place in view.
        assert!(s.remove(w(2), AREA, GAPS, &cfg));
        assert_eq!(s.active_window(), Some(w(3)));
        let r = at(&s, &cfg, w(3));
        assert!(r.origin.x >= 20.0 - SLACK && r.max_x() <= 1420.0 + SLACK);
        assert_eq!(r.size.width, width);
    }

    #[test]
    fn fit_aligns_to_the_nearer_edge_only_when_out_of_view() {
        let cfg = ScrollingConfig {
            focus_fit: FocusFitMethod::Fit,
            column_width: ColumnWidth::Proportion(0.4),
            ..ScrollingConfig::default()
        };
        let mut s = tape(5, &cfg);
        assert_eq!(at(&s, &cfg, w(5)).max_x(), 1420.0);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        assert_eq!(at(&s, &cfg, w(1)).origin.x, 20.0);
        s.focus(ScrollFocusArg::Col(2), AREA, GAPS, &cfg);
        assert_eq!(cam(&s, &cfg), 0.0);
    }

    #[test]
    fn center_centres_the_first_column_too_and_clamped_center_does_not() {
        let cfg = ScrollingConfig {
            focus_fit: FocusFitMethod::Center,
            ..ScrollingConfig::default()
        };
        let mut s = tape(3, &cfg);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        let r = at(&s, &cfg, w(1));
        assert!(close(r.center().x, 720.0));
        assert!(cam(&s, &cfg) < 0.0);

        let cfg = ScrollingConfig {
            focus_fit: FocusFitMethod::ClampedCenter,
            column_width: ColumnWidth::Proportion(0.4),
            ..ScrollingConfig::default()
        };
        let mut s = tape(5, &cfg);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        assert_eq!(cam(&s, &cfg), 0.0);
        s.focus(ScrollFocusArg::Col(3), AREA, GAPS, &cfg);
        assert!(close(at(&s, &cfg, w(3)).center().x, 720.0));
        s.focus(ScrollFocusArg::Last, AREA, GAPS, &cfg);
        assert_eq!(at(&s, &cfg, w(5)).max_x(), 1420.0);
    }

    #[test]
    fn a_column_alone_fills_centres_or_stays_left() {
        let mut cfg = ScrollingConfig::default();
        assert_eq!(tape(1, &cfg).view_offset(), 0.0);
        cfg.fullscreen_on_one_column = false;
        let s = tape(1, &cfg);
        assert_eq!(at(&s, &cfg, w(1)), Rect::new(372.5, 20.0, 695.0, 860.0));
        cfg.center_single_column = false;
        let s = tape(1, &cfg);
        assert_eq!(at(&s, &cfg, w(1)).origin.x, 20.0);
        // Back to its own width when a second opens.
        let cfg = ScrollingConfig::default();
        let s = tape(2, &cfg);
        assert_eq!(at(&s, &cfg, w(1)).size.width, 695.0);
    }

    // ---- Back where it was on closing ---------------------------------------

    #[test]
    fn closing_a_window_just_opened_goes_back_to_where_it_was() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        let before = (s.active_col(), s.view_offset());
        assert!(s.insert(w(9), None, AREA, GAPS, &cfg));
        assert_eq!(s.active_col(), 1);
        assert!(s.remove(w(9), AREA, GAPS, &cfg));
        assert_eq!((s.active_col(), s.view_offset()), before);
        assert_eq!(s.active_window(), Some(w(1)));
        // Without it, the column on the right takes the place.
        let cfg = ScrollingConfig {
            restore_prev_on_close: false,
            ..ScrollingConfig::default()
        };
        let mut s = tape(3, &cfg);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        s.insert(w(9), None, AREA, GAPS, &cfg);
        s.remove(w(9), AREA, GAPS, &cfg);
        assert_eq!(s.active_window(), Some(w(2)));
    }

    #[test]
    fn going_back_on_closing_is_forgotten_by_what_changes_the_tape_or_the_camera() {
        let cfg = ScrollingConfig::default();
        type Op = fn(&mut Scrolling, &ScrollingConfig);
        let ops: [(&str, Op); 8] = [
            ("focus", |s, c| {
                s.focus(ScrollFocusArg::Dir(Direction::Right), AREA, GAPS, c);
            }),
            ("insert left", |s, c| {
                s.insert_at(w(50), DropTarget::NewColumn(0), None, AREA, GAPS, c);
            }),
            ("remove left", |s, c| {
                s.remove(w(1), AREA, GAPS, c);
            }),
            ("move", |s, c| {
                s.move_camera(ScrollMove::DeltaPx(30.0), AREA, GAPS, c);
            }),
            ("swapcol", |s, c| {
                s.swapcol(false, AREA, GAPS, c);
            }),
            ("movecol", |s, c| {
                s.movecol(MoveColTarget::First, AREA, GAPS, c);
            }),
            ("consume", |s, c| {
                s.consume(true, AREA, GAPS, c);
            }),
            ("set offset", |s, c| {
                s.set_camera_x(10.0, AREA, GAPS, c);
            }),
        ];
        for (name, op) in ops {
            let mut s = tape(3, &cfg);
            s.focus(ScrollFocusArg::Col(2), AREA, GAPS, &cfg);
            s.insert(w(9), None, AREA, GAPS, &cfg);
            assert!(s.restore_on_close().is_some(), "{name}");
            op(&mut s, &cfg);
            assert_eq!(s.restore_on_close(), None, "{name}");
        }
        // Expel: one of a column of two.
        let mut s = tape(3, &cfg);
        s.insert(w(9), None, AREA, GAPS, &cfg);
        s.consume(true, AREA, GAPS, &cfg);
        s.insert(w(10), None, AREA, GAPS, &cfg);
        s.focus_window(w(9), FocusTrigger::Hard, AREA, GAPS, &cfg);
        s.insert(w(11), None, AREA, GAPS, &cfg);
        s.consume(false, AREA, GAPS, &cfg);
        assert!(s.expel(true, AREA, GAPS, &cfg));
        assert_eq!(s.restore_on_close(), None);
    }

    #[test]
    fn a_window_alone_merged_back_left_brings_the_camera_back() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        let before = s.view_offset();
        s.insert(w(9), None, AREA, GAPS, &cfg);
        assert!(s.consume_or_expel(false, AREA, GAPS, &cfg));
        assert_eq!(s.active_col(), 0);
        assert_eq!(s.view_offset(), before);
        assert_eq!(s.columns()[0].windows().collect::<Vec<_>>(), [w(1), w(9)]);
        assert_eq!(s.active_window(), Some(w(9)));
    }

    // ---- Inhibited scrolling ---------------------------------------------------

    #[test]
    fn inhibited_scrolling_keeps_even_a_clamped_centre_still_but_not_what_is_asked() {
        let cfg = ScrollingConfig {
            focus_fit: FocusFitMethod::ClampedCenter,
            column_width: ColumnWidth::Proportion(0.4),
            ..ScrollingConfig::default()
        };
        let mut s = tape(5, &cfg);
        assert!(s.set_inhibit_scroll(Toggle::Toggle));
        let before = cam(&s, &cfg);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        assert_eq!(cam(&s, &cfg), before);
        assert!(!s.focus_window(w(3), FocusTrigger::Hard, AREA, GAPS, &cfg));
        s.insert(w(9), None, AREA, GAPS, &cfg);
        assert_eq!(cam(&s, &cfg), before);
        assert!(s.center(AREA, GAPS, &cfg));
        assert!(close(at(&s, &cfg, w(9)).center().x, 720.0));
        assert!(matches!(
            s.move_camera(ScrollMove::DeltaPx(-100.0), AREA, GAPS, &cfg),
            Nav::Moved { camera: true, .. }
        ));
        assert!(!s.set_inhibit_scroll(Toggle::Off));
        assert!(s.set_inhibit_scroll(Toggle::On));
    }

    // ---- Away and back ------------------------------------------------------

    #[test]
    fn a_window_back_from_away_goes_back_into_its_column_or_its_place() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.focus(ScrollFocusArg::Col(2), AREA, GAPS, &cfg);
        s.consume(true, AREA, GAPS, &cfg); // [1] [2, 3]
        assert!(s.mark_away(w(2), AREA, GAPS, &cfg));
        assert_eq!(s.columns()[1].windows().collect::<Vec<_>>(), [w(3)]);
        s.insert(w(4), None, AREA, GAPS, &cfg);
        assert!(s.restore_away(w(2), AREA, GAPS, &cfg));
        assert_eq!(s.columns()[1].windows().collect::<Vec<_>>(), [w(2), w(3)]);

        // Alone in its column: back at its index, as wide.
        let mut s = tape(3, &cfg);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        s.colresize(ColResize::ExactRatio(0.333), false, AREA, GAPS, &cfg);
        assert!(s.mark_away(w(1), AREA, GAPS, &cfg));
        assert_eq!(s.len(), 2);
        s.insert(w(4), None, AREA, GAPS, &cfg);
        assert!(s.restore_away(w(1), AREA, GAPS, &cfg));
        assert_eq!(s.windows().next(), Some(w(1)));
        assert_eq!(s.columns()[0].width, ColumnWidth::Proportion(0.333));
        assert!(!s.restore_away(w(1), AREA, GAPS, &cfg));
        // Closed while away: forgotten.
        s.mark_away(w(2), AREA, GAPS, &cfg);
        assert!(s.forget_away(w(2)));
        assert!(!s.restore_away(w(2), AREA, GAPS, &cfg));
    }

    // ---- Another width of display ---------------------------------------------

    #[test]
    fn a_narrower_display_keeps_the_shares_and_brings_the_active_column_into_view() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(4, &cfg);
        assert!(!s.area_changed(AREA, GAPS, &cfg));
        let narrow = Rect::new(0.0, 0.0, 1040.0, 900.0);
        assert!(s.area_changed(narrow, GAPS, &cfg));
        assert_eq!(s.last_area_w(), Some(1040.0));
        let width = s.column_width(3, narrow, GAPS, &cfg);
        assert!(close(width, 495.0));
        let mut out = Vec::new();
        s.layout(
            DisplayContext {
                area: narrow,
                bounds: narrow,
                ..ctx()
            },
            GAPS,
            &cfg,
            None,
            &mut out,
        );
        let r = out.iter().find(|p| p.id == w(4)).unwrap().logical;
        assert!(r.origin.x >= 20.0 - SLACK && r.max_x() <= 1020.0 + SLACK);
        assert!(!s.area_changed(narrow, GAPS, &cfg));
    }

    // ---- What apps allow -------------------------------------------------------

    #[test]
    fn an_app_wider_than_asked_widens_its_column_until_asked_narrower() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(2, &cfg);
        assert!(s.report_min_width(w(2), 800.0, AREA, GAPS, &cfg));
        assert!(!s.report_min_width(w(2), 800.0, AREA, GAPS, &cfg));
        assert_eq!(at(&s, &cfg, w(2)).size.width, 800.0);
        assert_eq!(at(&s, &cfg, w(2)).max_x(), 1420.0);
        // Wider is not narrower: the observation stays.
        s.colresize(ColResize::ExactRatio(0.6), false, AREA, GAPS, &cfg);
        assert_eq!(s.columns()[1].tiles[0].observed_min_width, Some(800.0));
        s.colresize(ColResize::ExactRatio(0.333), false, AREA, GAPS, &cfg);
        assert_eq!(s.columns()[1].tiles[0].observed_min_width, None);
        // Not respected.
        let off = ScrollingConfig {
            respect_min_width: false,
            ..ScrollingConfig::default()
        };
        let mut s = tape(2, &off);
        assert!(!s.report_min_width(w(2), 800.0, AREA, GAPS, &off));
        assert_eq!(at(&s, &off, w(2)).size.width, 695.0);
    }

    // ---- At rest on the display ------------------------------------------------

    fn check_resting(s: &Scrolling, cfg: &ScrollingConfig, ctx: DisplayContext) {
        for p in placements(s, cfg, ctx) {
            let r = p.logical;
            let on = ctx.bounds.intersection(&r);
            match p.visibility {
                TileVisibility::Visible => {
                    assert!(on.approx_eq(&r, SLACK), "{r}");
                    assert!(!p.needs_clip);
                    assert!(!p.peek_transform);
                }
                TileVisibility::Peeking => {
                    assert!(ctx.bounds.contains(r.center()), "{r}");
                    assert!(on.area() * 2.0 > r.area(), "{r}");
                    assert!(on.size.width > HIDDEN_WITHIN, "{r}");
                    assert!(
                        !(ctx.adjacent_left && r.origin.x < ctx.bounds.origin.x - SLACK),
                        "{r}"
                    );
                    assert!(
                        !(ctx.adjacent_right && r.max_x() > ctx.bounds.max_x() + SLACK),
                        "{r}"
                    );
                    assert_eq!(p.needs_clip, ctx.can_clip);
                    assert!(!p.peek_transform);
                }
                TileVisibility::Offscreen => {
                    assert_eq!(p.needs_clip, p.peek_transform, "{r}");
                    if p.peek_transform {
                        assert!(ctx.can_clip && ctx.can_transform, "{r}");
                        assert!(on.size.width > HIDDEN_WITHIN + ctx.border, "{r}");
                    }
                }
            }
        }
    }

    #[test]
    fn at_rest_a_window_shown_has_its_centre_and_most_of_it_on_its_display() {
        let cfg = ScrollingConfig {
            column_width: ColumnWidth::Proportion(0.37),
            ..ScrollingConfig::default()
        };
        let mut s = tape(6, &cfg);
        let mut kinds = [0; 3];
        for adjacent in [(false, false), (true, false), (false, true), (true, true)] {
            for (can_clip, can_transform) in
                [(true, true), (true, false), (false, true), (false, false)]
            {
                let c = DisplayContext {
                    adjacent_left: adjacent.0,
                    adjacent_right: adjacent.1,
                    can_clip,
                    can_transform,
                    ..ctx()
                };
                for step in -40..160 {
                    s.set_camera_x(step as f64 * 23.7, AREA, GAPS, &cfg);
                    check_resting(&s, &cfg, c);
                    for p in placements(&s, &cfg, c) {
                        kinds[p.visibility as usize] += 1;
                    }
                }
            }
        }
        assert!(kinds.iter().all(|&k| k > 0), "{kinds:?}");
    }

    #[test]
    fn at_rest_a_window_past_an_edge_another_display_adjoins_is_parked() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.set_camera_x(220.0, AREA, GAPS, &cfg); // the first column 29% past the left edge
        let alone = placements(&s, &cfg, ctx());
        assert_eq!(alone[0].visibility, TileVisibility::Peeking);
        assert!(alone[0].needs_clip);
        let c = DisplayContext {
            adjacent_left: true,
            ..ctx()
        };
        assert_eq!(
            placements(&s, &cfg, c)[0].visibility,
            TileVisibility::Offscreen
        );
        // Moving, it shows clipped; without clipping it is parked.
        let mut out = Vec::new();
        s.layout(c, GAPS, &cfg, Some(220.0), &mut out);
        assert_eq!(
            (out[0].visibility, out[0].needs_clip),
            (TileVisibility::Peeking, true)
        );
        out.clear();
        s.layout(
            DisplayContext {
                can_clip: false,
                ..c
            },
            GAPS,
            &cfg,
            Some(220.0),
            &mut out,
        );
        assert_eq!(out[0].visibility, TileVisibility::Offscreen);
        // More than half off: parked even past a free edge.
        s.set_camera_x(500.0, AREA, GAPS, &cfg);
        assert_eq!(
            placements(&s, &cfg, ctx())[0].visibility,
            TileVisibility::Offscreen
        );
    }

    #[test]
    fn rest_frames_bring_every_window_within_the_work_area() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(5, &cfg);
        s.colresize(ColResize::ExactPx(2000.0), false, AREA, GAPS, &cfg);
        let mut out = Vec::new();
        s.rest_frames(AREA, GAPS, &cfg, &mut out);
        assert_eq!(out.len(), 5);
        let work = work_rect(AREA, GAPS, &cfg);
        for (_, r) in out {
            assert!(
                r.origin.x >= work.origin.x && r.max_x() <= work.max_x() + 1e-9,
                "{r}"
            );
            assert!(
                r.origin.y >= work.origin.y && r.max_y() <= work.max_y() + 1e-9,
                "{r}"
            );
        }
    }

    // ---- Following focus ---------------------------------------------------------

    #[test]
    fn focus_following_the_mouse_follows_only_a_window_mostly_in_view() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        // The first column 30% in view.
        s.set_camera_x(500.0, AREA, GAPS, &cfg);
        assert!(!s.focus_window(w(1), FocusTrigger::Soft, AREA, GAPS, &cfg));
        assert_eq!(s.active_col(), 0);
        s.focus_window(w(2), FocusTrigger::Hard, AREA, GAPS, &cfg);
        s.set_camera_x(300.0, AREA, GAPS, &cfg); // 57% in view
        assert!(s.focus_window(w(1), FocusTrigger::Soft, AREA, GAPS, &cfg));
        assert_eq!(at(&s, &cfg, w(1)).origin.x, 20.0);
        let off = ScrollingConfig {
            follow_focus: FollowFocusMode::from_number(0),
            ..ScrollingConfig::default()
        };
        s.focus_window(w(3), FocusTrigger::Hard, AREA, GAPS, &off);
        s.set_camera_x(300.0, AREA, GAPS, &off);
        assert!(!s.focus_window(w(1), FocusTrigger::Soft, AREA, GAPS, &off));
        assert!(s.focus_window(w(1), FocusTrigger::Click, AREA, GAPS, &off));
        assert_eq!(FollowFocusMode::from_number(5), FollowFocusMode::Always);
        assert_eq!(FollowFocusMode::from_number(-1), FollowFocusMode::Off);
    }

    // ---- Layout messages -----------------------------------------------------------

    #[test]
    fn focus_goes_round_the_ends_with_wrap_focus_and_stops_without() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        assert_eq!(
            s.focus(ScrollFocusArg::Dir(Direction::Right), AREA, GAPS, &cfg),
            Nav::Moved {
                window: w(1),
                camera: true
            }
        );
        assert!(matches!(
            s.focus(ScrollFocusArg::Dir(Direction::Left), AREA, GAPS, &cfg),
            Nav::Moved {
                window: WindowId(3),
                ..
            }
        ));
        let no = ScrollingConfig {
            wrap_focus: false,
            ..ScrollingConfig::default()
        };
        assert_eq!(
            s.focus(ScrollFocusArg::Dir(Direction::Right), AREA, GAPS, &no),
            Nav::Edge
        );
        assert_eq!(
            s.move_camera(ScrollMove::NextCol, AREA, GAPS, &no),
            Nav::Edge
        );
        assert_eq!(
            s.focus(ScrollFocusArg::Dir(Direction::Up), AREA, GAPS, &no),
            Nav::Edge
        );
        assert_eq!(
            s.focus(ScrollFocusArg::Col(9), AREA, GAPS, &no),
            Nav::Nothing
        );
        assert!(matches!(
            s.focus(ScrollFocusArg::Col(2), AREA, GAPS, &no),
            Nav::Moved {
                window: WindowId(2),
                ..
            }
        ));
        assert!(matches!(
            s.move_camera(ScrollMove::PrevCol, AREA, GAPS, &no),
            Nav::Moved {
                window: WindowId(1),
                ..
            }
        ));
    }

    #[test]
    fn move_by_points_moves_the_tape_that_way() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        let before = cam(&s, &cfg);
        s.move_camera(ScrollMove::DeltaPx(100.0), AREA, GAPS, &cfg);
        assert_eq!(cam(&s, &cfg), before - 100.0);
        s.move_camera(ScrollMove::DeltaRatio(-0.5), AREA, GAPS, &cfg);
        assert_eq!(cam(&s, &cfg), before - 100.0 + 700.0);
        assert!(s.set_camera_x(-50.0, AREA, GAPS, &cfg));
        assert_eq!(s.get_camera_x(AREA, GAPS, &cfg), -50.0);
        assert!(!s.set_camera_x(f64::NAN, AREA, GAPS, &cfg));
    }

    #[test]
    fn colresize_sets_steps_and_cycles_through_the_presets() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(2, &cfg);
        let width = |s: &Scrolling| s.column_width(1, AREA, GAPS, &cfg);
        s.colresize(ColResize::DeltaPx(105.0), false, AREA, GAPS, &cfg);
        assert!(close(width(&s), 800.0));
        s.colresize(ColResize::ExactPx(300.0), false, AREA, GAPS, &cfg);
        assert_eq!(s.columns()[1].width, ColumnWidth::Fixed(300.0));
        s.colresize(ColResize::NextConf, false, AREA, GAPS, &cfg);
        assert_eq!(s.columns()[1].width, ColumnWidth::Proportion(0.333));
        s.colresize(ColResize::NextConf, false, AREA, GAPS, &cfg);
        assert_eq!(s.columns()[1].width, ColumnWidth::Proportion(0.5));
        s.colresize(ColResize::PrevConf, false, AREA, GAPS, &cfg);
        assert_eq!(s.columns()[1].width, ColumnWidth::Proportion(0.333));
        s.colresize(ColResize::PrevConf, false, AREA, GAPS, &cfg);
        assert_eq!(s.columns()[1].width, ColumnWidth::Proportion(1.0));
        s.colresize(ColResize::DeltaRatio(-0.5), true, AREA, GAPS, &cfg);
        for c in s.columns() {
            assert!(matches!(c.width, ColumnWidth::Proportion(p) if p < 0.51));
        }
        // Grown past the display by points, it stays wider.
        s.colresize(ColResize::DeltaPx(2000.0), false, AREA, GAPS, &cfg);
        assert!(width(&s) > 1400.0);
        assert_eq!(at(&s, &cfg, w(2)).origin.x, 20.0);
    }

    #[test]
    fn togglemax_and_fit_share_the_work_area() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(4, &cfg);
        s.toggle_max(AREA, GAPS, &cfg);
        assert_eq!(at(&s, &cfg, w(4)), Rect::new(20.0, 20.0, 1400.0, 860.0));
        s.toggle_max(AREA, GAPS, &cfg);
        assert_eq!(at(&s, &cfg, w(4)).size.width, 695.0);

        s.fit(FitMode::All, AREA, GAPS, &cfg);
        assert_eq!(at(&s, &cfg, w(1)).origin.x, 20.0);
        assert!(close(at(&s, &cfg, w(4)).max_x(), 1420.0));
        s.focus(ScrollFocusArg::Col(2), AREA, GAPS, &cfg);
        s.fit(FitMode::ToEnd, AREA, GAPS, &cfg);
        assert_eq!(at(&s, &cfg, w(2)).origin.x, 20.0);
        assert!(close(at(&s, &cfg, w(4)).max_x(), 1420.0));
        s.fit(FitMode::ToBeg, AREA, GAPS, &cfg);
        assert_eq!(at(&s, &cfg, w(1)).origin.x, 20.0);
        assert!(close(at(&s, &cfg, w(2)).max_x(), 1420.0));
        s.fit(FitMode::Active, AREA, GAPS, &cfg);
        assert_eq!(at(&s, &cfg, w(2)), Rect::new(20.0, 20.0, 1400.0, 860.0));
    }

    #[test]
    fn fit_expand_takes_only_the_room_left() {
        let cfg = ScrollingConfig {
            column_width: ColumnWidth::Proportion(0.3),
            ..ScrollingConfig::default()
        };
        let mut s = tape(2, &cfg);
        let other = at(&s, &cfg, w(1));
        assert!(s.fit(FitMode::Expand, AREA, GAPS, &cfg));
        assert_eq!(at(&s, &cfg, w(1)), other);
        assert!(close(at(&s, &cfg, w(2)).max_x(), 1420.0));
        assert!(!s.fit(FitMode::Expand, AREA, GAPS, &cfg));
    }

    #[test]
    fn swapcol_and_movecol_move_the_active_column() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        assert!(s.swapcol(true, AREA, GAPS, &cfg)); // round to the first
        assert_eq!(s.windows().collect::<Vec<_>>(), [w(3), w(2), w(1)]);
        assert_eq!(s.active_window(), Some(w(3)));
        let no = ScrollingConfig {
            wrap_swapcol: false,
            ..ScrollingConfig::default()
        };
        assert!(!s.swapcol(false, AREA, GAPS, &no));
        assert!(s.movecol(MoveColTarget::Last, AREA, GAPS, &cfg));
        assert_eq!(s.windows().collect::<Vec<_>>(), [w(2), w(1), w(3)]);
        assert!(!s.movecol(MoveColTarget::Right, AREA, GAPS, &cfg));
        assert!(s.movecol(MoveColTarget::Index(2), AREA, GAPS, &cfg));
        assert_eq!(s.windows().collect::<Vec<_>>(), [w(2), w(3), w(1)]);
        assert_eq!(s.active_col(), 1);
        let r = at(&s, &cfg, w(3));
        assert!(r.origin.x >= 20.0 - SLACK && r.max_x() <= 1420.0 + SLACK);
    }

    #[test]
    fn promote_and_expel_do_nothing_to_a_window_alone() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(2, &cfg);
        assert!(!s.promote(AREA, GAPS, &cfg));
        assert!(!s.expel(true, AREA, GAPS, &cfg));
        s.colresize(ColResize::ExactRatio(0.4), false, AREA, GAPS, &cfg);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        s.colresize(ColResize::ExactRatio(0.4), false, AREA, GAPS, &cfg);
        assert!(s.consume(true, AREA, GAPS, &cfg));
        assert_eq!(s.len(), 1);
        assert_eq!(s.active_window(), Some(w(1)));
        // Out to the left, as wide as the column it came from.
        assert!(s.expel(false, AREA, GAPS, &cfg));
        assert_eq!(s.windows().collect::<Vec<_>>(), [w(1), w(2)]);
        assert_eq!(s.active_window(), Some(w(1)));
        assert_eq!(s.columns()[0].width, ColumnWidth::Proportion(0.4));
        // Promoted to the right at the default width.
        s.consume(true, AREA, GAPS, &cfg);
        assert!(s.promote(AREA, GAPS, &cfg));
        assert_eq!(s.columns()[1].windows().collect::<Vec<_>>(), [w(1)]);
        assert_eq!(s.columns()[1].width, ColumnWidth::Proportion(0.5));
        assert_eq!(s.columns()[0].tiles[0].height_weight, 1.0);
    }

    #[test]
    fn consume_or_expel_merges_a_window_alone_and_splits_one_of_several() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.restore_on_close = None;
        assert!(s.consume_or_expel(false, AREA, GAPS, &cfg));
        assert_eq!(s.columns()[1].windows().collect::<Vec<_>>(), [w(2), w(3)]);
        assert_eq!(s.active_window(), Some(w(3)));
        assert!(s.consume_or_expel(true, AREA, GAPS, &cfg));
        assert_eq!(s.len(), 3);
        assert_eq!(s.active_col(), 2);
        assert!(!s.consume_or_expel(true, AREA, GAPS, &cfg));
    }

    #[test]
    fn window_move_takes_a_column_along_or_splits_off_and_reports_the_edge() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        assert_eq!(
            s.window_move_dir(Direction::Right, AREA, GAPS, &cfg),
            Nav::Edge
        );
        assert!(matches!(
            s.window_move_dir(Direction::Left, AREA, GAPS, &cfg),
            Nav::Moved { .. }
        ));
        assert_eq!(s.windows().collect::<Vec<_>>(), [w(1), w(3), w(2)]);
        s.consume(true, AREA, GAPS, &cfg); // [1] [3, 2]
        assert_eq!(
            s.window_move_dir(Direction::Up, AREA, GAPS, &cfg),
            Nav::Edge
        );
        s.window_move_dir(Direction::Down, AREA, GAPS, &cfg);
        assert_eq!(s.columns()[1].windows().collect::<Vec<_>>(), [w(2), w(3)]);
        assert_eq!(s.active_window(), Some(w(3)));
        assert!(matches!(
            s.window_move_dir(Direction::Right, AREA, GAPS, &cfg),
            Nav::Moved { .. }
        ));
        assert_eq!(s.len(), 3);
        assert_eq!(s.active_window(), Some(w(3)));
        assert_eq!(s.active_col(), 2);
    }

    #[test]
    fn window_swap_trades_active_windows_and_keeps_widths_with_columns() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.consume(false, AREA, GAPS, &cfg); // [1] [3, 2]
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        s.colresize(ColResize::ExactRatio(0.3), false, AREA, GAPS, &cfg);
        assert!(matches!(
            s.window_swap_dir(Direction::Right, AREA, GAPS, &cfg),
            Nav::Moved {
                window: WindowId(1),
                ..
            }
        ));
        assert_eq!(s.columns()[0].windows().collect::<Vec<_>>(), [w(3)]);
        assert_eq!(s.columns()[1].windows().collect::<Vec<_>>(), [w(1), w(2)]);
        assert_eq!(s.columns()[0].width, ColumnWidth::Proportion(0.3));
        assert_eq!(
            s.window_swap_dir(Direction::Right, AREA, GAPS, &cfg),
            Nav::Edge
        );
    }

    #[test]
    fn a_drop_opens_a_column_at_the_sides_of_one_and_joins_its_middle() {
        let cfg = ScrollingConfig::default();
        let s = tape(2, &cfg);
        let drop = |x: f64, y: f64| s.drop_target(Point { x, y }, AREA, GAPS, &cfg);
        // The first column is 20..715.
        assert_eq!(drop(100.0, 400.0), DropTarget::NewColumn(0));
        assert_eq!(drop(600.0, 400.0), DropTarget::NewColumn(1));
        assert_eq!(
            drop(360.0, 100.0),
            DropTarget::IntoColumn { col: 0, slot: 0 }
        );
        assert_eq!(
            drop(360.0, 800.0),
            DropTarget::IntoColumn { col: 0, slot: 1 }
        );
        assert_eq!(drop(720.0, 400.0), DropTarget::NewColumn(1));
        assert_eq!(drop(5.0, 400.0), DropTarget::NewColumn(0));
        assert_eq!(drop(1430.0, 400.0), DropTarget::NewColumn(2));

        let mut s = tape(3, &cfg);
        assert!(s.drag_drop_at(
            Point {
                x: 1000.0,
                y: 800.0
            },
            w(1),
            AREA,
            GAPS,
            &cfg
        ));
        assert_eq!(s.len(), 2);
        assert!(
            s.columns()
                .iter()
                .any(|c| c.tiles.len() == 2 && c.tiles[1].id == w(1))
        );
        assert_eq!(s.active_window(), Some(w(1)));
    }

    #[test]
    fn dragging_an_edge_keeps_the_other_still() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        let r = at(&s, &cfg, w(3));
        assert!(s.drag_resize_edge(w(3), ResizeEdge::Left, -100.0, AREA, GAPS, &cfg));
        let after = at(&s, &cfg, w(3));
        assert!(close(after.max_x(), r.max_x()));
        assert!(close(after.size.width, r.size.width + 100.0));
        assert!(s.drag_resize_edge(w(3), ResizeEdge::Right, -50.0, AREA, GAPS, &cfg));
        let last = at(&s, &cfg, w(3));
        assert!(
            close(last.origin.x, after.origin.x) && close(last.size.width, after.size.width - 50.0)
        );

        s.consume(false, AREA, GAPS, &cfg); // [1] [3, 2]
        let top = at(&s, &cfg, w(3));
        assert!(s.drag_resize_edge(w(2), ResizeEdge::Top, -100.0, AREA, GAPS, &cfg));
        assert!(close(
            at(&s, &cfg, w(3)).size.height,
            top.size.height - 100.0
        ));
        assert!(!s.drag_resize_edge(w(2), ResizeEdge::Bottom, 10.0, AREA, GAPS, &cfg));
        assert!(!s.drag_resize_edge(w(3), ResizeEdge::Top, 10.0, AREA, GAPS, &cfg));
    }

    #[test]
    fn rowresize_changes_the_share_of_the_active_window() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(2, &cfg);
        assert!(!s.rowresize(ColResize::DeltaRatio(0.1), AREA, GAPS, &cfg));
        s.consume(false, AREA, GAPS, &cfg);
        assert!(s.rowresize(ColResize::ExactRatio(0.75), AREA, GAPS, &cfg));
        assert!(close(at(&s, &cfg, w(2)).size.height, 850.0 * 0.75));
        assert!(s.window_resize_delta(0.0, -100.0, AREA, GAPS, &cfg));
        assert!(close(at(&s, &cfg, w(2)).size.height, 850.0 * 0.75 - 100.0));
    }

    #[test]
    fn a_released_swipe_comes_to_rest_on_a_column_and_a_flick_goes_on() {
        let cfg = ScrollingConfig {
            column_width: ColumnWidth::Proportion(0.4),
            ..ScrollingConfig::default()
        };
        let mut s = tape(6, &cfg);
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        // Slow, near the second column's left.
        let x2 = s.column_x(1, AREA, GAPS, &cfg);
        let (cx, col) = s.snap_camera_after_swipe(x2 - 20.0, 50.0, AREA, GAPS, &cfg);
        assert_eq!((cx, col), (x2, 1));
        assert_eq!(cam(&s, &cfg), x2);
        assert_eq!(s.active_col(), 1);
        // A flick goes at least a column on.
        let (_, col) = s.snap_camera_after_swipe(x2, 500.0, AREA, GAPS, &cfg);
        assert!(col >= 2);
        let (_, col) = s.snap_camera_after_swipe(x2, -500.0, AREA, GAPS, &cfg);
        assert!(col < 1, "{col}");
        // Off the grid: where it coasts, within the tape.
        let free = ScrollingConfig {
            move_snap_to_grid: false,
            ..cfg.clone()
        };
        let (cx, _) = s.snap_camera_after_swipe(100.0, 100.0, AREA, GAPS, &free);
        assert!(close(cx, 114.0));
        let (cx, _) = s.snap_camera_after_swipe(1e6, 0.0, AREA, GAPS, &free);
        let (_, hi) = s.camera_range(AREA, GAPS, &free);
        assert!(cx <= hi + 1400.0);
    }

    #[test]
    fn a_saved_tape_comes_back_without_the_windows_gone() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(4, &cfg);
        s.consume(false, AREA, GAPS, &cfg); // [1] [2] [3, 4]
        s.set_inhibit_scroll(Toggle::On);
        let saved = s.save();
        assert_eq!(saved.active_col, 2);
        let back = Scrolling::restore(&saved, |_| true);
        assert_eq!(back.columns(), s.columns());
        assert_eq!(
            (back.active_col(), back.view_offset(), back.inhibit_scroll()),
            (2, s.view_offset(), true)
        );
        // The active window gone: the column left of it.
        let mut saved = s.save();
        saved.columns[2].tiles = vec![(w(4), 2.0)];
        saved.columns[2].active_tile = 0;
        let back = Scrolling::restore(&saved, |id| id != w(4) && id != w(2));
        assert_eq!(back.windows().collect::<Vec<_>>(), [w(1)]);
        assert_eq!(back.active_col(), 0);
        let back = Scrolling::restore(&s.save(), |id| id != w(1));
        assert_eq!(back.active_col(), 1);
        assert_eq!(back.active_window(), Some(w(4)));
        assert_eq!(
            ColumnWidth::parse_spec(&ColumnWidth::Proportion(0.5).to_spec()),
            Some(ColumnWidth::Proportion(0.5))
        );
        assert_eq!(
            ColumnWidth::parse_spec("f800"),
            Some(ColumnWidth::Fixed(800.0))
        );
        assert_eq!(ColumnWidth::parse_spec("x1"), None);
    }

    /// Three columns of half width, the middle one widened to 0.667 and centred:
    /// a sliver of each neighbour shows past either edge.
    fn centred_wide() -> (Scrolling, ScrollingConfig) {
        let cfg = ScrollingConfig {
            focus_fit: FocusFitMethod::Center,
            ..ScrollingConfig::default()
        };
        let mut s = tape(3, &cfg);
        s.focus(ScrollFocusArg::Col(2), AREA, GAPS, &cfg);
        s.colresize(ColResize::ExactRatio(0.667), false, AREA, GAPS, &cfg);
        // Focused again, it is centred at its new width.
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        s.focus(ScrollFocusArg::Col(2), AREA, GAPS, &cfg);
        (s, cfg)
    }

    #[test]
    fn at_rest_a_sliver_beside_a_centred_column_is_parked_and_shown_cut() {
        let (s, cfg) = centred_wide();
        for c in [ctx(), beside_both()] {
            let out = placements(&s, &cfg, c);
            assert_eq!(out[1].visibility, TileVisibility::Visible, "{:?}", out[1]);
            for p in [out[0], out[2]] {
                let on = c.bounds.intersection(&p.logical);
                assert!(on.size.width > HIDDEN_WITHIN, "{p:?}");
                assert!(on.area() * 2.0 <= p.logical.area(), "{p:?}");
                assert_eq!(
                    (p.visibility, p.needs_clip, p.peek_transform),
                    (TileVisibility::Offscreen, true, true),
                    "{p:?}"
                );
            }
            check_resting(&s, &cfg, c);
        }
        // Without the Dock's transform or clip, they are parked as before.
        for (can_clip, can_transform) in [(true, false), (false, true), (false, false)] {
            let c = DisplayContext {
                can_clip,
                can_transform,
                ..ctx()
            };
            let out = placements(&s, &cfg, c);
            for p in [out[0], out[2]] {
                assert_eq!(
                    (p.visibility, p.needs_clip, p.peek_transform),
                    (TileVisibility::Offscreen, false, false),
                    "{p:?}"
                );
            }
            check_resting(&s, &cfg, c);
        }
    }

    #[test]
    fn at_rest_a_window_past_an_adjacent_edge_is_parked_and_shown_cut() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.set_camera_x(220.0, AREA, GAPS, &cfg); // the first column 29% past the left edge
        let c = DisplayContext {
            adjacent_left: true,
            ..ctx()
        };
        let p = placements(&s, &cfg, c)[0];
        assert_eq!(
            (p.visibility, p.needs_clip, p.peek_transform),
            (TileVisibility::Offscreen, true, true)
        );
        for (can_clip, can_transform) in [(true, false), (false, true), (false, false)] {
            let p = placements(
                &s,
                &cfg,
                DisplayContext {
                    can_clip,
                    can_transform,
                    ..c
                },
            )[0];
            assert_eq!(
                (p.visibility, p.needs_clip, p.peek_transform),
                (TileVisibility::Offscreen, false, false)
            );
        }
        // Past a free edge, centre and most of it in: put there, not transformed.
        let p = placements(&s, &cfg, ctx())[0];
        assert_eq!(
            (p.visibility, p.needs_clip, p.peek_transform),
            (TileVisibility::Peeking, true, false)
        );
        // Moving, it is put there as before.
        let mut out = Vec::new();
        s.layout(c, GAPS, &cfg, Some(220.0), &mut out);
        assert_eq!(
            (out[0].visibility, out[0].peek_transform),
            (TileVisibility::Peeking, false)
        );
    }

    #[test]
    fn at_rest_a_window_out_of_view_is_not_shown_cut() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(4, &cfg);
        s.focus(ScrollFocusArg::Last, AREA, GAPS, &cfg);
        for border in [0.0, 2.0] {
            let c = DisplayContext { border, ..ctx() };
            for p in placements(&s, &cfg, c) {
                let on = c.bounds.intersection(&p.logical);
                if on.size.width <= HIDDEN_WITHIN + border {
                    assert_eq!(p.visibility, TileVisibility::Offscreen, "{p:?}");
                    assert!(!p.needs_clip && !p.peek_transform, "{p:?}");
                }
            }
            assert!(
                placements(&s, &cfg, c).iter().any(|p| c
                    .bounds
                    .intersection(&p.logical)
                    .size
                    .width
                    <= 0.0)
            );
        }
    }

    // ---- Review fixes ------------------------------------------------------------

    fn beside_both() -> DisplayContext {
        DisplayContext {
            adjacent_left: true,
            adjacent_right: true,
            ..ctx()
        }
    }

    fn placement(
        s: &Scrolling,
        cfg: &ScrollingConfig,
        c: DisplayContext,
        id: WindowId,
    ) -> ScrollingPlacement {
        placements(s, cfg, c)
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
    }

    #[test]
    fn an_active_column_wider_than_the_display_is_held_on_it_not_parked() {
        let cfg = ScrollingConfig::default();
        for can_clip in [true, false] {
            let c = DisplayContext {
                can_clip,
                ..beside_both()
            };
            let mut s = tape(3, &cfg);
            assert!(s.colresize(ColResize::ExactPx(1600.0), false, AREA, GAPS, &cfg));
            let p = placement(&s, &cfg, c, w(3));
            assert_ne!(p.visibility, TileVisibility::Offscreen, "{p:?}");
            assert!(
                c.bounds
                    .intersection(&p.logical)
                    .approx_eq(&p.logical, SLACK),
                "{p:?}"
            );
            assert_eq!(p.needs_clip, can_clip);
            assert_eq!(
                s.columns()[2].width,
                ColumnWidth::Fixed(1600.0),
                "kept on the tape"
            );
            check_resting(&s, &cfg, c);

            // As wide because its app will not go narrower.
            let mut s = tape(3, &cfg);
            s.report_min_width(w(3), 1500.0, AREA, GAPS, &cfg);
            let p = placement(&s, &cfg, c, w(3));
            assert_ne!(p.visibility, TileVisibility::Offscreen, "{p:?}");
            assert_eq!(s.columns()[2].tiles[0].observed_min_width, Some(1500.0));
            check_resting(&s, &cfg, c);
            // A column not active is parked as before.
            s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
            assert_eq!(
                placement(&s, &cfg, c, w(3)).visibility,
                TileVisibility::Offscreen
            );
        }
    }

    #[test]
    fn a_drop_goes_where_the_pointer_was_before_the_window_left_and_keeps_its_tile() {
        let cfg = ScrollingConfig {
            focus_fit: FocusFitMethod::Center,
            ..ScrollingConfig::default()
        };
        let mut s = tape(3, &cfg);
        // The second column shows at -332.5..362.5, the third in the middle.
        assert!(close(at(&s, &cfg, w(2)).origin.x, -332.5));
        let p = Point { x: 0.0, y: 800.0 };
        assert_eq!(
            s.drop_target(p, AREA, GAPS, &cfg),
            DropTarget::IntoColumn { col: 1, slot: 1 }
        );
        assert!(s.drag_drop_at(p, w(3), AREA, GAPS, &cfg));
        assert_eq!(s.columns()[1].windows().collect::<Vec<_>>(), [w(2), w(3)]);

        // Its height and the width its app allows go along.
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.consume(false, AREA, GAPS, &cfg); // [1] [3, 2]
        s.cols[1].tiles[0].height_weight = 3.0;
        s.cols[1].tiles[0].observed_min_width = Some(800.0);
        // Into the first column, at its bottom.
        let p = Point {
            x: at(&s, &cfg, w(1)).center().x,
            y: 850.0,
        };
        assert_eq!(
            s.drop_target(p, AREA, GAPS, &cfg),
            DropTarget::IntoColumn { col: 0, slot: 1 }
        );
        assert!(s.drag_drop_at(p, w(3), AREA, GAPS, &cfg));
        assert_eq!(s.columns()[0].windows().collect::<Vec<_>>(), [w(1), w(3)]);
        let tile = &s.columns()[0].tiles[1];
        assert_eq!(
            (tile.height_weight, tile.observed_min_width),
            (3.0, Some(800.0))
        );
        // Out into a column of its own.
        let edge = at(&s, &cfg, w(1));
        let p = Point {
            x: edge.origin.x + 5.0,
            y: 400.0,
        };
        assert!(s.drag_drop_at(p, w(3), AREA, GAPS, &cfg));
        assert_eq!(s.columns()[0].windows().collect::<Vec<_>>(), [w(3)]);
        assert_eq!(s.columns()[0].tiles[0].observed_min_width, Some(800.0));
        // Onto the middle of its own column alone: it stays.
        let p = at(&s, &cfg, w(3)).center();
        assert!(s.drag_drop_at(p, w(3), AREA, GAPS, &cfg));
        assert_eq!(s.windows().next(), Some(w(3)));
        assert_eq!(s.len(), 3);
    }

    #[test]
    fn a_window_peeking_shows_more_than_hidden_with_its_border_off() {
        let cfg = ScrollingConfig::default();
        let s = tape(3, &cfg);
        for border in [0.0, 2.0, 5.0] {
            let c = DisplayContext { border, ..ctx() };
            let mut kinds = [0; 3];
            for step in 0..4000 {
                let mut out = Vec::new();
                s.layout(c, GAPS, &cfg, Some(step as f64 * 0.37), &mut out);
                for p in out {
                    kinds[p.visibility as usize] += 1;
                    if p.visibility == TileVisibility::Offscreen {
                        continue;
                    }
                    let frame = crate::border::outset(p.logical, -border);
                    let on = c.bounds.intersection(&frame);
                    assert!(on.size.width > HIDDEN_WITHIN, "{border} {:?}", p);
                }
            }
            assert!(kinds.iter().all(|&k| k > 0), "{kinds:?}");
        }
        // 4 points in view: shown without a border, hidden with one of 2.
        let shown_by = |border: f64| {
            let mut out = Vec::new();
            let c = DisplayContext { border, ..ctx() };
            s.layout(c, GAPS, &cfg, Some(711.0), &mut out);
            out[0].visibility
        };
        assert_eq!(shown_by(0.0), TileVisibility::Peeking);
        assert_eq!(shown_by(2.0), TileVisibility::Offscreen);
    }

    #[test]
    fn a_column_alone_is_not_moved_out_of_view_by_hand_or_by_a_swipe() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(1, &cfg);
        assert_eq!(
            s.move_camera(ScrollMove::DeltaPx(300.0), AREA, GAPS, &cfg),
            Nav::Nothing
        );
        assert_eq!(cam(&s, &cfg), 0.0);
        assert!(s.set_camera_x(-900.0, AREA, GAPS, &cfg));
        assert_eq!(cam(&s, &cfg), 0.0);
        assert_eq!(
            s.snap_camera_after_swipe(300.0, 3000.0, AREA, GAPS, &cfg),
            (0.0, 0)
        );
        assert_eq!(s.camera_range(AREA, GAPS, &cfg), (0.0, 0.0));

        let centred = ScrollingConfig {
            fullscreen_on_one_column: false,
            ..ScrollingConfig::default()
        };
        let mut s = tape(1, &centred);
        let middle = cam(&s, &centred);
        assert!(close(middle, -352.5));
        s.move_camera(ScrollMove::DeltaRatio(0.5), AREA, GAPS, &centred);
        assert_eq!(cam(&s, &centred), middle);
        s.set_camera_x(500.0, AREA, GAPS, &centred);
        assert_eq!(cam(&s, &centred), middle);
        assert_eq!(s.camera_range(AREA, GAPS, &centred), (middle, middle));
        let (cx, col) = s.snap_camera_after_swipe(200.0, -900.0, AREA, GAPS, &centred);
        assert_eq!((cx, col), (middle, 0));
        // Wider than the display: anywhere showing it whole.
        s.colresize(ColResize::ExactPx(2000.0), false, AREA, GAPS, &centred);
        assert_eq!(s.camera_range(AREA, GAPS, &centred), (0.0, 600.0));
        s.set_camera_x(250.0, AREA, GAPS, &centred);
        assert_eq!(cam(&s, &centred), 250.0);
        s.set_camera_x(900.0, AREA, GAPS, &centred);
        assert_eq!(cam(&s, &centred), 600.0);
    }

    #[test]
    fn a_swipe_rests_only_where_the_camera_would() {
        // Centring: the ends centred are in the range, not pulled back.
        let cfg = ScrollingConfig {
            focus_fit: FocusFitMethod::Center,
            ..ScrollingConfig::default()
        };
        let mut s = tape(3, &cfg);
        let (lo, hi) = s.camera_range(AREA, GAPS, &cfg);
        assert!(close(lo, -352.5) && close(hi, 1410.0 - 352.5), "{lo} {hi}");
        s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
        assert!(cam(&s, &cfg) >= lo - 1e-9);
        // Fitting or clamped: no column centred past an end.
        for focus_fit in [FocusFitMethod::Fit, FocusFitMethod::ClampedCenter] {
            let cfg = ScrollingConfig {
                focus_fit,
                column_width: ColumnWidth::Proportion(0.4),
                ..ScrollingConfig::default()
            };
            let mut s = tape(4, &cfg);
            let (lo, hi) = s.camera_range(AREA, GAPS, &cfg);
            assert_eq!(lo, 0.0);
            for from in [-400.0, -100.0, 0.0, 50.0, hi, hi + 300.0] {
                let (cx, _) = s.snap_camera_after_swipe(from, 0.0, AREA, GAPS, &cfg);
                assert!(cx >= -1e-9 && cx <= hi + 1e-9, "{focus_fit:?} {from} {cx}");
            }
        }
        // On overflow: an end column centred only when too wide beside the next.
        let cfg = ScrollingConfig::default();
        assert_eq!(tape(3, &cfg).camera_range(AREA, GAPS, &cfg).0, 0.0);
        let wide = ScrollingConfig {
            column_width: ColumnWidth::Proportion(0.7),
            ..ScrollingConfig::default()
        };
        assert!(tape(3, &wide).camera_range(AREA, GAPS, &wide).0 < 0.0);
    }

    #[test]
    fn a_window_back_beside_a_column_alone_shows_both() {
        let cfg = ScrollingConfig::default();
        for (away, other) in [(w(1), w(2)), (w(2), w(1))] {
            let mut s = tape(2, &cfg);
            assert!(s.mark_away(away, AREA, GAPS, &cfg));
            assert_eq!(s.len(), 1);
            assert!(s.restore_away(away, AREA, GAPS, &cfg));
            assert_eq!(s.active_window(), Some(other));
            for p in placements(&s, &cfg, beside_both()) {
                assert_eq!(p.visibility, TileVisibility::Visible, "{p:?}");
            }
        }
        // Too wide together: the active one in view, the other beside it.
        let wide = ScrollingConfig {
            column_width: ColumnWidth::Proportion(0.7),
            ..ScrollingConfig::default()
        };
        let mut s = tape(2, &wide);
        s.mark_away(w(1), AREA, GAPS, &wide);
        s.restore_away(w(1), AREA, GAPS, &wide);
        let p = placement(&s, &wide, beside_both(), w(2));
        assert_eq!(p.visibility, TileVisibility::Visible);
    }

    #[test]
    fn a_column_gone_away_together_comes_back_together_whatever_the_order() {
        let cfg = ScrollingConfig::default();
        let orders = [
            [1, 2, 3],
            [1, 3, 2],
            [2, 1, 3],
            [2, 3, 1],
            [3, 1, 2],
            [3, 2, 1],
        ];
        for away in orders {
            for back in orders {
                let mut s = tape(4, &cfg);
                s.focus(ScrollFocusArg::First, AREA, GAPS, &cfg);
                s.consume(true, AREA, GAPS, &cfg);
                s.consume(true, AREA, GAPS, &cfg); // [1, 2, 3] [4]
                assert_eq!(
                    s.columns()[0].windows().collect::<Vec<_>>(),
                    [w(1), w(2), w(3)]
                );
                for i in away {
                    assert!(s.mark_away(w(i), AREA, GAPS, &cfg));
                }
                assert_eq!(s.len(), 1);
                for i in back {
                    assert!(s.restore_away(w(i), AREA, GAPS, &cfg), "{away:?} {back:?}");
                }
                let cols: Vec<Vec<WindowId>> =
                    s.columns().iter().map(|c| c.windows().collect()).collect();
                assert_eq!(
                    cols,
                    [vec![w(1), w(2), w(3)], vec![w(4)]],
                    "away {away:?}, back {back:?}"
                );
            }
        }
        // One of them closed while away: the others still rejoin.
        let mut s = tape(2, &cfg);
        s.consume(false, AREA, GAPS, &cfg); // [1, 2]
        s.insert(w(3), None, AREA, GAPS, &cfg);
        s.mark_away(w(1), AREA, GAPS, &cfg);
        s.mark_away(w(2), AREA, GAPS, &cfg);
        assert!(!s.remove(w(1), AREA, GAPS, &cfg), "not on the tape");
        assert!(!s.away_slots().contains_key(&w(1)));
        assert_eq!(s.away_slots()[&w(2)].col_siblings, []);
        s.restore_away(w(2), AREA, GAPS, &cfg);
        assert_eq!(s.windows().collect::<Vec<_>>(), [w(2), w(3)]);
    }

    #[test]
    fn another_area_scales_the_way_back_and_gaps_alone_are_no_new_area() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.insert(w(9), None, AREA, GAPS, &cfg);
        let before = s.restore_on_close().unwrap().prev_view_offset;
        assert!(close(before, -705.0));
        assert!(!s.area_changed(AREA, GAPS, &cfg));
        let narrow = Rect::new(0.0, 0.0, 1040.0, 900.0);
        assert!(s.area_changed(narrow, GAPS, &cfg));
        let after = s.restore_on_close().unwrap().prev_view_offset;
        assert!(close(after, before * 1000.0 / 1400.0), "{before} {after}");

        // Gaps of a rule on the number of windows change `work` only.
        let mut s = tape(3, &cfg);
        s.set_inhibit_scroll(Toggle::On);
        s.area_changed(AREA, GAPS, &cfg);
        let offset = s.view_offset();
        let smart = Gaps::even(5.0, 120.0);
        assert!(!s.area_changed(AREA, smart, &cfg));
        assert_eq!(s.view_offset(), offset, "still inhibited");
        assert_eq!(s.last_area_w(), Some(1440.0));
    }

    #[test]
    fn layout_info_gives_the_share_asked_for() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(2, &cfg);
        let share = |s: &Scrolling, id| s.window_layout_info(id, AREA, GAPS, &cfg).unwrap().width;
        assert_eq!(share(&s, w(2)), 0.5);
        s.toggle_max(AREA, GAPS, &cfg);
        assert_eq!(share(&s, w(2)), 1.0);
        s.toggle_max(AREA, GAPS, &cfg);
        s.report_min_width(w(2), 1050.0, AREA, GAPS, &cfg);
        assert!(close(share(&s, w(2)), 0.75));
        s.colresize(ColResize::ExactPx(700.0), false, AREA, GAPS, &cfg);
        assert!(close(share(&s, w(2)), 0.5));
        assert_eq!(share(&tape(1, &cfg), w(1)), 1.0);
    }

    #[test]
    fn a_click_on_a_window_wholly_in_view_does_not_move_the_camera() {
        let cfg = ScrollingConfig {
            focus_fit: FocusFitMethod::Center,
            column_width: ColumnWidth::Proportion(0.3),
            ..ScrollingConfig::default()
        };
        let mut s = tape(3, &cfg);
        let before = cam(&s, &cfg);
        let r = at(&s, &cfg, w(2));
        assert!(r.origin.x >= 20.0 && r.max_x() <= 1420.0, "{r}");
        assert!(!s.focus_window(w(2), FocusTrigger::Click, AREA, GAPS, &cfg));
        assert_eq!((cam(&s, &cfg), s.active_window()), (before, Some(w(2))));
        // Partly in view, it is brought in.
        assert!(at(&s, &cfg, w(1)).origin.x < 0.0);
        assert!(s.focus_window(w(1), FocusTrigger::Click, AREA, GAPS, &cfg));
        // A key focuses it centred.
        assert!(s.focus_window(w(2), FocusTrigger::Hard, AREA, GAPS, &cfg));
    }

    #[test]
    fn a_camera_that_is_not_a_number_is_none() {
        let cfg = ScrollingConfig::default();
        let s = tape(3, &cfg);
        let mut out = Vec::new();
        s.layout(beside_both(), GAPS, &cfg, Some(f64::NAN), &mut out);
        assert_eq!(out, placements(&s, &cfg, beside_both()));
    }

    #[test]
    fn layout_info_is_hyprlands_win_layout() {
        let cfg = ScrollingConfig::default();
        let mut s = tape(3, &cfg);
        s.consume(false, AREA, GAPS, &cfg);
        let info = s.window_layout_info(w(2), AREA, GAPS, &cfg).unwrap();
        assert_eq!(info.column_index, 1);
        assert_eq!(info.windows, [w(3), w(2)]);
        assert_eq!(info.index_in_column, 1);
        assert!(close(info.width, 0.5), "the share asked for");
        assert_eq!(s.tile_count(), 3);
        assert_eq!(s.column_of(w(1)), Some((0, 0)));
    }
}
