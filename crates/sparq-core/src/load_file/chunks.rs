//! With `mmap` and `parallel` on Unix, try regular files of at least 8 MiB
//! at offset zero. N-Triples can use any number of workers. Turtle needs
//! one worker, the default parser (`native-ttl` off) and one statement
//! per line after any leading directives. The first statement must end
//! within the first 2 MiB. Uncertain cuts or scope force a full parse, and
//! so do long names that may expand to more text than a document may.
//!
//! Each worker reads its own chunk. Chunks end at a newline or EOF, so
//! even a line as long as the file stays in memory in full. While one
//! batch merges, the next can parse. The dictionaries and rows of both
//! batches can be live alongside the accumulated graph. If reserving
//! space for the estimated row count fails, the vector grows as needed.
//!
//! Positional reads preserve the cursor. Reject a changed length, mtime
//! or ctime and recheck each cut at a newline. On failure,
//! [`Graph::load_file`](crate::Graph::load_file) buffers the whole file.
//! Callers with a streaming reader can use
//! [`Graph::load_file_in_chunks`](crate::Graph::load_file_in_chunks) instead.

use super::PARALLEL_MIN_BYTES;
use crate::{
    default_shards, dict::ShardedDict, finish_sharded, nt, nt_partial_capacity, remap_extend,
    sharded_extend, ChunkPartials, Dict, Id,
};
use rayon::prelude::*;
use std::fs::File;
use std::io::{self, Seek};
use std::os::unix::fs::{FileExt, MetadataExt};

type Parsed = (Dict, Vec<[Id; 3]>);
type Range = std::ops::Range<usize>;

/// Each chunk interns all of its terms, so larger chunks repeat fewer of them. Smaller
/// ones keep less of the text in memory.
const CHUNK_BYTES: usize = 2 * 1024 * 1024;

/// `None` when chunks do not suit the file, when a read fails, when the file changes
/// meanwhile and when anything in it is invalid. The caller then reads the text in
/// another way and reports its error. Only reads at an offset, so the cursor stays.
pub(super) fn parse(file: &File, format: &str) -> Option<Parsed> {
    let regular = file.metadata().ok()?.is_file();
    // Another reader of the file would start at the cursor.
    if !regular || (&mut &*file).stream_position().ok()? != 0 {
        return None;
    }
    let text = FileText::new(file)?;
    if text.len < PARALLEL_MIN_BYTES {
        return None;
    }
    text.parse(format)
}

/// The times of the last change of a file, of its data and of its metadata. They tell a rewrite
/// that keeps the length.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Times {
    modified: (i64, i64),
    changed: (i64, i64),
}

#[derive(Clone, Copy)]
struct FileText<'a> {
    file: &'a File,
    len: usize,
    times: Times,
}

impl<'a> FileText<'a> {
    /// Notes the length and the times before anything is read.
    fn new(file: &'a File) -> Option<Self> {
        let meta = file.metadata().ok()?;
        let times = Times {
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        };
        let len = usize::try_from(meta.len()).ok()?;
        Some(FileText { file, len, times })
    }

    fn parse(&self, format: &str) -> Option<Parsed> {
        let merge = match format {
            "ntriples" | "n-triples" | "nt" | "application/n-triples" => self.ntriples()?,
            _ if crate::is_turtle_format(format) => self.turtle()?,
            _ => return None,
        };
        // The chunks may be of different versions of the file.
        let now = Self::new(self.file)?;
        ((now.len, now.times) == (self.len, self.times)).then(|| merge.finish())
    }

