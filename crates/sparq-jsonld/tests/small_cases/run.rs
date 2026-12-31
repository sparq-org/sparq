//! Runs one operation of the JSON-LD API that is written down as JSON, and writes its answer
//! as JSON:
//!
//! ```json
//! {"op": "compact", "input": {}, "context": {}, "options": {}, "documents": {"http://…": {}}}
//! ```
//!
//! `context` is the frame for `frame`. The options have the names of the specification, and
//! `documents` are what the loader finds.

use sparq_jsonld::frame::{frame, FrameOptions};
use sparq_jsonld::from_rdf::{from_rdf, FromRdfOptions, RdfTerm};
use sparq_jsonld::to_rdf::to_rdf;
use sparq_jsonld::{
    compact::compact, expand, flatten::flatten_with_context, DocumentLoader, EmbedFlag, Json, JsonLdError,
    JsonLdErrorCode, JsonLdOptions, ProcessingMode, RdfDirection, RemoteDocument,
};

/// The answer to `case`, or the code of its error.
pub fn answer(case: &Json) -> Json {
    match run(case) {
        Ok(json) => Json::Obj(vec![("ok".to_string(), json)]),
        Err(error) => Json::Obj(vec![("error".to_string(), Json::Str(error.code().as_str().to_string()))]),
    }
}

fn run(case: &Json) -> Result<Json, JsonLdError> {
    let nothing = Json::obj();
    let member = |name| case.get(name).unwrap_or(&nothing);
    let (input, context, given) = (member("input"), member("context"), member("options"));
    let documents = Documents(member("documents"));
    let flag = |name: &str| given.get(name).map(|value| text(value) == "true");
    let string = |name: &str| given.get(name).and_then(Json::as_str);

    let mut options = JsonLdOptions::default();
    options.base = string("base").map(str::to_string);
    if string("processingMode") == Some("json-ld-1.0") {
        options.processing_mode = ProcessingMode::JsonLd10;
    }
    options.expand_context = given.get("expandContext").cloned();
    options.rdf_direction = match string("rdfDirection") {
        Some("i18n-datatype") => RdfDirection::I18nDatatype,
        Some("compound-literal") => RdfDirection::CompoundLiteral,
        _ => RdfDirection::None,
    };
    options.compact_arrays = flag("compactArrays").unwrap_or(true);
    options.compact_to_relative = flag("compactToRelative").unwrap_or(true);
    options.ordered = flag("ordered").unwrap_or(false);
    options.produce_generalized_rdf = flag("produceGeneralizedRdf").unwrap_or(false);
    options.embed = match string("embed") {
        Some("@always") => EmbedFlag::Always,
        Some("@never") => EmbedFlag::Never,
        _ => EmbedFlag::Once,
    };
    options.explicit = flag("explicit").unwrap_or(false);
    options.omit_default = flag("omitDefault").unwrap_or(false);
    options.require_all = flag("requireAll").unwrap_or(false);

    match member("op").as_str() {
        Some("expand") => expand(input, &options, &documents),
        Some("compact") => compact(input, context, &options, &documents),
        Some("flatten") => flatten_with_context(input, case.get("context"), &options, &documents),
        Some("frame") => {
            let mut framing = FrameOptions::default();
            framing.omit_graph = flag("omitGraph");
            framing.prune_blank_node_identifiers = flag("pruneBlankNodeIdentifiers");
            framing.frame_default = flag("frameDefault").unwrap_or(false);
            frame(input, context, &options, &framing, &documents)
        }
        Some("toRdf") => {
            let term = |term: &RdfTerm| match term {
                RdfTerm::Iri(iri) => format!("<{iri}>"),
                RdfTerm::BlankNode(label) => format!("_:{label}"),
                RdfTerm::Literal { lexical, datatype, language } => {
                    let quoted = text(&Json::Str(lexical.clone()));
                    let language = language.iter().map(|l| format!("@{l}"));
                    language.chain(datatype.iter().map(|d| format!("^^<{d}>"))).fold(quoted, |a, b| a + &b)
                }
            };
            let line = |terms: Vec<&RdfTerm>| Json::Str(terms.into_iter().map(term).collect::<Vec<_>>().join(" "));
            let quads = to_rdf(input, &options, &documents)?;
            let quads = quads.iter().map(|q| {
                line([&q.subject, &q.predicate, &q.object].into_iter().chain(&q.graph).collect())
            });
            Ok(Json::Arr(quads.collect()))
        }
        Some("fromRdf") => {
            let mut from = FromRdfOptions::from_jsonld(&options);
            from.use_native_types = flag("useNativeTypes").unwrap_or(false);
            from.use_rdf_type = flag("useRdfType").unwrap_or(false);
            from_rdf(&to_rdf(input, &options, &documents)?, &from)
        }
        op => panic!("no such operation: {op:?}"),
    }
}

pub fn text(json: &Json) -> String {
    let mut text = String::new();
    json.write(&mut text);
    text
}

struct Documents<'a>(&'a Json);

impl DocumentLoader for Documents<'_> {
    fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
        match self.0.get(url) {
            Some(document) => Ok(RemoteDocument::new(text(document), url)),
            None => Err(JsonLdError::new(JsonLdErrorCode::LoadingDocumentFailed)),
        }
    }
}
