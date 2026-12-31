//! Context processing — the active context, term definitions, and the inverse context.
//!
//! (sq-oy1f.24) / (sq-90mu3) The document-level **Context
//! Processing** layer of the W3C JSON-LD 1.1 pipeline (design record
//! `research/jsonld-1.1-design.md` §3.1). The public surface is:
//!
//! - `ActiveContext` — the processed result of folding a chain of `@context` definitions
//!   (JSON-LD 1.1 API §3.1), with its default base/vocab/language/direction and its map of
//!   `TermDefinition`s.
//! - `Direction` — a base direction (`ltr` / `rtl`).
//! - `process` — the Context Processing Algorithm (§4) and Create Term Definition (§4.2).
//! - `iri` — IRI Expansion (§5.2), plus RFC 3986 reference resolution.
//! - `inverse` — Inverse Context Creation (§4.3), IRI Compaction (§7.1), and Term
//!   Selection (§7.2) — the compaction-side companions of IRI Expansion (bead `sq-90mu3`).
//!
//! Spec: <https://www.w3.org/TR/json-ld11-api/#context-processing-algorithms>.

use std::borrow::Borrow;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use crate::error::JsonLdError;
use crate::json::Json;
use crate::to_rdf::limits::Held;

pub(crate) mod budget;
pub mod inverse;
pub mod iri;
pub(crate) mod memo;
pub mod process;
pub(crate) mod remote;

/// A base direction (`@direction`): left-to-right or right-to-left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// `ltr` — left-to-right.
    Ltr,
    /// `rtl` — right-to-left.
    Rtl,
}

impl Direction {
    /// The spec string (`"ltr"` / `"rtl"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Ltr => "ltr",
            Direction::Rtl => "rtl",
        }
    }

    /// Parses a base direction string, or `None` if it is neither `"ltr"` nor `"rtl"`.
    pub fn parse(s: &str) -> Option<Direction> {
        match s {
            "ltr" => Some(Direction::Ltr),
            "rtl" => Some(Direction::Rtl),
            _ => None,
        }
    }
}

/// The local context of a term definition, validated but processed again on each use.
#[derive(Debug, PartialEq)]
pub(crate) struct ScopedContext {
    json: Json,
    /// About how many bytes it takes.
    held: usize,
}

impl ScopedContext {
    pub(crate) fn new(json: Json) -> Self {
        Self { held: json.held(), json }
    }

    pub(crate) fn held(&self) -> usize {
        self.held
    }
}

impl Deref for ScopedContext {
    type Target = Json;

    fn deref(&self) -> &Json {
        &self.json
    }
}

/// A term with its definition, which the copies of a term table share. So a copy takes a few
/// bytes for each term, however many contexts change the table at once.
#[derive(Clone, Debug)]
struct Term(Arc<(String, TermDefinition, Option<Held>)>);

impl Borrow<str> for Term {
    fn borrow(&self) -> &str {
        &self.0 .0
    }
}

impl PartialEq for Term {
    fn eq(&self, other: &Self) -> bool {
        self.0 .0 == other.0 .0
    }
}

impl Eq for Term {}

impl PartialOrd for Term {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Term {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0 .0.cmp(&other.0 .0)
    }
}

/// The term definitions of a context, by term.
#[derive(Debug, Default)]
pub(crate) struct TermTable {
    terms: BTreeSet<Term>,
    /// About how many bytes it takes, once asked for.
    held: OnceLock<usize>,
    /// What this copy takes besides the terms.
    _copied: Option<Held>,
}

/// About how many bytes a term definition takes, with the scoped context that copies of it share.
fn definition_held(term: &str, def: &TermDefinition) -> usize {
    512 + term.len() + def.held() + def.context.as_ref().map_or(0, |context| context.held())
}

impl TermTable {
    /// About how many bytes the table takes, with the scoped contexts that other tables can
    /// share with it.
    pub(crate) fn held(&self) -> usize {
        *self.held.get_or_init(|| {
            // Definitions of one context share their base URL.
            let mut last = None;
            let terms = self.iter().map(|(term, def)| {
                let base_url = def.base_url.as_ref().filter(|url| last.replace(Arc::as_ptr(url)) != Some(Arc::as_ptr(url)));
                definition_held(term, def) + base_url.map_or(0, |url| url.len())
            });
            terms.sum()
        })
    }

