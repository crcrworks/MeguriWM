use std::{fmt, io};
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug)]
pub enum Error {
    Io {
        action: &'static str,
        source: io::Error,
    },
    Precondition(String),
    Protocol(String),
    PeerMismatch,
    BuildMismatch {
        running: String,
        expected: &'static str,
    },
    HelperFailed(std::process::ExitStatus),
    /// sudo, asked not to prompt ([`crate::SudoMode::NonInteractive`]), needed a
    /// password to run the helper.
    PasswordRequired,
    Timeout(&'static str),
}
impl Error {
    pub(crate) fn io(action: &'static str, source: io::Error) -> Self {
        Self::Io { action, source }
    }
    pub(crate) fn absent_socket(&self) -> bool {
        matches!(self, Self::Io { source, .. } if matches!(source.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused))
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { action, source } => write!(f, "{action}: {source}"),
            Self::Precondition(s) => f.write_str(s),
            Self::Protocol(s) => write!(f, "Dock IPC protocol: {s}"),
            Self::PeerMismatch => {
                f.write_str("socket peer does not match the expected Dock PID, UID, and start time")
            }
            Self::BuildMismatch { running, expected } => write!(
                f,
                "Dock payload build {running} differs from {expected}; `meguriwm dock inject --replace` replaces it"
            ),
            Self::HelperFailed(status) => write!(
                f,
                "injector failed ({status}); check the helper's diagnostic and `meguriwm dock status` before retrying"
            ),
            Self::PasswordRequired => f.write_str(
                "sudo needs a password to run the injector helper, and there is no terminal to ask for it on",
            ),
            Self::Timeout(s) => write!(f, "timed out waiting for {s}"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
