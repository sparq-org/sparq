use std::fmt;

use aws_lc_rs::{
    aead::{Aad, LessSafeKey, Nonce},
    digest,
};
use zeroize::Zeroizing;

use crate::{envelope::aes_key, wire, Error, KeyContext, KeyProvider, Result, WrappedKey};

const MAGIC: &[u8; 4] = b"SQLS";
const TAG_LEN: usize = 16;
/// Plain bytes in every chunk but the last.
const CHUNK: usize = 1 << 16;
const SEALED_CHUNK: usize = CHUNK + TAG_LEN;
/// Longest wrapped key that a header may announce. Known providers need far less.
const MAX_WRAPPED_KEY: u32 = 1 << 16;
/// Magic, version, and the length of the wrapped key.
const PREFIX_LEN: usize = 4 + 1 + 4;

/// What sealing and opening have in common: which chunk is next, and under which key.
struct Chunks {
    key: LessSafeKey,
    /// Begins the authenticated data of every chunk.
    aad: Vec<u8>,
    position: u64,
    /// Over all sealed bytes, the header included.
    digest: digest::Context,
    /// After an error there is no next chunk.
    failed: bool,
}

impl Chunks {
    fn new(key: LessSafeKey, context: &KeyContext, header: &[u8]) -> Result<Self> {
        let mut aad = b"s1".to_vec();
        aad.extend_from_slice(&context.to_bytes()?);
        let mut digest = digest::Context::new(&digest::SHA256);
        digest.update(header);
        Ok(Self {
            key,
            aad,
            position: 0,
            digest,
            failed: false,
        })
    }

    /// The nonce and the authenticated data of the next chunk. The key is new for each stream,
    /// so the position makes the nonce unique.
    fn next(&mut self, last: bool) -> Result<(Nonce, Vec<u8>)> {
        let mut nonce = [0; 12];
        nonce[3] = u8::from(last);
        nonce[4..].copy_from_slice(&self.position.to_be_bytes());
        self.position = self.position.checked_add(1).ok_or(Error::InputTooLong)?;
        let mut aad = self.aad.clone();
        aad.extend_from_slice(&nonce);
        Ok((Nonce::assume_unique_for_key(nonce), aad))
    }

    /// Run one step, and none after one that failed: going on would leave a chunk out.
    fn step(&mut self, step: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        if self.failed {
            return Err(Error::AuthenticationFailed);
        }
        let done = step(self);
        self.failed = done.is_err();
        done
    }

    fn seal(&mut self, plain: &mut Vec<u8>, last: bool, sealed: &mut Vec<u8>) -> Result<()> {
        self.step(|this| {
            let (nonce, aad) = this.next(last)?;
            let tag = this
                .key
                .seal_in_place_separate_tag(nonce, Aad::from(aad), plain)
                .map_err(|_| Error::InputTooLong)?;
            for part in [plain.as_slice(), tag.as_ref()] {
                this.digest.update(part);
                sealed.extend_from_slice(part);
            }
            plain.clear();
            Ok(())
        })
    }

    fn open(&mut self, sealed: &mut Vec<u8>, last: bool, plain: &mut Vec<u8>) -> Result<()> {
        self.step(|this| {
            this.digest.update(sealed);
            let (nonce, aad) = this.next(last)?;
            let opened = this
                .key
                .open_in_place(nonce, Aad::from(aad), sealed)
                .map_err(|_| Error::AuthenticationFailed)?;
            plain.extend_from_slice(opened);
            zeroize::Zeroize::zeroize(opened);
            sealed.clear();
            Ok(())
        })
    }

    fn digest(self) -> [u8; 32] {
        let digest = self.digest.finish();
        digest.as_ref().try_into().expect("SHA-256 has 32 bytes")
    }
}

/// Move bytes into `buffer`, up to `limit`. The buffer never grows beyond its first
/// allocation, so no copy of its content stays behind.
fn fill(buffer: &mut Vec<u8>, limit: usize, bytes: &mut &[u8]) {
    let (now, later) = bytes.split_at(bytes.len().min(limit - buffer.len()));
    buffer.extend_from_slice(now);
    *bytes = later;
}

/// Seals bytes of any length, piece by piece, as one `s1` stream under a data key of its own.
///
/// The context names what the stream is, for example one snapshot of one server. It must be
/// unique, or a reader cannot tell two streams apart. The format is in the crate README.
pub struct StreamSealer {
    chunks: Chunks,
    waiting: Zeroizing<Vec<u8>>,
}

