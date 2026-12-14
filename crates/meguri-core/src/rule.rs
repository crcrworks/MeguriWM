//! Hyprland matches a rule every time it reads one, so a filter on a workspace's state
//! (`w[tv1]`) follows it. What MeguriWM lacks (named workspaces, fullscreen) is still
//! parsed, and matches as Hyprland's would with none of it.

use crate::event::{Display, Monitor};
use crate::layout::{Gaps, LayoutKind, Sides};
use crate::monitor::{MonitorRef, resolve_monitor};
use crate::workspace::{Special, Workspace as WorkspaceId};
use std::borrow::Borrow;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    Number(u32),
    /// A named workspace (`name:X`, or a bare name): MeguriWM has none.
    Name(String),
    Special(Special),
    /// Statements (`w[tv1] s[false]`), all of which must hold.
    Statements(Vec<Statement>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Statement {
    Range(u32, u32),
    Special(bool),
    Named(bool),
    Prefix(String),
    Suffix(String),
    /// `m[M]`: on the monitor M. `None` for a selector that names none (`+x`),
    /// which Hyprland's resolves to no monitor either.
    Monitor(Option<Selector>),
    Windows {
        count: Count,
        from: u32,
        to: u32,
    },
    /// `f[S]`: the fullscreen state, from -1 (no window fullscreen) to 2.
    Fullscreen(i32),
}

/// The text of a name or `desc:` is taken out as it is parsed, so that matching
/// takes no lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    /// The display with this UUID (any case), or this name.
    Named(Box<str>),
    /// The display whose name starts with this.
    Desc(Box<str>),
    Place(MonitorRef),
}

impl Selector {
    fn parse(text: &str) -> Option<Self> {
        Some(match MonitorRef::parse(text)? {
            MonitorRef::Named(name) => Self::Named(name.text().as_ref().into()),
            MonitorRef::Desc(prefix) => Self::Desc(prefix.text().as_ref().into()),
            other => Self::Place(other),
        })
    }

    fn resolve(&self, screens: Screens) -> Option<Monitor> {
        let displays = screens.displays;
        let found = match self {
            Self::Named(name) => displays
                .iter()
                .find(|s| s.uuid.eq_ignore_ascii_case(name))
                .or_else(|| displays.iter().find(|s| *s.display.name == **name)),
            Self::Desc(prefix) => displays
                .iter()
                .find(|s| s.display.name.starts_with(&**prefix)),
            Self::Place(place) => return resolve_monitor(displays, screens.focused, *place),
        };
        found.map(|s| s.display.monitor)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Count {
    /// Only tiled ones (`t`, `Some(true)`) or only floating ones (`f`).
    pub tiled: Option<bool>,
    pub pinned: bool,
    pub groups: bool,
    pub visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Facts<'a> {
    pub id: WorkspaceId,
    pub tiled: usize,
    pub floating: usize,
    /// Of the floating ones, the pinned ones.
    pub pinned: usize,
    /// Of the tiled and the floating ones, the members of groups that do not show.
    pub hidden_tiled: usize,
    pub hidden_floating: usize,
    /// Groups, by where the member showing is.
    pub groups: usize,
    pub tiled_groups: usize,
    pub floating_groups: usize,
    pub monitor: Option<Monitor>,
    pub screens: Screens<'a>,
}

/// In their order, the main one first.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Screens<'a> {
    pub displays: &'a [Screen],
    pub focused: Option<Monitor>,
}

/// The UUID is read once: reading it takes a lock.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub display: Display,
    pub uuid: Arc<str>,
}

impl Screen {
    pub fn new(display: Display) -> Self {
        Self {
            uuid: display.monitor.uuid(),
            display,
        }
    }
}

impl Borrow<Display> for Screen {
    fn borrow(&self) -> &Display {
        &self.display
    }
}

impl Facts<'static> {
    /// A workspace with no window, on no display.
    pub fn empty(id: WorkspaceId) -> Self {
        Self {
            id,
            tiled: 0,
            floating: 0,
            pinned: 0,
            hidden_tiled: 0,
            hidden_floating: 0,
            groups: 0,
            tiled_groups: 0,
            floating_groups: 0,
            monitor: None,
            screens: Screens {
                displays: &[],
                focused: None,
            },
        }
    }
}

