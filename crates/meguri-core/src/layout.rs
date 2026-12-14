//! Hyprland's dwindle: each split divides its box side by side or stacked, as
//! `dwindle.*` and the layout messages decide.

use crate::event::WindowId;
use crate::geometry::{Point, Rect};
use crate::monitor::MonitorRef;
use crate::tiling::{Toggle, WorkspaceParse, WorkspaceRef};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sides {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl Sides {
    pub const fn all(points: f64) -> Self {
        Self {
            top: points,
            right: points,
            bottom: points,
            left: points,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gaps {
    /// Hyprland's `gaps_in`: kept by every window on each side that faces another
    /// window, so neighbours are the sum of the two sides apart.
    pub inner: Sides,
    pub outer: Sides,
}

impl Gaps {
    pub const fn even(inner: f64, outer: f64) -> Self {
        Self {
            inner: Sides::all(inner),
            outer: Sides::all(outer),
        }
    }
}

impl Default for Gaps {
    fn default() -> Self {
        Self::even(5.0, 20.0)
    }
}

/// Hyprland's `dwindle.force_split`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ForceSplit {
    #[default]
    FollowMouse = 0,
    Left = 1,
    Right = 2,
}

impl ForceSplit {
    pub fn from_number(n: i64) -> Self {
        match n {
            1 => Self::Left,
            2 => Self::Right,
            _ => Self::FollowMouse,
        }
    }
}

/// Hyprland's `dwindle.split_bias`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitBias {
    #[default]
    Directional = 0,
    Current = 1,
}

impl SplitBias {
    pub fn from_number(n: i64) -> Self {
        match n {
            1 => Self::Current,
            _ => Self::Directional,
        }
    }
}

/// Hyprland's `dwindle.*` that shape the splits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DwindleConfig {
    pub preserve_split: bool,
    pub smart_split: bool,
    pub precise_mouse_move: bool,
    pub split_width_multiplier: f64,
    pub force_split: ForceSplit,
    /// In Hyprland's `0.1..=1.9` scale.
    pub default_split_ratio: f64,
    pub split_bias: SplitBias,
    pub use_active_for_splits: bool,
    pub permanent_direction_override: bool,
}

impl Default for DwindleConfig {
    fn default() -> Self {
        Self {
            preserve_split: false,
            smart_split: false,
            precise_mouse_move: false,
            split_width_multiplier: 1.0,
            force_split: ForceSplit::FollowMouse,
            default_split_ratio: 1.0,
            split_bias: SplitBias::Directional,
            use_active_for_splits: true,
            permanent_direction_override: false,
        }
    }
}

impl DwindleConfig {
    /// Whether a split keeps its orientation when laid out again: otherwise each
    /// follows the shape of its box (Hyprland's `recalcSizePosRecursive`).
    pub fn preserves_split(&self) -> bool {
        self.preserve_split || self.smart_split || self.precise_mouse_move
    }
}

/// Finite `f64` stored in canonical IEEE 754 bits (`-0.0` normalized to `+0.0`)
/// so `LayoutCommand` and `Command` remain `Copy + Eq`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FiniteF64(u64);

impl FiniteF64 {
    pub fn new(value: f64) -> Option<Self> {
        if !value.is_finite() {
            return None;
        }
        let normalized = if value == 0.0 { 0.0 } else { value };
        Some(Self(normalized.to_bits()))
    }

    pub fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

/// The argument of dwindle's `splitratio`.
pub type SplitRatioArg = FiniteF64;

/// How a workspace lays out its tiles: Hyprland's `general.layout` and the `layout`
/// of a workspace rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayoutKind {
    #[default]
    Dwindle,
    Scrolling,
}

impl LayoutKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "dwindle" => Some(Self::Dwindle),
            "scrolling" => Some(Self::Scrolling),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dwindle => "dwindle",
            Self::Scrolling => "scrolling",
        }
    }
}

/// Hyprland's `layoutmsg`, for the layout it is meant for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutCommand {
    Dwindle(DwindleCommand),
    Scrolling(ScrollingCommand),
}

/// Hyprland's dwindle `layoutmsg`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DwindleCommand {
    ToggleSplit,
    SwapSplit,
    /// Clockwise quarter-turns in `0..4`, from `(angle / 90).rem_euclid(4)`.
    RotateSplit(u8),
    /// `None` resets an existing preselect.
    Preselect(Option<Direction>),
    /// Value is in Hyprland's `0.1..=1.9` splitRatio scale.
    SplitRatio {
        value: SplitRatioArg,
        exact: bool,
    },
    MoveToRoot {
        unstable: bool,
    },
}

pub use crate::scrolling::{FitMode, MoveColTarget, ScrollFocusArg};

/// `colresize` and `rowresize`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColResizeArg {
    /// `0.5`: that share of the work area.
    ExactRatio(FiniteF64),
    /// `+0.1` / `-0.1`.
    DeltaRatio(FiniteF64),
    /// `800px`.
    ExactPx(FiniteF64),
    /// `+50px` / `-50px`.
    DeltaPx(FiniteF64),
    /// `+conf`: the next of `scrolling.explicit_column_widths`.
    NextConf,
    /// `-conf`.
    PrevConf,
}

impl ColResizeArg {
    pub fn get(self) -> crate::scrolling::ColResize {
        use crate::scrolling::ColResize;
        match self {
            Self::ExactRatio(v) => ColResize::ExactRatio(v.get()),
            Self::DeltaRatio(v) => ColResize::DeltaRatio(v.get()),
            Self::ExactPx(v) => ColResize::ExactPx(v.get()),
            Self::DeltaPx(v) => ColResize::DeltaPx(v.get()),
            Self::NextConf => ColResize::NextConf,
            Self::PrevConf => ColResize::PrevConf,
        }
    }

    /// `+conf`, `-conf`, `<N>px`, `±<N>px`, `±<delta>` or `<ratio>`.
    pub fn parse(arg: &str) -> Option<Self> {
        match arg {
            "+conf" => return Some(Self::NextConf),
            "-conf" => return Some(Self::PrevConf),
            _ => {}
        }
        let signed = arg.starts_with(['+', '-']);
        if let Some(px) = arg.strip_suffix("px") {
            let v = FiniteF64::new(number(px)?)?;
            return Some(if signed {
                Self::DeltaPx(v)
            } else {
                Self::ExactPx(v)
            });
        }
        let v = FiniteF64::new(number(arg)?)?;
        Some(if signed {
            Self::DeltaRatio(v)
        } else {
            Self::ExactRatio(v)
        })
    }
}

/// `move` of the scrolling layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollMoveArg {
    NextCol,
    PrevCol,
    /// `±N`, in points, by Hyprland's sign: `+N` moves the tape right.
    DeltaPx(FiniteF64),
    /// `±Nw`, as a share of the work area's width.
    DeltaRatio(FiniteF64),
}

impl ScrollMoveArg {
    pub fn get(self) -> crate::scrolling::ScrollMove {
        use crate::scrolling::ScrollMove;
        match self {
            Self::NextCol => ScrollMove::NextCol,
            Self::PrevCol => ScrollMove::PrevCol,
            Self::DeltaPx(v) => ScrollMove::DeltaPx(v.get()),
            Self::DeltaRatio(v) => ScrollMove::DeltaRatio(v.get()),
        }
    }
}

