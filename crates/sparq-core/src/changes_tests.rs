use super::*;
use std::collections::BTreeSet;

type Quads = BTreeSet<(String, String)>;

fn quads(graph: &Graph) -> Quads {
    let part = |name: String, g: &Graph| -> Vec<_> {
        g.iter_ids().map(|ids| (name.clone(), format!("{:?}", g.terms_of(ids)))).collect()
    };
    let named = graph.named().iter().flat_map(|(name, g)| part(name.to_string(), g));
    part(String::new(), graph).into_iter().chain(named).collect()
}

/// Checks both directions against a comparison of the two states as text.
fn check(newer: &Graph, older: &Graph) {
    for (newer, older) in [(newer, older), (older, newer)] {
        let changes = newer.changes_since(older).unwrap();
        let listed = |part: fn(&GraphChanges) -> &Vec<[Term; 3]>| {
            let all: Vec<_> = changes
                .iter()
                .flat_map(|c| {
                    let name = c.name.as_ref().map_or(String::new(), Term::to_string);
                    part(c).iter().map(move |t| (name.clone(), format!("{t:?}")))
                })
                .collect();
            let set: Quads = all.iter().cloned().collect();
            assert_eq!(all.len(), set.len(), "a triple is listed twice");
            set
        };
        let (new, old) = (quads(newer), quads(older));
        assert_eq!(listed(|c| &c.inserts), new.difference(&old).cloned().collect());
        assert_eq!(listed(|c| &c.deletes), old.difference(&new).cloned().collect());
        assert!(changes.iter().all(|c| !c.inserts.is_empty() || !c.deletes.is_empty()));
    }
}

fn load(text: &str) -> Graph {
    Graph::load_dataset(text, "nquads").unwrap()
}

fn iri(s: &str) -> Term {
    Term::NamedNode(oxrdf::NamedNode::new_unchecked(format!("urn:{s}")))
}

/// Triples with each kind of term. Neighbouring numbers share some of their terms.
fn triple(i: u8) -> [Term; 3] {
    let object = match i % 6 {
        0 => Term::Literal(Literal::from(i64::from(i / 12))),
        1 => Term::Literal(Literal::from(-i64::from(i))),
        2 => Term::Literal(Literal::new_language_tagged_literal_unchecked("a", ["en", "fr"][usize::from(i / 6 % 2)])),
        3 => Term::BlankNode(oxrdf::BlankNode::new_unchecked(format!("b{}", i / 12))),
        4 => iri(&format!("o/{i}")),
        _ => Term::Triple(Box::new(oxrdf::Triple::new(
            oxrdf::NamedNode::new_unchecked(format!("urn:t/{}", i / 12)),
            oxrdf::NamedNode::new_unchecked("urn:p"),
            Term::Literal(Literal::new_simple_literal(format!("inner {i}"))),
        ))),
    };
    [iri(&format!("s/{}", i % 5)), iri("p"), object]
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]
    #[test]
    fn states_of_one_history_are_compared_as_their_texts(
        steps in proptest::collection::vec((0u8..9, 0u8..4, proptest::collection::vec(0u8..40, 1..6)), 1..14),
    ) {
        let mut states = vec![Graph::new()];
        for (kind, name, values) in &steps {
            let mut next = states.last().unwrap().fork();
            let triples: Vec<_> = values.iter().map(|&i| triple(i)).collect();
            let name = iri(&format!("g/{name}"));
            match kind {
                0 | 1 => next.apply_delta(&triples, &[]).unwrap(),
                2 => next.apply_delta(&[], &triples).unwrap(),
                3 | 4 => {
                    let i = next.ensure_named(&name).unwrap();
                    next.apply_delta_to_named(i, &triples, &[]).unwrap();
                }
                5 => {
                    if let Some(i) = next.named_graph_index(&name) {
                        next.apply_delta_to_named(i, &[], &triples).unwrap();
                    }
                }
                6 => next.compact().unwrap(),
                7 => next.vacuum().unwrap(),
                _ => drop(next.remove_named(&name).unwrap()),
            }
            states.push(next);
        }
        for older in &states {
            check(states.last().unwrap(), older);
        }
        for pair in states.windows(2) {
            check(&pair[1], &pair[0]);
        }
    }
}

#[test]
fn a_fork_is_compared_by_its_pending_changes() {
    let base = load("<urn:a> <urn:p> <urn:1> .\n<urn:b> <urn:p> <urn:2> .\n");
    let mut older = base.fork();
    older.apply_delta(&[triple(4), triple(10)], &[]).unwrap();
    let mut newer = older.fork();
    newer.apply_delta(&[triple(16)], &[triple(4)]).unwrap();
    assert_eq!(full_comparisons(|| check(&newer, &older)), 0);
    let changes = newer.changes_since(&older).unwrap();
    let expected = GraphChanges { name: None, inserts: vec![triple(16)], deletes: vec![triple(4)] };
    assert_eq!(changes, [expected]);
    assert_eq!(older.changes_since(&older.fork()).unwrap(), []);

    newer.compact().unwrap();
    assert_eq!(full_comparisons(|| check(&newer, &older)), 2);
}

#[test]
fn forks_that_gave_one_id_to_different_terms_are_told_apart() {
    let base = load("<urn:a> <urn:p> <urn:b> .\n");
    let [mut one, mut other] = [base.fork(), base.fork()];
    one.apply_delta(&[triple(4), triple(5)], &[]).unwrap();
    other.apply_delta(&[triple(10), triple(11)], &[]).unwrap();
    assert_eq!(full_comparisons(|| check(&one, &other)), 0);
    // The same terms, in another order.
    let [mut one, mut other] = [base.fork(), base.fork()];
    one.apply_delta(&[triple(5), triple(17)], &[]).unwrap();
    other.apply_delta(&[triple(17), triple(5)], &[]).unwrap();
    check(&one, &other);
}

