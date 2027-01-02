//! Bounds on the strings a query computes, enforced before they are allocated.
//!
//! A few bytes of query text can ask for an unbounded string (a chain of
//! `CONCAT(?x, ?x)`, `REPLACE(?x, "x", ?x)`, a `GROUP_CONCAT` over a large group), and a
//! failed allocation aborts the process. So two limits apply to every evaluation, also
//! without a [`crate::QueryBudget`]:
//!
//! * one computed string holds at most [`MAX_STRING_BYTES`];
//! * the computed strings alive at one time hold at most [`MAX_HELD_BYTES`]. The first
//!   [`FREE_BYTES`] of each string are not counted: a column of names, labels or IRIs is
//!   never refused, whatever its length.
//!
//! The counter is shared with Rayon workers, so strings up to [`SMALL_BYTES`] do not touch it
//! one by one. The vocabulary counts them when it interns them, which is serial, and an
//! operator that keeps many of them adds them in batches or per row.
//!
//! An explicit `max_bytes` replaces both, so an operator can raise or lower them.
//! Crossing one is the whole-query `max-bytes` failure, never an unbound value.

use super::{budget, is_local, FxHashMap, Id, Literal, NamedOrBlankNode, Term, Value, LOCAL_BASE};
use std::cell::Cell;
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Default bound on one computed string.
pub(super) const MAX_STRING_BYTES: usize = 64 << 20;
/// Default bound on the computed strings held at once, beyond [`FREE_BYTES`] each.
pub(super) const MAX_HELD_BYTES: usize = 1 << 30;
/// Default bound on a regular expression that is not written in the query as a constant.
/// Parsing one takes up to some thousand times its length, before the regex crate's own
/// limit on the compiled program applies.
#[cfg(feature = "regex")]
pub(super) const MAX_PATTERN_BYTES: usize = 16 << 10;
/// The part of every computed string that [`MAX_HELD_BYTES`] does not count. It is less than
/// what a vocabulary entry takes besides its string.
const FREE_BYTES: usize = 128;
/// A string up to this size is not counted by itself on a worker's hot path.
const SMALL_BYTES: usize = 1 << 10;
/// A quick evaluation may build a string up to this size without counting it, because the
/// string lives no longer than the evaluation. Longer ones take the general path.
#[cfg(not(target_arch = "wasm32"))]
const TRANSIENT_BYTES: usize = 64 << 10;
/// How much a [`Held`] gathers in small strings before it counts them.
const SMALL_BATCH: usize = 64 << 10;

/// The string bounds of one evaluation, shared by reference with its Rayon workers.
pub(super) struct ComputedStrings {
    max_string: usize,
    max_held: usize,
    held: AtomicUsize,
    /// The counted bytes of each computed term in the vocabulary, by its position; 0 for a
    /// short term, and for a stored one that only passes through the vocabulary (from another
    /// graph). It ends at the last term that is not 0.
    long: Vec<usize>,
}

impl Default for ComputedStrings {
    fn default() -> Self {
        Self::new(None)
    }
}

/// The bounds on one string and on all that are held.
fn bounds(max_bytes: Option<usize>) -> (usize, usize) {
    let bounds = max_bytes.map(|max| (max, max));
    #[cfg(test)]
    let bounds = tests::TEST_BOUNDS.get().or(bounds);
    bounds.unwrap_or((MAX_STRING_BYTES, MAX_HELD_BYTES))
}

/// Safe to compute or discard regardless of how many rows an operator sees.
/// The caller has already ruled out an explicit byte budget.
pub(super) fn unconditionally_small(bytes: usize) -> bool {
    bytes <= bounds(None).0 && counted(bytes) == 0
}

/// Whether a quick evaluation may build a string of `bytes` bytes.
#[cfg(not(target_arch = "wasm32"))]
#[inline]
pub(super) fn transient(bytes: usize) -> bool {
    bytes <= TRANSIENT_BYTES && bytes <= bounds(budget::max_bytes()).0
}

impl ComputedStrings {
    pub(super) fn new(max_bytes: Option<usize>) -> Self {
        let (max_string, max_held) = bounds(max_bytes);
        Self {
            max_string,
            max_held,
            held: AtomicUsize::new(0),
            long: Vec::new(),
        }
    }

