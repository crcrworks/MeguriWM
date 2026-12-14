//! Hyprland's dims, as `src/render/Renderer.cpp` draws them: a black rectangle over
//! the whole monitor at `decoration.dim_special` between a numbered workspace and the
//! special workspace open over it, and one at `decoration.dim_around` right behind
//! each window whose rule says `dim_around`.
//!
//! What to show where is worked out here without macOS ([`plan`], [`Shown`]); the
//! windows that show it are the main thread's ([`super::host`]).

use super::groupbar::GroupBarSpec;
use meguri_core::{GroupBarConfig, Layer, Rect};
use std::{collections::BTreeMap, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dim {
    /// `decoration.dim_special`: 0 dims nothing (a blur still shows).
    pub special: f32,
    /// `decoration.dim_around`.
    pub around: f32,
    /// The blur radius under the dim of a special workspace (0 for none).
    pub blur: f64,
    /// How long a dim takes to come and to go: the special workspace's slide.
    pub fade_in: Duration,
    pub fade_out: Duration,
}

impl Default for Dim {
    /// Hyprland's defaults.
    fn default() -> Self {
        Self {
            special: 0.2,
            around: 0.4,
            blur: 0.0,
            fade_in: Duration::ZERO,
            fade_out: Duration::ZERO,
        }
    }
}

/// Where a dim goes among the windows of its level and sublevel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    /// Right behind this window (a WindowServer window id).
    Below(u32),
    /// Behind every window of its sublevel.
    Bottom,
    /// In front of every window of its sublevel.
    Top,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    pub alpha: f32,
    pub blur: f64,
    pub level: i32,
    pub sublevel: i32,
    pub anchor: Anchor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Special,
    Around,
}

/// A display and the dims it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub id: u32,
    /// Global top-left points.
    pub frame: Rect,
    pub scale: f64,
    pub space: Option<u64>,
    pub special: Option<Backdrop>,
    pub around: Option<Backdrop>,
}

impl Display {
    fn get(&self, kind: Kind) -> Option<Backdrop> {
        match kind {
            Kind::Special => self.special,
            Kind::Around => self.around,
        }
    }
}

/// Where the notifications show: the focused display, under its menu bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub display: u32,
    pub area: Rect,
    pub scale: f64,
    pub space: Option<u64>,
}

/// What the core asks the decorations to show after a batch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub displays: Vec<Display>,
    pub hud: Option<Place>,
    pub fade_in: Duration,
    pub fade_out: Duration,
    pub groupbars: Vec<GroupBarSpec>,
    /// What the bars are drawn with; the default while there is none.
    pub groupbar_config: GroupBarConfig,
}

impl Scene {
    pub fn dims(&self) -> bool {
        self.displays
            .iter()
            .any(|d| d.special.is_some() || d.around.is_some())
    }

    /// Whether anything shown goes among the windows: dims or bars, ordered again
    /// after a restack.
    pub fn has_overlays(&self) -> bool {
        self.dims() || !self.groupbars.is_empty()
    }
}

/// A window as it stands: what its dims are ordered by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stacked {
    pub wid: u32,
    pub level: i32,
    pub sublevel: i32,
}

/// What a display shows, for [`plan`].
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub id: u32,
    pub frame: Rect,
    pub scale: f64,
    pub space: Option<u64>,
    /// The windows of the special workspace open on it, back to front; `None`
    /// while none is open.
    pub special: Option<Vec<Stacked>>,
    /// Its windows shown with `dim_around`, back to front.
    pub around: Vec<Stacked>,
}

