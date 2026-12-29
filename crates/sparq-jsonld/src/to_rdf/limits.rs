use super::{budget, DocumentLoader, Json, JsonLdError, JsonLdOptions};
use crate::RemoteDocument;
use std::cell::Cell;

/// Per-conversion ceilings. Context processing also shares the processor's fixed
/// work and recursion budgets, including imported and property-scoped contexts.
#[derive(Clone, Copy, Debug)]
pub struct ToRdfLimits {
    /// Input container depth, capped at the processor ceiling even for hand-built trees.
    pub max_depth: usize,
    /// Context processing work (term definitions and copies), capped at the
    /// shared processor budget. Reusing a context replays its original cost.
    pub max_context_work: usize,
    /// Separate ceilings for input, expanded JSON, and RDF term payloads.
    /// JSON charges one unit per value plus key and scalar bytes. Input includes
    /// the expansion context, base and raw loader response bodies.
    pub max_bytes: usize,
    /// Emitted quads, including list and compound-literal triples. One that the document states
    /// repeatedly can count, here and in `max_bytes`, each time.
    pub max_quads: usize,
}

impl Default for ToRdfLimits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_context_work: budget::WORK_BUDGET,
            max_bytes: 256 << 20,
            max_quads: 1 << 22,
        }
    }
}

pub(super) fn charge(left: &mut usize, n: usize) -> Result<(), JsonLdError> {
    *left = left
        .checked_sub(n)
        .ok_or_else(|| JsonLdError::limit("toRdf size limit exceeded"))?;
    Ok(())
}

// Check before cloning contexts or walking opaque @json values recursively.
pub(super) fn check_tree(value: &Json, depth: usize, left: &mut usize) -> Result<(), JsonLdError> {
    charge(left, 1)?;
    if let Json::Str(s) | Json::Raw(s) = value {
        return charge(left, s.len());
    }
    let depth = depth
        .checked_sub(1)
        .ok_or_else(|| JsonLdError::limit("toRdf depth limit exceeded"))?;
    match value {
        Json::Arr(items) => {
            for item in items {
                check_tree(item, depth, left)?;
            }
        }
        Json::Obj(members) => {
            for (name, value) in members {
                charge(left, name.len())?;
                check_tree(value, depth, left)?;
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

// Expansion has several recursive entry points, including context imports.
// Like the shared work budget, meter only the dynamic extent of this call.
#[derive(Clone, Copy)]
struct Expansion {
    depth: usize,
    // Caller code shares the depth and context work limits, but its temporary
    // trees are outside the expanded payload of the document being loaded.
    left: Option<usize>,
}

thread_local! {
    static EXPANSION: Cell<Option<Expansion>> = const { Cell::new(None) };
}

fn with_expansion<T>(state: Option<Expansion>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Expansion>);
    impl Drop for Restore {
        fn drop(&mut self) {
            EXPANSION.set(self.0);
        }
    }
    let _restore = Restore(EXPANSION.replace(state));
    f()
}

pub(crate) fn active() -> bool {
    EXPANSION.get().is_some()
}

pub(crate) fn check_loaded(doc: &Json) -> Result<(), JsonLdError> {
    if let Some(Expansion { depth, .. }) = EXPANSION.get() {
        let mut size = usize::MAX;
        check_tree(doc, depth, &mut size)?;
    }
    Ok(())
}

// Charge new payload as it is retained. The final tree check also covers
// structural changes such as array flattening and top-level graph reduction.
fn meter(f: impl FnOnce(&mut usize) -> Result<(), JsonLdError>) -> Result<(), JsonLdError> {
    if let Some(mut state) = EXPANSION.get() {
        if let Some(left) = &mut state.left {
            f(left)?;
            EXPANSION.set(Some(state));
        }
    }
    Ok(())
}

pub(crate) fn materialize(bytes: usize) -> Result<(), JsonLdError> {
    meter(|left| charge(left, bytes))
}

// Only for freshly generated values. Descendants returned by expand_element
// have already been metered and must not be charged again as they move.
pub(crate) fn materialize_value(value: &Json) -> Result<(), JsonLdError> {
    meter(|left| check_tree(value, crate::json::MAX_DEPTH, left))
}

struct MeteredLoader<'a> {
    inner: &'a dyn DocumentLoader,
    left: Cell<usize>,
}

impl DocumentLoader for MeteredLoader<'_> {
    fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
        let suspended = EXPANSION.get().map(|state| Expansion {
            left: None,
            ..state
        });
        let response = with_expansion(suspended, || self.inner.load_document(url));
        let response = response.map_err(|mut error| {
            // Even a forwarded error from another conversion belongs to the loader.
            error.is_limit = false;
            error
        })?;
        let mut left = self.left.get();
        charge(&mut left, response.document.len())?;
        self.left.set(left);
        Ok(response)
    }
}

impl ToRdfLimits {
    pub(super) fn expand(
        self,
        input: &Json,
        options: &JsonLdOptions,
        loader: &dyn DocumentLoader,
    ) -> Result<Json, JsonLdError> {
        let depth = self.max_depth.min(budget::MAX_NESTING);
        let mut left = self.max_bytes;
        check_tree(input, depth, &mut left)?;
        if let Some(context) = &options.expand_context {
            check_tree(context, depth, &mut left)?;
        }
        if let Some(base) = &options.base {
            charge(&mut left, base.len())?;
        }
        let loader = MeteredLoader {
            inner: loader,
            left: Cell::new(left),
        };
        let state = Expansion {
            depth,
            left: Some(self.max_bytes),
        };
        with_expansion(Some(state), || {
            budget::with_work_limit(self.max_context_work, || {
                crate::expand(input, options, &loader)
            })
        })
    }
}
