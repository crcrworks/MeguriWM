//! Config discovery (`docs/design/bar.md` §6.1) and the kqueue watch that turns a
//! save of the config, or of anything it `require`s, into a reload.

use std::{
    ffi::{CString, OsString},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use super::DEFAULT_CONFIG;

/// Quiet time after the last change before a reload, as in `meguriwm`.
pub const QUIET: Duration = Duration::from_millis(100);

pub const CONFIG_ENV: &str = "MEGURIBAR_CONFIG";

/// The config to run and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigSource {
    /// `None` for the built-in `default.lua`.
    pub path: Option<PathBuf>,
    /// Base directory of relative `require`s.
    pub dir: PathBuf,
    /// The usual place of a user config while the built-in one runs: a reload
    /// picks the file up once it exists.
    pub fallback: Option<PathBuf>,
}

impl ConfigSource {
    pub fn builtin() -> Self {
        Self {
            path: None,
            dir: PathBuf::new(),
            fallback: None,
        }
    }

    pub fn file(path: PathBuf) -> Self {
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        Self {
            path: Some(path),
            dir,
            fallback: None,
        }
    }

    /// The config text: the file, or `default.lua`.
    pub fn read(&self) -> Result<String, String> {
        match &self.path {
            Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display())),
            None => Ok(DEFAULT_CONFIG.to_owned()),
        }
    }

    pub fn chunk_name(&self) -> String {
        match &self.path {
            Some(p) => format!("@{}", p.display()),
            None => "=meguribar default.lua".to_owned(),
        }
    }

    pub fn describe(&self) -> String {
        self.path
            .as_ref()
            .map_or_else(|| "built-in config".to_owned(), |p| p.display().to_string())
    }

    /// Switches from the built-in config to the user file once it exists.
    pub(crate) fn refresh(&mut self) {
        if self.path.is_none()
            && let Some(f) = self.fallback.as_ref().filter(|f| f.is_file())
        {
            *self = Self::file(f.clone());
        }
    }
}

/// Finds the config: `--config`, else `MEGURIBAR_CONFIG`, else
/// `$XDG_CONFIG_HOME/meguribar/meguribar.lua` (when absolute), else
/// `~/.config/meguribar/meguribar.lua`, else the built-in `default.lua`. A file
/// named explicitly must exist.
pub fn resolve_config_path(cli_path: Option<&Path>) -> Result<ConfigSource, String> {
    resolve_with(
        cli_path,
        std::env::var_os(CONFIG_ENV),
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

/// [`resolve_config_path`] with the environment given, for tests.
pub fn resolve_with(
    cli_path: Option<&Path>,
    env_config: Option<OsString>,
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
) -> Result<ConfigSource, String> {
    let named = cli_path.map(|p| (p.to_path_buf(), "--config")).or_else(|| {
        env_config
            .filter(|v| !v.is_empty())
            .map(|v| (PathBuf::from(v), CONFIG_ENV))
    });
    if let Some((path, from)) = named {
        if !path.is_file() {
            return Err(format!("{from}: no config file at {}", path.display()));
        }
        let path = path.canonicalize().unwrap_or(path);
        return Ok(ConfigSource::file(path));
    }
    let mut candidates = Vec::new();
    if let Some(xdg) = xdg_config_home
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        candidates.push(xdg.join("meguribar").join("meguribar.lua"));
    }
    if let Some(home) = home.map(PathBuf::from).filter(|p| p.is_absolute()) {
        candidates.push(home.join(".config").join("meguribar").join("meguribar.lua"));
    }
    if let Some(found) = candidates.iter().find(|c| c.is_file()) {
        return Ok(ConfigSource::file(found.clone()));
    }
    let mut source = ConfigSource::builtin();
    if let Some(first) = candidates.into_iter().next() {
        source.dir = first.parent().map(Path::to_path_buf).unwrap_or_default();
        source.fallback = Some(first);
    }
    Ok(source)
}

// ---------------------------------------------------------------------------
// kqueue watch
// ---------------------------------------------------------------------------

/// Watches files with `EVFILT_VNODE` on its own thread and calls back once a
/// burst of changes has been quiet for [`QUIET`].
pub struct ConfigWatch {
    kq: libc::c_int,
    files: Arc<Mutex<Files>>,
}

#[derive(Default)]
struct Files {
    wanted: Vec<PathBuf>,
    /// What each wanted path was when last looked at.
    seen: Vec<Option<Fingerprint>>,
    open: Vec<libc::c_int>,
    closed: bool,
}

/// Identity and version of the file a path leads to (symlinks followed).
type Fingerprint = (u64, u64, u64, i64, i64, i64, i64);

fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let m = std::fs::metadata(path).ok()?;
    Some((
        m.dev() as u64,
        m.ino(),
        m.size(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    ))
}

fn fingerprints(paths: &[PathBuf]) -> Vec<Option<Fingerprint>> {
    paths.iter().map(|p| fingerprint(p)).collect()
}

impl Files {
    fn sync(&mut self, kq: libc::c_int) {
        if self.closed {
            return;
        }
        let Files { wanted, open, .. } = self;
        sync(kq, open, wanted);
    }
}

fn lock(files: &Mutex<Files>) -> std::sync::MutexGuard<'_, Files> {
    files.lock().unwrap_or_else(|e| e.into_inner())
}

