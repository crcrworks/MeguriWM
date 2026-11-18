//! How a workspace switch animates, as Hyprland's `workspaces` animations do
//! (`src/animation/WorkspaceAnimationController.cpp`, `startAnimation`, and
//! `CMonitor::changeWorkspace` in `src/output/Monitor.cpp`): the workspace shown
//! before slides out and the one shown now slides in, each over its own animation
//! (`workspacesOut` and `workspacesIn`). Hyprland moves a whole workspace by an offset
//! and fades it with an alpha; MeguriWM gives each of its windows that offset and
//! alpha ([`Slide`]).
//!
//! The style is the workspace rule's `animation` of the workspace shown, else each
//! leaf's own style. The empty style, Hyprland's default, slides across:
//!
//! | style | what moves |
//! |---|---|
//! | `slide`, and any other | across, by the display's width plus `general:gaps_workspaces` |
//! | `slidevert` | up or down, by its height plus the gap |
//! | `fade` | nothing: the alpha only |
//! | `slidefade`, `slidefadevert` | across, or up or down, by the display's size alone, and the alpha |
//!
//! A style may end in a percentage of that distance (`slide 20%`), and a second word
//! may set the direction (`slide top`, `bottom`, `left`, `right`).
//!
//! Nothing here touches a window.

use crate::animation::Animation;
use crate::geometry::{Point, Size};
use crate::rule::{self, Facts, StyleRule};

/// One leaf of the tree (`workspacesIn` or `workspacesOut`) as it is set.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
    pub animation: Animation,
    pub style: String,
}

/// What animates a switch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// `None` for a leaf disabled: its windows are placed at once.
    pub incoming: Option<Leaf>,
    pub outgoing: Option<Leaf>,
    /// A special workspace opening and closing (`specialWorkspaceIn` and
    /// `specialWorkspaceOut`).
    pub special_in: Option<Leaf>,
    pub special_out: Option<Leaf>,
    /// `general:gaps_workspaces`.
    pub gap: f64,
    /// `animations:workspace_wraparound`.
    pub wraparound: bool,
    /// The enabled workspace rules that set an `animation` style, in order.
    pub rules: Vec<StyleRule>,
}

/// How one window of a switch moves: from `offset` to its place when it comes in,
/// from where it is by `offset` when it goes out; with `fade`, its alpha goes from 0
/// to 1 coming in and from 1 to 0 going out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slide {
    pub animation: Animation,
    pub offset: Point,
    pub fade: bool,
    pub incoming: bool,
}

impl Slide {
    /// Whether it changes anything on screen.
    pub fn shows(&self) -> bool {
        self.fade || self.offset.x != 0.0 || self.offset.y != 0.0
    }
}

impl Settings {
    /// The slides of a switch from workspace `from` to `to` on a display of `size`:
    /// for the windows coming in, and for those going out. `to` is described by
    /// `facts` (for the rules), and `existing` are the numbers of the workspaces of
    /// its Space that exist: shown, or with windows.
    pub fn slides(
        &self,
        from: u8,
        to: u8,
        size: Size,
        facts: &Facts,
        existing: impl IntoIterator<Item = u8>,
    ) -> (Option<Slide>, Option<Slide>) {
        let left = toward_left(from, to, self.wraparound, existing);
        // The rule's style goes for both, as Hyprland passes it to both.
        let ruled = rule::style(&self.rules, facts);
        let slide = |leaf: &Option<Leaf>, incoming: bool| {
            leaf.as_ref().map(|l| {
                let (offset, fade) =
                    offset(ruled.unwrap_or(&l.style), incoming, left, size, self.gap);
                Slide {
                    animation: l.animation,
                    offset,
                    fade,
                    incoming,
                }
            })
        };
        (slide(&self.incoming, true), slide(&self.outgoing, false))
    }

