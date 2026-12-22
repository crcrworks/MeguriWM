use clap::{Args, Parser, Subcommand};
use meguri_core::{Point, Rect};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "meguriwm",
    version,
    about = "Performance-focused tiling window manager for macOS 26 and 27",
    after_help = "Run as the logged-in user. Only the injector helper is elevated.\n\
                  No security settings or scripting additions are installed.",
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check that this Mac can run MeguriWM.
    Doctor,
    /// Tile windows, until stopped.
    #[command(long_about = RUN_ABOUT)]
    Run(RunArgs),
    /// Run `meguriwm run` as a launchd agent of the logged-in user.
    #[command(long_about = SERVICE_ABOUT)]
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Check the Lua config.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Print the windows as MeguriWM sees them. It never moves, resizes or focuses
    /// windows.
    Debug {
        #[command(subcommand)]
        command: DebugCommand,
    },
    /// Manage the bridge MeguriWM injects into Dock.
    Dock {
        #[command(subcommand)]
        command: DockCommand,
    },
    /// Talk to a running MeguriWM over its IPC socket.
    Msg(crate::msg::MsgArgs),
}

const RUN_ABOUT: &str = "\
Tile windows, until stopped.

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

Moving the pointer focuses the window under it, as Hyprland's input.follow_mouse = 1
(the default) does; input.follow_mouse = 0 turns that off (but for going between a tile
and a floating window, unless input.float_switch_override_focus = 0 too).
A new window splits the focused tile, or the tile nearest the pointer, and takes the half
of it on the pointer's side (Hyprland's dwindle).

There are 10 workspaces in all, as Hyprland's: each display shows one, and switching to
one shown on another display focuses that display. The windows of the hidden ones are
parked in a corner of their display, one point left on it, and put back when `run`
stops. A display unplugged hands its workspaces to the first one left, and takes them
back (showing what it showed) when it comes again; displays are told apart by UUID.
`run` saves the workspaces as they change and when it stops: what each display shows,
the workspace and place in its tree of every window, and where floating windows of
hidden workspaces go back to. Started again, it puts the windows still open back (a window is
known by its number and its process, so not after its app quits or a logout).";

const SERVICE_ABOUT: &str = "\
Run `meguriwm run` as a launchd agent of the logged-in user.

