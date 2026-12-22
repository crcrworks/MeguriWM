//! The settings the core takes, resolved from the loaded config.

use super::lua::{Config, Notices};
pub use crate::decor::Dim;
use meguri_core::{
    Animation, Binding, BorderAngle, Color, DragIntoGroup, DwindleConfig, Filter, FollowMouse,
    FollowSettings, ForceSplit, GapRule, Gaps, Glow, Gradient, GroupBarConfig, GroupConfig,
    LayoutKind, LayoutRule, MonitorRef, MonitorSettings, ShadowRule, Sides, SpecialSettings,
    SplitBias, Style, StyleRule, WindowRule, Workspace,
    scrolling::{
        ColumnWidth, FocusFitMethod, FollowFocusMode, MIN_COL_RATIO, ScrollDirection,
        ScrollingConfig,
    },
    switch, workspace,
};
use meguri_sys::input::Modifiers;
use std::time::Duration;

pub(super) const USED: [&str; 125] = [
    "general.gaps_in",
    "general.gaps_out",
    "general.gaps_workspaces",
    "animations.workspace_wraparound",
    "general.border_size",
    "general.col.active_border",
    "general.col.inactive_border",
    "decoration.glow.enabled",
    "decoration.glow.range",
    "decoration.glow.render_power",
    "decoration.glow.color",
    "decoration.glow.color_inactive",
    "decoration.active_opacity",
    "decoration.inactive_opacity",
    "decoration.shadow.enabled",
    "general.layout",
    "animations.enabled",
    "misc.disable_autoreload",
    "meguriwm.super",
    "meguriwm.resize.scale",
    "meguriwm.resize.drag_outline",
    "meguriwm.resize.live",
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
    "decoration.dim_special",
    "decoration.dim_around",
    "decoration.blur.special",
    "dwindle.preserve_split",
    "dwindle.smart_split",
    "dwindle.precise_mouse_move",
    "dwindle.split_width_multiplier",
    "dwindle.force_split",
    "dwindle.default_split_ratio",
    "dwindle.split_bias",
    "dwindle.use_active_for_splits",
    "dwindle.permanent_direction_override",
    "scrolling.column_width",
    "scrolling.direction",
    "scrolling.explicit_column_widths",
    "scrolling.focus_fit_method",
    "scrolling.follow_focus",
    "scrolling.follow_min_visible",
    "scrolling.fullscreen_on_one_column",
    "scrolling.wrap_focus",
    "scrolling.wrap_swapcol",
    "gestures.scrolling.move_snap_cursor",
    "gestures.scrolling.move_snap_to_grid",
    "meguriwm.scrolling.focus_fit",
    "meguriwm.scrolling.center_single_column",
    "meguriwm.scrolling.restore_prev_on_close",
    "meguriwm.scrolling.respect_min_width",
    "meguriwm.scrolling.trackpad_scroll",
    "meguriwm.scrolling.trackpad_scroll_speed",
    "meguriwm.scrolling.trackpad_invert",
    "meguriwm.scrolling.wheel_scroll",
    "meguriwm.scrolling.struts_left",
    "meguriwm.scrolling.struts_right",
    "meguriwm.mouse.drag_title_bar",
    "meguriwm.mouse.title_bar_height",
    "meguriwm.mouse.resize_on_border",
    "meguriwm.mouse.border_grab_area",
    "binds.ignore_group_lock",
    "binds.movefocus_cycles_groupfirst",
    "general.col.nogroup_border",
    "general.col.nogroup_border_active",
    "group.auto_group",
    "group.insert_after_current",
    "group.focus_removed_window",
    "group.drag_into_group",
    "group.merge_groups_on_drag",
    "group.merge_groups_on_groupbar",
    "group.merge_floated_into_tiled_on_groupbar",
    "group.group_on_movetoworkspace",
    "group.col.border_active",
    "group.col.border_inactive",
    "group.col.border_locked_active",
    "group.col.border_locked_inactive",
    "group.groupbar.blur",
    "group.groupbar.col.active",
    "group.groupbar.col.inactive",
    "group.groupbar.col.locked_active",
    "group.groupbar.col.locked_inactive",
    "group.groupbar.disable_when_only",
    "group.groupbar.enabled",
    "group.groupbar.font_family",
    "group.groupbar.font_size",
    "group.groupbar.font_weight_active",
    "group.groupbar.font_weight_inactive",
    "group.groupbar.gaps_in",
    "group.groupbar.gaps_out",
    "group.groupbar.gradient_round_only_edges",
    "group.groupbar.gradient_rounding",
    "group.groupbar.gradient_rounding_power",
    "group.groupbar.gradients",
    "group.groupbar.height",
    "group.groupbar.indicator_gap",
    "group.groupbar.indicator_height",
    "group.groupbar.keep_upper_gap",
    "group.groupbar.middle_click_close",
    "group.groupbar.priority",
    "group.groupbar.render_titles",
    "group.groupbar.round_only_edges",
    "group.groupbar.rounding",
    "group.groupbar.rounding_power",
    "group.groupbar.scrolling",
    "group.groupbar.stacked",
    "group.groupbar.text_color",
    "group.groupbar.text_color_inactive",
    "group.groupbar.text_color_locked_active",
    "group.groupbar.text_color_locked_inactive",
    "group.groupbar.text_offset",
    "group.groupbar.text_padding",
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
    pub dim: Dim,
    pub dwindle: DwindleConfig,
    /// `general.layout`: what workspaces without a layout rule are laid out with.
    pub layout: LayoutKind,
    pub scrolling: ScrollingConfig,
    /// `layout` of `hl.workspace_rule`, of static filters only.
    pub layout_rules: Vec<LayoutRule>,
    /// `meguriwm.resize.scale`: a window whose size changes is shown scaled instead
    /// of clipped at its own size (`docs/architecture.md`).
    pub scale_resizes: bool,
    /// `meguriwm.resize.drag_outline`: while a resize drag goes on, only the borders
    /// are shown where it has the windows (with clipped resizes).
    pub drag_outline: bool,
    /// `meguriwm.resize.live`: every step of a resize drag resizes its windows through
    /// AX, with no transform, clip, stand-in or outline standing in for them.
    pub live_resize: bool,
    /// `meguriwm.scrolling.trackpad_scroll`: SUPER and two fingers across scroll a tape.
    pub trackpad_scroll: bool,
    pub trackpad_scroll_speed: f64,
    pub trackpad_invert: bool,
    /// `meguriwm.scrolling.wheel_scroll`: SUPER and the wheel go a column on.
    pub wheel_scroll: bool,
    /// `meguriwm.mouse.drag_title_bar`: a plain left drag on a tile's title bar
    /// picks it up, as Option + left drag does.
    pub drag_title_bar: bool,
    /// `meguriwm.mouse.title_bar_height`: the strip at the top of a tile that is
    /// its title bar, in points.
    pub title_bar_height: f64,
    /// `meguriwm.mouse.resize_on_border`: a plain left drag on the gap beside a
    /// tile resizes it, as Option + right drag does.
    pub resize_on_border: bool,
    /// `meguriwm.mouse.border_grab_area`: how far outside a tile's frame a plain
    /// left press still takes its edge, in points.
    pub border_grab_area: f64,
    /// `group.*`, and `binds.ignore_group_lock` and `movefocus_cycles_groupfirst`.
    pub group: GroupConfig,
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
    /// `--no-clip`: resizes shown scaled, and no window cut to a viewport either.
    pub no_clip: bool,
    /// `--drag-outline`: a resize drag shown by its borders alone (when clipping).
    pub drag_outline: bool,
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
    // `blur.enabled` gates the blur under the dim of a special workspace, and with
    // that blurred, its size is the blur's.
    let (special, blurs) = config.with(|store, _| {
        let special = store.bool("decoration.blur.special");
        (special, special && store.bool("decoration.blur.enabled"))
    });
    if let Some(unused) = notices.get_mut(super::lua::NO_EFFECT) {
        if special {
            unused.remove("decoration.blur.enabled");
        }
        if blurs {
            unused.remove("decoration.blur.size");
        }
        if unused.is_empty() {
            notices.remove(super::lua::NO_EFFECT);
        }
    }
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
    let layout_rules: Vec<LayoutRule> = config.workspace_rules(|rules| {
        rules
            .iter()
            .filter(|r| r.enabled)
            .filter_map(|r| LayoutRule::new(r.filter.clone().ok()?, r.layout?).ok())
            .collect()
    });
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
        let gradient = |key: &str| {
            let (colors, angle) = store.gradient(key);
            let colors: Vec<Color> = colors.iter().map(|&c| Color::argb(c)).collect();
            Gradient::new(&colors, angle)
        };
        let active = gradient("general.col.active_border");
        let inactive = gradient("general.col.inactive_border");
        let group = group(store, &gradient);
        // The glow has one colour; `color_inactive` the config did not set (its
        // default -1, stored as 0xffffffff, is also white) takes `color`, as Hyprland's
        // `setByUser`.
        let mut glow_color = |key: &str| {
            let (colors, _) = store.gradient(key);
            if colors.len() > 1 {
                note(format!("{key} as a gradient (its first colour is used)"));
            }
            colors[0]
        };
        let glow_active = glow_color("decoration.glow.color");
        let glow_inactive = if store.is_set("decoration.glow.color_inactive") {
            glow_color("decoration.glow.color_inactive")
        } else {
            glow_active
        };
        let glow = Glow {
            enabled: store.bool("decoration.glow.enabled"),
            range: store.int("decoration.glow.range").max(0) as f64,
            render_power: store.int("decoration.glow.render_power").clamp(1, 4) as u8,
            active: Color::argb(glow_active),
            inactive: Color::argb(glow_inactive),
        };
        let layout = {
            let name = store.str("general.layout");
            LayoutKind::parse(name).unwrap_or_else(|| {
                note(format!(
                    "general.layout = \"{name}\" (MeguriWM lays out as dwindle or scrolling; \
                     dwindle is used)"
                ));
                LayoutKind::Dwindle
            })
        };
        let scrolling = scrolling(store, &mut note);
        let animate = store.bool("animations.enabled") && !overrides.no_animations;
        let leaf = |name: &str| anims.animation(name);
        let moves = leaf("windowsMove");
        let fades = leaf("border");
        // Hyprland's `borderangle`: a turn per `speed` (in 100 ms), once as a window is
        // focused, or for ever with the `loop` style.
        let angle = leaf("borderangle")
            .filter(|a| animate && !a.duration.is_zero())
            .map(|a| BorderAngle {
                duration: a.duration,
                looping: anims.style("borderangle") == "loop",
            });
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
        // As the opacities: one that is not a number dims nothing.
        let mut dim = |key: &str| {
            let v = store.float(key);
            if v.is_finite() {
                v.clamp(0.0, 1.0) as f32
            } else {
                note(format!("{key} = {v} (not a number: nothing is dimmed)"));
                0.0
            }
        };
        // Hyprland blurs under the dim of a special workspace only with
        // `decoration.blur.special` (and blur on); the dim of `dim_around` never.
        let blurs = store.bool("decoration.blur.special") && store.bool("decoration.blur.enabled");
        let blur = if blurs {
            store.int("decoration.blur.size").max(0) as f64
        } else {
            0.0
        };
        let fade = |leaf: &Option<switch::Leaf>| {
            leaf.as_ref()
                .map_or(Duration::ZERO, |l| l.animation.duration)
        };
        let dim = Dim {
            special: dim("decoration.dim_special"),
            around: dim("decoration.dim_around"),
            blur,
            fade_in: fade(&workspaces.special_in),
            fade_out: fade(&workspaces.special_out),
        };
        // As the opacities: a number that is not one is the default, 1.
        let mut finite = |key: &str| {
            let v = store.float(key);
            if v.is_finite() {
                v
            } else {
                note(format!("{key} = {v} (not a number: 1 is used)"));
                1.0
            }
        };
        let dwindle = DwindleConfig {
            preserve_split: store.bool("dwindle.preserve_split"),
            smart_split: store.bool("dwindle.smart_split"),
            precise_mouse_move: store.bool("dwindle.precise_mouse_move"),
            split_width_multiplier: finite("dwindle.split_width_multiplier"),
            force_split: ForceSplit::from_number(store.int("dwindle.force_split")),
            default_split_ratio: finite("dwindle.default_split_ratio"),
            split_bias: SplitBias::from_number(store.int("dwindle.split_bias")),
            use_active_for_splits: store.bool("dwindle.use_active_for_splits"),
            permanent_direction_override: store.bool("dwindle.permanent_direction_override"),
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
                angle,
                glow,
                group_active: gradient("group.col.border_active"),
                group_inactive: gradient("group.col.border_inactive"),
                group_locked_active: gradient("group.col.border_locked_active"),
                group_locked_inactive: gradient("group.col.border_locked_inactive"),
                nogroup_active: gradient("general.col.nogroup_border_active"),
                nogroup_inactive: gradient("general.col.nogroup_border"),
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
            dim,
            dwindle,
            layout,
            scrolling,
            layout_rules,
            scale_resizes: overrides.no_clip || store.bool("meguriwm.resize.scale"),
            drag_outline: overrides.drag_outline || store.bool("meguriwm.resize.drag_outline"),
            live_resize: store.bool("meguriwm.resize.live"),
            trackpad_scroll: store.bool("meguriwm.scrolling.trackpad_scroll"),
            trackpad_scroll_speed: {
                let v = store.float("meguriwm.scrolling.trackpad_scroll_speed");
                if v.is_finite() {
                    v.clamp(0.1, 5.0)
                } else {
                    1.0
                }
            },
            trackpad_invert: store.bool("meguriwm.scrolling.trackpad_invert"),
            wheel_scroll: store.bool("meguriwm.scrolling.wheel_scroll"),
            drag_title_bar: store.bool("meguriwm.mouse.drag_title_bar"),
            title_bar_height: store.int("meguriwm.mouse.title_bar_height").max(0) as f64,
            resize_on_border: store.bool("meguriwm.mouse.resize_on_border"),
            border_grab_area: store.int("meguriwm.mouse.border_grab_area").max(0) as f64,
            group,
        }
    })
}

