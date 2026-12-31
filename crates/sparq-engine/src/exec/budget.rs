use crate::{BudgetExceeded, EvaluationCapacity, QueryBudget, QueryFailure};
use sparq_core::dict::Id;
use std::cell::Cell;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

/// Copyable view of a cancellation flag owned by the installed [`QueryBudget`].
///
/// ACTIVE belongs to the innermost live `with_budget` frame.
/// Each pointer is owned by a QueryBudget borrowed by a still-live frame on
/// this thread's stack. Private installation/restoration enforces nesting:
/// a restored parent's borrow outlives the child. Only `install`/`Guard::drop`
/// change ACTIVE's `cancel` pointer; other writers update width/bytes for the
/// innermost frame. Private construction and the synchronous snapshot
/// consumers documented on `snapshot` uphold this usage-level invariant:
/// their parallel work joins before the owning frame returns, and pointer
/// dereferences are atomic loads.
#[derive(Clone, Copy)]
struct CancelPtr(NonNull<AtomicBool>);

// SAFETY: `AtomicBool` is `Sync`; moving this shared pointer to a worker is
// sound because only atomic loads occur while the owning `with_budget` frame
// borrows its QueryBudget, including until scoped rayon work joins. This relies
// on private construction and the audited consumers documented on `snapshot`.
unsafe impl Send for CancelPtr {}
// SAFETY: `AtomicBool` is `Sync`; all shared access through `CancelPtr` is an
// atomic load. Private construction and the audited scoped-join consumers
// documented on `snapshot` keep the owning `with_budget` frame alive.
unsafe impl Sync for CancelPtr {}

/// Bytes one id-level binding cell occupies in a materialised `Row`. The
/// byte-accounted cap (sq-s5is) costs the id-level working set as
/// `rows × width × BYTES_PER_ID` — a portable LOWER bound on real heap (it
/// ignores allocator overhead / `SmallVec` inline-vs-spill), conservative in the
/// same direction the row cap is.
pub(crate) const BYTES_PER_ID: usize = std::mem::size_of::<Id>();

/// The installed limits, flattened for a cheap per-check read.
#[derive(Clone, Copy)]
pub(in crate::exec) struct Limits {
    on: bool,
    #[cfg(not(target_arch = "wasm32"))]
    deadline: Option<std::time::Instant>,
    max_rows: usize,
    /// (sq-s5is) Byte ceiling on the estimated working set; `usize::MAX`
    /// when no byte cap is set. Compared against `rows × byte_width + extra_bytes`.
    max_bytes: usize,
    /// (sq-s5is) Bytes per row of the working set CURRENTLY being checked
    /// — `width(in ids) × BYTES_PER_ID`. Set per operator by [`set_width`] so the
    /// row-count check sites also price WIDTH (the dimension the row cap misses). A
    /// scalar/streaming path that never sets a width leaves this at `BYTES_PER_ID`
    /// (one id per "row"), so the byte cap degrades to the row cap there, never wider.
    byte_width: usize,
    /// (sq-s5is) Bytes of query-computed terms interned into the per-query
    /// local vocabulary (BIND / aggregate / CONSTRUCT scratch) — the NON-row dimension
    /// the row cap also misses. A running high-water sum, added to the working-set
    /// estimate on every check.
    extra_bytes: usize,
    temporal_year_range: Option<(i64, i64)>,
    strict_numeric_capacity: bool,
    canonical_answers: bool,
    full_comparison: bool,
    dialect: crate::Dialect,
    cancel: Option<CancelPtr>,
    /// The query can start over with its ordinary plan ([`with_dialect`]).
    restartable: bool,
    /// It evaluated some part with another plan since it (re)started.
    replanned: bool,
}

const OFF: Limits = Limits {
    on: false,
    #[cfg(not(target_arch = "wasm32"))]
    deadline: None,
    max_rows: usize::MAX,
    max_bytes: usize::MAX,
    byte_width: BYTES_PER_ID,
    extra_bytes: 0,
    temporal_year_range: None,
    strict_numeric_capacity: false,
    canonical_answers: false,
    full_comparison: false,
    dialect: crate::Dialect {
        ebv: crate::EbvSemantics::Rec2013,
        exists: crate::ExistsSemantics::Rec2013,
        equality: crate::EqualitySemantics::Rec2013,
    },
    cancel: None,
    restartable: false,
    replanned: false,
};

impl Limits {
    pub(super) fn working_set_limited(&self) -> bool {
        self.on && (self.max_rows != usize::MAX || self.max_bytes != usize::MAX)
    }

    /// `rows × byte_width + extra_bytes`, saturating — the estimated working-set
    /// byte size compared against `max_bytes`. (sq-s5is)
    #[inline]
    fn bytes(&self, rows: usize) -> usize {
        rows.saturating_mul(self.byte_width).saturating_add(self.extra_bytes)
    }

    /// WHY the limits are hit at `rows`, or `None` when they are not — the pure (no
    /// thread-local) counterpart of [`exhausted`]'s reason, for rayon closures where
    /// the installing thread's sticky flag is out of reach. The reasons are the SAME
    /// typed causes [`exhausted`] records, so a worker can raise EXACTLY the error
    /// [`check`] would rather than inventing one (or guessing a result).
    /// (sq-qk6ac)
    #[cfg_attr(not(feature = "parallel"), allow(dead_code))]
    #[inline]
    pub(in crate::exec) fn why(&self, rows: usize) -> Option<BudgetExceeded> {
        if !self.on {
            return None;
        }
        if rows > self.max_rows {
            return Some(BudgetExceeded::Rows);
        }
        if self.bytes(rows) > self.max_bytes {
            return Some(BudgetExceeded::Bytes);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            return Some(BudgetExceeded::Deadline);
        }
        if let Some(cancel) = self.cancel {
            #[cfg(test)]
            let pulse = worker_pulse();
            #[cfg(test)]
            if let Some(flag) = &pulse {
                flag.store(true, Ordering::Relaxed);
            }
            // SAFETY: `CancelPtr`'s nested-frame invariant keeps the owning
            // QueryBudget alive until this scoped snapshot load finishes.
            if unsafe { cancel.0.as_ref() }.load(Ordering::Relaxed) {
                #[cfg(test)]
                if let Some(flag) = pulse {
                    flag.store(false, Ordering::Relaxed);
                }
                return Some(BudgetExceeded::Cancelled);
            }
        }
        None
    }

    /// A worker must return its observed cause to the installing thread.
    /// A cancellation flag can be cleared before that thread polls again.
    #[cfg(any(test, feature = "parallel"))]
    #[inline]
    pub(super) fn worker_check(&self, rows: usize) -> Result<(), BudgetExceeded> {
        match self.why(rows) {
            Some(cause) => Err(cause),
            None => Ok(()),
        }
    }
}

thread_local! {
    static ACTIVE: Cell<Limits> = const { Cell::new(OFF) };
    static ORDINARY_PLANS: Cell<bool> = const { Cell::new(false) };
    static EXCEEDED: Cell<Option<BudgetExceeded>> = const { Cell::new(None) };
    // Semantic capacity cannot be refunded by a SERVICE byte rollback.
    static CAPACITY_EXCEEDED: Cell<Option<EvaluationCapacity>> = const { Cell::new(None) };
    // Set by `refuse_string`, which also applies without a budget.
    static STRING_REFUSED: Cell<bool> = const { Cell::new(false) };
}

// Private: callers cannot forget or drop a frame out of order.
pub(in crate::exec) struct Guard<'a> {
    previous: Limits,
    exceeded: Option<BudgetExceeded>,
    capacity_exceeded: Option<EvaluationCapacity>,
    string_refused: bool,
    _budget: std::marker::PhantomData<&'a QueryBudget>,
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        ACTIVE.with(|a| a.set(self.previous));
        EXCEEDED.with(|e| e.set(self.exceeded));
        CAPACITY_EXCEEDED.with(|e| e.set(self.capacity_exceeded));
        STRING_REFUSED.set(self.string_refused);
    }
}

fn install(b: &QueryBudget, dialect: crate::Dialect, restartable: bool) -> Guard<'_> {
    let cancel = b
        .cancel
        .as_ref()
        .map(|flag| CancelPtr(NonNull::from(flag.as_ref())));
    #[cfg(not(target_arch = "wasm32"))]
    let on = b.deadline.is_some()
        || b.max_rows.is_some()
        || b.max_bytes.is_some()
        || b.temporal_year_range.is_some()
        || b.strict_numeric_capacity
        || cancel.is_some();
    #[cfg(target_arch = "wasm32")]
    let on = b.max_rows.is_some() || b.max_bytes.is_some() || b.temporal_year_range.is_some() || b.strict_numeric_capacity || cancel.is_some();
    let previous = ACTIVE.with(|a| {
        a.replace(Limits {
            on,
            #[cfg(not(target_arch = "wasm32"))]
            deadline: b.deadline,
            max_rows: b.max_rows.unwrap_or(usize::MAX),
            max_bytes: b.max_bytes.unwrap_or(usize::MAX),
            byte_width: BYTES_PER_ID,
            extra_bytes: 0,
            temporal_year_range: b.temporal_year_range,
            strict_numeric_capacity: b.strict_numeric_capacity,
            canonical_answers: b.wants_canonical_answers(),
            full_comparison: b.strict_numeric_capacity || b.wants_canonical_answers(),
            dialect,
            cancel,
            restartable,
            replanned: false,
        })
    });
    let exceeded = EXCEEDED.with(|e| e.replace(None));
    let capacity_exceeded = CAPACITY_EXCEEDED.with(|e| e.replace(None));
    let string_refused = STRING_REFUSED.replace(false);
    Guard {
        previous,
        exceeded,
        capacity_exceeded,
        string_refused,
        _budget: std::marker::PhantomData,
        _not_send: std::marker::PhantomData,
    }
}

