//! Pointer state that `BarRootView` drives (`docs/design/bar.md` §5.4).
//!
//! Pure Rust so hover and scroll behavior is testable without AppKit.

use crate::layout::{HitEntry, HitMap};
use crate::model::{InputEvent, Modifiers};

/// The node the pointer is over, keyed by `(widget_id, node_key)`.
///
/// `generation` is refreshed in place on re-render: Lua resolves handlers by
/// `node_key`, so a newer generation of the same node is still the same node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverTarget {
    pub widget_id: u64,
    pub generation: u64,
    pub node_key: String,
    /// The node has an `on_hover` handler (otherwise it only has a hover style).
    pub wants_callback: bool,
}

impl HoverTarget {
    fn from_entry(e: &HitEntry) -> Self {
        Self {
            widget_id: e.widget_id,
            generation: e.generation,
            node_key: e.node_key.clone(),
            wants_callback: e.interactive.hover,
        }
    }

    fn same_node(&self, other: &Self) -> bool {
        self.widget_id == other.widget_id && self.node_key == other.node_key
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoverDelta {
    /// The hovered node changed, so `base_style ⊕ hover_style` must be re-applied.
    pub visual_changed: bool,
    /// `on_hover` notifications: exit for the old node, then enter for the new one.
    pub events: Vec<InputEvent>,
}

#[derive(Debug, Clone)]
pub struct HoverTracker {
    monitor_uuid: String,
    /// Panel-local, top-left origin. `None` while the pointer is outside the panel.
    last_pointer: Option<(f64, f64)>,
    current: Option<HoverTarget>,
}

impl HoverTracker {
    pub fn new(monitor_uuid: impl Into<String>) -> Self {
        Self {
            monitor_uuid: monitor_uuid.into(),
            last_pointer: None,
            current: None,
        }
    }

    pub fn last_pointer(&self) -> Option<(f64, f64)> {
        self.last_pointer
    }

    pub fn current(&self) -> Option<&HoverTarget> {
        self.current.as_ref()
    }

    /// `(widget_id, node_key)` of the node whose hover style is active.
    pub fn hovered_node(&self) -> Option<(u64, String)> {
        self.current
            .as_ref()
            .map(|t| (t.widget_id, t.node_key.clone()))
    }

    pub fn on_pointer_move(&mut self, x: f64, y: f64, hit_map: &HitMap) -> HoverDelta {
        self.last_pointer = Some((x, y));
        let next = hit_map.hit_hover(x, y).map(HoverTarget::from_entry);
        self.transition(next)
    }

    /// Replaces the last pointer position without re-testing (the next
    /// [`Self::retest`] uses it).
    pub fn set_pointer(&mut self, pointer: Option<(f64, f64)>) {
        self.last_pointer = pointer;
    }

    pub fn on_pointer_exit(&mut self) -> HoverDelta {
        self.last_pointer = None;
        self.transition(None)
    }

    /// Re-hit-tests the last pointer position against a new layout, so a
    /// stationary pointer follows nodes that moved, appeared, or vanished.
    pub fn retest(&mut self, hit_map: &HitMap) -> HoverDelta {
        let next = self
            .last_pointer
            .and_then(|(x, y)| hit_map.hit_hover(x, y))
            .map(HoverTarget::from_entry);
        self.transition(next)
    }

    fn transition(&mut self, next: Option<HoverTarget>) -> HoverDelta {
        let mut delta = HoverDelta::default();
        match (self.current.as_mut(), next) {
            (Some(cur), Some(next)) if cur.same_node(&next) => {
                // Same node: a handler added by a re-render gets an enter now;
                // a removed handler has nothing left to notify.
                if next.wants_callback && !cur.wants_callback {
                    delta
                        .events
                        .push(hover_event(&self.monitor_uuid, &next, true));
                }
                *cur = next;
            }
            (_, next) => {
                let old = self.current.take();
                delta.visual_changed = old.is_some() || next.is_some();
                if let Some(old) = old
                    && old.wants_callback
                {
                    delta
                        .events
                        .push(hover_event(&self.monitor_uuid, &old, false));
                }
                if let Some(new) = &next
                    && new.wants_callback
                {
                    delta
                        .events
                        .push(hover_event(&self.monitor_uuid, new, true));
                }
                self.current = next;
            }
        }
        delta
    }
}

fn hover_event(monitor_uuid: &str, t: &HoverTarget, entered: bool) -> InputEvent {
    InputEvent::Hover {
        monitor_uuid: monitor_uuid.to_owned(),
        widget_id: t.widget_id,
        generation: t.generation,
        node_key: t.node_key.clone(),
        entered,
    }
}

/// Gesture phase of a scroll event (`NSEvent.phase`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScrollPhase {
    /// Mouse wheels and momentum events carry no gesture phase.
    #[default]
    None,
    Began,
    Changed,
    Ended,
}

/// One `scrollWheel:` event, decoupled from `NSEvent`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollInput {
    pub delta_x: f64,
    pub delta_y: f64,
    /// `hasPreciseScrollingDeltas` (trackpad / Magic Mouse).
    pub precise: bool,
    pub phase: ScrollPhase,
    /// `momentumPhase != None`: inertia after the fingers left the trackpad.
    pub momentum: bool,
    /// `isDirectionInvertedFromDevice` ("natural" scrolling).
    pub inverted: bool,
    pub modifiers: Modifiers,
}

