//! The key tap decides from the keymap alone whether a key is swallowed, and never
//! waits for a binding to run: commands go to the core, Lua functions to the config
//! thread. No key is ever logged.

use crate::{
    config::{
        self,
        keymap::{Action, Dsp, Move, Tap},
    },
    core::{Drag, Inbox, PlainHandle},
};
use meguri_core::{
    Command, Direction, Grab, GroupCommand, LayoutCommand, LayoutMsgError, MonitorRef, Pid,
    PlainHit, Point, Special, Toggle, UnsupportedLayoutMsg, WindowId, WorkspaceRef,
};
use meguri_sys::{
    ax,
    input::{self, Button, KeyPress, Modifiers, MouseDrag},
    skylight,
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CFRunLoop, CGPoint};
use std::{
    collections::{HashMap, HashSet},
    io::BufRead,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// How often [`PlainOverlay`] looks: often enough that a window appearing under a
/// pointer that does not move (the screenshot selection) is seen before a press a
/// person would make after it.
const OVERLAY_POLL: Duration = Duration::from_millis(50);

/// Whether a plain press is the tiling's with a window of `level` under the pointer.
/// A window above the normal level (the screenshot selection at 24, a menu, a
/// notification banner, the Dock) keeps the press: it is that window's, not a tile's.
/// The desktop (a negative level) and a normal window (0) leave it to the tile.
fn plain_press_is_ours(level: Option<i32>) -> bool {
    level.is_none_or(|level| level <= 0)
}

/// Set while a window above the normal level is under the pointer: a plain press
/// there must go to that window (the screenshot selection is the one that matters).
///
/// The drag tap decides a press inside WindowServer's callback, which must not ask
/// WindowServer (it waits for the tap), so a thread of its own keeps the answer. It
/// asks WindowServer only while the pointer is over a tile a plain press could take
/// (`PlainHandle::takes`): elsewhere no plain press can be refused, and the polling
/// costs nothing but the pointer's location.
#[derive(Clone, Default)]
struct PlainOverlay(Arc<AtomicBool>);

impl PlainOverlay {
    fn spawn(plain: PlainHandle) -> Self {
        let above = Arc::new(AtomicBool::new(false));
        let flag = above.clone();
        let spawned = thread::Builder::new()
            .name("meguri-overlays".into())
            .spawn(move || {
                let own = std::process::id() as i32;
                let cid = skylight::main_connection();
                loop {
                    // A pointer that cannot be read, or is not over a tile a plain
                    // press could take, leaves the press as it was: this only ever
                    // refuses one.
                    let above = input::pointer()
                        .filter(|&at| plain.takes(Point { x: at.x, y: at.y }))
                        .is_some_and(|at| !plain_press_is_ours(under_level(cid, at, own)));
                    flag.store(above, Ordering::Relaxed);
                    thread::sleep(OVERLAY_POLL);
                }
            })
            .is_ok();
        if !spawned {
            crate::run::warn(format_args!(
                "no thread for the windows above the tiles; a screenshot selection may move a tile"
            ));
        }
        Self(above)
    }

    /// Whether the pointer is under a window above the normal level.
    fn above(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// The WindowServer level of the topmost window at `at` that this process does not
/// own, if it found one.
fn under_level(cid: i32, at: CGPoint, own: i32) -> Option<i32> {
    let wid = skylight::window_at(cid, at, own)?;
    skylight::query_windows(cid, &[wid], 0)?
        .records
        .into_iter()
        .next()
        .map(|w| w.level)
}

fn number(button: Button) -> u32 {
    match button {
        Button::Left => 0,
        Button::Right => 1,
    }
}

fn lock(tap: &Mutex<Tap>) -> std::sync::MutexGuard<'_, Tap> {
    tap.lock().unwrap_or_else(|e| e.into_inner())
}

fn run(tap: &mut Tap, fire: &[usize], inbox: &Inbox, to_config: &mpsc::Sender<config::Msg>) {
    let keymap = tap.keymap.clone();
    for &i in fire {
        let send = |msg| {
            let _ = to_config.send(msg);
        };
        match &keymap.binds[i].action {
            Action::Dsp(Dsp::Command(command)) => inbox.command(*command, None),
            Action::Dsp(Dsp::Exec(cmd)) => send(config::Msg::Exec(cmd.clone())),
            Action::Dsp(Dsp::Exit) => send(config::Msg::Exit),
            Action::Dsp(Dsp::Reload) => send(config::Msg::Reload),
            Action::Dsp(Dsp::Submap(_) | Dsp::NoOp | Dsp::Drag(_) | Dsp::Unsupported(_)) => {}
            Action::Lua(index) => send(config::Msg::Fire {
                generation: keymap.generation,
                index: *index,
            }),
        }
        match tap.ran(i) {
            Some(Move::To(name)) => send(config::Msg::Submap(name)),
            Some(Move::Missing(name)) => send(config::Msg::Report(format!(
                "Cannot set submap {name}, submap doesn't exist (wasn't registered!)"
            ))),
            None => {}
        }
    }
}

/// How long the answer for an app is trusted before it is asked again: an app does not
/// change whether it draws its own title bar, but a mis-timed first answer is not kept
/// for the session.
const CLASSIFIED_FOR: Duration = Duration::from_secs(60);

/// How often the tiles' apps are classified while the pointer moves. One AX query per
/// app is enough; this only keeps a burst of moves from asking again and again.
const WARM_EVERY: Duration = Duration::from_millis(250);

struct Probe {
    pid: Pid,
    at: CGPoint,
}

/// What a plain press must pass before the tap takes it: a title bar the app draws
/// itself is app content (a browser's tab strip is inside it), so the press stays the
/// app's. A window above the tiles (the screenshot selection, a menu) is
/// [`PlainOverlay`]'s to refuse before this is asked.
///
/// The app's answer is asked from the tap's thread without waiting for AX: an app's
/// title bar is classified by a thread of its own and cached, and a title-bar press
/// whose app is not classified yet is left to the app. The next press on that title bar
/// is the tile's if the app has a native one.
#[derive(Clone)]
struct PlainGate {
    cache: Arc<Mutex<HashMap<Pid, (bool, Instant)>>>,
    asking: Arc<Mutex<HashSet<Pid>>>,
    warmed: Arc<Mutex<Instant>>,
    /// None when the classifying thread could not start: then no app is known to draw
    /// its own title bar, and a title bar is the tile's as it was before.
    probes: Option<mpsc::Sender<Probe>>,
}

impl PlainGate {
    fn spawn() -> Self {
        let (probes, queue) = mpsc::channel::<Probe>();
        let cache = Arc::new(Mutex::new(HashMap::new()));
        let asking = Arc::new(Mutex::new(HashSet::new()));
        let worker_cache = cache.clone();
        let worker_asking = asking.clone();
        let spawned = thread::Builder::new()
            .name("meguri-title-bars".into())
            .spawn(move || {
                // Only here does AX wait, and only for the app being classified.
                for Probe { pid, at } in queue {
                    let answer = ax::self_drawn_title_bar(at);
                    // A different app under the point (a window over the tile, or the
                    // tile gone) says nothing about this one: ask again next press. An
                    // app that cannot answer at all is taken to draw its own title bar,
                    // so its press stays its own.
                    let drawn = match answer {
                        Some((owner, full)) if owner == pid.0 => full,
                        Some(_) => {
                            if let Ok(mut asking) = worker_asking.lock() {
                                asking.remove(&pid);
                            }
                            continue;
                        }
                        None => true,
                    };
                    if let Ok(mut cache) = worker_cache.lock() {
                        cache.insert(pid, (drawn, Instant::now()));
                    }
                    if let Ok(mut asking) = worker_asking.lock() {
                        asking.remove(&pid);
                    }
                }
            })
            .is_ok();
        Self {
            cache,
            asking,
            warmed: Arc::new(Mutex::new(Instant::now())),
            probes: spawned.then_some(probes),
        }
    }

    /// Whether a plain press of `hit` on `pid`'s tile at `at` is the tap's. A window
    /// above the normal level under the press is [`PlainOverlay`]'s to refuse; this
    /// only asks whether the app draws its own title bar.
    fn allows(&self, hit: PlainHit, pid: Pid, at: Point) -> bool {
        let self_drawn = match hit {
            PlainHit::TitleBar => self.self_drawn(pid, cg(at)),
            PlainHit::Edge => None,
        };
        plain_allowed(hit, self_drawn)
    }

    /// Whether there is anything to classify now: the pointer moves come far too often
    /// to ask the tiles on each one.
    fn wants_warm(&self) -> bool {
        self.probes.is_some()
            && self
                .warmed
                .lock()
                .map(|warmed| warmed.elapsed() >= WARM_EVERY)
                .unwrap_or(false)
    }

    /// Classify the apps of the tiles shown, now and then, so that a title-bar press
    /// finds its app known: `apps` is a point in each tile and the app it belongs to.
    fn warm(&self, apps: &[(Pid, Point)]) {
        let Some(probes) = &self.probes else {
            return;
        };
        {
            let mut warmed = match self.warmed.lock() {
                Ok(warmed) => warmed,
                Err(poisoned) => poisoned.into_inner(),
            };
            if warmed.elapsed() < WARM_EVERY {
                return;
            }
            *warmed = Instant::now();
        }
        let Ok(cache) = self.cache.lock() else {
            return;
        };
        let unknown: Vec<(Pid, Point)> = apps
            .iter()
            .filter(|(pid, _)| {
                !cache
                    .get(pid)
                    .is_some_and(|&(_, asked)| asked.elapsed() < CLASSIFIED_FOR)
            })
            .copied()
            .collect();
        drop(cache);
        for (pid, at) in unknown {
            let ask = self
                .asking
                .lock()
                .map(|mut asking| asking.insert(pid))
                .unwrap_or(false);
            if ask {
                let _ = probes.send(Probe { pid, at: cg(at) });
            }
        }
    }

    /// Whether the app draws the window's title bar itself, when known. Asks for the
    /// answer when it is not, and says `None` meanwhile: the press then stays the app's.
    fn self_drawn(&self, pid: Pid, at: CGPoint) -> Option<bool> {
        if let Ok(cache) = self.cache.lock()
            && let Some(&(drawn, asked)) = cache.get(&pid)
            && asked.elapsed() < CLASSIFIED_FOR
        {
            return Some(drawn);
        }
        let Some(probes) = &self.probes else {
            return Some(false);
        };
        let ask = self
            .asking
            .lock()
            .map(|mut asking| asking.insert(pid))
            .unwrap_or(false);
        if ask {
            let _ = probes.send(Probe { pid, at });
        }
        None
    }
}

/// What the tap does with the answer from AX: a title bar is the tile's only when its
/// app does not draw it itself and is known not to (a press whose app is not classified
/// yet stays the app's). An edge needs no answer; a window above the tiles is
/// [`PlainOverlay`]'s to refuse.
fn plain_allowed(hit: PlainHit, self_drawn: Option<bool>) -> bool {
    match hit {
        PlainHit::Edge => true,
        PlainHit::TitleBar => self_drawn == Some(false),
    }
}

fn point(at: CGPoint) -> Point {
    Point { x: at.x, y: at.y }
}

fn cg(at: Point) -> CGPoint {
    CGPoint::new(at.x, at.y)
}

/// Key bindings act only while `active` is set (an app in scope is frontmost).
/// Otherwise every key passes through, so MeguriWM takes no shortcut away from the
/// other apps (Option + L types @ on some layouts); a key held from before still comes
/// up as it went down. Drags go to the core whatever app is frontmost: the window
/// under the pointer decides.
pub fn spawn_keys(
    inbox: Arc<Inbox>,
    active: Arc<AtomicBool>,
    left_ours: Arc<AtomicBool>,
    follows: Arc<AtomicBool>,
    plain: PlainHandle,
    tap: Arc<Mutex<Tap>>,
    to_config: mpsc::Sender<config::Msg>,
) -> Result<(), String> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("meguri-input".into())
        .spawn(move || {
            // The tap delays every key press of the session until it returns.
            set_current_qos(Qos::UserInteractive);
            let keys = inbox.clone();
            let key_tap = tap.clone();
            let handler = Box::new(move |press: KeyPress| {
                let mut tap = lock(&key_tap);
                let decision = tap.key(press, active.load(Ordering::Relaxed));
                if !decision.fire.is_empty() {
                    run(&mut tap, &decision.fire, &keys, &to_config);
                }
                if !decision.swallow
                    && !press.up
                    && !press.repeat
                    && press.modifiers.contains(Modifiers::COMMAND)
                {
                    keys.check_minimized();
                }
                decision.swallow
            });
            let overlay = PlainOverlay::spawn(plain.clone());
            let gate = PlainGate::spawn();
            let filter_tap = tap.clone();
            let filter_plain = plain.clone();
            let filter_overlay = overlay.clone();
            let filter_gate = gate.clone();
            // What the filter decided for the press in hand: the handler must not
            // decide again, or a plain press the tap swallowed could become an
            // unconditional move when the answer changed between the two calls.
            let plain_taken = Arc::new(AtomicBool::new(false));
            let filter_taken = plain_taken.clone();
            let takes = Box::new(move |button: Button, modifiers: Modifiers, at: CGPoint| {
                // A press with a binding is the keymap's; a plain left press over a
                // tile is the tap's until the core says otherwise. What is under it
                // decides whether it may be one: a window above the tiles keeps it
                // ([`PlainOverlay`]), and a title bar the app draws itself keeps it
                // ([`PlainGate`]).
                filter_gate.warm(&filter_plain.apps());
                let grab = lock(&filter_tap).grab(number(button), modifiers).is_some();
                let plain = !grab
                    && button == Button::Left
                    && modifiers.is_empty()
                    && !filter_overlay.above()
                    && filter_plain
                        .hit(point(at))
                        .is_some_and(|(hit, pid)| filter_gate.allows(hit, pid, point(at)));
                filter_taken.store(plain, Ordering::Relaxed);
                grab || plain
            });
            let drag_taken = plain_taken;
            let move_gate = gate;
            let move_plain = plain;
            let pointer = inbox.clone();
            let moves = Box::new(move |at: CGPoint, under: u32| {
                // Classify the tiles' apps before a press needs them: a move is cheap
                // and comes long before a title bar is pressed.
                if move_gate.wants_warm() {
                    move_gate.warm(&move_plain.apps());
                }
                if follows.load(Ordering::Relaxed) {
                    pointer.pointer(point(at), under);
                }
            });
            let drags = Box::new(move |drag| match drag {
                MouseDrag::Press(button, modifiers, at) => {
                    let grab = lock(&tap).grab(number(button), modifiers);
                    match grab {
                        // The keymap may have changed since the tap took the press;
                        // the drag that follows still needs a press.
                        Some(grab) => inbox.drag(Drag::Press(grab, point(at))),
                        // The tap took it as a plain press over a tile (see `takes`);
                        // which tile it takes hold of, if any, is the core's to say.
                        None if drag_taken.load(Ordering::Relaxed) => {
                            inbox.drag(Drag::PlainPress(point(at)));
                        }
                        None => inbox.drag(Drag::Press(Grab::Move, point(at))),
                    }
                }
                MouseDrag::Move(at) => inbox.drag(Drag::Move(point(at))),
                MouseDrag::Release { at, .. } => inbox.drag(Drag::Release(point(at))),
            });
            let installed = input::install_key_tap(handler)
                .and_then(|()| input::install_drag_tap(takes, left_ours, drags));
            // Without it, only focus following the pointer is lost.
            if installed.is_ok()
                && let Err(e) = input::install_move_tap(moves)
            {
                crate::run::warn(format_args!(
                    "no tap for the pointer's moves ({e}); focus does not follow it"
                ));
            }
            let ok = installed.is_ok();
            let _ = ready_tx.send(installed);
            if ok {
                CFRunLoop::run();
            }
        })
        .map_err(|e| format!("spawn input thread: {e}"))?;
    ready_rx
        .recv()
        .map_err(|_| "input thread exited during setup".to_owned())?
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    Command(Command, Option<WindowId>),
    Drag(Drag),
}

const GROUP_VERBS: [&str; 9] = [
    "togglegroup",
    "changegroupactive",
    "movegroupwindow",
    "lockactivegroup",
    "denywindowfromgroup",
    "moveintogroup",
    "moveintoorcreategroup",
    "moveoutofgroup",
    "movewindoworgroup",
];

/// Commands are named as Hyprland's dispatchers; without a window id one acts on the
/// focused window. `resize <x> <y>` is Hyprland's `resize({ x, y, relative = true })`:
/// positive values move the split to the right and down. `drag <left|right> …` does
/// what a binding of that mouse button does: the left one moves, the right one resizes.
/// `layoutmsg [wid] <msg…>` takes its window first, as the message runs to the end
/// of the line and no message starts with a digit.
pub fn parse(line: &str) -> Result<Line, String> {
    let mut words = line.split_whitespace().peekable();
    let verb = words.next().ok_or("empty command")?;
    if verb == "drag" {
        let grab = match words.next() {
            Some("left") => Grab::Move,
            Some("right") => Grab::Resize,
            other => return Err(format!("expected left or right, got {other:?}")),
        };
        let phase = words.next();
        let mut coordinate = || {
            let word = words.next();
            word.and_then(|w| w.parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("expected a coordinate, got {word:?}"))
        };
        let point = Point {
            x: coordinate()?,
            y: coordinate()?,
        };
        let drag = match phase {
            Some("press") => Drag::Press(grab, point),
            Some("move") => Drag::Move(point),
            Some("release") => Drag::Release(point),
            other => return Err(format!("expected press, move or release, got {other:?}")),
        };
        if let Some(extra) = words.next() {
            return Err(format!("unexpected {extra:?}"));
        }
        return Ok(Line::Drag(drag));
    }
    if verb == "layoutmsg" {
        let subject = words.peek().and_then(|w| w.parse().ok()).map(WindowId);
        if subject.is_some() {
            words.next();
        }
        let msg = words.collect::<Vec<_>>().join(" ");
        if msg.is_empty() {
            return Err("expected a layout message".into());
        }
        let cmd = LayoutCommand::parse(&msg).map_err(|e| match e {
            LayoutMsgError::Invalid(e) => e,
            LayoutMsgError::Unsupported(UnsupportedLayoutMsg::WindowSelector) => {
                "window selectors are not supported; give a window id instead".into()
            }
            LayoutMsgError::Unsupported(UnsupportedLayoutMsg::OtherLayout) => {
                "only dwindle and scrolling layout messages are supported".into()
            }
        })?;
        return Ok(Line::Command(Command::Layout(cmd), subject));
    }
    let direction = |word: Option<&str>| match word {
        Some("left") => Ok(Direction::Left),
        Some("right") => Ok(Direction::Right),
        Some("up") => Ok(Direction::Up),
        Some("down") => Ok(Direction::Down),
        other => Err(format!("expected left, right, up or down, got {other:?}")),
    };
    let workspace = |word: Option<&str>| {
        let count = meguri_core::workspace::COUNT;
        let bad = || {
            format!(
                "expected a workspace from 1 to {count}, +N, -N, special or special:<name>, \
                 got {word:?}"
            )
        };
        let w = word.ok_or_else(bad)?;
        if w == Special::DEFAULT {
            return Ok(WorkspaceRef::Special(Special::named(w)));
        }
        if let Some(name) = w.strip_prefix("special:") {
            return match name {
                "" => Err(bad()),
                name => Ok(WorkspaceRef::Special(Special::named(name))),
            };
        }
        if let Some(on) = WorkspaceRef::on_monitor(w) {
            return Ok(on);
        }
        if w.starts_with(['+', '-']) {
            return w
                .parse::<i8>()
                .map(WorkspaceRef::Relative)
                .map_err(|_| bad());
        }
        w.parse::<u8>()
            .ok()
            .filter(|n| (1..=count).contains(n))
            .map(WorkspaceRef::Number)
            .ok_or_else(bad)
    };
    let monitor = |word: Option<&str>| {
        word.and_then(MonitorRef::parse)
            .ok_or_else(|| format!("expected a monitor selector, got {word:?}"))
    };
    let points = |word: Option<&str>| {
        word.and_then(|w| w.parse::<i32>().ok())
            .ok_or_else(|| format!("expected a number of points, got {word:?}"))
    };
    let window_first = GROUP_VERBS.contains(&verb)
        && words.peek().is_some_and(|w| w.parse::<u32>().is_ok())
        && (verb != "changegroupactive" || words.clone().nth(1).is_some());
    let first = if window_first {
        words.next().and_then(|w| w.parse().ok()).map(WindowId)
    } else {
        None
    };
    let command = match verb {
        "togglegroup" => Command::Group(GroupCommand::Toggle),
        "changegroupactive" => Command::Group(match words.next() {
            Some("f") => GroupCommand::Next,
            Some("b") => GroupCommand::Prev,
            w => GroupCommand::Active(
                w.and_then(|w| w.parse().ok())
                    .ok_or_else(|| format!("expected f, b or an index, got {w:?}"))?,
            ),
        }),
        "movegroupwindow" => {
            let back = words.next_if_eq(&"b").is_some();
            if !back {
                words.next_if_eq(&"f");
            }
            Command::Group(GroupCommand::MoveWindow { forward: !back })
        }
        "lockgroups" | "lockactivegroup" => Command::Group(GroupCommand::Lock {
            all: verb == "lockgroups",
            toggle: group_toggle(&mut words),
        }),
        "denywindowfromgroup" => {
            Command::Group(GroupCommand::DenyFromGroup(group_toggle(&mut words)))
        }
        "moveintogroup" => Command::Group(GroupCommand::MoveInto(direction(words.next())?)),
        "moveintoorcreategroup" => {
            Command::Group(GroupCommand::MoveIntoOrCreate(direction(words.next())?))
        }
        "moveoutofgroup" => {
            let dir = match words.peek() {
                Some(w) if w.parse::<u32>().is_err() => Some(direction(words.next())?),
                _ => None,
            };
            Command::Group(GroupCommand::MoveOut(dir))
        }
        "movewindoworgroup" => Command::Group(GroupCommand::MoveOrGroup(direction(words.next())?)),
        "focus" => Command::Focus(direction(words.next())?),
        "swap" => Command::Swap(direction(words.next())?),
        "float" | "pin" => {
            let action = match words.peek() {
                Some(&"toggle") => Some(Toggle::Toggle),
                Some(&"on") => Some(Toggle::On),
                Some(&"off") => Some(Toggle::Off),
                _ => None,
            };
            if action.is_some() {
                words.next();
            }
            let action = action.unwrap_or(Toggle::Toggle);
            if verb == "pin" {
                Command::Pin(action)
            } else {
                Command::Float(action)
            }
        }
        "workspace" => Command::Workspace(workspace(words.next())?),
        "focusworkspaceoncurrentmonitor" => Command::WorkspaceHere(workspace(words.next())?),
        "focusmonitor" => Command::FocusMonitor(monitor(words.next())?),
        "movewindow" | "movewindowsilent" => match words.next() {
            Some(w) if w.starts_with("mon:") => Command::MoveToMonitor {
                to: monitor(w.strip_prefix("mon:"))?,
                follow: verb == "movewindow",
            },
            w if verb == "movewindow" => Command::Move(direction(w)?),
            w => return Err(format!("expected mon:<monitor>, got {w:?}")),
        },
        "moveworkspacetomonitor" => Command::MoveWorkspace {
            workspace: Some(workspace(words.next())?),
            to: monitor(words.next())?,
        },
        "movecurrentworkspacetomonitor" => Command::MoveWorkspace {
            workspace: None,
            to: monitor(words.next())?,
        },
        "swapactiveworkspaces" => {
            Command::SwapMonitors(monitor(words.next())?, monitor(words.next())?)
        }
        // The first word is the name; a window comes after it.
        "togglespecialworkspace" => {
            Command::ToggleSpecial(Special::named(words.next().unwrap_or(Special::DEFAULT)))
        }
        "movetoworkspace" | "movetoworkspacesilent" => Command::MoveToWorkspace {
            to: workspace(words.next())?,
            follow: verb == "movetoworkspace",
        },
        "resize" => Command::Resize {
            x: points(words.next())?,
            y: points(words.next())?,
        },
        other => {
            return Err(format!(
                "unknown command {other:?}; use focus, swap, float, pin, workspace, \
                 togglespecialworkspace, movetoworkspace, movetoworkspacesilent, resize, \
                 focusmonitor, movewindow, movewindowsilent, focusworkspaceoncurrentmonitor, \
                 moveworkspacetomonitor, movecurrentworkspacetomonitor, swapactiveworkspaces, \
                 togglegroup, changegroupactive, movegroupwindow, lockgroups, lockactivegroup, \
                 denywindowfromgroup, moveintogroup, moveintoorcreategroup, moveoutofgroup, \
                 movewindoworgroup, layoutmsg or drag"
            ));
        }
    };
    let last = if first.is_some() {
        None
    } else {
        words
            .next()
            .map(|w| {
                w.parse()
                    .map(WindowId)
                    .map_err(|_| format!("bad window id {w:?}"))
            })
            .transpose()?
    };
    let subject = first.or(last);
    if let Some(extra) = words.next() {
        return Err(format!("unexpected {extra:?}"));
    }
    Ok(Line::Command(command, subject))
}

fn group_toggle(words: &mut std::iter::Peekable<std::str::SplitWhitespace<'_>>) -> Toggle {
    let toggle = match words.peek() {
        Some(&("on" | "lock" | "set")) => Toggle::On,
        Some(&("off" | "unlock" | "unset")) => Toggle::Off,
        Some(&"toggle") => Toggle::Toggle,
        _ => return Toggle::Toggle,
    };
    words.next();
    toggle
}

pub fn spawn_stdin(inbox: Arc<Inbox>) -> std::io::Result<()> {
    thread::Builder::new()
        .name("meguri-commands".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if line.trim().is_empty() {
                    continue;
                }
                match parse(&line) {
                    Ok(Line::Command(command, subject)) => inbox.command(command, subject),
                    Ok(Line::Drag(drag)) => inbox.drag(drag),
                    Err(e) => eprintln!("meguriwm: command: {e}"),
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain press is the tiling's only while no window above the normal level is
    /// under the pointer. The screenshot selection is a level 24 window of
    /// `com.apple.screencaptureui` over every tile; a menu is above it too. The
    /// desktop under a press in a gap is at a negative level and a tile's own window
    /// at 0, so both stay the tile's.
    #[test]
    fn a_window_above_the_normal_level_keeps_a_plain_press() {
        assert!(!plain_press_is_ours(Some(24)), "the screenshot selection");
        assert!(!plain_press_is_ours(Some(101)), "a menu");
        assert!(!plain_press_is_ours(Some(20)), "the Dock");
        assert!(!plain_press_is_ours(Some(1)), "above normal");
        assert!(plain_press_is_ours(Some(0)), "a tile's own window");
        assert!(plain_press_is_ours(Some(-2147483625)), "the desktop");
        assert!(plain_press_is_ours(None), "nothing under the pointer");
    }

    /// What the tap asks of AX before it swallows a title-bar press: a title bar is
    /// the tile's only when the app does not draw it itself and is known not to. An
    /// edge needs no answer from AX, and an app not classified yet keeps its press.
    #[test]
    fn a_self_drawn_title_bar_keeps_a_plain_press() {
        assert!(
            plain_allowed(PlainHit::Edge, None),
            "an edge needs no answer"
        );
        assert!(
            plain_allowed(PlainHit::Edge, Some(true)),
            "the edge band of a self-drawn window is still the tile's"
        );
        assert!(
            plain_allowed(PlainHit::TitleBar, Some(false)),
            "a native title bar"
        );
        assert!(
            !plain_allowed(PlainHit::TitleBar, Some(true)),
            "a title bar the app draws itself"
        );
        assert!(
            !plain_allowed(PlainHit::TitleBar, None),
            "an app not classified yet keeps its press"
        );
    }

    #[test]
    fn display_commands_take_hyprland_s_names() {
        let command = |c, w: Option<u32>| Ok(Line::Command(c, w.map(WindowId)));
        assert_eq!(
            parse("focusmonitor r"),
            command(
                Command::FocusMonitor(MonitorRef::Direction(Direction::Right)),
                None
            )
        );
        assert_eq!(
            parse("movewindow down 4"),
            command(Command::Move(Direction::Down), Some(4))
        );
        assert_eq!(
            parse("movewindowsilent mon:+1"),
            command(
                Command::MoveToMonitor {
                    to: MonitorRef::Relative(1),
                    follow: false
                },
                None
            )
        );
        assert!(parse("movewindowsilent down").is_err());
        assert_eq!(
            parse("focusworkspaceoncurrentmonitor 3"),
            command(Command::WorkspaceHere(WorkspaceRef::Number(3)), None)
        );
        assert_eq!(
            parse("moveworkspacetomonitor 2 1"),
            command(
                Command::MoveWorkspace {
                    workspace: Some(WorkspaceRef::Number(2)),
                    to: MonitorRef::Index(1)
                },
                None
            )
        );
        assert_eq!(
            parse("movecurrentworkspacetomonitor l"),
            command(
                Command::MoveWorkspace {
                    workspace: None,
                    to: MonitorRef::Direction(Direction::Left)
                },
                None
            )
        );
        assert_eq!(
            parse("swapactiveworkspaces current u"),
            command(
                Command::SwapMonitors(MonitorRef::Current, MonitorRef::Direction(Direction::Up)),
                None
            )
        );
        assert!(parse("focusmonitor").is_err());
    }

    #[test]
    fn layout_messages_take_a_window_first() {
        use meguri_core::{
            DwindleCommand as D, FiniteF64, ScrollMoveArg, ScrollingCommand as S, SplitRatioArg,
            layout::{ColResizeArg, ScrollFocusArg},
        };
        let layout = |c, w: Option<u32>| Ok(Line::Command(Command::Layout(c), w.map(WindowId)));
        let ratio = |v: f64, exact| {
            LayoutCommand::Dwindle(D::SplitRatio {
                value: SplitRatioArg::new(v).unwrap(),
                exact,
            })
        };
        let f = |v: f64| FiniteF64::new(v).unwrap();
        for (line, cmd, wid) in [
            (
                "layoutmsg togglesplit",
                LayoutCommand::Dwindle(D::ToggleSplit),
                None,
            ),
            (
                "layoutmsg 42 togglesplit",
                LayoutCommand::Dwindle(D::ToggleSplit),
                Some(42),
            ),
            (
                "layoutmsg swapsplit",
                LayoutCommand::Dwindle(D::SwapSplit),
                None,
            ),
            (
                "layoutmsg 7 swapsplit",
                LayoutCommand::Dwindle(D::SwapSplit),
                Some(7),
            ),
            (
                "layoutmsg rotatesplit 90",
                LayoutCommand::Dwindle(D::RotateSplit(1)),
                None,
            ),
            (
                "layoutmsg 3 rotatesplit 90",
                LayoutCommand::Dwindle(D::RotateSplit(1)),
                Some(3),
            ),
            ("layoutmsg splitratio +0.2", ratio(0.2, false), None),
            ("layoutmsg 5 splitratio -0.1", ratio(-0.1, false), Some(5)),
            ("layoutmsg  splitratio  1.5  exact ", ratio(1.5, true), None),
            (
                "layoutmsg 9 splitratio 1.5 exact",
                ratio(1.5, true),
                Some(9),
            ),
            (
                "layoutmsg preselect d",
                LayoutCommand::Dwindle(D::Preselect(Some(Direction::Down))),
                None,
            ),
            (
                "layoutmsg 1 preselect l",
                LayoutCommand::Dwindle(D::Preselect(Some(Direction::Left))),
                Some(1),
            ),
            (
                "layoutmsg movetoroot active unstable",
                LayoutCommand::Dwindle(D::MoveToRoot { unstable: true }),
                None,
            ),
            (
                "layoutmsg 8 movetoroot",
                LayoutCommand::Dwindle(D::MoveToRoot { unstable: false }),
                Some(8),
            ),
            (
                "layoutmsg move +col",
                LayoutCommand::Scrolling(S::Move(ScrollMoveArg::NextCol)),
                None,
            ),
            (
                "layoutmsg 12 move -200",
                LayoutCommand::Scrolling(S::Move(ScrollMoveArg::DeltaPx(f(-200.0)))),
                Some(12),
            ),
            (
                "layoutmsg move 0.5w",
                LayoutCommand::Scrolling(S::Move(ScrollMoveArg::DeltaRatio(f(0.5)))),
                None,
            ),
            (
                "layoutmsg focus last",
                LayoutCommand::Scrolling(S::Focus(ScrollFocusArg::Last)),
                None,
            ),
            (
                "layoutmsg 6 colresize all 0.5",
                LayoutCommand::Scrolling(S::ColResize {
                    arg: ColResizeArg::ExactRatio(f(0.5)),
                    all: true,
                }),
                Some(6),
            ),
            (
                "layoutmsg swapcol r",
                LayoutCommand::Scrolling(S::SwapCol(true)),
                None,
            ),
            (
                "layoutmsg inhibit_scroll off",
                LayoutCommand::Scrolling(S::InhibitScroll(meguri_core::Toggle::Off)),
                None,
            ),
        ] {
            assert_eq!(parse(line), layout(cmd, wid), "{line:?}");
        }
        for bad in [
            "layoutmsg",
            "layoutmsg 42",
            "layoutmsg nope",
            "layoutmsg 42 nope",
            "layoutmsg preselect",
            "layoutmsg rotatesplit abc",
            "layoutmsg splitratio",
            "layoutmsg splitratio exact 1.2",
            "layoutmsg -1 togglesplit",
            "layoutmsg swapwithmaster",
            "layoutmsg mfact 0.6",
            "layoutmsg movetoroot class:foo",
            "layoutmsg movetoroot unstable",
            "layoutmsg move",
            "layoutmsg move +row",
            "layoutmsg focus col 0",
            "layoutmsg fit nowhere",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn command_lines_parse_with_and_without_a_window() {
        assert_eq!(
            parse("swap left 42"),
            Ok(Line::Command(
                Command::Swap(Direction::Left),
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse(" focus  up "),
            Ok(Line::Command(Command::Focus(Direction::Up), None))
        );
        assert_eq!(
            parse("float"),
            Ok(Line::Command(Command::Float(Toggle::Toggle), None))
        );
        assert_eq!(
            parse("float on 7"),
            Ok(Line::Command(Command::Float(Toggle::On), Some(WindowId(7))))
        );
        assert_eq!(
            parse("pin off 7"),
            Ok(Line::Command(Command::Pin(Toggle::Off), Some(WindowId(7))))
        );
        assert_eq!(
            parse("pin"),
            Ok(Line::Command(Command::Pin(Toggle::Toggle), None))
        );
        assert_eq!(
            parse("float 7"),
            Ok(Line::Command(
                Command::Float(Toggle::Toggle),
                Some(WindowId(7))
            ))
        );
        assert_eq!(
            parse("workspace 10"),
            Ok(Line::Command(
                Command::Workspace(WorkspaceRef::Number(10)),
                None
            ))
        );
        assert_eq!(
            parse("workspace -1"),
            Ok(Line::Command(
                Command::Workspace(WorkspaceRef::Relative(-1)),
                None
            ))
        );
        assert_eq!(
            parse("workspace r~3"),
            Ok(Line::Command(
                Command::Workspace(WorkspaceRef::OnMonitorAt(3)),
                None
            ))
        );
        assert_eq!(
            parse("movetoworkspacesilent r-2 42"),
            Ok(Line::Command(
                Command::MoveToWorkspace {
                    to: WorkspaceRef::OnMonitor(-2),
                    follow: false
                },
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("movetoworkspace 2 42"),
            Ok(Line::Command(
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Number(2),
                    follow: true
                },
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("movetoworkspacesilent +2"),
            Ok(Line::Command(
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Relative(2),
                    follow: false
                },
                None
            ))
        );
        let magic = Special::named("magic");
        assert_eq!(
            parse("workspace special:magic"),
            Ok(Line::Command(
                Command::Workspace(WorkspaceRef::Special(magic)),
                None
            ))
        );
        assert_eq!(
            parse("movetoworkspacesilent special 42"),
            Ok(Line::Command(
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Special(Special::named("special")),
                    follow: false
                },
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("togglespecialworkspace"),
            Ok(Line::Command(
                Command::ToggleSpecial(Special::named("special")),
                None
            ))
        );
        assert_eq!(
            parse("togglespecialworkspace 42"),
            Ok(Line::Command(
                Command::ToggleSpecial(Special::named("42")),
                None
            ))
        );
        assert_eq!(
            parse("togglespecialworkspace magic 42"),
            Ok(Line::Command(
                Command::ToggleSpecial(magic),
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("resize 50 0"),
            Ok(Line::Command(Command::Resize { x: 50, y: 0 }, None))
        );
        assert_eq!(
            parse("resize -50 -20 42"),
            Ok(Line::Command(
                Command::Resize { x: -50, y: -20 },
                Some(WindowId(42))
            ))
        );
        assert_eq!(
            parse("drag right press 10.5 -20"),
            Ok(Line::Drag(Drag::Press(
                Grab::Resize,
                Point { x: 10.5, y: -20.0 }
            )))
        );
        assert_eq!(
            parse("drag left press 1 2"),
            Ok(Line::Drag(Drag::Press(
                Grab::Move,
                Point { x: 1.0, y: 2.0 }
            )))
        );
        assert_eq!(
            parse("drag left release 3 4"),
            Ok(Line::Drag(Drag::Release(Point { x: 3.0, y: 4.0 })))
        );
        for bad in [
            "",
            "swap",
            "swap sideways",
            "float x",
            "jump left",
            "float 1 2",
            "workspace",
            "workspace 0",
            "workspace 11",
            "workspace e+1",
            "workspace special:",
            "togglespecialworkspace magic x",
            "togglespecialworkspace magic 1 2",
            "movetoworkspace x",
            "resize",
            "resize 50",
            "resize big 0",
            "resize 1.5 0",
            "resize 50 0 42 1",
            "drag",
            "drag press 1 2",
            "drag middle press 1 2",
            "drag left hold 1 2",
            "drag left press 1",
            "drag right move x 2",
            "drag right release 1 2 3",
            "drag left press nan 2",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn group_commands_take_their_window_first_or_last() {
        use GroupCommand as G;
        let line = |g, w: Option<u32>| Ok(Line::Command(Command::Group(g), w.map(WindowId)));
        for (text, expected) in [
            ("togglegroup", line(G::Toggle, None)),
            ("togglegroup 42", line(G::Toggle, Some(42))),
            ("changegroupactive f", line(G::Next, None)),
            ("changegroupactive 42 b", line(G::Prev, Some(42))),
            ("changegroupactive b 42", line(G::Prev, Some(42))),
            ("changegroupactive 3", line(G::Active(3), None)),
            ("changegroupactive 42 3", line(G::Active(3), Some(42))),
            (
                "movegroupwindow",
                line(G::MoveWindow { forward: true }, None),
            ),
            (
                "movegroupwindow b",
                line(G::MoveWindow { forward: false }, None),
            ),
            (
                "movegroupwindow 42 f",
                line(G::MoveWindow { forward: true }, Some(42)),
            ),
            (
                "movegroupwindow 42",
                line(G::MoveWindow { forward: true }, Some(42)),
            ),
            (
                "lockgroups",
                line(
                    G::Lock {
                        all: true,
                        toggle: Toggle::Toggle,
                    },
                    None,
                ),
            ),
            (
                "lockgroups on",
                line(
                    G::Lock {
                        all: true,
                        toggle: Toggle::On,
                    },
                    None,
                ),
            ),
            (
                "lockactivegroup 42 off",
                line(
                    G::Lock {
                        all: false,
                        toggle: Toggle::Off,
                    },
                    Some(42),
                ),
            ),
            (
                "lockactivegroup toggle",
                line(
                    G::Lock {
                        all: false,
                        toggle: Toggle::Toggle,
                    },
                    None,
                ),
            ),
            (
                "denywindowfromgroup on",
                line(G::DenyFromGroup(Toggle::On), None),
            ),
            (
                "denywindowfromgroup 42",
                line(G::DenyFromGroup(Toggle::Toggle), Some(42)),
            ),
            (
                "moveintogroup left",
                line(G::MoveInto(Direction::Left), None),
            ),
            (
                "moveintogroup 42 up",
                line(G::MoveInto(Direction::Up), Some(42)),
            ),
            (
                "moveintoorcreategroup right 42",
                line(G::MoveIntoOrCreate(Direction::Right), Some(42)),
            ),
            ("moveoutofgroup", line(G::MoveOut(None), None)),
            ("moveoutofgroup 42", line(G::MoveOut(None), Some(42))),
            (
                "moveoutofgroup 42 down",
                line(G::MoveOut(Some(Direction::Down)), Some(42)),
            ),
            (
                "moveoutofgroup down",
                line(G::MoveOut(Some(Direction::Down)), None),
            ),
            (
                "movewindoworgroup down",
                line(G::MoveOrGroup(Direction::Down), None),
            ),
        ] {
            assert_eq!(parse(text), expected, "{text}");
        }
        for text in [
            "changegroupactive",
            "changegroupactive x",
            "moveintogroup",
            "moveintogroup 42",
            "moveoutofgroup sideways",
            "movewindoworgroup up down",
            "togglegroup 42 43",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
