//! The text form of a brTPF binding block, shared by the server that reads it
//! (`sparq-server`, `brtpf` feature) and the federation client that writes it
//! (`sparq-fedclient`).
//!
//! One solution mapping per line. A mapping is a list of `position=term` pairs separated by
//! ASCII whitespace, where `position` is `s`, `p` or `o` (or `subject`, `predicate`,
//! `object`) and `term` is an N-Triples term. Whitespace inside a quoted literal belongs to
//! the literal. Line breaks never occur inside a term, because N-Triples escapes them.

use std::fmt::{Display, Write};

/// A triple position a mapping can bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Subject,
    Predicate,
    Object,
}

impl Position {
    /// The short key the writer uses.
    pub fn key(self) -> &'static str {
        match self {
            Position::Subject => "s",
            Position::Predicate => "p",
            Position::Object => "o",
        }
    }

    /// Reads either spelling of a position key.
    pub fn parse(key: &str) -> Option<Position> {
        match key {
            "s" | "subject" => Some(Position::Subject),
            "p" | "predicate" => Some(Position::Predicate),
            "o" | "object" => Some(Position::Object),
            _ => None,
        }
    }
}

/// Appends one mapping to `block`, on a line of its own. Each term must display as N-Triples.
/// A mapping without pairs has no text form and appends nothing.
pub fn write_mapping<T: Display>(
    block: &mut String,
    pairs: impl IntoIterator<Item = (Position, T)>,
) {
    let mut separator = if block.is_empty() { "" } else { "\n" };
    for (position, term) in pairs {
        write!(block, "{separator}{}={term}", position.key()).expect("writing to a String");
        separator = " ";
    }
}

/// Splits one line into its `position=term` pairs, without interpreting them: a pair with an
/// unknown position, a missing `=` or a malformed term is returned as written.
pub fn split_pairs(line: &str) -> impl Iterator<Item = &str> {
    let mut rest = line;
    std::iter::from_fn(move || {
        rest = rest.trim_ascii_start();
        if rest.is_empty() {
            return None;
        }
        let (mut quoted, mut escaped) = (false, false);
        let end = rest
            .bytes()
            .position(|b| {
                if escaped {
                    escaped = false;
                } else if quoted {
                    escaped = b == b'\\';
                    quoted = b != b'"';
                } else {
                    quoted = b == b'"';
                    return b.is_ascii_whitespace();
                }
                false
            })
            .unwrap_or(rest.len());
        let (pair, tail) = rest.split_at(end);
        rest = tail;
        Some(pair)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_mappings_split_back_into_their_pairs() {
        let terms = [
            "<http://ex/a>",
            "\"two  words\"@en",
            r#""a \" quote, a \\""#,
            "\"tab\there\"^^<http://ex/dt>",
            "_:b0",
            "<http://ex/no\u{a0}break>",
        ];
        for a in terms {
            for b in terms {
                let mut block = String::new();
                write_mapping(&mut block, [(Position::Subject, a), (Position::Object, b)]);
                write_mapping(&mut block, [(Position::Predicate, a)]);
                let lines: Vec<Vec<&str>> =
                    block.lines().map(|l| split_pairs(l).collect()).collect();
                let (s, p, o) = (format!("s={a}"), format!("p={a}"), format!("o={b}"));
                assert_eq!(lines, [vec![s.as_str(), &o], vec![&p]]);
            }
        }
    }

    #[test]
    fn splitting_ignores_extra_whitespace_and_keeps_malformed_pairs() {
        let split = |line| split_pairs(line).collect::<Vec<_>>();
        assert_eq!(split(" \t s=<a>\t \to=<b>  "), ["s=<a>", "o=<b>"]);
        assert!(split("").is_empty() && split("  ").is_empty());
        assert_eq!(split("nope x=<a>"), ["nope", "x=<a>"]);
        assert_eq!(split("o=\"open s=<a>"), ["o=\"open s=<a>"]);
    }

    #[test]
    fn both_spellings_name_a_position() {
        for (position, long) in [
            (Position::Subject, "subject"),
            (Position::Predicate, "predicate"),
            (Position::Object, "object"),
        ] {
            assert_eq!(Position::parse(position.key()), Some(position));
            assert_eq!(Position::parse(long), Some(position));
        }
        assert_eq!(Position::parse("graph"), None);
    }
}
