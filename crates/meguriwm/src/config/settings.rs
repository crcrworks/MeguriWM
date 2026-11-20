//! The settings the core takes, resolved from the loaded config.

use super::lua::{Config, Notices};
use meguri_core::{
    Animation, Binding, Color, Filter, FollowMouse, FollowSettings, GapRule, Gaps, MonitorRef,
    MonitorSettings, ShadowRule, Sides, SpecialSettings, Style, StyleRule, WindowRule, Workspace,
    switch, workspace,
};
use meguri_sys::input::Modifiers;
use std::time::Duration;

pub(super) const USED: [&str; 29] = [
    "general.gaps_in",
    "general.gaps_out",
    "general.gaps_workspaces",
    "animations.workspace_wraparound",
    "general.border_size",
    "general.col.active_border",
    "general.col.inactive_border",
    "decoration.active_opacity",
    "decoration.inactive_opacity",
    "decoration.shadow.enabled",
    "general.layout",
    "animations.enabled",
    "misc.disable_autoreload",
    "meguriwm.super",
    "input.follow_mouse",
    "input.follow_mouse_threshold",
    "input.mouse_refocus",
    "input.follow_mouse_shrink",
    "input.float_switch_override_focus",
    "misc.close_special_on_empty",
    "binds.hide_special_on_workspace_change",
    "input.special_fallthrough",
    "misc.mouse_move_focuses_monitor",
    "binds.window_direction_monitor_fallback",
    "general.no_focus_fallback",
    "binds.workspace_center_on",
    "cursor.no_warps",
    "cursor.warp_on_change_workspace",
    "cursor.warp_on_monitor_change",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub gaps: Gaps,
    pub rules: Vec<GapRule>,
    pub window_rules: Vec<WindowRule>,
    /// `None` for no borders (`border_size = 0`).
    pub border: Option<Style>,
    /// `windowsMove`; `None` for `--no-animations`, no duration when windows do not move.
    pub animation: Option<Animation>,
    pub workspaces: switch::Settings,
    pub switch_fade: Option<Animation>,
    pub autoreload: bool,
    pub sup: Modifiers,
    pub follow: FollowSettings,
    pub special: SpecialSettings,
    pub monitors: MonitorSettings,
    pub bindings: Vec<Binding>,
    pub opacity: Opacity,
    pub shadows: Shadows,
}

/// Which windows have their shadow: all, unless `decoration.shadow.enabled` is false,
/// or a rule takes it (`no_shadow` of `hl.window_rule` and `hl.workspace_rule`).
#[derive(Clone, Debug, PartialEq)]
pub struct Shadows {
    pub enabled: bool,
    pub rules: Vec<ShadowRule>,
}

