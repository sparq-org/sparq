//! Context Processing Algorithm + Create Term Definition (JSON-LD 1.1 API §4).
//!
//! (sq-oy1f.24) Folds a chain of local/remote `@context` definitions into an
//! [`ActiveContext`], handling keyword aliases, `@protected` term protection,
//! `@propagate`, `@import`, `@version`, and the `@vocab`/`@base`/`@language`/`@direction`
//! defaults. Remote contexts (`@context` strings and `@import`) are dereferenced **only**
//! through the [`DocumentLoader`], which is deny-by-default.
//!
//! Spec: <https://www.w3.org/TR/json-ld11-api/#context-processing-algorithm> and
//! <https://www.w3.org/TR/json-ld11-api/#create-term-definition>.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

use super::iri::{expand_iri_in_context, is_absolute_iri, is_blank_node, resolve_iri};
use super::remote::{RemoteContext, Source};
use super::{has_keyword_form, is_keyword, ActiveContext, Direction, Override, ScopedContext, TermDefinition};
use crate::cache::Lru;
use crate::error::{JsonLdError, JsonLdErrorCode as E};
use crate::fx::FxMap;
use crate::json::Json;
use crate::loader::{DocumentLoader, LoadedContext};
use crate::options::{JsonLdOptions, ProcessingMode};
use crate::to_rdf::limits;

#[cfg(feature = "context-cache")]
mod derived;

/// A processor-defined ceiling on the depth of remote-context dereferencing, guarding the
/// `context overflow` error condition (JSON-LD 1.1 API §4.1.2 step 5.2).
const MAX_REMOTE_CONTEXTS: usize = 100;

// Keep conversion limits distinguishable from malformed remote or scoped contexts.
fn context_error(code: E, error: JsonLdError) -> JsonLdError {
    if limits::active() && error.is_limit {
        error
    } else if code == E::InvalidScopedContext {
        JsonLdError::new(code)
    } else {
        JsonLdError::with_detail(code, error.to_string())
    }
}

/// Loads the context document at `url`. That of an `@import` is always read as JSON.
pub(crate) fn load_context(
    loader: &(impl DocumentLoader + ?Sized),
    url: &str,
    import: bool,
) -> Result<LoadedContext, JsonLdError> {
    let doc = loader
        .load_document(url)
        .map_err(|e| context_error(E::LoadingRemoteContextFailed, e))?;
    if let Some(known) = RemoteContext::find(url, import, &doc)? {
        return Ok(LoadedContext(known));
    }
    let (from, content_type) = (doc.document_url.clone(), doc.content_type.clone());
    let invalid = |e: &dyn std::fmt::Display| {
        JsonLdError::with_detail(E::InvalidRemoteContext, format!("<{url}>: {e}"))
    };
    let (parsed, doc) = if import {
        let parsed = Json::parse(&doc.document)
            .map_err(|e| invalid(&e))?;
        limits::check_loaded(&parsed)?;
        (parsed, doc)
    } else {
        crate::loader::parse_document(doc, url, &JsonLdOptions::default())
            .map_err(|e| match limits::active() && e.is_limit {
                true => e,
                false => invalid(&e),
            })?
    };
    let nesting = parsed.nesting();
    let context = match parsed {
        Json::Obj(members) => members.into_iter().find(|(name, _)| name == "@context"),
        _ => None,
    };
    let (_, context) = context.ok_or_else(|| JsonLdError::new(E::InvalidRemoteContext))?;
    let source = Source { url: url.to_string(), import, document_url: from, content_type, text: doc.document };
    Ok(LoadedContext(RemoteContext::keep(source, doc.document_url, nesting, context)))
}

/// Shared, mutable processing environment threaded through Context Processing and Create
/// Term Definition — the loader, processing mode, current base URL, the remote-context
/// recursion guard, and the scoped-context validation flag. Bundled to keep argument
/// counts sane.
pub(crate) struct Env<'a> {
    pub(crate) loader: &'a dyn DocumentLoader,
    pub(crate) mode: ProcessingMode,
    pub(crate) base_url: Option<Arc<str>>,
    pub(crate) remote_contexts: Vec<String>,
    pub(crate) validate_scoped: bool,
}

impl Env<'_> {
    /// The URL that the reference `iri` in the current context names.
    fn resolve(&self, iri: &str) -> Result<String, JsonLdError> {
        let Some(base) = &self.base_url else {
            return Ok(iri.to_string());
        };
        super::budget::charge_long(base.len())?;
        Ok(resolve_iri(base, iri))
    }
}

impl ActiveContext {
    /// The **Context Processing Algorithm** (JSON-LD 1.1 API §4.1): folds `local_context`
    /// (a context definition, IRI string, `null`, or array thereof) into a fresh active
    /// context derived from `self`.
    ///
    /// `base_url` is the base for resolving relative references in the context (e.g. remote
    /// context IRIs and `@import`). Remote references are dereferenced only through
    /// `loader`; the default [`NoopLoader`](crate::loader::NoopLoader) refuses every fetch,
    /// so a context that references a remote document fails closed with `loading remote
    /// context failed`. Returns the processed [`ActiveContext`] or the first spec error.
    pub fn process(
        &self,
        local_context: &Json,
        base_url: Option<&str>,
        loader: &dyn DocumentLoader,
        options: &JsonLdOptions,
    ) -> Result<ActiveContext, JsonLdError> {
        self.process_shared(local_context, base_url.map(Arc::from), loader, options)
    }

    /// [`process`](Self::process), with a base URL that the term definitions share.
    pub(crate) fn process_shared(
        &self,
        local_context: &Json,
        base_url: Option<Arc<str>>,
        loader: &dyn DocumentLoader,
        options: &JsonLdOptions,
    ) -> Result<ActiveContext, JsonLdError> {
        // A self-contained context processed over a fresh active context always yields the
        // same result, so recent ones are reused: framing processes the frame's context
        // for expansion and again for compaction.
        let cacheable = self.is_initial() && crate::compact::self_contained(local_context);
        // A fold that fits at the root may exceed the recursion limit deeper down, but one that
        // fits deeper down fits here: framing expands the frame's context deeper than it
        // compacts against it.
        let depth = super::budget::depth();
        let key = |e: &ProcessedContext| {
            e.depth >= depth
                && e.base == self.base_iri
                && e.base_url == base_url
                && e.mode == options.processing_mode
                && e.local == *local_context
        };
        if cacheable {
            if let Some((hit, work)) = PROCESSED_CACHE.with(|cache| {
                cache
                    .borrow_mut()
                    .get(key)
                    .map(|e| (e.result.clone(), e.work))
            }) {
                if limits::active() {
                    super::budget::charge(work)?;
                }
                return Ok(hit);
            }
        }
        let (result, work) = super::budget::with_budget(|| {
            let before = super::budget::remaining();
            let result = self.process_scoped(local_context, base_url.clone(), false, true, loader, options);
            (result, before - super::budget::remaining())
        });
        let result = result?;
        if cacheable {
            PROCESSED_CACHE.with(|cache| {
                let entry = ProcessedContext {
                    depth,
                    base: self.base_iri.clone(),
                    base_url,
                    mode: options.processing_mode,
                    work,
                    local: local_context.clone(),
                    result: result.clone(),
                };
                cache.borrow_mut().insert(entry, local_context.size() + result.size());
            });
        }
        Ok(result)
    }