fn kevent(
    kq: libc::c_int,
    changes: &[libc::kevent],
    out: &mut [libc::kevent],
    wait: Option<Duration>,
) -> i32 {
    let timeout = wait.map(|d| libc::timespec {
        tv_sec: d.as_secs() as libc::time_t,
        tv_nsec: d.subsec_nanos() as libc::c_long,
    });
    // SAFETY: the buffers are valid for their lengths.
    unsafe {
        libc::kevent(
            kq,
            changes.as_ptr(),
            changes.len() as i32,
            out.as_mut_ptr(),
            out.len() as i32,
            timeout.as_ref().map_or(std::ptr::null(), |t| t as *const _),
        )
    }
}

fn event(ident: libc::uintptr_t, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

/// `EVFILT_USER` identifier that wakes the thread to stop.
const STOP: libc::uintptr_t = 1;

impl ConfigWatch {
    pub fn spawn(changed: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        // SAFETY: plain syscall.
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let stop = event(STOP, libc::EVFILT_USER, libc::EV_ADD | libc::EV_CLEAR, 0);
        if kevent(kq, &[stop], &mut [], Some(Duration::ZERO)) < 0 {
            let err = std::io::Error::last_os_error();
            // SAFETY: ours.
            unsafe { libc::close(kq) };
            return Err(err);
        }
        let files = Arc::new(Mutex::new(Files::default()));
        let watched = files.clone();
        thread::Builder::new()
            .name("meguribar-config-watch".into())
            .spawn(move || run(kq, &watched, &changed))?;
        Ok(Self { kq, files })
    }

    /// The paths are watched once this returns, so a change right after it is
    /// not missed.
    pub fn set(&self, paths: Vec<PathBuf>) {
        let mut files = lock(&self.files);
        files.seen = fingerprints(&paths);
        files.wanted = paths;
        files.sync(self.kq);
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        lock(&self.files).wanted.clone()
    }
}

impl Drop for ConfigWatch {
    fn drop(&mut self) {
        let mut files = lock(&self.files);
        files.closed = true;
        for fd in files.open.drain(..) {
            // SAFETY: ours.
            unsafe { libc::close(fd) };
        }
        drop(files);
        let wake = event(STOP, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER);
        kevent(self.kq, &[wake], &mut [], Some(Duration::ZERO));
        // The thread closes `kq` on its way out.
    }
}

fn open_events(path: &Path) -> Option<libc::c_int> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: a valid path; the descriptor is only for events.
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC) };
    (fd >= 0).then_some(fd)
}

/// What to open for `paths`: each file, the nearest directory above it that
/// exists (its entries change when the file, or a directory on the way to it,
/// is created, deleted or renamed over), and the directory holding any
/// symlink on the way, so a dotfiles manager swapping the link is seen.
fn targets(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: &Path| {
        if !p.as_os_str().is_empty() && !out.iter().any(|o| o == p) {
            out.push(p.to_path_buf());
        }
    };
    for path in paths {
        push(path);
        if let Some(dir) = path.ancestors().skip(1).find(|d| d.is_dir()) {
            push(dir);
        }
        for a in path.ancestors() {
            if std::fs::symlink_metadata(a).is_ok_and(|m| m.file_type().is_symlink())
                && let Some(parent) = a.parent()
            {
                push(parent);
            }
        }
    }
    out
}

/// Opens everything [`targets`] names that exists. A path that cannot be
/// opened (not written yet, or between an editor's delete and write) is seen
/// through a directory above it.
fn sync(kq: libc::c_int, open: &mut Vec<libc::c_int>, paths: &[PathBuf]) {
    for fd in open.drain(..) {
        // SAFETY: the descriptor is ours; closing it drops its events.
        unsafe { libc::close(fd) };
    }
    for path in targets(paths) {
        let Some(fd) = open_events(&path) else {
            continue;
        };
        let watch = event(
            fd as libc::uintptr_t,
            libc::EVFILT_VNODE,
            libc::EV_ADD | libc::EV_CLEAR,
            libc::NOTE_WRITE
                | libc::NOTE_EXTEND
                | libc::NOTE_DELETE
                | libc::NOTE_RENAME
                | libc::NOTE_ATTRIB,
        );
        if kevent(kq, &[watch], &mut [], Some(Duration::ZERO)) < 0 {
            // SAFETY: as above.
            unsafe { libc::close(fd) };
            continue;
        }
        open.push(fd);
    }
}

fn stopping(out: &[libc::kevent]) -> bool {
    out.iter()
        .any(|e| e.filter == libc::EVFILT_USER && e.ident == STOP)
}

fn run(kq: libc::c_int, files: &Mutex<Files>, changed: &dyn Fn()) {
    let mut out = [event(0, 0, 0, 0); 16];
    loop {
        let n = kevent(kq, &[], &mut out, None);
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if n == 0 {
            continue;
        }
        if stopping(&out[..n as usize]) {
            break;
        }
        // Let the burst pass: an editor may write, truncate or replace the file.
        loop {
            let n = kevent(kq, &[], &mut out, Some(QUIET));
            if n <= 0 {
                break;
            }
            if stopping(&out[..n as usize]) {
                // SAFETY: ours; the watch is gone.
                unsafe { libc::close(kq) };
                return;
            }
        }
        let mut f = lock(files);
        if f.closed {
            break;
        }
        // A file replaced is a new one at the same path. Watched again before
        // the reload reads it, so a change after the read is seen.
        f.sync(kq);
        // A watched directory also changes for files nobody asked about.
        let now = fingerprints(&f.wanted);
        let differs = now != f.seen;
        f.seen = now;
        drop(f);
        if differs {
            changed();
        }
    }
    // SAFETY: ours; the watch is gone.
    unsafe { libc::close(kq) };
}