/// Hyprland's `group.*` and its two `binds.*`. The text colours of a groupbar left
/// unset (-1) are `None`, to take `text_color`.
fn group(store: &super::value::Store, gradient: &impl Fn(&str) -> Gradient) -> GroupConfig {
    let bar = |key: &str| format!("group.groupbar.{key}");
    let int = |key: &str| store.int(&bar(key)) as i32;
    let float = |key: &str| {
        let v = store.float(&bar(key));
        if v.is_finite() { v } else { 2.0 }
    };
    let flag = |key: &str| store.bool(&bar(key));
    let weight = |key: &str| store.font_weight(&bar(key)).clamp(0, i64::from(u16::MAX)) as u16;
    let text = |key: &str| store.color(&bar(key)).map(Color::argb);
    GroupConfig {
        auto_group: store.bool("group.auto_group"),
        insert_after_current: store.bool("group.insert_after_current"),
        focus_removed_window: store.bool("group.focus_removed_window"),
        merge_groups_on_drag: store.bool("group.merge_groups_on_drag"),
        merge_groups_on_groupbar: store.bool("group.merge_groups_on_groupbar"),
        merge_floated_into_tiled_on_groupbar: store
            .bool("group.merge_floated_into_tiled_on_groupbar"),
        group_on_movetoworkspace: store.bool("group.group_on_movetoworkspace"),
        drag_into_group: DragIntoGroup::from_int(store.int("group.drag_into_group")),
        ignore_group_lock: store.bool("binds.ignore_group_lock"),
        movefocus_cycles_groupfirst: store.bool("binds.movefocus_cycles_groupfirst"),
        groupbar: GroupBarConfig {
            enabled: flag("enabled"),
            disable_when_only: flag("disable_when_only"),
            font_family: store.str(&bar("font_family")).to_owned(),
            font_size: int("font_size"),
            font_weight_active: weight("font_weight_active"),
            font_weight_inactive: weight("font_weight_inactive"),
            gradients: flag("gradients"),
            height: int("height"),
            indicator_gap: int("indicator_gap"),
            indicator_height: int("indicator_height"),
            priority: int("priority"),
            render_titles: flag("render_titles"),
            text_offset: int("text_offset"),
            text_padding: int("text_padding"),
            scrolling: flag("scrolling"),
            rounding: int("rounding"),
            rounding_power: float("rounding_power"),
            gradient_rounding: int("gradient_rounding"),
            gradient_rounding_power: float("gradient_rounding_power"),
            round_only_edges: flag("round_only_edges"),
            gradient_round_only_edges: flag("gradient_round_only_edges"),
            text_color: text("text_color").unwrap_or(Color::argb(0xffffffff)),
            text_color_inactive: text("text_color_inactive"),
            text_color_locked_active: text("text_color_locked_active"),
            text_color_locked_inactive: text("text_color_locked_inactive"),
            gaps_in: int("gaps_in"),
            gaps_out: int("gaps_out"),
            keep_upper_gap: flag("keep_upper_gap"),
            stacked: flag("stacked"),
            blur: flag("blur"),
            middle_click_close: flag("middle_click_close"),
            col_active: gradient(&bar("col.active")),
            col_inactive: gradient(&bar("col.inactive")),
            col_locked_active: gradient(&bar("col.locked_active")),
            col_locked_inactive: gradient(&bar("col.locked_inactive")),
        },
    }
}