/// Hyprland's (and Niri's) scrolling `layoutmsg`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollingCommand {
    Focus(ScrollFocusArg),
    Move(ScrollMoveArg),
    ColResize {
        arg: ColResizeArg,
        all: bool,
    },
    ToggleMax,
    Fit(FitMode),
    /// Right when true.
    SwapCol(bool),
    MoveCol(MoveColTarget),
    MoveColToWorkspace {
        to: WorkspaceRef,
        follow: bool,
    },
    MoveColToMonitor {
        to: MonitorRef,
        follow: bool,
    },
    Promote,
    Expel {
        right: bool,
    },
    Consume {
        right: bool,
    },
    ConsumeOrExpel {
        right: bool,
    },
    Center,
    CenterVisible,
    FitIntoView,
    InhibitScroll(Toggle),
    ResetHeight,
    RowResize(ColResizeArg),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsupportedLayoutMsg {
    /// Window selector in `movetoroot` (anything other than empty or `active*`).
    WindowSelector,
    /// Known Hyprland layoutmsg for another layout (master / monocle).
    OtherLayout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutMsgError {
    /// Invalid message or argument.
    Invalid(String),
    /// Valid Hyprland syntax not supported by MeguriWM; callers format their own wording.
    Unsupported(UnsupportedLayoutMsg),
}

/// Layout messages of Hyprland's master and monocle layouts.
const OTHER_LAYOUTS: &[&str] = &[
    "swapwithmaster",
    "focusmaster",
    "cyclenext",
    "cycleprev",
    "swapnext",
    "swapprev",
    "addmaster",
    "removemaster",
    "orientationleft",
    "orientationright",
    "orientationtop",
    "orientationbottom",
    "orientationcenter",
    "orientationnext",
    "orientationprev",
    "orientationcycle",
    "mfact",
    "rollnext",
    "rollprev",
];

/// A number as Rust reads one, a leading `+` allowed.
fn number(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// `l` / `left`, `r` / `right`: right when true.
fn side(arg: &str) -> Option<bool> {
    match arg.chars().next()? {
        'l' => Some(false),
        'r' => Some(true),
        _ => None,
    }
}

impl LayoutCommand {
    /// Hyprland's `CDwindleAlgorithm::layoutMessage` and `CScrollingAlgorithm`'s, with
    /// runs of spaces taken as one and numbers parsed strictly.
    pub fn parse(msg: &str) -> Result<Self, LayoutMsgError> {
        let args: Vec<&str> = msg.split(' ').filter(|s| !s.is_empty()).collect();
        let invalid = |s: &str| Err(LayoutMsgError::Invalid(s.to_owned()));
        let dwindle = |c| Ok(Self::Dwindle(c));
        match args.first().copied() {
            Some("togglesplit") => dwindle(DwindleCommand::ToggleSplit),
            Some("swapsplit") => dwindle(DwindleCommand::SwapSplit),
            Some("rotatesplit") => {
                let angle = match args.get(1) {
                    None => 90,
                    Some(a) => match a.parse::<i32>() {
                        Ok(a) => a,
                        Err(_) => return invalid("Invalid angle argument"),
                    },
                };
                dwindle(DwindleCommand::RotateSplit((angle / 90).rem_euclid(4) as u8))
            }
            Some("preselect") => {
                let Some(dir) = args.get(1) else {
                    return invalid("No direction for preselect");
                };
                dwindle(DwindleCommand::Preselect(match dir.chars().next() {
                    Some('u' | 't') => Some(Direction::Up),
                    Some('d' | 'b') => Some(Direction::Down),
                    Some('r') => Some(Direction::Right),
                    Some('l') => Some(Direction::Left),
                    _ => None,
                }))
            }
            Some("splitratio") => {
                let Some(arg) = args.get(1) else {
                    return invalid("splitratio requires an arg");
                };
                let Some(value) = arg.parse::<f64>().ok().and_then(SplitRatioArg::new) else {
                    return Err(LayoutMsgError::Invalid(format!(
                        "failed to parse \"{arg}\" as a delta"
                    )));
                };
                let exact = args.get(2).is_some_and(|s| s.starts_with("exact"));
                dwindle(DwindleCommand::SplitRatio { value, exact })
            }
            Some("movetoroot") => match args.get(1) {
                None => dwindle(DwindleCommand::MoveToRoot { unstable: false }),
                Some(s) if s.starts_with("active") => dwindle(DwindleCommand::MoveToRoot {
                    unstable: args.get(2) == Some(&"unstable"),
                }),
                Some(_) => Err(LayoutMsgError::Unsupported(
                    UnsupportedLayoutMsg::WindowSelector,
                )),
            },
            Some(other) if OTHER_LAYOUTS.contains(&other) => Err(LayoutMsgError::Unsupported(
                UnsupportedLayoutMsg::OtherLayout,
            )),
            Some(word) => match ScrollingCommand::parse(word, &args[1..]) {
                Some(result) => result.map(Self::Scrolling),
                None => Err(LayoutMsgError::Invalid(format!("Unknown layoutmsg: {msg}"))),
            },
            None => Err(LayoutMsgError::Invalid(format!("Unknown layoutmsg: {msg}"))),
        }
    }
}

impl ScrollingCommand {
    /// None for a word that is not a scrolling message.
    fn parse(word: &str, args: &[&str]) -> Option<Result<Self, LayoutMsgError>> {
        let invalid = |s: String| Some(Err(LayoutMsgError::Invalid(s)));
        let ok = |c| Some(Ok(c));
        let arg = args.first().copied();
        match word {
            "focus" => {
                let Some(a) = arg else {
                    return invalid("focus requires a direction".into());
                };
                // Whole words first: `last` is not `l`.
                let to = match a {
                    "first" | "begin" | "beginning" => ScrollFocusArg::First,
                    "last" | "end" => ScrollFocusArg::Last,
                    "col" => match args.get(1).and_then(|n| n.parse::<u16>().ok()) {
                        Some(n) if n >= 1 => ScrollFocusArg::Col(n),
                        _ => return invalid(format!("Invalid column for focus: {args:?}")),
                    },
                    _ => match a.chars().next() {
                        Some('l') => ScrollFocusArg::Dir(Direction::Left),
                        Some('r') => ScrollFocusArg::Dir(Direction::Right),
                        Some('u' | 't') => ScrollFocusArg::Dir(Direction::Up),
                        Some('d' | 'b') => ScrollFocusArg::Dir(Direction::Down),
                        _ => return invalid(format!("Invalid direction for focus: {a}")),
                    },
                };
                ok(Self::Focus(to))
            }
            "move" => {
                let Some(a) = arg else {
                    return invalid("move requires an arg".into());
                };
                let to = match a {
                    "+col" => ScrollMoveArg::NextCol,
                    "-col" => ScrollMoveArg::PrevCol,
                    _ => match a.strip_suffix('w') {
                        Some(r) => match number(r).and_then(FiniteF64::new) {
                            Some(v) => ScrollMoveArg::DeltaRatio(v),
                            None => return invalid(format!("Invalid move argument: {a}")),
                        },
                        None => match number(a).and_then(FiniteF64::new) {
                            Some(v) => ScrollMoveArg::DeltaPx(v),
                            None => return invalid(format!("Invalid move argument: {a}")),
                        },
                    },
                };
                ok(Self::Move(to))
            }
            "colresize" => {
                let (all, value) = match arg {
                    Some("all") => (true, args.get(1).copied()),
                    a => (false, a),
                };
                let Some(value) = value else {
                    return invalid("colresize requires an arg".into());
                };
                match ColResizeArg::parse(value) {
                    Some(arg) => ok(Self::ColResize { arg, all }),
                    None => invalid(format!("Invalid colresize argument: {value}")),
                }
            }
            "rowresize" => {
                let Some(value) = arg else {
                    return invalid("rowresize requires an arg".into());
                };
                match ColResizeArg::parse(value) {
                    Some(arg) => ok(Self::RowResize(arg)),
                    None => invalid(format!("Invalid rowresize argument: {value}")),
                }
            }
            "togglemax" => ok(Self::ToggleMax),
            "fit" => {
                let mode = match arg {
                    Some("active") => FitMode::Active,
                    Some("all") => FitMode::All,
                    Some("toend") => FitMode::ToEnd,
                    Some("tobeg") => FitMode::ToBeg,
                    Some("visible") => FitMode::Visible,
                    Some("expand") => FitMode::Expand,
                    other => return invalid(format!("Invalid fit mode: {other:?}")),
                };
                ok(Self::Fit(mode))
            }
            "swapcol" => match arg.and_then(side) {
                Some(right) => ok(Self::SwapCol(right)),
                None => invalid("swapcol requires l or r".into()),
            },
            "movecol" => {
                let to = match arg {
                    Some("first") | Some("begin") => MoveColTarget::First,
                    Some("last") | Some("end") => MoveColTarget::Last,
                    Some(a) if a.bytes().all(|b| b.is_ascii_digit()) => match a.parse::<u16>() {
                        Ok(n) if n >= 1 => MoveColTarget::Index(n),
                        _ => return invalid(format!("Invalid column for movecol: {a}")),
                    },
                    Some(a) => match side(a) {
                        Some(true) => MoveColTarget::Right,
                        Some(false) => MoveColTarget::Left,
                        None => return invalid(format!("Invalid movecol argument: {a}")),
                    },
                    None => return invalid("movecol requires an arg".into()),
                };
                ok(Self::MoveCol(to))
            }
            "movecoltoworkspace" => {
                let Some(a) = arg else {
                    return invalid("movecoltoworkspace requires a workspace".into());
                };
                let follow = args.get(1) != Some(&"silent");
                match WorkspaceRef::parse(a) {
                    WorkspaceParse::Ok(to) => ok(Self::MoveColToWorkspace { to, follow }),
                    WorkspaceParse::Unsupported => invalid(format!("Unsupported workspace {a}")),
                    WorkspaceParse::Invalid(e) => invalid(e),
                }
            }
            "movecoltomonitor" => {
                let Some(a) = arg else {
                    return invalid("movecoltomonitor requires a monitor".into());
                };
                let follow = args.get(1) != Some(&"silent");
                match MonitorRef::parse(a) {
                    Some(to) => ok(Self::MoveColToMonitor { to, follow }),
                    None => invalid(format!("Invalid monitor {a}")),
                }
            }
            "promote" => ok(Self::Promote),
            "expel" | "consume" => {
                let right = match arg {
                    None => true,
                    Some(a) => match side(a) {
                        Some(r) => r,
                        None => return invalid(format!("Invalid {word} argument: {a}")),
                    },
                };
                ok(if word == "expel" {
                    Self::Expel { right }
                } else {
                    Self::Consume { right }
                })
            }
            "consume_or_expel" => {
                let right = match arg {
                    Some("prev") => false,
                    Some("next") => true,
                    Some(a) => match side(a) {
                        Some(r) => r,
                        None => return invalid(format!("Invalid consume_or_expel argument: {a}")),
                    },
                    None => return invalid("consume_or_expel requires a direction".into()),
                };
                ok(Self::ConsumeOrExpel { right })
            }
            "center" => ok(Self::Center),
            "centervisible" => ok(Self::CenterVisible),
            "fit_into_view" => ok(Self::FitIntoView),
            "resetheight" => ok(Self::ResetHeight),
            "inhibit_scroll" => {
                let toggle = match arg {
                    None | Some("toggle") => Toggle::Toggle,
                    Some("0" | "false" | "off") => Toggle::Off,
                    Some("1" | "true" | "on") => Toggle::On,
                    Some(a) => return invalid(format!("Invalid inhibit_scroll argument: {a}")),
                };
                ok(Self::InhibitScroll(toggle))
            }
            _ => None,
        }
    }
}

/// How a window goes into a tree: what Hyprland's `addTarget` looks at.
#[derive(Clone, Copy, Debug, Default)]
pub struct InsertOptions {
    /// The active window.
    pub near: Option<WindowId>,
    pub pointer: Option<Point>,
    /// A preselect, or the direction of a move onto a sibling.
    pub override_dir: Option<Direction>,
    pub is_drag: bool,
    /// The window is moved in a direction: `pointer` is where it is headed.
    pub has_focal: bool,
}

/// The bounds of a split's ratio: Hyprland's `splitRatio` of 0.1 to 1.9, which
/// counts in halves.
const MIN_RATIO: f64 = 0.05;
const MAX_RATIO: f64 = 0.95;

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Leaf(WindowId),
    Split {
        ratio: f64,
        /// `Some(true)` = stacked top/bottom (Hyprland `splitTop`),
        /// `Some(false)` = side-by-side left/right,
        /// `None` = loaded from session v2 and resolved on first `sync_splits`.
        split_top: Option<bool>,
        children: Box<[Node; 2]>,
    },
}

impl Node {
    fn contains(&self, id: WindowId) -> bool {
        match self {
            Node::Leaf(w) => *w == id,
            Node::Split { children, .. } => children.iter().any(|c| c.contains(id)),
        }
    }

    fn last_leaf(&self) -> WindowId {
        match self {
            Node::Leaf(w) => *w,
            Node::Split { children, .. } => children[1].last_leaf(),
        }
    }

    fn split(
        &mut self,
        near: WindowId,
        id: WindowId,
        first: bool,
        split_top: Option<bool>,
        ratio: f64,
    ) -> bool {
        match self {
            Node::Leaf(w) if *w == near => {
                let (old, new) = (Node::Leaf(*w), Node::Leaf(id));
                *self = Node::Split {
                    ratio,
                    split_top,
                    children: Box::new(if first { [new, old] } else { [old, new] }),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { children, .. } => children
                .iter_mut()
                .any(|c| c.split(near, id, first, split_top, ratio)),
        }
    }

    fn remove(&mut self, id: WindowId) -> bool {
        let Node::Split { children, .. } = self else {
            return false;
        };
        for i in 0..2 {
            if children[i] == Node::Leaf(id) {
                let sibling = std::mem::replace(&mut children[1 - i], Node::Leaf(id));
                *self = sibling;
                return true;
            }
        }
        children.iter_mut().any(|c| c.remove(id))
    }

    fn for_each_leaf(&mut self, f: &mut impl FnMut(&mut WindowId)) {
        match self {
            Node::Leaf(w) => f(w),
            Node::Split { children, .. } => children.iter_mut().for_each(|c| c.for_each_leaf(f)),
        }
    }

    fn leaves(&self, out: &mut Vec<WindowId>) {
        match self {
            Node::Leaf(w) => out.push(*w),
            Node::Split { children, .. } => children.iter().for_each(|c| c.leaves(out)),
        }
    }

    /// The children to take from here down to the leaf `id`.
    fn locate(&self, id: WindowId, out: &mut Vec<usize>) -> bool {
        match self {
            Node::Leaf(w) => *w == id,
            Node::Split { children, .. } => {
                for (i, c) in children.iter().enumerate() {
                    out.push(i);
                    if c.locate(id, out) {
                        return true;
                    }
                    out.pop();
                }
                false
            }
        }
    }

    fn at_mut(&mut self, indices: &[usize]) -> &mut Node {
        match (indices.split_first(), self) {
            (Some((&i, rest)), Node::Split { children, .. }) => children[i].at_mut(rest),
            (_, node) => node,
        }
    }

    /// Replaces the leaf `id` with `with`.
    fn replace_leaf(&mut self, id: WindowId, with: &mut Option<Node>) -> bool {
        match self {
            Node::Leaf(w) if *w == id => {
                if let Some(node) = with.take() {
                    *self = node;
                }
                true
            }
            Node::Leaf(_) => false,
            Node::Split { children, .. } => children.iter_mut().any(|c| c.replace_leaf(id, with)),
        }
    }

    fn sync(&mut self, r: Rect, cfg: &DwindleConfig) {
        let Node::Split {
            ratio,
            split_top,
            children,
        } = self
        else {
            return;
        };
        let top = match *split_top {
            Some(top) if cfg.preserves_split() => top,
            _ => {
                let top = recalc_split_top(r, cfg.split_width_multiplier);
                *split_top = Some(top);
                top
            }
        };
        let (a, b) = halves(r, *ratio, top);
        children[0].sync(a, cfg);
        children[1].sync(b, cfg);
    }

    fn boxes(&self, r: Rect, cfg: &DwindleConfig, out: &mut Vec<(WindowId, Rect)>) {
        match self {
            Node::Leaf(w) => out.push((*w, r)),
            Node::Split {
                ratio,
                split_top,
                children,
            } => {
                let top = effective_split_top(r, *split_top, cfg);
                let (a, b) = halves(r, *ratio, top);
                children[0].boxes(a, cfg, out);
                children[1].boxes(b, cfg, out);
            }
        }
    }

    /// `done` holds the orientations already handled below. Returns whether `id` is
    /// in this node.
    fn resize(
        &mut self,
        r: Rect,
        cfg: &DwindleConfig,
        id: WindowId,
        (dx, dy): (f64, f64),
        done: &mut Resized,
    ) -> bool {
        let Node::Split {
            ratio,
            split_top,
            children,
        } = self
        else {
            return *self == Node::Leaf(id);
        };
        let top = effective_split_top(r, *split_top, cfg);
        let (a, b) = halves(r, *ratio, top);
        if !children[0].resize(a, cfg, id, (dx, dy), done)
            && !children[1].resize(b, cfg, id, (dx, dy), done)
        {
            return false;
        }
        let (handled, length, delta) = if top {
            (&mut done.down, r.size.height, dy)
        } else {
            (&mut done.across, r.size.width, dx)
        };
        if *handled {
            return true;
        }
        *handled = true;
        if length > 0.0 {
            // Whichever part the window is in, the divider moves right (down) with a
            // positive delta: the first part grows with the ratio.
            let new = (*ratio + delta / length).clamp(MIN_RATIO, MAX_RATIO);
            if new != *ratio {
                *ratio = new;
                done.changed = true;
            }
        }
        true
    }

    /// Returns whether `id` is in this node; if not, `path` is as it was.
    fn path(&self, r: Rect, cfg: &DwindleConfig, id: WindowId, path: &mut Vec<Step>) -> bool {
        let Node::Split {
            ratio,
            split_top,
            children,
        } = self
        else {
            return *self == Node::Leaf(id);
        };
        let top = effective_split_top(r, *split_top, cfg);
        let (a, b) = halves(r, *ratio, top);
        for (i, part) in [a, b].into_iter().enumerate() {
            path.push(Step {
                rect: r,
                ratio: *ratio,
                split_top: top,
                second: i == 1,
            });
            if children[i].path(part, cfg, id, path) {
                return true;
            }
            path.pop();
        }
        false
    }

    fn ratio_at(&mut self, path: &[Step]) -> Option<&mut f64> {
        let Node::Split {
            ratio, children, ..
        } = self
        else {
            return None;
        };
        match path.split_first() {
            None => Some(ratio),
            Some((step, rest)) => children[usize::from(step.second)].ratio_at(rest),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Step {
    rect: Rect,
    ratio: f64,
    /// As laid out.
    split_top: bool,
    second: bool,
}

impl Step {
    fn across(&self) -> bool {
        !self.split_top
    }

    fn span(&self) -> (f64, f64) {
        if self.across() {
            (self.rect.origin.x, self.rect.size.width)
        } else {
            (self.rect.origin.y, self.rect.size.height)
        }
    }

    fn makes(&self, side: Direction) -> bool {
        match side {
            Direction::Left => self.across() && self.second,
            Direction::Right => self.across() && !self.second,
            Direction::Up => !self.across() && self.second,
            Direction::Down => !self.across() && !self.second,
        }
    }

    fn edge(&self, inner: Sides) -> f64 {
        let (start, length) = self.span();
        (start + length * self.ratio).round() + self.gap(inner)
    }

    fn gap(&self, inner: Sides) -> f64 {
        match (self.across(), self.second) {
            (true, true) => inner.left,
            (true, false) => -inner.right,
            (false, true) => inner.top,
            (false, false) => -inner.bottom,
        }
    }
}

#[derive(Default)]
struct Resized {
    /// Also set when the split was passed over for being at its bound.
    across: bool,
    down: bool,
    changed: bool,
}

/// As a split is laid out again: stacked only when taller than wide (Hyprland's
/// `recalcSizePosRecursive`).
fn recalc_split_top(r: Rect, mult: f64) -> bool {
    r.size.height * mult > r.size.width
}

/// As a window goes in: stacked unless wider than tall (Hyprland's `addTarget`), so
/// a square box is stacked.
fn insert_split_top(r: Rect, mult: f64) -> bool {
    r.size.width <= r.size.height * mult
}

fn effective_split_top(r: Rect, stored: Option<bool>, cfg: &DwindleConfig) -> bool {
    match stored {
        Some(top) if cfg.preserves_split() => top,
        _ => recalc_split_top(r, cfg.split_width_multiplier),
    }
}

fn halves(r: Rect, ratio: f64, split_top: bool) -> (Rect, Rect) {
    if split_top {
        let first = r.size.height * ratio;
        (
            Rect::new(r.origin.x, r.origin.y, r.size.width, first),
            Rect::new(
                r.origin.x,
                r.origin.y + first,
                r.size.width,
                r.size.height - first,
            ),
        )
    } else {
        let first = r.size.width * ratio;
        (
            Rect::new(r.origin.x, r.origin.y, first, r.size.height),
            Rect::new(
                r.origin.x + first,
                r.origin.y,
                r.size.width - first,
                r.size.height,
            ),
        )
    }
}

/// The box with its sides rounded, less the inner gap on every side that is not on
/// the border of `work`. Sides within 2 points of the border count as on it
/// (Hyprland's `STICKS`).
fn share(b: Rect, work: Rect, inner: Sides) -> Rect {
    let gap = |side: f64, border: f64, gap: f64| {
        if (side - border).abs() < 2.0 {
            0.0
        } else {
            gap
        }
    };
    let x0 = b.origin.x.round() + gap(b.origin.x, work.origin.x, inner.left);
    let y0 = b.origin.y.round() + gap(b.origin.y, work.origin.y, inner.top);
    let x1 = b.max_x().round() - gap(b.max_x(), work.max_x(), inner.right);
    let y1 = b.max_y().round() - gap(b.max_y(), work.max_y(), inner.bottom);
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

fn distance_to(p: Point, r: Rect) -> f64 {
    let dx = (r.origin.x - p.x).max(p.x - r.max_x()).max(0.0);
    let dy = (r.origin.y - p.y).max(p.y - r.max_y()).max(0.0);
    dx * dx + dy * dy
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Window(WindowId),
    Split {
        /// Share of the first part, as [`Dwindle`] keeps it.
        ratio: f64,
        /// `None` only when deserialized from a legacy v2 session file.
        split_top: Option<bool>,
        parts: Box<[Shape; 2]>,
    },
}

impl Shape {
    pub fn windows(&self) -> Vec<WindowId> {
        let mut out = Vec::new();
        self.leaves(&mut out);
        out
    }

    fn leaves(&self, out: &mut Vec<WindowId>) {
        match self {
            Shape::Window(w) => out.push(*w),
            Shape::Split { parts, .. } => parts.iter().for_each(|p| p.leaves(out)),
        }
    }

    pub fn contains(&self, id: WindowId) -> bool {
        match self {
            Shape::Window(w) => *w == id,
            Shape::Split { parts, .. } => parts.iter().any(|p| p.contains(id)),
        }
    }

    /// `new` in the place of `old`. Returns whether `old` was there.
    pub fn replace(&mut self, old: WindowId, new: WindowId) -> bool {
        match self {
            Shape::Window(w) if *w == old => {
                *w = new;
                true
            }
            Shape::Window(_) => false,
            Shape::Split { parts, .. } => parts.iter_mut().any(|p| p.replace(old, new)),
        }
    }

    fn pruned(&self, keep: &impl Fn(WindowId) -> bool) -> Option<Node> {
        match self {
            Shape::Window(w) => keep(*w).then_some(Node::Leaf(*w)),
            Shape::Split {
                ratio,
                split_top,
                parts,
            } => match (parts[0].pruned(keep), parts[1].pruned(keep)) {
                (Some(a), Some(b)) => Some(Node::Split {
                    ratio: bounded(*ratio),
                    split_top: *split_top,
                    children: Box::new([a, b]),
                }),
                (one, other) => one.or(other),
            },
        }
    }
}

/// The middle if it is not a number.
fn bounded(ratio: f64) -> f64 {
    if ratio.is_finite() {
        ratio.clamp(MIN_RATIO, MAX_RATIO)
    } else {
        0.5
    }
}

impl Node {
    fn shape(&self) -> Shape {
        match self {
            Node::Leaf(w) => Shape::Window(*w),
            Node::Split {
                ratio,
                split_top,
                children,
            } => Shape::Split {
                ratio: *ratio,
                split_top: *split_top,
                parts: Box::new([children[0].shape(), children[1].shape()]),
            },
        }
    }
}

type SplitMut<'a> = (&'a mut f64, &'a mut Option<bool>, &'a mut Box<[Node; 2]>);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dwindle {
    root: Option<Node>,
}

impl Dwindle {
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.root.as_ref().is_some_and(|r| r.contains(id))
    }

    pub fn shape(&self) -> Option<Shape> {
        self.root.as_ref().map(Node::shape)
    }

    /// Ratios outside the bounds of a split are brought inside.
    pub fn from_shape(shape: &Shape, keep: impl Fn(WindowId) -> bool) -> Self {
        Self {
            root: shape.pruned(&keep),
        }
    }

    pub fn windows(&self) -> Vec<WindowId> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.leaves(&mut out);
        }
        out
    }

    /// Writes down the orientation each split is laid out with, as Hyprland's
    /// `calculateWorkspace`: every split follows its box unless the configuration
    /// preserves splits, when only those not known yet do. Nothing on an empty area,
    /// so that a display gone does not undo them.
    pub fn sync_splits(&mut self, area: Rect, gaps: Gaps, cfg: &DwindleConfig) {
        let work = inset(area, gaps);
        if work.size.width <= 0.0 || work.size.height <= 0.0 {
            return;
        }
        if let Some(root) = &mut self.root {
            root.sync(work, cfg);
        }
    }

    /// Hyprland's `addTarget`. Returns whether a split was made: not for the first
    /// window, nor for one already in.
    pub fn insert(
        &mut self,
        id: WindowId,
        opts: InsertOptions,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
    ) -> bool {
        if self.contains(id) {
            return false;
        }
        let Some(root) = &self.root else {
            self.root = Some(Node::Leaf(id));
            return false;
        };
        let work = inset(area, gaps);
        let mut boxes = Vec::new();
        root.boxes(work, cfg, &mut boxes);
        let active = || opts.near.filter(|&n| root.contains(n));
        let pointed = || {
            let p = opts.pointer?;
            boxes
                .iter()
                .min_by(|a, b| distance_to(p, a.1).total_cmp(&distance_to(p, b.1)))
                .map(|&(w, _)| w)
        };
        let near = if (opts.has_focal || opts.is_drag) || !cfg.use_active_for_splits {
            pointed().or_else(active)
        } else {
            active().or_else(pointed)
        }
        .unwrap_or_else(|| root.last_leaf());
        let b = boxes
            .iter()
            .find(|(w, _)| *w == near)
            .map_or(work, |&(_, b)| b);
        let c = b.center();
        let mult = cfg.split_width_multiplier;
        let (split_top, first) = match (opts.override_dir, opts.pointer) {
            (Some(dir), _) => match dir {
                Direction::Up => (true, true),
                Direction::Down => (true, false),
                Direction::Left => (false, true),
                Direction::Right => (false, false),
            },
            (None, Some(p)) if cfg.smart_split || (opts.is_drag && cfg.precise_mouse_move) => {
                let (dx, dy) = (p.x - c.x, p.y - c.y);
                // Hyprland's `|dy / dx| < h / w`, without dividing by zero.
                if dy.abs() * b.size.width < dx.abs() * b.size.height {
                    (false, dx <= 0.0)
                } else {
                    (true, dy <= 0.0)
                }
            }
            _ if cfg.force_split == ForceSplit::FollowMouse || opts.has_focal || opts.is_drag => {
                let top = insert_split_top(b, mult);
                let first = opts
                    .pointer
                    .is_some_and(|p| if top { p.y < c.y } else { p.x < c.x });
                (top, first)
            }
            _ => (
                insert_split_top(b, mult),
                cfg.force_split == ForceSplit::Left,
            ),
        };
        let mut ratio = (cfg.default_split_ratio * 0.5).clamp(MIN_RATIO, MAX_RATIO);
        if cfg.split_bias == SplitBias::Current && first {
            ratio = (1.0 - ratio).clamp(MIN_RATIO, MAX_RATIO);
        }
        if let Some(root) = &mut self.root {
            root.split(near, id, first, Some(split_top), ratio);
        }
        self.sync_splits(area, gaps, cfg);
        true
    }

    pub fn remove(&mut self, id: WindowId) -> bool {
        match &mut self.root {
            Some(Node::Leaf(w)) if *w == id => {
                self.root = None;
                true
            }
            Some(root) => root.remove(id),
            None => false,
        }
    }

    pub fn swap(&mut self, a: WindowId, b: WindowId) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        if let Some(root) = &mut self.root {
            root.for_each_leaf(&mut |w| {
                if *w == a {
                    *w = b;
                } else if *w == b {
                    *w = a;
                }
            });
        }
        true
    }

    /// `new` takes the leaf of `old`, every split kept. False when `old` is not in
    /// the tree or `new` is.
    pub fn replace(&mut self, old: WindowId, new: WindowId) -> bool {
        if old == new || !self.contains(old) || self.contains(new) {
            return false;
        }
        if let Some(root) = &mut self.root {
            root.for_each_leaf(&mut |w| {
                if *w == old {
                    *w = new;
                }
            });
        }
        true
    }

    pub fn layout(
        &self,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
        out: &mut Vec<(WindowId, Rect)>,
    ) {
        if let Some(root) = &self.root {
            let work = inset(area, gaps);
            let start = out.len();
            root.boxes(work, cfg, out);
            for (_, r) in &mut out[start..] {
                *r = share(*r, work, gaps.inner);
            }
        }
    }

    /// The split right above the leaf `id`, as laid out, and the way down to it.
    fn parent(
        &self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
    ) -> Option<(Step, Vec<usize>)> {
        let root = self.root.as_ref()?;
        let mut path = Vec::new();
        if !root.path(inset(area, gaps), cfg, id, &mut path) {
            return None;
        }
        let step = *path.last()?;
        let indices = path[..path.len() - 1]
            .iter()
            .map(|s| usize::from(s.second))
            .collect();
        Some((step, indices))
    }

    fn split_at(&mut self, indices: &[usize]) -> Option<SplitMut<'_>> {
        match self.root.as_mut()?.at_mut(indices) {
            Node::Split {
                ratio,
                split_top,
                children,
            } => Some((ratio, split_top, children)),
            Node::Leaf(_) => None,
        }
    }

    fn laid_split_top(
        &self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
    ) -> Option<bool> {
        self.parent(id, area, gaps, cfg).map(|(s, _)| s.split_top)
    }

    /// `togglesplit`: turns the split above `id`. Without preserved splits it turns
    /// back as laid out, so nothing changes.
    pub fn toggle_split(
        &mut self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
    ) -> bool {
        let Some((step, indices)) = self.parent(id, area, gaps, cfg) else {
            return false;
        };
        let before = step.split_top;
        let Some((_, split_top, _)) = self.split_at(&indices) else {
            return false;
        };
        *split_top = Some(!before);
        self.sync_splits(area, gaps, cfg);
        self.laid_split_top(id, area, gaps, cfg) != Some(before)
    }

    /// `swapsplit`: the two parts of the split above `id` change places.
    pub fn swap_split(&mut self, id: WindowId) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        let mut indices = Vec::new();
        if !root.locate(id, &mut indices) || indices.pop().is_none() {
            return false;
        }
        let Some((_, _, children)) = self.split_at(&indices) else {
            return false;
        };
        children.swap(0, 1);
        true
    }

    /// `rotatesplit`: the split above `id` turns clockwise by quarter turns.
    pub fn rotate_split(
        &mut self,
        id: WindowId,
        quarter_turns: u8,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
    ) -> bool {
        let turns = quarter_turns % 4;
        if turns == 0 {
            return false;
        }
        let Some((step, indices)) = self.parent(id, area, gaps, cfg) else {
            return false;
        };
        let was_top = step.split_top;
        let Some((_, split_top, children)) = self.split_at(&indices) else {
            return false;
        };
        let mut swapped = false;
        match turns {
            1 => {
                if was_top {
                    children.swap(0, 1);
                    swapped = true;
                }
                *split_top = Some(!was_top);
            }
            2 => {
                children.swap(0, 1);
                swapped = true;
            }
            _ => {
                if !was_top {
                    children.swap(0, 1);
                    swapped = true;
                }
                *split_top = Some(!was_top);
            }
        }
        self.sync_splits(area, gaps, cfg);
        swapped || self.laid_split_top(id, area, gaps, cfg) != Some(was_top)
    }

    /// `splitratio`: `value` in Hyprland's `0.1..=1.9` scale, added to the ratio of
    /// the split above `id` or, `exact`, in its place.
    pub fn split_ratio(
        &mut self,
        id: WindowId,
        value: f64,
        exact: bool,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
    ) -> bool {
        let Some((_, indices)) = self.parent(id, area, gaps, cfg) else {
            return false;
        };
        let Some((ratio, _, _)) = self.split_at(&indices) else {
            return false;
        };
        let new = if exact {
            value * 0.5
        } else {
            *ratio + value * 0.5
        }
        .clamp(MIN_RATIO, MAX_RATIO);
        if new == *ratio || !new.is_finite() {
            return false;
        }
        *ratio = new;
        self.sync_splits(area, gaps, cfg);
        true
    }

    /// `movetoroot`: `id` takes the place of the part of the root it is not in, which
    /// takes its place. Stable, it stays on its side of the root. Nothing for a part
    /// of the root.
    pub fn move_to_root(
        &mut self,
        id: WindowId,
        unstable: bool,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
    ) -> bool {
        let Some(Node::Split { children, .. }) = &mut self.root else {
            return false;
        };
        let Some(side) = (0..2).find(|&i| children[i].contains(id)) else {
            return false;
        };
        if children[side] == Node::Leaf(id) {
            return false;
        }
        let other = std::mem::replace(&mut children[1 - side], Node::Leaf(id));
        children[side].replace_leaf(id, &mut Some(other));
        if !unstable {
            children.swap(0, 1);
        }
        self.sync_splits(area, gaps, cfg);
        true
    }

    /// Whether moving `id` in `dir` crosses the split above it onto a sibling that
    /// is a single window.
    pub fn sibling_in_direction(
        &self,
        id: WindowId,
        dir: Direction,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
    ) -> bool {
        let Some((step, indices)) = self.parent(id, area, gaps, cfg) else {
            return false;
        };
        let Some(root) = &self.root else {
            return false;
        };
        let mut node = root;
        for &i in &indices {
            let Node::Split { children, .. } = node else {
                return false;
            };
            node = &children[i];
        }
        let Node::Split { children, .. } = node else {
            return false;
        };
        let second = step.second;
        if !matches!(children[usize::from(!second)], Node::Leaf(_)) {
            return false;
        }
        if step.split_top {
            (second && dir == Direction::Up) || (!second && dir == Direction::Down)
        } else {
            (second && dir == Direction::Left) || (!second && dir == Direction::Right)
        }
    }

    /// The closest split of each orientation above `id` moves its divider by `dx` / `dy`
    /// whichever part `id` is in, so `id` shrinks when it is on the right (bottom).
    pub fn resize(
        &mut self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
        dx: f64,
        dy: f64,
    ) -> bool {
        let Some(root) = &mut self.root else {
            return false;
        };
        let mut done = Resized::default();
        root.resize(inset(area, gaps), cfg, id, (dx, dy), &mut done);
        if done.changed {
            self.sync_splits(area, gaps, cfg);
        }
        done.changed
    }

    /// An x for left and right, a y for up and down. A side on the border of the area
    /// has none.
    pub fn edge(
        &self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
        side: Direction,
    ) -> Option<f64> {
        let (path, at) = self.edge_split(id, area, gaps, cfg, side)?;
        Some(path[at].edge(gaps.inner))
    }

    pub fn set_edge(
        &mut self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
        side: Direction,
        to: f64,
    ) -> bool {
        let Some((path, at)) = self.edge_split(id, area, gaps, cfg, side) else {
            return false;
        };
        let step = path[at];
        let (start, length) = step.span();
        if length <= 0.0 {
            return false;
        }
        let divider = to - step.gap(gaps.inner);
        let new = ((divider - start) / length).clamp(MIN_RATIO, MAX_RATIO);
        let Some(ratio) = self.root.as_mut().and_then(|r| r.ratio_at(&path[..at])) else {
            return false;
        };
        if *ratio == new {
            return false;
        }
        *ratio = new;
        self.sync_splits(area, gaps, cfg);
        true
    }

    fn edge_split(
        &self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        cfg: &DwindleConfig,
        side: Direction,
    ) -> Option<(Vec<Step>, usize)> {
        let mut path = Vec::new();
        if !self
            .root
            .as_ref()?
            .path(inset(area, gaps), cfg, id, &mut path)
        {
            return None;
        }
        let at = path.iter().rposition(|s| s.makes(side))?;
        Some((path, at))
    }
}

