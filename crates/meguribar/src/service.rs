//! `meguribar service`: the bar as a launchd agent of the logged-in user.
//!
//! The bar uses public APIs only, so unlike MeguriWM's agent it needs no app bundle
//! (for an Accessibility entry) and nothing injected before it starts: the plist runs
//! the meguribar binary that installed it, where it is.

use crate::cli::{Cli, Command as CliCommand, RunArgs, ServiceCommand};
use clap::{Parser as _, error::ErrorKind};
use std::{
    fmt::{self, Write as _},
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const LABEL: &str = "com.heisannn.meguribar";

/// Why a `service` command could not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub fn run(command: ServiceCommand) -> Result<()> {
    let agent = Agent::locate()?;
    match command {
        ServiceCommand::Install { run_args } => {
            agent.install(&run_args)?;
            if agent.loaded() {
                println!(
                    "launchd keeps the definition it loaded; `meguribar service restart` \
                     loads this one"
                );
            }
        }
        ServiceCommand::Uninstall => {
            if agent.loaded() {
                agent.bootout()?;
                println!("Stopped {LABEL}");
            }
            match fs::remove_file(&agent.plist) {
                Ok(()) => println!("Removed {}", agent.plist.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    println!("{LABEL} is not installed")
                }
                Err(e) => return Err(io("remove the launchd agent", e)),
            }
        }
        ServiceCommand::Start => {
            if !agent.plist.exists() {
                agent.install(&[])?;
            }
            match agent.state() {
                Some(State { pid: Some(pid), .. }) => {
                    println!("{LABEL} is already running (pid {pid})");
                }
                // Loaded but not running: it failed or exited, and launchd may be about
                // to start it again with the definition it loaded then. Unload it first
                // so that the plist as it is now is the one that runs.
                loaded => {
                    agent.check_program()?;
                    if loaded.is_some() {
                        agent.bootout()?;
                    }
                    agent.bootstrap()?;
                    println!("Started {LABEL}");
                }
            }
        }
        ServiceCommand::Stop => {
            if agent.loaded() {
                agent.bootout()?;
                println!("Stopped {LABEL}; it starts again at the next login");
            } else {
                println!("{LABEL} is not running");
            }
        }
        ServiceCommand::Restart => {
            if !agent.plist.exists() {
                return Err(Error(format!(
                    "{LABEL} is not installed; use `meguribar service install` or `start`"
                )));
            }
            // Checked before the agent stops: if it fails, the agent keeps running.
            agent.check_program()?;
            if agent.loaded() {
                agent.bootout()?;
            }
            agent.bootstrap()?;
            println!("Restarted {LABEL}");
        }
        ServiceCommand::Status => agent.status(),
    }
    Ok(())
}

struct Agent {
    uid: u32,
    plist: PathBuf,
    log: PathBuf,
}

#[derive(Debug, Default, PartialEq)]
struct State {
    state: String,
    /// The program of the definition launchd loaded, which may not be the plist's
    /// any more.
    program: Option<PathBuf>,
    pid: Option<u32>,
    last_exit: Option<String>,
    last_signal: Option<String>,
}

