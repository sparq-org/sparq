//! Streaming map encoder and ordered map decoder shared by the protocol types.

use crate::cbor::{
    push_head, Key, Limits, Reader, MAJOR_ARRAY, MAJOR_BYTES, MAJOR_MAP, MAJOR_TEXT, MAJOR_UINT,
};
use crate::error::{Error, Result};

/// Appends canonical CBOR to one buffer, so that large blocks are copied once.
/// Callers write map keys in ascending order; the round-trip tests decode every
/// message with the canonical reader.
#[derive(Default)]
pub(super) struct Enc(pub(super) Vec<u8>);

impl Enc {
    pub(super) fn map(&mut self, entries: usize) -> &mut Self {
        push_head(&mut self.0, MAJOR_MAP, entries as u64);
        self
    }
    pub(super) fn array(&mut self, items: usize) -> &mut Self {
        push_head(&mut self.0, MAJOR_ARRAY, items as u64);
        self
    }
    /// Map key or plain unsigned integer.
    pub(super) fn uint(&mut self, v: u64) -> &mut Self {
        push_head(&mut self.0, MAJOR_UINT, v);
        self
    }
    pub(super) fn bytes(&mut self, b: &[u8]) -> &mut Self {
        push_head(&mut self.0, MAJOR_BYTES, b.len() as u64);
        self.0.extend_from_slice(b);
        self
    }
    pub(super) fn text(&mut self, s: &str) -> &mut Self {
        push_head(&mut self.0, MAJOR_TEXT, s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
        self
    }
    /// An array of 32-byte ids.
    pub(super) fn ids<'a>(
        &mut self,
        ids: impl ExactSizeIterator<Item = &'a [u8; 32]>,
    ) -> &mut Self {
        self.array(ids.len());
        for id in ids {
            self.bytes(id);
        }
        self
    }
}

/// Reads one map whose known keys come in ascending order. A missing, repeated,
/// misplaced or unknown positive key is an error; negative extension keys sort
/// after every one-byte positive key and are checked and skipped by [`Self::end`].
pub(super) struct Fields<'r, 'a> {
    r: &'r mut Reader<'a>,
    left: usize,
    next: Option<Key>,
}

impl<'r, 'a> Fields<'r, 'a> {
    pub(super) fn new(r: &'r mut Reader<'a>) -> Result<Self> {
        let left = r.map_header()?;
        Ok(Fields {
            r,
            left,
            next: None,
        })
    }

    fn peek(&mut self) -> Result<Option<Key>> {
        if self.next.is_none() && self.left > 0 {
            self.next = Some(self.r.map_key()?);
            self.left -= 1;
        }
        Ok(self.next)
    }

    pub(super) fn opt<T>(
        &mut self,
        key: u64,
        read: impl FnOnce(&mut Reader<'a>) -> Result<T>,
    ) -> Result<Option<T>> {
        if self.peek()? != Some(Key::Uint(key)) {
            return Ok(None);
        }
        self.next = None;
        read(self.r).map(Some)
    }

    pub(super) fn req<T>(
        &mut self,
        key: u64,
        read: impl FnOnce(&mut Reader<'a>) -> Result<T>,
    ) -> Result<T> {
        self.opt(key, read)?
            .ok_or(Error::Schema("missing or misplaced field"))
    }

    pub(super) fn end(mut self) -> Result<()> {
        let mut last = None;
        while let Some(key) = self.peek()? {
            let Key::Nint(k) = key else {
                return Err(Error::Schema("unknown or misplaced mandatory field"));
            };
            if last >= Some(k) {
                return Err(Error::NonCanonical("map keys not strictly ascending"));
            }
            last = Some(k);
            self.next = None;
            self.r.skip_value()?;
        }
        Ok(())
    }
}

/// Decode one top-level item with nothing after it.
pub(super) fn decode_all<'a, T>(
    bytes: &'a [u8],
    limits: Limits,
    read: impl FnOnce(&mut Reader<'a>) -> Result<T>,
) -> Result<T> {
    let mut r = Reader::new(bytes, limits);
    let v = read(&mut r)?;
    r.finish()?;
    Ok(v)
}

pub(super) fn array<'a, T>(
    r: &mut Reader<'a>,
    mut read: impl FnMut(&mut Reader<'a>) -> Result<T>,
) -> Result<Vec<T>> {
    // Grown while reading: a declared length alone reserves nothing.
    let mut out = Vec::new();
    for _ in 0..r.array_header()? {
        out.push(read(r)?);
    }
    Ok(out)
}

pub(super) fn boolean(r: &mut Reader<'_>) -> Result<bool> {
    match r.uint()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Error::Schema("boolean must be 0 or 1")),
    }
}

pub(super) fn version(r: &mut Reader<'_>) -> Result<()> {
    match r.uint()? {
        super::PROTOCOL_V0 => Ok(()),
        _ => Err(Error::Schema("unsupported version")),
    }
}