impl Default for Shadows {
    fn default() -> Self {
        Self {
            enabled: true,
            rules: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opacity {
    pub active: f32,
    pub inactive: f32,
}

impl Default for Opacity {
    fn default() -> Self {
        Self {
            active: 1.0,
            inactive: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Overrides {
    pub no_animations: bool,
    pub no_borders: bool,
}

fn sides([top, right, bottom, left]: [i64; 4]) -> Sides {
    Sides {
        top: top as f64,
        right: right as f64,
        bottom: bottom as f64,
        left: left as f64,
    }
}

/// The settings, and the config's notices with what they leave unused.
pub(super) fn resolve(config: &Config, overrides: Overrides) -> (Settings, Notices) {
    let mut notices = config.notices(&USED);
    let settings = settings(config, overrides, &mut notices);
    (settings, notices)
}

fn settings(config: &Config, overrides: Overrides, notices: &mut Notices) -> Settings {
    let rules: Vec<GapRule> = config.workspace_rules(|rules| {
        rules
            .iter()
            .filter(|r| r.enabled && (r.gaps_in.is_some() || r.gaps_out.is_some()))
            .filter_map(|r| {
                Some(GapRule {
                    filter: r.filter.clone().ok()?,
                    inner: r.gaps_in.map(sides),
                    outer: r.gaps_out.map(sides),
                })
            })
            .collect()
    });
    let styles: Vec<StyleRule> = config.workspace_rules(|rules| {
        rules
            .iter()
            .filter(|r| r.enabled)
            .filter_map(|r| {
                Some(StyleRule {
                    filter: r.filter.clone().ok()?,
                    style: r.animation.clone()?,
                })
            })
            .collect()
    });
    let shadow_rules: Vec<ShadowRule> = config.workspace_rules(|rules| {
        rules
            .iter()
            .filter(|r| r.enabled)
            .filter_map(|r| {
                Some(ShadowRule {
                    filter: r.filter.clone().ok()?,
                    no_shadow: r.no_shadow?,
                })
            })
            .collect()
    });
    let mut unbound = Vec::new();
    let bindings: Vec<Binding> = config.workspace_rules(|rules| {
        let mut bindings = Vec::new();
        for r in rules.iter().filter(|r| r.enabled) {
            let Some(monitor) = &r.monitor else {
                if r.default == Some(true) {
                    unbound.push("default of hl.workspace_rule without a monitor".to_owned());
                }
                continue;
            };
            let workspace = match &r.filter {
                Ok(Filter::Number(n)) => u8::try_from(*n)
                    .ok()
                    .filter(|n| (1..=workspace::COUNT).contains(n))
                    .map(Workspace::numbered),
                Ok(Filter::Special(s)) => Some(Workspace::special(*s)),
                _ => None,
            };
            let (Some(workspace), Some(monitor)) = (workspace, MonitorRef::parse(monitor)) else {
                unbound.push(format!(
                    "monitor of hl.workspace_rule for \"{}\" (only a workspace from 1 to {} \
                     or special:<name> is bound)",
                    r.workspace,
                    workspace::COUNT
                ));
                continue;
            };
            bindings.push(Binding {
                workspace,
                monitor,
                default: r.default == Some(true),
            });
        }
        bindings
    });
    for what in unbound {
        notices
            .entry(super::lua::NO_EFFECT)
            .or_default()
            .insert(what);
    }
    let window_rules: Vec<WindowRule> = config.window_rules(|rules| {
        rules
            .iter()
            .filter(|r| r.enabled && r.rule.acts())
            .map(|r| r.rule.clone())
            .collect()
    });
    config.with(|store, anims| {
        let mut note = |what: String| {
            notices
                .entry(super::lua::NO_EFFECT)
                .or_default()
                .insert(what);
        };
        let mut color = |key: &str| {
            let (colors, angle) = store.gradient(key);
            if colors.len() > 1 || angle != 0.0 {
                note(format!("{key} as a gradient (its first colour is used)"));
            }
            Color::argb(colors[0])
        };
        let active = color("general.col.active_border");
        let inactive = color("general.col.inactive_border");
        let layout = store.str("general.layout");
        if layout != "dwindle" {
            note(format!(
                "general.layout = \"{layout}\" (MeguriWM lays out as dwindle)"
            ));
        }
        let animate = store.bool("animations.enabled") && !overrides.no_animations;
        let leaf = |name: &str| anims.animation(name);
        let moves = leaf("windowsMove");
        let fades = leaf("border");
        let switching = |name: &str| {
            leaf(name).map(|animation| switch::Leaf {
                animation,
                style: anims.style(name),
            })
        };
        let workspaces = if animate {
            switch::Settings {
                incoming: switching("workspacesIn"),
                outgoing: switching("workspacesOut"),
                special_in: switching("specialWorkspaceIn"),
                special_out: switching("specialWorkspaceOut"),
                gap: store.int("general.gaps_workspaces") as f64,
                wraparound: store.bool("animations.workspace_wraparound"),
                rules: styles,
            }
        } else {
            switch::Settings::default()
        };
        let switch_fade = leaf("fadeSwitch").filter(|a| animate && !a.duration.is_zero());
        let width = store.int("general.border_size") as f64;
        // A number that is not one (0/0 passes Hyprland's range check) is 1.
        let mut opacity = |key: &str| {
            let v = store.float(key);
            if v.is_finite() {
                v.clamp(0.0, 1.0) as f32
            } else {
                note(format!("{key} = {v} (not a number: 1 is used)"));
                1.0
            }
        };
        let opacity = Opacity {
            active: opacity("decoration.active_opacity"),
            inactive: opacity("decoration.inactive_opacity"),
        };
        let mode = FollowMouse::from_number(store.int("input.follow_mouse"));
        if mode == FollowMouse::Separate {
            note("input.follow_mouse = 3 (a click still focuses, as macOS has it)".into());
        }
        Settings {
            gaps: Gaps {
                inner: sides(store.gap("general.gaps_in")),
                outer: sides(store.gap("general.gaps_out")),
            },
            rules,
            window_rules,
            border: (width > 0.0 && !overrides.no_borders).then(|| Style {
                width,
                active,
                inactive,
                fade: fades.filter(|_| animate).unwrap_or(Animation {
                    duration: Duration::ZERO,
                    ..Animation::default()
                }),
            }),
            // Windows that do not move with motions still follow drags by transforms
            // (the app resizes once, as the drag ends), and the switches and fades
            // animate alone. Only `--no-animations` places without transforms.
            animation: (!overrides.no_animations).then(|| {
                moves.filter(|_| animate).unwrap_or(Animation {
                    duration: Duration::ZERO,
                    ..Animation::default()
                })
            }),
            workspaces,
            switch_fade,
            autoreload: !store.bool("misc.disable_autoreload"),
            sup: if store.str("meguriwm.super") == "command" {
                Modifiers::COMMAND
            } else {
                Modifiers::OPTION
            },
            follow: FollowSettings {
                mode,
                threshold: store.float("input.follow_mouse_threshold"),
                refocus: store.bool("input.mouse_refocus"),
                shrink: store.int("input.follow_mouse_shrink") as f64,
                float_switch: store.int("input.float_switch_override_focus") as u8,
            },
            special: SpecialSettings {
                close_on_empty: store.bool("misc.close_special_on_empty"),
                hide_on_workspace_change: store.bool("binds.hide_special_on_workspace_change"),
                fallthrough: store.bool("input.special_fallthrough"),
            },
            monitors: MonitorSettings {
                mouse_focuses: store.bool("misc.mouse_move_focuses_monitor"),
                direction_fallback: store.bool("binds.window_direction_monitor_fallback"),
                no_focus_fallback: store.bool("general.no_focus_fallback"),
                center_on_window: store.int("binds.workspace_center_on") == 1,
                no_warps: store.bool("cursor.no_warps"),
                warp_on_change_workspace: store.int("cursor.warp_on_change_workspace").clamp(0, 2)
                    as u8,
                warp_on_monitor_change: store.int("cursor.warp_on_monitor_change").clamp(-1, 2)
                    as i8,
            },
            bindings,
            opacity,
            shadows: Shadows {
                enabled: store.bool("decoration.shadow.enabled"),
                rules: shadow_rules,
            },
        }
    })
}

#[cfg(test)]
mod tests {
    use super::super::keymap::{Action, Dsp};
    use super::super::{
        DEFAULT,
        lua::{Dry, NO_EFFECT, Source},
    };
    use super::*;
    use meguri_core::{Command, Direction, Grab, Special, Toggle, window_rule::Dynamic};
    use std::rc::Rc;

    fn config_of(text: &str) -> Config {
        let source = Source {
            path: None,
            dir: std::env::temp_dir(),
            text: text.into(),
        };
        let config = Config::load(&source, Rc::new(Dry)).unwrap();
        assert_eq!(config.errors(), Vec::<String>::new());
        config
    }

    fn load(text: &str, overrides: Overrides) -> (Settings, Notices) {
        resolve(&config_of(text), overrides)
    }

    fn settings_of(text: &str) -> (Settings, Notices) {
        load(text, Overrides::default())
    }

    #[test]
    fn the_built_in_config_loads_cleanly_with_meguriwm_s_defaults() {
        let config = config_of(DEFAULT);
        let (s, notices) = resolve(&config, Overrides::default());
        assert!(notices.is_empty(), "{notices:?}");
        let leaf = || {
            Some(switch::Leaf {
                animation: Animation::default(),
                style: String::new(),
            })
        };
        assert_eq!(
            s,
            Settings {
                gaps: Gaps::default(),
                rules: Vec::new(),
                window_rules: Vec::new(),
                border: Some(Style::default()),
                animation: Some(Animation::default()),
                workspaces: switch::Settings {
                    incoming: leaf(),
                    outgoing: leaf(),
                    special_in: leaf(),
                    special_out: leaf(),
                    ..switch::Settings::default()
                },
                switch_fade: Some(Animation::default()),
                autoreload: true,
                sup: Modifiers::OPTION,
                follow: FollowSettings::default(),
                special: SpecialSettings::default(),
                monitors: MonitorSettings::default(),
                bindings: Vec::new(),
                opacity: Opacity::default(),
                shadows: Shadows::default(),
            }
        );

        let binds = config.keymap(1, Modifiers::OPTION).binds;
        assert_eq!(binds.len(), 36, "{binds:#?}");
        let has = |what: &str, f: &dyn Fn(&Dsp, bool) -> bool| {
            let found = binds.iter().any(|b| match &b.action {
                Action::Dsp(d) => f(d, b.flags.repeating),
                Action::Lua(_) => false,
            });
            assert!(found, "no binding to {what}: {binds:#?}");
        };
        has("focus left", &|d, _| {
            *d == Dsp::Command(Command::Focus(Direction::Left))
        });
        has("resize, repeating", &|d, repeating| {
            repeating && matches!(d, Dsp::Command(Command::Resize { .. }))
        });
        has("pin", &|d, _| {
            *d == Dsp::Command(Command::Pin(Toggle::Toggle))
        });
        has("move to a workspace", &|d, _| {
            matches!(d, Dsp::Command(Command::MoveToWorkspace { .. }))
        });
        has("drag to resize", &|d, _| *d == Dsp::Drag(Grab::Resize));
        has("toggle the special workspace", &|d, _| {
            *d == Dsp::Command(Command::ToggleSpecial(Special::named("magic")))
        });
    }

    #[test]
    fn opacities_and_shadows_go_as_decoration_and_the_rules_say() {
        let (s, notices) = settings_of(
            r#"hl.config({ decoration = { active_opacity = 0.9, inactive_opacity = 0.75,
                shadow = { enabled = false } } })
            hl.workspace_rule({ workspace = "2", no_shadow = true })
            hl.workspace_rule({ workspace = "3", gaps_in = 1 })
            hl.window_rule({ match = { class = "a" }, no_shadow = true })
            hl.window_rule({ match = { class = "b" }, no_shadow = false, enabled = false })"#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(
            s.opacity,
            Opacity {
                active: 0.9,
                inactive: 0.75,
            }
        );
        assert!(!s.shadows.enabled);
        assert_eq!(
            s.shadows.rules,
            [ShadowRule {
                filter: Filter::parse("2").unwrap(),
                no_shadow: true,
            }]
        );
        assert_eq!(s.window_rules.len(), 1, "a rule with only a dynamic effect");
        assert_eq!(s.window_rules[0].dynamics, [Dynamic::NoShadow(true)]);
        let (s, notices) = settings_of("hl.config({ decoration = { inactive_opacity = 0/0 } })");
        assert_eq!(s.opacity, Opacity::default(), "not a number");
        assert!(
            notices[NO_EFFECT]
                .iter()
                .any(|n| n.starts_with("decoration.inactive_opacity")),
            "{notices:?}"
        );
    }

    #[test]
    fn displays_take_hyprland_s_keys_and_workspace_rules_bind_to_them() {
        let (s, notices) = settings_of(
            r#"
            hl.config({
                misc = { mouse_move_focuses_monitor = false },
                binds = { window_direction_monitor_fallback = false, workspace_center_on = 0 },
                general = { no_focus_fallback = true },
                cursor = { no_warps = true, warp_on_change_workspace = 1, warp_on_monitor_change = 2 },
            })
            hl.workspace_rule({ workspace = "3", monitor = "desc:DELL", default = true })
            hl.workspace_rule({ workspace = "special:magic", monitor = "1" })
            hl.workspace_rule({ workspace = "r[5-6]", monitor = "1" })
            hl.workspace_rule({ workspace = "7", default = true })
            "#,
        );
        assert_eq!(
            s.monitors,
            MonitorSettings {
                mouse_focuses: false,
                direction_fallback: false,
                no_focus_fallback: true,
                center_on_window: false,
                no_warps: true,
                warp_on_change_workspace: 1,
                warp_on_monitor_change: 2,
            }
        );
        assert_eq!(
            s.bindings,
            [
                Binding {
                    workspace: Workspace::numbered(3),
                    monitor: MonitorRef::parse("desc:DELL").unwrap(),
                    default: true,
                },
                Binding {
                    workspace: Workspace::special(Special::named("magic")),
                    monitor: MonitorRef::Index(1),
                    default: false,
                },
            ]
        );
        let ignored = &notices[NO_EFFECT];
        assert!(
            ignored.iter().any(|n| n.contains("\"r[5-6]\"")),
            "{ignored:?}"
        );
        assert!(
            ignored.iter().any(|n| n.starts_with("default of")),
            "{ignored:?}"
        );
    }

    #[test]
    fn workspace_rules_with_gaps_become_gap_rules() {
        let (s, notices) = settings_of(
            r#"
            hl.workspace_rule({ workspace = "w[tv1]", gaps_out = { top = 20, right = 300, bottom = 20, left = 300 } })
            hl.workspace_rule({ workspace = "w[tv2]", gaps_out = 10 })
            hl.workspace_rule({ workspace = "w[tv2]", gaps_in = 0 })
            hl.workspace_rule({ workspace = "m[desc:DELL] w[tv1]", gaps_out = 10 })
            hl.workspace_rule({ workspace = "3", border_size = 2 })
            hl.workspace_rule({ workspace = "4", gaps_in = 1 }):set_enabled(false)
            hl.window_rule({ match = { class = "x", workspace = "m[desc:DELL]" }, float = true })
            "#,
        );
        let rule = |f, inner, outer| GapRule {
            filter: Filter::parse(f).unwrap(),
            inner,
            outer,
        };
        assert_eq!(
            s.rules,
            [
                rule("w[tv1]", None, Some(sides([20, 300, 20, 300]))),
                rule("w[tv2]", Some(Sides::all(0.0)), Some(Sides::all(10.0))),
                rule("m[desc:DELL] w[tv1]", None, Some(Sides::all(10.0))),
            ]
        );
        assert_eq!(s.window_rules.len(), 1);
        assert_eq!(
            notices[NO_EFFECT].iter().collect::<Vec<_>>(),
            ["border_size of hl.workspace_rule"]
        );
    }

    #[test]
    fn settings_follow_the_config_and_the_overrides() {
        let (s, notices) = settings_of(
            r#"
            hl.config({
                general = {
                    gaps_in = { top = 1, right = 2, bottom = 3, left = 4 },
                    border_size = 2,
                    col = { active_border = { colors = { "rgb(ff0000)", "rgb(00ff00)" }, angle = 45 } },
                    layout = "master",
                },
                input = {
                    follow_mouse = "detached",
                    follow_mouse_threshold = 12.5,
                    mouse_refocus = false,
                    follow_mouse_shrink = 8,
                    float_switch_override_focus = 2,
                },
                misc = { disable_autoreload = true },
                meguriwm = { super = "command" },
            })
            hl.animation({ leaf = "windowsMove", enabled = true, speed = 3, bezier = "linear" })
            hl.animation({ leaf = "border", enabled = false })
            "#,
        );
        assert_eq!(s.gaps.inner, sides([1, 2, 3, 4]));
        let border = s.border.unwrap();
        assert_eq!(border.width, 2.0);
        assert_eq!(border.active, Color::argb(0xffff0000));
        assert_eq!(border.fade.duration, Duration::ZERO);
        assert_eq!(s.animation.unwrap().duration, Duration::from_millis(300));
        assert!(!s.autoreload);
        assert_eq!(s.sup, Modifiers::COMMAND);
        assert_eq!(
            s.follow,
            FollowSettings {
                mode: FollowMouse::Detached,
                threshold: 12.5,
                refocus: false,
                shrink: 8.0,
                float_switch: 2,
            }
        );
        assert_eq!(notices[NO_EFFECT].len(), 2, "{notices:?}");
        let (s, notices) = settings_of("hl.config({ input = { follow_mouse = 3 } })");
        assert_eq!(s.follow.mode, FollowMouse::Separate);
        assert_eq!(notices[NO_EFFECT].len(), 1, "{notices:?}");
        let (s, _) = settings_of("hl.config({ general = { border_size = 0 } })");
        assert_eq!(s.border, None);
        let (s, _) = load(
            DEFAULT,
            Overrides {
                no_animations: true,
                no_borders: false,
            },
        );
        assert_eq!(s.animation, None);
        assert_eq!(s.border.unwrap().fade.duration, Duration::ZERO);
        for text in [
            "hl.config({ animations = { enabled = false } })",
            r#"hl.animation({ leaf = "windows", enabled = false })"#,
        ] {
            assert_eq!(
                settings_of(text).0.animation.unwrap().duration,
                Duration::ZERO,
                "{text}"
            );
        }
    }
}
