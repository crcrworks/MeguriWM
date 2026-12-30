//! Read-only: nothing here moves, resizes or focuses a window.

use crate::{
    core::{self, Action, BatchStats, Call, Outcome, Output},
    observe::{server, workspace},
    place::{Carried, Paints, Placed},
};
use meguri_core::{
    App, Change, ColResizeArg, Command, Direction, Display, DwindleCommand, Effect, FloatReason,
    Grab, GroupCommand, IgnoreReason, LayoutCommand, Manage, MonitorRef, Observation, Pid, Rect,
    ScrollMoveArg, ScrollingCommand, Switch, Toggle, Window, WindowId, WorkspaceRef, World,
    layout::{FitMode, MoveColTarget, ScrollFocusArg},
};
use meguri_dock::MoveStatus;
use meguri_dock::{Error, Result};
use meguri_sys::{ax, skylight};
use objc2::MainThreadMarker;
use std::{
    collections::HashMap,
    fmt::Write as _,
    io::Write as _,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Windows,
    Watch,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub redact: bool,
}

pub fn run(mode: Mode, options: Options) -> Result<()> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| Error::Precondition("debug commands must run on the main thread".into()))?;
    if !ax::is_trusted() {
        return Err(Error::Precondition(
            "Accessibility access is not granted. Allow the app that runs meguriwm \
             (for example the terminal) in System Settings > Privacy & Security > \
             Accessibility"
                .into(),
        ));
    }
    let cid = skylight::main_connection();
    let inbox = core::observe_only(cid, Box::new(Printer::new(mode, options)))
        .map_err(|e| Error::Precondition(format!("core thread: {e}")))?;
    server::register(cid, inbox.clone()).map_err(Error::Precondition)?;
    workspace::run(mtm, cid, inbox)
}

pub struct Printer {
    mode: Mode,
    options: Options,
    started: Instant,
    /// [`uptime`] at `started`, printed so batch times can be matched with other
    /// processes' clocks (the E2E fixture prints the same clock).
    started_uptime: Duration,
    /// Names of apps seen so far, so removals can still be labelled.
    names: HashMap<Pid, String>,
    synced: bool,
}

impl Output for Printer {
    fn batch(&mut self, world: &World, changes: &[Change], actions: &[Action], stats: &BatchStats) {
        for change in changes {
            if let Change::AppAdded(pid) = change
                && let Some(app) = world.app(*pid)
            {
                self.names.insert(*pid, app.info.name.clone());
            }
        }
        if !self.synced {
            if changes.contains(&Change::Synced) {
                self.synced = true;
                self.snapshot(world);
                if self.mode == Mode::Windows {
                    exit(0);
                }
            }
            return;
        }
        if changes.is_empty() && actions.is_empty() && !stats.failed() {
            return;
        }
        let mut out = String::new();
        let _ = write!(
            out,
            "[{:>10.3}s] batch inputs={} queued={} processing={}",
            self.started.elapsed().as_secs_f64(),
            stats.inputs,
            ms(stats.queue_delay),
            ms(stats.processing),
        );
        if let Some(call) = stats.listing {
            let _ = write!(out, " listing={}", call_label(call));
        }
        if let Some(call) = stats.query {
            let _ = write!(out, " query={}", call_label(call));
        }
        if let Some(layout) = stats.layout {
            let _ = write!(out, " layout={}", ms(layout));
        }
        if stats.stale > 0 {
            let _ = write!(out, " stale={}", stats.stale);
        }
        out.push('\n');
        for change in changes {
            out.push_str("    ");
            self.change(&mut out, world, change);
            out.push('\n');
        }
        for action in actions {
            out.push_str("    ");
            action_line(&mut out, action);
            out.push('\n');
        }
        emit(&out);
    }
}

impl Printer {
    pub fn new(mode: Mode, options: Options) -> Self {
        Self {
            mode,
            options,
            started: Instant::now(),
            started_uptime: uptime(),
            names: HashMap::new(),
            synced: false,
        }
    }

