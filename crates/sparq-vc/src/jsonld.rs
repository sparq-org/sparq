//! Refuses JSON-LD members that expansion would leave out of the signed RDF.
//!
//! An `rdfc` cryptosuite signs the RDF of a credential. JSON-LD expansion silently drops a
//! member whose term has no mapping, a `null` value and a relative type, so the signature
//! says nothing about them. [`check`] refuses such a document.
//!
//! The signature covers the RDF, so the `@context` decides what a member name means.
//! Before an application reads the JSON members of a credential whose proof verified, it
//! must also compare the `@context` values, at every level, with those it expects. An
//! empty array and a repeated value are accepted, although they add nothing to the RDF.

use std::borrow::Cow;
use std::cell::RefCell;

use serde_json::Value;
use sparq_jsonld::{
    context::{ActiveContext, TermDefinition},
    json::MAX_UNTRUSTED_NESTING,
    loader::RemoteDocument,
    untrusted::{check_untrusted_jsonld, check_untrusted_jsonld_with_contexts},
    DocumentLoader, Json, JsonLdError, JsonLdErrorCode, JsonLdOptions,
};

/// The deepest nesting of arrays and objects [`check`] accepts.
pub const MAX_DEPTH: usize = 64;
/// The most object members and array items [`check`] accepts.
pub const MAX_VALUES: usize = 65_536;
/// The most bytes of inline `@context` definitions [`check`] accepts.
pub const MAX_INLINE_CONTEXT_BYTES: usize = 64 * 1024;
/// The largest sum, over all objects, of the square of the number of members. Expansion
/// compares every member name of an object with the others.
pub const MAX_MEMBER_COMPARISONS: usize = 32 * 1024 * 1024;

// Expansion maps an otherwise unmapped term into this vocabulary, which marks it.
const UNMAPPED: &str = "urn:sparq:unmapped-term:";

/// Why [`check`] refused a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonLdRefusal {
    /// The document exceeds one of the limits that this module's constants set.
    Limit(&'static str),
    /// Expansion failed, for example because a remote context was not supplied, or was
    /// refused because the document and its contexts nest too deeply or expand too far.
    Expansion(String),
    /// Expansion to RDF would drop part of the document.
    Dropped(String),
}

impl std::fmt::Display for JsonLdRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JsonLdRefusal::Limit(what) => write!(f, "JSON-LD document limit exceeded: {}", what),
            JsonLdRefusal::Expansion(e) => write!(f, "JSON-LD expansion failed: {}", e),
            JsonLdRefusal::Dropped(what) => write!(f, "{}", what),
        }
    }
}

impl std::error::Error for JsonLdRefusal {}

fn dropped(what: &str, name: &str) -> JsonLdRefusal {
    JsonLdRefusal::Dropped(format!("{}: {:?}", what, name))
}

/// The caller's `(url, document)` pairs, remembering the first URL they do not hold.
struct Supplied<'a> {
    contexts: &'a [(&'a str, &'a str)],
    missing: RefCell<Option<String>>,
}

/// Refuses remote contexts that use a feature [`check_terms`] does not follow.
struct Followed<'a>(&'a dyn DocumentLoader);

impl DocumentLoader for Followed<'_> {
    fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
        let remote = self.0.load_document(url)?;
        let document = serde_json::from_str(&remote.document)
            .map_err(|_| JsonLdError::new(JsonLdErrorCode::LoadingDocumentFailed))?;
        if has_propagate(&document) {
            return Err(JsonLdError::new(JsonLdErrorCode::InvalidPropagateValue));
        }
        Ok(remote)
    }
}

fn has_propagate(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            object.contains_key("@propagate") || object.values().any(has_propagate)
        }
        Value::Array(items) => items.iter().any(has_propagate),
        _ => false,
    }
}

impl DocumentLoader for Supplied<'_> {
    fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
        match self.contexts.iter().find(|(held, _)| *held == url) {
            Some((_, document)) => Ok(RemoteDocument::new(*document, url)),
            None => {
                self.missing.borrow_mut().get_or_insert_with(|| url.into());
                Err(JsonLdError::new(JsonLdErrorCode::LoadingDocumentFailed))
            }
        }
    }
}

