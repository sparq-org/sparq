#![cfg(feature = "geosparql_rewrite")] // sq-wf9qg: rewrite is now opt-in
//! sq-9g58 — the GeoSPARQL query-rewrite extension end-to-end.
//!
//! A topology relation PROPERTY pattern (`?f geo:sfWithin ?region`, etc.) is
//! answered by resolving each feature's default geometry and applying the matching
//! `geof:` FILTER function — WITHOUT any asserted `geo:sfWithin` triple in the
//! data. This is the property-form rewrite that `tests/entailment.rs` previously
//! pinned as not-yet-supported; the engine support now exists on the dedicated
//! [`sparq_geo::geosparql_rewrite`] entry point.

use sparq_core::Graph;
use sparq_engine::{
    LocalServiceRegistry, LocalServiceRows, PreparedQuery, query_prepared, with_functions,
    with_local_services,
};
use sparq_geo::{geof_registry, geosparql_rewrite, rewrite_query};

const PREFIXES: &str = "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
                        PREFIX ex: <http://example.org/>";

const TTL: &str = r#"
@prefix geo: <http://www.opengis.net/ont/geosparql#> .
@prefix ex:  <http://example.org/> .

# A region polygon (inner London box) and two points: one inside, one outside.
ex:region     geo:hasDefaultGeometry ex:regionGeom .
ex:regionGeom geo:asWKT "POLYGON((-0.25 51.45, 0.05 51.45, 0.05 51.57, -0.25 51.57, -0.25 51.45))"^^geo:wktLiteral .

ex:london     geo:hasDefaultGeometry ex:londonGeom .
ex:londonGeom geo:asWKT "POINT(-0.13 51.51)"^^geo:wktLiteral .

ex:paris      geo:hasDefaultGeometry ex:parisGeom .
ex:parisGeom  geo:asWKT "POINT(2.3522 48.8566)"^^geo:wktLiteral .

# A feature resolved through geo:hasGeometry (the common dataset shape; the
# rewrite accepts hasGeometry as the resolution edge alongside hasDefaultGeometry).
ex:bigben     geo:hasGeometry ex:bigbenGeom .
ex:bigbenGeom geo:asWKT "POINT(-0.1246 51.5007)"^^geo:wktLiteral .

# Crucially: NO asserted ex:* geo:sfWithin ex:region triple anywhere.
"#;

fn run(graph: &Graph, sparql: &str) -> Vec<String> {
    let prepared = geosparql_rewrite(sparql).expect("rewrite + parse");
    run_prepared(graph, &prepared)
}

fn run_prepared(graph: &Graph, prepared: &PreparedQuery) -> Vec<String> {
    let reg = geof_registry();
    let r = with_functions(&reg, || query_prepared(graph, prepared)).expect("execute");
    first_column(&r)
}

fn first_column(r: &sparq_engine::QueryResult) -> Vec<String> {
    // Project the single (first) projected column to comparable strings.
    let mut out: Vec<String> = r
        .rows
        .iter()
        .map(|row| {
            row.first()
                .and_then(|t| t.as_ref())
                .map(|t| t.to_string())
                .unwrap_or_default()
        })
        .collect();
    out.sort();
    out
}

#[test]
fn asserted_and_inferred_pairs_are_unioned_for_each_family() {
    let graph = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:feature geo:hasDefaultGeometry ex:geom ; geo:hasGeometry ex:geom ;
            geo:sfEquals ex:feature, ex:assertedOnly ;
            geo:ehEquals ex:feature, ex:assertedOnly ;
            geo:rcc8eq ex:feature, ex:assertedOnly .
        ex:geom geo:asWKT "POLYGON((0 0, 2 0, 2 2, 0 2, 0 0))"^^geo:wktLiteral,
                         "POLYGON((2 0, 2 2, 0 2, 0 0, 2 0))"^^geo:wktLiteral .
        "#,
        "turtle",
    )
    .unwrap();

    for relation in ["sfEquals", "ehEquals", "rcc8eq"] {
        let sparql = format!("{PREFIXES} SELECT ?o WHERE {{ ex:feature geo:{relation} ?o }}");
        assert_eq!(
            run(&graph, &sparql),
            [
                "<http://example.org/assertedOnly>",
                "<http://example.org/feature>",
                "<http://example.org/geom>"
            ],
            "{relation}"
        );
        let standard = sparq_engine::query(&graph, &sparql).unwrap();
        assert_eq!(
            first_column(&standard),
            [
                "<http://example.org/assertedOnly>",
                "<http://example.org/feature>"
            ],
            "{relation}"
        );
    }
}

#[test]
fn rewritten_queries_preserve_numeric_capacity_checks_on_derived_matches() {
    let graph = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
        ex:s ex:p "9223372036854775808"^^xsd:integer ;
            geo:asWKT "POINT(1 1)"^^geo:wktLiteral .
        ex:a geo:asWKT "POINT(1 1)"^^geo:wktLiteral .
        "#,
        "turtle",
    )
    .unwrap();
    let sparql = format!(
        "{PREFIXES} SELECT ?s {{ ?s ex:p ?v ; geo:sfEquals ex:a . FILTER(?v = ex:missing) }}"
    );
    let prepared = geosparql_rewrite(&sparql).unwrap();
    assert!(run_prepared(&graph, &prepared).is_empty());
    let budget = sparq_engine::QueryBudget {
        strict_numeric_capacity: true,
        ..sparq_engine::QueryBudget::unlimited()
    };
    let error = with_functions(&geof_registry(), || {
        sparq_engine::query_prepared_with_budget_detailed(&graph, &prepared, &budget)
    })
    .unwrap_err();
    assert_eq!(
        error,
        sparq_engine::QueryFailure::Capacity(
            sparq_engine::EvaluationCapacity::NumericRepresentation
        )
    );
}

