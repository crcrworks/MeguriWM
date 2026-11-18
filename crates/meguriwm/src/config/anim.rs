//! `hl.curve` and `hl.animation`: named curves and Hyprland's tree of animations,
//! where a leaf not set takes its parent's settings
//! (`docs/research/hyprland-lua-config/options.md` §4). MeguriWM animates the
//! `windowsMove` leaf (windows moving and resizing), the `border` leaf (border
//! colours), and the `workspacesIn` and `workspacesOut` leaves (workspace switches,
//! [`meguri_core::switch`]).

use meguri_core::{Animation, Bezier, Spring};
use std::{collections::HashMap, time::Duration};

/// The leaves of the tree with their parents, from Hyprland's `AnimationTree.cpp`.
const TREE: &[(&str, Option<&str>)] = &[
    ("global", None),
    ("__internal_fadeCTM", None),
    ("windows", Some("global")),
    ("windowsIn", Some("windows")),
    ("windowsOut", Some("windows")),
    ("windowsMove", Some("windows")),
    ("layers", Some("global")),
    ("layersIn", Some("layers")),
    ("layersOut", Some("layers")),
    ("fade", Some("global")),
    ("fadeIn", Some("fade")),
    ("fadeOut", Some("fade")),
    ("fadeSwitch", Some("fade")),
    ("fadeShadow", Some("fade")),
    ("fadeGlow", Some("fade")),
    ("fadeDim", Some("fade")),
    ("fadeLayers", Some("fade")),
    ("fadeLayersIn", Some("fadeLayers")),
    ("fadeLayersOut", Some("fadeLayers")),
    ("fadePopups", Some("fade")),
    ("fadePopupsIn", Some("fadePopups")),
    ("fadePopupsOut", Some("fadePopups")),
    ("fadeDpms", Some("fade")),
    ("border", Some("global")),
    ("borderangle", Some("global")),
    ("shadowangle", Some("global")),
    ("glowangle", Some("global")),
    ("workspaces", Some("global")),
    ("workspacesIn", Some("workspaces")),
    ("workspacesOut", Some("workspaces")),
    ("specialWorkspace", Some("workspaces")),
    ("specialWorkspaceIn", Some("specialWorkspace")),
    ("specialWorkspaceOut", Some("specialWorkspace")),
    ("zoomFactor", Some("global")),
    ("monitorAdded", Some("global")),
];

/// The leaves MeguriWM animates, and their parents only MeguriWM's leaves inherit
/// from.
pub const USED: [&str; 10] = [
    "windowsMove",
    "border",
    "fade",
    "fadeSwitch",
    "workspaces",
    "workspacesIn",
    "workspacesOut",
    "specialWorkspace",
    "specialWorkspaceIn",
    "specialWorkspaceOut",
];

/// What a node of the tree is set to.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub enabled: bool,
    /// In units of 100 ms.
    pub speed: f64,
    /// `name` for a bezier, `spring:name` for a spring.
    pub curve: String,
    pub style: String,
}

/// The curves and the tree of one load of the config.
#[derive(Debug)]
pub struct Animations {
    beziers: HashMap<String, Bezier>,
    /// Stiffness, damping and mass.
    springs: HashMap<String, [f64; 3]>,
    /// The nodes set, by `hl.animation` or from the start.
    set: HashMap<&'static str, Node>,
}

impl Default for Animations {
    fn default() -> Self {
        let mut beziers = HashMap::new();
        beziers.insert("default".to_owned(), Bezier::DEFAULT);
        beziers.insert("linear".to_owned(), Bezier::new(0.0, 0.0, 1.0, 1.0));
        let mut springs = HashMap::new();
        springs.insert("default".to_owned(), [250.0, 25.0, 1.0]);
        let node = |enabled, speed, curve: &str| Node {
            enabled,
            speed,
            curve: curve.to_owned(),
            style: String::new(),
        };
        let mut set = HashMap::new();
        set.insert("global", node(true, 8.0, "default"));
        set.insert("__internal_fadeCTM", node(true, 5.0, "linear"));
        for angle in ["borderangle", "shadowangle", "glowangle"] {
            set.insert(angle, node(false, 1.0, "default"));
        }
        Self {
            beziers,
            springs,
            set,
        }
    }
}

/// The parsed fields of `hl.animation`.
pub struct Spec {
    pub leaf: String,
    pub enabled: bool,
    pub speed: Option<f64>,
    pub bezier: Option<String>,
    pub spring: Option<String>,
    pub style: Option<String>,
}