    /// The slide of the windows of a special workspace that opens (`incoming`) or
    /// closes on a display of `size`, as Hyprland's `setSpecialWorkspace` starts it:
    /// one opening moves left (it comes in from the right, across by default), one
    /// closing moves right, and the numbered workspace under it stays. The style is
    /// that of the rules for `facts`, else the leaf's: for a special workspace closed
    /// for another, Hyprland gives the one opening, so `facts` describe that one.
    pub fn special(&self, incoming: bool, size: Size, facts: &Facts) -> Option<Slide> {
        let leaf = if incoming {
            &self.special_in
        } else {
            &self.special_out
        };
        let leaf = leaf.as_ref()?;
        let style = rule::style(&self.rules, facts).unwrap_or(&leaf.style);
        let (offset, fade) = offset(style, incoming, incoming, size, self.gap);
        Some(Slide {
            animation: leaf.animation,
            offset,
            fade,
            incoming,
        })
    }
}

/// Whether a switch from `from` to `to` moves things to the left (or up): toward a
/// higher number, unless `wraparound` is set and the two are the lowest and the
/// highest of the `existing` workspaces (Hyprland's `ANIMTOLEFT` and
/// `shouldWraparound`).
pub fn toward_left(
    from: u8,
    to: u8,
    wraparound: bool,
    existing: impl IntoIterator<Item = u8>,
) -> bool {
    let wraps = wraparound && {
        let (lowest, highest) = existing
            .into_iter()
            .chain([from, to])
            .fold((u8::MAX, u8::MIN), |(lo, hi), n| (lo.min(n), hi.max(n)));
        from.min(to) == lowest && from.max(to) == highest
    };
    wraps ^ (to > from)
}

/// Hyprland's `startAnimation` for one workspace: where its windows start from
/// (coming in) or end up (going out), relative to their place, and whether they fade.
pub fn offset(style: &str, incoming: bool, left: bool, size: Size, gap: f64) -> (Point, bool) {
    let mut left = left;
    let mut vertical = style.starts_with("slidevert") || style.starts_with("slidefadevert");
    // Split at each blank, as Hyprland's `CVarList(style, 0, 's')`: two blanks in a
    // row make an empty word.
    let words: Vec<&str> = style.split(is_blank).collect();
    if let Some(&second) = words.get(1) {
        match second {
            "top" => (left, vertical) = (false, true),
            "bottom" => (left, vertical) = (true, true),
            "left" => (left, vertical) = (false, false),
            "right" => (left, vertical) = (true, false),
            _ => {}
        }
    }
    let share = words
        .last()
        .and_then(|w| w.strip_suffix('%'))
        .and_then(leading_int)
        .map_or(1.0, |p| p as f64 / 100.0);
    // Coming in, from the side it moves away from; going out, toward it.
    let sign = if left == incoming { 1.0 } else { -1.0 };
    let along = |d: f64| {
        if vertical {
            Point {
                x: 0.0,
                y: sign * d,
            }
        } else {
            Point {
                x: sign * d,
                y: 0.0,
            }
        }
    };
    let extent = if vertical { size.height } else { size.width };
    if style.starts_with("slidefade") {
        (along(extent * share), true)
    } else if style == "fade" {
        (Point { x: 0.0, y: 0.0 }, true)
    } else {
        (along((extent + gap) * share), false)
    }
}

/// The integer at the start of `s`, as C++'s `std::stoi` reads it: an optional sign
/// and digits, after blanks; `None` without digits or beyond an `int` (where `stoi`
/// throws, and Hyprland keeps 100%).
pub fn leading_int(s: &str) -> Option<i32> {
    let s = s.trim_start_matches(is_blank);
    let signed = usize::from(s.starts_with(['+', '-']));
    let digits = s[signed..].bytes().take_while(u8::is_ascii_digit).count();
    s[..signed + digits].parse().ok()
}

