//! `hl.workspace_rule` and `hl.window_rule`, with their matchers and expressions.

use super::dispatch::workspace;
use super::userdata::{WindowRuleUd, WorkspaceRuleUd};
use super::*;
use crate::config::value::parse_color;
use meguri_core::{
    Color, Gradient,
    border::MAX_STOPS,
    scrolling::{ColumnWidth, MIN_COL_RATIO},
    window_rule::{BorderColor, GroupRule},
};

const WORKSPACE_RULE_FIELDS: [(&str, value::Kind); 15] = {
    use value::Kind;
    const STR: Kind = Kind::Str { choices: &[] };
    [
        ("monitor", STR),
        ("default", Kind::Bool),
        ("persistent", Kind::Bool),
        ("gaps_in", Kind::Gap),
        ("gaps_out", Kind::Gap),
        ("float_gaps", Kind::Gap),
        (
            "border_size",
            Kind::Int {
                min: None,
                max: None,
                names: &[],
            },
        ),
        ("no_border", Kind::Bool),
        ("no_rounding", Kind::Bool),
        ("decorate", Kind::Bool),
        ("no_shadow", Kind::Bool),
        ("on_created_empty", STR),
        ("default_name", STR),
        ("layout", STR),
        ("animation", STR),
    ]
};

/// As Hyprland's `hlWorkspaceRule`: one with the same filter as an enabled rule merges
/// into it, and its handle is returned.
pub(super) fn hl_workspace_rule(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let Some(Value::Table(t)) = args.front() else {
        error(lua, "hl.workspace_rule: argument must be a table");
        return Ok(Value::Nil);
    };
    let Some(workspace) = string_of(&field(t, "workspace")) else {
        error(
            lua,
            "hl.workspace_rule: 'workspace' field is required and must be a string",
        );
        return Ok(Value::Nil);
    };
    let enabled = match field(t, "enabled") {
        Value::Boolean(b) => b,
        _ => true,
    };
    let mut pairs = Vec::new();
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, v) = pair?;
        if let Value::String(k) = k {
            pairs.push((k.to_string_lossy(), v));
        }
    }
    let (mut gaps_in, mut gaps_out, mut animation) = (None, None, None);
    let (mut monitor, mut default, mut no_shadow) = (None, None, None);
    let mut layout = None;
    for (key, v) in pairs {
        match key.as_str() {
            "workspace" | "enabled" => {}
            "layout_opts" => {
                let Value::Table(opts) = v else {
                    error(
                        lua,
                        "hl.workspace_rule: field 'layout_opts' must be a table",
                    );
                    continue;
                };
                for pair in opts.pairs::<Value, Value>() {
                    let (k, v) = pair?;
                    let Value::String(k) = k else {
                        error(
                            lua,
                            "hl.workspace_rule: field 'layout_opts' keys must be strings",
                        );
                        continue;
                    };
                    if !matches!(
                        v,
                        Value::Boolean(_) | Value::Integer(_) | Value::Number(_) | Value::String(_)
                    ) {
                        error(
                            lua,
                            format!(
                                "hl.workspace_rule: field 'layout_opts.{}' must be string, bool, or number",
                                k.to_string_lossy()
                            ),
                        );
                        continue;
                    }
                    notice(lua, NO_EFFECT, "layout_opts of hl.workspace_rule");
                }
            }
            _ => {
                let Some(&(name, kind)) = WORKSPACE_RULE_FIELDS.iter().find(|(n, _)| *n == key)
                else {
                    error(lua, format!("hl.workspace_rule: unknown field '{key}'"));
                    continue;
                };
                match value::parse(kind, &v) {
                    Err(e) => error(lua, format!("hl.workspace_rule: field '{key}': {e}")),
                    Ok(value::Value::Gap(g)) if name == "gaps_in" => gaps_in = Some(g),
                    Ok(value::Value::Gap(g)) if name == "gaps_out" => gaps_out = Some(g),
                    Ok(value::Value::Str(style)) if name == "animation" => animation = Some(style),
                    Ok(value::Value::Str(m)) if name == "monitor" => monitor = Some(m),
                    Ok(value::Value::Bool(b)) if name == "default" => default = Some(b),
                    Ok(value::Value::Bool(b)) if name == "no_shadow" => no_shadow = Some(b),
                    Ok(value::Value::Str(l)) if name == "layout" => {
                        layout = workspace_layout(lua, &workspace, &l);
                    }
                    Ok(_) => {
                        if name == "on_created_empty" {
                            st(lua)
                                .deprecated
                                .insert("on_created_empty of hl.workspace_rule");
                        }
                        notice(lua, NO_EFFECT, format!("{name} of hl.workspace_rule"));
                    }
                }
            }
        }
    }
    let (index, changed) = {
        let mut s = st(lua);
        let loading = s.loading;
        let same = s
            .workspace_rules
            .iter()
            .position(|r| r.enabled && r.workspace == workspace);
        match same {
            // The fields set win; the merge does not change whether it is enabled.
            Some(i) => {
                let r = &mut s.workspace_rules[i];
                let changed = gaps_in.is_some()
                    || gaps_out.is_some()
                    || animation.is_some()
                    || monitor.is_some()
                    || default.is_some()
                    || no_shadow.is_some()
                    || layout.is_some();
                r.gaps_in = gaps_in.or(r.gaps_in);
                r.gaps_out = gaps_out.or(r.gaps_out);
                r.animation = animation.or(r.animation.take());
                r.monitor = monitor.or(r.monitor.take());
                r.default = default.or(r.default);
                r.no_shadow = no_shadow.or(r.no_shadow);
                r.layout = layout.or(r.layout);
                (i, changed && !loading)
            }
            None => {
                let filter = Filter::parse(&workspace);
                let failed = filter.as_ref().err().cloned();
                s.workspace_rules.push(WorkspaceRuleEntry {
                    workspace: workspace.clone(),
                    filter,
                    enabled,
                    gaps_in,
                    gaps_out,
                    animation,
                    monitor,
                    default,
                    no_shadow,
                    layout,
                });
                drop(s);
                // Hyprland logs a bad filter each time it matches the rule.
                if let Some(e) = failed {
                    error(
                        lua,
                        format!("hl.workspace_rule: invalid workspace filter '{workspace}': {e}"),
                    );
                }
                let s = st(lua);
                (s.workspace_rules.len() - 1, enabled && !loading)
            }
        }
    };
    if changed {
        let host = st(lua).host.clone();
        host.reconfigure();
    }
    Ok(Value::UserData(
        lua.create_userdata(WorkspaceRuleUd(index))?,
    ))
}