    /// True iff this is a fresh context from [`ActiveContext::new`].
    pub(super) fn is_initial(&self) -> bool {
        self.term_definitions.is_empty()
            && self.base_iri == self.original_base_url
            && self.vocabulary_mapping.is_none()
            && self.default_language.is_none()
            && self.default_base_direction.is_none()
            && self.previous_context.is_none()
    }

    /// Applies a **scoped** context (a property-scoped or type-scoped `@context`) during
    /// Expansion (JSON-LD 1.1 API §5.1.2 steps 8 and 11). Unlike [`ActiveContext::process`]
    /// this exposes the two flags Expansion needs: `override_protected` (true when a
    /// property-scoped context re-applies, so it may legally redefine a protected term) and
    /// `propagate` (false when a type-scoped context is applied, so it does not carry into
    /// child node objects). Context validation is left on (`validate_scoped: true`, the same
    /// as [`ActiveContext::process`]); the scoped context's term definitions are only
    /// pre-checked syntactically at Create Term Definition time, so applying it here still
    /// runs the full validating Context Processing pass.
    ///
    /// (sq-oy1f.25)
    pub(crate) fn process_scoped(
        &self,
        local_context: &Json,
        base_url: Option<Arc<str>>,
        override_protected: bool,
        propagate: bool,
        loader: &dyn DocumentLoader,
        options: &JsonLdOptions,
    ) -> Result<ActiveContext, JsonLdError> {
        let mut env = Env {
            loader,
            mode: options.processing_mode,
            base_url,
            remote_contexts: Vec::new(),
            validate_scoped: true,
        };
        super::budget::with_budget(|| {
            #[cfg(feature = "context-cache")]
            if !self.is_initial() && crate::compact::self_contained(local_context) {
                return derived::process(self, local_context, override_protected, propagate, env);
            }
            process_inner(self, local_context, override_protected, propagate, &mut env)
        })
    }
}

/// A self-contained context processed over a fresh active context on this thread
/// ([`ActiveContext::process`]).
struct ProcessedContext {
    depth: usize,
    work: usize,
    base: Option<Arc<str>>,
    base_url: Option<Arc<str>>,
    mode: ProcessingMode,
    local: Json,
    result: ActiveContext,
}

thread_local! {
    static PROCESSED_CACHE: std::cell::RefCell<Lru<ProcessedContext>> = const { std::cell::RefCell::new(Lru::new()) };
}

