use super::{Dict, Graph, Id};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

impl Graph {
    /// Loads one UTF-8 file with the same format names and default-graph semantics as
    /// [`load_str`](Self::load_str). Requires the `mmap` feature. This may buffer the entire
    /// input in memory. For streaming input, see [`load_reader`](Self::load_reader).
    ///
    /// File errors propagate unchanged. Invalid UTF-8, unknown formats and RDF parse
    /// errors return [`io::ErrorKind::InvalidData`].
    pub fn load_file(path: impl AsRef<Path>, format: &str) -> io::Result<Self> {
        let (dict, triples) = parse_file(File::open(path)?, format)?;
        Ok(Self::from_parts(dict, triples))
    }
}

fn parse_file(mut file: File, format: &str) -> io::Result<(Dict, Vec<[Id; 3]>)> {
    #[cfg(all(unix, feature = "parallel", not(feature = "native-ttl")))]
    if super::is_turtle_format(format) {
        let parts = parallel_len(&file)
            .and_then(|len| turtle_cuts(&file, len))
            .and_then(|cuts| read_turtle_lines(&file, &cuts));
        if let Some(partials) = parts {
            return Ok(super::merge_partials(partials));
        }
    }
    let invalid = |e| io::Error::new(io::ErrorKind::InvalidData, e);
    #[cfg(all(unix, feature = "parallel"))]
    if let Some(bytes) = read_parallel(&file) {
        use rayon::prelude::*;
        // Only split at ASCII newlines. A positional read can split a UTF-8 code point.
        let bounds = super::newline_chunk_bounds(&bytes, rayon::current_num_threads());
        if !bounds
            .par_iter()
            .all(|&(start, end)| std::str::from_utf8(&bytes[start..end]).is_ok())
        {
            return Err(invalid("stream did not contain valid UTF-8".to_owned()));
        }
        return Graph::parse_utf8(bytes, format).map_err(invalid);
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Graph::parse_utf8(text, format).map_err(invalid)
}

#[cfg(all(unix, feature = "parallel"))]
const PARALLEL_MIN_BYTES: usize = 8 * 1024 * 1024;

#[cfg(all(unix, feature = "parallel"))]
fn parallel_len(file: &File) -> Option<usize> {
    let meta = file.metadata().ok()?;
    let len = usize::try_from(meta.len()).ok()?;
    if !meta.is_file() || len < PARALLEL_MIN_BYTES || rayon::current_num_threads() == 1 {
        return None;
    }
    Some(len)
}

#[cfg(all(unix, feature = "parallel"))]
fn input_buffer(len: usize) -> Option<memmap2::MmapMut> {
    // Anonymous memory lets us release the input before dictionary consolidation.
    // The source file is never mapped, so subsequent edits cannot change parsed bytes.
    let bytes = memmap2::MmapMut::map_anon(len).ok()?;
    // Large sequential writes benefit from larger pages where available.
    // The kernel may ignore or reject this hint.
    #[cfg(target_os = "linux")]
    let _ = bytes.advise(memmap2::Advice::HugePage);
    Some(bytes)
}

#[cfg(all(unix, feature = "parallel"))]
fn read_parallel(file: &File) -> Option<memmap2::MmapMut> {
    let len = parallel_len(file)?;
    let mut bytes = input_buffer(len)?;
    let chunk = len.div_ceil(rayon::current_num_threads());
    read_ranges(file, &mut bytes, chunk).then_some(bytes)
}

#[cfg(all(unix, feature = "parallel"))]
fn read_ranges(file: &File, bytes: &mut [u8], chunk: usize) -> bool {
    use rayon::prelude::*;
    use std::os::unix::fs::FileExt;

    // A short read, unsupported offset or extra tail invalidates the size hint.
    // Positional reads leave the cursor at the beginning for the ordinary reader.
    bytes
        .par_chunks_mut(chunk)
        .enumerate()
        .all(|(i, dst)| file.read_exact_at(dst, (i * chunk) as u64).is_ok())
        && at_eof(file, bytes.len())
}

#[cfg(all(unix, feature = "parallel"))]
fn at_eof(file: &File, len: usize) -> bool {
    use std::os::unix::fs::FileExt;
    matches!(file.read_at(&mut [0], len as u64), Ok(0))
}

// Only speculate on neighboring runs that can share IDs. Check complete lines
// at each probe and at EOF before any worker builds a range dictionary.
#[cfg(all(unix, feature = "parallel", not(feature = "native-ttl")))]
fn turtle_cuts(file: &File, len: usize) -> Option<Vec<usize>> {
    use super::turtle_lines;
    use std::os::unix::fs::FileExt;

    let stride = len.div_ceil(4 * rayon::current_num_threads());
    if stride < 1024 * 1024 {
        return None;
    }
    let mut cuts = Vec::new();
    let mut previous = None;
    let mut probe = [0; 8192];
    for start in (0..len).step_by(stride) {
        file.read_exact_at(&mut probe, start as u64).ok()?;
        // Sample after the first LF, but validate the first line at offset zero too.
        let first = memchr::memchr(b'\n', &probe)? + 1;
        let end = memchr::memrchr(b'\n', &probe)? + 1;
        let stem = turtle_lines::run_stem(&probe[first..end])?;
        let skip = if start == 0 { 0 } else { first };
        turtle_lines::parse(b"", &probe[skip..end], None)?;
        if let Some(prev) = previous.take() {
            if prev != stem {
                return None;
            }
        } else {
            cuts.push(start + skip);
            previous = Some(stem.to_owned());
        }
    }
    let offset = len.checked_sub(probe.len())?;
    file.read_exact_at(&mut probe, offset as u64).ok()?;
    let tail = &probe[memchr::memchr(b'\n', &probe)? + 1..];
    if tail.is_empty() {
        return None;
    }
    turtle_lines::parse(b"", tail, None)?;
    cuts.push(len);
    Some(cuts)
}

// A successful simple parse validates every line, including UTF-8, without
// a directive snapshot. Any decline discards all partials and leaves the file
// cursor untouched for the whole-document loader.
#[cfg(all(unix, feature = "parallel", not(feature = "native-ttl")))]
fn read_turtle_lines(file: &File, cuts: &[usize]) -> Option<super::ChunkPartials> {
    use rayon::prelude::*;
    use std::os::unix::fs::FileExt;

    let len = *cuts.last()?;
    let width = cuts.windows(2).map(|w| w[1] - w[0]).max()?;
    // Hold the lock only to take or return a buffer. Each worker reads
    // directly into private memory and releases it before dictionary merge.
    let buffers = std::sync::Mutex::new(Vec::new());
    let parts = cuts
        .par_windows(2)
        .with_max_len(1)
        .map(|w| {
            let spare = buffers.lock().unwrap().pop();
            let mut buffer = spare.or_else(|| input_buffer(width))?;
            let bytes = &mut buffer[..w[1] - w[0]];
            file.read_exact_at(bytes, w[0] as u64).ok()?;
            if w[1] != len && !bytes.ends_with(b"\n") {
                return None;
            }
            let hint = super::estimate_turtle_triples(bytes.len()) / 2;
            let part = super::turtle_lines::parse(b"", bytes, Some(hint))?;
            buffers.lock().unwrap().push(buffer);
            Some(part)
        })
        .collect::<Option<Vec<_>>>()?;
    if !at_eof(file, len) {
        return None;
    }
    #[cfg(test)]
    TURTLE_BUFFERS.set(buffers.into_inner().unwrap().len());
    Some(parts)
}

#[cfg(all(test, unix, feature = "parallel", not(feature = "native-ttl")))]
thread_local! {
    static TURTLE_BUFFERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ScratchDir;

    fn check_file(path: &Path, text: &str, format: &str) {
        std::fs::write(path, text).unwrap();
        let actual = Graph::load_file(path, format).unwrap();
        let expected = Graph::load_str(text, format).unwrap();
        assert!(actual.iter_ids().eq(expected.iter_ids()));
        assert_eq!(actual.dict().len(), expected.dict().len());
        for id in 1..=expected.dict().len() as Id {
            assert_eq!(actual.dict().term(id), expected.dict().term(id));
        }
    }

    #[cfg(all(unix, feature = "parallel", not(feature = "native-ttl")))]
    #[test]
    fn turtle_file_reuses_buffers_and_retries_with_document_scope() {
        use std::fmt::Write;
        let dir = ScratchDir::create(&std::env::temp_dir(), "turtle-ranges").unwrap();
        let path = dir.path().join("data");
        let mut text = String::new();
        let subject = "s".repeat(240);
        for i in 0..32_000 {
            let ending = if i % 2 == 0 { "\r\n" } else { "\n" };
            write!(text, "<urn:{subject}> a <urn:x#item{}> .{ending}", i % 257).unwrap();
        }
        let prefix = text.len();
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        pool.install(|| {
            // An unsupported line outside the probes must still trigger a retry.
            let interior = "<urn:t> a \"hello\"@en .\n".to_owned()
                + &"<urn:t> a <urn:x#item1> .\n".repeat(512);
            for (tail, planned, fast) in [
                ("_:b <urn:p> \"λ\" .\n<urn:s> a _:b .", true, true),
                ("<urn:t> a <urn:x#item001> .\n", true, true),
                ("<urn:t> a \"hello\"@en .", false, false),
                (
                    "<urn:t> a \"hello\"@en .\r\n<urn:t> a <urn:o> .\n",
                    false,
                    false,
                ),
                ("@prefix x: <urn:new:> .\nx:t a x:o .", false, false),
                ("<urn:t> a \"\"\"first .\nsecond\"\"\" .", false, false),
                (interior.as_str(), true, false),
            ] {
                text.truncate(prefix);
                text.push_str(tail);
                std::fs::write(&path, &text).unwrap();
                // Detect a late decline even when the document retry would succeed.
                let file = File::open(&path).unwrap();
                assert_eq!(turtle_cuts(&file, text.len()).is_some(), planned, "{tail}");
                TURTLE_BUFFERS.set(0);
                let (dict, rows) = parse_file(file, "text/turtle").unwrap();
                let buffers = TURTLE_BUFFERS.get();
                assert_eq!(buffers != 0, fast, "{tail}");
                assert!(buffers <= 2);
                let (reference, expected) = Graph::parse_to_triples(&text, "ttl").unwrap();
                assert_eq!(rows, expected);
                assert_eq!(dict.len(), reference.len());
                for id in 1..=dict.len() as Id {
                    assert_eq!(dict.term(id), reference.term(id));
                }
                // Independent serial oracle, including labeled blank nodes and duplicates.
                let mut serial = Dict::new();
                let expected = crate::parse_turtle_chunk(text.as_bytes(), &mut serial).unwrap();
                let mut actual = Vec::new();
                crate::remap_extend(&mut actual, rows, &serial.merge_remap(&dict));
                assert_eq!(actual, expected);
            }
            text.truncate(prefix);
            text.push_str("<urn:t> a <bad%> .");
            std::fs::write(&path, &text).unwrap();
            let error = || {
                parse_file(File::open(&path).unwrap(), "turtle")
                    .err()
                    .unwrap()
            };
            assert_eq!(
                error().to_string(),
                Graph::parse_to_triples(&text, "ttl").err().unwrap()
            );
            std::fs::write(&path, [text.as_bytes(), b"\n#\xff"].concat()).unwrap();
            assert_eq!(error().to_string(), "stream did not contain valid UTF-8");
        });
    }

    #[cfg(all(unix, feature = "parallel", not(feature = "native-ttl")))]
    #[test]
    fn turtle_ranges_require_reusable_runs_at_every_probe() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "turtle-probes").unwrap();
        let path = dir.path().join("data");
        let stem = "x".repeat(256);
        let run = format!("<urn:a> a <urn:{stem}1> .\n").repeat(4_000);
        let different = run.replace("x1>", "y1>");
        let mixed = format!("<urn:a> a <urn:{stem}1> .\n<urn:b> a <urn:{stem}2> .\n").repeat(8_000);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        pool.install(|| {
            for text in [
                mixed.repeat(2),
                run.repeat(4) + &mixed,
                (run + &different).repeat(4),
            ] {
                check_file(&path, &text, "ttl");
                let file = File::open(&path).unwrap();
                let len = parallel_len(&file).unwrap();
                assert!(turtle_cuts(&file, len).is_none());
            }
        });
    }

    #[cfg(all(unix, feature = "parallel", not(feature = "native-ttl")))]
    #[test]
    fn turtle_file_rechecks_the_actual_ranges_and_eof() {
        use std::io::Seek;
        let dir = ScratchDir::create(&std::env::temp_dir(), "stale-cuts").unwrap();
        let path = dir.path().join("data");
        let row = "<urn:a> a <urn:x> .\n";
        let n = row.len();
        let cuts = [0, n, 2 * n];
        for (text, ok) in [
            (row.repeat(2), true),
            (row.repeat(2).replacen('\n', " ", 1), false),
            (row.to_owned(), false),
            (row.repeat(3), false),
        ] {
            std::fs::write(&path, &text).unwrap();
            let mut file = File::open(&path).unwrap();
            assert_eq!(read_turtle_lines(&file, &cuts).is_some(), ok);
            assert_eq!(file.stream_position().unwrap(), 0);
        }
    }

    #[test]
    fn small_files_follow_string_loader_and_preserve_errors() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "small").unwrap();
        let path = dir.path().join("data");
        let error = |fmt| Graph::load_file(&path, fmt).err().unwrap();
        assert_eq!(error("nt").kind(), io::ErrorKind::NotFound);
        check_file(&path, "", "nt");
        check_file(&path, r#"<urn:s> <urn:p> "日本" <urn:g> ."#, "nq");
        #[cfg(all(unix, feature = "parallel"))]
        assert!(read_parallel(&File::open(&path).unwrap()).is_none());
        for fmt in ["nt", "unsupported"] {
            std::fs::write(&path, "bad").unwrap();
            let e = error(fmt);
            assert_eq!(e.kind(), io::ErrorKind::InvalidData);
            assert_eq!(e.to_string(), Graph::load_str("bad", fmt).err().unwrap());
        }
    }

    #[cfg(all(unix, feature = "parallel"))]
    #[test]
    fn ranges_preserve_bytes_and_decline_stale_sizes_without_advancing() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "ranges").unwrap();
        let path = dir.path().join("data");
        let input = "a\n🍐bλ\r\nend";
        std::fs::write(&path, input).unwrap();
        let mut file = File::open(path).unwrap();
        for chunk in 1..=input.len() + 1 {
            let mut bytes = vec![0; input.len()];
            assert!(read_ranges(&file, &mut bytes, chunk));
            assert_eq!(bytes, input.as_bytes());
            assert!(!read_ranges(&file, &mut bytes[1..], chunk));
            bytes.push(0);
            assert!(!read_ranges(&file, &mut bytes, chunk));
        }
        assert_eq!(std::io::read_to_string(&mut file).unwrap(), input);
    }

    #[cfg(all(unix, feature = "parallel"))]
    #[test]
    fn large_file_matches_string_across_read_boundaries_and_rejects_invalid_comments() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "large").unwrap();
        let path = dir.path().join("data");
        let mut text = String::from("#");
        let first = "\n<urn:a> <urn:p> \"";
        text.push_str(&"x".repeat(PARALLEL_MIN_BYTES / 2 - first.len() - 2));
        text.push_str(first);
        text.push_str("🍐\" .\n<urn:b> <urn:q> <urn:c> .\n#");
        text.push_str(&"y".repeat(PARALLEL_MIN_BYTES - text.len()));
        for threads in [1, 2, 3] {
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap()
                .install(|| {
                    for fmt in ["application/n-triples", "ttl"] {
                        check_file(&path, &text, fmt);
                    }
                    let file = File::open(&path).unwrap();
                    assert_eq!(read_parallel(&file).is_some(), threads > 1);
                    // UTF-8 errors must take precedence over parsing and format dispatch.
                    let mut invalid = text.as_bytes().to_vec();
                    *invalid.last_mut().unwrap() = 0xff;
                    std::fs::write(&path, invalid).unwrap();
                    let expected = std::fs::read_to_string(&path).unwrap_err();
                    for fmt in ["nt", "ttl", "unsupported"] {
                        let error = Graph::load_file(&path, fmt).err().unwrap();
                        assert_eq!(error.kind(), expected.kind());
                        assert_eq!(error.to_string(), expected.to_string());
                    }
                });
        }
    }
}
