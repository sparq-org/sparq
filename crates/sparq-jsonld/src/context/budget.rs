//! A per-call bound on context-processing work. Each public entry point (`expand`,
//! `compact`, `compact_expanded`, `frame`, `frame_match`, `ActiveContext::process`) runs
//! under [`with_budget`];
//! context processing charges every term table it copies, every definition it creates and
//! every long IRI it builds,
//! including definitions loaded from remote contexts or later discarded by a `null`, and
//! fails with `context overflow` once the call's budget is spent. Nested entry points
//! share the outermost budget.
//!
//! It also bounds how deeply the recursive walks nest ([`nest`], [`nest_context`]), so a deeply nested
//! document or context fails with `context overflow` instead of exhausting the stack.

use std::cell::{Cell, RefCell};
use std::thread::LocalKey;

use crate::error::JsonLdError;

/// Most context-processing work units one call may spend.
#[cfg(not(test))]
pub(crate) const WORK_BUDGET: usize = 1 << 24;
#[cfg(test)]
pub(crate) const WORK_BUDGET: usize = 1 << 21;

/// The units of a term definition that is created, or read into an inverse context. That takes
/// well over ten times as long as a copy of one, which costs a quarter of a unit.
pub(crate) const DEFINITION: usize = 4;

thread_local! {
    static LEFT: Cell<Option<usize>> = const { Cell::new(None) };
    /// Whether [`spend_long`] has spent more than was left.
    static OVERSPENT: Cell<bool> = const { Cell::new(false) };
}

fn exceeded() -> JsonLdError {
    JsonLdError::limit(crate::error::CONTEXT_WORK)
}

/// Spends `n` units of the current call's budget (a no-op outside any entry point).
pub(crate) fn charge(n: usize) -> Result<(), JsonLdError> {
    check()?;
    LEFT.with(|left| match left.get() {
        Some(rem) if rem < n => Err(exceeded()),
        Some(rem) => {
            left.set(Some(rem - n));
            Ok(())
        }
        None => Ok(()),
    })
}

/// Spends the units of `times` copies of `bytes` bytes of text. Only long texts count: the
/// charge per term covers the others.
pub(crate) fn charge_text(bytes: usize, times: usize) -> Result<(), JsonLdError> {
    if bytes < 4096 {
        return Ok(());
    }
    charge((bytes / 64).saturating_mul(times))
}

/// The units of an IRI of `len` bytes that is built, or resolved against. Only long ones
/// count: a document can refer to one again and again in a few bytes each.
fn long(len: usize) -> usize {
    if len < 512 {
        0
    } else {
        len / 16
    }
}

/// Spends the units of a long IRI.
pub(crate) fn charge_long(len: usize) -> Result<(), JsonLdError> {
    charge(long(len))
}

/// Like [`charge_long`], for code that cannot fail: the next [`check`] or [`charge`] does.
pub(crate) fn spend_long(len: usize) {
    if long(len) > 0 && charge(long(len)).is_err() {
        OVERSPENT.set(true);
    }
}

/// Fails if [`spend_long`] has spent more than was left.
pub(crate) fn check() -> Result<(), JsonLdError> {
    if OVERSPENT.get() {
        return Err(exceeded());
    }
    Ok(())
}

/// Runs `f` with a fresh budget, unless one is already running on this thread.
pub(crate) fn with_budget<T>(f: impl FnOnce() -> T) -> T {
    with_fresh_budget(WORK_BUDGET, f)
}

fn with_fresh_budget<T>(budget: usize, f: impl FnOnce() -> T) -> T {
    struct Disarm;
    impl Drop for Disarm {
        fn drop(&mut self) {
            LEFT.with(|left| left.set(None));
            OVERSPENT.set(false);
        }
    }
    if LEFT.with(|left| left.get().is_some()) {
        return f();
    }
    LEFT.with(|left| left.set(Some(budget)));
    let _disarm = Disarm;
    f()
}

/// Give a conversion its own allowance, without replenishing an outer call's budget (a
/// document loader can itself call the processor).
pub(crate) fn with_work_limit<T>(limit: usize, f: impl FnOnce() -> T) -> T {
    struct Restore(usize, bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            LEFT.set(Some(remaining() + self.0));
            OVERSPENT.set(self.1);
        }
    }
    with_fresh_budget(limit, || {
        let left = remaining();
        let _restore = Restore(left.saturating_sub(limit), OVERSPENT.get());
        LEFT.set(Some(left.min(limit)));
        f()
    })
}

type Stopped = Box<dyn Fn() -> bool>;

thread_local! {
    static STOPPED: RefCell<Option<Stopped>> = const { RefCell::new(None) };
}

