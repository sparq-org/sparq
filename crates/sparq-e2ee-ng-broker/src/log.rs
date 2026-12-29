//! What the broker writes to its log.
//!
//! A log outlives the broker's memory and is read by more people, so a record
//! has no place for an identifier. A topic, key, block or commit id would let a
//! reader follow one repository: a connection that advances an epoch touches the
//! old and the new topic, and one line naming each would tie them together. This
//! limits what the log discloses, not what the broker itself observes.

use std::fmt;

use sparq_e2ee_ng::broker_protocol::ErrorCode;

/// One handled request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogRecord {
    /// Connection number, counted from the broker's start.
    pub connection: u64,
    /// Name of the request type, or `"frame"` if it could not be read.
    pub kind: &'static str,
    /// Bytes received.
    pub received: u64,
    /// Bytes answered.
    pub sent: u64,
    /// Why it failed, if it did.
    pub error: Option<ErrorCode>,
}

impl fmt::Display for LogRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "connection={} kind={} received={} sent={} result=",
            self.connection, self.kind, self.received, self.sent
        )?;
        match self.error {
            None => f.write_str("ok"),
            Some(e) => write!(f, "{e:?}"),
        }
    }
}
