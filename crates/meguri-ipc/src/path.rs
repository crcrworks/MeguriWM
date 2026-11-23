//! Where the socket lives and how its directory is guarded (§3.2).
//!
//! Server and clients resolve the path the same way: an explicit
//! `--socket`, then `MEGURIWM_SOCKET`, then
//! `confstr(_CS_DARWIN_USER_TEMP_DIR)/meguriwm/ipc.sock`, and only when that
//! is unavailable `/tmp/meguriwm-<uid>/ipc.sock`. The per-user temp dir is
//! used rather than `TMPDIR` because launchd services and login shells do
//! not always agree on `TMPDIR`.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Environment variable naming the socket. `meguriwm` sets it for the
/// processes it spawns.
pub const SOCKET_ENV: &str = "MEGURIWM_SOCKET";

/// Size of macOS `sockaddr_un.sun_path`, including the NUL terminator.
pub const SUN_PATH_MAX: usize = 104;

/// Directory created under the per-user temp dir.
const DIR_NAME: &str = "meguriwm";
const SOCKET_NAME: &str = "ipc.sock";
const LOCK_NAME: &str = "ipc.lock";

/// Problems with the socket path or its directory.
#[derive(Debug)]
pub enum PathError {
    /// The path does not fit `sun_path` (`len` excludes the NUL).
    TooLong {
        path: PathBuf,
        len: usize,
    },
    /// The path holds a NUL byte.
    InteriorNul {
        path: PathBuf,
    },
    /// The path has no parent directory to hold the lock.
    NoParent {
        path: PathBuf,
    },
    /// The directory exists but is not a directory owned by this user.
    UnsafeDir {
        path: PathBuf,
        reason: &'static str,
    },
    /// Another process holds `ipc.lock`: a server is already running.
    Locked {
        lock: PathBuf,
    },
    Io {
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong { path, len } => write!(
                f,
                "socket path {} is {len} bytes; macOS allows at most {} (sun_path is {SUN_PATH_MAX} bytes with the NUL)",
                path.display(),
                SUN_PATH_MAX - 1,
            ),
            Self::InteriorNul { path } => {
                write!(f, "socket path {} contains a NUL byte", path.display())
            }
            Self::NoParent { path } => {
                write!(f, "socket path {} has no parent directory", path.display())
            }
            Self::UnsafeDir { path, reason } => {
                write!(f, "refusing socket directory {}: {reason}", path.display())
            }
            Self::Locked { lock } => write!(
                f,
                "another meguriwm holds {}; is one already running?",
                lock.display()
            ),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for PathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> PathError + '_ {
    move |source| PathError::Io {
        path: path.to_owned(),
        source,
    }
}

/// The socket path for this process: `explicit` (from `--socket`), then
/// `MEGURIWM_SOCKET` when set and non-empty, then the per-user default.
///
/// A relative path is made absolute against the current directory, so it
/// always has a parent to hold the lock (launchd starts services in `/`).
pub fn resolve_socket_path(explicit: Option<&Path>) -> PathBuf {
    resolve_with(
        explicit,
        std::env::var_os(SOCKET_ENV),
        darwin_user_temp_dir(),
        // SAFETY: getuid has no preconditions and cannot fail.
        unsafe { libc::getuid() },
    )
}

/// [`resolve_socket_path`] with every input passed in, for tests.
pub fn resolve_with(
    explicit: Option<&Path>,
    env: Option<OsString>,
    user_temp_dir: Option<PathBuf>,
    uid: u32,
) -> PathBuf {
    if let Some(path) = explicit {
        return absolutize(path);
    }
    if let Some(path) = env.filter(|p| !p.is_empty()) {
        return absolutize(Path::new(&path));
    }
    match user_temp_dir {
        Some(dir) => default_socket_path(&dir),
        None => fallback_socket_path(uid),
    }
}

/// `path` joined onto the current directory when relative. Left as is when
/// the current directory cannot be read; binding then reports the problem.
fn absolutize(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}

/// Whether `dir` is one of the directories this crate picks by default, which
/// it owns outright and may chmod, as opposed to one the user named.
fn is_default_dir(dir: &Path) -> bool {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let fallback = fallback_socket_path(uid);
    let default = darwin_user_temp_dir().map(|t| default_socket_path(&t));
    [Some(fallback), default]
        .into_iter()
        .flatten()
        .any(|sock| sock.parent() == Some(dir))
}

/// `<user_temp_dir>/meguriwm/ipc.sock`.
pub fn default_socket_path(user_temp_dir: &Path) -> PathBuf {
    user_temp_dir.join(DIR_NAME).join(SOCKET_NAME)
}

/// `/tmp/meguriwm-<uid>/ipc.sock`, used when the per-user temp dir is
/// unavailable.
pub fn fallback_socket_path(uid: u32) -> PathBuf {
    PathBuf::from(format!("/tmp/meguriwm-{uid}")).join(SOCKET_NAME)
}

/// `confstr(_CS_DARWIN_USER_TEMP_DIR)`, e.g. `/var/folders/xx/…/T/`.
#[cfg(target_vendor = "apple")]
pub fn darwin_user_temp_dir() -> Option<PathBuf> {
    // SAFETY: a null buffer with length 0 only asks for the needed size.
    let needed = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, std::ptr::null_mut(), 0) };
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u8; needed];
    // SAFETY: `buf` is writable for `buf.len()` bytes.
    let written = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if written == 0 || written > buf.len() {
        return None;
    }
    // `written` counts the NUL terminator.
    buf.truncate(written - 1);
    if buf.is_empty() {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(buf)))
}

