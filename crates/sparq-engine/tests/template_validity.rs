//! A template instance that is not an RDF triple is left out of an update and of a CONSTRUCT
//! result, and the other instances of the same solution are kept.

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::{
    apply_effects, construct, parse_update_rec2013, update, update_in_place,
    update_in_place_capturing, where_update_effects, QueryBudget,
};

const DATA: &str = "<urn:a> <urn:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n<urn:a> <urn:q> <urn:c> <urn:g> .";
/// One solution: `?s` and `?i` are IRIs, `?l` a literal, `?b` a blank node, `?t` a triple term;
/// `?u` is never bound.
const WHERE: &str = "WHERE { ?s <urn:p> ?l BIND(<urn:i> AS ?i) BIND(BNODE() AS ?b) BIND(TRIPLE(?s, ?i, ?l) AS ?t) }";
const INVALID: [&str; 12] = [
    "?l <urn:x> ?s",
    "?t <urn:x> ?s",
    "?u <urn:x> ?s",
    "?s ?l ?i",
    "?s ?b ?i",
    "?s ?t ?i",
    "?s ?u ?i",
    "?s <urn:x> ?u",
    "?s <urn:x> <<(?l ?i ?s)>>",
    "?s <urn:x> <<(?t ?i ?s)>>",
    "?s <urn:x> <<(?s ?b ?i)>>",
    "?s <urn:x> <<(?s ?i <<(?s ?l ?i)>>)>>",
];

fn quads(graph: &Graph) -> Vec<String> {
    let line = |g: &str, d: &Graph, [s, p, o]: [_; 3]| {
        format!(
            "{g} {} {} {}",
            d.dict().term(s),
            d.dict().term(p),
            d.dict().term(o)
        )
    };
    let mut out: Vec<_> = graph
        .iter_ids()
        .map(|t| line("default", graph, t))
        .collect();
    for (name, g) in graph.named() {
        out.extend(g.iter_ids().map(|t| line(&name.to_string(), g, t)));
    }
    out.sort();
    out
}

/// Runs `text` through every update path, checks that they agree, and returns the result.
fn run(base: &Graph, text: &str) -> Vec<String> {
    let budget = QueryBudget::unlimited();
    let rebuilt = quads(&update(base, text).unwrap());
    let mut live = base.fork();
    update_in_place(&mut live, text).unwrap();
    assert_eq!(quads(&live), rebuilt, "in place: {text}");
    let mut captured = base.fork();
    let effects = update_in_place_capturing(&mut captured, text, &budget).unwrap();
    let parsed = parse_update_rec2013(text).unwrap();
    let read_only = where_update_effects(base, &parsed, None, &budget)
        .unwrap()
        .unwrap();
    for effects in [effects, read_only] {
        let mut replayed = base.fork();
        apply_effects(&mut replayed, &effects).unwrap();
        assert_eq!(quads(&replayed), rebuilt, "replayed: {text}");
    }
    rebuilt
}

fn base() -> Graph {
    Graph::load_dataset(DATA, "nquads").unwrap()
}

#[test]
fn insert_templates_leave_out_instances_that_are_not_triples() {
    for invalid in INVALID {
        for (open, close, slot) in [
            ("", "", "default"),
            ("GRAPH <urn:g> {", "}", "<urn:g>"),
            ("GRAPH ?i {", "}", "<urn:i>"),
        ] {
            let mut expected = quads(&base());
            expected.push(format!(
                "{slot} <urn:a> <urn:kept> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>"
            ));
            expected.sort();
            let text = format!("INSERT {{ {open} {invalid} . ?s <urn:kept> ?l {close} }} {WHERE}");
            assert_eq!(run(&base(), &text), expected, "{text}");
        }
    }
}

#[test]
fn delete_templates_match_nothing_with_instances_that_are_not_triples() {
    // `DELETE` templates take no blank node, but a variable can still be bound to one.
    for invalid in INVALID {
        let text = format!("DELETE {{ {invalid} . GRAPH <urn:g> {{ {invalid} }} }} {WHERE}");
        assert_eq!(run(&base(), &text), quads(&base()), "{text}");
        let text = format!("DELETE {{ {invalid} . ?s <urn:p> ?l }} {WHERE}");
        assert_eq!(
            run(&base(), &text),
            ["<urn:g> <urn:a> <urn:q> <urn:c>"],
            "{text}"
        );
    }
}