/// Query entry only. The resolved rule is copied into LocalVocab;
/// per-row evaluation and Rayon workers never consult this TLS selector.
///
/// A row or byte cap measures intermediate results, so its outcome depends
/// on the plan. Faster plans ([`keep_ordinary_plan`]) usually need less, but
/// that is not guaranteed. If one of them exceeds a cap, evaluate the query
/// once more with the ordinary plan, whose outcome is then final. The time
/// limit and the cancellation flag span both attempts.
pub(crate) fn with_dialect<T>(
    b: &QueryBudget,
    dialect: crate::Dialect,
    repeatable: bool,
    mut f: impl FnMut() -> T,
) -> T {
    #[cfg(feature = "zk")]
    let repeatable = repeatable && !crate::zk::enabled();
    let restartable = repeatable
        && (b.max_rows.is_some() || b.max_bytes.is_some())
        && !ORDINARY_PLANS.with(Cell::get);
    {
        let _scope = install(b, dialect, restartable);
        let result = f();
        if !replanned()
            || !matches!(
                failure(),
                Some(QueryFailure::Budget(
                    BudgetExceeded::Rows | BudgetExceeded::Bytes
                ))
            )
        {
            return result;
        }
    }
    retry(b, dialect, f)
}

/// [`with_dialect`] with the older rule for EXISTS.
#[cfg(test)]
pub(crate) fn with_query_budget<T>(
    b: &QueryBudget,
    ebv: crate::EbvSemantics,
    repeatable: bool,
    f: impl FnMut() -> T,
) -> T {
    with_dialect(b, crate::Dialect { ebv, ..Default::default() }, repeatable, f)
}

// Keep the second execution out of the path through a successful query.
// The first result and its budget frame have both gone out of scope.
#[cold]
fn retry<T>(b: &QueryBudget, dialect: crate::Dialect, f: impl FnOnce() -> T) -> T {
    #[cfg(test)]
    RESTARTS.with(|n| n.set(n.get() + 1));
    let _scope = install(b, dialect, false);
    f()
}

#[cfg(test)]
thread_local! {
    pub(in crate::exec) static RESTARTS: Cell<usize> = const { Cell::new(0) };
}

/// Part of the output has left the engine, so the query cannot start over.
pub(crate) fn commit_output() {
    ACTIVE.with(|a| {
        let mut limits = a.get();
        if limits.restartable {
            limits.restartable = false;
            limits.replanned = false;
            a.set(limits);
        }
    });
}

/// See [`crate::with_ordinary_plans`].
pub(crate) fn with_ordinary_plans<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ORDINARY_PLANS.with(|o| o.set(self.0));
        }
    }
    let _restore = Restore(ORDINARY_PLANS.with(|o| o.replace(true)));
    f()
}

#[inline]
pub(crate) fn canonical_answers() -> bool {
    cfg!(feature = "canonical-answers") && ACTIVE.with(|a| a.get().canonical_answers)
}

pub(super) fn dialect() -> crate::Dialect {
    ACTIVE.with(|a| a.get().dialect)
}

/// Runs a child budget, restoring its parent on return or unwind.
///
/// Guard never escapes this frame. This enforces LIFO even for reentrant
/// callbacks, keeps each borrowed cancellation owner alive, and restores idle
/// OFF/None after a top-level call. Aborting panics have no continuation.
pub(crate) fn with_budget<T>(b: &QueryBudget, f: impl FnOnce() -> T) -> T {
    let _guard = install(b, crate::Dialect::of(b), false);
    f()
}

/// (sq-s5is) Sets the per-row byte width (= `width_in_ids ×
/// BYTES_PER_ID`) of the working set the next row-count checks price. Called once
/// per operator with that operator's output arity, so a check on `rows` correctly
/// estimates `rows × width` bytes — the WIDE-row dimension the row cap misses.
/// No-op (and no thread-local write on the unbudgeted hot path) when no budget is
/// installed. Returns the previous width so callers can restore it.
#[inline]
pub(crate) fn set_width(width_in_ids: usize) -> usize {
    ACTIVE.with(|c| {
        let mut a = c.get();
        let prev = a.byte_width;
        if a.on {
            a.byte_width = width_in_ids.max(1).saturating_mul(BYTES_PER_ID);
            c.set(a);
        }
        prev
    })
}

/// (sq-s5is) Restores a byte width previously returned by [`set_width`]
/// (cheap: one thread-local write, only while budgeted).
#[inline]
pub(crate) fn restore_width(prev: usize) {
    ACTIVE.with(|c| {
        let mut a = c.get();
        if a.on {
            a.byte_width = prev;
            c.set(a);
        }
    });
}

/// (sq-s5is) Adds `n` bytes of query-computed terms to the local-vocab
/// high-water accumulator (the NON-row dimension). Trips the sticky flag immediately
/// if it pushes the estimate over `max_bytes`, so an oversized CONSTRUCT template /
/// aggregate scratch is caught even between row-count checks. No-op when unbudgeted.
#[inline]
pub(crate) fn add_bytes(n: usize) {
    ACTIVE.with(|c| {
        let mut a = c.get();
        if !a.on {
            return;
        }
        a.extra_bytes = a.extra_bytes.saturating_add(n);
        c.set(a);
        if a.extra_bytes > a.max_bytes {
            EXCEEDED.with(|e| {
                if e.get().is_none() {
                    e.set(Some(BudgetExceeded::Bytes));
                }
            });
        }
    });
}

/// Snapshot of the installed limits for local planning and Rayon workers.
///
/// This lifetime-free copy must stay inside exec and must never escape its
/// owning `with_budget` frame or enter detached work. Scan SELECT-JSON,
/// bindings SELECT-JSON, the hash join, the direct join and the residual
/// anti-join all join their Rayon workers before returning. Every new
/// consumer must preserve this lifetime and scoped-join invariant.
#[inline]
pub(in crate::exec) fn snapshot() -> Limits {
    ACTIVE.with(|a| a.get())
}

/// Decides whether the multi-core SELECT-JSON serializer may fan out under the
/// CURRENTLY installed budget, returning the limit snapshot its workers re-check at
/// each par-chunk boundary. (sq-7d3dj.10, roborev 1538, audit item 6)
///
/// The parallel path builds every matching JSON fragment before it can know a row or
/// byte count, so it cannot enforce a ROW / BYTE cap mid-serialize:
///
/// * `Some(limits)` — fan out. Either NO budget is installed (`limits.on == false`,
///   making each worker check a no-op) or only deadline/cancellation checks
///   are needed. Workers return the cause if a poll interrupts a chunk,
///   so even a transient cancellation reaches the installing thread.
/// * `None` — a row and/or byte cap is installed; the caller must take the
///   cooperative SERIAL loop, which cannot over-produce (it checks the sticky flag
///   every 1024 rows and stops early). A blanket "fan out whenever a budget is
///   installed" was REJECTED for exactly this reason (roborev 1538 / audit item 6).
///
/// The returned snapshot has the same owning-frame/scoped-join invariant as
/// [`snapshot`]; scan SELECT-JSON is its sole production consumer.
/// Compiled only for the `parallel` feature — the wasm/serial build never fans out.
#[cfg(feature = "parallel")]
#[inline]
pub(in crate::exec) fn parallel_json_fanout() -> Option<Limits> {
    ACTIVE.with(|a| {
        let l = a.get();
        if l.working_set_limited() {
            None // a row/byte cap the fan-out cannot enforce mid-serialize → serial loop
        } else {
            Some(l)
        }
    })
}

/// Time remaining until the installed wall-clock deadline, if any. (sq-d4p)
///
/// The SERVICE HTTP transport uses this to bound a remote round-trip by the SAME
/// budget that bounds local evaluation: a query under a 5s deadline must not block
/// for the transport's fixed default on an unresponsive endpoint. Returns:
/// * `None` — no deadline installed (no budget, or a row/byte-only budget); the
///   transport keeps its own finite default.
/// * `Some(Duration::ZERO)` — the deadline has already passed; the caller should
///   refuse the remote call immediately rather than dial.
/// * `Some(d)` — the remaining time, which the transport caps its own default to.
///
/// Always compiled only off-wasm (no `Instant` there, and the `service` feature
/// never reaches a wasm build).
#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(not(feature = "service"), allow(dead_code))]
#[inline]
pub(crate) fn remaining_timeout() -> Option<std::time::Duration> {
    ACTIVE.with(|a| {
        let lim = a.get();
        lim.deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()))
    })
}

