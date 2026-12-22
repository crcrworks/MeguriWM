//! The config thread: running Lua for the key tap and the core, and reloading.

use super::keymap::Tap;
use super::lua::{Config, Host};
use super::{Overrides, Settings, locate, read, report, settings::resolve};
use crate::{
    core::{CoreEvent, Inbox, IpcFeed, IpcSink},
    decor::Hud,
    query::Snapshot,
    run::warn,
};
use meguri_core::{Command, Point};
use meguri_sys::{display::Hardware, input::Modifiers};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    process::Stdio,
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

pub enum Msg {
    Fire {
        generation: u64,
        index: usize,
    },
    Exec(String),
    Reload,
    Submap(String),
    /// From the IPC server: `""` or `"reset"` leaves the submap. Answered with
    /// [`IpcFeed::SubmapReply`] carrying `token`, an error for a submap the config
    /// does not have; on success after the [`IpcFeed::Submap`] it caused.
    SetSubmap {
        token: u64,
        name: String,
    },
    /// The IPC server started: the submap and the reloads are told to it.
    AttachIpc(IpcSink),
    /// What changed in a core batch (the config's `hl.on`).
    CoreEvent(CoreEvent),
    Report(String),
    Exit,
    /// The core started: commands go to it from now on.
    Attach(Arc<dyn Core + Send + Sync>),
    /// The core laid out the windows for the first time: what the queries read is
    /// there.
    Started,
}

/// What the config thread sends to the core: its [`Inbox`], or a stand-in in the
/// tests.
pub trait Core {
    fn command(&self, command: Command);
    fn configure(&self, settings: Settings);
    fn query(&self, reply: mpsc::Sender<Arc<Snapshot>>);
    fn quit(&self, code: i32);
}

impl Core for Inbox {
    fn command(&self, command: Command) {
        Inbox::command(self, command, None);
    }

    fn configure(&self, settings: Settings) {
        Inbox::configure(self, settings);
    }

    fn query(&self, reply: mpsc::Sender<Arc<Snapshot>>) {
        Inbox::query(self, reply);
    }

    fn quit(&self, code: i32) {
        Inbox::quit(self, code);
    }
}

pub struct Handle {
    pub settings: Settings,
    pub tap: Arc<Mutex<Tap>>,
    pub tx: mpsc::Sender<Msg>,
}

struct Thread {
    tx: mpsc::Sender<Msg>,
    tap: Arc<Mutex<Tap>>,
    inbox: RefCell<Option<Arc<dyn Core + Send + Sync>>>,
    /// Commands from before the core started.
    early: RefCell<Vec<Command>>,
    env: RefCell<Vec<(String, String)>>,
    rebind: Cell<bool>,
    reconfigure: Cell<bool>,
    hud: Arc<Hud>,
    ipc: RefCell<Option<IpcSink>>,
    socket: RefCell<Option<PathBuf>>,
}

impl Thread {
    fn tap(&self) -> std::sync::MutexGuard<'_, Tap> {
        self.tap.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Host for Thread {
    fn command(&self, command: Command) {
        match &*self.inbox.borrow() {
            Some(inbox) => inbox.command(command),
            None => self.early.borrow_mut().push(command),
        }
    }

    fn submap(&self) -> String {
        self.tap().submap.clone()
    }

    fn set_submap(&self, name: &str) -> Result<(), String> {
        self.tap().set_submap(name)?;
        let _ = self.tx.send(Msg::Submap(name.to_owned()));
        Ok(())
    }

    fn exit(&self) {
        let _ = self.tx.send(Msg::Exit);
    }

    fn reload(&self) {
        let _ = self.tx.send(Msg::Reload);
    }

    fn exec(&self, cmd: &str) -> Result<(), String> {
        exec(cmd, self.socket.borrow().as_deref(), &self.env.borrow())
    }

    fn set_env(&self, name: &str, value: &str) {
        let mut env = self.env.borrow_mut();
        env.retain(|(n, _)| n != name);
        env.push((name.to_owned(), value.to_owned()));
    }

    fn rebind(&self) {
        self.rebind.set(true);
    }

    fn reconfigure(&self) {
        self.reconfigure.set(true);
    }

    fn query(&self) -> Option<Arc<Snapshot>> {
        let inbox = self.inbox.borrow().clone()?;
        let (tx, rx) = mpsc::channel();
        inbox.query(tx);
        match rx.recv_timeout(QUERY_WAIT) {
            Ok(snapshot) => Some(snapshot),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                warn(format_args!(
                    "config: MeguriWM did not answer a query within {}ms; it reads as nothing",
                    QUERY_WAIT.as_millis()
                ));
                None
            }
            // The core is stopping.
            Err(mpsc::RecvTimeoutError::Disconnected) => None,
        }
    }