/// Hyprland's `scrolling.*` and `gestures.scrolling.*`, with MeguriWM's
/// `meguriwm.scrolling.*`.
fn scrolling(store: &super::value::Store, note: &mut impl FnMut(String)) -> ScrollingConfig {
    let defaults = ScrollingConfig::default();
    let direction = store.str("scrolling.direction");
    if direction != "right" {
        note(format!(
            "scrolling.direction = \"{direction}\" (MeguriWM scrolls right only)"
        ));
    }
    // MeguriWM's own key, else Hyprland's when the config sets it, else Niri's way.
    let focus_fit = if store.is_set("meguriwm.scrolling.focus_fit") {
        FocusFitMethod::parse(store.str("meguriwm.scrolling.focus_fit")).unwrap_or_default()
    } else if store.is_set("scrolling.focus_fit_method") {
        FocusFitMethod::from_number(store.int("scrolling.focus_fit_method"))
    } else {
        FocusFitMethod::OnOverflow
    };
    let explicit = store.str("scrolling.explicit_column_widths");
    let explicit_widths = match explicit_widths(explicit) {
        Ok(widths) if !widths.is_empty() => widths,
        Ok(_) => defaults.explicit_widths.clone(),
        Err(bad) => {
            note(format!(
                "scrolling.explicit_column_widths = \"{explicit}\" (\"{bad}\" is no share \
                 or <N>px; the default widths are used)"
            ));
            defaults.explicit_widths.clone()
        }
    };
    let min_visible = store.float("scrolling.follow_min_visible");
    let strut = |key: &str| store.int(key).clamp(0, 500) as f64;
    ScrollingConfig {
        column_width: ColumnWidth::Proportion(store.float("scrolling.column_width")).clamped(),
        explicit_widths,
        focus_fit,
        fullscreen_on_one_column: store.bool("scrolling.fullscreen_on_one_column"),
        center_single_column: store.bool("meguriwm.scrolling.center_single_column"),
        follow_focus: FollowFocusMode::from_number(store.int("scrolling.follow_focus")),
        follow_min_visible: if min_visible.is_finite() {
            min_visible.clamp(0.0, 1.0)
        } else {
            defaults.follow_min_visible
        },
        wrap_focus: store.bool("scrolling.wrap_focus"),
        wrap_swapcol: store.bool("scrolling.wrap_swapcol"),
        restore_prev_on_close: store.bool("meguriwm.scrolling.restore_prev_on_close"),
        respect_min_width: store.bool("meguriwm.scrolling.respect_min_width"),
        move_snap_to_grid: store.bool("gestures.scrolling.move_snap_to_grid"),
        move_snap_cursor: store.bool("gestures.scrolling.move_snap_cursor"),
        struts_left: strut("meguriwm.scrolling.struts_left"),
        struts_right: strut("meguriwm.scrolling.struts_right"),
        direction: ScrollDirection::Right,
    }
}