impl Animations {
    pub fn add_bezier(&mut self, name: String, curve: Bezier) {
        self.beziers.insert(name, curve);
    }

    pub fn add_spring(&mut self, name: String, stiffness: f64, damping: f64, mass: f64) {
        self.springs.insert(name, [stiffness, damping, mass]);
    }

    /// Sets a node, as Hyprland's `hlAnimation` checks it.
    pub fn set(&mut self, spec: Spec) -> Result<(), String> {
        let leaf = TREE
            .iter()
            .map(|(l, _)| *l)
            .find(|l| *l == spec.leaf)
            .ok_or_else(|| format!("no such animation leaf '{}'", spec.leaf))?;
        if !spec.enabled {
            self.set.insert(
                leaf,
                Node {
                    enabled: false,
                    speed: 1.0,
                    curve: "default".into(),
                    style: String::new(),
                },
            );
            return Ok(());
        }
        let speed = spec.speed.ok_or("speed is required")?;
        if !(speed > 0.0 && speed <= 100.0) {
            return Err(format!("speed {speed} out of range (0, 100]"));
        }
        let curve = match (spec.bezier, spec.spring) {
            (Some(b), _) => {
                if !self.beziers.contains_key(&b) {
                    return Err(format!("no such bezier '{b}'"));
                }
                b
            }
            (None, Some(s)) => {
                if !self.springs.contains_key(&s) {
                    return Err(format!("no such spring '{s}'"));
                }
                format!("spring:{s}")
            }
            (None, None) => return Err("bezier or spring is required".into()),
        };
        let style = spec.style.unwrap_or_default();
        if !style.is_empty() && !style_fits(leaf, &style) {
            return Err(format!("invalid style '{style}' for '{leaf}'"));
        }
        self.set.insert(
            leaf,
            Node {
                enabled: true,
                speed,
                curve,
                style,
            },
        );
        Ok(())
    }

    /// What `leaf` is set to: its own node, or the closest parent's.
    pub fn node(&self, leaf: &str) -> Option<&Node> {
        let mut at = leaf;
        loop {
            if let Some(node) = self.set.get(at) {
                return Some(node);
            }
            at = TREE.iter().find(|(l, _)| *l == at)?.1?;
        }
    }

    /// The leaves set by the config that MeguriWM does not animate.
    pub fn unused(&self) -> Vec<&'static str> {
        let defaults = Animations::default();
        let mut leaves: Vec<_> = self
            .set
            .iter()
            .filter(|(leaf, node)| {
                !USED.contains(leaf)
                    && !matches!(**leaf, "global" | "windows")
                    && defaults.set.get(*leaf) != Some(node)
            })
            .map(|(leaf, _)| *leaf)
            .collect();
        leaves.sort_unstable();
        leaves
    }

    /// The style `leaf` takes: its own node's, or the closest parent's.
    pub fn style(&self, leaf: &str) -> String {
        self.node(leaf).map(|n| n.style.clone()).unwrap_or_default()
    }

    /// How `leaf` animates in MeguriWM: `None` when it is disabled. Along a spring,
    /// the speed does not count, as in hyprutils: it lasts until the spring settles.
    pub fn animation(&self, leaf: &str) -> Option<Animation> {
        let node = self.node(leaf)?;
        if !node.enabled {
            return None;
        }
        if let Some(&[stiffness, damping, mass]) = node
            .curve
            .strip_prefix("spring:")
            .and_then(|s| self.springs.get(s))
        {
            return Some(Animation::spring(Spring {
                stiffness,
                damping,
                mass,
            }));
        }
        Some(Animation {
            duration: Duration::from_secs_f64(node.speed * 0.1),
            curve: self
                .beziers
                .get(&node.curve)
                .copied()
                .unwrap_or(Bezier::DEFAULT),
            spring: None,
        })
    }
}