    fn snapshot(&self, world: &World) {
        let mut out = String::new();
        let _ = writeln!(out, "synced after {}", ms(self.started.elapsed()));
        let _ = writeln!(
            out,
            "started at uptime {:.6}s",
            self.started_uptime.as_secs_f64()
        );
        if !skylight::titles_available() {
            let _ = writeln!(
                out,
                "titles: unavailable (WindowServer gives them only with Screen Recording \
                 access, in System Settings > Privacy & Security)"
            );
        }
        let _ = writeln!(out, "\ndisplays:");
        for d in world.displays() {
            display_line(&mut out, d);
        }
        // The sync does not wait for AX, so observers may still be starting.
        let apps: Vec<&App> = world.apps().collect();
        let ready = apps
            .iter()
            .filter(|a| a.observation == Observation::Ready)
            .count();
        let _ = writeln!(
            out,
            "\napps: {} total, {ready} with focus/title observers so far",
            apps.len()
        );
        for app in &apps {
            if let Observation::Failed(reason) = &app.observation {
                let _ = writeln!(out, "  ! {}: {reason}", self.app_label(world, app.info.pid));
            }
        }
        let mut windows: Vec<&Window> = world.windows().collect();
        windows.sort_by_key(|w| (w.pid, w.id));
        let _ = writeln!(out, "\nwindows: {}", windows.len());
        let _ = writeln!(
            out,
            "  {:>6} {:>6}  {:<20} {:<22} {:<24} title",
            "wid", "pid", "app", "manage", "frame"
        );
        for w in windows {
            let app = world
                .app(w.pid)
                .map_or_else(|| "?".to_owned(), |a| a.info.name.clone());
            let _ = writeln!(
                out,
                "  {:>6} {:>6}  {:<20} {:<22} {:<24} {}",
                w.id.0,
                w.pid.0,
                truncate(&app, 20),
                manage_label(world.manage(w.id)),
                w.frame.to_string(),
                self.title(w.title.as_deref()),
            );
        }
        let focus = world.focused_window();
        let _ = writeln!(
            out,
            "\nfocus: {}",
            focus.map_or_else(|| "-".to_owned(), |id| self.window_label(world, id))
        );
        emit(&out);
    }

    fn change(&self, out: &mut String, world: &World, change: &Change) {
        let _ = match change {
            Change::AppAdded(pid) => write!(out, "app+ {}", self.app_label(world, *pid)),
            Change::AppRemoved(pid) => write!(out, "app- {}", self.app_label(world, *pid)),
            Change::AppObservationFailed(pid) => {
                let reason = match world.app(*pid).map(|a| &a.observation) {
                    Some(Observation::Failed(reason)) => reason.as_str(),
                    _ => "?",
                };
                write!(out, "app! {}: {reason}", self.app_label(world, *pid))
            }
            Change::AppHiddenChanged(pid) => {
                let hidden = world.app(*pid).is_some_and(|a| a.info.hidden);
                let _ = write!(out, "hidden {} {hidden}", self.app_label(world, *pid));
                // No `state` line follows when its tags changed before the app's
                // visibility did.
                for w in world.windows().filter(|w| w.pid == *pid) {
                    let _ = write!(
                        out,
                        "\n      manage {} {}",
                        w.id,
                        manage_label(world.manage(w.id))
                    );
                }
                Ok(())
            }
            Change::WindowAdded(id) => match world.window(*id) {
                Some(w) => write!(
                    out,
                    "win+ {} {} {} {}",
                    self.window_label(world, *id),
                    manage_label(world.manage(*id)),
                    w.frame,
                    self.title(w.title.as_deref())
                ),
                None => write!(out, "win+ {id} (gone)"),
            },
            Change::WindowSkipped { id, pid, reason } => {
                let _ = write!(
                    out,
                    "skip {id} ({}) {}",
                    self.app_label(world, *pid),
                    ignore_label(reason)
                );
                match world.child(*id) {
                    Some(c) => write!(
                        out,
                        " parent={} level={} tags={:#x}",
                        c.parent, c.level, c.tags.0
                    ),
                    None => Ok(()),
                }
            }
            Change::WindowRemoved { id, pid } => {
                write!(out, "win- {id} {}", self.app_label(world, *pid))
            }
            Change::WindowFrame(id) => {
                write!(
                    out,
                    "frame {id} {}",
                    frame(world.window(*id).map(|w| w.frame))
                )
            }
            Change::WindowTitle(id) => write!(
                out,
                "title {id} {}",
                self.title(world.window(*id).and_then(|w| w.title.as_deref()))
            ),
            Change::WindowMinimized(id) => write!(
                out,
                "minimized {id} {} {}",
                world.window(*id).is_some_and(|w| w.minimized()),
                manage_label(world.manage(*id))
            ),
            Change::WindowClosing(id) => write!(out, "closing {}", self.window_label(world, *id)),
            Change::WindowState(id) => match world.window(*id) {
                Some(w) => write!(
                    out,
                    "state {id} {} level={} parent={} on-screen={} tags={:#x}",
                    manage_label(world.manage(*id)),
                    w.level,
                    w.parent.map_or_else(|| "-".to_owned(), |p| p.to_string()),
                    w.on_screen,
                    w.tags.0
                ),
                None => write!(out, "state {id} (gone)"),
            },
            Change::Focus(id) => write!(
                out,
                "focus {}",
                id.map_or_else(|| "-".to_owned(), |id| self.window_label(world, id))
            ),
            Change::FocusConfirmed(id) => write!(
                out,
                "focus-confirmed {}",
                id.map_or_else(|| "-".to_owned(), |id| self.window_label(world, id))
            ),
            Change::Displays => {
                out.push_str("displays");
                for d in world.displays() {
                    out.push_str("\n  ");
                    display_line(out, d);
                    out.pop();
                }
                Ok(())
            }
            Change::ActiveSpace => write!(out, "active-space"),
            Change::Synced => write!(out, "synced"),
        };
    }

