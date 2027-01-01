//! (sq-zvavi) Value-level differential tests for remote result codecs.
#![cfg(feature = "service")]

use oxrdf::{
    BaseDirection, BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple, Variable,
};
use proptest::prelude::*;
use proptest::sample::Index;
use serde_json::{json, Map, Value};

// Compile the crate-private codec module into this integration-test crate. This keeps the
// production surface private while giving the test access to its collected seams.
// (sq-zvavi)
#[path = "../src/service.rs"]
#[allow(dead_code)]
mod service;

use service::{parse_results_into, parse_results_into_read, parse_srj_into, parse_srx_into};

/// A fully-collected remote SELECT result (`None` = unbound).
#[derive(Debug, PartialEq)]
struct ServiceRelation {
    vars: Vec<Variable>,
    rows: Vec<Vec<Option<Term>>>,
}

fn parse_srj(text: &str) -> Result<ServiceRelation, String> {
    let mut rows = Vec::new();
    let vars = parse_srj_into(text, &mut |row| {
        rows.push(row);
        Ok(())
    })?;
    Ok(ServiceRelation { vars, rows })
}

fn parse_srx(text: &str) -> Result<ServiceRelation, String> {
    let mut rows = Vec::new();
    let vars = parse_srx_into(text, &mut |row| {
        rows.push(row);
        Ok(())
    })?;
    Ok(ServiceRelation { vars, rows })
}

fn variable_strategy() -> impl Strategy<Value = Vec<Variable>> {
    (1_usize..=4).prop_map(|len| {
        (0..len)
            .map(|index| Variable::new_unchecked(format!("v{index}")))
            .collect()
    })
}

fn term_strategy() -> impl Strategy<Value = Term> {
    leaf_strategy().prop_recursive(3, 4, 1, |object| {
        (any::<bool>(), 0_u16..1000, object).prop_map(|(blank, n, object)| {
            let subject: NamedOrBlankNode = if blank {
                BlankNode::new_unchecked(format!("b{n}")).into()
            } else {
                NamedNode::new_unchecked(format!("https://example.test/s{n}")).into()
            };
            let predicate = NamedNode::new_unchecked("https://example.test/p?a=1&b=2");
            Term::Triple(Box::new(Triple::new(subject, predicate, object)))
        })
    })
}

fn leaf_strategy() -> impl Strategy<Value = Term> {
    prop_oneof![
        (0_u16..1000)
            .prop_map(|n| NamedNode::new_unchecked(format!("https://example.test/i{n}")).into()),
        (0_u16..1000).prop_map(|n| BlankNode::new_unchecked(format!("b{n}")).into()),
        "[a-zA-Z0-9 é<>&\"'\\\\\t\n]{0,20}"
            .prop_map(|text| Literal::new_simple_literal(text).into()),
        (any::<i32>()).prop_map(|n| {
            Literal::new_typed_literal(
                n.to_string(),
                NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#integer"),
            )
            .into()
        }),
        "[a-z]{0,12}"
            .prop_map(|text| Literal::new_language_tagged_literal_unchecked(text, "en").into()),
        ("[a-z]{0,12}", any::<bool>()).prop_map(|(text, rtl)| {
            let direction = if rtl {
                BaseDirection::Rtl
            } else {
                BaseDirection::Ltr
            };
            Literal::new_directional_language_tagged_literal_unchecked(text, "ar", direction).into()
        }),
    ]
}

fn relation_strategy() -> impl Strategy<Value = ServiceRelation> {
    variable_strategy().prop_flat_map(|vars| {
        let width = vars.len();
        proptest::collection::vec(
            proptest::collection::vec(prop::option::of(term_strategy()), width),
            0..12,
        )
        .prop_map(move |rows| ServiceRelation {
            vars: vars.clone(),
            rows,
        })
    })
}

fn srj_term(term: &Term) -> Value {
    match term {
        Term::NamedNode(node) => json!({"type": "uri", "value": node.as_str()}),
        Term::BlankNode(node) => json!({"type": "bnode", "value": node.as_str()}),
        Term::Literal(literal) => {
            let mut value = Map::from_iter([
                ("type".into(), Value::String("literal".into())),
                ("value".into(), Value::String(literal.value().into())),
            ]);
            if let Some(language) = literal.language() {
                value.insert("xml:lang".into(), Value::String(language.into()));
                if let Some(direction) = literal.direction() {
                    value.insert("its:dir".into(), direction.to_string().into());
                }
            } else {
                value.insert(
                    "datatype".into(),
                    Value::String(literal.datatype().as_str().into()),
                );
            }
            Value::Object(value)
        }
        Term::Triple(triple) => json!({"type": "triple", "value": {
            "subject": srj_term(&triple.subject.clone().into()),
            "predicate": srj_term(&triple.predicate.clone().into()),
            "object": srj_term(&triple.object),
        }}),
    }
}