pub fn inset(area: Rect, gaps: Gaps) -> Rect {
    let o = gaps.outer;
    Rect::new(
        area.origin.x + o.left,
        area.origin.y + o.top,
        (area.size.width - o.left - o.right).max(0.0),
        (area.size.height - o.top - o.bottom).max(0.0),
    )
}

/// The candidate next to `from` in direction `dir`: among those that share some of
/// `from`'s extent across the direction, the closest edge; otherwise the closest
/// centre on that side.
pub fn neighbor(
    from: Rect,
    dir: Direction,
    candidates: impl IntoIterator<Item = (WindowId, Rect)>,
) -> Option<WindowId> {
    // Edges closer than this count as touching (rounding of the layout).
    const SLACK: f64 = 1.0;
    let c = from.center();
    let mut adjacent: Option<(f64, f64, WindowId)> = None;
    let mut beyond: Option<(f64, WindowId)> = None;
    for (id, r) in candidates {
        let (gap, overlap, ahead) = match dir {
            Direction::Left => (
                from.origin.x - r.max_x(),
                overlap(from.origin.y, from.max_y(), r.origin.y, r.max_y()),
                r.center().x < c.x,
            ),
            Direction::Right => (
                r.origin.x - from.max_x(),
                overlap(from.origin.y, from.max_y(), r.origin.y, r.max_y()),
                r.center().x > c.x,
            ),
            Direction::Up => (
                from.origin.y - r.max_y(),
                overlap(from.origin.x, from.max_x(), r.origin.x, r.max_x()),
                r.center().y < c.y,
            ),
            Direction::Down => (
                r.origin.y - from.max_y(),
                overlap(from.origin.x, from.max_x(), r.origin.x, r.max_x()),
                r.center().y > c.y,
            ),
        };
        if gap >= -SLACK && overlap > 0.0 {
            let better = adjacent
                .is_none_or(|(g, o, _)| gap < g - SLACK || (gap <= g + SLACK && overlap > o));
            if better {
                adjacent = Some((gap, overlap, id));
            }
        } else if ahead {
            let d = distance(c, r.center());
            if beyond.is_none_or(|(best, _)| d < best) {
                beyond = Some((d, id));
            }
        }
    }
    adjacent.map(|(_, _, id)| id).or(beyond.map(|(_, id)| id))
}

