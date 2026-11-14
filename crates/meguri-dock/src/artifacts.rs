use crate::{BUILD_ID, Error, Result, native};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const INJECTOR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/meguri-dock-injector"));
const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libmeguri-dock.dylib"));
pub(crate) fn root(uid: u32) -> PathBuf {
    PathBuf::from(format!("/tmp/meguriwm-{uid}"))
}
pub(crate) fn socket(uid: u32, pid: i32) -> PathBuf {
    root(uid).join(format!("dock-{pid}.sock"))
}
pub(crate) fn validate_directory(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)
        .map_err(|e| Error::io("inspect private runtime directory", e))?;
    if !m.is_dir() || m.uid() != native::uid() || m.mode() & 0o077 != 0 {
        return Err(Error::Precondition(format!(
            "{} must be an owned, private directory (0700)",
            path.display()
        )));
    }
    Ok(())
}
fn directory(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(Error::io("create private runtime directory", e)),
    }
    validate_directory(path)
}
fn materialize(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            if !m.is_file() || m.uid() != native::uid() || m.mode() & 0o077 != 0 {
                return Err(Error::Precondition(format!(
                    "unsafe artifact {}",
                    path.display()
                )));
            }
            if m.mode() & 0o777 == mode
                && fs::read(path).map_err(|e| Error::io("read cached native artifact", e))? == bytes
            {
                return Ok(());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(Error::io("inspect cached native artifact", e)),
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("tmp-{}-{nonce}-{sequence}", std::process::id()));
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|e| Error::io("create native artifact", e))?;
    let result = (|| -> Result<()> {
        f.write_all(bytes)
            .map_err(|e| Error::io("write native artifact", e))?;
        f.sync_all()
            .map_err(|e| Error::io("sync native artifact", e))?;
        f.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|e| Error::io("set native artifact permissions", e))?;
        fs::rename(&temp, path).map_err(|e| Error::io("publish native artifact", e))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
pub(crate) struct Artifacts {
    pub injector: PathBuf,
    pub payload: PathBuf,
}
impl Artifacts {
    pub fn prepare() -> Result<Self> {
        let root = root(native::uid());
        directory(&root)?;
        let build = root.join(BUILD_ID);
        directory(&build)?;
        let injector = build.join("meguri-dock-injector");
        let payload = build.join("libmeguri-dock.dylib");
        materialize(&injector, INJECTOR, 0o700)?;
        materialize(&payload, PAYLOAD, 0o600)?;
        Ok(Self { injector, payload })
    }
}
pub(crate) fn remove_stale_socket(path: &Path) -> Result<()> {
    use std::os::unix::fs::FileTypeExt;
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::io("inspect stale socket", e)),
    };
    if !m.file_type().is_socket() || m.uid() != native::uid() {
        return Err(Error::Precondition(
            "refusing to remove a foreign or non-socket endpoint".into(),
        ));
    }
    match UnixStream::connect(path) {
        Ok(_) => {
            return Err(Error::Precondition(
                "endpoint became active; retry injection".into(),
            ));
        }
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) => {}
        Err(e) => return Err(Error::io("check stale socket", e)),
    }
    fs::remove_file(path).map_err(|e| Error::io("remove stale socket", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_cache_publication_never_shares_temporary_files() {
        let root = root(native::uid());
        directory(&root).unwrap();
        let folder = root.join(format!("cache-test-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&folder).unwrap();
        let path = folder.join("artifact");
        let bytes = [0x5a; 16_384];
        let ready = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let (path, bytes, ready) = (&path, &bytes, &ready);
                scope.spawn(move || {
                    ready.wait();
                    materialize(path, bytes, 0o700).unwrap();
                    assert_eq!(fs::read(path).unwrap(), bytes);
                });
            }
        });
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        fs::remove_dir_all(folder).unwrap();
    }
}
