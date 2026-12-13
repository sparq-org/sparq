use super::*;
use oxrdf::{NamedNode, Term};
use sparq_core::store::{Perm, BUILT};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    pub(super) static MEMBER_SCANS: Cell<usize> = const { Cell::new(0) };
    static CANCEL_AFTER_INSERT: Cell<Option<Arc<AtomicBool>>> = const { Cell::new(None) };
    pub(super) static REPAIRED: Cell<bool> = const { Cell::new(false) };
}

fn iri(name: &str) -> Term {
    NamedNode::new(format!("urn:{name}")).unwrap().into()
}

fn check(g: &Graph, warm: bool) {
    // Rebuild directly from canonical triples. Compare the actual metadata
    // as well as query results, since exact positive checks mask stale entries.
    let triples: Vec<_> = g.iter_ids().collect();
    let id = |name| g.id_of(&iri(name)).unwrap();
    for (pattern, anchor, anchor_pos) in [
        ("?x <urn:t> ?role", [None, Some(id("t")), None], 0),
        (
            "<urn:group> <urn:has> ?x",
            [Some(id("group")), Some(id("has")), None],
            2,
        ),
    ] {
        let members: FxHashSet<_> = triples
            .iter()
            .filter(|t| match anchor_pos {
                0 => t[1] == id("t"),
                _ => t[0] == id("group") && t[1] == id("has"),
            })
            .map(|t| t[anchor_pos])
            .collect();
        for (probe, probe_pos, bound) in [
            ("?x ?p ?y", 0, None),
            ("?y ?p ?x", 2, None),
            ("?x ?p <urn:b>", 0, Some(id("b"))),
            ("<urn:b> ?p ?x", 2, Some(id("b"))),
        ] {
            if !BUILT.contains(&Perm::Pso) && (probe_pos == 0 || bound.is_some()) {
                continue;
            }
            let q = format!("SELECT DISTINCT ?p WHERE {{ {pattern} . {probe} }}");
            let run = || {
                crate::query(g, &q)
                    .unwrap()
                    .rows
                    .into_iter()
                    .map(|row| g.id_of(row[0].as_ref().unwrap()).unwrap())
                    .collect::<FxHashSet<_>>()
            };
            let expected: FxHashSet<_> = triples
                .iter()
                .filter(|t| {
                    members.contains(&t[probe_pos]) && bound.is_none_or(|v| t[2 - probe_pos] == v)
                })
                .map(|t| t[1])
                .collect();
            set_enabled(false);
            assert_eq!(run(), expected, "exact scan of {q}");
            set_enabled(true);
            reset_stats();
            REPAIRED.set(false);
            assert_eq!(run(), expected, "pruned scan of {q}");
            assert!(stats().0, "{q}");
            assert_eq!(REPAIRED.get(), warm, "unexpected cache path for {q}");
            RECENT.with_borrow(|entries| {
                let entry = entries.last().unwrap();
                assert_eq!(
                    entry.key,
                    Key {
                        anchor,
                        anchor_pos,
                        probe_pos,
                        bound
                    }
                );
                assert_eq!(*entry.predicates, expected, "metadata for {q}");
            });
        }
    }
}

#[test]
fn randomized_updates_match_rebuild_across_compaction_and_replay() {
    let root = std::env::temp_dir().join(format!(
        "incidence-{}",
        oxrdf::BlankNode::default().as_str()
    ));
    let path = root.join("store");
    // Keep both anchors above the block-scan threshold. Dynamic members
    // can have several independent witnesses and edges in either direction.
    // Nonmember edges keep even the bound probes large enough to exercise
    // incremental repair throughout the randomized batches.
    let mut ttl = String::from("<urn:out> <urn:miss> <urn:b> .\n");
    for n in 0..260 {
        ttl.push_str(&format!(
            "<urn:a{n}> <urn:t> <urn:c> . <urn:group> <urn:has> <urn:a{n}> .\n\
             <urn:other{n}> <urn:miss> <urn:b> . <urn:b> <urn:miss> <urn:other{n}> .\n"
        ));
    }
    let mut pool = Vec::new();
    for n in 0..8 {
        let x = iri(&format!("x{n}"));
        let p = iri(&format!("p{}", n % 3));
        pool.extend([
            [x.clone(), iri("t"), iri("c")],
            [x.clone(), iri("t"), iri("d")],
            [iri("group"), iri("has"), x.clone()],
            [x.clone(), p.clone(), iri("b")],
            [iri("b"), p.clone(), x.clone()],
            [x.clone(), p, x],
        ]);
    }
    let mut g = Graph::load_str(&ttl, "turtle").unwrap();
    g.apply_delta(&pool[..24], &[]).unwrap();
    g.save_compressed(&path).unwrap();
    g = Graph::open(&path).unwrap();
    check(&g, false);
    let mut seed = 0x21_3355_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    for step in 0..80 {
        let mut inserts = Vec::new();
        let mut deletes = Vec::new();
        for _ in 0..1 + next() % 9 {
            let batch = if next() % 2 == 0 {
                &mut inserts
            } else {
                &mut deletes
            };
            batch.push(pool[next() % pool.len()].clone());
        }
        g.apply_delta(&inserts, &deletes).unwrap();
        check(&g, true);
        if step % 17 == 8 {
            drop(g);
            g = Graph::open(&path).unwrap();
            assert!(g.store().has_overlay());
            check(&g, false);
        }
        if step % 23 == 15 {
            g.compact().unwrap();
            assert!(!g.store().has_overlay());
            check(&g, false);
        }
    }
    drop(g);
    std::fs::remove_dir_all(root).unwrap();
}

