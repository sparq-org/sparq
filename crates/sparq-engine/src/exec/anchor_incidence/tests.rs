use super::*;
use oxrdf::{NamedNode, Term};
use sparq_core::store::{Perm, BUILT};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static CANCEL_AFTER_INSERT: Cell<Option<Arc<AtomicBool>>> = const { Cell::new(None) };
    pub(super) static REPAIRED: Cell<bool> = const { Cell::new(false) };
}

fn iri(name: &str) -> Term {
    NamedNode::new(format!("urn:{name}")).unwrap().into()
}

fn check(g: &Graph, warm: bool) -> usize {
    let mut repaired = 0;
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
            // Compact stores lack the outgoing block orders. Incoming
            // overlays can still use SPO even when clean scans lack SOP.
            if !BUILT.contains(&Perm::Pso) && probe_pos == 0 {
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
            if !g.store().has_overlay() {
                assert_eq!(
                    stats().0,
                    bound.is_none() || BUILT.contains(&Perm::Sop),
                    "clean scan of {q}"
                );
                continue;
            }
            assert!(!REPAIRED.get() || warm, "reused a replaced base for {q}");
            repaired += usize::from(REPAIRED.get());
            let key = Key {
                anchor,
                anchor_pos,
                probe_pos,
                bound,
            };
            let snapshot = g.store().overlay_snapshot();
            RECENT.with_borrow(|entries| {
                // A declined read may leave an older view cached. Compare
                // every retained set that describes the current view.
                let current = entries.iter().find(|e| {
                    e.key == key
                        && snapshot
                            .changed_triples(&e.snapshot)
                            .is_some_and(|mut changes| changes.next().is_none())
                });
                if REPAIRED.get() {
                    assert!(current.is_some() && stats().1 > 0, "{q}");
                }
                if let Some(entry) = current {
                    assert_eq!(entry.predicates, expected, "metadata for {q}");
                }
            });
        }
    }
    repaired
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
             <urn:other{n}> <urn:miss{n}> <urn:b> . <urn:b> <urn:miss{n}> <urn:other{n}> .\n"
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
    let mut g = Graph::load_str_with_base(&ttl, "turtle", "urn:test:").unwrap();
    g.apply_delta(&pool[..24], &[]).unwrap();
    g.save_compressed(&path).unwrap();
    g = Graph::open(&path).unwrap();
    check(&g, false);
    let mut seed = 0x21_3355_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    let mut repairs = 0;
    for step in 0..80 {
        let mut inserts = Vec::new();
        let mut deletes = Vec::new();
        // Mix small repairs after compaction with larger batches that decline.
        let batch_size = if step % 23 < 4 || step % 23 > 15 {
            1
        } else {
            1 + next() % 9
        };
        for _ in 0..batch_size {
            let batch = if next() % 2 == 0 {
                &mut inserts
            } else {
                &mut deletes
            };
            batch.push(pool[next() % pool.len()].clone());
        }
        g.apply_delta(&inserts, &deletes).unwrap();
        repairs += check(&g, true);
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
    assert!(repairs > 0, "random batches never exercised repair");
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
        assert_eq!(stats(), (false, 0));
        assert!(!REPAIRED.get());
        assert_eq!(PROBE_SCANS.get(), 0, "merged a second permutation");
        RECENT.with_borrow(|entries| assert!(entries.is_empty()));

        g.remove_triple(iri("x0"), iri("link"), iri("x1")).unwrap();
        let rows = crate::query(&g, Q09).unwrap().rows;
        assert_eq!(rows.len(), 2);
        assert!(!rows.contains(&vec![Some(iri("link"))]));
        assert_eq!(PROBE_SCANS.get(), branches, "reverted clean graph");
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
        assert_eq!(stats(), (false, 0), "too few blocks for the batch");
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
            assert_eq!(stats(), (false, 0), "capped overlay must scan live blocks");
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
            SNAPSHOTS.set(0);
            PROBE_SCANS.set(0);
            BLOCK_SEARCHES.set(0);
            assert_eq!(crate::query(&g, probe_query()).unwrap().rows, exact);
            assert_eq!(stats(), (false, 0));
            assert_eq!(SNAPSHOTS.get(), 0);
            assert_eq!(PROBE_SCANS.get(), 0);
            // The unbound incoming probe also sees the type predicate.
            assert_eq!(
                BLOCK_SEARCHES.get(),
                if BUILT.contains(&Perm::Ops) { 2 } else { 3 }
            );
        }
        g.apply_delta(&deletes, &[]).unwrap();
        assert!(!g.store().has_overlay());
        assert_eq!(crate::query(&g, probe_query()).unwrap().rows.len(), 2);
        assert_eq!(PROBE_SCANS.get(), 1, "clean scan on reversion");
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
    for i in 0..900 {
        ttl.push_str(&format!("\n<urn:b> <urn:noise{i}> <urn:outside> ."));
    }
    ttl.push_str("\n<urn:last> <urn:t> <urn:c> .");
    let mut g = Graph::load_str_with_base(&ttl, "turtle", "urn:test:").unwrap();
    g.insert_triple(iri("b"), iri("tag"), iri("outside"))
        .unwrap();
    assert_eq!(crate::query(&g, INCOMING).unwrap().rows.len(), 2);
    g.apply_delta(
        &[[iri("b"), iri("new"), iri("x0")]],
        &[[iri("b"), iri("old"), iri("x0")]],
    )
    .unwrap();

    // Cancel after inserting 'new'. Regardless of delta iteration order,
    // checking the last witness of 'old' is still pending at this point.
    let flag = Arc::new(AtomicBool::new(false));
    LOOKUPS.set(0);
    CANCEL_AFTER_INSERT.set(Some(flag.clone()));
    REPAIRED.set(false);
    let budget = crate::QueryBudget::cancelled_by(flag.clone());
    let error = crate::query_with_budget(&g, INCOMING, &budget).unwrap_err();
    assert!(error.contains("cancelled"), "{error}");
    assert_eq!(LOOKUPS.get(), 1, "check the newly admitted predicate");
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
            entries.last().unwrap().predicates,
            expected.into_iter().collect()
        );
    });
    g.compact().unwrap();
    assert_eq!(recovered, crate::query(&g, INCOMING).unwrap().rows);
}

