use crate::{DockIdentity, DockInfo, Error, Result};
pub(crate) const MAGIC: u32 = 0x4d475244;
pub(crate) const VERSION: u16 = 1;
pub(crate) const HEADER_SIZE: usize = 24;
pub(crate) const HELLO_SIZE: usize = 56;
pub(crate) const HELLO: u16 = 1;
pub(crate) const STOP: u16 = 2;
pub(crate) const MANAGE: u16 = 3;
pub(crate) const MOVE: u16 = 4;
pub(crate) const UPDATE: u16 = 5;
pub const MAX_MANAGED: usize = 64;
pub const MAX_MOVES: usize = 256;
#[cfg(test)]
pub(crate) const MOVE_ENTRY: usize = 20;
pub(crate) const MOVE_DIRECT: u32 = 1;
pub(crate) const MOVE_REASSOCIATE: u32 = 2;
pub(crate) const MOVE_VERIFY: u32 = 4;
pub(crate) const MOVE_REFUSED: u32 = 1;
pub(crate) const MOVE_NOT_APPLIED: u32 = 2;
pub const CAPABILITY_SKYLIGHT: u32 = 1;
pub const CAPABILITY_MOVE: u32 = 2;
pub const CAPABILITY_UPDATE: u32 = 4;
pub const CAPABILITY_ALPHA: u32 = 8;
pub const CAPABILITY_SUBLEVEL: u32 = 16;
pub const CAPABILITY_GROUP: u32 = 32;
pub const CAPABILITY_SHADOW: u32 = 64;
pub const CAPABILITY_CLIP: u32 = 128;
pub(crate) const UPDATE_ENTRY: usize = 112;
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
pub(crate) const UPDATE_CLIP: u32 = 1024;
pub(crate) const UPDATE_UNCLIP: u32 = 2048;
pub(crate) const UPDATE_TRANSLATE: u32 = 4096;
pub(crate) const UPDATE_FILL: u32 = 8192;
pub(crate) const UPDATE_BELOW: u32 = 16384;
pub(crate) const ANCHOR_RIGHT: u32 = 1;
pub(crate) const ANCHOR_BOTTOM: u32 = 2;
pub(crate) const FILL_X: u32 = 4;
pub(crate) const FILL_Y: u32 = 8;
/// In the anchor word, only with [`UPDATE_CLIP`]: the corners left square. 0 rounds all
/// four, as before the bits were there.
pub(crate) const CLIP_SQUARE_TL: u32 = 16;
pub(crate) const CLIP_SQUARE_TR: u32 = 32;
pub(crate) const CLIP_SQUARE_BL: u32 = 64;
pub(crate) const CLIP_SQUARE_BR: u32 = 128;
pub const MAX_LAYERED: usize = 512;
pub const MAX_RESTED: usize = 512;
pub const MAX_SHADED: usize = 512;
pub const MAX_SHOWN: usize = 256;
pub const MAX_CLIPPED: usize = 256;
#[cfg(test)]
pub(crate) const MAX_MOVE_BODY: usize = 8 + MAX_MOVES * MOVE_ENTRY;
pub(crate) const MAX_UPDATE_BODY: usize = 8 + MAX_MOVES * UPDATE_ENTRY;
pub(crate) const MAX_BODY: usize = MAX_UPDATE_BODY;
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
    /// The value protocol.h defines for `name`.
    fn native(name: &str) -> u32 {
        let header = include_str!("../native/protocol.h");
        let line = header
            .lines()
            .find(|l| l.split_whitespace().take(2).eq(["#define", name]))
            .unwrap_or_else(|| panic!("{name} is not in protocol.h"));
        let v = line.split_whitespace().nth(2).unwrap();
        v.trim_end_matches('u').parse().unwrap()
    }
    #[test]
    fn the_anchor_word_agrees_with_the_bridge_and_its_bits_stay_apart() {
        let bits = [
            (ANCHOR_RIGHT, "MG_ANCHOR_RIGHT"),
            (ANCHOR_BOTTOM, "MG_ANCHOR_BOTTOM"),
            (FILL_X, "MG_FILL_X"),
            (FILL_Y, "MG_FILL_Y"),
            (CLIP_SQUARE_TL, "MG_CLIP_SQUARE_TL"),
            (CLIP_SQUARE_TR, "MG_CLIP_SQUARE_TR"),
            (CLIP_SQUARE_BL, "MG_CLIP_SQUARE_BL"),
            (CLIP_SQUARE_BR, "MG_CLIP_SQUARE_BR"),
        ];
        let mut seen = 0;
        for (bit, name) in bits {
            assert_eq!(bit, native(name), "{name}");
            assert_eq!(bit.count_ones(), 1, "{name}");
            assert_eq!(seen & bit, 0, "{name}");
            seen |= bit;
        }
        assert_eq!(native("MG_UPDATE_CLIP"), UPDATE_CLIP);
        assert_eq!(native("MG_UPDATE_ENTRY") as usize, UPDATE_ENTRY);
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
