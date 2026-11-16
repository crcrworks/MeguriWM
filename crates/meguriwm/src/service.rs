//! `meguriwm service`: runs `meguriwm run` as a launchd agent of the logged-in user
//! (`gui/<uid>`), from `~/Library/LaunchAgents/com.heisannn.meguriwm.plist`.
//!
//! launchd gives the agent no terminal, so `run` there asks sudo with `-n`
//! ([`crate::run::sudo_mode`]). `start` and `restart` therefore inject the Dock
//! bridge first, from the terminal they run in, with the agent's own binary, so that
//! the agent finds it there. `start` injects even when the agent runs: it is how the
//! bridge comes back after a login or a Dock restart.
//!
//! The agent runs meguriwm from its app bundle ([`crate::bundle`]), so that it can be
//! given Accessibility access. `install` (unless the agent runs the bundle's binary),
//! `start` (unless the agent runs) and `restart` copy the meguriwm that runs them into
//! the bundle: after a rebuild, `meguriwm service restart` runs the new build. A
//! running agent's binary is never replaced: `start` injects the bridge of the binary
//! that runs, which must be its own.

use crate::{
    bundle::{self, Bundle, Signing, Staged},
    cli::{self, Cli, ServiceCommand},
};
use clap::{Parser as _, error::ErrorKind};
use meguri_dock::{Error, Result};
use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const LABEL: &str = "com.heisannn.meguriwm";

