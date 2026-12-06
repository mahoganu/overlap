use std::fmt;

/// Every message is written for the person using the app: what happened, and what to do.
/// None quotes a value from anyone's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Something about this side's file or choices.
    Usage(String),
    /// The partner typed a different code, or someone else tried to join.
    WrongCode,
    /// The partner chose not to go ahead.
    PartnerDeclined,
    /// The partner's app broke the protocol, or a message was altered on the way.
    Partner(String),
    /// The relay, the network, or the partner went away.
    Network(String),
    Cancelled,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Usage(m) => write!(f, "{m}"),
            Error::WrongCode => write!(f, "The code didn't match. Nothing was shared. Start again with a new code."),
            Error::PartnerDeclined => write!(f, "Your partner chose not to go ahead. Nothing was shared."),
            Error::Partner(m) => write!(f, "The exchange stopped because {m}. Nothing further was shared."),
            Error::Network(m) => write!(f, "{m}"),
            Error::Cancelled => write!(f, "Cancelled. Nothing was shared."),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn usage<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::Usage(m.into()))
}

pub(crate) fn partner<T>(m: &str) -> Result<T> {
    Err(Error::Partner(m.into()))
}