fn render_srj(relation: &ServiceRelation) -> String {
    let bindings: Vec<Value> = relation
        .rows
        .iter()
        .map(|row| {
            let entries = relation
                .vars
                .iter()
                .zip(row)
                .filter_map(|(var, term)| {
                    term.as_ref()
                        .map(|term| (var.as_str().into(), srj_term(term)))
                })
                .collect();
            Value::Object(entries)
        })
        .collect();
    json!({
        "head": {"vars": relation.vars.iter().map(Variable::as_str).collect::<Vec<_>>()},
        "results": {"bindings": bindings}
    })
    .to_string()
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn srx_term(term: &Term) -> String {
    match term {
        Term::NamedNode(node) => format!("<uri>{}</uri>", xml_escape(node.as_str())),
        Term::BlankNode(node) => format!("<bnode>{}</bnode>", xml_escape(node.as_str())),
        Term::Literal(literal) => {
            let attribute = if let Some(language) = literal.language() {
                let direction = literal.direction().map(|d| format!(" its:dir=\"{d}\""));
                format!(
                    " xml:lang=\"{}\"{}",
                    xml_escape(language),
                    direction.unwrap_or_default()
                )
            } else {
                format!(" datatype=\"{}\"", xml_escape(literal.datatype().as_str()))
            };
            format!(
                "<literal{attribute}>{}</literal>",
                xml_escape(literal.value())
            )
        }
        Term::Triple(triple) => format!(
            "<triple><subject>{}</subject><predicate>{}</predicate><object>{}</object></triple>",
            srx_term(&triple.subject.clone().into()),
            srx_term(&triple.predicate.clone().into()),
            srx_term(&triple.object)
        ),
    }
}

fn render_srx(relation: &ServiceRelation) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\"?><sparql xmlns=\"http://www.w3.org/2005/sparql-results#\" \
         xmlns:its=\"http://www.w3.org/2005/11/its\"><head>",
    );
    for var in &relation.vars {
        xml.push_str(&format!(
            "<variable name=\"{}\"/>",
            xml_escape(var.as_str())
        ));
    }
    xml.push_str("</head><results>");
    for row in &relation.rows {
        xml.push_str("<result>");
        for (var, term) in relation.vars.iter().zip(row) {
            if let Some(term) = term {
                xml.push_str(&format!(
                    "<binding name=\"{}\">{}</binding>",
                    xml_escape(var.as_str()),
                    srx_term(term)
                ));
            }
        }
        xml.push_str("</result>");
    }
    xml.push_str("</results></sparql>");
    xml
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn srj_srx_parse_render_value_agreement(relation in relation_strategy()) {
        let from_srj = parse_srj(&render_srj(&relation)).expect("generated SRJ must parse");
        let from_srx = parse_srx(&render_srx(&relation)).expect("generated SRX must parse");

        prop_assert_eq!(&from_srj, &relation);
        prop_assert_eq!(&from_srx, &relation);
        prop_assert_eq!(from_srj, from_srx);
    }

    /// No part of an answer passes for a whole one: the rows before the cut arrive, then an
    /// error.
    #[test]
    fn a_cut_document_is_an_error(relation in relation_strategy(), at in any::<Index>()) {
        for body in [render_srj(&relation), render_srx(&relation)] {
            let (rows, end) = read_both(&body.as_bytes()[..at.index(body.len())]);
            prop_assert!(end.is_err());
            prop_assert_eq!(&rows[..], &relation.rows[..rows.len()]);
        }
    }

    /// Whatever stands in a document, both readers see the same.
    #[test]
    fn a_damaged_document_reads_the_same_from_text_and_stream(
        relation in relation_strategy(),
        edits in proptest::collection::vec((any::<Index>(), any::<Index>(), any::<Index>()), 1..4),
    ) {
        for body in [render_srj(&relation), render_srx(&relation)] {
            let mut body = body.into_bytes();
            // Each edit replaces a short stretch by another one of the same document.
            for (from, to, len) in &edits {
                let [from, to] = [from, to].map(|i| i.index(body.len()));
                let len = len.index(12);
                let copy = body[from..(from + len).min(body.len())].to_vec();
                body.splice(to..(to + len / 2).min(body.len()), copy);
            }
            let _ = read_both(&body);
        }
    }
}

type Row = Vec<Option<Term>>;

/// The rows of `body` and how it ended, checking that the streaming and the in-memory reader
/// agree.
fn read_both(body: &[u8]) -> (Vec<Row>, Result<Vec<Variable>, String>) {
    let mut rows = Vec::new();
    // A small buffer puts its edges at many places of the document.
    let reader = std::io::BufReader::with_capacity(7, body);
    let end = parse_results_into_read(reader, &mut |row| {
        rows.push(row);
        Ok(())
    });
    if let Ok(text) = std::str::from_utf8(body) {
        let mut from_text = Vec::new();
        let end_of_text = parse_results_into(text, &mut |row| {
            from_text.push(row);
            Ok(())
        });
        assert_eq!(
            (&rows, end.as_ref().ok()),
            (&from_text, end_of_text.as_ref().ok())
        );
    }
    (rows, end)
}