const OUTGOING: &str = "SELECT DISTINCT ?p WHERE { ?x <urn:t> <urn:c> . ?x ?p <urn:y> }";
const INCOMING: &str = "SELECT DISTINCT ?p WHERE { ?x <urn:t> <urn:c> . ?s ?p ?x }";

fn anchor_triples(count: usize) -> String {
    (0..count)
        .map(|i| format!("<urn:x{i}> <urn:t> <urn:c> .\n"))
        .collect()
}

#[test]
fn cold_q09_reuses_merged_blocks_after_one_insert() {
    const Q09: &str = "SELECT DISTINCT ?p WHERE {
        { ?x <urn:t> <urn:c> . ?s ?p ?x } UNION { ?x <urn:t> <urn:c> . ?x ?p ?o }
    }";
    let mut ttl = anchor_triples(300);
    for i in 0..900 {
        ttl.push_str(&format!(
            "<urn:d{i}> <urn:maker> <urn:x{}> . <urn:d{i}> <urn:noise> <urn:c> .\n",
            i % 300
        ));
    }
    // Compact indexes can run the incoming branch before the UNION falls back.
    let branches = if BUILT.contains(&Perm::Pso) { 2 } else { 1 };
    // A clean base still uses the join-ordered scan once per supported arm.
    let base = Graph::load_str(&ttl, "turtle").unwrap();
    PROBE_SCANS.set(0);
    assert_eq!(crate::query(&base, Q09).unwrap().rows.len(), 2);
    assert_eq!(PROBE_SCANS.get(), branches);
    RECENT.with_borrow_mut(Vec::clear);
    // Repeat with the same keys on an unrelated base to cover replacement.
    for _ in 0..2 {
        let mut g = Graph::load_str(&ttl, "turtle").unwrap();
        g.insert_triple(iri("x0"), iri("link"), iri("x1")).unwrap();
        assert_eq!(g.store().overlay_len(), 1);
        reset_stats();
        PROBE_SCANS.set(0);
        REPAIRED.set(false);
        let rows = crate::query(&g, Q09).unwrap().rows;
        assert_eq!(rows.len(), 3);
        for p in ["maker", "link", "t"] {
            assert!(rows.contains(&vec![Some(iri(p))]));
        }
        assert!(stats().0 && stats().1 > 0);
        assert!(!REPAIRED.get());
        assert_eq!(PROBE_SCANS.get(), 0, "merged a second permutation");
        RECENT.with_borrow(|entries| assert_eq!(entries.len(), branches));

        g.remove_triple(iri("x0"), iri("link"), iri("x1")).unwrap();
        let rows = crate::query(&g, Q09).unwrap().rows;
        assert_eq!(rows.len(), 2);
        assert!(!rows.contains(&vec![Some(iri("link"))]));
        assert!(REPAIRED.get(), "the cold rebuild must seed later repairs");
        assert_eq!(PROBE_SCANS.get(), 0);
    }
}

// Compact stores support the unbound incoming probe without OPS.
fn probe_edge(member: &str, predicate: &str) -> [Term; 3] {
    let mut edge = [iri(member), iri(predicate), iri("y")];
    if !BUILT.contains(&Perm::Ops) {
        edge.reverse();
    }
    edge
}

fn probe_query() -> &'static str {
    if BUILT.contains(&Perm::Ops) {
        OUTGOING
    } else {
        INCOMING
    }
}

