mod border;
mod bridge;
mod clock;
mod config;
mod core;
mod cover;
mod debug;
mod input;
mod observe;
mod place;
mod run;
mod session;

use meguri_dock::{BUILD_ID, DockBridge, DockInfo, PROTOCOL_VERSION, Preflight, Result, SudoMode};
fn info(i: DockInfo) {
    println!(
        "Dock PID: {}\nUID: {}\nProcess start: {} us\nProtocol: {}\nPayload build: {}\nSkyLight connection: {}\nCapabilities: {:#x}",
        i.process.pid,
        i.process.uid,
        i.process.start_us,
        PROTOCOL_VERSION,
        i.build_id,
        i.skylight_connection,
        i.capabilities
    );
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["doctor"] | ["dock", "doctor"] => {
            let p = Preflight::inspect()?;
            println!(
                "macOS: {}\n{}\nKernel boot args: {}\nDock PID: {}\nUID: {}\nBuild: {}\nCompeting WMs: {}",
                p.macos,
                p.sip,
                p.boot_args,
                p.dock.pid,
                p.dock.uid,
                BUILD_ID,
                p.competing_processes.join(", ")
            );
            p.validate()?;
            println!("Prerequisites: ready");
        }
        ["dock", "prepare"] => {
            let p = DockBridge::prepare()?;
            println!(
                "injector={}\npayload={}\npid={}\nuid={}\nstart_us={}",
                p.injector.display(),
                p.payload.display(),
                p.dock.pid,
                p.dock.uid,
                p.dock.start_us
            );
        }
        ["dock", "inject"] => info(DockBridge::ensure_injected(SudoMode::Interactive)?.info()?),
        ["dock", "inject", "--sudo-stdin"] => {
            info(DockBridge::ensure_injected(SudoMode::Stdin)?.info()?)
        }
        ["debug", mode @ ("windows" | "watch"), flags @ ..] => {
            let mut options = debug::Options::default();
            for flag in flags {
                match *flag {
                    "--redact" => options.redact = true,
                    _ => {
                        return Err(meguri_dock::Error::Precondition(format!(
                            "unknown flag {flag}; use --help"
                        )));
                    }
                }
            }
            let mode = if *mode == "windows" {
                debug::Mode::Windows
            } else {
                debug::Mode::Watch
            };
            debug::run(mode, options)?;
        }
        ["run", flags @ ..] => {
            let mut options = run::Options {
                keys: true,
                ..run::Options::default()
            };
            let mut flags = flags.iter();
            while let Some(flag) = flags.next() {
                match *flag {
                    "--manage" => options.manage.push(value(flags.next(), flag)?.to_owned()),
                    "--exclude" => options.exclude.push(value(flags.next(), flag)?.to_owned()),
                    "--area" => {
                        let area = value(flags.next(), flag)?;
                        options.area = Some(run::parse_area(area).ok_or_else(|| {
                            meguri_dock::Error::Precondition(format!(
                                "--area takes x,y,width,height in points, got {area:?}"
                            ))
                        })?);
                    }
                    "--pointer" => {
                        let at = value(flags.next(), flag)?;
                        options.pointer = Some(run::parse_point(at).ok_or_else(|| {
                            meguri_dock::Error::Precondition(format!(
                                "--pointer takes x,y in points, got {at:?}"
                            ))
                        })?);
                    }
                    "--config" => {
                        options.config = Some(value(flags.next(), flag)?.into());
                    }
                    "--state" => {
                        options.state = Some(value(flags.next(), flag)?.into());
                    }
                    "--no-restore" => options.no_restore = true,
                    "--no-keys" => options.keys = false,
                    "--commands-stdin" => options.commands_stdin = true,
                    "--no-animations" => options.no_animations = true,
                    "--no-borders" => options.no_borders = true,
                    "--redact" => options.redact = true,
                    _ => {
                        return Err(meguri_dock::Error::Precondition(format!(
                            "unknown flag {flag}; use --help"
                        )));
                    }
                }
            }
            if !options.manage.is_empty() && !options.exclude.is_empty() {
                return Err(meguri_dock::Error::Precondition(
                    "--exclude applies to every app, so it cannot go with --manage".into(),
                ));
            }
            run::run(options)?;
        }
        ["config", "check", flags @ ..] => {
            let explicit = match flags {
                [] => None,
                ["--config", path] => Some((*path).into()),
                _ => {
                    return Err(meguri_dock::Error::Precondition(
                        "config check takes only --config <file>; use --help".into(),
                    ));
                }
            };
            let ok = config::check(explicit).map_err(meguri_dock::Error::Precondition)?;
            if !ok {
                std::process::exit(1);
            }
        }
        ["dock", "status"] => info(DockBridge::status()?),
        ["dock", "stop"] => {
            DockBridge::stop()?;
            println!("Dock bridge stopped; dylib stays mapped until Dock exits");
        }
        [] | ["--help"] | ["-h"] => help(),
        _ => {
            return Err(meguri_dock::Error::Precondition(
                "unknown command; use --help".into(),
            ));
        }
    }
    Ok(())
}
fn value<'a>(v: Option<&&'a str>, flag: &str) -> Result<&'a str> {
    v.copied()
        .ok_or_else(|| meguri_dock::Error::Precondition(format!("{flag} needs a value")))
}

