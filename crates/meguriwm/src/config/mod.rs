//! The Lua config, written as Hyprland's is (`docs/development/config.md`): where it
//! is, what MeguriWM takes from it, and the config thread that runs it.
//!
//! The Lua state lives on its own thread, so nothing waits for it: the key tap
//! decides from the [`keymap::Tap`] alone and hands Lua functions to this thread,
//! and the core gets the settings as a message. A change to the config's files
//! loads it again, unless `misc.disable_autoreload` is set.

mod anim;
pub mod keymap;
pub mod keys;
mod lua;
#[rustfmt::skip]
mod options;
mod value;
mod watch;

use crate::{core::Inbox, query::Snapshot, run::warn};
use keymap::{Keymap, Tap};
use lua::{Config, Host, Notices, Source};
use meguri_core::{
    Animation, Binding, Color, Command, Filter, FollowMouse, FollowSettings, GapRule, Gaps,
    Monitor, MonitorRef, MonitorSettings, Point, ShadowRule, Sides, SpecialSettings, Style,
    StyleRule, WindowRule, Workspace, switch, workspace,
};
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

/// The config used when there is no file: MeguriWM's built-in bindings.
pub const DEFAULT: &str = include_str!("default.lua");

/// The keys of `hl.config` MeguriWM acts on.
pub const USED: [&str; 29] = [
    "general.gaps_in",
    "general.gaps_out",
    "general.gaps_workspaces",
    "animations.workspace_wraparound",
    "general.border_size",
    "general.col.active_border",
    "general.col.inactive_border",
    "decoration.active_opacity",
    "decoration.inactive_opacity",
    "decoration.shadow.enabled",
    "general.layout",
    "animations.enabled",
    "misc.disable_autoreload",
    "meguriwm.super",
    "input.follow_mouse",
    "input.follow_mouse_threshold",
    "input.mouse_refocus",
    "input.follow_mouse_shrink",
    "input.float_switch_override_focus",
    "misc.close_special_on_empty",
    "binds.hide_special_on_workspace_change",
    "input.special_fallthrough",
    "misc.mouse_move_focuses_monitor",
    "binds.window_direction_monitor_fallback",
    "general.no_focus_fallback",
    "binds.workspace_center_on",
    "cursor.no_warps",
    "cursor.warp_on_change_workspace",
    "cursor.warp_on_monitor_change",
];

/// What MeguriWM takes from a config.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub gaps: Gaps,
    /// The enabled workspace rules that set gaps (`hl.workspace_rule`), in order.
    pub rules: Vec<GapRule>,
    /// The enabled window rules with effects MeguriWM acts on (`hl.window_rule`), in
    /// order.
    pub window_rules: Vec<WindowRule>,
    /// `None` for no borders (`border_size = 0`).
    pub border: Option<Style>,
    /// How windows move (the `windowsMove` animation); `None` to place them at once
    /// and follow drags with their frames (`--no-animations`). Without a duration when
    /// windows do not move with motions (animations turned off, or `windowsMove`
    /// disabled): drags are still shown by transforms, and switches may animate.
    pub animation: Option<Animation>,
    /// How workspace switches animate (`workspacesIn` and `workspacesOut`).
    pub workspaces: switch::Settings,
    /// How a window's opacity goes to another when the focus moves (`fadeSwitch`);
    /// `None` to set it at once.
    pub switch_fade: Option<Animation>,
    pub autoreload: bool,
    /// What `SUPER` stands for.
    pub sup: Modifiers,
    /// What moving the pointer focuses.
    pub follow: FollowSettings,
    /// How special workspaces behave.
    pub special: SpecialSettings,
    /// How workspaces and the focus behave across displays.
    pub monitors: MonitorSettings,
    /// The workspaces rules bind to displays (`monitor` of `hl.workspace_rule`).
    pub bindings: Vec<Binding>,
    /// How opaque windows are.
    pub opacity: Opacity,
    /// Which windows have their shadow.
    pub shadows: Shadows,
}