const REGION: &str = "SELECT DISTINCT ?p WHERE { ?x <urn:t> <urn:c> . ?x ?p <urn:region> }";

// The serial Turtle loader preserves the requested dictionary order even
// when the test runner enables parallel parsing.
fn interleaved(late: bool) -> Graph {
    let mut ttl = String::new();
    for i in 0..2048 {
        ttl.push_str(&format!("<urn:x{i}> <urn:t> <urn:c> .\n"));
        for j in 0..8 {
            ttl.push_str(&format!("<urn:o{i}-{j}> <urn:home> <urn:region> .\n"));
        }
    }
    if late {
        ttl.push_str("<urn:x2048> <urn:t> <urn:c> . <urn:x2048> <urn:home> <urn:region> .");
    }
    Graph::load_str_with_base(&ttl, "turtle", "urn:test:").unwrap()
}

fn caps() -> [crate::QueryBudget; 2] {
    [
        crate::QueryBudget {
            max_rows: Some(10_000),
            ..Default::default()
        },
        crate::QueryBudget {
            max_bytes: Some(1_000_000),
            ..Default::default()
        },
    ]
}

// Main builds once on a clean graph and goes straight to the exact scan
// with pending updates. Count range checks separately from intersections:
// a disjoint predicate block needs only the former.
fn assert_read(
    g: &Graph,
    prepared: &crate::PreparedQuery,
    budget: &crate::QueryBudget,
    predicates: &[&str],
    searches: usize,
    intersections: usize,
) {
    reset_stats();
    PROBE_SCANS.set(0);
    BLOCK_SEARCHES.set(0);
    INTERSECTIONS.set(0);
    LOOKUPS.set(0);
    SNAPSHOTS.set(0);
    crate::distinct_pushdown_testing::reset_stats();
    let rows = crate::query_prepared_with_budget(g, prepared, budget)
        .unwrap()
        .rows;
    assert!(crate::distinct_pushdown_testing::stats().0);
    assert_eq!(rows.len(), predicates.len());
    for p in predicates {
        assert!(rows.contains(&vec![Some(iri(p))]));
    }
    let clean = !g.store().has_overlay();
    assert_eq!(PROBE_SCANS.get(), usize::from(clean));
    assert_eq!(BLOCK_SEARCHES.get(), searches);
    assert_eq!(INTERSECTIONS.get(), intersections);
    assert_eq!(LOOKUPS.get(), 0);
    assert_eq!(SNAPSHOTS.get(), 0);
    assert_eq!(stats(), (clean, usize::from(clean)));
}