/// The recursive core of Context Processing (§4.1.2). `override_protected` disables the
/// protected-term guard (used when validating scoped contexts); `propagate` controls
/// whether a null context resets the previous-context link.
pub(crate) fn process_inner(
    active: &ActiveContext,
    local_context: &Json,
    override_protected: bool,
    mut propagate: bool,
    env: &mut Env,
) -> Result<ActiveContext, JsonLdError> {
    // Recurses for remote contexts, @import and nested scoped contexts.
    let _nested = super::budget::nest_context()?;
    // step 1: result is a copy of the input active context, sharing its term table until one
    // of them changes.
    super::budget::charge(1)?;
    super::budget::charge_text(local_context.size(), 1)?;
    let mut result = active.clone();

    // step 2: a top-level @propagate overrides the inherited value.
    if let Json::Obj(_) = local_context {
        if let Some(p) = local_context.get("@propagate") {
            propagate = as_bool(p).ok_or_else(|| JsonLdError::new(E::InvalidPropagateValue))?;
        }
    }

    // step 3: when not propagating, remember the input context to revert to.
    if !propagate && result.previous_context.is_none() {
        result.set_previous(active.clone())?;
    }

    // step 4: normalise to an array of contexts.
    let contexts: &[Json] = match local_context {
        Json::Arr(items) => items,
        other => std::slice::from_ref(other),
    };

    super::budget::charge(contexts.len() / 4)?;

    // step 5: fold each context in turn.
    for context in contexts {
        // 5.1: a null context resets the active context.
        if context.is_null() {
            super::budget::charge(result.term_count() / 8)?;
            if !override_protected && result.has_protected_terms() {
                return Err(JsonLdError::new(E::InvalidContextNullification));
            }
            let mut fresh = ActiveContext::with_base(active.original_base_url.clone());
            if !propagate {
                fresh.set_previous(result)?;
            }
            result = fresh;
            continue;
        }

        // 5.2: a string context is a remote reference.
        if let Json::Str(iri) = context {
            let resolved = env.resolve(iri)?;
            // 5.2.2: skip a context already loaded when not re-validating.
            let recurs = env.remote_contexts.contains(&resolved);
            if recurs && !env.validate_scoped {
                continue;
            }
            // 5.2.3: recursion guard. A context inside itself would come back to this point for
            // ever, so it need not be loaded again to find out.
            if recurs || env.remote_contexts.len() >= MAX_REMOTE_CONTEXTS {
                return Err(JsonLdError::new(E::ContextOverflow));
            }
            env.remote_contexts.push(resolved.clone());
            // 5.2.5: dereference through the loader (deny-by-default).
            let loaded = env.loader.load_context(&resolved, false)?;
            // 5.2.7: recurse using the retrieved document URL as the base. `remote_contexts`
            // behaves as a properly-scoped stack: `resolved` is visible to the recursion
            // (so nested self-references are detected and the recursion's own `@base` is
            // suppressed), then popped so a *sibling* context in this same array is
            // processed as if freshly invoked (matching the spec's per-invocation
            // `remote contexts` copy semantics).
            let saved_base = env.base_url.replace(Arc::clone(&loaded.0.document_url));
            let recursed = loaded.0.process(&result, override_protected, propagate, env);
            env.base_url = saved_base;
            env.remote_contexts.pop();
            result = recursed?;
            continue;
        }

        // 5.3: anything else must be a context-definition map.
        if !matches!(context, Json::Obj(_)) {
            return Err(JsonLdError::new(E::InvalidLocalContext));
        }

        // 5.5: @version.
        if let Some(v) = context.get("@version") {
            if !matches!(v, Json::Raw(r) if r == "1.1") {
                return Err(JsonLdError::new(E::InvalidVersionValue));
            }
            if env.mode == ProcessingMode::JsonLd10 {
                return Err(JsonLdError::new(E::ProcessingModeConflict));
            }
        }

        // 5.6: @import merges a remote context under the local one.
        let merged;
        let context: &Json = if let Some(imp) = context.get("@import") {
            if env.mode == ProcessingMode::JsonLd10 {
                return Err(JsonLdError::new(E::InvalidContextEntry));
            }
            let Json::Str(imp_iri) = imp else {
                return Err(JsonLdError::new(E::InvalidImportValue));
            };
            let resolved = env.resolve(imp_iri)?;
            let loaded = env.loader.load_context(&resolved, true)?;
            let Json::Obj(import_members) = &loaded.0.context else {
                return Err(JsonLdError::new(E::InvalidRemoteContext));
            };
            if import_members.iter().any(|(k, _)| k == "@import") {
                return Err(JsonLdError::new(E::InvalidContextEntry));
            }
            super::budget::charge_text(loaded.0.context.copy_size(), 1)?;
            merged = merge_import(import_members, context);
            &merged
        } else {
            context
        };

        // 5.7: @base — only for a directly-embedded (non-remote) context.
        if env.remote_contexts.is_empty() {
            if let Some(b) = context.get("@base") {
                if b.is_null() {
                    result.base_iri = None;
                } else if let Json::Str(s) = b {
                    if is_absolute_iri(s) {
                        result.base_iri = Some(s.as_str().into());
                    } else if let Some(cur) = result.base_iri.clone() {
                        super::budget::charge_long(cur.len())?;
                        result.base_iri = Some(resolve_iri(&cur, s).into());
                    } else {
                        return Err(JsonLdError::new(E::InvalidBaseIri));
                    }
                } else {
                    return Err(JsonLdError::new(E::InvalidBaseIri));
                }
            }
        }

        // 5.8: @vocab.
        if let Some(v) = context.get("@vocab") {
            if v.is_null() {
                result.vocabulary_mapping = None;
            } else if let Json::Str(s) = v {
                super::budget::charge_long(result.iris_size())?;
                // sq-gzsky — §4.1.2 step 5.8 tests the RAW value: "if value is
                // neither an IRI nor a blank node identifier, an invalid vocab mapping
                // error". A RELATIVE reference (including the empty string) resolved
                // against `@base` / the current `@vocab` is the JSON-LD 1.1 relaxation
                // (W3C expand/0112, a 1.1 positive); in `json-ld-1.0` processing mode the
                // 1.0 rule stands and the same shapes are an error (expand/0115 `""`,
                // expand/0116 `"/relative"`).
                if env.mode == ProcessingMode::JsonLd10
                    && !(is_absolute_iri(s) || is_blank_node(s))
                {
                    return Err(JsonLdError::new(E::InvalidVocabMapping));
                }
                match result.expand_iri(s, true, true) {
                    Some(e) if e.is_empty() || is_absolute_iri(&e) || is_blank_node(&e) => {
                        result.vocabulary_mapping = Some(e.into());
                    }
                    _ => return Err(JsonLdError::new(E::InvalidVocabMapping)),
                }
            } else {
                return Err(JsonLdError::new(E::InvalidVocabMapping));
            }
        }

        // 5.9: @language.
        if let Some(v) = context.get("@language") {
            if v.is_null() {
                result.default_language = None;
            } else if let Json::Str(s) = v {
                result.default_language = Some(s.as_str().into());
            } else {
                return Err(JsonLdError::new(E::InvalidDefaultLanguage));
            }
        }

        // 5.10: @direction.
        if let Some(v) = context.get("@direction") {
            if env.mode == ProcessingMode::JsonLd10 {
                return Err(JsonLdError::new(E::InvalidContextEntry));
            }
            if v.is_null() {
                result.default_base_direction = None;
            } else if let Json::Str(s) = v {
                result.default_base_direction =
                    Some(Direction::parse(s).ok_or_else(|| JsonLdError::new(E::InvalidBaseDirection))?);
            } else {
                return Err(JsonLdError::new(E::InvalidBaseDirection));
            }
        }

        // 5.11: @propagate is validated (its effect was applied in step 2).
        if let Some(v) = context.get("@propagate") {
            if env.mode == ProcessingMode::JsonLd10 {
                return Err(JsonLdError::new(E::InvalidContextEntry));
            }
            if as_bool(v).is_none() {
                return Err(JsonLdError::new(E::InvalidPropagateValue));
            }
        }

        // 5.12/5.13: the context-wide @protected flag, then a term definition per key.
        let protected = match context.get("@protected") {
            Some(v) => as_bool(v).ok_or_else(|| JsonLdError::new(E::InvalidProtectedValue))?,
            None => false,
        };
        if let Json::Obj(members) = context {
            // The first change copies a term table that another context shares.
            if Arc::strong_count(&result.term_definitions) > 1
                && members.iter().any(|(key, _)| !is_context_keyword(key))
            {
                super::budget::charge(result.term_count() / 4)?;
            }
            let mut local = LocalContext::new(members, protected);
            for (index, (key, _)) in members.iter().enumerate() {
                if is_context_keyword(key) {
                    continue;
                }
                create_term_definition(
                    &mut result,
                    &mut local,
                    index,
                    override_protected,
                    env,
                )?;
            }
        }
    }

    Ok(result)
}

/// The context-level keywords handled directly by Context Processing (not term keys).
fn is_context_keyword(key: &str) -> bool {
    matches!(
        key,
        "@base" | "@direction" | "@import" | "@language" | "@propagate" | "@protected" | "@version" | "@vocab"
    )
}

/// Merges an imported context under the local one: the imported entries provide defaults,
/// which the local context's entries override (`@import` itself is dropped).
fn merge_import(import_members: &[(String, Json)], context: &Json) -> Json {
    let mut merged = import_members.to_vec();
    if let Json::Obj(members) = context {
        let positions: FxMap<_, _> =
            import_members.iter().enumerate().map(|(i, (k, _))| (k, i)).collect();
        for (k, v) in members {
            match positions.get(k) {
                Some(&i) => merged[i].1 = v.clone(),
                None => merged.push((k.clone(), v.clone())),
            }
        }
    }
    Json::Obj(merged)
}

/// The context definition being folded, with the spec's `defined` map (§4.1.2 step 5.12).
/// Terms are named by the index of their member, so building one looks up only the terms it
/// depends on.
pub(crate) struct LocalContext<'a> {
    members: &'a [(String, Json)],
    /// Term → its first member; empty while a scan of `members` is as cheap.
    index: FxMap<&'a str, usize>,
    /// Per member: `None` until its definition is started, then whether it is complete.
    defined: Vec<Option<bool>>,
    /// Its `@protected` flag. It holds for every member, also for one that is built early because
    /// another depends on it, so the order of the members does not matter.
    protected: bool,
}