#[test]
fn repeated_bound_reads_skip_singleton_anchor_seeks_and_follow_witnesses() {
    let mut g = Graph::load_str(&anchor_triples(300), "turtle").unwrap();
    let mut edges = Vec::new();
    for i in 0..1000 {
        let member = format!("x{i}");
        edges.push(probe_edge(&member, "home"));
        if (300..500).contains(&i) {
            edges.push(probe_edge(&member, "visits"));
        }
    }
    g.apply_delta(&edges, &[]).unwrap();
    g.compact().unwrap();
    // Use bound SPO blocks on compact stores, which lack OPS.
    let query = if BUILT.contains(&Perm::Ops) {
        OUTGOING
    } else {
        "SELECT DISTINCT ?p WHERE { ?x <urn:t> <urn:c> . <urn:y> ?p ?x }"
    };
    let prepared = crate::PreparedQuery::parse(query).unwrap();
    let tags: Vec<_> = (0..512)
        .map(|i| [iri(&format!("x{i}")), iri("tag"), iri("other")])
        .collect();
    g.apply_delta(&tags, &[]).unwrap();
    let read = |graph: &Graph, visits: bool| {
        reset_stats();
        ANCHOR_SEEKS.set(0);
        let rows = crate::query_prepared(graph, &prepared).unwrap().rows;
        assert_eq!(rows.len(), 1 + usize::from(visits));
        assert!(rows.contains(&vec![Some(iri("home"))]));
        assert_eq!(rows.contains(&vec![Some(iri("visits"))]), visits);
        assert_eq!(stats(), (true, usize::from(!visits)));
        assert_eq!(ANCHOR_SEEKS.get(), 0);
    };
    read(&g, false);
    read(&g, false);
    let witness = [probe_edge("x1", "visits")];
    g.apply_delta(&witness, &[]).unwrap();
    read(&g, true);
    g.apply_delta(&[], &witness).unwrap();
    read(&g, false);

    // In the other direction all type triples share one object. Both full
    // and compact stores have POS, so this run needs exactly one seek.
    let types = [None, g.id_of(&iri("t")), None];
    let ids = super::super::collect_var_ids_sorted(&g, &types, 2).unwrap();
    assert_eq!(ids, [g.id_of(&iri("c")).unwrap()]);
    assert_eq!(ANCHOR_SEEKS.get(), 1);
}

fn budget_after_update(swap: bool) {
    const CAP: usize = 320;
    let before = if swap { CAP } else { 500 };
    let mut base = Graph::load_str(&anchor_triples(300), "turtle").unwrap();
    let mut edges: Vec<_> = (0..before - 1)
        .map(|i| probe_edge("x0", &format!("p{i}")))
        .collect();
    edges.push(probe_edge("x1", "keep"));
    base.apply_delta(&edges, &[]).unwrap();
    base.compact().unwrap();
    for budget in [
        crate::QueryBudget {
            max_rows: Some(CAP),
            ..Default::default()
        },
        crate::QueryBudget {
            max_bytes: Some(CAP * size_of::<Id>()),
            ..Default::default()
        },
    ] {
        let mut g = base.fork();
        RECENT.with_borrow_mut(Vec::clear);
        reset_stats();
        assert_eq!(crate::query(&g, probe_query()).unwrap().rows.len(), before);
        assert!(stats().0);
        if swap {
            g.apply_delta(&[probe_edge("x0", "new")], &[probe_edge("x0", "p0")])
                .unwrap();
        } else {
            g.remove_triple(iri("x0"), iri("t"), iri("c")).unwrap();
        }
        let run = |enabled| {
            set_enabled(enabled);
            reset_stats();
            let rows = crate::query_with_budget(&g, probe_query(), &budget)
                .unwrap()
                .rows;
            assert_eq!(stats().0, enabled);
            rows
        };
        let exact = run(false);
        assert_eq!(exact.len(), if swap { CAP } else { 1 });
        assert_eq!(run(true), exact, "first query after update");
        RECENT.with_borrow_mut(Vec::clear);
        assert_eq!(run(true), exact, "cold query");
        if !swap {
            // The same cap really is too small for the original graph.
            let error = crate::query_with_budget(&base, probe_query(), &budget).unwrap_err();
            let reason = if budget.max_rows.is_some() {
                "max-rows"
            } else {
                "max-bytes"
            };
            assert!(error.contains(reason), "{error}");
        }
    }
}

#[test]
fn budget_ignores_departed_members_predicates() {
    budget_after_update(false);
}

