//! The bound on nested triple terms for loaders that parse with `oxttl`.
//!
//! `oxttl` builds a triple term of any depth, and dropping, hashing or cloning a deep one recurses
//! until the stack overflows, which ends the process (or the wasm instance). So a document is
//! checked before the parser sees it. [`crate::nt`] bounds its own recursion at the same depth.

use sparq_jsonld::rdf_text::{TripleTermNesting, NESTS_TOO_DEEPLY};
use std::io;

/// As deep as [`TripleTermNesting`] allows.
const MAX_NESTING: usize = 128;

/// Refuses Turtle, TriG, N-Triples or N-Quads that nests triple terms too deeply. Right up to the
/// first syntax error, where the caller must stop parsing.
pub(crate) fn check(document: &[u8]) -> Result<(), String> {
    // A term cannot nest deeper than the document has `<<` in it, and most have none.
    if openers(document) <= MAX_NESTING {
        return Ok(());
    }
    TripleTermNesting::default().advance(document).map_err(|_| NESTS_TOO_DEEPLY.to_owned())
}

/// The number of places where one `<` follows another. Stops counting soon after the limit.
fn openers(bytes: &[u8]) -> usize {
    // Sums of at most 255 bytes, so that the compiler can use vector instructions.
    const BLOCK: usize = 240;
    let follows = bytes.get(1..).unwrap_or_default();
    let mut found = 0;
    for (a, b) in bytes.chunks(BLOCK).zip(follows.chunks(BLOCK)) {
        let block = a.iter().zip(b).map(|(&a, &b)| u8::from(a == b'<') & u8::from(b == b'<'));
        found += usize::from(block.fold(0u8, u8::wrapping_add));
        if found > MAX_NESTING {
            break;
        }
    }
    found
}

/// A reader whose document is checked as [`check`] does while it arrives.
pub(crate) struct Checked<R> {
    inner: R,
    check: Check,
}

enum Check {
    /// N-Triples or N-Quads with few `<<` in any chunk so far. No token goes past the end of a
    /// line, so a scan can start at the line that the last chunk ended in, which is kept.
    Counting { line: Vec<u8>, openers: usize },
    Scanning(TripleTermNesting),
}

impl<R> Checked<R> {
    /// For any of the formats.
    pub(crate) fn new(inner: R) -> Self {
        Self { inner, check: Check::Scanning(TripleTermNesting::default()) }
    }

    /// For N-Triples and N-Quads only, where it is faster.
    pub(crate) fn lines(inner: R) -> Self {
        Self { inner, check: Check::Counting { line: Vec::new(), openers: 0 } }
    }
}

impl Check {
    fn advance(&mut self, chunk: &[u8]) -> Result<(), usize> {
        match self {
            Self::Scanning(nesting) => nesting.advance(chunk),
            Self::Counting { line, openers: found } => {
                // The byte before the chunk may be the first of a pair.
                let across = line.last() == Some(&b'<') && chunk.first() == Some(&b'<');
                *found += usize::from(across) + openers(chunk);
                if *found > MAX_NESTING {
                    let mut nesting = TripleTermNesting::default();
                    nesting.advance(line).and_then(|()| nesting.advance(chunk))?;
                    *self = Self::Scanning(nesting);
                    return Ok(());
                }
                let mut rest = chunk;
                if let Some(end) = chunk.iter().rposition(|b| b"\r\n".contains(b)) {
                    rest = &chunk[end + 1..];
                    line.clear();
                    *found = openers(rest);
                }
                line.extend_from_slice(rest);
                Ok(())
            }
        }
    }
}

impl<R: io::Read> io::Read for Checked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        match self.check.advance(&buf[..read]) {
            Ok(()) => Ok(read),
            Err(_) => Err(io::Error::new(io::ErrorKind::InvalidData, NESTS_TOO_DEEPLY)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openers_are_counted_across_block_edges() {
        for lead in 0..500 {
            let mut document = vec![b' '; lead];
            document.extend_from_slice(&b"<< ".repeat(MAX_NESTING));
            assert_eq!(openers(&document), MAX_NESTING, "{lead}");
            document.extend_from_slice(b"<<");
            assert_eq!(openers(&document), MAX_NESTING + 1, "{lead}");
        }
        assert_eq!((openers(b""), openers(b"<"), openers(b"<<"), openers(&[b'<'; 100])), (0, 0, 1, 99));
    }

    /// Whatever the lines hold and wherever the chunks end, counting gives the answer of the scan.
    #[test]
    fn counting_lines_agrees_with_the_scan() {
        let mut random = 7_u64;
        let mut below = |n: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random % n as u64) as usize
        };
        let open = "<<( <a:s> <a:p> ";
        let (mut refused, mut passed) = (0, 0);
        for _ in 0..600 {
            let mut document = String::new();
            for _ in 0..1 + below(8) {
                let line = match below(6) {
                    0 => format!("<a:s> <a:p> \"{}\" .", "<<( ".repeat(below(200))),
                    1 => format!("# {}", "<<".repeat(below(200))),
                    2 => String::new(),
                    3 => "<a:s> <a:p> \"\\\"<<\"@en <a:g> . # <<".to_owned(),
                    _ => {
                        let depth = [1, 3, 127, 128, if below(2) == 0 { 129 } else { 2 }][below(5)];
                        format!("<a:s> <a:p> {}<a:o>{} .", open.repeat(depth), " )>>".repeat(depth))
                    }
                };
                document += &line;
                document += ["\r\n", "\r", "\n", "\n", "\n"][below(5)];
            }
            let whole = check(document.as_bytes()).is_ok();
            let size = [1, 2, 7, 64, 1_000, 100_000][below(6)];
            let mut lines = Checked::lines(io::empty()).check;
            let mut scan = Checked::new(io::empty()).check;
            let mut both = document.as_bytes().chunks(size).map(|c| (lines.advance(c).is_ok(), scan.advance(c).is_ok()));
            let stopped = both.find(|&(a, b)| !(a && b));
            assert_eq!(stopped, (!whole).then_some((false, false)), "{document}");
            if whole { passed += 1 } else { refused += 1 }
        }
        assert!(refused > 50 && passed > 50, "{refused} {passed}");
    }

    /// A document is read line by line, whichever line end it uses.
    #[test]
    fn only_the_last_line_is_kept() {
        for end in ["\n", "\r", "\r\n"] {
            let mut lines = Checked::lines(io::empty()).check;
            for _ in 0..1_000 {
                lines.advance(format!("<a:s> <a:p> <a:o> .{end}<a:s>").as_bytes()).unwrap();
            }
            let Check::Counting { line, .. } = lines else { panic!("few openers") };
            assert_eq!(line, b"<a:s>");
        }
    }
}