    /// The bounds for a nested vocabulary, which lives while this one still holds its strings.
    pub(super) fn nested(&self) -> Self {
        Self {
            held: AtomicUsize::new(self.held()),
            long: Vec::new(),
            ..*self
        }
    }

    fn held(&self) -> usize {
        self.held.load(Relaxed)
    }

    /// Refuses a string of `bytes` bytes. Call it before allocating the string.
    #[inline]
    pub(super) fn check_len(&self, bytes: usize) -> Result<(), String> {
        if !self.fits(bytes) {
            return Err(budget::refuse_string());
        }
        Ok(())
    }

    /// Whether a string of `bytes` bytes is allowed, without recording a refusal.
    #[inline]
    pub(super) fn fits(&self, bytes: usize) -> bool {
        bytes <= self.max_string
    }

    /// Refuses a computed regular expression of `bytes` bytes. Call it before compiling.
    /// A raised `max_bytes` raises this bound in proportion, a lowered one leaves it: the
    /// pattern is itself a computed string.
    #[cfg(feature = "regex")]
    #[inline]
    pub(super) fn check_pattern(&self, bytes: usize) -> Result<(), String> {
        const SHARE: usize = MAX_HELD_BYTES / MAX_PATTERN_BYTES;
        if bytes > MAX_PATTERN_BYTES && bytes > self.max_held / SHARE {
            return Err(budget::refuse_string());
        }
        Ok(())
    }

    /// Refuses once more is held than allowed.
    #[inline]
    pub(super) fn check_held(&self) -> Result<(), String> {
        if self.held() > self.max_held {
            return Err(budget::refuse_string());
        }
        Ok(())
    }

    /// Whether one plan for all `rows` may copy their terms, where a plan for each row
    /// shares them. Not for a few very long strings, nor if the copies could exceed the bound.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn can_copy(&self, rows: usize) -> bool {
        const EACH: usize = 4 << 10;
        self.held() <= rows.saturating_mul(EACH).min(self.max_held / 2)
    }

    /// Counts a term that an operator keeps until it interns a batch of them, if it is not
    /// small.
    #[cfg(feature = "parallel")]
    #[inline]
    pub(super) fn hold(&self, term: &Term) -> Result<(), String> {
        self.add(counted_alone(term_bytes(term)))
    }

    /// [`Self::hold`] for a loop that reports its own failure.
    #[cfg(all(feature = "parallel", not(any(target_arch = "wasm32", feature = "vectorized"))))]
    #[inline]
    pub(super) fn try_hold(&self, term: &Term) -> bool {
        let bytes = counted_alone(term_bytes(term));
        bytes == 0 || self.held.fetch_add(bytes, Relaxed).saturating_add(bytes) <= self.max_held
    }

    /// Counts `bytes` counted bytes that an operator keeps until it calls [`Self::reset`].
    #[inline]
    pub(super) fn hold_bytes(&self, bytes: usize) -> Result<(), String> {
        self.add(bytes)
    }

    /// Ends one [`Self::hold_bytes`].
    #[cfg(all(not(target_arch = "wasm32"), any(feature = "parallel", not(feature = "vectorized"))))]
    #[inline]
    pub(super) fn release(&self, bytes: usize) {
        if bytes != 0 {
            self.held.fetch_sub(bytes, Relaxed);
        }
    }

    /// Counts a copy of the term `id` of another vocabulary of this query.
    #[inline]
    pub(super) fn hold_id_of(&self, other: &Self, id: Id) -> Result<(), String> {
        self.add(other.long_bytes(id))
    }

    #[inline]
    fn add(&self, bytes: usize) -> Result<(), String> {
        if bytes != 0 && self.held.fetch_add(bytes, Relaxed).saturating_add(bytes) > self.max_held {
            return Err(budget::refuse_string());
        }
        Ok(())
    }

    /// The count to restore with [`Self::reset`] when an operator drops what it held.
    pub(super) fn mark(&self) -> usize {
        self.held()
    }

    pub(super) fn reset(&self, mark: usize) {
        self.held.store(mark, Relaxed);
    }

    /// Counts a computed term interned as `id`, which the vocabulary stores twice.
    #[inline]
    pub(super) fn retain(&mut self, id: Id, term: &Term) {
        let bytes = counted(term_bytes(term));
        if bytes != 0 {
            let held = self.held.get_mut();
            *held = held.saturating_add(bytes.saturating_mul(2));
            let at = (id - LOCAL_BASE) as usize;
            self.long.resize(at, 0);
            self.long.push(bytes);
        }
    }

    /// Reverses [`Self::retain`] for the terms from position `mark`.
    #[cfg(any(not(target_arch = "wasm32"), feature = "service", feature = "service-local"))]
    pub(super) fn forget_from(&mut self, mark: usize) {
        let bytes: usize = self.long.drain(mark.min(self.long.len())..).sum();
        let held = self.held.get_mut();
        *held = held.saturating_sub(bytes.saturating_mul(2));
    }

    /// The counted bytes of the term `id`, 0 unless it is a computed one.
    #[inline]
    pub(super) fn long_bytes(&self, id: Id) -> usize {
        if !is_local(id) {
            return 0;
        }
        self.long.get((id - LOCAL_BASE) as usize).copied().unwrap_or(0)
    }

    /// Refuses a result that would copy long computed terms beyond the bound, before any
    /// of it is built.
    pub(super) fn check_output<'r>(
        &self,
        rows: impl Iterator<Item = &'r [Id]>,
        columns: &[Option<usize>],
    ) -> Result<(), String> {
        if self.long.is_empty() {
            return Ok(());
        }
        let mut bytes = self.held();
        for row in rows {
            for column in columns.iter().flatten() {
                bytes = bytes.saturating_add(self.long_bytes(row[*column]));
            }
            if bytes > self.max_held {
                return Err(budget::refuse_string());
            }
        }
        Ok(())
    }

    /// A count that is released when the returned guard is dropped.
    pub(super) fn scoped(&self) -> Held<'_> {
        Held { strings: self, bytes: Cell::new(0), small: Cell::new(0) }
    }

}

