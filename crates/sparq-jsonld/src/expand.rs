//! Expansion Algorithm + Value Expansion (JSON-LD 1.1 API §5.1, §5.3).
//!
//! (sq-oy1f.25) Expansion is the pipeline's central hinge: it turns a compact
//! JSON-LD document into the canonical **expanded** form every other output projects from
//! (compaction, flattening, framing, and `toRdf`). This module implements the document-level
//! **Expansion Algorithm** (§5.1.2) and **Value Expansion** (§5.3.2) over the `Json` AST,
//! consuming the Context Processing foundation (`context`) from bead `sq-oy1f.24`.
//!
//! The public entry is [`expand`]: it initialises an active context from the processing
//! options (`base`, `expandContext`), runs the recursive algorithm, and applies the API's
//! top-level post-processing (the `@graph`-only reduction, `null` → `[]`, array wrap) so the
//! result is always a JSON array of node objects (JSON-LD 1.1 API §5.1).
//!
//! Structures an RDF-first writer cannot recover — scoped (property/type) contexts, `@nest`,
//! `@index`/`@id`/`@type`/`@graph`/`@language` container maps, keyword aliases, `@reverse`,
//! `@included`, and `@json` literals — are all handled here (design record §1.1). Invalid
//! inputs raise the exact spec `JsonLdErrorCode`.
//!
//! `frameExpansion` mode is threaded through (the flag relaxes the drop/validation rules so a
//! frame document keeps its `@default`/empty patterns); the framing pipeline that consumes it
//! lands with bead `sq-oy1f.29`.
//!
//! Spec: <https://www.w3.org/TR/json-ld11-api/#expansion-algorithm>.

use crate::context::iri::{is_absolute_iri, is_blank_node};
use crate::context::memo::{Local, Memo, Mode};
use crate::context::{is_keyword, ActiveContext, Direction, Override, ScopedContext};
use crate::error::{JsonLdError, JsonLdErrorCode as E};
use crate::fx::FxMap;
use crate::json::{position, Json};
use crate::loader::DocumentLoader;
use crate::options::{JsonLdOptions, ProcessingMode};
use crate::to_rdf::limits;
use std::borrow::Cow;
use std::cell::LazyCell;
use std::ops::Deref;
use std::sync::Arc;

/// Environment threaded through the recursion.
struct Ctx<'a> {
    loader: &'a dyn DocumentLoader,
    options: &'a JsonLdOptions,
    /// The `ordered` option — sort map keys for deterministic output.
    ordered: bool,
    /// Only the document result can have its sole @graph unwrapped. @set
    /// passes its result through, whereas array items and @included do not.
    document_result: bool,
    /// The contexts applied so far.
    memo: &'a Memo,
}

impl Ctx<'_> {
    /// Applies a term's scoped context to `active`.
    fn scope(
        &self,
        active: &ActiveContext,
        (context, base_url): &Scoped,
        mode: Mode,
    ) -> Result<ActiveContext, JsonLdError> {
        let context = Local::Scoped(context);
        self.memo.apply(active, context, base_url.as_ref(), mode, self.loader, self.options)
    }

    fn nested(&self) -> Self {
        Self {
            document_result: false,
            ..*self
        }
    }
}

/// A term's scoped context and the base URL that it is processed with.
type Scoped = (Arc<ScopedContext>, Option<Arc<str>>);

/// The scoped context of `term`, if it is defined with one.
fn scoped(active: &ActiveContext, term: &str) -> Option<Scoped> {
    let definition = active.term_definition(term)?;
    Some((definition.context.clone()?, definition.base_url.clone()))
}