    pub(crate) fn get(&self, term: &str) -> Option<&TermDefinition> {
        self.terms.get(term).map(|term| &term.0 .1)
    }

    pub(crate) fn contains(&self, term: &str) -> bool {
        self.terms.contains(term)
    }

    /// The terms, in order, with their definitions.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &TermDefinition)> {
        self.terms.iter().map(|term| (term.0 .0.as_str(), &term.0 .1))
    }

    pub(crate) fn len(&self) -> usize {
        self.terms.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Defines `term`, unless the definitions of the running conversion take too much memory.
    pub(crate) fn insert(&mut self, term: &str, definition: TermDefinition) -> Result<(), JsonLdError> {
        let held = Held::within_limit(definition_held(term, &definition))?;
        self.terms.replace(Term(Arc::new((term.to_string(), definition, held))));
        Ok(())
    }

    /// Removes `term`, and gives its definition if `protected` holds for that.
    pub(crate) fn remove_protected(&mut self, term: &str) -> Option<TermDefinition> {
        let removed = self.terms.take(term)?;
        removed.0 .1.protected.then(|| removed.0 .1.clone())
    }
}

impl Clone for TermTable {
    fn clone(&self) -> Self {
        // The next definition fails if this passes the limit.
        let _copied = Held::new(self.len() * 32);
        Self { terms: self.terms.clone(), held: OnceLock::new(), _copied }
    }
}

#[cfg(test)]
impl PartialEq for TermTable {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

/// A tri-state term-scoped override for `@language` / `@direction`: whether the term
/// definition leaves the value **unset** (fall back to the context default), sets it
/// explicitly to **null** (no value), or binds a concrete value.
///
/// Modelled explicitly because the null-vs-unset distinction is load-bearing during
/// expansion: an unset language falls back to the active context's default language,
/// whereas an explicit null suppresses it.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Override<T> {
    /// Not set by the term definition — fall back to the context default.
    #[default]
    Unset,
    /// Explicitly set to null — suppress the value.
    Null,
    /// Bound to a concrete value.
    Set(T),
}

impl<T> Override<T> {
    /// True iff this override was set by the term definition (either to null or a value).
    pub fn is_set(&self) -> bool {
        !matches!(self, Override::Unset)
    }
}

/// One **term definition** from an active context (JSON-LD 1.1 API §3.2).
///
/// A term definition is created by the Create Term Definition algorithm. A term whose
/// definition maps to *nothing* (`{"@id": null}` or a plain `null` context value) is a
/// retained definition with a **null IRI mapping** ([`TermDefinition::iri`] returns
/// `None`): it is recorded so expansion drops the term (and a later redefinition can be
/// detected) rather than treating the term as undefined.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct TermDefinition {
    // The fully-expanded IRI mapping (`@id`). `None` means the definition has no IRI
    // mapping (an explicit `@id: null` on an otherwise-present definition).
    pub(crate) iri: Option<String>,
    // `@reverse` — this term is a reverse property.
    pub(crate) reverse: bool,
    // `@type` — the type mapping (`@id`, `@vocab`, `@json`, `@none`, or an IRI).
    pub(crate) type_mapping: Option<String>,
    // `@language` — tri-state (unset / null / value).
    pub(crate) language: Override<String>,
    // `@direction` — tri-state (unset / null / value).
    pub(crate) direction: Override<Direction>,
    // `@index` — an index mapping.
    pub(crate) index: Option<String>,
    // `@container` — the container mapping, as an ordered list of keywords.
    pub(crate) container: Vec<String>,
    // `@nest` — a nest mapping.
    pub(crate) nest: Option<String>,
    // `@context` — the raw scoped local context (validated but re-processed on use). Shared by
    // the copies of the term table.
    pub(crate) context: Option<Arc<ScopedContext>>,
    // The base URL in effect when this definition was created (for scoped-context resolution).
    // Shared by the definitions of one context.
    pub(crate) base_url: Option<Arc<str>>,
    // `@prefix` — this term may be used as the prefix of a compact IRI.
    pub(crate) prefix: bool,
    // `@protected` — this definition may not be redefined by a later context.
    pub(crate) protected: bool,
}