/// Bounds the strings that a graph template copies into its result: a short template can
/// name one long string many times, or repeat a long constant for every solution.
pub(crate) struct TemplateBytes {
    max: usize,
    bytes: usize,
}

impl TemplateBytes {
    pub(crate) fn new() -> Self {
        Self { max: ComputedStrings::new(budget::max_bytes()).max_held, bytes: 0 }
    }

    /// Counts one new triple: the counted bytes of its constants, and terms it copies again.
    #[inline]
    pub(crate) fn add<'t>(
        &mut self,
        constants: usize,
        terms: impl Iterator<Item = &'t Term>,
    ) -> Result<(), String> {
        let terms: usize = terms.map(|term| counted(term_bytes(term))).sum();
        self.bytes = self.bytes.saturating_add(constants).saturating_add(terms);
        if self.bytes > self.max {
            return Err(budget::refuse_string());
        }
        Ok(())
    }
}

/// The distinct items among those a caller keeps in a vector, found by their positions, so
/// that no item is copied. It is a chained hash table over the vector.
#[derive(Default)]
pub(crate) struct Positions {
    /// The newest position with a given hash.
    newest: FxHashMap<u64, usize>,
    /// For each position the next older one with the same hash, or `usize::MAX`.
    older: Vec<usize>,
}

impl Positions {
    /// Whether an item with this hash is new. If so, the caller must append it to its vector.
    pub(crate) fn insert(&mut self, hash: u64, equals: impl Fn(usize) -> bool) -> bool {
        let position = self.older.len();
        match self.newest.entry(hash) {
            Entry::Vacant(slot) => {
                slot.insert(position);
                self.older.push(usize::MAX);
            }
            Entry::Occupied(mut slot) => {
                let mut at = *slot.get();
                while at != usize::MAX {
                    if equals(at) {
                        return false;
                    }
                    at = self.older[at];
                }
                self.older.push(slot.insert(position));
            }
        }
        true
    }
}

