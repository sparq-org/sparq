//! JSON-LD ingest with caller-supplied contexts. [`Store::load_jsonld_with_contexts`]
//! folds graphs into the default graph. [`Store::load_dataset_with_contexts`] keeps
//! named graphs. Both methods resolve URLs only through the supplied documents.
//!
//! ## The gap this closes
//!
//! The lean wasm JSON-LD ingest path ([`Store::load`] with `"jsonld"`, sq-dvyi) drives
//! `oxjsonld` with **no** `LoadDocumentCallback`. A document whose `@context` is a URL
//! rather than an inline object — which is how essentially every real Verifiable
//! Credential is written (`"@context": "https://www.w3.org/2018/credentials/v1"`) —
//! therefore fails to parse with `No LoadDocumentCallback has been set to load remote
//! contexts`. That is what the site's VC import surface hit (sq-3p0z / PR #1091) and
//! worked around with an inline-`@context` sample plus an import-as-Turtle path.
//!
//! ## What this module does — and, precisely, what it does not
//!
//! It installs a `LoadDocumentCallback` backed by a **caller-supplied map** of
//! `contextUrl -> contextDocumentText`. Resolution is **fail-closed**: a URL the caller
//! did not supply is refused with an error naming that URL. The supplied map *is* the
//! allowlist, so enabling this feature grants the wasm module **no ambient network** —
//! it never opens a socket, and the bundle links no HTTP/fetch code. This matches the
//! deny-by-default posture `sparq_jsonld::NoopLoader` documents for the native pipeline.
//!
//! **The fetching stays in JS, and that is a constraint, not a preference.** `oxjsonld`'s
//! `LoadDocumentCallback` is a *synchronous* `Fn(&str, &_) -> Result<JsonLdRemoteDocument, _>`
//! (`oxjsonld::SliceJsonLdParser::with_load_document_callback`). The browser's `fetch` is
//! async and cannot be awaited from inside a synchronous Rust callback running on the wasm
//! stack, so a "fetch-backed loader" cannot live on this side of the boundary at all
//! (short of synchronous `XMLHttpRequest`, which blocks the main thread and is deprecated).
//! The workable split is therefore: **the host fetches (async, under whatever same-origin /
//! allowlist / CSP policy it enforces), this binding parses.** A caller that wants zero
//! network keeps working by passing contexts it already has on hand — a bundled asset, a
//! cache, or `IndexedDB`.
//!
//! Behind the non-default `jsonld-contexts` Cargo feature (which implies `jsonld`), so the
//! lean default bundle links none of this and the `wasm_bundle_bytes` baseline is
//! unchanged.

use std::collections::HashMap;
use std::fmt::Write;

use oxjsonld::{JsonLdParser, JsonLdRemoteDocument};

use sparq_core::dict::Dict;
use sparq_core::Graph;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::Store;

/// Bound what `oxjsonld` can be made to do before it parses anything: the recursion (nesting and
/// term-definition chains) of each of the document and the supplied contexts, on its own and all
/// together, since remote contexts are processed inside the context that names them, and the memory
/// and work that they take together. Returns the size of them all.
fn check_untrusted(text: &str, contexts: &HashMap<String, String>) -> Result<usize, String> {
    use sparq_jsonld::untrusted::{check_untrusted_jsonld, check_untrusted_jsonld_with_contexts};
    let mut total = 0;
    let mut remote = Vec::with_capacity(contexts.len());
    for (url, document) in contexts {
        total += check_untrusted_jsonld(document.as_bytes())
            .map_err(|e| format!("remote @context <{url}> is refused: {e}"))?
            .total();
        remote.push((url.as_str(), document.as_bytes()));
    }
    total += check_untrusted_jsonld_with_contexts(text.as_bytes(), 0, &remote)
        .map_err(|e| format!("invalid JSON-LD: {e}"))?
        .total();
    let budget = 2 * sparq_jsonld::json::MAX_UNTRUSTED_NESTING;
    if total > budget {
        return Err(format!(
            "the document and its supplied contexts together nest or chain term definitions more than {budget} deep"
        ));
    }
    Ok(remote.iter().fold(text.len(), |sum, (_, document)| sum + document.len()))
}