/// Which windows have their shadow: all, unless `decoration.shadow.enabled` is false,
/// or a rule takes it (`no_shadow` of `hl.window_rule` and `hl.workspace_rule`).
#[derive(Clone, Debug, PartialEq)]
pub struct Shadows {
    pub enabled: bool,
    /// The enabled workspace rules that say, in order.
    pub rules: Vec<ShadowRule>,
}

impl Default for Shadows {
    fn default() -> Self {
        Self {
            enabled: true,
            rules: Vec::new(),
        }
    }
}

/// How opaque the windows in scope are, from 0 to 1 (`decoration.active_opacity`
/// and `decoration.inactive_opacity`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opacity {
    /// The focused window's.
    pub active: f32,
    /// Every other window's.
    pub inactive: f32,
}

impl Default for Opacity {
    fn default() -> Self {
        Self {
            active: 1.0,
            inactive: 1.0,
        }
    }
}

/// Command-line options that override the config.
#[derive(Clone, Copy, Debug, Default)]
pub struct Overrides {
    pub no_animations: bool,
    pub no_borders: bool,
}

fn sides([top, right, bottom, left]: [i64; 4]) -> Sides {
    Sides {
        top: top as f64,
        right: right as f64,
        bottom: bottom as f64,
        left: left as f64,
    }
}

