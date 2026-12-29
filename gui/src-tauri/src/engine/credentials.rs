use oxjsonld::{JsonLdParser, JsonLdRemoteDocument};
use sparq_core::Graph;
use sparq_jsonld::json::{check_nesting, Json, MAX_UNTRUSTED_NESTING};
use sparq_jsonld::untrusted::{
    check_untrusted_jsonld, check_untrusted_jsonld_with_contexts, limited,
};
use std::fmt::Write;
use std::sync::{Arc, OnceLock};

const CONTEXTS: &[(&str, &str)] = &[
    (
        "https://www.w3.org/ns/credentials/v2",
        include_str!("../../../app/src/lib/contexts/credentials-v2.json"),
    ),
    (
        "https://www.w3.org/2018/credentials/v1",
        include_str!("../../../app/src/lib/contexts/credentials-v1.json"),
    ),
    (
        "https://w3id.org/security/data-integrity/v2",
        include_str!("../../../app/src/lib/contexts/data-integrity-v2.json"),
    ),
    (
        "https://w3id.org/security/data-integrity/v1",
        include_str!("../../../app/src/lib/contexts/data-integrity-v1.json"),
    ),
    (
        "https://w3id.org/security/multikey/v1",
        include_str!("../../../app/src/lib/contexts/multikey-v1.json"),
    ),
    (
        "https://www.w3.org/ns/did/v1",
        include_str!("../../../app/src/lib/contexts/did-v1.json"),
    ),
];

const JWT: &str = "Signed JWT credentials cannot be imported yet.";

// Only these two content errors can be shown for an approved file.
pub(super) enum ImportError {
    Refused(String),
    Parse(String),
}

impl From<String> for ImportError {
    fn from(message: String) -> Self {
        Self::Parse(message)
    }
}

impl ImportError {
    pub(super) fn message(self) -> String {
        match self {
            Self::Refused(message) | Self::Parse(message) => message,
        }
    }
}

fn unknown(url: &str) -> ImportError {
    ImportError::Refused(format!(
        "Unknown context <{url}>. Put the context in the document, or import the credential as Turtle or N-Quads."
    ))
}

fn envelope(value: &Json) -> bool {
    let id = value
        .get("id")
        .or_else(|| value.get("@id"))
        .and_then(Json::as_str);
    let kind = value.get("type").or_else(|| value.get("@type"));
    let matches = |v: &Json| {
        matches!(
            v.as_str(),
            Some(
                "EnvelopedVerifiableCredential"
                    | "EnvelopedVerifiablePresentation"
                    | "https://www.w3.org/2018/credentials#EnvelopedVerifiableCredential"
                    | "https://www.w3.org/2018/credentials#EnvelopedVerifiablePresentation"
            )
        )
    };
    id.is_some_and(|s| s.starts_with("data:"))
        && match kind {
            Some(Json::Arr(types)) => types.iter().any(matches),
            Some(t) => matches(t),
            None => false,
        }
}

fn has_envelope(value: &Json) -> bool {
    match value {
        Json::Obj(entries) => {
            envelope(value) || entries.iter().any(|(_, child)| has_envelope(child))
        }
        Json::Arr(items) => items.iter().any(has_envelope),
        _ => false,
    }
}

fn names_context(value: &Json, context: bool) -> bool {
    match value {
        Json::Str(_) => context,
        Json::Obj(entries) => entries
            .iter()
            .any(|(key, child)| names_context(child, key == "@context")),
        Json::Arr(items) => items.iter().any(|item| names_context(item, context)),
        _ => false,
    }
}

const ENVELOPE_QUERY: &str = r#"
    ASK {
        VALUES ?type {
            <https://www.w3.org/2018/credentials#EnvelopedVerifiableCredential>
            <https://www.w3.org/2018/credentials#EnvelopedVerifiablePresentation>
        }
        { ?id a ?type } UNION { GRAPH ?g { ?id a ?type } }
        FILTER(STRSTARTS(STR(?id), "data:"))
    }"#;

const LITERAL_QUERY: &str = r#"
    ASK {
        { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } }
        FILTER(DATATYPE(?o) = <http://www.w3.org/1999/02/22-rdf-syntax-ns#JSON>)
    }"#;