#[test]
fn rcc8_derivation_requires_two_areas_and_keeps_asserted_matches() {
    let graph = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:area geo:asWKT "POLYGON((0 0, 4 0, 4 4, 0 4, 0 0))"^^geo:wktLiteral ;
            geo:rcc8dc ex:assertedOnly, ex:assertedLine .
        ex:assertedLine geo:asWKT "LINESTRING(5 5, 6 6)"^^geo:wktLiteral .
        ex:otherArea geo:asWKT "MULTIPOLYGON(((5 5, 6 5, 6 6, 5 6, 5 5)))"^^geo:wktLiteral .
        ex:line geo:asWKT "LINESTRING(5 5, 6 6)"^^geo:wktLiteral .
        "#,
        "turtle",
    )
    .unwrap();
    let sparql = format!("{PREFIXES} SELECT ?o {{ ex:area geo:rcc8dc ?o }}");
    assert_eq!(
        run(&graph, &sparql),
        [
            "<http://example.org/assertedLine>",
            "<http://example.org/assertedOnly>",
            "<http://example.org/otherArea>",
        ]
    );
    assert!(run(
        &graph,
        &format!("{PREFIXES} SELECT ?o {{ ex:line geo:rcc8dc ?o }}")
    )
    .is_empty());
}

#[test]
fn default_geometry_takes_precedence_after_rdfs_materialization() {
    let (mut dict, mut triples) = Graph::parse_to_triples(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        geo:hasDefaultGeometry rdfs:subPropertyOf geo:hasGeometry .
        ex:reference geo:hasDefaultGeometry ex:near ; geo:hasGeometry ex:far .
        ex:other geo:hasDefaultGeometry ex:far ; geo:hasGeometry ex:near .
        ex:incomplete geo:hasDefaultGeometry ex:missing ; geo:hasGeometry ex:near .
        ex:fallback geo:hasGeometry ex:near .
        ex:near geo:asWKT "POINT(1 1)"^^geo:wktLiteral .
        ex:far geo:asWKT "POINT(9 9)"^^geo:wktLiteral .
        "#,
        "turtle",
    )
    .unwrap();
    sparq_reason::materialize_rdfs(&mut dict, &mut triples);
    let graph = Graph::from_parts(dict, triples);
    let got = run(
        &graph,
        &format!("{PREFIXES} SELECT ?o WHERE {{ ex:reference geo:sfEquals ?o }}"),
    );
    assert_eq!(
        got,
        [
            "<http://example.org/fallback>",
            "<http://example.org/near>",
            "<http://example.org/reference>"
        ]
    );
}

#[test]
fn either_default_geometry_predicate_takes_precedence() {
    for default in ["defaultGeometry", "hasDefaultGeometry"] {
        let (mut dict, mut triples) = Graph::parse_to_triples(
            &format!(
                r#"
                @prefix geo: <http://www.opengis.net/ont/geosparql#> .
                @prefix ex: <http://example.org/> .
                @prefix owl: <http://www.w3.org/2002/07/owl#> .
                @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
                geo:defaultGeometry owl:equivalentProperty geo:hasDefaultGeometry ;
                    rdfs:subPropertyOf geo:hasGeometry .
                geo:hasDefaultGeometry rdfs:subPropertyOf geo:hasGeometry .
                ex:feature geo:{default} ex:far ; geo:hasGeometry ex:near .
                ex:incomplete geo:{default} ex:missing ; geo:hasGeometry ex:near .
                ex:near geo:asWKT "POINT(1 1)"^^geo:wktLiteral .
                ex:far geo:asWKT "POINT(9 9)"^^geo:wktLiteral .
                "#
            ),
            "turtle",
        )
        .unwrap();
        sparq_reason::materialize_rdfs(&mut dict, &mut triples);
        let graph = Graph::from_parts(dict, triples);
        let other = if default == "defaultGeometry" {
            "hasDefaultGeometry"
        } else {
            "defaultGeometry"
        };
        assert!(!sparq_engine::ask(
            &graph,
            &format!("{PREFIXES} ASK {{ ex:feature geo:{other} ex:far }}")
        )
        .unwrap());
        for pattern in ["?f geo:sfEquals ?g", "?g geo:sfEquals ?f"] {
            let sparql = format!(
                "{PREFIXES} SELECT ?g WHERE {{
                    {pattern}
                    VALUES ?f {{ ex:feature ex:incomplete }}
                    VALUES ?g {{ ex:near ex:far }}
                }} ORDER BY ?g"
            );
            assert_eq!(
                run(&graph, &sparql),
                ["<http://example.org/far>"],
                "{default}: {pattern}"
            );
        }
        let fixed = format!(
            "{PREFIXES} SELECT ?g WHERE {{
                ex:feature geo:sfEquals ?g VALUES ?g {{ ex:near ex:far }}
            }} ORDER BY ?g"
        );
        assert_eq!(
            run(&graph, &fixed),
            ["<http://example.org/far>"],
            "{default}"
        );
    }
}