/// The settings of a loaded config, and notices about what of it MeguriWM ignores.
fn settings(config: &Config, overrides: Overrides, notices: &mut Notices) -> Settings {
    let rules: Vec<GapRule> = config.workspace_rules(|rules| {
        rules
            .iter()
            .filter(|r| r.enabled && (r.gaps_in.is_some() || r.gaps_out.is_some()))
            .filter_map(|r| {
                Some(GapRule {
                    filter: r.filter.clone().ok()?,
                    inner: r.gaps_in.map(sides),
                    outer: r.gaps_out.map(sides),
                })
            })
            .collect()
    });
    let styles: Vec<StyleRule> = config.workspace_rules(|rules| {
        rules
            .iter()
            .filter(|r| r.enabled)
            .filter_map(|r| {
                Some(StyleRule {
                    filter: r.filter.clone().ok()?,
                    style: r.animation.clone()?,
                })
            })
            .collect()
    });
    let shadow_rules: Vec<ShadowRule> = config.workspace_rules(|rules| {
        rules
            .iter()
            .filter(|r| r.enabled)
            .filter_map(|r| {
                Some(ShadowRule {
                    filter: r.filter.clone().ok()?,
                    no_shadow: r.no_shadow?,
                })
            })
            .collect()
    });
    let mut unbound = Vec::new();
    let bindings: Vec<Binding> = config.workspace_rules(|rules| {
        let mut bindings = Vec::new();
        for r in rules.iter().filter(|r| r.enabled) {
            let Some(monitor) = &r.monitor else {
                if r.default == Some(true) {
                    unbound.push("default of hl.workspace_rule without a monitor".to_owned());
                }
                continue;
            };
            let workspace = match &r.filter {
                Ok(Filter::Number(n)) => u8::try_from(*n)
                    .ok()
                    .filter(|n| (1..=workspace::COUNT).contains(n))
                    .map(Workspace::numbered),
                Ok(Filter::Special(s)) => Some(Workspace::special(*s)),
                _ => None,
            };
            let (Some(workspace), Some(monitor)) = (workspace, MonitorRef::parse(monitor)) else {
                unbound.push(format!(
                    "monitor of hl.workspace_rule for \"{}\" (only a workspace from 1 to {} \
                     or special:<name> is bound)",
                    r.workspace,
                    workspace::COUNT
                ));
                continue;
            };
            bindings.push(Binding {
                workspace,
                monitor,
                default: r.default == Some(true),
            });
        }
        bindings
    });
    for what in unbound {
        notices.entry(lua::NO_EFFECT).or_default().insert(what);
    }
    let window_rules: Vec<WindowRule> = config.window_rules(|rules| {
        rules
            .iter()
            .filter(|r| r.enabled && r.rule.acts())
            .map(|r| r.rule.clone())
            .collect()
    });
    config.with(|store, anims| {
        let mut note = |what: String| {
            notices.entry(lua::NO_EFFECT).or_default().insert(what);
        };
        let mut color = |key: &str| {
            let (colors, angle) = store.gradient(key);
            if colors.len() > 1 || angle != 0.0 {
                note(format!("{key} as a gradient (its first colour is used)"));
            }
            Color::argb(colors[0])
        };
        let active = color("general.col.active_border");
        let inactive = color("general.col.inactive_border");
        let layout = store.str("general.layout");
        if layout != "dwindle" {
            note(format!(
                "general.layout = \"{layout}\" (MeguriWM lays out as dwindle)"
            ));
        }
        let animate = store.bool("animations.enabled") && !overrides.no_animations;
        let leaf = |name: &str| anims.animation(name);
        let moves = leaf("windowsMove");
        let fades = leaf("border");
        let switching = |name: &str| {
            leaf(name).map(|animation| switch::Leaf {
                animation,
                style: anims.style(name),
            })
        };
        let workspaces = if animate {
            switch::Settings {
                incoming: switching("workspacesIn"),
                outgoing: switching("workspacesOut"),
                special_in: switching("specialWorkspaceIn"),
                special_out: switching("specialWorkspaceOut"),
                gap: store.int("general.gaps_workspaces") as f64,
                wraparound: store.bool("animations.workspace_wraparound"),
                rules: styles,
            }
        } else {
            switch::Settings::default()
        };
        let switch_fade = leaf("fadeSwitch").filter(|a| animate && !a.duration.is_zero());
        let width = store.int("general.border_size") as f64;
        // A number that is not one (0/0 passes Hyprland's range check) is 1.
        let mut opacity = |key: &str| {
            let v = store.float(key);
            if v.is_finite() {
                v.clamp(0.0, 1.0) as f32
            } else {
                note(format!("{key} = {v} (not a number: 1 is used)"));
                1.0
            }
        };
        let opacity = Opacity {
            active: opacity("decoration.active_opacity"),
            inactive: opacity("decoration.inactive_opacity"),
        };
        let mode = FollowMouse::from_number(store.int("input.follow_mouse"));
        if mode == FollowMouse::Separate {
            note("input.follow_mouse = 3 (a click still focuses, as macOS has it)".into());
        }
        Settings {
            gaps: Gaps {
                inner: sides(store.gap("general.gaps_in")),
                outer: sides(store.gap("general.gaps_out")),
            },
            rules,
            window_rules,
            border: (width > 0.0 && !overrides.no_borders).then(|| Style {
                width,
                active,
                inactive,
                fade: fades.filter(|_| animate).unwrap_or(Animation {
                    duration: Duration::ZERO,
                    ..Animation::default()
                }),
            }),
            // Windows that do not move with motions still follow drags by transforms
            // (the app resizes once, as the drag ends), and the switches and fades
            // animate alone. Only `--no-animations` places without transforms.
            animation: (!overrides.no_animations).then(|| {
                moves.filter(|_| animate).unwrap_or(Animation {
                    duration: Duration::ZERO,
                    ..Animation::default()
                })
            }),
            workspaces,
            switch_fade,
            autoreload: !store.bool("misc.disable_autoreload"),
            sup: if store.str("meguriwm.super") == "command" {
                Modifiers::COMMAND
            } else {
                Modifiers::OPTION
            },
            follow: FollowSettings {
                mode,
                threshold: store.float("input.follow_mouse_threshold"),
                refocus: store.bool("input.mouse_refocus"),
                shrink: store.int("input.follow_mouse_shrink") as f64,
                float_switch: store.int("input.float_switch_override_focus") as u8,
            },
            special: SpecialSettings {
                close_on_empty: store.bool("misc.close_special_on_empty"),
                hide_on_workspace_change: store.bool("binds.hide_special_on_workspace_change"),
                fallthrough: store.bool("input.special_fallthrough"),
            },
            monitors: MonitorSettings {
                mouse_focuses: store.bool("misc.mouse_move_focuses_monitor"),
                direction_fallback: store.bool("binds.window_direction_monitor_fallback"),
                no_focus_fallback: store.bool("general.no_focus_fallback"),
                center_on_window: store.int("binds.workspace_center_on") == 1,
                no_warps: store.bool("cursor.no_warps"),
                warp_on_change_workspace: store.int("cursor.warp_on_change_workspace").clamp(0, 2)
                    as u8,
                warp_on_monitor_change: store.int("cursor.warp_on_monitor_change").clamp(-1, 2)
                    as i8,
            },
            bindings,
            opacity,
            shadows: Shadows {
                enabled: store.bool("decoration.shadow.enabled"),
                rules: shadow_rules,
            },
        }
    })
}

