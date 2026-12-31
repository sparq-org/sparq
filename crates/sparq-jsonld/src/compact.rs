//! Compaction Algorithm (JSON-LD 1.1 API §7) — document-level, over expanded input.
//!
//! (sq-oy1f.27) The W3C **Compaction Algorithm** and **Value Compaction**
//! (spec "Compaction Algorithms", <https://www.w3.org/TR/json-ld11-api/#compaction-algorithms>),
//! running over the *expanded document* with a real
//! [`ActiveContext`] — rather than as a bespoke inverse of
//! the RDF writer — which is what structurally removes the self-reparse-invisible
//! data-loss class of bug (design record §3.2). The compaction-side context machinery it
//! composes landed earlier: Inverse Context Creation, IRI Compaction, and Term Selection
//! live in `context::inverse` (bead `sq-90mu3`); this module adds the document walk:
//!
//! - **array + singleton collapse** honouring `compactArrays` and the `@list`/`@set`
//!   container mappings;
//! - **previous-context reversion** for non-propagating (type-scoped) contexts, and
//!   **property-scoped / type-scoped context application** during the walk;
//! - **Value Compaction** — `@id`/`@vocab` type coercions, matching `@type`, language +
//!   direction matching (case-insensitive), `@json` literals, `@index` pass-through;
//! - **keyword aliasing** of `@id`/`@type`/`@reverse`/`@value`/`@language`/`@index`/
//!   `@direction`/`@graph`/`@list`/`@none` via IRI Compaction;
//! - **container reshaping**: `@list`, `@language`/`@index`/`@id`/`@type` maps
//!   (including property-valued `@index` maps), and the `@graph` container forms
//!   (`@graph`, `@graph`+`@id`, `@graph`+`@index`, `@included` wrapping);
//! - **`@nest` grouping** (with the `invalid @nest value` error), `@reverse`
//!   redistribution onto reverse terms, and `@preserve` pass-through for the framing
//!   pipeline.
//!
//! ## Options honoured
//!
//! `compactArrays`, `ordered`, `processingMode`, and `compactToRelative` from
//! [`JsonLdOptions`]. Remote input retains its final document URL as the fallback base.
//! For already-expanded input, `compactToRelative: false` clears the initial options
//! base; a context's own `@base` continues to apply. This retains the existing behavior
//! of that helper, including for an explicit `base` option.
//!
//! Remote `@context` / `@import` references (in the caller context or reachable during
//! the initial expansion) are dereferenced only through the [`DocumentLoader`]
//! (deny-by-default via [`NoopLoader`](crate::loader::NoopLoader)).

