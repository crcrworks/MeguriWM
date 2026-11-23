//! NDJSON framing: one UTF-8 JSON value per `\n`-terminated line, at most
//! [`MAX_LINE_BYTES`] bytes before the newline (§4).

use std::fmt;
use std::io::{self, Read};

use serde::Serialize;

use crate::protocol::MAX_LINE_BYTES;

/// Bytes requested from the reader per [`LineBuffer::read_from`] call.
const READ_CHUNK: usize = 16 * 1024;

/// Why the byte stream stopped being valid NDJSON. Both are fatal for the
/// connection: once returned, the buffer keeps returning the same error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// A line (or an unterminated tail) grew past the limit.
    TooLong { limit: usize },
    /// A complete line was not valid UTF-8.
    InvalidUtf8,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong { limit } => write!(f, "line exceeds {limit} bytes"),
            Self::InvalidUtf8 => f.write_str("line is not valid UTF-8"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<FrameError> for io::Error {
    fn from(err: FrameError) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, err)
    }
}

/// Splits a byte stream into lines without assuming reads align with them:
/// a read may end mid-line or hold several lines.
///
/// Feed it with [`push`](Self::push) or [`read_from`](Self::read_from) (which
/// passes `WouldBlock` through for non-blocking sockets), then drain
/// [`next_line`](Self::next_line) until it returns `Ok(None)`. Empty lines
/// are skipped and a trailing `\r` is dropped.
#[derive(Debug)]
pub struct LineBuffer {
    buf: Vec<u8>,
    /// Start of the first unconsumed line.
    start: usize,
    /// Bytes from `start` up to here are known to hold no `\n`.
    scanned: usize,
    limit: usize,
    failed: Option<FrameError>,
}

impl Default for LineBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl LineBuffer {
    pub fn new() -> Self {
        Self::with_limit(MAX_LINE_BYTES)
    }

    /// A buffer with a custom line limit (bytes before the `\n`).
    pub fn with_limit(limit: usize) -> Self {
        Self {
            buf: Vec::new(),
            start: 0,
            scanned: 0,
            limit,
            failed: None,
        }
    }

    /// Appends raw bytes.
    pub fn push(&mut self, data: &[u8]) {
        self.compact();
        self.buf.extend_from_slice(data);
    }

    /// Reads once from `reader` into the buffer. `Ok(0)` is EOF; errors,
    /// including `WouldBlock`, come back unchanged. `Interrupted` is retried.
    pub fn read_from<R: Read + ?Sized>(&mut self, reader: &mut R) -> io::Result<usize> {
        self.compact();
        let len = self.buf.len();
        self.buf.resize(len + READ_CHUNK, 0);
        let result = loop {
            match reader.read(&mut self.buf[len..]) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                other => break other,
            }
        };
        self.buf.truncate(len + *result.as_ref().unwrap_or(&0));
        result
    }

    /// The next complete line, `Ok(None)` when only a partial line (or
    /// nothing) is buffered.
    pub fn next_line(&mut self) -> Result<Option<&str>, FrameError> {
        if let Some(err) = self.failed {
            return Err(err);
        }
        loop {
            let Some(offset) = self.buf[self.scanned..].iter().position(|&b| b == b'\n') else {
                self.scanned = self.buf.len();
                let pending = self.scanned - self.start;
                // One byte over is fine while it is the `\r` of a `\r\n`
                // whose `\n` has not arrived yet.
                let awaiting_lf = pending == self.limit + 1 && self.buf.last() == Some(&b'\r');
                if pending > self.limit && !awaiting_lf {
                    return Err(self.fail(FrameError::TooLong { limit: self.limit }));
                }
                return Ok(None);
            };
            let newline = self.scanned + offset;
            let begin = self.start;
            self.start = newline + 1;
            self.scanned = self.start;

            let mut end = newline;
            if end > begin && self.buf[end - 1] == b'\r' {
                end -= 1;
            }
            if end - begin > self.limit {
                return Err(self.fail(FrameError::TooLong { limit: self.limit }));
            }
            if end == begin {
                continue;
            }
            // Validated first and re-borrowed after, because returning the
            // checked `&str` from a match whose other arm mutates `self` does
            // not pass the borrow checker.
            if std::str::from_utf8(&self.buf[begin..end]).is_err() {
                return Err(self.fail(FrameError::InvalidUtf8));
            }
            // SAFETY: the same bytes were just validated as UTF-8.
            return Ok(Some(unsafe {
                std::str::from_utf8_unchecked(&self.buf[begin..end])
            }));
        }
    }

    /// Bytes received but not yet returned as a line.
    pub fn pending_bytes(&self) -> usize {
        self.buf.len() - self.start
    }

    fn fail(&mut self, err: FrameError) -> FrameError {
        self.failed = Some(err);
        self.buf = Vec::new();
        self.start = 0;
        self.scanned = 0;
        err
    }

    fn compact(&mut self) {
        if self.start > 0 {
            self.buf.drain(..self.start);
            self.scanned -= self.start;
            self.start = 0;
        }
    }
}

