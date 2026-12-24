use super::{Dict, Graph, Id};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

impl Graph {
    /// Loads one UTF-8 file with the same format names and default-graph semantics as
    /// [`load_str`](Self::load_str). Requires the `mmap` feature. This buffers the entire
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