#[test]
fn clean_caps_keep_the_join_ordered_scan() {
    if !BUILT.contains(&Perm::Ops) {
        return;
    }
    let g = interleaved(false);
    for (query, expected) in [
        (REGION, &[][..]),
        (
            "SELECT DISTINCT ?p WHERE { ?x <urn:t> <urn:c> . ?x ?p ?o }",
            &["t"][..],
        ),
    ] {
        let prepared = crate::PreparedQuery::parse(query).unwrap();
        for budget in caps().into_iter().chain([crate::QueryBudget::default()]) {
            for _ in 0..2 {
                assert_read(
                    &g,
                    &prepared,
                    &budget,
                    expected,
                    expected.len(),
                    expected.len(),
                );
            }
        }
    }
}

#[test]
fn merged_block_with_a_late_witness_is_searched_once() {
    if !BUILT.contains(&Perm::Ops) {
        return;
    }
    let prepared = crate::PreparedQuery::parse(REGION).unwrap();
    for late in [true, false] {
        let mut g = interleaved(late);
        g.insert_triple(iri("x1"), iri("tag"), iri("other"))
            .unwrap();
        let expected = if late { &["home"][..] } else { &[] };
        for budget in [crate::QueryBudget::default()].into_iter().chain(caps()) {
            for _ in 0..2 {
                assert_read(&g, &prepared, &budget, expected, 1, 1);
            }
        }
    }
}

#[test]
fn two_blocks_skip_batch_and_fork_diffs() {
    if !BUILT.contains(&Perm::Ops) {
        return;
    }
    let mut ttl = anchor_triples(300);
    for i in 0..20_000 {
        ttl.push_str(&format!("<urn:x{i}> <urn:home> <urn:region> .\n"));
    }
    for i in 300..1000 {
        ttl.push_str(&format!("<urn:x{i}> <urn:visits> <urn:region> .\n"));
    }
    let base = Graph::load_str_with_base(&ttl, "turtle", "urn:test:").unwrap();
    let prepared = crate::PreparedQuery::parse(REGION).unwrap();
    let budget = crate::QueryBudget::default();
    let read = |g: &Graph, visits| {
        let expected = if visits {
            &["home", "visits"][..]
        } else {
            &["home"][..]
        };
        assert_read(g, &prepared, &budget, expected, 2, expected.len());
    };
    for visits in [true, false] {
        let mut g = base.fork();
        let batch: Vec<_> = (0..8192)
            .map(|i| {
                if visits {
                    let n = if i == 0 { 0 } else { 1000 + i };
                    [iri(&format!("x{n}")), iri("visits"), iri("region")]
                } else {
                    [iri(&format!("x{i}")), iri("tag"), iri("other")]
                }
            })
            .collect();
        assert_eq!(crate::query_prepared(&g, &prepared).unwrap().rows.len(), 1);
        g.apply_delta(&batch, &[]).unwrap();
        assert_eq!(g.store().overlay_len(), 8192);
        read(&g, visits);
        read(&g, visits);
        if !visits {
            let frozen = g.snapshot();
            g.insert_triple(iri("x1"), iri("visits"), iri("region"))
                .unwrap();
            for _ in 0..2 {
                read(&g, true);
                read(&frozen, false);
            }
        }
    }
}

