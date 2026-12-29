//! The state of a query that lives in thread-locals, for the Rayon workers that evaluate its
//! expressions. An expression can hold `EXISTS`, which evaluates any pattern: a worker without
//! this state would ignore the dataset view, the SERVICE allowlist and the query's limits.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A copy of the initiating thread's state. Every parallel loop that evaluates expressions takes
/// one, holds [`enter`](Self::enter)'s guard while it does, and passes its result to
/// [`finish`](Self::finish). The loop must be joined before the query's budget is dropped.
pub(super) struct WorkerState {
    limits: budget::Limits,
    /// Bytes of computed terms that the workers' runs have added so far.
    charged: AtomicUsize,
    replanned: AtomicBool,
    functions: Option<Arc<crate::FunctionRegistry>>,
    view: view::State,
    spatial: Option<Arc<dyn crate::SpatialProvider>>,
    #[cfg(feature = "service")]
    service: sparq_engine_service::service::ServiceScope,
    #[cfg(feature = "service-local")]
    local_services: Option<Arc<crate::LocalServiceRegistry>>,
    #[cfg(feature = "window-functions")]
    aggregates: Option<Arc<crate::CustomAggregateRegistry>>,
    #[cfg(not(target_arch = "wasm32"))]
    now: Option<i64>,
    base: Option<oxiri::Iri<String>>,
    failure: Mutex<Option<crate::QueryFailure>>,
}

impl WorkerState {
    pub(super) fn capture() -> Self {
        Self {
            limits: budget::snapshot(),
            charged: AtomicUsize::new(0),
            replanned: AtomicBool::new(false),
            functions: functions::snapshot(),
            view: view::snapshot(),
            spatial: spatial::snapshot(),
            #[cfg(feature = "service")]
            service: sparq_engine_service::service::ServiceScope::capture(),
            #[cfg(feature = "service-local")]
            local_services: local_services::snapshot(),
            #[cfg(feature = "window-functions")]
            aggregates: aggregates::snapshot(),
            #[cfg(not(target_arch = "wasm32"))]
            now: query_now::snapshot(),
            base: query_base_snapshot(),
            failure: Mutex::new(None),
        }
    }

    /// Applies the state on this thread until the guard drops. It fits `map_init`, which keeps one
    /// guard for a run of items.
    pub(super) fn enter(&self) -> Entered<'_> {
        let charged = self.charged.load(Ordering::Relaxed);
        Entered {
            state: self,
            charged,
            _limits: budget::worker_install(&self.limits, charged),
            _functions: functions::worker_install(&self.functions),
            _view: view::worker_install(&self.view),
            _spatial: spatial::worker_install(&self.spatial),
            #[cfg(feature = "service")]
            _service: self.service.install(),
            #[cfg(feature = "service-local")]
            _local_services: local_services::worker_install(&self.local_services),
            #[cfg(feature = "window-functions")]
            _aggregates: aggregates::worker_install(&self.aggregates),
            #[cfg(not(target_arch = "wasm32"))]
            _now: query_now::worker_install(self.now),
            _base: query_base_worker_install(&self.base),
        }
    }

    /// The loop's result, or the error of a limit that a worker met. A worker stops early at a
    /// limit, so its rows are not the answer. What the workers added counts for the query, so that
    /// a byte limit does not depend on how the rows were shared out.
    pub(super) fn finish<T>(self, result: Result<T, String>) -> Result<T, String> {
        // A worker may have chosen another plan inside EXISTS. Even a
        // successful run can put the combined byte charge over the cap.
        if self.replanned.into_inner() {
            budget::record_worker_replan();
        }
        match self.failure.into_inner().unwrap_or_else(|e| e.into_inner()) {
            Some(failure) => Err(budget::worker_failed(failure)),
            None => {
                budget::add_bytes(self.charged.into_inner());
                let result = result?;
                budget::check(0)?;
                Ok(result)
            }
        }
    }
}

/// See [`WorkerState::enter`].
pub(super) struct Entered<'a> {
    state: &'a WorkerState,
    charged: usize,
    _limits: budget::Guard<'a>,
    _functions: functions::WorkerGuard,
    _view: Option<view::Guard>,
    _spatial: spatial::WorkerGuard,
    #[cfg(feature = "service")]
    _service: sparq_engine_service::service::ServiceScopeGuard,
    #[cfg(feature = "service-local")]
    _local_services: local_services::WorkerGuard,
    #[cfg(feature = "window-functions")]
    _aggregates: aggregates::WorkerGuard,
    #[cfg(not(target_arch = "wasm32"))]
    _now: query_now::WorkerGuard,
    _base: QueryBaseGuard,
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        // This runs before the fields drop, so the limits still are the query's.
        if budget::replanned() {
            self.state.replanned.store(true, Ordering::Relaxed);
        }
        let added = budget::worker_charge(&self.state.limits, self.charged);
        self.state.charged.fetch_add(added, Ordering::Relaxed);
        if let Some(failure) = budget::failure() {
            self.state.failure.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(failure);
        }
    }
}