    fn app_label(&self, world: &World, pid: Pid) -> String {
        let name = world
            .app(pid)
            .map(|a| a.info.name.as_str())
            .or_else(|| self.names.get(&pid).map(String::as_str))
            .unwrap_or("?");
        format!("{pid} {name}")
    }

    fn window_label(&self, world: &World, id: WindowId) -> String {
        match world.window(id) {
            Some(w) => format!("{id} ({})", self.app_label(world, w.pid)),
            None => id.to_string(),
        }
    }

    fn title(&self, title: Option<&str>) -> String {
        match title {
            None => "-".to_owned(),
            Some(t) if self.options.redact => format!("<{} chars>", t.chars().count()),
            Some(t) => format!("{t:?}"),
        }
    }
}

fn grab_name(grab: Grab) -> &'static str {
    match grab {
        Grab::Move => "move",
        Grab::Resize => "resize",
    }
}

fn action_line(out: &mut String, action: &Action) {
    let _ = match action {
        Action::Command {
            command,
            subject,
            effect,
        } => write!(
            out,
            "command {} {} -> {}",
            command_label(*command),
            subject.map_or_else(|| "focused".to_owned(), |id| id.to_string()),
            match effect {
                Effect::None => "none".to_owned(),
                Effect::Relayout => "relayout".to_owned(),
                Effect::Focus(id) => format!("focus {id}"),
                Effect::FocusAndRelayout(id) => format!("focus {id}, relayout"),
                Effect::Switched(None) => "switched".to_owned(),
                Effect::Switched(Some(id)) => format!("switched, focus {id}"),
            }
        ),
        Action::Workspace(Switch::Shown(m, ws)) => write!(out, "workspace {ws} monitor={m}"),
        Action::Workspace(Switch::Closed(m, ws)) => {
            write!(out, "workspace {ws} monitor={m} closed")
        }
        Action::FollowedMouse(id) => write!(out, "follow-mouse focus {id}"),
        Action::MonitorFocused(m) => write!(out, "follow-mouse monitor {m}"),
        Action::DisplaysSettling => write!(out, "displays settling"),
        Action::DisplaysSettled => write!(out, "displays settled"),
        Action::Warped(at) => write!(out, "warp {:.0},{:.0}", at.x, at.y),
        Action::FocusFailed { id, reason } => write!(out, "focus! {id}: {reason}"),
        Action::DragBegan(grab, Some(id)) => write!(out, "drag {} begin {id}", grab_name(*grab)),
        Action::DragBegan(grab, None) => write!(out, "drag {} begin none", grab_name(*grab)),
        Action::DragEnded(id, grab) => write!(out, "drag {} end {id}", grab_name(*grab)),
        Action::Unparked(n) => write!(out, "stop unpark={n}"),
        Action::Placed(Placed::Sent {
            id,
            frame,
            moved,
            resized,
            attempt,
        }) => write!(
            out,
            "place {id} {frame} {} attempt={attempt}",
            match (moved, resized) {
                (true, true) => "move+size",
                (true, false) => "move",
                (false, true) => "size",
                (false, false) => "-",
            }
        ),
        Action::Placed(Placed::GaveUp { id, target, frame }) => {
            write!(out, "gave-up {id} target {target} frame {frame}")
        }
        Action::Placed(Placed::MoveFailed { id, status }) => write!(
            out,
            "move! {id} {}",
            match status {
                MoveStatus::Refused => "refused".to_owned(),
                MoveStatus::NotApplied => "not-applied".to_owned(),
                MoveStatus::Failed(e) => format!("failed({e})"),
                MoveStatus::Moved => "moved".to_owned(),
            }
        ),
        Action::Placed(Placed::Animated(a)) => write!(
            out,
            "anim motions={} retargets={} frames={} skipped={} slowest={} took={} \
             moving={} ticks={} gap={} idle={}(held={} covers={} leaving={}){}{}",
            a.started,
            a.retargeted,
            a.frames,
            a.skipped,
            ms(a.slowest),
            ms(a.took),
            ms(a.moving),
            a.ticks,
            ms(a.gap),
            a.idle.frames,
            a.idle.held,
            a.idle.covers,
            a.idle.leaving,
            paints(&a.paints),
            if a.cut { " cut" } else { "" }
        ),
        Action::Placed(Placed::Slow(s)) => write!(
            out,
            "slow {} batch={}{} total={} queue={} dock={} inbox={} ahead={} entries={} \
             shown={} resets={}",
            match s.carried {
                Carried::Frame => "frame",
                Carried::Place => "place",
                Carried::Move => "move",
            },
            s.batch,
            s.since
                .map_or_else(String::new, |d| format!(" at=+{}", ms(d))),
            ms(s.total()),
            ms(s.queue),
            ms(s.dock),
            ms(s.inbox),
            s.ahead,
            s.entries,
            s.shown,
            s.resets,
        ),
        Action::Placed(Placed::Resized { id, frame, took }) => {
            write!(out, "resized {id} {frame} ax={}", ms(*took))
        }
        Action::Placed(Placed::MinWidth { id, width }) => {
            write!(out, "min-width {id} {width:.0}")
        }
    };
}

