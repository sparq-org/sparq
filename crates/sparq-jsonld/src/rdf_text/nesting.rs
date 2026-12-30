//! The nesting check of [`check_turtle`](super::check_turtle), for a document that arrives in
//! chunks.

use super::{is_name, MAX_TRIPLE_TERM_NESTING};

/// Counts how deep the triple terms of Turtle, TriG, N-Triples or N-Quads nest, for a reader that
/// parses the document as it arrives.
///
/// Pass every chunk to [`advance`](Self::advance) before the parser sees it. A chunk may end
/// anywhere, also inside a token. It splits the document into tokens as
/// [`check_turtle`](super::check_turtle) does, so it is right up to the first syntax error, where
/// the reader must stop. It checks nothing else that `check_turtle` does.
///
/// ```
/// use sparq_jsonld::rdf_text::TripleTermNesting;
///
/// let mut nesting = TripleTermNesting::default();
/// assert_eq!(nesting.advance(&b"<<( <a:s> <a:p> ".repeat(128)), Ok(()));
/// assert_eq!(nesting.advance(b"<"), Ok(()));
/// assert_eq!(nesting.advance(b"<( <a:s>"), Err(0));
/// ```
#[derive(Clone, Debug, Default)]
pub struct TripleTermNesting {
    state: State,
    open: usize,
}

/// Where the last chunk ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Between,
    /// After one `<` or `>` that another may follow.
    Less,
    Greater,
    Comment,
    Iri,
    Name,
    /// After one or two quotes that may open a string of the other kind.
    Quote(u8),
    Quotes(u8),
    Short(u8),
    /// In a long string, after so many quotes that may close it.
    Long(u8, u8),
    /// After a backslash in one of the states where it escapes the next byte.
    IriEscape,
    NameEscape,
    ShortEscape(u8),
    LongEscape(u8),
}

impl TripleTermNesting {
    /// Reads the next chunk of the document.
    ///
    /// # Errors
    ///
    /// The offset in `chunk` of the first byte that opens a triple term more than 128 deep. A
    /// reader that parses the bytes before it reports a syntax error there first, wherever the
    /// chunks end. The scan is then spent.
    pub fn advance(&mut self, chunk: &[u8]) -> Result<(), usize> {
        let mut at = 0;
        while let Some(&byte) = chunk.get(at) {
            // Most bytes are inside a token that only a few bytes end.
            let rest = &chunk[at..];
            let skipped = match self.state {
                State::Comment => until(rest, b'\n', b'\r'),
                State::Iri => until(rest, b'>', b'\\'),
                State::Name => rest.iter().position(|&b| b == b'\\' || !is_name(b)).unwrap_or(rest.len()),
                State::Short(quote) | State::Long(quote, 0) => until(rest, quote, b'\\'),
                _ => 0,
            };
            if skipped > 0 {
                at += skipped;
                continue;
            }
            self.state = match (self.state, byte) {
                (State::Less, b'<') => {
                    self.open += 1;
                    if self.open > MAX_TRIPLE_TERM_NESTING {
                        return Err(at);
                    }
                    State::Between
                }
                (State::Less, b'>') => State::Between,
                (State::Less | State::Iri, b'\\') => State::IriEscape,
                (State::Less | State::IriEscape, _) => State::Iri,
                (State::Greater, b'>') => {
                    self.open = self.open.saturating_sub(1);
                    State::Between
                }
                (State::Name, b'\\') => State::NameEscape,
                (State::NameEscape, _) => State::Name,
                (State::Quote(quote), b) if b == quote => State::Quotes(quote),
                (State::Quote(quote) | State::Short(quote), b'\\') => State::ShortEscape(quote),
                (State::Quote(quote) | State::ShortEscape(quote), _) => State::Short(quote),
                (State::Quotes(quote), b) if b == quote => State::Long(quote, 0),
                (State::Long(quote, 2), b) if b == quote => State::Between,
                (State::Long(quote, closing), b) if b == quote => State::Long(quote, closing + 1),
                (State::Long(quote, _), b'\\') => State::LongEscape(quote),
                (State::Long(quote, _) | State::LongEscape(quote), _) => State::Long(quote, 0),
                // The byte that ends a comment, an IRI or a short string.
                (State::Comment | State::Iri | State::Short(_), _) => State::Between,
                (State::Between | State::Greater | State::Name | State::Quotes(_), _) => match byte {
                    b'<' => State::Less,
                    b'>' => State::Greater,
                    b'#' => State::Comment,
                    b'"' | b'\'' => State::Quote(byte),
                    b if is_name(b) => {
                        // Not past the byte: a name may start with an escape.
                        if self.state != State::Name {
                            self.state = State::Name;
                            continue;
                        }
                        State::Name
                    }
                    _ => State::Between,
                },
            };
            at += 1;
        }
        Ok(())
    }
}

