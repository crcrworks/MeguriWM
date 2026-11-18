//! `meguriwm run`: tiles the windows of every regular app but the ones named with
//! `--exclude`, or only of the apps named with `--manage`. Prints what the core sees
//! and does, like `debug watch`.
//!
//! The Lua config ([`crate::config`]) gives the bindings, the gaps, the borders and
//! the animations; without a config file, MeguriWM's built-in one does (Hyprland's
//! defaults). Windows move through the Dock bridge of this build. When Dock has
//! none, `run` injects it first (the helper alone is elevated, through `sudo`); when
//! Dock has another build's, it stops that one and injects this one. They animate
//! as the config's `windowsMove` says (Hyprland's default: 800 ms along its
//! `default` curve), by their look only ([`crate::place`]), unless
//! `--no-animations` is given, and have borders ([`crate::border`]) unless
//! `--no-borders` is.
//!
//! On SIGHUP, SIGINT or SIGTERM, the windows parked by workspace switches are put
//! back first ([`meguri_core::workspace`]); a second signal, or [`STOP_PATIENCE`]
//! passing, ends the process at once.

use crate::{
    bridge,
    clock::Screen,
    config,
    core::{self, Tiler},
    debug::{self, Printer},
    input,
    observe::{server, workspace},
    place::Placer,
    session::{self, Saver},
};
use meguri_core::{Pid, Point, Rect, Scope, Settings, Tiling};
use meguri_dock::{BUILD_ID, DockBridge, DockClient, Error, Preflight, Result, SudoMode};
use meguri_sys::{ax, signal::Termination, skylight};
use objc2::MainThreadMarker;
use std::{
    io::Write as _,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/// How long stopping may take before the process ends anyway: writing the session
/// waits at most 500 ms ([`crate::session`]), and putting the parked windows back is
/// one move request, which times out after 2 s.
pub const STOP_PATIENCE: Duration = Duration::from_secs(3);

/// Ends the process with `code`. Threads may race to end it (the bridge thread done
/// putting windows back, a second signal, [`STOP_PATIENCE`]); `exit` must run once,
/// so the others wait for it.
pub fn exit(code: i32) -> ! {
    static EXITING: AtomicBool = AtomicBool::new(false);
    if !EXITING.swap(true, Ordering::SeqCst) {
        std::process::exit(code);
    }
    loop {
        thread::park();
    }
}

/// Prints a warning to standard error, if it is still there: `eprintln!` panics when
/// it is not, which would end the thread before it ends the process.
pub fn warn(message: std::fmt::Arguments) {
    let _ = writeln!(std::io::stderr(), "meguriwm: {message}");
}

#[derive(Debug, Default)]
pub struct Options {
    /// Bundle ids of the apps to tile; none for every regular app.
    pub manage: Vec<String>,
    /// Bundle ids of the apps not to tile, when `manage` is empty.
    pub exclude: Vec<String>,
    pub area: Option<Rect>,
    /// Where new windows are inserted as if the pointer were, instead of the real
    /// pointer, which is then never moved. For tests, so the layout does not depend
    /// on the mouse, nor moves it.
    pub pointer: Option<Point>,
    pub keys: bool,
    pub commands_stdin: bool,
    /// The config file, instead of the usual place.
    pub config: Option<std::path::PathBuf>,
    pub redact: bool,
    /// Place windows at once.
    pub no_animations: bool,
    pub no_borders: bool,
    /// The session file, instead of the usual place ([`session::locate`]).
    pub state: Option<std::path::PathBuf>,
    /// Start without the saved session (it is still saved).
    pub no_restore: bool,
}

pub fn run(options: Options) -> Result<()> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| Error::Precondition("run must start on the main thread".into()))?;
    Preflight::inspect()?.validate()?;
    if !ax::is_trusted() {
        return Err(Error::Precondition(if terminal() {
            "Accessibility access is not granted. Allow the app that runs meguriwm \
             (for example the terminal) in System Settings > Privacy & Security > \
             Accessibility"
                .into()
        } else {
            // Under launchd, meguriwm is its own responsible process: the grant is its
            // app bundle's ([`crate::bundle`]), or the binary's, which an ad-hoc
            // signature loses when rebuilt.
            let exe = exe();
            match crate::bundle::app_of(std::path::Path::new(&exe)) {
                Some(app) => format!(
                    "Accessibility access is not granted to {}. Add it with + in System \
                     Settings > Privacy & Security > Accessibility",
                    app.display()
                ),
                None => format!(
                    "Accessibility access is not granted to {exe}. Add it with + in System \
                     Settings > Privacy & Security > Accessibility (again after every \
                     rebuild), or run it with `meguriwm service install`, which makes an \
                     app bundle that keeps it"
                ),
            }
        }));
    }
    let config = config::start(
        options.config.clone(),
        config::Overrides {
            no_animations: options.no_animations,
            no_borders: options.no_borders,
        },
    )
    .map_err(|e| Error::Precondition(format!("config: {e}")))?;
    let settings = config.settings.clone();
    let dock = bridge::check(connect_dock(sudo_mode())?)?;
    let mut screen = None;
    let animation = if settings.animation.is_none() {
        None
    } else if !dock.hello().can_update() {
        eprintln!(
            "meguriwm: the Dock bridge could not resolve the SkyLight transform function; \
             windows are placed without animations"
        );
        None
    } else {
        screen = Screen::fastest(mtm);
        if screen.is_none() {
            eprintln!(
                "meguriwm: no screen to take frames from; windows are placed without animations"
            );
        }
        screen.as_ref().and(settings.animation)
    };
    let border = settings.border;
    let keys_active = Arc::new(AtomicBool::new(false));
    let left_ours = Arc::new(AtomicBool::new(false));
    let mut tiling = Tiling::new(
        if options.manage.is_empty() {
            Scope::all(options.exclude, Pid(std::process::id() as i32))
        } else {
            Scope::bundles(options.manage)
        },
        Settings {
            area: options.area,
            border: border.map_or(0.0, |b| b.width),
            gaps: settings.gaps,
            rules: settings.rules.clone(),
        },
    );
    tiling.set_special(settings.special);
    tiling.set_window_rules(settings.window_rules.clone());
    tiling.set_bindings(settings.bindings.clone());
    let state = session::locate(options.state.clone());
    if state.is_none() {
        eprintln!("meguriwm: no home to keep the session in; it is not saved");
    }
    if !options.no_restore
        && let Some(path) = &state
        && let Some(saved) = session::load(path)
    {
        eprintln!(
            "meguriwm: taking up the session of {} windows from {}",
            saved.windows.len(),
            path.display()
        );
        tiling.resume(saved);
    }
    match options.pointer {
        Some(at) => tiling.set_pointer(Box::new(move || Some(at))),
        None => tiling.set_pointer(Box::new(|| {
            meguri_sys::input::pointer().map(|p| Point { x: p.x, y: p.y })
        })),
    }
    let mut tiler = Tiler::new(
        tiling,
        Placer::new(dock, animation),
        keys_active.clone(),
        left_ours.clone(),
        screen,
        border,
    );
    tiler.warps = options.pointer.is_none();
    let started = config.tx.clone();
    tiler.on_start = Some(Box::new(move || {
        let _ = started.send(config::Msg::Started);
    }));
    let events = config.tx.clone();
    tiler.on_monitor_focused = Some(Box::new(move |monitor| {
        let _ = events.send(config::Msg::MonitorFocused(monitor));
    }));
    tiler.set_follow(settings.follow);
    tiler.set_monitors(settings.monitors);
    tiler.set_switching(settings.workspaces.clone());
    tiler.set_opacity(settings.opacity);
    tiler.placer.set_switch_fade(settings.switch_fade);
    tiler.set_shadows(settings.shadows.clone());
    if let Some(path) = state {
        match Saver::spawn(path) {
            Ok(saver) => tiler.saver = Some(saver),
            Err(e) => eprintln!("meguriwm: the session is not saved: {e}"),
        }
    }
    let follows = tiler.follows.clone();
    let cid = skylight::main_connection();
    let printer = Printer::new(
        debug::Mode::Watch,
        debug::Options {
            redact: options.redact,
        },
    );
    let termination = Termination::take()
        .map_err(|e| Error::Precondition(format!("taking termination signals: {e}")))?;
    let inbox = core::spawn(cid, Some(tiler), Box::new(printer))
        .map_err(|e| Error::Precondition(format!("core thread: {e}")))?;
    let stopper = inbox.clone();
    thread::Builder::new()
        .name("meguri-signals".into())
        .spawn(move || {
            let (sig, times) = termination.wait();
            let code = 128 + sig;
            if times > 1 {
                exit(code);
            }
            stopper.quit(code);
            thread::spawn(move || {
                thread::sleep(STOP_PATIENCE);
                warn(format_args!(
                    "stopping took over {STOP_PATIENCE:?}; exiting"
                ));
                exit(code)
            });
            termination.wait();
            exit(code)
        })
        .map_err(|e| Error::Precondition(format!("signal thread: {e}")))?;
    server::register(cid, inbox.clone()).map_err(Error::Precondition)?;
    let _ = config.tx.send(config::Msg::Attach(inbox.clone()));
    if options.keys {
        input::spawn_keys(
            inbox.clone(),
            keys_active,
            left_ours,
            follows,
            config.tap.clone(),
            config.tx.clone(),
        )
        .map_err(Error::Precondition)?;
    }
    if options.commands_stdin {
        input::spawn_stdin(inbox.clone())
            .map_err(|e| Error::Precondition(format!("command input: {e}")))?;
    }
    workspace::run(mtm, cid, inbox)
}

