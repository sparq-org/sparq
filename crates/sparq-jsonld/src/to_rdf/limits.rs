use super::{budget, DocumentLoader, Json, JsonLdError, JsonLdOptions};
use crate::json::ArrayItems;
use crate::loader::LoadedContext;
use crate::RemoteDocument;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;

/// Per-conversion ceilings. Context processing also shares the processor's fixed
/// work and recursion budgets, including imported and property-scoped contexts.
#[derive(Clone, Copy, Debug)]
pub struct ToRdfLimits {
    /// Input container depth, capped at the processor ceiling even for hand-built trees.
    pub max_depth: usize,
    /// Context processing work: term definitions (four each), copies of a term table (one for
    /// every four terms), and the IRIs of more than a few bytes that contexts build or
    /// references resolve to. A context that several nodes apply to the same active context
    /// counts once, while the conversion remembers it. A conversion that a document loader runs
    /// shares what is left of the outer call's budget.
    pub max_context_work: usize,
    /// Separate ceilings for input, expanded JSON, and RDF term payloads.
    /// JSON charges one unit per value plus key and scalar bytes. Input includes
    /// the expansion context, base and raw loader response bodies, each URL once.
    pub max_bytes: usize,
    /// Emitted quads, including list and compound-literal triples. One that the document states
    /// repeatedly can count, here and in `max_bytes`, each time.
    pub max_quads: usize,
    /// About how many bytes of memory the input, what it expands to and the term definitions in
    /// use may take together, where a document that is read item by item counts one item at a
    /// time. It stops documents with very many small values, of which each takes some hundred
    /// bytes, and those whose nested objects each define a large context anew. The contexts that
    /// the conversion remembers, up to some 64 MB, count as in use. It is an estimate, and leaves
    /// out what becomes of the quads.
    pub max_memory: usize,
}

/// The memory of a member that expansion adds to an object, besides its text: its key and value,
/// and their allocations.
const MEMBER: usize = 112;

impl Default for ToRdfLimits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_context_work: budget::WORK_BUDGET,
            max_bytes: 256 << 20,
            max_quads: 1 << 22,
            max_memory: usize::MAX,
        }
    }
}

impl ToRdfLimits {
    /// Limits for loading a document of `len` bytes, however large, into a sink that
    /// [interns](super::RdfSink::INTERNS) its terms. They grow with it, from a floor that
    /// suits small documents with large remote contexts. So they refuse none for its size alone,
    /// but still one whose contexts expand it far beyond that, one that applies a large context,
    /// or the scoped contexts of its terms, in very many different ways, and a large one that is
    /// little else than tiny values. Nesting is limited only by the processor's ceiling.
    pub fn for_input_len(len: usize) -> Self {
        let default = Self::default();
        Self {
            max_depth: usize::MAX,
            max_context_work: (1 << 22).max(len.saturating_mul(4)),
            max_bytes: default.max_bytes.max(len.saturating_mul(64)),
            max_quads: usize::MAX,
            max_memory: (448 << 20).max(len.saturating_mul(192)),
        }
    }
}

pub(super) fn charge(left: &mut usize, n: usize) -> Result<(), JsonLdError> {
    *left = left
        .checked_sub(n)
        .ok_or_else(|| JsonLdError::limit(crate::error::TO_RDF_SIZE))?;
    Ok(())
}

/// How deeply an expanded document may nest: an array around the document, an object and an array
/// for each level of the input, and the value object in the innermost one.
pub(super) const MAX_EXPANDED_DEPTH: usize = 2 * budget::MAX_NESTING + 2;

// Check before cloning contexts or walking opaque @json values recursively.
pub(super) fn check_tree(value: &Json, depth: usize, left: &mut usize) -> Result<(), JsonLdError> {
    charge(left, 1)?;
    if let Json::Str(s) | Json::Raw(s) = value {
        return charge(left, s.len());
    }
    let depth = depth
        .checked_sub(1)
        .ok_or_else(|| JsonLdError::limit(crate::error::TO_RDF_DEPTH))?;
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
    /// What is left of [`ToRdfLimits::max_memory`].
    memory: usize,
}

