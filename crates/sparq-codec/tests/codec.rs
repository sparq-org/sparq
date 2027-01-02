use sparq_codec::{from_open_file, open, split_extension, Codec, Reader, Writer};
use std::io::{Cursor, ErrorKind, Read, Seek, SeekFrom, Write};

const TEXT: &[u8] = b"<http://ex/s> <http://ex/p> <http://ex/o> .\n";
const CODECS: [Codec; 3] = [Codec::Gzip, Codec::Bzip2, Codec::Zstd];

fn compress(codec: Codec, data: &[u8]) -> Vec<u8> {
    let mut w = Writer::new(Vec::new(), Some(codec)).unwrap();
    let (head, tail) = data.split_at(data.len() / 2);
    w.write_all(head).unwrap();
    w.flush().unwrap();
    w.write_all(tail).unwrap();
    w.finish().unwrap()
}

/// Decodes `bytes` with [`Reader::new`], returning the detected codec and the content.
fn decode(bytes: &[u8]) -> (Option<Codec>, Vec<u8>) {
    decode_from(Cursor::new(bytes))
}

fn decode_from(source: impl Read) -> (Option<Codec>, Vec<u8>) {
    let mut r = Reader::new(source).unwrap();
    let codec = r.codec();
    let mut out = Vec::new();
    r.by_ref().take(3).read_to_end(&mut out).unwrap();
    let mut buf = [0; 100];
    while out.len() < 1000 {
        let n = r.read(&mut buf).unwrap();
        if n == 0 {
            return (codec, out);
        }
        out.extend(&buf[..n]);
    }
    r.read_to_end(&mut out).unwrap();
    (codec, out)
}

/// Writes `bytes` to a file called `name` and reads it back with [`open`].
fn via_file(name: &str, bytes: &[u8]) -> std::io::Result<(Option<Codec>, Vec<u8>)> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    let mut r = open(&path)?;
    let mut out = Vec::new();
    r.read_to_end(&mut out)?;
    Ok((r.codec(), out))
}

/// Hands back one byte per `read`, as a streaming source may.
struct OneByte<'a>(&'a [u8]);

impl Read for OneByte<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.0.len()).min(1);
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

#[test]
fn every_codec_round_trips_whatever_the_read_size() {
    for data in [&b""[..], b"x", TEXT, &TEXT.repeat(5000)] {
        for codec in CODECS {
            let packed = compress(codec, data);
            assert_eq!(decode(&packed), (Some(codec), data.to_vec()));
            assert_eq!(decode_from(OneByte(&packed)), (Some(codec), data.to_vec()));
        }
        assert_eq!(decode_from(OneByte(data)), (None, data.to_vec()));
    }
}

#[test]
fn the_writer_passes_plain_bytes_through() {
    let mut w = Writer::new(Vec::new(), None).unwrap();
    w.write_all(TEXT).unwrap();
    w.flush().unwrap();
    assert_eq!(w.finish().unwrap(), TEXT);
}

#[test]
fn concatenated_streams_read_as_one() {
    for codec in CODECS {
        let joined = [
            compress(codec, b"one\n"),
            compress(codec, b""),
            compress(codec, b"two\n"),
        ];
        assert_eq!(
            decode(&joined.concat()),
            (Some(codec), b"one\ntwo\n".to_vec())
        );
    }
}

/// pzstd starts its files with a skippable frame, whose magic number is a different one.
fn pzstd_file() -> Vec<u8> {
    let mut file = vec![0x50, 0x2a, 0x4d, 0x18, 4, 0, 0, 0, 1, 2, 3, 4];
    file.extend(compress(Codec::Zstd, TEXT));
    file
}

#[test]
fn zstd_may_start_with_a_skippable_frame() {
    assert_eq!(decode(&pzstd_file()), (Some(Codec::Zstd), TEXT.to_vec()));
}

/// A zstd v0.4 frame holding `TEXT` in one raw block.
fn zstd_v04_file() -> Vec<u8> {
    let mut file = vec![0x24, 0xb5, 0x2f, 0xfd, 0x04, 0x40, 0, TEXT.len() as u8];
    file.extend(TEXT);
    file.extend([0xc0, 0, 0]);
    file
}

#[test]
fn zstd_formats_from_before_v08_are_left_to_the_decoder() {
    assert_eq!(decode(&zstd_v04_file()), (Some(Codec::Zstd), TEXT.to_vec()));
    let v01 = [0xfd, 0x2f, 0xb5, 0x1e];
    let later = (0x22..=0x27).map(|version| [version, 0xb5, 0x2f, 0xfd]);
    for magic in later.chain([v01]) {
        let r = Reader::new(Cursor::new(magic));
        assert_eq!(r.unwrap().codec(), Some(Codec::Zstd), "{magic:x?}");
    }
}

#[test]
fn text_that_looks_like_a_magic_number_stays_plain() {
    for text in [
        "B",
        "BZ",
        "BZh",
        "BZh9",
        "BZhour,value\n1,2\n",
        "BZh91AY,b\n1,2\n",
        "P*M\n1\n",
        "(1",
    ] {
        assert_eq!(
            decode(text.as_bytes()),
            (None, text.as_bytes().to_vec()),
            "{text}"
        );
        assert_eq!(
            via_file("t.csv", text.as_bytes()).unwrap().0,
            None,
            "{text}"
        );
    }
}

