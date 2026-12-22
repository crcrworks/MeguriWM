use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "meguribar",
    version,
    about = "Programmable native status bar for macOS 26 and 27, integrated with MeguriWM",
    after_help = "Without a subcommand, `meguribar` is `meguribar run`."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    /// The command to run: a bare `meguribar` runs the bar.
    pub fn into_command(self) -> Command {
        self.command
            .unwrap_or_else(|| Command::Run(RunArgs::default()))
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show the bar, until stopped.
    #[command(long_about = RUN_ABOUT)]
    Run(RunArgs),
    /// Check the Lua config.
    Config(ConfigArgs),
    /// Run `meguribar run` as a launchd agent of the logged-in user.
    #[command(long_about = SERVICE_ABOUT)]
    Service(ServiceArgs),
}

const RUN_ABOUT: &str = "\
Show the bar, until stopped.

The config is Lua. It is read from --config, else $MEGURIBAR_CONFIG, else
$XDG_CONFIG_HOME/meguribar/meguribar.lua or ~/.config/meguribar/meguribar.lua, and loaded
again when it changes; without a file, the built-in config is used. The bar talks to
MeguriWM over the socket given with --socket, else $MEGURIWM_SOCKET or the per-user
default, and connects again whenever MeguriWM starts.";

const SERVICE_ABOUT: &str = "\
Run `meguribar run` as a launchd agent of the logged-in user.

The agent is ~/Library/LaunchAgents/com.heisannn.meguribar.plist. It starts at login, and
again when `run` fails or crashes. What `run` prints, and its warnings and errors, go to
~/Library/Logs/meguribar/meguribar.log. The agent runs the meguribar binary that
installed it, where it is: after moving or rebuilding it elsewhere, install again.
meguribar uses public APIs only, and needs no Accessibility access.";

#[derive(Debug, Default, Args)]
pub struct RunArgs {
    /// The Lua config, instead of the usual place.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// MeguriWM's IPC socket, instead of $MEGURIWM_SOCKET or the per-user default.
    #[arg(long, value_name = "PATH")]
    pub socket: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommand,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Run the config and print its errors, without showing the bar.
    Check {
        /// The config, instead of the usual place.
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
    },
}

#[derive(Debug, Args)]
pub struct ServiceArgs {
    #[command(subcommand)]
    pub command: ServiceCommand,
}

#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Write the launchd agent, running `meguribar run` with these arguments.
    Install {
        /// Arguments for `meguribar run`, after `--`.
        #[arg(last = true, value_name = "RUN_ARGS")]
        run_args: Vec<String>,
    },
    /// Stop the agent and remove it.
    Uninstall,
    /// Start the agent, writing it first if it is not there.
    Start,
    /// Stop the agent. It starts again at the next login.
    Stop,
    /// Stop the agent and start it again, as it is written now.
    Restart,
    /// Print whether the agent is written and running.
    Status,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse(args: &[&str]) -> Command {
        Cli::try_parse_from(args).unwrap().into_command()
    }

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn a_bare_meguribar_runs_the_bar() {
        match parse(&["meguribar"]) {
            Command::Run(a) => {
                assert_eq!(a.config, None);
                assert_eq!(a.socket, None);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn run_takes_a_config_and_a_socket() {
        match parse(&[
            "meguribar",
            "run",
            "--config",
            "a.lua",
            "--socket",
            "/tmp/s",
        ]) {
            Command::Run(a) => {
                assert_eq!(a.config, Some("a.lua".into()));
                assert_eq!(a.socket, Some("/tmp/s".into()));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn config_check_takes_a_config() {
        match parse(&["meguribar", "config", "check", "--config", "a.lua"]) {
            Command::Config(ConfigArgs {
                command: ConfigCommand::Check { config },
            }) => assert_eq!(config, Some("a.lua".into())),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn service_install_takes_run_arguments_after_a_separator() {
        match parse(&["meguribar", "service", "install", "--", "--config", "a.lua"]) {
            Command::Service(ServiceArgs {
                command: ServiceCommand::Install { run_args },
            }) => assert_eq!(run_args, ["--config", "a.lua"]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn service_install_takes_any_argument_after_the_separator() {
        // They are checked against `run` by the service, not here.
        match parse(&["meguribar", "service", "install", "--", "--bad-flag"]) {
            Command::Service(ServiceArgs {
                command: ServiceCommand::Install { run_args },
            }) => assert_eq!(run_args, ["--bad-flag"]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn service_subcommands_parse() {
        for (name, want) in [
            ("uninstall", "Uninstall"),
            ("start", "Start"),
            ("stop", "Stop"),
            ("restart", "Restart"),
            ("status", "Status"),
        ] {
            match parse(&["meguribar", "service", name]) {
                Command::Service(ServiceArgs { command }) => {
                    assert_eq!(format!("{command:?}"), want)
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn unknown_run_flags_are_rejected() {
        assert!(Cli::try_parse_from(["meguribar", "run", "--bad-flag"]).is_err());
    }
}