/// `scrolling.explicit_column_widths`: shares or `<N>px`, split by commas. The entry
/// that is neither on an error.
fn explicit_widths(text: &str) -> Result<Vec<ColumnWidth>, String> {
    text.split(',')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| {
            let number = |n: &str| n.trim().parse::<f64>().ok().filter(|v| v.is_finite());
            match w.strip_suffix("px") {
                Some(px) => number(px).map(|px| ColumnWidth::Fixed(px).clamped()),
                None => number(w).map(|p| ColumnWidth::Proportion(p.clamp(MIN_COL_RATIO, 1.0))),
            }
            .ok_or_else(|| w.to_owned())
        })
        .collect()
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
                dim: Dim {
                    fade_in: Animation::default().duration,
                    fade_out: Animation::default().duration,
                    ..Dim::default()
                },
                dwindle: DwindleConfig::default(),
                layout: LayoutKind::Dwindle,
                scrolling: ScrollingConfig::default(),
                layout_rules: Vec::new(),
                scale_resizes: false,
                drag_outline: false,
                live_resize: false,
                trackpad_scroll: true,
                trackpad_scroll_speed: 1.0,
                trackpad_invert: false,
                wheel_scroll: true,
                drag_title_bar: true,
                title_bar_height: 28.0,
                resize_on_border: true,
                border_grab_area: 6.0,
                group: GroupConfig::default(),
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
    fn dims_go_as_decoration_says_and_are_no_longer_noticed() {
        let (s, notices) = settings_of("");
        assert_eq!(s.dim.special, 0.2);
        assert_eq!(s.dim.around, 0.4);
        assert_eq!(s.dim.blur, 0.0, "blur.special is off by default");
        let (s, notices_set) = settings_of(
            r#"hl.config({ decoration = { dim_special = 0.5, dim_around = 0.0,
                blur = { special = true, size = 12 } } })
            hl.window_rule({ match = { class = "a" }, dim_around = true })"#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert!(notices_set.is_empty(), "{notices_set:?}");
        assert_eq!(s.dim.special, 0.5);
        assert_eq!(s.dim.around, 0.0);
        assert_eq!(s.dim.blur, 12.0);
        assert_eq!(s.window_rules.len(), 1, "a rule with only dim_around acts");
        assert_eq!(s.window_rules[0].dynamics, [Dynamic::DimAround(true)]);
        let (s, notices) = settings_of(
            "hl.config({ decoration = { blur = { special = true, enabled = false } } })",
        );
        assert_eq!(s.dim.blur, 0.0, "no blur with blur off");
        assert!(
            notices.is_empty(),
            "blur.enabled gates blur.special: {notices:?}"
        );
        let (_, notices) =
            settings_of("hl.config({ decoration = { blur = { enabled = false } } })");
        assert!(
            notices[NO_EFFECT].contains("decoration.blur.enabled"),
            "nothing to gate without blur.special: {notices:?}"
        );
        let (s, notices) = settings_of("hl.config({ decoration = { dim_special = 0/0 } })");
        assert_eq!(s.dim.special, 0.0);
        assert!(
            notices[NO_EFFECT]
                .iter()
                .any(|n| n.starts_with("decoration.dim_special")),
            "{notices:?}"
        );
        let (s, _) = settings_of("hl.config({ animations = { enabled = false } })");
        assert_eq!(s.dim.fade_in, Duration::ZERO, "no fades without animations");
        let (s, _) = settings_of(
            r#"hl.animation({ leaf = "specialWorkspaceIn", enabled = true, speed = 2, bezier = "linear" })"#,
        );
        assert_eq!(s.dim.fade_in, Duration::from_millis(200));
    }

    #[test]
    fn dwindle_takes_hyprland_s_keys() {
        let (s, notices) = settings_of(
            r#"hl.config({ dwindle = {
                preserve_split = true,
                smart_split = true,
                precise_mouse_move = true,
                split_width_multiplier = 1.5,
                force_split = "right",
                default_split_ratio = 1.2,
                split_bias = "current",
                use_active_for_splits = false,
                permanent_direction_override = true,
            } })"#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(
            s.dwindle,
            DwindleConfig {
                preserve_split: true,
                smart_split: true,
                precise_mouse_move: true,
                split_width_multiplier: 1.5,
                force_split: ForceSplit::Right,
                default_split_ratio: 1.2,
                split_bias: SplitBias::Current,
                use_active_for_splits: false,
                permanent_direction_override: true,
            }
        );
        let (s, notices) = settings_of(r#"hl.config({ dwindle = { force_split = "left" } })"#);
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(s.dwindle.force_split, ForceSplit::Left);

        let (s, notices) = settings_of(
            "hl.config({ dwindle = { split_width_multiplier = 0/0, default_split_ratio = 0/0 } })",
        );
        assert_eq!(s.dwindle.split_width_multiplier, 1.0, "not a number");
        assert_eq!(s.dwindle.default_split_ratio, 1.0, "not a number");
        for key in [
            "dwindle.split_width_multiplier",
            "dwindle.default_split_ratio",
        ] {
            assert!(
                notices[NO_EFFECT].iter().any(|n| n.starts_with(key)),
                "{key}: {notices:?}"
            );
        }

        let (_, notices) = settings_of("hl.config({ dwindle = { smart_resizing = false } })");
        assert!(
            notices[NO_EFFECT].contains("dwindle.smart_resizing"),
            "{notices:?}"
        );
    }

    #[test]
    fn scrolling_takes_hyprland_s_keys_and_meguriwm_s() {
        let (s, notices) = settings_of(
            r#"hl.config({
                general = { layout = "scrolling" },
                scrolling = {
                    column_width = 0.7,
                    direction = "right",
                    explicit_column_widths = "0.25, 0.5 ,800px, 2",
                    focus_fit_method = 2,
                    follow_focus = 2,
                    follow_min_visible = 0.6,
                    fullscreen_on_one_column = false,
                    wrap_focus = false,
                    wrap_swapcol = false,
                },
                gestures = { scrolling = { move_snap_cursor = false, move_snap_to_grid = false } },
                meguriwm = { scrolling = {
                    focus_fit = "center",
                    center_single_column = false,
                    restore_prev_on_close = false,
                    respect_min_width = false,
                    trackpad_scroll = false,
                    trackpad_scroll_speed = 2.5,
                    trackpad_invert = true,
                    wheel_scroll = false,
                    struts_left = 40,
                    struts_right = 60,
                } },
            })"#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(s.layout, LayoutKind::Scrolling);
        assert_eq!(
            s.scrolling,
            ScrollingConfig {
                column_width: ColumnWidth::Proportion(0.7),
                explicit_widths: vec![
                    ColumnWidth::Proportion(0.25),
                    ColumnWidth::Proportion(0.5),
                    ColumnWidth::Fixed(800.0),
                    ColumnWidth::Proportion(1.0),
                ],
                focus_fit: FocusFitMethod::Center,
                fullscreen_on_one_column: false,
                center_single_column: false,
                follow_focus: FollowFocusMode::Always,
                follow_min_visible: 0.6,
                wrap_focus: false,
                wrap_swapcol: false,
                restore_prev_on_close: false,
                respect_min_width: false,
                move_snap_to_grid: false,
                move_snap_cursor: false,
                struts_left: 40.0,
                struts_right: 60.0,
                direction: ScrollDirection::Right,
            }
        );
        assert!(!s.trackpad_scroll && s.trackpad_invert && !s.wheel_scroll);
        assert_eq!(s.trackpad_scroll_speed, 2.5);

        let (s, notices) = settings_of("");
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(s.layout, LayoutKind::Dwindle);
        assert_eq!(s.scrolling, ScrollingConfig::default(), "Niri's defaults");
        assert!(s.trackpad_scroll && !s.trackpad_invert && s.wheel_scroll);
        assert_eq!(s.trackpad_scroll_speed, 1.0);
    }

    #[test]
    fn resize_visuals_are_meguriwm_s_and_clipped_by_default() {
        let (s, notices) = settings_of("");
        assert!(notices.is_empty(), "{notices:?}");
        assert!(!s.scale_resizes, "clipped, at the windows' own sizes");
        assert!(!s.drag_outline);
        assert!(!s.live_resize);

        let (s, notices) = settings_of(
            r#"hl.config({ meguriwm = { resize = { scale = true, drag_outline = true, live = true } } })"#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert!(s.scale_resizes && s.drag_outline && s.live_resize);

        // Hyprland knows neither key: one that reads the same file records them.
        let config = config_of(r#"hl.config({ meguriwm = { resize = { scale = true } } })"#);
        assert_eq!(config.errors(), Vec::<String>::new());
        let (s, notices) = resolve(&config, Overrides::default());
        assert!(notices.is_empty(), "{notices:?}");
        assert!(s.scale_resizes && !s.drag_outline && !s.live_resize);
    }

    #[test]
    fn the_command_line_flags_win_over_the_resize_keys() {
        // `--no-clip` and `--drag-outline` say what the config cannot unsay: the
        // settings carry them, so that configuring the placer from them (`Tiler::configure`)
        // does not turn them off again.
        let (s, notices) = load(
            "",
            Overrides {
                no_clip: true,
                drag_outline: true,
                ..Overrides::default()
            },
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert!(s.scale_resizes && s.drag_outline);

        // The config saying otherwise changes nothing either way.
        let (s, notices) = load(
            r#"hl.config({ meguriwm = { resize = { scale = false, drag_outline = false } } })"#,
            Overrides {
                no_clip: true,
                drag_outline: true,
                ..Overrides::default()
            },
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert!(s.scale_resizes && s.drag_outline);

        // Without them, the config alone decides.
        let (s, _) = load(
            r#"hl.config({ meguriwm = { resize = { scale = true, drag_outline = false } } })"#,
            Overrides::default(),
        );
        assert!(s.scale_resizes && !s.drag_outline);
    }

    #[test]
    fn focus_fit_is_meguriwm_s_then_hyprland_s_then_on_overflow() {
        let fit = |text: &str| settings_of(text).0.scrolling.focus_fit;
        assert_eq!(
            fit(""),
            FocusFitMethod::OnOverflow,
            "not Hyprland's default 1"
        );
        for (n, want) in [
            (0, FocusFitMethod::Center),
            (1, FocusFitMethod::Fit),
            (2, FocusFitMethod::ClampedCenter),
        ] {
            assert_eq!(
                fit(&format!(
                    "hl.config({{ scrolling = {{ focus_fit_method = {n} }} }})"
                )),
                want,
                "{n}"
            );
        }
        assert_eq!(
            fit(r#"hl.config({ scrolling = { focus_fit_method = "fit" } })"#),
            FocusFitMethod::Fit
        );
        assert_eq!(
            fit(r#"hl.config({ scrolling = { focus_fit_method = 0 },
                meguriwm = { scrolling = { focus_fit = "on_overflow" } } })"#),
            FocusFitMethod::OnOverflow,
            "MeguriWM's key wins, its default too"
        );
        assert_eq!(
            fit(r#"hl.config({ meguriwm = { scrolling = { focus_fit = "clamped_center" } } })"#),
            FocusFitMethod::ClampedCenter
        );
    }

    #[test]
    fn follow_focus_takes_any_integer_and_odd_values_are_told() {
        let follow = |n: i64| {
            settings_of(&format!(
                "hl.config({{ scrolling = {{ follow_focus = {n} }} }})"
            ))
            .0
            .scrolling
            .follow_focus
        };
        assert_eq!(follow(-1), FollowFocusMode::Off);
        assert_eq!(follow(0), FollowFocusMode::Off);
        assert_eq!(follow(1), FollowFocusMode::Conditional);
        assert_eq!(follow(5), FollowFocusMode::Always);

        let (s, notices) = settings_of(
            r#"hl.config({ scrolling = { direction = "down", explicit_column_widths = "0.5, wide" },
                general = { layout = "monocle" } })"#,
        );
        assert_eq!(s.scrolling.direction, ScrollDirection::Right);
        assert_eq!(s.layout, LayoutKind::Dwindle);
        assert_eq!(
            s.scrolling.explicit_widths,
            ScrollingConfig::default().explicit_widths
        );
        let told = &notices[NO_EFFECT];
        for needle in [
            "scrolling.direction = \"down\"",
            "\"wide\" is no share",
            "general.layout = \"monocle\"",
        ] {
            assert!(
                told.iter().any(|n| n.contains(needle)),
                "{needle}: {told:?}"
            );
        }
        let (s, _) =
            settings_of(r#"hl.config({ scrolling = { explicit_column_widths = "0.01, 50px" } })"#);
        assert_eq!(
            s.scrolling.explicit_widths,
            [
                ColumnWidth::Proportion(MIN_COL_RATIO),
                ColumnWidth::Fixed(meguri_core::scrolling::MIN_COL_PX),
            ]
        );
    }

    #[test]
    fn workspace_rules_choose_layouts_and_window_rules_column_widths() {
        let (s, notices) = settings_of(
            r#"
            hl.workspace_rule({ workspace = "r[1-3]", layout = "scrolling" })
            hl.workspace_rule({ workspace = "2", layout = "dwindle" })
            hl.workspace_rule({ workspace = "special:magic", layout = "scrolling" })
            hl.workspace_rule({ workspace = "4", layout = "scrolling" }):set_enabled(false)
            hl.window_rule({ match = { class = "wide" }, scrolling_width = 1.5 })
            "#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        let rule = |f, layout| LayoutRule::new(Filter::parse(f).unwrap(), layout).unwrap();
        assert_eq!(
            s.layout_rules,
            [
                rule("r[1-3]", LayoutKind::Scrolling),
                rule("2", LayoutKind::Dwindle),
                rule("special:magic", LayoutKind::Scrolling),
            ]
        );
        assert_eq!(
            s.window_rules[0].statics,
            [meguri_core::window_rule::Static::ScrollingWidth(Some(
                ColumnWidth::Proportion(1.0)
            ))]
        );

        // A dynamic selector is an error, and chooses nothing.
        let source = Source {
            path: None,
            dir: std::env::temp_dir(),
            text: r#"hl.workspace_rule({ workspace = "w[tv1]", layout = "scrolling" })"#.into(),
        };
        let config = Config::load(&source, Rc::new(Dry)).unwrap();
        assert_eq!(config.errors().len(), 1, "{:?}", config.errors());
        let (s, _) = resolve(&config, Overrides::default());
        assert!(s.layout_rules.is_empty());
    }

    #[test]
    fn borders_take_gradients_a_turning_angle_and_a_glow() {
        let (s, notices) = settings_of(
            r#"hl.config({
                general = { col = {
                    active_border = { colors = { "rgba(33ccffee)", "rgba(00ff99ee)" }, angle = 45 },
                    inactive_border = "rgba(595959aa)",
                } },
                decoration = { glow = { enabled = true, range = 20, render_power = 2,
                    color = "rgb(ff0000)" } },
            })
            hl.animation({ leaf = "borderangle", enabled = true, speed = 50, bezier = "linear", style = "loop" })"#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        let border = s.border.unwrap();
        assert_eq!(
            border.active,
            Gradient::new(&[Color::argb(0xee33ccff), Color::argb(0xee00ff99)], 45.0)
        );
        assert_eq!(border.inactive, Gradient::solid(Color::argb(0xaa595959)));
        assert_eq!(
            border.angle,
            Some(BorderAngle {
                duration: Duration::from_secs(5),
                looping: true,
            })
        );
        assert_eq!(
            border.glow,
            Glow {
                enabled: true,
                range: 20.0,
                render_power: 2,
                active: Color::argb(0xffff0000),
                inactive: Color::argb(0xffff0000),
            },
            "color_inactive unset takes color"
        );
        let (s, notices) = settings_of(
            r#"hl.config({ decoration = { glow = { color_inactive = "rgb(00ff00)",
                color = { colors = { "rgb(0000ff)", "rgb(ff0000)" } } } } })
            hl.animation({ leaf = "borderangle", enabled = true, speed = 10, bezier = "linear" })"#,
        );
        let border = s.border.unwrap();
        assert_eq!(border.glow.inactive, Color::argb(0xff00ff00));
        assert_eq!(border.glow.active, Color::argb(0xff0000ff));
        assert_eq!(border.angle.map(|a| a.looping), Some(false), "once");
        // Explicit white is white, not `color`; left unset it is `color`.
        for (inactive, want) in [("0xffffffff", 0xffffffff), ("\"rgb(ffffff)\"", 0xffffffff)] {
            let (s, _) = settings_of(&format!(
                r#"hl.config({{ decoration = {{ glow = {{ color = "rgb(ff0000)",
                    color_inactive = {inactive} }} }} }})"#
            ));
            let glow = s.border.unwrap().glow;
            assert_eq!(glow.inactive, Color::argb(want), "{inactive}");
            assert_eq!(glow.active, Color::argb(0xffff0000));
        }
        let (s, _) =
            settings_of(r#"hl.config({ decoration = { glow = { color = "rgb(ff0000)" } } })"#);
        assert_eq!(s.border.unwrap().glow.inactive, Color::argb(0xffff0000));
        assert_eq!(
            notices[NO_EFFECT].iter().collect::<Vec<_>>(),
            ["decoration.glow.color as a gradient (its first colour is used)"]
        );
        let (s, _) = settings_of(
            r#"hl.config({ animations = { enabled = false } })
            hl.animation({ leaf = "borderangle", enabled = true, speed = 10, bezier = "linear" })"#,
        );
        assert_eq!(
            s.border.unwrap().angle,
            None,
            "no turning without animations"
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
    fn the_plain_mouse_keys_resolve_with_their_defaults_and_their_bounds() {
        let (s, notices) = settings_of("");
        assert!(notices.is_empty(), "{notices:?}");
        assert!(s.drag_title_bar);
        assert_eq!(s.title_bar_height, 28.0);
        assert!(s.resize_on_border);
        assert_eq!(s.border_grab_area, 6.0);
        let (s, notices) = settings_of(
            r#"hl.config({ meguriwm = { mouse = {
                drag_title_bar = false,
                title_bar_height = 40,
                resize_on_border = false,
                border_grab_area = 12,
            } } })"#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert!(!s.drag_title_bar);
        assert_eq!(s.title_bar_height, 40.0);
        assert!(!s.resize_on_border);
        assert_eq!(s.border_grab_area, 12.0);
        // Out of range is a config error, which leaves the default.
        type Getter = fn(&Settings) -> f64;
        let out_of_range: [(&str, f64, Getter); 2] = [
            (
                "meguriwm = { mouse = { title_bar_height = -1 } }",
                28.0,
                |s: &Settings| s.title_bar_height,
            ),
            (
                "meguriwm = { mouse = { border_grab_area = 99 } }",
                6.0,
                |s: &Settings| s.border_grab_area,
            ),
        ];
        for (text, kept, of) in out_of_range {
            let source = Source {
                path: None,
                dir: std::env::temp_dir(),
                text: format!("hl.config({{ {text} }})"),
            };
            let config = Config::load(&source, Rc::new(Dry)).unwrap();
            assert_eq!(config.errors().len(), 1, "{text}: {:?}", config.errors());
            let (s, _) = resolve(&config, Overrides::default());
            assert_eq!(of(&s), kept, "{text}");
        }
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
        assert_eq!(
            border.active,
            Gradient::new(&[Color::argb(0xffff0000), Color::argb(0xff00ff00)], 45.0)
        );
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
        assert_eq!(notices[NO_EFFECT].len(), 1, "{notices:?}");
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
                ..Overrides::default()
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

    #[test]
    fn group_options_are_used_and_go_into_the_group_config_and_border_colours() {
        let (s, notices) = settings_of(
            r#"hl.config({
                binds = { ignore_group_lock = true, movefocus_cycles_groupfirst = true },
                general = { col = {
                    nogroup_border = "0xff112233",
                    nogroup_border_active = { colors = { "0xff445566", "0xff778899" }, angle = 45 },
                } },
                group = {
                    auto_group = false,
                    insert_after_current = false,
                    focus_removed_window = false,
                    drag_into_group = "only_into_groupbar",
                    merge_groups_on_drag = false,
                    merge_groups_on_groupbar = false,
                    merge_floated_into_tiled_on_groupbar = true,
                    group_on_movetoworkspace = true,
                    col = {
                        border_active = "0xff00ff00",
                        border_inactive = "0xff0000ff",
                        border_locked_active = "0xffff0000",
                        border_locked_inactive = "0xff00ffff",
                    },
                    groupbar = {
                        enabled = false,
                        disable_when_only = true,
                        font_family = "Menlo",
                        font_size = 12,
                        font_weight_active = "bold",
                        font_weight_inactive = 300,
                        gradients = true,
                        height = 20,
                        indicator_gap = 1,
                        indicator_height = 4,
                        priority = 5,
                        render_titles = false,
                        text_offset = -2,
                        text_padding = 3,
                        scrolling = false,
                        rounding = 6,
                        rounding_power = 3.5,
                        gradient_rounding = 7,
                        gradient_rounding_power = 4.5,
                        round_only_edges = false,
                        gradient_round_only_edges = false,
                        text_color = "0xff010203",
                        text_color_inactive = "0xff040506",
                        text_color_locked_active = "0xff070809",
                        text_color_locked_inactive = "0xff0a0b0c",
                        gaps_in = 5,
                        gaps_out = 6,
                        keep_upper_gap = false,
                        stacked = true,
                        blur = true,
                        middle_click_close = false,
                        col = {
                            active = "0xff111111",
                            inactive = "0xff222222",
                            locked_active = "0xff333333",
                            locked_inactive = { colors = { "0xff444444", "0xff555555" }, angle = 90 },
                        },
                    },
                },
            })"#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        let solid = |argb| Gradient::solid(Color::argb(argb));
        let pair = |a, b, angle| Gradient::new(&[Color::argb(a), Color::argb(b)], angle);
        assert_eq!(
            s.group,
            GroupConfig {
                auto_group: false,
                insert_after_current: false,
                focus_removed_window: false,
                merge_groups_on_drag: false,
                merge_groups_on_groupbar: false,
                merge_floated_into_tiled_on_groupbar: true,
                group_on_movetoworkspace: true,
                drag_into_group: DragIntoGroup::OnlyIntoGroupbar,
                ignore_group_lock: true,
                movefocus_cycles_groupfirst: true,
                groupbar: GroupBarConfig {
                    enabled: false,
                    disable_when_only: true,
                    font_family: "Menlo".into(),
                    font_size: 12,
                    font_weight_active: 700,
                    font_weight_inactive: 300,
                    gradients: true,
                    height: 20,
                    indicator_gap: 1,
                    indicator_height: 4,
                    priority: 5,
                    render_titles: false,
                    text_offset: -2,
                    text_padding: 3,
                    scrolling: false,
                    rounding: 6,
                    rounding_power: 3.5,
                    gradient_rounding: 7,
                    gradient_rounding_power: 4.5,
                    round_only_edges: false,
                    gradient_round_only_edges: false,
                    text_color: Color::argb(0xff010203),
                    text_color_inactive: Some(Color::argb(0xff040506)),
                    text_color_locked_active: Some(Color::argb(0xff070809)),
                    text_color_locked_inactive: Some(Color::argb(0xff0a0b0c)),
                    gaps_in: 5,
                    gaps_out: 6,
                    keep_upper_gap: false,
                    stacked: true,
                    blur: true,
                    middle_click_close: false,
                    col_active: solid(0xff111111),
                    col_inactive: solid(0xff222222),
                    col_locked_active: solid(0xff333333),
                    col_locked_inactive: pair(0xff444444, 0xff555555, 90.0),
                },
            }
        );
        let border = s.border.unwrap();
        assert_eq!(border.group_active, solid(0xff00ff00));
        assert_eq!(border.group_inactive, solid(0xff0000ff));
        assert_eq!(border.group_locked_active, solid(0xffff0000));
        assert_eq!(border.group_locked_inactive, solid(0xff00ffff));
        assert_eq!(border.nogroup_active, pair(0xff445566, 0xff778899, 45.0));
        assert_eq!(border.nogroup_inactive, solid(0xff112233));
    }

    #[test]
    fn groupbar_text_colours_left_unset_fall_back_to_text_color() {
        let (s, notices) = settings_of(
            r#"hl.config({ group = { groupbar = {
                text_color = "0xff010203", text_color_locked_active = "0xff070809" } } })"#,
        );
        assert!(notices.is_empty(), "{notices:?}");
        let bar = &s.group.groupbar;
        assert_eq!(bar.text_color, Color::argb(0xff010203));
        assert_eq!(bar.text_color_inactive, None);
        assert_eq!(bar.text_color_locked_active, Some(Color::argb(0xff070809)));
        assert_eq!(bar.text_color_locked_inactive, None);
        let (s, _) = settings_of("");
        assert_eq!(s.group, GroupConfig::default());
    }
}
