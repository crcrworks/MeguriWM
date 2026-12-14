//! Windows are known by window number and owning process, which last only while the app
//! runs, so a session survives a restart of MeguriWM but not of the app. [`Session::boot`]
//! keeps one of an earlier boot, whose numbers could match other windows, from being taken up.

use crate::event::{Monitor, Pid, WindowId};
use crate::geometry::{Rect, Size};
use crate::layout::{LayoutKind, Shape};
use crate::scrolling::{ColumnWidth, SavedColumn, SavedTape};
use crate::workspace::Workspace;
use crate::workspace::{COUNT, Special};
use std::fmt::Write as _;

const HEADER: &str = "meguriwm-session 5";
/// Still read: it has no groups.
const HEADER_V4: &str = "meguriwm-session 4";
/// Still read: it has no tapes.
const HEADER_V3: &str = "meguriwm-session 3";
/// Still read: its splits have no orientation, which the first layout decides.
const HEADER_V2: &str = "meguriwm-session 2";

/// How a workspace's tiles were laid out: a dwindle tree or a scrolling tape.
#[derive(Clone, Debug, PartialEq)]
pub enum SavedLayout {
    Dwindle(Shape),
    Scrolling(SavedTape),
}

impl SavedLayout {
    pub fn kind(&self) -> LayoutKind {
        match self {
            Self::Dwindle(_) => LayoutKind::Dwindle,
            Self::Scrolling(_) => LayoutKind::Scrolling,
        }
    }

    /// In layout order.
    pub fn windows(&self) -> Vec<WindowId> {
        match self {
            Self::Dwindle(shape) => shape.windows(),
            Self::Scrolling(tape) => tape
                .columns
                .iter()
                .flat_map(|c| c.tiles.iter().map(|t| t.0))
                .collect(),
        }
    }

    pub fn contains(&self, id: WindowId) -> bool {
        match self {
            Self::Dwindle(shape) => shape.contains(id),
            Self::Scrolling(tape) => tape
                .columns
                .iter()
                .any(|c| c.tiles.iter().any(|t| t.0 == id)),
        }
    }