impl Facts<'_> {
    /// A window parked because its workspace is not shown counts as visible; one of a
    /// group that does not show does not. Only floating windows are pinned, so no
    /// tile counts with `p`, and grouped windows are never pinned.
    fn count(&self, count: Count) -> usize {
        if count.groups {
            return match (count.pinned, count.tiled) {
                (true, _) => 0,
                (false, Some(true)) => self.tiled_groups,
                (false, Some(false)) => self.floating_groups,
                (false, None) => self.groups,
            };
        }
        if count.pinned {
            return match count.tiled {
                Some(true) => 0,
                _ => self.pinned,
            };
        }
        let (tiled, floating) = if count.visible {
            (
                self.tiled.saturating_sub(self.hidden_tiled),
                self.floating.saturating_sub(self.hidden_floating),
            )
        } else {
            (self.tiled, self.floating)
        };
        match count.tiled {
            Some(true) => tiled,
            Some(false) => floating,
            None => tiled + floating,
        }
    }
}

impl Filter {
    /// Whether it names workspaces by what they are, not by what is in or around
    /// them (`w[...]`, `f[...]`, `s[...]`, `m[...]`): only such a filter may choose a
    /// workspace's layout, which a window coming or going must not switch.
    pub fn is_static(&self) -> bool {
        match self {
            Self::All | Self::Number(_) | Self::Name(_) | Self::Special(_) => true,
            Self::Statements(statements) => statements.iter().all(|s| {
                matches!(
                    s,
                    Statement::Range(..)
                        | Statement::Named(_)
                        | Statement::Prefix(_)
                        | Statement::Suffix(_)
                )
            }),
        }
    }

    pub fn parse(filter: &str) -> Result<Filter, String> {
        let filter = filter.trim_matches(is_space);
        if filter.is_empty() {
            return Ok(Filter::All);
        }
        if let Some(address) = filter.strip_prefix("name:") {
            if address.is_empty() {
                return Err("named workspace address cannot be empty".into());
            }
            if is_number(address) {
                return Err("name: cannot name a workspace with a number".into());
            }
            return Ok(Filter::Name(address.to_owned()));
        }
        if filter == "special" || filter.starts_with("special:") {
            if filter == "special:" {
                return Err("special workspace address cannot be empty".into());
            }
            return Ok(Filter::Special(Special::named(
                filter.strip_prefix("special:").unwrap_or(Special::DEFAULT),
            )));
        }
        match number::<u32>(filter) {
            Ok(0) => return Err("workspace number must be positive".into()),
            Ok(n) => return Ok(Filter::Number(n)),
            Err(e) if filter.bytes().all(|b| b.is_ascii_digit()) => return Err(e.into()),
            Err(_) => {}
        }
        if !filter.contains('[') {
            return Ok(Filter::Name(filter.to_owned()));
        }
        let bytes = filter.as_bytes();
        let mut statements = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if is_space(char::from(bytes[i])) {
                i += 1;
                continue;
            }
            // The character that names the statement. Hyprland takes a byte, so a
            // character beyond ASCII is never followed by '['.
            let kind = filter[i..].chars().next().unwrap_or(' ');
            let open = i + kind.len_utf8();
            if !kind.is_ascii() || bytes.get(open) != Some(&b'[') {
                return Err(format!("expected '[' after '{kind}' at offset {i}"));
            }
            let Some(close) = filter[open + 1..].find(']').map(|c| c + open + 1) else {
                return Err(format!("unterminated '{kind}' statement at offset {i}"));
            };
            let statement = statement(kind, &filter[open + 1..close])
                .map_err(|e| format!("{e} at offset {i}"))?;
            statements.push(statement);
            i = close + 1;
        }
        if statements.is_empty() {
            return Err("non-empty workspace filter contains no statements".into());
        }
        Ok(Filter::Statements(statements))
    }

    pub fn matches(&self, ws: &Facts) -> bool {
        match self {
            Filter::All => true,
            Filter::Number(n) => ws.id == number_id(*n),
            Filter::Special(s) => ws.id == WorkspaceId::Special(*s),
            Filter::Name(_) => false,
            Filter::Statements(statements) => statements.iter().all(|s| s.matches(ws)),
        }
    }
}