/// Check that JSON-LD expansion keeps every member of `document`, within this module's
/// limits. `contexts` holds the `(url, document)` pairs of the remote contexts. Nothing
/// is fetched, and a URL which is not held is refused by name. Every context in `contexts`
/// counts towards the limits, so supply only those that the document can name.
///
/// The check follows the JSON-LD that credential contexts use and refuses the rest, even
/// where expansion would keep it: the keywords `@included`, `@index`, `@list`,
/// `@nest`, `@reverse`, `@set` and `@propagate` in place of a term, index, id and type
/// maps, and a property-scoped context that redefines a protected term. `@direction` does
/// not reach RDF, but is accepted because the VC data model uses it. A blank node label is
/// kept as a node, but its text is not signed. RDF conversion reads the numbers in a JSON
/// literal as doubles, so integers beyond 2^53 are signed as rounded.
///
/// ```
/// use serde_json::json;
/// use sparq_vc::jsonld::{check, JsonLdRefusal};
///
/// let mut document = json!({"@context": {"name": "https://schema.org/name"}, "name": "A"});
/// assert_eq!(check(&document, &[]), Ok(()));
/// document["age"] = 42.into();
/// assert!(matches!(check(&document, &[]), Err(JsonLdRefusal::Dropped(_))));
/// ```
pub fn check(document: &Value, contexts: &[(&str, &str)]) -> Result<(), JsonLdRefusal> {
    check_cost(document, contexts)?;
    let loader = Supplied {
        contexts,
        missing: RefCell::new(None),
    };
    check_with(document, &loader).map_err(|error| match loader.missing.take() {
        Some(url) => JsonLdRefusal::Expansion(format!(
            "remote @context <{}> was not supplied (no network access is performed)",
            url
        )),
        None => error,
    })
}

/// [`check`] the document and return its expanded form as JSON text. That text has no
/// `@context`, so a converter to RDF cannot read the document in another way.
///
/// # Errors
/// As [`check`].
pub fn expand(document: &Value, contexts: &[(&str, &str)]) -> Result<String, JsonLdRefusal> {
    let loader = Supplied {
        contexts,
        missing: RefCell::new(None),
    };
    check(document, contexts)?;
    expand_with(document, &loader)
}

/// The expanded form of a document that [`check_with`] accepted.
pub(crate) fn expand_with(
    document: &Value,
    loader: &dyn DocumentLoader,
) -> Result<String, JsonLdRefusal> {
    let expanded =
        sparq_jsonld::expand::expand(&parse(document)?, &JsonLdOptions::default(), loader)
            .map_err(|e| JsonLdRefusal::Expansion(e.to_string()))?;
    let mut text = String::new();
    expanded.write(&mut text);
    Ok(text)
}

/// [`check`] with the contexts held by `loader`, whose cost the caller has bounded.
pub(crate) fn check_with(
    document: &Value,
    loader: &dyn DocumentLoader,
) -> Result<(), JsonLdRefusal> {
    check_limits(document)?;
    if has_propagate(document) {
        return Err(dropped("JSON-LD context is not followed", "@propagate"));
    }
    let loader = &Followed(loader);
    // Expansion runs first because one work budget covers the whole document there.
    let mut options = JsonLdOptions::default();
    options.expand_context = Some(parse(&serde_json::json!({"@vocab": UNMAPPED}))?);
    let expanded = sparq_jsonld::expand::expand(&parse(document)?, &options, loader)
        .map_err(|e| JsonLdRefusal::Expansion(e.to_string()))?;
    check_expanded(&expanded)?;
    if has_null(document) {
        return Err(dropped("null JSON-LD value", "document"));
    }
    let empty = ActiveContext::new(None);
    let place = Place {
        typed: &empty,
        nested: &empty,
        property: None,
        at: At::Document,
    };
    check_terms(document, &place, loader)
}

fn parse(value: &Value) -> Result<Json, JsonLdRefusal> {
    Json::parse(&value.to_string()).map_err(|e| JsonLdRefusal::Expansion(e.to_string()))
}

