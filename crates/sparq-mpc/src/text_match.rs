//! Prefix and equality tests of a secret-shared text against a public pattern.
//!
//! This is what `STRSTARTS(?secret, "pattern")` and `?secret = "pattern"` need. General
//! regular expressions, `CONTAINS`, and a secret pattern are not offered.
//!
//! ## Encoding
//!
//! A [`SharedText`] has a public *capacity*: a number of UTF-8 bytes. Each byte is shared as
//! one field element, and the places after the end hold [`PAD`], which is no byte. The
//! capacity is all that the shape of the shares shows about the length. In UTF-8 a text starts
//! with a pattern exactly when its bytes do.
//!
//! ## Protocol
//!
//! [`CHUNK`] places are packed into one field element: the difference to the pattern,
//! `Σ_i (x_i − p_i)·512^i`. Every `x_i − p_i` lies in `[−256, 256]`, so the sum is zero only
//! if all of them are: the lowest one that is not zero would have to be a multiple of 512. The
//! packing is linear and costs nothing online. All packed values are then tested for zero at
//! once, which takes two rounds whatever the length ([`crate::low_round`], "Equality"). The
//! answer is exact. It stays shared, and every opened value is uniform.
//!
//! ## Security model
//!
//! Honest majority, semi-honest, simulated in one process with a trusted dealer, no external
//! review. A holder that shares something other than a byte or [`PAD`] is not caught.

use crate::field::Fp;
use crate::low_round::Session;
use crate::metrics::CommCounter;
use crate::partial::MpcError;
use crate::shamir::{self, ShamirBackend, ShamirDealer, Share};

/// The symbol after the end of a text.
pub const PAD: u64 = 256;

/// Places packed into one field element. Nine bits each stay clear of the modulus.
pub const CHUNK: usize = 6;

/// A secret text of public capacity.
#[derive(Debug, Clone)]
pub struct SharedText {
    symbols: Vec<Vec<Share>>,
}

impl SharedText {
    /// Shares `text`, padded to `capacity` bytes. A longer text is refused.
    pub fn share(dealer: &mut ShamirDealer, text: &str, capacity: usize) -> Result<Self, MpcError> {
        if text.len() > capacity {
            return Err(MpcError::Protocol(format!(
                "text match: the text does not fit into the capacity of {capacity} bytes"
            )));
        }
        let symbols = text
            .bytes()
            .map(u64::from)
            .chain(std::iter::repeat(PAD))
            .take(capacity)
            .map(|symbol| dealer.share(Fp::new(symbol)))
            .collect();
        Ok(SharedText { symbols })
    }

    /// The public number of bytes that fit.
    pub fn capacity(&self) -> usize {
        self.symbols.len()
    }
}

/// The shared answers of a batch, and what the run counted.
#[derive(Debug, Clone)]
pub struct TextMatches {
    /// One sharing of the answer per text, in order.
    pub verdicts: Vec<Vec<Share>>,
    /// What was dealt and opened, and in how many rounds.
    pub cost: CommCounter,
}

/// `STRSTARTS(text, pattern)` for every text. An empty pattern matches every text.
pub fn starts_with(
    backend: &ShamirBackend,
    texts: &[SharedText],
    pattern: &str,
) -> Result<TextMatches, MpcError> {
    let symbols: Vec<u64> = pattern.bytes().map(u64::from).collect();
    matches(backend, texts, |_| symbols.clone())
}

/// `text = pattern` for every text.
pub fn equals(
    backend: &ShamirBackend,
    texts: &[SharedText],
    pattern: &str,
) -> Result<TextMatches, MpcError> {
    let symbols: Vec<u64> = pattern.bytes().map(u64::from).collect();
    matches(backend, texts, |capacity| {
        let mut padded = symbols.clone();
        padded.resize(capacity.max(symbols.len()), PAD);
        padded
    })
}

