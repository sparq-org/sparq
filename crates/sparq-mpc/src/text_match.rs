//! Fixed strings in a secret-shared text: prefix, suffix, substring and equality tests against
//! a public pattern.
//!
//! This is what `STRSTARTS`, `STRENDS` and `CONTAINS` need for `(?secret, "pattern")`, and what
//! `?secret = "pattern"` needs. [`crate::text_regex`] has regular expressions. A secret pattern
//! is not offered.
//!
//! The comparison is one of UTF-8 bytes. SPARQL 1.1 defines the three functions on characters.
//! The answers are the same, because no character's bytes occur inside those of another. Only
//! the characters are compared: language tags and datatypes are not looked at, and neither case
//! nor Unicode normalisation is folded.
//!
//! ## Encoding
//!
//! A [`SharedText`] has a public *capacity*: a number of UTF-8 bytes. Each byte is shared as
//! one field element, and the places after the end hold [`PAD`], which is no byte. The
//! capacity is all that the shape of the shares shows about the length. It cannot exceed
//! [`MAX_CAPACITY`]. The holder refuses a longer text before sharing it. Anyone who sees
//! that refusal learns that the text exceeds the chosen capacity.
//!
//! ## Protocol
//!
//! [`CHUNK`] places are packed into one field element: the difference to the pattern,
//! `Σ_i (x_i − p_i)·512^i`. Every `x_i − p_i` lies in `[−256, 256]`, so the sum is zero only
//! if all of them are: the lowest one that is not zero would have to be a multiple of 512. The
//! packing is local. A batch tests all packed values in two rounds ([`crate::low_round`],
//! "Equality"). It takes zero rounds if there are no packed values. For example, an empty
//! prefix always matches. Equality still compares a padded empty pattern at positive capacity.
//!
//! Testing `k` packed values for zero takes a number of local field multiplications that
//! grows with `k²`. All four functions check [`MAX_PACKED_SHARES`] and [`MAX_TEST_WORK`]
//! across the batch before starting a session. Each candidate position is one test.
//! Prefix and equality use one test per text that can fit the pattern.
//!
//! **Substring.** A nonempty pattern of `m` bytes has `max(0, capacity − m + 1)` candidate
//! positions. All positions are tested in parallel. A byte cannot match [`PAD`]. The sum of
//! the match bits stays shared. Testing this sum for zero adds one round if any text has
//! several candidate positions. Otherwise the sum is already a bit.
//!
//! **Suffix.** Append [`PAD`] to the nonempty pattern and a public [`PAD`] after the capacity.
//! This keeps the same candidate positions. Only the position ending at the last byte of
//! the text can match, so the sum needs no further test.
//!
//! An empty substring or suffix always matches and takes zero rounds. Costs exclude sharing
//! the texts and opening the answers.
//!
//! ## Security model
//!
//! Honest majority, semi-honest, simulated in one process with a trusted dealer, no external
//! review. A holder that shares something other than a byte or [`PAD`] is not caught.

use crate::field::Fp;
use crate::low_round::{not, Session};
use crate::metrics::CommCounter;
use crate::partial::MpcError;
use crate::shamir::{self, ShamirBackend, ShamirDealer, Share};

/// The symbol after the end of a text.
pub const PAD: u64 = 256;

/// Places packed into one field element. Nine bits each stay clear of the modulus.
pub const CHUNK: usize = 6;

/// Maximum packed values in a batch times the number of parties, since the dealer gives every
/// party its shares of the masks of each value. A test of `m` symbols uses `⌈m / CHUNK⌉` values.
/// Equality includes padding to capacity. A nonempty suffix includes one trailing [`PAD`].
pub const MAX_PACKED_SHARES: usize = 1 << 15;

/// Maximum sum of `k²` over the batch, where `k` counts packed values in one zero test.
pub const MAX_TEST_WORK: usize = 1 << 20;

/// Maximum public capacity of one [`SharedText`], in UTF-8 bytes.
pub const MAX_CAPACITY: usize = 1 << 16;

/// A secret text of public capacity.
#[derive(Debug, Clone)]
pub struct SharedText {
    pub(crate) symbols: Vec<Vec<Share>>,
}

