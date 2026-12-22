//! As Hyprland's `src/config/lua/types/`.

use super::options::OPTIONS;
use mlua::{Lua, Table, Value as LuaValue};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Bool,
    /// An integer in `[min, max]` (no bound for `None`), also written as one of
    /// `names`.
    Int {
        min: Option<i64>,
        max: Option<i64>,
        names: &'static [(&'static str, i64)],
    },
    Float {
        min: Option<f64>,
        max: Option<f64>,
    },
    /// With `choices`, one of them (a choice ending in `*` takes any string that starts
    /// with the rest).
    Str {
        choices: &'static [&'static str],
    },
    Color,
    Gradient,
    Vec2 {
        x: (f64, f64),
        y: (f64, f64),
    },
    /// Four sides, as CSS writes them: a number for all four, or a table.
    Gap,
    FontWeight,
}

#[derive(Debug)]
pub struct Opt {
    pub key: &'static str,
    pub kind: Kind,
    pub default: &'static str,
    pub deprecated: bool,
}

const fn opt(key: &'static str, kind: Kind, default: &'static str) -> Opt {
    Opt {
        key,
        kind,
        default,
        deprecated: false,
    }
}

pub static MEGURIWM: &[Opt] = &[
    opt(
        "meguriwm.super",
        Kind::Str {
            choices: &["option", "command"],
        },
        "option",
    ),
    // A drag's resize is shown by its border alone (`Placer::outline`): only with
    // clips, which hold the windows where they are until the drag ends.
    opt("meguriwm.resize.drag_outline", Kind::Bool, "false"),
    // A resize drag resizes the actual window at every step (`Placer::live_resize`):
    // no transform, clip, stand-in or outline shows it elsewhere meanwhile.
    opt("meguriwm.resize.live", Kind::Bool, "false"),
    // A window whose size changes is shown scaled while its app resizes it
    // (`docs/architecture.md`): the way without clips, as `--no-clip`.
    opt("meguriwm.resize.scale", Kind::Bool, "false"),
    opt(
        "meguriwm.scrolling.focus_fit",
        Kind::Str {
            choices: &["on_overflow", "fit", "center", "clamped_center"],
        },
        "on_overflow",
    ),
    opt(
        "meguriwm.scrolling.center_single_column",
        Kind::Bool,
        "true",
    ),
    opt(
        "meguriwm.scrolling.restore_prev_on_close",
        Kind::Bool,
        "true",
    ),
    opt("meguriwm.scrolling.respect_min_width", Kind::Bool, "true"),
    opt("meguriwm.scrolling.trackpad_scroll", Kind::Bool, "true"),
    opt(
        "meguriwm.scrolling.trackpad_scroll_speed",
        Kind::Float {
            min: Some(0.1),
            max: Some(5.0),
        },
        "1.0",
    ),
    opt("meguriwm.scrolling.trackpad_invert", Kind::Bool, "false"),
    opt("meguriwm.scrolling.wheel_scroll", Kind::Bool, "true"),
    opt("meguriwm.mouse.drag_title_bar", Kind::Bool, "true"),
    opt(
        "meguriwm.mouse.title_bar_height",
        Kind::Int {
            min: Some(0),
            max: Some(200),
            names: &[],
        },
        "28",
    ),
    opt("meguriwm.mouse.resize_on_border", Kind::Bool, "true"),
    opt(
        "meguriwm.mouse.border_grab_area",
        Kind::Int {
            min: Some(0),
            max: Some(40),
            names: &[],
        },
        "6",
    ),
    opt(
        "meguriwm.scrolling.struts_left",
        Kind::Int {
            min: Some(0),
            max: Some(500),
            names: &[],
        },
        "0",
    ),
    opt(
        "meguriwm.scrolling.struts_right",
        Kind::Int {
            min: Some(0),
            max: Some(500),
            names: &[],
        },
        "0",
    ),
];

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// ARGB, or -1 for unset.
    Color(i64),
    /// ARGB colours and an angle in degrees.
    Gradient {
        colors: Vec<u32>,
        angle: f64,
    },
    Vec2(f64, f64),
    Gap([i64; 4]),
    FontWeight(i64),
}