pub fn command_label(command: Command) -> String {
    match command {
        Command::Focus(d) => format!("focus-{}", direction_label(d)),
        Command::FocusMonitor(m) => format!("focusmonitor-{}", monitor_label(m)),
        Command::Move(d) => format!("movewindow-{}", direction_label(d)),
        Command::Swap(d) => format!("swap-{}", direction_label(d)),
        Command::Float(Toggle::Toggle) => "toggle-float".to_owned(),
        Command::Float(Toggle::On) => "float".to_owned(),
        Command::Float(Toggle::Off) => "tile".to_owned(),
        Command::Pin(Toggle::Toggle) => "toggle-pin".to_owned(),
        Command::Pin(Toggle::On) => "pin".to_owned(),
        Command::Pin(Toggle::Off) => "unpin".to_owned(),
        Command::Workspace(to) => format!("workspace-{}", workspace_label(to)),
        Command::WorkspaceHere(to) => {
            format!("focusworkspaceoncurrentmonitor-{}", workspace_label(to))
        }
        Command::ToggleSpecial(s) => format!("togglespecialworkspace-{}", s.name()),
        Command::MoveToWorkspace { to, follow: true } => {
            format!("movetoworkspace-{}", workspace_label(to))
        }
        Command::MoveToWorkspace { to, follow: false } => {
            format!("movetoworkspacesilent-{}", workspace_label(to))
        }
        Command::MoveToMonitor { to, follow: true } => {
            format!("movewindow-mon-{}", monitor_label(to))
        }
        Command::MoveToMonitor { to, follow: false } => {
            format!("movewindowsilent-mon-{}", monitor_label(to))
        }
        Command::MoveWorkspace { workspace, to } => format!(
            "moveworkspacetomonitor-{}-{}",
            workspace.map_or_else(|| "current".to_owned(), workspace_label),
            monitor_label(to)
        ),
        Command::SwapMonitors(a, b) => {
            format!(
                "swapactiveworkspaces-{}-{}",
                monitor_label(a),
                monitor_label(b)
            )
        }
        Command::Resize { x, y } => format!("resize{x:+}{y:+}"),
        Command::FocusWindow(id) => format!("focuswindow-{id}"),
        Command::Layout(cmd) => layout_label(cmd),
        Command::SetScrollingOffset(offset) => format!("setscrollingoffset-{}", offset.get()),
        Command::Group(cmd) => group_label(cmd),
    }
}