use crate::cache::Lru;
use crate::context::inverse::{term_holds, try_compact_iri, InverseContext};
use crate::context::{budget, ActiveContext, Direction, Override};
use crate::error::{JsonLdError, JsonLdErrorCode as E};
use crate::expand::{expand, expand_value};
use crate::fx::FxMap;
use crate::json::{Json, MAX_DEPTH};
use crate::keys::{Positions, SHORT};
use crate::loader::DocumentLoader;
use crate::options::{JsonLdOptions, ProcessingMode};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// **Compaction** (the `compact()` API operation). Expands `input` against `options`
/// (via [`expand`]), then compacts the expanded document against `context`, returning
/// the compacted document with `context` embedded under `@context` (unless the context
/// is empty).
///
/// `context` may be a context definition, an IRI string, an array of these, or a map
/// carrying the context under an `@context` entry (one layer is unwrapped, matching the
/// API). Returns the first spec [`JsonLdError`] raised by expansion, context processing,
/// or compaction.
///
/// (sq-oy1f.27)
pub fn compact(
    input: &Json,
    context: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Json, JsonLdError> {
    crate::context::budget::with_budget(|| compact_inner(input, context, options, loader))
}

fn compact_inner(
    input: &Json,
    context: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Json, JsonLdError> {
    if let Json::Str(url) = input {
        if crate::context::iri::is_absolute_iri(url) {
            let (expanded, document_url) = crate::expand::expand_remote(url, options, loader)?;
            let mut options = options.clone();
            if options.base.is_none() && options.compact_to_relative {
                options.base = Some(document_url);
            }
            return compact_expanded(&expanded, context, &options, loader);
        }
    }
    let expanded = expand(input, options, loader)?;
    compact_expanded(&expanded, context, options, loader)
}

/// **Compaction** over an already-expanded document. Splits out so callers that already
/// hold the expanded form (the conformance lane, the flatten-then-compact composition)
/// skip re-expansion. Applies the API's post-processing: an empty-array output becomes
/// `{}`, a multi-node array is wrapped under (a possibly aliased) `@graph`, and the
/// caller `context` is embedded under `@context` unless it is empty (`null`, `{}`, or
/// `[]`).
///
/// (sq-oy1f.27)
pub fn compact_expanded(
    expanded: &Json,
    context: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Json, JsonLdError> {
    crate::context::budget::with_budget(|| compact_expanded_inner(expanded, context, options, loader, false))
}

pub(crate) fn compact_flattened(
    expanded: &Json,
    context: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Json, JsonLdError> {
    crate::context::budget::with_budget(|| {
        compact_expanded_inner(expanded, context, options, loader, true)
    })
}

fn compact_expanded_inner(
    expanded: &Json,
    context: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
    graph: bool,
) -> Result<Json, JsonLdError> {
    // API step: a map with an @context entry contributes that entry's value.
    let ctx_value = context
        .get("@context")
        .cloned()
        .unwrap_or_else(|| context.clone());

    // The caller has supplied an explicit base or the remote document's fallback.
    // Keep the expanded-input helper's compactToRelative behavior (see module docs).
    let base = if options.compact_to_relative {
        options.base.as_deref()
    } else {
        None
    };
    let ctx = root_ctx(&ctx_value, base, options, loader)?;
    let ctx: &Ctx = &ctx;
    ctx.confused_iri.set(false);
    let env = Env {
        loader,
        options,
        root: ctx,
        visits: Cell::new(json_size(expanded).saturating_mul(VISITS_PER_VALUE).saturating_add(64)),
    };

    // The Compaction Algorithm proper, with a null active property.
    let compacted = compact_element(ctx, graph.then_some("@graph"), expanded, Read::Value, &env);
    ctx.trim_memos();
    let compacted = compacted?;

    // API post-processing: [] → {}; a remaining array is wrapped under aliased @graph.
    let mut result = match compacted {
        Json::Arr(items) if items.is_empty() => Json::obj(),
        Json::Arr(items) => {
            let mut obj = Json::obj();
            obj.set(&ctx.ciri("@graph", None, true, false), Json::Arr(items));
            obj
        }
        // A root context with `@propagate: false` applies to the top-level node it is
        // embedded in, but the node was compacted under the reverted context, so a lone
        // node keeps the @graph envelope that puts it one level below the context.
        Json::Obj(members) if ctx.active.previous_context.is_some() && !members.is_empty() => {
            let mut obj = Json::obj();
            obj.set(&ctx.ciri("@graph", None, true, false), Json::Arr(vec![Json::Obj(members)]));
            obj
        }
        other => other,
    };

    // API post-processing: embed the (unwrapped) caller context unless it is empty.
    if !context_is_empty(&ctx_value) {
        if let Json::Obj(members) = &mut result {
            members.insert(0, ("@context".to_string(), ctx_value));
        }
    }
    if ctx.confused_iri.replace(false) {
        return Err(JsonLdError::new(E::IriConfusedWithPrefix));
    }
    Ok(result)
}

struct RootContext {
    local: Json,
    base: Option<String>,
    options: JsonLdOptions,
    ctx: Rc<Ctx>,
}

thread_local! {
    /// Recent self-contained processed contexts and their inverse contexts. Keep the
    /// full options key: the retained IRI/derived-context memos are reused across calls.
    static ROOT_CACHE: RefCell<Lru<RootContext>> = const { RefCell::new(Lru::new()) };
}

/// The processed root context for `ctx_value`, reusing [`ROOT_CACHE`] when it matches.
/// Only contexts that cannot reach the loader (no remote references, no `@import`) are
/// cached, since a loader may resolve the same IRI differently between calls.
fn root_ctx(
    ctx_value: &Json,
    base: Option<&str>,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Rc<Ctx>, JsonLdError> {
    let cacheable = self_contained(ctx_value);
    if cacheable {
        let hit = ROOT_CACHE.with(|cache| {
            cache.borrow_mut()
                .get(|e| e.base.as_deref() == base && e.options == *options && e.local == *ctx_value)
                .map(|e| Rc::clone(&e.ctx))
        });
        if let Some(ctx) = hit {
            return Ok(ctx);
        }
    }
    let active =
        ActiveContext::new(base).process(ctx_value, options.base.as_deref(), loader, options)?;
    let ctx = Rc::new(Ctx::new(active, options.processing_mode));
    if cacheable {
        ROOT_CACHE.with(|cache| {
            let entry = RootContext {
                local: ctx_value.clone(),
                base: base.map(str::to_string),
                options: options.clone(),
                ctx: Rc::clone(&ctx),
            };
            cache.borrow_mut().insert(entry, ctx_value.size());
        });
    }
    Ok(ctx)
}

/// True iff processing `context` never consults the document loader: no remote context
/// IRI (a string context, at the top level or under any nested `@context`) and no
/// `@import`. A context nested deeper than a parsed one can be is not checked (false).
pub(crate) fn self_contained(context: &Json) -> bool {
    fn local(ctx: &Json, depth: usize) -> bool {
        match ctx {
            Json::Str(_) => false,
            Json::Arr(items) => depth < MAX_DEPTH && items.iter().all(|c| local(c, depth + 1)),
            other => nested_ok(other, depth),
        }
    }
    fn nested_ok(j: &Json, depth: usize) -> bool {
        match j {
            Json::Obj(_) | Json::Arr(_) if depth >= MAX_DEPTH => false,
            Json::Obj(m) => m.iter().all(|(k, v)| match k.as_str() {
                "@import" => false,
                "@context" => local(v, depth + 1),
                _ => nested_ok(v, depth + 1),
            }),
            Json::Arr(a) => a.iter().all(|v| nested_ok(v, depth + 1)),
            _ => true,
        }
    }
    local(context, 0)
}

// ---------------------------------------------------------------------------
// Internal state
// ---------------------------------------------------------------------------

/// Per-call environment (the loader and options), threaded through the walk.
struct Env<'a> {
    loader: &'a dyn DocumentLoader,
    options: &'a JsonLdOptions,
    /// The root context, which owns the memo of derived contexts.
    root: &'a Ctx,
    /// Calls of [`compact_element`] on arrays and objects left in this compaction: a
    /// small multiple of the input's, so no re-compaction can make the work superlinear.
    visits: Cell<usize>,
}

impl Env<'_> {
    /// Charges one call of [`compact_element`].
    fn visit(&self) -> Result<(), JsonLdError> {
        budget::poll()?;
        let left = self.visits.get();
        if left == 0 {
            return Err(JsonLdError::with_detail(
                E::ContextOverflow,
                "compaction exceeds its work bound for this input",
            ));
        }
        self.visits.set(left - 1);
        Ok(())
    }
}

/// The number of arrays and objects in `json`.
fn json_size(json: &Json) -> usize {
    let nested = |j: &&Json| matches!(j, Json::Arr(_) | Json::Obj(_));
    let mut size = 0;
    let mut stack = vec![json];
    while let Some(j) = stack.pop() {
        size += 1;
        match j {
            Json::Arr(items) => stack.extend(items.iter().filter(nested)),
            Json::Obj(members) => stack.extend(members.iter().map(|(_, v)| v).filter(nested)),
            _ => {}
        }
    }
    size
}

/// Calls of [`compact_element`] on an array or object allowed per input array or object:
/// one for the value itself and one for the lone node reference a type map may compact
/// again.
const VISITS_PER_VALUE: usize = 2;

/// Identity of a derived context: the context reverted to, or the scoped context of
/// `term` (looked up in `lookup`) applied onto `base`, both named by [`Ctx::id`].
enum DerivedKey {
    Revert(Arc<ActiveContext>),
    Scoped {
        lookup: u64,
        base: u64,
        term: String,
        type_scoped: bool,
    },
}

impl DerivedKey {
    fn same(&self, other: &DerivedKey) -> bool {
        match (self, other) {
            (DerivedKey::Revert(a), DerivedKey::Revert(b)) => Arc::ptr_eq(a, b),
            (
                DerivedKey::Scoped { lookup, base, term, type_scoped },
                DerivedKey::Scoped { lookup: l2, base: b2, term: t2, type_scoped: s2 },
            ) => lookup == l2 && base == b2 && term == t2 && type_scoped == s2,
            _ => false,
        }
    }
}

impl Env<'_> {
    /// The memoised context for `key`, building it with `build` on first use.
    ///
    /// Building runs context processing, which charges the call's work budget (see
    /// `context::budget`); building the inverse context is charged here too. A built
    /// context is cached while the cache holds fewer than [`DERIVED_CAP`] contexts and
    /// [`RETAIN_BUDGET`] definitions (counting those its reversion target keeps alive);
    /// from the first one that does not fit until the call ends, contexts are used and
    /// dropped, as without the cache.
    fn derived(
        &self,
        key: DerivedKey,
        build: impl FnOnce() -> Result<ActiveContext, JsonLdError>,
    ) -> Result<Rc<Ctx>, JsonLdError> {
        let root = self.root;
        if let Some((_, c)) = root.derived.borrow().iter().find(|(k, _)| k.same(&key)) {
            return Ok(Rc::clone(c));
        }
        let active = build()?;
        budget::charge(active.term_count() * budget::DEFINITION + 1)?;
        let mut held = active.term_count() + 1;
        let mut prev = active.previous_context.as_deref();
        while let Some(p) = prev {
            held += p.term_count() + 1;
            prev = p.previous_context.as_deref();
        }
        let retained = root.retained.get() + held;
        let ctx = Rc::new(Ctx::with_budget(
            active,
            self.options.processing_mode,
            Rc::clone(&root.memo_used),
            Rc::clone(&root.confused_iri),
        ));
        // Once a context has not fitted, the cache takes no more until the next call.
        let fits = !root.overflowed.get()
            && root.derived.borrow().len() < DERIVED_CAP
            && retained <= RETAIN_BUDGET;
        if fits {
            root.retained.set(retained);
            root.derived.borrow_mut().push((key, Rc::clone(&ctx)));
        } else {
            root.overflowed.set(true);
        }
        Ok(ctx)
    }
}

/// An [`ActiveContext`] paired with its (eagerly built) inverse context. The inverse is
/// rebuilt whenever a scoped context changes the active context mid-walk — context
/// switches are rare relative to nodes, so the eager rebuild keeps the common path free
/// of repeated inverse construction.
struct Ctx {
    confused_iri: Rc<Cell<bool>>,
    mode: ProcessingMode,
    active: ActiveContext,
    inverse: InverseContext,
    /// Memoised IRI Compaction results: iri → (shape, vocab, reverse, result).
    memo: RefCell<FxMap<String, Vec<MemoEntry>>>,
    /// On the root context only: contexts derived mid-walk (step 4 reversion, step 5
    /// property-scoped and step 9 type-scoped contexts), memoised so each distinct switch
    /// builds its active and inverse context once rather than once per node (and, with
    /// the root cached in [`ROOT_CACHE`], once across calls), within the limits in
    /// [`Env::derived`]. Keys name contexts by id, so a dropped context is never mistaken
    /// for a later one.
    derived: RefCell<Vec<(DerivedKey, Rc<Ctx>)>>,
    /// IRIs memoised across a root and its derived contexts, shared between them.
    memo_used: Rc<Cell<usize>>,
    /// This context's identity in [`DerivedKey`]s; never reused.
    id: u64,
    /// On the root context only: term definitions held by the cached derived contexts.
    retained: Cell<usize>,
    /// On the root context only: whether a context this call did not fit in the cache.
    overflowed: Cell<bool>,
}

impl Ctx {
    fn new(active: ActiveContext, mode: ProcessingMode) -> Ctx {
        Ctx::with_budget(active, mode, Rc::default(), Rc::default())
    }

    /// A context whose memo insertions count against `memo_used`.
    fn with_budget(
        active: ActiveContext,
        mode: ProcessingMode,
        memo_used: Rc<Cell<usize>>,
        confused_iri: Rc<Cell<bool>>,
    ) -> Ctx {
        let inverse = active.inverse_context();
        Ctx {
            confused_iri,
            mode,
            active,
            inverse,
            memo: RefCell::default(),
            derived: RefCell::default(),
            memo_used,
            id: NEXT_CTX_ID.fetch_add(1, Ordering::Relaxed),
            retained: Cell::new(0),
            overflowed: Cell::new(false),
        }
    }

    /// Clears this root's IRI memos (its own and its derived contexts') once they hold
    /// more than [`MEMO_CAP`] IRIs between them. The root outlives the call in
    /// [`ROOT_CACHE`] and node ids differ per document, so without this the memos would keep
    /// every IRI ever compacted on the thread. Within one call they hold up to
    /// [`MEMO_CALL_CAP`] IRIs, which keeps large documents fast, and each IRI holds at most
    /// [`MEMO_SHAPES`] value shapes. The derived contexts are dropped here once the cache
    /// has run out of room.
    fn trim_memos(&self) {
        if self.overflowed.replace(false) || self.derived.borrow().len() >= DERIVED_CAP {
            self.derived.borrow_mut().clear();
            self.retained.set(0);
            self.memo_used.set(self.memo.borrow().len());
        }
        if self.memo_used.get() > MEMO_CAP {
            self.memo.borrow_mut().clear();
            for (_, c) in self.derived.borrow().iter() {
                c.memo.borrow_mut().clear();
            }
            self.memo_used.set(0);
        }
    }

    /// Fails if `value` would be written under its full IRI while that is also a term, one that
    /// has no IRI, is a reverse property, or whose `@container` or `@json` type reads the value
    /// differently.
    fn check_term_holds(&self, key: &str, compacted: &str, value: &Json) -> Result<(), JsonLdError> {
        if key != compacted || value.get("@preserve").is_some() {
            return Ok(());
        }
        match self.active.term_definition(key) {
            // JSON-LD 1.0 has no such error (W3C frame/t0010).
            Some(def)
                if self.mode != ProcessingMode::JsonLd10 && (def.iri() != Some(key) || def.is_reverse()) =>
            {
                Err(JsonLdError::with_detail(
                    E::IriConfusedWithPrefix,
                    format!("{key} is a term that stands for something else"),
                ))
            }
            Some(def) if !term_holds(&self.active, def, value) => Err(JsonLdError::with_detail(
                E::InvalidSetOrListObject,
                format!("the term {key} would change a value of its IRI"),
            )),
            _ => Ok(()),
        }
    }

    /// IRI Compaction against this context (see `context::inverse`'s `compact_iri`),
    /// memoised for the value shapes in [`Shape`].
    fn ciri(&self, iri: &str, value: Option<&Json>, vocab: bool, reverse: bool) -> String {
        let check = |result: Result<String, JsonLdError>| match result {
            Ok(result) => (result, false),
            Err(_) => {
                self.confused_iri.set(true);
                (iri.to_string(), true)
            }
        };
        let Some(shape) = Shape::of(value, &self.inverse) else {
            return check(try_compact_iri(
                &self.active,
                &self.inverse,
                iri,
                value,
                vocab,
                reverse,
                self.mode,
            ))
            .0;
        };
        let hit = |e: &&MemoEntry| e.1 == vocab && e.2 == reverse && e.0.is(&shape);
        if let Some(entries) = self.memo.borrow().get(iri) {
            if let Some(e) = entries.iter().find(hit) {
                debug_assert_eq!(
                    e.3,
                    try_compact_iri(
                        &self.active,
                        &self.inverse,
                        iri,
                        value,
                        vocab,
                        reverse,
                        self.mode,
                    )
                    .unwrap_or_else(|_| iri.to_string()),
                    "memoised IRI compaction diverged for {iri}"
                );
                if e.4 {
                    self.confused_iri.set(true);
                }
                return e.3.clone();
            }
        }
        let (result, confused) = check(try_compact_iri(
            &self.active,
            &self.inverse,
            iri,
            value,
            vocab,
            reverse,
            self.mode,
        ));
        let mut memo = self.memo.borrow_mut();
        let entries = match memo.get_mut(iri) {
            Some(entries) => entries,
            // A new IRI is memoised only within the budget shared with the root.
            None if self.memo_used.get() < MEMO_CALL_CAP => {
                self.memo_used.set(self.memo_used.get() + 1);
                memo.entry(iri.to_string()).or_default()
            }
            None => return result,
        };
        // Shapes vary with datatypes and language tags, so they are capped per IRI too.
        if entries.len() < MEMO_SHAPES {
            entries.push((shape.to_owned(), vocab, reverse, result.clone(), confused));
        }
        result
    }
}

/// Most distinct IRIs a root and its derived contexts keep memoised between calls (see
/// [`Ctx::trim_memos`]).
const MEMO_CAP: usize = 4096;

/// Most distinct IRIs a root and its derived contexts memoise within one call.
const MEMO_CALL_CAP: usize = 1 << 16;

/// Most value shapes memoised per IRI.
const MEMO_SHAPES: usize = 8;

/// Most derived (scoped or reverted) contexts a root keeps.
const DERIVED_CAP: usize = 256;

/// Most term definitions the cached derived contexts hold between them.
#[cfg(not(test))]
const RETAIN_BUDGET: usize = 1 << 18;
#[cfg(test)]
const RETAIN_BUDGET: usize = 1 << 16;

/// The source of [`Ctx::id`]s.
static NEXT_CTX_ID: AtomicU64 = AtomicU64::new(0);

/// One memoised IRI Compaction: (value shape, vocab, reverse, result).
type MemoEntry = (OwnedShape, bool, bool, String, bool);

/// Everything IRI Compaction reads from a `value`, for the shapes it is cheap to
/// summarise exactly: no value, a plain value object (`@value` plus optional `@type` /
/// `@language`), or a node object without `@index` / `@list` / `@graph` / `@preserve`
/// whose `@id` (if any) names no term (so it cannot round-trip through one).
#[derive(PartialEq)]
enum Shape<'a> {
    Bare,
    Value { ty: Option<&'a str>, lang: Option<&'a str>, lone_str: bool },
    Node { has_id: bool },
}

#[derive(PartialEq)]
enum OwnedShape {
    Bare,
    Value { ty: Option<String>, lang: Option<String>, lone_str: bool },
    Node { has_id: bool },
}

impl<'a> Shape<'a> {
    fn of(value: Option<&'a Json>, inverse: &InverseContext) -> Option<Shape<'a>> {
        let Some(value) = value else {
            return Some(Shape::Bare);
        };
        let Json::Obj(members) = value else {
            return None;
        };
        if let Some(v) = value.get("@value") {
            let (mut ty, mut lang) = (None, None);
            for (k, m) in members {
                match (k.as_str(), m) {
                    ("@value", _) => {}
                    ("@type", Json::Str(t)) => ty = Some(t.as_str()),
                    ("@language", Json::Str(l)) => lang = Some(l.as_str()),
                    _ => return None,
                }
            }
            // Whether a `@json` term fits depends on the literal itself.
            if ty == Some("@json") {
                return None;
            }
            let lone_str = members.len() == 1 && matches!(v, Json::Str(_));
            return Some(Shape::Value { ty, lang, lone_str });
        }
        let mut has_id = false;
        for (k, m) in members {
            match k.as_str() {
                "@index" | "@list" | "@graph" | "@preserve" | "@direction" | "@language" => {
                    return None
                }
                "@id" => match m {
                    Json::Str(id) if !inverse.has_iri(id) => has_id = true,
                    _ => return None,
                },
                _ => {}
            }
        }
        Some(Shape::Node { has_id })
    }

    fn to_owned(&self) -> OwnedShape {
        match *self {
            Shape::Bare => OwnedShape::Bare,
            Shape::Value { ty, lang, lone_str } => OwnedShape::Value {
                ty: ty.map(str::to_string),
                lang: lang.map(str::to_string),
                lone_str,
            },
            Shape::Node { has_id } => OwnedShape::Node { has_id },
        }
    }
}

impl OwnedShape {
    fn is(&self, shape: &Shape<'_>) -> bool {
        match (self, shape) {
            (OwnedShape::Bare, Shape::Bare) => true,
            (
                OwnedShape::Value { ty, lang, lone_str },
                Shape::Value { ty: t2, lang: l2, lone_str: s2 },
            ) => ty.as_deref() == *t2 && lang.as_deref() == *l2 && lone_str == s2,
            (OwnedShape::Node { has_id }, Shape::Node { has_id: h2 }) => has_id == h2,
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// The Compaction Algorithm
// ---------------------------------------------------------------------------

/// The recursive core of the Compaction Algorithm. `active_property` is the *compacted*
/// term (or keyword) whose value `element` is; `None` at the document root. `read` is how
/// expansion will read the result (see [`Read`]).
///
/// Every recursive descent of compaction comes back through here, so this is where the
/// walk's depth and visit bounds are charged.
fn compact_element(
    ctx: &Ctx,
    active_property: Option<&str>,
    element: &Json,
    read: Read,
    env: &Env,
) -> Result<Json, JsonLdError> {
    // step 1: retain the incoming context — values may be relevant to a previous
    // type-scoped context (used for @type compaction + type-scoped term lookups below).
    let type_scoped = ctx;

    // step 2: scalars (and null) are already in compact form.
    if let Json::Str(_) | Json::Raw(_) = element {
        return Ok(element.clone());
    }
    env.visit()?;

    // step 3: arrays — compact each item (dropping nulls), then collapse a singleton
    // unless disallowed by compactArrays / @graph / @set / a @list-@set container.
    if let Json::Arr(items) = element {
        let mut result: Vec<Json> = Vec::new();
        for item in items {
            // Recursion is counted per object; an array directly in an array counts too.
            let _nested = if matches!(item, Json::Arr(_)) { Some(budget::nest()?) } else { None };
            let compacted = compact_element(ctx, active_property, item, read, env)?;
            if !compacted.is_null() {
                result.push(compacted);
            }
        }
        let container = term_container(&ctx.active, active_property);
        let keep_array = result.len() != 1
            || !env.options.compact_arrays
            || matches!(active_property, Some("@graph") | Some("@set"))
            || container.iter().any(|c| c == "@list" || c == "@set");
        return Ok(if keep_array {
            Json::Arr(result)
        } else {
            result.into_iter().next().expect("exactly one element")
        });
    }

    let Json::Obj(members) = element else {
        // Str / Raw were handled by the scalar step.
        return Ok(element.clone());
    };

    let owned = node_ctx(ctx, active_property, element, read, env)?;
    let cur: &Ctx = owned.as_deref().unwrap_or(ctx);

    // step 6: value objects / node references — Value Compaction. The result is a scalar, or
    // the content of a JSON literal; expansion reads only a scalar as a value here, since the
    // whole value of a @json term is written without coming through here (step 12.8).
    if element.get("@value").is_some() || element.get("@id").is_some() {
        if let Some(v) = value_compact(cur, active_property, element, read == Read::IndexKey) {
            if v.is_scalar() && !v.is_null() {
                return Ok(v);
            }
        }
    }

    // Everything below recurses into this object's members.
    let _nested = budget::nest()?;

    // step 7: a list object under a @list-container term compacts to its bare items, unless
    // it has an @index. A bare array reverts no context, so they are read (and compacted)
    // under the incoming one.
    if element.is_list_object()
        && element.get("@index").is_none()
        && term_container(&ctx.active, active_property)
            .iter()
            .any(|c| c == "@list")
    {
        let list = element.get("@list").expect("list object");
        return compact_element(ctx, active_property, list, read, env);
    }

    // Any other list object nested in a list is read
    // with its items under the enclosing active property, not under @list, so they are
    // compacted that way too (a type coercion on the property applies to them).
    if element.is_list_object() {
        let list = element.get("@list").expect("list object");
        let items = match compact_element(cur, active_property, list, Read::Value, env)? {
            items @ Json::Arr(_) => items,
            other => Json::Arr(vec![other]),
        };
        let mut wrapper = Json::obj();
        wrapper.set(&cur.ciri("@list", None, true, false), items);
        if let Some(idx) = element.get("@index") {
            wrapper.set(&cur.ciri("@index", None, true, false), idx.clone());
        }
        if read == Read::Value {
            check_read(ctx, &wrapper, element)?;
        }
        return Ok(wrapper);
    }

    // step 8: reverse-property scope.
    let inside_reverse = active_property == Some("@reverse");

    // Expansion finds @type entries here, after property-scoped contexts and before
    // type-scoped ones.
    let before_types = cur;
    let owned_t = type_ctx(type_scoped, cur, element, env)?;
    let cur: &Ctx = owned_t.as_deref().unwrap_or(cur);

    // steps 10-12: build the compacted node.
    let mut result = Json::obj();

    let mut entries: Vec<(&str, &Json)> = members.iter().map(|(k, v)| (k.as_str(), v)).collect();
    if env.options.ordered {
        entries.sort_by(|a, b| a.0.cmp(b.0));
    }

    for (key, expanded_value) in entries {
        match key {
            // step 12.1: @id — compact the IRI (document-relative) under the alias.
            "@id" => {
                let compacted = match expanded_value {
                    Json::Str(s) => Json::Str(cur.ciri(s, None, false, false)),
                    // Frame-expanded documents may carry @id arrays; compact each
                    // (the framing bead consumes this — plain expansion always yields
                    // a single string).
                    Json::Arr(ids) => Json::Arr(
                        ids.iter()
                            .map(|id| match id {
                                Json::Str(s) => Json::Str(cur.ciri(s, None, false, false)),
                                other => other.clone(),
                            })
                            .collect(),
                    ),
                    other => other.clone(),
                };
                let alias = cur.ciri("@id", None, true, false);
                result.set(&alias, compacted);
                continue;
            }
            // step 12.2: @type — compact each type against the TYPE-SCOPED context;
            // array-ness follows the alias's @set container (1.1) or compactArrays. A
            // value object's datatype stays a string, the only form its grammar allows.
            "@type" => {
                let compacted = match expanded_value {
                    Json::Str(s) => Json::Str(type_term(type_scoped, before_types, s)),
                    Json::Arr(ts) => Json::Arr(
                        ts.iter()
                            .map(|t| match t {
                                Json::Str(s) => Json::Str(type_term(type_scoped, before_types, s)),
                                other => other.clone(),
                            })
                            .collect(),
                    ),
                    other => other.clone(),
                };
                // Expansion finds @type entries before it applies their type-scoped
                // contexts, so the key must read as @type both then and after; an alias
                // only one of those contexts defines would turn the types into data.
                let alias = before_types.ciri("@type", None, true, false);
                let alias = if cur.active.expand_iri(&alias, false, true).as_deref() == Some("@type") {
                    alias
                } else {
                    "@type".to_string()
                };
                let as_array = element.get("@value").is_none()
                    && ((env.options.processing_mode == ProcessingMode::JsonLd11
                        && term_container(&cur.active, Some(&alias))
                            .iter()
                            .any(|c| c == "@set"))
                        || !env.options.compact_arrays);
                add_value(&mut result, &alias, compacted, as_array);
                continue;
            }
            // step 12.3: @reverse — compact recursively, then redistribute entries whose
            // term is a reverse property onto the node itself.
            "@reverse" => {
                let compacted = compact_element(cur, Some("@reverse"), expanded_value, Read::Value, env)?;
                // The reverse map's terms and values were compacted under its own context
                // (see `node_ctx`), so they move onto the node only when that is this
                // context; otherwise the @reverse map keeps them.
                let rev = node_ctx(cur, Some("@reverse"), expanded_value, Read::Value, env)?;
                let same_ctx = rev.is_none();
                let rev: &Ctx = rev.as_deref().unwrap_or(cur);
                if let Json::Obj(rev_members) = compacted {
                    // Expansion rejects every keyword inside @reverse, @nest included, so
                    // nested terms are written unnested here.
                    let rev_members = rev_members.into_iter().flat_map(|(prop, val)| match val {
                        Json::Obj(nested) if rev.active.expand_iri(&prop, false, true).as_deref() == Some("@nest") => nested,
                        val => vec![(prop, val)],
                    });
                    let mut remaining: Vec<(String, Json)> = Vec::new();
                    for (prop, val) in rev_members {
                        let is_rev = same_ctx && cur.active.term_definition(&prop).is_some_and(|d| d.is_reverse());
                        if is_rev {
                            // An index map in an array would read back as a node.
                            let has = |k: &str| term_container(&cur.active, Some(&prop)).iter().any(|c| c == k);
                            let as_array = !has("@index") && (has("@set") || !env.options.compact_arrays);
                            add_value(&mut result, &prop, val, as_array);
                        } else if rev.active.term_definition(&prop).is_some_and(|d| d.is_reverse()) {
                            // Inside @reverse a reverse term would read as forward.
                            return Err(JsonLdError::with_detail(
                                E::InvalidReversePropertyMap,
                                format!("the reverse term {prop} reads differently on the node"),
                            ));
                        } else {
                            remaining.push((prop, val));
                        }
                    }
                    if !remaining.is_empty() {
                        let alias = cur.ciri("@reverse", None, true, false);
                        result.set(&alias, Json::Obj(remaining));
                    }
                }
                continue;
            }
            // step 12.4: @preserve (framing) — compact the payload, keep the keyword.
            "@preserve" => {
                result.set("@preserve", compact_element(cur, active_property, expanded_value, read, env)?);
                continue;
            }
            // step 12.5: an @index re-expressed by the active property's @index
            // container is dropped.
            "@index" if read == Read::IndexKey => {
                continue;
            }
            // step 12.6: @direction / @index / @language / @value pass through verbatim
            // under their aliases.
            "@direction" | "@index" | "@language" | "@value" => {
                let alias = cur.ciri(key, None, true, false);
                result.set(&alias, expanded_value.clone());
                continue;
            }
            _ => {}
        }

        // step 12.7: an empty-array value survives as an empty array under its term.
        if matches!(expanded_value, Json::Arr(a) if a.is_empty()) {
            let iap = cur.ciri(key, Some(expanded_value), true, inside_reverse);
            cur.check_term_holds(key, &iap, expanded_value)?;
            let nest = nest_target(&mut result, cur, &iap)?;
            add_value(nest, &iap, Json::Arr(Vec::new()), true);
            continue;
        }

        // step 12.8: per-item compaction. Expanded values are arrays; tolerate a bare
        // value defensively.
        let items: &[Json] = match expanded_value {
            Json::Arr(a) => a.as_slice(),
            other => std::slice::from_ref(other),
        };
        let mut maps = Maps::default();
        for item in items.iter().flat_map(preserved) {
            // 12.8.1: the item's own term selection (container/type/language aware).
            let iap = cur.ciri(key, Some(item), true, inside_reverse);
            cur.check_term_holds(key, &iap, item)?;
            let container = term_container(&cur.active, Some(&iap));
            // 12.8.4: array-ness for this term.
            let as_array = container.iter().any(|c| c == "@set")
                || iap == "@graph"
                || iap == "@list"
                || !env.options.compact_arrays;

            let item_is_list = item.is_list_object();
            let item_is_graph = is_graph_object(item);
            let list_container = container.iter().any(|c| c == "@list");
            // A plain @index map keys an item (not a graph's nodes) by the item's @index.
            let read = Read::of(container);
            let plain_index =
                read == Read::IndexMap && cur.active.term_definition(&iap).is_some_and(|d| d.index().is_none());
            // Expansion takes the whole value under a @json term as one JSON literal, whatever
            // the container, so the literal is written as it is, arrays and null included.
            // (Term selection only offers a @list-container one for a list of one literal.)
            let json_term =
                cur.active.term_definition(&iap).and_then(|d| d.type_mapping()) == Some("@json");
            let read = match read {
                _ if json_term => Read::Value,
                Read::IndexMap if plain_index && !item_is_graph => Read::IndexKey,
                read => read,
            };

            // 12.8.5: recurse — a list/graph object contributes its @list/@graph value.
            let inner: &Json = if item_is_list {
                item.get("@list").expect("list object")
            } else if item_is_graph {
                item.get("@graph").expect("graph object")
            } else {
                item
            };

            let literal = match inner {
                Json::Arr(list) if item_is_list => list.first(),
                other => Some(other),
            };
            let literal = literal.and_then(|l| l.get("@value")).filter(|_| json_term);

            // A @list-container term holds exactly one list, and a @json term one literal.
            // The spec overwrites the earlier list and makes one array of the literals; to
            // keep them, a further one on the same property goes under the absolute IRI as a
            // list or value object (an error when that spelling does not expand back to it).
            // Decided before recursing, so each item is compacted once.
            let second = ((item_is_list && list_container) || literal.is_some())
                && nest_target(&mut result, cur, &iap)?.get(&iap).is_some();
            if second
                && (cur.active.term_definition(key).is_some()
                    || cur.active.expand_iri(key, false, true).as_deref() != Some(key))
            {
                return Err(JsonLdError::with_detail(
                    E::InvalidSetOrListObject,
                    format!("several values for the @list or @json term {iap}"),
                ));
            }
            if let (Some(literal), false) = (literal, second) {
                env.visit()?;
                nest_target(&mut result, cur, &iap)?.set(&iap, literal.clone());
                continue;
            }
            // The property the item is written under: the absolute IRI carries no scoped
            // context, which could change how the second item's values read back.
            let property: &str = if second { key } else { &iap };

            // An @id map entry does not repeat the item's @id, which keys the map. The spec
            // takes the entry named by this context's @id alias, but the item's own
            // (scoped) context may alias @id differently and reuse this alias for data,
            // so the item is compacted without its @id instead.
            let id_keyed = read == Read::Reverted
                && !item_is_graph
                && container.iter().any(|c| c == "@id")
                && matches!(item.get("@id"), Some(Json::Str(_)));
            let without_id;
            let inner: &Json = if id_keyed {
                let mut rest = item.clone();
                take_entry(&mut rest, "@id");
                without_id = rest;
                &without_id
            } else {
                inner
            };

            // Expansion reads an explicit list or graph object's contents under the
            // wrapper's own context (from `read`, with the property's scoped context): a
            // list's items as values of the property, a graph's nodes as values of @graph,
            // and the nodes of a bare @graph container's @included wrapper with no
            // property. A @list-container term's bare array, a @graph map's entries and a
            // bare @graph container's lone node are read as the property's values.
            let has = |k: &str| container.iter().any(|c| c == k);
            let simple = is_simple_graph(item);
            // An empty graph only survives as an explicit graph object (see
            // `compact_graph_item`).
            let filled = !matches!(inner, Json::Arr(a) if a.is_empty());
            // A property-valued @graph @index map would read its key as a property, so
            // there graphs are written as explicit graph objects. (An @graph @id map and
            // a bare @graph container drop a graph's @index, as W3C compact/0088 and
            // 0079 require.)
            let graph_entry = item_is_graph
                && filled
                && has("@graph")
                && (has("@id") || (has("@index") && simple && plain_index));
            let lone_node = matches!(inner, Json::Arr(a) if a.len() == 1);
            let bare_graph = item_is_graph && filled && has("@graph") && simple && read == Read::Value;
            let wrapped = (item_is_list && (!list_container || second))
                || (item_is_graph && !graph_entry && !(bare_graph && lone_node));
            let wrapper_ctx = if wrapped { node_ctx(cur, Some(property), item, read, env)? } else { None };
            let wctx: &Ctx = wrapper_ctx.as_deref().unwrap_or(cur);
            let mut compacted_item = if !wrapped {
                compact_element(cur, Some(property), inner, read, env)?
            } else if item_is_list {
                compact_element(wctx, Some(property), inner, Read::Value, env)?
            } else if bare_graph {
                compact_element(wctx, None, inner, Read::Value, env)?
            } else {
                // Read as @graph's value, but written like the property's (12.8.7.4).
                match compact_element(wctx, Some("@graph"), inner, Read::Value, env)? {
                    Json::Arr(mut nodes) if nodes.len() == 1 && env.options.compact_arrays => {
                        nodes.pop().expect("one node")
                    }
                    nodes => nodes,
                }
            };

            // 12.8.6: list objects.
            if item_is_list {
                if !matches!(compacted_item, Json::Arr(_)) {
                    compacted_item = Json::Arr(vec![compacted_item]);
                }
                if list_container && !second {
                    nest_target(&mut result, cur, &iap)?.set(&iap, compacted_item);
                    continue;
                }
                // Re-wrap as a list object under the @list alias (+ verbatim @index),
                // spelled under the context expansion reads the wrapper with.
                let mut wrapper = Json::obj();
                wrapper.set(&wctx.ciri("@list", None, true, false), compacted_item);
                if let Some(idx) = item.get("@index") {
                    wrapper.set(&wctx.ciri("@index", None, true, false), idx.clone());
                }
                if second {
                    check_read(cur, &wrapper, item)?;
                    add_value(&mut result, key, wrapper, !env.options.compact_arrays);
                } else {
                    place_wrapper(&mut result, &mut maps, cur, &iap, container, item, wrapper, as_array)?;
                }
                continue;
            }

            // 12.8.7: graph objects — the four @graph container forms.
            if item_is_graph {
                compact_graph_item(
                    &mut result, &mut maps, cur, wctx, &iap, container, item, compacted_item, as_array,
                )?;
                continue;
            }

            // 12.8.9: @language / @index / @id / @type container maps (without @graph).
            // (Not for a second JSON literal, which goes under the full IRI, or for the null
            // that framing fills in, which is no value.)
            let map_kind = ["@language", "@index", "@id", "@type"]
                .into_iter()
                .filter(|_| !second && item.get("@preserve").is_none())
                .find(|k| container.iter().any(|c| c == k));
            if let Some(kind) = map_kind {
                if !container.iter().any(|c| c == "@graph") {
                    add_to_container_map(
                        &mut result,
                        &mut maps,
                        cur,
                        &iap,
                        kind,
                        item,
                        compacted_item,
                        as_array,
                        env,
                    )?;
                    continue;
                }
            }

            // 12.8.10: plain term entry.
            if second {
                add_value(&mut result, key, compacted_item, !env.options.compact_arrays);
                continue;
            }
            let nest = nest_target(&mut result, cur, &iap)?;
            add_value(nest, &iap, compacted_item, as_array);
        }
    }

    if read == Read::Value {
        check_read(ctx, &result, element)?;
    }
    Ok(result)
}

/// Step 12.8.7 — place one compacted **graph object** according to the `@graph`
/// container forms of its term, adding into `result` (through the `@nest` target).
#[allow(clippy::too_many_arguments)]
fn compact_graph_item(
    result: &mut Json,
    maps: &mut Maps,
    cur: &Ctx,
    wctx: &Ctx,
    iap: &str,
    container: &[String],
    item: &Json,
    mut compacted_item: Json,
    as_array: bool,
) -> Result<(), JsonLdError> {
    // The @graph container forms read an empty graph back as no value at all.
    let filled = !matches!(item.get("@graph"), Some(Json::Arr(a)) if a.is_empty());
    let has_graph = filled && container.iter().any(|c| c == "@graph");
    let has_id = container.iter().any(|c| c == "@id");
    let has_index = container.iter().any(|c| c == "@index");
    let simple = is_simple_graph(item);

    if has_graph && has_id {
        // 12.8.7.1: an @graph+@id map keyed by the (document-relative) graph name.
        let map_key = match item.get("@id").and_then(Json::as_str) {
            Some(id) => id_key(cur, id),
            None => cur.ciri("@none", None, true, false),
        };
        let nest = nest_target(result, cur, iap)?;
        maps.add(nest, iap, &map_key, compacted_item, as_array);
        return Ok(());
    }
    let plain_index = cur.active.term_definition(iap).is_some_and(|d| d.index().is_none());
    if has_graph && has_index && simple && plain_index {
        // 12.8.7.2: an @graph+@index map keyed by the graph's @index; an absent
        // @index files under @none, IRI-COMPACTED (12.8.7.2.2 "IRI compacting that
        // value") so a context alias for @none is honoured — same as 12.8.7.1 and
        // 12.8.9.9 above/below.
        let map_key = item
            .get("@index")
            .and_then(Json::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| cur.ciri("@none", None, true, false));
        let nest = nest_target(result, cur, iap)?;
        maps.add(nest, iap, &map_key, compacted_item, as_array);
        return Ok(());
    }
    // Expansion reads a wrapper's keys under `wctx`, the context it gives the
    // property's values.
    if has_graph && simple && !has_id && !has_index {
        // 12.8.7.3: a bare @graph container; several nodes need an @included wrapper so
        // they are not read back as distinct named graphs.
        if matches!(&compacted_item, Json::Arr(a) if a.len() > 1) {
            let mut wrapper = Json::obj();
            wrapper.set(&wctx.ciri("@included", None, true, false), compacted_item);
            check_read(cur, &wrapper, item)?;
            compacted_item = wrapper;
        }
        let nest = nest_target(result, cur, iap)?;
        add_value(nest, iap, compacted_item, as_array);
        return Ok(());
    }

    // A bare @graph container wraps every value in a graph object, so an empty graph,
    // which only an explicit graph object can carry, cannot go under it. (A named one
    // is written as the explicit graph object W3C compact/0080 requires, which reads
    // back as a graph holding that graph.)
    let graph_container = container.iter().any(|c| c == "@graph");
    if !filled && graph_container && !has_id && !has_index {
        return Err(JsonLdError::with_detail(
            E::InvalidSetOrListObject,
            format!("this graph cannot go under the @graph container term {iap}"),
        ));
    }
    // 12.8.7.4: no matching @graph container — re-wrap as an explicit graph object.
    let mut wrapper = Json::obj();
    wrapper.set(&wctx.ciri("@graph", None, true, false), compacted_item);
    if let Some(id) = item.get("@id").and_then(Json::as_str) {
        wrapper.set(&wctx.ciri("@id", None, true, false), Json::Str(id_key(wctx, id)));
    }
    if let Some(idx) = item.get("@index") {
        wrapper.set(&wctx.ciri("@index", None, true, false), idx.clone());
    }
    if graph_container && !has_id && (!has_index || (plain_index && filled)) {
        // A bare @graph container and a plain @graph @index map take the explicit
        // graph object directly (W3C compact/0080, 0083).
        check_read(cur, &wrapper, item)?;
        let nest = nest_target(result, cur, iap)?;
        add_value(nest, iap, wrapper, as_array);
        return Ok(());
    }
    place_wrapper(result, maps, cur, iap, container, item, wrapper, as_array)
}

/// Adds the list or graph object `wrapper` (for `item`) under `iap`. A map container
/// would read the wrapper's own keys as map keys, so there it goes under the map's
/// `@none` key, which expansion adds nothing for.
#[allow(clippy::too_many_arguments)]
fn place_wrapper(
    result: &mut Json,
    maps: &mut Maps,
    cur: &Ctx,
    iap: &str,
    container: &[String],
    item: &Json,
    wrapper: Json,
    as_array: bool,
) -> Result<(), JsonLdError> {
    let has = |k: &str| container.iter().any(|c| c == k);
    if has("@language") {
        return Err(JsonLdError::with_detail(
            E::InvalidLanguageMapValue,
            format!("a list or graph object cannot go in the language map {iap}"),
        ));
    }
    let nest = nest_target(result, cur, iap)?;
    if Read::of(container) == Read::Value {
        check_read(cur, &wrapper, item)?;
        add_value(nest, iap, wrapper, as_array);
    } else {
        let none = cur.ciri("@none", None, true, false);
        maps.add(nest, iap, &none, wrapper, as_array);
    }
    Ok(())
}

/// The (document-relative) spelling of `id` as a map key or graph name under `cur`: its
/// compacted form when that expands back to it and does not read as an `@none` alias,
/// else the full id.
fn id_key(cur: &Ctx, id: &str) -> String {
    let key = cur.ciri(id, None, false, false);
    let round_trips = cur.active.expand_iri(&key, true, false).as_deref() == Some(id)
        && cur.active.expand_iri(&key, false, true).as_deref() != Some("@none");
    if round_trips {
        key
    } else {
        id.to_string()
    }
}

/// Whether the type-map key `key` brings the same scoped context into expansion as into
/// compaction of `item`. Expansion looks the key up in `map_ctx` (the reverted context),
/// compaction applied the item's type-scoped contexts in `node`, so both must agree.
/// Expansion also applies a key's scoped context before the property's (`iap`) and lets
/// it propagate into nested objects, unlike a node's own type-scoped contexts, and reads
/// the item's other types under it, so with one the property must carry no scoped
/// context, either before the key's context or under it (as in `typed`, the item's
/// context), and the item must hold only values and no other type.
fn type_key_scoped_alike(cur: &Ctx, map_ctx: &Ctx, node: &Ctx, typed: &Ctx, iap: &str, key: &str, item: &Json) -> bool {
    let scoped = |c: &Ctx| c.active.term_definition(key).and_then(|d| d.context()).cloned();
    let expanded = scoped(map_ctx);
    if expanded != scoped(node) {
        return false;
    }
    let lone_type = item.get("@type").is_some_and(|t| type_strings(t).len() == 1);
    expanded.is_none()
        || ([cur, typed].iter().all(|c| c.active.term_definition(iap).and_then(|d| d.context()).is_none())
            && lone_type
            && !embeds_nodes(item))
}

/// Whether a property value of the node object `node` is anything but a value object:
/// a node object or reference, or a list or graph object, whose context reverts.
fn embeds_nodes(node: &Json) -> bool {
    let not_value = |v: &Json| matches!(v, Json::Obj(_)) && v.get("@value").is_none();
    match node {
        Json::Obj(members) => members.iter().any(|(k, v)| match (k.as_str(), v) {
            ("@id" | "@type" | "@index", _) => false,
            (_, Json::Arr(items)) => items.iter().any(not_value),
            (_, v) => not_value(v),
        }),
        _ => false,
    }
}

/// How expansion reads a value of a property, which decides the context the value is
/// compacted in (see [`node_ctx`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Read {
    /// A plain property value (or one in a `@list`, `@set` or bare `@graph` container):
    /// a non-propagated context reverts unless the value reads as a value object or a
    /// lone node reference, and the property's scoped context is looked up before that.
    Value,
    /// An `@index` map entry: nothing reverts.
    IndexMap,
    /// An `@index` map entry keyed by its own `@index` (a plain `@index` map), which the
    /// entry therefore does not repeat. Read as [`Read::IndexMap`].
    IndexKey,
    /// An `@id` or `@type` map entry: the map context is always the reverted one, and the
    /// property's scoped context is looked up in it.
    Reverted,
}

impl Read {
    /// How expansion reads a value of a property with `container` (an item, or the list
    /// or graph object wrapping it): a map container makes it a map entry.
    fn of(container: &[String]) -> Read {
        let has = |k: &str| container.iter().any(|c| c == k);
        if has("@id") || has("@type") {
            Read::Reverted
        } else if has("@index") {
            Read::IndexMap
        } else {
            Read::Value
        }
    }
}

/// The values that framing filled in as a default, or the item itself. Compaction selects a
/// term for each of them, like for any other value. A `"@null"` default keeps its wrapper.
fn preserved(item: &Json) -> &[Json] {
    match item.get("@preserve") {
        Some(Json::Arr(values)) if !values.is_empty() && values.iter().all(|v| matches!(v, Json::Obj(_))) => values,
        _ => std::slice::from_ref(item),
    }
}

/// Checks that expansion, reading `out` (the compacted `item`) as a property value under
/// `incoming`, makes the same step-4 reversion choice compaction made from `item`.
/// Expansion decides by `out`'s keys, so an alias that reads as `@value` or `@id` only
/// in `incoming` (a type-scoped context) would make it read the object differently.
fn check_read(incoming: &Ctx, out: &Json, item: &Json) -> Result<(), JsonLdError> {
    let (Some(_), Json::Obj(members)) = (&incoming.active.previous_context, out) else {
        return Ok(());
    };
    let reads_as = |k: &str, kw: &str| k == kw || incoming.active.expand_iri(k, false, true).as_deref() == Some(kw);
    let expansion_keeps =
        members.iter().any(|(k, _)| reads_as(k, "@value")) || (members.len() == 1 && reads_as(&members[0].0, "@id"));
    let lone_ref = matches!(item, Json::Obj(m) if m.len() == 1 && m[0].0 == "@id");
    let compaction_kept = item.get("@value").is_some() || lone_ref;
    if expansion_keeps == compaction_kept {
        Ok(())
    } else {
        Err(JsonLdError::with_detail(
            E::InvalidScopedContext,
            "a type-scoped keyword alias would change how a compacted value reads back",
        ))
    }
}

/// Steps 4–5: the context a node object `element` under `active_property` is compacted
/// in, when it differs from `ctx` (previous-context reversion or a property-scoped
/// context). Every context switch of the compaction walk goes through here and through
/// [`type_ctx`]; `read` mirrors how expansion will choose the context for the value.
fn node_ctx(
    ctx: &Ctx,
    active_property: Option<&str>,
    element: &Json,
    read: Read,
    env: &Env,
) -> Result<Option<Rc<Ctx>>, JsonLdError> {
    let mut owned: Option<Rc<Ctx>> = None;

    // step 4: non-propagated (type-scoped) contexts do not apply when processing a new
    // node object — revert to the previous context unless element is a value object or
    // a lone node reference. Expansion's map entries decide this by container instead.
    if let Some(prev) = &ctx.active.previous_context {
        let revert = match read {
            Read::Value => {
                let single_id = matches!(element, Json::Obj(m) if m.len() == 1 && m[0].0 == "@id");
                element.get("@value").is_none() && !single_id
            }
            Read::IndexMap | Read::IndexKey => false,
            Read::Reverted => true,
        };
        if revert {
            owned = Some(env.derived(DerivedKey::Revert(Arc::clone(prev)), || {
                budget::charge(prev.term_count() * budget::DEFINITION + 1)?;
                Ok((**prev).clone())
            })?);
        }
    }

    // step 5: apply the active property's property-scoped context, if any. The term
    // LOOKUP runs against the INCOMING (pre-reversion) context — a term defined by the
    // parent's type-scoped context still carries its property-scoped context into the
    // child node (W3C compact/c013) — while the application folds onto the (possibly
    // reverted) context from step 4, mirroring the reference implementations.
    // An @id or @type map looks the property up in the reverted map context instead.
    if let Some(ap) = active_property {
        let lookup: &Ctx = match read {
            Read::Reverted => owned.as_deref().unwrap_or(ctx),
            _ => ctx,
        };
        if let Some(def) = lookup.active.term_definition(ap) {
            if let Some(local) = def.context() {
                let base: &Ctx = owned.as_deref().unwrap_or(ctx);
                let key = DerivedKey::Scoped {
                    lookup: lookup.id,
                    base: base.id,
                    term: ap.to_string(),
                    type_scoped: false,
                };
                owned = Some(env.derived(key, || {
                    base.active.process_scoped(
                        local,
                        def.base_url.clone(),
                        true, // override protected
                        true, // propagate
                        env.loader,
                        env.options,
                    )
                })?);
            }
        }
    }
    Ok(owned)
}

/// Step 12.2's spelling of the type `iri`. The spec compacts it against `type_scoped`, the
/// incoming context, but expansion reads @type values under `expansion` (the node's
/// property-scoped context), which may give that spelling another meaning; then the
/// spelling is taken from `expansion` itself, or the IRI is kept whole.
fn type_term(type_scoped: &Ctx, expansion: &Ctx, iri: &str) -> String {
    if std::ptr::eq(type_scoped, expansion) {
        return type_scoped.ciri(iri, None, true, false);
    }
    let reads_back = |t: &str| expansion.active.expand_iri(t, true, true).as_deref() == Some(iri);
    let term = type_scoped.ciri(iri, None, true, false);
    if reads_back(&term) {
        return term;
    }
    let term = expansion.ciri(iri, None, true, false);
    if reads_back(&term) {
        term
    } else {
        iri.to_string()
    }
}

/// Step 9 — the context with the type-scoped contexts of `element`'s types applied
/// onto `cur` (in lexicographic order of the compacted types, propagate false). Type
/// terms are spelled by [`type_term`] and looked up in `cur`, as expansion will read
/// them. `None` when no type carries a scoped context.
fn type_ctx(
    type_scoped: &Ctx,
    cur: &Ctx,
    element: &Json,
    env: &Env,
) -> Result<Option<Rc<Ctx>>, JsonLdError> {
    let mut owned_t: Option<Rc<Ctx>> = None;
    if let Some(types) = element.get("@type") {
        let mut compacted_types: Vec<String> = type_strings(types)
            .into_iter()
            .map(|t| type_term(type_scoped, cur, t))
            .collect();
        compacted_types.sort();
        for term in &compacted_types {
            if let Some(def) = cur.active.term_definition(term) {
                if let Some(local) = def.context() {
                    let base: &Ctx = owned_t.as_deref().unwrap_or(cur);
                    let key = DerivedKey::Scoped {
                        lookup: cur.id,
                        base: base.id,
                        term: term.clone(),
                        type_scoped: true,
                    };
                    owned_t = Some(env.derived(key, || {
                        base.active.process_scoped(
                            local,
                            def.base_url.clone(),
                            false, // override protected
                            false, // propagate
                            env.loader,
                            env.options,
                        )
                    })?);
                }
            }
        }
    }
    Ok(owned_t)
}

/// Step 12.8.9 — add one compacted item into a `@language` / `@index` / `@id` / `@type`
/// container map under its map key.
#[allow(clippy::too_many_arguments)]
fn add_to_container_map(
    result: &mut Json,
    maps: &mut Maps,
    cur: &Ctx,
    iap: &str,
    kind: &str,
    item: &Json,
    mut compacted_item: Json,
    as_array: bool,
    env: &Env,
) -> Result<(), JsonLdError> {
    // 12.8.9.3: a property-valued index uses the term's index mapping instead of @index.
    let index_key = cur
        .active
        .term_definition(iap)
        .and_then(|d| d.index())
        .unwrap_or("@index")
        .to_string();
    let mut map_key: Option<String> = None;

    if kind == "@language" && item.get("@value").is_some() {
        // 12.8.9.4: language maps hold the bare @value; the key is the item's @language.
        compacted_item = item.get("@value").expect("guarded").clone();
        map_key = item
            .get("@language")
            .and_then(Json::as_str)
            .map(str::to_string);
    } else if kind == "@index" && index_key == "@index" {
        // 12.8.9.5: plain index maps key on the item's @index.
        map_key = item
            .get("@index")
            .and_then(Json::as_str)
            .map(str::to_string);
    } else if kind == "@index" {
        // 12.8.9.6: property-valued index maps — the key is the first value of the
        // (compacted) index property; remaining values stay on the property.
        // The item was compacted under its own (property- and type-scoped) context, which
        // may give the index name another meaning; the entry is only taken when it agrees.
        let node = node_ctx(cur, Some(iap), item, Read::IndexMap, env)?;
        let node: &Ctx = node.as_deref().unwrap_or(cur);
        let typed = type_ctx(cur, node, item, env)?;
        // When that context reads the term's index name as another property, a reader
        // could resolve the map key either way, so the value stays put under @none.
        let item_ctx = typed.as_deref().unwrap_or(node);
        let index_iri = cur.active.expand_iri(&index_key, false, true).unwrap_or_default();
        let agrees = item_ctx.active.expand_iri(&index_key, false, true).as_deref()
            == Some(index_iri.as_str());
        // The item's entries are named under the item's context, so the index property's
        // entry is the one that expands to the index IRI there; another entry carrying the
        // same name in the enclosing context is a different property.
        let reads_as_index =
            |k: &str| item_ctx.active.expand_iri(k, false, true).as_deref() == Some(index_iri.as_str());
        // A list value of the index property is one value, whose items cannot key the map.
        let holds_list = match item.get(&index_iri) {
            Some(Json::Arr(vals)) => vals.iter().any(Json::is_list_object),
            Some(v) => v.is_list_object(),
            None => false,
        };
        let container_key = match &compacted_item {
            Json::Obj(m) if agrees && !holds_list => m.iter().map(|(k, _)| k.clone()).find(|k| reads_as_index(k)),
            _ => None,
        };
        let taken = container_key.as_deref().and_then(|k| take_entry(&mut compacted_item, k));
        let container_key = container_key.unwrap_or_default();
        if let Some(taken) = taken {
            let mut vals = match taken {
                Json::Arr(a) => a,
                other => vec![other],
            };
            if !vals.is_empty() {
                let first = vals.remove(0);
                // Expansion re-reads the key by Value Expansion under this context, which
                // may differ from the item's (e.g. a type-scoped @type: @id). A key that
                // does not read back as the original value, or that reads as an @none
                // alias and would be dropped, stays on the property instead.
                let original = item.get(&index_iri).and_then(|v| match v {
                    Json::Arr(a) => a.first(),
                    other => Some(other),
                });
                map_key = first.as_str().map(str::to_string).filter(|k| {
                    cur.active.expand_iri(k, false, true).as_deref() != Some("@none")
                        && original.is_some_and(|o| {
                            let key = Json::Str(k.clone());
                            same_entries(&expand_value(&cur.active, &index_key, &key), o)
                        })
                });
                for v in vals {
                    add_value(&mut compacted_item, &container_key, v, false);
                }
                // A non-string first value cannot key a map — keep it on the property.
                if map_key.is_none() {
                    add_value(&mut compacted_item, &container_key, first, false);
                }
            }
        }
    } else if kind == "@id" {
        // 12.8.9.7: id maps key on the item's @id, which the caller compacted the item
        // without (see `id_keyed`).
        if let Some(Json::Str(id)) = item.get("@id") {
            map_key = Some(id_key(cur, id));
        }
    } else if kind == "@type" {
        // Expansion reads a type map's values under the reverted context, which the
        // caller compacted the item under (`Read::Reverted`).
        let reverted = node_ctx(cur, None, &Json::obj(), Read::Reverted, env)?;
        let map_ctx: &Ctx = reverted.as_deref().unwrap_or(cur);
        // 12.8.9.8: type maps key on the first compacted type; remaining types stay. The
        // spec names the entry by this context's @type alias, but the item was compacted
        // under the term's scoped context, which may alias @type differently and reuse
        // this alias for data, so the alias is taken from that context (including the
        // type-scoped contexts of the item's own types).
        let node = node_ctx(cur, Some(iap), item, Read::Reverted, env)?;
        let node: &Ctx = node.as_deref().unwrap_or(cur);
        let typed = type_ctx(cur, node, item, env)?;
        let item_ctx: &Ctx = typed.as_deref().unwrap_or(node);
        let container_key = item_ctx.ciri("@type", None, true, false);
        if let Some(taken) = take_entry(&mut compacted_item, &container_key) {
            let mut vals = match taken {
                Json::Arr(a) => a,
                other => vec![other],
            };
            if !vals.is_empty() {
                let first = vals.remove(0);
                // Expansion reads the key under this context, and applies a key's scoped
                // context differently (see `type_key_scoped_alike`); a key read as
                // another type, or a scoped context that would read the item
                // differently, leaves the type on the item.
                let ty = item.get("@type").and_then(|t| type_strings(t).first().copied());
                map_key = first.as_str().map(str::to_string).filter(|k| {
                    cur.active.expand_iri(k, false, true).as_deref() == ty
                        && type_key_scoped_alike(cur, map_ctx, node, item_ctx, iap, k, item)
                });
                for v in vals {
                    add_value(&mut compacted_item, &container_key, v, false);
                }
                if map_key.is_none() {
                    add_value(&mut compacted_item, &container_key, first, false);
                }
            }
        }
        // 12.8.9.8.4: a leftover lone node reference re-compacts (it may collapse to a
        // string under an @id/@vocab-typed term). Its key was written under the item's
        // context, and only an item that has an @id is a reference. A key with a scoped
        // context changes how expansion reads the property's values, so there the
        // reference stays a node object.
        let key_scoped = map_key.as_deref().is_some_and(|k| {
            map_ctx.active.term_definition(k).is_some_and(|d| d.context().is_some())
        });
        let id = item.get("@id").filter(|id| !key_scoped && matches!(id, Json::Str(_)));
        let lone_id = match &compacted_item {
            Json::Obj(m) if m.len() == 1 && id.is_some() => {
                item_ctx.active.expand_iri(&m[0].0, false, true).as_deref() == Some("@id")
            }
            _ => false,
        };
        if let (true, Some(id)) = (lone_id, id) {
            let mut single = Json::obj();
            single.set("@id", id.clone());
            compacted_item = compact_element(map_ctx, Some(iap), &single, Read::Reverted, env)?;
        }
    }

    // 12.8.9.9: an absent key files under (a possibly aliased) @none.
    let map_key = map_key.unwrap_or_else(|| cur.ciri("@none", None, true, false));
    let nest = nest_target(result, cur, iap)?;
    maps.add(nest, iap, &map_key, compacted_item, as_array);
    Ok(())
}

// ---------------------------------------------------------------------------
// Value Compaction
// ---------------------------------------------------------------------------

/// **Value Compaction**. Returns `Some(compacted)` when the value object / node
/// reference compacts to a bare value under `active_property`'s term definition
/// (type-mapping match, `@id`/`@vocab` coercion, language + direction matching,
/// non-string literal, or a `@json` payload), or `None` when compaction is disabled and
/// the caller must fall through to the general (map-shaped) path.
fn value_compact(cur: &Ctx, active_property: Option<&str>, value: &Json, index_keyed: bool) -> Option<Json> {
    let def = active_property.and_then(|p| cur.active.term_definition(p));
    let type_mapping = def.and_then(|d| d.type_mapping());

    // steps 4-5: the effective language / direction for the property (term overrides
    // fall back to the context defaults; an explicit null suppresses).
    let language: Option<String> = match def.map(|d| d.language()) {
        Some(Override::Set(l)) => Some(l.clone()),
        Some(Override::Null) => None,
        _ => cur.active.default_language().map(str::to_string),
    };
    let direction: Option<Direction> = match def.map(|d| d.direction()) {
        Some(Override::Set(d)) => Some(*d),
        Some(Override::Null) => None,
        _ => cur.active.default_base_direction(),
    };

    // The @index pass-through condition shared by steps 6-10: an @index survives only
    // as the key of a plain @index map holding the value.
    let index_ok = value.get("@index").is_none() || index_keyed;

    let keys: Vec<&str> = match value {
        Json::Obj(m) => m.iter().map(|(k, _)| k.as_str()).collect(),
        _ => return None,
    };
    let tval = value.get("@type").and_then(Json::as_str);

    // step 6: a node reference (@id plus at most @index) under an @id/@vocab-typed term
    // compacts to the compacted IRI.
    if value.get("@id").is_some() && keys.iter().all(|k| matches!(*k, "@id" | "@index")) && index_ok {
        if let Some(id) = value.get("@id").and_then(Json::as_str) {
            match type_mapping {
                Some("@id") => return Some(Json::Str(cur.ciri(id, None, false, false))),
                Some("@vocab") => return Some(Json::Str(cur.ciri(id, None, true, false))),
                _ => {}
            }
        }
        return None;
    }
    // step 7: a matching @type drops to the bare @value (this is also the @json path)
    // — GUARDED by `index_ok`: the REC's literal text has no @index condition here,
    // but dropping to a bare @value while the object carries an @index that no
    // @index container re-expresses would silently LOSE the @index (the
    // self-reparse-invisible data-loss class this module exists to prevent).
    // jsonld.js guards identically (`preserveIndex`); with the guard the value
    // falls through to the general map path, which keeps @type + @index verbatim.
    if tval.is_some() && tval == type_mapping && index_ok {
        return value.get("@value").cloned();
    }
    // step 8: compaction disabled — @none type mapping, or a non-matching @type.
    if type_mapping == Some("@none") || (tval.is_some() && tval != type_mapping) {
        return None;
    }
    // step 9: non-string literals compact whenever the @index (if any) is re-expressed
    // by an @index container.
    // A bare value would be read back under the property's type mapping, which here the
    // value does not carry (term selection avoids such a term, but a list nested in a
    // list keeps its property): a datatype coerces any value, @id/@vocab a string.
    let coerces = |string: bool| match type_mapping {
        Some("@id" | "@vocab") => string,
        Some(_) => true,
        None => false,
    };
    if let Some(v) = value.get("@value") {
        if !matches!(v, Json::Str(_)) {
            // Nor could it say the direction. (The text drops it.)
            let bare = index_ok && !coerces(false) && value.get("@direction").is_none();
            return bare.then(|| v.clone());
        }
        if coerces(true) {
            return None;
        }
        // step 10: string literals compact when language AND direction match the
        // property's effective mappings (case-insensitively; absence matches null).
        let vlang = value.get("@language").and_then(Json::as_str);
        let vdir = value.get("@direction").and_then(Json::as_str);
        let lang_matches = match (&language, vlang) {
            (Some(l), Some(vl)) => l.eq_ignore_ascii_case(vl),
            (None, None) => true,
            _ => false,
        };
        let dir_matches = match (direction, vdir) {
            (Some(d), Some(vd)) => d.as_str().eq_ignore_ascii_case(vd),
            (None, None) => true,
            _ => false,
        };
        if lang_matches && dir_matches && index_ok {
            return Some(v.clone());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The container maps that one property's values go into: by term, where their keys are.
#[derive(Default)]
struct Maps(FxMap<String, Positions>);

impl Maps {
    /// Adds `value` under `key` to the map that `parent` has for `term`, created when absent.
    fn add(&mut self, parent: &mut Json, term: &str, key: &str, value: Json, as_array: bool) {
        let Json::Obj(members) = get_or_create_map(parent, term) else { return };
        let at = if members.len() <= SHORT {
            members.iter().position(|(k, _)| k == key)
        } else {
            if !self.0.contains_key(term) {
                self.0.insert(term.to_string(), Positions::default());
            }
            self.0.get_mut(term).expect("just ensured").find(members, key)
        };
        add_value_at(members, at, key, value, as_array);
    }
}

/// The spec's **add value** helper: adds `value` to `obj[key]`, promoting to (or
/// creating) an array per `as_array`, and flattening array values element-wise. It looks `key` up
/// once, however many values there are.
fn add_value(obj: &mut Json, key: &str, value: Json, as_array: bool) {
    let Json::Obj(members) = obj else { return };
    let at = members.iter().position(|(k, _)| k == key);
    add_value_at(members, at, key, value, as_array);
}

/// [`add_value`] with `at`, the position of `key` among `members`, if it is there.
fn add_value_at(members: &mut Vec<(String, Json)>, at: Option<usize>, key: &str, value: Json, as_array: bool) {
    fn add(slot: &mut Option<Json>, value: Json) {
        if let Json::Arr(items) = value {
            return items.into_iter().for_each(|v| add(slot, v));
        }
        *slot = Some(match slot.take() {
            None => value,
            Some(Json::Arr(mut items)) => {
                items.push(value);
                Json::Arr(items)
            }
            Some(existing) => Json::Arr(vec![existing, value]),
        });
    }
    let mut slot = at.map(|at| std::mem::take(&mut members[at].1));
    if as_array {
        slot = Some(match slot {
            None => Json::Arr(Vec::new()),
            Some(items @ Json::Arr(_)) => items,
            Some(existing) => Json::Arr(vec![existing]),
        });
    }
    add(&mut slot, value);
    match (at, slot) {
        (Some(at), Some(slot)) => members[at].1 = slot,
        (None, Some(slot)) => members.push((key.to_string(), slot)),
        (_, None) => {}
    }
}

/// Resolves the `@nest` target for a term: `result` itself, or the (created-on-demand)
/// nest map named by the term's nest mapping. Raises `invalid @nest value` when the nest
/// term neither is `@nest` nor expands to it.
fn nest_target<'a>(
    result: &'a mut Json,
    cur: &Ctx,
    iap: &str,
) -> Result<&'a mut Json, JsonLdError> {
    let nest_term = match cur.active.term_definition(iap).and_then(|d| d.nest()) {
        Some(n) => n.to_string(),
        None => return Ok(result),
    };
    if nest_term != "@nest"
        && cur.active.expand_iri(&nest_term, false, true).as_deref() != Some("@nest")
    {
        return Err(JsonLdError::with_detail(
            E::InvalidNestValue,
            format!("nest term {} does not expand to @nest", nest_term),
        ));
    }
    if result.get(&nest_term).is_none() {
        result.set(&nest_term, Json::obj());
    }
    Ok(result.get_mut(&nest_term).expect("nest entry just ensured"))
}

/// JSON equality ignoring the order of object members.
fn same_entries(a: &Json, b: &Json) -> bool {
    match (a, b) {
        (Json::Obj(x), Json::Obj(y)) => {
            x.len() == y.len()
                && x.iter().all(|(k, v)| y.iter().any(|(k2, v2)| k == k2 && same_entries(v, v2)))
        }
        (Json::Arr(x), Json::Arr(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| same_entries(v, w))
        }
        _ => a == b,
    }
}

/// Removes and returns the `key` member of a JSON object, if present.
fn take_entry(obj: &mut Json, key: &str) -> Option<Json> {
    match obj {
        Json::Obj(members) => {
            let idx = members.iter().position(|(k, _)| k == key)?;
            Some(members.remove(idx).1)
        }
        _ => None,
    }
}

/// The `key` map entry of `parent`, created as an empty map when absent.
fn get_or_create_map<'a>(parent: &'a mut Json, key: &str) -> &'a mut Json {
    if parent.get(key).is_none() {
        parent.set(key, Json::obj());
    }
    parent.get_mut(key).expect("entry just ensured")
}

/// The container mapping of `term` in `active`, or an empty slice.
fn term_container<'a>(active: &'a ActiveContext, term: Option<&str>) -> &'a [String] {
    term.and_then(|t| active.term_definition(t))
        .map(|d| d.container())
        .unwrap_or(&[])
}

/// The string members of a `@type` value (a string or an array of strings).
fn type_strings(j: &Json) -> Vec<&str> {
    j.items().iter().filter_map(Json::as_str).collect()
}

/// True iff `j` is a graph object: a map with `@graph` whose other entries are at most
/// `@id`, `@index`, and `@context`.
fn is_graph_object(j: &Json) -> bool {
    match j {
        Json::Obj(members) => {
            j.get("@graph").is_some()
                && members
                    .iter()
                    .all(|(k, _)| matches!(k.as_str(), "@graph" | "@id" | "@index" | "@context"))
        }
        _ => false,
    }
}

/// True iff `j` is a **simple** graph object (a graph object without `@id`).
fn is_simple_graph(j: &Json) -> bool {
    is_graph_object(j) && j.get("@id").is_none()
}

/// True iff a caller context value is empty (`null`, `{}`, or `[]`) — an empty context
/// is not embedded in the compacted output.
fn context_is_empty(ctx: &Json) -> bool {
    match ctx {
        Json::Raw(r) => r == "null",
        Json::Obj(m) => m.is_empty(),
        Json::Arr(a) => a.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoopLoader;

    #[test]
    fn entries_are_the_same_in_any_order() {
        let same = |a: &str, b: &str| same_entries(&Json::parse(a).unwrap(), &Json::parse(b).unwrap());
        assert!(same(r#"{"a":[1,{"b":2,"c":3}],"d":4}"#, r#"{"d":4,"a":[1,{"c":3,"b":2}]}"#));
        for (a, b) in [("[1]", "[1,2]"), ("[1,2]", "[2,1]"), (r#"{"a":1}"#, r#"{"a":1,"b":2}"#), (r#"{"a":1}"#, r#"{"b":1}"#)] {
            assert!(!same(a, b) && !same(b, a), "{a} {b}");
        }
    }

    #[test]
    fn distinct_frames_reuse_cached_inverse_contexts() {
        ROOT_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let input = Json::parse(r#"[{"@id":"http://ex/s","http://ex/p":[{"@value":"v"}]}]"#).unwrap();
        let opts = JsonLdOptions::default();
        let fopts = crate::frame::FrameOptions::default();
        // Every frame is distinct, but its context alternates between two definitions.
        // Both the expanded-frame cache and a single-entry root cache miss each time.
        for i in 0..6 {
            let term = if i % 2 == 0 { "p" } else { "q" };
            let f = Json::parse(&format!(r#"{{"@context":{{"{term}":"http://ex/p"}},"{term}":{{}},"@id":["http://ex/s","http://ex/unused{i}"]}}"#)).unwrap();
            let out = crate::frame::frame(&input, &f, &opts, &fopts, &NoopLoader).unwrap();
            let mut bytes = String::new();
            out.write(&mut bytes);
            assert_eq!(bytes, format!(r#"{{"@context":{{"{term}":"http://ex/p"}},"@id":"http://ex/s","{term}":"v"}}"#));
        }
        assert_eq!(ROOT_CACHE.with(|cache| cache.borrow().hits), 4);
    }

    #[test]
    fn root_cache_evicts_the_least_recent_inverse_context() {
        ROOT_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let opts = JsonLdOptions::default();
        let contexts: Vec<_> = (0..9).map(|i| Json::parse(&format!(r#"{{"p":"http://ex/{i}"}}"#)).unwrap()).collect();
        let get = |c: &Json| root_ctx(c, None, &opts, &NoopLoader).unwrap();
        let first: Vec<_> = contexts[..8].iter().map(get).collect();
        assert!(Rc::ptr_eq(&first[0], &get(&contexts[0])));
        get(&contexts[8]);
        assert!(Rc::ptr_eq(&first[0], &get(&contexts[0])));
        assert!(!Rc::ptr_eq(&first[1], &get(&contexts[1])));
    }

    #[test]
    fn root_cache_separates_base_and_options() {
        ROOT_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let local = Json::parse(r#"{"p":"http://ex/p"}"#).unwrap();
        let opts = JsonLdOptions::default();
        let other = JsonLdOptions { compact_arrays: false, ..opts.clone() };
        let a = root_ctx(&local, Some("http://ex/a/"), &opts, &NoopLoader).unwrap();
        let b = root_ctx(&local, Some("http://ex/b/"), &opts, &NoopLoader).unwrap();
        let c = root_ctx(&local, Some("http://ex/a/"), &other, &NoopLoader).unwrap();
        assert_eq!(a.active.base_iri(), Some("http://ex/a/"));
        assert_eq!(b.active.base_iri(), Some("http://ex/b/"));
        assert!(!Rc::ptr_eq(&a, &c));
        assert_eq!(ROOT_CACHE.with(|cache| cache.borrow().hits), 0);
        assert!(Rc::ptr_eq(&a, &root_ctx(&local, Some("http://ex/a/"), &opts, &NoopLoader).unwrap()));
        assert!(Rc::ptr_eq(&b, &root_ctx(&local, Some("http://ex/b/"), &opts, &NoopLoader).unwrap()));
        assert!(Rc::ptr_eq(&c, &root_ctx(&local, Some("http://ex/a/"), &other, &NoopLoader).unwrap()));
        // Exercise output options through the public compaction entry point as well.
        let input = Json::parse(r#"[{"http://ex/p":[{"@value":"v"}]}]"#).unwrap();
        for o in [&opts, &other, &opts, &other] {
            let out = compact_expanded(&input, &local, o, &NoopLoader).unwrap();
            let node = match out.get("@graph") {
                Some(Json::Arr(nodes)) => &nodes[0],
                _ => &out,
            };
            let expected = if o.compact_arrays {
                Json::Str("v".into())
            } else {
                Json::Arr(vec![Json::Str("v".into())])
            };
            assert_eq!(node.get("p"), Some(&expected));
        }
    }

    #[test]
    fn root_cache_does_not_reuse_loader_state() {
        struct Loader(std::cell::Cell<usize>);
        impl DocumentLoader for Loader {
            fn load_document(&self, url: &str) -> Result<crate::RemoteDocument, JsonLdError> {
                let n = self.0.get();
                self.0.set(n + 1);
                Ok(crate::RemoteDocument::new(format!(r#"{{"@context":{{"p":"http://ex/{n}"}}}}"#), url))
            }
        }
        ROOT_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let loader = Loader(std::cell::Cell::new(0));
        let remote = Json::Str("http://ex/context".into());
        let opts = JsonLdOptions::default();
        let first = root_ctx(&remote, None, &opts, &loader).unwrap();
        let second = root_ctx(&remote, None, &opts, &loader).unwrap();
        assert_eq!(first.active.term_definition("p").unwrap().iri(), Some("http://ex/0"));
        assert_eq!(second.active.term_definition("p").unwrap().iri(), Some("http://ex/1"));
        assert!(root_ctx(&remote, None, &opts, &NoopLoader).is_err());
        assert_eq!(ROOT_CACHE.with(|cache| cache.borrow().hits), 0);
    }

    fn compact_type_scoped_id_maps(aliases: Vec<&'static str>) -> Result<Json, JsonLdError> {
        struct Loader(RefCell<std::vec::IntoIter<&'static str>>);
        impl DocumentLoader for Loader {
            fn load_document(&self, url: &str) -> Result<crate::RemoteDocument, JsonLdError> {
                assert_eq!(url, "https://ex/ctx");
                let Some(alias) = self.0.borrow_mut().next() else {
                    return NoopLoader.load_document(url);
                };
                Ok(crate::RemoteDocument::new(
                    format!(r#"{{"@context":{{"{alias}":"https://ex/name"}}}}"#),
                    url,
                ))
            }
        }
        let ctx = Json::parse(
            r#"{
                "A":{"@id":"https://ex/A","@context":{}},
                "B":{"@id":"https://ex/B","@context":{}},
                "p":{"@id":"https://ex/p","@container":"@id","@context":"https://ex/ctx"}
            }"#,
        )
        .unwrap();
        let doc = Json::parse(
            r#"[
                {"@type":["https://ex/A"],"https://ex/p":[{"@id":"https://ex/a","https://ex/name":[{"@value":"Ada"}]}]},
                {"@type":["https://ex/A"],"https://ex/p":[{"@id":"https://ex/c","https://ex/name":[{"@value":"Cam"}]}]},
                {"@type":["https://ex/B"],"https://ex/p":[{"@id":"https://ex/b","https://ex/name":[{"@value":"Bob"}]}]}
            ]"#,
        )
        .unwrap();
        let loader = Loader(RefCell::new(aliases.into_iter()));
        compact_expanded(&doc, &ctx, &JsonLdOptions::default(), &loader)
    }

    #[test]
    fn distinct_type_scopes_revert_before_loading_id_map_contexts() {
        // Validation sees n1. Both A nodes share a map context. B has its own.
        let out = compact_type_scoped_id_maps(vec!["n1", "n2", "n3"]).unwrap();
        let expected = Json::parse(
            r#"[
                {"@type":"A","p":{"https://ex/a":{"n2":"Ada"}}},
                {"@type":"A","p":{"https://ex/c":{"n2":"Cam"}}},
                {"@type":"B","p":{"https://ex/b":{"n3":"Bob"}}}
            ]"#,
        )
        .unwrap();
        assert_eq!(out.get("@graph"), Some(&expected));
    }

    #[test]
    fn distinct_type_scopes_propagate_id_map_loader_errors() {
        let err = compact_type_scoped_id_maps(vec!["n1", "n2"]).unwrap_err();
        assert_eq!(err.code(), E::LoadingRemoteContextFailed);
    }

    // The cached root context outlives each call, so its IRI memo must stay bounded
    // however many distinct node ids pass through it.
    #[test]
    fn cached_root_memo_is_bounded() {
        let ctx = Json::parse(r#"{"@vocab":"http://ex/"}"#).unwrap();
        let opts = JsonLdOptions::default();
        for batch in 0..3 {
            let nodes: Vec<String> = (0..MEMO_CAP)
                .map(|i| format!(r#"{{"@id":"http://ex/n{batch}-{i}","http://ex/p":[{{"@value":"v"}}]}}"#))
                .collect();
            let doc = Json::parse(&format!("[{}]", nodes.join(","))).unwrap();
            compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        }
        let len = ROOT_CACHE.with(|last| last.borrow().last().map(|e| e.ctx.memo.borrow().len()));
        assert!(len.is_some_and(|n| n <= MEMO_CAP), "memo size {len:?}");
    }

    // Distinct scoped-context sequences across calls must not grow the cached root's
    // derived contexts without bound.
    #[test]
    fn derived_contexts_are_bounded() {
        let terms: Vec<String> = (0..2 * DERIVED_CAP)
            .map(|i| format!(r#""T{i}":{{"@id":"http://ex/T{i}","@context":{{"@language":"en"}}}}"#))
            .collect();
        let ctx = Json::parse(&format!(r#"{{"@vocab":"http://ex/",{}}}"#, terms.join(","))).unwrap();
        let opts = JsonLdOptions::default();
        for i in 0..2 * DERIVED_CAP {
            let doc = Json::parse(&format!(
                r#"[{{"@id":"http://ex/s","@type":["http://ex/T{i}"],"http://ex/p":[{{"@id":"http://ex/o","http://ex/q":[{{"@value":"v"}}]}}]}}]"#
            ))
            .unwrap();
            compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        }
        let n = ROOT_CACHE.with(|last| last.borrow().last().map(|e| e.ctx.derived.borrow().len()));
        assert!(n.is_some_and(|n| n <= DERIVED_CAP + 4), "derived {n:?}");
    }

    // A property-valued index key is re-read by expansion under the enclosing context;
    // when a type-scoped context reads the index property as @id, the extracted string
    // would come back as a literal, so the value stays on the property.
    #[test]
    fn index_key_must_expand_back_to_the_original_value() {
        let ctx = Json::parse(
            r#"{"@vocab":"http://ex/","key":"http://ex/key",
                "T":{"@id":"http://ex/T","@context":{"key":{"@id":"http://ex/key","@type":"@id"}}},
                "p":{"@id":"http://ex/p","@container":"@index","@index":"key"}}"#,
        )
        .unwrap();
        let doc = Json::parse(
            r#"[{"@id":"http://ex/a","http://ex/p":[{"@id":"http://ex/b","@type":["http://ex/T"],
                "http://ex/key":[{"@id":"http://ex/x"}]}]}]"#,
        )
        .unwrap();
        let opts = JsonLdOptions::default();
        let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        let back = expand(&out, &opts, &NoopLoader).unwrap();
        assert!(same_entries(&back, &doc), "round trip changed the data: {back:?}");
    }

    #[test]
    fn a_derived_context_counts_with_those_it_reverts_to() {
        let (options, root) = (JsonLdOptions::default(), Ctx::new(ActiveContext::new(None), ProcessingMode::JsonLd11));
        let env = Env { loader: &NoopLoader, options: &options, root: &root, visits: Cell::new(2) };
        let key = |base| DerivedKey::Scoped { lookup: 0, base, term: "t".to_string(), type_scoped: false };
        let with_terms = |count: usize, previous: Option<ActiveContext>| {
            let terms: Vec<String> = (0..count).map(|i| format!(r#""t{i}":"u:{i}""#)).collect();
            let json = Json::parse(&format!("{{{}}}", terms.join(","))).unwrap();
            let mut context = ActiveContext::new(None).process(&json, None, &NoopLoader, &options).unwrap();
            if let Some(previous) = previous {
                context.set_previous(previous).unwrap();
            }
            context
        };
        let context = with_terms(10, Some(with_terms(300, Some(with_terms(4_000, None)))));
        let units = budget::with_budget(|| {
            let before = budget::remaining();
            env.derived(key(0), || Ok(context)).unwrap();
            before - budget::remaining()
        });
        assert_eq!(units, 10 * budget::DEFINITION + 1);
        assert_eq!(root.retained.get(), 4_313);
        budget::with_budget(|| {
            // The first one is known, so these fill the cache.
            for id in 0..DERIVED_CAP as u64 {
                env.derived(key(id), || Ok(with_terms(0, None))).unwrap();
            }
            assert_eq!((root.derived.borrow().len(), root.overflowed.get()), (DERIVED_CAP, false));
            env.derived(key(u64::MAX), || Ok(with_terms(0, None))).unwrap();
        });
        assert_eq!((root.derived.borrow().len(), root.overflowed.get()), (DERIVED_CAP, true));
        // Compaction may walk as many arrays and objects as it was given.
        assert_eq!([env.visit().is_ok(), env.visit().is_ok(), env.visit().is_ok()], [true, true, false]);
    }

    #[test]
    fn a_full_memo_stays_until_it_is_too_large() {
        let ctx = Ctx::new(ActiveContext::new(None), ProcessingMode::JsonLd11);
        for (used, kept) in [(MEMO_CAP, 1), (MEMO_CAP + 1, 0)] {
            ctx.ciri("http://ex/n", None, false, false);
            ctx.memo_used.set(used);
            ctx.trim_memos();
            assert_eq!(ctx.memo.borrow().len(), kept);
        }
    }

    // Within one call, new IRIs stop being memoised once the shared budget is spent.
    #[test]
    fn memo_is_bounded_within_a_call() {
        let ctx = Ctx::new(ActiveContext::new(None), ProcessingMode::JsonLd11);
        for i in 0..MEMO_CALL_CAP + 10 {
            ctx.ciri(&format!("http://ex/n{i}"), None, false, false);
        }
        assert_eq!(ctx.memo.borrow().len(), MEMO_CALL_CAP);
        assert_eq!(ctx.memo_used.get(), MEMO_CALL_CAP);
    }

    // One document with more distinct type-scoped contexts than the cache holds still
    // compacts correctly, and the cache is emptied for the next call.
    #[test]
    fn derived_contexts_are_bounded_within_a_call() {
        let n = DERIVED_CAP + 64;
        let terms: Vec<String> = (0..n)
            .map(|i| format!(r#""T{i}":{{"@id":"http://ex/T{i}","@context":{{"q{i}":"http://ex/q"}}}}"#))
            .collect();
        let ctx = Json::parse(&format!(r#"{{"@vocab":"http://ex/",{}}}"#, terms.join(","))).unwrap();
        let nodes: Vec<String> = (0..n)
            .map(|i| format!(r#"{{"@id":"http://ex/s{i}","@type":["http://ex/T{i}"],"http://ex/q":[{{"@value":"v"}}]}}"#))
            .collect();
        let doc = Json::parse(&format!("[{}]", nodes.join(","))).unwrap();
        let opts = JsonLdOptions::default();
        let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        let back = expand(&out, &opts, &NoopLoader).unwrap();
        let sorted = |j: &Json| {
            let mut v = match j {
                Json::Arr(a) => a.clone(),
                _ => vec![],
            };
            v.sort_by_key(|x| x.get("@id").and_then(Json::as_str).map(str::to_string));
            Json::Arr(v)
        };
        assert!(same_entries(&sorted(&back), &sorted(&doc)), "round trip changed the data");
        let len = ROOT_CACHE.with(|last| last.borrow().last().map(|e| e.ctx.derived.borrow().len()));
        assert_eq!(len, Some(0));
    }

    // A type-scoped context's own @type alias would not be recognised by expansion, which
    // finds @type entries before applying type-scoped contexts.
    #[test]
    fn type_key_is_readable_before_its_scoped_context() {
        let ctx = Json::parse(
            r#"{"@vocab":"http://ex/","type":"@type",
                "T":{"@id":"http://ex/T","@context":{"t":"@type","label":"http://ex/q"}}}"#,
        )
        .unwrap();
        let doc = Json::parse(
            r#"[{"@id":"http://ex/s","@type":["http://ex/T"],"http://ex/q":[{"@value":"v"}]}]"#,
        )
        .unwrap();
        let opts = JsonLdOptions::default();
        let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        let back = expand(&out, &opts, &NoopLoader).unwrap();
        assert!(same_entries(&back, &doc), "round trip changed the data: {back:?}");
    }

    // The index property's entry is looked up under the item's own context, so a term the
    // item's scoped context gives another meaning is left alone.
    #[test]
    fn index_entry_is_named_under_the_item_context() {
        let ctx = Json::parse(
            r#"{"label":"http://ex/label",
                "p":{"@id":"http://ex/p","@container":"@index","@index":"http://ex/label",
                     "@context":{"label":"http://ex/data","key":"http://ex/label"}}}"#,
        )
        .unwrap();
        let doc = Json::parse(
            r#"[{"@id":"http://ex/a","http://ex/p":[{"@id":"http://ex/b",
                "http://ex/label":[{"@value":"K"}],"http://ex/data":[{"@value":"K"}]}]}]"#,
        )
        .unwrap();
        let opts = JsonLdOptions::default();
        let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        let back = expand(&out, &opts, &NoopLoader).unwrap();
        assert!(same_entries(&back, &doc), "round trip changed the data: {back:?}");
    }

    // Expansion's own context processing is charged to the same per-call budget.
    #[test]
    fn expansion_is_budgeted() {
        let defs: Vec<String> = (0..1024).map(|i| format!(r#""u{i}":"http://ex/u{i}""#)).collect();
        let expand_nodes = |node: &dyn Fn(usize) -> String| {
            let nodes: Vec<String> = (0..budget::WORK_BUDGET / 256 + 2).map(node).collect();
            let doc = Json::parse(&format!(
                r#"{{"@context":{{"p":{{"@id":"http://ex/p","@context":[{{{}}},null]}},{}}},"@graph":[{}]}}"#,
                defs.join(","),
                defs.join(","),
                nodes.join(",")
            ))
            .unwrap();
            expand(&doc, &JsonLdOptions::default(), &NoopLoader)
        };
        // Each node adds a term of its own, so each needs a copy of the term table.
        let err = expand_nodes(&|i| format!(r#"{{"@context":{{"x":"http://ex/x{i}"}},"x":"v"}}"#)).unwrap_err();
        assert_eq!(err.code(), E::ContextOverflow);
        // A context that every node applies counts once, scoped or embedded.
        expand_nodes(&|i| format!(r#"{{"@id":"http://ex/s{i}","p":{{"@id":"http://ex/o"}}}}"#)).unwrap();
        expand_nodes(&|_| r#"{"@context":{"x":"http://ex/x"},"x":"v"}"#.to_string()).unwrap();
    }

    // A type-map item's leftover entry is read under the item's own context: a scoped
    // alias that reuses the outer @id alias for data is kept as data.
    #[test]
    fn type_map_leftover_is_read_under_the_item_context() {
        let ctx = Json::parse(
            r#"{"id":"@id","type":"@type","p":{"@id":"http://ex/p","@container":"@type",
                "@context":{"id":"http://ex/data","i":"@id","type":"http://ex/unused","kind":"@type"}}}"#,
        )
        .unwrap();
        let doc = Json::parse(
            r#"[{"@id":"http://ex/a","http://ex/p":[{"@type":["http://ex/T"],"http://ex/data":[{"@value":"kept"}]}]}]"#,
        )
        .unwrap();
        let opts = JsonLdOptions::default();
        let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        let back = expand(&out, &opts, &NoopLoader).unwrap();
        assert!(same_entries(&back, &doc), "round trip changed the data: {back:?}");
    }

    // Processing a context directly is budgeted too.
    #[test]
    fn direct_context_processing_is_budgeted() {
        let defs: Vec<String> = (0..1024).map(|i| format!(r#""u{i}":"http://ex/u{i}""#)).collect();
        let one = format!("{{{}}},null", defs.join(","));
        let parts = vec![one; budget::WORK_BUDGET / (1024 * budget::DEFINITION) + 2];
        let local = Json::parse(&format!("[{}]", parts.join(","))).unwrap();
        let err = ActiveContext::new(None)
            .process(&local, None, &NoopLoader, &JsonLdOptions::default())
            .unwrap_err();
        assert_eq!(err.code(), E::ContextOverflow);
    }

    // A long chain of terms defined through one another fails cleanly instead of
    // recursing once per link until the stack runs out; a short chain still resolves.
    #[test]
    fn term_dependency_chains_are_depth_bounded() {
        let chain = |n: usize| {
            let mut defs: Vec<String> = (0..n).map(|i| format!(r#""t{i}":"t{}""#, i + 1)).collect();
            defs.push(format!(r#""t{n}":"http://ex/p""#));
            Json::parse(&format!("{{{}}}", defs.join(","))).unwrap()
        };
        let process = |local: &Json| {
            ActiveContext::new(None).process(local, None, &NoopLoader, &JsonLdOptions::default())
        };
        let short = process(&chain(100)).unwrap();
        assert_eq!(short.expand_iri("t0", false, true).as_deref(), Some("http://ex/p"));
        let err = process(&chain(4096)).unwrap_err();
        assert_eq!(err.code(), E::ContextOverflow);
    }

    // Retention counts the term table a null-reset context keeps for reversion.
    #[test]
    fn retention_counts_reversion_targets() {
        let defs: Vec<String> = (0..4096).map(|i| format!(r#""u{i}":"http://ex/u{i}""#)).collect();
        let ctx = Json::parse(&format!(
            r#"{{"@vocab":"http://ex/","B":{{"@id":"http://ex/B","@context":[{{{}}},null]}}}}"#,
            defs.join(",")
        ))
        .unwrap();
        let doc = Json::parse(r#"[{"@id":"http://ex/s","@type":["http://ex/B"]}]"#).unwrap();
        compact_expanded(&doc, &ctx, &JsonLdOptions::default(), &NoopLoader).unwrap();
        let retained = ROOT_CACHE.with(|last| last.borrow().last().map(|e| e.ctx.retained.get()));
        assert!(retained.is_some_and(|n| n > 4096), "retained {retained:?}");
    }

    // A property-scoped context that redefines the outer @type alias hides it from
    // expansion, so the embedded node's types use @type itself.
    #[test]
    fn type_key_is_readable_under_a_property_scoped_context() {
        let ctx = Json::parse(
            r#"{"@vocab":"http://ex/","type":"@type",
                "T":{"@id":"http://ex/T","@context":{"type":"@type","label":"http://ex/q"}},
                "p":{"@id":"http://ex/p","@context":{"type":"http://ex/data","t":"@type"}}}"#,
        )
        .unwrap();
        let doc = Json::parse(
            r#"[{"@id":"http://ex/a","http://ex/p":[{"@id":"http://ex/b","@type":["http://ex/T"],
                "http://ex/q":[{"@value":"v"}]}]}]"#,
        )
        .unwrap();
        let opts = JsonLdOptions::default();
        let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        let back = expand(&out, &opts, &NoopLoader).unwrap();
        assert!(same_entries(&back, &doc), "round trip changed the data: {back:?}");
    }

    // Expansion reads an embedded node's types, and picks their scoped contexts, under
    // the property-scoped context, so compaction spells and selects them there too.
    #[test]
    fn types_are_spelled_under_the_property_scoped_context() {
        let opts = JsonLdOptions::default();
        let round_trip = |ctx: &str, doc: &str| {
            let ctx = Json::parse(ctx).unwrap();
            let doc = Json::parse(doc).unwrap();
            let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
            let back = expand(&out, &opts, &NoopLoader).unwrap();
            assert!(same_entries(&back, &doc), "round trip changed the data: {back:?}");
        };
        // The scoped @vocab would read the outer spelling "T" as http://other/T.
        round_trip(
            r#"{"@vocab":"http://ex/","p":{"@id":"http://ex/p","@context":{"@vocab":"http://other/"}}}"#,
            r#"[{"@id":"http://ex/a","http://ex/p":[{"@id":"http://ex/b","@type":["http://ex/T"]}]}]"#,
        );
        // The scoped redefinition of "T" carries no context, so expansion never sees "label".
        round_trip(
            r#"{"@vocab":"http://ex/",
                "T":{"@id":"http://ex/T","@context":{"label":"http://ex/q"}},
                "p":{"@id":"http://ex/p","@context":{"T":{"@id":"http://ex/T"}}}}"#,
            r#"[{"@id":"http://ex/a","http://ex/p":[{"@id":"http://ex/b","@type":["http://ex/T"],
                "http://ex/q":[{"@value":"v"}]}]}]"#,
        );
    }

    // List and graph wrappers are read under the property's scoped context, so their
    // keyword aliases come from there, not from the enclosing context.
    #[test]
    fn wrappers_are_spelled_under_the_property_scoped_context() {
        let opts = JsonLdOptions::default();
        let round_trip = |ctx: &str, doc: &str| {
            let ctx = Json::parse(ctx).unwrap();
            let doc = Json::parse(doc).unwrap();
            let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
            let back = expand(&out, &opts, &NoopLoader).unwrap();
            assert!(same_entries(&back, &doc), "round trip changed the data: {back:?}");
        };
        round_trip(
            r#"{"l":"@list","p":{"@id":"http://ex/p","@context":{"l":"http://ex/data"}}}"#,
            r#"[{"@id":"http://ex/s","http://ex/p":[{"@list":[{"@value":"a"}]}]}]"#,
        );
        round_trip(
            r#"{"g":"@graph","i":"@id",
                "p":{"@id":"http://ex/p","@context":{"g":"http://ex/data","i":"http://ex/data2"}}}"#,
            r#"[{"@id":"http://ex/s","http://ex/p":[{"@id":"http://ex/g1",
                "@graph":[{"@id":"http://ex/x","http://ex/q":[{"@value":"v"}]}]}]}]"#,
        );
    }

    // A type-map key is read under the enclosing context; one that reads as another
    // type there leaves the type on the item.
    #[test]
    fn type_map_keys_read_back_under_the_enclosing_context() {
        let ctx = Json::parse(
            r#"{"@vocab":"http://ex/","T":"http://ex/T",
                "p":{"@id":"http://ex/p","@container":"@type",
                     "@context":{"T":"http://other/T","U":"http://ex/T"}}}"#,
        )
        .unwrap();
        let doc =
            Json::parse(r#"[{"@id":"http://ex/a","http://ex/p":[{"@id":"http://ex/b","@type":["http://ex/T"]}]}]"#)
                .unwrap();
        let opts = JsonLdOptions::default();
        let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        let back = expand(&out, &opts, &NoopLoader).unwrap();
        assert!(same_entries(&back, &doc), "round trip changed the data: {back:?}");
    }

    // Scoped contexts nested as deeply as a parsed context allows are processed (or
    // refused) without overflowing the stack.
    #[test]
    fn deeply_scoped_contexts_stay_on_the_stack() {
        let mut ctx = r#"{"q":"http://ex/q"}"#.to_string();
        let mut levels = 0;
        loop {
            let next = format!(r#"{{"t":{{"@id":"http://ex/t","@context":{ctx}}}}}"#);
            if Json::parse(&next).is_err() {
                break;
            }
            ctx = next;
            levels += 1;
        }
        assert!(levels > 100, "{levels}");
        let local = Json::parse(&ctx).unwrap();
        let _ = ActiveContext::new(None).process(&local, None, &NoopLoader, &JsonLdOptions::default());
    }

    // Recursive walks fail cleanly past their nesting bound instead of overflowing.
    #[test]
    fn deep_documents_fail_cleanly() {
        let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert!(Json::parse(&deep(crate::json::MAX_DEPTH)).is_ok());
        assert!(Json::parse(&deep(crate::json::MAX_DEPTH + 1)).is_err());
        assert!(Json::parse(&deep(1_000_000)).is_err());
        // A value built in code is not bounded by the parser; the walks bound themselves.
        let mut doc = Json::obj();
        for _ in 0..4 * budget::MAX_NESTING {
            let mut node = Json::obj();
            node.set("http://ex/p", Json::Arr(vec![doc]));
            doc = node;
        }
        let opts = JsonLdOptions::default();
        let ctx = Json::parse(r#"{"@vocab":"http://ex/"}"#).unwrap();
        let err = expand(&doc, &opts, &NoopLoader).unwrap_err();
        assert_eq!(err.code(), E::ContextOverflow);
        let err = compact_expanded(&Json::Arr(vec![doc.clone()]), &ctx, &opts, &NoopLoader).unwrap_err();
        assert_eq!(err.code(), E::ContextOverflow);
        // Dismantle iteratively: dropping a value this deep recurses too.
        while let Json::Obj(mut m) = doc {
            doc = match m.pop() {
                Some((_, Json::Arr(mut a))) => a.pop().unwrap_or(Json::null()),
                _ => Json::null(),
            };
        }
    }

    // An @id map's entries are read under the reverted map context, which looks the
    // property's scoped context up there: a property only a type-scoped context defines
    // brings none, so its entries are compacted without it.
    #[test]
    fn id_map_entries_use_the_map_context() {
        let opts = JsonLdOptions::default();
        let ctx = Json::parse(
            r#"{"@vocab":"http://outer/","T":{"@id":"http://ex/T","@context":{
                "p":{"@id":"http://ex/p","@container":"@id","@context":{"q":"http://ex/q"}}}}}"#,
        )
        .unwrap();
        let doc = Json::parse(
            r#"[{"@id":"http://ex/a","@type":["http://ex/T"],
                "http://ex/p":[{"http://ex/q":[{"@value":"v"}],"@id":"http://ex/b"}]}]"#,
        )
        .unwrap();
        let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        assert_eq!(expand(&out, &opts, &NoopLoader).unwrap(), doc, "{out:?}");
    }

    // A reverse map's terms are chosen under the reverted context; one moves onto the
    // node only when the node's (type-scoped) context reads it the same way.
    #[test]
    fn reverse_terms_move_only_where_both_contexts_agree() {
        let opts = JsonLdOptions::default();
        let ctx = Json::parse(
            r#"{"p":"http://ex/p","T":{"@id":"http://ex/T","@context":{"p":{"@reverse":"http://ex/q"}}}}"#,
        )
        .unwrap();
        let doc = Json::parse(
            r#"[{"@id":"http://ex/b","@type":["http://ex/T"],"@reverse":{"http://ex/p":[{"@id":"http://ex/a"}]}}]"#,
        )
        .unwrap();
        let out = compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        assert_eq!(expand(&out, &opts, &NoopLoader).unwrap(), doc, "{out:?}");
    }

    // Expansion decides whether a list object reverts a type-scoped context from its own
    // keys, so a list alias that the type-scoped context reads as @value cannot be used.
    #[test]
    fn wrapper_aliases_keep_the_reversion() {
        let opts = JsonLdOptions::default();
        let ctx = Json::parse(
            r#"{"l":"@list","p":"http://ex/p","T":{"@id":"http://ex/T","@context":{"l":"@value"}}}"#,
        )
        .unwrap();
        let doc = Json::parse(
            r#"[{"@id":"http://ex/s","@type":["http://ex/T"],"http://ex/p":[{"@list":[{"@value":"a"}]}]}]"#,
        )
        .unwrap();
        match compact_expanded(&doc, &ctx, &opts, &NoopLoader) {
            Ok(out) => assert_eq!(expand(&out, &opts, &NoopLoader).unwrap(), doc),
            Err(e) => assert_eq!(e.code(), E::InvalidScopedContext),
        }
    }

    // Definitions a scoped context discards with a later null are charged too: once the
    // cache is full, re-applying `[{...}, null]` (an empty result) exhausts the budget.
    #[test]
    fn context_resets_are_charged() {
        let defs: Vec<String> = (0..1024).map(|i| format!(r#""u{i}":"http://ex/u{i}""#)).collect();
        let mut terms: Vec<String> = (0..DERIVED_CAP)
            .map(|i| format!(r#""T{i}":{{"@id":"http://ex/T{i}","@context":{{"q":"http://ex/q"}}}}"#))
            .collect();
        terms.push(format!(r#""B":{{"@id":"http://ex/B","@context":[{{{}}},null]}}"#, defs.join(",")));
        let ctx = Json::parse(&format!(r#"{{"@vocab":"http://ex/",{}}}"#, terms.join(","))).unwrap();
        let nodes: Vec<String> = (0..DERIVED_CAP)
            .map(|i| format!("T{i}"))
            .chain(std::iter::repeat_n("B".to_string(), 2 * budget::WORK_BUDGET / 1024))
            .enumerate()
            .map(|(n, t)| format!(r#"{{"@id":"http://ex/s{n}","@type":["http://ex/{t}"]}}"#))
            .collect();
        let doc = Json::parse(&format!("[{}]", nodes.join(","))).unwrap();
        let err = compact_expanded(&doc, &ctx, &JsonLdOptions::default(), &NoopLoader).unwrap_err();
        assert_eq!(err.code(), E::ContextOverflow);
    }

    #[test]
    fn distinct_type_reversions_count_toward_the_compaction_work_limit() {
        // Each type and the reversion for its child occupy two memo entries.
        // After 128 pairs the last type has to be rebuilt on each occurrence.
        let mut ctx = Json::obj();
        let mut nodes = Vec::new();
        let template =
            Json::parse(r#"{"https://ex/p":[{"https://ex/name":[{"@value":"Ada"}]}]}"#).unwrap();
        for i in 0..=128 {
            let mut term = Json::obj();
            let iri = Json::Str(format!("https://ex/T{i}"));
            term.set("@id", iri.clone());
            term.set("@context", Json::obj());
            ctx.set(&format!("T{i}"), term);
            let mut node = template.clone();
            node.set("@type", Json::Arr(vec![iri]));
            nodes.push(node);
        }
        let repeat = |index: usize| {
            let mut doc = nodes.clone();
            doc.extend(std::iter::repeat_n(nodes[index].clone(), 2000));
            compact_expanded(
                &Json::Arr(doc),
                &ctx,
                &JsonLdOptions::default(),
                &NoopLoader,
            )
        };
        repeat(127).unwrap();
        assert_eq!(
            repeat(128).err().map(|e| e.code()),
            Some(E::ContextOverflow)
        );
    }

    // Rebuilding derived contexts past the cache cap shares one work budget per call.
    #[test]
    fn post_cap_rebuilds_are_budgeted() {
        let plain = 64;
        let mut terms: Vec<String> = (0..plain).map(|i| format!(r#""p{i}":"http://ex/p{i}""#)).collect();
        terms.extend(
            (0..=DERIVED_CAP)
                .map(|i| format!(r#""T{i}":{{"@id":"http://ex/T{i}","@context":{{"q":"http://ex/q"}}}}"#)),
        );
        let ctx = Json::parse(&format!(r#"{{"@vocab":"http://ex/",{}}}"#, terms.join(","))).unwrap();
        // Fill the cache, then use the last type (never cached) until the budget runs out.
        let nodes: Vec<String> = (0..DERIVED_CAP)
            .chain(std::iter::repeat_n(DERIVED_CAP, 2 * budget::WORK_BUDGET / (plain * budget::DEFINITION)))
            .enumerate()
            .map(|(n, t)| format!(r#"{{"@id":"http://ex/s{n}","@type":["http://ex/T{t}"]}}"#))
            .collect();
        let doc = Json::parse(&format!("[{}]", nodes.join(","))).unwrap();
        let err = compact_expanded(&doc, &ctx, &JsonLdOptions::default(), &NoopLoader).unwrap_err();
        assert_eq!(err.code(), E::ContextOverflow);
        // The budget is per call: the next call starts afresh.
        let small = Json::parse(r#"[{"@id":"http://ex/s","@type":["http://ex/T0"]}]"#).unwrap();
        compact_expanded(&small, &ctx, &JsonLdOptions::default(), &NoopLoader).unwrap();
    }

    // Language tags and datatypes make value shapes unbounded under one IRI, so the
    // shapes memoised per IRI are capped too.
    #[test]
    fn memo_shapes_per_iri_are_bounded() {
        let ctx = Json::parse(r#"{"@vocab":"http://ex/","@language":"en"}"#).unwrap();
        let opts = JsonLdOptions::default();
        for i in 0..4 * MEMO_SHAPES {
            let doc = Json::parse(&format!(
                r#"[{{"@id":"http://ex/s","http://ex/p":[{{"@value":"v","@language":"en-x-{i:08}"}}]}}]"#
            ))
            .unwrap();
            compact_expanded(&doc, &ctx, &opts, &NoopLoader).unwrap();
        }
        let shapes = ROOT_CACHE.with(|last| {
            let last = last.borrow();
            let c = &last.last().unwrap().ctx;
            let memo = c.memo.borrow();
            memo.get("http://ex/p").map(Vec::len)
        });
        assert_eq!(shapes, Some(MEMO_SHAPES));
    }

    /// A remembered IRI Compaction is used only for a value that reads the same, in whatever
    /// order the values come, and then it is used, not computed and stored once more.
    #[test]
    fn remembered_iris_are_those_a_new_context_gives() {
        let context = Json::parse(
            r#"{"known":"http://ex/known","reversed":{"@reverse":"http://ex/p"},
            "plain":{"@id":"http://ex/p","@language":null},
            "english":{"@id":"http://ex/p","@language":"en"},
            "number":{"@id":"http://ex/p","@type":"http://ex/number"},
            "json":{"@id":"http://ex/p","@type":"@json"},
            "link":{"@id":"http://ex/p","@type":"@id"},
            "name":{"@id":"http://ex/p","@type":"@vocab"},
            "list":{"@id":"http://ex/p","@container":"@list"},
            "graph":{"@id":"http://ex/p","@container":"@graph"},
            "index":{"@id":"http://ex/p","@container":"@index"}}"#,
        )
        .unwrap();
        let new = || {
            let active = ActiveContext::new(None)
                .process(&context, None, &NoopLoader, &JsonLdOptions::default())
                .unwrap();
            Ctx::new(active, ProcessingMode::JsonLd11)
        };
        // Each with the term it is written under, and whether that is remembered.
        let values = [
            ("null", "link", true),
            (r#"{"@value":"v"}"#, "plain", true),
            (r#"{"@value":1}"#, "plain", true),
            (r#"{"@value":"v","@language":"en"}"#, "english", true),
            (r#"{"@value":"v","@language":"de"}"#, "index", true),
            (r#"{"@value":"v","@type":"http://ex/number"}"#, "number", true),
            (r#"{"@value":"v","@type":"http://ex/other"}"#, "index", true),
            (r#"{"@value":"v","@type":"@json"}"#, "json", false),
            (r#"{"@value":"v","@direction":"ltr"}"#, "index", false),
            (r#"{"@value":"v","@index":"i"}"#, "index", false),
            (r#"{"@id":"http://ex/known"}"#, "name", false),
            (r#"{"@id":"http://ex/new"}"#, "link", true),
            (r#"{"http://ex/q":[]}"#, "link", true),
            (r#"{"@id":"http://ex/new","@index":"i"}"#, "index", false),
            (r#"{"@list":[]}"#, "list", false),
            (r#"{"@list":[{"@value":"v","@language":"en"}]}"#, "list", false),
            (r#"{"@graph":[]}"#, "graph", false),
        ]
        .map(|(value, term, kept)| (Json::parse(value).unwrap(), term, kept));
        let ask = |ctx: &Ctx, value: &Json, reverse| {
            ctx.ciri("http://ex/p", (!value.is_null()).then_some(value), true, reverse)
        };
        let count = |ctx: &Ctx| ctx.memo.borrow().get("http://ex/p").map_or(0, Vec::len);
        for (value, term, kept) in &values {
            let ctx = new();
            for _ in 0..2 {
                assert_eq!(ask(&ctx, value, false), *term, "{value:?}");
                assert_eq!(count(&ctx), usize::from(*kept), "{value:?}");
            }
            if *kept {
                assert_eq!(ask(&ctx, value, true), "reversed", "{value:?}");
                assert_eq!(count(&ctx), 2, "{value:?}");
            }
            for (other, expected, _) in &values {
                let ctx = new();
                ask(&ctx, value, false);
                assert_eq!(ask(&ctx, other, false), *expected, "{other:?} after {value:?}");
            }
        }
    }

    /// Only a context that reaches neither a remote context nor an `@import`, at any depth,
    /// may be kept for other calls, whose loader can answer differently.
    #[test]
    fn contexts_that_ask_the_loader_are_not_self_contained() {
        let answer = |text: &str| self_contained(&Json::parse(text).unwrap());
        for local in [
            "null",
            "{}",
            r#"{"p":"http://ex/p","@vocab":"http://ex/"}"#,
            r#"[{},{"p":{"@id":"http://ex/p","@context":[null,{"q":"http://ex/q"}]}}]"#,
        ] {
            assert!(answer(local), "{local}");
        }
        for remote in [
            r#""http://ex/c""#,
            r#"[{},"http://ex/c"]"#,
            r#"{"@import":"http://ex/c"}"#,
            r#"{"p":{"@id":"http://ex/p","@context":"http://ex/c"}}"#,
            r#"{"p":{"@id":"http://ex/p","@context":[{},"http://ex/c"]}}"#,
            r#"{"p":{"@id":"http://ex/p","@context":{"@import":"http://ex/c"}}}"#,
            r#"{"p":{"@context":{"q":{"@context":{"r":{"@context":"http://ex/c"}}}}}}"#,
        ] {
            assert!(!answer(remote), "{remote}");
        }
    }

    /// Nor may one nested too deeply to be checked.
    #[test]
    fn contexts_are_checked_down_to_the_depth_limit() {
        let member = |key: &str, inner| Json::Obj(vec![(key.to_string(), inner)]);
        let wrappers: [&dyn Fn(Json) -> Json; 3] =
            [&|c| Json::Arr(vec![c]), &|c| member("p", c), &|c| member("@context", c)];
        for (kind, wrap) in wrappers.iter().enumerate() {
            let mut context = Json::obj();
            for depth in 0..=MAX_DEPTH {
                assert_eq!(self_contained(&context), depth < MAX_DEPTH, "{kind} at {depth}");
                context = wrap(context);
            }
        }
        // Arrays as values: the innermost one is at an odd depth.
        let mut context = member("p", Json::Arr(Vec::new()));
        for depth in (1..MAX_DEPTH + 2).step_by(2) {
            assert_eq!(self_contained(&context), depth < MAX_DEPTH, "array at {depth}");
            context = member("p", Json::Arr(vec![context]));
        }
    }
}