impl Statement {
    fn matches(&self, ws: &Facts) -> bool {
        // A numbered workspace's name is its number, a special one's `special:X`.
        let name = || ws.id.to_string();
        match self {
            Statement::Range(from, to) => match ws.id {
                WorkspaceId::Number(n) => (*from..=*to).contains(&u32::from(n)),
                WorkspaceId::Special(_) => false,
            },
            Statement::Special(special) => matches!(ws.id, WorkspaceId::Special(_)) == *special,
            // Only a numbered workspace with a name is named, in Hyprland: none here.
            Statement::Named(named) => !named,
            Statement::Prefix(p) => name().starts_with(p.as_str()),
            Statement::Suffix(s) => name().ends_with(s.as_str()),
            Statement::Monitor(selector) => {
                ws.monitor.is_some()
                    && selector
                        .as_ref()
                        .is_some_and(|s| s.resolve(ws.screens) == ws.monitor)
            }
            Statement::Windows { count, from, to } => {
                let n = ws.count(*count);
                u32::try_from(n).is_ok_and(|n| (*from..=*to).contains(&n))
            }
            Statement::Fullscreen(state) => *state == -1,
        }
    }
}

fn statement(kind: char, value: &str) -> Result<Statement, String> {
    if value.is_empty() {
        return Err(format!("{kind} statement cannot be empty"));
    }
    match kind {
        'r' => range(value, kind).map(|(a, b)| Statement::Range(a, b)),
        's' => boolean(value, kind).map(Statement::Special),
        'n' => {
            if value == "s:" {
                return Err("n prefix statement cannot be empty".into());
            }
            if value == "e:" {
                return Err("n suffix statement cannot be empty".into());
            }
            if let Some(p) = value.strip_prefix("s:") {
                return Ok(Statement::Prefix(p.to_owned()));
            }
            if let Some(s) = value.strip_prefix("e:") {
                return Ok(Statement::Suffix(s.to_owned()));
            }
            boolean(value, kind).map(Statement::Named)
        }
        'm' => Ok(Statement::Monitor(Selector::parse(value))),
        'w' => {
            let mut count = Count::default();
            let mut rest = value;
            while let Some(flag) = rest.chars().next() {
                let seen = match flag {
                    't' | 'f' if count.tiled.is_some() => {
                        return Err("w statement contains duplicate or conflicting flags".into());
                    }
                    't' => {
                        count.tiled = Some(true);
                        false
                    }
                    'f' => {
                        count.tiled = Some(false);
                        false
                    }
                    'p' => std::mem::replace(&mut count.pinned, true),
                    'g' => std::mem::replace(&mut count.groups, true),
                    'v' => std::mem::replace(&mut count.visible, true),
                    _ => break,
                };
                if seen {
                    return Err("w statement contains duplicate flags".into());
                }
                rest = &rest[1..];
            }
            if rest.is_empty() {
                return Err("w statement is missing a count".into());
            }
            let (from, to) = if rest.contains('-') {
                range(rest, kind)?
            } else {
                let n = number::<u32>(rest)
                    .map_err(|_| format!("invalid w statement count '{rest}'"))?;
                (n, n)
            };
            Ok(Statement::Windows { count, from, to })
        }
        'f' => match number::<i32>(value) {
            Ok(s) if (-1..=2).contains(&s) => Ok(Statement::Fullscreen(s)),
            _ => Err(format!(
                "f statement expects a fullscreen state from -1 to 2, got '{value}'"
            )),
        },
        _ => Err(format!("unknown workspace filter statement '{kind}'")),
    }
}

/// `A-B` with 1 ≤ A ≤ B (`parsePositiveRange`).
fn range(value: &str, kind: char) -> Result<(u32, u32), String> {
    let shape = || format!("{kind} statement expects a range such as {kind}[1-5]");
    let Some((a, b)) = value.split_once('-') else {
        return Err(shape());
    };
    if a.is_empty() || b.is_empty() || b.contains('-') {
        return Err(shape());
    }
    let from = number::<u32>(a)?;
    let to = number::<u32>(b)?;
    if from < 1 || to < from {
        return Err(format!(
            "{kind} statement range must be positive and ordered"
        ));
    }
    Ok((from, to))
}