/// Connects to the Dock bridge of this build, injecting it first if Dock has none,
/// and replacing it if Dock has another build's (the `run` using that one loses it).
pub fn connect_dock(sudo: SudoMode) -> Result<DockClient> {
    match DockClient::connect() {
        Ok(client) if client.hello().build_id == BUILD_ID => return Ok(client),
        // Without a terminal, sudo can inject only if it needs no password: do not
        // stop a bridge that may then not be replaced.
        Ok(client) if matches!(sudo, SudoMode::NonInteractive) => {
            return Err(Error::Precondition(format!(
                "Dock runs the bridge of build {}, not {BUILD_ID}, and with no terminal \
                 sudo cannot ask for the password to replace it. {}",
                client.hello().build_id,
                inject_hint()
            )));
        }
        Ok(client) => {
            eprintln!(
                "meguriwm: Dock runs the bridge of build {}; replacing it with {BUILD_ID}",
                client.hello().build_id
            );
            drop(client);
            DockBridge::stop()?;
        }
        Err(_) if matches!(sudo, SudoMode::Interactive) => {
            eprintln!("meguriwm: injecting the Dock bridge (sudo asks for the password)")
        }
        Err(_) => eprintln!("meguriwm: injecting the Dock bridge"),
    }
    DockBridge::ensure_injected(sudo).map_err(|e| match e {
        Error::PasswordRequired => Error::Precondition(format!("{e}. {}", inject_hint())),
        e => e,
    })
}