    /// Reads into `buffer`, which a worker keeps for its next chunk.
    fn read<'b>(&self, range: &Range, buffer: &'b mut Vec<u8>) -> Option<&'b [u8]> {
        buffer.resize(range.len(), 0);
        let start = range.start as u64;
        self.file.read_exact_at(buffer, start).ok()?;
        Some(buffer)
    }

    /// Read the preceding byte along with the chunk so a changed
    /// boundary cannot turn a line suffix into a new statement.
    fn chunk<'b>(&self, separator: u8, range: &Range, buffer: &'b mut Vec<u8>) -> Option<&'b [u8]> {
        if range.start == 0 {
            return self.read(range, buffer);
        }
        let bytes = self.read(&(range.start - 1..range.end), buffer)?;
        bytes.strip_prefix(&[separator])
    }

    /// The offset after the first newline at or after `from`, or the length. A
    /// failed read only makes the chunk longer.
    fn line_end(&self, mut from: usize) -> usize {
        let mut bytes = [0; 4096];
        while from < self.len {
            match self.file.read_at(&mut bytes, from as u64) {
                Ok(n) if n > 0 => {
                    if let Some(at) = memchr::memchr(b'\n', &bytes[..n]) {
                        return (from + at + 1).min(self.len);
                    }
                    from += n;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                _ => break,
            }
        }
        self.len
    }

    /// The number of chunks after `start`.
    fn count(&self, start: usize) -> usize {
        let len = self.len - start;
        (rayon::current_num_threads() * 4).max(len.div_ceil(CHUNK_BYTES))
    }

    /// Cuts the file from `start` on into chunks of whole lines.
    fn chunks(&self, mut start: usize) -> Vec<Range> {
        let count = self.count(start);
        let size = (self.len - start).div_ceil(count);
        let mut chunks = Vec::with_capacity(count);
        while start < self.len {
            let end = self.line_end(start + size - 1);
            chunks.push(start..end);
            start = end;
        }
        chunks
    }

    fn ntriples(&self) -> Option<Merge> {
        merge_chunks(&self.chunks(0), |chunk, buffer| {
            let bytes = self.chunk(b'\n', chunk, buffer)?;
            let mut dict = Dict::with_capacity(nt_partial_capacity(bytes.len()));
            let rows = nt::parse_chunk(bytes, &mut dict).ok()?;
            Some((dict, rows))
        })
    }

    #[cfg(feature = "native-ttl")]
    fn turtle(&self) -> Option<Merge> {
        None
    }

    /// Takes leading directives and then one statement per line. The first pass
    /// declines most other documents before any dictionary is built. The second
    /// one checks that each chunk ends at a statement boundary with unchanged
    /// scope. The caller scans every declined document as a whole.
    #[cfg(not(feature = "native-ttl"))]
    fn turtle(&self) -> Option<Merge> {
        use crate::turtle_lines::{count_chunk, leading_directives, parse_group};

        // The first pass reads the file once more. With several threads the caller has the
        // same line parser and needs one read.
        if rayon::current_num_threads() > 1 {
            return None;
        }

        // The first statement must end within these bytes. Without one, the last
        // of them may be inside a comment.
        let mut buffer = Vec::new();
        let head = self.read(&(0..self.len.min(CHUNK_BYTES)), &mut buffer)?;
        let (directives, start) = leading_directives(head)?;
        if start == head.len() || std::str::from_utf8(&head[..start]).is_err() {
            return None;
        }
        // A long name can stand for much more text than the file has.
        let namespace = crate::expansion::short_namespaces(&directives)?;
        // A directive can share a line with the first statement. Recheck
        // that boundary against the header, including when it was a newline.
        let first = head[..start].last().copied().unwrap_or(b'\n');
        let separator = |offset| if offset == start { first } else { b'\n' };
        let chunks = self.chunks(start).into_iter().map(|chunk| {
            let bytes = self.chunk(separator(chunk.start), &chunk, &mut buffer)?;
            let newlines = count_chunk(bytes)?;
            if !crate::expansion::part_fits(bytes, namespace) {
                return None;
            }
            Some((chunk, newlines + usize::from(!bytes.ends_with(b"\n"))))
        });
        let chunks = chunks.collect::<Option<Vec<_>>>()?;
        merge_chunks(&chunks, |(chunk, lines), buffer| {
            let bytes = self.chunk(separator(chunk.start), chunk, buffer)?;
            std::str::from_utf8(bytes).ok()?;
            parse_group(&directives, bytes, *lines)
        })
    }
}