#[test]
fn geometry_nodes_support_wkt_and_gml_in_either_position() {
    let graph = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:feature geo:hasDefaultGeometry ex:gmlGeom .
        ex:gmlGeom geo:asGML '<gml:Point xmlns:gml="http://www.opengis.net/gml/3.2" srsName="http://www.opengis.net/def/crs/OGC/1.3/CRS84"><gml:pos>1 2</gml:pos></gml:Point>'^^geo:gmlLiteral .
        ex:wktGeom geo:asWKT "POINT(1 2)"^^geo:wktLiteral .
        "#,
        "turtle",
    )
    .unwrap();
    for pattern in ["ex:wktGeom geo:sfEquals ?x", "?x geo:sfEquals ex:wktGeom"] {
        assert_eq!(
            run(
                &graph,
                &format!("{PREFIXES} SELECT ?x WHERE {{ {pattern} }}")
            ),
            [
                "<http://example.org/feature>",
                "<http://example.org/gmlGeom>",
                "<http://example.org/wktGeom>"
            ]
        );
    }
}

#[test]
fn relation_identity_preserves_multiplicity_from_other_query_patterns() {
    let graph = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:feature geo:hasDefaultGeometry ex:geom ; geo:sfEquals ex:geom .
        ex:geom geo:asWKT "POINT(1 2)"^^geo:wktLiteral, "POINT(1.0 2.0)"^^geo:wktLiteral .
        "#,
        "turtle",
    )
    .unwrap();
    let got = run(
        &graph,
        &format!(
            "{PREFIXES} SELECT ?tag WHERE {{
            VALUES ?tag {{ ex:tag ex:tag }}
            ex:feature geo:sfEquals ?hidden
        }}"
        ),
    );
    assert_eq!(got, ["<http://example.org/tag>"; 4]);

    let got = run(
        &graph,
        &format!(
            "{PREFIXES} SELECT ?tag WHERE {{
            VALUES ?tag {{ ex:tag ex:tag }}
            ex:feature geo:sfEquals ex:geom
        }}"
        ),
    );
    assert_eq!(got, ["<http://example.org/tag>"; 2]);
}

#[test]
fn topology_pattern_keeps_blank_node_witnesses_for_join_and_projection() {
    let graph = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:feature geo:hasGeometry ex:geom ; geo:sfEquals ex:asserted .
        ex:ordinary geo:hasGeometry ex:geom ; ex:tag ex:kept .
        ex:geom geo:asWKT "POINT(1 2)"^^geo:wktLiteral ; ex:tag ex:kept .
        ex:asserted ex:tag ex:kept .
        ex:irrelevant ex:tag ex:unrelated .
        "#,
        "turtle",
    )
    .unwrap();
    assert_eq!(
        run(
            &graph,
            &format!(
                "{PREFIXES} SELECT ?tag WHERE {{
            ex:feature geo:sfEquals _:target .
            _:target ex:tag ?tag
        }}"
            )
        ),
        ["<http://example.org/kept>"; 3]
    );
}

#[test]
fn blank_node_witnesses_preserve_aggregate_solution_identity() {
    let graph = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:s geo:sfEquals ex:one, ex:two .
        ex:t geo:sfEquals ex:one .
        "#,
        "turtle",
    )
    .unwrap();
    let reg = geof_registry();
    for subject in ["?s", "ex:s"] {
        let text = format!(
            "{PREFIXES} SELECT (COUNT(*) AS ?all) (COUNT(DISTINCT *) AS ?unique)
             WHERE {{ {subject} geo:sfEquals _:target }}"
        );
        let prepared = geosparql_rewrite(&text).unwrap();
        let reference = sparq_engine::query(&graph, &text).unwrap();
        let reparsed = PreparedQuery::parse(&prepared.query().to_string()).unwrap();
        for (stage, query) in [("rewritten", &prepared), ("reparsed", &reparsed)] {
            let result = with_functions(&reg, || query_prepared(&graph, query)).unwrap();
            assert_eq!(result.rows, reference.rows, "{stage}: {subject}");
        }
    }
}

fn default_geometry_fixture() -> Graph {
    Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:a geo:hasDefaultGeometry ex:far ; geo:hasGeometry ex:near ; ex:tag ex:tagged .
        ex:near geo:asWKT "POINT(1 2)"^^geo:wktLiteral .
        ex:far geo:asWKT "POINT(3 4)"^^geo:wktLiteral .
        "#,
        "turtle",
    )
    .unwrap()
}

#[test]
fn exists_does_not_capture_an_outer_value_as_a_geometry_literal() {
    let graph = default_geometry_fixture();
    let sparql = format!(
        "{PREFIXES} SELECT ?__geo_g0 WHERE {{
          VALUES ?__geo_g0 {{ ex:unrelated }}
          FILTER EXISTS {{ ex:a geo:sfEquals ex:a }}
        }}"
    );
    assert_eq!(run(&graph, &sparql), ["<http://example.org/unrelated>"]);
}