/// The names of font weights (case-insensitive), from Hyprland's
/// `ComplexDataTypes.hpp`.
const FONT_WEIGHTS: [(&str, i64); 12] = [
    ("thin", 100),
    ("ultralight", 200),
    ("light", 300),
    ("semilight", 350),
    ("book", 380),
    ("normal", 400),
    ("medium", 500),
    ("semibold", 600),
    ("bold", 700),
    ("ultrabold", 800),
    ("heavy", 900),
    ("ultraheavy", 1000),
];

pub struct Store {
    entries: Vec<Entry>,
    index: HashMap<&'static str, usize>,
}

struct Entry {
    opt: &'static Opt,
    value: Value,
    set: bool,
}

impl Default for Store {
    fn default() -> Self {
        let entries: Vec<Entry> = OPTIONS
            .iter()
            .chain(MEGURIWM)
            .map(|opt| Entry {
                opt,
                value: default_of(opt),
                set: false,
            })
            .collect();
        let index = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.opt.key, i))
            .collect();
        Self { entries, index }
    }
}

impl Store {
    pub fn knows(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.index.get(key).map(|&i| &self.entries[i].value)
    }

    /// `key` must be known. On an error the value stays. `Ok(true)` when the value
    /// is a different one.
    pub fn set(&mut self, key: &str, value: &LuaValue) -> Result<bool, String> {
        let i = *self
            .index
            .get(key)
            .ok_or_else(|| format!("unknown config key '{key}'"))?;
        let entry = &mut self.entries[i];
        let value = parse(entry.opt.kind, value)?;
        let changed = entry.value != value;
        entry.value = value;
        entry.set = true;
        Ok(changed)
    }

    /// Whether the config set `key`, to whatever value (its default too): Hyprland's
    /// `setByUser`. False for an unknown key.
    pub fn is_set(&self, key: &str) -> bool {
        self.index.get(key).is_some_and(|&i| self.entries[i].set)
    }

    pub fn changed(&self) -> impl Iterator<Item = &'static Opt> + '_ {
        self.entries
            .iter()
            .filter(|e| e.set && e.value != default_of(e.opt))
            .map(|e| e.opt)
    }

    pub fn deprecated(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.entries
            .iter()
            .filter(|e| e.set && e.opt.deprecated)
            .map(|e| e.opt.key)
    }

    pub fn bool(&self, key: &str) -> bool {
        matches!(self.get(key), Some(Value::Bool(true)))
    }

    pub fn int(&self, key: &str) -> i64 {
        match self.get(key) {
            Some(Value::Int(v)) => *v,
            other => panic!("{key} is not an integer: {other:?}"),
        }
    }

    pub fn float(&self, key: &str) -> f64 {
        match self.get(key) {
            Some(Value::Float(v)) => *v,
            other => panic!("{key} is not a float: {other:?}"),
        }
    }

    pub fn str(&self, key: &str) -> &str {
        match self.get(key) {
            Some(Value::Str(v)) => v,
            other => panic!("{key} is not a string: {other:?}"),
        }
    }

    pub fn gap(&self, key: &str) -> [i64; 4] {
        match self.get(key) {
            Some(Value::Gap(v)) => *v,
            other => panic!("{key} is not a gap: {other:?}"),
        }
    }

    /// ARGB, or `None` for -1: Hyprland's colour left unset, which falls back to
    /// another.
    pub fn color(&self, key: &str) -> Option<u32> {
        match self.get(key) {
            Some(Value::Color(v)) => u32::try_from(*v).ok(),
            other => panic!("{key} is not a colour: {other:?}"),
        }
    }

    pub fn font_weight(&self, key: &str) -> i64 {
        match self.get(key) {
            Some(Value::FontWeight(v)) => *v,
            other => panic!("{key} is not a font weight: {other:?}"),
        }
    }

    pub fn gradient(&self, key: &str) -> (&[u32], f64) {
        match self.get(key) {
            Some(Value::Gradient { colors, angle }) => (colors, *angle),
            other => panic!("{key} is not a gradient: {other:?}"),
        }
    }
}