fn overlap(a0: f64, a1: f64, b0: f64, b1: f64) -> f64 {
    (a1.min(b1) - a0.max(b0)).max(0.0)
}

fn distance(a: Point, b: Point) -> f64 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0.0, 0.0, 1000.0, 600.0);
    const GAPS: Gaps = Gaps::even(5.0, 5.0);

    const CFG: DwindleConfig = DwindleConfig {
        preserve_split: false,
        smart_split: false,
        precise_mouse_move: false,
        split_width_multiplier: 1.0,
        force_split: ForceSplit::FollowMouse,
        default_split_ratio: 1.0,
        split_bias: SplitBias::Directional,
        use_active_for_splits: true,
        permanent_direction_override: false,
    };

    fn w(id: u32) -> WindowId {
        WindowId(id)
    }

    fn ins(
        d: &mut Dwindle,
        id: WindowId,
        near: Option<WindowId>,
        pointer: Option<Point>,
        area: Rect,
        gaps: Gaps,
    ) -> bool {
        let opts = InsertOptions {
            near,
            pointer,
            ..InsertOptions::default()
        };
        d.insert(id, opts, area, gaps, &CFG)
    }

    fn frames(d: &Dwindle) -> Vec<(u32, Rect)> {
        let mut out = Vec::new();
        d.layout(AREA, GAPS, &CFG, &mut out);
        out.into_iter().map(|(id, r)| (id.0, r)).collect()
    }

    #[test]
    fn a_window_replaced_takes_its_leaf_and_the_splits_stay() {
        let mut d = Dwindle::default();
        for id in 1..=3 {
            ins(&mut d, w(id), Some(w(id.max(2) - 1)), None, AREA, GAPS);
        }
        let before = frames(&d);
        assert!(d.replace(w(2), w(9)));
        let after = frames(&d);
        assert_eq!(after.len(), 3);
        for ((a, ra), (b, rb)) in before.iter().zip(&after) {
            assert_eq!(ra, rb);
            assert_eq!(*b, if *a == 2 { 9 } else { *a });
        }
        assert!(!d.replace(w(2), w(5)));
        assert!(!d.replace(w(9), w(1)));
        assert!(!d.replace(w(9), w(9)));
    }

    #[test]
    fn one_window_fills_the_area_inside_the_outer_gap() {
        let mut d = Dwindle::default();
        ins(&mut d, w(1), None, None, AREA, GAPS);
        assert_eq!(frames(&d), [(1, Rect::new(5.0, 5.0, 990.0, 590.0))]);
    }

    #[test]
    fn splits_follow_the_longer_side_and_the_new_window_takes_the_second_half() {
        let mut d = Dwindle::default();
        ins(&mut d, w(1), None, None, AREA, GAPS);
        ins(&mut d, w(2), Some(w(1)), None, AREA, GAPS);
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 490.0, 590.0)),
                (2, Rect::new(505.0, 5.0, 490.0, 590.0)),
            ]
        );
        ins(&mut d, w(3), Some(w(2)), None, AREA, GAPS);
        assert_eq!(
            frames(&d)[1..],
            [
                (2, Rect::new(505.0, 5.0, 490.0, 290.0)),
                (3, Rect::new(505.0, 305.0, 490.0, 290.0)),
            ]
        );
    }

    #[test]
    fn inserting_next_to_an_unknown_window_splits_the_last_one() {
        let mut d = Dwindle::default();
        ins(&mut d, w(1), None, None, AREA, GAPS);
        ins(&mut d, w(2), None, None, AREA, GAPS);
        ins(&mut d, w(3), Some(w(99)), None, AREA, GAPS);
        assert_eq!(d.windows(), [w(1), w(2), w(3)]);
        assert_eq!(frames(&d)[2].1, Rect::new(505.0, 305.0, 490.0, 290.0));
        ins(&mut d, w(2), None, None, AREA, GAPS);
        assert_eq!(d.windows().len(), 3, "inserting twice is a no-op");
    }

    #[test]
    fn the_new_window_takes_the_half_under_the_pointer() {
        let at = |x, y| Some(Point { x, y });
        let mut d = Dwindle::default();
        ins(&mut d, w(1), None, None, AREA, GAPS);
        ins(&mut d, w(2), Some(w(1)), at(100.0, 300.0), AREA, GAPS);
        assert_eq!(d.windows(), [w(2), w(1)]);
        assert_eq!(frames(&d)[0].1, Rect::new(5.0, 5.0, 490.0, 590.0));
        ins(&mut d, w(3), Some(w(2)), at(800.0, 100.0), AREA, GAPS);
        assert_eq!(d.windows(), [w(3), w(2), w(1)]);
        ins(&mut d, w(4), Some(w(1)), at(0.0, 599.0), AREA, GAPS);
        assert_eq!(d.windows(), [w(3), w(2), w(1), w(4)]);
    }

    #[test]
    fn without_an_active_window_the_pointer_picks_the_window_to_split() {
        let at = |x, y| Some(Point { x, y });
        let mut d = Dwindle::default();
        for id in [1, 2, 3] {
            ins(&mut d, w(id), None, None, AREA, GAPS);
        }
        ins(&mut d, w(4), Some(w(99)), at(700.0, 301.0), AREA, GAPS);
        assert_eq!(d.windows(), [w(1), w(2), w(4), w(3)]);
        ins(&mut d, w(5), None, at(-50.0, 590.0), AREA, GAPS);
        assert_eq!(d.windows()[..2], [w(1), w(5)]);
    }

    #[test]
    fn windows_keep_the_inner_gap_only_on_sides_facing_another() {
        let mut d = Dwindle::default();
        for id in [1, 2, 3] {
            ins(&mut d, w(id), None, None, AREA, GAPS);
        }
        let area = Rect::new(0.0, 0.0, 1001.0, 601.0);
        let mut out = Vec::new();
        d.layout(area, GAPS, &CFG, &mut out);
        // 991 by 591 inside the outer gap: the dividers fall at 500.5 and 300.5 and
        // are rounded, then each window keeps 5 points from them.
        assert_eq!(
            out.iter().map(|(_, r)| *r).collect::<Vec<_>>(),
            [
                Rect::new(5.0, 5.0, 491.0, 591.0),
                Rect::new(506.0, 5.0, 490.0, 291.0),
                Rect::new(506.0, 306.0, 490.0, 290.0),
            ]
        );
    }

    #[test]
    fn removing_a_window_gives_its_space_to_the_sibling() {
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            ins(&mut d, w(id), near.map(w), None, AREA, GAPS);
        }
        assert!(d.remove(w(2)));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 490.0, 590.0)),
                (3, Rect::new(505.0, 5.0, 490.0, 590.0)),
            ]
        );
        assert!(!d.remove(w(2)));
        assert!(d.remove(w(1)));
        assert!(d.remove(w(3)));
        assert!(d.is_empty());
    }

    #[test]
    fn swapping_exchanges_frames() {
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            ins(&mut d, w(id), near.map(w), None, AREA, GAPS);
        }
        let before = frames(&d);
        assert!(d.swap(w(1), w(3)));
        let after = frames(&d);
        assert_eq!(after[0], (3, before[0].1));
        assert_eq!(after[2], (1, before[2].1));
        assert!(!d.swap(w(1), w(9)));
    }

    #[test]
    fn resizing_moves_the_divider_right_or_down_whichever_side_the_window_is_on() {
        let mut d = Dwindle::default();
        ins(&mut d, w(1), None, None, AREA, GAPS);
        ins(&mut d, w(2), Some(w(1)), None, AREA, GAPS);
        assert!(d.resize(w(1), AREA, GAPS, &CFG, 50.0, 50.0));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 540.0, 590.0)),
                (2, Rect::new(555.0, 5.0, 440.0, 590.0)),
            ]
        );
        assert!(d.resize(w(2), AREA, GAPS, &CFG, 50.0, 50.0));
        assert_eq!(frames(&d)[1].1, Rect::new(605.0, 5.0, 390.0, 590.0));
        assert!(d.resize(w(2), AREA, GAPS, &CFG, -100.0, -100.0));
        assert_eq!(frames(&d)[1].1, Rect::new(505.0, 5.0, 490.0, 590.0));
    }

    #[test]
    fn resizing_moves_the_closest_split_of_each_orientation() {
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            ins(&mut d, w(id), near.map(w), None, AREA, GAPS);
        }
        assert!(d.resize(w(2), AREA, GAPS, &CFG, 30.0, 30.0));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 520.0, 590.0)),
                (2, Rect::new(535.0, 5.0, 460.0, 320.0)),
                (3, Rect::new(535.0, 335.0, 460.0, 260.0)),
            ]
        );
        assert!(d.resize(w(1), AREA, GAPS, &CFG, -60.0, -60.0));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 460.0, 590.0)),
                (2, Rect::new(475.0, 5.0, 520.0, 320.0)),
                (3, Rect::new(475.0, 335.0, 520.0, 260.0)),
            ]
        );
        assert!(d.resize(w(3), AREA, GAPS, &CFG, 0.0, -40.0));
        assert_eq!(frames(&d)[1].1, Rect::new(475.0, 5.0, 520.0, 280.0));
        assert_eq!(frames(&d)[0].1, Rect::new(5.0, 5.0, 460.0, 590.0));
        assert!(
            !d.resize(w(1), AREA, GAPS, &CFG, 0.0, 40.0),
            "no split on top"
        );
    }

    #[test]
    fn resizing_stops_at_the_bounds_of_the_split_and_needs_a_neighbour() {
        let mut d = Dwindle::default();
        assert!(!d.resize(w(1), AREA, GAPS, &CFG, 50.0, 50.0));
        ins(&mut d, w(1), None, None, AREA, GAPS);
        assert!(
            !d.resize(w(1), AREA, GAPS, &CFG, 50.0, 50.0),
            "alone, it spans the area"
        );
        ins(&mut d, w(2), Some(w(1)), None, AREA, GAPS);
        assert!(
            !d.resize(w(9), AREA, GAPS, &CFG, 50.0, 50.0),
            "not in the tree"
        );
        assert!(d.resize(w(1), AREA, GAPS, &CFG, 5000.0, 5000.0));
        // 95% of 990, less the gap.
        assert_eq!(frames(&d)[0].1, Rect::new(5.0, 5.0, 936.0, 590.0));
        assert!(!d.resize(w(1), AREA, GAPS, &CFG, 50.0, 50.0));
        assert!(d.resize(w(1), AREA, GAPS, &CFG, -5000.0, -5000.0));
        assert_eq!(frames(&d)[0].1, Rect::new(5.0, 5.0, 45.0, 590.0));
    }

    #[test]
    fn gaps_can_differ_per_side() {
        let gaps = Gaps {
            inner: Sides {
                top: 1.0,
                right: 2.0,
                bottom: 3.0,
                left: 4.0,
            },
            outer: Sides {
                top: 10.0,
                right: 20.0,
                bottom: 30.0,
                left: 40.0,
            },
        };
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            ins(&mut d, w(id), near.map(w), None, AREA, gaps);
        }
        let mut out = Vec::new();
        d.layout(AREA, gaps, &CFG, &mut out);
        // Inside the outer gap: 40 to 980 across, 10 to 570 down. The divider falls
        // at 510 across and 290 down; each side facing another window keeps the
        // inner gap of that side.
        assert_eq!(
            out.iter().map(|(_, r)| *r).collect::<Vec<_>>(),
            [
                Rect::new(40.0, 10.0, 468.0, 560.0),
                Rect::new(514.0, 10.0, 466.0, 277.0),
                Rect::new(514.0, 291.0, 466.0, 279.0),
            ]
        );
        assert_eq!(
            d.edge(w(1), AREA, gaps, &CFG, Direction::Right),
            Some(508.0)
        );
        assert_eq!(d.edge(w(2), AREA, gaps, &CFG, Direction::Left), Some(514.0));
        assert_eq!(d.edge(w(2), AREA, gaps, &CFG, Direction::Down), Some(287.0));
        assert_eq!(d.edge(w(3), AREA, gaps, &CFG, Direction::Up), Some(291.0));
    }

    #[test]
    fn the_sides_a_split_makes_can_be_read_and_moved() {
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            ins(&mut d, w(id), near.map(w), None, AREA, GAPS);
        }
        assert_eq!(
            d.edge(w(1), AREA, GAPS, &CFG, Direction::Right),
            Some(495.0)
        );
        assert_eq!(d.edge(w(2), AREA, GAPS, &CFG, Direction::Left), Some(505.0));
        assert_eq!(d.edge(w(2), AREA, GAPS, &CFG, Direction::Down), Some(295.0));
        assert_eq!(d.edge(w(3), AREA, GAPS, &CFG, Direction::Up), Some(305.0));
        for side in [Direction::Left, Direction::Up, Direction::Down] {
            assert_eq!(d.edge(w(1), AREA, GAPS, &CFG, side), None, "{side:?}");
        }
        assert_eq!(d.edge(w(9), AREA, GAPS, &CFG, Direction::Left), None);
        assert!(d.set_edge(w(3), AREA, GAPS, &CFG, Direction::Left, 605.0));
        assert!(d.set_edge(w(3), AREA, GAPS, &CFG, Direction::Up, 405.0));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 590.0, 590.0)),
                (2, Rect::new(605.0, 5.0, 390.0, 390.0)),
                (3, Rect::new(605.0, 405.0, 390.0, 190.0)),
            ]
        );
        assert!(
            !d.set_edge(w(3), AREA, GAPS, &CFG, Direction::Up, 405.0),
            "already there"
        );
        assert!(!d.set_edge(w(1), AREA, GAPS, &CFG, Direction::Left, 100.0));
        assert!(d.set_edge(w(1), AREA, GAPS, &CFG, Direction::Right, 0.0));
        assert_eq!(d.edge(w(1), AREA, GAPS, &CFG, Direction::Right), Some(50.0));
    }

    #[test]
    fn neighbors_prefer_touching_windows_across_the_direction() {
        let left = (w(1), Rect::new(0.0, 0.0, 490.0, 600.0));
        let top = (w(2), Rect::new(500.0, 0.0, 500.0, 300.0));
        let bottom = (w(3), Rect::new(500.0, 310.0, 500.0, 290.0));
        let all = [left, top, bottom];
        // Both touch the left window; the one sharing more of its edge wins.
        assert_eq!(neighbor(left.1, Direction::Right, all), Some(w(2)));
        assert_eq!(neighbor(bottom.1, Direction::Left, all), Some(w(1)));
        assert_eq!(neighbor(top.1, Direction::Down, all), Some(w(3)));
        assert_eq!(neighbor(top.1, Direction::Up, all), None);
        assert_eq!(neighbor(left.1, Direction::Left, all), None);
        let float = (w(4), Rect::new(1200.0, 700.0, 100.0, 100.0));
        assert_eq!(
            neighbor(bottom.1, Direction::Right, [left, top, bottom, float]),
            Some(w(4))
        );
    }

    fn cfg(change: impl FnOnce(&mut DwindleConfig)) -> DwindleConfig {
        let mut c = CFG;
        change(&mut c);
        c
    }

    fn preserving() -> DwindleConfig {
        cfg(|c| c.preserve_split = true)
    }

    fn put(d: &mut Dwindle, id: u32, opts: InsertOptions, c: &DwindleConfig) -> bool {
        d.insert(w(id), opts, AREA, GAPS, c)
    }

    fn pointed(x: f64, y: f64) -> InsertOptions {
        InsertOptions {
            pointer: Some(Point { x, y }),
            ..InsertOptions::default()
        }
    }

    fn toward(dir: Direction) -> InsertOptions {
        InsertOptions {
            override_dir: Some(dir),
            ..InsertOptions::default()
        }
    }

    fn laid(d: &Dwindle, c: &DwindleConfig) -> Vec<(u32, Rect)> {
        let mut out = Vec::new();
        d.layout(AREA, GAPS, c, &mut out);
        out.into_iter().map(|(id, r)| (id.0, r)).collect()
    }

    /// The orientation and ratio of the root split.
    fn root(d: &Dwindle) -> (Option<bool>, f64) {
        match d.shape() {
            Some(Shape::Split {
                split_top, ratio, ..
            }) => (split_top, ratio),
            other => panic!("not a split: {other:?}"),
        }
    }

    const TOP: Rect = Rect::new(5.0, 5.0, 990.0, 290.0);
    const BOTTOM: Rect = Rect::new(5.0, 305.0, 990.0, 290.0);
    const HALF_LEFT: Rect = Rect::new(5.0, 5.0, 490.0, 590.0);
    const HALF_RIGHT: Rect = Rect::new(505.0, 5.0, 490.0, 590.0);

    fn two(c: &DwindleConfig) -> Dwindle {
        let mut d = Dwindle::default();
        assert!(
            !put(&mut d, 1, InsertOptions::default(), c),
            "the first is no split"
        );
        assert!(put(&mut d, 2, InsertOptions::default(), c));
        d
    }

    fn parse(msg: &str) -> Result<LayoutCommand, LayoutMsgError> {
        LayoutCommand::parse(msg)
    }

    fn invalid(reason: &str) -> Result<LayoutCommand, LayoutMsgError> {
        Err(LayoutMsgError::Invalid(reason.into()))
    }

    #[test]
    fn layout_messages_parse_as_hyprland_reads_them() {
        assert_eq!(
            parse("togglesplit"),
            Ok(LayoutCommand::Dwindle(DwindleCommand::ToggleSplit))
        );
        assert_eq!(
            parse("  togglesplit   extra "),
            Ok(LayoutCommand::Dwindle(DwindleCommand::ToggleSplit))
        );
        assert_eq!(
            parse("swapsplit 1 2"),
            Ok(LayoutCommand::Dwindle(DwindleCommand::SwapSplit))
        );
        assert_eq!(parse(""), invalid("Unknown layoutmsg: "));
        assert_eq!(
            parse("Togglesplit"),
            invalid("Unknown layoutmsg: Togglesplit")
        );
        assert_eq!(parse("what ever"), invalid("Unknown layoutmsg: what ever"));
        for msg in [
            "swapwithmaster",
            "mfact 0.5",
            "cyclenext",
            "orientationleft",
        ] {
            assert_eq!(
                parse(msg),
                Err(LayoutMsgError::Unsupported(
                    UnsupportedLayoutMsg::OtherLayout
                )),
                "{msg}"
            );
        }
    }

    #[test]
    fn rotations_count_in_quarter_turns() {
        for (msg, turns) in [
            ("rotatesplit", 1),
            ("rotatesplit 90", 1),
            ("rotatesplit 180", 2),
            ("rotatesplit 270", 3),
            ("rotatesplit 360", 0),
            ("rotatesplit 0", 0),
            ("rotatesplit -90", 3),
            ("rotatesplit 45", 0),
            ("rotatesplit 450", 1),
        ] {
            assert_eq!(
                parse(msg),
                Ok(LayoutCommand::Dwindle(DwindleCommand::RotateSplit(turns))),
                "{msg}"
            );
        }
        for msg in ["rotatesplit abc", "rotatesplit 90abc", "rotatesplit 1.5"] {
            assert_eq!(parse(msg), invalid("Invalid angle argument"), "{msg}");
        }
    }

    #[test]
    fn a_preselect_reads_the_first_letter_of_its_direction() {
        let pre = |d| Ok(LayoutCommand::Dwindle(DwindleCommand::Preselect(d)));
        for (arg, dir) in [
            ("u", Some(Direction::Up)),
            ("t", Some(Direction::Up)),
            ("up", Some(Direction::Up)),
            ("d", Some(Direction::Down)),
            ("b", Some(Direction::Down)),
            ("l", Some(Direction::Left)),
            ("r", Some(Direction::Right)),
            ("U", None),
            ("x", None),
        ] {
            assert_eq!(parse(&format!("preselect {arg}")), pre(dir), "{arg}");
        }
        assert_eq!(parse("preselect"), invalid("No direction for preselect"));
        assert_eq!(parse("preselect   "), invalid("No direction for preselect"));
    }

    #[test]
    fn a_split_ratio_takes_a_value_then_exact() {
        let ratio = |v: f64, exact| {
            Ok(LayoutCommand::Dwindle(DwindleCommand::SplitRatio {
                value: SplitRatioArg::new(v).unwrap(),
                exact,
            }))
        };
        assert_eq!(parse("splitratio +0.2"), ratio(0.2, false));
        assert_eq!(parse("splitratio -0.2"), ratio(-0.2, false));
        assert_eq!(parse("splitratio 1.5 exact"), ratio(1.5, true));
        assert_eq!(parse("splitratio 1.5 exactfoo"), ratio(1.5, true));
        assert_eq!(parse("splitratio 1.5 foo"), ratio(1.5, false));
        assert_eq!(parse("splitratio -0"), ratio(0.0, false));
        assert_eq!(parse("splitratio"), invalid("splitratio requires an arg"));
        for arg in ["exact", "NaN", "inf", "-inf", "0.2x"] {
            assert_eq!(
                parse(&format!("splitratio {arg} 1.2")),
                invalid(&format!("failed to parse \"{arg}\" as a delta")),
                "{arg}"
            );
        }
        assert_eq!(SplitRatioArg::new(f64::NAN), None);
        assert_eq!(SplitRatioArg::new(-0.0), SplitRatioArg::new(0.0));
        assert_eq!(SplitRatioArg::new(0.1).unwrap().get(), 0.1);
    }

    #[test]
    fn move_to_root_takes_the_focused_window_only() {
        let root = |unstable| {
            Ok(LayoutCommand::Dwindle(DwindleCommand::MoveToRoot {
                unstable,
            }))
        };
        assert_eq!(parse("movetoroot"), root(false));
        assert_eq!(parse("movetoroot active"), root(false));
        assert_eq!(parse("movetoroot activewindow"), root(false));
        assert_eq!(parse("movetoroot active unstable"), root(true));
        assert_eq!(parse("movetoroot active stable"), root(false));
        for msg in [
            "movetoroot unstable",
            "movetoroot address:0x1",
            "movetoroot class:kitty unstable",
        ] {
            assert_eq!(
                parse(msg),
                Err(LayoutMsgError::Unsupported(
                    UnsupportedLayoutMsg::WindowSelector
                )),
                "{msg}"
            );
        }
    }

    fn scroll(c: ScrollingCommand) -> Result<LayoutCommand, LayoutMsgError> {
        Ok(LayoutCommand::Scrolling(c))
    }

    fn f(v: f64) -> FiniteF64 {
        FiniteF64::new(v).unwrap()
    }

    #[test]
    fn focus_reads_whole_words_before_first_letters() {
        let focus = |a| scroll(ScrollingCommand::Focus(a));
        for (msg, arg) in [
            ("focus l", ScrollFocusArg::Dir(Direction::Left)),
            ("focus left", ScrollFocusArg::Dir(Direction::Left)),
            ("focus r", ScrollFocusArg::Dir(Direction::Right)),
            ("focus u", ScrollFocusArg::Dir(Direction::Up)),
            ("focus d", ScrollFocusArg::Dir(Direction::Down)),
            ("focus first", ScrollFocusArg::First),
            ("focus begin", ScrollFocusArg::First),
            ("focus last", ScrollFocusArg::Last),
            ("focus end", ScrollFocusArg::Last),
            ("focus col 3", ScrollFocusArg::Col(3)),
        ] {
            assert_eq!(parse(msg), focus(arg), "{msg}");
        }
        for msg in [
            "focus",
            "focus x",
            "focus col",
            "focus col 0",
            "focus col x",
        ] {
            assert!(
                matches!(parse(msg), Err(LayoutMsgError::Invalid(_))),
                "{msg}"
            );
        }
    }

    #[test]
    fn move_takes_columns_points_or_shares_of_the_width() {
        let mv = |a| scroll(ScrollingCommand::Move(a));
        assert_eq!(parse("move +col"), mv(ScrollMoveArg::NextCol));
        assert_eq!(parse("move -col"), mv(ScrollMoveArg::PrevCol));
        assert_eq!(parse("move 1"), mv(ScrollMoveArg::DeltaPx(f(1.0))));
        assert_eq!(parse("move +200"), mv(ScrollMoveArg::DeltaPx(f(200.0))));
        assert_eq!(parse("move -50.5"), mv(ScrollMoveArg::DeltaPx(f(-50.5))));
        assert_eq!(parse("move 0.5w"), mv(ScrollMoveArg::DeltaRatio(f(0.5))));
        assert_eq!(parse("move -1w"), mv(ScrollMoveArg::DeltaRatio(f(-1.0))));
        for msg in [
            "move",
            "move col",
            "move nanw",
            "move inf",
            "move w",
            "move 1x",
        ] {
            assert!(
                matches!(parse(msg), Err(LayoutMsgError::Invalid(_))),
                "{msg}"
            );
        }
    }

    #[test]
    fn colresize_takes_ratios_points_and_presets() {
        let col = |arg, all| scroll(ScrollingCommand::ColResize { arg, all });
        assert_eq!(
            parse("colresize 0.5"),
            col(ColResizeArg::ExactRatio(f(0.5)), false)
        );
        assert_eq!(
            parse("colresize +0.1"),
            col(ColResizeArg::DeltaRatio(f(0.1)), false)
        );
        assert_eq!(
            parse("colresize -0.1"),
            col(ColResizeArg::DeltaRatio(f(-0.1)), false)
        );
        assert_eq!(
            parse("colresize 800px"),
            col(ColResizeArg::ExactPx(f(800.0)), false)
        );
        assert_eq!(
            parse("colresize -40px"),
            col(ColResizeArg::DeltaPx(f(-40.0)), false)
        );
        assert_eq!(parse("colresize +conf"), col(ColResizeArg::NextConf, false));
        assert_eq!(parse("colresize -conf"), col(ColResizeArg::PrevConf, false));
        assert_eq!(
            parse("colresize all 0.333"),
            col(ColResizeArg::ExactRatio(f(0.333)), true)
        );
        assert_eq!(
            parse("rowresize +0.1"),
            scroll(ScrollingCommand::RowResize(ColResizeArg::DeltaRatio(f(
                0.1
            ))))
        );
        for msg in [
            "colresize",
            "colresize all",
            "colresize x",
            "colresize NaN",
            "rowresize",
        ] {
            assert!(
                matches!(parse(msg), Err(LayoutMsgError::Invalid(_))),
                "{msg}"
            );
        }
        assert_eq!(
            ColResizeArg::DeltaPx(f(5.0)).get(),
            crate::scrolling::ColResize::DeltaPx(5.0)
        );
    }

    #[test]
    fn inhibit_scroll_turns_on_off_or_toggles() {
        let inhibit = |t| scroll(ScrollingCommand::InhibitScroll(t));
        for (msg, t) in [
            ("inhibit_scroll", Toggle::Toggle),
            ("inhibit_scroll toggle", Toggle::Toggle),
            ("inhibit_scroll 0", Toggle::Off),
            ("inhibit_scroll false", Toggle::Off),
            ("inhibit_scroll off", Toggle::Off),
            ("inhibit_scroll 1", Toggle::On),
            ("inhibit_scroll true", Toggle::On),
            ("inhibit_scroll on", Toggle::On),
        ] {
            assert_eq!(parse(msg), inhibit(t), "{msg}");
        }
        assert!(matches!(
            parse("inhibit_scroll maybe"),
            Err(LayoutMsgError::Invalid(_))
        ));
    }

    #[test]
    fn the_other_scrolling_messages_parse() {
        use ScrollingCommand as S;
        for (msg, cmd) in [
            ("togglemax", S::ToggleMax),
            ("promote", S::Promote),
            ("center", S::Center),
            ("centervisible", S::CenterVisible),
            ("fit_into_view", S::FitIntoView),
            ("resetheight", S::ResetHeight),
            ("fit active", S::Fit(FitMode::Active)),
            ("fit all", S::Fit(FitMode::All)),
            ("fit toend", S::Fit(FitMode::ToEnd)),
            ("fit tobeg", S::Fit(FitMode::ToBeg)),
            ("fit visible", S::Fit(FitMode::Visible)),
            ("fit expand", S::Fit(FitMode::Expand)),
            ("swapcol l", S::SwapCol(false)),
            ("swapcol r", S::SwapCol(true)),
            ("movecol l", S::MoveCol(MoveColTarget::Left)),
            ("movecol r", S::MoveCol(MoveColTarget::Right)),
            ("movecol first", S::MoveCol(MoveColTarget::First)),
            ("movecol last", S::MoveCol(MoveColTarget::Last)),
            ("movecol 4", S::MoveCol(MoveColTarget::Index(4))),
            ("expel", S::Expel { right: true }),
            ("expel l", S::Expel { right: false }),
            ("consume", S::Consume { right: true }),
            ("consume l", S::Consume { right: false }),
            ("consume_or_expel l", S::ConsumeOrExpel { right: false }),
            ("consume_or_expel prev", S::ConsumeOrExpel { right: false }),
            ("consume_or_expel r", S::ConsumeOrExpel { right: true }),
            ("consume_or_expel next", S::ConsumeOrExpel { right: true }),
            (
                "movecoltoworkspace 3",
                S::MoveColToWorkspace {
                    to: WorkspaceRef::Number(3),
                    follow: true,
                },
            ),
            (
                "movecoltoworkspace +1 silent",
                S::MoveColToWorkspace {
                    to: WorkspaceRef::Relative(1),
                    follow: false,
                },
            ),
            (
                "movecoltomonitor l",
                S::MoveColToMonitor {
                    to: MonitorRef::Direction(Direction::Left),
                    follow: true,
                },
            ),
            (
                "movecoltomonitor 1 silent",
                S::MoveColToMonitor {
                    to: MonitorRef::Index(1),
                    follow: false,
                },
            ),
        ] {
            assert_eq!(parse(msg), scroll(cmd), "{msg}");
        }
        for msg in [
            "fit",
            "fit some",
            "swapcol",
            "swapcol x",
            "movecol",
            "movecol 0",
            "movecol x",
            "expel x",
            "consume_or_expel",
            "movecoltoworkspace",
            "movecoltoworkspace 0",
            "movecoltoworkspace name:x",
            "movecoltomonitor",
        ] {
            assert!(
                matches!(parse(msg), Err(LayoutMsgError::Invalid(_))),
                "{msg}"
            );
        }
    }

    #[test]
    fn preselect_is_a_dwindle_message_and_layouts_read_by_name() {
        assert!(matches!(
            parse("preselect l"),
            Ok(LayoutCommand::Dwindle(DwindleCommand::Preselect(_)))
        ));
        assert_eq!(LayoutKind::parse("scrolling"), Some(LayoutKind::Scrolling));
        assert_eq!(LayoutKind::parse(" dwindle "), Some(LayoutKind::Dwindle));
        assert_eq!(LayoutKind::parse("master"), None);
        assert_eq!(LayoutKind::Scrolling.as_str(), "scrolling");
        assert_eq!(LayoutKind::default(), LayoutKind::Dwindle);
    }

    #[test]
    fn the_numbers_of_the_configuration_read_as_hyprland_has_them() {
        assert_eq!(ForceSplit::from_number(0), ForceSplit::FollowMouse);
        assert_eq!(ForceSplit::from_number(1), ForceSplit::Left);
        assert_eq!(ForceSplit::from_number(2), ForceSplit::Right);
        assert_eq!(ForceSplit::from_number(7), ForceSplit::FollowMouse);
        assert_eq!(SplitBias::from_number(0), SplitBias::Directional);
        assert_eq!(SplitBias::from_number(1), SplitBias::Current);
        assert_eq!(SplitBias::from_number(-1), SplitBias::Directional);
        assert_eq!(DwindleConfig::default(), CFG);
        assert!(!CFG.preserves_split());
        for c in [
            preserving(),
            cfg(|c| c.smart_split = true),
            cfg(|c| c.precise_mouse_move = true),
        ] {
            assert!(c.preserves_split());
        }
    }

    #[test]
    fn a_toggled_split_stays_when_splits_are_preserved() {
        let c = preserving();
        let mut d = two(&c);
        assert_eq!(laid(&d, &c), [(1, HALF_LEFT), (2, HALF_RIGHT)]);
        assert!(d.toggle_split(w(2), AREA, GAPS, &c));
        assert_eq!(laid(&d, &c), [(1, TOP), (2, BOTTOM)]);
        assert_eq!(root(&d).0, Some(true));
        // Resizing does not turn it back.
        assert!(d.resize(w(1), AREA, GAPS, &c, 0.0, 50.0));
        assert_eq!(root(&d).0, Some(true));
        assert_eq!(laid(&d, &c)[0].1, Rect::new(5.0, 5.0, 990.0, 340.0));
        assert!(d.toggle_split(w(1), AREA, GAPS, &c));
        assert_eq!(root(&d).0, Some(false));
        assert!(!d.toggle_split(w(9), AREA, GAPS, &c), "not in the tree");
        let mut one = Dwindle::default();
        put(&mut one, 1, InsertOptions::default(), &c);
        assert!(!one.toggle_split(w(1), AREA, GAPS, &c), "alone, no split");
    }

    #[test]
    fn a_toggled_split_turns_back_with_its_box_otherwise() {
        let mut d = two(&CFG);
        let before = laid(&d, &CFG);
        assert!(!d.toggle_split(w(2), AREA, GAPS, &CFG));
        assert_eq!(laid(&d, &CFG), before);
        assert_eq!(root(&d).0, Some(false));
    }

    #[test]
    fn a_preselect_decides_the_split_and_the_side() {
        let c = preserving();
        for (dir, order, stacked) in [
            (Direction::Up, [2, 1], true),
            (Direction::Down, [1, 2], true),
            (Direction::Left, [2, 1], false),
            (Direction::Right, [1, 2], false),
        ] {
            let mut d = Dwindle::default();
            put(&mut d, 1, InsertOptions::default(), &c);
            assert!(put(&mut d, 2, toward(dir), &c));
            assert_eq!(d.windows(), order.map(w), "{dir:?}");
            assert_eq!(root(&d).0, Some(stacked), "{dir:?}");
            // Without preserved splits, only the order stays.
            let mut d = Dwindle::default();
            put(&mut d, 1, InsertOptions::default(), &CFG);
            put(&mut d, 2, toward(dir), &CFG);
            assert_eq!(d.windows(), order.map(w), "{dir:?}");
            assert_eq!(root(&d).0, Some(false), "{dir:?}");
        }
        // Over the pointer, too.
        let mut d = Dwindle::default();
        put(&mut d, 1, InsertOptions::default(), &c);
        let opts = InsertOptions {
            override_dir: Some(Direction::Down),
            ..pointed(10.0, 10.0)
        };
        put(&mut d, 2, opts, &c);
        assert_eq!(laid(&d, &c), [(1, TOP), (2, BOTTOM)]);
    }

    #[test]
    fn the_width_multiplier_weighs_the_height_of_a_box() {
        let c = cfg(|c| c.split_width_multiplier = 2.0);
        let d = two(&c);
        assert_eq!(laid(&d, &c), [(1, TOP), (2, BOTTOM)], "590 * 2 > 990");
        let tall = Rect::new(0.0, 0.0, 600.0, 1000.0);
        let c = cfg(|c| c.split_width_multiplier = 0.5);
        let mut d = Dwindle::default();
        d.insert(w(1), InsertOptions::default(), tall, GAPS, &c);
        d.insert(w(2), InsertOptions::default(), tall, GAPS, &c);
        let mut out = Vec::new();
        d.layout(tall, GAPS, &c, &mut out);
        assert_eq!(
            out[1].1,
            Rect::new(305.0, 5.0, 290.0, 990.0),
            "990 * 0.5 < 590"
        );
    }

    #[test]
    fn a_square_box_is_stacked_as_a_window_goes_in_and_side_by_side_laid_out_again() {
        let square = Rect::new(0.0, 0.0, 610.0, 610.0);
        // At the right of the top half: stacked as it goes in, so the top.
        let opts = InsertOptions {
            pointer: Some(Point { x: 500.0, y: 100.0 }),
            ..InsertOptions::default()
        };
        let mut kept = Dwindle::default();
        let c = preserving();
        kept.insert(w(1), InsertOptions::default(), square, GAPS, &c);
        kept.insert(w(2), opts, square, GAPS, &c);
        assert_eq!(kept.windows(), [w(2), w(1)]);
        assert_eq!(root(&kept).0, Some(true));
        // Laid out again, a square is side by side; the order stays.
        let mut d = Dwindle::default();
        d.insert(w(1), InsertOptions::default(), square, GAPS, &CFG);
        d.insert(w(2), opts, square, GAPS, &CFG);
        assert_eq!(d.windows(), [w(2), w(1)]);
        assert_eq!(root(&d).0, Some(false));
    }

    #[test]
    fn a_smart_split_takes_the_side_of_the_box_the_pointer_is_on() {
        let c = cfg(|c| c.smart_split = true);
        // The box of 1 is 990 x 590 around (500, 300).
        for (x, y, order, stacked) in [
            (500.0, 50.0, [2, 1], true),
            (500.0, 550.0, [1, 2], true),
            (50.0, 300.0, [2, 1], false),
            (950.0, 300.0, [1, 2], false),
            // The centre and the vertical axis count as stacked, the top half first.
            (500.0, 300.0, [2, 1], true),
            (500.0, 310.0, [1, 2], true),
            // Along the diagonal of the box, stacked.
            (5.0, 5.0, [2, 1], true),
        ] {
            let mut d = Dwindle::default();
            put(&mut d, 1, InsertOptions::default(), &c);
            put(&mut d, 2, pointed(x, y), &c);
            assert_eq!(d.windows(), order.map(w), "{x}, {y}");
            assert_eq!(root(&d).0, Some(stacked), "{x}, {y}");
            // Kept as it is laid out again, though splits are not preserved.
            d.sync_splits(AREA, GAPS, &c);
            assert_eq!(root(&d).0, Some(stacked), "{x}, {y}");
        }
        let mut d = two(&c);
        assert_eq!(root(&d).0, Some(false), "no pointer: follows the box");
        assert!(d.toggle_split(w(1), AREA, GAPS, &c));
    }

    #[test]
    fn a_precise_mouse_move_splits_where_a_dragged_window_is_let_go() {
        let c = cfg(|c| c.precise_mouse_move = true);
        for (x, y, order, stacked) in [
            (500.0, 50.0, [2, 1], true),
            (500.0, 550.0, [1, 2], true),
            (50.0, 300.0, [2, 1], false),
            (950.0, 300.0, [1, 2], false),
        ] {
            let mut d = Dwindle::default();
            put(&mut d, 1, InsertOptions::default(), &c);
            let opts = InsertOptions {
                is_drag: true,
                ..pointed(x, y)
            };
            put(&mut d, 2, opts, &c);
            assert_eq!(d.windows(), order.map(w), "{x}, {y}");
            assert_eq!(root(&d).0, Some(stacked), "{x}, {y}");
            d.sync_splits(AREA, GAPS, &c);
            assert_eq!(root(&d).0, Some(stacked), "kept");
        }
        // Not dragged: the pointer only picks the half of the longer side.
        let mut d = Dwindle::default();
        put(&mut d, 1, InsertOptions::default(), &c);
        put(&mut d, 2, pointed(500.0, 50.0), &c);
        assert_eq!(d.windows(), [w(1), w(2)]);
        assert_eq!(root(&d).0, Some(false));
    }

    #[test]
    fn a_forced_split_puts_the_new_window_on_its_side_but_for_moves_and_drags() {
        let left = cfg(|c| c.force_split = ForceSplit::Left);
        let right = cfg(|c| c.force_split = ForceSplit::Right);
        let order = |c: &DwindleConfig, opts| {
            let mut d = Dwindle::default();
            put(&mut d, 1, InsertOptions::default(), c);
            put(&mut d, 2, opts, c);
            d.windows()
        };
        assert_eq!(order(&left, InsertOptions::default()), [w(2), w(1)]);
        assert_eq!(order(&right, InsertOptions::default()), [w(1), w(2)]);
        assert_eq!(order(&right, pointed(50.0, 300.0)), [w(1), w(2)]);
        assert_eq!(order(&left, pointed(950.0, 300.0)), [w(2), w(1)]);
        assert_eq!(order(&CFG, pointed(50.0, 300.0)), [w(2), w(1)]);
        assert_eq!(order(&CFG, pointed(950.0, 300.0)), [w(1), w(2)]);
        let moved = InsertOptions {
            has_focal: true,
            ..pointed(50.0, 300.0)
        };
        assert_eq!(order(&right, moved), [w(2), w(1)]);
        let dragged = InsertOptions {
            is_drag: true,
            ..pointed(950.0, 300.0)
        };
        assert_eq!(order(&left, dragged), [w(1), w(2)]);
    }

    #[test]
    fn the_default_ratio_goes_to_the_first_part_or_the_window_split() {
        let ratio = |r: f64, bias, force| {
            let c = cfg(|c| {
                c.default_split_ratio = r;
                c.split_bias = bias;
                c.force_split = force;
            });
            root(&two(&c)).1
        };
        use ForceSplit::{Left, Right};
        use SplitBias::{Current, Directional};
        assert_eq!(ratio(1.5, Directional, Right), 0.75);
        assert_eq!(ratio(1.5, Directional, Left), 0.75);
        assert_eq!(ratio(1.5, Current, Right), 0.75);
        // The window split keeps its share in the second part.
        assert_eq!(ratio(1.5, Current, Left), 0.25);
        assert_eq!(ratio(2.5, Directional, Right), 0.95);
        assert_eq!(ratio(0.0, Directional, Right), 0.05);
        assert_eq!(ratio(0.0, Current, Left), 0.95);
        let c = cfg(|c| c.default_split_ratio = 1.5);
        assert_eq!(laid(&two(&c), &c)[0].1, Rect::new(5.0, 5.0, 738.0, 590.0));
    }

    #[test]
    fn without_the_active_window_for_splits_the_pointer_picks_the_window() {
        let three = |c: &DwindleConfig| {
            let mut d = Dwindle::default();
            for id in 1..=3 {
                put(&mut d, id, InsertOptions::default(), c);
            }
            let opts = InsertOptions {
                near: Some(w(1)),
                ..pointed(700.0, 500.0)
            };
            put(&mut d, 4, opts, c);
            d.windows()
        };
        assert_eq!(three(&CFG), [w(1), w(4), w(2), w(3)]);
        // Left of the centre of 3, side by side: before it.
        let c = cfg(|c| c.use_active_for_splits = false);
        assert_eq!(three(&c), [w(1), w(2), w(4), w(3)]);
    }

    #[test]
    fn swapping_a_split_exchanges_its_parts_only() {
        let c = preserving();
        let mut d = two(&c);
        assert!(d.toggle_split(w(1), AREA, GAPS, &c));
        assert!(d.split_ratio(w(1), 0.6, true, AREA, GAPS, &c));
        assert!(d.swap_split(w(1)));
        assert_eq!(d.windows(), [w(2), w(1)]);
        assert_eq!(root(&d), (Some(true), 0.3));
        assert!(d.swap_split(w(1)));
        assert_eq!(d.windows(), [w(1), w(2)]);
        assert!(!d.swap_split(w(9)));
        let mut one = Dwindle::default();
        put(&mut one, 1, InsertOptions::default(), &c);
        assert!(!one.swap_split(w(1)));
        // Without preserved splits too.
        let mut d = two(&CFG);
        assert!(d.swap_split(w(2)));
        assert_eq!(laid(&d, &CFG), [(2, HALF_LEFT), (1, HALF_RIGHT)]);
    }

    #[test]
    fn rotating_a_split_turns_it_clockwise() {
        let c = preserving();
        let mut d = two(&c);
        // 1 | 2, a quarter turn: 1 over 2.
        assert!(d.rotate_split(w(1), 1, AREA, GAPS, &c));
        assert_eq!(laid(&d, &c), [(1, TOP), (2, BOTTOM)]);
        // Another: 2 | 1.
        assert!(d.rotate_split(w(1), 1, AREA, GAPS, &c));
        assert_eq!(laid(&d, &c), [(2, HALF_LEFT), (1, HALF_RIGHT)]);
        assert!(d.rotate_split(w(1), 2, AREA, GAPS, &c));
        assert_eq!(laid(&d, &c), [(1, HALF_LEFT), (2, HALF_RIGHT)]);
        // Three quarters from 1 | 2: 2 over 1.
        assert!(d.rotate_split(w(1), 3, AREA, GAPS, &c));
        assert_eq!(laid(&d, &c), [(2, TOP), (1, BOTTOM)]);
        assert!(!d.rotate_split(w(1), 0, AREA, GAPS, &c));
        assert!(!d.rotate_split(w(1), 4, AREA, GAPS, &c));
        assert!(!d.rotate_split(w(9), 1, AREA, GAPS, &c));
        // Without preserved splits, only the order of the parts changes.
        let mut d = two(&CFG);
        assert!(!d.rotate_split(w(1), 1, AREA, GAPS, &CFG));
        assert_eq!(laid(&d, &CFG), [(1, HALF_LEFT), (2, HALF_RIGHT)]);
        assert!(d.rotate_split(w(1), 3, AREA, GAPS, &CFG));
        assert_eq!(laid(&d, &CFG), [(2, HALF_LEFT), (1, HALF_RIGHT)]);
        assert!(d.rotate_split(w(1), 2, AREA, GAPS, &CFG));
        assert_eq!(laid(&d, &CFG), [(1, HALF_LEFT), (2, HALF_RIGHT)]);
    }

    #[test]
    fn a_split_ratio_moves_or_sets_the_split_within_its_bounds() {
        let mut d = two(&CFG);
        assert!(d.split_ratio(w(2), 0.2, false, AREA, GAPS, &CFG));
        assert_eq!(root(&d).1, 0.6);
        assert!(d.split_ratio(w(2), -0.4, false, AREA, GAPS, &CFG));
        assert!((root(&d).1 - 0.4).abs() < 1e-12);
        assert!(d.split_ratio(w(1), 1.5, true, AREA, GAPS, &CFG));
        assert_eq!(root(&d).1, 0.75);
        assert!(!d.split_ratio(w(1), 1.5, true, AREA, GAPS, &CFG), "already");
        assert!(d.split_ratio(w(1), 5.0, true, AREA, GAPS, &CFG));
        assert_eq!(root(&d).1, 0.95);
        assert!(
            !d.split_ratio(w(1), 0.2, false, AREA, GAPS, &CFG),
            "at the bound"
        );
        assert!(d.split_ratio(w(1), -5.0, false, AREA, GAPS, &CFG));
        assert_eq!(root(&d).1, 0.05);
        assert!(!d.split_ratio(w(1), f64::NAN, true, AREA, GAPS, &CFG));
        assert!(!d.split_ratio(w(9), 1.0, true, AREA, GAPS, &CFG));
        let mut one = Dwindle::default();
        put(&mut one, 1, InsertOptions::default(), &CFG);
        assert!(!one.split_ratio(w(1), 1.0, true, AREA, GAPS, &CFG));
    }

    #[test]
    fn moving_to_the_root_swaps_with_the_other_part_of_it() {
        // 1 | (2 over (3 | 4)).
        let deep = || {
            let mut d = Dwindle::default();
            for id in 1..=4 {
                put(&mut d, id, InsertOptions::default(), &CFG);
            }
            assert_eq!(d.windows(), [w(1), w(2), w(3), w(4)]);
            d
        };
        let mut d = deep();
        assert!(d.move_to_root(w(4), false, AREA, GAPS, &CFG));
        // 1 took the place of 4, and 4 stays on the side of the root it was on.
        assert_eq!(d.windows(), [w(2), w(3), w(1), w(4)]);
        let mut d = deep();
        assert!(d.move_to_root(w(4), true, AREA, GAPS, &CFG));
        assert_eq!(d.windows(), [w(4), w(2), w(3), w(1)]);
        for unstable in [false, true] {
            let mut d = deep();
            assert!(
                !d.move_to_root(w(1), unstable, AREA, GAPS, &CFG),
                "a part of the root"
            );
            assert_eq!(d.windows(), [w(1), w(2), w(3), w(4)]);
            assert!(!d.move_to_root(w(9), unstable, AREA, GAPS, &CFG));
        }
        let mut one = Dwindle::default();
        put(&mut one, 1, InsertOptions::default(), &CFG);
        assert!(!one.move_to_root(w(1), false, AREA, GAPS, &CFG));
        assert!(!Dwindle::default().move_to_root(w(1), false, AREA, GAPS, &CFG));
    }

    #[test]
    fn a_sibling_in_a_direction_is_a_single_window_across_the_split() {
        let mut d = Dwindle::default();
        for id in 1..=3 {
            put(&mut d, id, InsertOptions::default(), &CFG);
        }
        // 1 | (2 over 3).
        let sib = |id, dir| d.sibling_in_direction(w(id), dir, AREA, GAPS, &CFG);
        assert!(sib(2, Direction::Down));
        assert!(sib(3, Direction::Up));
        assert!(!sib(3, Direction::Down));
        assert!(!sib(3, Direction::Left), "not across its split");
        assert!(!sib(1, Direction::Right), "a split, not a window");
        assert!(!sib(9, Direction::Right));
        let d = two(&CFG);
        assert!(d.sibling_in_direction(w(2), Direction::Left, AREA, GAPS, &CFG));
        assert!(d.sibling_in_direction(w(1), Direction::Right, AREA, GAPS, &CFG));
        assert!(!d.sibling_in_direction(w(1), Direction::Left, AREA, GAPS, &CFG));
    }

    #[test]
    fn stacked_splits_resize_and_move_their_sides_up_and_down() {
        let c = preserving();
        let mut d = two(&c);
        assert!(d.toggle_split(w(1), AREA, GAPS, &c));
        // 1 over (2 | 3).
        put(
            &mut d,
            3,
            InsertOptions {
                near: Some(w(2)),
                ..InsertOptions::default()
            },
            &c,
        );
        assert_eq!(d.edge(w(1), AREA, GAPS, &c, Direction::Down), Some(295.0));
        assert_eq!(d.edge(w(2), AREA, GAPS, &c, Direction::Up), Some(305.0));
        assert_eq!(d.edge(w(2), AREA, GAPS, &c, Direction::Right), Some(495.0));
        assert_eq!(d.edge(w(1), AREA, GAPS, &c, Direction::Right), None);
        assert!(d.resize(w(3), AREA, GAPS, &c, 30.0, 30.0));
        assert_eq!(d.edge(w(1), AREA, GAPS, &c, Direction::Down), Some(325.0));
        assert_eq!(d.edge(w(3), AREA, GAPS, &c, Direction::Up), Some(335.0));
        assert_eq!(d.edge(w(2), AREA, GAPS, &c, Direction::Right), Some(525.0));
        // Only `dy` moves a stacked split.
        assert!(d.resize(w(1), AREA, GAPS, &c, 0.0, -30.0));
        assert!(!d.resize(w(1), AREA, GAPS, &c, 50.0, 0.0));
        assert!(d.set_edge(w(2), AREA, GAPS, &c, Direction::Up, 405.0));
        assert_eq!(d.edge(w(1), AREA, GAPS, &c, Direction::Down), Some(395.0));
        assert!(d.set_edge(w(1), AREA, GAPS, &c, Direction::Down, 195.0));
        assert_eq!(
            laid(&d, &c),
            [
                (1, Rect::new(5.0, 5.0, 990.0, 190.0)),
                (2, Rect::new(5.0, 205.0, 520.0, 390.0)),
                (3, Rect::new(535.0, 205.0, 460.0, 390.0)),
            ]
        );
        assert_eq!(root(&d).0, Some(true));
    }

    #[test]
    fn an_empty_area_leaves_the_orientations_alone() {
        let c = cfg(|c| c.split_width_multiplier = 2.0);
        let mut d = two(&c);
        assert_eq!(root(&d).0, Some(true));
        d.sync_splits(Rect::new(0.0, 0.0, 0.0, 0.0), GAPS, &CFG);
        d.sync_splits(Rect::new(0.0, 0.0, 8.0, 600.0), GAPS, &CFG);
        assert_eq!(root(&d).0, Some(true));
        d.sync_splits(AREA, GAPS, &CFG);
        assert_eq!(root(&d).0, Some(false));
    }

    #[test]
    fn splits_of_no_orientation_take_one_at_the_first_layout() {
        let shape = Shape::Split {
            ratio: 0.5,
            split_top: None,
            parts: Box::new([Shape::Window(w(1)), Shape::Window(w(2))]),
        };
        let c = preserving();
        let mut d = Dwindle::from_shape(&shape, |_| true);
        assert_eq!(laid(&d, &c), [(1, HALF_LEFT), (2, HALF_RIGHT)]);
        d.sync_splits(AREA, GAPS, &c);
        assert_eq!(root(&d).0, Some(false));
        let tall = Rect::new(0.0, 0.0, 600.0, 1000.0);
        d.sync_splits(tall, GAPS, &c);
        assert_eq!(root(&d).0, Some(false), "then preserved");
    }
}