impl TermDefinition {
    /// The bytes of the IRIs that this definition expanded or holds.
    pub(crate) fn text_len(&self) -> usize {
        [&self.iri, &self.type_mapping, &self.index]
            .into_iter()
            .map(|iri| iri.as_ref().map_or(0, String::len))
            .sum()
    }

    /// The bytes of text that this definition holds, without its scoped context and base URL,
    /// which others share.
    fn held(&self) -> usize {
        let len = |s: &Option<String>| s.as_ref().map_or(0, String::len);
        let language = match &self.language {
            Override::Set(language) => language.len(),
            _ => 0,
        };
        self.text_len() + len(&self.nest) + language
    }

    /// The fully-expanded IRI mapping (`@id`), or `None` if the definition has no IRI
    /// mapping.
    pub fn iri(&self) -> Option<&str> {
        self.iri.as_deref()
    }

    /// True iff this is a reverse property (`@reverse`).
    pub fn is_reverse(&self) -> bool {
        self.reverse
    }

    /// The type mapping (`@type`), if any.
    pub fn type_mapping(&self) -> Option<&str> {
        self.type_mapping.as_deref()
    }

    /// The term-scoped language override (`@language`).
    pub fn language(&self) -> &Override<String> {
        &self.language
    }

    /// The term-scoped direction override (`@direction`).
    pub fn direction(&self) -> &Override<Direction> {
        &self.direction
    }

    /// The index mapping (`@index`), if any.
    pub fn index(&self) -> Option<&str> {
        self.index.as_deref()
    }

    /// The container mapping (`@container`) as an ordered slice of keywords.
    pub fn container(&self) -> &[String] {
        &self.container
    }

    /// The nest mapping (`@nest`), if any.
    pub fn nest(&self) -> Option<&str> {
        self.nest.as_deref()
    }

    /// The raw scoped local context (`@context`), if any.
    pub fn context(&self) -> Option<&Json> {
        self.context.as_deref().map(|context| &context.json)
    }

    /// True iff this term may be used as the prefix of a compact IRI (`@prefix`).
    pub fn is_prefix(&self) -> bool {
        self.prefix
    }

    /// True iff this definition is protected (`@protected`) against redefinition.
    pub fn is_protected(&self) -> bool {
        self.protected
    }

    /// True iff two definitions are equal ignoring only the `@protected` flag — the
    /// comparison the spec uses to decide whether a redefinition of a protected term is a
    /// no-op (allowed) or a `protected term redefinition` error.
    ///
    /// The order of the keys in a scoped context means nothing, and its base URL matters only if
    /// it loads another context: two published contexts can state the same term in their own files.
    pub(crate) fn same_except_protected(&self, other: &TermDefinition) -> bool {
        let same_context = match (&self.context, &other.context) {
            (Some(a), Some(b)) => {
                a.json.same_value(&b.json)
                    && (self.base_url == other.base_url || !loads_a_context(&a.json, true))
            }
            (a, b) => a.is_none() && b.is_none(),
        };
        let rest = |definition: &TermDefinition| TermDefinition {
            protected: false,
            context: None,
            base_url: None,
            ..definition.clone()
        };
        same_context && rest(self) == rest(other)
    }
}

/// Whether a local context, or a value inside one, names another context by URL.
fn loads_a_context(value: &Json, is_context: bool) -> bool {
    match value {
        Json::Str(_) => is_context,
        Json::Arr(items) => items.iter().any(|item| loads_a_context(item, is_context)),
        Json::Obj(members) => members
            .iter()
            .any(|(key, value)| loads_a_context(value, key == "@context" || key == "@import")),
        Json::Raw(_) => false,
    }
}