/// Turns the JS `contexts` argument — an ordered `[[url, documentText], …]` array, the same
/// pair-array shape `Store::serialize`'s `prefixes` argument uses — into the lookup map the
/// loader closure captures. A malformed element (not a 2-string array) is rejected rather
/// than silently dropped, so a bad map surfaces instead of producing a wrongly-parsed graph.
/// A duplicate URL takes its LAST value (last write wins), matching `prefixes_from_pairs`.
fn contexts_from_pairs(contexts: &js_sys::Array) -> Result<HashMap<String, String>, JsError> {
    let mut map = HashMap::with_capacity(contexts.length() as usize);
    for (i, entry) in contexts.iter().enumerate() {
        let pair: js_sys::Array = entry.dyn_into().map_err(|_| {
            JsError::new(&format!(
                "contexts[{}] must be a [url, documentText] array of two strings",
                i
            ))
        })?;
        let url = pair.get(0).as_string().ok_or_else(|| {
            JsError::new(&format!("contexts[{}][0] (the context URL) must be a string", i))
        })?;
        let document = pair.get(1).as_string().ok_or_else(|| {
            JsError::new(&format!(
                "contexts[{}][1] (the context document text) must be a string",
                i
            ))
        })?;
        map.insert(url, document);
    }
    Ok(map)
}

/// Use the same parser, context allowlist and budgets for both graph modes.
fn parse_jsonld_with_contexts(
    text: &str,
    contexts: HashMap<String, String>,
    dataset: bool,
) -> Result<Graph, String> {
    // `oxjsonld` recurses per nesting level and per term-definition link, so bound the document
    // and every context (which the host fetched from a URL the document named) first.
    let length = check_untrusted(text, &contexts)?;
    let parser = JsonLdParser::new()
        .for_slice(text.as_bytes())
        .with_load_document_callback(move |url, _options| {
            match contexts.get(url) {
                Some(document) => Ok(JsonLdRemoteDocument {
                    document: document.as_bytes().to_vec(),
                    document_url: url.to_string(),
                }),
                None => Err(format!("remote @context <{url}> was not supplied").into()),
            }
        });

    if dataset {
        // The dataset constructors of `sparq-core` read text, so hand the quads over as
        // N-Quads. It costs a second parse of a document already bounded above, and keeps
        // graph grouping (and its code in the bundle) in one place.
        let mut quads = String::new();
        for quad in sparq_jsonld::untrusted::limited(length, parser) {
            writeln!(quads, "{} .", quad?).map_err(|e| e.to_string())?;
        }
        return Graph::load_dataset(&quads, "nquads");
    }
    let mut dict = Dict::new();
    let mut triples = Vec::new();
    for quad in sparq_jsonld::untrusted::limited(length, parser) {
        let quad = quad?;
        triples.push([
            dict.intern(&quad.subject.into()),
            dict.intern(&quad.predicate.into()),
            dict.intern(&quad.object),
        ]);
    }
    Ok(Graph::from_parts(dict, triples))
}

