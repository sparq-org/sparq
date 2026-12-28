//! Refuses JSON-LD members that expansion would leave out of the signed RDF.
//!
//! An `rdfc` cryptosuite signs the RDF of a credential. JSON-LD expansion silently drops a
//! member whose term has no mapping, a `null` value and a relative type, so the signature
//! says nothing about them. [`check`] refuses such a document.
//!
//! The signature covers the RDF, so the `@context` decides what a member name means.
//! Before an application reads the JSON members of a credential whose proof verified, it
//! must also compare the `@context` values, at every level, with those it expects. An
//! empty array is accepted, although it adds nothing to the RDF.

use std::borrow::Cow;
use std::cell::RefCell;

use serde_json::Value;
use sparq_jsonld::{
    context::ActiveContext, loader::RemoteDocument, DocumentLoader, Json, JsonLdError,
    JsonLdErrorCode, JsonLdOptions,
};

/// The deepest nesting of arrays and objects [`check`] accepts.
pub const MAX_DEPTH: usize = 64;
/// The most object members and array items [`check`] accepts.
pub const MAX_VALUES: usize = 65_536;
/// The most bytes of inline `@context` definitions [`check`] accepts.
pub const MAX_INLINE_CONTEXT_BYTES: usize = 64 * 1024;

// Expansion maps an otherwise unmapped term into this vocabulary, which marks it.
const UNMAPPED: &str = "urn:sparq:unmapped-term:";

/// Why [`check`] refused a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonLdRefusal {
    /// The document exceeds one of the limits of this module.
    Limit(&'static str),
    /// Expansion failed, for example because a remote context was not supplied.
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
/// is fetched, and a URL which is not held is refused by name.
///
/// Language, index and id maps are read by their container. `@index` values and index map
/// keys do not reach RDF, so they are refused. `@direction` does not reach RDF either, but
/// is accepted because the VC data model uses it. `@propagate`, `@nest` and type maps are
/// refused, because this check does not follow them.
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

/// [`check`] with the contexts held by `loader`.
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
    check_terms(document, &ActiveContext::new(None), loader)
}

fn parse(value: &Value) -> Result<Json, JsonLdRefusal> {
    Json::parse(&value.to_string()).map_err(|e| JsonLdRefusal::Expansion(e.to_string()))
}

fn check_limits(document: &Value) -> Result<(), JsonLdRefusal> {
    let mut values = 0;
    let mut context_bytes = 0;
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
                pending.extend(object.values().map(|child| (child, depth + 1)));
            }
            Value::Array(items) => pending.extend(items.iter().map(|child| (child, depth + 1))),
            _ => (),
        }
    }
    Ok(())
}

