use super::*;
use oxrdf::{NamedNode, Term};
use sparq_core::store::{Perm, BUILT};

thread_local! {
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
    let mut ttl = String::from("<urn:out> <urn:miss> <urn:b> .\n");
    for n in 0..260 {
        ttl.push_str(&format!(
            "<urn:a{n}> <urn:t> <urn:c> . <urn:group> <urn:has> <urn:a{n}> .\n"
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

#[test]
fn interrupted_repair_cannot_publish_a_partial_set() {
    let mut g = Graph::load_str(
        "<urn:x> <urn:t> <urn:c> . <urn:b> <urn:p> <urn:x> .",
        "turtle",
    )
    .unwrap();
    let id = |name| g.id_of(&iri(name)).unwrap();
    let key = Key {
        anchor: [None, Some(id("t")), Some(id("c"))],
        anchor_pos: 0,
        probe_pos: 2,
        bound: None,
    };
    let anchor = AnchorSet {
        hash: [id("x")].into_iter().collect(),
        sorted: vec![id("x")],
    };
    let load = |g: &Graph| {
        let blocks = g.store().scan_perm(&[None; 3], Perm::Pos).unwrap();
        key.load(g, &anchor, &blocks.rows, &mut None)
    };
    assert_eq!(*load(&g).unwrap(), [id("p")].into_iter().collect());
    g.insert_triple(iri("b"), iri("new"), iri("x")).unwrap();
    let budget = crate::QueryBudget {
        max_rows: Some(1),
        ..Default::default()
    };
    assert!(budget::with_budget(&budget, || load(&g)).is_none());
    RECENT.with_borrow(|entries| assert!(entries.is_empty()));
    let expected = ["p", "new"].map(|name| g.id_of(&iri(name)).unwrap());
    assert_eq!(*load(&g).unwrap(), expected.into_iter().collect());
}
