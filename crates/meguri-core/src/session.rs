//! What `run` saves of its workspaces when it stops, and takes up again when it
//! starts: the workspace each Space shows and the special one open on it, the
//! workspace of every window in scope,
//! the shape of every tree (where each tile is, and the ratio of each split), where
//! floating windows of hidden workspaces go back to, the size each window floats at,
//! the windows the user floated or tiled, and the pinned ones
//! ([`crate::tiling::Tiling::session`], [`crate::tiling::Tiling::resume`]).
//!
//! Windows are known by their window number and the process that owns it: both stay
//! while the app runs, so a session carries over a restart of MeguriWM, not of the
//! app, nor a logout (Space ids change too). The platform layer notes when the
//! system started ([`Session::boot`]), so a session of an earlier boot, whose numbers
//! could happen to match other windows, is not taken up.
//!
//! It is saved as lines of text ([`Session::write`], [`Session::parse`]):
//!
//! ```text
//! meguriwm-session 1
//! boot <id>
//! shown <space> <number>
//! special <space> <name>
//! window <id> <pid> <space> <workspace> [floated|tiled] [pinned] [restore <x> <y> <w> <h>]
//!     [float <w> <h>]
//! recent <space> <workspace> <id>
//! tree <space> <workspace> <shape>
//! ```
//!
//! A workspace is its number, or `special:<name>` for a special one. A name has its
//! whitespace, `%` and control characters written as `%XX` (their UTF-8 bytes), so
//! it stays one word. A shape is written root first: `s<ratio>` for a split,
//! followed by its two parts, and `w<id>` for a window.

use crate::event::{Pid, SpaceId, WindowId};
use crate::geometry::{Rect, Size};
use crate::layout::Shape;
use crate::tiling::{Workspace, WorkspaceId};
use crate::workspace::{COUNT, Special};
use std::fmt::Write as _;

const HEADER: &str = "meguriwm-session 1";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    /// When the system started, as the platform layer counts it; 0 when unknown.
    /// [`crate::tiling::Tiling::session`] leaves it at 0.
    pub boot: u64,
    /// The workspace each Space showed.
    pub shown: Vec<(SpaceId, u8)>,
    /// The special workspace open on a Space.
    pub special: Vec<(SpaceId, Special)>,
    pub windows: Vec<SavedWindow>,
    /// Per workspace, its window focused or moved there last.
    pub recent: Vec<(Workspace, WindowId)>,
    pub trees: Vec<(Workspace, Shape)>,
}