/// The `layout` of a workspace rule: `dwindle` or `scrolling`, for a static filter
/// only, as a window coming or going must not switch a workspace's layout. None
/// (told) for any other.
fn workspace_layout(lua: &Lua, workspace: &str, name: &str) -> Option<LayoutKind> {
    let Some(kind) = LayoutKind::parse(name) else {
        notice(
            lua,
            NO_EFFECT,
            format!(
                "layout = \"{name}\" of hl.workspace_rule (MeguriWM lays out as dwindle or \
                 scrolling)"
            ),
        );
        return None;
    };
    match Filter::parse(workspace) {
        Ok(f) if f.is_static() => Some(kind),
        // The filter's own error is told as the rule is made.
        Err(_) => None,
        Ok(_) => {
            error(
                lua,
                format!(
                    "hl.workspace_rule: field 'layout': the workspace '{workspace}' is chosen by \
                     what it holds or where it is; a layout takes a static selector (a number, \
                     a name, special, r[..] or n[..])"
                ),
            );
            None
        }
    }
}

/// The effects of `hl.window_rule` other than those MeguriWM acts on (`float`,
/// `tile`, `pin`, `center`, `workspace`, `move`, `size`, `no_shadow`, `dim_around`,
/// `border_size`, `border_color`, `scrolling_width` and `group`), with their kinds, as
/// Hyprland's `WINDOW_RULE_EFFECT_DESCS`.
const WINDOW_RULE_EFFECTS: [(&str, value::Kind); 47] = {
    use value::Kind;
    const STR: Kind = Kind::Str { choices: &[] };
    const INT: Kind = Kind::Int {
        min: None,
        max: None,
        names: &[],
    };
    [
        ("fullscreen", Kind::Bool),
        ("maximize", Kind::Bool),
        ("pseudo", Kind::Bool),
        ("no_initial_focus", Kind::Bool),
        ("fullscreen_state", STR),
        ("monitor", STR),
        ("suppress_event", STR),
        ("content", STR),
        ("no_close_for", INT),
        (
            "rounding",
            Kind::Int {
                min: Some(0),
                max: Some(100),
                names: &[],
            },
        ),
        (
            "rounding_power",
            Kind::Float {
                min: Some(1.0),
                max: Some(10.0),
            },
        ),
        (
            "scroll_mouse",
            Kind::Float {
                min: Some(0.01),
                max: Some(10.0),
            },
        ),
        (
            "scroll_touchpad",
            Kind::Float {
                min: Some(0.01),
                max: Some(10.0),
            },
        ),
        ("animation", STR),
        ("idle_inhibit", STR),
        ("opacity", STR),
        ("tag", STR),
        // Expression vec2s, read by `expression_vec2`.
        ("max_size", STR),
        ("min_size", STR),
        ("persistent_size", Kind::Bool),
        ("allows_input", Kind::Bool),
        ("decorate", Kind::Bool),
        ("focus_on_activate", Kind::Bool),
        ("keep_aspect_ratio", Kind::Bool),
        ("nearest_neighbor", Kind::Bool),
        ("no_anim", Kind::Bool),
        ("no_blur", Kind::Bool),
        ("no_dim", Kind::Bool),
        ("no_focus", Kind::Bool),
        ("no_follow_mouse", Kind::Bool),
        ("no_max_size", Kind::Bool),
        ("no_glow", Kind::Bool),
        ("no_wobble", Kind::Bool),
        ("no_shortcuts_inhibit", Kind::Bool),
        ("opaque", Kind::Bool),
        ("force_rgbx", Kind::Bool),
        ("sync_fullscreen", Kind::Bool),
        ("immediate", Kind::Bool),
        ("xray", Kind::Bool),
        ("render_unfocused", Kind::Bool),
        ("no_screen_share", Kind::Bool),
        ("no_vrr", Kind::Bool),
        ("no_auto_hdr", Kind::Bool),
        ("stay_focused", Kind::Bool),
        ("confine_pointer", Kind::Bool),
        ("no_xdg_drags", Kind::Bool),
        ("tonemap", STR),
    ]
};