impl SharedText {
    /// Shares `text`, padded to `capacity` bytes. A longer text is refused.
    pub fn share(dealer: &mut ShamirDealer, text: &str, capacity: usize) -> Result<Self, MpcError> {
        if capacity > MAX_CAPACITY {
            return Err(MpcError::Protocol(format!(
                "text match: capacity exceeds MAX_CAPACITY = {MAX_CAPACITY} bytes"
            )));
        }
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

/// Check the public shape of the whole batch before packing differences or dealing masks.
/// Each pair gives the number of positions and the width in symbols of each comparison.
fn check_limits(
    parties: usize,
    tests: impl Iterator<Item = (usize, usize)>,
) -> Result<(), MpcError> {
    let too_many = || {
        MpcError::Protocol(format!(
            "text match: packed values times parties exceed MAX_PACKED_SHARES = {MAX_PACKED_SHARES}"
        ))
    };
    let mut packed = 0usize;
    let mut work = 0usize;
    for (positions, width) in tests {
        let k = width.div_ceil(CHUNK);
        let values = positions.checked_mul(k).ok_or_else(too_many)?;
        packed = packed
            .checked_add(values)
            .filter(|&sum| sum <= MAX_PACKED_SHARES / parties)
            .ok_or_else(too_many)?;
        work = values
            .checked_mul(k)
            .and_then(|extra| work.checked_add(extra))
            .filter(|&sum| sum <= MAX_TEST_WORK)
            .ok_or_else(|| {
                MpcError::Protocol(format!(
                    "text match: zero tests exceed MAX_TEST_WORK = {MAX_TEST_WORK}"
                ))
            })?;
    }
    Ok(())
}

/// `STRSTARTS(text, pattern)` for every text. An empty pattern matches every text.
pub fn starts_with(
    backend: &ShamirBackend,
    texts: &[SharedText],
    pattern: &str,
) -> Result<TextMatches, MpcError> {
    matches(backend, texts, pattern, false)
}

/// `text = pattern` for every text.
pub fn equals(
    backend: &ShamirBackend,
    texts: &[SharedText],
    pattern: &str,
) -> Result<TextMatches, MpcError> {
    matches(backend, texts, pattern, true)
}

/// `CONTAINS(text, pattern)` for every text. An empty pattern is in every text.
pub fn contains(
    backend: &ShamirBackend,
    texts: &[SharedText],
    pattern: &str,
) -> Result<TextMatches, MpcError> {
    occurrences(backend, texts, pattern, false)
}

/// `STRENDS(text, pattern)` for every text. An empty pattern ends every text.
pub fn ends_with(
    backend: &ShamirBackend,
    texts: &[SharedText],
    pattern: &str,
) -> Result<TextMatches, MpcError> {
    occurrences(backend, texts, pattern, true)
}

/// Count occurrences at all possible positions. For a suffix, include the trailing pad
/// in each comparison so that the count is already a bit.
fn occurrences(
    backend: &ShamirBackend,
    texts: &[SharedText],
    pattern: &str,
    suffix: bool,
) -> Result<TextMatches, MpcError> {
    let pads = usize::from(suffix && !pattern.is_empty());
    // An empty pattern has a constant answer. A suffix adds a pad on both sides.
    let places = |text: &SharedText| match pattern.len() {
        0 => 0,
        len => text.capacity().saturating_sub(len - 1),
    };
    let width = pattern
        .len()
        .checked_add(pads)
        .ok_or_else(|| MpcError::Protocol("text match: suffix width overflows usize".into()))?;
    check_limits(
        backend.parties(),
        texts.iter().map(|text| (places(text), width)),
    )?;

    let mut session = Session::new(backend)?;
    let mut wanted = Vec::new();
    let mut groups = Vec::new();
    for text in texts {
        for symbol in &text.symbols {
            session.check_input(symbol)?;
        }
        if places(text) == 0 {
            continue;
        }
        if wanted.is_empty() {
            wanted.extend(pattern.bytes().map(u64::from));
            wanted.resize(width, PAD);
        }
        let mut symbols = text.symbols.clone();
        symbols.resize(text.capacity() + pads, session.constant(Fp::new(PAD)));
        for place in 0..places(text) {
            groups.push(packed_differences(&session, &symbols[place..], &wanted)?);
        }
    }
    let mut tested = session.all_zero(&groups)?.into_iter();
    let mut counts = Vec::with_capacity(texts.len());
    for text in texts {
        if pattern.is_empty() {
            counts.push((session.constant(Fp::one()), 1));
            continue;
        }
        let mut count = session.constant(Fp::zero());
        for hit in tested.by_ref().take(places(text)) {
            count = shamir::add_shares(&count, &hit)?;
        }
        counts.push((count, places(text)));
    }
    let verdicts = if suffix {
        counts.into_iter().map(|(count, _)| count).collect()
    } else {
        let (absent, _) = session.zero_tests(&counts, &[])?;
        absent.iter().map(|bit| not(bit)).collect()
    };
    Ok(TextMatches {
        verdicts,
        cost: session.cost(),
    })
}

/// Compare at the first position. Equality pads the pattern to the full capacity.
fn matches(
    backend: &ShamirBackend,
    texts: &[SharedText],
    pattern: &str,
    whole: bool,
) -> Result<TextMatches, MpcError> {
    let fits = |text: &SharedText| pattern.len() <= text.capacity();
    let width = |text: &SharedText| {
        if whole {
            text.capacity()
        } else {
            pattern.len()
        }
    };
    check_limits(
        backend.parties(),
        texts
            .iter()
            .filter(|text| fits(text))
            .map(|text| (1, width(text))),
    )?;

    let mut session = Session::new(backend)?;
    let mut wanted = Vec::new();
    let mut groups = Vec::new();
    for text in texts {
        for symbol in &text.symbols {
            session.check_input(symbol)?;
        }
        if fits(text) {
            if wanted.is_empty() {
                wanted.extend(pattern.bytes().map(u64::from));
            }
            wanted.resize(width(text), PAD);
            groups.push(packed_differences(&session, &text.symbols, &wanted)?);
        }
    }
    let mut tested = session.all_zero(&groups)?.into_iter();
    let verdicts = texts
        .iter()
        .map(|text| {
            if fits(text) {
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

/// The packed values that are all zero exactly when `symbols` starts with `wanted`.
fn packed_differences(
    session: &Session<'_>,
    symbols: &[Vec<Share>],
    wanted: &[u64],
) -> Result<Vec<Vec<Share>>, MpcError> {
    symbols
        .chunks(CHUNK)
        .zip(wanted.chunks(CHUNK))
        .map(|(symbols, wanted)| packed_difference(session, symbols, wanted))
        .collect()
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

    #[test]
    fn substrings_and_suffixes_agree_with_the_plaintext() {
        const TEXTS: [&str; 14] = [
            "",
            "a",
            "ab",
            "aba",
            "aaaaaaaaaa",
            "abababa",
            "bbbabab",
            "abcdefgabc",
            "xabcdefg",
            "\0",
            "\0\0a",
            "żółć",
            "ółż",
            "0123456789",
        ];
        for n in [3, 5] {
            let backend = ShamirBackend::new_seeded(n, 15).unwrap();
            let mut dealer = backend.dealer();
            // The longest texts fill the capacity.
            let shared = TEXTS.map(|t| SharedText::share(&mut dealer, t, 10).unwrap());
            for pattern in TEXTS.iter().copied().chain([
                "ba",
                "bab",
                "g",
                "789",
                "ó",
                "abcdefg",
                "bcdefga",
                "9\0",
                "01234567890",
            ]) {
                let found = contains(&backend, &shared, pattern).unwrap();
                assert_eq!(
                    answers(&backend, &found),
                    TEXTS.map(|t| t.contains(pattern)),
                    "contains {pattern:?}"
                );
                let found = ends_with(&backend, &shared, pattern).unwrap();
                assert_eq!(
                    answers(&backend, &found),
                    TEXTS.map(|t| t.ends_with(pattern)),
                    "ends with {pattern:?}"
                );
            }
        }
    }

    /// The rounds are fixed, and what is sent depends on the capacity and the pattern only.
    #[test]
    fn the_cost_of_a_search_depends_on_public_sizes_only() {
        let backend = ShamirBackend::new_seeded(3, 16).unwrap();
        for pattern in ["a", "aaaaaa", "aaaaaaa"] {
            for (find, rounds, extra) in
                [(contains as fn(&_, &_, &_) -> _, 3, 0), (ends_with, 2, 1)]
            {
                let costs = ["", "a", "aaaaaaaaa", "bbbbbbbbb"].map(|text| {
                    let shared = SharedText::share(&mut backend.dealer(), text, 9).unwrap();
                    find(&backend, &[shared], pattern).unwrap().cost
                });
                assert!(costs.iter().all(|cost| *cost == costs[0]), "{pattern}");
                assert_eq!(costs[0].total_rounds().unwrap(), rounds, "{pattern}");
                // One opening per packed value, one per place, and one for the final test.
                let places = 10 - pattern.len();
                let packed = (pattern.len() + extra).div_ceil(CHUNK);
                assert_eq!(
                    costs[0].field_elements_opened,
                    (places * (packed + 1) + 1 - extra) as u64
                );
            }
        }
    }

    #[test]
    fn a_batch_of_mixed_capacities_is_searched_in_one_run() {
        let backend = ShamirBackend::new_seeded(3, 17).unwrap();
        let mut dealer = backend.dealer();
        let texts = [("", 0), ("a", 1), ("ab", 2), ("cab", 8), ("abc", 3)]
            .map(|(text, capacity)| SharedText::share(&mut dealer, text, capacity).unwrap());
        let found = contains(&backend, &texts, "ab").unwrap();
        assert_eq!(answers(&backend, &found), [false, false, true, true, true]);
        let found = ends_with(&backend, &texts, "ab").unwrap();
        assert_eq!(answers(&backend, &found), [false, false, true, true, false]);
    }

    #[test]
    fn a_search_over_the_limit_is_refused() {
        let backend = ShamirBackend::new_seeded(3, 18).unwrap();
        let text = SharedText::share(&mut backend.dealer(), "", 128).unwrap();
        // 128 places each.
        let texts = vec![text; MAX_PACKED_SHARES / 3 / 128 + 1];
        for find in [contains, ends_with] {
            let refusal = find(&backend, &texts, "a").unwrap_err().to_string();
            assert!(refusal.contains("MAX_PACKED_SHARES"), "{refusal}");
        }
    }

    // A size refusal must precede even the validation of individual symbols.
    fn shape(capacity: usize) -> SharedText {
        SharedText {
            symbols: vec![Vec::new(); capacity],
        }
    }

    #[test]
    fn packed_limit_precedes_all_four_searches() {
        let backend = ShamirBackend::new_seeded(3, 18).unwrap();
        // One packed value per test, well below the quadratic work limit.
        let texts = vec![shape(1); 10923];
        for find in [starts_with, equals, contains, ends_with] {
            let error = find(&backend, &texts, "a").unwrap_err();
            assert!(error.to_string().contains("MAX_PACKED_SHARES"), "{error}");
        }
        // A single text can have too many positions.
        for find in [contains, ends_with] {
            let error = find(&backend, &[shape(10923)], "a").unwrap_err();
            assert!(error.to_string().contains("MAX_PACKED_SHARES"), "{error}");
        }
        assert!(check_limits(3, [(10922, 6)].into_iter()).is_ok());
        assert!(check_limits(3, [(usize::MAX, 7)].into_iter()).is_err());
        // More parties leave room for fewer values.
        assert!(check_limits(1024, [(32, 6)].into_iter()).is_ok());
        assert!(check_limits(1024, [(33, 6)].into_iter()).is_err());
    }

    #[test]
    fn work_limit_sums_squared_widths_before_all_four_searches() {
        let backend = ShamirBackend::new_seeded(3, 22).unwrap();
        // Each text gives one test of 512 packed values, including a possible suffix pad.
        let texts = vec![shape(3071); 5];
        let pattern = "x".repeat(3071);
        for find in [starts_with, equals, contains, ends_with] {
            let error = find(&backend, &texts, &pattern).unwrap_err();
            assert!(error.to_string().contains("MAX_TEST_WORK"), "{error}");
        }
        assert!(check_limits(3, [(4, 3072)].into_iter()).is_ok());
        assert!(check_limits(3, [(1, 6144)].into_iter()).is_ok());
        // Equality pads even a short pattern. A suffix adds one symbol before packing.
        let error = equals(&backend, &[shape(6145)], "x").unwrap_err();
        assert!(error.to_string().contains("MAX_TEST_WORK"), "{error}");
        let error = ends_with(&backend, &[shape(6144)], &"x".repeat(6144)).unwrap_err();
        assert!(error.to_string().contains("MAX_TEST_WORK"), "{error}");
        // Five positions in one text, then the single wide test from the review.
        for (capacity, width) in [(3075, 3071), (49152, 49152)] {
            let error = contains(&backend, &[shape(capacity)], &"x".repeat(width)).unwrap_err();
            assert!(error.to_string().contains("MAX_TEST_WORK"), "{error}");
        }
    }

    #[test]
    fn capacity_limit_precedes_length_and_dealing() {
        let backend = ShamirBackend::new_seeded(3, 23).unwrap();
        let mut dealer = backend.dealer();
        for (text, capacity) in [("", 65537), ("", usize::MAX), (&"x".repeat(65538), 65537)] {
            let Err(error) = SharedText::share(&mut dealer, text, capacity) else {
                panic!("accepted capacity {capacity}");
            };
            assert!(error.to_string().contains("MAX_CAPACITY"), "{error}");
            assert_eq!(dealer.dealt, 0);
        }
        let text = SharedText::share(&mut dealer, "", 65536).unwrap();
        assert_eq!(text.capacity(), 65536);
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

    // The pattern cannot fit. No arithmetic on this symbol can mask a missing input check.
    fn check_out_of_range_point(
        find: impl Fn(&ShamirBackend, &[SharedText], &str) -> Result<TextMatches, MpcError>,
    ) {
        let backend = ShamirBackend::new_seeded(3, 19).unwrap();
        let mut text = SharedText::share(&mut backend.dealer(), "a", 2).unwrap();
        text.symbols[1][2].x = 4;
        let refusal = find(&backend, &[text], "abc").unwrap_err();
        assert!(matches!(refusal, MpcError::Protocol(ref msg) if msg.contains("1..=3")));
    }

    #[test]
    fn starts_with_refuses_an_out_of_range_point() {
        check_out_of_range_point(starts_with);
    }

    #[test]
    fn equals_refuses_an_out_of_range_point() {
        check_out_of_range_point(equals);
    }

    #[test]
    fn contains_refuses_an_out_of_range_point() {
        check_out_of_range_point(contains);
    }

    #[test]
    fn ends_with_refuses_an_out_of_range_point() {
        check_out_of_range_point(ends_with);
    }

    #[test]
    fn byte_capacity_never_truncates_a_character() {
        let backend = ShamirBackend::new_seeded(3, 20).unwrap();
        let mut dealer = backend.dealer();
        for text in ["aé", "a€", "a😀"] {
            for capacity in 1..text.len() {
                let error = SharedText::share(&mut dealer, text, capacity).unwrap_err();
                assert!(error.to_string().contains("does not fit"), "{error}");
            }
            let texts = [text.len(), text.len() + 1]
                .map(|capacity| SharedText::share(&mut dealer, text, capacity).unwrap());
            for find in [starts_with, equals, contains, ends_with] {
                let result = find(&backend, &texts, text).unwrap();
                assert_eq!(answers(&backend, &result), [true, true]);
                let result = find(&backend, &texts, &format!("{text}\0")).unwrap();
                assert_eq!(answers(&backend, &result), [false, false]);
            }
            for find in [contains, ends_with] {
                let result = find(&backend, &texts, &text[1..]).unwrap();
                assert_eq!(answers(&backend, &result), [true, true]);
            }
        }
    }

    #[test]
    fn only_nonempty_comparisons_and_multiple_candidates_cost_rounds() {
        let backend = ShamirBackend::new_seeded(3, 21).unwrap();
        let mut dealer = backend.dealer();
        let empty = SharedText::share(&mut dealer, "", 0).unwrap();
        let full = SharedText::share(&mut dealer, "ab", 2).unwrap();
        for find in [starts_with, equals, contains, ends_with] {
            for (text, pattern, answer, rounds) in [
                (&empty, "", true, 0),
                (&empty, "a", false, 0),
                (&full, "abc", false, 0),
                (&full, "ab", true, 2),
            ] {
                let found = find(&backend, std::slice::from_ref(text), pattern).unwrap();
                assert_eq!(answers(&backend, &found), [answer]);
                assert_eq!(found.cost.total_rounds().unwrap(), rounds);
            }
        }
        for find in [starts_with, contains, ends_with] {
            let found = find(&backend, std::slice::from_ref(&full), "").unwrap();
            assert_eq!(answers(&backend, &found), [true]);
            assert_eq!(found.cost.total_rounds().unwrap(), 0);
        }
        // Equality still compares the padding when the public pattern is empty.
        let found = equals(&backend, &[full], "").unwrap();
        assert_eq!(answers(&backend, &found), [false]);
        assert_eq!(found.cost.total_rounds().unwrap(), 2);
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
        for find in [starts_with, equals, contains, ends_with] {
            assert!(find(&backend, std::slice::from_ref(&text), "a").is_err());
        }
    }
}