pub(super) fn parse(text: &str, format: &str, preserve: bool) -> Result<Graph, ImportError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let start = text.trim_start();
    if start.starts_with("eyJ") && start.split('.').nth(2).is_some() {
        return Err(ImportError::Refused(JWT.into()));
    }
    let jsonld = matches!(format, "jsonld" | "json-ld" | "application/ld+json");
    if start.starts_with(['{', '['])
        && (jsonld || text.contains("data:") || text.contains("\\u"))
        && check_nesting(text.as_bytes(), MAX_UNTRUSTED_NESTING).is_ok()
    {
        if let Ok(value) = Json::parse(text) {
            let context = value.get("@context");
            let imported = context
                .and_then(|c| c.get("@import"))
                .and_then(Json::as_str);
            let result = if names_context(&value, false) || imported.is_some() {
                load(text, imported, preserve)
            } else {
                plain(text, "jsonld", preserve)
            };
            // A pasted envelope can arrive with the default format still selected.
            if let Ok(graph) = &result {
                // An envelope whose terms no context defines leaves no statements. In a JSON
                // literal it is data.
                if sparq_engine::ask(graph, ENVELOPE_QUERY)?
                    || (has_envelope(&value) && !sparq_engine::ask(graph, LITERAL_QUERY)?)
                {
                    return Err(ImportError::Refused(JWT.into()));
                }
            }
            if jsonld {
                return result;
            }
        }
    }
    plain(text, format, preserve)
}

fn plain(text: &str, format: &str, preserve: bool) -> Result<Graph, ImportError> {
    if preserve {
        Graph::load_dataset(text, format)
    } else {
        Graph::load_str(text, format)
    }
    .map_err(ImportError::Parse)
}