impl<'a> LocalContext<'a> {
    /// The most members that are scanned rather than indexed.
    const SCANNED: usize = 16;

    fn new(members: &'a [(String, Json)], protected: bool) -> Self {
        let mut local = LocalContext {
            members,
            index: FxMap::default(),
            defined: vec![None; members.len()],
            protected,
        };
        for (i, (term, _)) in members.iter().enumerate() {
            let first = if members.len() > Self::SCANNED {
                *local.index.entry(term.as_str()).or_insert(i)
            } else {
                members[..i].iter().position(|(k, _)| k == term).unwrap_or(i)
            };
            // Only the first member of a repeated key defines the term.
            if first != i {
                local.defined[i] = Some(true);
            }
        }
        local
    }

    /// The member that defines `term`: the first, as [`Json::get`] reads a repeated key.
    pub(crate) fn find(&self, term: &str) -> Option<usize> {
        if self.members.len() > Self::SCANNED {
            self.index.get(term).copied()
        } else {
            self.members.iter().position(|(k, _)| k == term)
        }
    }
}

/// The **Create Term Definition** algorithm (JSON-LD 1.1 API §4.2.2). Builds (or validates)
/// the definition for the term at `index` in `local`, storing it into `active` and recording
/// progress in `local` (guarding against cyclic references).
pub(crate) fn create_term_definition(
    active: &mut ActiveContext,
    local: &mut LocalContext,
    index: usize,
    override_protected: bool,
    env: &mut Env,
) -> Result<(), JsonLdError> {
    super::budget::charge(super::budget::DEFINITION)?;
    // Recurses once per term this one depends on ("a": "b", "b": "c", ...), and per
    // nested scoped context it validates.
    let _nested = super::budget::nest_context()?;
    // step 3: the term's raw value. Not copied, since a scoped context in it can hold another,
    // and so on.
    let members = local.members;
    let (term, raw) = &members[index];
    // step 1: already built, or a cycle.
    match local.defined[index] {
        Some(true) => return Ok(()),
        Some(false) => return Err(JsonLdError::new(E::CyclicIriMapping)),
        None => {}
    }
    // step 2: an empty term is invalid; mark this term in-progress.
    if term.is_empty() {
        return Err(JsonLdError::new(E::InvalidTermDefinition));
    }
    local.defined[index] = Some(false);

    // steps 4/5: keyword handling.
    if term == "@type" {
        if env.mode == ProcessingMode::JsonLd10 {
            return Err(JsonLdError::new(E::KeywordRedefinition));
        }
        // Redefining @type is allowed only with @container: @set and/or @protected.
        let ok = match raw {
            Json::Obj(members) => {
                !members.is_empty()
                    && members.iter().all(|(k, v)| {
                        (k == "@container" && matches!(v, Json::Str(s) if s == "@set"))
                            || k == "@protected"
                    })
            }
            _ => false,
        };
        if !ok {
            return Err(JsonLdError::new(E::KeywordRedefinition));
        }
    } else if is_keyword(term) {
        return Err(JsonLdError::new(E::KeywordRedefinition));
    } else if has_keyword_form(term) {
        // Keyword-shaped but unrecognised: ignore (no definition created).
        local.defined[index] = Some(true);
        return Ok(());
    }

    // step 6: remove any existing definition, and remember a protected one for the check.
    let previous_definition =
        active.term_definitions_mut().remove_protected(term).filter(|_| !override_protected);

    // steps 7–9: normalise the value to a map and record whether it was a simple term.
    let (value, simple_term) = match raw {
        Json::Str(s) => (
            Cow::Owned(Json::Obj(vec![("@id".to_string(), Json::Str(s.clone()))])),
            true,
        ),
        Json::Obj(_) => (Cow::Borrowed(raw), false),
        j if j.is_null() => (
            Cow::Owned(Json::Obj(vec![("@id".to_string(), Json::null())])),
            false,
        ),
        _ => return Err(JsonLdError::new(E::InvalidTermDefinition)),
    };

    // step 10/11: seed the definition and apply @protected.
    let mut def = TermDefinition {
        protected: local.protected,
        ..Default::default()
    };
    if let Some(p) = value.get("@protected") {
        if env.mode == ProcessingMode::JsonLd10 {
            return Err(JsonLdError::new(E::InvalidTermDefinition));
        }
        def.protected = as_bool(p).ok_or_else(|| JsonLdError::new(E::InvalidProtectedValue))?;
    }

    // step 12: @type mapping.
    if let Some(t) = value.get("@type") {
        let Json::Str(ts) = t else {
            return Err(JsonLdError::new(E::InvalidTypeMapping));
        };
        let expanded = expand_iri_in_context(active, ts, false, true, local, env)?
            .ok_or_else(|| JsonLdError::new(E::InvalidTypeMapping))?;
        let valid = match expanded.as_str() {
            "@json" | "@none" => env.mode != ProcessingMode::JsonLd10,
            "@id" | "@vocab" => true,
            other => is_absolute_iri(other),
        };
        if !valid {
            return Err(JsonLdError::new(E::InvalidTypeMapping));
        }
        def.type_mapping = Some(expanded);
    }

    // step 13: @reverse. The rest of the definition is processed as for any other term.
    if let Some(rev) = value.get("@reverse") {
        match reverse_mapping(active, local, env, &value, rev)? {
            Some((iri, container)) => (def.iri, def.container) = (Some(iri), container),
            None => return ignore_definition(active, local, index, previous_definition),
        }
        def.reverse = true;
        return finish_definition(active, local, index, env, &value, def, previous_definition);
    }

    // step 14: derive the IRI mapping.
    let id_entry = value.get("@id");
    let id_differs = match id_entry {
        Some(Json::Str(s)) => s != term,
        Some(_) => true, // null (or another non-string) differs from the term
        None => false,
    };
    if let Some(idj) = id_entry.filter(|_| id_differs) {
        if idj.is_null() {
            // @id: null — a retained definition with a null IRI mapping (falls through to
            // the common tail so container/index/etc. still apply, then is stored).
            def.iri = None;
        } else {
            let Json::Str(ids) = idj else {
                return Err(JsonLdError::new(E::InvalidIriMapping));
            };
            if ids != "@none" && !is_keyword(ids) && has_keyword_form(ids) {
                // @id looks like a keyword but is not one: ignore this term.
                return ignore_definition(active, local, index, previous_definition);
            }
            let expanded = expand_iri_in_context(active, ids, false, true, local, env)?
                .ok_or_else(|| JsonLdError::new(E::InvalidIriMapping))?;
            if expanded == "@context" {
                return Err(JsonLdError::new(E::InvalidKeywordAlias));
            }
            if !(is_keyword(&expanded) || is_absolute_iri(&expanded) || is_blank_node(&expanded)) {
                return Err(JsonLdError::new(E::InvalidIriMapping));
            }
            def.iri = Some(expanded.clone());
            // Round-trip check for compact / relative-IRI terms (JSON-LD 1.1 §4.2.2 step
            // 14.3.3).  This check is ABSENT from the JSON-LD 1.0 algorithm — it was added
            // in 1.1 to disallow inconsistent compact-IRI redefinitions.  In JSON-LD 1.0
            // mode the check is skipped (W3C expand/0026 maps rdf:type→@type and
            // expand/0071 remaps v:term→v:somethingElse — both VALID in 1.0).
            // sq-gzsky — the check is NOT skipped when the IRI mapping is a
            // keyword. That the round-trip predicate cannot hold for a keyword is exactly
            // what §4.2.2 step 14.3.3 is FOR in 1.1: an IRI-shaped term may not be
            // remapped onto a keyword. W3C expand/er43 (`rdf:type` → `@type`, 1.1) pins the
            // error; its 1.0 twin expand/0026 is a POSITIVE and stays passing through the
            // `ProcessingMode::JsonLd10` gate below, which is the 1.0/1.1 split the spec
            // actually draws (the check is absent from the JSON-LD 1.0 algorithm — it was
            // added in 1.1 to disallow inconsistent compact-IRI redefinitions; expand/0071
            // remaps `v:term`→`v:somethingElse`, also VALID in 1.0).
            // (sq-oy1f.27) The round-trip check applies to a term containing
            // a colon "anywhere but as the first or last character" (§4.2.2 step
            // 14.3.3) — a term ENDING in a colon (the `"prefix:"` declaration form,
            // W3C compact/p003-p004) is a regular term, not a compact-IRI form.
            if env.mode != ProcessingMode::JsonLd10
                && (term.find(':').is_some_and(|i| i > 0 && i < term.len() - 1)
                    || term.contains('/'))
            {
                local.defined[index] = Some(true);
                let rt = expand_iri_in_context(active, term, false, true, local, env)?;
                if rt.as_deref() != Some(expanded.as_str()) {
                    return Err(JsonLdError::new(E::InvalidIriMapping));
                }
            }
            // Simple-term prefix flag (§4.2.2 step 23): only a SIMPLE (string-valued)
            // term whose IRI ends in a gen-delim is a prefix — deliberately in BOTH
            // processing modes, matching jsonld.js and pyld (W3C compact/p001 pins the
            // 1.0-mode half: an expanded term definition is not a prefix in 1.0 either;
            // the one suite case that presumes 1.0-era prefixing, compact/0038, is an
            // honest FAIL for REC-conformant processors — see the compact floor doc).
            if simple_term
                && term.find(':').is_none()
                && !term.contains('/')
                && (ends_with_gen_delim(&expanded) || is_blank_node(&expanded))
            {
                def.prefix = true;
            }
        }
    } else {
        derive_iri(active, local, term, env, &mut def)?;
    }

    finish_definition(
        active,
        local,
        index,
        env,
        &value,
        def,
        previous_definition,
    )
}

