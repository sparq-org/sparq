//! Long chains of shapes that refer to each other parse and validate on a small
//! stack, with the same outcome as a short chain.

use sparq_core::Graph;
use sparq_shacl::{validate, validate_with_model, ShapesModel, ValidationReport};
use std::collections::BTreeSet;
use std::fmt::Write;

const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .
@prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
@prefix ex: <http://example.org/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
";
/// Every node here leads back to itself, so any chain stays on one focus.
const DATA: &str = "ex:n ex:p ex:n ; rdf:reifies <<( ex:n ex:p ex:n )>> .
ex:l rdf:first ex:l ; rdf:rest () ; ex:p ex:l .";
const LONG: usize = 5_000;

fn graph(ttl: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{ttl}"), "turtle").unwrap()
}

fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let thread = std::thread::Builder::new().stack_size(2 << 20);
    thread.spawn(f).unwrap().join().unwrap()
}

/// `links` statements from each shape to the next (`{next}`), then a last shape
/// that no node conforms to.
fn chain(focus: &str, links: usize, statement: &str) -> String {
    let mut ttl = format!("ex:s0 sh:targetNode {focus} .\n");
    for i in 0..links {
        let statement = statement.replace("{next}", &format!("ex:s{}", i + 1));
        let _ = writeln!(ttl, "ex:s{i} {statement} .");
    }
    let _ = writeln!(ttl, "ex:s{links} sh:path ex:p ; sh:maxCount 0 .");
    ttl
}

fn summary(report: &ValidationReport) -> Vec<(String, String)> {
    let results = report.results.iter();
    results
        .map(|r| (r.focus_node.to_string(), r.source_component.clone()))
        .collect()
}

fn check_chain(name: &'static str, focus: &'static str, statement: &'static str) {
    let short = validate(&graph(DATA), &graph(&chain(focus, 4, statement)));
    let long = on_small_stack(move || {
        let (data, shapes) = (graph(DATA), graph(&chain(focus, LONG, statement)));
        let model = ShapesModel::parse(&shapes);
        let report = validate_with_model(&data, &model);
        let _ = report.to_turtle();
        report
    });
    assert_eq!(summary(&short), summary(&long), "{name}");
    assert_eq!(short.conforms, long.conforms, "{name}");
    let kinds = |report: &ValidationReport| {
        let messages = report.diagnostics.iter().map(|d| d.message.clone());
        messages.collect::<BTreeSet<_>>()
    };
    assert_eq!(kinds(&short), kinds(&long), "{name}");
}

macro_rules! chains {
    ($($name:ident: $focus:literal, $statement:literal;)*) => {$(
        #[test]
        fn $name() {
            check_chain(stringify!($name), $focus, $statement);
        }
    )*};
}

chains! {
    node: "ex:n", "sh:node {next}";
    node_on_path: "ex:n", "sh:path ex:p ; sh:node {next}";
    property: "ex:n", "sh:path ex:p ; sh:property {next}";
    not: "ex:n", "sh:not {next}";
    and: "ex:n", "sh:and ( {next} )";
    or: "ex:n", "sh:or ( {next} )";
    xone: "ex:n", "sh:xone ( {next} )";
    some_value: "ex:n", "sh:path ex:p ; sh:someValue {next}";
    member_shape: "ex:l", "sh:memberShape {next}";
    reifier_shape: "ex:n", "sh:path ex:p ; sh:reifierShape {next}";
    qualified: "ex:n", "sh:path ex:p ; sh:qualifiedValueShape {next} ; sh:qualifiedMinCount 1";
    condition: "ex:n", "sh:condition {next}";
}

/// The ill-formed predicate and message of each record.
fn records(shapes: &str) -> Vec<(String, String)> {
    let shapes = format!("{shapes} .");
    on_small_stack(move || {
        let model = ShapesModel::parse(&graph(&shapes));
        let records = model.ill_formed().iter();
        records
            .map(|r| {
                (
                    r.predicate.replace("http://www.w3.org/ns/shacl#", ""),
                    r.message.clone(),
                )
            })
            .collect()
    })
}