/// Refuse what the expanded form shows will not become RDF as written.
fn check_expanded(value: &Json) -> Result<(), JsonLdRefusal> {
    let iri = |text: &str| !text.starts_with(UNMAPPED) && oxrdf::NamedNode::new(text).is_ok();
    let node = |id: &Json| {
        id.as_str()
            .is_some_and(|id| id.starts_with("_:") || iri(id))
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
                let kept = |kind: &&Json| node(kind) || kind.as_str() == Some("@json");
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

/// Refuse members with no mapping of their own in the source document, which includes
/// terms that a context maps to `null`. Processes local, type-scoped and property-scoped
/// contexts. `inherited` never holds a type-scoped context, which ends at the next node.
fn check_terms(
    value: &Value,
    inherited: &ActiveContext,
    loader: &dyn DocumentLoader,
) -> Result<(), JsonLdRefusal> {
    let object = match value {
        Value::Object(object) => object,
        Value::Array(items) => {
            for item in items {
                check_terms(item, inherited, loader)?;
            }
            return Ok(());
        }
        _ => return Ok(()),
    };
    let process = |active: &ActiveContext, local: &Json| {
        active
            .process(local, None, loader, &JsonLdOptions::default())
            .map_err(|e| JsonLdRefusal::Expansion(e.to_string()))
    };
    let mut nested = Cow::Borrowed(inherited);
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
            if let Some(context) = nested.term_definition(term).and_then(|d| d.context()) {
                active = Cow::Owned(process(&active, context)?);
            }
        }
        if self::type_key(object, &active)? != type_key {
            return Err(dropped("ambiguous JSON-LD type", "@type"));
        }
    }
    for (key, child) in object {
        if key == "@context" {
            continue;
        }
        let keyword = matches!(
            key.as_str(),
            "@id"
                | "@type"
                | "@graph"
                | "@included"
                | "@value"
                | "@language"
                | "@direction"
                | "@list"
                | "@set"
                | "@index"
                | "@reverse"
        );
        let definition = active.term_definition(key);
        let mapped = match definition {
            Some(definition) => definition.iri().is_some(),
            None => active.vocabulary_mapping().is_some() || oxrdf::NamedNode::new(key).is_ok(),
        };
        if !keyword && !mapped {
            return Err(dropped("unmapped JSON-LD property", key));
        }
        let expanded = definition.and_then(|d| d.iri()).unwrap_or(key);
        let type_map = definition.is_some_and(|d| d.container().iter().any(|c| c == "@type"));
        if expanded == "@nest" || type_map {
            return Err(dropped("JSON-LD nesting is not followed", key));
        }
        // A JSON literal keeps its content whole.
        if key == "@value" && !child.is_null()
            || definition.is_some_and(|d| d.type_mapping() == Some("@json"))
        {
            continue;
        }
        if has_null(child) {
            return Err(dropped("null JSON-LD value", key));
        }
        // Expansion removes scalars that stand beside the nodes of a graph.
        let items = child.as_array().map_or(std::slice::from_ref(child), |a| a);
        if expanded == "@graph" && items.iter().any(|item| !item.is_object()) {
            return Err(dropped("JSON-LD graph item is not a node", key));
        }
        let container = |name: &str| {
            definition.is_some_and(|d| d.container().iter().any(|c| c.as_str() == name))
        };
        // An index map keeps the context of its node, type-scoped terms included.
        let base = if container("@index") && child.is_object() {
            &active
        } else {
            &nested
        };
        let scoped = match definition.and_then(|d| d.context()) {
            Some(Json::Raw(raw)) if raw == "null" => Cow::Owned(ActiveContext::new(None)),
            Some(context) => Cow::Owned(process(base, context)?),
            None => Cow::Borrowed(&**base),
        };
        let keyed = ["@language", "@index", "@id"].into_iter().any(container);
        match child {
            // The keys of these maps are data, not terms.
            Value::Object(map) if keyed => {
                for (entry, value) in map {
                    if has_null(value) {
                        return Err(dropped("null JSON-LD value", entry));
                    }
                    check_terms(value, &scoped, loader)?;
                }
            }
            _ => check_terms(child, &scoped, loader)?,
        }
    }
    Ok(())
}

/// The one member that states the types of `object`.
fn type_key<'a>(
    object: &'a serde_json::Map<String, Value>,
    active: &ActiveContext,
) -> Result<Option<&'a String>, JsonLdRefusal> {
    let is_type = |key: &&String| {
        *key == "@type" || active.term_definition(key).and_then(|d| d.iri()) == Some("@type")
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
            "nest": "@nest"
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
        ] {
            assert!(
                matches!(check(members.clone()), Err(JsonLdRefusal::Dropped(_))),
                "{members}"
            );
        }
    }

    #[test]
    fn contexts_that_set_propagation_are_refused() {
        let context = json!({"@propagate": false, "name": "urn:name"});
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

    #[test]
    fn remote_contexts_come_only_from_the_caller() {
        let url = "https://example.org/context";
        let vc = json!({"@context": url, "name": "a"});
        let context = r#"{"@context": {"name": "urn:name"}}"#;
        assert_eq!(check(&vc, &[(url, context)]), Ok(()));
        assert!(matches!(check(&vc, &[]), Err(JsonLdRefusal::Expansion(e)) if e.contains(url)));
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
        limit(json!({"@context": {"a": "x".repeat(MAX_INLINE_CONTEXT_BYTES)}}));
    }
}