/// The **active context**: the processed result of applying a chain of `@context`
/// definitions (JSON-LD 1.1 API §3.1). Construct one with [`ActiveContext::new`] and fold
/// contexts into it with [`ActiveContext::process`].
#[derive(Clone, Debug, Default)]
#[cfg_attr(test, derive(PartialEq))]
pub struct ActiveContext {
    // Term → definition. A present key is a defined term (its definition may carry a null
    // IRI mapping, i.e. the term expands to null / is dropped); an absent key means the
    // term is undefined.
    //
    // (sq-hmd7l.42) Behind an `Arc` so `ActiveContext::clone` is O(1): the
    // Expansion Algorithm clones the active context per node object (§5.1.2 steps 7–11)
    // and Context Processing clones it per fold (§4.1.2 step 1), which on a context-heavy
    // document (~100 term definitions) made the deep `BTreeMap` clone >50% of expand time
    // (measured with `perf`, work box, NON-canonical). Mutation goes through
    // [`ActiveContext::term_definitions_mut`] (copy-on-write via `Arc::make_mut`), so a
    // shared map is deep-copied at most once per actual context-processing operation —
    // the same amortisation jsonld.js gets from its resolved-context cache.
    pub(crate) term_definitions: Arc<TermTable>,
    // `@base` — the current base IRI for resolving relative references. It and the other
    // defaults are shared by the copies of this context: a document can apply a context with a
    // long one at every node.
    pub(crate) base_iri: Option<Arc<str>>,
    // The document's original base URL, restored when a context is nullified.
    pub(crate) original_base_url: Option<Arc<str>>,
    // `@vocab` — the vocabulary mapping.
    pub(crate) vocabulary_mapping: Option<Arc<str>>,
    // `@language` — the default language.
    pub(crate) default_language: Option<Arc<str>>,
    // `@direction` — the default base direction.
    pub(crate) default_base_direction: Option<Direction>,
    // The previous context, retained for `@propagate: false` reversion during expansion.
    // `Arc` (not `Box`) so cloning an active context never deep-copies the chain
    // (sq-hmd7l.42); the previous context is only ever replaced, never mutated
    // in place.
    pub(crate) previous_context: Option<Arc<ActiveContext>>,
    // How many previous contexts there are, one behind another.
    previous_count: usize,
}

/// The most previous contexts, one behind another. Each `null` in a context that does not
/// propagate adds one, and they are dropped recursively.
const MAX_PREVIOUS_CONTEXTS: usize = 1 << 10;

impl ActiveContext {
    /// A newly-initialized active context whose base IRI and original base URL are `base`
    /// (JSON-LD 1.1 API §4.1.2 step 1) and which has no term definitions.
    pub fn new(base: Option<&str>) -> ActiveContext {
        Self::with_base(base.map(Arc::from))
    }

    pub(crate) fn with_base(base: Option<Arc<str>>) -> ActiveContext {
        ActiveContext {
            term_definitions: Arc::default(),
            base_iri: base.clone(),
            original_base_url: base,
            vocabulary_mapping: None,
            default_language: None,
            default_base_direction: None,
            previous_context: None,
            previous_count: 0,
        }
    }

    /// Sets the context that this one reverts to in nested node objects.
    pub(crate) fn set_previous(&mut self, previous: ActiveContext) -> Result<(), JsonLdError> {
        self.previous_count = previous.previous_count + 1;
        if self.previous_count > MAX_PREVIOUS_CONTEXTS {
            return Err(JsonLdError::limit(crate::error::TOO_MANY_NULLS));
        }
        self.previous_context = Some(Arc::new(previous));
        Ok(())
    }

    /// The current base IRI (`@base`), if any.
    pub fn base_iri(&self) -> Option<&str> {
        self.base_iri.as_deref()
    }

    /// The vocabulary mapping (`@vocab`), if any.
    pub fn vocabulary_mapping(&self) -> Option<&str> {
        self.vocabulary_mapping.as_deref()
    }

    /// The default language (`@language`), if any.
    pub fn default_language(&self) -> Option<&str> {
        self.default_language.as_deref()
    }