/// A window in scope and its workspace.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedWindow {
    pub id: WindowId,
    pub pid: Pid,
    pub workspace: Workspace,
    /// The user floated a tileable window, or tiled a floating one.
    pub choice: Option<Choice>,
    /// Where a floating window of a hidden workspace goes back to when it is shown.
    pub restore: Option<Rect>,
    /// It is pinned ([`crate::tiling::Command::Pin`]).
    pub pinned: bool,
    /// The size it floats at when it is next floated.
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
        for (space, number) in &self.shown {
            let _ = writeln!(out, "shown {} {number}", space.0);
        }
        for (space, special) in &self.special {
            let _ = writeln!(out, "special {} {}", space.0, encoded(&special.name()));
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
        match lines.next() {
            Some((_, HEADER)) => {}
            Some((_, other)) => return Err(format!("unknown header {other:?}")),
            None => return Err("empty".into()),
        }
        let mut session = Session::default();
        for (i, line) in lines {
            let mut words = line.split_ascii_whitespace();
            let bad = || format!("line {}: {line:?}", i + 1);
            let Some(kind) = words.next() else {
                continue;
            };
            match kind {
                "boot" => session.boot = parse(words.next()).ok_or_else(bad)?,
                "shown" => {
                    let space = SpaceId(parse(words.next()).ok_or_else(bad)?);
                    let number = number(words.next()).ok_or_else(bad)?;
                    session.shown.push((space, number));
                }
                "special" => {
                    let space = SpaceId(parse(words.next()).ok_or_else(bad)?);
                    let special = special_name(words.next()).ok_or_else(bad)?;
                    session.special.push((space, special));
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
                    let shape = read_shape(&mut words).ok_or_else(bad)?;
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

/// `<space> <workspace>`.
fn written(ws: Workspace) -> String {
    match ws.id {
        WorkspaceId::Number(n) => format!("{} {n}", ws.space.0),
        WorkspaceId::Special(s) => format!("{} special:{}", ws.space.0, encoded(&s.name())),
    }
}

fn workspace<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<Workspace> {
    let space = SpaceId(parse(words.next())?);
    let word = words.next()?;
    if let Some(name) = word.strip_prefix("special:") {
        return Some(Workspace::special(space, special_name(Some(name))?));
    }
    Some(Workspace::numbered(space, number(Some(word))?))
}

/// The name of a special workspace: not empty, as Hyprland's `special:` alone is
/// none.
fn special_name(word: Option<&str>) -> Option<Special> {
    let name = decoded(word?)?;
    (!name.is_empty()).then(|| Special::named(&name))
}

/// `name` as one word: its whitespace, `%` and control characters as `%XX`.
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

/// What [`encoded`] wrote; `None` for a bad escape, or bytes that are not UTF-8.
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
        Shape::Split { ratio, parts } => {
            let _ = write!(out, " s{ratio}");
            write_shape(&parts[0], out);
            write_shape(&parts[1], out);
        }
    }
}

/// Reads one shape from `words`, root first. Deeper than any tree of windows could
/// be is an error, so a corrupt file cannot overflow the stack.
fn read_shape<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<Shape> {
    fn read<'a>(words: &mut impl Iterator<Item = &'a str>, depth: usize) -> Option<Shape> {
        if depth > 512 {
            return None;
        }
        let word = words.next()?;
        if let Some(id) = word.strip_prefix('w') {
            return Some(Shape::Window(WindowId(id.parse().ok()?)));
        }
        let ratio: f64 = word.strip_prefix('s')?.parse().ok()?;
        if !ratio.is_finite() {
            return None;
        }
        let first = read(words, depth + 1)?;
        let second = read(words, depth + 1)?;
        Some(Shape::Split {
            ratio,
            parts: Box::new([first, second]),
        })
    }
    read(words, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(space: u64, number: u8) -> Workspace {
        Workspace::numbered(SpaceId(space), number)
    }

    fn special(space: u64, name: &str) -> Workspace {
        Workspace::special(SpaceId(space), Special::named(name))
    }

    fn sample() -> Session {
        Session {
            boot: 1_763_190_000_123_456,
            shown: vec![(SpaceId(7), 2), (SpaceId(9), 1)],
            special: vec![(SpaceId(7), Special::named("magic"))],
            windows: vec![
                SavedWindow {
                    id: WindowId(11),
                    pid: Pid(10),
                    workspace: ws(7, 2),
                    choice: None,
                    restore: None,
                    pinned: false,
                    float: None,
                },
                SavedWindow {
                    id: WindowId(12),
                    pid: Pid(10),
                    workspace: ws(7, 1),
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
                    workspace: ws(7, 2),
                    choice: Some(Choice::Tiled),
                    restore: None,
                    pinned: false,
                    float: None,
                },
                SavedWindow {
                    id: WindowId(15),
                    pid: Pid(20),
                    workspace: special(7, "magic"),
                    choice: None,
                    restore: None,
                    pinned: false,
                    float: None,
                },
                SavedWindow {
                    id: WindowId(16),
                    pid: Pid(20),
                    workspace: special(9, "my 100% term"),
                    choice: None,
                    restore: Some(Rect::new(10.0, 40.0, 300.0, 200.0)),
                    pinned: false,
                    float: None,
                },
            ],
            recent: vec![
                (ws(7, 2), WindowId(13)),
                (special(7, "magic"), WindowId(15)),
            ],
            trees: vec![
                (special(7, "magic"), Shape::Window(WindowId(15))),
                (
                    ws(7, 2),
                    Shape::Split {
                        ratio: 0.3333333333333333,
                        parts: Box::new([
                            Shape::Window(WindowId(11)),
                            Shape::Split {
                                ratio: 0.5,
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
        assert!(text.contains("tree 7 2 s0.3333333333333333 w11 s0.5 w13 w14\n"));
        assert!(text.contains(
            "window 12 10 7 1 floated pinned restore -3.5 40 300 200.25 float 640 480.5\n"
        ));
        assert!(text.contains("special 7 magic\n"));
        assert!(text.contains("window 15 20 7 special:magic\n"));
        assert!(text.contains("window 16 20 9 special:my%20100%25%20term restore"));
        assert!(text.contains("tree 7 special:magic w15\n"));
        assert_eq!(Session::parse(&text), Ok(session));
    }

    #[test]
    fn anything_else_is_refused() {
        let good = sample().write();
        for bad in [
            String::new(),
            "meguriwm-session 2\n".into(),
            format!("{good}shown 7 11\n"),
            format!("{good}shown 7 0\n"),
            format!("{good}shown 7 1 extra\n"),
            format!("{good}special 7\n"),
            format!("{good}special 7 a b\n"),
            format!("{good}window 1 2 7 special:\n"),
            format!("{good}window 1 2 7 special:%2\n"),
            format!("{good}window 1 2 7 special:%+1\n"),
            format!("{good}window 1 2 7 special:%FF\n"),
            format!("{good}recent 7 special 1\n"),
            format!("{good}window 1 2 7 1 restore 0 0 nan 5\n"),
            format!("{good}window 1 2 7 1 restore 0 0 5\n"),
            format!("{good}window 1 2 7 1 sideways\n"),
            format!("{good}window 1 2 7 1 float 300\n"),
            format!("{good}window 1 2 7 1 float 0 200\n"),
            format!("{good}tree 7 1 s0.5 w1\n"),
            format!("{good}tree 7 1 w1 w2\n"),
            format!("{good}tree 7 1 sinf w1 w2\n"),
            format!("{good}what 1\n"),
            format!("{good}tree 7 1 s0.5 w1 w1\n"),
            format!("{good}boot x\n"),
            format!("{HEADER}\ntree 7 1 {}w1\n", "s0.5 ".repeat(600)),
        ] {
            assert!(Session::parse(&bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            Session::parse(&format!("{HEADER}\n\n")),
            Ok(Session::default())
        );
    }
}