fn help() {
    println!(
        "MeguriWM

  meguriwm doctor
  meguriwm run [--config <file>] [--manage <bundle-id>]... [--exclude <bundle-id>]...
               [--area x,y,w,h] [--pointer x,y] [--no-keys] [--commands-stdin]
               [--no-animations] [--no-borders] [--state <file>] [--no-restore]
               [--redact]
  meguriwm config check [--config <file>]
  meguriwm debug windows [--redact]
  meguriwm debug watch [--redact]
  meguriwm dock prepare
  meguriwm dock inject [--sudo-stdin]
  meguriwm dock status
  meguriwm dock stop

Run as the logged-in user. Only the injector helper is elevated.
No security settings or scripting additions are installed.
`debug` only observes: it never moves, resizes or focuses windows.

`run` tiles the windows of every regular app but the ones named with --exclude, or, with
--manage, of the apps named that way only. It needs the Dock bridge of this build, and
injects it (asking sudo for the helper) when Dock has none or another build's. --area
lays out in that rectangle instead of the display's visible frame.
The config is Lua, written as Hyprland's is (hl.config, hl.bind, hl.dsp, ...; SUPER is
Option unless meguriwm.super = \"command\"). It is read from --config, else
$MEGURIWM_CONFIG, else $XDG_CONFIG_HOME/meguriwm/meguriwm.lua or
~/.config/meguriwm/meguriwm.lua, and loaded again when it changes. Without a file, the
built-in config gives Hyprland's defaults (gaps 5 and 20, a 1 pt border, 800 ms
animations) and these bindings, which act while an app in scope is frontmost:
    alt-h/j/k/l              focus left/down/up/right
    alt-shift-h/j/k/l        swap left/down/up/right
    alt-shift-space          toggle-float
    alt-equal, alt-minus     resize +150+150, -150-150 (the split right and down)
    alt-1 .. alt-0           workspace-1 .. workspace-10
    alt-shift-1 .. alt-0     movetoworkspace-1 .. movetoworkspace-10
    alt-leftdrag             move the window under the pointer
    alt-rightdrag            resize the window under the pointer
`config check` runs the config to see what it sets and binds, but starts no command
and runs no binding, timer or event (its own Lua code, os.execute included, does
run), and prints its errors and what in it has no effect in MeguriWM.
--no-animations places windows at once and --no-borders draws no borders, whatever the
config says; --no-keys turns the key and mouse bindings off, and focus following the
pointer.
Moving the pointer focuses the window under it, as Hyprland's input.follow_mouse = 1
(the default) does; input.follow_mouse = 0 turns that off (but for going between a tile
and a floating window, unless input.float_switch_override_focus = 0 too).
A new window splits the focused tile, or the tile nearest the pointer, and takes the half
of it on the pointer's side (Hyprland's dwindle); --pointer uses that point instead of the
pointer, for tests.
Every Space has 10 workspaces; the windows of the hidden ones are parked in a corner
of their display, one point left on it, and put back when `run` stops.
`run` saves the workspaces as they change and when it stops: what each Space shows, the
workspace and place in its tree of every window, and where floating windows of hidden
workspaces go back to. Started again, it puts the windows still open back (a window is
known by its number and its process, so not after its app quits or a logout). The file is
--state, else $XDG_STATE_HOME/meguriwm/session or ~/.local/state/meguriwm/session;
--no-restore starts afresh (and still saves).
--commands-stdin reads `focus|swap <left|right|up|down> [window]`,
`float [toggle|on|off] [window]`, `workspace <1-10|+N|-N> [window]`,
`movetoworkspace|movetoworkspacesilent <1-10|+N|-N> [window]`, `resize <x> <y> [window]`
and `drag <left|right> <press|move|release> <x> <y>` lines."
    );
}

fn main() {
    if let Err(e) = run() {
        eprintln!("meguriwm: {e}");
        std::process::exit(1)
    }
}