    /// The default base direction (`@direction`), if any.
    pub fn default_base_direction(&self) -> Option<Direction> {
        self.default_base_direction
    }

    /// The term definition for `term`, or `None` if `term` is undefined. A defined term
    /// with a null IRI mapping still returns `Some` (its [`TermDefinition::iri`] is `None`).
    pub fn term_definition(&self, term: &str) -> Option<&TermDefinition> {
        self.term_definitions.get(term)
    }

    /// True iff `term` is defined in this context (even with a null IRI mapping).
    pub fn has_term(&self, term: &str) -> bool {
        self.term_definitions.contains(term)
    }

    /// The bytes of text that this context holds, without the previous context.
    pub(crate) fn size(&self) -> usize {
        let terms = self.term_definitions.iter().map(|(term, def)| term.len() + def.held());
        terms.sum::<usize>() + self.defaults_size()
    }

    /// The part of [`size`](Self::size) outside of the term table.
    fn defaults_size(&self) -> usize {
        self.defaults().into_iter().flatten().map(|text| text.len()).sum()
    }

    fn defaults(&self) -> [Option<&Arc<str>>; 4] {
        [&self.base_iri, &self.original_base_url, &self.vocabulary_mapping, &self.default_language]
            .map(Option::as_ref)
    }

    /// The bytes that expanding an identifier or a property can add to it.
    pub(crate) fn iris_size(&self) -> usize {
        self.base_iri.as_ref().map_or(0, |iri| iri.len())
            + self.vocabulary_mapping.as_ref().map_or(0, |iri| iri.len())
    }

    /// Adds the term tables, defaults and previous contexts that this context keeps alive: the
    /// address of each, and about how many bytes it takes. A previous context that is `known` ends the
    /// search, as those behind it are known too.
    fn shared(&self, known: &dyn Fn(usize) -> bool, out: &mut Vec<(usize, usize)>) {
        let mut next = Some(self);
        while let Some(context) = next {
            let table = Arc::as_ptr(&context.term_definitions) as usize;
            if !known(table) {
                out.push((table, context.term_definitions.held()));
            }
            for text in context.defaults().into_iter().flatten() {
                if !known(Arc::as_ptr(text).addr()) {
                    out.push((Arc::as_ptr(text).addr(), 64 + text.len()));
                }
            }
            next = context.previous_context.as_ref().and_then(|previous| {
                let address = Arc::as_ptr(previous) as usize;
                (!known(address)).then(|| {
                    out.push((address, 256));
                    &**previous
                })
            });
        }
    }

    /// True iff both are the same context, sharing its allocations: copy-on-write gives a
    /// changed term table a new identity, but changing a default alone can share the table.
    /// The defaults are not read: a short context can set a long one for every small node.
    pub(crate) fn is_same(&self, other: &ActiveContext) -> bool {
        Arc::ptr_eq(&self.term_definitions, &other.term_definitions)
            && self.defaults().map(address) == other.defaults().map(address)
            && self.default_base_direction == other.default_base_direction
            && self.previous_context.as_ref().map(Arc::as_ptr)
                == other.previous_context.as_ref().map(Arc::as_ptr)
    }

    /// Hashes what [`is_same`](Self::is_same) compares.
    pub(crate) fn hash_identity(&self, state: &mut impl std::hash::Hasher) {
        state.write_usize(Arc::as_ptr(&self.term_definitions) as usize);
        state.write_usize(self.previous_context.as_ref().map_or(0, |c| Arc::as_ptr(c) as usize));
        state.write_u8(self.default_base_direction.map_or(0, |direction| direction as u8 + 1));
        for text in self.defaults() {
            state.write_usize(address(text));
        }
    }

    /// The number of defined terms.
    pub fn term_count(&self) -> usize {
        self.term_definitions.len()
    }

    /// True iff the context contains any protected term definition (used by the null-context
    /// nullification guard, §4.1.2 step 5.1.1).
    pub(crate) fn has_protected_terms(&self) -> bool {
        self.term_definitions.iter().any(|(_, def)| def.is_protected())
    }

