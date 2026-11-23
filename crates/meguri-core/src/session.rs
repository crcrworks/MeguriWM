//! Windows are known by window number and owning process, which last only while the app
//! runs, so a session survives a restart of MeguriWM but not of the app. [`Session::boot`]
//! keeps one of an earlier boot, whose numbers could match other windows, from being taken up.

use crate::event::{Monitor, Pid, WindowId};
use crate::geometry::{Rect, Size};
use crate::layout::Shape;
use crate::workspace::Workspace;
use crate::workspace::{COUNT, Special};
use std::fmt::Write as _;

const HEADER: &str = "meguriwm-session 3";
/// Still read: its splits have no orientation, which the first layout decides.
const HEADER_V2: &str = "meguriwm-session 2";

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
    pub trees: Vec<(Workspace, Shape)>,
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
        for (ws, shape) in &self.trees {
            let _ = write!(out, "tree {}", written(*ws));
            write_shape(shape, &mut out);
            out.push('\n');
        }
        out
    }

    /// Reads what [`Session::write`] wrote. Anything else, or another version, is an
    /// error: the file is MeguriWM's own, so it is better not to take up half of it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines().enumerate();
        let version = match lines.next() {
            Some((_, HEADER)) => 3,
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
                    };
                    while let Some(word) = words.next() {
                        match word {
                            "floated" => window.choice = Some(Choice::Floated),
                            "tiled" => window.choice = Some(Choice::Tiled),
                            "pinned" => window.pinned = true,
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
                "tree" => {
                    let ws = workspace(&mut words).ok_or_else(bad)?;
                    let shape = read_shape(&mut words, version).ok_or_else(bad)?;
                    let mut ids = shape.windows();
                    ids.sort_unstable();
                    if ids.windows(2).any(|p| p[0] == p[1]) {
                        return Err(bad());
                    }
                    session.trees.push((ws, shape));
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
                },
                SavedWindow {
                    id: WindowId(13),
                    pid: Pid(20),
                    workspace: ws(2),
                    choice: Some(Choice::Tiled),
                    restore: None,
                    pinned: false,
                    float: None,
                },
                SavedWindow {
                    id: WindowId(15),
                    pid: Pid(20),
                    workspace: special("magic"),
                    choice: None,
                    restore: None,
                    pinned: false,
                    float: None,
                },
                SavedWindow {
                    id: WindowId(16),
                    pid: Pid(20),
                    workspace: special("my 100% term"),
                    choice: None,
                    restore: Some(Rect::new(10.0, 40.0, 300.0, 200.0)),
                    pinned: false,
                    float: None,
                },
            ],
            recent: vec![(ws(2), WindowId(13)), (special("magic"), WindowId(15))],
            trees: vec![
                (special("magic"), Shape::Window(WindowId(15))),
                (
                    ws(2),
                    Shape::Split {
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
                    },
                ),
            ],
        }
    }

    #[test]
    fn a_session_reads_back_as_written() {
        let session = sample();
        let text = session.write();
        assert!(text.starts_with("meguriwm-session 3\n"));
        assert!(text.contains("tree 2 sh0.3333333333333333 w11 sv0.5 w13 w14\n"));
        assert!(text.contains(
            "window 12 10 1 floated pinned restore -3.5 40 300 200.25 float 640 480.5\n"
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
            "meguriwm-session 4\n".into(),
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
            format!("{good}tree 1 sv0.5 w1 w1\n"),
            format!("{good}boot x\n"),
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
            session.trees,
            [(
                ws(2),
                Shape::Split {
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
                },
            )]
        );
        // Written again, as version 3: an orientation not known yet is side by side.
        let again = session.write();
        assert!(again.starts_with("meguriwm-session 3\n"));
        assert!(again.contains("tree 2 sh0.25 w1 sh0.5 w2 w3\n"));
    }

    #[test]
    fn splits_of_both_orientations_read_back() {
        let text = format!("{HEADER}\ntree 1 sv0.4 sh0.6 w1 w2 sv0.5 w3 w4\n");
        let session = Session::parse(&text).unwrap();
        let Shape::Split {
            split_top, parts, ..
        } = &session.trees[0].1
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
}
