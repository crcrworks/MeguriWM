mod border;
mod bridge;
mod bundle;
mod cli;
mod clock;
mod config;
mod core;
mod cover;
mod debug;
mod decor;
mod input;
mod ipc;
mod msg;
mod observe;
mod place;
mod query;
mod run;
mod service;
mod session;

use clap::Parser as _;
use cli::{Cli, Command, ConfigCommand, DebugCommand, DockCommand};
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
fn doctor() -> Result<()> {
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
    Ok(())
}

fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Doctor => doctor()?,
        Command::Run(a) => run::run(run::Options {
            manage: a.manage,
            exclude: a.exclude,
            area: a.area,
            pointer: a.pointer,
            keys: !a.no_keys,
            commands_stdin: a.commands_stdin,
            config: a.config,
            redact: a.redact,
            no_animations: a.no_animations,
            no_borders: a.no_borders,
            no_clip: a.no_clip,
            drag_outline: a.drag_outline,
            state: a.state,
            no_restore: a.no_restore,
            socket: a.socket,
        })?,
        Command::Msg(args) => std::process::exit(msg::run(args)),
        Command::Service { command } => service::run(command)?,
        Command::Config {
            command: ConfigCommand::Check { config },
        } => {
            let ok = config::check(config).map_err(meguri_dock::Error::Precondition)?;
            if !ok {
                std::process::exit(1);
            }
        }
        Command::Debug { command } => {
            let (mode, args) = match command {
                DebugCommand::Windows(a) => (debug::Mode::Windows, a),
                DebugCommand::Watch(a) => (debug::Mode::Watch, a),
            };
            debug::run(
                mode,
                debug::Options {
                    redact: args.redact,
                },
            )?;
        }
        Command::Dock { command } => match command {
            DockCommand::Doctor => doctor()?,
            DockCommand::Prepare => {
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
            DockCommand::Inject {
                sudo_stdin,
                replace,
            } => {
                let sudo = if sudo_stdin {
                    SudoMode::Stdin
                } else {
                    run::sudo_mode()
                };
                let mut client = if replace {
                    run::connect_dock(sudo)?
                } else {
                    DockBridge::ensure_injected(sudo)?
                };
                info(client.info()?)
            }
            DockCommand::Status => info(DockBridge::status()?),
            DockCommand::Stop => {
                DockBridge::stop()?;
                println!("Dock bridge stopped; dylib stays mapped until Dock exits");
            }
        },
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("meguriwm: {e}");
        std::process::exit(1)
    }
}