/// A speculative fold or SILENT SERVICE block can discard its new terms.
/// Saving the byte count and failure together preserves earlier charges.
#[cfg(any(
    not(target_arch = "wasm32"),
    feature = "service",
    feature = "service-local"
))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ByteSavepoint {
    extra_bytes: usize,
    exceeded: Option<BudgetExceeded>,
}

/// Record the budget before the operator starts interning terms.
#[cfg(any(
    not(target_arch = "wasm32"),
    feature = "service",
    feature = "service-local"
))]
#[inline]
pub(crate) fn byte_savepoint() -> ByteSavepoint {
    ByteSavepoint {
        extra_bytes: ACTIVE.with(|c| c.get().extra_bytes),
        exceeded: EXCEEDED.with(|e| e.get()),
    }
}

/// Restore only in the frame that took the savepoint, after all workers have joined.
/// The caller must discard every term added in the meantime. Nested budget scopes
/// restore their parent on exit, so only this operator's charges are undone.
/// The next check still observes the original deadline and cancellation flag.
#[cfg(any(
    not(target_arch = "wasm32"),
    feature = "service",
    feature = "service-local"
))]
#[inline]
pub(crate) fn restore_bytes(sp: ByteSavepoint) {
    ACTIVE.with(|c| {
        let mut a = c.get();
        a.extra_bytes = sp.extra_bytes;
        c.set(a);
    });
    EXCEEDED.with(|e| e.set(sp.exceeded));
}

/// `true` once the budget is exhausted (sticky) — row-producing loops break
/// on it; `rows` is the loop's current output size.
#[inline]
pub(crate) fn exhausted(rows: usize) -> bool {
    let a = ACTIVE.with(|c| c.get());
    if !a.on {
        return false;
    }
    #[cfg(test)]
    super::bind_join_run_grouping::observe_poll(rows);
    if CAPACITY_EXCEEDED.with(|e| e.get()).is_some() || EXCEEDED.with(|e| e.get()).is_some() {
        return true;
    }
    if rows > a.max_rows {
        EXCEEDED.with(|e| e.set(Some(BudgetExceeded::Rows)));
        return true;
    }
    if a.bytes(rows) > a.max_bytes {
        EXCEEDED.with(|e| e.set(Some(BudgetExceeded::Bytes)));
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if a.deadline.is_some_and(|d| std::time::Instant::now() >= d) {
        EXCEEDED.with(|e| e.set(Some(BudgetExceeded::Deadline)));
        return true;
    }
    if let Some(cancel) = a.cancel {
        #[cfg(test)]
        let pulse = PULSE_ANY_POLL.get().then(worker_pulse).flatten();
        #[cfg(test)]
        if let Some(flag) = &pulse {
            flag.store(true, Ordering::Relaxed);
        }
        // SAFETY: `CancelPtr`'s nested-frame invariant keeps this pointer
        // owned by a live QueryBudget, also when restoring a parent frame.
        // Relaxed is sufficient because cancellation gates control flow only;
        // it never publishes or guards a shared query buffer. If that changes,
        // the load/store pair must become Acquire/Release.
        if unsafe { cancel.0.as_ref() }.load(Ordering::Relaxed) {
            #[cfg(test)]
            if let Some(flag) = pulse {
                flag.store(false, Ordering::Relaxed);
            }
            EXCEEDED.with(|e| e.set(Some(BudgetExceeded::Cancelled)));
            return true;
        }
    }
    false
}

/// Propagates an exhausted budget as the query error.
#[inline]
pub(crate) fn check(rows: usize) -> Result<(), String> {
    if let Some(reason) = CAPACITY_EXCEEDED.with(|e| e.get()) {
        return Err(format!("query evaluation capacity exceeded ({reason})"));
    }
    if exhausted(rows) {
        let why = EXCEEDED.with(|e| e.get()).unwrap_or(BudgetExceeded::Deadline);
        return Err(format!("query budget exceeded ({why})"));
    }
    Ok(())
}

/// Rows that a loop handles between two looks at the limits.
pub(super) const ROWS_PER_CHECK: usize = 256;

thread_local! {
    /// Rows handled on this thread since the last look.
    static UNCHECKED_ROWS: Cell<usize> = const { Cell::new(0) };
}

/// Counts `n` rows of a loop whose output does not grow with its input, and is `true` once the
/// query must stop. It looks at the limits every [`ROWS_PER_CHECK`] rows, whichever loop on this
/// thread handled them, so the cost follows the number of rows and not what each row costs.
///
/// The caller may drop its result when this is `true`: the cause is recorded, and the next
/// [`check`] (or `WorkerState::finish`) returns it.
#[inline]
pub(crate) fn stop_after(n: usize) -> bool {
    let rows = UNCHECKED_ROWS.get() + n;
    if rows < ROWS_PER_CHECK {
        UNCHECKED_ROWS.set(rows);
        return false;
    }
    stop_now()
}

#[cold]
#[inline(never)]
fn stop_now() -> bool {
    let stop = exhausted(0);
    // Once stopped, every later row looks again, and stops too.
    UNCHECKED_ROWS.set(if stop { ROWS_PER_CHECK } else { 0 });
    stop
}

/// [`stop_after`] for one row, with the error of [`check`].
#[inline]
pub(crate) fn check_row() -> Result<(), String> {
    if stop_after(1) { check(0) } else { Ok(()) }
}

/// [`check_row`] for a row that counts as `n`.
#[inline]
pub(crate) fn check_rows(n: usize) -> Result<(), String> {
    if stop_after(n) { check(0) } else { Ok(()) }
}

/// Text that takes as long to read as a cheap row.
const TEXT_PER_ROW: usize = 4 << 10;

/// [`stop_after`] for one row's text of `bytes` bytes, wherever it is read or built: a few long
/// strings can take longer than many rows. Short text costs one comparison and is not counted.
#[inline]
pub(super) fn stop_after_text(bytes: usize) -> bool {
    bytes >= TEXT_PER_ROW && stop_after(bytes / TEXT_PER_ROW)
}

/// [`stop_after_text`] with the error of [`check`].
#[inline]
pub(super) fn check_text(bytes: usize) -> Result<(), String> {
    if stop_after_text(bytes) { check(0) } else { Ok(()) }
}

/// The number of rows that one row counts as when each has `parts` cells, or an expression of so
/// many nodes: a long query makes each row cost more.
pub(super) fn rows_for(parts: usize) -> usize {
    1 + parts / 32
}

/// [`rows_for`] the nodes of `expressions`, which are evaluated for each row.
pub(super) fn rows_for_expressions<'a>(expressions: impl IntoIterator<Item = &'a spargebra::algebra::Expression>) -> usize {
    struct Nodes(usize);
    impl crate::algebra_walk::Visitor for Nodes {
        fn expression(&mut self, _: &spargebra::algebra::Expression) -> bool {
            self.0 += 1;
            true
        }
    }
    let mut nodes = Nodes(0);
    for e in expressions {
        crate::algebra_walk::all_expr(e, &mut nodes);
    }
    rows_for(nodes.0)
}

/// Counts an item of a graph result or its text against the row and byte limits: `rows` items so
/// far, and the bytes that this one adds. It does not look at the clock.
#[inline]
pub(crate) fn charge_output(rows: usize, bytes: impl FnOnce() -> usize) -> Result<(), String> {
    let limits = ACTIVE.with(Cell::get);
    if !limits.working_set_limited() {
        return Ok(());
    }
    if limits.max_bytes != usize::MAX {
        add_bytes(bytes());
    }
    if rows > limits.max_rows {
        EXCEEDED.with(|e| e.set(e.get().or(Some(BudgetExceeded::Rows))));
    }
    if failure().is_some() { check(0) } else { Ok(()) }
}

/// A planner estimate must not trip the sticky budget before a scan runs.
pub(super) fn fits(rows: usize, width_in_ids: usize) -> bool {
    ACTIVE.with(|c| {
        let mut limits = c.get();
        limits.byte_width = width_in_ids.max(1).saturating_mul(BYTES_PER_ID);
        rows <= limits.max_rows && limits.bytes(rows) <= limits.max_bytes
    })
}

/// Price this operator's rows until the guard leaves scope.
#[must_use]
pub(super) struct RowWidth(usize);

impl Drop for RowWidth {
    fn drop(&mut self) {
        restore_width(self.0);
    }
}

#[inline]
pub(super) fn row_width(width_in_ids: usize) -> RowWidth {
    RowWidth(set_width(width_in_ids))
}

/// Checks materialized rows at their own width and restores the caller's width.
#[inline]
pub(super) fn check_with_width(rows: usize, width_in_ids: usize) -> Result<(), String> {
    let _width = row_width(width_in_ids);
    check(rows)
}

/// Prices every row count that `kernel` checks at the width of its output. The kernel must not
/// evaluate expressions: a nested pattern would then count its own rows at this width.
#[inline]
pub(super) fn with_width<T>(width_in_ids: usize, kernel: impl FnOnce() -> T) -> T {
    let previous = set_width(width_in_ids);
    let result = kernel();
    restore_width(previous);
    result
}

// Read before Guard restores the parent frame. Only actual emitters
// set these enums; arbitrary callback/evaluation error strings cannot do so.
pub(crate) fn failure() -> Option<QueryFailure> {
    CAPACITY_EXCEEDED.with(Cell::get).map(QueryFailure::Capacity)
        .or_else(|| EXCEEDED.with(Cell::get).map(QueryFailure::Budget))
        .or_else(|| STRING_REFUSED.get().then_some(QueryFailure::Budget(BudgetExceeded::Bytes)))
}

