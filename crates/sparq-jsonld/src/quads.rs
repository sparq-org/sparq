//! JSON-LD to checked RDF 1.2 terms (feature `oxrdf`).

use crate::fx::FxMap;
use crate::rdf_text::{TextBudget, EXPANDS_TOO_FAR};
use crate::to_rdf::{to_rdf_sink_str, RdfSink, ToRdfLimits};
use crate::{DocumentLoader, JsonLdError, JsonLdErrorCode, JsonLdOptions};
use oxrdf::{
    BaseDirection, BlankNode, GraphName, Literal, NamedNode, NamedOrBlankNode, Quad, Term,
};
use std::fmt::{self, Write};

/// Collect the quads emitted by [`to_rdf_sink_str`] in traversal order. A quad
/// can occur more than once. The loader controls all remote access. A language
/// and direction together produce an RDF 1.2 directional string.
///
/// Invalid resource IRIs and language tags drop the affected statements. An invalid
/// base or literal datatype, a processing error or a limit aborts the document.
pub fn to_quads(
    text: &str,
    base: Option<&str>,
    loader: &dyn DocumentLoader,
    limits: ToRdfLimits,
) -> Result<Vec<Quad>, JsonLdError> {
    if let Some(base) = base {
        NamedNode::new(base).map_err(|e| {
            JsonLdError::with_detail(JsonLdErrorCode::InvalidBaseIri, e.to_string())
        })?;
    }
    let options = JsonLdOptions {
        base: base.map(String::from),
        ..JsonLdOptions::default()
    };
    let mut sink = Quads {
        quads: Vec::new(),
        labels: FxMap::default(),
        budget: TextBudget::for_document(text.len()),
        error: None,
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let result = to_rdf_sink_str(text, &options, loader, limits, &mut sink);
    if let Some(error) = sink.error {
        return Err(error);
    }
    result?;
    Ok(sink.quads)
}

struct Quads {
    quads: Vec<Quad>,
    labels: FxMap<String, BlankNode>,
    budget: TextBudget,
    error: Option<JsonLdError>,
}

// As in untrusted::limited, leave the first 64 bytes of each statement free.
struct Statement<'a> {
    free: usize,
    budget: &'a mut TextBudget,
}

impl Write for Statement<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let bytes = text.len().saturating_sub(self.free);
        self.free = self.free.saturating_sub(text.len());
        self.budget.charge(bytes).map_err(|_| fmt::Error)
    }
}

impl RdfSink for Quads {
    // None suppresses this term wherever it occurs, including as a graph name.
    type Term = Option<Term>;

    fn iri(&mut self, iri: &str) -> Self::Term {
        NamedNode::new(iri).ok().map(Term::from)
    }

    fn labelled_blank(&mut self, label: &str) -> Self::Term {
        let node = BlankNode::new(label)
            .unwrap_or_else(|_| self.labels.entry(label.to_owned()).or_default().clone());
        Some(node.into())
    }

    fn fresh_blank(&mut self) -> Self::Term {
        Some(BlankNode::default().into())
    }

    fn typed_literal(&mut self, lexical: String, datatype: &str) -> Self::Term {
        match NamedNode::new(datatype) {
            Ok(iri) => Some(Literal::new_typed_literal(lexical, iri).into()),
            Err(e) => {
                self.error = Some(JsonLdError::with_detail(
                    JsonLdErrorCode::InvalidTypedValue,
                    e.to_string(),
                ));
                None
            }
        }
    }

    fn language_literal(
        &mut self,
        lexical: String,
        language: String,
        direction: Option<&str>,
    ) -> Self::Term {
        match direction {
            Some(dir) => {
                let dir = if dir == "rtl" {
                    BaseDirection::Rtl
                } else {
                    BaseDirection::Ltr
                };
                Literal::new_directional_language_tagged_literal(lexical, language, dir)
            }
            None => Literal::new_language_tagged_literal(lexical, language),
        }
        .ok()
        .map(Term::from)
    }

    fn quad(&mut self, s: &Self::Term, p: &Self::Term, o: Self::Term, g: Option<&Self::Term>) {
        let (Some(s), Some(Term::NamedNode(p)), Some(o)) = (s, p, o) else {
            return;
        };
        let graph = match g {
            None => GraphName::DefaultGraph,
            Some(None) => return,
            Some(Some(name)) => NamedOrBlankNode::try_from(name.clone())
                .expect("graph name")
                .into(),
        };
        let subject = NamedOrBlankNode::try_from(s.clone()).expect("subject");
        let quad = Quad::new(subject, p.clone(), o, graph);
        let mut count = Statement {
            free: 64,
            budget: &mut self.budget,
        };
        if write!(count, "{quad}").is_err() {
            self.error = Some(JsonLdError::limit(EXPANDS_TOO_FAR));
        } else {
            self.quads.push(quad);
        }
    }