/// `layered`: the windows have the sublevels of their layers
/// ([`meguri_core::Layer::sublevel`]); the dim of a special workspace has a sublevel
/// of its own then ([`Layer::SPECIAL_DIM_SUBLEVEL`]), behind its tiles' and in front
/// of the floating windows', which no order of the windows changes. Otherwise every window
/// is at sublevel 0 and it goes right behind the backmost window of the special
/// workspace (in front of all, when it has none).
///
/// Of several windows with `dim_around`, one dim goes behind the backmost: Hyprland
/// draws one behind each, which darkens those in between once more.
pub fn plan(dim: &Dim, layered: bool, facts: &[Facts]) -> Vec<Display> {
    facts
        .iter()
        .map(|f| {
            let special = f
                .special
                .as_ref()
                .filter(|_| dim.special > 0.0 || dim.blur > 0.0)
                .map(|windows| {
                    let (sublevel, anchor) = if layered {
                        (Layer::SPECIAL_DIM_SUBLEVEL, Anchor::Bottom)
                    } else {
                        (
                            0,
                            windows
                                .first()
                                .map_or(Anchor::Top, |w| Anchor::Below(w.wid)),
                        )
                    };
                    Backdrop {
                        alpha: dim.special,
                        blur: dim.blur,
                        level: 0,
                        sublevel,
                        anchor,
                    }
                });
            let around = f
                .around
                .first()
                .filter(|_| dim.around > 0.0)
                .map(|w| Backdrop {
                    alpha: dim.around,
                    blur: 0.0,
                    level: w.level,
                    sublevel: w.sublevel,
                    anchor: Anchor::Below(w.wid),
                });
            Display {
                id: f.id,
                frame: f.frame,
                scale: f.scale,
                space: f.space,
                special,
                around,
            }
        })
        .collect()
}

/// What the main thread does to its windows to show a scene.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The display's dims are gone with it.
    Drop {
        display: u32,
    },
    /// Its dims cover a display first seen, moved or of another scale.
    Fit {
        display: u32,
        frame: Rect,
        scale: f64,
    },
    /// Shown, or shown otherwise: `reorder` orders it again where its anchor says
    /// (a window may have come in front of it).
    Show {
        display: u32,
        kind: Kind,
        backdrop: Backdrop,
        space: Option<u64>,
        reorder: bool,
    },
    Hide {
        display: u32,
        kind: Kind,
    },
}

/// What the main thread's windows show, to tell what to change.
#[derive(Debug, Default)]
pub struct Shown {
    displays: BTreeMap<u32, Seen>,
}

#[derive(Debug)]
struct Seen {
    frame: Rect,
    scale: f64,
    space: Option<u64>,
    shown: [Option<Backdrop>; 2],
}

