//! Focus that follows the mouse, as Hyprland's `input.follow_mouse` and the keys
//! around it decide (Hyprland 0767f6347, `CInputManager::mouseMoveUnified`).
//!
//! The platform reports each move of the pointer with no button held, and the window
//! WindowServer found under it; [`Hover`] decides which window, if any, to focus.

use crate::{event::WindowId, geometry::Point, geometry::Rect};
use std::time::{Duration, Instant};

/// `input.follow_mouse`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FollowMouse {
    /// 0: moving the pointer never focuses (but see [`FollowSettings::float_switch`]).
    Disabled,
    /// 1: the window under the pointer is focused.
    #[default]
    Follow,
    /// 2: as 0 here. In Hyprland the pointer's focus goes its own way and a click
    /// focuses; macOS has no focus of the pointer's, and a click focuses anyway.
    Detached,
    /// 3: nothing the pointer does focuses. A click still focuses on macOS.
    Separate,
}

impl FollowMouse {
    /// The mode of `input.follow_mouse`'s number; numbers out of [0, 3] (the config
    /// rejects them) follow.
    pub fn from_number(n: i64) -> Self {
        match n {
            0 => Self::Disabled,
            2 => Self::Detached,
            3 => Self::Separate,
            _ => Self::Follow,
        }
    }
}

/// The keys of `input` that decide what the pointer focuses. The defaults are
/// Hyprland's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowSettings {
    pub mode: FollowMouse,
    /// `follow_mouse_threshold`: how far (points) the pointer must go, in a motion
    /// without a pause of [`PAUSE`], before it focuses. With [`FollowMouse::Follow`]
    /// only.
    pub threshold: f64,
    /// `mouse_refocus`: false focuses only on going into another window, so a window
    /// the keyboard left the pointer over keeps the focus elsewhere until then.
    pub refocus: bool,
    /// `follow_mouse_shrink`: how far (points) in from its edges the pointer must be
    /// over a window that is not focused to focus it.
    pub shrink: f64,
    /// `float_switch_override_focus`, without [`FollowMouse::Follow`]: 1 focuses the
    /// window under the pointer when it goes between a tile and a floating window,
    /// 2 also between two floating windows, 0 never.
    pub float_switch: u8,
}

impl Default for FollowSettings {
    fn default() -> Self {
        Self {
            mode: FollowMouse::Follow,
            threshold: 0.0,
            refocus: true,
            shrink: 0.0,
            float_switch: 1,
        }
    }
}

impl FollowSettings {
    /// Whether moving the pointer can focus a window at all: only then do its moves
    /// need reporting.
    pub fn wants_moves(&self) -> bool {
        match self.mode {
            FollowMouse::Follow => true,
            FollowMouse::Disabled | FollowMouse::Detached => self.float_switch != 0,
            FollowMouse::Separate => false,
        }
    }
}

/// A pause in the pointer's motion this long starts counting the distance for
/// [`FollowSettings::threshold`] again.
pub const PAUSE: Duration = Duration::from_millis(500);

/// A window in scope under the pointer, or focused.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hovered {
    pub id: WindowId,
    pub floating: bool,
    pub frame: Rect,
}

/// What the pointer did so far, for deciding what its next move focuses.
#[derive(Debug, Default)]
pub struct Hover {
    settings: FollowSettings,
    /// The whole point the pointer was last at, and when it moved there.
    last: Option<((f64, f64), Instant)>,
    /// How far it went since its last pause.
    distance: f64,
    /// The window the pointer was last over that it could focus (Hyprland's
    /// `m_lastMouseFocus`).
    over: Option<WindowId>,
    /// The window last asked to be focused, and the focused window then. Until the
    /// focus changes from that, the window asked for counts as focused: the focus
    /// comes back from the app tens of milliseconds later.
    asked: Option<(WindowId, Option<WindowId>)>,
}

impl Hover {
    pub fn settings(&self) -> FollowSettings {
        self.settings
    }