/// The explicit byte budget, which replaces the default bounds on computed strings.
pub(in crate::exec) fn max_bytes() -> Option<usize> {
    let max = ACTIVE.with(|a| a.get().max_bytes);
    (max != usize::MAX).then_some(max)
}

/// Records that a computed string was refused for its size and returns the whole-query
/// error, the same one an exceeded `max_bytes` raises.
#[cold]
pub(in crate::exec) fn refuse_string() -> String {
    STRING_REFUSED.set(true);
    QueryFailure::Budget(BudgetExceeded::Bytes).to_string()
}

/// Applies a [`snapshot`] on a worker thread until the guard drops, so that what the worker
/// evaluates is limited like the rest of the query. The worker's own failure record starts empty:
/// read [`failure`] before the guard drops and pass it to the initiating thread.
///
/// `charged` is what [`worker_charge`] gave for the runs of workers that have ended.
#[cfg(feature = "parallel")]
pub(in crate::exec) fn worker_install(limits: &Limits, charged: usize) -> Guard<'_> {
    let extra_bytes = limits.extra_bytes.saturating_add(charged);
    Guard {
        previous: ACTIVE.with(|a| a.replace(Limits { extra_bytes, ..*limits })),
        exceeded: EXCEEDED.with(Cell::take),
        capacity_exceeded: CAPACITY_EXCEEDED.with(Cell::take),
        string_refused: STRING_REFUSED.take(),
        _budget: std::marker::PhantomData,
        _not_send: std::marker::PhantomData,
    }
}

/// The bytes that this thread has added since `worker_install(limits, charged)`.
#[cfg(feature = "parallel")]
pub(in crate::exec) fn worker_charge(limits: &Limits, charged: usize) -> usize {
    let now = ACTIVE.with(|a| a.get().extra_bytes);
    now.saturating_sub(limits.extra_bytes.saturating_add(charged))
}

#[inline]
pub(in crate::exec) fn replanned() -> bool {
    ACTIVE.with(|a| a.get().replanned)
}

#[cfg(feature = "parallel")]
pub(in crate::exec) fn record_worker_replan() {
    ACTIVE.with(|a| a.set(Limits { replanned: true, ..a.get() }));
}

/// Records on this thread the failure that a worker met, and returns its error.
#[cfg(feature = "parallel")]
pub(in crate::exec) fn worker_failed(failure: QueryFailure) -> String {
    match failure {
        // Only the bounds on computed strings apply without a budget.
        QueryFailure::Budget(_) if !ACTIVE.with(|a| a.get().on) => return refuse_string(),
        QueryFailure::Budget(cause) => record_worker_failure(cause),
        QueryFailure::Capacity(reason) => CAPACITY_EXCEEDED.with(|e| e.set(Some(reason))),
        QueryFailure::Evaluation(message) => return message,
    }
    check(0).expect_err("the failure was just recorded")
}

#[cfg(any(feature = "parallel", not(target_arch = "wasm32")))]
pub(in crate::exec) fn record_worker_failure(cause: BudgetExceeded) {
    EXCEEDED.with(|slot| {
        if slot.get().is_none() { slot.set(Some(cause)); }
    });
}

/// Records what stopped a loop that polls a [`snapshot`], and gives the error of [`check`].
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::exec) fn worker_error(cause: BudgetExceeded) -> String {
    record_worker_failure(cause);
    format!("query budget exceeded ({cause})")
}

/// Discard the entire parallel output on error. The calling operator's
/// budget gate propagates the recorded cause even if the flag changes.
#[cfg(feature = "parallel")]
pub(super) fn failed_worker_rows<T>(cause: BudgetExceeded) -> Vec<T> {
    record_worker_failure(cause);
    Vec::new()
}

// Raise and clear the real cancellation flag within one worker poll.
// Only the thread installing the pulse can trigger it.
#[cfg(test)]
thread_local! {
    static WORKER_PULSE: Cell<Option<(usize, std::sync::Arc<AtomicBool>)>> = const { Cell::new(None) };
    /// Count the polls of [`exhausted`] as well.
    static PULSE_ANY_POLL: Cell<bool> = const { Cell::new(false) };
}

#[cfg(test)]
fn worker_pulse() -> Option<std::sync::Arc<AtomicBool>> {
    let (skip, flag) = WORKER_PULSE.take()?;
    if skip == 0 {
        Some(flag)
    } else {
        WORKER_PULSE.set(Some((skip - 1, flag)));
        None
    }
}

#[cfg(all(test, feature = "parallel"))]
pub(super) fn with_worker_pulse(after: usize, run: impl FnOnce(&mut QueryBudget)) {
    let flag = std::sync::Arc::new(AtomicBool::new(false));
    WORKER_PULSE.set(Some((after, flag.clone())));
    run(&mut QueryBudget::cancelled_by(flag.clone()));
    assert!(WORKER_PULSE.take().is_none(), "no worker polled");
    assert!(!flag.load(Ordering::Relaxed));
    assert_eq!(failure(), None);
}

/// Cancel in any one poll, of a worker or of the caller. Returns whether there were that many.
#[cfg(all(test, feature = "parallel"))]
pub(crate) fn with_poll_pulse(after: usize, run: impl FnOnce(&mut QueryBudget)) -> bool {
    let flag = std::sync::Arc::new(AtomicBool::new(false));
    WORKER_PULSE.set(Some((after, flag.clone())));
    PULSE_ANY_POLL.set(true);
    run(&mut QueryBudget::cancelled_by(flag.clone()));
    PULSE_ANY_POLL.set(false);
    WORKER_PULSE.take().is_none()
}

#[cfg(all(test, feature = "parallel"))]
mod worker_cancel_tests {
    use super::*;
    use crate::exec::{hash_join, Bindings, Row, Variable, PAR_THRESHOLD};

    fn pulse(after: usize, run: impl FnOnce(&mut QueryBudget) + Send) {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        pool.install(|| with_worker_pulse(after, run));
    }

    fn rows(n: usize) -> Bindings {
        Bindings::unsorted(
            vec![Variable::new("x").unwrap()],
            vec![Row::from_slice(&[1]); n],
        )
    }