fn nested(open: &str, inner: &str, close: &str, levels: usize) -> String {
    format!("{}{inner}{}", open.repeat(levels), close.repeat(levels))
}

#[test]
fn paths_nest_64_levels() {
    for (open, close) in [
        ("[ sh:inversePath ", " ]"),
        ("[ sh:zeroOrMorePath ", " ]"),
        ("( ex:p ", " )"),
        ("[ sh:alternativePath ( ex:p ", " ) ]"),
    ] {
        for (levels, limit) in [(64, false), (65, true), (LONG, true)] {
            let path = nested(open, "ex:p", close, levels);
            let found = records(&format!("ex:s a sh:PropertyShape ; sh:path {path}"));
            assert_eq!(found.len(), usize::from(limit), "{open} {levels}");
            assert!(found
                .iter()
                .all(|(_, m)| m.contains("deeper than 64 levels")));
        }
    }
}

/// Each `_:n` refers to the next one twice.
fn doubling(statement: &str) -> String {
    let levels = (0..60).map(|i| {
        let next = format!("_:n{}", i + 1);
        format!("_:n{i} {} .\n", statement.replace("{next}", &next))
    });
    levels.collect()
}

#[test]
fn repeated_path_nodes_have_a_limit() {
    let twice = "ex:s sh:property [ sh:path ( _:i _:i ) ] . _:i sh:inversePath ex:p";
    assert_eq!(records(twice), []);
    let paths = doubling("sh:alternativePath ( {next} {next} )");
    let found = records(&format!(
        "{paths} _:n60 sh:inversePath ex:p . ex:s a sh:PropertyShape ; sh:path _:n0"
    ));
    assert_eq!(found.len(), 1);
    assert!(found[0].1.contains("repeats its nodes too often"));
}

#[test]
fn records_follow_the_nesting_of_the_shapes() {
    let found = records(
        "ex:s a sh:NodeShape ; sh:minLength 'a' ; sh:not [ sh:maxLength 'b' ; sh:node ex:t ] ;
            sh:property [ sh:path ex:p ; sh:minCount 'c' ; sh:uniqueLang 3 ], ex:t ;
            sh:uniqueMembers 4 .
         ex:t sh:path ex:p ; sh:closed 5 ; sh:node [ sh:in 6 ] ; sh:singleLine 7",
    );
    let predicates: Vec<_> = found.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        predicates,
        [
            "minLength",
            "maxLength",
            "closed",
            "in",
            "singleLine",
            "minCount",
            "uniqueLang",
            "uniqueMembers",
            // Only a complete model shows that `ex:t` is a property shape.
            "node",
        ]
    );
}

#[cfg(feature = "shacl-af")]
mod expressions {
    use super::*;

    #[test]
    fn expressions_nest_64_levels() {
        for (levels, limit) in [(63, false), (64, true), (LONG, true)] {
            let expr = nested("[ shnex:count ", "ex:p", " ]", levels);
            let found = records(&format!("ex:s a sh:NodeShape ; sh:expression {expr}"));
            assert_eq!(found.len(), usize::from(limit), "{levels}");
        }
        let unions = doubling("shnex:union ( {next} {next} )");
        let found = records(&format!(
            "{unions} _:n60 shnex:count ex:p . ex:s a sh:NodeShape ; sh:expression _:n0"
        ));
        assert_eq!(found.len(), 1);
    }

