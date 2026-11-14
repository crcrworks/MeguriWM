//! `meguriwm run`: tiles the windows of the apps named with `--manage`, and only
//! those. Prints what the core sees and does, like `debug watch`.
//!
//! Windows move through the Dock bridge, which must already run this build
//! (`meguriwm dock inject`); `run` itself never asks for privileges. They animate
//! as Hyprland's `windowsMove` does by default (800 ms along its `default` curve),
//! by their look only ([`crate::place`]), unless `--no-animations` is given, and
//! have Hyprland's default borders ([`crate::border`]) unless `--no-borders` is.
//!
//! On SIGHUP, SIGINT or SIGTERM, the windows parked by workspace switches are put
//! back first ([`meguri_core::workspace`]); a second signal, or [`STOP_PATIENCE`]
//! passing, ends the process at once.

use crate::{
    bridge,
    clock::Screen,
    core::{self, Tiler},
    debug::{self, Printer},
    input,
    observe::{server, workspace},
    place::Placer,
};
use meguri_core::{Animation, Rect, Scope, Settings, Style, Tiling};
use meguri_dock::{DockClient, Error, Preflight, Result};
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

/// How long stopping may take before the process ends anyway: putting the parked
/// windows back is one move request, which times out after 2 s.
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
    /// Bundle ids of the apps to tile. Required while MeguriWM is in development.
    pub manage: Vec<String>,
    pub area: Option<Rect>,
    pub keys: bool,
    pub commands_stdin: bool,
    pub redact: bool,
    /// Place windows at once.
    pub no_animations: bool,
    pub no_borders: bool,
}

pub fn run(options: Options) -> Result<()> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| Error::Precondition("run must start on the main thread".into()))?;
    if options.manage.is_empty() {
        return Err(Error::Precondition(
            "name the apps to tile with --manage <bundle-id>; during development MeguriWM \
             only places windows of apps named this way"
                .into(),
        ));
    }
    Preflight::inspect()?.validate()?;
    if !ax::is_trusted() {
        return Err(Error::Precondition(
            "Accessibility access is not granted. Allow the app that runs meguriwm \
             (for example the terminal) in System Settings > Privacy & Security > \
             Accessibility"
                .into(),
        ));
    }
    let dock = DockClient::connect().map_err(|e| {
        Error::Precondition(format!(
            "the Dock bridge is not reachable ({e}); run `meguriwm dock inject` first"
        ))
    })?;
    let dock = bridge::check(dock)?;
    let mut screen = None;
    let animation = if options.no_animations {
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
        screen.as_ref().map(|_| Animation::default())
    };
    let border = (!options.no_borders).then(Style::default);
    let keys_active = Arc::new(AtomicBool::new(false));
    let tiler = Tiler::new(
        Tiling::new(
            Scope::bundles(options.manage),
            Settings {
                area: options.area,
                border: border.map_or(0.0, |b| b.width),
                ..Settings::default()
            },
        ),
        Placer::new(dock, animation),
        keys_active.clone(),
        screen,
        border,
    );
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
    if options.keys {
        input::spawn_keys(inbox.clone(), keys_active).map_err(Error::Precondition)?;
    }
    if options.commands_stdin {
        input::spawn_stdin(inbox.clone())
            .map_err(|e| Error::Precondition(format!("command input: {e}")))?;
    }
    workspace::run(mtm, cid, inbox)
}

/// Parses `x,y,w,h` (global top-left points).
pub fn parse_area(s: &str) -> Option<Rect> {
    let v: Vec<f64> = s
        .split(',')
        .map(|p| p.trim().parse().ok().filter(|v: &f64| v.is_finite()))
        .collect::<Option<_>>()?;
    match v[..] {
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
}