#[test]
fn budget_ignores_transient_predicate_during_swap() {
    budget_after_update(true);
}

#[test]
fn bulk_membership_changes_use_merged_blocks_without_member_scans() {
    // Both a delta smaller than the probe and one dominating it. Only the
    // departing members witness 'gone', while 'keep' survives the deletion.
    for count in [128, 4096] {
        let mut g = Graph::load_str(&anchor_triples(count + 300), "turtle").unwrap();
        let mut edges = vec![probe_edge("x0", "gone")];
        let mut deletes = Vec::new();
        for i in 0..count + 300 {
            let member = format!("x{i}");
            edges.push(probe_edge(&member, "keep"));
            if i < count {
                deletes.push([iri(&member), iri("t"), iri("c")]);
            }
        }
        g.apply_delta(&edges, &[]).unwrap();
        g.compact().unwrap();
        assert_eq!(crate::query(&g, probe_query()).unwrap().rows.len(), 2);
        g.apply_delta(&[], &deletes).unwrap();
        set_enabled(false);
        let exact = crate::query(&g, probe_query()).unwrap().rows;
        assert_eq!(exact, vec![vec![Some(iri("keep"))]]);
        set_enabled(true);
        for cold in [false, true] {
            if cold {
                RECENT.with_borrow_mut(Vec::clear);
            }
            reset_stats();
            MEMBER_SCANS.set(0);
            assert_eq!(crate::query(&g, probe_query()).unwrap().rows, exact);
            assert_eq!(MEMBER_SCANS.get(), 0, "repeated scans for {count} changes");
            // The unbound incoming probe also sees the type predicate.
            let skipped = if BUILT.contains(&Perm::Ops) { 1 } else { 2 };
            assert_eq!(
                stats(),
                (true, skipped),
                "must prune the departed predicate"
            );
            if cold && count == 4096 {
                // A dominant overlay should not even require a new snapshot.
                RECENT.with_borrow(|entries| assert!(entries.is_empty()));
            }
        }
        // The smaller delta left a cached set. Restoring the base still
        // changes many members, even though there are now no tombstones.
        g.apply_delta(&deletes, &[]).unwrap();
        assert!(!g.store().has_overlay());
        assert_eq!(crate::query(&g, probe_query()).unwrap().rows.len(), 2);
        assert_eq!(MEMBER_SCANS.get(), 0, "repeated scans on reversion");
    }
}

pub(super) fn after_insert(predicates: &Predicates, p: Id) {
    if let Some(flag) = CANCEL_AFTER_INSERT.take() {
        assert!(predicates.contains(&p));
        flag.store(true, Ordering::Relaxed);
    }
}

#[test]
fn interrupted_repair_cannot_publish_a_partial_set() {
    let mut ttl = anchor_triples(300);
    ttl.push_str("<urn:b> <urn:old> <urn:x0> . <urn:b> <urn:keep> <urn:x1> .");
    let mut g = Graph::load_str(&ttl, "turtle").unwrap();
    assert_eq!(crate::query(&g, INCOMING).unwrap().rows.len(), 2);
    g.apply_delta(
        &[[iri("b"), iri("new"), iri("x0")]],
        &[[iri("b"), iri("old"), iri("x0")]],
    )
    .unwrap();

    // Cancel after inserting 'new'. Regardless of delta iteration order,
    // checking the last witness of 'old' is still pending at this point.
    let flag = Arc::new(AtomicBool::new(false));
    CANCEL_AFTER_INSERT.set(Some(flag.clone()));
    REPAIRED.set(false);
    let budget = crate::QueryBudget::cancelled_by(flag.clone());
    let error = crate::query_with_budget(&g, INCOMING, &budget).unwrap_err();
    assert!(error.contains("cancelled"), "{error}");
    assert!(
        flag.load(Ordering::Relaxed),
        "repair never inserted the predicate"
    );
    assert!(
        !REPAIRED.get(),
        "repair finished before observing cancellation"
    );
    RECENT.with_borrow(|entries| assert!(entries.is_empty()));

    let recovered = crate::query(&g, INCOMING).unwrap().rows;
    assert!(!REPAIRED.get(), "must rebuild after cancellation");
    let expected = ["keep", "new"].map(|name| g.id_of(&iri(name)).unwrap());
    RECENT.with_borrow(|entries| {
        assert_eq!(
            *entries.last().unwrap().predicates,
            expected.into_iter().collect()
        );
    });
    g.compact().unwrap();
    assert_eq!(recovered, crate::query(&g, INCOMING).unwrap().rows);
}