    /// Shapes that refer to each other through expressions, each at the end of a
    /// chain of plain references.
    #[test]
    fn checks_nest_through_expressions() {
        for (levels, limit) in [(30, false), (70, true)] {
            let mut shapes = "ex:s0_0 sh:targetNode ex:n .\n".to_string();
            for i in 0..levels {
                for j in 0..20 {
                    let _ = writeln!(shapes, "ex:s{i}_{j} sh:not [ sh:not ex:s{i}_{} ] .", j + 1);
                }
                let next = i + 1;
                let _ = writeln!(
                    shapes,
                    "ex:s{i}_20 a sh:NodeShape ; sh:expression [ shnex:matchAll ex:s{next}_0 ; shnex:nodes sh:this ] ."
                );
            }
            let _ = writeln!(shapes, "ex:s{levels}_0 sh:nodeKind sh:IRI .");
            let report = on_small_stack(move || validate(&graph(DATA), &graph(&shapes)));
            assert!(report.conforms);
            assert_eq!(!report.diagnostics.is_empty(), limit, "{levels}");
        }
    }
}

#[cfg(feature = "shacl-af")]
mod rules {
    use super::*;
    use oxrdf::{NamedNode, Term};
    use sparq_shacl::{apply_rules, conforms};

    /// Neither a condition nor a target that was not read in full counts as met.
    #[test]
    fn rules_need_every_path_and_expression() {
        let path = |levels: usize| {
            let path = nested("[ sh:zeroOrMorePath ", "ex:q", " ]", levels);
            format!("sh:property [ sh:path {path} ; sh:maxCount 1 ]")
        };
        let expression = |levels: usize| {
            let expr = nested(
                "[ shnex:distinct ",
                "[ shnex:exists ex:p ]",
                " ]",
                levels - 2,
            );
            format!("sh:expression {expr}")
        };
        for (shape, met) in [
            (path(64), true),
            (path(65), false),
            (expression(63), true),
            (expression(70), false),
        ] {
            let rule = "sh:rule [ a sh:TripleRule ; sh:subject ex:n ; sh:predicate ex:r ;
                sh:object ex:o ; sh:condition ex:c ]";
            let conditional = graph(&format!(
                "ex:s a sh:NodeShape ; sh:targetNode ex:n ; {rule} . ex:c a sh:NodeShape ; {shape} ."
            ));
            let targeted = graph(&format!(
                "ex:s a sh:NodeShape ; sh:targetWhere [ a sh:NodeShape ; {shape} ] ; {} .",
                rule.replace("; sh:condition ex:c", "")
            ));
            let data = graph(DATA);
            for shapes in [&conditional, &targeted] {
                let inferred = apply_rules(&data, shapes).triples;
                assert_eq!(inferred.len(), usize::from(met), "{shape}");
            }
            let node = |name| {
                Term::from(NamedNode::new_unchecked(format!(
                    "http://example.org/{name}"
                )))
            };
            let check = conforms(&data, &conditional, &node("c"));
            assert_eq!(check.holds(&node("n")), met, "{shape}");
        }
    }

    /// The focus nodes of a derived value come from the top of the chain, through
    /// each of the paths that lead to it.
    #[test]
    fn derived_values_follow_the_property_chain() {
        for (levels, width) in [(4, 1), (LONG, 1), (40, 3)] {
            let mut shapes = "ex:s0_0 sh:targetNode ex:n .
                ex:r a sh:SPARQLRule ; sh:expectedPredicate ex:last ;
                    sh:construct 'CONSTRUCT { ?s <http://example.org/r> ?v } WHERE { ?s <http://example.org/last> ?v }' .\n"
                .to_string();
            for i in 0..levels {
                for (j, k) in (0..width).flat_map(|j| (0..width).map(move |k| (j, k))) {
                    let _ = writeln!(
                        shapes,
                        "ex:s{i}_{j} sh:path ex:p ; sh:property ex:s{}_{k} .",
                        i + 1
                    );
                }
            }
            for j in 0..width {
                let _ = writeln!(
                    shapes,
                    "ex:s{levels}_{j} sh:path ex:last ; sh:values ex:v ."
                );
            }
            let inferred = on_small_stack(move || {
                sparq_shacl::rules12::apply_rules(&graph(DATA), &graph(&shapes), None)
            });
            assert_eq!(inferred.unwrap().triples.len(), 1, "{levels} {width}");
        }
    }
}