/// **Expansion** (JSON-LD 1.1 API §5.1). Expands `input` (an in-memory JSON-LD document)
/// against the processing `options` and returns the expanded document — always a JSON array
/// of node objects.
///
/// The active context is initialised from `options.base`; if `options.expand_context` is set
/// it is folded in first (JSON-LD 1.1 API §5.1 step 6). Remote `@context` / `@import`
/// references are dereferenced **only** through `loader`, which is deny-by-default
/// (`NoopLoader` refuses every fetch). Returns the first spec `JsonLdError` on invalid input.
///
/// (sq-oy1f.25)
pub fn expand(
    input: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Json, JsonLdError> {
    crate::context::budget::with_budget(|| expand_inner(input, options, loader))
}

fn expand_inner(
    input: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<Json, JsonLdError> {
    if let Json::Str(url) = input {
        if is_absolute_iri(url) {
            return expand_remote(url, options, loader).map(|(expanded, _)| expanded);
        }
    }
    expand_document(input, options, loader, None)
}

pub(crate) fn expand_remote(
    url: &str,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
) -> Result<(Json, String), JsonLdError> {
    let (document, remote) = crate::loader::load_parsed(url, options, loader)?;
    let expanded = expand_document(&document, options, loader, Some(&remote))?;
    Ok((expanded, remote.document_url))
}

/// Expands the items that `next` yields as those of one top-level array, or with a `context` as
/// those of the `@graph` in an object that has nothing else. Hands each result to `each` before
/// it asks for the next one. Such nodes need no top-level post-processing.
pub(crate) fn expand_items(
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
    context: Option<&Json>,
    mut next: impl FnMut() -> Result<Option<Json>, JsonLdError>,
    mut each: impl FnMut(Json) -> Result<(), JsonLdError>,
) -> Result<(), JsonLdError> {
    let mut active_context = initial_context(options, loader, None)?;
    let base = active_context.original_base_url.clone();
    let ctx = Ctx {
        loader,
        options,
        ordered: options.ordered,
        document_result: true,
        memo: &Memo::default(),
    };
    let _object = context.map(|_| crate::context::budget::nest()).transpose()?;
    if let Some(local) = context {
        let (local, mode) = (Local::Embedded(local), Mode::new(false, true));
        active_context = ctx.memo.apply(&active_context, local, base.as_ref(), mode, loader, options)?;
    }
    let _array = crate::context::budget::nest()?;
    while let Some(item) = next()? {
        let expanded = expand_element(
            &ctx.nested(),
            &active_context,
            context.map(|_| "@graph"),
            &item,
            base.as_ref(),
            options.frame_expansion,
            false,
        )?;
        drop(item);
        if let Some(expanded) = expanded {
            each(expanded)?;
        }
    }
    Ok(())
}

/// The active context that a document starts with.
fn initial_context(
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
    remote: Option<&crate::loader::RemoteDocument>,
) -> Result<ActiveContext, JsonLdError> {
    let document_url = remote
        .map(|d| d.document_url.as_str())
        .or(options.base.as_deref());
    // §5.1: initialise the active context from options.base.
    let mut active_context = ActiveContext::new(document_url);
    let html = remote
        .and_then(|d| d.content_type.as_deref())
        .is_some_and(|t| {
            ["text/html", "application/xhtml+xml"].iter().any(|media| {
                t.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case(media)
            })
        });
    if !html
        && options
            .base
            .as_deref()
            .is_some_and(|base| Some(base) != document_url)
    {
        active_context.base_iri = options.base.as_deref().map(Arc::from);
    }

    // §5.1 step 6: if expandContext is set, fold it in first. A map carrying an @context
    // entry contributes that entry's value.
    if let Some(ctx) = &options.expand_context {
        let local = ctx.get("@context").unwrap_or(ctx);
        active_context = active_context.process(local, document_url, loader, options)?;
    }
    if let Some(url) = remote.and_then(|d| d.context_url.as_ref()) {
        active_context =
            active_context.process(&Json::Str(url.clone()), Some(url), loader, options)?;
    }
    Ok(active_context)
}

fn expand_document(
    input: &Json,
    options: &JsonLdOptions,
    loader: &dyn DocumentLoader,
    remote: Option<&crate::loader::RemoteDocument>,
) -> Result<Json, JsonLdError> {
    let active_context = initial_context(options, loader, remote)?;
    let document_url = active_context.original_base_url.clone();
    let ctx = Ctx {
        loader,
        options,
        ordered: options.ordered,
        document_result: true,
        memo: &Memo::default(),
    };
    let expanded = expand_element(
        &ctx,
        &active_context,
        None,
        input,
        document_url.as_ref(),
        options.frame_expansion,
        false,
    )?;

    // §5.1 top-level post-processing.
    let mut result = expanded.unwrap_or_else(|| Json::Arr(Vec::new()));
    if let Json::Obj(members) = &mut result {
        if members.len() == 1 && members[0].0 == "@graph" {
            result = members.swap_remove(0).1;
        }
    }
    if !matches!(result, Json::Arr(_)) {
        result = Json::Arr(vec![result]);
    }
    Ok(result)
}

/// The recursive **Expansion Algorithm** (JSON-LD 1.1 API §5.1.2). Returns `None` for a JSON
/// `null` (a dropped value), otherwise the expanded `Json`.
#[allow(clippy::too_many_arguments)]
fn expand_element(
    ctx: &Ctx<'_>,
    active_context: &ActiveContext,
    active_property: Option<&str>,
    element: &Json,
    base_url: Option<&Arc<str>>,
    frame_expansion: bool,
    from_map: bool,
) -> Result<Option<Json>, JsonLdError> {
    // A scalar ends the walk, so it is not a level. The depth limits count arrays and objects.
    let nested = matches!(element, Json::Arr(_) | Json::Obj(_));
    let _nested = nested.then(crate::context::budget::nest).transpose()?;
    crate::context::budget::check()?;
    // step 1: null expands to null.
    if element.is_null() {
        return Ok(None);
    }
    // step 2: @default active property forces non-frame semantics for this element.
    let frame_expansion = active_property != Some("@default") && frame_expansion;
    // step 3: a property-scoped context (the local @context on active property's definition).
    let prop_scoped = active_property.and_then(|ap| scoped(active_context, ap));

    match element {
        // step 5: an array expands element-wise.
        Json::Arr(items) => {
            let container = container_of(active_context, active_property);
            let mut result = Vec::new();
            for item in items {
                let expanded = expand_element(
                    &ctx.nested(),
                    active_context,
                    active_property,
                    item,
                    base_url,
                    frame_expansion,
                    from_map,
                )?;
                // step 5.2.2: a @list container over a nested array becomes a list object.
                let expanded = match expanded {
                    Some(Json::Arr(inner)) if container.iter().any(|c| c == "@list") => {
                        Some(wrap_container("@list", Json::Arr(inner))?)
                    }
                    other => other,
                };
                // step 5.2.3: flatten arrays, drop nulls.
                match expanded {
                    Some(Json::Arr(inner)) => result.extend(inner),
                    Some(v) => result.push(v),
                    None => {}
                }
            }
            Ok(Some(Json::Arr(result)))
        }
        // step 6: a map is the substantive case.
        Json::Obj(_) => expand_map(
            ctx,
            active_context,
            active_property,
            element,
            base_url,
            frame_expansion,
            from_map,
            prop_scoped,
        ),
        // step 4: a scalar.
        _ => {
            // step 4.1: a scalar with no property (or under @graph) is dropped.
            if active_property.is_none() || active_property == Some("@graph") {
                return Ok(None);
            }
            // step 4.2: apply a property-scoped context, if any. It may redefine protected
            // terms, as in step 8. The text says so only there, but other processors allow
            // it in both places, and compaction writes such documents.
            let processed;
            let ac = if let Some(scope) = &prop_scoped {
                processed = ctx.scope(active_context, scope, Mode::new(true, true))?;
                &processed
            } else {
                active_context
            };
            // step 4.3: value expansion.
            let value = expand_value(ac, active_property.unwrap(), element);
            limits::materialize_value(&value)?;
            Ok(Some(value))
        }
    }
}

/// Expansion of a map element (JSON-LD 1.1 API §5.1.2 steps 6–20).
#[allow(clippy::too_many_arguments)]
fn expand_map(
    ctx: &Ctx<'_>,
    active_context: &ActiveContext,
    active_property: Option<&str>,
    element: &Json,
    base_url: Option<&Arc<str>>,
    frame_expansion: bool,
    from_map: bool,
    prop_scoped: Option<Scoped>,
) -> Result<Option<Json>, JsonLdError> {
    // Most objects bring no context of their own, so the active context is borrowed until a
    // step replaces it.
    let mut context = Cow::Borrowed(active_context);

    // step 7: revert a non-propagated (type-scoped) context when descending into a new node
    // object that is neither a value object nor a bare node reference.
    if let (Some(previous), false) = (&active_context.previous_context, from_map) {
        let has_value = has_key_expanding_to(active_context, element, "@value");
        let single_id = matches!(element, Json::Obj(m) if m.len() == 1)
            && has_key_expanding_to(active_context, element, "@id");
        if !has_value && !single_id {
            context = Cow::Borrowed(previous);
        }
    }

    // step 8: apply a property-scoped context (override protected — it was already validated
    // at definition time, so it may legally redefine a protected term).
    if let Some(scope) = &prop_scoped {
        context = Cow::Owned(ctx.scope(&context, scope, Mode::new(true, true))?);
    }

    // step 9: a local @context on the element.
    if let Some(local) = element.get("@context") {
        let (local, mode) = (Local::Embedded(local), Mode::new(false, true));
        let applied = ctx.memo.apply(&context, local, base_url, mode, ctx.loader, ctx.options)?;
        context = Cow::Owned(applied);
    }

    // step 10: @type values expand against the context before any type-scoped one.
    let type_scoped_context = &*context;

    // step 11: apply type-scoped contexts (propagate: false).
    let mut scoped_context: Option<ActiveContext> = None;
    let mut types = members_expanding_to(type_scoped_context, element, "@type");
    if types.iter().any(|&(_, value)| {
        type_names(value).any(|term| {
            type_scoped_context
                .term_definition(term)
                .is_some_and(|td| td.context().is_some())
        })
    }) {
        // A scoped context can also change which of the remaining keys are types.
        for (key, value) in sorted_obj(element, true) {
            if !scoped_context.as_ref().unwrap_or(type_scoped_context).key_is(key, "@type") {
                continue;
            }
            let mut terms: Vec<&str> = type_names(value).collect();
            terms.sort_unstable();
            for term in terms {
                let Some(scope) = scoped(type_scoped_context, term) else {
                    continue;
                };
                let active = scoped_context.as_ref().unwrap_or(type_scoped_context);
                scoped_context = Some(ctx.scope(active, &scope, Mode::new(false, false))?);
            }
        }
        types = members_expanding_to(
            scoped_context.as_ref().unwrap_or(type_scoped_context),
            element,
            "@type",
        );
    }
    let active_context = scoped_context.as_ref().unwrap_or(type_scoped_context);
    if let Json::Obj(members) = element {
        crate::context::budget::charge_text(active_context.iris_size(), members.len() + 1)?;
    }

    // step 12: input type — the @json detection for a sibling @value entry, from the last
    // value of the first type entry.
    let input_type = types.first().and_then(|&(_, value)| match value {
        Json::Arr(a) => a.last().and_then(Json::as_str),
        other => other.as_str(),
    });
    let input_is_json = input_type.is_some_and(|t| active_context.key_is(t, "@json"));

    let mut result: Vec<(String, Json)> = Vec::new();
    let floating = free_floating(active_property, frame_expansion);
    let mut node_fields = NodeFields {
        charged: 0,
        drop_reference: floating,
        reduce_graph: ctx.document_result,
        skip: !limits::active()
            || (floating && has_key_expanding_to(active_context, element, "@value")),
        explicit_reverse: false,
        positions: FxMap::default(),
        reverse: FxMap::default(),
    };

    // steps 13 + 14: process every entry (recursing through @nest keys).
    expand_object(
        ctx,
        active_context,
        type_scoped_context,
        active_property,
        element,
        base_url,
        frame_expansion,
        input_is_json,
        &mut result,
        &mut node_fields,
    )?;

    // steps 15–20: value/list/set/node cleanup.
    cleanup(result, active_property, frame_expansion)
}

/// Processes each entry of a map into `result` (JSON-LD 1.1 API §5.1.2 step 13), deferring
/// `@nest` keys and recursing into them (step 14).
#[allow(clippy::too_many_arguments)]
fn expand_object(
    ctx: &Ctx<'_>,
    active_context: &ActiveContext,
    type_scoped_context: &ActiveContext,
    active_property: Option<&str>,
    element: &Json,
    base_url: Option<&Arc<str>>,
    frame_expansion: bool,
    input_is_json: bool,
    result: &mut Vec<(String, Json)>,
    node_fields: &mut NodeFields,
) -> Result<(), JsonLdError> {
    let mut nests = Vec::new();
    let nested = ctx.nested();
    // Cleanup drops free-floating and null value objects. Check the input so that an @type
    // before an alias of @value works too.
    let dropped = LazyCell::new(|| {
        limits::active()
            && matches!(element, Json::Obj(entries) if entries.iter().any(|(k, v)| {
                (free_floating(active_property, frame_expansion)
                    || (!input_is_json && v.is_null()))
                    && active_context.key_is(k, "@value")
            }))
    });
    for (key, value) in sorted_obj(element, ctx.ordered) {
        // A null value expands no element, which would check this.
        crate::context::budget::check()?;
        // step 13.1: @context was already consumed.
        if key == "@context" {
            continue;
        }
        // step 13.2: expand the key.
        let Some(expanded_property) = active_context.expand_key(key) else {
            continue;
        };
        // step 13.3: drop a key that is neither an IRI (contains ':') nor a keyword.
        if !expanded_property.contains(':') && !is_keyword(&expanded_property) {
            continue;
        }

        if is_keyword(&expanded_property) {
            // step 13.4: @nest defers to step 14 (needs the ORIGINAL key).
            if expanded_property == "@nest" {
                nests.push((key, value));
                continue;
            }
            // step 13.4.1: no keyword may appear as a reverse property map entry.
            if active_property == Some("@reverse") {
                return Err(JsonLdError::new(E::InvalidReversePropertyMap));
            }
            // JSON-LD 1.0 has neither keyword.
            let legacy = ctx.options.processing_mode == ProcessingMode::JsonLd10;
            if legacy && matches!(&*expanded_property, "@included" | "@direction") {
                continue;
            }
            // step 13.4.2: colliding keywords (except the mergeable @included / @type). A
            // @reverse map collides with another one only, not with entries of reverse terms, or
            // the order of the members would decide.
            let collides = match &*expanded_property {
                "@included" => false,
                "@type" if !legacy => false,
                "@reverse" => std::mem::replace(&mut node_fields.explicit_reverse, true),
                keyword => obj_get(result, keyword).is_some(),
            };
            if collides {
                return Err(JsonLdError::new(E::CollidingKeywords));
            }
            let value_ctx = if expanded_property == "@set" {
                ctx
            } else {
                &nested
            };
            expand_keyword(
                value_ctx,
                active_context,
                type_scoped_context,
                active_property,
                &expanded_property,
                &dropped,
                value,
                base_url,
                frame_expansion,
                input_is_json,
                result,
                node_fields,
            )?;
            node_fields.charge(result)?;
            continue;
        }

        // step 13.5+: `expanded_property` is a real property IRI.
        let container = container_of(active_context, Some(key));
        let expanded_value = expand_property_value(
            &nested,
            active_context,
            key,
            value,
            base_url,
            frame_expansion,
            container,
        )?;

        // step 13.9: drop a null expansion.
        let Some(mut expanded_value) = expanded_value else {
            continue;
        };

        // step 13.10: a @list container wraps a non-list into a list object.
        if container.iter().any(|c| c == "@list") && !expanded_value.is_list_object() {
            expanded_value = wrap_container("@list", expanded_value)?;
        }
        // step 13.11: a bare @graph container wraps each value into a graph object.
        if container.iter().any(|c| c == "@graph")
            && !container.iter().any(|c| c == "@id")
            && !container.iter().any(|c| c == "@index")
        {
            let wrapped = as_array(expanded_value)
                .into_iter()
                .map(|v| wrap_container("@graph", v))
                .collect::<Result<_, _>>()?;
            expanded_value = Json::Arr(wrapped);
        }

        // step 13.12/13.13: reverse property vs. forward property.
        let is_reverse = active_context
            .term_definition(key)
            .is_some_and(|td| td.is_reverse());
        if is_reverse {
            for item in as_array(expanded_value) {
                if item.is_value_object() || item.is_list_object() {
                    return Err(JsonLdError::new(E::InvalidReversePropertyValue));
                }
                // A double reverse merges into the parent's forward properties.
                let charged = active_property != Some("@reverse");
                node_fields.add_reverse(result, &expanded_property, item, charged)?;
            }
        } else {
            // step 13.14 (JSON-LD 1.1 API): the forward-property add ALWAYS uses
            // `asArray = true` (the reference `_addValue(..., propertyIsArray
            // true)`), so an EMPTY expanded value still materialises the property
            // as an empty array rather than being dropped. Only a `null` (`None`)
            // expansion is dropped, and that already `continue`d above. This is
            // what retains empty `@set`/`@list`/plain-array properties normatively
            // (W3C expand/0004, 0014, 0015, 0016).
            // An explicit reverse map transfers only nonempty arrays.
            let empty = matches!(&expanded_value, Json::Arr(items) if items.is_empty());
            if active_property != Some("@reverse") || !empty {
                node_fields.add(result, expanded_property, expanded_value)?;
            }
        }
        node_fields.charge(result)?;
    }

    // step 14: process deferred @nest keys into the same result.
    for (nest_key, value) in nests {
        // sq-oy1f.45 — §5.1.2 step 14: apply any property-scoped context
        // declared on the @nest-aliased term (tc037/tc038).  The context is applied with
        // override_protected = true and propagate = true so that term definitions from the
        // nest's scoped context remain visible when descending into child node objects
        // (e.g. the `agent → @nest` alias in tc038 must be visible inside `aut`'s value).
        let nest_processed;
        let nest_active: &ActiveContext = if let Some(scope) = scoped(active_context, nest_key) {
            nest_processed = ctx.scope(active_context, &scope, Mode::new(true, true))?;
            &nest_processed
        } else {
            active_context
        };
        for nv in items(value) {
            if !matches!(nv, Json::Obj(_)) || has_key_expanding_to(active_context, nv, "@value") {
                return Err(JsonLdError::new(E::InvalidNestValue));
            }
            expand_object(
                ctx,
                nest_active,
                type_scoped_context,
                active_property,
                nv,
                base_url,
                frame_expansion,
                input_is_json,
                result,
                node_fields,
            )?;
        }
    }
    Ok(())
}

/// Handles a single keyword entry (JSON-LD 1.1 API §5.1.2 step 13.4).
#[allow(clippy::too_many_arguments)]
fn expand_keyword(
    ctx: &Ctx<'_>,
    active_context: &ActiveContext,
    type_scoped_context: &ActiveContext,
    active_property: Option<&str>,
    expanded_property: &str,
    dropped: &dyn Deref<Target = bool>,
    value: &Json,
    base_url: Option<&Arc<str>>,
    frame_expansion: bool,
    input_is_json: bool,
    result: &mut Vec<(String, Json)>,
    node_fields: &mut NodeFields,
) -> Result<(), JsonLdError> {
    match expanded_property {
        "@id" => match value {
            Json::Str(s) => {
                // sq-oy1f.45 — §5.1.2 step 13.4.1: "set result[@id] to the
                // result of IRI expanding value" — the spec always stores the result,
                // including null (a keyword-form string that is not a recognised keyword
                // expands to null per §5.2 step 2).  W3C expand/0122 expects
                // `{"@id": null}` for `@ignoreMe`, not an empty node object `{}`.
                match active_context.expand_iri(s, true, false) {
                    Some(iri) => set_obj(result, "@id", Json::Str(iri)),
                    None => set_obj(result, "@id", Json::null()),
                }
            }
            Json::Arr(items) if frame_expansion => {
                let mut ids = Vec::new();
                for it in items {
                    match it {
                        // The wildcard `{}` stays a pattern (json-ld11-framing §4.1).
                        Json::Obj(m) if m.is_empty() => ids.push(Json::obj()),
                        Json::Str(s) => {
                            if let Some(iri) = active_context.expand_iri(s, true, false) {
                                ids.push(Json::Str(iri));
                            }
                        }
                        _ => return Err(JsonLdError::new(E::InvalidIdValue)),
                    }
                }
                set_obj(result, "@id", Json::Arr(ids));
            }
            Json::Obj(m) if frame_expansion && m.is_empty() => {
                set_obj(result, "@id", Json::Arr(vec![Json::obj()]));
            }
            _ => return Err(JsonLdError::new(E::InvalidIdValue)),
        },
        "@type" => {
            // sq-oy1f.29 — frameExpansion keeps the framing @type PATTERN
            // shapes: the wildcard `{}`, the match-none `[]`, and the default map
            // `{"@default": …}` (json-ld11-framing §2.1/§2.3). Dropping them turned a
            // constrained frame into the match-everything frame.
            match value {
                Json::Obj(m) if frame_expansion && m.is_empty() => {
                    set_obj(result, "@type", Json::Arr(vec![Json::obj()]));
                }
                Json::Obj(m)
                    if frame_expansion && m.len() == 1 && m[0].0 == "@default" =>
                {
                    let defaults: Vec<Json> = as_array(m[0].1.clone())
                        .iter()
                        .filter_map(|t| {
                            t.as_str()
                                .and_then(|s| type_scoped_context.expand_iri(s, true, true))
                                .map(Json::Str)
                        })
                        .collect();
                    set_obj(
                        result,
                        "@type",
                        Json::Arr(vec![Json::Obj(vec![(
                            "@default".to_string(),
                            Json::Arr(defaults),
                        )])]),
                    );
                }
                Json::Arr(items) if frame_expansion && items.is_empty() => {
                    set_obj(result, "@type", Json::Arr(Vec::new()));
                }
                Json::Arr(items)
                    if frame_expansion
                        && items.len() == 1
                        && matches!(&items[0], Json::Obj(m) if m.is_empty()) =>
                {
                    set_obj(result, "@type", Json::Arr(vec![Json::obj()]));
                }
                _ => {
                    // step 13.4.4: @type expands against the type-scoped context
                    // (vocab + relative).
                    let dropped = **dropped;
                    for t in type_values(value, frame_expansion)? {
                        // Validation still needs to distinguish a single @json
                        // type from multiple types. Further IRIs would be discarded.
                        if dropped
                            && matches!(obj_get(result, "@type"), Some(Json::Arr(a)) if a.len() > 1)
                        {
                            break;
                        }
                        if let Some(iri) = type_scoped_context.expand_iri(&t, true, true) {
                            if !dropped {
                                limits::materialize(iri.len())?;
                            }
                            node_fields.push(result, "@type", Json::Str(iri));
                        }
                    }
                }
            }
        }
        "@graph" => {
            let expanded = expand_element(
                ctx,
                active_context,
                Some("@graph"),
                value,
                base_url,
                frame_expansion,
                false,
            )?;
            let arr = array_of(expanded.unwrap_or_else(|| Json::Arr(Vec::new())));
            set_obj(result, "@graph", arr);
        }
        "@included" => {
            let expanded = expand_element(
                ctx,
                active_context,
                None,
                value,
                base_url,
                frame_expansion,
                false,
            )?;
            // §5.1.2 step 13.4.13: "ensuring that the result is an array", then EVERY
            // element must be a node object. A DROPPED expansion (`None` — a free-floating
            // scalar, value object, or list object under the null active property) is not
            // an empty array: arrayifying null yields a one-element array whose element is
            // not a node object, so it is an `invalid @included value`. Collapsing it to
            // `[]` instead would vacuously accept `@included: "string"` / `{"@value": …}` /
            // `{"@list": […]}` (W3C expand/in07, in08, in09), which the suite requires to
            // raise. Matches jsonld.js (`_asArray(null)` → `[null]`, `_isSubject(null)`
            // false) and pyld.
            let items = match expanded {
                Some(j) => as_array(j),
                None => vec![Json::null()],
            };
            for item in &items {
                if !is_node_object(item) {
                    return Err(JsonLdError::new(E::InvalidIncludedValue));
                }
            }
            // Without items the entry stays too, and keeps its node.
            if items.is_empty() && obj_get(result, "@included").is_none() {
                set_obj(result, "@included", Json::Arr(items));
                return Ok(());
            }
            for item in items {
                node_fields.push(result, "@included", item);
            }
        }
        "@value" => {
            // step 13.4.7: a @json-typed node keeps its value verbatim.
            if input_is_json {
                if ctx.options.processing_mode == ProcessingMode::JsonLd10 {
                    return Err(JsonLdError::new(E::InvalidValueObjectValue));
                }
                set_obj(result, "@value", value.clone());
            } else if value.is_null() {
                set_obj(result, "@value", Json::null());
            } else if value.is_scalar()
                || (frame_expansion && matches!(value, Json::Arr(_) | Json::Obj(_)))
            {
                set_obj(result, "@value", value.clone());
            } else {
                return Err(JsonLdError::new(E::InvalidValueObjectValue));
            }
        }
        "@language" => match value {
            // sq-oy1f.29 — language tags are normalised to lower case
            // (§5.1.2 step 13.4.6 "Processors MAY normalize language tags to lower
            // case"; the reference processors and the framing suite do).
            Json::Str(s) => set_obj(result, "@language", Json::Str(s.to_lowercase())),
            Json::Arr(items) if frame_expansion => {
                let lowered: Vec<Json> = items
                    .iter()
                    .map(|i| match i {
                        Json::Str(s) => Json::Str(s.to_lowercase()),
                        other => other.clone(),
                    })
                    .collect();
                set_obj(result, "@language", Json::Arr(lowered));
            }
            // sq-oy1f.29 — frameExpansion also admits the wildcard `{}`
            // language pattern (framing value patterns, json-ld11-framing §2.2).
            Json::Obj(m) if frame_expansion && m.is_empty() => {
                set_obj(result, "@language", value.clone());
            }
            _ => return Err(JsonLdError::new(E::InvalidLanguageTaggedString)),
        },
        "@direction" => match value {
            Json::Str(s) if Direction::parse(s).is_some() => {
                set_obj(result, "@direction", value.clone());
            }
            Json::Arr(_) if frame_expansion => set_obj(result, "@direction", value.clone()),
            _ => return Err(JsonLdError::new(E::InvalidBaseDirection)),
        },
        "@index" => match value {
            Json::Str(_) => set_obj(result, "@index", value.clone()),
            _ => return Err(JsonLdError::new(E::InvalidIndexValue)),
        },
        "@list" => {
            // step 13.4.11: a list with no property (or under @graph) is dropped.
            if active_property.is_none() || active_property == Some("@graph") {
                return Ok(());
            }
            let expanded = expand_element(
                ctx,
                active_context,
                active_property,
                value,
                base_url,
                frame_expansion,
                false,
            )?;
            let arr = array_of(expanded.unwrap_or_else(|| Json::Arr(Vec::new())));
            set_obj(result, "@list", arr);
        }
        "@set" => {
            let expanded = expand_element(
                ctx,
                active_context,
                active_property,
                value,
                base_url,
                frame_expansion,
                false,
            )?;
            if let Some(v) = expanded {
                set_obj(result, "@set", v);
            }
        }
        "@reverse" => {
            let Json::Obj(_) = value else {
                return Err(JsonLdError::new(E::InvalidReverseValue));
            };
            let expanded = expand_element(
                ctx,
                active_context,
                Some("@reverse"),
                value,
                base_url,
                frame_expansion,
                false,
            )?;
            if let Some(Json::Obj(members)) = expanded {
                for (prop, items) in members {
                    if prop == "@reverse" {
                        // A double reverse folds back into forward properties.
                        if let Json::Obj(rev) = items {
                            for (p, its) in rev {
                                for it in as_array(its) {
                                    node_fields.add(result, Cow::Borrowed(&p), it)?;
                                }
                            }
                        }
                    } else {
                        for it in as_array(items) {
                            if it.is_value_object() || it.is_list_object() {
                                return Err(JsonLdError::new(E::InvalidReversePropertyValue));
                            }
                            node_fields.add_reverse(result, &prop, it, false)?;
                        }
                    }
                }
            }
        }
        // Framing keywords (frameExpansion mode); the framing pipeline (sq-oy1f.29) consumes
        // these. Outside frameExpansion they are dropped.
        "@default" | "@embed" | "@explicit" | "@omitDefault" | "@requireAll" if frame_expansion => {
            let expanded = expand_element(
                ctx,
                active_context,
                Some(expanded_property),
                value,
                base_url,
                frame_expansion,
                false,
            )?;
            if let Some(v) = expanded {
                set_obj(result, expanded_property, array_of(v));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Expands the value of a real property key (JSON-LD 1.1 API §5.1.2 steps 13.6–13.9): the
/// `@json` type mapping, container maps (`@language` / `@index` / `@id` / `@type` /
/// `@graph`), or the general recursion.
#[allow(clippy::too_many_arguments)]
fn expand_property_value(
    ctx: &Ctx<'_>,
    active_context: &ActiveContext,
    key: &str,
    value: &Json,
    base_url: Option<&Arc<str>>,
    frame_expansion: bool,
    container: &[String],
) -> Result<Option<Json>, JsonLdError> {
    let has = |c: &str| container.iter().any(|m| m == c);
    let td = active_context.term_definition(key);

    // step 13.6: a @json type mapping keeps the value verbatim as a JSON literal, before any
    // map container is looked at. (jsonld.js and pyld read an object as a map there.)
    if td.and_then(|t| t.type_mapping()) == Some("@json") {
        let literal = Json::Obj(vec![
            ("@value".to_string(), value.clone()),
            ("@type".to_string(), Json::Str("@json".to_string())),
        ]);
        limits::materialize_value(&literal)?;
        return Ok(Some(literal));
    }

    // step 13.7: @language container (language map).
    if has("@language") && matches!(value, Json::Obj(_)) {
        let direction = match td.map(|t| t.direction()) {
            Some(Override::Set(d)) => Some(*d),
            Some(Override::Null) => None,
            _ => active_context.default_base_direction(),
        };
        let mut arr = Vec::new();
        for (lang, lang_value) in sorted_obj(value, ctx.ordered) {
            for item in items(lang_value) {
                if item.is_null() {
                    continue;
                }
                let Json::Str(_) = item else {
                    return Err(JsonLdError::new(E::InvalidLanguageMapValue));
                };
                let mut v = vec![("@value".to_string(), item.clone())];
                let drop_lang =
                    lang == "@none" || active_context.key_is(lang, "@none");
                if !drop_lang {
                    // sq-oy1f.29 — language tags normalise to lower case.
                    v.push(("@language".to_string(), Json::Str(lang.to_lowercase())));
                }
                if let Some(d) = direction {
                    v.push(("@direction".to_string(), Json::Str(d.as_str().to_string())));
                }
                let value = Json::Obj(v);
                limits::materialize_value(&value)?;
                arr.push(value);
            }
        }
        return Ok(Some(Json::Arr(arr)));
    }

    // step 13.8: @index / @id / @type container maps.
    if (has("@index") || has("@id") || has("@type")) && matches!(value, Json::Obj(_)) {
        let index_key = td.and_then(|t| t.index()).unwrap_or("@index").to_string();
        let mut arr = Vec::new();
        for (index, index_value) in sorted_obj(value, ctx.ordered) {
            // step 13.8.3: "Initialize expanded index to the result of IRI expanding index"
            // (vocab) — every @none guard below compares against THIS expanded form, so a
            // term aliased to `@none` (`"none": "@none"`, W3C expand/m012) is recognised.
            let expanded_index = active_context.expand_key(index);
            let index_is_none = expanded_index.as_deref() == Some("@none");
            // Map context selection for @id / @type maps.
            let mut map_context = Cow::Borrowed(if has("@id") || has("@type") {
                active_context.previous_context.as_deref().unwrap_or(active_context)
            } else {
                active_context
            });
            if has("@type") {
                if let Some(scope) = scoped(&map_context, index) {
                    map_context = Cow::Owned(ctx.scope(&map_context, &scope, Mode::new(false, true))?);
                }
            }

            let expanded = expand_element(
                ctx,
                &map_context,
                Some(key),
                &array_of(index_value.clone()),
                base_url,
                frame_expansion,
                true,
            )?;
            for mut item in as_array(expanded.unwrap_or_else(|| Json::Arr(Vec::new()))) {
                // @graph container: wrap a non-graph value.
                if has("@graph") && !is_graph_object(&item) {
                    item = wrap_container("@graph", item)?;
                }
                if has("@index") {
                    if index_key != "@index" {
                        // step 13.8.3.7: a property-valued index — only when the expanded
                        // index is not @none (W3C expand/pi10: an @none key adds no property).
                        if !index_is_none {
                            // 13.8.3.7.1: re-expand the index via Value Expansion against the
                            // ACTIVE context, with the index key as active property.
                            let reexpanded =
                                expand_value(active_context, &index_key, &Json::Str(index.clone()));
                            // 13.8.3.7.2: IRI-expand the index key.
                            let prop = active_context
                                .expand_iri(&index_key, false, true)
                                .unwrap_or_else(|| index_key.clone());
                            if let Json::Obj(m) = &mut item {
                                // 13.8.3.7.3–4: "an array consisting of re-expanded index
                                // FOLLOWED BY the existing values" (W3C expand/pi07, pi09).
                                prepend_value(m, &prop, reexpanded)?;
                                // 13.8.3.7.5: a value object MUST NOT gain an extra property
                                // (W3C expand/pi05).
                                if obj_get(m, "@value").is_some() {
                                    return Err(JsonLdError::new(E::InvalidValueObject));
                                }
                            }
                        }
                    } else if !index_is_none {
                        // step 13.8.3.8: a plain @index map entry.
                        if let Json::Obj(m) = &mut item {
                            if obj_get(m, "@index").is_none() {
                                limits::materialize("@index".len() + 1 + index.len())?;
                                set_obj(m, "@index", Json::Str(index.clone()));
                            }
                        }
                    }
                } else if has("@id") && !index_is_none {
                    // step 13.8.3.9: @id map — the guard is on the vocab-EXPANDED index; the
                    // @id value itself expands document-relatively.
                    if let Json::Obj(m) = &mut item {
                        if obj_get(m, "@id").is_none() {
                            let id = active_context
                                .expand_iri(index, true, false)
                                .unwrap_or_else(|| index.clone());
                            limits::materialize("@id".len() + 1 + id.len())?;
                            set_obj(m, "@id", Json::Str(id));
                        }
                    }
                } else if has("@type") && !index_is_none {
                    // step 13.8.3.10: @type map — "types … consisting of expanded index
                    // FOLLOWED BY any existing values of @type" (W3C expand/m004), guarded
                    // against an @none alias (W3C expand/m012).
                    let ti = expanded_index.as_deref().unwrap_or(index).to_string();
                    if let Json::Obj(m) = &mut item {
                        prepend_value(m, "@type", Json::Str(ti))?;
                    }
                }
                arr.push(item);
            }
        }
        return Ok(Some(Json::Arr(arr)));
    }

    // step 13.9: the general recursion.
    expand_element(ctx, active_context, Some(key), value, base_url, frame_expansion, false)
}

/// **Value Expansion** (JSON-LD 1.1 API §5.3.2): expands a scalar `value` for `active_property`
/// into a value object (or a node reference under an `@id` / `@vocab` type coercion).
pub(crate) fn expand_value(active_context: &ActiveContext, active_property: &str, value: &Json) -> Json {
    let td = active_context.term_definition(active_property);
    let type_mapping = td.and_then(|t| t.type_mapping());

    // @id / @vocab coercion of a string value → a node reference (§5.3.2 steps 1–2): "return
    // a new map containing a single entry where the key is @id and the value is the result of
    // IRI expanding value". When IRI Expansion returns `None` (a keyword-shaped token, or a
    // `@vocab` term bound to null; see `context::iri`) the spec-literal result is therefore
    // `{"@id": null}`. The entry is KEPT with a JSON null, never emitted as an empty-string
    // `@id` or an empty `{}`. This matches the suite's `@id`-keyword precedent
    // (W3C expand/0122-out retains `"@id": null`).
    if let Json::Str(s) = value {
        if type_mapping == Some("@id") {
            let id = active_context
                .expand_iri(s, true, false)
                .map_or_else(Json::null, Json::Str);
            return Json::Obj(vec![("@id".to_string(), id)]);
        }
        if type_mapping == Some("@vocab") {
            let id = active_context
                .expand_iri(s, true, true)
                .map_or_else(Json::null, Json::Str);
            return Json::Obj(vec![("@id".to_string(), id)]);
        }
    }

    let mut result = vec![("@value".to_string(), value.clone())];
    match type_mapping {
        Some(tm) if tm != "@id" && tm != "@vocab" && tm != "@none" => {
            result.push(("@type".to_string(), Json::Str(tm.to_string())));
        }
        _ => {
            if matches!(value, Json::Str(_)) {
                let language = match td.map(|t| t.language()) {
                    Some(Override::Set(l)) => Some(l.clone()),
                    Some(Override::Null) => None,
                    _ => active_context.default_language().map(str::to_string),
                };
                let direction = match td.map(|t| t.direction()) {
                    Some(Override::Set(d)) => Some(*d),
                    Some(Override::Null) => None,
                    _ => active_context.default_base_direction(),
                };
                if let Some(l) = language {
                    // sq-oy1f.29 — language tags normalise to lower case.
                    result.push(("@language".to_string(), Json::Str(l.to_lowercase())));
                }
                if let Some(d) = direction {
                    result.push(("@direction".to_string(), Json::Str(d.as_str().to_string())));
                }
            }
        }
    }
    Json::Obj(result)
}

fn free_floating(active_property: Option<&str>, frame_expansion: bool) -> bool {
    !frame_expansion && (active_property.is_none() || active_property == Some("@graph"))
}

// @nest and aliases share an insertion-ordered result. A lone @id or @graph
// can disappear, so leave the cursor before it until a second member survives.
struct NodeFields {
    charged: usize,
    drop_reference: bool,
    reduce_graph: bool,
    skip: bool,
    /// Whether an `@reverse` entry has been expanded.
    explicit_reverse: bool,
    /// Where each property is in the result, once that is too wide to scan.
    positions: FxMap<String, usize>,
    /// The same for the properties of its `@reverse` map.
    reverse: FxMap<String, usize>,
}

impl NodeFields {
    /// Adds `value` to the forward property `key` with `addValue` and `asArray = true`: the
    /// property becomes an array and stays even if `value` is an empty one (W3C expand/0004,
    /// 0015, 0016). Members are only ever appended, so a recorded position stays valid.
    fn add(
        &mut self,
        members: &mut Vec<(String, Json)>,
        key: Cow<'_, str>,
        value: Json,
    ) -> Result<(), JsonLdError> {
        let Some(position) = position(members, &key, &mut self.positions) else {
            if limits::active() {
                limits::materialize(key.len() + 1)?;
            }
            members.push((key.into_owned(), array_of(value)));
            return Ok(());
        };
        let slot = &mut members[position].1;
        if !matches!(slot, Json::Arr(_)) {
            *slot = Json::Arr(vec![std::mem::take(slot)]);
        }
        if let Json::Arr(all) = slot {
            all.extend(as_array(value));
        }
        Ok(())
    }

    /// Adds one item to the array of the keyword `key`.
    fn push(&mut self, members: &mut Vec<(String, Json)>, key: &str, item: Json) {
        match position(members, key, &mut self.positions) {
            Some(at) => match &mut members[at].1 {
                Json::Arr(all) => all.push(item),
                other => *other = Json::Arr(vec![std::mem::take(other), item]),
            },
            None => members.push((key.to_string(), Json::Arr(vec![item]))),
        }
    }

    /// Appends a value to the reverse property `key`, whose first value pays for the key if
    /// `charged`.
    fn add_reverse(
        &mut self,
        members: &mut Vec<(String, Json)>,
        key: &str,
        value: Json,
        charged: bool,
    ) -> Result<(), JsonLdError> {
        let map = position(members, "@reverse", &mut self.positions).unwrap_or_else(|| {
            members.push(("@reverse".to_string(), Json::obj()));
            members.len() - 1
        });
        let Json::Obj(properties) = &mut members[map].1 else {
            unreachable!("@reverse is always a map")
        };
        match position(properties, key, &mut self.reverse) {
            Some(at) => match &mut properties[at].1 {
                Json::Arr(all) => all.push(value),
                _ => unreachable!("a reverse property is always an array"),
            },
            None => {
                if charged && limits::active() {
                    limits::materialize(key.len() + 1)?;
                }
                properties.push((key.to_string(), Json::Arr(vec![value])));
            }
        }
        Ok(())
    }

    fn charge(&mut self, members: &[(String, Json)]) -> Result<(), JsonLdError> {
        if self.skip || self.charged == members.len() {
            return Ok(());
        }
        if let [(key, _)] = members {
            if (self.drop_reference && key == "@id") || (self.reduce_graph && key == "@graph") {
                return Ok(());
            }
        }
        for (key, value) in &members[self.charged..] {
            match key.as_str() {
                "@id" => {
                    limits::materialize(key.len())?;
                    limits::materialize_value(value)?;
                }
                "@graph" => limits::materialize(key.len() + 1)?,
                _ => {}
            }
        }
        self.charged = members.len();
        Ok(())
    }
}

/// Value/list/set/node cleanup (JSON-LD 1.1 API §5.1.2 steps 15–20). Returns `None` when the
/// expanded node is dropped (a free-floating value, a null value object, etc.).
fn cleanup(
    mut members: Vec<(String, Json)>,
    active_property: Option<&str>,
    frame_expansion: bool,
) -> Result<Option<Json>, JsonLdError> {
    let has = |m: &[(String, Json)], k: &str| m.iter().any(|(kk, _)| kk == k);

    // step 15: a value object.
    if has(&members, "@value") {
        const ALLOWED: &[&str] = &["@value", "@type", "@language", "@index", "@direction"];
        if members.iter().any(|(k, _)| !ALLOWED.contains(&k.as_str())) {
            return Err(JsonLdError::new(E::InvalidValueObject));
        }
        // §5.1.2 step 15.1: the value object "must not contain an `@type` entry if it
        // contains either `@language` or `@direction` entries" — a typed literal cannot
        // also carry a language tag OR a base direction (W3C expand/di09 pins the
        // `@direction` half).
        if has(&members, "@type") && (has(&members, "@language") || has(&members, "@direction")) {
            return Err(JsonLdError::new(E::InvalidValueObject));
        }
        // A value object's `@type` is a SINGLE value in the JSON-LD data model
        // (unlike a node object's `@type`, which is an array). The general
        // keyword-entry path (step 13.4.4) arrayifies every `@type`; collapse a
        // single-element array back to a scalar here so the expanded value
        // object matches the normative shape (W3C expand/0002, 0013, tjs15/16).
        // Frame-expansion keeps arrays (a frame may match multiple types).
        if !frame_expansion {
            if let Some(slot) = members.iter_mut().find(|(k, _)| k == "@type") {
                if let Json::Arr(a) = &slot.1 {
                    if a.len() == 1 {
                        slot.1 = a[0].clone();
                    }
                }
            }
        }
        // sq-oy1f.29 — `@type: "@json"` may arrive as a kept single-element
        // array under frameExpansion; recognise both shapes.
        let is_json = match obj_get(&members, "@type") {
            Some(Json::Str(s)) => s == "@json",
            Some(Json::Arr(a)) if frame_expansion => {
                matches!(a.as_slice(), [Json::Str(s)] if s == "@json")
            }
            _ => false,
        };
        let v = obj_get(&members, "@value").unwrap();
        if !is_json {
            // An empty-array `@value` is a match-none value PATTERN under
            // frameExpansion (kept); outside framing the value object is dropped.
            if v.is_null() || (!frame_expansion && matches!(v, Json::Arr(a) if a.is_empty())) {
                return Ok(None);
            }
            if has(&members, "@language")
                && !matches!(v, Json::Str(_))
                // sq-oy1f.29 — frameExpansion also admits the wildcard `{}`
                // and alternative-array `@value` patterns alongside `@language`.
                && !(frame_expansion && matches!(v, Json::Arr(_) | Json::Obj(_)))
            {
                return Err(JsonLdError::new(E::InvalidLanguageTaggedValue));
            }
            if let Some(t) = obj_get(&members, "@type") {
                // sq-oy1f.29 — a frame value pattern's @type alternative may
                // also be the wildcard `{}` or `@json`.
                // §5.1.2 step 15.4: the value of `@type` must be an IRI — a blank node
                // identifier is NOT one, so a `_:`-datatyped literal is an
                // `invalid typed value` (W3C expand/er40). Blank-node datatypes are only
                // meaningful under the `GeneralizedRdf` optional feature, which sparq does
                // not opt into (those suite cases are the `requires` skip bucket).
                // Frame expansion keeps admitting a blank node so a frame can pattern-match
                // one (json-ld11-framing §2.2 value patterns).
                let type_ok = |e: &Json| match e {
                    Json::Str(s) => {
                        is_absolute_iri(s) || (frame_expansion && (is_blank_node(s) || s == "@json"))
                    }
                    Json::Obj(m) => frame_expansion && m.is_empty(),
                    _ => false,
                };
                let ok = match t {
                    // Frame-expansion permits an array of types on a value object.
                    Json::Arr(a) if frame_expansion => a.iter().all(type_ok),
                    other => type_ok(other),
                };
                if !ok {
                    return Err(JsonLdError::new(E::InvalidTypedValue));
                }
            }
        }
    } else if has(&members, "@list") || has(&members, "@set") {
        // step 17: a list or set object.
        const ALLOWED: &[&str] = &["@list", "@set", "@index"];
        if members.iter().any(|(k, _)| !ALLOWED.contains(&k.as_str())) {
            return Err(JsonLdError::new(E::InvalidSetOrListObject));
        }
        if has(&members, "@set") {
            // Unwrap @set to its value.
            let set_val = members.into_iter().find(|(k, _)| k == "@set").map(|(_, v)| v).unwrap();
            return Ok(Some(set_val));
        }
    } else if let Some(slot) = members.iter_mut().find(|(k, _)| k == "@type") {
        // step 16: a node object's @type is always an array.
        if !matches!(slot.1, Json::Arr(_)) {
            slot.1 = Json::Arr(vec![slot.1.clone()]);
        }
    }

    // step 19: without a property, or under `@graph`, an empty map, a value object, a list object
    // and a node object with only an `@id` are dropped. Checked after step 15, so that an
    // invalid value object is an error there too. (The text drops value and list objects without
    // other entries. The W3C tests expand/0045 and 0046 drop all of them, as others do.)
    if free_floating(active_property, frame_expansion) {
        let only_id = members.len() == 1 && members[0].0 == "@id";
        if members.is_empty() || has(&members, "@value") || has(&members, "@list") || only_id {
            return Ok(None);
        }
    }

    // step 18: a map containing only @language is dropped.
    if !frame_expansion && members.len() == 1 && members[0].0 == "@language" {
        return Ok(None);
    }

    // Only validated, retained objects contribute their keyword fields.
    // A reverse map is merged into its parent instead of retained as a node.
    if limits::active() && active_property != Some("@reverse") {
        limits::materialize(1)?;
        for (key, value) in &members {
            match key.as_str() {
                "@value" | "@index" | "@language" | "@direction" => {
                    limits::materialize(key.len())?;
                    limits::materialize_value(value)?;
                }
                "@type" => {
                    // expand_keyword charged the text before scalar collapse.
                    let entries = match value {
                        Json::Arr(items) => items.len(),
                        _ => 0,
                    };
                    limits::materialize(key.len() + 1 + entries)?;
                }
                // Recursive expansion already charged the children. NodeFields
                // handles @id and @graph as soon as they are retained.
                "@list" | "@included" | "@reverse" => {
                    limits::materialize(key.len() + 1)?;
                }
                _ => {}
            }
        }
    }
    Ok(Some(Json::Obj(members)))
}

// ---------------------------------------------------------------------------------------
// Small helpers over the `Json` AST.
// ---------------------------------------------------------------------------------------

/// Consumes `j` into a vector of items: the elements of an array, or `[j]` for a single value.
fn as_array(j: Json) -> Vec<Json> {
    match j {
        Json::Arr(v) => v,
        other => vec![other],
    }
}

/// Wraps `j` into an array unless it already is one.
fn array_of(j: Json) -> Json {
    match j {
        Json::Arr(_) => j,
        other => Json::Arr(vec![other]),
    }
}

// Children are already metered. Only the object, key and array are new.
fn wrap_container(key: &str, value: Json) -> Result<Json, JsonLdError> {
    limits::materialize(1 + key.len() + 1)?;
    Ok(Json::Obj(vec![(key.to_string(), array_of(value))]))
}

/// The (key, value) members of a map, in insertion order, or sorted by key when `ordered`.
fn sorted_obj(element: &Json, ordered: bool) -> Vec<(&String, &Json)> {
    let mut members: Vec<_> = match element {
        Json::Obj(m) => m.iter().map(|(k, v)| (k, v)).collect(),
        _ => Vec::new(),
    };
    if ordered {
        members.sort_by_key(|&(k, _)| k);
    }
    members
}

/// The items of an array, or `j` itself as the only one.
fn items(j: &Json) -> &[Json] {
    match j {
        Json::Arr(items) => items,
        other => std::slice::from_ref(other),
    }
}

/// The type names among the values of a type entry.
fn type_names(value: &Json) -> impl Iterator<Item = &str> {
    items(value).iter().filter_map(Json::as_str)
}

/// Validates and extracts a `@type` value (a string or array of strings; frame mode is
/// lenient), raising `invalid type value` on a malformed value.
fn type_values(value: &Json, frame_expansion: bool) -> Result<Vec<String>, JsonLdError> {
    match value {
        Json::Str(s) => Ok(vec![s.clone()]),
        Json::Arr(items) => {
            let mut out = Vec::new();
            for it in items {
                match it {
                    Json::Str(s) => out.push(s.clone()),
                    _ if frame_expansion => {}
                    _ => return Err(JsonLdError::new(E::InvalidTypeValue)),
                }
            }
            Ok(out)
        }
        Json::Obj(_) if frame_expansion => Ok(Vec::new()),
        _ => Err(JsonLdError::new(E::InvalidTypeValue)),
    }
}

/// True iff any key of `element` IRI-expands (vocab) to `keyword`.
fn has_key_expanding_to(active_context: &ActiveContext, element: &Json, keyword: &str) -> bool {
    matches!(element, Json::Obj(m) if m.iter().any(|(k, _)| active_context.key_is(k, keyword)))
}

/// The members of `element` whose keys IRI-expand (vocab) to `keyword`, in lexicographical order.
fn members_expanding_to<'a>(
    active_context: &ActiveContext,
    element: &'a Json,
    keyword: &str,
) -> Vec<(&'a String, &'a Json)> {
    let mut members = sorted_obj(element, false);
    members.retain(|(k, _)| active_context.key_is(k, keyword));
    members.sort_by_key(|&(k, _)| k);
    members
}

/// The container mapping of `active_property` in `active_context`, or an empty slice.
fn container_of<'a>(
    active_context: &'a ActiveContext,
    active_property: Option<&str>,
) -> &'a [String] {
    active_property
        .and_then(|ap| active_context.term_definition(ap))
        .map(|td| td.container())
        .unwrap_or_default()
}

/// Borrows a member of an ordered map by key.
fn obj_get<'a>(members: &'a [(String, Json)], key: &str) -> Option<&'a Json> {
    members.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Sets (overwriting) a member of an ordered map, preserving first-insertion position.
fn set_obj(members: &mut Vec<(String, Json)>, key: &str, value: Json) {
    if let Some(slot) = members.iter_mut().find(|(k, _)| k == key) {
        slot.1 = value;
    } else {
        members.push((key.to_string(), value));
    }
}

// Aliases and @nest can contribute to the same array. Only its first insertion
// retains the expanded key and array wrapper.
fn charge_property(members: &[(String, Json)], key: &str) -> Result<(), JsonLdError> {
    if limits::active() && obj_get(members, key).is_none() {
        limits::materialize(key.len() + 1)?;
    }
    Ok(())
}

/// Prepends `value` to the array stored at `key`: the index-map steps place the (re-)expanded
/// index BEFORE any existing values ("an array consisting of re-expanded index followed by the
/// existing values", §5.1.2 step 13.8.3.7.3; likewise the @type-map step 13.8.3.10).
fn prepend_value(
    members: &mut Vec<(String, Json)>,
    key: &str,
    value: Json,
) -> Result<(), JsonLdError> {
    charge_property(members, key)?;
    limits::materialize_value(&value)?;
    match members.iter_mut().find(|(k, _)| k == key) {
        Some((_, Json::Arr(a))) => a.insert(0, value),
        Some((_, other)) => {
            let old = std::mem::replace(other, Json::Arr(Vec::new()));
            if let Json::Arr(a) = other {
                a.push(value);
                a.push(old);
            }
        }
        None => members.push((key.to_string(), Json::Arr(vec![value]))),
    }
    Ok(())
}

/// True iff `j` is a graph object (a map with an `@graph` entry).
fn is_graph_object(j: &Json) -> bool {
    matches!(j, Json::Obj(_)) && j.get("@graph").is_some()
}

/// True iff `j` is a node object (a map that is not a value / list / set object).
fn is_node_object(j: &Json) -> bool {
    matches!(j, Json::Obj(_))
        && j.get("@value").is_none()
        && j.get("@list").is_none()
        && j.get("@set").is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(s: &str) -> Json {
        Json::Raw(s.to_string())
    }

    #[test]
    fn as_array_and_array_of_round_trip() {
        assert_eq!(as_array(Json::Arr(vec![raw("1")])), vec![raw("1")]);
        assert_eq!(as_array(Json::Str("x".into())), vec![Json::Str("x".into())]);
        assert_eq!(array_of(Json::Str("x".into())), Json::Arr(vec![Json::Str("x".into())]));
        // Already an array: array_of is the identity.
        assert_eq!(array_of(Json::Arr(vec![raw("1")])), Json::Arr(vec![raw("1")]));
    }

    #[test]
    fn prepend_value_inserts_before_existing_values() {
        let mut m = Vec::new();
        // Absent key → a fresh single-item array.
        prepend_value(&mut m, "p", Json::Str("b".into())).unwrap();
        assert_eq!(obj_get(&m, "p"), Some(&Json::Arr(vec![Json::Str("b".into())])));
        // Present key → the new value goes FIRST (§5.1.2 step 13.8.3.7.3 ordering).
        prepend_value(&mut m, "p", Json::Str("a".into())).unwrap();
        assert_eq!(
            obj_get(&m, "p"),
            Some(&Json::Arr(vec![Json::Str("a".into()), Json::Str("b".into())]))
        );
        // A non-array existing value is array-wrapped with the new value first.
        let mut m2 = vec![("q".to_string(), Json::Str("old".into()))];
        prepend_value(&mut m2, "q", Json::Str("new".into())).unwrap();
        assert_eq!(
            obj_get(&m2, "q"),
            Some(&Json::Arr(vec![Json::Str("new".into()), Json::Str("old".into())]))
        );
    }

    #[test]
    fn set_obj_overwrites_in_place() {
        let mut m = Vec::new();
        set_obj(&mut m, "k", raw("1"));
        set_obj(&mut m, "k", raw("2"));
        assert_eq!(m.len(), 1);
        assert_eq!(obj_get(&m, "k"), Some(&raw("2")));
    }

    #[test]
    fn object_kind_predicates() {
        let value = Json::Obj(vec![("@value".into(), raw("1"))]);
        let list = Json::Obj(vec![("@list".into(), Json::Arr(vec![]))]);
        let graph = Json::Obj(vec![("@graph".into(), Json::Arr(vec![]))]);
        let node = Json::Obj(vec![("@id".into(), Json::Str("http://x".into()))]);
        assert!(value.is_value_object() && !is_node_object(&value));
        assert!(list.is_list_object() && !is_node_object(&list));
        assert!(is_graph_object(&graph) && is_node_object(&graph));
        assert!(is_node_object(&node) && !node.is_value_object());
    }

    #[test]
    fn key_walks_borrow_the_original_names_in_the_requested_order() {
        let obj = Json::parse(r#"{"z":1,"@type":"T","a":2}"#).unwrap();
        let Json::Obj(members) = &obj else {
            unreachable!()
        };
        for (ordered, indices) in [(false, [0, 1, 2]), (true, [1, 2, 0])] {
            let sorted = sorted_obj(&obj, ordered);
            assert_eq!(sorted.len(), indices.len());
            for ((key, _), index) in sorted.iter().zip(indices) {
                assert_eq!(key.as_str(), members[index].0);
                assert_eq!(key.as_ptr(), members[index].0.as_ptr());
            }
        }
    }

    #[test]
    fn string_values_extracts_only_strings() {
        let arr = Json::Arr(vec![Json::Str("a".into()), raw("1"), Json::Str("b".into())]);
        assert_eq!(type_names(&arr).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(type_names(&Json::Str("solo".into())).collect::<Vec<_>>(), ["solo"]);
        assert!(type_names(&raw("1")).next().is_none());
    }

    #[test]
    fn type_values_validates() {
        assert_eq!(type_values(&Json::Str("T".into()), false).unwrap(), vec!["T".to_string()]);
        assert!(type_values(&raw("42"), false).is_err());
        // Frame expansion tolerates a map / non-string members.
        assert!(type_values(&Json::obj(), true).unwrap().is_empty());
    }

    /// Builds an active context that coerces term `id_term` with `@type: @id` and `vocab_term`
    /// with `@type: @vocab`, over a `@vocab` base so a plain vocab reference resolves.
    fn coercion_context() -> ActiveContext {
        let ctx = Json::parse(
            r#"{"@vocab":"http://ex/v#","id_term":{"@type":"@id"},"vocab_term":{"@type":"@vocab"}}"#,
        )
        .unwrap();
        ActiveContext::new(None)
            .process(&ctx, None, &crate::loader::NoopLoader, &JsonLdOptions::default())
            .expect("context processes")
    }

    #[test]
    fn expand_value_id_coercion_null_expansion_yields_null_id() {
        let ac = coercion_context();
        // A resolvable absolute IRI under `@id` coercion → a `{"@id": <iri>}` node reference.
        assert_eq!(
            expand_value(&ac, "id_term", &Json::Str("http://ex/target".into())),
            Json::Obj(vec![(
                "@id".to_string(),
                Json::Str("http://ex/target".into()),
            )]),
        );
        assert_eq!(
            expand_value(&ac, "id_term", &Json::Str("@notakeyword".into())),
            Json::Obj(vec![("@id".to_string(), Json::null())]),
            "a null IRI expansion must remain an explicit null @id",
        );
    }

    #[test]
    fn expand_value_vocab_coercion_null_expansion_yields_null_id() {
        let ac = coercion_context();
        // A plain term under `@vocab` coercion resolves against `@vocab`.
        assert_eq!(
            expand_value(&ac, "vocab_term", &Json::Str("thing".into())),
            Json::Obj(vec![(
                "@id".to_string(),
                Json::Str("http://ex/v#thing".into()),
            )]),
        );
        assert_eq!(
            expand_value(&ac, "vocab_term", &Json::Str("@notakeyword".into())),
            Json::Obj(vec![("@id".to_string(), Json::null())]),
        );
    }
}
