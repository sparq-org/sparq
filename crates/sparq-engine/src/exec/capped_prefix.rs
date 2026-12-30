//! LIMIT and ASK above an operator that can drop rows: a FILTER, often with
//! EXISTS, or DISTINCT.
//!
//! No bound on the input of such an operator is safe. So it gets a prefix of
//! that input, and a FILTER one longer prefix if the first one shows how much is
//! needed. If neither suffices, the caller evaluates everything, and has lost the time
//! for a bounded number of rows.

use super::*;

#[cfg(test)]
thread_local! {
    /// The first prefix, and how often a prefix was enough or not.
    pub(super) static FIRST: std::cell::Cell<usize> = const { std::cell::Cell::new(FIRST_PREFIX) };
    pub(super) static ENOUGH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SHORT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One block of a join, see [`eval_bgp_binary_capped`].
const FIRST_PREFIX: usize = CAPPED_SEED_BLOCK;
const LONGEST_PREFIX: usize = 65_536;
/// Above this, a repeated input costs more than it may save.
const LARGEST_CAP: usize = 8192;

/// The operator `p` over `input` under the contract of [`try_capped`]. `apply`
/// is `p` for a table of its input.
pub(super) fn try_prefix(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    input: &GraphPattern,
    cap: usize,
    apply: impl Fn(&mut LocalVocab, &mut Bindings) -> Result<(), String>,
) -> Result<Option<Bindings>, String> {
    if cap > LARGEST_CAP
        || !restrict::allowed(local)
        || !restrict::repeatable(p)
        || budget::keep_ordinary_plan()
    {
        return Ok(None);
    }
    #[cfg(not(test))]
    let first = FIRST_PREFIX;
    #[cfg(test)]
    let first = FIRST.get();
    let mut len = first.max(cap.saturating_mul(2));
    while len <= LONGEST_PREFIX {
        let (mark, bytes) = (local.savepoint(), budget::byte_savepoint());
        let Some(mut b) = try_capped(graph, local, input, len, CapUse::Slice, None)? else {
            return Ok(None);
        };
        let read = b.rows.len();
        apply(local, &mut b)?;
        let found = b.rows.len();
        if read < len || found >= cap {
            #[cfg(test)]
            ENOUGH.set(ENOUGH.get() + 1);
            return Ok(Some(b));
        }
        #[cfg(test)]
        SHORT.set(SHORT.get() + 1);
        drop(b);
        local.rollback_to(mark);
        budget::restore_bytes(bytes);
        // Values that repeat in a prefix also repeat after it.
        let distinct = matches!(p, GraphPattern::Distinct { .. });
        if distinct || found == 0 || len > first.max(cap.saturating_mul(2)) {
            break;
        }
        // Twice as many as needed if the rest is like this prefix.
        len = (read / found + 1)
            .saturating_mul(cap)
            .saturating_mul(2)
            .max(len + 1);
    }
    Ok(None)
}

/// The first values of one variable of a triple pattern, found by skipping
/// through an index, or `None` for any other `input` of a DISTINCT.
pub(super) fn try_first_values(
    graph: &Graph,
    input: &GraphPattern,
    cap: usize,
) -> Result<Option<Bindings>, String> {
    let GraphPattern::Project { inner, variables } = input else {
        return Ok(None);
    };
    let ([v], GraphPattern::Bgp { patterns }) = (variables.as_slice(), inner.as_ref()) else {
        return Ok(None);
    };
    let [tp] = patterns.as_slice() else {
        return Ok(None);
    };
    if !distinct_pushdown::enabled()
        || has_intra_triple_repeated_var(tp)
        || has_quoted_triple_term(tp)
    {
        return Ok(None);
    }
    let found = single_pattern_distinct(graph, tp, v, &FxHashSet::default(), cap)?;
    Ok(found.map(|(ids, scanned)| {
        distinct_pushdown::record(ids.len(), scanned);
        let rows = ids.into_iter().map(|id| smallvec::smallvec![id]).collect();
        Bindings::unsorted(variables.clone(), rows)
    }))
}
