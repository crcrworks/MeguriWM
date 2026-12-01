//! What the core and the config thread tell the IPC server, on one FIFO: so that a
//! state reply never overtakes the events before it (`docs/design/ipc.md` §2, §7.1).

use super::inbox::Action;
use meguri_core::{Command, Effect, Tiling, World};
use meguri_ipc::{DispatchEffect, ErrorCode, Event, StateDto};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

#[derive(Clone, Debug, PartialEq)]
pub enum IpcFeed {
    /// The events of one core batch, numbered `seq_from..=seq_to`. Typed: the
    /// IPC thread encodes them, not the core.
    Batch {
        seq_from: u64,
        seq_to: u64,
        events: Vec<(u64, Event)>,
    },
    /// The answer to [`super::Inbox::ipc_state`], after the batch it was taken in.
    StateReply {
        token: u64,
        seq: u64,
        ready: bool,
        state: StateDto,
    },
    /// The answer to a waited [`super::Inbox::ipc_dispatch`], once its command ran.
    DispatchReply {
        token: u64,
        seq: u64,
        effect: DispatchEffect,
        ok: bool,
        error: Option<(ErrorCode, String)>,
    },
    /// The windows were laid out for the first time (`state.reset`).
    Ready {
        seq: u64,
        state: StateDto,
    },
    /// The submap now active, `""` outside any.
    Submap(String),
    /// The answer to [`crate::ipc::Backend::set_submap`], after the
    /// [`IpcFeed::Submap`] it caused.
    SubmapReply {
        token: u64,
        result: Result<(), String>,
    },
    ConfigReloaded {
        ok: bool,
        errors: Vec<String>,
    },
    /// MeguriWM is quitting.
    Shutdown,
}

/// Sends to the IPC server and wakes its event loop (an `EVFILT_USER` trigger), so
/// that it never polls.
#[derive(Clone)]
pub struct IpcSink {
    tx: mpsc::Sender<IpcFeed>,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Set by the server while any connection subscribes or waits to: without
    /// it, the core numbers its events but builds none.
    subscribed: Arc<AtomicBool>,
}

impl IpcSink {
    /// A sink whose events are always wanted.
    #[cfg(test)]
    pub fn new(tx: mpsc::Sender<IpcFeed>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self::with_subscribers(tx, wake, Arc::new(AtomicBool::new(true)))
    }

    /// A sink whose events are wanted while `subscribed` is set.
    pub fn with_subscribers(
        tx: mpsc::Sender<IpcFeed>,
        wake: Arc<dyn Fn() + Send + Sync>,
        subscribed: Arc<AtomicBool>,
    ) -> Self {
        Self {
            tx,
            wake,
            subscribed,
        }
    }

    /// Whether anyone listens for events. The server sets it before it asks
    /// for the state a subscription starts from, so no event after that state
    /// is skipped.
    pub fn has_subscribers(&self) -> bool {
        self.subscribed.load(Ordering::Acquire)
    }

    /// Dropped once the server is gone.
    pub fn send(&self, msg: IpcFeed) {
        if self.tx.send(msg).is_ok() {
            (self.wake)();
        }
    }
}

impl std::fmt::Debug for IpcSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IpcSink")
    }
}

/// Which of the commands sent IPC dispatches wait for. The n-th command sent is the
/// n-th run, whether it waited for the initial sync or the displays or not: commands
/// keep their order.
#[derive(Debug, Default)]
pub(super) struct Waits {
    sent: u64,
    run: u64,
    /// The number of the command, and the dispatch's token.
    waiting: VecDeque<(u64, u64)>,
}

impl Waits {
    /// A command sent, waited for with `token`.
    pub(super) fn sent(&mut self, token: Option<u64>) {
        if let Some(token) = token {
            self.waiting.push_back((self.sent, token));
        }
        self.sent += 1;
    }

    /// Commands that never run (a core that does not tile).
    pub(super) fn dropped(&mut self, count: usize) {
        self.run += count as u64;
        self.forget_run();
    }

    /// Calls `waited` for each command of `actions` a dispatch waits for.
    pub(super) fn ran(&mut self, actions: &[Action], mut waited: impl FnMut(u64, Command, Effect)) {
        for action in actions {
            let Action::Command {
                command, effect, ..
            } = action
            else {
                continue;
            };
            let number = self.run;
            self.run += 1;
            self.forget_before(number);
            if self.waiting.front().is_some_and(|&(n, _)| n == number)
                && let Some((_, token)) = self.waiting.pop_front()
            {
                waited(token, *command, *effect);
            }
        }
    }

