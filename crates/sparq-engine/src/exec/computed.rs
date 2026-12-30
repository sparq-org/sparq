//! ORDER BY can evaluate a stable expression before sorting. A grouped fold can also accept
//! boolean results, but each argument must depend on its own row alone.
use super::*;
use spargebra::algebra::Function;

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Key,
    KeyInput,
    Aggregate,
}

/// Only the result of the outer call needs a sort key. Every nested call must still be
/// repeatable, including calls in branches that a particular row might skip.
fn supported(function: &Function, arity: usize, usage: Use) -> bool {
    use Function as F;
    match function {
        F::Str
        | F::Lang
        | F::Datatype
        | F::StrLen
        | F::UCase
        | F::LCase
        | F::SubStr
        | F::Concat
        | F::StrBefore
        | F::StrAfter
        | F::Abs
        | F::Ceil
        | F::Floor
        | F::Round
        | F::Year
        | F::Month
        | F::Day
        | F::Hours
        | F::Minutes
        | F::Seconds => true,
        F::EncodeForUri => usage != Use::Aggregate,
        #[cfg(not(target_os = "zkvm"))]
        F::Now => usage != Use::Aggregate && query_now::snapshot().is_some(),
        #[cfg(feature = "regex")]
        F::Replace => true,
        #[cfg(feature = "regex")]
        F::Regex => usage != Use::Key,
        F::Contains
        | F::StrStarts
        | F::StrEnds
        | F::LangMatches
        | F::IsIri
        | F::IsBlank
        | F::IsLiteral
        | F::IsNumeric => usage != Use::Key,
        // Only unary constructors take precedence over a registered function of the same name.
        F::Custom(name) if arity == 1 => XsdCast::from_iri(name.as_ref())
            .is_some_and(|cast| usage != Use::Key || cast != XsdCast::Boolean),
        _ => false,
    }
}

pub(super) fn order_key(e: &CompiledExpr) -> bool {
    fn input(e: &CompiledExpr) -> bool {
        check(e, Use::KeyInput)
    }
    fn check(e: &CompiledExpr, usage: Use) -> bool {
        use CompiledExpr::*;
        match e {
            Add(a, b) | Subtract(a, b) | Multiply(a, b) | Divide(a, b) => input(a) && input(b),
            UnaryPlus(a) | UnaryMinus(a) => input(a),
            FunctionCall(f, args) => supported(f, args.len(), usage) && args.iter().all(input),
            Exists(_) => false,
            _ if usage == Use::Key => false,
            Var(_) | BoundCol(_) | NamedNode(_) | Literal(..) | Captured(_) | CapturedBound => true,
            #[cfg(feature = "id-filter-fastpath")]
            IdEqNonLit(..) => true,
            Not(a) => input(a),
            Or(a, b)
            | And(a, b)
            | Equal(a, b)
            | SameTerm(a, b)
            | Greater(a, b)
            | GreaterOrEqual(a, b)
            | Less(a, b)
            | LessOrEqual(a, b) => input(a) && input(b),
            If(a, b, c) => input(a) && input(b) && input(c),
            In(a, list) => input(a) && list.iter().all(input),
            Coalesce(list) => list.iter().all(input),
        }
    }
    check(e, Use::Key)
}

#[cfg(not(feature = "vectorized"))]
pub(super) fn aggregate_argument(e: &Expression) -> bool {
    struct RowOnly;
    impl crate::algebra_walk::Visitor for RowOnly {
        fn expression(&mut self, e: &Expression) -> bool {
            match e {
                Expression::Exists(_) => false,
                Expression::FunctionCall(f, args) => supported(f, args.len(), Use::Aggregate),
                _ => true,
            }
        }
    }
    crate::algebra_walk::all_expr(e, &mut RowOnly)
}

/// Limit the number of values made between budget checks, even for one large group.
pub(super) const BLOCK: usize = 2048;

/// The caller keeps at most one block of results pending. Indexed collection preserves row
/// order, and every worker sees the query's limits and pinned instant.
#[cfg(feature = "parallel")]
pub(super) fn parallel_block<T: Send, V: Send>(
    block: impl rayon::iter::IntoParallelIterator<Item = T, Iter: rayon::iter::IndexedParallelIterator>,
    eval: impl Fn(T) -> Result<V, String> + Sync,
) -> Result<Vec<V>, String> {
    use rayon::prelude::*;
    let state = WorkerState::capture();
    let values = block
        .into_par_iter()
        .map_init(|| state.enter(), |_, row| eval(row))
        .collect();
    state.finish(values)
}

/// Present each result once in row order. The consumer updates the bytes it retains and may
/// stop before accepting a value with no key. A worker batch is live alongside earlier results
/// until its values pass to the consumer, so account for both before starting another batch.
/// Each row counts as `cost` rows against the limits. `strings` counts the pending values; the
/// consumer counts what it retains.
pub(super) fn evaluate<'a, T: Sync>(
    rows: &[T],
    cost: usize,
    eval: impl Fn(&T) -> Result<borrowed::Computed<'a>, String> + Sync,
    strings: &computed_strings::ComputedStrings,
    live: &mut Option<usize>,
    mut accept: impl FnMut(borrowed::Computed<'a>, &mut Option<usize>) -> Result<bool, String>,
) -> Result<bool, String> {
    #[cfg(not(feature = "parallel"))]
    let _ = strings;
    let eval = |row: &T| {
        budget::check_rows(cost)?;
        eval(row)
    };
    budget::check(0)?;
    for block in rows.chunks(BLOCK) {
        #[cfg(feature = "parallel")]
        if rows.len() >= PAR_THRESHOLD {
            let values = parallel_block(block, |row| {
                let value = eval(row)?;
                strings.hold_bytes(value.counted_bytes())?;
                Ok(value)
            })?;
            let mut pending = 0;
            if let Some(bytes) = *live {
                pending = std::mem::size_of_val(values.as_slice());
                pending += values
                    .iter()
                    .map(borrowed::Computed::heap_bytes)
                    .sum::<usize>();
                budget::charge_scratch(bytes.saturating_add(pending));
                budget::check(0)?;
            }
            for value in values {
                if live.is_some() {
                    pending -= value.heap_bytes();
                }
                strings.release(value.counted_bytes());
                if !accept(value, live)? {
                    return Ok(false);
                }
                if let Some(bytes) = *live {
                    budget::charge_scratch(bytes.saturating_add(pending));
                }
            }
            budget::check(0)?;
            continue;
        }
        for row in block {
            if !accept(eval(row)?, live)? {
                return Ok(false);
            }
        }
        if let Some(bytes) = *live {
            budget::charge_scratch(bytes);
        }
        budget::check(0)?;
    }
    Ok(true)
}
