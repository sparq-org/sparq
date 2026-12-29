//! One change to the Solid storage at a time, and the storage generation a query reads.
//!
//! A mutation handler takes the gate before it authorizes the request and evaluates the
//! preconditions, and keeps it until its commit, so no other change through this server comes
//! between the check and the commit it allowed. The gate is part of every feature profile: a
//! conditional write relies on it whether or not the query endpoint is built.

use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(not(target_arch = "wasm32"))]
mod lock {
    //! A fair lock: neither changes nor queries starve the other.
    pub(super) type Lock = tokio::sync::RwLock<()>;
    pub(super) type Exclusive<'a> = tokio::sync::RwLockWriteGuard<'a, ()>;
    #[cfg(feature = "sparql-endpoint")]
    pub(super) type Shared<'a> = tokio::sync::RwLockReadGuard<'a, ()>;

    pub(super) async fn exclusive(lock: &Lock) -> Exclusive<'_> {
        lock.write().await
    }
    #[cfg(feature = "sparql-endpoint")]
    pub(super) async fn shared(lock: &Lock) -> Shared<'_> {
        lock.read().await
    }
}

#[cfg(target_arch = "wasm32")]
mod lock {
    //! The portable profile has no `tokio`. This lock has no shared mode, so its queries take turns.
    pub(super) type Lock = futures_util::lock::Mutex<()>;
    pub(super) type Exclusive<'a> = futures_util::lock::MutexGuard<'a, ()>;
    #[cfg(feature = "sparql-endpoint")]
    pub(super) type Shared<'a> = Exclusive<'a>;

    pub(super) async fn exclusive(lock: &Lock) -> Exclusive<'_> {
        lock.lock().await
    }
    #[cfg(feature = "sparql-endpoint")]
    pub(super) use exclusive as shared;
}

#[derive(Default)]
pub(crate) struct WriteGate {
    lock: lock::Lock,
    /// Moves when a change is admitted, before it can touch the store.
    generation: AtomicU64,
}

impl WriteGate {
    /// Admit a change: no other runs until the guard is dropped.
    pub(crate) async fn change(&self) -> lock::Exclusive<'_> {
        let guard = lock::exclusive(&self.lock).await;
        self.generation.fetch_add(1, Ordering::AcqRel);
        guard
    }

    /// The generation the last completed change left. A `barrier` keeps further changes waiting
    /// until the snapshot is dropped; without one they proceed, and
    /// [`unchanged`](Snapshot::unchanged) tells whether any did.
    #[cfg(feature = "sparql-endpoint")]
    pub(crate) async fn snapshot(&self, barrier: bool) -> Snapshot<'_> {
        let guard = lock::shared(&self.lock).await;
        Snapshot {
            generation: self.generation.load(Ordering::Acquire),
            gate: self,
            _barrier: barrier.then_some(guard),
        }
    }
}

#[cfg(feature = "sparql-endpoint")]
pub(crate) struct Snapshot<'a> {
    gate: &'a WriteGate,
    generation: u64,
    _barrier: Option<lock::Shared<'a>>,
}

#[cfg(feature = "sparql-endpoint")]
impl Snapshot<'_> {
    /// Whether no change was admitted since the snapshot was taken.
    pub(crate) fn unchanged(&self) -> bool {
        self.gate.generation.load(Ordering::Acquire) == self.generation
    }
}

#[cfg(all(test, feature = "sparql-endpoint", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use futures_util::FutureExt as _;

    #[tokio::test]
    async fn a_change_overtakes_a_snapshot_and_waits_for_a_barrier() {
        let gate = WriteGate::default();
        let snapshot = gate.snapshot(false).await;
        assert!(snapshot.unchanged());
        let change = gate.change().now_or_never().expect("no barrier stands");
        assert!(!snapshot.unchanged());
        assert!(
            gate.snapshot(false).now_or_never().is_none(),
            "a snapshot starts between changes"
        );
        drop(change);

        let barrier = gate.snapshot(true).await;
        assert!(gate.change().now_or_never().is_none());
        assert!(barrier.unchanged());
        drop(barrier);
        assert!(gate.change().now_or_never().is_some());
    }

    #[tokio::test]
    async fn changes_run_one_at_a_time() {
        let gate = WriteGate::default();
        let first = gate.change().await;
        assert!(gate.change().now_or_never().is_none());
        drop(first);
        assert!(gate.change().now_or_never().is_some());
    }
}
