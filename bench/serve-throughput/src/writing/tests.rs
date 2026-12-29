use super::*;
use oxrdf::vocab::xsd;

#[test]
fn select_requires_the_ordered_header_cells_and_rows() {
    let source = mixed(3, false);
    for (name, format, write) in SELECT {
        let check = |result: &QueryResult| check::select(&source, format, write(result).as_bytes());
        check(&source).unwrap();
        assert!(check(&mixed(2, false)).is_err(), "{name} dropped a row");
        assert!(check(&mixed(4, false)).is_err(), "{name} added a row");

        let mut damaged = mixed(3, false);
        damaged.vars.swap(0, 1);
        assert!(check(&damaged).is_err(), "{name} swapped variables");
        damaged.vars.swap(0, 1);
        damaged.rows[1].swap(0, 1);
        assert!(check(&damaged).is_err(), "{name} swapped cells");
        damaged.rows[1].swap(0, 1);
        damaged.rows.swap(1, 2);
        assert!(check(&damaged).is_err(), "{name} swapped rows");
    }
}

#[test]
fn only_csv_loses_datatype_language_and_empty_vs_unbound() {
    for (name, format, write) in SELECT {
        let csv = format == QueryResultsFormat::Csv;
        let source = mixed(1, false);
        let mut damaged = mixed(1, false);
        damaged.rows[0][3] = Some(Literal::new_typed_literal("0", xsd::INT).into());
        assert_eq!(
            check::select(&source, format, write(&damaged).as_bytes()).is_ok(),
            csv,
            "{name} datatype"
        );
        damaged = mixed(1, false);
        damaged.rows[0][2] = Some(
            Literal::new_language_tagged_literal("مرحبا", "fr")
                .unwrap()
                .into(),
        );
        assert_eq!(
            check::select(&source, format, write(&damaged).as_bytes()).is_ok(),
            csv,
            "{name} language"
        );

        let source = sparse(2);
        let mut damaged = sparse(2);
        damaged.rows[0][1] = None;
        assert_eq!(
            check::select(&source, format, write(&damaged).as_bytes()).is_ok(),
            csv,
            "{name} unbound"
        );
        damaged.rows[1][2] = None;
        assert!(
            check::select(&source, format, write(&damaged).as_bytes()).is_err(),
            "{name} lost nonempty binding"
        );
    }
}

#[test]
fn json_requires_direction() {
    let source = mixed(1, true);
    let doc = to_sparql_json(&source);
    check::select(&source, QueryResultsFormat::Json, doc.as_bytes()).unwrap();
    let damaged = doc.replace("rtl", "ltr");
    assert!(check::select(&source, QueryResultsFormat::Json, damaged.as_bytes()).is_err());
}

#[test]
fn csv_checks_embedded_quotes_and_newlines() {
    let source = table(&["text"], 2, |i| vec![Some(escaped(i).into())]);
    let doc = results::select_to_csv(&source);
    check::select(&source, QueryResultsFormat::Csv, doc.as_bytes()).unwrap();
    let damaged = doc.replacen("A&B", "A+B", 1);
    assert!(check::select(&source, QueryResultsFormat::Csv, damaged.as_bytes()).is_err());
}

#[test]
fn a_boolean_or_a_short_record_cannot_pass_as_a_solution() {
    let source = mixed(1, false);
    let boolean = br#"{"head":{},"boolean":true}"#;
    assert!(check::select(&source, QueryResultsFormat::Json, boolean).is_err());
    let short = b"item,group,label,rank\r\nhttp://example.org/item/0,head\r\n";
    assert!(check::select(&source, QueryResultsFormat::Csv, short).is_err());
}

#[test]
fn blank_renaming_is_one_to_one_across_rows() {
    let source = mixed(17, false);
    for (name, format, write) in SELECT {
        let check = |doc: &QueryResult| check::select(&source, format, write(doc).as_bytes());
        let mut renamed = mixed(17, false);
        renamed.rows[0][1] = Some(blank(42).into());
        assert!(check(&renamed).is_err(), "{name} split a blank node");
        renamed.rows[16][1] = Some(blank(42).into());
        check(&renamed).unwrap();
        renamed.rows[1][1] = Some(blank(42).into());
        assert!(check(&renamed).is_err(), "{name} merged blank nodes");
    }
}

#[test]
fn every_graph_reader_checks_all_triples_and_term_metadata() {
    let source = construct(2);
    for (name, format, write) in graph_writers() {
        let check = |triples: &[Triple]| check::graph(&source, format, write(triples).as_bytes());
        check(&source).unwrap();
        assert!(check(&source[..7]).is_err(), "{name} dropped a triple");
        let mut extra = source.clone();
        extra.push(Triple::new(iri(77), iri(78), iri(79)));
        assert!(check(&extra).is_err(), "{name} added a triple");
        let mut damaged = source.clone();
        damaged[2].object = Literal::new_typed_literal("0", xsd::INT).into();
        assert!(check(&damaged).is_err(), "{name} changed datatype");
        damaged.clone_from(&source);
        damaged[1].object = label(false).into();
        assert!(check(&damaged).is_err(), "{name} lost direction");
        damaged.clone_from(&source);
        damaged.swap(0, 1);
        assert!(check(&damaged).is_err(), "{name} swapped triples");
        damaged.clone_from(&source);
        damaged[0].object = blank(42).into();
        assert!(check(&damaged).is_err(), "{name} split a blank node");
        damaged[1].subject = blank(42).into();
        check(&damaged).unwrap();
    }
}

#[test]
fn a_construct_result_must_stay_in_the_default_graph() {
    let triples = construct(1);
    let graph = Term::NamedNode(iri(100));
    let dataset = [(Some(&graph), triples.as_slice())];
    let nq = serialize::write_nquads(&dataset);
    let trig = serialize::write_trig(&dataset, &serialize::default_prefixes());
    assert!(check::graph(&triples, RdfFormat::NQuads, nq.as_bytes()).is_err());
    assert!(check::graph(&triples, RdfFormat::TriG, trig.as_bytes()).is_err());
}

#[test]
#[should_panic(expected = "write_select_mixed_json_ns_per_row: missing SELECT row")]
fn bad_last_select_aborts_the_measurement() {
    let mut calls = 0;
    select_series(
        "mixed",
        &mixed(2, false),
        "json",
        QueryResultsFormat::Json,
        |source| {
            calls += 1;
            if calls == 6 {
                to_sparql_json(&mixed(1, false))
            } else {
                to_sparql_json(source)
            }
        },
    );
}

#[test]
#[should_panic(expected = "write_construct_ntriples_ns_per_triple: missing CONSTRUCT triple")]
fn bad_last_construct_aborts_the_measurement() {
    let mut calls = 0;
    construct_series(&construct(1), "ntriples", RdfFormat::NTriples, |triples| {
        calls += 1;
        let n = if calls == 6 { 3 } else { 4 };
        graph::triples_to_ntriples(&triples[..n]).unwrap()
    });
}