/// Strings held by one expression or one group, see [`ComputedStrings::scoped`].
pub(super) struct Held<'a> {
    strings: &'a ComputedStrings,
    /// What the shared counter includes for this guard.
    bytes: Cell<usize>,
    /// Counted bytes of small strings that it does not include yet.
    small: Cell<usize>,
}

impl Held<'_> {
    #[inline]
    pub(super) fn add_value(&self, value: &Value) -> Result<(), String> {
        match value {
            // The common case of the hot path: a string within the free part.
            Value::Term(Term::Literal(l)) if literal_bytes(l) <= FREE_BYTES => Ok(()),
            Value::Term(term) => self.add_term(term),
            _ => Ok(()),
        }
    }

    /// [`Self::add_value`] for an argument on its way to the function.
    #[inline(never)]
    pub(super) fn keep(&self, argument: Result<Value, String>) -> Result<Value, String> {
        if let Ok(value) = &argument {
            self.add_value(value)?;
        }
        argument
    }

    #[inline(never)]
    fn add_term(&self, term: &Term) -> Result<(), String> {
        self.add(counted(term_bytes(term)))
    }

    #[inline]
    pub(super) fn add_id(&self, id: Id) -> Result<(), String> {
        self.add(self.strings.long_bytes(id))
    }

    /// Counts a buffer that has grown to `len` bytes, the only thing this guard holds.
    #[inline]
    pub(super) fn grow_to(&self, len: usize) -> Result<(), String> {
        if len <= SMALL_BYTES {
            return Ok(());
        }
        self.add_now(counted(len).saturating_sub(self.bytes.get()))
    }

    /// Counts `bytes` counted bytes.
    #[inline]
    pub(super) fn add(&self, mut bytes: usize) -> Result<(), String> {
        if bytes <= SMALL_BYTES {
            bytes += self.small.get();
            if bytes < SMALL_BATCH {
                self.small.set(bytes);
                return Ok(());
            }
            self.small.set(0);
        }
        self.add_now(bytes)
    }

    fn add_now(&self, bytes: usize) -> Result<(), String> {
        self.bytes.set(self.bytes.get().saturating_add(bytes));
        self.strings.add(bytes)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if self.bytes.get() != 0 {
            self.strings.held.fetch_sub(self.bytes.get(), Relaxed);
        }
    }
}

/// The counted part of a string of `bytes` bytes that may be small.
#[cfg(feature = "parallel")]
#[inline]
fn counted_alone(bytes: usize) -> usize {
    if bytes <= SMALL_BYTES { 0 } else { counted(bytes) }
}

/// The counted part of a string of `bytes` bytes.
#[inline]
pub(crate) fn counted(bytes: usize) -> usize {
    bytes.saturating_sub(FREE_BYTES)
}

#[inline]
pub(crate) fn literal_bytes(l: &Literal) -> usize {
    l.value().len() + l.datatype().as_str().len() + l.language().map_or(0, str::len)
}

/// Whether a term is long enough to share rather than copy.
pub(super) fn is_long(term: &Term) -> bool {
    term_bytes(term) > SMALL_BYTES
}

/// The string bytes of a term.
#[inline]
pub(super) fn term_bytes(term: &Term) -> usize {
    match term {
        Term::NamedNode(n) => n.as_str().len(),
        Term::BlankNode(b) => b.as_str().len(),
        Term::Literal(l) => literal_bytes(l),
        Term::Triple(t) => {
            let subject = match &t.subject {
                NamedOrBlankNode::NamedNode(n) => n.as_str().len(),
                NamedOrBlankNode::BlankNode(b) => b.as_str().len(),
            };
            subject + t.predicate.as_str().len() + term_bytes(&t.object)
        }
    }
}

/// The counted part of a computed value.
#[inline]
pub(super) fn counted_value(value: &Value) -> usize {
    counted(value_bytes(value))
}

/// The string bytes of a value.
#[inline]
pub(super) fn value_bytes(value: &Value) -> usize {
    match value {
        Value::Term(term) => term_bytes(term),
        _ => 0, // numbers and booleans are stored inline
    }
}