impl Agent {
    fn locate() -> Result<Self> {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| Error("HOME is not set".into()))?;
        Ok(Self {
            // SAFETY: getuid cannot fail.
            uid: unsafe { libc::getuid() },
            plist: home.join(format!("Library/LaunchAgents/{LABEL}.plist")),
            log: home.join("Library/Logs/meguribar/meguribar.log"),
        })
    }

    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    fn target(&self) -> String {
        format!("gui/{}/{LABEL}", self.uid)
    }

    fn install(&self, run_args: &[String]) -> Result<()> {
        check_run_args(run_args)?;
        let exe = std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|e| io("find the meguribar binary", e))?;
        if !exe.is_file() {
            return Err(Error(format!("{} is not a file", exe.display())));
        }
        if is_debug_build(&exe) {
            eprintln!(
                "meguribar: warning: the agent runs {}, a debug build that `cargo build` \
                 replaces; install from a release build to keep it as it is",
                exe.display()
            );
        }
        let mut program = vec![path_str(&exe)?.to_owned(), "run".to_owned()];
        // launchd starts the agent in /: paths are made absolute against the directory
        // `install` runs in, as `run` there would take them.
        program.extend(absolute_args(run_args)?);
        // launchd starts the agent with a bare environment: keep the PATH that
        // `bar.exec` looks commands up in, and where the config and the socket are.
        let mut env = Vec::new();
        if let Ok(path) = std::env::var("PATH") {
            env.push(("PATH".to_owned(), path));
        }
        for k in ["MEGURIBAR_CONFIG", "MEGURIWM_SOCKET", "XDG_CONFIG_HOME"] {
            if let Some(v) = std::env::var_os(k).filter(|v| !v.is_empty()) {
                env.push((k.to_owned(), absolute(&v)?));
            }
        }
        // A config that is not there or does not load would make launchd start the
        // agent again every ThrottleInterval, for nothing.
        let var = |k: &str| {
            env.iter()
                .find(|(name, _)| name == k)
                .map(|(_, v)| v.into())
        };
        check_agent_config(
            &program[2..],
            var("MEGURIBAR_CONFIG"),
            var("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )?;
        for dir in [self.plist.parent(), self.log.parent()]
            .into_iter()
            .flatten()
        {
            fs::create_dir_all(dir).map_err(|e| io("create a directory", e))?;
        }
        write_atomically(&self.plist, &plist(&program, &env, path_str(&self.log)?))?;
        println!("Wrote {}\n  {}", self.plist.display(), program.join(" "));
        Ok(())
    }

    /// The plist must name a binary that is there, or launchd would fail to start it
    /// again and again.
    fn check_program(&self) -> Result<()> {
        let program = self.program()?;
        if program.is_file() {
            Ok(())
        } else {
            Err(Error(format!(
                "{} runs {}, which is not there any more; write it again with \
                 `meguribar service install`",
                self.plist.display(),
                program.display()
            )))
        }
    }

    fn program(&self) -> Result<PathBuf> {
        let out = Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments.0", "raw", "-o", "-"])
            .arg(&self.plist)
            .stderr(Stdio::null())
            .output()
            .map_err(|e| io("run plutil", e))?;
        let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !out.status.success() || path.is_empty() {
            return Err(Error(format!(
                "{} has no program; write it again with `meguribar service install`",
                self.plist.display()
            )));
        }
        Ok(path.into())
    }

    fn loaded(&self) -> bool {
        self.state().is_some()
    }

    fn state(&self) -> Option<State> {
        let out = Command::new("/bin/launchctl")
            .args(["print", &self.target()])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| State::parse(&String::from_utf8_lossy(&out.stdout)))
    }

    fn bootstrap(&self) -> Result<()> {
        let args = ["bootstrap", &self.domain(), path_str(&self.plist)?];
        // Just after a bootout, the label may still be taken for a moment, which
        // bootstrap reports as an I/O error (5): retry that one for a while.
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let out = launchctl(&args)?;
            match out.status.code() {
                Some(0) => return Ok(()),
                Some(5) if Instant::now() < until => thread::sleep(Duration::from_millis(100)),
                _ => return Err(failed(&args, &out)),
            }
        }
    }

    /// Unloads the agent, and waits for it to be gone: launchd may return before the
    /// bar has exited, or say the bootout is in progress (36), and a bootstrap then
    /// would find the label taken.
    fn bootout(&self) -> Result<()> {
        let target = self.target();
        let args = ["bootout", &target];
        let out = launchctl(&args)?;
        if !out.status.success() && out.status.code() != Some(36) && self.loaded() {
            return Err(failed(&args, &out));
        }
        let until = Instant::now() + Duration::from_secs(EXIT_TIMEOUT + 2);
        while self.loaded() {
            if Instant::now() >= until {
                return Err(Error(
                    "timed out waiting for the launchd agent to stop".into(),
                ));
            }
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    fn status(&self) {
        if !self.plist.exists() {
            println!("{LABEL}: not installed");
            return;
        }
        println!("{LABEL}: installed at {}", self.plist.display());
        let program = self.program();
        match &program {
            Ok(p) if p.is_file() => println!("Program: {}", p.display()),
            Ok(p) => println!("Program: {} (not there any more)", p.display()),
            Err(e) => println!("Program: {e}"),
        }
        match self.state() {
            None => println!("State: not loaded"),
            Some(s) => {
                if let Some(loaded) = &s.program
                    && program.as_ref().ok() != Some(loaded)
                {
                    println!(
                        "Loaded: {} (`meguribar service restart` loads the plist)",
                        loaded.display()
                    );
                }
                println!("State: {}", s.describe());
                if let Some(code) = s.last_exit {
                    println!("Last exit: {code}");
                }
                if let Some(signal) = s.last_signal {
                    println!("Last terminating signal: {signal}");
                }
            }
        }
        println!("Log: {}", self.log.display());
    }
}

impl State {
    fn parse(text: &str) -> Self {
        let mut state = Self::default();
        for line in text.lines() {
            // Top-level keys are indented by one tab.
            let Some(line) = line.strip_prefix('\t') else {
                continue;
            };
            if line.starts_with('\t') {
                continue;
            }
            let Some((key, value)) = line.split_once(" = ") else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "state" => state.state = value.to_owned(),
                "program" => state.program = Some(value.into()),
                "pid" => state.pid = value.parse().ok(),
                "last exit code" => state.last_exit = Some(value.to_owned()),
                "last terminating signal" => state.last_signal = Some(value.to_owned()),
                _ => (),
            }
        }
        state
    }

    fn describe(&self) -> String {
        let state = if self.state.is_empty() {
            "loaded"
        } else {
            &self.state
        };
        match self.pid {
            Some(pid) => format!("{state} (pid {pid})"),
            None => state.to_owned(),
        }
    }
}