#[cfg(not(target_vendor = "apple"))]
pub fn darwin_user_temp_dir() -> Option<PathBuf> {
    None
}

/// Checks that `path` fits `sockaddr_un.sun_path`: at most
/// [`SUN_PATH_MAX`] bytes counting the NUL terminator, and no NUL inside.
pub fn validate_sun_path(path: &Path) -> Result<(), PathError> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.contains(&0) {
        return Err(PathError::InteriorNul {
            path: path.to_owned(),
        });
    }
    if bytes.len() + 1 > SUN_PATH_MAX {
        return Err(PathError::TooLong {
            path: path.to_owned(),
            len: bytes.len(),
        });
    }
    Ok(())
}

/// Makes sure `dir` is safe to hold the socket and its lock.
///
/// A missing `dir` is created (with missing parents) and set to `0700`. An
/// existing one must be a directory owned by this user. Only the default
/// `meguriwm` directory is then tightened to `0700`; a directory the user
/// named (say `$HOME` for `--socket ~/ipc.sock`) keeps its mode, and is
/// refused when group or others may write to it.
pub fn ensure_private_dir(dir: &Path) -> Result<(), PathError> {
    ensure_private_dir_as(dir, is_default_dir(dir))
}

fn ensure_private_dir_as(dir: &Path, owned_by_us: bool) -> Result<(), PathError> {
    let created = match fs::symlink_metadata(dir) {
        Ok(_) => false,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            match DirBuilder::new().recursive(true).mode(0o700).create(dir) {
                Ok(()) => true,
                Err(err) => return Err(io_err(dir)(err)),
            }
        }
        Err(err) => return Err(io_err(dir)(err)),
    };
    let meta = fs::symlink_metadata(dir).map_err(io_err(dir))?;
    if !meta.is_dir() {
        return Err(PathError::UnsafeDir {
            path: dir.to_owned(),
            reason: "not a directory",
        });
    }
    // SAFETY: geteuid has no preconditions and cannot fail.
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err(PathError::UnsafeDir {
            path: dir.to_owned(),
            reason: "owned by another user",
        });
    }
    let mode = meta.mode() & 0o7777;
    if created || owned_by_us {
        if mode != 0o700 {
            fs::set_permissions(dir, Permissions::from_mode(0o700)).map_err(io_err(dir))?;
        }
    } else if mode & 0o022 != 0 {
        return Err(PathError::UnsafeDir {
            path: dir.to_owned(),
            reason: "group or others can write to it",
        });
    }
    Ok(())
}