    #[test]
    fn hash_probe_preserves_worker_cancellation() {
        pulse(0, |budget| {
            with_budget(budget, || {
                let joined = hash_join(rows(1), rows(PAR_THRESHOLD));
                assert_eq!(
                    failure(),
                    Some(QueryFailure::Budget(BudgetExceeded::Cancelled))
                );
                assert_eq!(check(0).unwrap_err(), "query budget exceeded (cancelled)");
                assert!(joined.rows.is_empty(), "discard partial worker output");
            });
            assert_eq!(
                hash_join(rows(1), rows(PAR_THRESHOLD)).rows.len(),
                PAR_THRESHOLD
            );
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn unique_probe_polls_for_cancellation_during_consecutive_misses() {
        for n in [PAR_THRESHOLD - 1, PAR_THRESHOLD] {
            let mut build = rows(1);
            build.rows[0][0] = 2;
            let mut probe = rows(n);
            probe.rows.last_mut().unwrap()[0] = 2;

            // Only the second batch sees cancellation. The flag is clear
            // by the final check, and only the last probe would match.
            pulse(1, |budget| {
                with_budget(budget, || {
                    let joined = hash_join(build, probe);
                    assert_eq!(
                        failure(),
                        Some(QueryFailure::Budget(BudgetExceeded::Cancelled))
                    );
                    assert!(joined.rows.is_empty());
                });
            });
        }
    }

    #[test]
    fn hash_probe_folds_share_one_row_count() {
        use BudgetExceeded::{Bytes, Cancelled, Rows};

        // One worker splits this probe in two. Each match emits one row, and
        // neither half passes the last three caps alone.
        let half = PAR_THRESHOLD / 2;
        let join = |want| {
            let joined = hash_join(rows(1), rows(PAR_THRESHOLD));
            assert_eq!(failure(), Some(QueryFailure::Budget(want)));
            assert!(joined.rows.is_empty());
        };
        let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
        pool.install(|| {
            for (max_rows, cells, want) in [
                (64, PAR_THRESHOLD, Rows),
                (PAR_THRESHOLD, 64, Bytes),
                (half + 2, half + 1, Bytes),
                (half + 1, half + 1, Rows),
            ] {
                let budget = QueryBudget {
                    max_rows: Some(max_rows),
                    max_bytes: Some(cells * BYTES_PER_ID),
                    ..QueryBudget::unlimited()
                };
                with_budget(&budget, || join(want));
            }
        });
        // An interrupt in the second fold is not hidden by rows below the cap.
        pulse(half + 2, |budget| {
            budget.max_rows = Some(PAR_THRESHOLD);
            with_budget(budget, || join(Cancelled));
        });
    }

    #[test]
    fn a_skewed_hash_probe_stops_at_the_cap_whatever_the_folds() {
        // 100 build rows and 2,000 probe rows share a key: 200,000 pairs in
        // a probe that Rayon cuts into many folds.
        let mut build = rows(200);
        build.rows[100..].iter_mut().enumerate().for_each(|(i, r)| r[0] = i as u32 + 10);
        let mut probe = rows(PAR_THRESHOLD);
        probe.rows[2_000..].iter_mut().for_each(|r| r[0] = 5);
        let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
        pool.install(|| {
            let full = hash_join(rows_of(&build), rows_of(&probe)).rows.len();
            assert_eq!(full, 200_000);
            for (cap, fits) in [(200_000, true), (199_999, false), (20_000, false)] {
                let budget = QueryBudget { max_rows: Some(cap), ..QueryBudget::unlimited() };
                with_budget(&budget, || {
                    let joined = hash_join(rows_of(&build), rows_of(&probe));
                    assert_eq!(failure().is_none(), fits, "{cap}");
                    assert_eq!(joined.rows.len(), if fits { full } else { 0 });
                });
            }
        });
    }

    fn rows_of(b: &Bindings) -> Bindings {
        Bindings::unsorted(b.vars.clone(), b.rows.clone())
    }

    #[test]
    fn json_preserves_worker_cancellation() {
        use std::fmt::Write;
        let mut data = String::new();
        for i in 0..PAR_THRESHOLD {
            writeln!(data, "<urn:s> <urn:p> {i} .").unwrap();
        }
        let g = sparq_core::Graph::load_str(&data, "turtle").unwrap();
        for q in [
            "SELECT ?x WHERE { <urn:s> <urn:p> ?x }",
            "SELECT ?x WHERE { <urn:s> <urn:p> ?x } ORDER BY ?x",
        ] {
            // The pool has four chunks, so the later poll is inside one.
            for after in [0, 10] {
                pulse(after, |budget| {
                    let json = crate::query_json_with_budget(&g, q, budget).map(|json| json.len());
                    assert_eq!(json.unwrap_err(), "query budget exceeded (cancelled)", "{q}");
                });
                pulse(after, |budget| {
                    let rows = crate::query_with_budget(&g, q, budget).map(|result| result.rows.len());
                    assert_eq!(rows.unwrap_err(), "query budget exceeded (cancelled)", "{q}");
                });
            }
        }
    }
}

#[cfg(test)]
mod typed_failure_tests {
    use super::*;

    #[test]
    fn nested_failure_and_spoofed_diagnostic_do_not_escape_their_scope() {
        with_budget(&QueryBudget::unlimited(), || {
            assert_eq!(failure(), None);
            let child = with_budget(&QueryBudget::unlimited(), || {
                let _ = fail_capacity(EvaluationCapacity::TemporalYear);
                failure().unwrap()
            });
            assert_eq!(child, QueryFailure::Capacity(EvaluationCapacity::TemporalYear));
            assert_eq!(failure(), None);
            let forged = "query evaluation capacity exceeded (numeric-representation)".to_owned();
            assert_eq!(failure().unwrap_or(QueryFailure::Evaluation(forged.clone())),
                       QueryFailure::Evaluation(forged));
            let _ = fail_capacity(EvaluationCapacity::NumericRepresentation);
            with_budget(&QueryBudget::unlimited(), || assert_eq!(failure(), None));
            assert_eq!(failure(), Some(QueryFailure::Capacity(EvaluationCapacity::NumericRepresentation)));
        });
        assert_eq!(failure(), None);
        let _ = std::panic::catch_unwind(|| with_budget(&QueryBudget::unlimited(), || {
            let _ = fail_capacity(EvaluationCapacity::TemporalYear);
            panic!("controlled unwind");
        }));
        assert_eq!(failure(), None);
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn worker_cause_handback_is_typed_and_query_local() {
        let flag = std::sync::Arc::new(AtomicBool::new(true));
        with_budget(&QueryBudget::cancelled_by(flag), || {
            let snapshot = snapshot();
            let cause = std::thread::scope(|scope| {
                scope.spawn(move || {
                    assert_eq!(failure(), None);
                    snapshot.why(0).unwrap()
                }).join().unwrap()
            });
            assert_eq!(failure(), None);
            record_worker_failure(cause);
            assert_eq!(failure(), Some(QueryFailure::Budget(BudgetExceeded::Cancelled)));
        });
        assert_eq!(failure(), None);
    }
}

/// Marks an evaluation-capacity failure independently of expression errors.
pub(in crate::exec) fn fail_capacity(reason: EvaluationCapacity) -> Result<(), String> {
    CAPACITY_EXCEEDED.with(|e| {
        if e.get().is_none() { e.set(Some(reason)); }
    });
    Err(format!("query evaluation capacity exceeded ({reason})"))
}

pub(in crate::exec) fn check_temporal(value: &str, datatype: &str) -> Result<(), String> {
    if let Some((min, max)) = ACTIVE.with(|a| a.get().temporal_year_range) {
        if !sparq_core::temporal::year_within_capacity(value, datatype, min, max) {
            return fail_capacity(EvaluationCapacity::TemporalYear);
        }
    }
    Ok(())
}

pub(in crate::exec) fn evaluation_capacity_active() -> bool {
    ACTIVE.with(|a| a.get().temporal_year_range.is_some() || a.get().strict_numeric_capacity)
}

pub(in crate::exec) fn working_set_limited() -> bool {
    ACTIVE.with(|a| {
        let limits = a.get();
        limits.max_rows != usize::MAX || limits.max_bytes != usize::MAX
    })
}

/// These modes need both RDF operands, including their datatype and lexical form.
#[inline]
pub(super) fn full_comparison() -> bool {
    ACTIVE.with(|a| a.get().full_comparison)
}

/// Repeating a SERVICE request or a caller's callback can have observable
/// effects. Check the executed algebra once, including nested expressions.
pub(crate) fn repeatable(b: &QueryBudget, query: &spargebra::Query) -> bool {
    use spargebra::Query;
    if b.max_rows.is_none() && b.max_bytes.is_none() {
        return true;
    }
    let (Query::Select { pattern, .. }
    | Query::Ask { pattern, .. }
    | Query::Construct { pattern, .. }
    | Query::Describe { pattern, .. }) = query;
    repeatable_pattern(b, pattern)
}

pub(crate) fn repeatable_pattern(b: &QueryBudget, pattern: &spargebra::algebra::GraphPattern) -> bool {
    use spargebra::algebra::{Expression, Function, GraphPattern};

    struct Repeatable;
    impl crate::algebra_walk::Visitor for Repeatable {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            !matches!(p, GraphPattern::Service { .. })
        }

        fn expression(&mut self, e: &Expression) -> bool {
            let Expression::FunctionCall(Function::Custom(iri), args) = e else {
                return true;
            };
            // These builtins take precedence over registry dispatch.
            (args.is_empty() && iri.as_str() == super::MULTIPLICITY_FN_IRI)
                || (args.len() == 1 && super::XsdCast::from_iri(iri.as_ref()).is_some())
                || super::functions::lookup(iri.as_str()).is_none()
        }

        #[cfg(feature = "window-functions")]
        fn aggregate(&mut self, a: &spargebra::algebra::AggregateExpression) -> bool {
            use spargebra::algebra::{AggregateExpression, AggregateFunction};
            match a {
                AggregateExpression::FunctionCall { name: AggregateFunction::Custom(iri), .. } => {
                    super::aggregates::lookup(iri.as_str()).is_none()
                }
                _ => true,
            }
        }
    }
    if b.max_rows.is_none() && b.max_bytes.is_none() {
        return true;
    }
    // A projection over a basic graph pattern has no calls to repeat.
    let inner = match pattern {
        GraphPattern::Project { inner, .. } => inner.as_ref(),
        _ => pattern,
    };
    matches!(inner, GraphPattern::Bgp { .. })
        || crate::algebra_walk::all_pattern(inner, &mut Repeatable)
}

/// Avoid opening index ranges for a plan that cannot be used.
/// This read leaves the choice of plan to the executor.
#[cfg(any(not(target_arch = "wasm32"), feature = "dp-planner", feature = "value-join"))]
pub(super) fn ordinary_plan_required() -> bool {
    ACTIVE.with(|a| {
        let limits = a.get();
        limits.working_set_limited() && !limits.restartable
    })
}

/// Must this query keep the plan whose intermediate results its row or byte
/// cap has always measured? Ask before choosing another plan, and charge the
/// rows that plan holds. [`with_dialect`] repeats the query if they
/// exceed a cap. Updates and nested evaluations under [`with_budget`] cannot
/// start over. A path with the same rows at every check needs no permission.
#[cfg_attr(
    all(
        target_arch = "wasm32",
        not(any(
            feature = "algebra-rewrite",
            feature = "value-join",
            feature = "dp-planner"
        ))
    ),
    allow(dead_code)
)]
#[inline]
pub(in crate::exec) fn keep_ordinary_plan() -> bool {
    ACTIVE.with(|a| {
        let mut limits = a.get();
        if !limits.working_set_limited() {
            return false;
        }
        if limits.restartable && !limits.replanned {
            // The ordinary plan has already failed. Do not repeat it.
            if failure().is_some() {
                return true;
            }
            limits.replanned = true;
            a.set(limits);
        }
        !limits.restartable
    })
}

/// A computed sort or fold can retry on the same input. Restarting the whole query for
/// its scratch space could lose an earlier index scan that was needed to meet the cap.
/// The caller must leave the rows untouched on decline and discard any speculative terms.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn with_computed_scratch<T>(
    computed: bool,
    attempt: impl FnOnce() -> Result<Option<T>, String>,
) -> Result<Option<T>, String> {
    if !computed || !working_set_limited() {
        return attempt();
    }
    check(0)?;
    let previous = replanned();
    if keep_ordinary_plan() {
        return Ok(None);
    }
    let mark = byte_savepoint();
    let refused = STRING_REFUSED.get();
    let result = attempt();
    // Later operators see the same plan choices and successful interns as on the ordinary path.
    ACTIVE.with(|a| {
        a.set(Limits {
            replanned: previous,
            ..a.get()
        })
    });
    if matches!(
        failure(),
        Some(QueryFailure::Budget(
            BudgetExceeded::Rows | BudgetExceeded::Bytes
        ))
    ) {
        #[cfg(test)]
        COMPUTED_FALLBACK.set(match failure() {
            Some(QueryFailure::Budget(why)) => Some(why),
            _ => None,
        });
        restore_bytes(mark);
        STRING_REFUSED.set(refused);
        check(0)?;
        return Ok(None);
    }
    result
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    pub(super) static COMPUTED_FALLBACK: Cell<Option<BudgetExceeded>> = const { Cell::new(None) };
}