/// Where the config is: `explicit` (`--config`), else `MEGURIWM_CONFIG`, else
/// `meguriwm/meguriwm.lua` in `$XDG_CONFIG_HOME` or `~/.config`. `Ok(None)` when the
/// usual place has no file: the built-in config is used then. A file named
/// explicitly must exist.
pub fn locate(explicit: Option<PathBuf>) -> Result<(Option<PathBuf>, PathBuf), String> {
    let named = explicit.or_else(|| std::env::var_os("MEGURIWM_CONFIG").map(PathBuf::from));
    if let Some(path) = named {
        if !path.is_file() {
            return Err(format!("no config file at {}", path.display()));
        }
        let path = path.canonicalize().unwrap_or(path);
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        return Ok((Some(path), dir));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_default();
    let dir = base.join("meguriwm");
    let path = dir.join("meguriwm.lua");
    Ok((path.is_file().then_some(path), dir))
}

fn read(path: Option<&Path>, dir: &Path) -> Result<Source, String> {
    let text = match path {
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?,
        None => DEFAULT.to_owned(),
    };
    Ok(Source {
        path: path.map(Path::to_path_buf),
        dir: dir.to_path_buf(),
        text,
    })
}

/// Prints the errors and notices of a load.
fn report(errors: &[String], notices: &Notices, deprecated: &[&str]) {
    for e in errors {
        for (i, line) in e.lines().enumerate() {
            if i == 0 {
                warn(format_args!("config: {line}"));
            } else {
                warn(format_args!("config:   {line}"));
            }
        }
    }
    for (kind, items) in notices {
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        warn(format_args!("config: {kind}: {}", items.join(", ")));
    }
    if !deprecated.is_empty() {
        warn(format_args!(
            "config: deprecated: {}",
            deprecated.join(", ")
        ));
    }
}

/// Messages to the config thread.
pub enum Msg {
    /// Run the Lua function of a binding of keymap `generation`.
    Fire {
        generation: u64,
        index: usize,
    },
    Exec(String),
    /// Load the config again.
    Reload,
    /// The submap changed.
    Submap(String),
    /// A different monitor has focus at the end of a core batch.
    MonitorFocused(Monitor),
    /// Something to print.
    Report(String),
    Exit,
    /// The core started: commands go to it from now on.
    Attach(Arc<Inbox>),
    /// The core laid out the windows for the first time: what the queries read is
    /// there.
    Started,
}

/// The running config: its first settings, and what the key tap needs.
pub struct Handle {
    pub settings: Settings,
    pub tap: Arc<Mutex<Tap>>,
    pub tx: mpsc::Sender<Msg>,
}

/// The `Host` of the config thread.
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

/// Starts `/bin/sh -c cmd` with `env` added, in its own process group, without
/// waiting for it (a thread reaps it).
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

/// A config loaded on the config thread.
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
    watch: Option<watch::Watch>,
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
        let (mut config, mut errors, mut notices, mut deprecated) = match loaded {
            Ok(config) => {
                let (errors, notices, deprecated) =
                    (config.errors(), config.notices(&USED), config.deprecated());
                (Some(config), errors, notices, deprecated)
            }
            Err(e) if fall_back => (None, vec![e], Notices::new(), Vec::new()),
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
            report(&errors, &notices, &deprecated);
            warn(format_args!(
                "config: it has errors and no binding; using the built-in config until it is fixed"
            ));
            let fallback = read(None, &self.dir)?;
            let built_in =
                Config::load(&fallback, host).map_err(|e| format!("built-in config: {e}"))?;
            errors = built_in.errors();
            notices = built_in.notices(&USED);
            deprecated = Vec::new();
            config = Some(built_in);
        }
        let config = config.expect("a config or the built-in one");
        let settings = settings(&config, self.overrides, &mut notices);
        report(&errors, &notices, &deprecated);
        Ok(Loaded {
            config,
            generation: self.generation,
            settings,
            files,
        })
    }

    /// Puts a load in place: its bindings in the tap, its files watched.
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

    /// Loads the config again, keeping the one loaded if the new one cannot be.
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