/// The agent's ExitTimeOut: how long launchd waits after SIGTERM before SIGKILL.
/// The bar has nothing to put back when it stops.
const EXIT_TIMEOUT: u64 = 3;

/// The arguments must be ones `run` takes, or the agent would fail at every start.
fn check_run_args(run_args: &[String]) -> Result<RunArgs> {
    Cli::try_parse_from(
        ["meguribar", "run"]
            .into_iter()
            .map(String::from)
            .chain(run_args.iter().cloned()),
    )
    .map(|cli| match cli.into_command() {
        CliCommand::Run(args) => args,
        _ => unreachable!("parsed as `meguribar run`"),
    })
    .map_err(|e| {
        Error(match e.kind() {
            ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                "arguments for run: --help and --version print and exit, so the agent \
                 would do nothing; `meguribar run --help` lists what it takes"
                    .into()
            }
            _ => {
                let message = e.to_string();
                let first = message.lines().next().unwrap_or_default();
                format!("arguments for run: {}", first.trim_start_matches("error: "))
            }
        })
    })
}

/// The config the agent would load, with the arguments (already absolute) and the
/// environment the plist gives it, must load: `meguribar config check` for it.
fn check_agent_config(
    run_args: &[String],
    env_config: Option<std::ffi::OsString>,
    xdg_config_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<()> {
    let config = check_run_args(run_args)?.config;
    let source = crate::lua::resolve_with(config.as_deref(), env_config, xdg_config_home, home)
        .map_err(|e| Error(format!("the agent's config: {e}")))?;
    // The built-in config always loads; it is checked by meguribar's own tests.
    let Some(path) = &source.path else {
        return Ok(());
    };
    crate::lua::check_config(Some(path)).map_err(|e| {
        Error(format!(
            "the agent's config does not load, so the agent would fail at every start; \
             `meguribar config check --config {}` shows why: {e}",
            path.display()
        ))
    })
}

/// `target/debug/meguribar`, or `target/<triple>/debug/meguribar` with `--target`.
fn is_debug_build(exe: &Path) -> bool {
    let parts: Vec<_> = exe.components().map(|c| c.as_os_str()).collect();
    parts
        .iter()
        .enumerate()
        .any(|(i, p)| *p == "target" && parts[i + 1..].iter().take(2).any(|q| *q == "debug"))
}

/// Written beside it and renamed over it, so that launchd never reads half a plist.
fn write_atomically(path: &Path, contents: &str) -> Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| Error(format!("{} has no file name", path.display())))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    let result = fs::write(&tmp, contents).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| io("write the launchd agent", e))
}

