//! The config thread: running Lua for the key tap and the core, and reloading.

use super::keymap::Tap;
use super::lua::{Config, Host};
use super::{Overrides, Settings, locate, read, report, settings::resolve};
use crate::{core::Inbox, query::Snapshot, run::warn};
use meguri_core::{Command, Monitor, Point};
use meguri_sys::{display::Hardware, input::Modifiers};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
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
    /// A different monitor has focus at the end of a core batch.
    MonitorFocused(Monitor),
    Report(String),
    Exit,
    /// The core started: commands go to it from now on.
    Attach(Arc<Inbox>),
    /// The core laid out the windows for the first time: what the queries read is
    /// there.
    Started,
}

pub struct Handle {
    pub settings: Settings,
    pub tap: Arc<Mutex<Tap>>,
    pub tx: mpsc::Sender<Msg>,
}

struct Thread {
    tx: mpsc::Sender<Msg>,
    tap: Arc<Mutex<Tap>>,
    inbox: RefCell<Option<Arc<Inbox>>>,
    /// Commands from before the core started.
    early: RefCell<Vec<Command>>,
    env: RefCell<Vec<(String, String)>>,
    rebind: Cell<bool>,
    reconfigure: Cell<bool>,
}

impl Thread {
    fn tap(&self) -> std::sync::MutexGuard<'_, Tap> {
        self.tap.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Host for Thread {
    fn command(&self, command: Command) {
        match &*self.inbox.borrow() {
            Some(inbox) => inbox.command(command, None),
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
        exec(cmd, &self.env.borrow())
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
}

/// How long a query waits for the core, which answers at the end of the batch it
/// is in (a few milliseconds).
const QUERY_WAIT: Duration = Duration::from_millis(250);

fn exec(cmd: &str, env: &[(String, String)]) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let mut child = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(cmd)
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
            errors = built_in.errors();
            deprecated = Vec::new();
            config = Some(built_in);
        }
        let config = config.expect("a config or the built-in one");
        let (settings, notices) = resolve(&config, self.overrides);
        report(&errors, &notices, &deprecated);
        Ok(Loaded {
            config,
            generation: self.generation,
            settings,
            files,
        })
    }

    fn install(&self, loaded: &Loaded) {
        self.publish(loaded);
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
        match self.load(false) {
            Ok(new) => {
                restart_notes(first, &new.settings);
                *current = new;
                self.install(current);
                if let Some(inbox) = &*self.host.inbox.borrow() {
                    inbox.configure(current.settings.clone());
                }
            }
            // The files watched stay as the config kept has them (the watch opens a
            // file replaced again by itself).
            Err(e) => {
                warn(format_args!("config: {e}"));
                warn(format_args!("config: keeping the config loaded before"));
            }
        }
        current.config.emit("config.reloaded", ());
    }
}

fn restart_notes(first: &Settings, new: &Settings) {
    let mut later = Vec::new();
    if first.border.map(|b| b.width) != new.border.map(|b| b.width) {
        later.push("general.border_size");
    }
    // Turning them off goes at once ([`crate::core`]'s `configure`).
    if first.animation.is_none() && new.animation.is_some() {
        later.push("turning animations on");
    }
    if !later.is_empty() {
        warn(format_args!(
            "config: {} take effect once MeguriWM restarts",
            later.join(" and ")
        ));
    }
}

/// Returns once the first load is done, with its settings.
pub fn start(explicit: Option<PathBuf>, overrides: Overrides) -> Result<Handle, String> {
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
                } else if let Err(e) = exec(&cmd, &runner.host.env.borrow()) {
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
            Some(Msg::Submap(name)) => loaded.config.emit("keybinds.submap", name.as_str()),
            Some(Msg::MonitorFocused(monitor)) => loaded.config.monitor_focused(monitor),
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
                    inbox.command(command, None);
                }
                *runner.host.inbox.borrow_mut() = Some(inbox);
                attached = true;
                if laid_out {
                    loaded.config.emit("hyprland.start", ());
                }
            }
            Some(Msg::Started) => {
                laid_out = true;
                if attached {
                    loaded.config.emit("hyprland.start", ());
                }
            }
        }
        if runner.host.rebind.get() {
            runner.publish(loaded);
        }
        if runner.host.reconfigure.take() {
            // The notices were reported with the load.
            loaded.settings = resolve(&loaded.config, runner.overrides).0;
            if let Some(inbox) = &*runner.host.inbox.borrow() {
                inbox.configure(loaded.settings.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_files_reload_and_broken_or_deleted_ones_keep_the_last_config() {
        let dir = std::env::temp_dir().join(format!("meguriwm-reload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meguriwm.lua");
        let module = dir.join("binds.lua");
        let bind = |key| format!("hl.bind('SUPER + {key}', hl.dsp.no_op())\n");
        std::fs::write(&path, "require('binds')").unwrap();
        std::fs::write(&module, "hl.bind(").unwrap();
        let handle = start(Some(path.clone()), Overrides::default()).unwrap();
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
}