impl Shown {
    /// `restacked`: windows were ordered since, so the dims shown are ordered again.
    pub fn steps(&mut self, displays: &[Display], restacked: bool) -> Vec<Step> {
        let mut steps = Vec::new();
        self.displays.retain(|&display, _| {
            let kept = displays.iter().any(|d| d.id == display);
            if !kept {
                steps.push(Step::Drop { display });
            }
            kept
        });
        for d in displays {
            let mut fresh = false;
            let seen = self.displays.entry(d.id).or_insert_with(|| {
                fresh = true;
                Seen {
                    frame: d.frame,
                    scale: d.scale,
                    space: d.space,
                    shown: [None, None],
                }
            });
            if fresh || !seen.frame.approx_eq(&d.frame, 0.5) || seen.scale != d.scale {
                seen.frame = d.frame;
                seen.scale = d.scale;
                steps.push(Step::Fit {
                    display: d.id,
                    frame: d.frame,
                    scale: d.scale,
                });
            }
            // The dims shown join the Space the display shows now.
            let moved = std::mem::replace(&mut seen.space, d.space) != d.space;
            for (i, kind) in [Kind::Special, Kind::Around].into_iter().enumerate() {
                let want = d.get(kind);
                let had = seen.shown[i];
                match (had, want) {
                    (Some(_), None) => steps.push(Step::Hide {
                        display: d.id,
                        kind,
                    }),
                    (_, Some(backdrop)) if had != want || restacked || moved => {
                        steps.push(Step::Show {
                            display: d.id,
                            kind,
                            backdrop,
                            space: d.space,
                            // A window put at another level or sublevel goes in
                            // front of those there, so in front of its window too.
                            reorder: had.is_none_or(|h| {
                                h.anchor != backdrop.anchor
                                    || (h.level, h.sublevel) != (backdrop.level, backdrop.sublevel)
                            }) || restacked
                                || moved,
                        })
                    }
                    _ => {}
                }
                seen.shown[i] = want;
            }
        }
        steps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(wid: u32) -> Stacked {
        Stacked {
            wid,
            level: 0,
            sublevel: 0,
        }
    }

    fn facts(id: u32, special: Option<Vec<Stacked>>, around: Vec<Stacked>) -> Facts {
        Facts {
            id,
            frame: Rect::new(0.0, 0.0, 1920.0, 1080.0),
            scale: 2.0,
            space: Some(7),
            special,
            around,
        }
    }

    #[test]
    fn a_special_workspace_open_dims_its_display_behind_its_windows() {
        let dim = Dim::default();
        let open = [
            facts(1, Some(vec![w(10), w(11)]), vec![]),
            facts(2, None, vec![]),
        ];
        let shown = plan(&dim, false, &open);
        assert_eq!(
            shown[0].special,
            Some(Backdrop {
                alpha: 0.2,
                blur: 0.0,
                level: 0,
                sublevel: 0,
                anchor: Anchor::Below(10),
            }),
            "behind the backmost of its windows"
        );
        assert_eq!(shown[1].special, None, "no special workspace there");
        let layered = plan(&dim, true, &open);
        assert_eq!(
            layered[0].special.map(|b| (b.sublevel, b.anchor)),
            Some((Layer::SPECIAL_DIM_SUBLEVEL, Anchor::Bottom)),
            "a sublevel of its own, behind the special tiles' and in front of the floating windows'"
        );
        assert!(Layer::Floating.sublevel() < Layer::SPECIAL_DIM_SUBLEVEL);
        assert!(Layer::SPECIAL_DIM_SUBLEVEL < Layer::SpecialTile.sublevel());
        let empty = plan(&dim, false, &[facts(1, Some(vec![]), vec![])]);
        assert_eq!(empty[0].special.map(|b| b.anchor), Some(Anchor::Top));
        let off = Dim {
            special: 0.0,
            ..dim
        };
        assert_eq!(plan(&off, false, &open)[0].special, None, "0 dims nothing");
        let blurred = Dim { blur: 8.0, ..dim };
        assert_eq!(plan(&blurred, true, &open)[0].special.unwrap().blur, 8.0);
        let blur_only = plan(&Dim { blur: 8.0, ..off }, true, &open)[0]
            .special
            .unwrap();
        assert_eq!(
            (blur_only.alpha, blur_only.blur),
            (0.0, 8.0),
            "dim_special = 0 still blurs"
        );
    }

    #[test]
    fn dim_around_goes_behind_the_backmost_window_that_has_it() {
        let dim = Dim::default();
        let raised = Stacked {
            wid: 20,
            level: 3,
            sublevel: 2,
        };
        let shown = plan(&dim, true, &[facts(1, None, vec![raised, w(21)])]);
        assert_eq!(
            shown[0].around,
            Some(Backdrop {
                alpha: 0.4,
                blur: 0.0,
                level: 3,
                sublevel: 2,
                anchor: Anchor::Below(20),
            }),
            "at its window's level and sublevel, never blurred"
        );
        assert_eq!(plan(&dim, true, &[facts(1, None, vec![])])[0].around, None);
        let off = Dim { around: 0.0, ..dim };
        assert_eq!(
            plan(&off, true, &[facts(1, None, vec![raised])])[0].around,
            None
        );
    }

    fn display(id: u32, special: Option<Backdrop>, around: Option<Backdrop>) -> Display {
        Display {
            id,
            frame: Rect::new(0.0, 0.0, 1920.0, 1080.0),
            scale: 2.0,
            space: None,
            special,
            around,
        }
    }

    fn backdrop(anchor: Anchor) -> Backdrop {
        Backdrop {
            alpha: 0.2,
            blur: 0.0,
            level: 0,
            sublevel: 1,
            anchor,
        }
    }

    #[test]
    fn dims_are_shown_and_hidden_as_the_scene_changes() {
        let mut shown = Shown::default();
        let b = backdrop(Anchor::Bottom);
        let show = |kind, backdrop, reorder| Step::Show {
            display: 1,
            kind,
            backdrop,
            space: None,
            reorder,
        };
        assert_eq!(
            shown.steps(&[display(1, None, None)], false),
            [Step::Fit {
                display: 1,
                frame: Rect::new(0.0, 0.0, 1920.0, 1080.0),
                scale: 2.0
            }],
            "first seen"
        );
        assert_eq!(shown.steps(&[display(1, None, None)], false), []);
        assert_eq!(
            shown.steps(&[display(1, Some(b), None)], false),
            [show(Kind::Special, b, true)],
            "opened"
        );
        assert_eq!(
            shown.steps(&[display(1, Some(b), None)], false),
            [],
            "as it was"
        );
        assert_eq!(
            shown.steps(&[display(1, Some(b), None)], true),
            [show(Kind::Special, b, true)],
            "ordered again after a restack"
        );
        let darker = Backdrop { alpha: 0.5, ..b };
        assert_eq!(
            shown.steps(&[display(1, Some(darker), None)], false),
            [show(Kind::Special, darker, false)],
            "the same place, another alpha"
        );
        let around = backdrop(Anchor::Below(9));
        assert_eq!(
            shown.steps(&[display(1, None, Some(around))], false),
            [
                Step::Hide {
                    display: 1,
                    kind: Kind::Special
                },
                show(Kind::Around, around, true)
            ],
            "closed, and a window with dim_around shown"
        );
        let moved = backdrop(Anchor::Below(10));
        assert_eq!(
            shown.steps(&[display(1, None, Some(moved))], false),
            [show(Kind::Around, moved, true)],
            "behind another window"
        );
        let floated = Backdrop {
            sublevel: 5,
            ..moved
        };
        assert_eq!(
            shown.steps(&[display(1, None, Some(floated))], false),
            [show(Kind::Around, floated, true)],
            "its window floated: ordered behind it again in the new sublevel"
        );
        let raised = Backdrop {
            level: 3,
            ..floated
        };
        assert_eq!(
            shown.steps(&[display(1, None, Some(raised))], false),
            [show(Kind::Around, raised, true)],
            "and at another level"
        );
        let mut elsewhere = display(1, None, Some(moved));
        elsewhere.space = Some(8);
        assert_eq!(
            shown.steps(std::slice::from_ref(&elsewhere), false),
            [Step::Show {
                display: 1,
                kind: Kind::Around,
                backdrop: moved,
                space: Some(8),
                reorder: true,
            }],
            "onto the Space the display shows now"
        );
    }

    #[test]
    fn dims_follow_their_displays() {
        let mut shown = Shown::default();
        let b = backdrop(Anchor::Bottom);
        assert_eq!(
            shown
                .steps(&[display(1, Some(b), None), display(2, None, None)], false)
                .len(),
            3,
            "both fitted, one shown"
        );
        let mut wider = display(1, Some(b), None);
        wider.frame = Rect::new(0.0, 0.0, 2560.0, 1440.0);
        assert_eq!(
            shown.steps(std::slice::from_ref(&wider), false),
            [
                Step::Drop { display: 2 },
                Step::Fit {
                    display: 1,
                    frame: wider.frame,
                    scale: 2.0
                }
            ],
            "unplugged, and resized"
        );
        let mut sharper = wider.clone();
        sharper.scale = 1.0;
        assert!(matches!(
            shown.steps(std::slice::from_ref(&sharper), false)[..],
            [Step::Fit { scale: 1.0, .. }]
        ));
        assert_eq!(
            shown.steps(&[], false),
            [Step::Drop { display: 1 }],
            "every display gone"
        );
    }
}