pub fn run(command: ServiceCommand) -> Result<()> {
    let agent = Agent::locate()?;
    match command {
        ServiceCommand::Install { run_args } => {
            agent.install(&run_args)?;
            if agent.loaded() {
                println!(
                    "launchd keeps the definition it loaded; `meguriwm service restart` \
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
                    println!("{} is not installed", LABEL)
                }
                Err(e) => return Err(io("remove the launchd agent", e)),
            }
            if agent.bundle.app.exists() {
                fs::remove_dir_all(&agent.bundle.app)
                    .map_err(|e| io("remove the app bundle", e))?;
                println!("Removed {}", agent.bundle.app.display());
                println!(
                    "System Settings keeps its Accessibility entry; \
                     `tccutil reset Accessibility {LABEL}` removes it"
                );
            }
        }
        ServiceCommand::Start => {
            let installed = !agent.plist.exists();
            if installed {
                agent.install(&[])?;
            }
            match agent.state() {
                // A running agent may have lost the bridge to a Dock restart, and
                // waits for it: inject in any case (nothing happens when it is there).
                Some(State { pid: Some(pid), .. }) => {
                    agent.inject()?;
                    println!("{LABEL} is already running (pid {pid}); the Dock bridge is in place");
                }
                // Loaded but not running: it failed or exited, and launchd may be about
                // to start it again, with the definition it loaded then. Unload it
                // first, as `restart` does, so that it does not start halfway through
                // the copy, and loads the plist as it is now.
                loaded => {
                    let staged = if installed { None } else { agent.refresh()? };
                    if loaded.is_some() {
                        agent.bootout()?;
                    }
                    commit(staged)?;
                    agent.inject()?;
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
                return Err(Error::Precondition(format!(
                    "{LABEL} is not installed; use `meguriwm service install` or `start`"
                )));
            }
            // Made and signed before the agent stops: if that fails, it keeps running.
            let staged = agent.refresh()?;
            if agent.loaded() {
                agent.bootout()?;
            }
            commit(staged)?;
            agent.inject()?;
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
    bundle: Bundle,
}

fn commit(staged: Option<Staged>) -> Result<()> {
    staged.map_or(Ok(()), Staged::commit)
}

/// What `launchctl print` says of a loaded agent.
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
            .ok_or_else(|| Error::Precondition("HOME is not set".into()))?;
        Ok(Self {
            // SAFETY: getuid cannot fail.
            uid: unsafe { libc::getuid() },
            plist: home.join(format!("Library/LaunchAgents/{LABEL}.plist")),
            log: home.join("Library/Logs/meguriwm/meguriwm.log"),
            bundle: Bundle::new(&home),
        })
    }

    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    fn target(&self) -> String {
        format!("gui/{}/{LABEL}", self.uid)
    }

    fn install(&self, run_args: &[String]) -> Result<()> {
        // The arguments must be ones `run` takes, or the agent would fail at every
        // start.
        let parsed = Cli::try_parse_from(
            ["meguriwm", "run"]
                .into_iter()
                .map(String::from)
                .chain(run_args.iter().cloned()),
        )
        .map_err(|e| {
            Error::Precondition(match e.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    "arguments for run: --help and --version print and exit, so the agent \
                     would do nothing; `meguriwm run --help` lists what it takes"
                        .into()
                }
                _ => {
                    let message = e.to_string();
                    let first = message.lines().next().unwrap_or_default();
                    format!("arguments for run: {}", first.trim_start_matches("error: "))
                }
            })
        })?;
        if matches!(parsed.command, cli::Command::Run(ref a) if a.commands_stdin) {
            return Err(Error::Precondition(
                "the agent has no standard input; --commands-stdin cannot go in it".into(),
            ));
        }
        // A running agent keeps its binary until `restart`, which copies this one in:
        // the bridge `start` injects must be the running one's. One that runs another
        // binary (written before the bundle) leaves the bundle free to be made. The
        // plist is written once the bundle is there, so that it never names a binary
        // that is not.
        let exe = self.bundle.exe();
        let running = self.running_program();
        let signing = if running.as_ref() == Some(&exe) {
            None
        } else {
            match self.copy_in()? {
                Some(staged) => {
                    let signing = staged.signing.clone();
                    staged.commit()?;
                    Some(signing)
                }
                None => None,
            }
        };
        let mut program = vec![path_str(&exe)?.to_owned(), "run".to_owned()];
        // launchd starts the agent in /: paths are made absolute against the directory
        // `install` runs in, as `run` there would take them.
        program.extend(absolute_args(run_args)?);
        // launchd starts the agent with a bare environment: keep the PATH the config's
        // commands are looked up in, and where the config and the session are.
        let mut env = Vec::new();
        if let Ok(path) = std::env::var("PATH") {
            env.push(("PATH".to_owned(), path));
        }
        for k in ["MEGURIWM_CONFIG", "XDG_CONFIG_HOME", "XDG_STATE_HOME"] {
            if let Some(v) = std::env::var_os(k).filter(|v| !v.is_empty()) {
                env.push((k.to_owned(), absolute(&v)?));
            }
        }
        for dir in [self.plist.parent(), self.log.parent()]
            .into_iter()
            .flatten()
        {
            fs::create_dir_all(dir).map_err(|e| io("create a directory", e))?;
        }
        fs::write(&self.plist, plist(&program, &env, path_str(&self.log)?))
            .map_err(|e| io("write the launchd agent", e))?;
        println!("Wrote {}\n  {}", self.plist.display(), program.join(" "));
        let when = match signing {
            Some(Signing::Certificate(_)) => "once; it keeps it across rebuilds",
            Some(Signing::AdHoc(_)) => "again after every rebuild, as it is signed ad-hoc",
            None => "if it does not have it yet",
        };
        println!(
            "Give {} Accessibility access ({when}): add it with + in System Settings > \
             Privacy & Security > Accessibility",
            self.bundle.app.display()
        );
        if let Some(other) = running.filter(|p| *p != exe) {
            println!(
                "The agent runs {} until `meguriwm service restart`",
                other.display()
            );
        }
        Ok(())
    }

    /// Makes the app bundle of the meguriwm that runs this, to be committed once the
    /// agent is stopped, if the plist runs it from there (an agent written before the
    /// bundle runs the binary it names).
    fn refresh(&self) -> Result<Option<Staged>> {
        let program = self.program()?;
        if program == self.bundle.exe() {
            self.copy_in()
        } else {
            println!(
                "The agent runs {}; `meguriwm service install` makes it run {}",
                program.display(),
                self.bundle.app.display()
            );
            Ok(None)
        }
    }

    /// Makes and signs the app bundle of the meguriwm that runs this; none if it is
    /// the bundle's own binary.
    fn copy_in(&self) -> Result<Option<Staged>> {
        let exe = std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|e| io("find the meguriwm binary", e))?;
        let app = fs::canonicalize(&self.bundle.app).ok();
        if app.is_some() && bundle::app_of(&exe) == app.as_deref() {
            return Ok(None);
        }
        let staged = self.bundle.stage(&exe)?;
        println!(
            "Copied {} into {}",
            exe.display(),
            self.bundle.app.display()
        );
        if let Signing::AdHoc(why) = &staged.signing {
            eprintln!(
                "meguriwm: warning: signed {} ad-hoc ({why}); it loses Accessibility \
                 access at every rebuild",
                self.bundle.app.display()
            );
        }
        Ok(Some(staged))
    }

    /// The program of the definition launchd loaded, while the agent runs.
    fn running_program(&self) -> Option<PathBuf> {
        self.state()
            .filter(|s| s.pid.is_some())
            .and_then(|s| s.program)
    }

    /// The program the agent runs: the meguriwm binary it was written with.
    fn program(&self) -> Result<PathBuf> {
        let out = Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments.0", "raw", "-o", "-"])
            .arg(&self.plist)
            .stderr(Stdio::null())
            .output()
            .map_err(|e| io("run plutil", e))?;
        let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !out.status.success() || path.is_empty() {
            return Err(Error::Precondition(format!(
                "{} has no program; write it again with `meguriwm service install`",
                self.plist.display()
            )));
        }
        Ok(path.into())
    }

    /// Injects the Dock bridge of the agent's binary, asking sudo on this terminal.
    /// The binary may be another build than this one, so it injects itself.
    fn inject(&self) -> Result<()> {
        // A running agent needs the bridge of its own binary, which may not be the
        // plist's any more (written again since it was loaded).
        let program = match self.running_program() {
            Some(running) => running,
            None => self.program()?,
        };
        let status = Command::new(&program)
            .args(["dock", "inject", "--replace"])
            .stdout(Stdio::null())
            .status()
            .map_err(|e| io("run the agent's meguriwm", e))?;
        if !status.success() {
            return Err(Error::Precondition(format!(
                "`{} dock inject` failed ({status}); the agent was not started",
                program.display()
            )));
        }
        Ok(())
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

    /// Unloads the agent, and waits for it to be gone: launchd sends SIGTERM and may
    /// return before `run` is done putting the parked windows back, or say the bootout
    /// is in progress (36). Injecting another build's bridge before then would leave
    /// those windows in their corner.
    fn bootout(&self) -> Result<()> {
        let target = self.target();
        let args = ["bootout", &target];
        let out = launchctl(&args)?;
        if !out.status.success() && out.status.code() != Some(36) && self.loaded() {
            return Err(failed(&args, &out));
        }
        // ExitTimeOut, after which launchd sends SIGKILL, and some slack.
        let until = Instant::now() + Duration::from_secs(EXIT_TIMEOUT + 2);
        while self.loaded() {
            if Instant::now() >= until {
                return Err(Error::Timeout("the launchd agent to stop"));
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
            Ok(program) => println!("Program: {}", program.display()),
            Err(e) => println!("Program: {e}"),
        }
        match self.state() {
            None => println!("State: not loaded"),
            Some(s) => {
                if let Some(loaded) = &s.program
                    && program.as_ref().ok() != Some(loaded)
                {
                    println!(
                        "Loaded: {} (`meguriwm service restart` loads the plist)",
                        loaded.display()
                    );
                }
                match s.pid {
                    Some(pid) => println!("State: {} (pid {pid})", s.state),
                    None => println!("State: {}", s.state),
                }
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
    /// Reads the top-level `state`, `pid` and `last exit code` lines of `launchctl
    /// print`. Its nested sections are indented further, and are skipped.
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
}

/// The agent's ExitTimeOut: how long launchd waits after SIGTERM before SIGKILL.
/// `run` needs at most crate::run::STOP_PATIENCE.
const EXIT_TIMEOUT: u64 = 5;

fn launchctl(args: &[&str]) -> Result<Output> {
    Command::new("/bin/launchctl")
        .args(args)
        .output()
        .map_err(|e| io("run launchctl", e))
}

fn failed(args: &[&str], out: &Output) -> Error {
    Error::Precondition(format!(
        "launchctl {} failed ({}): {}",
        args.join(" "),
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

/// `run` arguments with the values of `--config` and `--state` made absolute.
fn absolute_args(args: &[String]) -> Result<Vec<String>> {
    const PATHS: [&str; 2] = ["--config", "--state"];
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
    Error::Precondition(format!("{action}: {e}"))
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::Precondition(format!("{} is not UTF-8", path.display())))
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
    // with 0 (the config's exit dispatcher). Interactive: launchd does not throttle
    // its CPU or timers as it does background agents'. SIGTERM gives `run` time to
    // put the parked windows back (crate::run::STOP_PATIENCE). What `run` prints and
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_top_level_state_of_launchctl_print() {
        let text = "gui/501/com.heisannn.meguriwm = {\n\
                    \tactive count = 1\n\
                    \tpath = /Users/u/Library/LaunchAgents/com.heisannn.meguriwm.plist\n\
                    \tstate = running\n\
                    \tprogram = /usr/local/bin/meguriwm\n\
                    \tenvironment = {\n\
                    \t\tpid = 7\n\
                    \t}\n\
                    \tpid = 4242\n\
                    \tlast exit code = (never exited)\n\
                    }\n";
        assert_eq!(
            State::parse(text),
            State {
                state: "running".into(),
                program: Some("/usr/local/bin/meguriwm".into()),
                pid: Some(4242),
                last_exit: Some("(never exited)".into()),
                last_signal: None,
            }
        );
    }

    #[test]
    fn paths_in_run_arguments_become_absolute() {
        let cwd = std::env::current_dir().unwrap();
        let args: Vec<String> = [
            "--config",
            "a.lua",
            "--state=s",
            "--no-borders",
            "--manage",
            "x",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            absolute_args(&args).unwrap(),
            [
                "--config".to_owned(),
                cwd.join("a.lua").display().to_string(),
                format!("--state={}", cwd.join("s").display()),
                "--no-borders".into(),
                "--manage".into(),
                "x".into(),
            ]
        );
        let abs: Vec<String> = ["--config", "/etc/a.lua"].map(String::from).into();
        assert_eq!(absolute_args(&abs).unwrap(), abs);
    }

    #[test]
    fn the_plist_is_valid_and_escaped() {
        let s = plist(
            &["/a & b/meguriwm".into(), "run".into()],
            &[("PATH".into(), "/bin:<x>".into())],
            "/l/meguriwm.log",
        );
        assert!(s.contains("<string>/a &amp; b/meguriwm</string>"));
        assert!(s.contains("<string>/bin:&lt;x&gt;</string>"));
        let dir = std::env::temp_dir().join(format!("meguriwm-plist-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("agent.plist");
        fs::write(&file, &s).unwrap();
        let lint = Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&file)
            .output()
            .unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(
            lint.status.success(),
            "{}",
            String::from_utf8_lossy(&lint.stdout)
        );
    }
}