thread_local! {
    static EXPANSION: Cell<Option<Expansion>> = const { Cell::new(None) };
    /// The bytes that the term definitions of the running conversion take.
    static CONTEXTS: RefCell<Option<Arc<AtomicUsize>>> = const { RefCell::new(None) };
}

/// Memory that a part of a context takes. It counts until the last context with that part is
/// dropped.
#[derive(Debug)]
pub(crate) struct Held {
    of: Arc<AtomicUsize>,
    bytes: usize,
}

impl Held {
    /// Counts `bytes`, if a conversion with a [memory limit](ToRdfLimits::max_memory) is running.
    pub(crate) fn new(bytes: usize) -> Option<Self> {
        let of = CONTEXTS.with_borrow(Option::clone)?;
        of.fetch_add(bytes, Relaxed);
        Some(Self { of, bytes })
    }

    /// Like [`new`](Self::new), but fails if that passes the limit.
    pub(crate) fn within_limit(bytes: usize) -> Result<Option<Self>, JsonLdError> {
        let held = Self::new(bytes);
        if let Some(state) = EXPANSION.get() {
            state.check_memory()?;
        }
        Ok(held)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.of.fetch_sub(self.bytes, Relaxed);
    }
}

fn with_contexts<T>(contexts: Option<Arc<AtomicUsize>>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<AtomicUsize>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CONTEXTS.set(self.0.take());
        }
    }
    let _restore = Restore(CONTEXTS.replace(contexts));
    f()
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

/// [`check_loaded`], for a document with `nesting` containers inside one another.
pub(crate) fn check_nesting(nesting: usize) -> Result<(), JsonLdError> {
    match EXPANSION.get() {
        Some(Expansion { depth, .. }) if nesting > depth => {
            Err(JsonLdError::limit(crate::error::TO_RDF_DEPTH))
        }
        _ => Ok(()),
    }
}

// Charge new payload as it is retained. The final tree check also covers
// structural changes such as array flattening and top-level graph reduction.
fn meter(
    memory: impl FnOnce() -> usize,
    f: impl FnOnce(&mut usize) -> Result<(), JsonLdError>,
) -> Result<(), JsonLdError> {
    if let Some(mut state) = EXPANSION.get() {
        if let Some(left) = &mut state.left {
            f(left)?;
            state.hold(memory())?;
            EXPANSION.set(Some(state));
        }
    }
    Ok(())
}

impl Expansion {
    fn hold(&mut self, bytes: usize) -> Result<(), JsonLdError> {
        self.memory = self
            .memory
            .checked_sub(bytes)
            .ok_or_else(|| JsonLdError::limit(crate::rdf_text::TOO_MUCH_MEMORY))?;
        self.check_memory()
    }

    /// Fails if the term definitions take more than what the rest has left.
    fn check_memory(&self) -> Result<(), JsonLdError> {
        let contexts = CONTEXTS.with_borrow(|held| held.as_ref().map_or(0, |held| held.load(Relaxed)));
        if contexts > self.memory {
            return Err(JsonLdError::limit(crate::rdf_text::TOO_MUCH_MEMORY));
        }
        Ok(())
    }
}

/// Counts `input` as the only part of the document that is held, out of `limit`.
fn hold_input(input: &Json, limit: usize) -> Result<(), JsonLdError> {
    if let Some(mut state) = EXPANSION.get() {
        state.memory = limit;
        state.hold(input.held())?;
        EXPANSION.set(Some(state));
    }
    Ok(())
}

pub(crate) fn materialize(bytes: usize) -> Result<(), JsonLdError> {
    meter(|| MEMBER + bytes, |left| charge(left, bytes))
}