#[test]
fn final_predicate_counts_before_limit_or_offset() {
    let mut g = Graph::load_str(&anchor_triples(300), "turtle").unwrap();
    let mut edges: Vec<_> = (0..320)
        .map(|i| probe_edge("x0", &format!("p{i}")))
        .collect();
    edges.push(probe_edge("x1", "keep"));
    g.apply_delta(&edges, &[]).unwrap();
    g.compact().unwrap();
    for pending in [false, true] {
        if pending {
            g.insert_triple(iri("unrelated"), iri("tag"), iri("other"))
                .unwrap();
        }
        for (suffix, expected) in [("LIMIT 1", 1), ("OFFSET 300", 21)] {
            let query = format!("{} {suffix}", probe_query());
            for rows in [true, false] {
                let budget = |n| crate::QueryBudget {
                    max_rows: rows.then_some(n),
                    max_bytes: (!rows).then_some(n * size_of::<Id>()),
                    ..Default::default()
                };
                let err = crate::query_with_budget(&g, &query, &budget(320)).unwrap_err();
                assert!(
                    err.contains(if rows { "max-rows" } else { "max-bytes" }),
                    "{err}"
                );
                assert_eq!(
                    crate::query_with_budget(&g, &query, &budget(321))
                        .unwrap()
                        .rows
                        .len(),
                    expected
                );
            }
        }
    }
}

#[test]
fn repair_verifies_each_surviving_block_once_even_across_union() {
    let mut ttl = anchor_triples(300);
    for i in 0..30 {
        ttl.push_str(&format!("<urn:b> <urn:p{i}> <urn:outsider> .\n"));
    }
    ttl.push_str("<urn:last> <urn:t> <urn:c> . <urn:b> <urn:p0> <urn:x1>, <urn:x2> .");
    let mut g = Graph::load_str_with_base(&ttl, "turtle", "urn:test:").unwrap();
    g.insert_triple(iri("x0"), iri("tag"), iri("other"))
        .unwrap();
    let arm = "{ ?x <urn:t> <urn:c> . <urn:b> ?p ?x }";
    let q =
        crate::PreparedQuery::parse(&format!("SELECT DISTINCT ?p WHERE {{ {arm} UNION {arm} }}"))
            .unwrap();
    let read = |g: &Graph, hits, searches, pruned| {
        reset_stats();
        BLOCK_SEARCHES.set(0);
        INTERSECTIONS.set(0);
        let rows = crate::query_prepared(g, &q).unwrap().rows;
        assert_eq!(rows.len(), hits);
        if hits == 1 {
            assert_eq!(rows, [vec![Some(iri("p0"))]]);
        }
        assert_eq!(BLOCK_SEARCHES.get(), searches);
        assert_eq!(INTERSECTIONS.get(), searches);
        assert_eq!(stats(), (pruned > 0, pruned));
    };
    // Even the cold UNION must avoid searching the same misses twice.
    SNAPSHOTS.set(0);
    read(&g, 1, 30, 0);
    assert_eq!(SNAPSHOTS.get(), 1);
    g.remove_triple(iri("b"), iri("p0"), iri("x1")).unwrap();
    read(&g, 1, 1, 29);
    g.remove_triple(iri("b"), iri("p0"), iri("x2")).unwrap();
    read(&g, 0, 1, 29);
    read(&g, 0, 0, 30);
    // A different fork can have an individually small delta, yet the
    // combined cost of the two snapshots can exhaust the available runs.
    let mut fork = g.fork();
    for x in ["x1", "x2"] {
        fork.insert_triple(iri(x), iri("tag"), iri("other"))
            .unwrap();
    }
    SNAPSHOTS.set(0);
    read(&fork, 0, 30, 0);
    assert_eq!(SNAPSHOTS.get(), 0);
    // Re-seed after the declined comparison.
    read(&g, 0, 30, 0);
    read(&g, 0, 0, 30);
    // Joining the anchor exposes all the previously unrelated edges.
    g.insert_triple(iri("outsider"), iri("t"), iri("c"))
        .unwrap();
    read(&g, 30, 30, 0);
}