/// Charge an intermediate result as soon as it is complete, at its own width.
/// The ordinary plan leaves some of them to the next operator, so this only
/// applies while the query can still start over. The failure is sticky.
#[inline]
pub(in crate::exec) fn charge_intermediate(rows: usize, width_in_ids: usize) {
    if replanned() {
        let _ = check_with_width(rows, width_in_ids);
    }
}

/// Check a proposed lookup table before a probe commits to using it.
#[cfg(any(test, feature = "value-join", not(target_arch = "wasm32")))]
#[inline]
pub(super) fn scratch_fits(bytes: usize) -> bool {
    let limits = ACTIVE.with(Cell::get);
    bytes.saturating_add(limits.extra_bytes) <= limits.max_bytes
}

/// Charge the `bytes` of a lookup structure that the ordinary plan
/// does not build. It holds no rows, so it only counts towards the byte cap.
/// The bitmaps in `compose` and `next_keys` are covered by their input
/// charge, since each uses at most one row's size per input row.
#[cfg(any(test, feature = "value-join", not(target_arch = "wasm32")))]
#[inline]
pub(in crate::exec) fn charge_scratch(bytes: usize) {
    if replanned() && !scratch_fits(bytes) {
        EXCEEDED.with(|e| {
            if e.get().is_none() {
                e.set(Some(BudgetExceeded::Bytes));
            }
        });
    }
}

#[inline]
pub(in crate::exec) fn strict_numeric() -> bool {
    ACTIVE.with(|a| a.get().strict_numeric_capacity)
}

#[inline]
pub(in crate::exec) fn temporal_capacity_active() -> bool {
    ACTIVE.with(|active| active.get().temporal_year_range.is_some())
}

/// Returns `true` when a budget is currently installed (even if not yet exhausted).
/// The columnar path uses this for the I3 fallback rule: when a budget is armed the
/// seam declines to the scalar path (the scalar debit schedule is not uniform-per-row
/// inside `apply_filter`, so the `k = min(batch_len, budget_remaining)` prefix rule
/// cannot be applied; the fallback is budget-armed ⇒ decline per the design record
/// `research/vector-at-a-time-m4-completion-design.md` §1 I3). (sq-pntvh.5)
#[cfg_attr(not(feature = "vectorized"), allow(dead_code))]
#[inline]
pub(crate) fn active() -> bool {
    ACTIVE.with(|c| c.get().on)
}

/// Rows that can still fit in an intermediate at its output width.
#[cfg(feature = "dp-planner")]
pub(super) fn admitted_rows(width_in_ids: usize) -> usize {
    let a = ACTIVE.with(Cell::get);
    if a.max_bytes == usize::MAX {
        return a.max_rows;
    }
    let width = width_in_ids.max(1).saturating_mul(BYTES_PER_ID);
    a.max_rows
        .min(a.max_bytes.saturating_sub(a.extra_bytes) / width)
}

/// Caps a speculative `Vec` pre-allocation while a budget is active, so a
/// budgeted cross-product cannot allocate its full (possibly astronomical)
/// output up front before the first cooperative check fires. Honours BOTH the
/// row cap and (via `byte_width`) the byte cap — whichever admits fewer rows.
#[inline]
pub(crate) fn cap_alloc(cap: usize) -> usize {
    let a = ACTIVE.with(|c| c.get());
    if !a.on {
        return cap;
    }
    // Rows the byte cap still admits, given the current width and accrued extra.
    let by_bytes = a
        .max_bytes
        .saturating_sub(a.extra_bytes)
        .checked_div(a.byte_width.max(1))
        .unwrap_or(usize::MAX)
        .saturating_add(1);
    cap.min(a.max_rows.saturating_add(1)).min(by_bytes).min(1 << 20)
}