    pub fn set_settings(&mut self, settings: FollowSettings) {
        self.settings = settings;
    }

    /// The pointer moved to `at` at `now`. Returns false when it is still in the
    /// same whole point: such a move decides nothing.
    pub fn moved(&mut self, at: Point, now: Instant) -> bool {
        let point = (at.x.floor(), at.y.floor());
        if self.last.is_some_and(|(p, _)| p == point) {
            return false;
        }
        self.distance = match self.last {
            Some(((x, y), then))
                if self.settings.mode == FollowMouse::Follow
                    && now.saturating_duration_since(then) < PAUSE =>
            {
                self.distance + (point.0 - x).hypot(point.1 - y)
            }
            _ => 0.0,
        };
        self.last = Some((point, now));
        true
    }

    /// `id` is being focused (by the pointer, a key or a drag) while `focused` is
    /// the focused window.
    pub fn focusing(&mut self, id: WindowId, focused: Option<WindowId>) {
        self.asked = Some((id, focused));
    }

    /// The focused window, as far as it is known: the one asked for, until the focus
    /// changes from what it was then. Once it has, the request is forgotten: a focus
    /// that later goes back to what it was then (Cmd-Tab) is not taken for it.
    pub fn focused(&mut self, focused: Option<WindowId>) -> Option<WindowId> {
        match self.asked {
            Some((id, then)) if then == focused => Some(id),
            _ => {
                self.asked = None;
                focused
            }
        }
    }

    /// Focusing `id` failed: it is not coming.
    pub fn failed(&mut self, id: WindowId) {
        if self.asked.is_some_and(|(a, _)| a == id) {
            self.asked = None;
        }
    }

    /// The window to focus with the pointer at `at` (after [`Hover::moved`] said it
    /// moved): `under` is the window in scope under it, if that is what is under it.
    /// `focused` is the focused window, the one a popup key belongs to
    /// ([`World::focused_toplevel`](crate::World::focused_toplevel)): focusing that
    /// one under the pointer would close the popup. `floating` tells whether a window
    /// in scope floats (`None` for one out of scope).
    pub fn decide(
        &mut self,
        at: Point,
        under: Option<Hovered>,
        focused: Option<WindowId>,
        floating: impl Fn(WindowId) -> Option<bool>,
    ) -> Option<WindowId> {
        let s = self.settings;
        let current = self.focused(focused);
        let w = under.filter(|w| {
            s.shrink <= 0.0 || Some(w.id) == current || inset(w.frame, s.shrink).contains(at)
        })?;
        let pick = match s.mode {
            FollowMouse::Follow => {
                if !s.refocus && self.over == Some(w.id) {
                    return None;
                }
                self.over = Some(w.id);
                (current != Some(w.id) && self.distance > s.threshold).then_some(w.id)
            }
            FollowMouse::Disabled | FollowMouse::Detached => current
                .filter(|&c| c != w.id)
                .and_then(floating)
                .filter(|&was| {
                    (w.floating && s.float_switch == 2)
                        || (was != w.floating && s.float_switch != 0)
                })
                .map(|_| w.id),
            FollowMouse::Separate => None,
        };
        if let Some(id) = pick {
            self.focusing(id, focused);
        }
        pick
    }
}