/// Warns about settings that only a restart applies.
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

/// Loads the config on a new thread and keeps running it there. Returns once the
/// first load is done, with its settings.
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
            let watch = match watch::Watch::spawn(move || {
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

/// The next message, or `Ok(None)` when a timer is due. `Err` once every sender is
/// gone.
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
    // A message read while gathering reloads, handled next.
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
            loaded.settings = settings(&loaded.config, runner.overrides, &mut Notices::new());
            if let Some(inbox) = &*runner.host.inbox.borrow() {
                inbox.configure(loaded.settings.clone());
            }
        }
    }
}

/// `meguriwm config check`: loads the config without running anything it asks
/// for, and prints what is wrong. `Ok(false)` if it has errors.
pub fn check(explicit: Option<PathBuf>) -> Result<bool, String> {
    struct Dry;
    impl Host for Dry {
        fn query(&self) -> Option<Arc<Snapshot>> {
            None
        }
        fn cursor(&self) -> Option<Point> {
            None
        }
        fn hardware(&self, _: u32) -> Hardware {
            Hardware::default()
        }
        fn command(&self, _: Command) {}
        fn submap(&self) -> String {
            String::new()
        }
        fn set_submap(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn exit(&self) {}
        fn reload(&self) {}
        fn exec(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn set_env(&self, _: &str, _: &str) {}
        fn rebind(&self) {}
        fn reconfigure(&self) {}
    }
    let (path, dir) = locate(explicit)?;
    let source = read(path.as_deref(), &dir)?;
    let config = Config::load(&source, Rc::new(Dry))?;
    let errors = config.errors();
    let mut notices = config.notices(&USED);
    let settings = settings(&config, Overrides::default(), &mut notices);
    report(&errors, &notices, &config.deprecated());
    let keymap: Keymap = config.keymap(1, settings.sup);
    println!(
        "{}: {} error{}, {} binding{}",
        path.as_ref()
            .map_or("built-in config".to_owned(), |p| p.display().to_string()),
        errors.len(),
        if errors.len() == 1 { "" } else { "s" },
        keymap.binds.len(),
        if keymap.binds.len() == 1 { "" } else { "s" },
    );
    Ok(errors.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Null;
    impl Host for Null {
        fn query(&self) -> Option<Arc<Snapshot>> {
            None
        }
        fn cursor(&self) -> Option<Point> {
            None
        }
        fn hardware(&self, _: u32) -> Hardware {
            Hardware::default()
        }
        fn command(&self, _: Command) {}
        fn submap(&self) -> String {
            String::new()
        }
        fn set_submap(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn exit(&self) {}
        fn reload(&self) {}
        fn exec(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn set_env(&self, _: &str, _: &str) {}
        fn rebind(&self) {}
        fn reconfigure(&self) {}
    }

    fn settings_of(text: &str, overrides: Overrides) -> (Settings, Notices) {
        let source = Source {
            path: None,
            dir: std::env::temp_dir(),
            text: text.into(),
        };
        let config = Config::load(&source, Rc::new(Null)).unwrap();
        let mut notices = config.notices(&USED);
        (settings(&config, overrides, &mut notices), notices)
    }

    #[test]
    fn the_built_in_config_has_meguriwm_s_defaults() {
        let (s, notices) = settings_of(DEFAULT, Overrides::default());
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(
            s,
            Settings {
                gaps: Gaps::default(),
                rules: Vec::new(),
                window_rules: Vec::new(),
                border: Some(Style::default()),
                animation: Some(Animation::default()),
                workspaces: switch::Settings {
                    incoming: Some(switch::Leaf {
                        animation: Animation::default(),
                        style: String::new(),
                    }),
                    outgoing: Some(switch::Leaf {
                        animation: Animation::default(),
                        style: String::new(),
                    }),
                    special_in: Some(switch::Leaf {
                        animation: Animation::default(),
                        style: String::new(),
                    }),
                    special_out: Some(switch::Leaf {
                        animation: Animation::default(),
                        style: String::new(),
                    }),
                    ..switch::Settings::default()
                },
                switch_fade: Some(Animation::default()),
                autoreload: true,
                sup: Modifiers::OPTION,
                follow: FollowSettings::default(),
                special: SpecialSettings::default(),
                monitors: MonitorSettings::default(),
                bindings: Vec::new(),
                opacity: Opacity::default(),
                shadows: Shadows::default(),
            }
        );
    }

    #[test]
    fn an_opacity_that_is_not_a_number_is_1() {
        let (s, notices) = settings_of(
            "hl.config({ decoration = { inactive_opacity = 0/0 } })",
            Overrides::default(),
        );
        assert_eq!(s.opacity, Opacity::default());
        assert!(
            notices[lua::NO_EFFECT]
                .iter()
                .any(|n| n.starts_with("decoration.inactive_opacity")),
            "{notices:?}"
        );
    }

    #[test]
    fn shadows_go_as_decoration_and_the_rules_say() {
        let (s, notices) = settings_of("", Overrides::default());
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(s.shadows, Shadows::default());
        let (s, notices) = settings_of(
            r#"hl.config({ decoration = { shadow = { enabled = false } } })
            hl.workspace_rule({ workspace = "2", no_shadow = true })
            hl.workspace_rule({ workspace = "3", gaps_in = 1 })
            hl.window_rule({ match = { class = "a" }, no_shadow = true })
            hl.window_rule({ match = { class = "b" }, no_shadow = false, enabled = false })"#,
            Overrides::default(),
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert!(!s.shadows.enabled);
        assert_eq!(
            s.shadows.rules,
            [ShadowRule {
                filter: Filter::parse("2").unwrap(),
                no_shadow: true,
            }]
        );
        assert_eq!(s.window_rules.len(), 1, "a rule with only a dynamic effect");
        assert_eq!(
            s.window_rules[0].dynamics,
            [meguri_core::window_rule::Dynamic::NoShadow(true)]
        );
    }

    #[test]
    fn the_focused_window_and_the_others_take_their_opacities() {
        let (s, notices) = settings_of(
            "hl.config({ decoration = { active_opacity = 0.9, inactive_opacity = 0.75 } })",
            Overrides::default(),
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(
            s.opacity,
            Opacity {
                active: 0.9,
                inactive: 0.75,
            }
        );
    }

    #[test]
    fn displays_take_hyprland_s_keys_and_workspace_rules_bind_to_them() {
        let (s, notices) = settings_of(
            r#"
            hl.config({
                misc = { mouse_move_focuses_monitor = false },
                binds = { window_direction_monitor_fallback = false, workspace_center_on = 0 },
                general = { no_focus_fallback = true },
                cursor = { no_warps = true, warp_on_change_workspace = 1, warp_on_monitor_change = 2 },
            })
            hl.workspace_rule({ workspace = "3", monitor = "desc:DELL", default = true })
            hl.workspace_rule({ workspace = "4", monitor = "Built-in Retina Display" })
            hl.workspace_rule({ workspace = "special:magic", monitor = "1" })
            hl.workspace_rule({ workspace = "r[5-6]", monitor = "1" })
            hl.workspace_rule({ workspace = "7", default = true })
            "#,
            Overrides::default(),
        );
        assert_eq!(
            s.monitors,
            MonitorSettings {
                mouse_focuses: false,
                direction_fallback: false,
                no_focus_fallback: true,
                center_on_window: false,
                no_warps: true,
                warp_on_change_workspace: 1,
                warp_on_monitor_change: 2,
            }
        );
        assert_eq!(
            s.bindings,
            [
                Binding {
                    workspace: Workspace::numbered(3),
                    monitor: MonitorRef::parse("desc:DELL").unwrap(),
                    default: true,
                },
                Binding {
                    workspace: Workspace::numbered(4),
                    monitor: MonitorRef::parse("Built-in Retina Display").unwrap(),
                    default: false,
                },
                Binding {
                    workspace: Workspace::special(meguri_core::Special::named("magic")),
                    monitor: MonitorRef::Index(1),
                    default: false,
                },
            ]
        );
        let ignored = &notices[lua::NO_EFFECT];
        assert!(
            ignored.iter().any(|n| n.contains("\"r[5-6]\"")),
            "{ignored:?}"
        );
        assert!(
            ignored.iter().any(|n| n.starts_with("default of")),
            "{ignored:?}"
        );
    }

    #[test]
    fn workspace_rules_with_gaps_become_gap_rules() {
        let (s, notices) = settings_of(
            r#"
            hl.workspace_rule({ workspace = "w[tv1]", gaps_out = { top = 20, right = 300, bottom = 20, left = 300 } })
            hl.workspace_rule({ workspace = "w[tv2]", gaps_out = 10 })
            hl.workspace_rule({ workspace = "w[tv2]", gaps_in = 0 })
            hl.workspace_rule({ workspace = "3", border_size = 2 })
            hl.workspace_rule({ workspace = "4", gaps_in = 1 }):set_enabled(false)
            hl.workspace_rule({ workspace = "w[x]", gaps_in = 1 })
            "#,
            Overrides::default(),
        );
        let filter = |f| meguri_core::Filter::parse(f).unwrap();
        assert_eq!(
            s.rules,
            [
                GapRule {
                    filter: filter("w[tv1]"),
                    inner: None,
                    outer: Some(Sides {
                        top: 20.0,
                        right: 300.0,
                        bottom: 20.0,
                        left: 300.0
                    }),
                },
                GapRule {
                    filter: filter("w[tv2]"),
                    inner: Some(Sides::all(0.0)),
                    outer: Some(Sides::all(10.0)),
                },
            ]
        );
        assert!(
            notices[lua::NO_EFFECT].contains("border_size of hl.workspace_rule"),
            "{notices:?}"
        );
    }

    #[test]
    fn rules_on_a_monitor_are_taken_without_a_notice() {
        let (s, notices) = settings_of(
            r#"
            hl.workspace_rule({ workspace = "m[desc:DELL] w[tv1]", gaps_out = 10 })
            hl.window_rule({ match = { class = "x", workspace = "m[desc:DELL]" }, float = true })
            "#,
            Overrides::default(),
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(
            s.rules,
            [GapRule {
                filter: meguri_core::Filter::parse("m[desc:DELL] w[tv1]").unwrap(),
                inner: None,
                outer: Some(Sides::all(10.0)),
            }]
        );
        assert_eq!(s.window_rules.len(), 1);
    }

    #[test]
    fn settings_follow_the_config_and_the_overrides() {
        let (s, notices) = settings_of(
            r#"
            hl.config({
                general = {
                    gaps_in = { top = 1, right = 2, bottom = 3, left = 4 },
                    border_size = 2,
                    col = { active_border = { colors = { "rgb(ff0000)", "rgb(00ff00)" }, angle = 45 } },
                    layout = "master",
                },
                misc = { disable_autoreload = true },
                meguriwm = { super = "command" },
            })
            hl.animation({ leaf = "windowsMove", enabled = true, speed = 3, bezier = "linear" })
            hl.animation({ leaf = "border", enabled = false })
            "#,
            Overrides::default(),
        );
        assert_eq!(
            s.gaps.inner,
            Sides {
                top: 1.0,
                right: 2.0,
                bottom: 3.0,
                left: 4.0
            }
        );
        let border = s.border.unwrap();
        assert_eq!(border.width, 2.0);
        assert_eq!(border.active, Color::argb(0xffff0000));
        assert_eq!(border.fade.duration, Duration::ZERO);
        assert_eq!(s.animation.unwrap().duration, Duration::from_millis(300));
        assert!(!s.autoreload);
        assert_eq!(s.sup, Modifiers::COMMAND);
        assert_eq!(notices[lua::NO_EFFECT].len(), 2, "{notices:?}");
        let (s, _) = settings_of(
            "hl.config({ general = { border_size = 0 } })",
            Overrides::default(),
        );
        assert_eq!(s.border, None);
        let (s, _) = settings_of(
            DEFAULT,
            Overrides {
                no_animations: true,
                no_borders: false,
            },
        );
        assert_eq!(s.animation, None);
        assert_eq!(s.border.unwrap().fade.duration, Duration::ZERO);
        // Turned off, windows move at once, but drags are still shown by transforms.
        let (s, _) = settings_of(
            "hl.config({ animations = { enabled = false } })",
            Overrides::default(),
        );
        assert_eq!(s.animation.unwrap().duration, Duration::ZERO);
        let (s, _) = settings_of(
            r#"hl.animation({ leaf = "windows", enabled = false })"#,
            Overrides::default(),
        );
        assert_eq!(s.animation.unwrap().duration, Duration::ZERO);
    }

    #[test]
    fn following_the_mouse_takes_hyprland_s_keys() {
        let (s, notices) = settings_of(
            r#"
            hl.config({
                input = {
                    follow_mouse = "detached",
                    follow_mouse_threshold = 12.5,
                    mouse_refocus = false,
                    follow_mouse_shrink = 8,
                    float_switch_override_focus = 2,
                },
            })
            "#,
            Overrides::default(),
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(
            s.follow,
            FollowSettings {
                mode: FollowMouse::Detached,
                threshold: 12.5,
                refocus: false,
                shrink: 8.0,
                float_switch: 2,
            }
        );
        let (s, notices) = settings_of(
            "hl.config({ input = { follow_mouse = 3 } })",
            Overrides::default(),
        );
        assert_eq!(s.follow.mode, FollowMouse::Separate);
        assert_eq!(notices[lua::NO_EFFECT].len(), 1, "{notices:?}");
    }

    #[test]
    fn a_changed_file_is_loaded_again_and_a_broken_one_keeps_the_last() {
        let dir = std::env::temp_dir().join(format!("meguriwm-reload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meguriwm.lua");
        std::fs::write(&path, "hl.bind('SUPER + h', hl.dsp.no_op())").unwrap();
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
        assert_eq!(binds(), 1);
        std::fs::write(
            &path,
            "hl.bind('SUPER + h', hl.dsp.no_op())\nhl.bind('SUPER + j', hl.dsp.no_op())",
        )
        .unwrap();
        assert!(wait_for(&|| binds() == 2), "not reloaded");
        let loaded = generation();
        std::fs::write(&path, "hl.bind(").unwrap();
        handle.tx.send(Msg::Reload).unwrap();
        thread::sleep(Duration::from_millis(300));
        assert_eq!((binds(), generation()), (2, loaded));
        std::fs::write(&path, "hl.bind('SUPER + k', hl.dsp.no_op())").unwrap();
        assert!(
            wait_for(&|| binds() == 1 && generation() > loaded),
            "not reloaded"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_files_of_a_broken_config_and_a_deleted_one_are_still_watched() {
        let dir = std::env::temp_dir().join(format!("meguriwm-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meguriwm.lua");
        let binds_file = dir.join("binds.lua");
        std::fs::write(&path, "require('binds')").unwrap();
        std::fs::write(&binds_file, "hl.bind(").unwrap();
        let handle = start(Some(path.clone()), Overrides::default()).unwrap();
        let binds = || handle.tap.lock().unwrap().keymap.binds.len();
        let wait_for = |what: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(5);
            while !what() && Instant::now() < until {
                thread::sleep(Duration::from_millis(20));
            }
            what()
        };
        // The module does not parse: no binding, so the built-in config stands in.
        assert!(binds() > 2, "the built-in config");
        std::fs::write(&binds_file, "hl.bind('SUPER + h', hl.dsp.no_op())").unwrap();
        assert!(
            wait_for(&|| binds() == 1),
            "fixing the module did not reload"
        );
        std::fs::remove_file(&path).unwrap();
        thread::sleep(Duration::from_millis(300));
        assert_eq!(binds(), 1, "a missing file keeps the config");
        std::fs::write(
            &path,
            "require('binds')\nhl.bind('SUPER + j', hl.dsp.no_op())",
        )
        .unwrap();
        assert!(
            wait_for(&|| binds() == 2),
            "the file made again did not reload"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_named_config_must_exist() {
        assert!(locate(Some(PathBuf::from("/nonexistent/meguriwm.lua"))).is_err());
    }
}