#[test]
fn content_outranks_the_file_name() {
    for name in ["a.nt", "a.nt.gz", "a.nt.bz2", "a.nt.zst", "a"] {
        assert_eq!(
            via_file(name, TEXT).unwrap(),
            (None, TEXT.to_vec()),
            "{name}"
        );
        for codec in CODECS {
            let read = via_file(name, &compress(codec, TEXT)).unwrap();
            assert_eq!(read, (Some(codec), TEXT.to_vec()), "{name}");
        }
    }
}

/// A download that stopped early must not pass for an empty or tiny plain file.
#[test]
fn a_file_cut_off_at_any_point_is_an_error_when_its_name_says_compressed() {
    for (codec, name) in [
        (Codec::Gzip, "a.gz"),
        (Codec::Bzip2, "a.bz2"),
        (Codec::Zstd, "a.zst"),
    ] {
        let packed = compress(codec, TEXT);
        for len in 0..packed.len() {
            assert!(
                via_file(name, &packed[..len]).is_err(),
                "{name} cut to {len} bytes"
            );
        }
    }
    // Up to the end of the skippable frame, which on its own is a complete, empty file.
    for len in 0..12 {
        let cut = &pzstd_file()[..len];
        assert!(via_file("a.zst", cut).is_err(), "pzstd cut to {len} bytes");
    }
    assert_eq!(via_file("a.nt", b"").unwrap(), (None, Vec::new()));
}

#[test]
fn only_open_accepts_zstd_windows_above_the_default_limit() {
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
    encoder.window_log(28).unwrap();
    encoder.write_all(TEXT).unwrap();
    let packed = encoder.finish().unwrap();
    assert_eq!(
        via_file("a.zst", &packed).unwrap(),
        (Some(Codec::Zstd), TEXT.to_vec())
    );
    let mut out = Vec::new();
    assert!(Reader::new(&packed[..])
        .unwrap()
        .read_to_end(&mut out)
        .is_err());
}

#[test]
fn an_open_file_is_read_from_its_position() {
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
    encoder.window_log(28).unwrap();
    encoder.write_all(TEXT).unwrap();
    let packed = encoder.finish().unwrap();
    let path = std::env::temp_dir().join(format!("sparq-codec-open-{}", std::process::id()));
    for (content, codec) in [(TEXT, None), (&packed, Some(Codec::Zstd))] {
        std::fs::write(&path, [b"prefix", content].concat()).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        file.seek(SeekFrom::Start(6)).unwrap();
        let mut reader = from_open_file(file).unwrap();
        assert_eq!(reader.codec(), codec);
        let mut text = Vec::new();
        reader.read_to_end(&mut text).unwrap();
        assert_eq!(text, TEXT);
    }
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn a_missing_file_reports_not_found() {
    let e = open("/nonexistent/a.nt.gz").err().unwrap();
    assert_eq!(e.kind(), ErrorKind::NotFound);
}

#[test]
fn names_split_into_stem_and_codec() {
    for (path, stem, codec) in [
        ("d.v1/a.nt.gz", "d.v1/a.nt", Some(Codec::Gzip)),
        ("a.csv.BZ2", "a.csv", Some(Codec::Bzip2)),
        ("a.zst", "a", Some(Codec::Zstd)),
        ("a.hdt.Zstd", "a.hdt", Some(Codec::Zstd)),
        ("a.nt", "a.nt", None),
        ("d.gz/a", "d.gz/a", None),
        ("gz", "gz", None),
    ] {
        assert_eq!(split_extension(path), (stem, codec), "{path}");
        assert_eq!(Codec::from_path(path), codec, "{path}");
    }
}

#[test]
fn misnamed_text_can_start_like_bzip2() {
    for text in ["BZhour,value\n1,2\n", "BZh91AY,b", "BZh9abcdef"] {
        assert_eq!(
            via_file("t.csv.bz2", text.as_bytes()).unwrap(),
            (None, text.as_bytes().to_vec())
        );
    }
}

#[test]
fn plain_text_as_long_as_the_magic_number_overrides_the_name() {
    for (name, text) in [("a.gz", "hi"), ("a.bz2", "abc"), ("a.zst", "text")] {
        assert_eq!(
            via_file(name, text.as_bytes()).unwrap(),
            (None, text.as_bytes().to_vec()),
            "{name}"
        );
    }
}

#[test]
fn an_empty_bzip2_stream_still_needs_its_end_marker() {
    let packed = compress(Codec::Bzip2, b"");
    for len in 4..packed.len() {
        assert!(via_file("a.bz2", &packed[..len]).is_err(), "cut to {len}");
    }
}

#[test]
fn flush_reports_the_underlying_error() {
    struct Sink;

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(ErrorKind::BrokenPipe.into())
        }
    }

    for codec in CODECS.map(Some).into_iter().chain([None]) {
        let mut writer = Writer::new(Sink, codec).unwrap();
        writer.write_all(TEXT).unwrap();
        assert_eq!(writer.flush().unwrap_err().kind(), ErrorKind::BrokenPipe);
    }
}