#[test]
fn exists_does_not_capture_an_outer_value_in_the_default_link_check() {
    let graph = default_geometry_fixture();
    let sparql = format!(
        "{PREFIXES} SELECT ?o WHERE {{
          VALUES (?o ?__geo_g2) {{ (ex:near ex:unrelated) (ex:far ex:unrelated) }}
          FILTER EXISTS {{ ex:a geo:sfEquals ?o }}
        }}"
    );
    assert_eq!(run(&graph, &sparql), ["<http://example.org/far>"]);
}

#[test]
fn exists_subquery_matches_captured_endpoints_against_default_geometry() {
    let graph = default_geometry_fixture();
    for (outer, value, target, expected) in [
        ("local", "unrelated", "near", &[][..]),
        ("local", "unrelated", "far", &[][..]),
        ("local", "a", "near", &[][..]),
        ("local", "a", "far", &["<http://example.org/a>"][..]),
        ("renamed", "unrelated", "near", &[][..]),
        (
            "renamed",
            "unrelated",
            "far",
            &["<http://example.org/unrelated>"][..],
        ),
    ] {
        let sparql = format!(
            "{PREFIXES} SELECT ?{outer} WHERE {{
              VALUES ?{outer} {{ ex:{value} }}
              FILTER EXISTS {{
                SELECT ?tag WHERE {{ ?local geo:sfEquals ex:{target} ; ex:tag ?tag }}
              }}
            }}"
        );
        assert_eq!(run(&graph, &sparql), expected, "{sparql}");
    }
}

#[test]
fn nested_expressions_and_projections_reserve_their_variable_names() {
    let graph = default_geometry_fixture();
    let prepared = geosparql_rewrite(&format!(
        "{PREFIXES} SELECT ?a ?__geo_g1 WHERE {{
          VALUES ?a {{ ex:a }}
          FILTER EXISTS {{
            {{ SELECT (ex:unrelated AS ?__geo_g0) WHERE {{}} }}
            FILTER(COALESCE(EXISTS {{ ?a geo:sfEquals ex:a }}, ?__geo_g2))
          }}
        }}"
    ))
    .unwrap();
    assert_eq!(run_prepared(&graph, &prepared), ["<http://example.org/a>"]);
    let rendered = prepared.query().to_string();
    for reserved in ["?__geo_g1", "?__geo_g2"] {
        assert_eq!(rendered.matches(reserved).count(), 1, "{rendered}");
    }
}

#[test]
fn new_variables_avoid_names_of_predicates_and_graphs() {
    let graph = default_geometry_fixture();
    let names = |predicate: &str, scope: &str| {
        let mut rows = Vec::new();
        for (pattern, name) in [
            (
                format!("ex:a {predicate} ?x . ex:a geo:sfEquals ?b"),
                predicate,
            ),
            // The new name must be found in the pattern itself.
            (
                format!("ex:a {predicate} ?x . ex:a geo:sfEquals ?b"),
                "?b",
            ),
            (
                format!("ex:a geo:sfEquals ?b OPTIONAL {{ GRAPH {scope} {{ ?b ?p ?o }} }}"),
                "?b",
            ),
        ] {
            let query = format!("{PREFIXES} SELECT ({name} AS ?name) WHERE {{ {pattern} }}");
            let prepared = geosparql_rewrite(&query).unwrap();
            rows.push(run_prepared(&graph, &prepared));
        }
        rows
    };
    let expected = names("?predicate", "?graph");
    assert!(expected.iter().all(|rows| !rows.is_empty()));
    for i in 0..3 {
        let taken = format!("?__geo_g{i}");
        assert_eq!(names(&taken, &taken), expected, "{taken}");
    }
}

#[test]
fn a_relation_to_a_literal_stays_as_it_is() {
    let query = format!("{PREFIXES} SELECT ?a WHERE {{ ?a geo:sfEquals \"POINT(1 2)\" }}");
    let before = PreparedQuery::parse(&query).unwrap().into_query();
    assert_eq!(
        rewrite_query(before.clone()).to_string(),
        before.to_string()
    );
}

#[test]
fn prepared_endpoint_binding_preserves_default_geometry_precedence() {
    let graph = default_geometry_fixture();
    let prepare = |subject| {
        geosparql_rewrite(&format!(
            "{PREFIXES} SELECT ?o WHERE {{
              {subject} geo:sfEquals ?o VALUES ?o {{ ex:near ex:far }}
            }}"
        ))
        .unwrap()
    };
    let bound = prepare("?s")
        .bind(
            "s",
            oxrdf::NamedNode::new("http://example.org/a")
                .unwrap()
                .into(),
        )
        .unwrap();
    let expected = run_prepared(&graph, &prepare("ex:a"));
    assert_eq!(expected, ["<http://example.org/far>"]);
    assert_eq!(run_prepared(&graph, &bound), expected);
}