#[wasm_bindgen]
impl Store {
    /// sq-yz27r (#3251): parses a JSON-LD document whose `@context` is given
    /// **by URL**, resolving those URLs from a caller-supplied `contexts` map.
    ///
    /// `contexts` is an ordered array of `[url, documentText]` string pairs — the context
    /// documents the host has already retrieved:
    ///
    /// ```js
    /// // The host fetches (async, under its OWN same-origin / allowlist policy) …
    /// const url = "https://www.w3.org/2018/credentials/v1";
    /// const ctx = await (await fetch(url)).text();
    /// // … and this binding parses, with no network of its own.
    /// const store = Store.loadJsonLdWithContexts(vcJsonText, [[url, ctx]]);
    /// ```
    ///
    /// **Fail-closed.** A `@context` URL the document references but `contexts` does not
    /// carry is an `Err` (`JsError`) naming that URL — the module has no network, so it
    /// cannot and does not go and get it. The supplied map is the whole allowlist.
    /// Consequently this method never performs I/O; it is the *parse* half of a
    /// fetch-then-parse split forced by `oxjsonld`'s synchronous `LoadDocumentCallback`
    /// (see the module docs). A malformed `contexts` element (not a 2-string array) also
    /// throws rather than being skipped.
    ///
    /// This folds named graphs into the default graph, like [`load`](Self::load).
    /// Use [`loadDatasetWithContexts`](Self::load_dataset_with_contexts) to keep them.
    /// Plain `Store.load(text, "jsonld")` accepts inline contexts.
    ///
    /// Compiled in only with the opt-in `jsonld-contexts` bundle feature; on a bundle
    /// without it this method is absent.
    #[wasm_bindgen(js_name = loadJsonLdWithContexts)]
    pub fn load_jsonld_with_contexts(
        text: &str,
        contexts: js_sys::Array,
    ) -> Result<Store, JsError> {
        load_with_contexts(text, &contexts, false)
    }

    /// Load JSON-LD with named graphs preserved as in [`loadDataset`](Self::load_dataset).
    /// Accepts the same `[url, documentText]` pairs and applies the same input limits as
    /// [`loadJsonLdWithContexts`](Self::load_jsonld_with_contexts). A missing context throws
    /// an error naming its URL. No network requests are made.
    #[wasm_bindgen(js_name = loadDatasetWithContexts)]
    pub fn load_dataset_with_contexts(
        text: &str,
        contexts: js_sys::Array,
    ) -> Result<Store, JsError> {
        load_with_contexts(text, &contexts, true)
    }
}

fn load_with_contexts(text: &str, contexts: &js_sys::Array, dataset: bool) -> Result<Store, JsError> {
    let graph = parse_jsonld_with_contexts(text, contexts_from_pairs(contexts)?, dataset)
        .map_err(|e| JsError::new(&e))?;
    Ok(Store { graph })
}

#[cfg(test)]
mod tests {
    // These run on the NATIVE target: they exercise `parse_jsonld_with_contexts`, the pure
    // core the `#[wasm_bindgen]` export delegates to (the export itself cannot run off-wasm
    // — `JsError::new` and `js_sys::Array` are wasm-bindgen imports). Same convention as
    // the other src/*.rs tests in this crate.
    use super::*;

    const VC_CONTEXT_URL: &str = "https://www.w3.org/2018/credentials/v1";