// Only for freshly generated values. Descendants returned by expand_element
// have already been metered and must not be charged again as they move.
pub(crate) fn materialize_value(value: &Json) -> Result<(), JsonLdError> {
    meter(|| value.held(), |left| check_tree(value, MAX_EXPANDED_DEPTH, left))
}

struct MeteredLoader<'a> {
    inner: &'a dyn DocumentLoader,
    left: Cell<usize>,
    /// The bytes charged for each URL, which counts once.
    charged: RefCell<BTreeMap<String, usize>>,
    contexts: RefCell<KeptContexts>,
}

/// The contexts loaded so far, by URL and whether one was imported.
#[derive(Default)]
struct KeptContexts {
    entries: BTreeMap<(String, bool), LoadedContext>,
    bytes: usize,
}

/// The bytes of loaded contexts that one conversion keeps. Above it, it starts again from empty.
#[cfg(not(test))]
const MAX_CONTEXTS: usize = 64 << 20;
#[cfg(test)]
const MAX_CONTEXTS: usize = 1 << 20;

impl MeteredLoader<'_> {
    /// Charges a part of the document to the ceiling that loaded documents share with it.
    fn check_input(&self, value: &Json, depth: usize) -> Result<(), JsonLdError> {
        let mut left = self.left.get();
        check_tree(value, depth, &mut left)?;
        self.left.set(left);
        Ok(())
    }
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
        let mut charged = self.charged.borrow_mut();
        let charged = charged.entry(url.to_string()).or_default();
        if *charged > 0 {
            budget::charge(response.document.len() / 64)?;
        }
        charge(&mut left, response.document.len().saturating_sub(*charged))?;
        *charged = response.document.len().max(*charged);
        self.left.set(left);
        Ok(response)
    }

    fn load_context(&self, url: &str, import: bool) -> Result<LoadedContext, JsonLdError> {
        let key = (url.to_string(), import);
        if let Some(loaded) = self.contexts.borrow().entries.get(&key) {
            return Ok(loaded.clone());
        }
        let loaded = crate::context::process::load_context(self, url, import)?;
        let bytes = loaded.0.held;
        if bytes <= MAX_CONTEXTS {
            let mut kept = self.contexts.borrow_mut();
            if kept.bytes + bytes > MAX_CONTEXTS {
                *kept = Default::default();
            }
            kept.bytes += bytes;
            kept.entries.insert(key, loaded.clone());
        }
        Ok(loaded)
    }
}

impl ToRdfLimits {
    pub(super) fn expand(
        self,
        input: &Json,
        options: &JsonLdOptions,
        loader: &dyn DocumentLoader,
    ) -> Result<Json, JsonLdError> {
        self.metered(options, loader, |depth, loader| {
            loader.check_input(input, depth)?;
            hold_input(input, self.max_memory)?;
            crate::expand(input, options, loader)
        })
    }

    /// Expands and converts the items one at a time, under the limits that the whole document
    /// has.
    pub(super) fn expand_items(
        self,
        items: &mut ArrayItems<'_>,
        options: &JsonLdOptions,
        loader: &dyn DocumentLoader,
        mut each: impl FnMut(Json) -> Result<(), JsonLdError>,
    ) -> Result<(), JsonLdError> {
        let mut expanded_left = self.max_bytes;
        let context = items.context.take();
        self.metered(options, loader, |depth, loader| {
            let mut depth = depth.saturating_sub(1);
            if let Some(context) = &context {
                loader.check_input(context, depth)?;
                depth = depth.saturating_sub(1);
            }
            let next = || {
                let item = items.next().map_err(super::invalid_json)?;
                if let Some(item) = &item {
                    loader.check_input(item, depth)?;
                    hold_input(item, self.max_memory)?;
                }
                Ok(item)
            };
            crate::expand::expand_items(options, loader, context.as_ref(), next, |item| {
                check_tree(&item, MAX_EXPANDED_DEPTH, &mut expanded_left)?;
                each(item)
            })
        })
    }

