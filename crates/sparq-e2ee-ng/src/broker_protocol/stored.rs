//! What a relay stores on a server that keeps files and lists them, such as a Solid
//! pod, and does not know this protocol.

use super::auth::PublishEvent;
use super::message::{OpaqueBlock, WireLimits};
use super::wire::{array, decode_all, version, Enc, Fields};
use super::PROTOCOL_V0;
use crate::cbor::{Limits, Reader};
use crate::error::{Error, Result};
use crate::ids::{CommitId, TopicId};

/// One upload: blocks, an announcement, or both. A topic is a set of these files, whose
/// names mean nothing. An announcement may come with the blocks of its commit or without.
///
/// Whoever may add a file can add any, so a reader takes nothing from them on trust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    /// Blocks.
    pub blocks: Vec<OpaqueBlock>,
    /// The announcement of a commit.
    pub announcement: Option<PublishEvent>,
}

impl Bundle {
    /// Most octets of an encoded bundle. The largest block fits.
    pub const MAX_BYTES: usize = (4 << 20) + 4096;
    /// Most blocks in a bundle.
    pub const MAX_BLOCKS: usize = 1024;

    /// Encode an upload.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut e = Enc::default();
        e.map(2 + usize::from(self.announcement.is_some()));
        e.uint(1).uint(PROTOCOL_V0);
        e.uint(2).array(self.blocks.len());
        for block in &self.blocks {
            e.bytes(block.bytes());
        }
        if let Some(event) = &self.announcement {
            e.uint(3);
            event.write(&mut e);
        }
        if self.blocks.len() > Self::MAX_BLOCKS || e.0.len() > Self::MAX_BYTES {
            return Err(Error::LimitExceeded("bundle too large"));
        }
        Ok(e.0)
    }

    /// Decode an upload and check the signature of its announcement.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > Self::MAX_BYTES {
            return Err(Error::LimitExceeded("bundle too large"));
        }
        let limits = Limits {
            max_array_len: Self::MAX_BLOCKS,
            ..WireLimits::default().parser_limits()
        };
        let bundle = decode_all(bytes, limits, |r| {
            let mut f = Fields::new(r)?;
            f.req(1, version)?;
            let bundle = Bundle {
                blocks: f.req(2, |r| {
                    array(r, |r| OpaqueBlock::from_bytes(r.bytes()?, limits))
                })?,
                announcement: f.opt(3, PublishEvent::read)?,
            };
            f.end()?;
            Ok(bundle)
        })?;
        if let Some(event) = &bundle.announcement {
            event.verify()?;
        }
        Ok(bundle)
    }
}

/// The administrator's word that a topic is retired, for its members. It does not name the
/// new topic, since members who were removed can read it. Nothing signs it, so only the
/// administrator may be able to write it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retirement {
    /// The retired topic.
    pub topic: TopicId,
    /// The commit with the transition, in the new topic.
    pub transition_commit: CommitId,
}

impl Retirement {
    /// Canonical bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::default();
        e.map(3).uint(1).uint(PROTOCOL_V0);
        e.uint(2).bytes(self.topic.as_bytes());
        e.uint(3).bytes(self.transition_commit.as_bytes());
        e.0
    }

    /// Decode [`Self::encode`] output.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        decode_all(bytes, WireLimits::handshake_parser_limits(), |r| {
            let mut f = Fields::new(r)?;
            f.req(1, version)?;
            let retirement = Retirement {
                topic: TopicId(f.req(2, Reader::bytes_fixed)?),
                transition_commit: CommitId(f.req(3, Reader::bytes_fixed)?),
            };
            f.end()?;
            Ok(retirement)
        })
    }
}
