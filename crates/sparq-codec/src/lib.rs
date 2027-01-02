#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Chain, Cursor, Read, Write};
use std::path::Path;

/// A compression format this crate reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Codec {
    /// gzip, `.gz`
    Gzip,
    /// bzip2, `.bz2`
    Bzip2,
    /// Zstandard, `.zst` or `.zstd`
    Zstd,
}

/// Bytes read off the front of a stream to recognise its codec: the bzip2 signature is the
/// longest.
const HEAD_LEN: usize = 10;
const BZIP2_BLOCK: [u8; 6] = [0x31, 0x41, 0x59, 0x26, 0x53, 0x59];
const BZIP2_END: [u8; 6] = [0x17, 0x72, 0x45, 0x38, 0x50, 0x90];

impl Codec {
    /// The codec named by the path's extension, in any letter case.
    pub fn from_path(path: impl AsRef<Path>) -> Option<Codec> {
        let ext = path.as_ref().extension()?.to_str()?;
        [
            ("gz", Codec::Gzip),
            ("bz2", Codec::Bzip2),
            ("zst", Codec::Zstd),
            ("zstd", Codec::Zstd),
        ]
        .into_iter()
        .find_map(|(e, codec)| ext.eq_ignore_ascii_case(e).then_some(codec))
    }

    /// The codec that `head`, the first [`HEAD_LEN`] bytes of a stream, belongs to.
    fn sniff(head: &[u8]) -> Option<Codec> {
        // `BZh` alone could start a CSV header, so bzip2 also has to show the marker of its
        // first block, or of the end of an empty stream.
        match head {
            [0x1f, 0x8b, ..] => Some(Codec::Gzip),
            // A data frame, or a skippable frame, which pzstd writes first. The formats before
            // v0.8 start with 0x22 to 0x27 (v0.2 to v0.7), and v0.1 is in the other byte order:
            // the decoder reads v0.4 and later, and says that it does not support the ones before.
            [0x22..=0x28, 0xb5, 0x2f, 0xfd, ..]
            | [0xfd, 0x2f, 0xb5, 0x1e, ..]
            | [0x50..=0x5f, 0x2a, 0x4d, 0x18, ..] => Some(Codec::Zstd),
            [b'B', b'Z', b'h', b'1'..=b'9', marker @ ..]
                if *marker == BZIP2_BLOCK || *marker == BZIP2_END =>
            {
                Some(Codec::Bzip2)
            }
            _ => None,
        }
    }

    /// Whether a file named after this codec is a cut-off compressed file, given that `head` was
    /// not recognised: it is too short to hold a magic number, or stops inside the longer bzip2
    /// signature.
    fn is_cut_off(self, head: &[u8]) -> bool {
        match self {
            Codec::Gzip => head.len() < 2,
            Codec::Bzip2 => match head {
                b"BZh" => true,
                [b'B', b'Z', b'h', b'1'..=b'9', marker @ ..] => {
                    BZIP2_BLOCK.starts_with(marker) || BZIP2_END.starts_with(marker)
                }
                _ => head.len() < 3,
            },
            Codec::Zstd => head.len() < 4,
        }
    }
}

/// Splits a compression extension off `path`: `data.nt.gz` gives `data.nt` and gzip.
pub fn split_extension(path: &str) -> (&str, Option<Codec>) {
    match (Codec::from_path(path), path.rsplit_once('.')) {
        (Some(codec), Some((stem, _))) => (stem, Some(codec)),
        _ => (path, None),
    }
}

/// The input with the bytes read for detection put back in front.
type Source<R> = Chain<Cursor<Vec<u8>>, R>;

enum Decoder<R: Read> {
    Plain(Source<R>),
    Gzip(flate2::read::MultiGzDecoder<Source<R>>),
    Bzip2(bzip2::read::MultiBzDecoder<Source<R>>),
    Zstd(zstd::stream::read::Decoder<'static, BufReader<Source<R>>>),
}

/// A stream decoded on the fly when its prefix identifies gzip, bzip2 or zstd.
/// Unrecognised input passes through unless [`open`] selects a codec by name.
///
/// Concatenated gzip members, bzip2 streams and zstd frames read as one stream.
/// Use incremental reads to avoid collecting the whole output in memory.
pub struct Reader<R: Read> {
    decoder: Decoder<R>,
}

impl<R: Read> Reader<R> {
    /// Reads up to ten bytes from `inner` for detection, across short reads. An empty
    /// stream or incomplete signature passes through unchanged. The zstd window limit
    /// is 128 MiB.
    ///
    /// # Errors
    /// Returns an error if reading the prefix or setting up the decoder fails.
    /// Invalid compressed data can cause an error on a later read.
    pub fn new(inner: R) -> io::Result<Self> {
        Self::detect(inner, None)
    }