    fn metered<T>(
        self,
        options: &JsonLdOptions,
        loader: &dyn DocumentLoader,
        expand: impl FnOnce(usize, &MeteredLoader<'_>) -> Result<T, JsonLdError>,
    ) -> Result<T, JsonLdError> {
        let depth = self.max_depth.min(budget::MAX_NESTING);
        let mut left = self.max_bytes;
        if let Some(context) = &options.expand_context {
            check_tree(context, depth, &mut left)?;
        }
        if let Some(base) = &options.base {
            charge(&mut left, base.len())?;
        }
        let loader = MeteredLoader {
            inner: loader,
            left: Cell::new(left),
            charged: RefCell::default(),
            contexts: RefCell::default(),
        };
        let state = Expansion {
            depth,
            left: Some(self.max_bytes),
            memory: self.max_memory,
        };
        let contexts = (self.max_memory != usize::MAX).then(Arc::default);
        let run = || budget::with_work_limit(self.max_context_work, || expand(depth, &loader));
        with_contexts(contexts, || with_expansion(Some(state), run))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{to_rdf_sink_str, Dataset};
    use super::*;
    use crate::NoopLoader;

    #[test]
    fn definitions_that_are_no_longer_used_do_not_count() {
        let limits = ToRdfLimits { max_memory: 10 << 20, ..ToRdfLimits::for_input_len(0) };
        let terms = |i: usize| (0..1_000).map(|t| format!(r#""t{t}":"urn:{i}:{t}""#)).collect::<Vec<_>>().join(",");
        let convert = |doc: &str| {
            let (options, mut sink) = (JsonLdOptions::default(), Dataset::default());
            to_rdf_sink_str(doc, &options, &NoopLoader, limits, &mut sink)
        };
        // Together, the contexts take several times the limit. What the memo keeps stays below it.
        let items: Vec<_> = (0..60).map(|i| format!(r#"{{"@context":{{{}}},"t1":1}}"#, terms(i))).collect();
        convert(&format!("[{}]", items.join(","))).unwrap();
        // So do these, all of which are in use at once.
        let nested = items[..30].iter().rev().fold("1".to_string(), |inner, item| item.replace(":1}", &format!(":{inner}}}")));
        let error = convert(&nested).unwrap_err();
        assert_eq!(error.limit_message(), Some(crate::rdf_text::TOO_MUCH_MEMORY));
    }

    /// Gives a document of as many bytes as the URL says, or a context that defines a term of
    /// that length, and counts its answers.
    #[derive(Default)]
    struct Sized(Cell<usize>);

    impl DocumentLoader for Sized {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            self.0.set(self.0.get() + 1);
            let name = url.trim_start_matches("u:");
            let document = match name.strip_prefix("context") {
                Some(len) => format!(r#"{{"@context":{{"{}":"u:x"}}}}"#, "x".repeat(len.parse().unwrap())),
                None => " ".repeat(name.parse().unwrap()),
            };
            Ok(RemoteDocument::new(document, url))
        }
    }

    fn metered(inner: &Sized, left: usize) -> MeteredLoader<'_> {
        MeteredLoader { inner, left: Cell::new(left), charged: RefCell::default(), contexts: RefCell::default() }
    }

    #[test]
    fn a_document_counts_once_and_costs_work_each_time_after() {
        let inner = Sized::default();
        let loader = metered(&inner, 10_000);
        let load = |url: &str| {
            budget::with_budget(|| {
                let before = budget::remaining();
                loader.load_document(url).map(|_| before - budget::remaining())
            })
        };
        assert_eq!(load("u:6400").unwrap(), 0);
        assert_eq!(loader.left.get(), 3_600);
        assert_eq!(load("u:6400").unwrap(), 100);
        assert_eq!(loader.left.get(), 3_600);
        assert!(load("u:3601").unwrap_err().is_limit);
        assert_eq!(load("u:3600").unwrap(), 0);
        assert_eq!(loader.left.get(), 0);
    }

    #[test]
    fn a_context_is_loaded_once_as_long_as_there_is_room() {
        let inner = Sized::default();
        let loader = metered(&inner, usize::MAX);
        let load = |url: &str| budget::with_budget(|| loader.load_context(url, false).map(|_| inner.0.get())).unwrap();
        let bytes = || loader.contexts.borrow().bytes;
        assert_eq!([load("u:context9"), load("u:context9"), load("u:context8")], [1, 1, 2]);
        assert!((1..2_000).contains(&bytes()), "{}", bytes());
        // One that is too large by itself is not kept, and leaves the others.
        assert_eq!([load("u:context2000000"), load("u:context2000000"), load("u:context9")], [3, 4, 4]);
        // Two that fill the room only together: the second starts again from empty.
        assert_eq!([load("u:context600000"), load("u:context600000"), load("u:context9")], [5, 5, 5]);
        assert!(bytes() > 600_000);
        assert_eq!([load("u:context600001"), load("u:context600001")], [6, 6]);
        assert!((600_000..700_000).contains(&bytes()), "{}", bytes());
        assert_eq!([load("u:context9"), load("u:context600000")], [7, 8]);
    }

    #[test]
    fn limits_grow_with_the_document() {
        let limits = |len| {
            let limits = ToRdfLimits::for_input_len(len);
            (limits.max_context_work, limits.max_bytes, limits.max_memory)
        };
        assert_eq!(limits(0), (4 << 20, 256 << 20, 448 << 20));
        assert_eq!(limits(1 << 20), limits(0));
        assert_eq!(limits(1 << 30), (4 << 30, 64 << 30, 192 << 30));
        let limits = ToRdfLimits::for_input_len(0);
        assert_eq!((limits.max_depth, limits.max_quads), (usize::MAX, usize::MAX));
    }

    #[test]
    fn contexts_may_take_exactly_what_is_left() {
        let contexts = Some(Arc::new(AtomicUsize::new(100)));
        let state = |memory| Expansion { depth: 1, left: None, memory };
        with_contexts(contexts, || {
            assert!(state(100).check_memory().is_ok());
            assert!(state(99).check_memory().is_err());
        });
    }

    /// What expansion makes counts as [`check_tree`] counts the result, without the array around
    /// it, although expansion counts each piece when it makes it.
    /// Each reference takes a few bytes, and the time that its long base needs.
    #[test]
    fn building_on_a_long_iri_costs_work() {
        let doc = format!(r#"{{"@id":"a","u:p":[{}]}}"#, vec![r#"{"@id":"b"}"#; 100].join(","));
        let options = JsonLdOptions { base: Some(format!("u:{}/", "x".repeat(16_000))), ..Default::default() };
        let convert = |max_context_work| {
            let limits = ToRdfLimits { max_context_work, max_bytes: 1 << 24, ..Default::default() };
            crate::to_rdf::to_rdf_with_limits(&Json::parse(&doc).unwrap(), &options, &NoopLoader, limits)
        };
        assert!(convert(100_000).unwrap_err().is_limit);
        assert!(convert(1_000_000).is_ok());
    }

    #[test]
    fn expansion_counts_what_it_makes() {
        let context = r#""@context":{"@vocab":"u:v#","@language":"en","long":"u:some/longer/property","id":"@id","nest":"@nest",
            "index":{"@container":"@index"},"named":{"@container":"@index","@index":"key"},"lang":{"@container":"@language","@direction":"rtl"},
            "ids":{"@container":"@id"},"types":{"@container":"@type"},"list":{"@container":"@list"},"json":{"@type":"@json"},
            "graph":{"@container":"@graph"},"graphs":{"@container":["@graph","@index"]},"byName":{"@container":["@graph","@id"]},
            "of":{"@reverse":"u:v#has"},"ofs":{"@reverse":"u:v#hasNot","@container":"@index"}}"#;
        let documents = [
            r#""@id":"u:a","@type":["T","u:U"],"long":["x",1,true,null,{"@value":"y","@type":"u:D"}],"@index":"i""#,
            // Two keys for one property, and one property in two nested objects.
            r#""long":"x","u:some/longer/property":["y","z"],"nest":[{"a":1},{"a":[2,{"@id":"b"}]}]"#,
            r#""index":{"one":["x",{"@id":"u:b"}],"@none":"y","two":{"@value":"z","@index":"kept"}}"#,
            r#""named":{"one":{"@id":"u:b"},"two":[{"@id":"u:c","u:v#key":"three"},{"@id":"u:d"}],"@none":{"@id":"u:e"}}"#,
            r#""lang":{"de":"x","fr":["y",null,"z"],"@none":"w"}"#,
            r#""ids":{"u:b":{"a":1},"@none":{"a":2},"rel":[{"@id":"u:own"},{}]}"#,
            r#""types":{"T":{"a":1},"@none":{"@type":"U"},"V":[{"@type":["U","W"]},"u:reference"]}"#,
            r#""list":["x",["y",[]],{"@id":"u:b"}],"a":{"@list":[]},"b":{"@set":[1,{"@set":["q"]}]}"#,
            r#""json":{"any":[1,null,{"deep":"text"}]},"a":{"@value":[1,2],"@type":"@json"}"#,
            r#""graph":[{"a":1},{"@graph":{"a":2}}],"graphs":{"i":{"a":1},"@none":[{"a":2},{"a":3}]},"byName":{"u:g":{"a":1},"@none":{"a":2}}"#,
            r#""of":[{"@id":"u:b","a":1},{"@id":"u:c"}],"ofs":{"i":{"@id":"u:d"}},"@reverse":{"other":{"@id":"u:e"},"long":[{"a":1},{"a":2}],"of":{"@id":"u:f"}}"#,
            r#""@included":[{"@id":"u:b","a":1},{"a":{"@id":"u:c"}}],"a":{"@value":"x","@language":"DE","@direction":"ltr"}"#,
            r#""@id":"u:g","@graph":[{"@id":"u:dropped"},{"a":{"@id":"u:kept"}},"dropped"],"a":1"#,
            r#""@graph":{"a":{"b":{"c":"d"}}},"@index":"i""#,
            // Nothing is left of these.
            r#""@id":"u:only""#,
            r#""@value":"free","@type":"u:D""#,
            r#""@graph":[{"@value":"free","@type":"u:D"},{"@type":"u:D","@value":"free"},{"a":1}],"@index":"i""#,
            r#""a":null,"@id":"u:b","b":{"@value":null},"c":[],"d":{"@set":[]},"e":{"@language":"en"}"#,
        ];
        let options = JsonLdOptions { base: Some("u:base/".into()), ..Default::default() };
        let sizes = |input: &str| {
            let input = Json::parse(input).unwrap();
            let expanded = crate::expand(&input, &options, &NoopLoader).unwrap();
            let mut left = usize::MAX;
            check_tree(&expanded, usize::MAX, &mut left).unwrap();
            let limits = ToRdfLimits::default();
            let counted = limits.metered(&options, &NoopLoader, |_, loader| {
                crate::expand(&input, &options, loader)?;
                Ok(limits.max_bytes - EXPANSION.get().unwrap().left.unwrap())
            });
            (counted.unwrap(), usize::MAX - left)
        };
        for document in documents {
            let (counted, size) = sizes(&format!("{{{context},{document}}}"));
            assert_eq!(counted + 1, size, "{document}");
        }
        // The array of a lone `@graph` becomes the one around the result.
        let (counted, size) = sizes(&format!(r#"{{{context},"@graph":[{{"a":1}},{{"@id":"u:dropped"}},{{"long":"x"}}]}}"#));
        assert_eq!(counted, size);
    }
}