/// Refuses UCASE and LCASE before allocating. A case mapping at most triples a
/// character's UTF-8 length, so only a string near the bound is measured exactly.
#[inline]
pub(super) fn check_case<I: Iterator<Item = char>>(
    strings: &ComputedStrings,
    s: &str,
    each: impl Fn(char) -> I,
) -> Result<(), String> {
    if strings.fits(s.len().saturating_mul(3)) {
        return Ok(());
    }
    strings.check_len(s.chars().flat_map(each).map(char::len_utf8).sum())
}

/// Gives back what a long string over-allocated while growing: its length is what counts.
#[inline]
pub(super) fn compact(mut s: String) -> String {
    if s.capacity() - s.len() > SMALL_BYTES {
        s.shrink_to_fit();
    }
    s
}

/// Refuses ENCODE_FOR_URI before allocating: an escaped byte takes three.
#[inline]
pub(super) fn check_encode_for_uri(strings: &ComputedStrings, s: &str) -> Result<(), String> {
    if strings.fits(s.len().saturating_mul(3)) {
        return Ok(());
    }
    // The bytes `percent::encode` passes through.
    let kept = s
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
        .count();
    strings.check_len(kept + (s.len() - kept).saturating_mul(3))
}

/// The regex crate replaces in a text up to this size on its own. In a longer one the query's
/// limits are looked at between the matches.
#[cfg(feature = "regex")]
const QUICK_REPLACE_BYTES: usize = 1 << 20;

/// REPLACE, refused before the result outgrows the bound.
///
/// There is at most one match per position, plus one, and matches do not overlap, so
/// each `$` reference expands to at most `text` over the whole call. When that worst case
/// fits, the regex crate does the replacement in a text of ordinary length; otherwise each
/// piece is sized first.
#[cfg(feature = "regex")]
pub(super) fn replace_all(
    strings: &ComputedStrings,
    re: &regex::Regex,
    text: &str,
    replacement: &str,
) -> Result<String, String> {
    let references = replacement.bytes().filter(|&b| b == b'$').count();
    let worst = (text.len().saturating_add(1))
        .saturating_mul(replacement.len())
        .saturating_add(references.saturating_add(1).saturating_mul(text.len()));
    let fits = strings.fits(worst);
    if fits && text.len() <= QUICK_REPLACE_BYTES {
        return Ok(re.replace_all(text, replacement).into_owned());
    }
    let mut out = String::with_capacity(if fits { text.len() } else { 0 });
    let push = |piece: &str, out: &mut String| {
        budget::check_text(piece.len())?;
        strings.check_len(out.len().saturating_add(piece.len()))?;
        out.push_str(piece);
        Ok::<_, String>(())
    };
    let mut end = 0;
    if references == 0 {
        for found in re.find_iter(text) {
            budget::check_row()?;
            push(&text[end..found.start()], &mut out)?;
            push(replacement, &mut out)?;
            end = found.end();
        }
    } else {
        let mut expanded = String::new();
        for captures in re.captures_iter(text) {
            budget::check_row()?;
            let Some(found) = captures.get(0) else { continue };
            push(&text[end..found.start()], &mut out)?;
            // One reference expands to at most the match, so `expanded` stays small.
            for piece in reference_pieces(replacement) {
                expanded.clear();
                captures.expand(piece, &mut expanded);
                push(&expanded, &mut out)?;
            }
            end = found.end();
        }
    }
    push(&text[end..], &mut out)?;
    Ok(out)
}

/// Splits a replacement so that each piece holds at most one `$` reference and expands to
/// the same text as it does in place: `$$` and `${name}` are never cut.
#[cfg(feature = "regex")]
fn reference_pieces(replacement: &str) -> impl Iterator<Item = &str> {
    let mut rest = replacement;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        // The reference starts after any literal text; the piece ends at the next one.
        let from = match rest.find('$') {
            Some(at) => match rest.as_bytes().get(at + 1) {
                Some(b'$') => at + 2,
                Some(b'{') => rest[at..].find('}').map_or(at + 1, |close| at + close + 1),
                _ => at + 1,
            },
            None => rest.len(),
        };
        let cut = rest[from..].find('$').map_or(rest.len(), |next| from + next);
        let (piece, tail) = rest.split_at(cut);
        rest = tail;
        Some(piece)
    })
}

#[cfg(test)]
mod tests;