/// Every default in the table parses (a test checks).
pub fn default_of(opt: &Opt) -> Value {
    let text = opt.default;
    match opt.kind {
        Kind::Bool => Value::Bool(text == "true"),
        Kind::Int { .. } => Value::Int(text.parse().unwrap_or_default()),
        Kind::Float { .. } => Value::Float(text.parse().unwrap_or_default()),
        Kind::Str { .. } => Value::Str(text.to_owned()),
        Kind::Color => Value::Color(if text == "-1" {
            -1
        } else {
            parse_color(text).map_or(0, i64::from)
        }),
        Kind::Gradient => Value::Gradient {
            colors: vec![if text == "-1" {
                u32::MAX
            } else {
                parse_color(text).unwrap_or_default()
            }],
            angle: 0.0,
        },
        Kind::Vec2 { .. } => {
            let mut parts = text.split(' ').map(|p| p.parse().unwrap_or_default());
            Value::Vec2(
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
            )
        }
        Kind::Gap => Value::Gap([text.parse().unwrap_or_default(); 4]),
        Kind::FontWeight => Value::FontWeight(text.parse().unwrap_or_default()),
    }
}

fn type_name(value: &LuaValue) -> &'static str {
    match value {
        LuaValue::Integer(_) | LuaValue::Number(_) => "number",
        other => other.type_name(),
    }
}

/// A number as Lua's `tostring` writes it.
fn number_text(value: &LuaValue) -> Option<String> {
    match value {
        LuaValue::Integer(i) => Some(i.to_string()),
        LuaValue::Number(n) => Some(lua_float(*n)),
        _ => None,
    }
}

/// A float as Lua writes it (`%.14g`, with `.0` on integral values).
fn lua_float(n: f64) -> String {
    if n.is_finite() && n == n.trunc() && n.abs() < 1e15 {
        format!("{n:.1}")
    } else {
        format!("{n}")
    }
}

fn number_of(value: &LuaValue) -> Option<f64> {
    match value {
        LuaValue::Integer(i) => Some(*i as f64),
        LuaValue::Number(n) => Some(*n),
        LuaValue::String(s) => s.to_str().ok()?.trim().parse().ok(),
        _ => None,
    }
}

fn check_range<T: PartialOrd + std::fmt::Display + Copy>(
    v: T,
    min: Option<T>,
    max: Option<T>,
) -> Result<T, String> {
    let low = min.is_some_and(|m| v < m);
    let high = max.is_some_and(|m| v > m);
    if low || high {
        let bound = |b: Option<T>, inf: &str| b.map_or(inf.to_owned(), |b| b.to_string());
        return Err(format!(
            "value {v} out of range [{}, {}]",
            bound(min, "-inf"),
            bound(max, "inf")
        ));
    }
    Ok(v)
}