The agent is ~/Library/LaunchAgents/com.heisannn.meguriwm.plist. It starts at login,
and again when `run` fails or crashes (not when the config's exit dispatcher ends it).
What `run` prints of the windows, and its warnings and errors, go to
~/Library/Logs/meguriwm/meguriwm.log (Console.app shows it under Log Reports).

launchd gives the agent no terminal, so sudo cannot ask for the password there, and
Dock is a new process at every login, without the bridge. Until it is injected, `run`
fails and launchd starts it again every 10 s; it waits so after logging in, and when
started before the bridge is there. `meguriwm service start` injects it, asking for the
password in the terminal it runs in, and starts the agent if it is not running; a
waiting agent then starts by itself. A running agent outlives a Dock restart: it moves
no windows until the bridge is back, and takes it as soon as it is.

macOS asks Accessibility access of the agent itself, not of the terminal. The agent runs
a copy of meguriwm in ~/Applications/MeguriWM.app (System Settings lists only app
bundles). `install`, `start` when the agent is not running, and `restart` make the
bundle again from the meguriwm that runs them, so after a rebuild `meguriwm service
restart` runs the new build; a running agent's binary is not replaced. Add the app once
with + in System Settings > Privacy & Security > Accessibility. It is signed with a
self-signed certificate, \"MeguriWM Local Signing\", made in the login keychain the
first time, so the access stays across rebuilds.";

#[derive(Debug, Args)]
pub struct RunArgs {
    /// The Lua config, instead of the usual place.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Tile the windows of this app only (repeatable).
    #[arg(long, value_name = "BUNDLE_ID", conflicts_with = "exclude")]
    pub manage: Vec<String>,
    /// Do not tile the windows of this app (repeatable).
    #[arg(long, value_name = "BUNDLE_ID")]
    pub exclude: Vec<String>,
    /// Lay out in this rectangle (global points) instead of the display's visible frame.
    #[arg(long, value_name = "X,Y,W,H", value_parser = area, allow_hyphen_values = true)]
    pub area: Option<Rect>,
    /// Insert new windows as if the pointer were here, and never move the real
    /// pointer, for tests.
    #[arg(long, value_name = "X,Y", value_parser = point, allow_hyphen_values = true)]
    pub pointer: Option<Point>,
    /// Turn the key and mouse bindings off, and focus following the pointer.
    #[arg(long)]
    pub no_keys: bool,
    /// Read commands from standard input, one per line.
    ///
    /// The commands are `focus|swap <left|right|up|down> [window]`, `float [toggle|on|off] [window]`, `workspace
    /// <1-10|+N|-N|r+N|r-N|r~N> [window]`, `movetoworkspace|movetoworkspacesilent
    /// <1-10|+N|-N|r+N|r-N|r~N> [window]`, `resize <x> <y> [window]` and `drag <left|right> <press|move|release>
    /// <x> <y>`; for displays, `focusmonitor <mon>`, `movewindow
    /// <left|right|up|down|mon:<mon>> [window]`, `movewindowsilent mon:<mon> [window]`,
    /// `focusworkspaceoncurrentmonitor <ws>`, `moveworkspacetomonitor <ws> <mon>`,
    /// `movecurrentworkspacetomonitor <mon>` and `swapactiveworkspaces <mon> <mon>`.
    #[arg(long)]
    pub commands_stdin: bool,
    /// Place windows at once, whatever the config says.
    #[arg(long)]
    pub no_animations: bool,
    /// Draw no borders, whatever the config says.
    #[arg(long)]
    pub no_borders: bool,
    /// Resize windows by scaling instead of clipping, for comparisons, whatever
    /// `meguriwm.resize.scale` says.
    #[arg(long)]
    pub no_clip: bool,
    /// While a resize drag goes on, show only the borders where it has the windows,
    /// leaving the windows as they are until it ends (when clipping), whatever
    /// `meguriwm.resize.drag_outline` says.
    #[arg(long)]
    pub drag_outline: bool,
    /// The session file, instead of $XDG_STATE_HOME/meguriwm/session or
    /// ~/.local/state/meguriwm/session.
    #[arg(long, value_name = "FILE")]
    pub state: Option<PathBuf>,
    /// Start without the saved session (it is still saved).
    #[arg(long)]
    pub no_restore: bool,
    /// Hide window titles and app names in what is printed.
    #[arg(long)]
    pub redact: bool,
    /// The IPC socket, instead of $MEGURIWM_SOCKET or the per-user default.
    #[arg(long, value_name = "PATH")]
    pub socket: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Write the launchd agent, running `meguriwm run` with these arguments.
    Install {
        /// Arguments for `meguriwm run`, after `--`.
        #[arg(last = true, value_name = "RUN_ARGS")]
        run_args: Vec<String>,
    },
    /// Stop the agent and remove it.
    Uninstall,
    /// Start the agent, writing it first if it is not there.
    Start,
    /// Stop the agent. It starts again at the next login.
    Stop,
    /// Stop the agent and start it again, as it is written now, with the meguriwm
    /// that runs this copied into its app bundle.
    Restart,
    /// Print whether the agent is written and running.
    Status,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Run the config to see what it sets and binds, and print its errors and what in
    /// it has no effect in MeguriWM.
    ///
    /// It starts no command and runs no binding, timer or event (its own Lua code,
    /// os.execute included, does run).
    Check {
        /// The config, instead of the usual place.
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum DebugCommand {
    /// Print the windows once.
    Windows(DebugArgs),
    /// Print the windows as they change, until stopped.
    Watch(DebugArgs),
}

#[derive(Debug, Args)]
pub struct DebugArgs {
    /// Hide window titles and app names.
    #[arg(long)]
    pub redact: bool,
}

#[derive(Debug, Subcommand)]
pub enum DockCommand {
    /// Same as `meguriwm doctor`.
    #[command(hide = true)]
    Doctor,
    /// Write the helper and the payload of this build, and print how they would run.
    Prepare,
    /// Inject the bridge of this build into Dock, unless it is there already.
    Inject {
        /// Read the sudo password from standard input.
        #[arg(long)]
        sudo_stdin: bool,
        /// Stop the bridge of another build first, instead of failing.
        #[arg(long)]
        replace: bool,
    },
    /// Print the bridge running in Dock.
    Status,
    /// Stop the bridge. Its code stays loaded until Dock exits.
    Stop,
}

fn area(s: &str) -> Result<Rect, String> {
    crate::run::parse_area(s).ok_or_else(|| "takes x,y,width,height in points".into())
}

fn point(s: &str) -> Result<Point, String> {
    crate::run::parse_point(s).ok_or_else(|| "takes x,y in points".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn manage_and_exclude_do_not_go_together() {
        let r = Cli::try_parse_from(["meguriwm", "run", "--manage", "a", "--exclude", "b"]);
        assert!(r.is_err());
    }

    #[test]
    fn coordinates_may_be_negative() {
        let cli = Cli::try_parse_from([
            "meguriwm",
            "run",
            "--area",
            "-1440,0,1440,900",
            "--pointer",
            "-5,7",
        ])
        .unwrap();
        match cli.command {
            Command::Run(a) => {
                assert_eq!(a.area, Some(Rect::new(-1440.0, 0.0, 1440.0, 900.0)));
                assert_eq!(a.pointer, Some(Point { x: -5.0, y: 7.0 }));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn service_install_takes_run_arguments_after_a_separator() {
        let cli =
            Cli::try_parse_from(["meguriwm", "service", "install", "--", "--no-borders"]).unwrap();
        match cli.command {
            Command::Service {
                command: ServiceCommand::Install { run_args },
            } => assert_eq!(run_args, ["--no-borders"]),
            other => panic!("{other:?}"),
        }
    }
}
