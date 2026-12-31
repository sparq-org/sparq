use super::{Dict, Graph, Id};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

#[cfg(all(unix, feature = "parallel"))]
mod chunks;

impl Graph {
    /// Loads one UTF-8 file with the same format names and default-graph semantics as
    /// [`load_str`](Self::load_str). Requires `mmap`. With `parallel` on Unix, regular files of
    /// at least 8 MiB can load in chunks. N-Triples works on any number of threads. Turtle
    /// needs one thread, `native-ttl` off and one statement per line after any directives.
    /// The first Turtle statement must end within the first 2 MiB.
    ///
    /// Each line stays in memory in full. Two batches of partial dictionaries and rows can
    /// coexist. If chunks do not work, including on invalid input, this buffers the entire
    /// file. For a streaming fallback, try [`Self::load_file_in_chunks`] first.
    ///
    /// File errors propagate unchanged. Invalid UTF-8, unknown formats and RDF parse
    /// errors return [`io::ErrorKind::InvalidData`].
    pub fn load_file(path: impl AsRef<Path>, format: &str) -> io::Result<Self> {
        let (dict, triples) = parse_file(File::open(path)?, format)?;
        Ok(Self::from_parts(dict, triples))
    }

    /// Loads `file` in chunks as [`load_file`](Self::load_file) does, but returns `None` where
    /// that would go on to buffer the whole text. Requires the `mmap` feature.
    ///
    /// `None` also means invalid input, a failed read, a file that changed meanwhile and a
    /// cursor that is not at the start. It does not say which, so load the file in another way
    /// then. The cursor stays where it was.
    #[must_use]
    pub fn load_file_in_chunks(file: &File, format: &str) -> Option<Self> {
        #[cfg(all(unix, feature = "parallel"))]
        return chunks::parse(file, format).map(|(dict, rows)| Self::from_parts(dict, rows));
        #[cfg(not(all(unix, feature = "parallel")))]
        {
            let _ = (file, format);
            None
        }
    }
}