    fn stopped(&self) -> bool {
        self.error.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoopLoader;

    fn parse(text: &str) -> Result<Vec<Quad>, JsonLdError> {
        to_quads(
            text,
            None,
            &NoopLoader,
            ToRdfLimits::for_input_len(text.len()),
        )
    }

    #[test]
    fn invalid_resources_and_languages_drop_only_the_affected_quads() {
        let quads = parse(
            r#"[
            {"@id":"https://ex/a[b","urn:p":1},
            {"@id":"https://ex/a[b","@graph":[{"@id":"urn:s","urn:p":2}]},
            {"@id":"urn:s","@type":"https://ex/a[b","https://ex/a[b":3,
             "urn:p":[{"@id":"https://ex/a[b"},{"@value":"bad","@language":"bad_tag"},
                      {"@value":"bad","@language":"en-123456789","@direction":"rtl"},
                      {"@value":"yes","@language":"EN","@direction":"ltr"},
                      {"@value":"yes","@language":"EN","@direction":"rtl"},
                      {"@value":"oui","@language":"fr"}]}
        ]"#,
        )
        .unwrap();
        assert_eq!(
            quads.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                r#"<urn:s> <urn:p> "yes"@en--ltr"#,
                r#"<urn:s> <urn:p> "yes"@en--rtl"#,
                r#"<urn:s> <urn:p> "oui"@fr"#
            ]
        );
    }

    #[test]
    fn invalid_base_or_datatype_rejects_the_document() {
        for base in ["relative", "https://ex/a[b"] {
            let e = to_quads("[]", Some(base), &NoopLoader, ToRdfLimits::default()).unwrap_err();
            assert_eq!(e.code(), JsonLdErrorCode::InvalidBaseIri);
        }
        let e = parse(r#"{"urn:p":[1,{"@value":"x","@type":"https://ex/a[b"}]}"#).unwrap_err();
        assert_eq!(e.code(), JsonLdErrorCode::InvalidTypedValue);
    }

    #[test]
    fn the_first_error_is_the_one_reported() {
        let error = |datatypes: [&str; 2]| {
            let values = datatypes.map(|iri| format!(r#"{{"@value":"x","@type":"{iri}"}}"#));
            parse(&format!(r#"{{"urn:p":[{}]}}"#, values.join(","))).unwrap_err()
        };
        let [opening, closing] = ["https://ex/a[b", "https://ex/a]b"];
        assert_eq!(error([opening, closing]), error([opening, opening]));
        assert_eq!(error([closing, opening]), error([closing, closing]));
        assert_ne!(error([closing, opening]), error([opening, closing]));
    }

    /// Each of the statements repeats one long IRI that the document holds once.
    #[test]
    fn text_far_beyond_the_size_of_the_document_is_refused() {
        let id = format!("urn:{}", "x".repeat(40_000));
        let values = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let doc = |n| format!(r#"{{"@id":"{id}","urn:p":[{}]}}"#, values(n));
        assert_eq!(parse(&doc(100)).unwrap().len(), 100);
        let refused = parse(&doc(2_000)).unwrap_err();
        assert_eq!(refused.limit_message(), Some(EXPANDS_TOO_FAR));
    }

    #[test]
    fn labels_share_identity_across_graphs_and_array_items() {
        let quads = parse(
            r#"[
            {"@id":"_:good","urn:p":{"@id":"_:bad label"}},
            {"@id":"_:bad label","@graph":[{"@id":"_:bad label","urn:p":{"@id":"_:good"}}]},
            {"urn:p":{"@id":"_:other label"}},
            {"urn:p":{"@id":"_:other label"}}
        ]"#,
        )
        .unwrap();
        let [a, b, c, d] = quads.as_slice() else {
            panic!("{quads:?}")
        };
        assert_eq!(a.subject.to_string(), "_:good");
        assert_eq!(b.object, Term::from(a.subject.clone()));
        assert_eq!(a.object, Term::from(b.subject.clone()));
        assert_eq!(b.graph_name, GraphName::from(b.subject.clone()));
        let Term::BlankNode(label) = &a.object else {
            panic!()
        };
        assert!(BlankNode::new(label.as_str()).is_ok());
        assert_eq!(c.object, d.object);
        assert_ne!(c.object, a.object);
        assert_ne!(c.subject, d.subject);
    }
}