fn check_limits(document: &Value) -> Result<(), JsonLdRefusal> {
    let mut values = 0;
    let mut context_bytes = 0;
    let mut comparisons = 0;
    let mut pending = vec![(document, 0)];
    while let Some((value, depth)) = pending.pop() {
        values += 1;
        if values > MAX_VALUES {
            return Err(JsonLdRefusal::Limit("number of values"));
        }
        if depth > MAX_DEPTH {
            return Err(JsonLdRefusal::Limit("nesting depth"));
        }
        match value {
            Value::Object(object) => {
                if let Some(context) = object.get("@context") {
                    context_bytes += context.to_string().len();
                    if context_bytes > MAX_INLINE_CONTEXT_BYTES {
                        return Err(JsonLdRefusal::Limit("inline context size"));
                    }
                }
                comparisons += object.len() * object.len();
                if comparisons > MAX_MEMBER_COMPARISONS {
                    return Err(JsonLdRefusal::Limit("members in one object"));
                }
                pending.extend(object.values().map(|child| (child, depth + 1)));
            }
            Value::Array(items) => pending.extend(items.iter().map(|child| (child, depth + 1))),
            _ => (),
        }
    }
    Ok(())
}

/// Bound the recursion, memory and text that `document` and all of `contexts` can cost,
/// before anything follows a context.
fn check_cost(document: &Value, contexts: &[(&str, &str)]) -> Result<(), JsonLdRefusal> {
    let refused =
        |whose: &str, why: &str| JsonLdRefusal::Expansion(format!("{} is refused: {}", whose, why));
    let mut total = 0;
    for (url, text) in contexts {
        total += check_untrusted_jsonld(text.as_bytes())
            .map_err(|e| refused(&format!("remote @context <{}>", url), &e.message))?
            .total();
    }
    let remote: Vec<_> = contexts
        .iter()
        .map(|(url, text)| (*url, text.as_bytes()))
        .collect();
    total += check_untrusted_jsonld_with_contexts(document.to_string().as_bytes(), 0, &remote)
        .map_err(|e| refused("the document", &e.message))?
        .total();
    // A remote context is processed inside the context that names it.
    if total > 2 * MAX_UNTRUSTED_NESTING {
        return Err(refused(
            "the document with its contexts",
            "nested or chained too deeply",
        ));
    }
    Ok(())
}

/// Refuse what the expanded form shows will not become RDF as written.
fn check_expanded(value: &Json) -> Result<(), JsonLdRefusal> {
    let iri = |text: &str| !text.starts_with(UNMAPPED) && oxrdf::NamedNode::new(text).is_ok();
    let node = |id: &Json| {
        id.as_str().is_some_and(|id| match id.strip_prefix("_:") {
            Some(label) => oxrdf::BlankNode::new(label).is_ok(),
            None => iri(id),
        })
    };
    let refuse = |what: &str, value: &Json| {
        let mut text = String::new();
        value.write(&mut text);
        Err(dropped(what, &text))
    };
    let object = match value {
        Json::Obj(object) => object,
        Json::Arr(items) => return items.iter().try_for_each(check_expanded),
        _ => return Ok(()),
    };
    let literal = object.iter().any(|(key, _)| key == "@value");
    for (key, child) in object {
        let items = match child {
            Json::Arr(items) => items.as_slice(),
            other => std::slice::from_ref(other),
        };
        match key.as_str() {
            "@value" => (),
            "@index" => return refuse("JSON-LD index is not RDF", child),
            "@language" => {
                let tag = child.as_str().unwrap_or_default();
                if oxrdf::Literal::new_language_tagged_literal("", tag).is_err() {
                    return refuse("invalid JSON-LD language", child);
                }
            }
            "@id" if !node(child) => return refuse("JSON-LD id is not an IRI", child),
            "@type" => {
                let kept = |kind: &&Json| node(kind) || literal && kind.as_str() == Some("@json");
                if let Some(kind) = items.iter().find(|kind| !kept(kind)) {
                    return refuse("unmapped JSON-LD type", kind);
                }
            }
            "@graph" => {
                let node = |item: &&Json| item.get("@value").or(item.get("@list")).is_none();
                if let Some(item) = items.iter().find(|item| !node(item)) {
                    return refuse("JSON-LD graph item is not a node", item);
                }
                check_expanded(child)?;
            }
            _ if key.starts_with('@') || iri(key) => check_expanded(child)?,
            _ => {
                let key = key.strip_prefix(UNMAPPED).unwrap_or(key);
                return Err(dropped("unmapped JSON-LD property", key));
            }
        }
    }
    Ok(())
}

