use crate::{Error, Result};
use std::{
    ffi::{CString, c_char},
    io,
    os::fd::{FromRawFd, OwnedFd},
    path::Path,
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DockIdentity {
    pub pid: i32,
    pub uid: u32,
    pub start_us: u64,
}
unsafe extern "C" {
    fn mg_user_id() -> u32;
    fn mg_current_dock(out: *mut DockIdentity) -> i32;
    fn mg_peer_identity(fd: i32, out: *mut DockIdentity) -> i32;
    fn mg_lock_file(path: *const c_char) -> i32;
}
pub(crate) fn uid() -> u32 {
    unsafe { mg_user_id() }
}
pub(crate) fn current_dock() -> Result<DockIdentity> {
    let mut out = DockIdentity::default();
    let code = unsafe { mg_current_dock(&mut out) };
    if code != 0 {
        return Err(Error::io(
            "discover Dock",
            io::Error::from_raw_os_error(code),
        ));
    }
    if out.uid != uid() {
        return Err(Error::Precondition(
            "run MeguriWM as the logged-in user; sudo is used only for the injector helper".into(),
        ));
    }
    Ok(out)
}
pub(crate) fn peer(fd: i32) -> Result<DockIdentity> {
    let mut out = DockIdentity::default();
    let code = unsafe { mg_peer_identity(fd, &mut out) };
    if code != 0 {
        return Err(Error::io(
            "authenticate socket peer",
            io::Error::from_raw_os_error(code),
        ));
    }
    Ok(out)
}
pub(crate) fn try_lock(path: &Path) -> Result<OwnedFd> {
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| Error::Precondition("NUL in lock path".into()))?;
    let fd = unsafe { mg_lock_file(path.as_ptr()) };
    if fd < 0 {
        return Err(Error::io(
            "lock injection lifecycle",
            io::Error::from_raw_os_error(-fd),
        ));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}