    /// `name` is the codec the file name promises. It decides only what the content leaves
    /// open: a file that is empty or too short for its magic number is then a truncated
    /// compressed file, not a plain one.
    fn detect(mut inner: R, name: Option<Codec>) -> io::Result<Self> {
        let mut head = Vec::with_capacity(HEAD_LEN);
        inner
            .by_ref()
            .take(HEAD_LEN as u64)
            .read_to_end(&mut head)?;
        let codec = Codec::sniff(&head).or(name.filter(|codec| codec.is_cut_off(&head)));
        let source = Cursor::new(head).chain(inner);
        let decoder = match codec {
            None => Decoder::Plain(source),
            Some(Codec::Gzip) => Decoder::Gzip(flate2::read::MultiGzDecoder::new(source)),
            Some(Codec::Bzip2) => Decoder::Bzip2(bzip2::read::MultiBzDecoder::new(source)),
            Some(Codec::Zstd) => Decoder::Zstd(zstd::stream::read::Decoder::new(source)?),
        };
        Ok(Reader { decoder })
    }

    /// The codec being decoded, or `None` when the content passes through unchanged.
    pub fn codec(&self) -> Option<Codec> {
        match self.decoder {
            Decoder::Plain(_) => None,
            Decoder::Gzip(_) => Some(Codec::Gzip),
            Decoder::Bzip2(_) => Some(Codec::Bzip2),
            Decoder::Zstd(_) => Some(Codec::Zstd),
        }
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.decoder {
            Decoder::Plain(r) => r.read(buf),
            Decoder::Gzip(r) => r.read(buf),
            Decoder::Bzip2(r) => r.read(buf),
            Decoder::Zstd(r) => r.read(buf),
        }
    }

    // Lets an uncompressed file size the buffer once from its length.
    fn read_to_end(&mut self, buf: &mut Vec<u8>) -> io::Result<usize> {
        match &mut self.decoder {
            Decoder::Plain(r) => r.read_to_end(buf),
            Decoder::Gzip(r) => r.read_to_end(buf),
            Decoder::Bzip2(r) => r.read_to_end(buf),
            Decoder::Zstd(r) => r.read_to_end(buf),
        }
    }
}

/// Opens a file as a [`Reader`].
///
/// A recognised signature takes precedence over the name. Otherwise the extension
/// selects gzip, bzip2 or zstd for inputs shorter than two, three or four bytes,
/// respectively. A `.bz2` file starting with `BZh` also selects bzip2.
///
/// # Errors
/// Opening the file, reading the prefix or configuring the decoder can fail.
/// The 2 GiB zstd window limit requires a 64-bit target. On 32-bit targets
/// setting this limit fails even for small zstd files. Truncation can surface
/// when reading from the returned reader.
pub fn open(path: impl AsRef<Path>) -> io::Result<Reader<File>> {
    let path = path.as_ref();
    read_file(File::open(path)?, Codec::from_path(path))
}

/// Like [`open`], for a file that is open already, such as standard input. It is read from
/// its current position.
pub fn from_open_file(file: File) -> io::Result<Reader<File>> {
    read_file(file, None)
}

fn read_file(file: File, name: Option<Codec>) -> io::Result<Reader<File>> {
    let mut reader = Reader::detect(file, name)?;
    if let Decoder::Zstd(decoder) = &mut reader.decoder {
        decoder.window_log_max(31)?;
    }
    Ok(reader)
}

enum Encoder<W: Write> {
    Plain(W),
    Gzip(flate2::write::GzEncoder<W>),
    Bzip2(bzip2::write::BzEncoder<W>),
    Zstd(zstd::stream::write::Encoder<'static, W>),
}

/// A stream compressed with the given [`Codec`] at its default level. Call
/// [`finish`](Self::finish) to write the trailer and see its errors.
pub struct Writer<W: Write> {
    encoder: Encoder<W>,
}

impl<W: Write> Writer<W> {
    /// Compresses into `inner`, or passes bytes through when `codec` is `None`.
    /// [`Codec::from_path`] picks the codec for an output file.
    pub fn new(inner: W, codec: Option<Codec>) -> io::Result<Self> {
        let encoder = match codec {
            None => Encoder::Plain(inner),
            Some(Codec::Gzip) => Encoder::Gzip(flate2::write::GzEncoder::new(
                inner,
                flate2::Compression::default(),
            )),
            Some(Codec::Bzip2) => Encoder::Bzip2(bzip2::write::BzEncoder::new(
                inner,
                bzip2::Compression::default(),
            )),
            Some(Codec::Zstd) => Encoder::Zstd(zstd::stream::write::Encoder::new(inner, 0)?),
        };
        Ok(Writer { encoder })
    }

    /// Finishes compressed output and returns the inner writer without flushing it.
    /// Plain output returns the writer directly. Trailer write errors are propagated.
    pub fn finish(self) -> io::Result<W> {
        match self.encoder {
            Encoder::Plain(w) => Ok(w),
            Encoder::Gzip(w) => w.finish(),
            Encoder::Bzip2(w) => w.finish(),
            Encoder::Zstd(w) => w.finish(),
        }
    }
}

impl<W: Write> Write for Writer<W> {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.encoder {
            Encoder::Plain(w) => w.write(buf),
            Encoder::Gzip(w) => w.write(buf),
            Encoder::Bzip2(w) => w.write(buf),
            Encoder::Zstd(w) => w.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.encoder {
            Encoder::Plain(w) => w.flush(),
            Encoder::Gzip(w) => w.flush(),
            Encoder::Bzip2(w) => w.flush(),
            Encoder::Zstd(w) => w.flush(),
        }
    }
}