/// The position of a value. Only a property links a node that has no statement of its own.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Document,
    Graph,
    Property,
}

/// Where [`check_terms`] found a value.
struct Place<'a> {
    /// The context of the parent node with its type-scoped terms.
    typed: &'a ActiveContext,
    /// The context of the parent node without them. A nested node starts from this one.
    nested: &'a ActiveContext,
    property: Option<&'a TermDefinition>,
    at: At,
}

/// Refuse members with no mapping of their own in the source document, which includes
/// terms that a context maps to `null`, and values that expansion leaves out. Processes
/// local, type-scoped and property-scoped contexts in the order of JSON-LD expansion.
fn check_terms(
    value: &Value,
    place: &Place<'_>,
    loader: &dyn DocumentLoader,
) -> Result<(), JsonLdRefusal> {
    let object = match value {
        Value::Object(object) => object,
        Value::Array(items) => {
            return items
                .iter()
                .try_for_each(|item| check_terms(item, place, loader));
        }
        _ if place.at != At::Property => {
            return Err(dropped(
                "JSON-LD graph item is not a node",
                &value.to_string(),
            ));
        }
        _ => return Ok(()),
    };
    let process = |active: &ActiveContext, local: &Json| {
        active
            .process(local, None, loader, &JsonLdOptions::default())
            .map_err(|e| JsonLdRefusal::Expansion(e.to_string()))
    };
    // Only a value object or a bare reference keeps the type-scoped terms of its parent.
    let is = |key: &String, keyword: &str| {
        place.typed.expand_iri(key, false, true).as_deref() == Some(keyword)
    };
    let bare = object.len() == 1 && object.keys().any(|key| is(key, "@id"));
    let base = if bare || object.keys().any(|key| is(key, "@value")) {
        place.typed
    } else {
        place.nested
    };
    let mut nested = match place.property.and_then(|d| d.context()) {
        Some(Json::Raw(raw)) if raw == "null" => Cow::Owned(ActiveContext::new(None)),
        Some(context) => Cow::Owned(process(base, context)?),
        None => Cow::Borrowed(base),
    };
    if let Some(context) = object.get("@context") {
        nested = Cow::Owned(process(&nested, &parse(context)?)?);
    }
    let mut active = nested.clone();
    let type_key = type_key(object, &nested)?;
    if let Some(types) = type_key.map(|key| &object[key]) {
        let types = types.as_array().map_or(std::slice::from_ref(types), |a| a);
        let mut terms: Vec<_> = types.iter().filter_map(Value::as_str).collect();
        terms.sort_unstable();
        for term in terms {
            if nested.expand_iri(term, true, true).is_none() {
                return Err(dropped("unmapped JSON-LD type", term));
            }
            if let Some(context) = nested.term_definition(term).and_then(|d| d.context()) {
                active = Cow::Owned(process(&active, context)?);
            }
        }
        if self::type_key(object, &active)? != type_key {
            return Err(dropped("ambiguous JSON-LD type", "@type"));
        }
    }
    let (mut has_value, mut has_language, mut states) = (false, false, false);
    for (key, child) in object {
        if key == "@context" {
            continue;
        }
        let expanded = active.expand_iri(key, false, true);
        match expanded.as_deref() {
            Some("@id") => (),
            Some("@type") => states |= !is_empty(child),
            // A graph name inside another graph does not reach RDF.
            Some("@graph") => states |= place.at != At::Graph && !is_empty(child),
            Some("@value") => has_value = true,
            Some("@language" | "@direction") => has_language = true,
            Some(keyword) if keyword.starts_with('@') => {
                return Err(dropped("JSON-LD keyword is not followed", key));
            }
            Some(iri) if iri.contains(':') => states |= !is_empty(child),
            _ => return Err(dropped("unmapped JSON-LD property", key)),
        }
        let graph = expanded.as_deref() == Some("@graph");
        let keyword = expanded.is_some_and(|name| name.starts_with('@'));
        let definition = active.term_definition(key).filter(|_| !keyword);
        let container = definition.map_or(&[][..], |d| d.container());
        let known =
            |name: &String| matches!(name.as_str(), "@graph" | "@language" | "@list" | "@set");
        // A JSON literal keeps its content whole.
        let json = definition.is_some_and(|d| d.type_mapping() == Some("@json"));
        if !container.iter().all(known) || json && !container.is_empty() {
            return Err(dropped("JSON-LD container is not followed", key));
        }
        if json {
            states = true;
            continue;
        }
        if has_null(child) {
            return Err(dropped("null JSON-LD value", key));
        }
        if keyword && !graph {
            continue;
        }
        let holds = |name: &str| container.iter().any(|c| c == name);
        match child {
            // The keys of a language map are data, and expansion refuses other values
            // than strings.
            Value::Object(map) if holds("@language") => {
                let lost = |value: &Value| has_null(value) || is_empty(value);
                if map.is_empty() || map.values().any(lost) {
                    return Err(dropped("empty JSON-LD language map", key));
                }
            }
            _ => check_terms(
                child,
                &Place {
                    typed: &active,
                    nested: &nested,
                    property: definition,
                    at: if graph || holds("@graph") {
                        At::Graph
                    } else {
                        At::Property
                    },
                },
                loader,
            )?,
        }
    }
    if has_language && !has_value {
        return Err(dropped("JSON-LD language without a value", "@language"));
    }
    if place.at != At::Property && (has_value || !states) {
        return Err(dropped("JSON-LD node states nothing", &value.to_string()));
    }
    Ok(())
}