/// A match value as Hyprland turns it into a string: a boolean as `true` or
/// `false`, a number as an integer (`lua_tointeger`: 0 for one with a fraction).
fn match_text(v: &Value) -> Option<String> {
    match v {
        Value::Boolean(b) => Some(b.to_string()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Number(n) if n.fract() == 0.0 && n.is_finite() => Some((*n as i64).to_string()),
        Value::Number(_) => Some("0".into()),
        Value::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

/// Hyprland's `truthy`: `1`, or a string starting with `true`, `yes` or `on` in any
/// case.
fn truthy_text(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    s == "1" || ["true", "yes", "on"].iter().any(|p| lower.starts_with(p))
}

/// `std::stoi`: the integer at the start, after spaces; 0 if there is none.
fn stoi(s: &str) -> i64 {
    let s = s.trim_start();
    let end = s
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || (i == 0 && matches!(c, '+' | '-'))))
        .map_or(s.len(), |(i, _)| i);
    s[..end].parse().unwrap_or(0)
}

/// The match properties of `hl.window_rule` that no window has in MeguriWM.
const NO_SUCH_MATCH: [&str; 9] = [
    "xwayland",
    "content",
    "xdg_tag",
    "tag",
    "modal",
    "fullscreen",
    "fullscreen_state_internal",
    "fullscreen_state_client",
    "namespace",
];

/// Whether the regex atom immediately before `chars[i]` looks numeric (a digit,
/// `\d`, `[...]`, or one of those with a quantifier like `+`, `*`, `?`, `{...}`).
fn numeric_atom_before(chars: &[char], i: usize) -> bool {
    if i == 0 {
        return false;
    }
    let atom = match chars[i - 1] {
        '+' | '*' | '?' => i.checked_sub(2),
        '}' => (0..i - 1)
            .rev()
            .find(|&j| chars[j] == '{')
            .and_then(|j| j.checked_sub(1)),
        _ => Some(i - 1),
    };
    let Some(idx) = atom else {
        return false;
    };
    chars[idx].is_ascii_digit()
        || chars[idx] == ']'
        || (chars[idx] == 'd' && idx > 0 && chars[idx - 1] == '\\')
}

/// Heuristic for a Lua pattern escape (`%.`, `%-`, `%+`, `%*`, `%?`, `%(`, `%)`,
/// `%[`, `%]`, `%^`, `%$`) written where MeguriWM expects a Rust regular expression.
/// Ignores regex-escaped `\%`, character classes `[...]`, and likely percentages
/// such as `100%$`, `^[0-9]+%$`, or `^\d+%.*`.
fn looks_like_lua_pattern(text: &str) -> bool {
    let body = text.strip_prefix("negative:").unwrap_or(text);
    let chars: Vec<char> = body.chars().collect();
    let mut in_class = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            i += 2;
            continue;
        }
        if in_class {
            if c == ']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        if c == '[' {
            in_class = true;
            i += 1;
            continue;
        }
        if c == '%'
            && let Some(&next) = chars.get(i + 1)
            && matches!(
                next,
                '.' | '-' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '^' | '$'
            )
        {
            let percentage_like = numeric_atom_before(&chars, i)
                && (matches!(next, '?' | '$' | ')')
                    || (next == '.' && matches!(chars.get(i + 2), Some('*' | '+' | '?'))));
            if !percentage_like {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn match_prop(lua: &Lua, key: &str, text: &str) -> Option<Prop> {
    let pattern = |make: fn(Pattern) -> Prop| {
        let p = Pattern::new(text);
        // Hyprland's never matches without a word; this says why.
        if !p.is_valid() {
            error(
                lua,
                format!(
                    "hl.window_rule: invalid regex for '{key}': {text} (the rule never matches)"
                ),
            );
        } else if looks_like_lua_pattern(text) {
            notice(lua, LUA_PATTERN, format!("hl.window_rule {key} = {text:?}"));
        }
        Some(make(p))
    };
    if NO_SUCH_MATCH.contains(&key) {
        notice(
            lua,
            NO_EFFECT,
            format!("the {key} match of hl.window_rule (no window has it)"),
        );
    }
    match key {
        "class" => pattern(Prop::Class),
        "title" => pattern(Prop::Title),
        "initial_class" => pattern(Prop::InitialClass),
        "initial_title" => pattern(Prop::InitialTitle),
        "content" => pattern(Prop::Content),
        "xdg_tag" => pattern(Prop::XdgTag),
        "float" => Some(Prop::Float(truthy_text(text))),
        "pin" => Some(Prop::Pin(truthy_text(text))),
        "focus" => Some(Prop::Focus(truthy_text(text))),
        "fullscreen" => Some(Prop::Fullscreen(truthy_text(text))),
        "group" => Some(Prop::Group(truthy_text(text))),
        "modal" => Some(Prop::Modal(truthy_text(text))),
        "xwayland" => Some(Prop::Xwayland(truthy_text(text))),
        "tag" => Some(Prop::Tag(text.to_owned())),
        "fullscreen_state_internal" => Some(Prop::FullscreenStateInternal(stoi(text))),
        "fullscreen_state_client" => Some(Prop::FullscreenStateClient(stoi(text))),
        "namespace" => Some(Prop::Namespace),
        "workspace" => {
            let filter = Filter::parse(text);
            if let Err(e) = &filter {
                error(
                    lua,
                    format!("hl.window_rule: invalid workspace filter '{text}': {e}"),
                );
            }
            Some(Prop::Workspace(filter))
        }
        _ => None,
    }
}

/// An expression vec2 (`move`, `size`): `"X Y"`, or `{ X, Y }` of numbers and
/// strings, as Hyprland's `CLuaConfigExpressionVec2`. `Ok(None)` for an empty
/// string, which takes back that of rules before.
fn expression_vec2(v: &Value) -> Result<Option<Vec2>, String> {
    let element = |v: Value| match v {
        Value::Integer(i) => Ok(i.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        Value::String(s) => Ok(s.to_string_lossy()),
        _ => Err("expression vec2 elements must be strings or numbers".to_owned()),
    };
    match v {
        Value::String(_) | Value::Integer(_) | Value::Number(_) => {
            let text = string_of(v).unwrap_or_default();
            if text.trim().is_empty() {
                return Ok(None);
            }
            Vec2::parse(&text).map(Some)
        }
        Value::Table(t) => {
            if t.raw_len() != 2 {
                return Err("expression vec2 type requires exactly 2 elements".into());
            }
            let x = element(t.raw_get(1).unwrap_or(Value::Nil))?;
            let y = element(t.raw_get(2).unwrap_or(Value::Nil))?;
            if x.is_empty() || y.is_empty() {
                return Err("expression vec2 elements must not be empty".into());
            }
            Vec2::pair(&x, &y).map(Some)
        }
        _ => Err("expression vec2 type requires an array or string".into()),
    }
}

/// The `workspace` effect: a selector, ` silent` after it to open there quietly,
/// or `unset` (or an empty one, as in Hyprland), which takes back that of rules
/// before. `Ok(None)` for a workspace MeguriWM does not have (noted).
fn rule_workspace(lua: &Lua, text: &str) -> mlua::Result<Result<Option<Static>, String>> {
    if text.is_empty() || text == "unset" {
        return Ok(Ok(Some(Static::Workspace(None))));
    }
    // As Hyprland's: `silent` anywhere makes it quiet, and the last word is dropped.
    let words: Vec<&str> = text.split(' ').collect();
    let silent = words.contains(&"silent");
    let selector = if silent {
        words[..words.len() - 1].join(" ")
    } else {
        text.to_owned()
    };
    Ok(
        match workspace(&Value::String(lua.create_string(&selector)?)) {
            Ok(Some(to)) => Ok(Some(Static::Workspace(Some((to, silent))))),
            Ok(None) => {
                notice(
                    lua,
                    NO_EFFECT,
                    format!(
                        "workspace = \"{text}\" of hl.window_rule (MeguriWM has workspaces 1 to {COUNT}, +N, -N and special ones)"
                    ),
                );
                Ok(None)
            }
            Err(e) => Err(e),
        },
    )
}

/// As Hyprland's `hlWindowRule`: one with the name of a rule made before adds to it:
/// its properties replace those of the same kind, and its effects come after.
/// MeguriWM acts on the static effects that place a window as it first manages it.
pub(super) fn hl_window_rule(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let Some(Value::Table(t)) = args.front() else {
        error(lua, "hl.window_rule: argument must be a table");
        return Ok(Value::Nil);
    };
    let name = string_of(&field(t, "name")).unwrap_or_default();
    let enabled = match field(t, "enabled") {
        Value::Boolean(b) => b,
        _ => true,
    };
    let mut props = Vec::new();
    if let Value::Table(m) = field(t, "match") {
        for pair in m.pairs::<Value, Value>() {
            let (k, v) = pair?;
            let Value::String(k) = k else {
                continue;
            };
            let key = k.to_string_lossy();
            let Some(text) = match_text(&v) else {
                error(
                    lua,
                    format!(
                        "hl.window_rule: match value for '{key}' must be string, bool, or number"
                    ),
                );
                continue;
            };
            match match_prop(lua, &key, &text) {
                Some(p) => props.push(p),
                None => error(
                    lua,
                    format!("hl.window_rule: unknown match property '{key}'"),
                ),
            }
        }
    }
    let mut pairs = Vec::new();
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, v) = pair?;
        if let Value::String(k) = k {
            pairs.push((k.to_string_lossy(), v));
        }
    }
    let mut statics = Vec::new();
    let mut dynamics = Vec::new();
    for (key, v) in pairs {
        let effect = match key.as_str() {
            "name" | "enabled" | "match" => continue,
            "no_shadow" | "dim_around" => {
                match value::parse(value::Kind::Bool, &v) {
                    Ok(value::Value::Bool(b)) => dynamics.push(if key == "no_shadow" {
                        Dynamic::NoShadow(b)
                    } else {
                        Dynamic::DimAround(b)
                    }),
                    Ok(_) => {}
                    Err(e) => error(lua, format!("hl.window_rule: field '{key}': {e}")),
                }
                continue;
            }
            "border_size" => {
                match value::parse(BORDER_SIZE, &v) {
                    Ok(value::Value::Int(n)) => {
                        if n > 0 {
                            notice(
                                lua,
                                NO_EFFECT,
                                "the width of border_size of hl.window_rule \
                                 (general.border_size is used)",
                            );
                        }
                        dynamics.push(Dynamic::BorderSize(n));
                    }
                    Ok(_) => {}
                    Err(e) => error(lua, format!("hl.window_rule: field '{key}': {e}")),
                }
                continue;
            }
            "border_color" => {
                match border_color(lua, &v) {
                    Ok(c) => dynamics.push(Dynamic::BorderColor(c)),
                    Err(e) => error(lua, format!("hl.window_rule: field '{key}': {e}")),
                }
                continue;
            }
            "float" | "tile" | "pin" | "center" => {
                value::parse(value::Kind::Bool, &v).map(|parsed| {
                    let value::Value::Bool(b) = parsed else {
                        return None;
                    };
                    Some(match key.as_str() {
                        "float" => Static::Float(b),
                        "tile" => Static::Float(!b),
                        "pin" => Static::Pin(b),
                        _ => Static::Center(b),
                    })
                })
            }
            "scrolling_width" => scrolling_width(&v),
            "move" => expression_vec2(&v).map(|e| Some(Static::Move(e))),
            "size" => expression_vec2(&v).map(|e| Some(Static::Size(e))),
            "group" => match value::parse(value::Kind::Str { choices: &[] }, &v) {
                Ok(value::Value::Str(text)) => Ok(Some(Static::Group(GroupRule::parse(&text)))),
                Ok(_) => Ok(None),
                Err(e) => Err(e),
            },
            "workspace" => match value::parse(value::Kind::Str { choices: &[] }, &v) {
                Ok(value::Value::Str(text)) => rule_workspace(lua, &text)?,
                Ok(_) => Ok(None),
                Err(e) => Err(e),
            },
            _ => {
                let Some(&(name, kind)) = WINDOW_RULE_EFFECTS.iter().find(|(n, _)| *n == key)
                else {
                    error(lua, format!("hl.window_rule: unknown field '{key}'"));
                    continue;
                };
                let parsed = if matches!(name, "max_size" | "min_size") {
                    expression_vec2(&v).map(drop)
                } else {
                    value::parse(kind, &v).map(drop)
                };
                if let Err(e) = parsed {
                    error(lua, format!("hl.window_rule: field '{key}': {e}"));
                    continue;
                }
                notice(lua, NO_EFFECT, format!("{name} of hl.window_rule"));
                continue;
            }
        };
        match effect {
            Ok(Some(e)) => statics.push(e),
            Ok(None) => {}
            Err(e) => error(lua, format!("hl.window_rule: field '{key}': {e}")),
        }
    }
    let (index, changed) = {
        let mut s = st(lua);
        let loading = s.loading;
        let same = (!name.is_empty())
            .then(|| s.window_rules.iter().position(|r| r.name == name))
            .flatten();
        let index = match same {
            Some(i) => i,
            None => {
                s.window_rules.push(WindowRuleEntry {
                    name,
                    enabled,
                    rule: WindowRule::default(),
                });
                s.window_rules.len() - 1
            }
        };
        let r = &mut s.window_rules[index];
        let changed = r.enabled != enabled
            || !props.is_empty()
            || !statics.is_empty()
            || !dynamics.is_empty();
        r.enabled = enabled;
        for p in props {
            r.rule.matcher.set(p);
        }
        r.rule.statics.extend(statics);
        r.rule.dynamics.extend(dynamics);
        (index, changed && !loading)
    };
    if changed {
        let host = st(lua).host.clone();
        host.reconfigure();
    }
    Ok(Value::UserData(lua.create_userdata(WindowRuleUd(index))?))
}

/// `scrolling_width`: a share of the screen, kept within `MIN_COL_RATIO..=1`; an
/// empty string takes back that of rules before.
fn scrolling_width(v: &Value) -> Result<Option<Static>, String> {
    if let Value::String(s) = v
        && s.to_string_lossy().trim().is_empty()
    {
        return Ok(Some(Static::ScrollingWidth(None)));
    }
    let kind = value::Kind::Float {
        min: None,
        max: None,
    };
    match value::parse(kind, v)? {
        value::Value::Float(w) if w.is_finite() => Ok(Some(Static::ScrollingWidth(Some(
            ColumnWidth::Proportion(w.clamp(MIN_COL_RATIO, 1.0)),
        )))),
        value::Value::Float(w) => Err(format!("{w} is not a width")),
        _ => Ok(None),
    }
}

const BORDER_SIZE: value::Kind = value::Kind::Int {
    min: None,
    max: None,
    names: &[],
};

/// As Hyprland's: a colour or a gradient table gives the active side only; any other
/// string is read in the old syntax ([`legacy_border_color`]).
fn border_color(lua: &Lua, v: &Value) -> Result<BorderColor, String> {
    if let Value::Table(t) = v
        && t.raw_get::<Value>("whole_monitor")
            .is_ok_and(|w| matches!(w, Value::Boolean(true)))
    {
        notice(
            lua,
            NO_EFFECT,
            "whole_monitor of border_color of hl.window_rule",
        );
    }
    match value::parse(value::Kind::Gradient, v) {
        // Hyprland reads it again as a string, which takes 10 at most.
        Ok(value::Value::Gradient { colors, .. }) if colors.len() > MAX_STOPS => {
            Err(format!("more than {MAX_STOPS} colours in one gradient"))
        }
        Ok(value::Value::Gradient { colors, angle }) => Ok(BorderColor {
            active: Some(gradient(&colors, angle)),
            inactive: None,
        }),
        Ok(_) => Ok(BorderColor::default()),
        Err(e) => match v {
            Value::String(s) => legacy_border_color(lua, &s.to_string_lossy()),
            _ => Err(e),
        },
    }
}

/// Hyprland's `parseBorderColorRule`: two colours are the active and the inactive one;
/// else the colours up to the first `Ndeg` (its angle) are the active gradient, and the
/// rest the inactive one.
fn legacy_border_color(lua: &Lua, text: &str) -> Result<BorderColor, String> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let color = |t: &str| parse_color(t).ok_or_else(|| format!("\"{t}\" is not a colour"));
    if let [a, b] = tokens[..]
        && !b.contains("deg")
        && a != "whole_monitor"
        && b != "whole_monitor"
    {
        return Ok(BorderColor {
            active: Some(gradient(&[color(a)?], 0.0)),
            inactive: Some(gradient(&[color(b)?], 0.0)),
        });
    }
    let mut sides: [(Vec<u32>, f64); 2] = Default::default();
    let mut active = true;
    for t in tokens {
        if t == "whole_monitor" {
            notice(
                lua,
                NO_EFFECT,
                "whole_monitor of border_color of hl.window_rule",
            );
            continue;
        }
        let side = &mut sides[usize::from(!active)];
        if t.contains("deg") {
            // As Hyprland, all but the last 3 bytes, wherever `deg` is; `get`, as they
            // may end within a character.
            side.1 = t
                .get(..t.len() - 3)
                .and_then(|n| n.parse::<i64>().ok())
                .ok_or_else(|| format!("\"{t}\" is not an angle"))? as f64;
            active = false;
        } else {
            side.0.push(color(t)?);
        }
    }
    if sides.iter().any(|(c, _)| c.len() > MAX_STOPS) {
        return Err(format!(
            "\"{text}\" has more than {MAX_STOPS} colours in one gradient"
        ));
    }
    if sides.iter().all(|(c, _)| c.is_empty()) {
        return Err(format!("\"{text}\" has no colours"));
    }
    let [a, i] = sides.map(|(c, angle)| (!c.is_empty()).then(|| gradient(&c, angle)));
    Ok(BorderColor {
        active: a,
        inactive: i,
    })
}

fn gradient(argb: &[u32], angle: f64) -> Gradient {
    let colors: Vec<Color> = argb.iter().map(|&c| Color::argb(c)).collect();
    Gradient::new(&colors, angle)
}