    fn cursor(&self) -> Option<Point> {
        meguri_sys::input::pointer().map(|p| Point { x: p.x, y: p.y })
    }

    fn hardware(&self, display: u32) -> Hardware {
        meguri_sys::display::hardware(display)
    }

    fn hud(&self) -> Arc<Hud> {
        self.hud.clone()
    }
}

/// How long a query waits for the core, which answers at the end of the batch it
/// is in (a few milliseconds).
const QUERY_WAIT: Duration = Duration::from_millis(250);

/// `socket` goes first, so that the config's `hl.env` can still set another.
fn exec(cmd: &str, socket: Option<&Path>, env: &[(String, String)]) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new("/bin/sh");
    command.arg("-c").arg(cmd);
    if let Some(socket) = socket {
        command.env(meguri_ipc::SOCKET_ENV, socket);
    }
    let mut child = command
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| e.to_string())?;
    thread::Builder::new()
        .name("meguri-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

struct Loaded {
    config: Config,
    generation: u64,
    settings: Settings,
    /// The files of the config written: the main one and those it loaded with
    /// `require`, also when the built-in config stands in for it.
    files: Vec<PathBuf>,
    /// What was wrong with the config the user wrote, also when the built-in
    /// one stands in for it.
    errors: Vec<String>,
    /// The built-in config stands in for the user's.
    fell_back: bool,
}

struct Runner {
    path: Option<PathBuf>,
    dir: PathBuf,
    overrides: Overrides,
    host: Rc<Thread>,
    watch: Option<super::watch::Watch>,
    generation: u64,
}

impl Runner {
    /// Loads the config, falling back to the built-in one when it has errors and
    /// no binding at all (so the keys still work), or, with `fall_back`, when it
    /// cannot be read or does not parse. `Err` for that otherwise.
    fn load(&mut self, fall_back: bool) -> Result<Loaded, String> {
        let host: Rc<dyn Host> = self.host.clone();
        // A syntax error names the file and line itself.
        let loaded = read(self.path.as_deref(), &self.dir)
            .and_then(|source| Config::load(&source, host.clone()));
        let (mut config, mut errors, mut deprecated) = match loaded {
            Ok(config) => {
                let (errors, deprecated) = (config.errors(), config.deprecated());
                (Some(config), errors, deprecated)
            }
            Err(e) if fall_back => (None, vec![e], Vec::new()),
            Err(e) => return Err(e),
        };
        self.generation += 1;
        let mut files: Vec<PathBuf> = self.path.iter().cloned().collect();
        for p in config.as_ref().map(Config::paths).unwrap_or_default() {
            if !files.contains(&p) {
                files.push(p);
            }
        }
        let bound = config.as_ref().is_some_and(|c| {
            !c.keymap(self.generation, Modifiers::OPTION)
                .binds
                .is_empty()
        });
        let mut fell_back = false;
        let mut own_errors = None;
        if !errors.is_empty() && !bound {
            let notices = config
                .as_ref()
                .map(|c| resolve(c, self.overrides).1)
                .unwrap_or_default();
            report(&errors, &notices, &deprecated);
            warn(format_args!(
                "config: it has errors and no binding; using the built-in config until it is fixed"
            ));
            let fallback = read(None, &self.dir)?;
            let built_in =
                Config::load(&fallback, host).map_err(|e| format!("built-in config: {e}"))?;
            own_errors = Some(std::mem::replace(&mut errors, built_in.errors()));
            deprecated = Vec::new();
            config = Some(built_in);
            fell_back = true;
        }
        let config = config.expect("a config or the built-in one");
        let (settings, notices) = resolve(&config, self.overrides);
        report(&errors, &notices, &deprecated);
        // The user's errors are what a reload reports, not the built-in config's.
        let errors = own_errors.unwrap_or(errors);
        Ok(Loaded {
            config,
            generation: self.generation,
            settings,
            files,
            errors,
            fell_back,
        })
    }

    fn install(&self, loaded: &Loaded) {
        self.publish(loaded);
        self.watch(loaded);
    }

    fn watch(&self, loaded: &Loaded) {
        if let Some(watch) = &self.watch {
            // When the built-in config stands in for a broken one, the broken one's
            // files are watched: fixing them reloads.
            watch.set(if loaded.settings.autoreload {
                loaded.files.clone()
            } else {
                Vec::new()
            });
        }
    }

    /// Takes what Lua set after the load. The settings the core is told about only
    /// change when the config does in what MeguriWM reads.
    fn reconfigure(&self, loaded: &mut Loaded, first: &Settings) {
        let new = resolve(&loaded.config, self.overrides).0;
        if new == loaded.settings {
            return;
        }
        restart_notes(first, &loaded.settings, &new);
        let (sup, autoreload) = (
            new.sup != loaded.settings.sup,
            new.autoreload != loaded.settings.autoreload,
        );
        loaded.settings = new;
        if sup {
            self.host.rebind.set(true);
        }
        if autoreload {
            self.watch(loaded);
        }
        if let Some(inbox) = &*self.host.inbox.borrow() {
            inbox.configure(loaded.settings.clone());
        }
    }

    fn publish(&self, loaded: &Loaded) {
        let keymap = loaded.config.keymap(loaded.generation, loaded.settings.sup);
        let changed = {
            let mut tap = self.host.tap();
            let before = tap.submap.clone();
            tap.replace(Arc::new(keymap));
            before != tap.submap
        };
        if changed {
            let _ = self.host.tx.send(Msg::Submap(String::new()));
        }
        self.host.rebind.set(false);
    }

    fn reload(&mut self, current: &mut Loaded, first: &Settings) {
        current.config.emit("config.unload", ());
        let (errors, fell_back) = match self.load(false) {
            Ok(new) => {
                restart_notes(first, &current.settings, &new.settings);
                *current = new;
                self.install(current);
                if let Some(inbox) = &*self.host.inbox.borrow() {
                    inbox.configure(current.settings.clone());
                }
                (current.errors.clone(), current.fell_back)
            }
            // The files watched stay as the config kept has them (the watch opens a
            // file replaced again by itself).
            Err(e) => {
                warn(format_args!("config: {e}"));
                warn(format_args!("config: keeping the config loaded before"));
                (vec![e], false)
            }
        };
        current.config.emit("config.reloaded", ());
        if let Some(ipc) = &*self.host.ipc.borrow() {
            ipc.send(IpcFeed::ConfigReloaded {
                ok: errors.is_empty() && !fell_back,
                errors,
            });
        }
    }
}

/// Warns of what `new` changes from `before` that waits for a restart.
fn restart_notes(first: &Settings, before: &Settings, new: &Settings) {
    let later = restart_later(first, before, new);
    if !later.is_empty() {
        warn(format_args!(
            "config: {} take effect once MeguriWM restarts",
            later.join(" and ")
        ));
    }
}

/// What `new` changes from `before` that waits for a restart: what the core
/// started with (`first`) is what it keeps, so a value warned of once is not again.
fn restart_later(first: &Settings, before: &Settings, new: &Settings) -> Vec<&'static str> {
    let mut later = Vec::new();
    let width = |s: &Settings| s.border.map(|b| b.width);
    if width(first) != width(new) && width(before) != width(new) {
        later.push("general.border_size");
    }
    // Turning them off goes at once ([`crate::core`]'s `configure`).
    if first.animation.is_none() && new.animation.is_some() && before.animation.is_none() {
        later.push("turning animations on");
    }
    later
}

