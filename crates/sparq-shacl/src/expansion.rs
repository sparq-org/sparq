//! Limits for parsing paths and node expressions into trees. A graph can
//! refer to one node from many places, and each place gets its own copy.
use crate::view::GraphView;
use std::cell::Cell;

/// The deepest nesting of a path or node expression.
pub(crate) const MAX_DEPTH: usize = 64;

/// Copies allowed beyond one for each triple in the graph.
const EXTRA: usize = 100_000;

thread_local! {
    static REMAINING: Cell<Option<usize>> = const { Cell::new(None) };
    static EXCEEDED: Cell<bool> = const { Cell::new(false) };
}

/// Notes that an expression was left out because of a limit.
pub(crate) fn exceed() {
    EXCEEDED.with(|e| e.set(true));
}

/// Whether an expression was left out since the last call.
pub(crate) fn take_exceeded() -> bool {
    EXCEEDED.with(|e| e.replace(false))
}

/// Runs `f` with one allowance for all the expressions it parses from `g`.
/// A nested call shares the allowance of the outer one.
pub(crate) fn shared<T>(g: &GraphView, f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            REMAINING.with(|r| r.set(None));
        }
    }
    if REMAINING.with(Cell::get).is_some() {
        return f();
    }
    REMAINING.with(|r| r.set(Some(g.graph().len().saturating_add(EXTRA))));
    let _reset = Reset;
    f()
}

/// Adds `parts` to `used`, a count with an allowance of its own, or returns false when that
/// would exceed it.
pub(crate) fn count(used: &mut usize, parts: usize, g: &GraphView) -> bool {
    let total = used.saturating_add(parts);
    let fits = total <= g.graph().len().saturating_add(EXTRA);
    if fits {
        *used = total;
    } else {
        exceed();
    }
    fits
}

/// Takes `parts` from the allowance, or returns false when it is used up.
pub(crate) fn take(parts: usize) -> bool {
    REMAINING.with(|r| {
        let left = r.get().and_then(|left| left.checked_sub(parts));
        r.set(r.get().map(|_| left.unwrap_or(0)));
        if left.is_none() {
            exceed();
        }
        left.is_some()
    })
}