/// A boolean as Hyprland's filter reads one: by its start, else an integer.
fn boolean(value: &str, kind: char) -> Result<bool, String> {
    if ["true", "yes", "on"].iter().any(|p| value.starts_with(p)) {
        return Ok(true);
    }
    if ["false", "no", "off"].iter().any(|p| value.starts_with(p)) {
        return Ok(false);
    }
    number::<i64>(value)
        .map(|n| n != 0)
        .map_err(|_| format!("{kind} statement expects a boolean"))
}

fn number_id(n: u32) -> WorkspaceId {
    match u8::try_from(n) {
        Ok(n) => WorkspaceId::Number(n),
        // No workspace has it: 0 is never one.
        Err(_) => WorkspaceId::Number(0),
    }
}

/// Whether `c` is a space as `std::isspace` takes one: ASCII only, `\v` too.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// Whether `s` is a number as hyprutils' `isNumber2` takes it: digits, after an
/// optional `-`.
fn is_number(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// An integer as hyprutils' `strToNumber` reads one (`std::from_chars`): decimal,
/// or hexadecimal after `0x`; no spaces, no `+`, and for unsigned types no `-`.
fn number<T: TryFrom<i128>>(s: &str) -> Result<T, &'static str> {
    const BAD: &str = "bad input";
    const RANGE: &str = "out of range";
    // `huParseErrorToString` writes garbage at the end as bad input as well.
    const GARBAGE: &str = BAD;
    let (digits, radix) = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => (hex, 16),
        None => (s, 10),
    };
    let (negative, digits) = match digits.strip_prefix('-') {
        Some(d) if radix == 10 => (true, d),
        _ => (false, digits),
    };
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    if end == 0 {
        return Err(BAD);
    }
    let magnitude = i128::from_str_radix(&digits[..end], radix).map_err(|_| RANGE)?;
    let value = if negative { -magnitude } else { magnitude };
    // `from_chars` takes no sign for an unsigned type.
    if negative && T::try_from(-1).is_err() {
        return Err(BAD);
    }
    let value = T::try_from(value).map_err(|_| RANGE)?;
    if end != digits.len() {
        return Err(GARBAGE);
    }
    Ok(value)
}

#[derive(Clone, Debug, PartialEq)]
pub struct GapRule {
    pub filter: Filter,
    pub inner: Option<Sides>,
    pub outer: Option<Sides>,
}

/// `workspace_rule({ layout = ... })`: of a static filter only ([`Filter::is_static`]).
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutRule {
    pub filter: Filter,
    pub layout: LayoutKind,
}