    /// `new` in the place of `old`. Returns whether `old` was there.
    pub fn replace(&mut self, old: WindowId, new: WindowId) -> bool {
        match self {
            Self::Dwindle(shape) => shape.replace(old, new),
            Self::Scrolling(tape) => tape
                .columns
                .iter_mut()
                .flat_map(|c| c.tiles.iter_mut())
                .find(|t| t.0 == old)
                .map(|t| t.0 = new)
                .is_some(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    /// 0 when unknown, as [`crate::tiling::Tiling::session`] leaves it.
    pub boot: u64,
    pub shown: Vec<(Monitor, u8)>,
    pub special: Vec<(Monitor, Special)>,
    /// What each display that went away showed then.
    pub remembered: Vec<(Monitor, u8)>,
    pub homes: Vec<(Workspace, Monitor)>,
    /// Workspaces moved off a display that went away, and that display.
    pub returns: Vec<(Workspace, Monitor)>,
    pub windows: Vec<SavedWindow>,
    /// Per workspace, its window focused or moved there last.
    pub recent: Vec<(Workspace, WindowId)>,
    /// Per workspace with tiles, its tree (`tree` lines) or tape (`tape` lines).
    pub layouts: Vec<(Workspace, SavedLayout)>,
    /// `group` lines: in the order of their tabs.
    pub groups: Vec<SavedGroup>,
    /// `lockgroups 1`: every group locked.
    pub lock_groups: bool,
}

/// A group: its members in the order of their tabs, and which of them shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedGroup {
    pub current: usize,
    pub locked: bool,
    /// `denywindowfromgroup`: written as `denied` before the members.
    pub denied: bool,
    pub members: Vec<WindowId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedWindow {
    pub id: WindowId,
    pub pid: Pid,
    pub workspace: Workspace,
    /// The user floated a tileable window, or tiled a floating one.
    pub choice: Option<Choice>,
    /// Where a floating window of a hidden workspace goes back to when it is shown,
    /// from the origin of the display of its workspace.
    pub restore: Option<Rect>,
    pub pinned: bool,
    pub float: Option<Size>,
    /// Denied from groups (`denywindowfromgroup`).
    pub denied: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Floated,
    Tiled,
}

impl Session {
    pub fn write(&self) -> String {
        let mut out = String::new();
        out.push_str(HEADER);
        out.push('\n');
        if self.boot != 0 {
            let _ = writeln!(out, "boot {}", self.boot);
        }
        for (m, number) in &self.shown {
            let _ = writeln!(out, "shown {} {number}", encoded(&m.uuid()));
        }
        for (m, special) in &self.special {
            let _ = writeln!(
                out,
                "special {} {}",
                encoded(&m.uuid()),
                encoded(&special.name())
            );
        }
        for (m, number) in &self.remembered {
            let _ = writeln!(out, "remembered {} {number}", encoded(&m.uuid()));
        }
        for (kind, list) in [("home", &self.homes), ("return", &self.returns)] {
            for (ws, m) in list {
                let _ = writeln!(out, "{kind} {} {}", written(*ws), encoded(&m.uuid()));
            }
        }
        for w in &self.windows {
            let _ = write!(
                out,
                "window {} {} {}",
                w.id.0,
                w.pid.0,
                written(w.workspace)
            );
            match w.choice {
                Some(Choice::Floated) => out.push_str(" floated"),
                Some(Choice::Tiled) => out.push_str(" tiled"),
                None => {}
            }
            if w.pinned {
                out.push_str(" pinned");
            }
            if w.denied {
                out.push_str(" denied");
            }
            if let Some(r) = w.restore {
                let _ = write!(
                    out,
                    " restore {} {} {} {}",
                    r.origin.x, r.origin.y, r.size.width, r.size.height
                );
            }
            if let Some(s) = w.float {
                let _ = write!(out, " float {} {}", s.width, s.height);
            }
            out.push('\n');
        }
        for (ws, id) in &self.recent {
            let _ = writeln!(out, "recent {} {}", written(*ws), id.0);
        }
        if self.lock_groups {
            out.push_str("lockgroups 1\n");
        }
        for g in &self.groups {
            let _ = write!(out, "group {} {}", g.current, u8::from(g.locked));
            if g.denied {
                out.push_str(" denied");
            }
            for m in &g.members {
                let _ = write!(out, " {}", m.0);
            }
            out.push('\n');
        }
        for (ws, layout) in &self.layouts {
            match layout {
                SavedLayout::Dwindle(shape) => {
                    let _ = write!(out, "tree {}", written(*ws));
                    write_shape(shape, &mut out);
                }
                SavedLayout::Scrolling(tape) => {
                    let _ = write!(out, "tape {}", written(*ws));
                    write_tape(tape, &mut out);
                }
            }
            out.push('\n');
        }
        out
    }

    /// Reads what [`Session::write`] wrote. Anything else, or another version, is an
    /// error: the file is MeguriWM's own, so it is better not to take up half of it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines().enumerate();
        let version = match lines.next() {
            Some((_, HEADER)) => 5,
            Some((_, HEADER_V4)) => 4,
            Some((_, HEADER_V3)) => 3,
            Some((_, HEADER_V2)) => 2,
            Some((_, other)) => return Err(format!("unknown header {other:?}")),
            None => return Err("empty".into()),
        };
        let mut session = Session::default();
        for (i, line) in lines {
            let mut words = line.split_ascii_whitespace();
            let bad = || format!("line {}: {line:?}", i + 1);
            let Some(kind) = words.next() else {
                continue;
            };
            match kind {
                "boot" => session.boot = parse(words.next()).ok_or_else(bad)?,
                "shown" | "remembered" => {
                    let m = monitor(words.next()).ok_or_else(bad)?;
                    let number = number(words.next()).ok_or_else(bad)?;
                    if kind == "shown" {
                        session.shown.push((m, number));
                    } else {
                        session.remembered.push((m, number));
                    }
                }
                "special" => {
                    let m = monitor(words.next()).ok_or_else(bad)?;
                    let special = special_name(words.next()).ok_or_else(bad)?;
                    session.special.push((m, special));
                }
                "home" | "return" => {
                    let ws = workspace(&mut words).ok_or_else(bad)?;
                    let m = monitor(words.next()).ok_or_else(bad)?;
                    if kind == "home" {
                        session.homes.push((ws, m));
                    } else {
                        session.returns.push((ws, m));
                    }
                }
                "window" => {
                    let id = WindowId(parse(words.next()).ok_or_else(bad)?);
                    let pid = Pid(parse(words.next()).ok_or_else(bad)?);
                    let workspace = workspace(&mut words).ok_or_else(bad)?;
                    let mut window = SavedWindow {
                        id,
                        pid,
                        workspace,
                        choice: None,
                        restore: None,
                        pinned: false,
                        float: None,
                        denied: false,
                    };
                    while let Some(word) = words.next() {
                        match word {
                            "floated" => window.choice = Some(Choice::Floated),
                            "tiled" => window.choice = Some(Choice::Tiled),
                            "pinned" => window.pinned = true,
                            "denied" if version >= 5 => window.denied = true,
                            "restore" => {
                                let mut n = || {
                                    parse::<f64>(words.next())
                                        .filter(|v| v.is_finite())
                                        .ok_or_else(bad)
                                };
                                let (x, y, w, h) = (n()?, n()?, n()?, n()?);
                                window.restore = Some(Rect::new(x, y, w, h));
                            }
                            "float" => {
                                let mut n = || {
                                    parse::<f64>(words.next())
                                        .filter(|v| v.is_finite() && *v > 0.0)
                                        .ok_or_else(bad)
                                };
                                let (width, height) = (n()?, n()?);
                                window.float = Some(Size { width, height });
                            }
                            _ => return Err(bad()),
                        }
                    }
                    session.windows.push(window);
                    continue;
                }
                "recent" => {
                    let ws = workspace(&mut words).ok_or_else(bad)?;
                    let id = WindowId(parse(words.next()).ok_or_else(bad)?);
                    session.recent.push((ws, id));
                }
                "lockgroups" if version >= 5 => {
                    session.lock_groups = flag(words.next()).ok_or_else(bad)?;
                }
                "group" if version >= 5 => {
                    let current: usize = parse(words.next()).ok_or_else(bad)?;
                    let locked = flag(words.next()).ok_or_else(bad)?;
                    let mut words = words.peekable();
                    let denied = words.next_if_eq(&"denied").is_some();
                    let members = words
                        .map(|w| parse(Some(w)).map(WindowId))
                        .collect::<Option<Vec<WindowId>>>()
                        .ok_or_else(bad)?;
                    let mut ids = members.clone();
                    ids.sort_unstable();
                    if current >= members.len() || ids.windows(2).any(|p| p[0] == p[1]) {
                        return Err(bad());
                    }
                    session.groups.push(SavedGroup {
                        current,
                        locked,
                        denied,
                        members,
                    });
                    continue;
                }
                "tree" => {
                    let ws = workspace(&mut words).ok_or_else(bad)?;
                    let shape = read_shape(&mut words, version).ok_or_else(bad)?;
                    let mut ids = shape.windows();
                    ids.sort_unstable();
                    if ids.windows(2).any(|p| p[0] == p[1]) {
                        return Err(bad());
                    }
                    session.layouts.push((ws, SavedLayout::Dwindle(shape)));
                }
                "tape" if version >= 4 => {
                    let ws = workspace(&mut words).ok_or_else(bad)?;
                    let tape = read_tape(&mut words).ok_or_else(bad)?;
                    let mut ids = SavedLayout::Scrolling(tape.clone()).windows();
                    ids.sort_unstable();
                    if ids.windows(2).any(|p| p[0] == p[1]) {
                        return Err(bad());
                    }
                    session.layouts.push((ws, SavedLayout::Scrolling(tape)));
                    // `read_tape` takes the whole line.
                    continue;
                }
                _ => return Err(bad()),
            }
            if words.next().is_some() {
                return Err(bad());
            }
        }
        Ok(session)
    }
}

fn parse<T: std::str::FromStr>(word: Option<&str>) -> Option<T> {
    word?.parse().ok()
}

fn flag(word: Option<&str>) -> Option<bool> {
    match word? {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn number(word: Option<&str>) -> Option<u8> {
    parse(word).filter(|n| (1..=COUNT).contains(n))
}

fn monitor(word: Option<&str>) -> Option<Monitor> {
    let uuid = decoded(word?)?;
    (!uuid.is_empty()).then(|| Monitor::named(&uuid))
}

fn written(ws: Workspace) -> String {
    match ws {
        Workspace::Number(n) => format!("{n}"),
        Workspace::Special(s) => format!("special:{}", encoded(&s.name())),
    }
}

fn workspace<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<Workspace> {
    let word = words.next()?;
    if let Some(name) = word.strip_prefix("special:") {
        return Some(Workspace::special(special_name(Some(name))?));
    }
    Some(Workspace::numbered(number(Some(word))?))
}

/// The name of a special workspace: not empty, as Hyprland's `special:` alone is
/// none.
fn special_name(word: Option<&str>) -> Option<Special> {
    let name = decoded(word?)?;
    (!name.is_empty()).then(|| Special::named(&name))
}

fn encoded(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c == '%' || c.is_whitespace() || c.is_control() {
            let mut bytes = [0; 4];
            for b in c.encode_utf8(&mut bytes).bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn decoded(word: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(word.len());
    let mut rest = word.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        if b == b'%' {
            let hex = tail
                .get(..2)
                .filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
            bytes.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(b);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

/// `<active_col> <view_offset> <inhibit:0|1>`, then each column as `col <width>
/// <width before maximized|-> <active_tile> <window>:<height weight>...`.
fn write_tape(tape: &SavedTape, out: &mut String) {
    let _ = write!(
        out,
        " {} {} {}",
        tape.active_col,
        tape.view_offset,
        u8::from(tape.inhibit_scroll)
    );
    for c in &tape.columns {
        let max = c
            .maximized_restore
            .map_or_else(|| "-".to_owned(), ColumnWidth::to_spec);
        let _ = write!(out, " col {} {max} {}", c.width.to_spec(), c.active_tile);
        for (id, weight) in &c.tiles {
            let _ = write!(out, " {}:{weight}", id.0);
        }
    }
}

/// The rest of a `tape` line. A column of no windows, a number not finite or an
/// active column or window past the last is an error.
fn read_tape<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<SavedTape> {
    let active_col: usize = parse(words.next())?;
    let view_offset: f64 = parse::<f64>(words.next()).filter(|v| v.is_finite())?;
    let inhibit_scroll = match words.next()? {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    let mut columns: Vec<SavedColumn> = Vec::new();
    let mut words = words.peekable();
    while let Some(word) = words.next() {
        if word != "col" {
            return None;
        }
        let width = ColumnWidth::parse_spec(words.next()?)?;
        let maximized_restore = match words.next()? {
            "-" => None,
            spec => Some(ColumnWidth::parse_spec(spec)?),
        };
        let active_tile: usize = parse(words.next())?;
        let mut tiles = Vec::new();
        while let Some(tile) = words.next_if(|w| *w != "col") {
            let (id, weight) = tile.split_once(':')?;
            let weight: f64 = id_weight(weight)?;
            tiles.push((WindowId(id.parse().ok()?), weight));
        }
        if tiles.is_empty() || active_tile >= tiles.len() {
            return None;
        }
        columns.push(SavedColumn {
            width,
            maximized_restore,
            active_tile,
            tiles,
        });
    }
    if columns.is_empty() || active_col >= columns.len() {
        return None;
    }
    Some(SavedTape {
        active_col,
        view_offset,
        inhibit_scroll,
        columns,
    })
}

fn id_weight(word: &str) -> Option<f64> {
    word.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn write_shape(shape: &Shape, out: &mut String) {
    match shape {
        Shape::Window(id) => {
            let _ = write!(out, " w{}", id.0);
        }
        Shape::Split {
            ratio,
            split_top,
            parts,
        } => {
            let kind = if *split_top == Some(true) { "sv" } else { "sh" };
            let _ = write!(out, " {kind}{ratio}");
            write_shape(&parts[0], out);
            write_shape(&parts[1], out);
        }
    }
}

/// Deeper than any tree of windows could be is an error, so a corrupt file cannot
/// overflow the stack. Version 3 has `sh` (side by side) and `sv` (stacked) splits,
/// version 2 only `s`.
fn read_shape<'a>(words: &mut impl Iterator<Item = &'a str>, version: u8) -> Option<Shape> {
    fn read<'a>(
        words: &mut impl Iterator<Item = &'a str>,
        version: u8,
        depth: usize,
    ) -> Option<Shape> {
        if depth > 512 {
            return None;
        }
        let word = words.next()?;
        if let Some(id) = word.strip_prefix('w') {
            return Some(Shape::Window(WindowId(id.parse().ok()?)));
        }
        let (split_top, ratio) = if version >= 3 {
            if let Some(r) = word.strip_prefix("sh") {
                (Some(false), r)
            } else {
                (Some(true), word.strip_prefix("sv")?)
            }
        } else {
            (None, word.strip_prefix('s')?)
        };
        let ratio: f64 = ratio.parse().ok()?;
        if !ratio.is_finite() {
            return None;
        }
        let first = read(words, version, depth + 1)?;
        let second = read(words, version, depth + 1)?;
        Some(Shape::Split {
            ratio,
            split_top,
            parts: Box::new([first, second]),
        })
    }
    read(words, version, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(number: u8) -> Workspace {
        Workspace::numbered(number)
    }

    fn special(name: &str) -> Workspace {
        Workspace::special(Special::named(name))
    }

    fn sample() -> Session {
        let (a, b) = (Monitor::named("AAAA-1"), Monitor::named("BBBB-2"));
        Session {
            boot: 1_763_190_000_123_456,
            shown: vec![(a, 2), (b, 1)],
            special: vec![(a, Special::named("magic"))],
            remembered: vec![(Monitor::named("CCCC-3"), 4)],
            homes: vec![(ws(2), a), (ws(1), b), (special("magic"), a)],
            returns: vec![(ws(4), Monitor::named("CCCC-3"))],
            windows: vec![
                SavedWindow {
                    id: WindowId(11),
                    pid: Pid(10),
                    workspace: ws(2),
                    choice: None,
                    restore: None,
                    pinned: false,
                    float: None,
                    denied: false,
                },
                SavedWindow {
                    id: WindowId(12),
                    pid: Pid(10),
                    workspace: ws(1),
                    choice: Some(Choice::Floated),
                    restore: Some(Rect::new(-3.5, 40.0, 300.0, 200.25)),
                    pinned: true,
                    float: Some(Size {
                        width: 640.0,
                        height: 480.5,
                    }),
                    denied: true,
                },
                SavedWindow {
                    id: WindowId(13),
                    pid: Pid(20),
                    workspace: ws(2),
                    choice: Some(Choice::Tiled),
                    restore: None,
                    pinned: false,
                    float: None,
                    denied: false,
                },
                SavedWindow {
                    id: WindowId(15),
                    pid: Pid(20),
                    workspace: special("magic"),
                    choice: None,
                    restore: None,
                    pinned: false,
                    float: None,
                    denied: false,
                },
                SavedWindow {
                    id: WindowId(16),
                    pid: Pid(20),
                    workspace: special("my 100% term"),
                    choice: None,
                    restore: Some(Rect::new(10.0, 40.0, 300.0, 200.0)),
                    pinned: false,
                    float: None,
                    denied: false,
                },
            ],
            recent: vec![(ws(2), WindowId(13)), (special("magic"), WindowId(15))],
            layouts: vec![
                (
                    special("magic"),
                    SavedLayout::Dwindle(Shape::Window(WindowId(15))),
                ),
                (
                    ws(3),
                    SavedLayout::Scrolling(SavedTape {
                        active_col: 1,
                        view_offset: -147.5,
                        inhibit_scroll: true,
                        columns: vec![
                            SavedColumn {
                                width: ColumnWidth::Proportion(0.5),
                                maximized_restore: None,
                                active_tile: 1,
                                tiles: vec![(WindowId(21), 1.0), (WindowId(22), 0.25)],
                            },
                            SavedColumn {
                                width: ColumnWidth::Fixed(800.0),
                                maximized_restore: Some(ColumnWidth::Proportion(0.333)),
                                active_tile: 0,
                                tiles: vec![(WindowId(23), 1.0)],
                            },
                        ],
                    }),
                ),
                (
                    ws(2),
                    SavedLayout::Dwindle(Shape::Split {
                        ratio: 0.3333333333333333,
                        split_top: Some(false),
                        parts: Box::new([
                            Shape::Window(WindowId(11)),
                            Shape::Split {
                                ratio: 0.5,
                                split_top: Some(true),
                                parts: Box::new([
                                    Shape::Window(WindowId(13)),
                                    Shape::Window(WindowId(14)),
                                ]),
                            },
                        ]),
                    }),
                ),
            ],
            groups: vec![
                SavedGroup {
                    current: 1,
                    locked: true,
                    denied: false,
                    members: vec![WindowId(11), WindowId(14)],
                },
                SavedGroup {
                    current: 0,
                    locked: false,
                    denied: true,
                    members: vec![WindowId(23)],
                },
            ],
            lock_groups: true,
        }
    }

    #[test]
    fn a_session_reads_back_as_written() {
        let session = sample();
        let text = session.write();
        assert!(text.starts_with("meguriwm-session 5\n"));
        assert!(text.contains("tree 2 sh0.3333333333333333 w11 sv0.5 w13 w14\n"));
        assert!(text.contains("lockgroups 1\ngroup 1 1 11 14\ngroup 0 0 denied 23\n"));
        assert!(
            text.contains("tape 3 1 -147.5 1 col p0.5 - 1 21:1 22:0.25 col f800 p0.333 0 23:1\n")
        );
        assert!(text.contains(
            "window 12 10 1 floated pinned denied restore -3.5 40 300 200.25 float 640 480.5\n"
        ));
        assert!(text.contains("shown AAAA-1 2\n"));
        assert!(text.contains("special AAAA-1 magic\n"));
        assert!(text.contains("remembered CCCC-3 4\n"));
        assert!(text.contains("home special:magic AAAA-1\n"));
        assert!(text.contains("return 4 CCCC-3\n"));
        assert!(text.contains("window 15 20 special:magic\n"));
        assert!(text.contains("window 16 20 special:my%20100%25%20term restore"));
        assert!(text.contains("tree special:magic w15\n"));
        assert_eq!(Session::parse(&text), Ok(session));
    }

    #[test]
    fn anything_else_is_refused() {
        let good = sample().write();
        for bad in [
            String::new(),
            "meguriwm-session 1\n".into(),
            "meguriwm-session 6\n".into(),
            "meguriwm-session\n".into(),
            format!("{good}shown A 11\n"),
            format!("{good}shown A 0\n"),
            format!("{good}shown A 1 extra\n"),
            format!("{good}shown 1\n"),
            format!("{good}special A\n"),
            format!("{good}special A a b\n"),
            format!("{good}home 1\n"),
            format!("{good}home 11 A\n"),
            format!("{good}return special: A\n"),
            format!("{good}window 1 2 special:\n"),
            format!("{good}window 1 2 special:%2\n"),
            format!("{good}window 1 2 special:%+1\n"),
            format!("{good}window 1 2 special:%FF\n"),
            format!("{good}recent special 1\n"),
            format!("{good}window 1 2 1 restore 0 0 nan 5\n"),
            format!("{good}window 1 2 1 restore 0 0 5\n"),
            format!("{good}window 1 2 1 sideways\n"),
            format!("{good}window 1 2 1 float 300\n"),
            format!("{good}window 1 2 1 float 0 200\n"),
            format!("{good}tree 1 sh0.5 w1\n"),
            format!("{good}tree 1 w1 w2\n"),
            format!("{good}tree 1 shinf w1 w2\n"),
            format!("{good}tree 1 svNaN w1 w2\n"),
            format!("{good}tree 1 s0.5 w1 w2\n"),
            format!("{good}tree 1 sx0.5 w1 w2\n"),
            format!("{good}what 1\n"),
            format!("{good}group 0 0\n"),
            format!("{good}group 2 0 1 2\n"),
            format!("{good}group 0 2 1\n"),
            format!("{good}group 0 0 1 1\n"),
            format!("{good}group 0 0 x\n"),
            format!("{good}group x 0 1\n"),
            format!("{good}group 0 0 denied\n"),
            format!("{good}group 0 0 1 denied\n"),
            format!("{good}lockgroups\n"),
            format!("{good}lockgroups yes\n"),
            format!("{good}lockgroups 1 1\n"),
            format!("{HEADER_V4}\ngroup 0 0 1\n"),
            format!("{HEADER_V4}\nlockgroups 1\n"),
            format!("{HEADER_V4}\nwindow 1 2 1 denied\n"),
            format!("{good}tree 1 sv0.5 w1 w1\n"),
            format!("{good}boot x\n"),
            format!("{good}tape 1\n"),
            format!("{good}tape 1 0 0 0\n"),
            format!("{good}tape 1 0 0 2 col p0.5 - 0 1:1\n"),
            format!("{good}tape 1 0 nan 0 col p0.5 - 0 1:1\n"),
            format!("{good}tape 1 0 inf 0 col p0.5 - 0 1:1\n"),
            format!("{good}tape 1 1 0 0 col p0.5 - 0 1:1\n"),
            format!("{good}tape 1 0 0 0 col p0.5 - 1 1:1\n"),
            format!("{good}tape 1 0 0 0 col p0.5 - 0\n"),
            format!("{good}tape 1 0 0 0 col p0.5 - 0 1:1 col\n"),
            format!("{good}tape 1 0 0 0 col pnan - 0 1:1\n"),
            format!("{good}tape 1 0 0 0 col x0.5 - 0 1:1\n"),
            format!("{good}tape 1 0 0 0 col p0.5 q 0 1:1\n"),
            format!("{good}tape 1 0 0 0 col p0.5 - 0 1:nan\n"),
            format!("{good}tape 1 0 0 0 col p0.5 - 0 1:0\n"),
            format!("{good}tape 1 0 0 0 col p0.5 - 0 1\n"),
            format!("{good}tape 1 0 0 0 col p0.5 - 0 x:1\n"),
            format!("{good}tape 1 0 0 0 col p0.5 - 0 1:1 2:1 col f500 - 0 1:1\n"),
            format!("{good}tape 1 0 0 0 row p0.5 - 0 1:1\n"),
            format!("{HEADER_V3}\ntape 1 0 0 0 col p0.5 - 0 1:1\n"),
            format!("{HEADER}\ntree 1 {}w1\n", "sh0.5 ".repeat(600)),
            format!("{HEADER}\ntree 1 {}w1\n", "sv0.5 ".repeat(600)),
            format!("{HEADER_V2}\ntree 1 sh0.5 w1 w2\n"),
            format!("{HEADER_V2}\ntree 1 sinf w1 w2\n"),
            format!("{HEADER_V2}\ntree 1 {}w1\n", "s0.5 ".repeat(600)),
        ] {
            assert!(Session::parse(&bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            Session::parse(&format!("{HEADER}\n\n")),
            Ok(Session::default())
        );
    }

    #[test]
    fn a_session_of_version_2_reads_with_splits_of_no_orientation() {
        let text =
            "meguriwm-session 2\nshown A 2\nhome 2 A\nwindow 1 10 2\ntree 2 s0.25 w1 s0.5 w2 w3\n";
        let session = Session::parse(text).expect("version 2 still reads");
        assert_eq!(session.shown, [(Monitor::named("A"), 2)]);
        assert_eq!(session.homes, [(ws(2), Monitor::named("A"))]);
        assert_eq!(
            session.layouts,
            [(
                ws(2),
                SavedLayout::Dwindle(Shape::Split {
                    ratio: 0.25,
                    split_top: None,
                    parts: Box::new([
                        Shape::Window(WindowId(1)),
                        Shape::Split {
                            ratio: 0.5,
                            split_top: None,
                            parts: Box::new([
                                Shape::Window(WindowId(2)),
                                Shape::Window(WindowId(3))
                            ]),
                        },
                    ]),
                }),
            )]
        );
        // Written again, as version 3: an orientation not known yet is side by side.
        let again = session.write();
        assert!(again.starts_with("meguriwm-session 5\n"));
        assert!(again.contains("tree 2 sh0.25 w1 sh0.5 w2 w3\n"));
    }

    #[test]
    fn splits_of_both_orientations_read_back() {
        let text = format!("{HEADER}\ntree 1 sv0.4 sh0.6 w1 w2 sv0.5 w3 w4\n");
        let session = Session::parse(&text).unwrap();
        let SavedLayout::Dwindle(Shape::Split {
            split_top, parts, ..
        }) = &session.layouts[0].1
        else {
            panic!("a split");
        };
        assert_eq!(*split_top, Some(true));
        assert!(matches!(
            parts[0],
            Shape::Split {
                split_top: Some(false),
                ..
            }
        ));
        assert_eq!(session.write(), text);
    }

    #[test]
    fn a_session_of_version_3_reads_its_trees() {
        let text = "meguriwm-session 3\nhome 2 A\ntree 2 sv0.5 w1 w2\n";
        let session = Session::parse(text).expect("version 3 still reads");
        assert_eq!(session.layouts.len(), 1);
        assert_eq!(session.layouts[0].1.kind(), LayoutKind::Dwindle);
        assert_eq!(session.layouts[0].1.windows(), [WindowId(1), WindowId(2)]);
        assert!(session.write().starts_with("meguriwm-session 5\n"));
    }

    #[test]
    fn a_session_of_version_4_reads_with_no_groups() {
        let text = "meguriwm-session 4\nhome 2 A\nwindow 1 10 2\ntape 2 0 0 0 col p1 - 0 1:1\n";
        let session = Session::parse(text).expect("version 4 still reads");
        assert_eq!(session.layouts.len(), 1);
        assert!(session.groups.is_empty() && !session.lock_groups);
        assert!(!session.windows[0].denied);
    }

    #[test]
    fn trees_and_tapes_read_back_side_by_side() {
        let text = format!(
            "{HEADER}\ntree 1 sh0.5 w1 w2\ntape 2 0 0 0 col p1 - 0 3:1\ntape special:s 1 -10 0 col f300 - 0 4:2 5:1 col p0.25 - 0 6:1\n"
        );
        let session = Session::parse(&text).unwrap();
        let kinds: Vec<LayoutKind> = session.layouts.iter().map(|(_, l)| l.kind()).collect();
        assert_eq!(
            kinds,
            [
                LayoutKind::Dwindle,
                LayoutKind::Scrolling,
                LayoutKind::Scrolling
            ]
        );
        let SavedLayout::Scrolling(tape) = &session.layouts[2].1 else {
            panic!("a tape");
        };
        assert_eq!(tape.active_col, 1);
        assert_eq!(tape.view_offset, -10.0);
        assert_eq!(
            tape.columns[0].tiles,
            [(WindowId(4), 2.0), (WindowId(5), 1.0)]
        );
        assert!(session.layouts[2].1.contains(WindowId(6)));
        assert!(!session.layouts[2].1.contains(WindowId(1)));
        assert_eq!(session.write(), text);
    }
}