/// `r` with `by` taken off each side; empty (containing nothing) if that is more
/// than it has.
fn inset(r: Rect, by: f64) -> Rect {
    Rect::new(
        r.origin.x + by,
        r.origin.y + by,
        (r.size.width - 2.0 * by).max(0.0),
        (r.size.height - 2.0 * by).max(0.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: WindowId = WindowId(1);
    const B: WindowId = WindowId(2);
    const F: WindowId = WindowId(3);

    fn tile(id: WindowId, x: f64) -> Hovered {
        Hovered {
            id,
            floating: false,
            frame: Rect::new(x, 0.0, 100.0, 100.0),
        }
    }

    fn float(id: WindowId) -> Hovered {
        Hovered {
            id,
            floating: true,
            frame: Rect::new(20.0, 20.0, 50.0, 50.0),
        }
    }

    fn floats(id: WindowId) -> Option<bool> {
        Some(id == F)
    }

    /// Moves the pointer along `path` (1 ms apart from `start`), and decides at the
    /// last point.
    fn go(
        hover: &mut Hover,
        start: Instant,
        path: &[(f64, f64)],
        under: Option<Hovered>,
        focused: Option<WindowId>,
    ) -> Option<WindowId> {
        let mut moved = false;
        for (i, &(x, y)) in path.iter().enumerate() {
            moved |= hover.moved(Point { x, y }, start + Duration::from_millis(i as u64));
        }
        let &(x, y) = path.last().unwrap();
        moved
            .then(|| hover.decide(Point { x, y }, under, focused, floats))
            .flatten()
    }

    #[test]
    fn the_window_under_the_pointer_is_focused_once_it_moves() {
        let mut h = Hover::default();
        let t = Instant::now();
        // The first move after a pause has gone no distance yet.
        assert_eq!(
            go(&mut h, t, &[(150.0, 50.0)], Some(tile(B, 100.0)), Some(A)),
            None
        );
        assert_eq!(
            go(&mut h, t, &[(151.0, 50.0)], Some(tile(B, 100.0)), Some(A)),
            Some(B)
        );
        // B counts as focused until the focus changes, so it is not asked again.
        assert_eq!(
            go(&mut h, t, &[(152.0, 50.0)], Some(tile(B, 100.0)), Some(A)),
            None
        );
        // Over nothing in scope, nothing is focused.
        assert_eq!(go(&mut h, t, &[(153.0, 50.0)], None, Some(B)), None);
        // Within a whole point, nothing is decided.
        assert_eq!(
            go(
                &mut h,
                t,
                &[(50.5, 50.0), (50.9, 50.2)],
                Some(tile(A, 0.0)),
                Some(B)
            ),
            Some(A)
        );
        assert!(!h.moved(Point { x: 50.1, y: 50.7 }, t));
    }

    /// A focus asked for counts only until the focus changes: when it comes back to
    /// what it was (the user switched back), the window under the pointer is
    /// focused again. So it is after a failure.
    #[test]
    fn a_focus_asked_for_is_forgotten_once_the_focus_moves_on_or_fails() {
        let mut h = Hover::default();
        let t = Instant::now();
        go(&mut h, t, &[(150.0, 50.0)], Some(tile(B, 100.0)), Some(A));
        assert_eq!(
            go(&mut h, t, &[(151.0, 50.0)], Some(tile(B, 100.0)), Some(A)),
            Some(B)
        );
        // B came, then the user went back to A.
        assert_eq!(
            go(&mut h, t, &[(152.0, 50.0)], Some(tile(B, 100.0)), Some(B)),
            None
        );
        assert_eq!(
            go(&mut h, t, &[(153.0, 50.0)], Some(tile(B, 100.0)), Some(A)),
            Some(B)
        );
        h.failed(B);
        assert_eq!(
            go(&mut h, t, &[(154.0, 50.0)], Some(tile(B, 100.0)), Some(A)),
            Some(B)
        );
    }

    #[test]
    fn mouse_refocus_off_waits_for_the_pointer_to_go_into_another_window() {
        for refocus in [true, false] {
            let mut h = Hover::default();
            h.set_settings(FollowSettings {
                refocus,
                ..FollowSettings::default()
            });
            let t = Instant::now();
            assert_eq!(
                go(
                    &mut h,
                    t,
                    &[(10.0, 10.0), (11.0, 10.0)],
                    Some(tile(A, 0.0)),
                    Some(A)
                ),
                None
            );
            // A key focused B; the pointer is still over A.
            h.focusing(B, Some(A));
            let again = go(&mut h, t, &[(12.0, 10.0)], Some(tile(A, 0.0)), Some(B));
            assert_eq!(again, refocus.then_some(A), "refocus {refocus}");
            // Into B and back into A focuses A either way.
            go(&mut h, t, &[(150.0, 10.0)], Some(tile(B, 100.0)), Some(B));
            assert_eq!(
                go(&mut h, t, &[(13.0, 10.0)], Some(tile(A, 0.0)), Some(B)),
                Some(A)
            );
        }
    }

    #[test]
    fn the_threshold_counts_the_distance_since_the_last_pause() {
        let mut h = Hover::default();
        h.set_settings(FollowSettings {
            threshold: 10.0,
            ..FollowSettings::default()
        });
        let t = Instant::now();
        assert_eq!(
            go(
                &mut h,
                t,
                &[(0.0, 0.0), (6.0, 0.0)],
                Some(tile(A, 0.0)),
                Some(B)
            ),
            None
        );
        assert_eq!(
            go(
                &mut h,
                t,
                &[(0.0, 0.0), (6.0, 0.0), (11.0, 0.0)],
                Some(tile(A, 0.0)),
                Some(B)
            ),
            Some(A)
        );
        // After a pause it counts from zero again.
        let later = t + PAUSE * 2;
        assert_eq!(
            go(
                &mut h,
                later,
                &[(150.0, 0.0), (155.0, 0.0)],
                Some(tile(B, 100.0)),
                Some(A)
            ),
            None
        );
    }

    #[test]
    fn shrink_keeps_the_edges_of_windows_not_focused_from_focusing() {
        let mut h = Hover::default();
        h.set_settings(FollowSettings {
            shrink: 10.0,
            ..FollowSettings::default()
        });
        let t = Instant::now();
        assert_eq!(
            go(
                &mut h,
                t,
                &[(103.0, 50.0), (105.0, 50.0)],
                Some(tile(B, 100.0)),
                Some(A)
            ),
            None
        );
        assert_eq!(
            go(&mut h, t, &[(111.0, 50.0)], Some(tile(B, 100.0)), Some(A)),
            Some(B)
        );
    }

    #[test]
    fn without_following_only_going_between_tiles_and_floating_windows_focuses() {
        for (mode, float_switch, tile_to_float, float_to_float) in [
            (FollowMouse::Disabled, 1, true, false),
            (FollowMouse::Detached, 2, true, true),
            (FollowMouse::Disabled, 0, false, false),
            (FollowMouse::Separate, 2, false, false),
        ] {
            let mut h = Hover::default();
            h.set_settings(FollowSettings {
                mode,
                float_switch,
                ..FollowSettings::default()
            });
            let t = Instant::now();
            let what = format!("{mode:?} {float_switch}");
            assert_eq!(
                go(
                    &mut h,
                    t,
                    &[(150.0, 50.0), (151.0, 50.0)],
                    Some(tile(B, 100.0)),
                    Some(A)
                ),
                None,
                "{what}"
            );
            assert_eq!(
                go(&mut h, t, &[(30.0, 30.0)], Some(float(F)), Some(A)),
                tile_to_float.then_some(F),
                "{what}"
            );
            let g = Hovered {
                id: WindowId(4),
                ..float(F)
            };
            let floats_too = |id| Some(id == F || id == g.id);
            h.moved(Point { x: 31.0, y: 30.0 }, t);
            assert_eq!(
                h.decide(Point { x: 31.0, y: 30.0 }, Some(g), Some(F), floats_too),
                float_to_float.then_some(g.id),
                "{what}"
            );
        }
        assert!(
            !FollowSettings {
                mode: FollowMouse::Disabled,
                float_switch: 0,
                ..FollowSettings::default()
            }
            .wants_moves()
        );
        assert!(
            !FollowSettings {
                mode: FollowMouse::Separate,
                ..FollowSettings::default()
            }
            .wants_moves()
        );
        assert!(
            FollowSettings {
                mode: FollowMouse::Detached,
                ..FollowSettings::default()
            }
            .wants_moves()
        );
    }
}
