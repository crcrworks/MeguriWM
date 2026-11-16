//! The app bundle the launchd agent runs meguriwm from: `~/Applications/MeguriWM.app`.
//!
//! Under launchd, meguriwm is its own responsible process, so Accessibility access is
//! granted to it, not to a terminal. On macOS 26, System Settings lists only an app
//! bundle added with +, not a bare binary, so the agent runs a copy of the binary in a
//! bundle of its own (with `LABEL` as the bundle identifier).
//!
//! The bundle is signed with a self-signed certificate made for it in the login
//! keychain. Its designated requirement is then the identifier and that certificate,
//! not the hash of the code as an ad-hoc signature's is, so the grant stays when a
//! rebuild is copied in. Without the certificate (it could not be made), the bundle is
//! signed ad-hoc and loses the grant at every rebuild.
//!
//! A new bundle is made and signed beside the old one ([`Bundle::stage`]), and takes
//! its place in one rename ([`Staged::commit`]): a bundle that fails to be made or
//! signed leaves the old one as it was.

use crate::service::LABEL;
use meguri_dock::{Error, Result};
use std::{
    ffi::{CStr, CString, OsString},
    fs,
    os::unix::ffi::{OsStrExt as _, OsStringExt as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// The common name of the signing certificate.
const IDENTITY: &str = "MeguriWM Local Signing";
const NAME: &str = "MeguriWM";
const EXECUTABLE: &str = "meguriwm";

pub struct Bundle {
    pub app: PathBuf,
}

/// How a bundle is signed.
#[derive(Clone, Debug, PartialEq)]
pub enum Signing {
    /// With the certificate of this SHA-1: the grant survives rebuilds.
    Certificate(String),
    /// Ad-hoc, as the certificate could not be found or made (why).
    AdHoc(String),
}

/// A bundle made and signed, waiting to take the place of the one there.
pub struct Staged {
    /// The directory it was made in, removed once it is committed or dropped.
    dir: PathBuf,
    app: PathBuf,
    to: PathBuf,
    pub signing: Signing,
}

impl Bundle {
    pub fn new(home: &Path) -> Self {
        Self {
            app: home.join(format!("Applications/{NAME}.app")),
        }
    }

    /// The binary in the bundle, which the agent runs.
    pub fn exe(&self) -> PathBuf {
        self.app.join("Contents/MacOS").join(EXECUTABLE)
    }

    /// Makes a bundle of `from` beside this one, signed with the certificate (made
    /// first if the login keychain has none), or ad-hoc without it.
    pub fn stage(&self, from: &Path) -> Result<Staged> {
        let signing = match self.identity() {
            Ok(hash) => Signing::Certificate(hash),
            Err(why) => Signing::AdHoc(why),
        };
        self.stage_signed(from, signing)
    }

    fn stage_signed(&self, from: &Path, signing: Signing) -> Result<Staged> {
        let parent = self
            .app
            .parent()
            .ok_or_else(|| Error::Precondition(format!("{} has no parent", self.app.display())))?;
        fs::create_dir_all(parent).map_err(|e| io("create ~/Applications", e))?;
        // On the same volume as the bundle, so that it can be renamed into place; a
        // directory of its own per process, so that two runs do not mix their files.
        let dir = parent.join(format!(".{NAME}.app.staging-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let app = dir.join(format!("{NAME}.app"));
        let staged = Staged {
            dir,
            to: self.app.clone(),
            app,
            signing,
        };
        let contents = staged.app.join("Contents");
        let macos = contents.join("MacOS");
        fs::create_dir_all(&macos).map_err(|e| io("create the app bundle", e))?;
        fs::write(contents.join("Info.plist"), info_plist())
            .map_err(|e| io("write the app bundle's Info.plist", e))?;
        fs::copy(from, macos.join(EXECUTABLE))
            .map_err(|e| io("copy meguriwm into the app bundle", e))?;
        let identity = match &staged.signing {
            Signing::Certificate(hash) => hash.as_str(),
            Signing::AdHoc(_) => "-",
        };
        codesign(
            &["--force", "--sign", identity, "--identifier", LABEL],
            &staged.app,
        )?;
        codesign(&["--verify", "--strict"], &staged.app)?;
        Ok(staged)
    }

    /// The SHA-1 of the signing certificate, made first if the login keychain has
    /// none. It is self-signed, so not trusted (codesign and TCC need it not to be).
    /// With several, the one the bundle is signed with, which its grant names.
    fn identity(&self) -> std::result::Result<String, String> {
        // Two runs at once would both make one: the second waits, and finds it.
        let _lock = lock()?;
        let found = find_identities()?;
        if found.is_empty() {
            if certificate_exists()? {
                return Err(format!(
                    "the login keychain has the certificate \"{IDENTITY}\" but not its \
                     key; delete it in Keychain Access to have a new one made"
                ));
            }
            make_identity()?;
            println!("Made the code signing certificate \"{IDENTITY}\" in the login keychain");
            return find_identities()?
                .into_iter()
                .next()
                .ok_or_else(|| format!("\"{IDENTITY}\" is not found once made"));
        }
        if found.len() > 1 {
            if let Some(leaf) = self.signed_leaf()
                && let Some(hash) = found.iter().find(|h| h.eq_ignore_ascii_case(&leaf))
            {
                return Ok(hash.clone());
            }
            eprintln!(
                "meguriwm: warning: the login keychain has {} certificates \"{IDENTITY}\"; \
                 signing with {}. Accessibility access given to a bundle signed with \
                 another is lost",
                found.len(),
                found[0]
            );
        }
        Ok(found[0].clone())
    }

    /// The SHA-1 of the certificate the bundle is signed with, from its designated
    /// requirement.
    fn signed_leaf(&self) -> Option<String> {
        let out = Command::new("/usr/bin/codesign")
            .args(["-d", "-r-"])
            .arg(&self.app)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        parse_leaf(&String::from_utf8_lossy(&out.stdout))
    }
}

impl Staged {
    /// Puts the bundle in place of the one there, in one rename: swapped with it
    /// (`RENAME_SWAP`), which is then removed. The binary is never written in place:
    /// macOS keeps the signature of a file it has run, and kills a process whose pages
    /// no longer match it.
    pub fn commit(self) -> Result<()> {
        if self.to.exists() {
            let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).expect("a path has no NUL");
            let (from, to) = (c(&self.app), c(&self.to));
            // SAFETY: both are NUL-terminated paths.
            if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } != 0 {
                return Err(io(
                    "put the new app bundle in place",
                    std::io::Error::last_os_error(),
                ));
            }
        } else {
            fs::rename(&self.app, &self.to)
                .map_err(|e| io("put the new app bundle in place", e))?;
        }
        Ok(())
        // Drop removes the staging directory, with the old bundle now in it.
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn codesign(args: &[&str], app: &Path) -> Result<()> {
    let out = Command::new("/usr/bin/codesign")
        .args(args)
        .arg(app)
        .stdout(Stdio::null())
        .output()
        .map_err(|e| io("run codesign", e))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Error::Precondition(format!(
            "codesign {} {} failed ({}): {}",
            args.join(" "),
            app.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

fn find_identities() -> std::result::Result<Vec<String>, String> {
    // Without -v, untrusted identities are listed too.
    let out = Command::new("/usr/bin/security")
        .args(["find-identity", "-p", "codesigning"])
        .output()
        .map_err(|e| format!("run security: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "security find-identity failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(parse_identities(&String::from_utf8_lossy(&out.stdout)))
}

/// The hashes of the identities named [`IDENTITY`] in `security find-identity`, in
/// the order listed, each once (a trusted one is listed again under "Valid
/// identities only"): lines such as `  1) A0CA…05EA "MeguriWM Local Signing"
/// (CSSMERR_TP_NOT_TRUSTED)`.
fn parse_identities(text: &str) -> Vec<String> {
    let quoted = format!("\"{IDENTITY}\"");
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some((_, rest)) = line.split_once(") ") else {
            continue;
        };
        let Some((hash, name)) = rest.split_once(' ') else {
            continue;
        };
        if name.starts_with(&quoted)
            && hash.len() == 40
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && !out.iter().any(|h| h == hash)
        {
            out.push(hash.to_owned());
        }
    }
    out
}

/// The certificate hash in a designated requirement: `designated => identifier "…"
/// and certificate leaf = H"a0ca…05ea"`.
fn parse_leaf(text: &str) -> Option<String> {
    let rest = text.split_once("certificate leaf = H\"")?.1;
    let hash = rest.split_once('"')?.0;
    (hash.len() == 40).then(|| hash.to_owned())
}

/// Whether the login keychain has a certificate of that name, with or without its
/// key.
fn certificate_exists() -> std::result::Result<bool, String> {
    let status = Command::new("/usr/bin/security")
        .args(["find-certificate", "-c", IDENTITY])
        .arg(login_keychain()?)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("run security: {e}"))?;
    Ok(status.success())
}

fn login_keychain() -> std::result::Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    Ok(Path::new(&home).join("Library/Keychains/login.keychain-db"))
}

/// The user's own temporary directory (`/var/folders/…/T`), which only they can
/// enter, unlike `/tmp` (`TMPDIR` is unset over ssh).
fn user_temp_dir() -> std::result::Result<PathBuf, String> {
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: the buffer is as long as said.
    let n = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if n == 0 || n > buf.len() {
        return Err(format!(
            "find the user's temporary directory: {}",
            std::io::Error::last_os_error()
        ));
    }
    let path = CStr::from_bytes_until_nul(&buf).map_err(|e| e.to_string())?;
    Ok(PathBuf::from(OsString::from_vec(path.to_bytes().to_vec())))
}

/// Holds an exclusive lock on a file in the user's temporary directory until
/// dropped.
fn lock() -> std::result::Result<fs::File, String> {
    use std::os::fd::AsRawFd as _;
    let path = user_temp_dir()?.join("meguriwm-signing.lock");
    let file = fs::File::create(&path).map_err(|e| format!("open {}: {e}", path.display()))?;
    // SAFETY: the descriptor is open while the file is.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(format!(
            "lock {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(file)
}

/// A new directory only the user can enter (`mkdtemp`, mode 0700), removed when
/// dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> std::result::Result<Self, String> {
        let template = user_temp_dir()?.join("meguriwm-signing.XXXXXX");
        let mut bytes = template.into_os_string().into_vec();
        bytes.push(0);
        // SAFETY: a NUL-terminated template, which mkdtemp fills in place.
        if unsafe { libc::mkdtemp(bytes.as_mut_ptr().cast()) }.is_null() {
            return Err(format!(
                "make a temporary directory: {}",
                std::io::Error::last_os_error()
            ));
        }
        bytes.pop();
        Ok(Self(PathBuf::from(OsString::from_vec(bytes))))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Makes a self-signed code signing certificate and its key with the system's
/// LibreSSL (whose PKCS#12 `security import` reads; Homebrew's OpenSSL 3 writes one
/// it does not), and imports them into the login keychain. The key cannot be
/// exported again (`-x`), and codesign may use it without asking (`-T`).
fn make_identity() -> std::result::Result<(), String> {
    let dir = TempDir::new()?;
    let config = dir.0.join("req.cnf");
    fs::write(
        &config,
        format!(
            "[req]\ndistinguished_name=dn\nprompt=no\nx509_extensions=ext\n\
             [dn]\nCN={IDENTITY}\n\
             [ext]\nbasicConstraints=critical,CA:false\n\
             keyUsage=critical,digitalSignature\nextendedKeyUsage=critical,codeSigning\n"
        ),
    )
    .map_err(|e| format!("write {}: {e}", config.display()))?;
    let (key, cert, p12) = (
        dir.0.join("key.pem"),
        dir.0.join("cert.pem"),
        dir.0.join("id.p12"),
    );
    // The PKCS#12 file only carries the key to the keychain, in a directory no one
    // else can enter, next to the key unencrypted: its password protects nothing.
    let password = "meguriwm";
    run(Command::new("/usr/bin/openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "3650",
        ])
        .arg("-config")
        .arg(&config)
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&cert))?;
    run(Command::new("/usr/bin/openssl")
        .args(["pkcs12", "-export", "-name", IDENTITY])
        .args(["-passout", &format!("pass:{password}")])
        .arg("-inkey")
        .arg(&key)
        .arg("-in")
        .arg(&cert)
        .arg("-out")
        .arg(&p12))?;
    let _ = fs::remove_file(&key);
    run(Command::new("/usr/bin/security")
        .arg("import")
        .arg(&p12)
        .arg("-k")
        .arg(login_keychain()?)
        .args(["-P", password, "-x", "-T", "/usr/bin/codesign"]))
}

fn run(command: &mut Command) -> std::result::Result<(), String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let out = command
        .stdout(Stdio::null())
        .output()
        .map_err(|e| format!("run {program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// An agent app: no Dock icon or menu bar, as meguriwm has neither.
fn info_plist() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>CFBundleIdentifier</key>\n\t<string>{LABEL}</string>\n\
         \t<key>CFBundleName</key>\n\t<string>{NAME}</string>\n\
         \t<key>CFBundleExecutable</key>\n\t<string>{EXECUTABLE}</string>\n\
         \t<key>CFBundlePackageType</key>\n\t<string>APPL</string>\n\
         \t<key>CFBundleShortVersionString</key>\n\t<string>{version}</string>\n\
         \t<key>CFBundleVersion</key>\n\t<string>{version}</string>\n\
         \t<key>LSUIElement</key>\n\t<true/>\n\
         </dict>\n</plist>\n"
    )
}

fn io(action: &str, e: std::io::Error) -> Error {
    Error::Precondition(format!("{action}: {e}"))
}

/// Whether `exe` is the binary of an app bundle: `<x>.app/Contents/MacOS/<name>`.
/// Returns the bundle.
pub fn app_of(exe: &Path) -> Option<&Path> {
    let app = exe.parent()?.parent()?.parent()?;
    (exe.parent()?.ends_with("Contents/MacOS") && app.extension()? == "app").then_some(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_identities_trusted_or_not() {
        let text = "Policy: Code Signing\n  Matching identities\n  \
                    1) 1111111111111111111111111111111111111111 \"Other\"\n  \
                    2) A0CAFB28A25062D13086B327A7D294F456E205EA \"MeguriWM Local Signing\" \
                    (CSSMERR_TP_NOT_TRUSTED)\n  \
                    3) B0CAFB28A25062D13086B327A7D294F456E205EA \"MeguriWM Local Signing\"\n     \
                    3 identities found\n\n  Valid identities only\n  \
                    1) B0CAFB28A25062D13086B327A7D294F456E205EA \"MeguriWM Local Signing\"\n";
        assert_eq!(
            parse_identities(text),
            [
                "A0CAFB28A25062D13086B327A7D294F456E205EA",
                "B0CAFB28A25062D13086B327A7D294F456E205EA"
            ]
        );
        assert!(parse_identities("     0 identities found\n").is_empty());
        let longer = "  1) A0CAFB28A25062D13086B327A7D294F456E205EA \"MeguriWM Local Signing 2\"\n";
        assert!(parse_identities(longer).is_empty());
    }

    #[test]
    fn reads_the_certificate_of_a_designated_requirement() {
        let text = "# designated => identifier \"com.heisannn.meguriwm\" and certificate \
                    leaf = H\"a0cafb28a25062d13086b327a7d294f456e205ea\"\n";
        assert_eq!(
            parse_leaf(text).as_deref(),
            Some("a0cafb28a25062d13086b327a7d294f456e205ea")
        );
        assert_eq!(parse_leaf("designated => cdhash H\"ab\"\n"), None);
    }

    #[test]
    fn the_info_plist_is_valid() {
        let dir = TempDir::new().unwrap();
        let file = dir.0.join("Info.plist");
        fs::write(&file, info_plist()).unwrap();
        let lint = Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            lint.status.success(),
            "{}",
            String::from_utf8_lossy(&lint.stdout)
        );
    }

    #[test]
    fn temporary_directories_are_the_user_s_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let a = TempDir::new().unwrap();
        let b = TempDir::new().unwrap();
        assert_ne!(a.0, b.0);
        assert!(!a.0.starts_with("/tmp"), "{}", a.0.display());
        let mode = fs::metadata(&a.0).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let path = a.0.clone();
        drop(a);
        assert!(!path.exists());
    }

    #[test]
    fn a_bundle_is_made_signed_and_swapped_in_whole() {
        let home = TempDir::new().unwrap();
        let bundle = Bundle::new(&home.0);
        let adhoc = || Signing::AdHoc("test".into());
        let first = bundle
            .stage_signed(Path::new("/usr/bin/true"), adhoc())
            .unwrap();
        assert!(!bundle.app.exists(), "staged beside it, not in place");
        first.commit().unwrap();
        assert!(bundle.exe().exists());
        codesign(&["--verify", "--strict"], &bundle.app).unwrap();
        let old = fs::metadata(bundle.exe()).unwrap();
        // Again, over the one there: a new file, never the old one written over.
        let second = bundle
            .stage_signed(Path::new("/usr/bin/false"), adhoc())
            .unwrap();
        second.commit().unwrap();
        codesign(&["--verify", "--strict"], &bundle.app).unwrap();
        use std::os::unix::fs::MetadataExt as _;
        assert_ne!(fs::metadata(bundle.exe()).unwrap().ino(), old.ino());
        let staging: Vec<_> = fs::read_dir(home.0.join("Applications"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(staging, [OsString::from("MeguriWM.app")], "no staging left");
        // A bundle that fails to sign leaves the one there as it was.
        let before = fs::read(bundle.exe()).unwrap();
        assert!(
            bundle
                .stage_signed(
                    Path::new("/usr/bin/true"),
                    Signing::Certificate("0".repeat(40))
                )
                .is_err()
        );
        assert_eq!(fs::read(bundle.exe()).unwrap(), before);
        assert_eq!(
            fs::read_dir(home.0.join("Applications")).unwrap().count(),
            1
        );
    }

    #[test]
    fn tells_the_binary_of_a_bundle() {
        let exe = Path::new("/Users/u/Applications/MeguriWM.app/Contents/MacOS/meguriwm");
        assert_eq!(
            app_of(exe),
            Some(Path::new("/Users/u/Applications/MeguriWM.app"))
        );
        assert_eq!(app_of(Path::new("/Users/u/.cargo/bin/meguriwm")), None);
    }
}