fn group_label(cmd: GroupCommand) -> String {
    let toggle = |t: Toggle| match t {
        Toggle::Toggle => "toggle",
        Toggle::On => "lock",
        Toggle::Off => "unlock",
    };
    match cmd {
        GroupCommand::Toggle => "togglegroup".to_owned(),
        GroupCommand::Next => "changegroupactive-f".to_owned(),
        GroupCommand::Prev => "changegroupactive-b".to_owned(),
        GroupCommand::Active(i) => format!("changegroupactive-{i}"),
        GroupCommand::MoveWindow { forward: true } => "movegroupwindow-f".to_owned(),
        GroupCommand::MoveWindow { forward: false } => "movegroupwindow-b".to_owned(),
        GroupCommand::Lock {
            all: true,
            toggle: t,
        } => format!("lockgroups-{}", toggle(t)),
        GroupCommand::Lock {
            all: false,
            toggle: t,
        } => format!("lockactivegroup-{}", toggle(t)),
        GroupCommand::DenyFromGroup(t) => format!(
            "denywindowfromgroup-{}",
            match t {
                Toggle::Toggle => "toggle",
                Toggle::On => "on",
                Toggle::Off => "off",
            }
        ),
        GroupCommand::MoveInto(d) => format!("moveintogroup-{}", side_label(d)),
        GroupCommand::MoveIntoOrCreate(d) => format!("moveintoorcreategroup-{}", side_label(d)),
        GroupCommand::MoveOut(None) => "moveoutofgroup".to_owned(),
        GroupCommand::MoveOut(Some(d)) => format!("moveoutofgroup-{}", side_label(d)),
        GroupCommand::MoveOrGroup(d) => format!("movewindoworgroup-{}", side_label(d)),
        GroupCommand::AddToGroup {
            group,
            window,
            index,
        } => format!(
            "addtogroup-{}-{window}{}",
            group.0,
            index.map(|i| format!("-{i}")).unwrap_or_default()
        ),
        GroupCommand::RemoveFromGroup { group, window } => {
            format!("removefromgroup-{}-{window}", group.0)
        }
        GroupCommand::FocusMember { group, index } => {
            format!("focusgroupmember-{}-{index}", group.0)
        }
        GroupCommand::SwitchMember { group, index } => {
            format!("switchgroupmember-{}-{index}", group.0)
        }
    }
}

fn layout_label(cmd: LayoutCommand) -> String {
    match cmd {
        LayoutCommand::Dwindle(cmd) => dwindle_label(cmd),
        LayoutCommand::Scrolling(cmd) => format!("layoutmsg-{}", scrolling_label(cmd)),
    }
}

fn dwindle_label(cmd: DwindleCommand) -> String {
    match cmd {
        DwindleCommand::ToggleSplit => "layoutmsg-togglesplit".to_owned(),
        DwindleCommand::SwapSplit => "layoutmsg-swapsplit".to_owned(),
        DwindleCommand::RotateSplit(turns) => {
            format!("layoutmsg-rotatesplit-{}", u32::from(turns) * 90)
        }
        DwindleCommand::Preselect(None) => "layoutmsg-preselect-clear".to_owned(),
        DwindleCommand::Preselect(Some(d)) => format!("layoutmsg-preselect-{}", side_label(d)),
        DwindleCommand::SplitRatio { value, exact: true } => {
            format!("layoutmsg-splitratio-exact-{}", value.get())
        }
        DwindleCommand::SplitRatio {
            value,
            exact: false,
        } => format!("layoutmsg-splitratio{:+}", value.get()),
        DwindleCommand::MoveToRoot { unstable: false } => "layoutmsg-movetoroot".to_owned(),
        DwindleCommand::MoveToRoot { unstable: true } => "layoutmsg-movetoroot-unstable".to_owned(),
    }
}