/// Derives the IRI mapping for a term with no distinct `@id` (§4.2.2 steps 14.3–14.6):
/// a compact IRI (`prefix:suffix`), a relative-IRI term (contains `/`), the `@type`
/// keyword, or a term expanded against `@vocab`.
fn derive_iri(
    active: &mut ActiveContext,
    local: &mut LocalContext,
    term: &str,
    env: &mut Env,
    def: &mut TermDefinition,
) -> Result<(), JsonLdError> {
    if term.find(':').is_some_and(|i| i > 0) {
        let colon = term.find(':').unwrap();
        let (prefix, suffix) = (&term[..colon], &term[colon + 1..]);
        if let Some(index) = local.find(prefix) {
            create_term_definition(active, local, index, false, env)?;
        }
        if let Some(pdef) = active.term_definitions.get(prefix) {
            if let Some(piri) = &pdef.iri {
                def.iri = Some(format!("{}{}", piri, suffix));
                return Ok(());
            }
        }
        // The term is already an absolute IRI.
        def.iri = Some(term.to_string());
        Ok(())
    } else if term.contains('/') {
        match active.expand_iri(term, false, true) {
            Some(e) if is_absolute_iri(&e) => {
                def.iri = Some(e);
                Ok(())
            }
            _ => Err(JsonLdError::new(E::InvalidIriMapping)),
        }
    } else if term == "@type" {
        def.iri = Some("@type".to_string());
        Ok(())
    } else if let Some(vocab) = &active.vocabulary_mapping {
        def.iri = Some(format!("{}{}", vocab, term));
        Ok(())
    } else {
        Err(JsonLdError::new(E::InvalidIriMapping))
    }
}

/// The IRI and the container mapping of a `@reverse` definition (Create Term Definition, step
/// 13), or `None` if its value only looks like a keyword.
fn reverse_mapping(
    active: &mut ActiveContext,
    local: &mut LocalContext,
    env: &mut Env,
    value: &Json,
    rev: &Json,
) -> Result<Option<(String, Vec<String>)>, JsonLdError> {
    if value.get("@id").is_some() || value.get("@nest").is_some() {
        return Err(JsonLdError::new(E::InvalidReverseProperty));
    }
    let Json::Str(rs) = rev else {
        return Err(JsonLdError::new(E::InvalidIriMapping));
    };
    if has_keyword_form(rs) && !is_keyword(rs) {
        return Ok(None);
    }
    let iri = match expand_iri_in_context(active, rs, false, true, local, env)? {
        Some(e) if is_absolute_iri(&e) || is_blank_node(&e) => e,
        _ => return Err(JsonLdError::new(E::InvalidIriMapping)),
    };
    let container = match value.get("@container") {
        Some(Json::Str(s)) if s == "@set" || s == "@index" => vec![s.clone()],
        Some(j) if !j.is_null() => return Err(JsonLdError::new(E::InvalidReverseProperty)),
        _ => vec![],
    };
    Ok(Some((iri, container)))
}

/// Leaves the term at `index` without a definition, unless it has a protected one: that stays.
fn ignore_definition(
    active: &mut ActiveContext,
    local: &mut LocalContext,
    index: usize,
    protected: Option<TermDefinition>,
) -> Result<(), JsonLdError> {
    match protected {
        Some(def) => store_definition(active, local, index, def, None),
        None => {
            local.defined[index] = Some(true);
            Ok(())
        }
    }
}

/// Stores the definition of the term at `index` (§4.2.2 steps 28 and 29). If the term had the
/// definition `protected`, `def` must say the same.
fn store_definition(
    active: &mut ActiveContext,
    local: &mut LocalContext,
    index: usize,
    mut def: TermDefinition,
    protected: Option<TermDefinition>,
) -> Result<(), JsonLdError> {
    if let Some(protected) = protected {
        if !def.same_except_protected(&protected) {
            return Err(JsonLdError::new(E::ProtectedTermRedefinition));
        }
        def = protected;
    }
    super::budget::charge_long(def.text_len())?;
    super::budget::charge(def.text_len() / 64)?;
    active.term_definitions_mut().insert(&local.members[index].0, def)?;
    local.defined[index] = Some(true);
    Ok(())
}

