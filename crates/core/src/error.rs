use std::fmt;

/// Every error states what happened and, where there is one, what to do. None quotes a cell value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The input, configuration or terms are wrong; nothing was sent.
    Usage(String),
    /// The partner holds a different secret, or a handshake message was altered.
    WrongSecret,
    /// The partner started over after the session began.
    PartnerRestarted,
    /// The partner deviated from the protocol or a message failed authentication.
    Protocol(String),
    /// Nothing arrived in time.
    Timeout(String),
    /// The operator stopped the run.
    Aborted,
    /// The mailbox, the file system or the network failed.
    Io(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Usage(m) => write!(f, "{m}"),
            Error::WrongSecret => write!(
                f,
                "your partner holds a different secret, or a message was altered. Nothing was sent. \
                 If two runs in a row were cut short, re-invite."
            ),
            Error::PartnerRestarted => write!(f, "your partner restarted the run; run again"),
            Error::Protocol(m) => write!(f, "the exchange stopped: {m}. Nothing further was sent"),
            Error::Timeout(m) => write!(f, "timed out waiting for {m}"),
            Error::Aborted => write!(f, "stopped"),
            Error::Io(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn usage<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::Usage(m.into()))
}

pub(crate) fn protocol<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::Protocol(m.into()))
}