    fn forget_run(&mut self) {
        self.forget_before(self.run);
    }

    fn forget_before(&mut self, number: u64) {
        while self.waiting.front().is_some_and(|&(n, _)| n < number) {
            self.waiting.pop_front();
        }
    }
}

/// A waited IPC dispatch whose command ran.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Dispatched {
    pub(super) token: u64,
    pub(super) effect: DispatchEffect,
    pub(super) error: Option<(ErrorCode, String)>,
}

impl Dispatched {
    /// A window that could not be focused is not there (`not_found`), or is away
    /// from its workspace: minimized, hidden, on another Space (`unavailable`).
    pub(super) fn new(
        world: &World,
        tiling: &Tiling,
        token: u64,
        command: Command,
        effect: Effect,
    ) -> Self {
        let error = match (command, effect) {
            (Command::FocusWindow(id), Effect::None) => {
                let known = world.window(id).is_some()
                    && (tiling.workspace_of(id).is_some() || tiling.away_from(id).is_some());
                Some(if known {
                    (
                        ErrorCode::Unavailable,
                        format!("window {id} cannot be focused now"),
                    )
                } else {
                    (ErrorCode::NotFound, format!("no window {id}"))
                })
            }
            _ => None,
        };
        let effect = match effect {
            Effect::None => DispatchEffect::None,
            Effect::Focus(_) => DispatchEffect::Focus,
            Effect::FocusAndRelayout(_) => DispatchEffect::FocusAndRelayout,
            Effect::Relayout => DispatchEffect::Relayout,
            Effect::Switched(_) => DispatchEffect::Switched,
        };
        Self {
            token,
            effect,
            error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meguri_core::{Toggle, WindowId};

    fn ran(command: Command, effect: Effect) -> Action {
        Action::Command {
            command,
            subject: None,
            effect,
        }
    }

    #[test]
    fn a_waited_command_is_found_among_those_run_also_when_it_was_deferred() {
        let mut waits = Waits::default();
        let float = Command::Float(Toggle::Toggle);
        let pin = Command::Pin(Toggle::Toggle);
        waits.sent(None);
        waits.sent(Some(7));
        let mut told = Vec::new();
        // The first batch runs only the command sent before the waited one.
        waits.ran(
            &[Action::DisplaysSettled, ran(float, Effect::Relayout)],
            |t, c, e| told.push((t, c, e)),
        );
        assert!(told.is_empty());
        waits.sent(Some(8));
        waits.ran(
            &[ran(pin, Effect::None), ran(float, Effect::Relayout)],
            |t, c, e| told.push((t, c, e)),
        );
        assert_eq!(told, [(7, pin, Effect::None), (8, float, Effect::Relayout)]);
    }

    #[test]
    fn commands_dropped_are_never_waited_for() {
        let mut waits = Waits::default();
        waits.sent(Some(1));
        waits.dropped(1);
        waits.sent(Some(2));
        let mut told = Vec::new();
        waits.ran(
            &[ran(Command::Float(Toggle::On), Effect::None)],
            |t, _, _| told.push(t),
        );
        assert_eq!(told, [2]);
        assert!(waits.waiting.is_empty());
    }

    #[test]
    fn a_window_focused_that_is_not_there_is_not_found() {
        let (world, tiling) = (
            World::new(),
            Tiling::new(
                meguri_core::Scope::all([], meguri_core::Pid(1)),
                meguri_core::Settings::default(),
            ),
        );
        let d = Dispatched::new(
            &world,
            &tiling,
            3,
            Command::FocusWindow(WindowId(42)),
            Effect::None,
        );
        assert_eq!(d.token, 3);
        assert_eq!(d.effect, DispatchEffect::None);
        assert_eq!(d.error.map(|e| e.0), Some(ErrorCode::NotFound));
        let d = Dispatched::new(
            &world,
            &tiling,
            4,
            Command::FocusWindow(WindowId(42)),
            Effect::Focus(WindowId(42)),
        );
        assert_eq!((d.effect, d.error), (DispatchEffect::Focus, None));
        let d = Dispatched::new(&world, &tiling, 5, Command::Float(Toggle::On), Effect::None);
        assert_eq!(
            (d.effect, d.error),
            (DispatchEffect::None, None),
            "only a focus fails"
        );
    }
}