/// Applies the remaining term-definition entries (@container, @index, @context, @language,
/// @direction, @nest, @prefix), validates the key set, and stores the definition (§4.2.2
/// steps 17–29).
#[allow(clippy::too_many_arguments)]
fn finish_definition(
    active: &mut ActiveContext,
    local: &mut LocalContext,
    index: usize,
    env: &mut Env,
    value: &Json,
    mut def: TermDefinition,
    previous_definition: Option<TermDefinition>,
) -> Result<(), JsonLdError> {
    let term = &local.members[index].0;
    // @container. That of a reverse term is already set.
    if let Some(c) = value.get("@container").filter(|_| !def.reverse) {
        let members = normalize_container(c).ok_or_else(|| JsonLdError::new(E::InvalidContainerMapping))?;
        if !valid_container(&members, env.mode, matches!(c, Json::Str(_))) {
            return Err(JsonLdError::new(E::InvalidContainerMapping));
        }
        def.container = members;
        if def.container.iter().any(|m| m == "@type") {
            match def.type_mapping.as_deref() {
                None => def.type_mapping = Some("@id".to_string()),
                Some("@id") | Some("@vocab") => {}
                Some(_) => return Err(JsonLdError::new(E::InvalidTypeMapping)),
            }
        }
    }

    // @index.
    if let Some(idx) = value.get("@index") {
        if env.mode == ProcessingMode::JsonLd10 || !def.container.iter().any(|m| m == "@index") {
            return Err(JsonLdError::new(E::InvalidTermDefinition));
        }
        let Json::Str(is) = idx else {
            return Err(JsonLdError::new(E::InvalidTermDefinition));
        };
        match expand_iri_in_context(active, is, false, true, local, env)? {
            Some(e) if is_absolute_iri(&e) => {}
            _ => return Err(JsonLdError::new(E::InvalidTermDefinition)),
        }
        def.index = Some(is.clone());
    }

    // @context (a scoped context) — validated now, re-processed on use.
    if let Some(ctx) = value.get("@context") {
        if env.mode == ProcessingMode::JsonLd10 {
            return Err(JsonLdError::new(E::InvalidTermDefinition));
        }
        let saved_validate = env.validate_scoped;
        env.validate_scoped = false;
        let validated = process_inner(active, ctx, true, true, env);
        env.validate_scoped = saved_validate;
        validated.map_err(|error| context_error(E::InvalidScopedContext, error))?;
        super::budget::charge_text(ctx.copy_size(), 1)?;
        def.context = Some(Arc::new(ScopedContext::new(ctx.clone())));
        def.base_url = env.base_url.clone();
    }

    // @language / @direction only apply when there is no type mapping.
    let has_type = value.get("@type").is_some();
    if let Some(l) = value.get("@language") {
        if !has_type {
            def.language = if l.is_null() {
                Override::Null
            } else if let Json::Str(s) = l {
                Override::Set(s.clone())
            } else {
                return Err(JsonLdError::new(E::InvalidLanguageMapping));
            };
        }
    }
    if let Some(d) = value.get("@direction") {
        if !has_type {
            def.direction = if d.is_null() {
                Override::Null
            } else if let Json::Str(s) = d {
                Override::Set(Direction::parse(s).ok_or_else(|| JsonLdError::new(E::InvalidBaseDirection))?)
            } else {
                return Err(JsonLdError::new(E::InvalidBaseDirection));
            };
        }
    }

    // @nest.
    if let Some(n) = value.get("@nest") {
        if env.mode == ProcessingMode::JsonLd10 {
            return Err(JsonLdError::new(E::InvalidTermDefinition));
        }
        let Json::Str(ns) = n else {
            return Err(JsonLdError::new(E::InvalidNestValue));
        };
        // (sq-oy1f.24) Per JSON-LD 1.1 Create Term Definition, an `@nest` value
        // must not be a keyword *or have keyword form* other than `@nest` itself — a token
        // like `@bogus` (keyword-form but unrecognised) is still an invalid @nest value.
        if ns != "@nest" && has_keyword_form(ns) {
            return Err(JsonLdError::new(E::InvalidNestValue));
        }
        def.nest = Some(ns.clone());
    }

    // @prefix.
    if let Some(p) = value.get("@prefix") {
        if env.mode == ProcessingMode::JsonLd10 || term.contains(':') || term.contains('/') {
            return Err(JsonLdError::new(E::InvalidTermDefinition));
        }
        def.prefix = as_bool(p).ok_or_else(|| JsonLdError::new(E::InvalidPrefixValue))?;
        if def.prefix && def.iri.as_deref().is_some_and(is_keyword) {
            return Err(JsonLdError::new(E::InvalidTermDefinition));
        }
    }

    // step 27: reject unknown term-definition keys.
    const ALLOWED: &[&str] = &[
        "@id",
        "@reverse",
        "@container",
        "@context",
        "@direction",
        "@index",
        "@language",
        "@nest",
        "@prefix",
        "@protected",
        "@type",
    ];
    if let Json::Obj(members) = value {
        for (k, _) in members {
            if !ALLOWED.contains(&k.as_str()) {
                return Err(JsonLdError::new(E::InvalidTermDefinition));
            }
        }
    }

    store_definition(active, local, index, def, previous_definition)
}

/// Normalises an `@container` value (a string or array of strings) to a list of keywords,
/// or `None` if it is not a string / string-array.
fn normalize_container(c: &Json) -> Option<Vec<String>> {
    match c {
        Json::Str(s) => Some(vec![s.clone()]),
        Json::Arr(items) => {
            let mut v = Vec::with_capacity(items.len());
            for it in items {
                match it {
                    Json::Str(s) => v.push(s.clone()),
                    _ => return None,
                }
            }
            Some(v)
        }
        _ => None,
    }
}