/// Do the first places of every text hold `wanted(capacity)`?
fn matches(
    backend: &ShamirBackend,
    texts: &[SharedText],
    wanted: impl Fn(usize) -> Vec<u64>,
) -> Result<TextMatches, MpcError> {
    let mut session = Session::new(backend)?;
    // A pattern beyond the capacity cannot match, and both lengths are public.
    let mut fits = Vec::with_capacity(texts.len());
    let mut groups = Vec::new();
    for text in texts {
        for symbol in &text.symbols {
            session.check_input(symbol)?;
        }
        let wanted = wanted(text.capacity());
        fits.push(wanted.len() <= text.capacity());
        if wanted.len() <= text.capacity() {
            groups.push(
                text.symbols
                    .chunks(CHUNK)
                    .zip(wanted.chunks(CHUNK))
                    .map(|(symbols, wanted)| packed_difference(&session, symbols, wanted))
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
    }
    let mut tested = session.all_zero(&groups)?.into_iter();
    let verdicts = fits
        .into_iter()
        .map(|fits| {
            if fits {
                tested.next().expect("one test per text that fits")
            } else {
                session.constant(Fp::zero())
            }
        })
        .collect();
    Ok(TextMatches {
        verdicts,
        cost: session.cost(),
    })
}

/// `Σ_i (x_i − p_i)·512^i` over the places that the pattern covers.
fn packed_difference(
    session: &Session<'_>,
    symbols: &[Vec<Share>],
    wanted: &[u64],
) -> Result<Vec<Share>, MpcError> {
    let mut sum = session.constant(Fp::zero());
    let mut weight = 1;
    for (symbol, &wanted) in symbols.iter().zip(wanted) {
        let difference = shamir::add_constant(symbol, Fp::new(wanted).neg());
        sum = shamir::add_shares(&sum, &shamir::scale(&difference, Fp::new(weight)))?;
        weight *= 2 * PAD;
    }
    Ok(sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::open_verdict;

    fn answers(backend: &ShamirBackend, matches: &TextMatches) -> Vec<bool> {
        matches
            .verdicts
            .iter()
            .map(|v| open_verdict(backend, v).unwrap())
            .collect()
    }

    #[test]
    fn the_answers_agree_with_the_plaintext() {
        const TEXTS: [&str; 12] = [
            "",
            "a",
            "ab",
            "abcdef",
            "abcdefg",
            "abcdefghijkl",
            "abcdefghijkm",
            "\0",
            "\0\0",
            "żółć",
            "żółw",
            "zebra",
        ];
        for n in [3, 5] {
            let backend = ShamirBackend::new_seeded(n, 5).unwrap();
            let mut dealer = backend.dealer();
            let shared = TEXTS.map(|t| SharedText::share(&mut dealer, t, 13).unwrap());
            for pattern in TEXTS
                .iter()
                .copied()
                .chain(["abcdefghijklm", "abcdefghijklmn"])
            {
                let found = starts_with(&backend, &shared, pattern).unwrap();
                assert_eq!(
                    answers(&backend, &found),
                    TEXTS.map(|t| t.starts_with(pattern)),
                    "starts with {pattern:?}"
                );
                let found = equals(&backend, &shared, pattern).unwrap();
                assert_eq!(
                    answers(&backend, &found),
                    TEXTS.map(|t| t == pattern),
                    "equals {pattern:?}"
                );
            }
        }
    }

    /// Differences in different places must not cancel, in one packed element or across two.
    #[test]
    fn differences_do_not_cancel() {
        let backend = ShamirBackend::new_seeded(3, 6).unwrap();
        for (text, pattern) in [
            ("ba", "ab"),
            ("aaaaca", "aaaacb"),
            ("baaaaaa", "aaaaaab"),
            ("aaaaaab", "baaaaaa"),
        ] {
            let shared = SharedText::share(&mut backend.dealer(), text, 8).unwrap();
            for found in [starts_with, equals] {
                let found = found(&backend, std::slice::from_ref(&shared), pattern).unwrap();
                assert_eq!(answers(&backend, &found), [false], "{text} {pattern}");
            }
        }
    }

    #[test]
    fn a_pattern_beyond_the_capacity_never_matches() {
        let backend = ShamirBackend::new_seeded(3, 9).unwrap();
        let mut dealer = backend.dealer();
        let texts = [3, 4, 0].map(|capacity| {
            let text = &"abcd"[..capacity];
            SharedText::share(&mut dealer, text, capacity).unwrap()
        });
        for found in [starts_with, equals] {
            let found = found(&backend, &texts, "abcd").unwrap();
            assert_eq!(answers(&backend, &found), [false, true, false]);
        }
    }

    #[test]
    fn two_rounds_whatever_the_length() {
        let backend = ShamirBackend::new_seeded(5, 7).unwrap();
        for length in [1, 6, 7, 40] {
            let text = "x".repeat(length);
            let shared = SharedText::share(&mut backend.dealer(), &text, 48).unwrap();
            let cost = starts_with(&backend, &[shared.clone(), shared], &text)
                .unwrap()
                .cost;
            assert_eq!(cost.total_rounds().unwrap(), 2, "length {length}");
            // One opening per packed element and one per text.
            assert_eq!(
                cost.field_elements_opened,
                2 * (length.div_ceil(CHUNK) as u64 + 1)
            );
            assert_eq!(cost.multiplications, 0);
        }
    }

    #[test]
    fn bad_texts_are_refused() {
        let backend = ShamirBackend::new_seeded(3, 8).unwrap();
        let mut dealer = backend.dealer();
        // Two characters, four bytes.
        assert!(SharedText::share(&mut dealer, "żó", 3).is_err());
        let mut text = SharedText::share(&mut dealer, "żó", 4).unwrap();
        assert_eq!(text.capacity(), 4);
        text.symbols[3].pop();
        assert!(starts_with(&backend, &[text], "a").is_err());
    }
}