fn launchctl(args: &[&str]) -> Result<Output> {
    Command::new("/bin/launchctl")
        .args(args)
        .output()
        .map_err(|e| io("run launchctl", e))
}

fn failed(args: &[&str], out: &Output) -> Error {
    Error(format!(
        "launchctl {} failed ({}): {}",
        args.join(" "),
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

fn absolute_args(args: &[String]) -> Result<Vec<String>> {
    const PATHS: [&str; 2] = ["--config", "--socket"];
    let mut out = Vec::with_capacity(args.len());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if PATHS.contains(&arg.as_str()) {
            out.push(arg.clone());
            if let Some(value) = args.next() {
                out.push(absolute(value.as_ref())?);
            }
        } else if let Some((flag, value)) = arg.split_once('=').filter(|(f, _)| PATHS.contains(f)) {
            out.push(format!("{flag}={}", absolute(value.as_ref())?));
        } else {
            out.push(arg.clone());
        }
    }
    Ok(out)
}

fn absolute(path: &std::ffi::OsStr) -> Result<String> {
    let path = std::path::absolute(path).map_err(|e| io("make a path absolute", e))?;
    Ok(path_str(&path)?.to_owned())
}

fn io(action: &str, e: std::io::Error) -> Error {
    Error(format!("{action}: {e}"))
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error(format!("{} is not UTF-8", path.display())))
}

fn plist(program: &[String], env: &[(String, String)], log: &str) -> String {
    let mut s = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n",
    );
    let _ = writeln!(
        s,
        "\t<key>Label</key>\n\t<string>{}</string>",
        escape(LABEL)
    );
    s.push_str("\t<key>ProgramArguments</key>\n\t<array>\n");
    for arg in program {
        let _ = writeln!(s, "\t\t<string>{}</string>", escape(arg));
    }
    s.push_str("\t</array>\n");
    if !env.is_empty() {
        s.push_str("\t<key>EnvironmentVariables</key>\n\t<dict>\n");
        for (k, v) in env {
            let _ = writeln!(
                s,
                "\t\t<key>{}</key>\n\t\t<string>{}</string>",
                escape(k),
                escape(v)
            );
        }
        s.push_str("\t</dict>\n");
    }
    // Started at login, and again when `run` fails or crashes, but not when it exits
    // with 0. Interactive: launchd does not throttle its CPU or timers as it does
    // background agents', which the bar's animations would show. What `run` prints and
    // its warnings go to the same log, in the order they happen.
    let log = escape(log);
    let _ = write!(
        s,
        "\t<key>RunAtLoad</key>\n\t<true/>\n\
         \t<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>\n\
         \t<key>ThrottleInterval</key>\n\t<integer>10</integer>\n\
         \t<key>ExitTimeOut</key>\n\t<integer>{EXIT_TIMEOUT}</integer>\n\
         \t<key>ProcessType</key>\n\t<string>Interactive</string>\n\
         \t<key>LimitLoadToSessionType</key>\n\t<string>Aqua</string>\n\
         \t<key>StandardOutPath</key>\n\t<string>{log}</string>\n\
         \t<key>StandardErrorPath</key>\n\t<string>{log}</string>\n\
         </dict>\n</plist>\n"
    );
    s
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reads_a_running_agent() {
        let text = "gui/501/com.heisannn.meguribar = {\n\
                    \tactive count = 1\n\
                    \tpath = /Users/u/Library/LaunchAgents/com.heisannn.meguribar.plist\n\
                    \tstate = running\n\
                    \tprogram = /usr/local/bin/meguribar\n\
                    \tenvironment = {\n\
                    \t\tpid = 7\n\
                    \t}\n\
                    \tpid = 4242\n\
                    \tlast exit code = (never exited)\n\
                    }\n";
        let state = State::parse(text);
        assert_eq!(
            state,
            State {
                state: "running".into(),
                program: Some("/usr/local/bin/meguribar".into()),
                pid: Some(4242),
                last_exit: Some("(never exited)".into()),
                last_signal: None,
            }
        );
        assert_eq!(state.describe(), "running (pid 4242)");
    }

    #[test]
    fn reads_an_agent_loaded_but_exited() {
        let text = "gui/501/com.heisannn.meguribar = {\n\
                    \tactive count = 0\n\
                    \tstate = not running\n\
                    \tprogram = /opt/meguribar\n\
                    \tlast exit code = 1\n\
                    \tlast terminating signal = Terminated: 15\n\
                    }\n";
        let state = State::parse(text);
        assert_eq!(
            state,
            State {
                state: "not running".into(),
                program: Some("/opt/meguribar".into()),
                pid: None,
                last_exit: Some("1".into()),
                last_signal: Some("Terminated: 15".into()),
            }
        );
        assert_eq!(state.describe(), "not running");
    }

    #[test]
    fn reads_nothing_from_an_agent_not_loaded() {
        // launchctl fails then, and prints only an error, to stderr.
        let state = State::parse("Could not find service \"com.heisannn.meguribar\"\n");
        assert_eq!(state, State::default());
        assert_eq!(state.describe(), "loaded");
    }

    #[test]
    fn run_arguments_are_checked() {
        assert_eq!(check_run_args(&[]).unwrap().config, None);
        assert_eq!(
            check_run_args(&args(&["--config", "a.lua", "--socket", "/tmp/s"]))
                .unwrap()
                .config,
            Some("a.lua".into())
        );
        let bad = check_run_args(&args(&["--bad-flag"])).unwrap_err();
        assert!(bad.0.starts_with("arguments for run: "), "{bad}");
        assert!(bad.0.contains("--bad-flag"), "{bad}");
        for flag in ["--help", "-h"] {
            let e = check_run_args(&args(&[flag])).unwrap_err();
            assert!(e.0.contains("--help and --version"), "{e}");
        }
        // `run` has no --version of its own: it is an unknown flag there.
        assert!(check_run_args(&args(&["--version"])).is_err());
        assert!(check_run_args(&args(&["--config"])).is_err());
    }

    #[test]
    fn paths_in_run_arguments_become_absolute() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            absolute_args(&args(&["--config", "a.lua", "--socket=s"])).unwrap(),
            [
                "--config".to_owned(),
                cwd.join("a.lua").display().to_string(),
                format!("--socket={}", cwd.join("s").display()),
            ]
        );
        let abs = args(&["--config", "/etc/a.lua"]);
        assert_eq!(absolute_args(&abs).unwrap(), abs);
    }

    #[test]
    fn debug_builds_are_told_apart() {
        assert!(is_debug_build(Path::new("/w/target/debug/meguribar")));
        assert!(!is_debug_build(Path::new("/w/target/release/meguribar")));
        assert!(!is_debug_build(Path::new("/usr/local/bin/meguribar")));
        assert!(is_debug_build(Path::new(
            "/w/target/aarch64-apple-darwin/debug/meguribar"
        )));
        assert!(!is_debug_build(Path::new(
            "/w/target/aarch64-apple-darwin/release/meguribar"
        )));
        assert!(!is_debug_build(Path::new(
            "/w/target/release/deps/debug/meguribar"
        )));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("meguribar-service-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_missing_config_is_not_installed() {
        let dir = scratch("missing");
        let missing = dir.join("typo.lua").display().to_string();
        let e = check_agent_config(&args(&["--config", &missing]), None, None, None).unwrap_err();
        assert!(e.0.contains("no config file"), "{e}");
        assert!(e.0.contains("typo.lua"), "{e}");
        // Through MEGURIBAR_CONFIG too.
        let e = check_agent_config(&[], Some(missing.clone().into()), None, None).unwrap_err();
        assert!(e.0.contains("MEGURIBAR_CONFIG"), "{e}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_config_is_not_installed() {
        let dir = scratch("broken");
        let broken = dir.join("bar.lua");
        fs::write(&broken, "bar.bar({ height = ").unwrap();
        let path = broken.display().to_string();
        let e = check_agent_config(&args(&["--config", &path]), None, None, None).unwrap_err();
        assert!(e.0.contains("does not load"), "{e}");
        assert!(e.0.contains("bar.lua"), "{e}");
        // The usual place under XDG_CONFIG_HOME is checked as well.
        fs::create_dir_all(dir.join("meguribar")).unwrap();
        fs::write(dir.join("meguribar/meguribar.lua"), "error('boom')").unwrap();
        let e = check_agent_config(&[], None, Some(dir.clone().into()), None).unwrap_err();
        assert!(e.0.contains("boom"), "{e}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_config_that_loads_is_installed() {
        let dir = scratch("good");
        let good = dir.join("bar.lua");
        fs::write(&good, crate::lua::DEFAULT_CONFIG).unwrap();
        let path = good.display().to_string();
        let ok = check_agent_config(&args(&["--config", &path]), None, None, None);
        // No file anywhere: the built-in config runs.
        let builtin = check_agent_config(&[], None, None, Some(dir.join("nohome").into()));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(ok, Ok(()));
        assert_eq!(builtin, Ok(()));
    }

    #[test]
    fn the_plist_has_the_keys_and_is_escaped() {
        let s = plist(
            &args(&["/a & b/meguribar", "run", "--config", "/c/<x>'\"y\".lua"]),
            &[("PATH".into(), "/bin:<x>".into())],
            "/l/meguribar.log",
        );
        assert!(s.contains("<key>Label</key>\n\t<string>com.heisannn.meguribar</string>"));
        assert!(s.contains("<string>/a &amp; b/meguribar</string>"));
        assert!(s.contains("<string>run</string>"));
        assert!(s.contains("<string>/c/&lt;x&gt;&apos;&quot;y&quot;.lua</string>"));
        assert!(s.contains("<string>/bin:&lt;x&gt;</string>"));
        assert!(s.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(s.contains("<key>ProcessType</key>\n\t<string>Interactive</string>"));
        assert!(s.contains("<key>StandardOutPath</key>\n\t<string>/l/meguribar.log</string>"));
        assert!(s.contains("<key>StandardErrorPath</key>\n\t<string>/l/meguribar.log</string>"));

        let dir = std::env::temp_dir().join(format!("meguribar-plist-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("agent.plist");
        write_atomically(&file, &s).unwrap();
        let lint = Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&file)
            .output()
            .unwrap();
        let program = Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments.3", "raw", "-o", "-"])
            .arg(&file)
            .output()
            .unwrap();
        let left: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        let _ = fs::remove_dir_all(&dir);
        assert!(
            lint.status.success(),
            "{}",
            String::from_utf8_lossy(&lint.stdout)
        );
        assert_eq!(
            String::from_utf8_lossy(&program.stdout).trim(),
            "/c/<x>'\"y\".lua"
        );
        assert_eq!(left.len(), 1, "the temporary file is renamed");
    }
}
