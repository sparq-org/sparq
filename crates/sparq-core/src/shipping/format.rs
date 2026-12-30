//! SPQSHIP1 envelopes. The encapsulated bytes are one complete WTX2 frame.

use super::{invalid, position, Position};
use crate::{TxnJournal, TxnOp, Wal};
use std::io;
use std::path::Path;

pub(super) const HEADER: usize = 32;
pub(super) const PREFIX: usize = 12;
pub(super) const OVERHEAD: usize = PREFIX + 8;

/// `epoch` is zero in the local log of a writer.
pub(super) fn header(epoch: u64, first: u64) -> [u8; HEADER] {
    let mut bytes = [0; HEADER];
    bytes[..8].copy_from_slice(b"SPQSHIP1");
    bytes[8..16].copy_from_slice(&epoch.to_le_bytes());
    bytes[16..24].copy_from_slice(&first.to_le_bytes());
    let sum = Wal::checksum(&bytes[..24]);
    bytes[24..].copy_from_slice(&sum.to_le_bytes());
    bytes
}

pub(super) fn encode(seq: u64, frame: &[u8]) -> io::Result<Vec<u8>> {
    let len = u32::try_from(frame.len()).map_err(invalid)?;
    let mut bytes = Vec::with_capacity(frame.len() + OVERHEAD);
    bytes.extend_from_slice(&seq.to_le_bytes());
    bytes.extend_from_slice(&len.to_le_bytes());
    bytes.extend_from_slice(frame);
    bytes.extend_from_slice(&Wal::checksum(&bytes).to_le_bytes());
    Ok(bytes)
}

fn body_len(bytes: &[u8]) -> io::Result<usize> {
    let len = bytes
        .get(8..12)
        .ok_or_else(|| invalid("short frame header"))?;
    Ok(u32::from_le_bytes(len.try_into().unwrap()) as usize)
}

/// Split an already encoded journal group without decoding or re-encoding any terms.
pub(super) fn take_frame<'a>(bytes: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let len = body_len(bytes)?
        .checked_add(24)
        .ok_or_else(|| invalid("frame too large"))?;
    let (frame, rest) = bytes
        .split_at_checked(len)
        .ok_or_else(|| invalid("short journal frame"))?;
    *bytes = rest;
    Ok(frame)
}

pub(super) struct Frame {
    pub before: Position,
    pub after: Position,
    pub ops: Vec<TxnOp>,
}

impl Frame {
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        if !bytes.starts_with(b"WTX2") || body_len(bytes)?.checked_add(24) != Some(bytes.len()) {
            return Err(invalid("expected exactly one WTX2 frame"));
        }
        let (ops, good) = TxnJournal::scan(Path::new("ship frame"), bytes)?;
        if good != bytes.len() {
            return Err(invalid("uncommitted or damaged ship frame"));
        }
        let (before, after) = position::transition(&ops)?;
        Ok(Self { before, after, ops })
    }
}

pub(super) fn entry_len(prefix: &[u8]) -> io::Result<usize> {
    body_len(prefix)?
        .checked_add(OVERHEAD)
        .ok_or_else(|| invalid("entry too large"))
}

/// Check the outer envelope independently of the journal codec.
#[derive(Clone, Copy)]
pub(super) struct Entry<'a> {
    pub seq: u64,
    pub bytes: &'a [u8],
}

impl<'a> Entry<'a> {
    pub(super) fn parse(bytes: &'a [u8]) -> io::Result<Self> {
        let len = entry_len(bytes)?;
        let bytes = bytes
            .get(..len)
            .ok_or_else(|| invalid("short ship entry"))?;
        let (body, trailer) = bytes.split_at(len - 8);
        if Wal::checksum(body).to_le_bytes() != trailer {
            return Err(invalid("ship entry checksum mismatch"));
        }
        let seq = u64::from_le_bytes(body[..8].try_into().unwrap());
        Ok(Self { seq, bytes })
    }

    pub(super) fn decode(self) -> io::Result<Frame> {
        let frame = Frame::decode(&self.bytes[PREFIX..self.bytes.len() - 8])?;
        if frame.after.seq != self.seq {
            return Err(invalid("ship sequence differs from its frame"));
        }
        Ok(frame)
    }
}

/// Consume one complete entry, leaving the input unchanged on error.
pub(super) fn take_entry<'a>(bytes: &mut &'a [u8]) -> io::Result<(&'a [u8], Frame)> {
    let entry = Entry::parse(bytes)?;
    let frame = entry.decode()?;
    *bytes = &bytes[entry.bytes.len()..];
    Ok((entry.bytes, frame))
}