pub fn parse(kind: Kind, value: &LuaValue) -> Result<Value, String> {
    let wrong = |expected: &str| format!("expected {expected}, got {}", type_name(value));
    match kind {
        Kind::Bool => match value {
            LuaValue::Boolean(b) => Ok(Value::Bool(*b)),
            LuaValue::Integer(_) | LuaValue::Number(_) | LuaValue::String(_) => {
                match number_of(value) {
                    Some(0.0) => Ok(Value::Bool(false)),
                    Some(1.0) => Ok(Value::Bool(true)),
                    _ => Err(wrong("a boolean")),
                }
            }
            _ => Err(wrong("a boolean")),
        },
        Kind::Int { min, max, names } => {
            let v = match value {
                LuaValue::Integer(i) => *i,
                LuaValue::Boolean(b) => i64::from(*b),
                LuaValue::Number(n) => return Err(format!("expected an integer, got {n}")),
                LuaValue::String(s) => {
                    let s = s.to_string_lossy();
                    match names.iter().find(|(name, _)| *name == s) {
                        Some(&(_, v)) => v,
                        None if names.is_empty() => return Err(wrong("an integer")),
                        None => {
                            let all: Vec<_> =
                                names.iter().map(|(n, _)| format!("\"{n}\"")).collect();
                            return Err(format!(
                                "unknown name \"{s}\"; expected an integer or one of {}",
                                all.join(", ")
                            ));
                        }
                    }
                }
                _ => return Err(wrong("an integer")),
            };
            check_range(v, min, max).map(Value::Int)
        }
        Kind::Float { min, max } => {
            let v = match value {
                LuaValue::Boolean(b) => f64::from(u8::from(*b)),
                LuaValue::Integer(_) | LuaValue::Number(_) | LuaValue::String(_) => {
                    number_of(value).ok_or_else(|| wrong("a number"))?
                }
                _ => return Err(wrong("a number")),
            };
            check_range(v, min, max).map(Value::Float)
        }
        Kind::Str { choices } => {
            let s = match value {
                LuaValue::String(s) => s.to_string_lossy(),
                LuaValue::Integer(_) | LuaValue::Number(_) => {
                    number_text(value).unwrap_or_default()
                }
                _ => return Err(wrong("a string")),
            };
            if !choices.is_empty() && !chosen(choices, &s) {
                let all: Vec<_> = choices.iter().map(|c| format!("\"{c}\"")).collect();
                return Err(format!("\"{s}\" is not one of {}", all.join(", ")));
            }
            Ok(Value::Str(s))
        }
        Kind::Color => color_of(value).map(|c| Value::Color(i64::from(c))),
        Kind::Gradient => match value {
            LuaValue::Table(t) => {
                let colors: Table = match t.raw_get::<LuaValue>("colors") {
                    Ok(LuaValue::Table(c)) => c,
                    _ => return Err("a gradient needs colors = { ... }".into()),
                };
                let mut out = Vec::new();
                for item in colors.sequence_values::<LuaValue>() {
                    let item = item.map_err(|e| e.to_string())?;
                    match item {
                        LuaValue::String(_) | LuaValue::Integer(_) | LuaValue::Number(_) => {
                            out.push(color_of(&item)?)
                        }
                        other => {
                            return Err(format!(
                                "gradient colours must be strings or numbers, got {}",
                                type_name(&other)
                            ));
                        }
                    }
                }
                if out.is_empty() {
                    return Err("a gradient needs at least one colour".into());
                }
                let angle = match t.raw_get::<LuaValue>("angle") {
                    Ok(LuaValue::Nil) => 0.0,
                    Ok(LuaValue::Integer(i)) => i as f64,
                    Ok(LuaValue::Number(n)) => n,
                    _ => return Err("a gradient's angle must be a number".into()),
                };
                Ok(Value::Gradient { colors: out, angle })
            }
            _ => color_of(value).map(|c| Value::Gradient {
                colors: vec![c],
                angle: 0.0,
            }),
        },
        Kind::Vec2 { x, y } => {
            let (vx, vy) = match value {
                LuaValue::String(s) => {
                    let s = s.to_string_lossy();
                    let parts: Vec<f64> = s
                        .split(|c: char| c == ',' || c.is_whitespace())
                        .filter(|p| !p.is_empty())
                        .map(|p| p.parse::<f64>())
                        .collect::<Result<_, _>>()
                        .map_err(|_| format!("\"{s}\" is not two numbers"))?;
                    match parts[..] {
                        [a, b] => (a, b),
                        _ => return Err(format!("\"{s}\" is not two numbers")),
                    }
                }
                LuaValue::Table(t) => {
                    if t.raw_len() != 2 {
                        return Err("expected { x, y }".into());
                    }
                    let get = |i| number_of(&t.raw_get::<LuaValue>(i).unwrap_or(LuaValue::Nil));
                    match (get(1), get(2)) {
                        (Some(a), Some(b)) => (a, b),
                        _ => return Err("expected { x, y } of numbers".into()),
                    }
                }
                _ => return Err(wrong("a string or { x, y }")),
            };
            check_range(vx, Some(x.0), Some(x.1))?;
            check_range(vy, Some(y.0), Some(y.1))?;
            Ok(Value::Vec2(vx, vy))
        }
        // As `CLuaConfigCssGap`: a number (a numeric string too, as `lua_isnumber`
        // takes it) for every side, or a table of the sides (missing ones are 0).
        Kind::Gap => match value {
            LuaValue::Integer(i) => Ok(Value::Gap([*i; 4])),
            LuaValue::Number(_) | LuaValue::String(_) => match number_of(value) {
                Some(n) => Ok(Value::Gap([n.trunc() as i64; 4])),
                None => Err(wrong("a number or { top, right, bottom, left }")),
            },
            LuaValue::Table(t) => {
                // Read as `lua_tointeger`: a side that is not an integral number is 0.
                let side = |name: &str| {
                    let v = t.raw_get::<LuaValue>(name).unwrap_or(LuaValue::Nil);
                    match v {
                        LuaValue::Nil => Ok(0),
                        LuaValue::Integer(i) => Ok(i),
                        LuaValue::Number(_) | LuaValue::String(_) => match number_of(&v) {
                            Some(n) if n == n.trunc() => Ok(n as i64),
                            Some(_) => Ok(0),
                            None => Err(format!("css_gap \"{name}\" must be an integer")),
                        },
                        _ => Err(format!("css_gap \"{name}\" must be an integer")),
                    }
                };
                Ok(Value::Gap([
                    side("top")?,
                    side("right")?,
                    side("bottom")?,
                    side("left")?,
                ]))
            }
            _ => Err(wrong("a number or { top, right, bottom, left }")),
        },
        Kind::FontWeight => {
            let v = match value {
                LuaValue::String(s) => {
                    let s = s.to_string_lossy();
                    match s.trim().parse::<f64>() {
                        Ok(n) => n,
                        Err(_) => FONT_WEIGHTS
                            .iter()
                            .find(|(n, _)| n.eq_ignore_ascii_case(&s))
                            .map(|&(_, w)| w as f64)
                            .ok_or_else(|| format!("unknown font weight \"{s}\""))?,
                    }
                }
                LuaValue::Integer(_) | LuaValue::Number(_) => number_of(value).unwrap_or(0.0),
                _ => return Err(wrong("a number or a font weight name")),
            };
            if v < 0.0 {
                return Err(format!("font weight {v} is negative"));
            }
            Ok(Value::FontWeight(v as i64))
        }
    }
}

