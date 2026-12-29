use sparq_crdt::{CrdtError, UpdateError};
use sparq_e2ee_ng::broker_protocol::ErrorCode;
use std::fmt;
use std::io;

/// Why a [`Client`](crate::Client) could not do something. Unless a variant says
/// otherwise, nothing has changed.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The client has no write access for the current epoch.
    ReadOnly,
    /// This client has no access to the first epochs, and has not received the
    /// snapshot of a later one that it could start from: sync first.
    NotReady,
    /// The current epoch is over, or a later one is known, whose capability or
    /// first commit is not here. Import the new capability and sync.
    EpochClosed,
    /// No broker is known to have some commit of this client that the next epoch
    /// would build on, and it cannot be published after that. Sync first.
    Unpublished,
    /// The store belongs to another branch, or one of its records is damaged.
    Store(&'static str),
    /// The store failed. If this happened while writing, what reached the disk is
    /// unknown, and the client refuses to go on until it is opened again.
    StoreIo(io::Error),
    /// The connection is gone. Everything received so far is kept.
    Transport(io::Error),
    /// The broker refused a request.
    Refused(ErrorCode),
    /// The broker broke the protocol, or a key, capability or local change does not
    /// fit the profile.
    Protocol(sparq_e2ee_ng::Error),
    /// The dataset refused a change.
    Crdt(CrdtError),
    /// The query is invalid or ran out of its budget.
    Query(String),
    /// The update request is invalid, not supported or ran out of its budget.
    Update(UpdateError),
    /// This call sent as many requests as it may. The next one goes on from there.
    Paused,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::ReadOnly => f.write_str("no write access in the current epoch"),
            Error::NotReady => f.write_str("there is no snapshot to start from yet"),
            Error::EpochClosed => {
                f.write_str("the current epoch is closed; a newer capability is needed")
            }
            Error::Unpublished => f.write_str("own commits are not published yet"),
            Error::Store(why) => write!(f, "local store: {why}"),
            Error::StoreIo(e) => write!(f, "local store: {e}"),
            Error::Transport(e) => write!(f, "connection to the broker: {e}"),
            Error::Refused(code) => write!(f, "the broker refused: {code:?}"),
            Error::Protocol(e) => e.fmt(f),
            Error::Crdt(e) => e.fmt(f),
            Error::Query(why) => write!(f, "query failed: {why}"),
            Error::Update(e) => e.fmt(f),
            Error::Paused => f.write_str("request budget used up"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::StoreIo(e) | Error::Transport(e) => Some(e),
            Error::Protocol(e) => Some(e),
            Error::Crdt(e) => Some(e),
            Error::Update(e) => Some(e),
            _ => None,
        }
    }
}

impl From<sparq_e2ee_ng::Error> for Error {
    fn from(e: sparq_e2ee_ng::Error) -> Self {
        Error::Protocol(e)
    }
}

impl From<CrdtError> for Error {
    fn from(e: CrdtError) -> Self {
        Error::Crdt(e)
    }
}

impl From<UpdateError> for Error {
    fn from(e: UpdateError) -> Self {
        Error::Update(e)
    }
}
