//! Process-wide counters shared by the single-threaded allocation benchmarks.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

// --------------------------------------------------------------------------- //
// Counting allocator
// --------------------------------------------------------------------------- //

/// `#[global_allocator]` wrapper that tracks allocation counts and peak live bytes.
///
/// Counters can be reset before each measurement window via [`counters_reset`], and
/// snapshotted after via [`counters_snap`]. All atomics use `Relaxed` ordering: only
/// the FINAL snapshot (not any intermediate ordering of operations *between* the
/// allocator calls) matters for the series values, and on a single thread (our
/// mandatory single-rayon-thread configuration) all operations are sequentially
/// consistent regardless of the atomic ordering specified.
///
/// `LIVE_BYTES` is a SIGNED delta from the reset point (net bytes allocated minus
/// bytes freed since the last `counters_reset`). It can transiently go negative if
/// a deallocation frees memory that was allocated before the reset (e.g. the graph
/// dropping a temporary). `PEAK_BYTES` tracks the maximum of `max(LIVE_BYTES, 0)`
/// observed since the last reset — the high-water mark of *additional* heap held
/// by the query call.
struct CountingAlloc;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
/// Net live bytes since last `counters_reset`. Signed to tolerate deallocs of
/// pre-reset allocations without wrapping.
static LIVE_BYTES: AtomicI64 = AtomicI64::new(0);
static PEAK_BYTES: AtomicU64 = AtomicU64::new(0);

/// Reset all counters to 0. Call immediately before the operation under measurement.
pub fn counters_reset() {
    ALLOC_COUNT.store(0, Ordering::Relaxed);
    LIVE_BYTES.store(0, Ordering::Relaxed);
    PEAK_BYTES.store(0, Ordering::Relaxed);
}

/// Snapshot the current counter state. Call immediately after the operation.
/// Returns `(alloc_count, peak_bytes)`.
pub fn counters_snap() -> (u64, u64) {
    (
        ALLOC_COUNT.load(Ordering::Relaxed),
        PEAK_BYTES.load(Ordering::Relaxed),
    )
}

/// Update `PEAK_BYTES` if `candidate` exceeds the current peak.
#[inline]
fn update_peak(candidate: u64) {
    let mut peak = PEAK_BYTES.load(Ordering::Relaxed);
    while candidate > peak {
        match PEAK_BYTES.compare_exchange_weak(
            peak,
            candidate,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(current) => peak = current,
        }
    }
}

// SAFETY: Delegates every call to `System`; adds only atomic counter updates.
// No memory safety invariants are broken.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded to `System`; caller guarantees layout is valid.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            let live = LIVE_BYTES.fetch_add(layout.size() as i64, Ordering::Relaxed)
                + layout.size() as i64;
            if live > 0 {
                update_peak(live as u64);
            }
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded to `System`.
        unsafe { System.dealloc(ptr, layout) };
        LIVE_BYTES.fetch_sub(layout.size() as i64, Ordering::Relaxed);
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded to `System`.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            let live = LIVE_BYTES.fetch_add(layout.size() as i64, Ordering::Relaxed)
                + layout.size() as i64;
            if live > 0 {
                update_peak(live as u64);
            }
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded to `System`; caller guarantees layout and new_size are valid.
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            // A successful realloc implicitly frees the old block and allocates new_size.
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            let delta = new_size as i64 - layout.size() as i64;
            let live = LIVE_BYTES.fetch_add(delta, Ordering::Relaxed) + delta;
            if live > 0 {
                update_peak(live as u64);
            }
        }
        // If new_ptr is null the old block is still alive: no counter update needed.
        new_ptr
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;