fn chosen(choices: &[&str], s: &str) -> bool {
    !s.is_empty()
        && choices
            .iter()
            .filter(|c| !c.is_empty())
            .any(|c| match c.strip_suffix('*') {
                Some(prefix) => s.starts_with(prefix),
                None => *c == s,
            })
}

fn color_of(value: &LuaValue) -> Result<u32, String> {
    match value {
        LuaValue::String(s) => {
            let s = s.to_string_lossy();
            parse_color(&s).ok_or_else(|| format!("\"{s}\" is not a colour"))
        }
        LuaValue::Integer(i) => u32::try_from(*i).map_err(|_| format!("{i} is not a colour")),
        LuaValue::Number(n) => Err(format!("{n} is not a colour")),
        other => Err(format!("expected a colour, got {}", type_name(other))),
    }
}

/// Parses a colour as Hyprland's `ParserUtils::parseColor` does, into ARGB:
/// `#rgb`, `#rrggbb`, `#rrggbbaa`, `0xAARRGGBB`, `rgba(r, g, b, a)`,
/// `rgba(RRGGBBAA)`, `rgb(r, g, b)`, `rgb(RRGGBB)`, or ARGB in decimal.
pub fn parse_color(text: &str) -> Option<u32> {
    let hex = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u32::from_str_radix(s, 16).ok())
            .flatten()
    };
    if let Some(rest) = text.strip_prefix('#') {
        return match rest.len() {
            3 => {
                let v = hex(rest)?;
                let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
                Some(0xff00_0000 | (r * 0x11) << 16 | (g * 0x11) << 8 | (b * 0x11))
            }
            6 => Some(0xff00_0000 | hex(rest)?),
            8 => Some(hex(rest)?.rotate_right(8)),
            _ => None,
        };
    }
    if let Some(rest) = text.strip_prefix("0x") {
        return (rest.len() <= 8).then(|| hex(rest)).flatten();
    }
    let inner = |prefix: &str| text.strip_prefix(prefix)?.strip_suffix(')');
    if let Some(inside) = inner("rgba(") {
        if !inside.contains(',') {
            return (inside.len() == 8)
                .then(|| hex(inside).map(|v| v.rotate_right(8)))
                .flatten();
        }
        let parts: Vec<&str> = inside.split(',').map(str::trim).collect();
        let [r, g, b, a] = parts[..] else {
            return None;
        };
        let a: f64 = a.parse().ok().filter(|a| (0.0..=1.0).contains(a))?;
        return Some(((a * 255.0).floor() as u32) << 24 | channels(r, g, b)?);
    }
    if let Some(inside) = inner("rgb(") {
        if !inside.contains(',') {
            return (inside.len() == 6)
                .then(|| hex(inside).map(|v| 0xff00_0000 | v))
                .flatten();
        }
        let parts: Vec<&str> = inside.split(',').map(str::trim).collect();
        let [r, g, b] = parts[..] else {
            return None;
        };
        return Some(0xff00_0000 | channels(r, g, b)?);
    }
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse::<u64>().ok().and_then(|v| u32::try_from(v).ok()))
        .flatten()
}

