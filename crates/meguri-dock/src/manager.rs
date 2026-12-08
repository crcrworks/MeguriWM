use crate::{
    BUILD_ID, DockClient, DockIdentity, DockInfo, Error, Result,
    artifacts::{self, Artifacts},
    native,
};
use std::{
    os::fd::OwnedFd,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// The major macOS versions whose private SkyLight signatures this injector was
/// checked against. `build.rs` compiles the payload with
/// `-mmacosx-version-min=26.0` and every entry point is resolved at runtime, so a
/// new major version has to be measured, not guessed: add it here once that is done.
const SUPPORTED_MACOS: [u32; 2] = [26, 27];
/// The `csrutil status` lines that must read `disabled` when SIP is in Custom
/// Configuration for `task_for_pid` and `vm_protect` on Dock to be allowed.
const SIP_REQUIRED_DISABLED: [&str; 3] = [
    "Debugging Restrictions",
    "NVRAM Protections",
    "Boot-arg Restrictions",
];
fn major_version(version: &str) -> u32 {
    version
        .split('.')
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}
/// The value `csrutil status` prints for a line like `\tDebugging Restrictions: disabled.`
fn sip_setting<'a>(status: &'a str, key: &str) -> Option<&'a str> {
    status.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim().trim_end_matches('.'))
    })
}
/// `disabled`, or Custom Configuration with the restrictions MeguriWM needs off.
fn sip_allows_injection(status: &str) -> bool {
    if status.contains("status: disabled") {
        return true;
    }
    // Anything else that is not a Custom Configuration (enabled, or a status this
    // build does not know) stays a refusal.
    if !status.contains("Custom Configuration") {
        return false;
    }
    SIP_REQUIRED_DISABLED
        .iter()
        .all(|key| sip_setting(status, key) == Some("disabled"))
}