/// Parses chunks of about the same size and merges them in document order. The next
/// batch is parsed while one is merged, so that no worker waits for either. A batch has
/// one chunk per thread, as all of its dictionaries and rows are in memory at once.
fn merge_chunks<C: Sync>(
    chunks: &[C],
    parse: impl Fn(&C, &mut Vec<u8>) -> Option<Parsed> + Sync,
) -> Option<Merge> {
    let parse_batch = |batch: &[C]| -> Option<ChunkPartials> {
        let chunks = batch.par_iter();
        let partials = chunks.map_init(Vec::new, |buffer, chunk| parse(chunk, buffer));
        partials.collect()
    };
    let mut merge = Merge::new();
    let mut batches = chunks.chunks(rayon::current_num_threads());
    let Some(first) = batches.next() else {
        return Some(merge);
    };
    let mut partials = parse_batch(first)?;
    let rows: usize = partials.iter().map(|(_, rows)| rows.len()).sum();
    let expected = rows as f64 * chunks.len() as f64 / first.len() as f64;
    // Only an estimate, so a failure says nothing about the rows.
    let _ = merge.rows.try_reserve(expected as usize);
    loop {
        let next = batches.next();
        let merged = || merge.add(partials);
        let (merged, parsed) = rayon::join(merged, || next.map(parse_batch));
        merged?;
        match parsed {
            Some(next) => partials = next?,
            None => return Some(merge),
        }
    }
}

/// The document so far. With several threads the dictionary is sharded, and rows
/// hold temporary ids until [`finish`](Self::finish). On one thread sharding would
/// only add work.
struct Merge {
    shards: Option<ShardedDict>,
    dict: Dict,
    rows: Vec<[Id; 3]>,
}

impl Merge {
    fn new() -> Self {
        let sharded = rayon::current_num_threads() > 1;
        Merge {
            shards: sharded.then(|| ShardedDict::new(default_shards())),
            dict: Dict::new(),
            rows: Vec::new(),
        }
    }

    fn add(&mut self, partials: ChunkPartials) -> Option<()> {
        if let Some(shards) = &mut self.shards {
            return sharded_extend(shards, partials, &mut self.rows).ok();
        }
        for (dict, rows) in partials {
            let remap = self.dict.merge_remap(&dict);
            remap_extend(&mut self.rows, rows, &remap);
        }
        Some(())
    }

    fn finish(self) -> Parsed {
        match self.shards {
            Some(shards) => finish_sharded(shards, self.rows),
            None => (self.dict, self.rows),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{merge_partials, parse_turtle_chunk, ScratchDir};

    fn in_pool(threads: usize, test: impl FnOnce() + Send) {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
        pool.build().unwrap().install(test);
    }

    fn assert_same(actual: &Parsed, expected: &Parsed) {
        assert_eq!(actual.1, expected.1);
        assert_eq!(actual.0.len(), expected.0.len());
        for id in 1..=expected.0.len() as Id {
            assert_eq!(actual.0.term(id), expected.0.term(id));
        }
    }

    #[test]
    fn chunks_end_after_the_next_newline() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "line-end").unwrap();
        let path = dir.path().join("data");
        // Long lines need several reads. The last one has no newline.
        let text = format!("\na\n\n{}\n{}", "b".repeat(9000), "c".repeat(5000));
        std::fs::write(&path, &text).unwrap();
        let (file, len) = (File::open(&path).unwrap(), text.len());
        let text_file = FileText::new(&file).unwrap();
        for from in 0..len {
            let next = text[from..].find('\n').map(|at| from + at + 1);
            assert_eq!(text_file.line_end(from), next.unwrap_or(len));
        }
        in_pool(3, || {
            for start in [0, 1, 3, 5000] {
                let chunks = text_file.chunks(start);
                assert_eq!(chunks[0].start, start);
                assert_eq!(chunks[chunks.len() - 1].end, len);
                assert!(chunks.windows(2).all(|pair| pair[0].end == pair[1].start));
            }
            // The size of a chunk of a long file does not depend on the file.
            let len = 5000 * CHUNK_BYTES;
            let long = FileText { len, ..text_file };
            assert_eq!(long.chunks(len - 7).len(), 1);
            assert_eq!(long.count(0), 5000);
        });
    }

    #[test]
    fn batches_give_the_ids_of_one_chunk() {
        let mut lines = Vec::new();
        for i in 0..400 {
            let (s, node, n) = (i / 3, i % 11, i % 101);
            lines.push(format!("<urn:s{s}> <urn:p{}> \"v{i}\"@en .\n", i % 5));
            lines.push(format!(
                "_:b{node} <urn:q> <<( <urn:s{n}> <urn:p> <urn:{i}> )>> .\n"
            ));
        }
        let parse = |text: &String, _: &mut Vec<u8>| {
            let mut dict = Dict::new();
            let rows = nt::parse_chunk(text.as_bytes(), &mut dict).ok()?;
            Some((dict, rows))
        };
        for threads in [1, 2, 3] {
            in_pool(threads, || {
                let whole = merge_chunks(&[lines.concat()], parse).unwrap().finish();
                assert_same(&merge_chunks(&lines, parse).unwrap().finish(), &whole);
                let mut invalid = lines.clone();
                invalid.push("<urn:s> .".to_owned());
                assert!(merge_chunks(&invalid, parse).is_none());
            });
        }
        assert!(merge_chunks(&[], parse).unwrap().finish().1.is_empty());
    }