// Reentrant scopes must restore the complete owning frame.
#[cfg(test)]
mod nested_budget_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn capacity_failure_is_sticky_and_nested_scopes_restore_it() {
        let parent = QueryBudget { temporal_year_range: Some((1, 10)), ..QueryBudget::unlimited() };
        with_budget(&parent, || {
            assert!(fail_capacity(EvaluationCapacity::TemporalYear).is_err());
            with_budget(&QueryBudget::unlimited(), || assert!(check(0).is_ok()));
            assert_eq!(check(0).unwrap_err(), "query evaluation capacity exceeded (temporal-year)");
            assert!(exhausted(0));
        });
        with_budget(&parent, || assert!(check(0).is_ok()));
    }

    #[test]
    fn check_row_looks_at_the_limits_once_in_a_while_and_then_keeps_failing() {
        let cancelled = QueryBudget {
            cancel: Some(Arc::new(AtomicBool::new(true))),
            ..QueryBudget::unlimited()
        };
        with_budget(&cancelled, || {
            let first = (0..ROWS_PER_CHECK).position(|_| check_row().is_err());
            assert!(first.is_some());
            assert_eq!(check_row(), check(0));
            assert_eq!(check_rows(0), check(0));
        });
        with_budget(&QueryBudget::unlimited(), || {
            assert!((0..2 * ROWS_PER_CHECK).all(|_| check_row().is_ok()));
        });
    }

    #[cfg(any(feature = "service", feature = "service-local"))]
    #[test]
    fn service_byte_rollback_cannot_refund_evaluation_capacity() {
        with_budget(&QueryBudget::unlimited(), || {
            let checkpoint = byte_savepoint();
            assert!(fail_capacity(EvaluationCapacity::TemporalYear).is_err());
            restore_bytes(checkpoint);
            assert!(check(0).unwrap_err().contains("evaluation capacity exceeded"));
        });
    }

    fn assert_state(want: Limits, sticky: Option<&'static str>) {
        let got = ACTIVE.with(Cell::get);
        assert_eq!(got.on, want.on);
        assert_eq!(got.max_rows, want.max_rows);
        assert_eq!(got.max_bytes, want.max_bytes);
        assert_eq!(got.byte_width, want.byte_width);
        assert_eq!(got.extra_bytes, want.extra_bytes);
        assert_eq!(got.cancel.map(|p| p.0), want.cancel.map(|p| p.0));
        #[cfg(not(target_arch = "wasm32"))]
        assert_eq!(got.deadline, want.deadline);
        assert_eq!(EXCEEDED.with(Cell::get).map(BudgetExceeded::label), sticky);
    }

    #[test]
    fn a_cap_exceeded_by_another_plan_repeats_the_query_once() {
        let rows = |max_rows| QueryBudget {
            max_rows: Some(max_rows),
            ..QueryBudget::unlimited()
        };
        // Two rows with the ordinary plan and `fast` with the other one.
        let run = |budget: &QueryBudget, fast: usize, commit: bool| {
            let mut plans = Vec::new();
            let result = with_query_budget(budget, crate::EbvSemantics::Rec2013, true, || {
                let ordinary = keep_ordinary_plan();
                #[cfg(any(feature = "dp-planner", feature = "value-join"))]
                assert_eq!(ordinary_plan_required(), ordinary);
                plans.push(ordinary);
                if commit {
                    commit_output();
                    #[cfg(any(feature = "dp-planner", feature = "value-join"))]
                    assert_eq!(ordinary_plan_required(), working_set_limited());
                    assert_eq!(keep_ordinary_plan(), working_set_limited());
                }
                check(if ordinary { 2 } else { fast })
            });
            (plans, result.is_ok())
        };
        for commit in [false, true] {
            assert_eq!(run(&rows(1), 1, commit), (vec![false], true));
            assert_eq!(run(&rows(3), 3, commit), (vec![false], true));
        }
        assert_eq!(run(&rows(2), 3, false), (vec![false, true], true));
        assert_eq!(run(&rows(1), 3, false), (vec![false, true], false));
        assert_eq!(run(&rows(2), 3, true), (vec![false], false));
        assert_eq!(run(&QueryBudget::unlimited(), 3, false), (vec![false], true));
        with_ordinary_plans(|| assert_eq!(run(&rows(1), 1, false), (vec![true], false)));

        // Neither the ordinary plan nor another cause repeats a query.
        for (budget, ask, failure) in [
            (rows(1), false, Some(BudgetExceeded::Rows)),
            (QueryBudget { cancel: Some(Arc::new(AtomicBool::new(true))), ..rows(9) }, true, Some(BudgetExceeded::Cancelled)),
            (rows(9), true, None),
        ] {
            let mut runs = 0;
            let result: Result<(), String> = with_query_budget(&budget, crate::EbvSemantics::Rec2013, true, || {
                runs += 1;
                assert!(!ask || !keep_ordinary_plan());
                check(2)?;
                Err("other".into())
            });
            assert!(result.is_err());
            assert_eq!((runs, EXCEEDED.with(Cell::get)), (1, None), "{failure:?}");
        }
        // Nor does a plan that is chosen after the ordinary one has failed.
        let mut runs = 0;
        let result = with_query_budget(&rows(1), crate::EbvSemantics::Rec2013, true, || {
            runs += 1;
            assert!(check(2).is_err());
            assert!(keep_ordinary_plan());
            check(0)
        });
        assert!(result.is_err());
        assert_eq!(runs, 1);
        // Updates and nested queries cannot start over.
        with_budget(&rows(1), || assert!(keep_ordinary_plan()));
        with_budget(&QueryBudget::unlimited(), || assert!(!keep_ordinary_plan()));
    }

    #[test]
    fn charges_beyond_the_ordinary_plan_only_apply_while_it_can_repeat() {
        let bytes = QueryBudget {
            max_bytes: Some(24),
            ..QueryBudget::unlimited()
        };
        for (rows, width, scratch, fits) in [(3, 2, 24, true), (4, 2, 0, false), (0, 0, 25, false)] {
            for ask in [false, true] {
                let mut runs = 0;
                let result = with_query_budget(&bytes, crate::EbvSemantics::Rec2013, true, || {
                    runs += 1;
                    let _ = ask && keep_ordinary_plan();
                    charge_intermediate(rows, width);
                    charge_scratch(scratch);
                    check(0)
                });
                assert_eq!(result, Ok(()));
                assert_eq!(runs, 1 + usize::from(ask && !fits), "{rows} {width} {scratch}");
            }
        }
    }

    #[test]
    fn check_with_width_restores_caller_width_on_success_and_error() {
        let budget = QueryBudget {
            max_bytes: Some(4 * BYTES_PER_ID),
            ..QueryBudget::unlimited()
        };
        with_budget(&budget, || {
            set_width(2);
            let caller = snapshot();

            assert_eq!(check_with_width(1, 3), Ok(()));
            assert_state(caller, None);
            assert_eq!(check(2), Ok(()));

            assert_eq!(
                check_with_width(2, 3),
                Err("query budget exceeded (max-bytes)".to_owned())
            );
            assert_state(caller, Some("max-bytes"));
        });
    }

    #[test]
    fn exact_parent_state_survives_three_levels_ok_err_and_unwind() {
        let outer = QueryBudget {
            max_rows: Some(7),
            max_bytes: Some(4096),
            ..QueryBudget::cancelled_by(Arc::new(AtomicBool::new(false)))
        };
        with_budget(&outer, || {
            set_width(5);
            add_bytes(37);
            let parent = snapshot();
            let child = QueryBudget {
                max_rows: Some(2),
                max_bytes: Some(128),
                ..QueryBudget::unlimited()
            };
            let result: Result<(), &str> = with_budget(&child, || {
                set_width(2);
                add_bytes(11);
                let middle = snapshot();
                with_budget(&QueryBudget::unlimited(), || {
                    assert_eq!(check(usize::MAX), Ok(()))
                });
                assert_state(middle, None);
                assert!(check(3).is_err());
                Err("child error")
            });
            assert_eq!(result, Err("child error"));
            assert_state(parent, None);
            let panic = std::panic::catch_unwind(|| {
                with_budget(&child, || {
                    add_bytes(1000);
                    panic!("controlled child unwind");
                })
            });
            assert!(panic.is_err());
            assert_state(parent, None);
            assert_eq!(check(7), Ok(()));
            assert!(check(8).is_err());
        });
        assert_state(OFF, None);
        let top_level_panic = std::panic::catch_unwind(|| {
            with_budget(&outer, || {
                set_width(9);
                add_bytes(5000);
                panic!("controlled top-level unwind");
            });
        });
        assert!(top_level_panic.is_err());
        assert_state(OFF, None);
    }

    #[test]
    fn sticky_parent_errors_survive_clean_and_exhausted_children() {
        for reason in ["max-rows", "max-bytes"] {
            let outer = QueryBudget {
                max_rows: Some(2),
                max_bytes: Some(128),
                ..QueryBudget::unlimited()
            };
            with_budget(&outer, || {
                if reason == "max-rows" {
                    assert!(check(3).is_err());
                } else {
                    add_bytes(129);
                }
                let parent = snapshot();
                with_budget(&QueryBudget::unlimited(), || {
                    assert_eq!(check(usize::MAX), Ok(()))
                });
                assert_state(parent, Some(reason));
                with_budget(
                    &QueryBudget::cancelled_by(Arc::new(AtomicBool::new(true))),
                    || {
                        assert_eq!(
                            check(0),
                            Err("query budget exceeded (cancelled)".to_owned())
                        );
                    },
                );
                assert_state(parent, Some(reason));
                assert_eq!(check(0), Err(format!("query budget exceeded ({})", reason)));
            });
            assert_state(OFF, None);
        }
    }

    #[test]
    fn live_parent_cancel_is_distinct_from_child_cancel() {
        let parent_flag = Arc::new(AtomicBool::new(false));
        let child_flag = Arc::new(AtomicBool::new(false));
        let outer = QueryBudget::cancelled_by(Arc::clone(&parent_flag));
        let child = QueryBudget::cancelled_by(Arc::clone(&child_flag));
        with_budget(&outer, || {
            let parent = snapshot();
            with_budget(&child, || {
                parent_flag.store(true, Ordering::Relaxed);
                assert_eq!(check(0), Ok(()));
                child_flag.store(true, Ordering::Relaxed);
                assert!(check(0).is_err());
            });
            assert_state(parent, None);
            assert_eq!(
                check(0),
                Err("query budget exceeded (cancelled)".to_owned())
            );
        });
        assert_state(OFF, None);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn expired_parent_deadline_returns_after_unlimited_child_without_sleep() {
        let parent = QueryBudget {
            deadline: Some(std::time::Instant::now()),
            ..QueryBudget::unlimited()
        };
        with_budget(&parent, || {
            with_budget(&QueryBudget::unlimited(), || assert_eq!(check(0), Ok(())));
            assert_eq!(check(0), Err("query budget exceeded (timeout)".to_owned()));
        });
        assert_state(OFF, None);
    }

    #[test]
    #[cfg(any(feature = "service", feature = "service-local"))]
    fn service_savepoint_brackets_a_fully_returned_nested_budget() {
        let parent = QueryBudget {
            max_bytes: Some(128),
            ..QueryBudget::unlimited()
        };
        with_budget(&parent, || {
            set_width(3);
            add_bytes(19);
            let original = snapshot();
            let mark = byte_savepoint();
            with_budget(&QueryBudget::unlimited(), || {
                assert_eq!(check(usize::MAX), Ok(()))
            });
            add_bytes(200);
            assert!(check(0).is_err());
            restore_bytes(mark);
            assert_state(original, None);
            assert_eq!(check(0), Ok(()));
        });
        assert_state(OFF, None);
    }

    #[test]
    fn snapshots_join_two_workers_before_parent_cancel_owner_returns() {
        let flag = Arc::new(AtomicBool::new(true));
        let parent = QueryBudget::cancelled_by(flag);
        with_budget(&parent, || {
            let snap = snapshot();
            let owner = std::thread::current().id();
            std::thread::scope(|scope| {
                let a = scope.spawn(|| (std::thread::current().id(), snap.why(0), check(0)));
                let b = scope.spawn(|| (std::thread::current().id(), snap.why(0), check(0)));
                let a = a.join().unwrap();
                let b = b.join().unwrap();
                assert_ne!(a.0, owner);
                assert_ne!(b.0, owner);
                assert_ne!(a.0, b.0);
                assert_eq!(a.1, Some(BudgetExceeded::Cancelled));
                assert_eq!(b.1, Some(BudgetExceeded::Cancelled));
                assert_eq!(a.2, Ok(()));
                assert_eq!(b.2, Ok(()));
            });
        });
        assert_state(OFF, None);
    }

    #[test]
    fn public_extension_nested_query_preserves_outer_cancel() {
        use oxrdf::{Literal, Term};
        use sparq_core::Graph;
        use std::sync::atomic::AtomicUsize;
        for inner in 0..5 {
            let graph = Graph::load_str("", "turtle").unwrap();
            let nested = Graph::load_str("", "turtle").unwrap();
            let flag = Arc::new(AtomicBool::new(false));
            let calls = Arc::new(AtomicUsize::new(0));
            let callback_flag = Arc::clone(&flag);
            let callback_calls = Arc::clone(&calls);
            let owner = std::thread::current().id();
            let mut functions = crate::FunctionRegistry::new();
            functions.register("urn:nested", move |_| {
                // Pin this one-row plan to serial callback evaluation: the
                // nested call must overwrite the same TLS as the outer query.
                assert_eq!(std::thread::current().id(), owner);
                callback_calls.fetch_add(1, Ordering::Relaxed);
                match inner {
                    0 => {}
                    1 => {
                        assert_eq!(crate::query(&nested, "ASK {}").unwrap().rows.len(), 1);
                    }
                    2 => {
                        let child = QueryBudget {
                            max_rows: Some(1),
                            ..QueryBudget::unlimited()
                        };
                        assert_eq!(
                            crate::query_with_budget(&nested, "ASK {}", &child)
                                .unwrap()
                                .rows
                                .len(),
                            1
                        );
                    }
                    3 => {
                        // Parse rejection occurs before a child budget is installed.
                        assert!(crate::query(&nested, "not SPARQL").is_err());
                    }
                    _ => {
                        // This valid graph form reaches the error
                        // arm inside query_prepared_with_budget's budget scope.
                        let sparql = "CONSTRUCT { ?s ?p ?o } WHERE {}";
                        assert!(crate::PreparedQuery::parse(sparql).unwrap().is_graph_form());
                        let outer = ACTIVE.with(Cell::get);
                        assert_eq!(
                            crate::query(&nested, sparql).unwrap_err(),
                            "only SELECT and ASK queries are supported"
                        );
                        assert_state(outer, None);
                    }
                }
                callback_flag.store(true, Ordering::Relaxed);
                Ok(Term::Literal(Literal::from(7)))
            });
            let result = crate::query_with_functions_and_budget(
                &graph,
                "SELECT (<urn:nested>() AS ?value) WHERE {}",
                &functions,
                &QueryBudget::cancelled_by(flag),
            );
            assert_eq!(calls.load(Ordering::Relaxed), 1);
            assert_eq!(
                result.unwrap_err(),
                "query budget exceeded (cancelled)",
                "inner={}",
                inner
            );
            assert_eq!(crate::query(&graph, "ASK {}").unwrap().rows.len(), 1);
        }
    }
}