#[test]
fn prepared_blank_node_binding_preserves_the_endpoint_join() {
    let graph = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:bad geo:sfEquals ex:unmarked .
        ex:good geo:sfEquals _:target .
        _:target ex:mark ex:yes .
        "#,
        "turtle",
    )
    .unwrap();
    let marked = sparq_engine::query(
        &graph,
        &format!("{PREFIXES} SELECT ?o WHERE {{ ?o ex:mark ex:yes }}"),
    )
    .unwrap();
    let target = marked.rows[0][0].clone().unwrap();
    assert!(matches!(target, oxrdf::Term::BlankNode(_)));

    let sparql = format!(
        "{PREFIXES} SELECT ?s WHERE {{
            ?s geo:sfEquals ?o . ?o ex:mark ex:yes
        }} ORDER BY ?s"
    );
    let standard = PreparedQuery::parse(&sparql)
        .unwrap()
        .bind("o", target.clone())
        .unwrap();
    let bind_first = standard.with_query(rewrite_query(standard.query().clone()));
    let rewrite_first = geosparql_rewrite(&sparql)
        .unwrap()
        .bind("o", target)
        .unwrap();
    let expected = run_prepared(&graph, &standard);
    assert_eq!(expected, ["<http://example.org/good>"]);
    assert_eq!(run_prepared(&graph, &bind_first), expected);
    assert_eq!(run_prepared(&graph, &rewrite_first), expected);
}

#[test]
fn prepared_rewrite_recognizes_a_topology_predicate_after_binding() {
    let graph = default_geometry_fixture();
    let prepared = geosparql_rewrite(&format!(
        "VERSION \"1.2\" {PREFIXES} SELECT ?o WHERE {{
            ?s ?predicate ?o VALUES ?o {{ ex:near ex:far }}
        }}"
    ))
    .unwrap();
    let iri = |iri| oxrdf::NamedNode::new(iri).unwrap().into();
    let bound = prepared
        .bind("s", iri("http://example.org/a"))
        .unwrap()
        .bind(
            "predicate",
            iri("http://www.opengis.net/ont/geosparql#sfEquals"),
        )
        .unwrap();
    assert_eq!(bound.versions(), ["1.2"]);
    assert_eq!(run_prepared(&graph, &bound), ["<http://example.org/far>"]);
}

#[test]
fn exists_minus_sees_the_same_domains_as_materialized_topology() {
    let geometries = r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:a geo:sfEquals ex:a ; ex:mark ex:yes .
        ex:b geo:hasDefaultGeometry ex:g ; ex:mark ex:yes .
        ex:g geo:asWKT "POINT(1 2)"^^geo:wktLiteral .
    "#;
    let graph = Graph::load_str(geometries, "turtle").unwrap();
    let materialized = Graph::load_str(
        &format!("{geometries} ex:b geo:sfEquals ex:b, ex:g . ex:g geo:sfEquals ex:b, ex:g ."),
        "turtle",
    )
    .unwrap();
    for (inner, expected) in [
        (
            "?a geo:sfEquals ?a MINUS { ?a ex:mark ex:yes }",
            vec!["<http://example.org/a>", "<http://example.org/b>"],
        ),
        (
            "?a geo:sfEquals ex:a MINUS { ?a ex:mark ex:yes }",
            vec!["<http://example.org/a>"],
        ),
        (
            "?a geo:sfEquals ?o MINUS { ?a ex:mark ?o }",
            vec!["<http://example.org/a>", "<http://example.org/b>"],
        ),
        ("?a geo:sfEquals ?o MINUS { ?a geo:sfEquals ?o }", vec![]),
        (
            "?a geo:sfEquals ?a . ex:b geo:sfEquals ex:g MINUS { ?a ex:mark ex:yes }",
            vec!["<http://example.org/a>", "<http://example.org/b>"],
        ),
    ] {
        let sparql = format!(
            "{PREFIXES} SELECT ?a WHERE {{
              VALUES ?a {{ ex:a ex:b ex:missing }}
              FILTER EXISTS {{ {inner} }}
            }}"
        );
        let standard = sparq_engine::query(&materialized, &sparql).unwrap();
        assert_eq!(first_column(&standard), expected, "{inner}");
        assert_eq!(run(&graph, &sparql), expected, "{inner}");
    }
}

