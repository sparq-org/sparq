//! Whatever sparq loads and returns can be exported and imported again, and the importer
//! accepts no triple term that is not N-Triples.
#![cfg(feature = "arrow")]

use std::sync::Arc;

use arrow_array::{ArrayRef, RecordBatch, StringArray, StructArray};
use arrow_schema::{DataType, Field, Schema};
use oxrdf::Term;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use sparq_arrow::{from_record_batch, to_record_batch, ArrowError, RDF_TERM_FIELDS};
use sparq_core::Graph;
use sparq_engine::query;

/// Loads `object` from N-Triples, and returns the rows of a query for it before and after an
/// export and an import. `None` if sparq does not load it.
fn round_trip(object: &str) -> Option<(String, Result<String, String>)> {
    let line = format!("<http://e/s> <http://e/p> {object} .\n");
    let graph = Graph::load_str(&line, "ntriples").ok()?;
    let result = query(&graph, "SELECT ?o { ?s ?p ?o }").unwrap();
    let imported = from_record_batch(&to_record_batch(&result).unwrap());
    let imported = imported.map(|imported| format!("{:?}", imported.rows));
    let before = format!("{:?}", result.rows);
    Some((before, imported.map_err(|error| error.to_string())))
}

fn assert_round_trip(object: &str) {
    let (rows, imported) = round_trip(object).expect("sparq loads this term");
    assert_eq!(imported, Ok(rows), "{object}");
}

/// RFC 3987 does not allow these IRIs, but real data has them, and sparq loads them.
#[test]
fn iris_beyond_rfc_3987_survive() {
    for iri in [
        "http://e/a[1]",
        "http://e/100%",
        "http://e/%zz",
        "http://e/a#b#c",
        "http://e/\u{e000}",
    ] {
        assert_round_trip(&format!("<{iri}>"));
        assert_round_trip(&format!("\"1\"^^<{iri}>"));
        assert_round_trip(&format!("<<( <{iri}> <{iri}> <{iri}> )>>"));
    }
}

/// sparq loads triple terms that are nested up to 128 levels deep.
#[test]
fn deeply_nested_triple_terms_survive() {
    let nested = |depth: usize| {
        let open = "<<( <http://e/s> <http://e/p> ".repeat(depth);
        format!("{open}\"x\"{}", " )>>".repeat(depth))
    };
    for depth in [1, 63, 64, 128] {
        assert_round_trip(&nested(depth));
    }
    assert!(round_trip(&nested(129)).is_none());
}

fn import_triple(text: &str) -> Result<Option<Term>, ArrowError> {
    let values = [Some("triple"), Some(text), None, None, None];
    let children = RDF_TERM_FIELDS.iter().zip(values).map(|(name, value)| {
        let array: ArrayRef = Arc::new(StringArray::from(vec![value]));
        (Arc::new(Field::new(*name, DataType::Utf8, true)), array)
    });
    let column: ArrayRef = Arc::new(StructArray::from(children.collect::<Vec<_>>()));
    let field = Field::new("t", column.data_type().clone(), true);
    let batch = RecordBatch::try_new(Arc::new(Schema::new(vec![field])), vec![column]).unwrap();
    from_record_batch(&batch).map(|mut result| result.rows.remove(0).remove(0))
}

/// Turtle's short forms of literals are not N-Triples. They used to be read as a literal whose
/// value was the rest of the text, such as `1 )>>`.
#[test]
fn text_that_is_no_triple_term_is_rejected() {
    let triple = "<<( <http://e/s> <http://e/p> \"x\" )>>";
    for text in [
        "<<( <http://e/s> <http://e/p> 1 )>>".to_owned(),
        "<<( <http://e/s> <http://e/p> 1.5 )>>".to_owned(),
        "<<( <http://e/s> <http://e/p> -1e5 )>>".to_owned(),
        "<<( <http://e/s> <http://e/p> true )>>".to_owned(),
        "<<( <http://e/s> <http://e/p> <<( <http://e/s> <http://e/p> 1 )>> )>>".to_owned(),
        "<<( <http://e/s> <http://e/p> \"line\nbreak\" )>>".to_owned(),
        "<<( <relative> <http://e/p> \"x\" )>>".to_owned(),
        format!("{triple} {triple}"),
        format!("{triple} ."),
        format!("{triple} . # comment"),
        format!("{triple} .\n<http://e/s> <http://e/p> {triple}"),
        "<http://e/s>".to_owned(),
        String::new(),
    ] {
        let imported = import_triple(&text);
        assert!(imported.is_err(), "{text:?} was read as {imported:?}");
    }
}

/// N-Triples has several ways to write the same term. Other programs may use any of them.
#[test]
fn every_spelling_of_a_triple_term_is_read() {
    let expected = import_triple("<<( _:b <http://e/p> \"\u{e9}\"@en )>>").unwrap();
    assert!(matches!(expected, Some(Term::Triple(_))));
    for text in [
        "<<( _:b <http://e/p> \"\\u00E9\"@en )>>",
        "<<( _:b <http://e/\\u0070> \"\u{e9}\"@EN )>>",
        "<<(  _:b\t<http://e/p>  \"\u{e9}\"@en  )>>",
        "<<(_:b<http://e/p>\"\u{e9}\"@en)>>",
    ] {
        assert_eq!(import_triple(text).unwrap(), expected, "{text}");
    }
}

/// Pieces that are special somewhere in N-Triples, in an IRI, in a label or in a tag.
fn pieces(pieces: &'static [&'static str]) -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(pieces), 1..6).prop_map(|parts| parts.concat())
}

fn object() -> impl Strategy<Value = String> {
    let iri = || {
        let body = pieces(&[
            "a", "/", "?", "#", "%", "%20", "\u{e9}", ":", "@", "[", "]", "\\u0041",
        ]);
        body.prop_map(|body| format!("<http:{body}>"))
    };
    let label = || pieces(&["a", ".", "-", "_", "0", "\u{e9}", "\u{b7}", "1f"]);
    let text = || {
        pieces(&[
            "a", "\\n", "\\\"", "\\\\", "\\u0000", "\u{e9}", " ", ")>>", "<<(", "1",
        ])
    };
    let tag = pieces(&[
        "en", "-", "a", "x", "1996", "ZZ", "abcdefgh", "--ltr", "--rtl",
    ]);
    prop_oneof![
        iri(),
        label().prop_map(|label| format!("_:{label}")),
        (text(), tag).prop_map(|(text, tag)| format!("\"{text}\"@{tag}")),
        (text(), iri()).prop_map(|(text, iri)| format!("\"{text}\"^^{iri}")),
        (label(), iri(), text())
            .prop_map(|(label, iri, text)| format!("<<( _:{label} {iri} \"{text}\" )>>")),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4096,
        max_global_rejects: 100_000,
        rng_seed: RngSeed::Fixed(0xA220),
        ..ProptestConfig::default()
    })]

    #[test]
    fn every_term_that_sparq_loads_survives(object in object()) {
        let loaded = round_trip(&object);
        prop_assume!(loaded.is_some());
        let (rows, imported) = loaded.unwrap();
        prop_assert_eq!(imported, Ok(rows));
    }
}
