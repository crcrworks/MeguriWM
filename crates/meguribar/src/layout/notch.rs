//! Panel placement, notch span, and reserve math (`docs/design/bar.md` §3.2, §3.3).
//!
//! Pure functions over [`MonitorInfo`] so every case is testable with
//! synthetic geometry (virtual displays have no notch).

use meguri_ipc::{InsetsDto, ReserveAnchor, ReserveEntryDto};

use crate::model::{BarAnchor, BarConfig, BarPosition, MonitorInfo, NotchMode, Rect};

/// Frame the base edge of the panel is measured from.
fn anchor_frame(monitor: &MonitorInfo, config: &BarConfig) -> Rect {
    match config.anchor {
        BarAnchor::Visible => monitor.visible,
        BarAnchor::Screen => monitor.bounds,
    }
}

/// Whether `[y, y + h)` overlaps the physical notch band
/// `[bounds.y, bounds.y + safe_top)` of a top bar.
fn overlaps_notch(monitor: &MonitorInfo, config: &BarConfig, y: f64, h: f64) -> bool {
    config.position == BarPosition::Top
        && monitor.notch.is_some()
        && monitor.safe_top > 0.0
        && y < monitor.bounds.y + monitor.safe_top
        && y + h > monitor.bounds.y
}

/// A top bar on a display with a notch band.
fn has_notch_band(monitor: &MonitorInfo, config: &BarConfig) -> bool {
    config.position == BarPosition::Top && monitor.notch.is_some() && monitor.safe_top > 0.0
}

/// Panel frame in global top-left points.
pub fn panel_frame(monitor: &MonitorInfo, config: &BarConfig) -> Rect {
    let base = anchor_frame(monitor, config);
    let m = config.margin;
    let h = config.height.max(0.0);
    let x = base.x + m.left;
    let w = (base.w - m.left - m.right).max(0.0);
    let y = match config.position {
        // `Below` measures `margin.top` from the notch band's bottom (or the
        // base edge, if that is lower), so the panel moves smoothly with
        // `margin.top` instead of jumping back up once the margin alone
        // would clear the band.
        BarPosition::Top
            if config.notch_mode == NotchMode::Below && has_notch_band(monitor, config) =>
        {
            base.y.max(monitor.bounds.y + monitor.safe_top) + m.top
        }
        BarPosition::Top => base.y + m.top,
        BarPosition::Bottom => base.bottom() - m.bottom - h,
    };
    Rect::new(x, y, w, h)
}

/// Notch span `(x0, x1)` in panel-local X, only when `notch_mode == Split`
/// and the panel actually overlaps the notch band.
///
/// Derived from the aux areas rather than the panel's own margins, so a
/// non-zero `margin.left` / `margin.right` never shifts the span into the
/// notch.
pub fn panel_local_notch(
    monitor: &MonitorInfo,
    panel: Rect,
    config: &BarConfig,
) -> Option<(f64, f64)> {
    if config.notch_mode != NotchMode::Split || !overlaps_notch(monitor, config, panel.y, panel.h) {
        return None;
    }
    let x0 = (monitor.bounds.x + monitor.aux_top_left_width - panel.x).clamp(0.0, panel.w);
    let x1 = (monitor.bounds.right() - monitor.aux_top_right_width - panel.x).clamp(0.0, panel.w);
    (x1 > x0).then_some((x0, x1))
}

/// `reserve.set` entry for one monitor, or `None` when `reserve` is off.
///
/// The inset runs from the anchor edge to the panel's far side plus the far
/// margin, so `NotchMode::Below` automatically includes `safe_top`.
pub fn reserve_entry(monitor: &MonitorInfo, config: &BarConfig) -> Option<ReserveEntryDto> {
    if !config.reserve {
        return None;
    }
    let panel = panel_frame(monitor, config);
    let (anchor, edge) = match config.anchor {
        BarAnchor::Visible => (ReserveAnchor::Visible, monitor.visible),
        BarAnchor::Screen => (ReserveAnchor::Bounds, monitor.bounds),
    };
    let mut insets = InsetsDto {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };
    match config.position {
        BarPosition::Top => {
            insets.top = (panel.bottom() - edge.y + config.margin.bottom).max(0.0);
        }
        BarPosition::Bottom => {
            insets.bottom = (edge.bottom() - panel.y + config.margin.top).max(0.0);
        }
    }
    Some(ReserveEntryDto {
        monitor: monitor.uuid.clone(),
        anchor,
        insets,
    })
}

pub fn build_reserve_entries(monitors: &[MonitorInfo], config: &BarConfig) -> Vec<ReserveEntryDto> {
    monitors
        .iter()
        .filter_map(|m| reserve_entry(m, config))
        .collect()
}