/// A blank as C's `isspace` sees it in the "C" locale: Unicode's other spaces are not.
fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::Filter;
    use crate::tiling::Workspace as WorkspaceId;
    use std::time::Duration;

    const SIZE: Size = Size {
        width: 3440.0,
        height: 1440.0,
    };

    fn at(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    #[test]
    fn the_default_slides_the_new_workspace_in_from_the_side_of_higher_numbers() {
        // To a higher number: the new one comes from the right, the old goes left.
        assert_eq!(offset("", true, true, SIZE, 0.0), (at(3440.0, 0.0), false));
        assert_eq!(
            offset("", false, true, SIZE, 0.0),
            (at(-3440.0, 0.0), false)
        );
        // Back down: the other way.
        assert_eq!(
            offset("", true, false, SIZE, 0.0),
            (at(-3440.0, 0.0), false)
        );
        assert_eq!(
            offset("slide", false, false, SIZE, 0.0),
            (at(3440.0, 0.0), false)
        );
        // The gap between workspaces adds to the distance.
        assert_eq!(
            offset("slide", true, true, SIZE, 20.0),
            (at(3460.0, 0.0), false)
        );
    }

    #[test]
    fn styles_set_the_axis_the_share_the_direction_and_the_fade() {
        assert_eq!(
            offset("slidevert", true, true, SIZE, 10.0),
            (at(0.0, 1450.0), false)
        );
        assert_eq!(
            offset("slide 20%", true, true, SIZE, 0.0),
            (at(688.0, 0.0), false)
        );
        // `std::stoi` stops at the point.
        assert_eq!(
            offset("slide 50.9%", false, true, SIZE, 0.0),
            (at(-1720.0, 0.0), false)
        );
        assert_eq!(
            offset("slide x%", true, true, SIZE, 0.0),
            (at(3440.0, 0.0), false)
        );
        // A direction overrides the order of the numbers.
        assert_eq!(
            offset("slide top", true, true, SIZE, 0.0),
            (at(0.0, -1440.0), false)
        );
        assert_eq!(
            offset("slide bottom", false, false, SIZE, 0.0),
            (at(0.0, -1440.0), false)
        );
        assert_eq!(
            offset("slide left", true, true, SIZE, 0.0),
            (at(-3440.0, 0.0), false)
        );
        assert_eq!(
            offset("slide right", true, false, SIZE, 0.0),
            (at(3440.0, 0.0), false)
        );
        // Two blanks make an empty second word: no direction.
        assert_eq!(
            offset("slide  top", true, true, SIZE, 0.0),
            (at(3440.0, 0.0), false)
        );
        // A vertical tab is a blank to C; a no-break space is not.
        assert_eq!(
            offset("slide\x0Btop", true, true, SIZE, 0.0),
            (at(0.0, -1440.0), false)
        );
        assert_eq!(
            offset("slide\u{a0}top", true, true, SIZE, 0.0),
            (at(3440.0, 0.0), false)
        );
        // Beyond an `int`, `std::stoi` throws: the whole distance.
        assert_eq!(
            offset("slide 2147483648%", true, true, SIZE, 0.0),
            (at(3440.0, 0.0), false)
        );
        assert_eq!(offset("fade", true, true, SIZE, 0.0), (at(0.0, 0.0), true));
        // A fading slide goes by the display's size alone, without the gap.
        assert_eq!(
            offset("slidefade 20%", true, true, SIZE, 50.0),
            (at(688.0, 0.0), true)
        );
        assert_eq!(
            offset("slidefadevert", false, true, SIZE, 50.0),
            (at(0.0, -1440.0), true)
        );
    }

    #[test]
    fn integers_are_read_as_stoi_reads_them() {
        assert_eq!(leading_int(" \t\x0B-20x"), Some(-20));
        assert_eq!(leading_int("+7"), Some(7));
        assert_eq!(leading_int("-2147483648"), Some(i32::MIN));
        assert_eq!(leading_int("2147483648"), None);
        assert_eq!(leading_int("\u{a0}5"), None);
        assert_eq!(leading_int("-"), None);
        assert_eq!(leading_int(""), None);
    }

    #[test]
    fn wraparound_turns_the_slide_between_the_lowest_and_the_highest() {
        assert!(toward_left(1, 2, false, []));
        assert!(!toward_left(3, 1, false, [1, 2, 3]));
        // 1 and 5 are the ends of the existing workspaces.
        assert!(!toward_left(1, 5, true, [1, 3, 5]));
        assert!(toward_left(5, 1, true, [1, 3, 5]));
        assert!(toward_left(1, 3, true, [1, 3, 5]));
        // Only two: every switch is between the ends, as in Hyprland.
        assert!(!toward_left(1, 2, true, []));
    }

    #[test]
    fn a_rules_style_goes_for_both_and_a_disabled_leaf_places_at_once() {
        let animation = Animation {
            duration: Duration::from_millis(300),
            ..Animation::default()
        };
        let mut settings = Settings {
            incoming: Some(Leaf {
                animation,
                style: String::new(),
            }),
            outgoing: Some(Leaf {
                animation: Animation::default(),
                style: "slidevert".into(),
            }),
            ..Settings::default()
        };
        let facts = Facts {
            id: WorkspaceId::Number(2),
            tiled: 1,
            floating: 0,
            pinned: 0,
            monitor: None,
            screens: rule::Screens::default(),
        };
        let (incoming, outgoing) = settings.slides(1, 2, SIZE, &facts, [1, 2]);
        let (incoming, outgoing) = (incoming.unwrap(), outgoing.unwrap());
        assert_eq!(
            (incoming.offset, incoming.animation, incoming.incoming),
            (at(3440.0, 0.0), animation, true)
        );
        assert_eq!(
            (outgoing.offset, outgoing.incoming),
            (at(0.0, -1440.0), false)
        );
        settings.rules = vec![StyleRule {
            filter: Filter::parse("2").unwrap(),
            style: "fade".into(),
        }];
        let (incoming, outgoing) = settings.slides(1, 2, SIZE, &facts, [1, 2]);
        assert!(incoming.unwrap().fade && outgoing.unwrap().fade);
        assert!(
            !Slide {
                fade: false,
                ..incoming.unwrap()
            }
            .shows()
        );
        settings.incoming = None;
        assert_eq!(settings.slides(1, 2, SIZE, &facts, []).0, None);
    }

    #[test]
    fn a_special_workspace_comes_in_from_the_right_and_goes_out_to_it() {
        let leaf = |style: &str| {
            Some(Leaf {
                animation: Animation::default(),
                style: style.into(),
            })
        };
        let mut settings = Settings {
            special_in: leaf(""),
            special_out: leaf(""),
            gap: 10.0,
            ..Settings::default()
        };
        let facts = Facts {
            id: WorkspaceId::Special(crate::workspace::Special::named("term")),
            tiled: 1,
            floating: 0,
            pinned: 0,
            monitor: None,
            screens: rule::Screens::default(),
        };
        let opens = settings.special(true, SIZE, &facts).unwrap();
        let closes = settings.special(false, SIZE, &facts).unwrap();
        assert_eq!((opens.offset, opens.incoming), (at(3450.0, 0.0), true));
        assert_eq!((closes.offset, closes.incoming), (at(3450.0, 0.0), false));
        // slidevert: from below, and back down.
        settings.special_in = leaf("slidevert");
        settings.special_out = leaf("slidefadevert");
        assert_eq!(
            settings.special(true, SIZE, &facts).unwrap().offset,
            at(0.0, 1450.0)
        );
        let closes = settings.special(false, SIZE, &facts).unwrap();
        assert_eq!((closes.offset, closes.fade), (at(0.0, 1440.0), true));
        // A rule's style goes for both.
        settings.rules = vec![StyleRule {
            filter: Filter::parse("special:term").unwrap(),
            style: "fade".into(),
        }];
        assert!(settings.special(true, SIZE, &facts).unwrap().fade);
        assert!(settings.special(false, SIZE, &facts).unwrap().fade);
        settings.special_out = None;
        assert_eq!(settings.special(false, SIZE, &facts), None);
    }
}
