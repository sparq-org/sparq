use std::cell::{Cell, RefCell};

/// One traced operator (pre-order position + depth reconstruct the tree).
pub(crate) struct Node {
    pub(crate) label: String,
    pub(crate) depth: usize,
    pub(crate) rows: usize,
    pub(crate) nanos: u64,
    /// The planner's estimated output cardinality for this operator, when the
    /// operator has a cardinality model (BGP nodes); `None` for operators whose
    /// output size the planner does not estimate. Used by the structured EXPLAIN
    /// (`explain-json`) to compute the per-operator q-error; the text trace
    /// ignores it. Present only under `explain-json` so the default trace node is
    /// byte-identical. sq-u4lgr
    #[cfg(feature = "explain-json")]
    pub(crate) est: Option<f64>,
}

/// Measures how long an operator runs.
///
/// `Instant` panics on wasm32-unknown-unknown. The host's clock is read there with the
/// feature `wasm-trace-clock`. Without it every time is 0.
pub(crate) struct Timer {
    #[cfg(not(target_arch = "wasm32"))]
    start: std::time::Instant,
    #[cfg(target_arch = "wasm32")]
    start: f64,
}

impl Timer {
    pub(crate) fn start() -> Timer {
        #[cfg(not(target_arch = "wasm32"))]
        let start = std::time::Instant::now();
        #[cfg(target_arch = "wasm32")]
        let start = host_millis();
        Timer { start }
    }

    pub(crate) fn nanos(&self) -> u64 {
        #[cfg(not(target_arch = "wasm32"))]
        let nanos = self.start.elapsed().as_nanos() as u64;
        #[cfg(target_arch = "wasm32")]
        let nanos = ((host_millis() - self.start) * 1e6) as u64;
        nanos
    }
}

/// `performance.now()`, or 0 for a host without it.
#[cfg(all(target_arch = "wasm32", feature = "wasm-trace-clock"))]
fn host_millis() -> f64 {
    use js_sys::wasm_bindgen::prelude::*;
    #[wasm_bindgen(wasm_bindgen = js_sys::wasm_bindgen)]
    extern "C" {
        #[wasm_bindgen(catch, js_namespace = performance)]
        fn now() -> Result<f64, JsValue>;
    }
    now().unwrap_or(0.0)
}

#[cfg(all(target_arch = "wasm32", not(feature = "wasm-trace-clock")))]
fn host_millis() -> f64 {
    0.0
}

thread_local! {
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    static NODES: RefCell<Vec<Node>> = const { RefCell::new(Vec::new()) };
}

/// Disables tracing (and clears any partial trace) when the installing entry
/// point returns — also on error/unwind, so a failed query never leaks a trace.
pub(crate) struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        ENABLED.with(|e| e.set(false));
        DEPTH.with(|d| d.set(0));
        NODES.with(|n| n.borrow_mut().clear());
    }
}

pub(crate) fn install() -> Guard {
    ENABLED.with(|e| e.set(true));
    DEPTH.with(|d| d.set(0));
    NODES.with(|n| n.borrow_mut().clear());
    Guard
}

#[inline]
pub(crate) fn enabled() -> bool {
    ENABLED.with(|e| e.get())
}

/// Opens a node, returning its index for [`exit`] to fill in.
pub(crate) fn enter(label: String) -> usize {
    let depth = DEPTH.with(|d| {
        let v = d.get();
        d.set(v + 1);
        v
    });
    let index = NODES.with(|n| {
        let mut n = n.borrow_mut();
        n.push(Node {
            label,
            depth,
            rows: 0,
            nanos: 0,
            #[cfg(feature = "explain-json")]
            est: None,
        });
        n.len() - 1
    });
    // Every node needs its own cap flags, whichever operator opened it.
    #[cfg(feature = "value-join")]
    super::eqjoin::trace_enter(index);
    index
}

pub(crate) fn exit(idx: usize, rows: usize, nanos: u64) {
    DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    NODES.with(|n| {
        if let Some(node) = n.borrow_mut().get_mut(idx) {
            node.rows = rows;
            node.nanos = nanos;
        }
    });
}

/// Name the plan only after the provider has accepted it. Geometry paths
/// can already have added child nodes below this FILTER.
#[cfg(feature = "spatial-join")]
pub(super) fn component_join(kind: &str) {
    if enabled() {
        let depth = DEPTH.with(Cell::get);
        NODES.with_borrow_mut(|nodes| {
            if let Some(node) = nodes.iter_mut().rev().find(|n| n.depth + 1 == depth) {
                if node.label.starts_with("BGP") {
                    node.label = format!("BGP [component {kind} join]");
                } else {
                    node.label.push_str(&format!(" [component {kind} join]"));
                }
            }
        });
    }
}

/// Attach the resolved probes to the current BGP in both ANALYZE formats.
#[cfg(feature = "value-join")]
pub(super) fn literal_seed(graph: &super::Graph, plan: &super::eqjoin::LiteralSeed) {
    NODES.with_borrow_mut(|nodes| {
        if let Some(node) = nodes.last_mut() {
            plan.describe_probes(graph, &mut node.label);
        }
    });
}

/// Records the planner's estimated output cardinality for the node opened at
/// `idx` (called by `eval_graph_pattern_traced` only when the BGP estimate is
/// computed). Separate from [`exit`] so the estimate is captured at ENTER time,
/// before the (recursive) child evaluation runs. sq-u4lgr
#[cfg(feature = "explain-json")]
pub(crate) fn set_est(idx: usize, est: f64) {
    NODES.with(|n| {
        if let Some(node) = n.borrow_mut().get_mut(idx) {
            node.est = Some(est);
        }
    });
}

/// Commit the input order and direction only once the plan finishes.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn rename(index: usize, label: String) {
    NODES.with_borrow_mut(|nodes| {
        if let Some(node) = nodes.get_mut(index) {
            node.label = label;
        }
    });
}

/// Discard the children of a path group when the written order takes over.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn checkpoint() -> usize {
    NODES.with_borrow(Vec::len)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn rewind(mark: usize) {
    NODES.with_borrow_mut(|nodes| nodes.truncate(mark));
}

/// Drains the recorded nodes (pre-order). Call before the guard drops.
pub(crate) fn take() -> Vec<Node> {
    NODES.with(|n| std::mem::take(&mut *n.borrow_mut()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_timer_counts_nanoseconds() {
        let timer = super::Timer::start();
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(timer.nanos() >= 2_000_000);
    }
}