#[test]
fn service_request_round_trips_blank_node_witnesses() {
    let remote = Graph::load_str(
        r#"
        @prefix ex: <http://example.org/> .
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        ex:keep geo:sfEquals ex:tagged .
        ex:discard geo:sfEquals ex:untagged .
        ex:a geo:sfEquals ex:a, ex:b .
        ex:tagged ex:tag ex:yes ; ex:kind ex:valid .
        ex:untagged ex:kind ex:valid .
        "#,
        "turtle",
    )
    .unwrap();
    let mut services = LocalServiceRegistry::new();
    services.register("http://example.org/sparql", move |request| {
        let result = sparq_engine::query(&remote, request.query())?;
        Ok(LocalServiceRows::new(result.vars, result.rows))
    });
    let reg = geof_registry();
    let run_service = |sparql: &str| {
        let prepared = geosparql_rewrite(sparql).unwrap();
        with_local_services(&services, || {
            with_functions(&reg, || query_prepared(&Graph::new(), &prepared))
        })
        .unwrap_or_else(|error| panic!("{sparql}: {error}"))
    };
    let sparql = format!(
        "{PREFIXES} SELECT * WHERE {{
          SERVICE <http://example.org/sparql> {{
            ?s geo:sfEquals _:target .
            _:target (ex:kind|ex:otherKind) ex:valid .
            _:target ex:tag ex:yes .
          }}
        }}"
    );
    let result = run_service(&sparql);
    assert_eq!(result.vars, [oxrdf::Variable::new("s").unwrap()]);
    assert_eq!(first_column(&result), ["<http://example.org/keep>"]);

    for (subquery, count) in [
        ("SELECT DISTINCT * WHERE { ex:a geo:sfEquals _:target }", 1),
        ("SELECT * WHERE { ex:a geo:sfEquals _:target }", 2),
        (
            "SELECT DISTINCT * WHERE { ex:missing geo:sfEquals _:target }",
            0,
        ),
        ("SELECT ?s WHERE { ?s geo:sfEquals _:target }", 4),
    ] {
        let sparql = format!(
            "{PREFIXES} SELECT (COUNT(*) AS ?n) WHERE {{
              SERVICE ex:sparql {{ {{ {subquery} }} }}
            }}"
        );
        let result = run_service(&sparql);
        assert_eq!(result.vars, [oxrdf::Variable::new("n").unwrap()]);
        assert_eq!(
            result.rows,
            [vec![Some(oxrdf::Literal::from(count).into())]],
            "{subquery}"
        );
    }

    let result = run_service(&format!(
        "{PREFIXES} SELECT * WHERE {{
          SERVICE ex:sparql {{ {{ SELECT DISTINCT * WHERE {{ ex:a geo:sfEquals _:target }} }} }}
        }}"
    ));
    assert!(result.vars.is_empty());
    assert_eq!(result.rows, [Vec::new()]);
}

#[test]
fn topology_rewrite_uses_only_the_active_graph() {
    let graph = Graph::load_dataset(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:active {
            ex:feature geo:hasGeometry ex:geom ; geo:sfEquals ex:asserted .
            ex:geom geo:asWKT "POINT(1 2)"^^geo:wktLiteral .
        }
        ex:elsewhere {
            ex:feature geo:hasDefaultGeometry ex:other .
            ex:other geo:asWKT "POINT(1 2)"^^geo:wktLiteral .
        }
        "#,
        "trig",
    )
    .unwrap();
    let got = run(
        &graph,
        &format!(
            "{PREFIXES} SELECT ?o WHERE {{ GRAPH ex:active {{ ex:feature geo:sfEquals ?o }} }}"
        ),
    );
    assert_eq!(
        got,
        [
            "<http://example.org/asserted>",
            "<http://example.org/feature>",
            "<http://example.org/geom>"
        ]
    );
}

#[test]
fn asserted_topology_matches_even_without_geometry_operands() {
    let graph = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex: <http://example.org/> .
        ex:feature geo:sfEquals "opaque value" .
        "#,
        "turtle",
    )
    .unwrap();
    assert_eq!(
        run(
            &graph,
            &format!("{PREFIXES} SELECT ?s WHERE {{ ?s geo:sfEquals \"opaque value\" }}")
        ),
        ["<http://example.org/feature>"]
    );
}

#[test]
fn sf_within_property_form_resolves_default_geometry() {
    let graph = Graph::load_str(TTL, "turtle").unwrap();
    // ?f geo:sfWithin ex:region — London and Big Ben (both inside) match, and the
    // region itself (a polygon is sfWithin itself under DE-9IM — reflexive); Paris
    // (far outside) does not. No asserted topology triple anywhere.
    let got = run(
        &graph,
        "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
         PREFIX ex:  <http://example.org/>
         SELECT ?f WHERE { ?f geo:sfWithin ex:region }",
    );
    assert_eq!(
        got,
        vec![
            "<http://example.org/bigben>".to_string(),
            "<http://example.org/bigbenGeom>".to_string(),
            "<http://example.org/london>".to_string(),
            "<http://example.org/londonGeom>".to_string(),
            "<http://example.org/region>".to_string(),
            "<http://example.org/regionGeom>".to_string(),
        ],
        "sfWithin must select features and geometry nodes inside or equal to the region"
    );
}

#[test]
fn sf_contains_is_the_inverse_direction() {
    let graph = Graph::load_str(TTL, "turtle").unwrap();
    // ex:region geo:sfContains ?f — the region contains London, Big Ben, and
    // itself (reflexive); not Paris.
    let got = run(
        &graph,
        "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
         PREFIX ex:  <http://example.org/>
         SELECT ?f WHERE { ex:region geo:sfContains ?f }",
    );
    assert_eq!(
        got,
        vec![
            "<http://example.org/bigben>".to_string(),
            "<http://example.org/bigbenGeom>".to_string(),
            "<http://example.org/london>".to_string(),
            "<http://example.org/londonGeom>".to_string(),
            "<http://example.org/region>".to_string(),
            "<http://example.org/regionGeom>".to_string(),
        ]
    );
}