fn channels(r: &str, g: &str, b: &str) -> Option<u32> {
    let c = |s: &str| s.parse::<u8>().ok().map(u32::from);
    Some(c(r)? << 16 | c(g)? << 8 | c(b)?)
}

fn color_text(argb: u32) -> String {
    format!("0x{argb:08X}")
}

pub fn to_lua(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    Ok(match value {
        Value::Bool(b) => LuaValue::Boolean(*b),
        Value::Int(i) | Value::FontWeight(i) => LuaValue::Integer(*i),
        Value::Float(f) => LuaValue::Number(*f),
        Value::Str(s) => LuaValue::String(lua.create_string(s)?),
        Value::Color(c) => LuaValue::String(lua.create_string(color_text(*c as u32))?),
        Value::Gradient { colors, angle } => {
            let t = lua.create_table()?;
            let list = lua.create_sequence_from(colors.iter().map(|&c| color_text(c)))?;
            t.set("colors", list)?;
            t.set("angle", *angle)?;
            LuaValue::Table(t)
        }
        Value::Vec2(x, y) => {
            let t = lua.create_table()?;
            t.set(1, *x)?;
            t.set(2, *y)?;
            t.set("x", *x)?;
            t.set("y", *y)?;
            LuaValue::Table(t)
        }
        Value::Gap([top, right, bottom, left]) => {
            let t = lua.create_table()?;
            t.set("top", *top)?;
            t.set("right", *right)?;
            t.set("bottom", *bottom)?;
            t.set("left", *left)?;
            LuaValue::Table(t)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(key: &str) -> Kind {
        OPTIONS
            .iter()
            .chain(MEGURIWM)
            .find(|o| o.key == key)
            .unwrap()
            .kind
    }

    fn eval(code: &str) -> LuaValue {
        thread_local!(static LUA: Lua = Lua::new());
        LUA.with(|lua| lua.load(code).eval().unwrap())
    }

    fn parsed(kind: Kind, code: &str) -> Result<Value, String> {
        parse(kind, &eval(code))
    }

    #[track_caller]
    fn assert_parses(kind: Kind, cases: &[(&str, Value)], bad: &[&str]) {
        for (code, value) in cases {
            assert_eq!(parsed(kind, code).as_ref(), Ok(value), "{code}");
        }
        for code in bad {
            assert!(parsed(kind, code).is_err(), "{code}");
        }
    }

    #[test]
    fn the_table_is_sorted_and_every_default_parses() {
        assert!(OPTIONS.windows(2).all(|w| w[0].key < w[1].key));
        for o in OPTIONS {
            let ok = match o.kind {
                Kind::Bool => matches!(o.default, "true" | "false"),
                Kind::Int { .. } | Kind::Gap | Kind::FontWeight => o.default.parse::<i64>().is_ok(),
                Kind::Float { .. } => o.default.parse::<f64>().is_ok(),
                Kind::Str { .. } => true,
                Kind::Color | Kind::Gradient => {
                    o.default == "-1" || parse_color(o.default).is_some()
                }
                Kind::Vec2 { .. } => o.default.split(' ').all(|p| p.parse::<f64>().is_ok()),
            };
            assert!(ok, "{} = {:?}", o.key, o.default);
        }
    }

    #[test]
    fn colours_parse_in_every_format_hyprland_takes() {
        for (text, argb) in [
            ("#DDD", 0xffdddddd),
            ("#FAFC32", 0xfffafc32),
            ("#FA3D7B80", 0x80fa3d7b),
            ("0xeeb3ff1a", 0xeeb3ff1a),
            ("rgba(87, 187, 255, 0.933)", 0xed57bbff),
            ("rgba(57BBFFEE)", 0xee57bbff),
            ("rgb(255,68,16)", 0xffff4410),
            ("rgb(FF4410)", 0xffff4410),
            ("4279308561", 4279308561),
        ] {
            assert_eq!(parse_color(text), Some(argb), "{text}");
        }
        for bad in [
            "ee1a1a1a",
            "-1",
            "1.5",
            "rgb(256,0,0)",
            "rgba(1,2,3)",
            "#12345",
            "",
            "rgba(1,2,3,2)",
        ] {
            assert_eq!(parse_color(bad), None, "{bad}");
        }
    }

    #[test]
    fn numbers_and_booleans_take_each_other_as_hyprland_does() {
        assert_parses(
            kind("general.border_size"),
            &[("3", Value::Int(3)), ("true", Value::Int(1))],
            &["5.0", "21", "'5'"],
        );
        assert_parses(
            kind("general.resize_corner"),
            &[("'top_right'", Value::Int(2))],
            &["'Top_Right'"],
        );
        assert_parses(
            Kind::Bool,
            &[
                ("1", Value::Bool(true)),
                ("'0'", Value::Bool(false)),
                ("1.0", Value::Bool(true)),
            ],
            &["2", "'true'"],
        );
    }

    #[test]
    fn gaps_vectors_and_strings_take_their_forms() {
        assert_parses(
            Kind::Gap,
            &[
                ("7.9", Value::Gap([7; 4])),
                ("'5'", Value::Gap([5; 4])),
                (
                    "{ top = 10, right = 20, left = 2.5 }",
                    Value::Gap([10, 20, 0, 0]),
                ),
                ("{ 5, 10 }", Value::Gap([0; 4])),
                ("{ top = '4' }", Value::Gap([4, 0, 0, 0])),
            ],
            &[
                "'5 10'",
                "{ top = true }",
                "{ left = 'abc' }",
                "{ right = {} }",
                "true",
            ],
        );
        assert_parses(
            kind("decoration.shadow.offset"),
            &[
                ("'2, 3'", Value::Vec2(2.0, 3.0)),
                ("{ 2, -3 }", Value::Vec2(2.0, -3.0)),
            ],
            &["{ x = 1, y = 2 }", "'1 2 3'", "{ 251, 0 }"],
        );
        assert_parses(
            kind("input.accel_profile"),
            &[
                ("'flat'", Value::Str("flat".into())),
                ("'custom 1 2'", Value::Str("custom 1 2".into())),
            ],
            &["''", "'Flat'"],
        );
        assert_parses(
            kind("general.layout"),
            &[("5", Value::Str("5".into()))],
            &["true"],
        );
    }

    #[test]
    fn gradients_are_one_colour_or_colours_and_an_angle() {
        let gradient = |colors: &[u32], angle| Value::Gradient {
            colors: colors.to_vec(),
            angle,
        };
        assert_parses(
            Kind::Gradient,
            &[
                ("'rgba(33ccffee)'", gradient(&[0xee33ccff], 0.0)),
                ("0xee1a1a1a", gradient(&[0xee1a1a1a], 0.0)),
                (
                    "{ colors = { 'rgba(33ccffee)', '0xff00ff99' }, angle = 45 }",
                    gradient(&[0xee33ccff, 0xff00ff99], 45.0),
                ),
            ],
            &["{ colors = {} }", "'rgba(33ccffee) rgba(00ff99ee) 45deg'"],
        );
    }

    #[test]
    fn the_store_reads_back_as_lua_and_counts_only_new_values_as_changed() {
        let lua = Lua::new();
        let mut store = Store::default();
        let border = to_lua(&lua, store.get("general.col.active_border").unwrap()).unwrap();
        let colors: Table = border.as_table().unwrap().get("colors").unwrap();
        assert_eq!(colors.get::<String>(1).unwrap(), "0xFFFFFFFF");
        let gaps = to_lua(&lua, store.get("general.gaps_out").unwrap()).unwrap();
        assert_eq!(gaps.as_table().unwrap().get::<i64>("left").unwrap(), 20);
        assert!(!store.set("general.border_size", &eval("1")).unwrap());
        assert!(store.set("decoration.rounding", &eval("8")).unwrap());
        assert!(!store.set("decoration.rounding", &eval("8")).unwrap());
        assert!(store.set("general.border_size", &eval("99")).is_err());
        assert!(store.is_set("general.border_size"), "set to its default");
        assert!(store.is_set("decoration.rounding"));
        assert!(!store.is_set("decoration.glow.color_inactive"));
        assert!(!store.is_set("general.nope"));
        assert!(store.set("general.nope", &eval("1")).is_err());
        assert_eq!(store.int("general.border_size"), 1);
        let changed: Vec<_> = store.changed().map(|o| o.key).collect();
        assert_eq!(changed, ["decoration.rounding"]);
    }
}