/// Returns once the first load is done, with its settings.
/// `hud`: where `hl.notification.create` puts its notifications. `socket`: the
/// IPC server's, given as `MEGURIWM_SOCKET` to what `exec` starts, already
/// during the first load.
pub fn start(
    explicit: Option<PathBuf>,
    overrides: Overrides,
    hud: Arc<Hud>,
    socket: Option<PathBuf>,
) -> Result<Handle, String> {
    let (path, dir) = locate(explicit)?;
    match &path {
        Some(p) => eprintln!("meguriwm: config: {}", p.display()),
        None => eprintln!(
            "meguriwm: config: built-in (no {})",
            dir.join("meguriwm.lua").display()
        ),
    }
    let (tx, rx) = mpsc::channel();
    let tap = Arc::new(Mutex::new(Tap::default()));
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let thread_tx = tx.clone();
    let thread_tap = tap.clone();
    thread::Builder::new()
        .name("meguri-config".into())
        .spawn(move || {
            let host = Rc::new(Thread {
                tx: thread_tx.clone(),
                tap: thread_tap,
                inbox: RefCell::new(None),
                early: RefCell::new(Vec::new()),
                env: RefCell::new(Vec::new()),
                rebind: Cell::new(false),
                reconfigure: Cell::new(false),
                hud,
                ipc: RefCell::new(None),
                socket: RefCell::new(socket),
            });
            let watch_tx = thread_tx.clone();
            let watch = match super::watch::Watch::spawn(move || {
                let _ = watch_tx.send(Msg::Reload);
            }) {
                Ok(w) => Some(w),
                Err(e) => {
                    warn(format_args!("config: no automatic reload: {e}"));
                    None
                }
            };
            let mut runner = Runner {
                path,
                dir,
                overrides,
                host,
                watch,
                generation: 0,
            };
            let mut loaded = match runner.load(true) {
                Ok(l) => l,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            runner.install(&loaded);
            let first = loaded.settings.clone();
            if ready_tx.send(Ok(first.clone())).is_err() {
                return;
            }
            loaded.config.emit("config.reloaded", ());
            run(&mut runner, &mut loaded, &first, &rx);
        })
        .map_err(|e| format!("config thread: {e}"))?;
    let settings = ready_rx
        .recv()
        .map_err(|_| "the config thread exited while loading".to_owned())??;
    Ok(Handle { settings, tap, tx })
}

fn next(loaded: &Loaded, rx: &mpsc::Receiver<Msg>) -> Result<Option<Msg>, ()> {
    match loaded.config.next_timer() {
        Some(due) => match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(m) => Ok(Some(m)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(()),
        },
        None => rx.recv().map(Some).map_err(|_| ()),
    }
}

fn run(runner: &mut Runner, loaded: &mut Loaded, first: &Settings, rx: &mpsc::Receiver<Msg>) {
    let mut pending = None;
    // `hyprland.start` fires once the core is attached and has laid out, in
    // whichever order they come.
    let (mut attached, mut laid_out) = (false, false);
    // What the core reported before it was attached waits for it: the handlers
    // query it.
    let mut early_events = Vec::new();
    loop {
        let msg = match pending.take() {
            Some(m) => Some(m),
            None => match next(loaded, rx) {
                Ok(m) => m,
                Err(()) => return,
            },
        };
        match msg {
            None => loaded.config.run_timers(Instant::now()),
            Some(Msg::Fire { generation, index }) => {
                if generation == loaded.generation {
                    loaded.config.fire(index);
                }
            }
            Some(Msg::Exec(cmd)) => {
                if cmd.is_empty() {
                    warn(format_args!("config: exec_cmd: Invalid process string"));
                } else if let Err(e) = exec(
                    &cmd,
                    runner.host.socket.borrow().as_deref(),
                    &runner.host.env.borrow(),
                ) {
                    warn(format_args!(
                        "config: exec_cmd: failed to start {cmd:?}: {e}"
                    ));
                }
            }
            Some(Msg::Reload) => {
                // Changes that came together reload once; what came after them waits.
                loop {
                    match rx.try_recv() {
                        Ok(Msg::Reload) => {}
                        Ok(m) => {
                            pending = Some(m);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                runner.reload(loaded, first);
            }
            Some(Msg::Submap(name)) => {
                loaded.config.emit("keybinds.submap", name.as_str());
                if let Some(ipc) = &*runner.host.ipc.borrow() {
                    ipc.send(IpcFeed::Submap(name));
                }
            }
            Some(Msg::SetSubmap { token, name }) => {
                let name = if name == "reset" { "" } else { name.as_str() };
                // Told here rather than through `Msg::Submap`, so that the IPC
                // server sees the submap change before the answer.
                let result = runner.host.tap().set_submap(name);
                if result.is_ok() {
                    loaded.config.emit("keybinds.submap", name);
                }
                if let Some(ipc) = &*runner.host.ipc.borrow() {
                    if result.is_ok() {
                        ipc.send(IpcFeed::Submap(name.to_owned()));
                    }
                    ipc.send(IpcFeed::SubmapReply { token, result });
                }
            }
            Some(Msg::AttachIpc(ipc)) => *runner.host.ipc.borrow_mut() = Some(ipc),
            Some(Msg::CoreEvent(event)) if !attached => early_events.push(event),
            Some(Msg::CoreEvent(event)) => loaded.config.core_event(event),
            Some(Msg::Report(message)) => warn(format_args!("config: {message}")),
            Some(Msg::Exit) => {
                loaded.config.emit("config.unload", ());
                loaded.config.emit("hyprland.shutdown", ());
                match &*runner.host.inbox.borrow() {
                    Some(inbox) => inbox.quit(0),
                    None => crate::run::exit(0),
                }
            }
            Some(Msg::Attach(inbox)) => {
                // The core started with the first settings: a reload since then
                // has not reached it.
                if loaded.settings != *first {
                    inbox.configure(loaded.settings.clone());
                }
                for command in runner.host.early.borrow_mut().drain(..) {
                    inbox.command(command);
                }
                *runner.host.inbox.borrow_mut() = Some(inbox);
                attached = true;
                if laid_out {
                    loaded.config.emit("hyprland.start", ());
                }
                for event in early_events.drain(..) {
                    loaded.config.core_event(event);
                }
            }
            Some(Msg::Started) => {
                laid_out = true;
                if attached {
                    loaded.config.emit("hyprland.start", ());
                }
            }
        }
        // First: a different modifier rebinds the keys.
        if runner.host.reconfigure.take() {
            // The notices were reported with the load.
            runner.reconfigure(loaded, first);
        }
        if runner.host.rebind.get() {
            runner.publish(loaded);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A runner for `source` in a directory of its own, named after `name`.
    fn runner(name: &str, source: &str) -> (PathBuf, Rc<Thread>, Runner) {
        let (dir, host, runner, _mail) = runner_with_mail(name, source);
        (dir, host, runner)
    }

    /// With what the config thread sends itself.
    fn runner_with_mail(
        name: &str,
        source: &str,
    ) -> (PathBuf, Rc<Thread>, Runner, mpsc::Receiver<Msg>) {
        let dir = std::env::temp_dir().join(format!("meguriwm-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meguriwm.lua");
        std::fs::write(&path, source).unwrap();
        let (tx, mail) = mpsc::channel();
        let host = Rc::new(Thread {
            tx,
            tap: Arc::new(Mutex::new(Tap::default())),
            inbox: RefCell::new(None),
            early: RefCell::new(Vec::new()),
            env: RefCell::new(Vec::new()),
            rebind: Cell::new(false),
            reconfigure: Cell::new(false),
            hud: Arc::new(Hud::new()),
            ipc: RefCell::new(None),
            socket: RefCell::new(None),
        });
        let runner = Runner {
            path: Some(path),
            dir: dir.clone(),
            overrides: Overrides::default(),
            host: host.clone(),
            watch: None,
            generation: 0,
        };
        (dir, host, runner, mail)
    }

    /// Records what the config thread sends to the core.
    #[derive(Default)]
    struct FakeCore {
        configured: Mutex<Vec<Settings>>,
        queries: Mutex<usize>,
    }

    impl Core for FakeCore {
        fn command(&self, _: Command) {}

        fn configure(&self, settings: Settings) {
            self.configured.lock().unwrap().push(settings);
        }

        // The reply is dropped: the query reads as nothing at once.
        fn query(&self, _: mpsc::Sender<Arc<Snapshot>>) {
            *self.queries.lock().unwrap() += 1;
        }

        fn quit(&self, _: i32) {}
    }

    fn info(id: meguri_core::WindowId) -> crate::query::WindowInfo {
        crate::query::WindowInfo {
            id,
            pid: meguri_core::Pid(1),
            class: String::new(),
            title: String::new(),
            frame: meguri_core::Rect::new(0.0, 0.0, 100.0, 100.0),
            workspace: None,
            monitor: None,
            floating: false,
            pinned: false,
            mapped: true,
            offscreen: false,
            fullscreen: false,
            layout: None,
            group: None,
            group_denied: false,
        }
    }

    /// Runs `msgs` through [`run`] until they are all handled.
    fn run_all(runner: &mut Runner, loaded: &mut Loaded, first: &Settings, msgs: Vec<Msg>) {
        let (tx, rx) = mpsc::channel();
        for msg in msgs {
            tx.send(msg).unwrap();
        }
        drop(tx);
        run(runner, loaded, first, &rx);
    }

    #[test]
    fn config_set_after_the_load_changes_the_settings_and_the_modifier() {
        let (dir, host, mut runner) = runner("reconfigure", "hl.bind('SUPER + h', hl.dsp.no_op())");
        let mut loaded = runner.load(false).unwrap();
        runner.install(&loaded);
        let first = loaded.settings.clone();
        let mods = || host.tap().keymap.binds[0].mods;
        assert_eq!(mods(), Modifiers::OPTION);
        // What MeguriWM does not read leaves the settings as they are.
        loaded
            .config
            .eval("hl.config({ decoration = { dim_strength = 0.3 } })")
            .unwrap();
        assert!(host.reconfigure.take());
        runner.reconfigure(&mut loaded, &first);
        assert_eq!(loaded.settings, first);
        assert!(!host.rebind.get());
        loaded
            .config
            .eval("hl.config({ input = { follow_mouse = 0 }, meguriwm = { super = 'command' } })")
            .unwrap();
        assert!(host.reconfigure.take());
        runner.reconfigure(&mut loaded, &first);
        assert_ne!(loaded.settings.follow, first.follow);
        assert_eq!(loaded.settings.sup, Modifiers::COMMAND);
        assert!(host.rebind.get(), "a different modifier rebinds the keys");
        runner.publish(&loaded);
        assert_eq!(mods(), Modifiers::COMMAND);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn changed_files_reload_and_broken_or_deleted_ones_keep_the_last_config() {
        let dir = std::env::temp_dir().join(format!("meguriwm-reload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meguriwm.lua");
        let module = dir.join("binds.lua");
        let bind = |key| format!("hl.bind('SUPER + {key}', hl.dsp.no_op())\n");
        std::fs::write(&path, "require('binds')").unwrap();
        std::fs::write(&module, "hl.bind(").unwrap();
        let handle = start(
            Some(path.clone()),
            Overrides::default(),
            Arc::new(Hud::new()),
            None,
        )
        .unwrap();
        let binds = || handle.tap.lock().unwrap().keymap.binds.len();
        let generation = || handle.tap.lock().unwrap().keymap.generation;
        let wait_for = |what: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(5);
            while !what() && Instant::now() < until {
                thread::sleep(Duration::from_millis(20));
            }
            what()
        };
        assert!(binds() > 2, "a broken first load runs the built-in config");
        std::fs::write(&module, bind("h")).unwrap();
        assert!(
            wait_for(&|| binds() == 1),
            "fixing the module did not reload"
        );
        std::fs::write(&path, format!("require('binds')\n{}", bind("j"))).unwrap();
        assert!(wait_for(&|| binds() == 2), "not reloaded");
        let loaded = generation();
        std::fs::write(&path, "hl.bind(").unwrap();
        handle.tx.send(Msg::Reload).unwrap();
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            (binds(), generation()),
            (2, loaded),
            "a broken file keeps the config"
        );
        std::fs::remove_file(&path).unwrap();
        thread::sleep(Duration::from_millis(300));
        assert_eq!(binds(), 2, "a missing file keeps the config");
        std::fs::write(&path, bind("k")).unwrap();
        assert!(
            wait_for(&|| binds() == 1 && generation() > loaded),
            "the file made again did not reload"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_set_by_a_binding_reaches_the_core() {
        let (dir, _host, mut runner) = runner(
            "reconfigure-core",
            "hl.bind('SUPER + h', function() hl.config({ input = { follow_mouse = 0 } }) end)",
        );
        let mut loaded = runner.load(false).unwrap();
        runner.install(&loaded);
        let first = loaded.settings.clone();
        let core = Arc::new(FakeCore::default());
        let fire = Msg::Fire {
            generation: loaded.generation,
            index: 0,
        };
        run_all(
            &mut runner,
            &mut loaded,
            &first,
            vec![Msg::Attach(core.clone()), fire],
        );
        let configured = core.configured.lock().unwrap();
        assert_eq!(*configured, vec![loaded.settings.clone()]);
        assert_ne!(configured[0].follow, first.follow);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn core_events_from_before_the_attach_reach_the_config_once_it_can_query() {
        let (dir, _host, mut runner) = runner(
            "early-events",
            r#"
            seen = {}
            hl.on("window.open", function()
                hl.get_windows()
                table.insert(seen, "open")
            end)
            hl.on("window.pin", function()
                hl.get_windows()
                table.insert(seen, "pin")
            end)
            "#,
        );
        let mut loaded = runner.load(false).unwrap();
        runner.install(&loaded);
        let first = loaded.settings.clone();
        let core = Arc::new(FakeCore::default());
        let id = meguri_core::WindowId(1);
        run_all(
            &mut runner,
            &mut loaded,
            &first,
            vec![
                Msg::CoreEvent(CoreEvent::WindowOpen(info(id))),
                Msg::CoreEvent(CoreEvent::WindowPin(id, true)),
                Msg::Attach(core.clone()),
            ],
        );
        assert_eq!(
            *core.queries.lock().unwrap(),
            2,
            "each handler queried the core"
        );
        loaded
            .config
            .eval(r#"assert(table.concat(seen, " ") == "open pin", "in the order they came")"#)
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn ipc() -> (IpcSink, mpsc::Receiver<IpcFeed>) {
        let (tx, rx) = mpsc::channel();
        (IpcSink::new(tx, Arc::new(|| {})), rx)
    }

    #[test]
    fn the_ipc_server_sets_the_submap_and_is_told_of_it() {
        let (dir, host, mut runner, mail) = runner_with_mail(
            "ipc-submap",
            r#"
            hl.define_submap("resize", function()
                hl.bind("Escape", hl.dsp.submap("reset"))
            end)
            "#,
        );
        let mut loaded = runner.load(false).unwrap();
        runner.install(&loaded);
        let first = loaded.settings.clone();
        let (sink, feed) = ipc();
        let set = |token: u64, name: &str| Msg::SetSubmap {
            token,
            name: name.into(),
        };
        let mut handle = |msgs: Vec<Msg>| run_all(&mut runner, &mut loaded, &first, msgs);
        handle(vec![Msg::AttachIpc(sink), set(1, "resize"), set(2, "nope")]);
        // The change goes first, then its answer.
        assert_eq!(feed.try_recv().unwrap(), IpcFeed::Submap("resize".into()));
        assert_eq!(
            feed.try_recv().unwrap(),
            IpcFeed::SubmapReply {
                token: 1,
                result: Ok(())
            }
        );
        let IpcFeed::SubmapReply {
            token: 2,
            result: Err(_),
        } = feed.try_recv().unwrap()
        else {
            panic!("no such submap");
        };
        assert_eq!(host.tap().submap, "resize");
        handle(vec![set(3, "reset")]);
        assert_eq!(host.tap().submap, "");
        assert_eq!(feed.try_recv().unwrap(), IpcFeed::Submap(String::new()));
        assert_eq!(
            feed.try_recv().unwrap(),
            IpcFeed::SubmapReply {
                token: 3,
                result: Ok(())
            }
        );
        assert!(
            mail.try_iter().all(|m| !matches!(m, Msg::Submap(_))),
            "told once, not again through the config thread's own mail"
        );
        assert!(feed.try_recv().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reloads_are_told_to_the_ipc_server_with_their_errors() {
        let (dir, host, mut runner) = runner("ipc-reload", "hl.bind('SUPER + h', hl.dsp.no_op())");
        let path = runner.path.clone().unwrap();
        let mut loaded = runner.load(false).unwrap();
        runner.install(&loaded);
        let first = loaded.settings.clone();
        let (sink, feed) = ipc();
        *host.ipc.borrow_mut() = Some(sink);
        runner.reload(&mut loaded, &first);
        assert_eq!(
            feed.try_recv().unwrap(),
            IpcFeed::ConfigReloaded {
                ok: true,
                errors: Vec::new()
            }
        );
        std::fs::write(&path, "hl.bind(").unwrap();
        runner.reload(&mut loaded, &first);
        let IpcFeed::ConfigReloaded { ok, errors } = feed.try_recv().unwrap() else {
            panic!("not a reload");
        };
        assert!(!ok);
        assert_eq!(errors.len(), 1, "{errors:?}");
        // Errors and no binding: the built-in config stands in, and the reload
        // still reports what was wrong with the user's.
        std::fs::write(&path, "error('meguri-fell-back')").unwrap();
        runner.reload(&mut loaded, &first);
        let IpcFeed::ConfigReloaded { ok, errors } = feed.try_recv().unwrap() else {
            panic!("not a reload");
        };
        assert!(loaded.fell_back);
        assert!(!ok);
        assert!(
            errors.iter().any(|e| e.contains("meguri-fell-back")),
            "{errors:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_exec_starts_is_given_the_socket_unless_the_config_sets_another() {
        let dir = std::env::temp_dir().join(format!("meguriwm-exec-socket-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("ipc.sock");
        let read = |name: &str, env: &[(String, String)]| {
            let out = dir.join(name);
            let cmd = format!("printf %s \"$MEGURIWM_SOCKET\" > '{}'", out.display());
            exec(&cmd, Some(&socket), env).unwrap();
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(text) = std::fs::read_to_string(&out)
                    && !text.is_empty()
                {
                    return text;
                }
                assert!(Instant::now() < until, "{name} was not written");
                thread::sleep(Duration::from_millis(10));
            }
        };
        assert_eq!(read("given", &[]), socket.display().to_string());
        let mine = [("MEGURIWM_SOCKET".to_owned(), "/tmp/mine.sock".to_owned())];
        assert_eq!(read("overridden", &mine), "/tmp/mine.sock");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_the_first_load_execs_is_already_given_the_socket() {
        let dir = std::env::temp_dir().join(format!("meguriwm-first-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("ipc.sock");
        let out = dir.join("socket.txt");
        let path = dir.join("meguriwm.lua");
        std::fs::write(
            &path,
            format!(
                "hl.bind('SUPER + h', hl.dsp.no_op())\n\
                 hl.exec_cmd([[printf %s \"$MEGURIWM_SOCKET\" > '{}']])\n",
                out.display()
            ),
        )
        .unwrap();
        let _handle = start(
            Some(path),
            Overrides::default(),
            Arc::new(Hud::new()),
            Some(socket.clone()),
        )
        .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let text = loop {
            if let Ok(text) = std::fs::read_to_string(&out)
                && !text.is_empty()
            {
                break text;
            }
            assert!(Instant::now() < until, "the exec did not run");
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(text, socket.display().to_string());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn turning_autoreload_off_and_on_at_run_time_stops_and_starts_the_watch() {
        let (dir, host, mut runner) = runner("autoreload", "");
        let path = runner.path.clone().unwrap();
        let (changed_tx, changed) = mpsc::channel();
        runner.watch = Some(
            super::super::watch::Watch::spawn(move || {
                let _ = changed_tx.send(());
            })
            .unwrap(),
        );
        let mut loaded = runner.load(false).unwrap();
        runner.install(&loaded);
        let first = loaded.settings.clone();
        // Waits out the quiet time of the watch, then tells whether it fired.
        let touched = |n: u32| {
            std::fs::write(&path, format!("-- {n}")).unwrap();
            let fired = changed.recv_timeout(Duration::from_secs(2)).is_ok();
            while changed.recv_timeout(Duration::from_millis(300)).is_ok() {}
            fired
        };
        assert!(touched(1), "watched after the load");
        let set = |loaded: &Loaded, disabled: bool| {
            loaded
                .config
                .eval(&format!(
                    "hl.config({{ misc = {{ disable_autoreload = {disabled} }} }})"
                ))
                .unwrap();
            assert!(host.reconfigure.take());
        };
        set(&loaded, true);
        runner.reconfigure(&mut loaded, &first);
        assert!(!loaded.settings.autoreload);
        assert!(!touched(2), "still watched with autoreload off");
        set(&loaded, false);
        runner.reconfigure(&mut loaded, &first);
        assert!(loaded.settings.autoreload);
        assert!(touched(3), "not watched again with autoreload on");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_curve_changed_at_run_time_changes_the_animation() {
        let (dir, host, mut runner) = runner(
            "curve",
            r#"
            hl.curve("mine", { type = "bezier", points = { { 0, 0 }, { 1, 1 } } })
            hl.animation({ leaf = "windowsMove", enabled = true, speed = 3, bezier = "mine" })
            "#,
        );
        let mut loaded = runner.load(false).unwrap();
        runner.install(&loaded);
        let first = loaded.settings.clone();
        assert!(first.animation.is_some());
        loaded
            .config
            .eval(r#"hl.curve("mine", { type = "bezier", points = { { 0.2, 0.9 }, { 0.1, 1 } } })"#)
            .unwrap();
        assert!(host.reconfigure.take());
        runner.reconfigure(&mut loaded, &first);
        let animation = loaded.settings.animation.unwrap();
        assert_ne!(Some(animation), first.animation);
        assert_eq!(animation.duration, first.animation.unwrap().duration);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_waits_for_a_restart_is_warned_of_once_per_new_value() {
        let (dir, _host, mut runner) = runner("restart", "");
        let first = runner.load(false).unwrap().settings;
        std::fs::remove_dir_all(&dir).unwrap();
        let with_width = |width: f64| {
            let mut s = first.clone();
            s.border.as_mut().unwrap().width = width;
            s
        };
        let width = first.border.unwrap().width;
        let (wide, wider) = (with_width(width + 1.0), with_width(width + 2.0));
        assert_eq!(
            restart_later(&first, &first, &wide),
            ["general.border_size"]
        );
        assert!(
            restart_later(&first, &wide, &wide).is_empty(),
            "the same value again"
        );
        assert_eq!(
            restart_later(&first, &wide, &wider),
            ["general.border_size"]
        );
        assert!(
            restart_later(&first, &wide, &first).is_empty(),
            "back to the first"
        );
        // A reload that keeps the value is not warned of again.
        assert!(restart_later(&first, &wider, &wider).is_empty());
        let off = Settings {
            animation: None,
            ..first.clone()
        };
        let on = || first.clone();
        assert_eq!(restart_later(&off, &off, &on()), ["turning animations on"]);
        assert!(restart_later(&off, &on(), &on()).is_empty());
        assert!(
            restart_later(&first, &first, &off).is_empty(),
            "turning them off goes at once"
        );
    }
}