#[test]
fn two_variable_topology_pattern_is_a_full_relation() {
    let graph = Graph::load_str(TTL, "turtle").unwrap();
    // ?a geo:sfWithin ?b with both ends variable: every (a,b) whose geometry of a
    // is within geometry of b. Each geometry is within the region and within
    // itself (sfWithin is reflexive for equal geometries under DE-9IM), so this is
    // a 2-variable join — assert the known pair london-in-region appears.
    let prepared = geosparql_rewrite(
        "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
         SELECT ?a ?b WHERE { ?a geo:sfWithin ?b }",
    )
    .unwrap();
    let reg = geof_registry();
    let r = with_functions(&reg, || query_prepared(&graph, &prepared)).unwrap();
    let pairs: Vec<(String, String)> = r
        .rows
        .iter()
        .map(|row| {
            let cell = |i: usize| {
                row.get(i)
                    .and_then(|t| t.as_ref())
                    .map(|t| t.to_string())
                    .unwrap_or_default()
            };
            (cell(0), cell(1))
        })
        .collect();
    assert!(
        pairs.contains(&(
            "<http://example.org/london>".to_string(),
            "<http://example.org/region>".to_string(),
        )),
        "london within region missing from {pairs:?}"
    );
    // Paris is within NO other feature's geometry except itself.
    assert!(
        pairs.contains(&(
            "<http://example.org/paris>".to_string(),
            "<http://example.org/paris>".to_string(),
        )),
        "paris within itself missing from {pairs:?}"
    );
    assert!(
        !pairs.contains(&(
            "<http://example.org/paris>".to_string(),
            "<http://example.org/region>".to_string(),
        )),
        "paris must NOT be within the london region"
    );
}

#[test]
fn topology_pattern_composes_with_ordinary_patterns() {
    let ttl = r#"
@prefix geo: <http://www.opengis.net/ont/geosparql#> .
@prefix ex:  <http://example.org/> .
ex:region     geo:hasDefaultGeometry ex:regionGeom .
ex:regionGeom geo:asWKT "POLYGON((-0.25 51.45, 0.05 51.45, 0.05 51.57, -0.25 51.57, -0.25 51.45))"^^geo:wktLiteral .
ex:london     a ex:City ; geo:hasDefaultGeometry ex:lg .
ex:lg         geo:asWKT "POINT(-0.13 51.51)"^^geo:wktLiteral .
ex:depot      a ex:Warehouse ; geo:hasDefaultGeometry ex:dg .
ex:dg         geo:asWKT "POINT(-0.12 51.50)"^^geo:wktLiteral .
"#;
    let graph = Graph::load_str(ttl, "turtle").unwrap();
    // Combine an ordinary BGP triple (?f a ex:City) with a topology triple in the
    // SAME basic graph pattern: only the City inside the region survives.
    let got = run(
        &graph,
        "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
         PREFIX ex:  <http://example.org/>
         SELECT ?f WHERE { ?f a ex:City . ?f geo:sfWithin ex:region }",
    );
    assert_eq!(got, vec!["<http://example.org/london>".to_string()]);
}

#[test]
fn non_topology_predicate_is_left_as_an_asserted_triple() {
    let ttl = r#"
@prefix ex: <http://example.org/> .
ex:a ex:knows ex:b .
"#;
    let graph = Graph::load_str(ttl, "turtle").unwrap();
    // A non-topology predicate is NOT rewritten: it matches the asserted triple.
    let got = run(
        &graph,
        "PREFIX ex: <http://example.org/>
         SELECT ?f WHERE { ex:a ex:knows ?f }",
    );
    assert_eq!(got, vec!["<http://example.org/b>".to_string()]);
}

// ---------------------------------------------------------------------------
// sq-5ts8 — query-rewrite conformance for the OTHER two OGC
// topology-relation families.
//
// The OGC `/conf/query-rewrite-extension` conformance class spans all THREE
// topology-relation families — Simple Features (`geo:sf*`), Egenhofer
// (`geo:eh*`) and RCC8 (`geo:rcc8*`). The fixtures above cover only `sf*`; the
// rewrite (`src/rewrite.rs`) recognises all three (see `TOPOLOGY_RELATIONS`)
// but, until now, only `sf*` was proven end-to-end. These fixtures close that
// gap: an `eh*` and an `rcc8*` property form, answered with NO asserted
// topology triple, over polygons whose expected relation is the authoritative
// ground truth from
// `tests/relations.rs::egenhofer_and_rcc8_partition_region_pairs`
// (SMALL ⊏ BIG ⇒ ehInside / rcc8ntpp; BIG ∥ FAR ⇒ ehDisjoint / rcc8dc).
// ---------------------------------------------------------------------------

/// Polygons whose pairwise Egenhofer/RCC8 relations are pinned by the lexical
/// truth table in `tests/relations.rs`. SMALL lies strictly inside BIG; FAR is
/// disjoint from both. Each feature resolves through `geo:hasDefaultGeometry`.
const REGIONS_TTL: &str = r#"
@prefix geo: <http://www.opengis.net/ont/geosparql#> .
@prefix ex:  <http://example.org/> .

ex:small  geo:hasDefaultGeometry ex:smallGeom .
ex:smallGeom geo:asWKT "POLYGON((1 1, 2 1, 2 2, 1 2, 1 1))"^^geo:wktLiteral .

ex:big    geo:hasDefaultGeometry ex:bigGeom .
ex:bigGeom geo:asWKT "POLYGON((0 0, 4 0, 4 4, 0 4, 0 0))"^^geo:wktLiteral .

