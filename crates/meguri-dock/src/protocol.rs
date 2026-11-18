use crate::{DockIdentity, DockInfo, Error, Result};
pub(crate) const MAGIC: u32 = 0x4d475244;
pub(crate) const VERSION: u16 = 1;
pub(crate) const HEADER_SIZE: usize = 24;
pub(crate) const HELLO_SIZE: usize = 56;
pub(crate) const HELLO: u16 = 1;
pub(crate) const STOP: u16 = 2;
/// Replaces the processes whose windows this connection may move.
pub(crate) const MANAGE: u16 = 3;
pub(crate) const MOVE: u16 = 4;
/// Moves windows and sets their transforms in one transaction.
pub(crate) const UPDATE: u16 = 5;
pub const MAX_MANAGED: usize = 64;
/// Most windows one MOVE or UPDATE request carries.
pub const MAX_MOVES: usize = 256;
#[cfg(test)]
pub(crate) const MOVE_ENTRY: usize = 20;
pub(crate) const MOVE_DIRECT: u32 = 1;
pub(crate) const MOVE_REASSOCIATE: u32 = 2;
pub(crate) const MOVE_VERIFY: u32 = 4;
/// Per-window status of a MOVE: the window is not owned by a managed process.
pub(crate) const MOVE_REFUSED: u32 = 1;
/// Per-window status of a verified MOVE: read back, the window was not at its new
/// origin.
pub(crate) const MOVE_NOT_APPLIED: u32 = 2;
/// HELLO capability: the payload has a SkyLight connection.
pub const CAPABILITY_SKYLIGHT: u32 = 1;
/// HELLO capability: the payload resolved everything MOVE needs.
pub const CAPABILITY_MOVE: u32 = 2;
/// HELLO capability: the payload resolved everything UPDATE needs.
pub const CAPABILITY_UPDATE: u32 = 4;
/// HELLO capability: UPDATE can also set a window's system alpha.
pub const CAPABILITY_ALPHA: u32 = 8;
/// HELLO capability: UPDATE can also set sublevels ([`crate::WindowUpdate::sublevel`]).
pub const CAPABILITY_SUBLEVEL: u32 = 16;
/// HELLO capability: UPDATE can also put a window into another's ordering group
/// ([`crate::Show::Group`]).
pub const CAPABILITY_GROUP: u32 = 32;
/// HELLO capability: UPDATE can also take a window's shadow away and give it back
/// ([`crate::Show::Shadow`]).
pub const CAPABILITY_SHADOW: u32 = 64;
pub(crate) const UPDATE_ENTRY: usize = 68;
pub(crate) const UPDATE_MOVE: u32 = 1;
pub(crate) const UPDATE_SHOW: u32 = 2;
pub(crate) const UPDATE_RESET: u32 = 4;
pub(crate) const UPDATE_ABOVE: u32 = 8;
pub(crate) const UPDATE_OUT: u32 = 16;
pub(crate) const UPDATE_RAISE: u32 = 32;
pub(crate) const UPDATE_ALPHA: u32 = 64;
pub(crate) const UPDATE_SUBLEVEL: u32 = 128;
pub(crate) const UPDATE_GROUP: u32 = 256;
pub(crate) const UPDATE_SHADOW: u32 = 512;
/// Most windows one connection may give a sublevel other than 0 at a time (the
/// bridge forgets the ones that are gone when it needs room); it gives them all 0
/// back when the connection closes.
pub const MAX_LAYERED: usize = 512;
/// Most windows still there one connection may give an alpha to rest at other than
/// 1 at a time ([`crate::Show::Opacity`]; the bridge forgets the ones that are gone
/// when it needs room); it gives them all 1 back when the connection closes.
pub const MAX_RESTED: usize = 512;
/// Most windows still there whose shadow one connection may take away at a time
/// ([`crate::Show::Shadow`]; the bridge forgets the ones that are gone when it needs
/// room); it gives them all their shadow back when the connection closes.
pub const MAX_SHADED: usize = 512;
/// Most windows one connection may show elsewhere at a time (not reset since); the
/// bridge refuses to show more and resets them all when the connection closes.
pub const MAX_SHOWN: usize = 256;
/// Largest bodies of a full MOVE and UPDATE, and of any request.
#[cfg(test)]
pub(crate) const MAX_MOVE_BODY: usize = 8 + MAX_MOVES * MOVE_ENTRY;
pub(crate) const MAX_UPDATE_BODY: usize = 8 + MAX_MOVES * UPDATE_ENTRY;
pub(crate) const MAX_BODY: usize = MAX_UPDATE_BODY;
/// Largest reply body (the statuses of a full MOVE or UPDATE, or HELLO).
pub(crate) const MAX_REPLY: usize = 4 + MAX_MOVES * 4;
const RESPONSE: u16 = 0x8000;
#[cfg(test)]
pub(crate) fn request(opcode: u16, id: u64) -> [u8; HEADER_SIZE] {
    request_with_body(opcode, id, 0)
}
pub(crate) fn request_with_body(opcode: u16, id: u64, length: usize) -> [u8; HEADER_SIZE] {
    let mut b = [0; HEADER_SIZE];
    b[..4].copy_from_slice(&MAGIC.to_be_bytes());
    b[4..6].copy_from_slice(&VERSION.to_be_bytes());
    b[6..8].copy_from_slice(&opcode.to_be_bytes());
    b[8..16].copy_from_slice(&id.to_be_bytes());
    b[16..20].copy_from_slice(&(length as u32).to_be_bytes());
    b
}
/// Checks a response header against its request; the body must be `expected` bytes.
pub(crate) fn response_header(
    b: &[u8; HEADER_SIZE],
    opcode: u16,
    id: u64,
    expected: usize,
) -> Result<()> {
    if u32::from_be_bytes(b[..4].try_into().unwrap()) != MAGIC {
        return Err(Error::Protocol("invalid magic".into()));
    }
    if u16::from_be_bytes(b[4..6].try_into().unwrap()) != VERSION {
        return Err(Error::Protocol("unsupported version".into()));
    }
    if u16::from_be_bytes(b[6..8].try_into().unwrap()) != opcode | RESPONSE
        || u64::from_be_bytes(b[8..16].try_into().unwrap()) != id
    {
        return Err(Error::Protocol("response does not match request".into()));
    }
    let length = u32::from_be_bytes(b[16..20].try_into().unwrap()) as usize;
    let status = u32::from_be_bytes(b[20..24].try_into().unwrap());
    if status != 0 {
        return Err(Error::Protocol(format!(
            "server rejected request (status {status})"
        )));
    }
    if length != expected {
        return Err(Error::Protocol(format!(
            "unexpected body length {length}, expected {expected}"
        )));
    }
    Ok(())
}
pub(crate) fn hello(b: &[u8]) -> Result<DockInfo> {
    let b: &[u8; HELLO_SIZE] = b
        .try_into()
        .map_err(|_| Error::Protocol("HELLO body has the wrong size".into()))?;
    let int = |i| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
    let build = &b[24..];
    let end = build.iter().position(|&v| v == 0).unwrap_or(build.len());
    let build = std::str::from_utf8(&build[..end])
        .map_err(|_| Error::Protocol("invalid build identifier".into()))?;
    if build.is_empty() || !build.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Protocol("invalid build identifier".into()));
    }
    Ok(DockInfo {
        process: DockIdentity {
            pid: int(0) as i32,
            uid: int(4),
            start_us: u64::from_be_bytes(b[16..24].try_into().unwrap()),
        },
        skylight_connection: int(8) as i32,
        capabilities: int(12),
        build_id: build.to_owned(),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn header() -> [u8; HEADER_SIZE] {
        request_with_body(HELLO | RESPONSE, 41, HELLO_SIZE)
    }
    #[test]
    fn wire_header_rejects_wrong_response_and_oversized_body() {
        let mut b = header();
        assert!(response_header(&b, HELLO, 41, HELLO_SIZE).is_ok());
        assert!(response_header(&b, HELLO, 42, HELLO_SIZE).is_err());
        b[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(response_header(&b, HELLO, 41, HELLO_SIZE).is_err());
    }
    #[test]
    fn wire_header_rejects_foreign_protocol() {
        for offset in [0, 4, 6, 20] {
            let mut b = header();
            b[offset] ^= 1;
            assert!(response_header(&b, HELLO, 41, HELLO_SIZE).is_err());
        }
    }
    #[test]
    fn hello_rejects_invalid_build() {
        assert!(hello(&[0; HELLO_SIZE]).is_err());
        let mut b = [0; HELLO_SIZE];
        b[24] = 0xff;
        assert!(hello(&b).is_err());
        assert!(hello(&[0; 8]).is_err());
    }
}