#[test]
fn separately_loaded_graphs_are_compared_by_their_terms() {
    let lines: Vec<_> = (0..40)
        .map(|i| {
            let [s, p, o] = triple(i);
            format!("{s} {p} {o} .\n{s} {p} {o} <urn:g/{}> .\n", i % 3)
        })
        .collect();
    let forwards = load(&lines.concat());
    let backwards = load(&lines[3..].iter().rev().map(String::as_str).collect::<String>());
    check(&forwards, &backwards);
    assert_eq!(forwards.changes_since(&load(&lines.concat())).unwrap(), []);
}

#[test]
fn the_changed_graphs_come_in_the_order_of_the_dataset() {
    let older = load("<urn:a> <urn:p> <urn:1> <urn:g/1> .\n<urn:a> <urn:p> <urn:1> <urn:g/2> .\n<urn:a> <urn:p> <urn:1> <urn:g/3> .\n");
    let mut newer = older.fork();
    newer.remove_named(&iri("g/2")).unwrap();
    for name in [iri("g/3"), iri("g/4"), iri("empty")] {
        let i = newer.ensure_named(&name).unwrap();
        if name != iri("empty") {
            newer.apply_delta_to_named(i, &[triple(4)], &[]).unwrap();
        }
    }
    newer.apply_delta(&[triple(4)], &[]).unwrap();
    check(&newer, &older);
    let names: Vec<_> = newer.changes_since(&older).unwrap().into_iter().map(|c| c.name).collect();
    assert_eq!(names, [None, Some(iri("g/3")), Some(iri("g/4")), Some(iri("g/2"))]);
}

#[test]
fn graphs_with_one_name_count_as_one() {
    let mut twice = Graph::new();
    for part in ["<urn:a> <urn:p> <urn:1>, <urn:2> .", "<urn:a> <urn:p> <urn:2>, <urn:3> ."] {
        twice.add_named(iri("g"), Graph::load_str(part, "turtle").unwrap()).unwrap();
    }
    let once = load("<urn:a> <urn:p> <urn:1> <urn:g> .\n<urn:a> <urn:p> <urn:4> <urn:g> .\n");
    check(&twice, &once);
    check(&twice, &Graph::new());
    check(&twice, &twice.fork());
    let changes = twice.changes_since(&once).unwrap();
    assert_eq!((changes.len(), changes[0].inserts.len(), changes[0].deletes.len()), (1, 2, 1));
}

#[test]
fn graphs_that_a_fork_shares_are_not_compared() {
    let mut older = load("<urn:s> <urn:p> <urn:o> .");
    for i in 0..3 {
        let mut graph = Graph::default();
        graph.apply_delta(&[triple(i)], &[]).unwrap();
        graph.compact().unwrap();
        older.add_named(iri(&format!("g{i}")), graph).unwrap();
    }
    let mut newer = older.fork();
    newer.apply_delta_to_named(1, &[triple(5)], &[]).unwrap();
    newer.compact().unwrap();
    // Without a common base, the triples of a graph are read. That is so for one graph here.
    assert_eq!(full_comparisons(|| drop(newer.changes_since(&older).unwrap())), 1);
    check(&newer, &older);

    // A second graph with the name of a shared one adds to it.
    let mut both = older.fork();
    let mut graph = Graph::default();
    graph.apply_delta(&[triple(7)], &[]).unwrap();
    both.add_named(iri("g0"), graph).unwrap();
    check(&both, &older);
    assert_eq!(both.changes_since(&older).unwrap().len(), 1);

    // Then a triple that moves from one of the two to the other is no change.
    let mut moved = both.fork();
    moved.apply_delta_to_named(3, &[triple(0)], &[]).unwrap();
    moved.apply_delta_to_named(0, &[], &[triple(0)]).unwrap();
    assert_eq!(moved.changes_since(&both).unwrap(), []);
}

#[test]
fn a_number_without_a_term_stops_nothing() {
    let whole = load("<urn:a> <urn:p> <urn:b> .\n");
    let mut damaged = whole.fork();
    let [s, p, o] = whole.iter_ids().next().unwrap();
    damaged.store = TripleStore::from_triples(vec![[0, p, o], [s, p, o], [s, p, 99]]);
    let count = |newer: &Graph, older: &Graph| {
        let changes = newer.changes_since(older).unwrap();
        changes.iter().map(|c| (c.inserts.len(), c.deletes.len())).collect::<Vec<_>>()
    };
    assert_eq!(count(&whole, &damaged), [(0, 2)]);
    assert_eq!(count(&damaged, &whole), [(2, 0)]);
}

#[cfg(feature = "mmap")]
#[test]
fn a_named_graph_that_cannot_be_opened_is_an_error() {
    let dir = ScratchDir::create(&std::env::temp_dir(), "changes").unwrap();
    let store = dir.path().join("store");
    let text = "<urn:a> <urn:p> <urn:1> .\n<urn:a> <urn:p> <urn:1> <urn:g> .\n";
    load(text).save(&store).unwrap();
    let opened = Graph::open(&store).unwrap();
    check(&opened, &load(text));
    check(&opened, &load("<urn:a> <urn:p> <urn:2> <urn:g> .\n"));
    drop(opened);

    std::fs::remove_file(store.join("named/0/dict-meta.bin")).unwrap();
    let opened = Graph::open(&store).unwrap();
    let memory = load(text);
    assert!(opened.changes_since(&memory).is_err());
    assert!(memory.changes_since(&opened).is_err());
    assert!(Graph::new().changes_since(&opened).is_err());
}