/// (sq-qk6ac) Direct tests for `Limits::why` — the pure gate the
/// rayon-parallel loops poll. Its contract has two load-bearing halves: it agrees
/// with `Limits::worker_check`, and its reason string is EXACTLY the one `check` would raise,
/// so a worker that abandons its share of the work reports the same error the
/// installing thread would (never a fabricated one, and never a guessed result).
#[cfg(test)]
mod snapshot_reason_tests {
    use super::*;
    use std::sync::Arc;

    /// Asserts that under `budget` the snapshot reports `want` at `rows`, that `worker_check`
    /// agrees, and that the reason is the very string `check` puts in its error.
    fn assert_reason(budget: &QueryBudget, rows: usize, want: &'static str) {
        with_budget(budget, || {
            let snap = snapshot();
            assert_eq!(snap.why(rows).map(BudgetExceeded::label), Some(want), "wrong snapshot reason for {}", want);
            assert_eq!(snap.worker_check(rows).unwrap_err().label(), want);
            assert_eq!(
                check(rows),
                Err(format!("query budget exceeded ({})", want)),
                "the worker-visible reason must match the on-thread error for {}",
                want
            );
        })
    }

    /// `why` and `worker_check` are one decision, and an unbudgeted snapshot never trips.
    #[test]
    fn unbudgeted_snapshot_has_no_reason() {
        let budget = QueryBudget::unlimited();
        with_budget(&budget, || {
            let snap = snapshot();
            assert_eq!(snap.why(0), None, "an unlimited budget must report no reason");
            assert_eq!(snap.why(usize::MAX), None, "no row cap ⇒ no reason at any row count");
            assert_eq!(snap.worker_check(usize::MAX), Ok(()));
        })
    }

    /// Each limit reports ITS OWN reason, and the string matches `check`'s message.
    #[test]
    fn each_limit_reports_the_reason_check_would_raise() {
        let rows_capped = QueryBudget { max_rows: Some(4), ..QueryBudget::unlimited() };
        assert_reason(&rows_capped, 5, "max-rows");
        let bytes_capped =
            QueryBudget { max_bytes: Some(BYTES_PER_ID), ..QueryBudget::unlimited() };
        assert_reason(&bytes_capped, 2, "max-bytes");
        let cancelled = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(true)));
        assert_reason(&cancelled, 0, "cancelled");
    }

    /// The wall-clock arm (native only: `Instant` does not exist in a wasm budget).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_elapsed_deadline_reports_timeout() {
        let budget = QueryBudget {
            deadline: Some(std::time::Instant::now() - std::time::Duration::from_secs(1)),
            ..QueryBudget::unlimited()
        };
        assert_reason(&budget, 0, "timeout");
    }

    /// The reason a limit does NOT report: an under-limit row count leaves the
    /// snapshot clean, so the gate cannot abandon work a budget still admits.
    #[test]
    fn a_limit_not_yet_crossed_reports_nothing() {
        let budget = QueryBudget { max_rows: Some(4), ..QueryBudget::unlimited() };
        with_budget(&budget, || {
            let snap = snapshot();
            assert_eq!(snap.why(4), None, "a row count AT the cap is still admitted");
            assert_eq!(snap.why(5), Some(BudgetExceeded::Rows), "one past the cap trips");
        })
    }

    /// The crux the parallel verdict loop depends on: a WORKER thread has no budget
    /// installed, so its thread-local poll is blind — only the captured snapshot can
    /// see the cancellation, and it names the same reason as the installing thread.
    #[test]
    fn snapshot_is_the_only_signal_a_worker_thread_can_see() {
        let flag = Arc::new(AtomicBool::new(true));
        let budget = QueryBudget::cancelled_by(Arc::clone(&flag));
        with_budget(&budget, || {
            let snap = snapshot();

            let (worker_poll, worker_reason) = std::thread::scope(|s| {
                s.spawn(|| (check(0), snap.why(0))).join().expect("worker must not panic")
            });
            assert_eq!(worker_poll, Ok(()), "the thread-local budget is invisible to a worker");
            assert_eq!(
                worker_reason,
                Some(BudgetExceeded::Cancelled),
                "the captured snapshot must carry the cancellation across threads"
            );
            assert_eq!(check(0), Err("query budget exceeded (cancelled)".to_owned()));
        })
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use sparq_core::Graph;
    use std::sync::{Arc, Barrier};
    use std::time::{Duration, Instant};

    #[test]
    fn cancel_flag_zero_vs_one_trips_both_poll_paths() {
        let flag = Arc::new(AtomicBool::new(false));
        let budget = QueryBudget::unlimited().with_cancel(Arc::clone(&flag));
        with_budget(&budget, || {
            assert!(
                snapshot().worker_check(0).is_ok(),
                "false control must not trip the rayon snapshot"
            );
            assert_eq!(
                check(0),
                Ok(()),
                "false control must not trip the local poll"
            );

            flag.store(true, Ordering::Relaxed);
            assert_eq!(snapshot().worker_check(0), Err(BudgetExceeded::Cancelled));
            assert_eq!(
                check(0),
                Err("query budget exceeded (cancelled)".to_owned())
            );
            assert_eq!(EXCEEDED.with(Cell::get), Some(BudgetExceeded::Cancelled));
        })
    }

    #[test]
    fn cancel_from_another_thread_stops_large_query_promptly() {
        let mut nt = String::new();
        for i in 0..12_000 {
            nt.push_str(&format!("<http://ex/s{i}> <http://ex/p> <http://ex/o{i}> .\n"));
        }
        let graph = Graph::load_str(&nt, "ntriples").expect("test graph parses");
        let flag = Arc::new(AtomicBool::new(false));
        let budget = QueryBudget::unlimited().with_cancel(Arc::clone(&flag));
        let started = Arc::new(Barrier::new(2));
        let worker_started = Arc::clone(&started);

        let worker = std::thread::spawn(move || {
            worker_started.wait();
            crate::query_with_budget(
                &graph,
                "SELECT ?s ?x WHERE { ?s <http://ex/p> ?o . ?x <http://ex/p> ?y }",
                &budget,
            )
            .map(|_| ())
        });

        started.wait();
        let cancelled_at = Instant::now();
        flag.store(true, Ordering::Relaxed);
        let result = worker.join().expect("query worker must not panic");
        assert_eq!(result, Err("query budget exceeded (cancelled)".to_owned()));
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(5),
            "cancelled query did not return within the cooperative bound"
        );
    }

    #[test]
    fn cancelled_query_does_not_leak_flag_into_next_query_on_same_thread() {
        let graph = Graph::load_str("<http://ex/s> <http://ex/p> <http://ex/o> .", "ntriples")
            .expect("test graph parses");
        let cancelled = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(true)));
        let query = "SELECT * WHERE { ?s ?p ?o }";

        assert_eq!(
            crate::query_with_budget(&graph, query, &cancelled).map(|_| ()),
            Err("query budget exceeded (cancelled)".to_owned())
        );
        let clean = crate::query_with_budget(&graph, query, &QueryBudget::unlimited())
            .expect("guard must clear the stale cancellation pointer");
        assert_eq!(clean.len(), 1);
    }
}