#[derive(Debug)]
pub struct Preflight {
    pub macos: String,
    pub sip: String,
    pub boot_args: String,
    pub dock: DockIdentity,
    pub competing_processes: Vec<String>,
}
fn output(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| Error::io("read system prerequisites", e))?;
    if !out.status.success() {
        return Err(Error::Precondition(
            String::from_utf8_lossy(&out.stderr).trim().into(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().into())
}
impl Preflight {
    pub fn inspect() -> Result<Self> {
        let mut competing = Vec::new();
        for name in [
            "yabai",
            "skhd",
            "AeroSpace",
            "aerospace",
            "Amethyst",
            "glide",
            "Glide",
        ] {
            let status = Command::new("/usr/bin/pgrep")
                .args(["-x", name])
                .output()
                .map_err(|e| Error::io("check competing window managers", e))?;
            match status.status.code() {
                Some(0) => competing.push(name.to_owned()),
                Some(1) => (),
                _ => {
                    return Err(Error::Precondition(
                        "could not check competing window managers".into(),
                    ));
                }
            }
        }
        Ok(Self {
            macos: output("/usr/bin/sw_vers", &["-productVersion"])?,
            sip: output("/usr/bin/csrutil", &["status"])?,
            boot_args: output("/usr/sbin/sysctl", &["-n", "kern.bootargs"])?,
            dock: native::current_dock()?,
            competing_processes: competing,
        })
    }
    pub fn validate(&self) -> Result<()> {
        if !SUPPORTED_MACOS.contains(&major_version(&self.macos)) {
            let supported = SUPPORTED_MACOS
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" or ");
            return Err(Error::Precondition(format!(
                "this injector targets macOS {supported}; found {}",
                self.macos
            )));
        }
        if !sip_allows_injection(&self.sip) {
            return Err(Error::Precondition(
                "Dock injection requires SIP disabled, or SIP in Custom Configuration with Debugging and NVRAM/Boot-arg Restrictions disabled; MeguriWM does not change system security settings".into(),
            ));
        }
        if !self
            .boot_args
            .split_whitespace()
            .any(|v| v == "-arm64e_preview_abi")
        {
            return Err(Error::Precondition("the running kernel must have -arm64e_preview_abi; configure and reboot before injection".into()));
        }
        if !self.competing_processes.is_empty() {
            return Err(Error::Precondition(format!(
                "stop competing window managers first: {}",
                self.competing_processes.join(", ")
            )));
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub enum SudoMode {
    #[default]
    Interactive,
    Stdin,
    /// sudo never asks (`-n`): it runs the helper only when no password is needed,
    /// as under launchd, which gives no terminal to ask on.
    NonInteractive,
}
/// Preparation does not inject.
#[derive(Debug)]
pub struct PreparedInjection {
    pub dock: DockIdentity,
    pub injector: PathBuf,
    pub payload: PathBuf,
}
impl PreparedInjection {
    pub fn command(&self, sudo: SudoMode) -> Command {
        let mut command = Command::new("/usr/bin/sudo");
        match sudo {
            SudoMode::Interactive => (),
            SudoMode::Stdin => {
                command.args(["-S", "-p", ""]);
            }
            SudoMode::NonInteractive => {
                command.arg("-n");
            }
        }
        command
            .arg("--")
            .arg(&self.injector)
            .arg("--pid")
            .arg(self.dock.pid.to_string())
            .arg("--uid")
            .arg(self.dock.uid.to_string())
            .arg("--start-us")
            .arg(self.dock.start_us.to_string())
            .arg("--payload")
            .arg(&self.payload);
        command
    }
}
pub struct DockBridge;
impl DockBridge {
    pub fn prepare() -> Result<PreparedInjection> {
        let preflight = Preflight::inspect()?;
        preflight.validate()?;
        let artifacts = Artifacts::prepare()?;
        Ok(PreparedInjection {
            dock: preflight.dock,
            injector: artifacts.injector,
            payload: artifacts.payload,
        })
    }
    /// Idempotent for a matching payload. Re-discovers Dock on every call.
    /// A Dock restart needs another privileged injection, not a reused old PID.
    pub fn ensure_injected(sudo: SudoMode) -> Result<DockClient> {
        let prepared = Self::prepare()?;
        let _lock = lock()?;
        if native::current_dock()? != prepared.dock {
            return Err(Error::Precondition(
                "Dock changed while preparing injection; retry".into(),
            ));
        }
        let path = artifacts::socket(prepared.dock.uid, prepared.dock.pid);
        match DockClient::connect_to(&path, prepared.dock) {
            Ok(mut client) => {
                let info = client.info()?;
                if info.build_id != BUILD_ID {
                    return Err(Error::BuildMismatch {
                        running: info.build_id,
                        expected: BUILD_ID,
                    });
                }
                return Ok(client);
            }
            Err(e) if e.absent_socket() => artifacts::remove_stale_socket(&path)?,
            Err(e) => return Err(e),
        }
        let mut command = prepared.command(sudo);
        if matches!(sudo, SudoMode::NonInteractive) {
            // Tell a password sudo wanted from a failure of the helper, which also
            // exits with 1: only sudo says this.
            let out = command
                .stdout(Stdio::inherit())
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| Error::io("run privileged injector helper", e))?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                if stderr.contains("a password is required") {
                    return Err(Error::PasswordRequired);
                }
                eprint!("{stderr}");
                return Err(Error::HelperFailed(out.status));
            }
        } else {
            let status = command
                .status()
                .map_err(|e| Error::io("run privileged injector helper", e))?;
            if !status.success() {
                return Err(Error::HelperFailed(status));
            }
        }
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if native::current_dock()? != prepared.dock {
                return Err(Error::Precondition(
                    "Dock restarted during injection; retry against its new identity".into(),
                ));
            }
            match DockClient::connect_to(&path, prepared.dock) {
                Ok(mut client) => {
                    let info = client.info()?;
                    if info.build_id != BUILD_ID {
                        return Err(Error::BuildMismatch {
                            running: info.build_id,
                            expected: BUILD_ID,
                        });
                    }
                    return Ok(client);
                }
                Err(e) if e.absent_socket() => (),
                Err(e) => return Err(e),
            }
            if Instant::now() >= until {
                return Err(Error::Timeout("Dock payload handshake"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    pub fn status() -> Result<DockInfo> {
        DockClient::connect()?.info()
    }
    pub fn stop() -> Result<()> {
        // Serialize with injection, and wait for endpoint removal before returning.
        artifacts::validate_directory(&artifacts::root(native::uid()))?;
        let _lock = lock()?;
        let dock = native::current_dock()?;
        DockClient::connect_to(&artifacts::socket(dock.uid, dock.pid), dock)?.stop()?;
        let path = artifacts::socket(dock.uid, dock.pid);
        let until = Instant::now() + Duration::from_secs(3);
        while path.exists() {
            if Instant::now() >= until {
                return Err(Error::Timeout("Dock bridge shutdown"));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}
fn lock() -> Result<OwnedFd> {
    let path = artifacts::root(native::uid()).join("inject.lock");
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match native::try_lock(&path) {
            Ok(fd) => return Ok(fd),
            Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e),
        }
        if Instant::now() >= until {
            return Err(Error::Timeout("another injection operation"));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The `csrutil status` output of the development machine (macOS 27.2.1).
    const CUSTOM: &str = "System Integrity Protection status: unknown (Custom Configuration).

Configuration:

	Apple Internal: disabled
	Kext Signing: enabled
	Filesystem Protections: disabled
	Debugging Restrictions: disabled
	DTrace Restrictions: enabled
	NVRAM Protections: disabled
	BaseSystem Verification: enabled
	Boot-arg Restrictions: disabled
	Kernel Integrity Protections: enabled
	Authenticated Root Requirement: enabled

This is an unsupported configuration, likely to break in the future and leave your machine in an unknown state.";
    fn preflight(macos: &str, sip: &str) -> Preflight {
        Preflight {
            macos: macos.into(),
            sip: sip.into(),
            boot_args: "-arm64e_preview_abi".into(),
            dock: DockIdentity {
                pid: 1,
                uid: 501,
                start_us: 0,
            },
            competing_processes: Vec::new(),
        }
    }
    fn reason(p: &Preflight) -> String {
        p.validate().err().expect("validate must fail").to_string()
    }
    #[test]
    fn major_version_ignores_minor_and_patch() {
        assert_eq!(major_version("27"), 27);
        assert_eq!(major_version("27.2.1"), 27);
        assert_eq!(major_version("26.2"), 26);
        assert_eq!(major_version(""), 0);
        assert_eq!(major_version("next"), 0);
    }
    #[test]
    fn this_machines_custom_configuration_allows_injection() {
        assert!(sip_allows_injection(
            "System Integrity Protection status: disabled."
        ));
        assert!(sip_allows_injection(CUSTOM));
        assert!(preflight("27.2.1", CUSTOM).validate().is_ok());
        assert!(preflight("26.2", CUSTOM).validate().is_ok());
    }
    #[test]
    fn custom_configuration_needs_the_restrictions_meguriwm_relies_on() {
        // Boot-arg restrictions on: `-arm64e_preview_abi` cannot be trusted to stay set.
        let boot_args_on = CUSTOM.replace(
            "Boot-arg Restrictions: disabled",
            "Boot-arg Restrictions: enabled",
        );
        assert!(!sip_allows_injection(&boot_args_on));
        // Debugging restrictions on: `task_for_pid(Dock)` is refused.
        let debugging_on = CUSTOM.replace(
            "Debugging Restrictions: disabled",
            "Debugging Restrictions: enabled",
        );
        assert!(!sip_allows_injection(&debugging_on));
        // A restriction line missing entirely is not a pass either.
        let missing = CUSTOM.replace("\tNVRAM Protections: disabled\n", "");
        assert!(!sip_allows_injection(&missing));
        assert!(reason(&preflight("27.2.1", &debugging_on)).contains("Custom Configuration"));
    }
    #[test]
    fn sip_enabled_is_still_refused() {
        assert!(!sip_allows_injection(
            "System Integrity Protection status: enabled."
        ));
        assert!(!sip_allows_injection(""));
        // A phrase that merely contains the words does not pass the Custom Configuration gate.
        assert!(!sip_allows_injection("Debugging Restrictions: disabled"));
    }
    #[test]
    fn unsupported_macos_is_refused_before_sip() {
        assert_eq!(
            reason(&preflight("28.0", CUSTOM)),
            "this injector targets macOS 26 or 27; found 28.0"
        );
        assert_eq!(
            reason(&preflight(
                "25.3.1",
                "System Integrity Protection status: enabled."
            )),
            "this injector targets macOS 26 or 27; found 25.3.1"
        );
    }
    #[test]
    fn boot_args_and_competing_windows_managers_are_still_gated() {
        let mut p = preflight("27.2.1", CUSTOM);
        p.boot_args = String::new();
        assert!(reason(&p).contains("-arm64e_preview_abi"));
        let mut p = preflight("27.2.1", CUSTOM);
        p.competing_processes = vec!["yabai".into()];
        assert!(reason(&p).contains("yabai"));
    }
}
