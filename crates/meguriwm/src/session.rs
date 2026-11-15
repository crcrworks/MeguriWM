//! Saving the workspaces of `run` ([`meguri_core::session`]) to a file, and reading
//! them back when it starts.
//!
//! The core hands every session that differs from the last one to the saver thread,
//! which writes it once nothing has changed for [`QUIET`], or [`LIMIT`] after the
//! first change not written yet when changes keep coming (a drag): a crash or SIGKILL
//! loses at most that much. Stopping writes the last one at once ([`Saver::finish`]).
//! The file is replaced by a rename, so it is never seen half written.
//!
//! The session carries when the system started (`kern.boottime`); one of another
//! boot is not taken up, since window numbers and pids start over.

use meguri_core::{Tiling, World, session::Session};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// How long the session must stay the same before it is written.
const QUIET: Duration = Duration::from_millis(500);
/// How long a change may wait to be written while others keep coming.
const LIMIT: Duration = Duration::from_secs(2);
/// How long stopping waits for the last session to be written.
const FINISH_PATIENCE: Duration = Duration::from_millis(500);

/// Where the session is kept: `explicit` (`--state`), else `meguriwm/session` in
/// `$XDG_STATE_HOME` or `~/.local/state`. None without a home.
pub fn locate(explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit.or_else(|| {
        let base = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|h| h.join(".local/state"))
            })?;
        Some(base.join("meguriwm").join("session"))
    })
}

/// When the system started, in microseconds since 1970; 0 if it cannot be read.
pub fn boot() -> u64 {
    let mut time = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    let mut size = std::mem::size_of::<libc::timeval>();
    // SAFETY: `time` is as large as `size` says, and the name is NUL-terminated.
    let ok = unsafe {
        libc::sysctlbyname(
            c"kern.boottime".as_ptr(),
            (&raw mut time).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } == 0;
    if !ok || size != std::mem::size_of::<libc::timeval>() {
        return 0;
    }
    u64::try_from(time.tv_sec)
        .ok()
        .zip(u64::try_from(time.tv_usec).ok())
        .map_or(0, |(s, us)| s * 1_000_000 + us)
}

/// The session saved at `path`. None without a file; one that cannot be read is
/// warned about and left for the next save to replace.
pub fn load(path: &Path) -> Option<Session> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            crate::run::warn(format_args!(
                "session {}: {e}; starting afresh",
                path.display()
            ));
            return None;
        }
    };
    match Session::parse(&text) {
        Ok(session) if session.boot != boot() && session.boot != 0 && boot() != 0 => {
            eprintln!(
                "meguriwm: the session in {} is of an earlier boot; starting afresh",
                path.display()
            );
            None
        }
        Ok(session) => Some(session),
        Err(e) => {
            crate::run::warn(format_args!(
                "session {}: {e}; starting afresh",
                path.display()
            ));
            None
        }
    }
}

enum Msg {
    Save(String),
    /// Write this now, say when it is done, and write nothing after it.
    Finish(String, mpsc::SyncSender<()>),
}

/// The core's end of the saver thread.
pub struct Saver {
    tx: mpsc::Sender<Msg>,
    last: Option<Session>,
    boot: u64,
}

impl Saver {
    pub fn spawn(path: PathBuf) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("meguri-session".into())
            .spawn(move || save(&path, &rx))?;
        Ok(Self {
            tx,
            last: None,
            boot: boot(),
        })
    }

    /// Hands the session of `tiling` on to be written, if it changed.
    pub fn update(&mut self, tiling: &Tiling, world: &World) {
        let session = Session {
            boot: self.boot,
            ..tiling.session(world)
        };
        if self.last.as_ref() == Some(&session) {
            return;
        }
        let _ = self.tx.send(Msg::Save(session.write()));
        self.last = Some(session);
    }

    /// Writes the session of `tiling` now, waiting at most [`FINISH_PATIENCE`].
    pub fn finish(&mut self, tiling: &Tiling, world: &World) {
        let (done, wait) = mpsc::sync_channel(1);
        if self
            .tx
            .send(Msg::Finish(
                Session {
                    boot: self.boot,
                    ..tiling.session(world)
                }
                .write(),
                done,
            ))
            .is_ok()
            && wait.recv_timeout(FINISH_PATIENCE).is_err()
        {
            crate::run::warn(format_args!(
                "saving the session took over {FINISH_PATIENCE:?}; it may be out of date"
            ));
        }
    }
}

fn save(path: &Path, rx: &mpsc::Receiver<Msg>) {
    let mut warned = false;
    let mut write = |text: &str| match write_file(path, text) {
        Ok(()) => warned = false,
        Err(e) if !warned => {
            warned = true;
            crate::run::warn(format_args!(
                "saving the session to {}: {e}",
                path.display()
            ));
        }
        Err(_) => {}
    };
    while let Ok(msg) = rx.recv() {
        let mut text = match msg {
            Msg::Save(text) => text,
            Msg::Finish(text, done) => {
                write(&text);
                let _ = done.send(());
                return;
            }
        };
        let due = Instant::now() + LIMIT;
        loop {
            let wait = QUIET.min(due.saturating_duration_since(Instant::now()));
            match rx.recv_timeout(wait) {
                Ok(Msg::Save(newer)) => text = newer,
                Ok(Msg::Finish(last, done)) => {
                    write(&last);
                    let _ = done.send(());
                    return;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    write(&text);
                    break;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    write(&text);
                    return;
                }
            }
        }
    }
}

fn write_file(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_replaced_whole_and_its_directory_made() {
        let dir = std::env::temp_dir().join(format!("meguriwm-session-{}", std::process::id()));
        let path = dir.join("nested").join("session");
        write_file(&path, "one").unwrap();
        write_file(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        assert!(!dir.join("nested").join("session.tmp").exists());
        assert_eq!(load(&dir.join("none")), None);
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(load(&path), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