    #[test]
    fn small_files_and_other_formats_are_not_chunked() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "formats").unwrap();
        let path = dir.path().join("data");
        // Even a line that spans the whole file is one chunk at the threshold.
        let comment = "#".repeat(PARALLEL_MIN_BYTES);
        for len in [PARALLEL_MIN_BYTES - 1, PARALLEL_MIN_BYTES] {
            std::fs::write(&path, &comment[..len]).unwrap();
            let file = File::open(&path).unwrap();
            let ranges = FileText::new(&file).unwrap().chunks(0);
            assert_eq!(ranges.len(), 1);
            assert_eq!(ranges[0], 0..len);
            assert_eq!(parse(&file, "nt").is_some(), len == PARALLEL_MIN_BYTES);
        }
        // Valid in each of the formats.
        let row = "<urn:s> <urn:p> <urn:o> .\n";
        let text = row.repeat(PARALLEL_MIN_BYTES.div_ceil(row.len()));
        for (len, chunked) in [(text.len(), true), (row.len() * 3, false)] {
            std::fs::write(&path, &text[..len]).unwrap();
            let file = File::open(&path).unwrap();
            assert_eq!(parse(&file, "nt").is_some(), chunked);
            for format in ["nq", "nquads", "trig", "n3", "unsupported"] {
                assert!(parse(&file, format).is_none(), "{format}");
            }
        }
    }

    #[test]
    fn files_that_change_are_not_chunked() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "change").unwrap();
        let path = dir.path().join("data");
        let text = "<urn:s> <urn:p> <urn:o> .\n".repeat(100);
        std::fs::write(&path, &text).unwrap();
        let file = File::open(&path).unwrap();
        let old = FileText::new(&file).unwrap();
        assert_eq!(old.parse("nt").unwrap().1.len(), 100);
        // The old prefix is valid on its own. Only the length differs.
        let prefix = FileText {
            len: text.len() / 2,
            ..old
        };
        assert_eq!(prefix.ntriples().unwrap().finish().1.len(), 50);
        assert!(prefix.parse("nt").is_none());
        // Each time decides alone.
        for i in 0..4 {
            let mut other = old;
            let Times { modified, changed } = &mut other.times;
            *[
                &mut modified.0,
                &mut modified.1,
                &mut changed.0,
                &mut changed.1,
            ][i] += 1;
            assert!(other.parse("nt").is_none(), "{i}");
        }
        // Another text of the same length, also when its writer sets the old time.
        let meta = file.metadata().unwrap();
        assert_eq!(old.times.changed, (meta.ctime(), meta.ctime_nsec()));
        assert_eq!(old.times.modified, (meta.mtime(), meta.mtime_nsec()));
        let mut now = old.times;
        for _ in 0..500 {
            std::thread::sleep(std::time::Duration::from_millis(2));
            std::fs::write(&path, text.replace(":o", ":x")).unwrap();
            let writer = File::options().write(true).open(&path).unwrap();
            writer.set_modified(meta.modified().unwrap()).unwrap();
            now = FileText::new(&file).unwrap().times;
            if now != old.times {
                break;
            }
        }
        assert_eq!(now.modified, old.times.modified);
        assert_ne!(now.changed, old.times.changed);
        assert!(old.parse("nt").is_none());
        assert!(FileText::new(&file).unwrap().parse("nt").is_some());
    }

    #[test]
    fn a_short_read_discards_the_batches_already_parsed() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "short-read").unwrap();
        let path = dir.path().join("data");
        let line = b"<urn:s> <urn:p> <urn:o> .\n";
        std::fs::write(&path, line.repeat(4)).unwrap();
        let file = File::options().read(true).write(true).open(&path).unwrap();
        let old = FileText::new(&file).unwrap();
        in_pool(1, || {
            let ranges = old.chunks(0);
            let parsed = std::sync::atomic::AtomicUsize::new(0);
            let result = merge_chunks(&ranges, |range, buffer| {
                if range.start == ranges[1].start {
                    file.set_len((range.end - 1) as u64).unwrap();
                }
                let chunk = old.chunk(b'\n', range, buffer)?;
                let mut dict = Dict::new();
                let rows = nt::parse_chunk(chunk, &mut dict).ok()?;
                parsed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Some((dict, rows))
            });
            assert!(result.is_none());
            assert_eq!(parsed.into_inner(), 1);
            assert!(old.ntriples().is_none());
        });
    }

    #[test]
    fn chunks_follow_a_newline() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "newline").unwrap();
        let path = dir.path().join("data");
        let text = b"head\nchunk\n";
        std::fs::write(&path, text).unwrap();
        let file = File::open(&path).unwrap();
        let file = FileText::new(&file).unwrap();
        let mut buffer = Vec::new();
        for start in 0..file.len {
            let range = start..file.len;
            let suffix = &text[start..];
            let next = file.chunk(b'\n', &range, &mut buffer);
            assert_eq!(next, (start == 0 || start == 5).then_some(suffix));
            if start > 0 {
                // The first statement may follow an inline directive.
                assert_eq!(
                    file.chunk(text[start - 1], &range, &mut buffer),
                    Some(suffix)
                );
            }
        }
        std::fs::write(&path, "head chunk\n").unwrap();
        assert!(file.chunk(b'\n', &(5..file.len), &mut buffer).is_none());
    }

    #[test]
    fn a_reservation_that_does_not_fit_is_left_out() {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        // As many chunks as a slice can have. The first one has a row, the second is invalid.
        let chunks = vec![(); usize::MAX];
        in_pool(1, || {
            let merge = merge_chunks(&chunks, |(), _| {
                let call = calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let text = ["<urn:s> <urn:p> <urn:o> .", "invalid"][call];
                let mut dict = Dict::new();
                let rows = nt::parse_chunk(text.as_bytes(), &mut dict).ok()?;
                Some((dict, rows))
            });
            assert!(merge.is_none());
        });
        assert_eq!(calls.into_inner(), 2);
    }

    #[test]
    fn a_long_leading_comment_is_not_cut() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "comment").unwrap();
        let path = dir.path().join("data");
        let mut text = String::from("@prefix : <http://a/> .\n#");
        text += &"x".repeat(CHUNK_BYTES - text.len());
        text += ":s :p :hidden .\n:s :p :o .\n";
        for text in [&text[..], "@prefix : <http://a/> .\n# note\n"] {
            std::fs::write(&path, text).unwrap();
            let file = File::open(&path).unwrap();
            let file = FileText::new(&file).unwrap();
            in_pool(1, || assert!(file.parse("ttl").is_none()));
        }
    }

    #[cfg(not(feature = "native-ttl"))]
    #[test]
    fn a_line_at_the_start_of_a_chunk_can_decline_the_file() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "scope").unwrap();
        let path = dir.path().join("data");
        in_pool(1, || {
            // A header may end at the start of a line or beside its first statement.
            for separator in ["", " ", "\n"] {
                let text = format!("@prefix : <http://a/> .{separator}:s :p :o .\n:s :p :o2 .");
                std::fs::write(&path, text).unwrap();
                let file = File::open(&path).unwrap();
                let parsed = FileText::new(&file).unwrap().parse("ttl").unwrap();
                assert_eq!(parsed.1.len(), 2);
            }
            for line in [
                "@prefix : <http://b/> .",
                "PREFIX : <http://b/>",
                "VeRsIoN\"1.2\"PREFIX : <http://b/> :s :p :o .",
                ":s :p :o .VERSION'1.2'PREFIX : <http://b/> :s :p :o .",
                "# note",
                "",
            ] {
                let mut starts = 0;
                for at in 1..39 {
                    let mut lines = vec![":s :p :o ."; 40];
                    lines[0] = "@prefix : <http://a/> .";
                    lines[at] = line;
                    let text = lines.join("\n");
                    std::fs::write(&path, &text).unwrap();
                    let file = File::open(&path).unwrap();
                    let file = FileText::new(&file).unwrap();
                    // A line before the first statement belongs to the header.
                    let header = at == 1 && !line.to_ascii_lowercase().contains("version");
                    assert_eq!(file.parse("ttl").is_some(), header, "{line} {at}");
                    let offset = lines[..at].iter().map(|line| line.len() + 1).sum();
                    let chunks = file.chunks(lines[0].len() + 1);
                    starts += usize::from(chunks.iter().any(|chunk| chunk.start == offset));
                }
                assert!(starts > 1);
            }
        });
    }

    #[test]
    fn random_documents_match_the_whole_text() {
        let dir = ScratchDir::create(&std::env::temp_dir(), "random").unwrap();
        let path = dir.path().join("data");
        // Rows that may be lines of a chunk, then rows that may change its scope.
        let rows = [
            ":s :p :o .",
            "_:a x:p _:b .",
            "\t_:b\ta  \"é . #\" . ",
            ":s x:p \"1\"^^x:int.",
            "_:a :p \"text\"@en-GB .",
            "_:b :p \"escaped \\n\\\"\" .",
            ":s :p :a\\~b .",
            "<http://a/s> :p x:dotted.name .",
            ":s :p :o, 1 ; x:p true .",
            "[] :p [ :p _:a ] .",
            ":s :p :a\\.b.",
            ":s :p :VERSION . # VERSION \"1.2\"",
            ":s :p\n _:a .",
            "@prefix : <http://b/> .",
            "PREFIX x: <http://y/>",
            "@base <http://base/> .",
            "BASE<http://base/>",
            ":s :p _:a .@prefix : <http://b/> .",
            ":s :p <o>.PREFIX x: <http://y/>",
            "<relative> :p _:a .",
            ":s :p \"\"\"long .\n:s :p :hidden .\n\"\"\" .",
            ":s :p <<( :a :b _:a )>> .",
            ":s :p :o . :t :p :o .",
            "# note",
            "VERSION \"1.2\"",
            "version '1.2' PREFIX : <http://b/> :s :p :o .",
            ":s :p :o .Version\"1.2\" PREFIX x: <http://y/>",
            "# note\r:s :p :o .",
            ":s :p :o . # note\r@prefix : <http://b/> .",
            "",
            ":s :p .",
        ];
        let mut state = 0x5eed_u32;
        let mut random = |below: usize| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as usize % below
        };
        let mut chunked = 0;
        for round in 0..400 {
            let kinds = [9, 13, rows.len()][round % 3];
            let mut text = String::from("@prefix : <http://a/> .\nPREFIX x: <http://x/>\n");
            // More of the header, some of it on the line of the first statement.
            text += match random(8) {
                0 => "@prefix y: <http://y/> .[] :p 1 .\n",
                1 => "@base <http://base/> . ",
                2 => "# note\r@prefix : <http://c/> .\n",
                _ => "",
            };
            for i in 0..1 + random(40) {
                // Mostly plain rows, so that a change is far from the start.
                let row = rows[if random(8) == 0 {
                    random(kinds)
                } else {
                    random(4)
                }];
                text += &row.replace(":s ", &format!(":s{} ", i / 4));
                text += if random(9) == 0 { "\r\n" } else { "\n" };
            }
            if random(3) == 0 {
                text.truncate(text.trim_end().len());
            }
            std::fs::write(&path, &text).unwrap();
            let file = File::open(&path).unwrap();
            let file = FileText::new(&file).unwrap();
            in_pool(2, || assert!(file.parse("ttl").is_none()));
            in_pool(1, || {
                let actual = file.parse("ttl");
                // The file has grown or shrunk.
                for len in [file.len - 1, file.len + 1] {
                    assert!(FileText { len, ..file }.parse("ttl").is_none());
                }
                if let Some(actual) = &actual {
                    chunked += 1;
                    let mut dict = Dict::new();
                    let rows = parse_turtle_chunk(text.as_bytes(), &mut dict).unwrap();
                    let expected = merge_partials(vec![(dict, rows)]);
                    if text.contains('[') {
                        assert_eq!(actual.1.len(), expected.1.len(), "{text}");
                    } else {
                        assert_same(actual, &expected);
                    }
                }
            });
        }
        let expected = if cfg!(feature = "native-ttl") { 0 } else { 100 };
        assert!(chunked >= expected, "{chunked}");
    }
}