fn parse_file(mut file: File, format: &str) -> io::Result<(Dict, Vec<[Id; 3]>)> {
    let invalid = |e| io::Error::new(io::ErrorKind::InvalidData, e);
    #[cfg(all(unix, feature = "parallel"))]
    if let Some(parsed) = chunks::parse(&file, format) {
        return Ok(parsed);
    }
    #[cfg(test)]
    tests::WHOLE_READS.set(tests::WHOLE_READS.get() + 1);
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
fn read_parallel(file: &File) -> Option<memmap2::MmapMut> {
    let meta = file.metadata().ok()?;
    let len = usize::try_from(meta.len()).ok()?;
    if !meta.is_file() || len < PARALLEL_MIN_BYTES || rayon::current_num_threads() == 1 {
        return None;
    }
    // Anonymous memory lets us release the input before dictionary consolidation.
    // The source file is never mapped, so subsequent edits cannot change parsed bytes.
    let mut bytes = memmap2::MmapMut::map_anon(len).ok()?;
    // Every page is written. Larger pages reduce both first-touch and unmap work
    // where available. The kernel may ignore or reject this hint.
    #[cfg(target_os = "linux")]
    let _ = bytes.advise(memmap2::Advice::HugePage);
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
        && matches!(file.read_at(&mut [0], bytes.len() as u64), Ok(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ScratchDir;

    thread_local! {
        /// Loads on this thread that buffered the whole text.
        pub(super) static WHOLE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn check_file(path: &Path, text: &str, format: &str) {
        std::fs::write(path, text).unwrap();
        let actual = Graph::load_file(path, format).unwrap();
        assert_same(&actual, &Graph::load_str(text, format).unwrap());
    }

    fn assert_same(actual: &Graph, expected: &Graph) {
        assert!(actual.iter_ids().eq(expected.iter_ids()));
        assert_eq!(actual.dict().len(), expected.dict().len());
        for id in 1..=expected.dict().len() as Id {
            assert_eq!(actual.dict().term(id), expected.dict().term(id));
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

    /// The caller reads the file in another way after `None`, so the cursor and the errors
    /// are left to it, and nothing is read as a whole.
    #[cfg(all(unix, feature = "parallel"))]
    #[test]
    fn chunks_leave_the_cursor_and_decline_what_they_cannot_load() {
        use std::io::Seek;
        let dir = ScratchDir::create(&std::env::temp_dir(), "cursor").unwrap();
        let path = dir.path().join("data");
        let long = "x".repeat(PARALLEL_MIN_BYTES / 8);
        let rows = (0..9).map(|i| format!("<urn:s> <urn:p{i}> \"{long}\" .\n"));
        let text: String = rows.collect();
        std::fs::write(&path, &text).unwrap();
        WHOLE_READS.set(0);
        let load = |file: &File, format| Graph::load_file_in_chunks(file, format);
        let mut file = File::open(&path).unwrap();
        for format in ["nt", "ntriples"] {
            let graph = load(&file, format).unwrap();
            assert_same(&graph, &Graph::load_str(&text, "nt").unwrap());
            assert_eq!(file.stream_position().unwrap(), 0);
        }
        for offset in [1, text.find('\n').unwrap() as u64 + 1, text.len() as u64] {
            file.seek(io::SeekFrom::Start(offset)).unwrap();
            assert!(load(&file, "nt").is_none());
            assert_eq!(file.stream_position().unwrap(), offset);
        }
        for (text, format) in [
            (format!("{text}invalid"), "nt"),
            (format!("invalid\n{text}"), "nt"),
            (text.clone(), "nquads"),
            ("<urn:s> <urn:p> <urn:o> .".to_owned(), "nt"),
        ] {
            std::fs::write(&path, text).unwrap();
            let mut file = File::open(&path).unwrap();
            assert!(load(&file, format).is_none());
            assert_eq!(file.stream_position().unwrap(), 0);
        }
        assert!(load(&File::open(dir.path()).unwrap(), "nt").is_none());
        assert_eq!(WHOLE_READS.get(), 0);
    }

    /// What long names expand to is limited, also when no part of the file is read as a whole.
    #[cfg(all(unix, feature = "parallel", not(feature = "native-ttl")))]
    #[test]
    fn long_names_used_many_times_leave_the_chunks() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "names").unwrap();
        let path = dir.path().join("data");
        let long = "x".repeat(40_000);
        let header = "@prefix q: <http://q/> .\n";
        let rows = format!("q:s q:p \"{}\" .\n", "some text ".repeat(5)).repeat(PARALLEL_MIN_BYTES / 60);
        let list = "q:s,".repeat(20_000);
        // Few bytes for each use of a name or a literal, or a name that is written out each time.
        for (header, line, chunked, refused) in [
            (header, format!("q:s <http://q/{long}> {list} q:s .\n"), false, true),
            // A part is counted as if each of its names were as long as the longest one.
            (header, format!("q:s <http://q/{}> q:s .\n", &long[..400]), true, false),
            (header, format!("q:s <http://q/{long}> q:s .\n"), false, false),
            (header, format!("q:s q:p \"{long}\"@en-abc .\n"), true, false),
            (header, format!("q:s q:p \"{long}\" {} .\n", "~ _:r ".repeat(20_000)), false, true),
            (header, "q:s q:p q:o ~ _:r .\n".to_owned(), true, false),
            (&format!("@prefix q: <http://q/{long}> .\n"), String::new(), false, true),
            (&format!("@prefix q: <http://q/{}> .\n", &long[..300]), String::new(), false, false),
            (&format!("@prefix q: <http://q/{}> .\n", &long[..200]), String::new(), true, false),
        ] {
            let text = format!("{header}{rows}{line}q:s q:p q:o .\n");
            std::fs::write(&path, &text).unwrap();
            let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build();
            pool.unwrap().install(|| {
                WHOLE_READS.set(0);
                let actual = Graph::load_file(&path, "ttl").map(|g| g.len());
                let line = &line[..line.len().min(20)];
                assert_eq!(WHOLE_READS.get() == 0, chunked, "{line}");
                let expected = Graph::load_str(&text, "ttl").map(|g| g.len());
                assert_eq!(actual.map_err(|e| e.to_string()), expected, "{line}");
                assert_eq!(expected.is_err(), refused, "{line}");
            });
        }
    }

    #[cfg(all(unix, feature = "parallel"))]
    #[test]
    fn large_files_of_lines_load_in_chunks_with_the_same_graph_and_errors() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "chunks").unwrap();
        let path = dir.path().join("data");
        // A few long literals make the file large.
        let long = "é".repeat(PARALLEL_MIN_BYTES / 8);
        let mut rows = String::new();
        for i in 0..300 {
            let value = if i % 60 == 7 { &long } else { "value" };
            rows += &format!("<urn:s{}> <urn:p> \"{value}{i}\" .\n", i / 3);
            rows += &format!("_:b{} <urn:q> <urn:o{}> .\n", i % 7, i % 11);
        }
        let header = "# note\n@prefix : <http://a/> .\nPREFIX x: <http://x/>\n";
        let chunked = cfg!(not(feature = "native-ttl"));
        // (format, header, tail, whether the file is parsed in chunks)
        let cases = [
            ("nt", "# note\n\n", "", true),
            ("ntriples", "", "<urn:end> <urn:p> _:b3 .", true),
            ("n-triples", "", "\r\n# note", true),
            (
                "application/n-triples",
                "",
                "<urn:s> <urn:p>\n<urn:o> .\n",
                false,
            ),
            ("nt", "", "<urn:s> <urn:p> \"unfinished", false),
            ("ttl", header, "", chunked),
            ("turtle", header, ":s x:p _:b3 .", chunked),
            ("text/turtle", header, "_:b3 x:p \"a\"@en .\r\n", chunked),
            ("ttl", header, ":s x:p\n _:b3 .\n", false),
            (
                "ttl",
                header,
                "@prefix : <http://b/> .\n:s x:p _:b3 .\n",
                false,
            ),
            ("ttl", header, "PREFIX : <http://b/>\n:s x:p _:b3 .", false),
            (
                "ttl",
                header,
                ":s x:p _:b3 .@prefix : <http://b/> .\n:s x:p :o .",
                false,
            ),
            (
                "ttl",
                header,
                "@base <http://b/> .\n<s> x:p _:b3 .\n",
                false,
            ),
            ("ttl", header, ":s x:p <relative> .\n", false),
            ("ttl", header, ":s x:p :o", false),
        ];
        let pools = [1, 3].map(|threads| {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
            pool.build().unwrap()
        });
        for (i, (format, header, tail, chunked)) in cases.into_iter().enumerate() {
            let row = match header.contains('@') {
                true => ":s x:p :o .\n",
                false => "<urn:s> <urn:p> <urn:o> .\n",
            };
            // The tail is in the last chunk or between others.
            let texts = [
                format!("{header}{rows}{tail}"),
                format!("{header}{rows}{}\n{}", tail.trim_end(), row.repeat(20)),
            ];
            let runs = texts.iter().enumerate().flat_map(|(j, text)| {
                // Turtle always needs one thread for chunks.
                let threads = if format.starts_with('t') {
                    0..2
                } else {
                    (i + j) % 2..(i + j) % 2 + 1
                };
                threads.map(move |pool| (pool, text))
            });
            for (pool, text) in runs {
                let chunked = chunked && !(pool == 1 && format.starts_with('t'));
                pools[pool].install(|| {
                    std::fs::write(&path, text).unwrap();
                    WHOLE_READS.set(0);
                    let actual = Graph::load_file(&path, format);
                    // An empty line in the middle is no Turtle statement.
                    if !(tail.is_empty() && format == "ttl") {
                        assert_eq!(WHOLE_READS.get() == 0, chunked, "{format} {tail:?}");
                    }
                    match (actual, Graph::load_str(text, format)) {
                        (Ok(actual), Ok(expected)) => assert_same(&actual, &expected),
                        (Err(actual), Err(expected)) => {
                            assert_eq!(actual.kind(), io::ErrorKind::InvalidData);
                            assert_eq!(actual.to_string(), expected);
                        }
                        _ => panic!("changed acceptance of {tail:?}"),
                    }
                });
            }
        }
        // Invalid UTF-8 in a comment, a literal and beside a language tag.
        let text = format!("{header}{rows}:s x:p \"a\"@en . # note");
        for at in [3, text.find("value").unwrap(), text.len() - 1] {
            let mut invalid = text.clone().into_bytes();
            invalid[at] = 0xff;
            std::fs::write(&path, invalid).unwrap();
            let expected = std::fs::read_to_string(&path).unwrap_err();
            for pool in &pools {
                pool.install(|| {
                    let file = File::open(&path).unwrap();
                    assert!(Graph::load_file_in_chunks(&file, "ttl").is_none());
                    let error = Graph::load_file(&path, "ttl").err().unwrap();
                    assert_eq!(error.kind(), expected.kind());
                    assert_eq!(error.to_string(), expected.to_string());
                });
            }
        }
    }
}
