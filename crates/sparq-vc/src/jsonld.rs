//! Refuses JSON-LD members that expansion would leave out of the signed RDF.
//!
//! An `rdfc` cryptosuite signs the RDF of a credential. JSON-LD expansion silently drops a
//! member whose term has no mapping, a `null` value and a relative type, so the signature
//! says nothing about them. [`check`] refuses such a document. An application may then use
//! the JSON members of a credential whose proof verified.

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
/// is accepted because the VC data model uses it.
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
/// contexts.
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
    let mut active = Cow::Borrowed(inherited);
    if let Some(context) = object.get("@context") {
        active = Cow::Owned(process(&active, &parse(context)?)?);
    }
    if let Some(types) = object.get("type").or_else(|| object.get("@type")) {
        let types = types.as_array().map_or(std::slice::from_ref(types), |a| a);
        let mut terms: Vec<_> = types.iter().filter_map(Value::as_str).collect();
        terms.sort_unstable();
        let before_types = active.clone();
        for term in terms {
            if let Some(context) = before_types.term_definition(term).and_then(|d| d.context()) {
                active = Cow::Owned(process(&active, context)?);
            }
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
                | "@nest"
        );
        let definition = active.term_definition(key);
        let mapped = match definition {
            Some(definition) => definition.iri().is_some(),
            None => active.vocabulary_mapping().is_some() || oxrdf::NamedNode::new(key).is_ok(),
        };
        if !keyword && !mapped {
            return Err(dropped("unmapped JSON-LD property", key));
        }
        // A JSON literal keeps its content whole.
        if key == "@value" && !child.is_null()
            || definition.is_some_and(|d| d.type_mapping() == Some("@json"))
        {
            continue;
        }
        if child.is_null()
            || child
                .as_array()
                .is_some_and(|a| a.iter().any(Value::is_null))
        {
            return Err(dropped("null JSON-LD value", key));
        }
        // Expansion removes scalars that stand beside the nodes of a graph.
        let expanded = definition.and_then(|d| d.iri()).unwrap_or(key);
        let items = child.as_array().map_or(std::slice::from_ref(child), |a| a);
        if expanded == "@graph" && items.iter().any(|item| !item.is_object()) {
            return Err(dropped("JSON-LD graph item is not a node", key));
        }
        let scoped = match definition.and_then(|d| d.context()) {
            Some(Json::Raw(raw)) if raw == "null" => Cow::Owned(ActiveContext::new(None)),
            Some(context) => Cow::Owned(process(&active, context)?),
            None => Cow::Borrowed(&*active),
        };
        let keyed = definition.is_some_and(|d| {
            d.container()
                .iter()
                .any(|c| matches!(c.as_str(), "@language" | "@index" | "@id"))
        });
        match child {
            // The keys of these maps are data, not terms.
            Value::Object(map) if keyed => {
                for (entry, value) in map {
                    if value.is_null() {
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