// Mirror the private wasm context loader's combined recursion and output budgets.
fn load(text: &str, imported: Option<&str>, preserve: bool) -> Result<Graph, ImportError> {
    let mut remote = Vec::new();
    let mut total = 0;
    let mut length = text.len();
    for &(url, doc) in CONTEXTS {
        total += check_untrusted_jsonld(doc.as_bytes())
            .map_err(|e| e.to_string())?
            .total();
        length += doc.len();
        remote.push((url, doc.as_bytes()));
    }
    total += check_untrusted_jsonld_with_contexts(text.as_bytes(), 0, &remote)
        .map_err(|e| {
            // The guard rejects @import before the callback sees its URL.
            if e.message.contains("@import is not accepted") {
                if let Some(url) =
                    imported.filter(|url| !CONTEXTS.iter().any(|(key, _)| key == url))
                {
                    return unknown(url);
                }
            }
            ImportError::Parse(format!("invalid JSON-LD: {e}"))
        })?
        .total();
    let budget = 2 * MAX_UNTRUSTED_NESTING;
    if total > budget {
        return Err(format!("the document and its supplied contexts together nest or chain term definitions more than {budget} deep").into());
    }
    let missing = Arc::new(OnceLock::new());
    let capture = Arc::clone(&missing);
    let parser = JsonLdParser::new()
        .for_slice(text.as_bytes())
        .with_load_document_callback(move |url, _| {
            let (_, doc) = CONTEXTS
                .iter()
                .find(|(key, _)| *key == url)
                .ok_or_else(|| {
                    let _ = capture.set(url.to_owned());
                    "unknown context"
                })?;
            Ok(JsonLdRemoteDocument {
                document: doc.as_bytes().to_vec(),
                document_url: url.into(),
            })
        });
    // Graph's public dataset constructor accepts N-Quads, including blank graph names.
    let mut dataset = String::new();
    for quad in limited(length, parser) {
        let quad = quad.map_err(|error| match missing.get() {
            Some(url) => unknown(url),
            None => ImportError::Parse(error),
        })?;
        writeln!(dataset, "{} .", quad).expect("writing to a string");
    }
    plain(&dataset, "nquads", preserve)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::load_text;

    fn import(text: &str) -> Result<String, String> {
        load_text(text.into(), "jsonld".into(), true).map(|doc| doc.nquads)
    }

    #[test]
    fn same_quads_as_the_browser() {
        for (input, expected) in [
            (
                include_str!("../../../app/test-support/credentials/v1.jsonld"),
                include_str!("../../../app/test-support/credentials/v1.nq"),
            ),
            (
                include_str!("../../../app/test-support/credentials/v2.jsonld"),
                include_str!("../../../app/test-support/credentials/v2.nq"),
            ),
        ] {
            let mut result = import(input).unwrap();
            // The parser allocates fresh labels for the proof and its graph.
            if let Some(line) = result.lines().find(|line| line.starts_with("_:")) {
                let terms: Vec<_> = line.split_whitespace().collect();
                result = result
                    .replace(terms[0], "_:proof")
                    .replace(terms[3], "_:graph");
            }
            let mut lines: Vec<_> = result.lines().collect();
            lines.sort();
            assert_eq!(lines.join("\n"), expected.trim());
        }
    }

    #[test]
    fn known_and_scoped_contexts() {
        for (url, _) in CONTEXTS {
            let text = format!(r#"{{"@context":"{url}","id":"urn:s","urn:p":"here"}}"#);
            assert!(import(&text).unwrap().contains("<urn:s> <urn:p>"));
        }
        let url = "https://missing.example/context";
        for doc in [
            serde_json::json!({"@context":url}),
            serde_json::json!({"@context":[CONTEXTS[0].0,url]}),
            serde_json::json!({"@context":{"@import":url}}),
            serde_json::json!({"@graph":[{"@context":url}]}),
            serde_json::json!({"@context":{"term":{"@id":"urn:p","@context":url}}}),
        ] {
            assert_eq!(
                import(&doc.to_string()).unwrap_err(),
                unknown(url).message()
            );
        }
    }

    #[test]
    fn json_literals_keep_context_urls_as_data() {
        for url in [CONTEXTS[0].0, "https://missing.example/context"] {
            let embedded = serde_json::json!({"@context":url,"type":"VerifiableCredential"});
            let doc = serde_json::json!({
                "@context":{"schema":{"@id":"urn:schema","@type":"@json"}},
                "@id":"urn:pass",
                "schema":embedded,
            });
            let result = import(&doc.to_string()).unwrap();
            let literal = serde_json::to_string(&embedded.to_string()).unwrap();
            assert!(result.contains(&literal), "{result}");
        }
    }

    #[test]
    fn unchecked_preserve_folds_proofs() {
        let text = include_str!("../../../app/test-support/credentials/v2.jsonld");
        let doc = load_text(text.into(), "jsonld".into(), false).unwrap();
        let graph = Graph::load_dataset(&doc.nquads, "nquads").unwrap();
        assert!(graph.named().is_empty());
        assert_eq!(graph.len(), 12);
    }

    fn fixture(key: &str) -> String {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../../app/test-support/credentials/envelopes.json"
        ))
        .unwrap();
        cases[key].to_string()
    }

    #[test]
    fn literal_envelope_is_data() {
        assert!(import(&fixture("literal"))
            .unwrap()
            .contains("EnvelopedVerifiableCredential"));
    }

    #[test]
    fn literal_import_reports_the_input_guard() {
        assert!(import(&fixture("literalImport"))
            .unwrap_err()
            .contains("@import is not accepted"));
    }

    #[test]
    fn refuses_enveloped_presentations() {
        for key in [
            "presentation",
            "bare",
            "bareInArray",
            "bareInGraph",
            "withoutOwnContext",
            "underVersion1",
        ] {
            assert_eq!(import(&fixture(key)).unwrap_err(), JWT);
        }
    }

    #[test]
    fn refuses_aliased_envelope_in_named_graph() {
        assert_eq!(import(&fixture("aliased")).unwrap_err(), JWT);
    }

    #[test]
    fn compressed_files_use_the_same_loader_and_only_return_content_refusals() {
        use crate::engine::{load_approved_path, EngineState, LOAD_FAILED_MESSAGE};
        use std::io::Write;

        let state = EngineState::new();
        let path =
            std::env::temp_dir().join(format!("credentials-{}.jsonld.gz", std::process::id()));
        let read = |text: &str| {
            let file = std::fs::File::create(&path).unwrap();
            let mut writer = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            writer.write_all(text.as_bytes()).unwrap();
            writer.finish().unwrap();
            let approved = state.approve(&path).unwrap();
            load_approved_path(&state, &approved, "jsonld", true, |_| {})
        };
        let doc = read(include_str!(
            "../../../app/test-support/credentials/v2.jsonld"
        ))
        .unwrap();
        assert_eq!(doc.count, 12);
        assert_eq!(read("eyJabc.a.b").unwrap_err(), JWT);
        assert_eq!(read("\u{feff}eyJabc.a.b").unwrap_err(), JWT);
        let marked = concat!(
            "\u{feff}",
            include_str!("../../../app/test-support/credentials/v2.jsonld")
        );
        assert_eq!(read(marked).unwrap().count, 12);
        let err = read(r#"{"@context":"https://missing.example/context"}"#).unwrap_err();
        assert!(err.contains("https://missing.example/context"));
        assert_eq!(read("{").unwrap_err(), LOAD_FAILED_MESSAGE);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn refuses_signed_envelopes_and_excessive_nesting() {
        for text in [
            "eyJabc.a.b",
            "eyJabc.a.b~abc~",
            r#"{"id":"data:application/vc+jwt,eyJabc.a.b","type":["EnvelopedVerifiableCredential"]}"#,
        ] {
            assert_eq!(import(text).unwrap_err(), JWT);
        }
        let deep = format!(
            r#"{{"@context":"{}","urn:p":{}0{}}}"#,
            CONTEXTS[0].0,
            "[".repeat(130),
            "]".repeat(130)
        );
        assert!(import(&deep).unwrap_err().contains("nest too deeply"));
    }
}