impl ScrollInput {
    /// Vertical delta, or the horizontal one when only that moved
    /// (Shift + wheel, sideways swipes). Left counts as up.
    fn delta(&self) -> f64 {
        if self.delta_y != 0.0 {
            self.delta_y
        } else {
            -self.delta_x
        }
    }
}

/// Turns continuous trackpad deltas into discrete `steps` per node.
#[derive(Debug, Clone)]
pub struct ScrollAccumulator {
    monitor_uuid: String,
    threshold: f64,
    momentum: bool,
    target: Option<(u64, String)>,
    accum: f64,
}

impl ScrollAccumulator {
    pub fn new(monitor_uuid: impl Into<String>, threshold: f64, momentum: bool) -> Self {
        Self {
            monitor_uuid: monitor_uuid.into(),
            threshold: sanitize_threshold(threshold),
            momentum,
            target: None,
            accum: 0.0,
        }
    }

    pub fn set_config(&mut self, threshold: f64, momentum: bool) {
        self.threshold = sanitize_threshold(threshold);
        self.momentum = momentum;
        self.reset();
    }

    pub fn threshold(&self) -> f64 {
        self.threshold
    }

    pub fn accumulated(&self) -> f64 {
        self.accum
    }

    pub fn reset(&mut self) {
        self.target = None;
        self.accum = 0.0;
    }

    /// Feeds one event for the node under the pointer (`hit_scroll`).
    /// Returns a `Scroll` event once at least one whole step is reached.
    pub fn feed(&mut self, entry: Option<&HitEntry>, input: &ScrollInput) -> Option<InputEvent> {
        let Some(entry) = entry else {
            self.reset();
            return None;
        };
        let key = (entry.widget_id, entry.node_key.as_str());
        if self.target.as_ref().map(|(w, k)| (*w, k.as_str())) != Some(key) {
            self.target = Some((entry.widget_id, entry.node_key.clone()));
            self.accum = 0.0;
        }
        if input.phase == ScrollPhase::Began {
            self.accum = 0.0;
        }
        if input.momentum && !(self.momentum || entry.interactive.scroll_momentum) {
            return None;
        }

        let delta = input.delta();
        let steps = if input.precise {
            self.accum += delta;
            let whole = (self.accum / self.threshold).trunc();
            self.accum -= whole * self.threshold;
            whole as i32
        } else {
            self.accum = 0.0;
            wheel_steps(delta)
        };
        if input.phase == ScrollPhase::Ended {
            self.accum = 0.0;
        }

        (steps != 0).then(|| InputEvent::Scroll {
            monitor_uuid: self.monitor_uuid.clone(),
            widget_id: entry.widget_id,
            generation: entry.generation,
            node_key: entry.node_key.clone(),
            steps,
            inverted: input.inverted,
            modifiers: input.modifiers,
        })
    }
}

fn sanitize_threshold(t: f64) -> f64 {
    if t.is_finite() && t > 0.0 { t } else { 20.0 }
}

/// A wheel tick is one step even when the line delta is fractional.
fn wheel_steps(delta: f64) -> i32 {
    if delta == 0.0 || !delta.is_finite() {
        0
    } else if delta.abs() < 1.0 {
        delta.signum() as i32
    } else {
        delta.round() as i32
    }
}