#[test]
fn delete_effects_hold_only_triples() {
    for invalid in INVALID {
        let parsed = parse_update_rec2013(&format!("DELETE {{ {invalid} }} {WHERE}")).unwrap();
        let effects = where_update_effects(&base(), &parsed, None, &QueryBudget::unlimited())
            .unwrap()
            .unwrap();
        assert!(effects.is_empty(), "{invalid}: {effects:?}");
    }
}

#[test]
fn a_graph_variable_bound_to_a_literal_or_triple_term_writes_nothing() {
    for graph in ["?l", "?t", "?u"] {
        let text = format!("INSERT {{ GRAPH {graph} {{ ?s <urn:x> ?l }} }} {WHERE}");
        assert_eq!(run(&base(), &text), quads(&base()), "{text}");
        assert_eq!(update(&base(), &text).unwrap().named().len(), 1, "{text}");
    }
}

#[test]
fn valid_triple_terms_and_annotations_are_written() {
    let text = format!(
        "INSERT {{ ?b <urn:x> <<(?s ?i <<(?b ?i ?l)>>)>> . ?s ?i ?t {{| <urn:x> ?l |}} }} {WHERE}"
    );
    assert_eq!(run_len(&text), 4);
    // The annotated triple has a literal subject, so neither it nor the triple term it would
    // reify is written. The annotation itself is a valid triple about the reifier.
    let text = format!("INSERT {{ ?l ?i ?s {{| <urn:x> ?l |}} }} {WHERE}");
    assert_eq!(run_len(&text), 1);
}

/// The number of triples `text` adds. Blank nodes are fresh in every run, so only counts compare.
fn run_len(text: &str) -> usize {
    let mut live = base();
    update_in_place(&mut live, text).unwrap();
    assert_eq!(update(&base(), text).unwrap().len(), live.len(), "{text}");
    live.len() - base().len()
}

#[test]
fn construct_and_insert_templates_agree() {
    for invalid in INVALID {
        let triples = construct(
            &base(),
            &format!("CONSTRUCT {{ {invalid} . ?s <urn:kept> ?t }} {WHERE}"),
        )
        .unwrap();
        assert_eq!(triples.len(), 1, "{invalid}: {triples:?}");
        assert!(matches!(triples[0].object, Term::Triple(_)));
    }
}

#[test]
fn a_durable_store_takes_the_valid_instances_and_reopens() {
    let dir = std::env::temp_dir().join(format!("sparq-template-validity-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    base().save(&dir).unwrap();
    let mut store = Graph::open(&dir).unwrap();
    let invalid = INVALID.join(" . ");
    update_in_place(
        &mut store,
        &format!(
            "INSERT {{ {invalid} . ?s <urn:kept> ?i . GRAPH <urn:g> {{ {invalid} . ?s <urn:kept> ?i }} }} {WHERE} ;
             DELETE {{ {invalid} . ?s <urn:p> ?l }} {WHERE} ;
             INSERT DATA {{ <urn:last> <urn:p> 2 }}"
        ),
    )
    .unwrap();
    let expected = [
        "<urn:g> <urn:a> <urn:kept> <urn:i>",
        "<urn:g> <urn:a> <urn:q> <urn:c>",
        "default <urn:a> <urn:kept> <urn:i>",
        "default <urn:last> <urn:p> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer>",
    ];
    assert_eq!(quads(&store), expected);
    drop(store);
    let mut store = Graph::open(&dir).unwrap();
    assert_eq!(quads(&store), expected, "after replaying the log");
    store.compact().unwrap();
    drop(store);
    assert_eq!(
        quads(&Graph::open(&dir).unwrap()),
        expected,
        "after compaction"
    );
    std::fs::remove_dir_all(&dir).ok();
}