    /// Mutable access to the term-definition map, copy-on-write (sq-hmd7l.42).
    ///
    /// The map sits behind an `Arc` so [`Clone`] is O(1); this copies the map, but not its
    /// definitions, iff it is currently shared with another active context (`Arc::make_mut`),
    /// so a burst of Create Term Definition inserts into one context pays at most one copy.
    pub(crate) fn term_definitions_mut(&mut self) -> &mut TermTable {
        let table = Arc::make_mut(&mut self.term_definitions);
        table.held = OnceLock::new();
        table
    }
}

/// The address of a shared text, or 0 if there is none.
pub(crate) fn address(text: Option<&Arc<str>>) -> usize {
    text.map_or(0, |text| Arc::as_ptr(text).addr())
}

/// The set of JSON-LD 1.1 keywords recognised by the processing algorithms.
///
/// sq-oy1f.29 — the Framing keywords (`@default`, `@embed`, `@explicit`,
/// `@omitDefault`, `@preserve`, `@requireAll`) ARE keywords of the grammar
/// (json-ld11-framing "Syntax Tokens and Keywords"). Without them here, Expansion
/// step 13.3 dropped them as free terms before the `frameExpansion` keyword arm
/// could retain them, so expanded frames lost their flags.
pub(crate) const KEYWORDS: &[&str] = &[
    "@base",
    "@container",
    "@context",
    "@default",
    "@direction",
    "@embed",
    "@explicit",
    "@graph",
    "@id",
    "@import",
    "@included",
    "@index",
    "@json",
    "@language",
    "@list",
    "@nest",
    "@none",
    "@omitDefault",
    "@prefix",
    "@preserve",
    "@propagate",
    "@protected",
    "@requireAll",
    "@reverse",
    "@set",
    "@type",
    "@value",
    "@version",
    "@vocab",
];

/// True iff `s` is one of the recognised JSON-LD 1.1 [`KEYWORDS`].
pub(crate) fn is_keyword(s: &str) -> bool {
    s.starts_with('@') && KEYWORDS.contains(&s)
}

