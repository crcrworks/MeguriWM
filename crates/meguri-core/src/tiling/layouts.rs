//! What lays out the tiles of one workspace: a dwindle tree or a scrolling tape.

use crate::event::WindowId;
use crate::geometry::Rect;
use crate::layout::{Dwindle, DwindleConfig, Gaps, InsertOptions, LayoutKind};
use crate::scrolling::{FocusTrigger, Scrolling, ScrollingConfig};
use crate::session::SavedLayout;

#[derive(Clone, Debug, PartialEq)]
pub enum WorkspaceLayout {
    Dwindle(Dwindle),
    Scrolling(Scrolling),
}

impl Default for WorkspaceLayout {
    fn default() -> Self {
        Self::Dwindle(Dwindle::default())
    }
}

impl WorkspaceLayout {
    pub fn new(kind: LayoutKind) -> Self {
        match kind {
            LayoutKind::Dwindle => Self::Dwindle(Dwindle::default()),
            LayoutKind::Scrolling => Self::Scrolling(Scrolling::new()),
        }
    }

    pub fn kind(&self) -> LayoutKind {
        match self {
            Self::Dwindle(_) => LayoutKind::Dwindle,
            Self::Scrolling(_) => LayoutKind::Scrolling,
        }
    }

    /// No tile in it.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Dwindle(d) => d.is_empty(),
            Self::Scrolling(s) => s.is_empty(),
        }
    }

    /// Nothing to keep: no tile, and no window away to come back to its place.
    pub(super) fn is_vacant(&self) -> bool {
        match self {
            Self::Dwindle(d) => d.is_empty(),
            Self::Scrolling(s) => s.is_empty() && s.away_slots().is_empty(),
        }
    }

    /// In layout order: dwindle's leaves, the tape column by column.
    pub fn windows(&self) -> Vec<WindowId> {
        match self {
            Self::Dwindle(d) => d.windows(),
            Self::Scrolling(s) => s.windows().collect(),
        }
    }

    pub fn contains(&self, id: WindowId) -> bool {
        match self {
            Self::Dwindle(d) => d.contains(id),
            Self::Scrolling(s) => s.contains(id),
        }
    }

    /// The window to focus coming to the workspace when none was focused there: the
    /// first leaf, the active window of the tape.
    pub fn first(&self) -> Option<WindowId> {
        match self {
            Self::Dwindle(d) => d.windows().first().copied(),
            Self::Scrolling(s) => s.active_window(),
        }
    }

    /// `new` takes the place of `old`, all else kept. False when `old` is not in
    /// the layout or `new` is.
    pub fn replace(&mut self, old: WindowId, new: WindowId) -> bool {
        match self {
            Self::Dwindle(d) => d.replace(old, new),
            Self::Scrolling(s) => s.replace(old, new),
        }
    }

    pub fn dwindle(&self) -> Option<&Dwindle> {
        match self {
            Self::Dwindle(d) => Some(d),
            Self::Scrolling(_) => None,
        }
    }

    pub fn dwindle_mut(&mut self) -> Option<&mut Dwindle> {
        match self {
            Self::Dwindle(d) => Some(d),
            Self::Scrolling(_) => None,
        }
    }

    pub fn scrolling(&self) -> Option<&Scrolling> {
        match self {
            Self::Scrolling(s) => Some(s),
            Self::Dwindle(_) => None,
        }
    }

    pub fn scrolling_mut(&mut self) -> Option<&mut Scrolling> {
        match self {
            Self::Scrolling(s) => Some(s),
            Self::Dwindle(_) => None,
        }
    }

    /// Where every tile can be reached on `area`, border not taken off: dwindle's
    /// layout, the tape with each column inside the work area ([`Scrolling::rest_frames`]).
    pub fn rest_frames(
        &self,
        area: Rect,
        gaps: Gaps,
        dwindle: &DwindleConfig,
        scrolling: &ScrollingConfig,
        out: &mut Vec<(WindowId, Rect)>,
    ) {
        match self {
            Self::Dwindle(d) => d.layout(area, gaps, dwindle, out),
            Self::Scrolling(s) => s.rest_frames(area, gaps, scrolling, out),
        }
    }

    /// None for an empty tree.
    pub fn save(&self) -> Option<SavedLayout> {
        match self {
            Self::Dwindle(d) => d.shape().map(SavedLayout::Dwindle),
            Self::Scrolling(s) if s.is_empty() => None,
            Self::Scrolling(s) => Some(SavedLayout::Scrolling(s.save())),
        }
    }

    /// The same windows in a layout of `kind`: a tree's leaves as columns of one
    /// window each, in order, `active` the active one; a tape's windows inserted
    /// into a tree in order.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn migrated(
        &self,
        kind: LayoutKind,
        active: Option<WindowId>,
        area: Rect,
        gaps: Gaps,
        dwindle: &DwindleConfig,
        scrolling: &ScrollingConfig,
    ) -> Self {
        let windows = self.windows();
        match kind {
            LayoutKind::Scrolling => {
                let mut s = Scrolling::new();
                for &id in &windows {
                    s.append(id, scrolling.column_width);
                }
                let active = active
                    .filter(|a| windows.contains(a))
                    .or(windows.first().copied());
                if let Some(a) = active {
                    s.focus_window(a, FocusTrigger::Hard, area, gaps, scrolling);
                }
                Self::Scrolling(s)
            }
            LayoutKind::Dwindle => {
                let mut d = Dwindle::default();
                for id in windows {
                    d.insert(id, InsertOptions::default(), area, gaps, dwindle);
                }
                Self::Dwindle(d)
            }
        }
    }
}