    /// A minimal stand-in for the real VC v1 context: enough term definitions to give the
    /// document below a fully-resolved set of IRIs.
    const VC_CONTEXT: &str = r#"{
      "@context": {
        "id": "@id",
        "type": "@type",
        "VerifiableCredential": "https://www.w3.org/2018/credentials#VerifiableCredential",
        "credentialSubject": {
          "@id": "https://www.w3.org/2018/credentials#credentialSubject",
          "@type": "@id"
        }
      }
    }"#;

    #[test]
    fn dataset_keeps_graph_names_and_reuses_their_dictionaries() {
        let doc = r#"{
          "@context":"https://www.w3.org/2018/credentials/v1",
          "@graph":[
            {"id":"urn:default","type":"VerifiableCredential"},
            {"id":"urn:g","@graph":[{"id":"urn:a","type":"VerifiableCredential"}]},
            {"id":"_:proof","@graph":[{"id":"urn:b","type":"VerifiableCredential"}]},
            {"id":"urn:g","@graph":[{"id":"urn:c","type":"VerifiableCredential"}]}
          ]
        }"#;
        let map = HashMap::from([(VC_CONTEXT_URL.to_owned(), VC_CONTEXT.to_owned())]);
        let dataset = parse_jsonld_with_contexts(doc, map.clone(), true).unwrap();
        assert_eq!(dataset.len(), 1);
        assert_eq!(dataset.named().len(), 2);
        assert_eq!(dataset.named()[0].1.len(), 2);
        assert!(matches!(dataset.named()[1].0, oxrdf::Term::BlankNode(_)));
        let flat = parse_jsonld_with_contexts(doc, map, false).unwrap();
        assert_eq!(flat.len(), 4);
        assert!(flat.named().is_empty());
        let Err(error) = parse_jsonld_with_contexts(doc, HashMap::new(), true) else {
            panic!("missing context");
        };
        assert!(error.contains(VC_CONTEXT_URL));
    }

    /// The shape that motivated the bead: a credential that names its `@context` only by
    /// URL. This is the load-bearing assertion — with the context supplied it parses and
    /// the terms resolve to the context's IRIs.
    #[test]
    fn remote_context_url_resolves_from_the_supplied_map() {
        let vc = r#"{
          "@context": "https://www.w3.org/2018/credentials/v1",
          "id": "http://example.org/creds/1",
          "type": "VerifiableCredential",
          "credentialSubject": {"id": "http://example.org/subject/alice"}
        }"#;
        let mut contexts = HashMap::new();
        contexts.insert(VC_CONTEXT_URL.to_string(), VC_CONTEXT.to_string());

        let g = parse_jsonld_with_contexts(vc, contexts, false).unwrap();
        // rdf:type + credentialSubject.
        assert_eq!(g.len(), 2, "both statements of the credential are interned");

        let nt =
            sparq_engine::construct_ntriples(&g, "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }")
                .unwrap();
        assert!(
            nt.contains("https://www.w3.org/2018/credentials#VerifiableCredential"),
            "the `type` term resolved through the remote context: {}",
            nt
        );
        assert!(
            nt.contains("https://www.w3.org/2018/credentials#credentialSubject"),
            "the `credentialSubject` term resolved through the remote context: {}",
            nt
        );
        assert!(
            nt.contains("http://example.org/subject/alice"),
            "the subject's `id` was coerced to an IRI node: {}",
            nt
        );
    }

    /// Fail-closed: the map is the allowlist. An unsupplied URL must be an `Err` naming
    /// that URL — never a silent partial parse (which would drop every term the context
    /// defines and hand back a plausible-looking but wrong graph).
    #[test]
    fn unsupplied_context_url_is_err_and_names_the_url() {
        let vc = r#"{
          "@context": "https://www.w3.org/2018/credentials/v1",
          "type": "VerifiableCredential"
        }"#;
        // `Graph` is not `Debug`, so unwrap the error arm by matching.
        let Err(err) = parse_jsonld_with_contexts(vc, HashMap::new(), false) else {
            panic!("an unsupplied remote @context must fail closed, not parse");
        };
        assert!(
            err.contains(VC_CONTEXT_URL),
            "the error names the context that is missing: {}",
            err
        );
    }

    /// A second, unrelated URL in the map does not make an unsupplied one resolve — the
    /// lookup is exact-match, not "any context will do".
    #[test]
    fn a_different_supplied_context_does_not_satisfy_the_reference() {
        let vc = r#"{"@context": "https://example.org/a.jsonld", "type": "Thing"}"#;
        let mut contexts = HashMap::new();
        contexts.insert("https://example.org/b.jsonld".to_string(), VC_CONTEXT.to_string());
        let Err(err) = parse_jsonld_with_contexts(vc, contexts, false) else {
            panic!("an exact-match miss must fail closed");
        };
        assert!(err.contains("https://example.org/a.jsonld"), "{}", err);
    }

    /// An inline `@context` still parses with an EMPTY map — supplying contexts is only
    /// needed for the by-URL form, so this method is a superset of `load(_, "jsonld")`.
    #[test]
    fn inline_context_needs_no_supplied_documents() {
        let doc = r#"{
          "@context": {"name": "http://schema.org/name"},
          "@id": "http://example.org/alice",
          "name": "Alice"
        }"#;
        let g = parse_jsonld_with_contexts(doc, HashMap::new(), false).unwrap();
        assert_eq!(g.len(), 1);
    }

    /// A nested/second-level remote context (a supplied context that itself references
    /// another by URL) resolves through the SAME callback — the recursion is oxjsonld's,
    /// which is precisely why this routes through its `LoadDocumentCallback` rather than
    /// rewriting the document's `@context` before parsing.
    #[test]
    fn nested_remote_context_resolves_through_the_same_callback() {
        let outer = r#"{"@context": ["https://example.org/inner.jsonld", {"nick": "http://schema.org/alternateName"}]}"#;
        let doc = r#"{
          "@context": "https://example.org/outer.jsonld",
          "@id": "http://example.org/alice",
          "name": "Alice",
          "nick": "Al"
        }"#;
        let mut contexts = HashMap::new();
        contexts.insert("https://example.org/outer.jsonld".to_string(), outer.to_string());
        contexts.insert(
            "https://example.org/inner.jsonld".to_string(),
            r#"{"@context": {"name": "http://schema.org/name"}}"#.to_string(),
        );
        let g = parse_jsonld_with_contexts(doc, contexts, false).unwrap();
        assert_eq!(g.len(), 2, "both the inner- and outer-defined terms resolved");
    }

    /// Over-deep input is an `Err`, never a stack overflow: the parser recurses per nesting
    /// level, so the document and every context the host fetched for it are bounded first.
    #[test]
    fn over_deep_document_or_context_is_err() {
        let deep = format!("{}1{}", r#"{"http://e.example/p":"#.repeat(1_000), "}".repeat(1_000));
        let Err(err) = parse_jsonld_with_contexts(&deep, HashMap::new(), false) else {
            panic!("an over-deep document must be refused");
        };
        assert!(err.contains("nest too deeply"), "{}", err);

        let url = "https://example.org/deep.jsonld";
        let doc = r#"{"@context": "https://example.org/deep.jsonld", "@id": "http://example.org/a"}"#;
        let mut contexts = HashMap::new();
        contexts.insert(
            url.to_string(),
            format!(r#"{{"@context": {{"x": {}1{}}}}}"#, "[".repeat(1_000), "]".repeat(1_000)),
        );
        let Err(err) = parse_jsonld_with_contexts(doc, contexts, false) else {
            panic!("an over-deep context must be refused");
        };
        assert!(err.contains(url) && err.contains("too deeply"), "{}", err);

        // A chain of term definitions recurses per link at nesting depth 2, in the document or
        // in a context.
        let chain: String = (0..2_000).map(|i| format!("\"t{i}\":\"t{}:x\",", i + 1)).collect();
        let chain = format!("{{\"@context\":{{{chain}\"t2000\":\"http://e.example/\"}}}}");
        let Err(err) = parse_jsonld_with_contexts(&chain, HashMap::new(), false) else {
            panic!("a long term-definition chain must be refused");
        };
        assert!(err.contains("chain"), "{}", err);
        let mut contexts = HashMap::new();
        contexts.insert(url.to_string(), chain);
        let Err(err) = parse_jsonld_with_contexts(doc, contexts, false) else {
            panic!("a long term-definition chain in a context must be refused");
        };
        assert!(err.contains(url) && err.contains("chain"), "{}", err);

        // Contexts that are each within the bound but add up past it are refused together.
        let mut contexts = HashMap::new();
        let links = sparq_jsonld::json::MAX_UNTRUSTED_NESTING - 10;
        for n in 0..3 {
            let terms: String = (0..links).map(|i| format!("\"c{n}t{i}\":\"c{n}t{}:x\",", i + 1)).collect();
            contexts.insert(
                format!("https://example.org/c{n}.jsonld"),
                format!("{{\"@context\":{{{terms}\"c{n}t{links}\":\"http://e.example/\"}}}}"),
            );
        }
        let Err(err) = parse_jsonld_with_contexts(doc, contexts, false) else {
            panic!("contexts adding up past the budget must be refused");
        };
        assert!(err.contains("together"), "{}", err);
    }

    /// Malformed JSON is still an `Err` (the loader changes context resolution only, not
    /// the document's own syntax handling).
    #[test]
    fn malformed_document_is_err() {
        assert!(parse_jsonld_with_contexts("{ not json", HashMap::new(), false).is_err());
    }
}