/// Runs `work` with a way to end it early: soon after `stopped` returns true, conversion from RDF,
/// compaction and framing on this thread fail with `context overflow`. They call `stopped` for
/// every few values, so it must be cheap and must not run the processor itself.
///
/// Use it for a deadline or a cancellation. The caller can tell that error from others by asking
/// `stopped` again.
///
/// ```
/// use sparq_jsonld::{compact, stop_when, Json, JsonLdOptions, NoopLoader};
///
/// let document = Json::parse(r#"{"http://ex/p": [{"@value": 1}]}"#).unwrap();
/// let compacted = |now| {
///     let work = || compact::compact(&document, &Json::obj(), &JsonLdOptions::default(), &NoopLoader);
///     stop_when(move || now, work)
/// };
/// assert!(compacted(false).is_ok() && compacted(true).is_err());
/// ```
pub fn stop_when<T>(stopped: impl Fn() -> bool + 'static, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<Stopped>);
    impl Drop for Restore {
        fn drop(&mut self) {
            STOPPED.set(self.0.take());
        }
    }
    let _restore = Restore(STOPPED.replace(Some(Box::new(stopped))));
    work()
}

/// Fails once the caller of [`stop_when`] wants the work to end.
pub(crate) fn poll() -> Result<(), JsonLdError> {
    if STOPPED.with_borrow(|s| s.as_ref().is_some_and(|stopped| stopped())) {
        return Err(JsonLdError::limit(crate::error::STOPPED));
    }
    Ok(())
}

/// How deeply the recursive document walks (expansion, compaction, frame matching) may
/// nest on one thread before they fail with `context overflow` instead of exhausting the
/// stack. Parsed documents nest at most [`MAX_DEPTH`](crate::json::MAX_DEPTH) deep.
pub(crate) const MAX_NESTING: usize = 128;

/// How deeply context processing may recurse: a chain of term definitions as long as
/// [`crate::untrusted`] allows, in a context that a few others hold. It has a count of its own,
/// since a node at any depth can bring such a context.
pub(crate) const MAX_CONTEXT_NESTING: usize = crate::json::MAX_UNTRUSTED_NESTING + 8;

thread_local! {
    static NESTING: Cell<usize> = const { Cell::new(0) };
    static CONTEXT_NESTING: Cell<usize> = const { Cell::new(0) };
}

/// Snapshot inside `with_budget` for replaying a successful context fold.
pub(crate) fn remaining() -> usize {
    LEFT.get()
        .expect("context processing runs inside with_budget")
}

/// The levels of context processing that are open.
pub(super) fn depth() -> usize {
    CONTEXT_NESTING.get()
}

/// One level of a recursive walk; dropping it leaves the level.
pub(crate) struct Nested(&'static LocalKey<Cell<usize>>);

impl Drop for Nested {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// Enters one more level of a recursive document walk.
pub(crate) fn nest() -> Result<Nested, JsonLdError> {
    enter(&NESTING, MAX_NESTING)
}

/// Enters one more level of context processing.
pub(super) fn nest_context() -> Result<Nested, JsonLdError> {
    enter(&CONTEXT_NESTING, MAX_CONTEXT_NESTING)
}

fn enter(levels: &'static LocalKey<Cell<usize>>, max: usize) -> Result<Nested, JsonLdError> {
    let depth = levels.get();
    if depth >= max {
        return Err(JsonLdError::limit(crate::error::DOCUMENT_TOO_DEEP));
    }
    levels.set(depth + 1);
    Ok(Nested(levels))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The units that `f` spends.
    fn spent(f: impl FnOnce() -> Result<(), JsonLdError>) -> usize {
        with_budget(|| {
            let before = remaining();
            f().expect("within the budget");
            before - remaining()
        })
    }

    #[test]
    fn only_long_texts_cost_something() {
        let text = |bytes, times| spent(|| charge_text(bytes, times));
        assert_eq!([text(4_095, 9), text(4_096, 3), text(6_400, 2)], [0, 192, 200]);
        for len_and_units in [(0, 0), (511, 0), (512, 32), (1_600, 100)] {
            let (len, units) = len_and_units;
            assert_eq!(spent(|| charge_long(len)), units);
            assert_eq!(spent(|| { spend_long(len); check() }), units);
        }
    }

    #[test]
    fn overspending_fails_at_the_next_check() {
        with_fresh_budget(100, || {
            spend_long(1_600);
            assert_eq!((remaining(), check().is_ok()), (0, true));
            spend_long(511);
            assert!(check().is_ok());
            spend_long(512);
            assert!(check().is_err() && charge(0).is_err());
        });
        with_fresh_budget(100, || assert!(check().is_ok()));
    }

    #[test]
    fn a_part_with_its_own_limit_spends_what_the_whole_has() {
        with_fresh_budget(100, || {
            with_work_limit(30, || {
                charge(10).expect("a third");
                assert!(charge(21).is_err());
                assert_eq!(remaining(), 20);
            });
            assert_eq!(remaining(), 90);
            with_work_limit(200, || {
                assert_eq!(remaining(), 90);
                charge(40).expect("less than what is left");
            });
            assert_eq!(remaining(), 50);
            with_work_limit(10, || {
                spend_long(512);
                assert!(check().is_err());
            });
            assert!(check().is_ok());
        });
    }
}