/// Validates an `@container` mapping against the allowed keyword combinations (§4.2.2
/// container-mapping rules), honouring the JSON-LD 1.0 restriction to a single
/// `@list`/`@set`/`@index`/`@language`.
///
/// `raw_is_string` reports whether the `@container` entry was written as a bare string
/// rather than an array. sq-gzsky — §4.2.2 step 21.2 rejects a container value
/// that "is @graph, @id, or @type, **or is otherwise not a string**" in `json-ld-1.0`
/// processing mode, so `"@container": ["@set"]` is an `invalid container mapping` in 1.0
/// even though the single member `@set` is itself 1.0-legal (W3C expand/es01,
/// compact/ep12). Normalising to a member list alone loses that distinction.
fn valid_container(members: &[String], mode: ProcessingMode, raw_is_string: bool) -> bool {
    let set: BTreeSet<&str> = members.iter().map(String::as_str).collect();
    if set.len() != members.len() {
        return false; // duplicates
    }
    if mode == ProcessingMode::JsonLd10 {
        return raw_is_string
            && members.len() == 1
            && matches!(members[0].as_str(), "@list" | "@set" | "@index" | "@language");
    }
    if members.len() == 1 {
        return matches!(
            members[0].as_str(),
            "@graph" | "@id" | "@index" | "@language" | "@list" | "@set" | "@type"
        );
    }
    if set.contains("@list") {
        return false; // @list never combines
    }
    if set.contains("@graph") {
        let extra: BTreeSet<&str> = set.iter().filter(|m| **m != "@graph").copied().collect();
        if !extra.iter().all(|m| matches!(*m, "@id" | "@index" | "@set")) {
            return false;
        }
        return !(extra.contains("@id") && extra.contains("@index"));
    }
    if set.contains("@set") {
        let extra: BTreeSet<&str> = set.iter().filter(|m| **m != "@set").copied().collect();
        return extra.len() == 1
            && extra
                .iter()
                .all(|m| matches!(*m, "@index" | "@id" | "@type" | "@language"));
    }
    false
}

/// True iff `s` ends with an RFC 3986 gen-delim character (`:` `/` `?` `#` `[` `]` `@`).
fn ends_with_gen_delim(s: &str) -> bool {
    s.ends_with([':', '/', '?', '#', '[', ']', '@'])
}