/// Why a value could not be framed.
#[derive(Debug)]
pub enum EncodeError {
    Json(serde_json::Error),
    /// The serialized value is longer than [`MAX_LINE_BYTES`].
    TooLong {
        len: usize,
        limit: usize,
    },
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(err) => write!(f, "serialize: {err}"),
            Self::TooLong { len, limit } => {
                write!(
                    f,
                    "message is {len} bytes, over the {limit}-byte line limit"
                )
            }
        }
    }
}

impl std::error::Error for EncodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(err) => Some(err),
            Self::TooLong { .. } => None,
        }
    }
}

impl From<serde_json::Error> for EncodeError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// Serializes `value` as one line ending in `\n`.
pub fn encode_line<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    encode_line_into(&mut out, value)?;
    Ok(out)
}

/// Appends `value` as one line to `out`, e.g. a connection's send buffer.
/// On error `out` is left as it was.
///
/// Compact JSON escapes newlines inside strings, so the only `\n` written
/// is the terminator.
pub fn encode_line_into<T: Serialize + ?Sized>(
    out: &mut Vec<u8>,
    value: &T,
) -> Result<(), EncodeError> {
    let start = out.len();
    if let Err(err) = serde_json::to_writer(&mut *out, value) {
        out.truncate(start);
        return Err(err.into());
    }
    let len = out.len() - start;
    if len > MAX_LINE_BYTES {
        out.truncate(start);
        return Err(EncodeError::TooLong {
            len,
            limit: MAX_LINE_BYTES,
        });
    }
    out.push(b'\n');
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(buf: &mut LineBuffer) -> Vec<String> {
        let mut lines = Vec::new();
        while let Some(line) = buf.next_line().unwrap() {
            lines.push(line.to_owned());
        }
        lines
    }

    #[test]
    fn partial_reads_join_into_one_line() {
        let mut buf = LineBuffer::new();
        buf.push(b"{\"id\":1,");
        assert_eq!(buf.next_line().unwrap(), None);
        buf.push(b"\"op\":\"query");
        assert_eq!(buf.next_line().unwrap(), None);
        buf.push(b".state\"}\n");
        assert_eq!(drain(&mut buf), [r#"{"id":1,"op":"query.state"}"#]);
        assert_eq!(buf.pending_bytes(), 0);
    }

    #[test]
    fn byte_by_byte_reads() {
        let mut buf = LineBuffer::new();
        let mut lines = Vec::new();
        for b in b"ab\ncd\n" {
            buf.push(&[*b]);
            lines.extend(drain(&mut buf));
        }
        assert_eq!(lines, ["ab", "cd"]);
    }

    #[test]
    fn several_lines_in_one_read() {
        let mut buf = LineBuffer::new();
        buf.push(b"one\ntwo\r\n\n\nthree\nfour");
        assert_eq!(drain(&mut buf), ["one", "two", "three"]);
        assert_eq!(buf.pending_bytes(), 4);
        buf.push(b"\n");
        assert_eq!(drain(&mut buf), ["four"]);
    }

    #[test]
    fn read_from_handles_short_reads_and_eof() {
        let data = b"{\"a\":1}\n{\"b\":2}\n".to_vec();
        let mut reader = io::Cursor::new(data);
        let mut buf = LineBuffer::new();
        let mut lines = Vec::new();
        loop {
            let n = buf.read_from(&mut reader).unwrap();
            lines.extend(drain(&mut buf));
            if n == 0 {
                break;
            }
        }
        assert_eq!(lines, [r#"{"a":1}"#, r#"{"b":2}"#]);
    }

    #[test]
    fn line_at_the_limit_is_accepted() {
        let mut buf = LineBuffer::with_limit(8);
        buf.push(b"12345678\n");
        assert_eq!(drain(&mut buf), ["12345678"]);
    }

    #[test]
    fn oversized_complete_line_is_rejected() {
        let mut buf = LineBuffer::with_limit(8);
        buf.push(b"123456789\nok\n");
        assert_eq!(buf.next_line(), Err(FrameError::TooLong { limit: 8 }));
        // Fatal: later lines are not handed out.
        assert_eq!(buf.next_line(), Err(FrameError::TooLong { limit: 8 }));
    }

    #[test]
    fn oversized_unterminated_line_is_rejected_before_newline() {
        let mut buf = LineBuffer::with_limit(8);
        buf.push(b"12345678");
        assert_eq!(buf.next_line(), Ok(None));
        buf.push(b"9");
        assert_eq!(buf.next_line(), Err(FrameError::TooLong { limit: 8 }));
        assert_eq!(buf.pending_bytes(), 0);
    }

    #[test]
    fn line_at_the_limit_with_crlf_split_before_lf_is_accepted() {
        let mut buf = LineBuffer::with_limit(8);
        buf.push(b"12345678\r");
        assert_eq!(buf.next_line(), Ok(None));
        buf.push(b"\n");
        assert_eq!(drain(&mut buf), ["12345678"]);

        let mut buf = LineBuffer::new();
        let mut line = vec![b'x'; MAX_LINE_BYTES];
        line.push(b'\r');
        buf.push(&line);
        assert_eq!(buf.next_line(), Ok(None));
        buf.push(b"\n");
        assert_eq!(buf.next_line().unwrap().map(str::len), Some(MAX_LINE_BYTES));
    }

    #[test]
    fn byte_after_a_pending_cr_at_the_limit_is_rejected() {
        let mut buf = LineBuffer::with_limit(8);
        buf.push(b"12345678\r");
        assert_eq!(buf.next_line(), Ok(None));
        buf.push(b"x");
        assert_eq!(buf.next_line(), Err(FrameError::TooLong { limit: 8 }));

        let mut buf = LineBuffer::with_limit(8);
        buf.push(b"12345678\r\r");
        assert_eq!(buf.next_line(), Err(FrameError::TooLong { limit: 8 }));
    }

    #[test]
    fn default_limit_is_one_mebibyte() {
        let mut buf = LineBuffer::new();
        buf.push(&vec![b'x'; MAX_LINE_BYTES + 1]);
        assert_eq!(
            buf.next_line(),
            Err(FrameError::TooLong {
                limit: MAX_LINE_BYTES
            })
        );
    }

    #[test]
    fn invalid_utf8_is_rejected() {
        let mut buf = LineBuffer::new();
        buf.push(b"ok\n\xff\xfe\nnext\n");
        assert_eq!(buf.next_line(), Ok(Some("ok")));
        assert_eq!(buf.next_line(), Err(FrameError::InvalidUtf8));
        assert_eq!(buf.next_line(), Err(FrameError::InvalidUtf8));
    }

    #[test]
    fn utf8_split_across_reads_is_fine() {
        let text = "ワークスペース\n".as_bytes();
        let mut buf = LineBuffer::new();
        buf.push(&text[..4]);
        assert_eq!(buf.next_line(), Ok(None));
        buf.push(&text[4..]);
        assert_eq!(drain(&mut buf), ["ワークスペース"]);
    }

    #[test]
    fn encode_line_appends_newline_and_escapes_embedded_ones() {
        let line = encode_line(&serde_json::json!({"title": "a\nb"})).unwrap();
        assert_eq!(line, b"{\"title\":\"a\\nb\"}\n");
        assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1);
    }

    #[test]
    fn encode_line_into_appends_to_existing_buffer() {
        let mut out = b"x\n".to_vec();
        encode_line_into(&mut out, &1).unwrap();
        encode_line_into(&mut out, "s").unwrap();
        assert_eq!(out, b"x\n1\n\"s\"\n");
    }

    #[test]
    fn encode_line_rejects_oversized_values() {
        let mut out = b"keep\n".to_vec();
        let big = "x".repeat(MAX_LINE_BYTES);
        let err = encode_line_into(&mut out, &big).unwrap_err();
        assert!(matches!(err, EncodeError::TooLong { len, .. } if len == MAX_LINE_BYTES + 2));
        assert_eq!(out, b"keep\n");
    }

    #[test]
    fn encoded_lines_round_trip_through_the_buffer() {
        let mut buf = LineBuffer::new();
        for i in 0..3 {
            buf.push(&encode_line(&i).unwrap());
        }
        assert_eq!(drain(&mut buf), ["0", "1", "2"]);
    }
}