impl StreamSealer {
    /// Get a new data key, and add the header of the stream to `sealed`.
    pub async fn new(
        provider: &(impl KeyProvider + ?Sized),
        context: &KeyContext,
        sealed: &mut Vec<u8>,
    ) -> Result<Self> {
        let (key, wrapped) = provider.generate_data_key(context).await?;
        let wrapped = wrapped.to_bytes()?;
        if wrapped.len() > MAX_WRAPPED_KEY as usize {
            return Err(Error::InputTooLong);
        }
        let mut header = MAGIC.to_vec();
        header.push(1);
        wire::push_field(&mut header, &wrapped)?;
        sealed.extend_from_slice(&header);
        Ok(Self {
            chunks: Chunks::new(aes_key(&key)?, context, &header)?,
            waiting: Zeroizing::new(Vec::with_capacity(CHUNK)),
        })
    }

    /// Seal more bytes. What is complete is added to `sealed`. After an error the stream
    /// cannot be continued.
    pub fn push(&mut self, mut bytes: &[u8], sealed: &mut Vec<u8>) -> Result<()> {
        while !bytes.is_empty() {
            // A full chunk waits until it is known not to be the last one.
            if self.waiting.len() == CHUNK {
                self.chunks.seal(&mut self.waiting, false, sealed)?;
            }
            fill(&mut self.waiting, CHUNK, &mut bytes);
        }
        Ok(())
    }

    /// Add the last chunk, which ends the stream, to `sealed`. Returns the SHA-256 digest of
    /// the whole sealed stream.
    pub fn finish(mut self, sealed: &mut Vec<u8>) -> Result<[u8; 32]> {
        self.chunks.seal(&mut self.waiting, true, sealed)?;
        Ok(self.chunks.digest())
    }
}

impl fmt::Debug for StreamSealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StreamSealer([REDACTED])")
    }
}

/// The beginning of an `s1` stream. Nothing in it is authenticated before a chunk is opened.
#[derive(Debug)]
pub struct StreamHeader {
    wrapped: WrappedKey,
    bytes: Vec<u8>,
}

impl StreamHeader {
    /// Read the header from the first bytes of a stream. `None` means that more are needed.
    pub fn read(stream: &[u8]) -> Result<Option<Self>> {
        if stream.len() < PREFIX_LEN {
            return Ok(None);
        }
        let mut rest = stream;
        wire::prefix(&mut rest, MAGIC)?;
        let length = wire::take(&mut rest, 4)?;
        let length = u32::from_be_bytes(length.try_into().map_err(|_| Error::MalformedInput)?);
        if length > MAX_WRAPPED_KEY {
            return Err(Error::MalformedInput);
        }
        let Some(bytes) = stream.get(..PREFIX_LEN + length as usize) else {
            return Ok(None);
        };
        Ok(Some(Self {
            wrapped: WrappedKey::from_bytes(&bytes[PREFIX_LEN..])?,
            bytes: bytes.to_vec(),
        }))
    }

    /// How many bytes of the stream the header takes. The first chunk follows.
    pub fn length(&self) -> usize {
        self.bytes.len()
    }

    /// The wrapped data key, for [`KeyProvider::check_kek`].
    pub fn wrapped_key(&self) -> &WrappedKey {
        &self.wrapped
    }
}

/// Opens an `s1` stream piece by piece.
///
/// Each piece that it returns is genuine and in its place. Whether the stream is complete is
/// only known after [`Self::finish`], so use nothing before that.
pub struct StreamOpener {
    chunks: Chunks,
    waiting: Zeroizing<Vec<u8>>,
}

impl StreamOpener {
    /// Unwrap the data key of the stream that `context` names.
    pub async fn new(
        provider: &(impl KeyProvider + ?Sized),
        context: &KeyContext,
        header: &StreamHeader,
    ) -> Result<Self> {
        let key = provider.unwrap(&header.wrapped, context).await?;
        Ok(Self {
            chunks: Chunks::new(aes_key(&key)?, context, &header.bytes)?,
            waiting: Zeroizing::new(Vec::with_capacity(SEALED_CHUNK)),
        })
    }

    /// Take the bytes of the stream that follow the header, or the piece before. What can be
    /// opened is added to `plain`. After an error the stream cannot be continued.
    pub fn push(&mut self, mut sealed: &[u8], plain: &mut Vec<u8>) -> Result<()> {
        while !sealed.is_empty() {
            if self.waiting.len() == SEALED_CHUNK {
                self.chunks.open(&mut self.waiting, false, plain)?;
            }
            fill(&mut self.waiting, SEALED_CHUNK, &mut sealed);
        }
        Ok(())
    }

    /// The stream has ended: open its last chunk into `plain`. Fails if anything is missing.
    /// Returns the SHA-256 digest of the whole sealed stream.
    pub fn finish(mut self, plain: &mut Vec<u8>) -> Result<[u8; 32]> {
        self.chunks.open(&mut self.waiting, true, plain)?;
        Ok(self.chunks.digest())
    }
}

impl fmt::Debug for StreamOpener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StreamOpener([REDACTED])")
    }
}

#[cfg(test)]
mod tests;