/// Interprets a JSON boolean scalar, or `None` for any non-boolean value.
fn as_bool(j: &Json) -> Option<bool> {
    match j {
        Json::Raw(r) if r == "true" => Some(true),
        Json::Raw(r) if r == "false" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod previous_tests {
    use super::*;
    use crate::NoopLoader;

    #[test]
    fn null_contexts_that_do_not_propagate_are_limited() {
        let apply = |nulls: usize, propagate: bool| {
            let context = Json::Arr(vec![Json::null(); nulls]);
            let options = JsonLdOptions::default();
            ActiveContext::new(None).process_scoped(&context, None, false, propagate, &NoopLoader, &options)
        };
        assert!(apply(1_000, false).is_ok());
        assert!(apply(1_000_000, false).is_err_and(|e| e.is_limit));
        assert!(apply(1_000_000, true).is_ok());
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use crate::context::budget;
    use crate::NoopLoader;

    /// The units that `context` costs after one with 800 terms.
    fn units(context: &str) -> usize {
        let terms: Vec<_> = (0..800).map(|i| format!(r#""t{i}":"u:{i}""#)).collect();
        let options = JsonLdOptions::default();
        budget::with_budget(|| {
            let large = Json::parse(&format!("{{{}}}", terms.join(","))).unwrap();
            let active = ActiveContext::new(None).process(&large, None, &NoopLoader, &options).unwrap();
            let before = budget::remaining();
            active.process(&Json::parse(context).unwrap(), None, &NoopLoader, &options).unwrap();
            before - budget::remaining()
        })
    }

    /// What is charged for copying the table of 800 terms and for dropping it.
    #[test]
    fn a_table_costs_work_when_it_is_copied_or_dropped() {
        let none = units("{}");
        assert_eq!(units(r#"{"@language":"en"}"#), none);
        assert_eq!(units("null"), none + 100);
        assert_eq!(units(r#"{"a":"u:a"}"#), none + 200 + budget::DEFINITION);
        // The first definition copies it, for all that follow.
        assert_eq!(units(r#"[{"a":"u:a"},{"b":"u:b"}]"#), none + 200 + 2 * budget::DEFINITION);
    }

    #[test]
    fn a_failed_context_says_why_except_in_the_definition_of_a_term() {
        let error = || JsonLdError::with_detail(E::LoadingDocumentFailed, "gone");
        let loading = context_error(E::LoadingRemoteContextFailed, error());
        assert_eq!(loading.code(), E::LoadingRemoteContextFailed);
        assert!(loading.detail().unwrap().contains("gone"));
        let scoped = context_error(E::InvalidScopedContext, error());
        assert_eq!((scoped.code(), scoped.detail()), (E::InvalidScopedContext, None));
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::NoopLoader;
    use std::sync::Arc;

    fn parse(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    #[test]
    fn processed_cache_reuses_alternating_contexts_and_evicts() {
        PROCESSED_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let contexts: Vec<_> = (0..9).map(|i| parse(&format!(r#"{{"p":"http://ex/{i}"}}"#))).collect();
        let process = |c: &Json| ActiveContext::new(None).process(c, None, &NoopLoader, &JsonLdOptions::default()).unwrap();
        let a = process(&contexts[0]);
        let b = process(&contexts[1]);
        assert!(Arc::ptr_eq(&a.term_definitions, &process(&contexts[0]).term_definitions));
        assert!(Arc::ptr_eq(&b.term_definitions, &process(&contexts[1]).term_definitions));
        assert_eq!(PROCESSED_CACHE.with(|cache| cache.borrow().hits), 2);
        for c in &contexts[2..8] {
            process(c);
        }
        process(&contexts[0]); // Promote the oldest; the second must now be evicted.
        process(&contexts[8]);
        assert!(Arc::ptr_eq(&a.term_definitions, &process(&contexts[0]).term_definitions));
        assert!(!Arc::ptr_eq(&b.term_definitions, &process(&contexts[1]).term_definitions));
    }

    /// A small context can build long IRIs, so what counts is the size of the result too.
    #[test]
    fn processed_cache_does_not_keep_a_large_result() {
        PROCESSED_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let terms: String = (0..400).map(|i| format!(r#","t{i}":"b""#)).collect();
        for (vocab, hits) in [("v".to_string(), 1), ("v".repeat(4_000), 1)] {
            let local = parse(&format!(r#"{{"@vocab":"urn:{vocab}"{terms}}}"#));
            for _ in 0..2 {
                let ctx = ActiveContext::new(None).process(&local, None, &NoopLoader, &JsonLdOptions::default());
                assert_eq!(ctx.unwrap().term_count(), 400);
            }
            assert_eq!(PROCESSED_CACHE.with(|cache| cache.borrow().hits), hits);
        }
    }

    #[test]
    fn a_new_frame_processes_its_context_once() {
        PROCESSED_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let input = parse(r#"{"@id":"http://ex/a","@type":"http://ex/T","http://ex/p":"v"}"#);
        for i in 1..=3 {
            let frame = parse(&format!(
                r#"{{"@context":{{"p":"http://ex/p","u{i}":"http://ex/u"}},"@type":"http://ex/T"}}"#
            ));
            crate::frame::frame(&input, &frame, &JsonLdOptions::default(), &Default::default(), &NoopLoader)
                .unwrap();
            assert_eq!(PROCESSED_CACHE.with(|cache| cache.borrow().hits), i);
        }
    }

    #[test]
    fn processed_cache_reuses_a_context_only_where_it_fits() {
        PROCESSED_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let mut local = r#"{"p":"http://ex/p"}"#.to_string();
        for _ in 0..10 {
            local = format!(r#"{{"p":{{"@id":"http://ex/p","@context":{local}}}}}"#);
        }
        let local = parse(&local);
        let process = |depth: usize| {
            let _nested: Vec<_> = (0..depth).map(|_| crate::context::budget::nest_context().unwrap()).collect();
            ActiveContext::new(None).process(&local, None, &NoopLoader, &JsonLdOptions::default())
        };
        let hits = || PROCESSED_CACHE.with(|cache| cache.borrow().hits);
        let too_deep = crate::context::budget::MAX_CONTEXT_NESTING - 5;
        process(3).unwrap();
        process(3).unwrap();
        process(0).unwrap();
        assert_eq!(hits(), 2);
        // Deeper than it was processed, a context is processed again and can fail.
        process(4).unwrap();
        assert!(process(too_deep).is_err());
        assert_eq!(hits(), 2);
    }

    /// A definition does not depend on how many other terms its context has.
    #[test]
    fn dependencies_resolve_in_scanned_and_indexed_contexts() {
        let terms = r#""a":"b:x","r":{"@reverse":"b:r"},"t":{"@id":"b:t","@type":"c"},"b:own":{"@container":"@set"},"c":"b:c","b":"http://ex/","@odd":"b:o","n":null"#;
        let process = |local: &Json| {
            ActiveContext::new(None).process(local, None, &NoopLoader, &JsonLdOptions::default())
        };
        let padded = |terms: &str, n: usize| {
            let pad: String = (0..n).map(|i| format!(r#","z{i}":"b:z{i}""#)).collect();
            parse(&format!("{{{terms}{pad}}}"))
        };
        let small = process(&padded(terms, 0)).unwrap();
        for n in [LocalContext::SCANNED - 8, LocalContext::SCANNED - 7, 200] {
            let large = process(&padded(terms, n)).unwrap();
            assert_eq!(large.term_count(), small.term_count() + n);
            for (term, definition) in small.term_definitions.iter() {
                assert_eq!(large.term_definition(term), Some(definition), "{term}");
            }
            let cycle = process(&padded(r#""b":"q:x","q":"b:y""#, n)).unwrap_err();
            assert_eq!(cycle.code(), E::CyclicIriMapping);
        }
    }

    /// Only a `Json` that was not parsed can repeat a key; the first one counts.
    #[test]
    fn a_repeated_term_keeps_its_first_definition() {
        for pad in [0, 40] {
            let mut members: Vec<_> =
                (0..pad).map(|i| (format!("z{i}"), Json::Str("http://ex/z".into()))).collect();
            members.push(("a".into(), Json::Str("http://ex/first".into())));
            members.push(("a".into(), Json::Str("http://ex/second".into())));
            let ctx = ActiveContext::new(None)
                .process(&Json::Obj(members), None, &NoopLoader, &JsonLdOptions::default())
                .unwrap();
            assert_eq!(ctx.term_definition("a").unwrap().iri(), Some("http://ex/first"));
        }
    }

    #[test]
    fn processed_cache_separates_both_bases_and_processing_mode() {
        PROCESSED_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let local = parse(r#"{"p":{"@id":"http://ex/p","@context":{"q":"http://ex/q"}}}"#);
        let process = |base, url, mode| {
            ActiveContext::new(base).process(&local, url, &NoopLoader, &JsonLdOptions {
                processing_mode: mode, ..JsonLdOptions::default()
            }).unwrap()
        };
        let variants = [
            (Some("http://ex/a/"), Some("http://ex/context-a"), ProcessingMode::JsonLd11),
            (Some("http://ex/b/"), Some("http://ex/context-a"), ProcessingMode::JsonLd11),
            (Some("http://ex/a/"), Some("http://ex/context-b"), ProcessingMode::JsonLd11),
        ];
        let results: Vec<_> = variants.iter().map(|&(base, url, mode)| process(base, url, mode)).collect();
        assert_eq!(results[0].base_iri(), Some("http://ex/a/"));
        assert_eq!(results[1].base_iri(), Some("http://ex/b/"));
        assert_eq!(results[2].term_definition("p").unwrap().base_url.as_deref(), Some("http://ex/context-b"));
        assert_eq!(PROCESSED_CACHE.with(|cache| cache.borrow().hits), 0);
        for (&(base, url, mode), expected) in variants.iter().zip(&results) {
            assert!(Arc::ptr_eq(&expected.term_definitions, &process(base, url, mode).term_definitions));
        }
        // A cached 1.1-only context must still be rejected in 1.0 mode.
        let local = parse(r#"{"@version":1.1,"p":"http://ex/p"}"#);
        let initial = ActiveContext::new(None);
        initial.process(&local, None, &NoopLoader, &JsonLdOptions::default()).unwrap();
        let opts = JsonLdOptions { processing_mode: ProcessingMode::JsonLd10, ..JsonLdOptions::default() };
        assert_eq!(initial.process(&local, None, &NoopLoader, &opts).unwrap_err().code(), E::ProcessingModeConflict);
    }

    #[test]
    fn processed_cache_bypasses_non_initial_and_loader_dependent_contexts() {
        PROCESSED_CACHE.with(|cache| *cache.borrow_mut() = Lru::new());
        let initial = ActiveContext::new(None);
        let opts = JsonLdOptions::default();
        let local = parse(r#"{"p":"http://ex/p"}"#);
        initial.process(&local, None, &NoopLoader, &opts).unwrap();
        let other = initial.process(&parse(r#"{"q":"http://ex/q"}"#), None, &NoopLoader, &opts).unwrap();
        let combined = other.process(&local, None, &NoopLoader, &opts).unwrap();
        assert!(combined.term_definition("q").is_some());
        assert_eq!(PROCESSED_CACHE.with(|cache| cache.borrow().hits), 0);
        for local in [
            parse(r#""http://ex/context""#),
            parse(r#"{"@import":"http://ex/context"}"#),
            parse(r#"{"p":{"@id":"http://ex/p","@context":"http://ex/context"}}"#),
        ] {
            assert!(!crate::compact::self_contained(&local));
            // Scoped contexts may defer dereferencing until use, but none may hit here.
            let _ = initial.process(&local, None, &NoopLoader, &opts);
            let _ = initial.process(&local, None, &NoopLoader, &opts);
        }
        assert_eq!(PROCESSED_CACHE.with(|cache| cache.borrow().hits), 0);
    }
}
