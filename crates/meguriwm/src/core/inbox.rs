//! What reaches the core thread, and what it reports back of each batch.

use crate::{
    border, bridge, clock::Screen, config, cover, observe::runloop::Mailbox, place::Placed,
    query::Snapshot,
};
use meguri_core::{
    Change, Command, Effect, Event, Grab, Pid, Point, Rect, ReservedMap, Switch, WindowId, World,
};
use meguri_sys::input::{Click, ScrollEvent};
use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

/// Who produced an event. App observers tag theirs with the generation of the
/// observer, so events from a replaced or stopped observer are dropped (late events
/// after termination, pid reuse).
#[derive(Clone, Copy, Debug)]
pub(super) enum Source {
    Platform,
    App { pid: Pid, generation: u64 },
}

pub(super) enum Input {
    Event(Event),
    /// `None` is the focused window.
    Command {
        command: Command,
        subject: Option<WindowId>,
    },
    Drag(Drag),
    Pointer {
        at: Point,
        under: Option<WindowId>,
    },
    Resized {
        id: WindowId,
        frame: Rect,
    },
    /// The narrowest the app says the window goes (`AXMinimumSize`), border not
    /// included.
    MinWidth {
        id: WindowId,
        width: f64,
    },
    /// A scroll the scroll tap took: a trackpad swipe of a tape, or a wheel notch.
    Scroll(ScrollEvent),
    CloseWindow(WindowId),
    /// The left button, for telling a click from a drag.
    Click(Click),
    CheckMinimized,
    Bridge(bridge::Reply),
    Border(border::Reply),
    Cover(cover::Reply),
    FocusFailed {
        id: WindowId,
        reason: String,
    },
    Focused {
        id: WindowId,
    },
    DisplaysChanging,
    /// A screen's display link stops calling once it goes away or sleeps.
    RefreshClock(Option<Screen>),
    Quit {
        code: i32,
    },
    Configure(Box<config::Settings>),
    /// Answered at the end of the batch, after the commands sent before it.
    Query(mpsc::Sender<Arc<Snapshot>>),
    /// What the IPC clients reserve, merged.
    SetReserved(ReservedMap),
    /// Answered on the IPC feed once the batch is observed.
    IpcState(u64),
    /// A command from the IPC server. With `wait`, answered on the IPC feed once it
    /// ran and its batch is observed.
    IpcDispatch {
        token: u64,
        command: Command,
        subject: Option<WindowId>,
        wait: bool,
    },
}

/// Points are global top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drag {
    /// The keymap's grab of a mouse button, taken under the pointer.
    Press(Grab, Point),
    /// A plain left press, taken when a tile is under it (`plain` says so, decided by
    /// the tiles laid out at the last update): the tile it comes to hold is decided
    /// when it is let go of, or has moved far enough to be a drag.
    PlainPress(Point),
    Move(Point),
    Release(Point),
}

/// A pointer move: when, where to, and the window WindowServer has under it.
pub(super) type Move = (Instant, Point, Option<WindowId>);

pub(super) struct Stamped {
    pub(super) at: Instant,
    pub(super) source: Source,
    pub(super) input: Input,
}

/// Commands, drags, pointer moves and settings do nothing unless tiling is on.
pub struct Inbox(pub(super) Mailbox<Stamped>);

impl Inbox {
    pub fn event(&self, event: Event) {
        self.platform(Input::Event(event));
    }

    pub fn displays_changing(&self) {
        self.platform(Input::DisplaysChanging);
    }

    pub fn refresh_clock(&self, screen: Option<Screen>) {
        self.platform(Input::RefreshClock(screen));
    }

    pub fn app_event(&self, pid: Pid, generation: u64, event: Event) {
        self.send(Source::App { pid, generation }, Input::Event(event));
    }

    pub fn command(&self, command: Command, subject: Option<WindowId>) {
        self.platform(Input::Command { command, subject });
    }

    pub fn drag(&self, drag: Drag) {
        self.platform(Input::Drag(drag));
    }

    pub fn pointer(&self, at: Point, under: u32) {
        let under = (under != 0).then_some(WindowId(under));
        self.platform(Input::Pointer { at, under });
    }

    pub fn resized(&self, pid: Pid, generation: u64, id: WindowId, frame: Rect) {
        self.send(
            Source::App { pid, generation },
            Input::Resized { id, frame },
        );
    }