/// The position of the first `a` or `b`, or the length of `bytes`. Reads eight bytes at a time.
fn until(bytes: &[u8], a: u8, b: u8) -> usize {
    const LOW: u64 = u64::from_ne_bytes([1; 8]);
    const HIGH: u64 = LOW << 7;
    // The lowest high bit set marks the first byte of `word` that is zero.
    let zero = |word: u64| word.wrapping_sub(LOW) & !word & HIGH;
    let (words, _) = bytes.as_chunks::<8>();
    for (i, word) in words.iter().enumerate() {
        let word = u64::from_le_bytes(*word);
        let found = zero(word ^ (LOW * u64::from(a))) | zero(word ^ (LOW * u64::from(b)));
        if found != 0 {
            return i * 8 + (found.trailing_zeros() / 8) as usize;
        }
    }
    let tail = words.len() * 8;
    tail + bytes[tail..].iter().position(|&c| c == a || c == b).unwrap_or(bytes.len() - tail)
}

#[cfg(test)]
mod tests {
    use super::super::{check_turtle, NESTS_TOO_DEEPLY};
    use super::*;

    /// The document offset where the nesting passes the limit.
    fn refused<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> Option<usize> {
        let mut nesting = TripleTermNesting::default();
        let mut start = 0;
        for chunk in chunks {
            if let Err(at) = nesting.advance(chunk) {
                return Some(start + at);
            }
            start += chunk.len();
        }
        None
    }

    #[test]
    fn until_finds_the_first_of_two_bytes() {
        let mut random = 1_u64;
        for _ in 0..20_000 {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let len = (random >> 40) as usize % 40;
            // Bytes next to the ones looked for, and with the high bit set.
            let bytes: Vec<u8> = (0..len as u32).map(|i| b"=>?\\[]\x00\x01\xbe\xdc\xff "[(random.rotate_left(i * 5) >> 33) as usize % 12]).collect();
            let first = bytes.iter().position(|b| matches!(b, b'>' | b'\\')).unwrap_or(len);
            assert_eq!(until(&bytes, b'>', b'\\'), first, "{bytes:?}");
        }
    }

    /// Documents of tokens and pieces of tokens in any order, cut anywhere: the answer is the one
    /// that the check of the whole document gives.
    #[test]
    fn any_chunking_agrees_with_the_whole_document_check() {
        const PIECES: [&str; 28] = [
            "<<( ", "<< ", "<", ">", " )>>", ">>", "\"", "'", "\"\"", "\"\"\"", "'''", "\\", "\\\\", "#", "\n", "\r",
            " ", "<a:b>", "a:b", "a:\\'", ".", "@en", "é", "(", "~", "<a\\", "{|", "1",
        ];
        let mut random = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |n: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random % n as u64) as usize
        };
        let (mut deep, mut shallow) = (0, 0);
        for round in 0..4_000 {
            let mut document = "<<(".repeat(118 + below(11));
            for _ in 0..below(120) {
                document.push_str(PIECES[if round % 2 == 0 { below(6) } else { below(PIECES.len()) }]);
            }
            let document = document.as_bytes();
            let whole = refused([document]);
            // The end of the document can cut a token that the check then reads to the end.
            let checked = check_turtle(document, 0) == Err(NESTS_TOO_DEEPLY);
            assert_eq!(whole.is_some(), checked, "{}", String::from_utf8_lossy(document));
            if let Some(at) = whole {
                assert!(check_turtle(&document[..=at], 0).is_err() && check_turtle(&document[..at], 0).is_ok());
                deep += 1;
            } else {
                shallow += 1;
            }
            assert_eq!(refused(document.chunks(1)), whole);
            assert_eq!(refused(document.chunks(1 + below(9))), whole);
        }
        assert!(deep > 500 && shallow > 500, "{deep} {shallow}");
    }
}