fn side_label(d: Direction) -> &'static str {
    match d {
        Direction::Up => "u",
        Direction::Down => "d",
        Direction::Left => "l",
        Direction::Right => "r",
    }
}

fn lr(right: bool) -> &'static str {
    if right { "r" } else { "l" }
}

fn resize_label(arg: ColResizeArg) -> String {
    match arg {
        ColResizeArg::ExactRatio(v) => v.get().to_string(),
        ColResizeArg::DeltaRatio(v) => format!("{:+}", v.get()),
        ColResizeArg::ExactPx(v) => format!("{}px", v.get()),
        ColResizeArg::DeltaPx(v) => format!("{:+}px", v.get()),
        ColResizeArg::NextConf => "+conf".to_owned(),
        ColResizeArg::PrevConf => "-conf".to_owned(),
    }
}

fn scrolling_label(cmd: ScrollingCommand) -> String {
    match cmd {
        ScrollingCommand::Focus(to) => match to {
            ScrollFocusArg::Dir(d) => format!("focus-{}", side_label(d)),
            ScrollFocusArg::First => "focus-first".to_owned(),
            ScrollFocusArg::Last => "focus-last".to_owned(),
            ScrollFocusArg::Col(n) => format!("focus-col-{n}"),
        },
        ScrollingCommand::Move(by) => match by {
            ScrollMoveArg::NextCol => "move+col".to_owned(),
            ScrollMoveArg::PrevCol => "move-col".to_owned(),
            ScrollMoveArg::DeltaPx(v) => format!("move{:+}", v.get()),
            ScrollMoveArg::DeltaRatio(v) => format!("move{:+}w", v.get()),
        },
        ScrollingCommand::ColResize { arg, all: false } => {
            format!("colresize-{}", resize_label(arg))
        }
        ScrollingCommand::ColResize { arg, all: true } => {
            format!("colresize-all-{}", resize_label(arg))
        }
        ScrollingCommand::ToggleMax => "togglemax".to_owned(),
        ScrollingCommand::Fit(mode) => format!(
            "fit-{}",
            match mode {
                FitMode::Active => "active",
                FitMode::All => "all",
                FitMode::ToEnd => "toend",
                FitMode::ToBeg => "tobeg",
                FitMode::Visible => "visible",
                FitMode::Expand => "expand",
            }
        ),
        ScrollingCommand::SwapCol(right) => format!("swapcol-{}", lr(right)),
        ScrollingCommand::MoveCol(to) => match to {
            MoveColTarget::Left => "movecol-l".to_owned(),
            MoveColTarget::Right => "movecol-r".to_owned(),
            MoveColTarget::First => "movecol-first".to_owned(),
            MoveColTarget::Last => "movecol-last".to_owned(),
            MoveColTarget::Index(n) => format!("movecol-{n}"),
        },
        ScrollingCommand::MoveColToWorkspace { to, follow } => format!(
            "movecoltoworkspace{}-{}",
            if follow { "" } else { "silent" },
            workspace_label(to)
        ),
        ScrollingCommand::MoveColToMonitor { to, follow } => format!(
            "movecoltomonitor{}-{}",
            if follow { "" } else { "silent" },
            monitor_label(to)
        ),
        ScrollingCommand::Promote => "promote".to_owned(),
        ScrollingCommand::Expel { right } => format!("expel-{}", lr(right)),
        ScrollingCommand::Consume { right } => format!("consume-{}", lr(right)),
        ScrollingCommand::ConsumeOrExpel { right } => format!("consume_or_expel-{}", lr(right)),
        ScrollingCommand::Center => "center".to_owned(),
        ScrollingCommand::CenterVisible => "centervisible".to_owned(),
        ScrollingCommand::FitIntoView => "fit_into_view".to_owned(),
        ScrollingCommand::InhibitScroll(t) => format!(
            "inhibit_scroll-{}",
            match t {
                Toggle::Toggle => "toggle",
                Toggle::On => "on",
                Toggle::Off => "off",
            }
        ),
        ScrollingCommand::ResetHeight => "resetheight".to_owned(),
        ScrollingCommand::RowResize(arg) => format!("rowresize-{}", resize_label(arg)),
    }
}