/// The one member that states the types of `object`.
fn type_key<'a>(
    object: &'a serde_json::Map<String, Value>,
    active: &ActiveContext,
) -> Result<Option<&'a String>, JsonLdRefusal> {
    let is_type = |key: &&String| {
        *key != "@context" && active.expand_iri(key, false, true).as_deref() == Some("@type")
    };
    let mut keys = object.keys().filter(is_type);
    match (keys.next(), keys.next()) {
        (_, Some(second)) => Err(dropped("ambiguous JSON-LD type", second)),
        (first, None) => Ok(first),
    }
}

/// Whether `value` is `null` or an array that holds one at any depth.
fn has_null(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(has_null),
        other => other.is_null(),
    }
}

/// Whether `value` is an array that holds nothing at any depth.
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().all(is_empty),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn document(context: Value, members: Value) -> Value {
        let mut document = json!({"@context": [{
            "id": "@id", "type": "@type", "ex": "urn:ex:",
            "Kind": {"@id": "ex:Kind", "@context": {"scoped": "ex:scoped"}},
            "name": "ex:name", "link": {"@id": "ex:link", "@type": "@id"},
            "raw": {"@id": "ex:raw", "@type": "@json"},
            "label": {"@id": "ex:label", "@container": "@language"},
            "parts": {"@id": "ex:parts", "@container": "@graph"},
            "byIndex": {"@id": "ex:byIndex", "@container": "@index"}
        }, context]});
        for (key, value) in members.as_object().unwrap() {
            document[key] = value.clone();
        }
        document
    }

    #[test]
    fn keeps_documents_that_expand_in_full() {
        for members in [
            json!({"name": "a", "link": "urn:b", "id": "urn:a"}),
            json!({"type": "Kind", "scoped": {"name": ["a", {"@value": "b"}]}}),
            json!({"raw": {"unmapped": null, "n": [null, 1]}}),
            json!({"label": {"en": "a", "fr": ["b"]}}),
            json!({"parts": {"name": "a"}}),
            json!({"urn:full": [], "@graph": [{"id": "_:b", "name": "a"}]}),
            json!({"name": {"@value": "a", "@language": "en", "@direction": "ltr"}}),
            json!({"link": {"id": "urn:b"}, "parts": [{"id": "urn:c", "type": "Kind"}]}),
        ] {
            assert_eq!(
                check(&document(json!({}), members.clone()), &[]),
                Ok(()),
                "{members}"
            );
        }
        let vocabulary = json!({"@vocab": "urn:vocab:"});
        assert_eq!(
            check(
                &document(vocabulary, json!({"other": "a", "type": "Other"})),
                &[]
            ),
            Ok(())
        );
    }

    #[test]
    fn refuses_members_that_expansion_drops() {
        for members in [
            json!({"other": "a"}),
            json!({"link": {"id": "urn:b", "other": "a"}}),
            json!({"name": null}),
            json!({"name": ["a", null]}),
            json!({"name": ["a", [null]]}),
            json!({"label": {"en": ["a", null]}}),
            json!({"type": "Kind", "@type": "Kind"}),
            json!({"@nest": {"name": "a"}}),
            json!({"type": ["Kind", "@Other"]}),
            json!({"link": {"type": "@Other"}}),
            json!({"name": {"@value": "a", "@type": "@Other"}}),
            json!({"name": {"@language": "en"}}),
            json!({"id": "urn:a"}),
            json!({"@value": "a"}),
            json!({"parts": {"id": "urn:a"}}),
            json!({"parts": [{"name": "a"}, {"@value": "a"}]}),
            json!({"@graph": [{"name": "a"}, {"id": "urn:a"}]}),
            json!({"@graph": [{"@value": "a"}]}),
            json!({"@graph": [{"name": "a"}, {"id": "urn:a", "type": []}]}),
            json!({"@graph": [{"id": "urn:a", "@graph": [{"name": "a"}]}]}),
            json!({"id": "urn:a", "@graph": [], "name": [[]]}),
            json!({"parts": {"id": "urn:a", "name": []}}),
            json!({"link": {"id": "_:not valid", "name": "a"}}),
            json!({"link": {"id": "_:"}}),
            json!({"link": {"type": "_:a b"}}),
            json!({"type": ["Kind", "@json"]}),
            json!({"label": {}}),
            json!({"label": {"en": []}}),
            json!({"@graph": [{"@list": ["a"]}]}),
            json!({"name": "a", "@included": [{"id": "urn:a"}]}),
            json!({"name": {"@value": null}}),
            json!({"label": {"en": null}}),
            json!({"type": "Other"}),
            json!({"type": ["Kind", "Other"]}),
            json!({"id": "relative", "name": "a"}),
            json!({"name": {"@value": "a", "@language": "not a tag"}}),
            json!({"@graph": ["a"]}),
            json!({"parts": "a"}),
            json!({"link": "relative"}),
            json!({"scoped": "a"}),
            // A type-scoped term does not apply to a nested node.
            json!({"type": "Kind", "link": {"scoped": "a"}}),
            json!({"@unknown": "a"}),
            json!({"name": {"@value": "a", "@index": "b"}}),
            json!({"byIndex": {"b": "a"}}),
        ] {
            assert!(
                matches!(
                    check(&document(json!({}), members.clone()), &[]),
                    Err(JsonLdRefusal::Dropped(_))
                ),
                "{members}"
            );
        }
        for context in [json!({"name": null}), json!(null)] {
            assert!(matches!(
                check(&document(context, json!({"name": "a"})), &[]),
                Err(JsonLdRefusal::Dropped(_))
            ));
        }
    }

    // Expansion drops a term that its context maps to null, and says nothing about it.
    #[test]
    fn a_type_scoped_context_ends_at_the_next_node() {
        let context = json!({
            "scoped": null, "kind": "@type",
            "Kind": {"@id": "ex:Kind", "@context": {"scoped": "ex:scoped"}},
            "Hides": {"@id": "ex:Hides", "@context": {"name": null}},
            "byType": {"@id": "ex:byType", "@container": "@type"},
            "nest": "@nest", "none": "@none", "Gone": null,
            "both": {"@id": "ex:both", "@type": "@json", "@container": "@language"}
        });
        let check = |members: Value| check(&document(context.clone(), members), &[]);
        for members in [
            json!({"type": "Kind", "scoped": "a"}),
            json!({"kind": "Kind", "scoped": "a"}),
            json!({"type": "Hides", "link": {"name": "a"}}),
        ] {
            assert_eq!(check(members.clone()), Ok(()), "{members}");
        }
        for members in [
            json!({"scoped": "a"}),
            json!({"type": "Kind", "link": {"scoped": "a"}}),
            json!({"type": "Kind", "link": [{"id": "urn:b", "scoped": "a"}]}),
            json!({"type": "Hides", "name": "a"}),
            json!({"kind": "Hides", "name": "a"}),
            json!({"byType": {"Hides": {"name": "a"}}}),
            json!({"nest": {"name": "a"}}),
            json!({"type": "Hides", "link": {"@value": "b", "name": "a"}}),
            json!({"name": "a", "type": "Gone"}),
            json!({"name": "a", "none": "b"}),
            json!({"both": null}),
        ] {
            assert!(
                matches!(check(members.clone()), Err(JsonLdRefusal::Dropped(_))),
                "{members}"
            );
        }
    }

    // With a vocabulary every other name has a mapping, except one shaped like a keyword.
    #[test]
    fn keyword_shaped_names_are_refused_under_a_vocabulary() {
        let check =
            |members: Value| check(&document(json!({"@vocab": "urn:vocab:"}), members), &[]);
        assert_eq!(
            check(json!({"link": {"admin": true, "type": "Admin"}})),
            Ok(())
        );
        for members in [
            json!({"link": {"@admin": true}}),
            json!({"link": {"@default": true}}),
            json!({"link": {"type": "@Admin"}}),
        ] {
            assert!(
                matches!(check(members.clone()), Err(JsonLdRefusal::Dropped(_))),
                "{members}"
            );
        }
    }

    #[test]
    fn expansion_refuses_a_blank_node_datatype() {
        let members = json!({"name": {"@value": "a", "@type": "_:b"}});
        assert!(matches!(
            check(&document(json!({}), members), &[]),
            Err(JsonLdRefusal::Expansion(_))
        ));
    }

    #[test]
    fn contexts_that_set_propagation_are_refused() {
        let one = json!({"@propagate": false, "name": "urn:name"});
        for context in [one.clone(), json!([{"id": "@id"}, [one]])] {
            let inline = json!({"@context": context.clone(), "name": "a"});
            assert!(matches!(
                check(&inline, &[]),
                Err(JsonLdRefusal::Dropped(_))
            ));
            let url = "https://example.org/context";
            let remote = json!({ "@context": context }).to_string();
            assert!(matches!(
                check(&json!({"@context": url, "name": "a"}), &[(url, &remote)]),
                Err(JsonLdRefusal::Expansion(_))
            ));
        }
    }

    #[test]
    fn remote_contexts_come_only_from_the_caller() {
        let url = "https://example.org/context";
        let vc = json!({"@context": url, "name": "a"});
        let context = r#"{"@context": {"name": "urn:name"}}"#;
        assert_eq!(check(&vc, &[(url, context)]), Ok(()));
        assert!(matches!(check(&vc, &[]), Err(JsonLdRefusal::Expansion(e)) if e.contains(url)));
    }

    #[test]
    fn the_expanded_form_holds_the_whole_document_and_no_context() {
        let url = "https://example.org/context";
        let context = r#"{"@context": {"name": "urn:name", "Kind": "urn:Kind"}}"#;
        let vc = json!({"@context": url, "@id": "urn:a", "@type": "Kind", "name": "a"});
        let expanded = expand(&vc, &[(url, context)]).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&expanded).unwrap(),
            json!([{"@id": "urn:a", "@type": ["urn:Kind"], "urn:name": [{"@value": "a"}]}])
        );
        let unmapped = json!({"@context": url, "name": "a", "other": "b"});
        for (document, contexts) in [(&vc, &[][..]), (&unmapped, &[(url, context)])] {
            let refusal = check(document, contexts).unwrap_err();
            assert_eq!(expand(document, contexts), Err(refusal));
        }
    }

    // The reader has to find the member in the document.
    #[test]
    fn a_refusal_names_the_reason_and_the_member() {
        for (members, message) in [
            (json!({"other": 1}), r#"unmapped JSON-LD property: "other""#),
            (
                json!({"name": {"@value": "a", "@index": "b"}}),
                r#"JSON-LD index is not RDF: "\"b\"""#,
            ),
            (
                json!({"parts": "a"}),
                r#"JSON-LD graph item is not a node: "{\"@value\":\"a\"}""#,
            ),
            (
                json!({"name": "a", "@included": [{"name": "b"}]}),
                r#"JSON-LD keyword is not followed: "@included""#,
            ),
        ] {
            let refusal = check(&document(json!({}), members), &[]).unwrap_err();
            assert_eq!(refusal.to_string(), message);
        }
    }

    // Expansion keeps such a member, but RDF has no property without a valid IRI.
    #[test]
    fn a_property_that_is_no_iri_is_refused() {
        let members = json!({"ex:not valid": "a"});
        let refusal = check(&document(json!({}), members), &[]).unwrap_err();
        assert_eq!(
            refusal.to_string(),
            r#"unmapped JSON-LD property: "urn:ex:not valid""#
        );
    }

    #[test]
    fn a_node_with_a_property_and_a_graph_is_kept() {
        // Members are read in the order of their names, and this one is before `@graph`.
        let context = json!({"1st": "ex:first"});
        let members = json!({"1st": "a", "@graph": [{"name": "b"}]});
        assert_eq!(check(&document(context, members), &[]), Ok(()));
    }

    #[test]
    fn limits_apply_before_expansion() {
        let nested = |depth| (0..depth).fold(json!("a"), |v, _| json!({"urn:p": v}));
        assert_eq!(check(&nested(MAX_DEPTH), &[]), Ok(()));
        let limit = |document: Value| {
            assert!(matches!(
                check(&document, &[]),
                Err(JsonLdRefusal::Limit(_))
            ));
        };
        limit(nested(MAX_DEPTH + 1));
        limit(json!({"urn:p": vec![0; MAX_VALUES]}));
        let members = |count| (0..count).map(|i| (format!("urn:{i}"), json!(1))).collect();
        assert_eq!(check(&Value::Object(members(5_000)), &[]), Ok(()));
        limit(Value::Object(members(6_000)));
        limit(json!({"@context": {"a": "x".repeat(MAX_INLINE_CONTEXT_BYTES)}}));
        let term = format!("urn:{}", "x".repeat(MAX_INLINE_CONTEXT_BYTES / 2));
        let uses = |count| json!({"@context": {"a": term}, "a": vec![json!({"a": 1}); count]});
        assert_eq!(check(&uses(100), &[]), Ok(()));
        assert!(matches!(
            check(&uses(2_000), &[]),
            Err(JsonLdRefusal::Expansion(why)) if why.contains("too much text")
        ));
    }

    #[test]
    fn a_document_may_reach_each_limit() {
        let object =
            |members: usize| -> Value { (0..members).map(|i| (i.to_string(), json!(1))).collect() };
        let arrays = |depth| (0..depth).fold(json!(1), |value, _| json!([value]));
        let context = |bytes| json!({"@context": "x".repeat(bytes - 2)});
        // The objects below have 2 * side * side = MAX_MEMBER_COMPARISONS.
        let side = 4096;
        for (largest, over, limit) in [
            (
                json!(vec![1; MAX_VALUES - 1]),
                json!(vec![1; MAX_VALUES]),
                "number of values",
            ),
            (arrays(MAX_DEPTH), arrays(MAX_DEPTH + 1), "nesting depth"),
            (
                context(MAX_INLINE_CONTEXT_BYTES),
                context(MAX_INLINE_CONTEXT_BYTES + 1),
                "inline context size",
            ),
            (
                json!([object(side), object(side)]),
                json!([object(side), object(side), object(1)]),
                "members in one object",
            ),
        ] {
            assert_eq!(check_limits(&largest), Ok(()), "{limit}");
            assert_eq!(check_limits(&over), Err(JsonLdRefusal::Limit(limit)));
        }
    }

    // The contexts and the document could each nest a little less than what is allowed for one.
    #[test]
    fn the_nesting_of_all_contexts_counts_together() {
        let text = |depth: usize| "[".repeat(depth) + &"]".repeat(depth);
        let (full, less) = (text(MAX_UNTRUSTED_NESTING), text(MAX_UNTRUSTED_NESTING - 1));
        let document = json!([]);
        let cost = |second: &str| check_cost(&document, &[("urn:a", &full), ("urn:b", second)]);
        assert_eq!(cost(&less), Ok(()));
        assert!(matches!(
            cost(&full),
            Err(JsonLdRefusal::Expansion(why)) if why.contains("chained too deeply")
        ));
    }
}