impl LayoutRule {
    /// An error for a filter on what a workspace holds or where it is.
    pub fn new(filter: Filter, layout: LayoutKind) -> Result<Self, String> {
        if !filter.is_static() {
            return Err("a workspace's layout takes only a static workspace selector".into());
        }
        Ok(Self { filter, layout })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyleRule {
    pub filter: Filter,
    pub style: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShadowRule {
    pub filter: Filter,
    pub no_shadow: bool,
}

pub fn no_shadow(rules: &[ShadowRule], ws: &Facts) -> bool {
    rules
        .iter()
        .rev()
        .find(|r| r.filter.matches(ws))
        .is_some_and(|r| r.no_shadow)
}

pub fn style<'a>(rules: &'a [StyleRule], ws: &Facts) -> Option<&'a str> {
    rules
        .iter()
        .rev()
        .find(|r| r.filter.matches(ws))
        .map(|r| r.style.as_str())
}

/// The layout of workspace `ws`: the last matching rule's, else `base`. Rules are
/// static, so only the workspace itself is matched.
pub fn layout(rules: &[LayoutRule], base: LayoutKind, ws: WorkspaceId) -> LayoutKind {
    if rules.is_empty() {
        return base;
    }
    let facts = Facts::empty(ws);
    rules
        .iter()
        .rev()
        .find(|r| r.filter.matches(&facts))
        .map_or(base, |r| r.layout)
}

/// Later matching rules win, as Hyprland merges matching rules.
pub fn gaps(rules: &[GapRule], base: Gaps, ws: &Facts) -> Gaps {
    let mut gaps = base;
    for rule in rules.iter().filter(|r| r.filter.matches(ws)) {
        if let Some(inner) = rule.inner {
            gaps.inner = inner;
        }
        if let Some(outer) = rule.outer {
            gaps.outer = outer;
        }
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(number: u8, tiled: usize, floating: usize) -> Facts<'static> {
        Facts {
            tiled,
            floating,
            ..Facts::empty(WorkspaceId::Number(number))
        }
    }

    fn matches(filter: &str, ws: Facts<'_>) -> bool {
        Filter::parse(filter).unwrap().matches(&ws)
    }

    #[test]
    fn the_last_workspace_rule_matching_says_whether_windows_have_a_shadow() {
        let rule = |filter: &str, no_shadow| ShadowRule {
            filter: Filter::parse(filter).unwrap(),
            no_shadow,
        };
        let rules = [rule("r[1-3]", true), rule("2", false)];
        assert!(no_shadow(&rules, &facts(1, 0, 0)));
        assert!(!no_shadow(&rules, &facts(2, 0, 0)));
        assert!(!no_shadow(&rules, &facts(4, 0, 0)));
    }

    #[test]
    fn window_counts_follow_the_flags() {
        let ws = facts(1, 1, 2);
        assert!(matches("w[tv1]", ws));
        assert!(matches("w[t1]", ws));
        assert!(matches("w[f2]", ws));
        assert!(matches("w[3]", ws));
        assert!(matches("w[v2-4]", ws));
        assert!(!matches("w[1]", ws));
        assert!(!matches("w[tv2]", ws));
        assert!(matches("w[p0]", ws));
        assert!(!matches("w[g1]", ws));
        assert!(matches("w[0]", facts(1, 0, 0)));
    }

    #[test]
    fn groups_count_by_where_the_member_showing_is() {
        // Two groups: one of 3 tiles, one of 2 floating windows; and a tile alone.
        let ws = Facts {
            tiled: 4,
            floating: 2,
            hidden_tiled: 2,
            hidden_floating: 1,
            groups: 2,
            tiled_groups: 1,
            floating_groups: 1,
            ..facts(1, 0, 0)
        };
        assert!(matches("w[g2]", ws));
        assert!(matches("w[tg1]", ws));
        assert!(matches("w[fg1]", ws));
        assert!(!matches("w[pg1]", ws));
        // Members that do not show are not visible.
        assert!(matches("w[t4]", ws));
        assert!(matches("w[tv2]", ws));
        assert!(matches("w[fv1]", ws));
        assert!(matches("w[v3]", ws));
        assert!(matches("w[6]", ws));
    }

    #[test]
    fn pinned_windows_are_floating_ones() {
        let ws = Facts {
            pinned: 1,
            ..facts(1, 1, 2)
        };
        assert!(matches("w[p1]", ws));
        assert!(matches("w[fp1]", ws));
        assert!(matches("w[tp0]", ws));
        assert!(!matches("w[p2]", ws));
        assert!(matches("w[f2]", ws));
    }

    #[test]
    fn statements_must_all_hold() {
        let ws = facts(3, 1, 0);
        assert!(matches("w[tv1]s[false]", ws));
        assert!(matches(" w[tv1] s[false]\x0br[2-4] ", ws));
        assert!(!matches("w[tv1] s[true]", ws));
        assert!(!matches("w[tv1] r[4-5]", ws));
        assert!(matches("n[false] f[-1]", ws));
        assert!(!matches("f[0]", ws));
        assert!(matches("n[s:3]", ws));
        assert!(matches("n[e:3]", facts(13, 0, 0)));
        assert!(!matches("n[true]", ws));
    }

    #[test]
    fn numbers_and_names_address_workspaces() {
        assert!(matches("3", facts(3, 0, 0)));
        assert!(matches("0x3", facts(3, 0, 0)));
        assert!(!matches("3", facts(2, 0, 0)));
        assert!(matches("", facts(2, 0, 0)));
        assert!(!matches("name:dev", facts(2, 0, 0)));
        assert!(!matches("dev", facts(2, 0, 0)));
        assert!(!matches("special", facts(2, 0, 0)));
    }

    /// The built-in display on the left, a DELL on its right.
    fn screens() -> Vec<Screen> {
        use crate::event::DisplayId;
        use crate::geometry::Rect;
        let display = |id, uuid: &str, name: &str, x| Display {
            id: DisplayId(id),
            monitor: Monitor::named(uuid),
            name: name.into(),
            bounds: Rect::new(x, 0.0, 1000.0, 600.0),
            visible: Rect::new(x, 30.0, 1000.0, 570.0),
            current_space: None,
            scale: 1.0,
            fullscreen_space: false,
        };
        vec![
            Screen::new(display(1, "BUILT-IN-UUID", "Built-in Retina Display", 0.0)),
            Screen::new(display(2, "DELL-UUID", "DELL U3417W", 1000.0)),
        ]
    }

    #[test]
    fn monitors_are_named_as_by_a_rule_s_monitor() {
        let displays = screens();
        let (built_in, dell) = (displays[0].display.monitor, displays[1].display.monitor);
        let on = |monitor, focused, tiled| Facts {
            monitor: Some(monitor),
            screens: Screens {
                displays: &displays,
                focused: Some(focused),
            },
            ..facts(1, tiled, 0)
        };
        for selector in ["desc:DELL", "DELL U3417W", "dell-uuid", "1", "r"] {
            let filter = format!("m[{selector}]");
            assert!(matches(&filter, on(dell, built_in, 0)), "{filter}");
            assert!(!matches(&filter, on(built_in, built_in, 0)), "{filter}");
        }
        assert!(matches("m[desc:Built-in]", on(built_in, dell, 0)));
        assert!(matches("m[0]", on(built_in, dell, 0)));
        // Counted from the focused display, as Hyprland counts them.
        assert!(matches("m[current]", on(dell, dell, 0)));
        assert!(!matches("m[current]", on(dell, built_in, 0)));
        assert!(matches("m[+1]", on(dell, built_in, 0)));
        assert!(matches("m[-1]", on(built_in, dell, 0)));
        assert!(matches("m[l]", on(built_in, dell, 0)));
        assert!(matches("m[desc:DELL] w[tv1]", on(dell, built_in, 1)));
        assert!(!matches("m[desc:DELL] w[tv1]", on(dell, built_in, 2)));
        assert!(!matches("m[desc:DELL] w[tv1]", on(built_in, built_in, 1)));
        assert!(!matches("m[desc:LG]", on(dell, dell, 0)));
        assert!(!matches("m[2]", on(dell, dell, 0)));
        assert!(!matches("m[+x]", on(dell, dell, 0)));
        assert!(!matches("m[desc:DELL]", facts(1, 0, 0)));
        assert!(Filter::parse("m[]").is_err());
    }

    #[test]
    fn only_static_filters_choose_a_layout() {
        for f in [
            "",
            "1",
            "name:web",
            "web",
            "special",
            "special:magic",
            "r[1-3]",
            "n[s:a]",
        ] {
            assert!(Filter::parse(f).unwrap().is_static(), "{f}");
        }
        for f in ["w[tv1]", "f[1]", "s[true]", "m[1]", "r[1-3] w[1]"] {
            assert!(!Filter::parse(f).unwrap().is_static(), "{f}");
        }
        let rule = |f: &str, layout| LayoutRule::new(Filter::parse(f).unwrap(), layout);
        assert!(rule("w[tv1]", LayoutKind::Scrolling).is_err());
        let rules = vec![
            rule("r[1-5]", LayoutKind::Scrolling).unwrap(),
            rule("3", LayoutKind::Dwindle).unwrap(),
            rule("special:magic", LayoutKind::Scrolling).unwrap(),
        ];
        let at = |ws| layout(&rules, LayoutKind::Dwindle, ws);
        assert_eq!(at(WorkspaceId::Number(1)), LayoutKind::Scrolling);
        assert_eq!(at(WorkspaceId::Number(3)), LayoutKind::Dwindle);
        assert_eq!(at(WorkspaceId::Number(6)), LayoutKind::Dwindle);
        assert_eq!(
            at(WorkspaceId::Special(Special::named("magic"))),
            LayoutKind::Scrolling
        );
        assert_eq!(
            layout(&[], LayoutKind::Scrolling, WorkspaceId::Number(9)),
            LayoutKind::Scrolling
        );
    }

    #[test]
    fn special_workspaces_match_their_name_and_s_true() {
        let special = |name: &str, tiled| Facts {
            id: WorkspaceId::Special(Special::named(name)),
            ..facts(1, tiled, 0)
        };
        let magic = special("magic", 1);
        assert!(matches("special:magic", magic));
        assert!(!matches("special", magic));
        assert!(matches("special", special("special", 0)));
        assert!(matches("special:special", special("special", 0)));
        assert!(matches("s[true] w[t1]", magic));
        assert!(!matches("s[false]", magic));
        assert!(matches("n[s:special:]", magic));
        assert!(matches("n[e:gic]", magic));
        assert!(matches("n[false]", magic));
        assert!(!matches("1", magic));
        assert!(!matches("r[1-10]", magic));
        assert!(!matches("magic", magic));
        assert!(!matches("special:magic", facts(1, 0, 0)));
    }

    #[test]
    fn malformed_filters_are_errors_with_hyprland_s_messages() {
        let err = |f: &str| Filter::parse(f).unwrap_err();
        assert_eq!(err("0"), "workspace number must be positive");
        assert_eq!(err("99999999999"), "out of range");
        assert_eq!(err("name:"), "named workspace address cannot be empty");
        assert_eq!(err("name:5"), "name: cannot name a workspace with a number");
        assert_eq!(err("special:"), "special workspace address cannot be empty");
        assert_eq!(err("w[tv1"), "unterminated 'w' statement at offset 0");
        assert_eq!(err("w[1] x"), "expected '[' after 'x' at offset 5");
        assert_eq!(err("w[tv]"), "w statement is missing a count at offset 0");
        assert_eq!(
            err("w[tf1]"),
            "w statement contains duplicate or conflicting flags at offset 0"
        );
        assert_eq!(
            err("w[vv1]"),
            "w statement contains duplicate flags at offset 0"
        );
        assert_eq!(
            err("w[0-1]"),
            "w statement range must be positive and ordered at offset 0"
        );
        assert_eq!(err("w[ 1]"), "invalid w statement count ' 1' at offset 0");
        assert_eq!(
            err("r[3]"),
            "r statement expects a range such as r[1-5] at offset 0"
        );
        assert_eq!(err("s[maybe]"), "s statement expects a boolean at offset 0");
        assert_eq!(
            err("n[s:]"),
            "n prefix statement cannot be empty at offset 0"
        );
        assert_eq!(err("w[]"), "w statement cannot be empty at offset 0");
        assert_eq!(
            err("f[3]"),
            "f statement expects a fullscreen state from -1 to 2, got '3' at offset 0"
        );
        assert_eq!(
            err("q[1]"),
            "unknown workspace filter statement 'q' at offset 0"
        );
    }

    #[test]
    fn matching_rules_set_the_gaps_later_ones_winning() {
        let rule = |filter: &str, inner: Option<f64>, outer: Option<f64>| GapRule {
            filter: Filter::parse(filter).unwrap(),
            inner: inner.map(Sides::all),
            outer: outer.map(Sides::all),
        };
        let rules = [
            rule("w[t1]", None, Some(300.0)),
            rule("w[t2]", None, Some(150.0)),
            rule("r[1-5]", Some(0.0), None),
            rule("2", None, Some(50.0)),
        ];
        let base = Gaps::even(5.0, 20.0);
        assert_eq!(gaps(&rules, base, &facts(1, 1, 0)), Gaps::even(0.0, 300.0));
        assert_eq!(gaps(&rules, base, &facts(1, 2, 0)), Gaps::even(0.0, 150.0));
        assert_eq!(gaps(&rules, base, &facts(2, 1, 0)), Gaps::even(0.0, 50.0));
        assert_eq!(gaps(&rules, base, &facts(7, 3, 0)), base);
    }
}