/// Restricts the bound socket file to its owner.
pub fn set_socket_permissions_0600(path: &Path) -> Result<(), PathError> {
    fs::set_permissions(path, Permissions::from_mode(0o600)).map_err(io_err(path))
}

/// Removes a socket left behind by a previous server. Call only while
/// holding the [`SocketLock`]; refuses to delete anything but a socket.
pub fn remove_stale_socket(path: &Path) -> Result<(), PathError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(path).map_err(io_err(path)),
        Ok(_) => Err(PathError::UnsafeDir {
            path: path.to_owned(),
            reason: "a non-socket file is in the socket's place",
        }),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_err(path)(err)),
    }
}

/// Exclusive `flock` on `ipc.lock` next to the socket, held for the life of
/// the value (normally the whole server process). Holding it is what makes
/// removing a stale socket and binding a new one race-free.
///
/// The lock file is left in place on drop: unlinking it would let two
/// servers lock different inodes.
#[derive(Debug)]
pub struct SocketLock {
    _file: File,
    path: PathBuf,
}

impl SocketLock {
    /// Checks or creates the socket's directory ([`ensure_private_dir`]) and takes the lock without
    /// blocking. [`PathError::Locked`] means another server is running.
    pub fn acquire(socket_path: &Path) -> Result<Self, PathError> {
        let dir = socket_path.parent().filter(|d| !d.as_os_str().is_empty());
        let Some(dir) = dir else {
            return Err(PathError::NoParent {
                path: socket_path.to_owned(),
            });
        };
        ensure_private_dir(dir)?;
        let path = dir.join(LOCK_NAME);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC)
            .open(&path)
            .map_err(io_err(&path))?;
        // SAFETY: `file` owns a valid descriptor for the duration of the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let err = io::Error::last_os_error();
            return Err(if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
                PathError::Locked { lock: path }
            } else {
                io_err(&path)(err)
            });
        }
        Ok(Self { _file: file, path })
    }

    /// Path of the lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mipc-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn explicit_path_wins() {
        let path = resolve_with(
            Some(Path::new("/x/explicit.sock")),
            Some("/x/env.sock".into()),
            Some("/var/folders/T".into()),
            501,
        );
        assert_eq!(path, Path::new("/x/explicit.sock"));
    }

    #[test]
    fn env_beats_default() {
        let path = resolve_with(
            None,
            Some("/x/env.sock".into()),
            Some("/var/folders/T".into()),
            501,
        );
        assert_eq!(path, Path::new("/x/env.sock"));
    }

    #[test]
    fn empty_env_is_ignored() {
        let path = resolve_with(None, Some("".into()), Some("/var/folders/T/".into()), 501);
        assert_eq!(path, Path::new("/var/folders/T/meguriwm/ipc.sock"));
    }

    #[test]
    fn user_temp_dir_is_the_default() {
        let path = resolve_with(None, None, Some("/var/folders/ab/cd/T/".into()), 501);
        assert_eq!(path, Path::new("/var/folders/ab/cd/T/meguriwm/ipc.sock"));
    }

    #[test]
    fn tmp_fallback_without_user_temp_dir() {
        let path = resolve_with(None, None, None, 501);
        assert_eq!(path, Path::new("/tmp/meguriwm-501/ipc.sock"));
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn confstr_returns_an_absolute_dir() {
        let dir = darwin_user_temp_dir().expect("per-user temp dir");
        assert!(dir.is_absolute(), "{}", dir.display());
        assert!(dir.is_dir(), "{}", dir.display());
        assert!(validate_sun_path(&default_socket_path(&dir)).is_ok());
    }

    #[test]
    fn sun_path_limit_counts_the_nul() {
        let fits = PathBuf::from(format!("/{}", "a".repeat(SUN_PATH_MAX - 2)));
        assert_eq!(fits.as_os_str().len(), SUN_PATH_MAX - 1);
        assert!(validate_sun_path(&fits).is_ok());

        let over = PathBuf::from(format!("/{}", "a".repeat(SUN_PATH_MAX - 1)));
        assert!(matches!(
            validate_sun_path(&over),
            Err(PathError::TooLong { len, .. }) if len == SUN_PATH_MAX
        ));
    }

    #[test]
    fn sun_path_rejects_nul() {
        let path = PathBuf::from(OsString::from(std::ffi::OsStr::from_bytes(b"/tmp/a\0b")));
        assert!(matches!(
            validate_sun_path(&path),
            Err(PathError::InteriorNul { .. })
        ));
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let dir = scratch_dir("lock");
        let socket = dir.join("nested").join(SOCKET_NAME);

        let first = SocketLock::acquire(&socket).unwrap();
        assert_eq!(first.path(), dir.join("nested").join(LOCK_NAME));
        let mode = fs::metadata(dir.join("nested")).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700);

        assert!(matches!(
            SocketLock::acquire(&socket),
            Err(PathError::Locked { .. })
        ));
        drop(first);
        let again = SocketLock::acquire(&socket).unwrap();
        drop(again);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn default_dir_is_tightened_to_0700() {
        let dir = scratch_dir("perm");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir_as(&dir, true).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn explicit_existing_dir_keeps_its_mode() {
        let dir = scratch_dir("keep");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
        let socket = resolve_with(Some(&dir.join(SOCKET_NAME)), None, None, 501);
        let lock = SocketLock::acquire(&socket).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o755);
        drop(lock);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn explicit_writable_dir_is_refused_and_left_alone() {
        let dir = scratch_dir("open");
        fs::create_dir_all(&dir).unwrap();
        for mode in [0o777, 0o1777, 0o775] {
            fs::set_permissions(&dir, Permissions::from_mode(mode)).unwrap();
            assert!(
                matches!(ensure_private_dir(&dir), Err(PathError::UnsafeDir { .. })),
                "{mode:o}"
            );
            assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o7777, mode);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn relative_socket_path_is_made_absolute() {
        let cwd = std::env::current_dir().unwrap();
        for path in [
            resolve_with(Some(Path::new("ipc.sock")), None, None, 501),
            resolve_with(None, Some("ipc.sock".into()), None, 501),
        ] {
            assert!(path.is_absolute(), "{}", path.display());
            assert_eq!(path.parent(), Some(cwd.as_path()));
            assert_eq!(path.file_name().unwrap(), SOCKET_NAME);
        }
    }

    #[test]
    fn default_dirs_are_recognised() {
        assert!(is_default_dir(
            fallback_socket_path(unsafe { libc::getuid() })
                .parent()
                .unwrap()
        ));
        if let Some(tmp) = darwin_user_temp_dir() {
            assert!(is_default_dir(default_socket_path(&tmp).parent().unwrap()));
        }
        assert!(!is_default_dir(Path::new("/tmp")));
    }

    #[test]
    fn socket_permissions_and_stale_removal() {
        let dir = scratch_dir("sock");
        ensure_private_dir(&dir).unwrap();
        let socket = dir.join(SOCKET_NAME);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        set_socket_permissions_0600(&socket).unwrap();
        assert_eq!(fs::metadata(&socket).unwrap().mode() & 0o777, 0o600);
        drop(listener);

        remove_stale_socket(&socket).unwrap();
        assert!(!socket.exists());
        // Missing is fine; a regular file is refused.
        remove_stale_socket(&socket).unwrap();
        fs::write(&socket, b"not a socket").unwrap();
        assert!(remove_stale_socket(&socket).is_err());
        assert!(socket.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