    pub fn min_width(&self, pid: Pid, generation: u64, id: WindowId, width: f64) {
        self.send(
            Source::App { pid, generation },
            Input::MinWidth { id, width },
        );
    }

    pub fn scroll(&self, event: ScrollEvent) {
        self.platform(Input::Scroll(event));
    }

    pub fn click(&self, click: Click) {
        self.platform(Input::Click(click));
    }

    pub fn close_window(&self, id: WindowId) {
        self.platform(Input::CloseWindow(id));
    }

    pub fn check_minimized(&self) {
        self.platform(Input::CheckMinimized);
    }

    pub fn bridge(&self, reply: bridge::Reply) {
        self.platform(Input::Bridge(reply));
    }

    pub fn border(&self, reply: border::Reply) {
        self.platform(Input::Border(reply));
    }

    pub fn cover(&self, reply: cover::Reply) {
        self.platform(Input::Cover(reply));
    }

    pub fn focused(&self, id: WindowId) {
        self.platform(Input::Focused { id });
    }

    pub fn focus_failed(&self, id: WindowId, reason: String) {
        self.platform(Input::FocusFailed { id, reason });
    }

    pub fn configure(&self, settings: config::Settings) {
        self.platform(Input::Configure(Box::new(settings)));
    }

    /// `reply` gets a [`Snapshot`] once the inputs sent before this one (the
    /// commands of the config among them) have been handled.
    pub fn query(&self, reply: mpsc::Sender<Arc<Snapshot>>) {
        self.platform(Input::Query(reply));
    }

    /// Lays the windows out again in what is left, if that changed.
    pub fn set_reserved(&self, reserved: ReservedMap) {
        self.platform(Input::SetReserved(reserved));
    }

    /// [`super::IpcFeed::StateReply`] with `token` follows the events of the batch
    /// this is handled in, on the same feed.
    pub fn ipc_state(&self, token: u64) {
        self.platform(Input::IpcState(token));
    }

    /// As [`Inbox::command`]. With `wait`, [`super::IpcFeed::DispatchReply`] with
    /// `token` follows the events of the batch the command ran in (later than this
    /// one's while the core waits for the initial sync or the displays to settle).
    pub fn ipc_dispatch(
        &self,
        token: u64,
        command: Command,
        subject: Option<WindowId>,
        wait: bool,
    ) {
        self.platform(Input::IpcDispatch {
            token,
            command,
            subject,
            wait,
        });
    }

    pub fn quit(&self, code: i32) {
        self.platform(Input::Quit { code });
    }

    fn platform(&self, input: Input) {
        self.send(Source::Platform, input);
    }

    fn send(&self, source: Source, input: Input) {
        self.0.send(Stamped {
            at: Instant::now(),
            source,
            input,
        });
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Call {
    pub windows: usize,
    pub took: Duration,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    Ok,
    /// A query returned fewer windows than it counted.
    Incomplete,
    Failed,
}

impl Call {
    pub(super) fn and(self, other: Option<Call>) -> Call {
        let Some(other) = other else {
            return self;
        };
        Call {
            windows: self.windows + other.windows,
            took: self.took + other.took,
            outcome: self.outcome.max(other.outcome),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BatchStats {
    pub inputs: usize,
    pub stale: usize,
    pub queue_delay: Duration,
    pub listing: Option<Call>,
    pub query: Option<Call>,
    /// Without the work of the Dock bridge and AX threads.
    pub layout: Option<Duration>,
    pub processing: Duration,
}

impl BatchStats {
    pub fn failed(&self) -> bool {
        [self.listing, self.query]
            .iter()
            .any(|call| call.is_some_and(|c| c.outcome != Outcome::Ok))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Command {
        command: Command,
        subject: Option<WindowId>,
        effect: Effect,
    },
    Workspace(Switch),
    Unparked(usize),
    /// `None`: no window to move or resize under the press.
    DragBegan(Grab, Option<WindowId>),
    DragEnded(WindowId, Grab),
    FollowedMouse(WindowId),
    FocusFailed {
        id: WindowId,
        reason: String,
    },
    Placed(Placed),
    Warped(Point),
    MonitorFocused(meguri_core::Monitor),
    DisplaysSettling,
    DisplaysSettled,
}

/// Runs on the core thread.
pub trait Output: Send + 'static {
    fn batch(&mut self, world: &World, changes: &[Change], actions: &[Action], stats: &BatchStats);
}