fn monitor_label(m: MonitorRef) -> String {
    match m {
        MonitorRef::Direction(d) => direction_label(d).to_owned(),
        MonitorRef::Relative(n) => format!("{n:+}"),
        MonitorRef::Index(n) => n.to_string(),
        MonitorRef::Named(l) => l.text().to_string(),
        MonitorRef::Desc(l) => format!("desc:{}", l.text()),
        MonitorRef::Current => "current".to_owned(),
    }
}

fn workspace_label(to: WorkspaceRef) -> String {
    match to {
        WorkspaceRef::Number(n) => n.to_string(),
        WorkspaceRef::Relative(n) => format!("{n:+}"),
        WorkspaceRef::OnMonitor(n) => format!("r{n:+}"),
        WorkspaceRef::OnMonitorAt(n) => format!("r~{n}"),
        WorkspaceRef::Special(s) => s.to_string(),
    }
}

fn direction_label(d: Direction) -> &'static str {
    match d {
        Direction::Left => "left",
        Direction::Right => "right",
        Direction::Up => "up",
        Direction::Down => "down",
    }
}

fn display_line(out: &mut String, d: &Display) {
    let _ = writeln!(
        out,
        "  {} bounds {} visible {} space {} monitor {} {:?}",
        d.id.0,
        d.bounds,
        d.visible,
        d.current_space
            .map_or_else(|| "?".to_owned(), |s| s.0.to_string()),
        d.monitor,
        d.name,
    );
}

fn manage_label(manage: Option<Manage>) -> String {
    match manage {
        None => "?".to_owned(),
        Some(Manage::Tile) => "tile".to_owned(),
        Some(Manage::Float(reason)) => format!(
            "float:{}",
            match reason {
                FloatReason::Floating => "floating",
                FloatReason::NotTileCapable => "not-tileable",
            }
        ),
        Some(Manage::Ignore(reason)) => format!("ignore:{}", ignore_label(&reason)),
    }
}

fn ignore_label(reason: &IgnoreReason) -> String {
    match reason {
        IgnoreReason::UnknownApp => "unknown-app".to_owned(),
        IgnoreReason::NonRegularApp => "non-regular".to_owned(),
        IgnoreReason::NotAWindow => "not-window".to_owned(),
        IgnoreReason::Minimized => "minimized".to_owned(),
        IgnoreReason::AppHidden => "hidden".to_owned(),
        IgnoreReason::NativeFullscreen => "fullscreen".to_owned(),
        IgnoreReason::OffScreen => "off-screen".to_owned(),
        IgnoreReason::Level(level) => format!("level{level}"),
        IgnoreReason::ChildWindow => "child".to_owned(),
        IgnoreReason::OnAllSpaces => "on-all-spaces".to_owned(),
    }
}

fn call_label(call: Call) -> String {
    let label = format!("{}/{}", call.windows, ms(call.took));
    match call.outcome {
        Outcome::Ok => label,
        Outcome::Failed => format!("{label},failed"),
        Outcome::Incomplete => format!("{label},incomplete"),
    }
}

fn frame(rect: Option<Rect>) -> String {
    rect.map_or_else(|| "?".to_owned(), |r| r.to_string())
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(max - 1).collect();
        t.push('…');
        t
    }
}

/// Time since boot, not counting sleep (`CLOCK_UPTIME_RAW`, the clock of [`Instant`]).
fn uptime() -> Duration {
    const CLOCK_UPTIME_RAW: u32 = 8;
    unsafe extern "C" {
        safe fn clock_gettime_nsec_np(clock: u32) -> u64;
    }
    Duration::from_nanos(clock_gettime_nsec_np(CLOCK_UPTIME_RAW))
}

fn paints(p: &Paints) -> String {
    if *p == Paints::default() {
        return String::new();
    }
    format!(
        " paint=new:{},old:{},blank:{},unsure:{} unpainted={} waited={}",
        p.new,
        p.old,
        p.blank,
        p.unsure,
        p.unpainted,
        ms(p.waited)
    )
}

fn ms(d: Duration) -> String {
    format!("{:.3}ms", d.as_secs_f64() * 1e3)
}

fn exit(code: i32) -> ! {
    let _ = std::io::stdout().flush();
    std::process::exit(code)
}

/// A reader that went away (a pipe closed by `tee` on Ctrl-C) is not an error:
/// `print!` would panic, which aborts the core before it puts parked windows back.
fn emit(out: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(out.as_bytes());
    let _ = stdout.flush();
}