/// True iff `s` has the *form* of a keyword — `@` followed by one or more ASCII letters
/// and nothing else — regardless of whether it is a recognised keyword. A token with this
/// form that is **not** a recognised keyword is silently ignored (not treated as an IRI).
pub(crate) fn has_keyword_form(s: &str) -> bool {
    match s.strip_prefix('@') {
        Some(rest) => !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphabetic()),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_roundtrips() {
        assert_eq!(Direction::Ltr.as_str(), "ltr");
        assert_eq!(Direction::Rtl.as_str(), "rtl");
        assert_eq!(Direction::parse("ltr"), Some(Direction::Ltr));
        assert_eq!(Direction::parse("rtl"), Some(Direction::Rtl));
        assert_eq!(Direction::parse("upside-down"), None);
    }

    #[test]
    fn terms_compare_by_name_alone() {
        let term = |name: &str, prefix| Term(Arc::new((name.to_string(), TermDefinition { prefix, ..Default::default() }, None)));
        assert_eq!(term("a", true), term("a", false));
        assert_ne!(term("a", true), term("b", true));
        assert_eq!(term("a", true).partial_cmp(&term("b", false)), Some(Ordering::Less));
    }

    #[test]
    fn override_is_set_discriminates() {
        assert!(!Override::<String>::Unset.is_set());
        assert!(Override::<String>::Null.is_set());
        assert!(Override::Set("en".to_string()).is_set());
        assert_eq!(Override::<String>::default(), Override::Unset);
    }

    #[test]
    fn new_active_context_sets_base_and_is_empty() {
        let ac = ActiveContext::new(Some("http://example.org/"));
        assert_eq!(ac.base_iri(), Some("http://example.org/"));
        assert_eq!(ac.vocabulary_mapping(), None);
        assert_eq!(ac.default_language(), None);
        assert_eq!(ac.default_base_direction(), None);
        assert_eq!(ac.term_count(), 0);
        assert!(!ac.has_term("x"));
        assert_eq!(ac.term_definition("x"), None);

        let none = ActiveContext::new(None);
        assert_eq!(none.base_iri(), None);
    }

    #[test]
    fn term_definition_accessors_expose_the_fields() {
        let def = TermDefinition {
            iri: Some("http://example.org/name".to_string()),
            reverse: true,
            type_mapping: Some("@id".to_string()),
            language: Override::Set("en".to_string()),
            direction: Override::Null,
            index: Some("http://example.org/idx".to_string()),
            container: vec!["@set".to_string()],
            nest: Some("@nest".to_string()),
            context: Some(Arc::new(ScopedContext::new(Json::obj()))),
            base_url: Some("http://example.org/".into()),
            prefix: true,
            protected: true,
        };
        assert_eq!(def.iri(), Some("http://example.org/name"));
        assert!(def.is_reverse());
        assert_eq!(def.type_mapping(), Some("@id"));
        assert_eq!(def.language(), &Override::Set("en".to_string()));
        assert_eq!(def.direction(), &Override::Null);
        assert_eq!(def.index(), Some("http://example.org/idx"));
        assert_eq!(def.container(), &["@set".to_string()]);
        assert_eq!(def.nest(), Some("@nest"));
        assert_eq!(def.context(), Some(&Json::obj()));
        assert!(def.is_prefix());
        assert!(def.is_protected());
    }

    #[test]
    fn same_except_protected_ignores_only_the_protected_flag() {
        let base = TermDefinition {
            iri: Some("http://example.org/a".to_string()),
            ..Default::default()
        };
        let protected = TermDefinition {
            protected: true,
            ..base.clone()
        };
        assert!(base.same_except_protected(&protected));
        let different = TermDefinition {
            iri: Some("http://example.org/b".to_string()),
            ..base.clone()
        };
        assert!(!base.same_except_protected(&different));
        let scoped = TermDefinition {
            context: Some(Arc::new(ScopedContext::new(Json::obj()))),
            ..base.clone()
        };
        assert!(!base.same_except_protected(&scoped));
        assert!(!scoped.same_except_protected(&base));
        assert!(scoped.same_except_protected(&scoped));
    }

    /// The limits on memory and work rest on these sums.
    #[test]
    fn a_context_counts_all_its_text() {
        let text = |bytes: usize| "x".repeat(bytes);
        let definition = TermDefinition {
            iri: Some(text(1)),
            type_mapping: Some(text(20)),
            index: Some(text(300)),
            nest: Some(text(4_000)),
            language: Override::Set(text(50_000)),
            ..Default::default()
        };
        assert_eq!(definition.text_len(), 321);
        assert_eq!(definition.held(), 54_321);
        let scoped = ScopedContext::new(Json::Str(text(600_000)));
        let context = scoped.held();
        assert!(context >= 600_000);
        let with_context = TermDefinition { context: Some(Arc::new(scoped)), ..definition.clone() };
        assert_eq!(definition_held("term", &with_context), 512 + 4 + 54_321 + context);

        // Definitions of one context share their base URL.
        let mut table = TermTable::default();
        let (one, two): (Arc<str>, Arc<str>) = (text(1_000).into(), text(20_000).into());
        for (term, url) in [("a", &one), ("b", &one), ("c", &one), ("d", &two)] {
            let definition = TermDefinition { base_url: Some(url.clone()), ..Default::default() };
            table.insert(term, definition).expect("no limit");
        }
        table.insert("e", TermDefinition::default()).expect("no limit");
        assert_eq!(table.held(), 5 * 513 + 21_000);

        let mut context = ActiveContext::new(Some(&text(10)));
        assert_eq!((context.size(), context.iris_size()), (20, 10));
        context.vocabulary_mapping = Some(text(300).into());
        assert_eq!((context.size(), context.iris_size()), (320, 310));
        context.default_language = Some(text(4_000).into());
        assert_eq!((context.size(), context.iris_size()), (4_320, 310));
        context.term_definitions_mut().insert("ab", definition).expect("no limit");
        assert_eq!((context.size(), context.iris_size()), (4_322 + 54_321, 310));
    }

    #[test]
    fn a_context_has_a_limited_number_of_previous_ones() {
        let mut previous = ActiveContext::new(None);
        previous.previous_count = MAX_PREVIOUS_CONTEXTS - 1;
        let mut last = ActiveContext::new(None);
        last.set_previous(previous).expect("the last one allowed");
        assert_eq!(last.previous_count, MAX_PREVIOUS_CONTEXTS);
        assert!(ActiveContext::new(None).set_previous(last).is_err());
    }

    #[test]
    fn contexts_that_differ_have_different_hashes() {
        use std::hash::Hasher;
        let hash = |context: &ActiveContext| {
            let mut hasher = std::hash::DefaultHasher::new();
            context.hash_identity(&mut hasher);
            hasher.finish()
        };
        let context = ActiveContext::new(None);
        assert_eq!(hash(&context), hash(&context.clone()));
        let mut others = vec![hash(&context)];
        for direction in [Direction::Ltr, Direction::Rtl] {
            others.push(hash(&ActiveContext { default_base_direction: Some(direction), ..context.clone() }));
        }
        others.push(hash(&ActiveContext { default_language: Some("en".into()), ..context.clone() }));
        others.push(hash(&ActiveContext { previous_context: Some(Arc::new(context.clone())), ..context.clone() }));
        others.push(hash(&ActiveContext::new(None)));
        let count = others.len();
        others.sort_unstable();
        others.dedup();
        assert_eq!(others.len(), count);
    }

    #[test]
    fn keyword_predicates() {
        assert!(is_keyword("@id"));
        assert!(is_keyword("@vocab"));
        assert!(!is_keyword("@id2"));
        assert!(!is_keyword("id"));

        assert!(has_keyword_form("@id"));
        assert!(has_keyword_form("@notakeyword"));
        assert!(!has_keyword_form("@id2")); // digit breaks the ALPHA-only form
        assert!(!has_keyword_form("@"));
        assert!(!has_keyword_form("foo"));
    }

    /// (sq-hmd7l.42) The COW contract behind the O(1) clone: a clone SHARES the
    /// term-definition map (no deep copy — this is the perf fix), and a subsequent
    /// mutation of either side copies-on-write instead of aliasing through to the other.
    #[test]
    fn clone_shares_term_definitions_and_mutation_does_not_alias() {
        let mut original = ActiveContext::new(None);
        original.term_definitions_mut().insert(
            "a",
            TermDefinition {
                iri: Some("http://example.org/a".to_string()),
                ..Default::default()
            },
        ).unwrap();

        let mut cloned = original.clone();
        // The clone shares the map (O(1) clone), it does not deep-copy it.
        assert!(Arc::ptr_eq(&original.term_definitions, &cloned.term_definitions));

        // Mutating the clone copies-on-write: the original keeps its view.
        cloned.term_definitions_mut().insert(
            "b",
            TermDefinition {
                iri: Some("http://example.org/b".to_string()),
                ..Default::default()
            },
        ).unwrap();
        assert!(!Arc::ptr_eq(&original.term_definitions, &cloned.term_definitions));
        assert!(cloned.has_term("b"));
        assert!(!original.has_term("b"), "mutating a clone must not alias into the original");
        assert!(original.has_term("a") && cloned.has_term("a"));

        // Removal through the mutable accessor is COW-isolated too.
        cloned.term_definitions_mut().remove_protected("a");
        assert!(!cloned.has_term("a"));
        assert!(original.has_term("a"));
    }

    #[test]
    fn has_protected_terms_detects_a_protected_definition() {
        let mut ac = ActiveContext::new(None);
        ac.term_definitions_mut().insert(
            "a",
            TermDefinition {
                protected: true,
                ..Default::default()
            },
        ).unwrap();
        assert!(ac.has_protected_terms());
        let mut plain = ActiveContext::new(None);
        plain
            .term_definitions_mut()
            .insert("b", TermDefinition::default()).unwrap();
        // A defined term with a null IRI mapping is retained but is not protected.
        plain.term_definitions_mut().insert(
            "c",
            TermDefinition {
                iri: None,
                ..Default::default()
            },
        ).unwrap();
        assert!(!plain.has_protected_terms());
    }
}
