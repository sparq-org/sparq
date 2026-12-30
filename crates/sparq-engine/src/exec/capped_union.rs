//! LIMIT and ASK over a join with a UNION.
//!
//! `P . { A } UNION { B }` has the solutions of `P . A` and those of `P . B`. Each of these
//! joins can stop at the first solutions, and often the first one has enough. If a few rows
//! of each do not lead there, the caller evaluates `P` and the UNION once.

use super::*;

#[cfg(test)]
thread_local! {
    pub(crate) static DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How often the first rows were enough, or not.
    pub(super) static ENOUGH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SHORT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Run `f` without this shortcut, to see what follows if it gives up.
#[cfg(test)]
pub(crate) fn without<T>(f: impl FnOnce() -> T) -> T {
    let before = DISABLED.replace(true);
    let result = f();
    DISABLED.set(before);
    result
}

/// A pattern with more alternatives repeats too much work if none has solutions.
const MOST_ARMS: usize = 8;

/// Above this, a repeated part of the pattern costs more than it may save.
const LARGEST_CAP: usize = 8192;
/// The longest scan of a step. Other steps look up single keys.
const LONGEST_SCAN: usize = 65_536;

/// The first `cap` solutions of `p`, or all of them if there are fewer. `None` if `p` has no
/// UNION, has parts that are not evaluated by a chain of joins, or if a bounded number of
/// rows did not lead to enough solutions.
pub(super) fn try_arms(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    cap: usize,
) -> Result<Option<Bindings>, String> {
    if cap > LARGEST_CAP
        || !count(p).is_some_and(|n| (2..=MOST_ARMS).contains(&n))
        || budget::evaluation_capacity_active()
        || budget::keep_ordinary_plan()
    {
        return Ok(None);
    }
    #[cfg(test)]
    if DISABLED.get() {
        return Ok(None);
    }
    let arms = arms(p);
    if !arms.iter().all(is_conjunctive) {
        return Ok(None);
    }
    let mut all = Bindings::unsorted(in_scope_vars(p), Vec::new());
    let mut complete = true;
    let bytes = budget::byte_savepoint();
    for arm in &arms {
        let (mut patterns, mut filters) = (Vec::new(), Vec::new());
        flatten_conjunction(arm, &mut patterns, &mut filters);
        if patterns.is_empty()
            || !bgp_uses_binary(&patterns)
            || !extract_quoted_constraints(&patterns).1.is_empty()
        {
            return Ok(None);
        }
        let prepared = prepare_bgp(graph, &patterns)?;
        let wanted = cap - all.rows.len();
        let (b, done) = capped_chain(
            graph,
            local,
            &patterns,
            &filters,
            wanted,
            prepared,
            ChainUse::FirstRows(LONGEST_SCAN),
        )?;
        complete &= done;
        all = union_bindings(all, b);
        if all.rows.len() >= cap {
            complete = true;
            break;
        }
    }
    #[cfg(test)]
    (if complete { &ENOUGH } else { &SHORT }).with(|n| n.set(n.get() + 1));
    if !complete {
        budget::restore_bytes(bytes);
        return Ok(None);
    }
    Ok(Some(all))
}

fn count(p: &GraphPattern) -> Option<usize> {
    match p {
        GraphPattern::Bgp { .. } => Some(1),
        GraphPattern::Filter { inner, .. } => count(inner),
        GraphPattern::Join { left, right } => count(left)?.checked_mul(count(right)?),
        GraphPattern::Union { left, right } => count(left)?.checked_add(count(right)?),
        _ => None,
    }
}

fn arms(p: &GraphPattern) -> Vec<GraphPattern> {
    match p {
        GraphPattern::Filter { expr, inner } => arms(inner)
            .into_iter()
            .map(|inner| GraphPattern::Filter {
                expr: expr.clone(),
                inner: Box::new(inner),
            })
            .collect(),
        GraphPattern::Join { left, right } => {
            let right = arms(right);
            arms(left)
                .iter()
                .flat_map(|l| {
                    right.iter().map(|r| GraphPattern::Join {
                        left: Box::new(l.clone()),
                        right: Box::new(r.clone()),
                    })
                })
                .collect()
        }
        GraphPattern::Union { left, right } => {
            let mut all = arms(left);
            all.append(&mut arms(right));
            all
        }
        _ => vec![p.clone()],
    }
}