/// Whether a style that is not empty fits `leaf`, as Hyprland's
/// `styleValidInConfigVar` checks it.
fn style_fits(leaf: &str, style: &str) -> bool {
    let popin = |s: &str| {
        s == "popin"
            || s.strip_prefix("popin ")
                .and_then(|p| p.strip_suffix('%'))
                .is_some_and(|n| n.parse::<f64>().is_ok())
    };
    if leaf.starts_with("window") {
        style.starts_with("slide") || style == "gnome" || style == "gnomed" || popin(style)
    } else if leaf.starts_with("workspaces") || leaf.starts_with("specialWorkspace") {
        // Any style starting with `slide`; with a `%`, the word after the last blank
        // (the whole style without one) less its last character must start with an
        // integer, as `std::stoi` reads it.
        if matches!(style, "slide" | "slidevert" | "fade") {
            true
        } else if style.starts_with("slide") {
            !style.contains('%') || {
                let word = &style[style.rfind(' ').map_or(0, |i| i + 1)..];
                let mut chars = word.chars();
                chars.next_back();
                meguri_core::switch::leading_int(chars.as_str()).is_some()
            }
        } else {
            false
        }
    } else if leaf.ends_with("angle") {
        style == "loop" || style == "once"
    } else if leaf.starts_with("layers") {
        style.is_empty() || style == "fade" || style.starts_with("slide") || popin(style)
    } else {
        style.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(leaf: &str, speed: f64, bezier: &str) -> Spec {
        Spec {
            leaf: leaf.into(),
            enabled: true,
            speed: Some(speed),
            bezier: Some(bezier.into()),
            spring: None,
            style: None,
        }
    }

    #[test]
    fn leaves_take_the_closest_set_parent_whatever_the_order() {
        let mut a = Animations::default();
        assert_eq!(a.animation("windowsMove"), Some(Animation::default()));
        a.set(spec("windows", 3.0, "linear")).unwrap();
        a.set(spec("global", 10.0, "default")).unwrap();
        let moved = a.animation("windowsMove").unwrap();
        assert_eq!(moved.duration, Duration::from_millis(300));
        assert_eq!(moved.curve, Bezier::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(
            a.animation("border").unwrap().duration,
            Duration::from_secs(1)
        );
        assert_eq!(a.animation("borderangle"), None);
    }

    #[test]
    fn disabled_leaves_do_not_animate_and_springs_last_until_they_settle() {
        let mut a = Animations::default();
        a.set(Spec {
            leaf: "border".into(),
            enabled: false,
            speed: None,
            bezier: None,
            spring: None,
            style: None,
        })
        .unwrap();
        assert_eq!(a.animation("border"), None);
        a.add_spring("easy".into(), 238.0, 24.0, 1.0);
        a.set(Spec {
            spring: Some("easy".into()),
            bezier: None,
            ..spec("windowsMove", 4.0, "")
        })
        .unwrap();
        let spring = Spring {
            stiffness: 238.0,
            damping: 24.0,
            mass: 1.0,
        };
        let moved = a.animation("windowsMove").unwrap();
        assert_eq!(moved, Animation::spring(spring));
        assert_ne!(
            moved.duration,
            Duration::from_millis(400),
            "the speed does not count"
        );
    }

    #[test]
    fn specs_are_checked_as_hyprland_does() {
        let mut a = Animations::default();
        assert!(a.set(spec("nope", 1.0, "default")).is_err());
        assert!(a.set(spec("global", 0.0, "default")).is_err());
        assert!(a.set(spec("global", 101.0, "default")).is_err());
        assert!(a.set(spec("global", 1.0, "missing")).is_err());
        assert!(
            a.set(Spec {
                bezier: None,
                ..spec("global", 1.0, "")
            })
            .is_err()
        );
        assert!(
            a.set(Spec {
                style: Some("slide".into()),
                ..spec("border", 1.0, "default")
            })
            .is_err()
        );
        assert!(
            a.set(Spec {
                style: Some("popin 80%".into()),
                ..spec("windowsIn", 1.0, "default")
            })
            .is_ok()
        );
        assert!(
            a.set(Spec {
                style: Some("slidefade 20%".into()),
                ..spec("workspaces", 1.0, "default")
            })
            .is_ok()
        );
        assert!(
            a.set(Spec {
                style: Some("loop".into()),
                ..spec("borderangle", 1.0, "default")
            })
            .is_ok()
        );
        for (style, fits) in [
            ("fade 20%", false),
            ("popin", false),
            ("slide 20%", true),
            ("slide x%", false),
            ("slide20%", false),
            ("slideanything", true),
            ("slidevert top", true),
        ] {
            let set = a.set(Spec {
                style: Some(style.into()),
                ..spec("workspacesIn", 1.0, "default")
            });
            assert_eq!(set.is_ok(), fits, "{style}");
        }
        assert_eq!(a.style("workspacesIn"), "slidevert top");
        assert_eq!(a.style("workspacesOut"), "slidefade 20%");
        assert_eq!(a.unused(), ["borderangle", "windowsIn"]);
    }
}
