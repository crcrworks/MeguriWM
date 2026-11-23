//! The Lua 5.5 config runtime (`docs/design/bar.md` §2.2, §6).
//!
//! One `meguribar-lua` thread owns the Lua state. Everything reaches it as a
//! [`LuaMsg`] on one channel; between messages it sleeps until the next
//! `bar.timer` deadline. What it produces leaves through a [`RuntimeHost`], so
//! nothing here knows about AppKit, sockets or providers.

mod api;
mod node;
mod runtime;
mod watch;

#[cfg(test)]
mod tests;

use std::{
    collections::HashSet,
    path::Path,
    rc::Rc,
    sync::mpsc::{self, RecvTimeoutError, Sender, TryRecvError},
    thread::{self, JoinHandle},
    time::Instant,
};

pub use api::WidgetHandle;
pub use runtime::{
    Engine, Limits, MAX_WIDGET_ERRORS, local_clock, message, pattern_matches, providers_for,
};
pub use watch::{CONFIG_ENV, ConfigSource, ConfigWatch, QUIET, resolve_config_path, resolve_with};

use crate::model::{
    BarSnapshot, ExecRequest, ExecResult, InputEvent, MonitorInfo, ProviderEvent, ProviderKind,
    StatsIntervals, WmCommand, WmUpdate,
};

/// The built-in config, run when no user config exists.
pub const DEFAULT_CONFIG: &str = include_str!("default.lua");

/// What the runtime drives: the renderer, MeguriWM, providers and `bar.exec`.
pub trait RuntimeHost: Send + 'static {
    fn push_snapshot(&self, snapshot: BarSnapshot);
    fn send_wm(&self, cmd: WmCommand);
    fn set_providers(&self, active: HashSet<ProviderKind>);
    /// Sent before `set_providers` whenever `bar.config`'s `intervals` change.
    fn set_stats_intervals(&self, intervals: StatsIntervals);
    fn submit_exec(&self, req: ExecRequest);
    fn cancel_all_exec(&self);
    fn format_time(&self, unix: i64, pattern: &str) -> String;
    fn audio_toggle_mute(&self);
    fn audio_step(&self, delta: i32);
    fn audio_set_percent(&self, percent: u32);
    fn log_warn(&self, msg: &str);
    fn log_error(&self, msg: &str);
}

/// Messages into the `meguribar-lua` thread.
#[derive(Debug, Clone, PartialEq)]
pub enum LuaMsg {
    SetMonitors(Vec<MonitorInfo>),
    WmUpdate(WmUpdate),
    ProviderEvent(ProviderEvent),
    Input(InputEvent),
    ExecResult(ExecResult),
    Reload,
    Shutdown,
}

#[derive(Debug, Clone)]
pub struct RuntimeOptions {
    /// Reload on saves of the config and what it requires.
    pub watch: bool,
    pub limits: Limits,
    /// Displays known at start; later ones come as [`LuaMsg::SetMonitors`].
    pub monitors: Vec<MonitorInfo>,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            watch: true,
            limits: Limits::default(),
            monitors: Vec::new(),
        }
    }
}

/// The running `meguribar-lua` thread. Dropping it shuts the thread down.
pub struct LuaRuntime {
    tx: Sender<LuaMsg>,
    thread: Option<JoinHandle<()>>,
}

impl LuaRuntime {
    pub fn start<H: RuntimeHost>(
        source: ConfigSource,
        host: H,
        options: RuntimeOptions,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<LuaMsg>();
        let reload = tx.clone();
        let thread = thread::Builder::new()
            .name("meguribar-lua".into())
            .spawn(move || {
                let host: Rc<dyn RuntimeHost> = Rc::new(host);
                let mut engine =
                    Engine::new(source, host.clone(), options.limits, options.monitors);
                if options.watch {
                    match ConfigWatch::spawn(move || {
                        let _ = reload.send(LuaMsg::Reload);
                    }) {
                        Ok(w) => engine.set_watch(w),
                        Err(e) => host.log_warn(&format!("config watch: {e}")),
                    }
                }
                run(&mut engine, &rx);
            })?;
        Ok(Self {
            tx,
            thread: Some(thread),
        })
    }

    pub fn sender(&self) -> Sender<LuaMsg> {
        self.tx.clone()
    }

    pub fn send(&self, msg: LuaMsg) {
        let _ = self.tx.send(msg);
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.tx.send(LuaMsg::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for LuaRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Waits for a message or the next timer, takes whatever else is already
/// queued as the same batch, and renders once for the lot. While a long
/// `bar.emit` chain is still going it does not wait, but still takes the
/// messages queued between two flushes.
fn run(engine: &mut Engine, rx: &mpsc::Receiver<LuaMsg>) {
    let mut pending = engine.has_pending_work();
    loop {
        let first = if pending {
            match rx.try_recv() {
                Ok(m) => Some(m),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            }
        } else {
            match engine.next_deadline() {
                Some(at) => {
                    let wait = at.saturating_duration_since(Instant::now());
                    match rx.recv_timeout(wait) {
                        Ok(m) => Some(m),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                None => match rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => return,
                },
            }
        };
        if let Some(m) = first {
            if !engine.apply(m) {
                return;
            }
            while let Ok(m) = rx.try_recv() {
                if !engine.apply(m) {
                    return;
                }
            }
        }
        engine.fire_timers(Instant::now());
        pending = engine.flush();
    }
}

/// `meguribar config check`: loads the config and renders every widget once
/// without running any effect it asks for.
pub fn check_config(cli_path: Option<&Path>) -> Result<(), String> {
    let source = resolve_config_path(cli_path)?;
    runtime::check_source(&source, Rc::new(NullHost))
        .map_err(|e| format!("{}: {e}", source.describe()))
}

/// A host that does nothing, for checks.
pub struct NullHost;

impl RuntimeHost for NullHost {
    fn push_snapshot(&self, _: BarSnapshot) {}
    fn send_wm(&self, _: WmCommand) {}
    fn set_providers(&self, _: HashSet<ProviderKind>) {}
    fn set_stats_intervals(&self, _: StatsIntervals) {}
    fn submit_exec(&self, _: ExecRequest) {}
    fn cancel_all_exec(&self) {}
    fn format_time(&self, unix: i64, _: &str) -> String {
        let c = local_clock(unix);
        format!("{:02}:{:02}", c.hour, c.minute)
    }
    fn audio_toggle_mute(&self) {}
    fn audio_step(&self, _: i32) {}
    fn audio_set_percent(&self, _: u32) {}
    fn log_warn(&self, msg: &str) {
        eprintln!("meguribar: warning: {msg}");
    }
    fn log_error(&self, msg: &str) {
        eprintln!("meguribar: error: {msg}");
    }
}