ex:far    geo:hasDefaultGeometry ex:farGeom .
ex:farGeom geo:asWKT "POLYGON((9 9, 10 9, 10 10, 9 10, 9 9))"^^geo:wktLiteral .

# No asserted geo:eh*/geo:rcc8* triple anywhere.
"#;

#[test]
fn egenhofer_property_form_resolves_default_geometry() {
    let graph = Graph::load_str(REGIONS_TTL, "turtle").unwrap();
    // ?f geo:ehInside ex:big — SMALL is the one region strictly inside BIG.
    // (BIG is ehEquals, not ehInside, of itself; FAR is ehDisjoint.)
    let got = run(
        &graph,
        "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
         PREFIX ex:  <http://example.org/>
         SELECT ?f WHERE { ?f geo:ehInside ex:big }",
    );
    assert_eq!(
        got,
        [
            "<http://example.org/small>",
            "<http://example.org/smallGeom>"
        ],
        "ehInside must select the feature and geometry strictly inside BIG"
    );
}

#[test]
fn egenhofer_disjoint_property_form() {
    let graph = Graph::load_str(REGIONS_TTL, "turtle").unwrap();
    // ?f geo:ehDisjoint ex:far — BIG and SMALL are both disjoint from FAR; FAR
    // is ehEquals (not ehDisjoint) of itself.
    let got = run(
        &graph,
        "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
         PREFIX ex:  <http://example.org/>
         SELECT ?f WHERE { ?f geo:ehDisjoint ex:far }",
    );
    assert_eq!(
        got,
        vec![
            "<http://example.org/big>".to_string(),
            "<http://example.org/bigGeom>".to_string(),
            "<http://example.org/small>".to_string(),
            "<http://example.org/smallGeom>".to_string(),
        ]
    );
}

#[test]
fn rcc8_ntpp_property_form_resolves_default_geometry() {
    let graph = Graph::load_str(REGIONS_TTL, "turtle").unwrap();
    // ?f geo:rcc8ntpp ex:big — SMALL is a non-tangential proper part of BIG.
    // rcc8ntpp is irreflexive, so BIG is NOT rcc8ntpp of itself; FAR is rcc8dc.
    let got = run(
        &graph,
        "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
         PREFIX ex:  <http://example.org/>
         SELECT ?f WHERE { ?f geo:rcc8ntpp ex:big }",
    );
    assert_eq!(
        got,
        [
            "<http://example.org/small>",
            "<http://example.org/smallGeom>"
        ],
        "rcc8ntpp must select the feature and geometry inside BIG without touching its boundary"
    );
}

#[test]
fn rcc8_inverse_direction_property_form() {
    let graph = Graph::load_str(REGIONS_TTL, "turtle").unwrap();
    // ex:big geo:rcc8ntppi ?f — the inverse: BIG has SMALL as a non-tangential
    // proper part (rcc8ntppi is rcc8ntpp with the arguments swapped).
    let got = run(
        &graph,
        "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
         PREFIX ex:  <http://example.org/>
         SELECT ?f WHERE { ex:big geo:rcc8ntppi ?f }",
    );
    assert_eq!(
        got,
        [
            "<http://example.org/small>",
            "<http://example.org/smallGeom>"
        ]
    );
}

#[test]
fn egenhofer_standard_entry_point_does_not_rewrite() {
    // HONESTY anchor mirroring `standard_entry_point_does_not_rewrite` for the
    // Egenhofer family: WITHOUT geosparql_rewrite, a geo:ehInside predicate binds
    // only asserted triples (there are none), so zero results.
    let graph = Graph::load_str(REGIONS_TTL, "turtle").unwrap();
    let reg = geof_registry();
    let r = with_functions(&reg, || {
        sparq_engine::query(
            &graph,
            "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
             PREFIX ex:  <http://example.org/>
             SELECT ?f WHERE { ?f geo:ehInside ex:big }",
        )
    })
    .unwrap();
    assert_eq!(
        r.len(),
        0,
        "the STANDARD entry point must NOT auto-expand the eh* property form"
    );
}

#[test]
fn rewrite_is_a_no_op_for_non_topology_queries() {
    // The algebra-level entry point leaves a topology-free query structurally
    // identical (so the standard evaluator behaviour is untouched).
    let q = "PREFIX ex: <http://example.org/>
             SELECT ?s ?o WHERE { ?s ex:p ?o . FILTER(?o > 3) }";
    let before = sparq_engine::PreparedQuery::parse(q).unwrap().into_query();
    let after = rewrite_query(before.clone());
    assert_eq!(before.to_string(), after.to_string());
}

#[test]
fn standard_entry_point_does_not_rewrite() {
    // HONESTY anchor: WITHOUT geosparql_rewrite, the property form binds only
    // asserted triples — here there are none, so zero results. This is the
    // contrast that the rewrite entry point fixes.
    let graph = Graph::load_str(TTL, "turtle").unwrap();
    let reg = geof_registry();
    let r = with_functions(&reg, || {
        sparq_engine::query(
            &graph,
            "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
             PREFIX ex:  <http://example.org/>
             SELECT ?f WHERE { ?f geo:sfWithin ex:region }",
        )
    })
    .unwrap();
    assert_eq!(
        r.len(),
        0,
        "the STANDARD entry point must NOT auto-expand the property form"
    );
}
