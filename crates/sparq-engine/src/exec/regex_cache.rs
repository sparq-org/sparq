use std::cell::RefCell;
use std::rc::Rc;

/// Hard cap on memo entries; on overflow the memo is CLEARED, so a pathological
/// dynamic-pattern workload degrades to the old compile-per-row behaviour,
/// never to unbounded memory. Lookup is a linear scan — with ≤ CAP entries and
/// the typical one-or-two distinct patterns per query, that is an
/// allocation-free string compare, cheaper than hashing an owned key.
const CAP: usize = 64;
/// The memo outlives the query, so the entries that queries compute or read from the data
/// hold at most about this much on a thread. Patterns written in a query don't count: each
/// has to stay for the next row, and there are at most [`CAP`].
const HELD: usize = 64 << 20;
/// An everyday pattern fits in this: `\w` is Unicode, so an e-mail pattern takes hundreds of KiB.
const USUAL_PROGRAM: usize = 1 << 20;
/// The regex crate's own limit on a compiled program.
const MAX_PROGRAM: usize = 10 << 20;
/// Each flag at most once.
const WRITTEN_FLAGS: usize = 5;

struct Entry {
    pattern: String,
    flags: String,
    re: Option<Rc<regex::Regex>>,
    /// Counts towards [`HELD`]; 0 for a written pattern.
    held: usize,
}

thread_local! {
    static MEMO: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

// Compiles actually performed on this thread (memo misses) — the compile-once
// counter tests assert on deltas of this.
#[cfg(test)]
thread_local! {
    static COMPILES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn compile_count() -> u64 {
    COMPILES.with(std::cell::Cell::get)
}

/// The number of entries, and what they count towards [`HELD`].
#[cfg(test)]
pub(super) fn entries() -> (usize, usize) {
    MEMO.with_borrow(|m| (m.len(), m.iter().map(|e| e.held).sum()))
}

/// The compiled regex for `(pattern, flags)`, or `None` for an invalid
/// pattern/flag — both memoised. Also `None` once the query must stop, which the next look at its
/// limits reports. `written`: the pattern is a constant of the query text.
pub(super) fn get(pattern: &str, flags: &str, written: bool) -> Option<Rc<regex::Regex>> {
    MEMO.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(e) = m.iter().find(|e| e.pattern == pattern && e.flags == flags) {
            return e.re.clone();
        }
        // A short pattern can take long to compile, and a query can build one for every row.
        if super::budget::stop_after(super::budget::ROWS_PER_CHECK) {
            return None;
        }
        #[cfg(test)]
        COMPILES.with(|c| c.set(c.get() + 1));
        let exempt = written && flags.len() <= WRITTEN_FLAGS;
        let mut program = if exempt { MAX_PROGRAM } else { USUAL_PROGRAM };
        let mut re = super::build_regex(pattern, flags, program);
        // Only a program above the usual limit is built a second time.
        if matches!(re, Err(true)) && !exempt {
            program = MAX_PROGRAM;
            re = super::build_regex(pattern, flags, program);
        }
        let re = re.ok().map(Rc::new);
        let held = if exempt { 0 } else { program + pattern.len() + flags.len() };
        let mut total = held + m.iter().map(|e| e.held).sum::<usize>();
        if total > HELD {
            m.retain(|e| {
                let drop = total > HELD && e.held > 0;
                total -= if drop { e.held } else { 0 };
                !drop
            });
        }
        if m.len() >= CAP {
            m.clear();
        }
        m.push(Entry { pattern: pattern.to_string(), flags: flags.to_string(), re: re.clone(), held });
        re
    })
}

/// Whether a pattern only searches for its own text. The browser build searches
/// for it directly, because its regex library has no fast way for that.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn is_plain_text(pattern: &str, flags: &str) -> bool {
    flags.is_empty()
        && !pattern.contains([
            '\\', '.', '+', '*', '?', '(', ')', '|', '[', ']', '{', '}', '^', '$',
        ])
}