/// How to inject the bridge of this very binary from a terminal. It names the binary
/// by its path: a `meguriwm` found on PATH may be another build, whose bridge this one
/// would not take.
fn inject_hint() -> String {
    format!(
        "Run `{} dock inject --replace` in a terminal (for the launchd agent, `meguriwm \
         service start` does it); a waiting agent starts again by itself once it is there",
        exe()
    )
}

fn exe() -> String {
    std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "meguriwm".into())
}

/// Whether the process has a controlling terminal, which launchd never gives.
fn terminal() -> bool {
    std::fs::File::open("/dev/tty").is_ok()
}

/// How sudo asks for the password: on the terminal when there is one, else not at
/// all.
pub fn sudo_mode() -> SudoMode {
    if terminal() {
        SudoMode::Interactive
    } else {
        SudoMode::NonInteractive
    }
}

/// Parses `x,y,w,h` (global top-left points).
/// `x,y` in points.
pub fn parse_point(s: &str) -> Option<Point> {
    match numbers(s)?[..] {
        [x, y] => Some(Point { x, y }),
        _ => None,
    }
}

fn numbers(s: &str) -> Option<Vec<f64>> {
    s.split(',')
        .map(|p| p.trim().parse().ok().filter(|v: &f64| v.is_finite()))
        .collect()
}

pub fn parse_area(s: &str) -> Option<Rect> {
    match numbers(s)?[..] {
        [x, y, w, h] if w > 0.0 && h > 0.0 => Some(Rect::new(x, y, w, h)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_need_four_finite_numbers_and_a_positive_size() {
        assert_eq!(
            parse_area("10, 20,300,200"),
            Some(Rect::new(10.0, 20.0, 300.0, 200.0))
        );
        for bad in [
            "",
            "1,2,3",
            "1,2,3,4,5",
            "nan,0,10,10",
            "0,inf,10,10",
            "0,0,0,10",
            "0,0,10,-1",
        ] {
            assert_eq!(parse_area(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn points_need_two_finite_numbers() {
        assert_eq!(parse_point(" -5,7.5"), Some(Point { x: -5.0, y: 7.5 }));
        for bad in ["", "1", "1,2,3", "nan,0", "0,-inf"] {
            assert_eq!(parse_point(bad), None, "{bad:?}");
        }
    }
}
