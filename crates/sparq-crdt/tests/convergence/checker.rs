//! Bounded exhaustive exploration of the model.

use crate::model::{join, Dot, Envelope, EnvelopeId, Join, Op, Quad, Replica, State};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Going over this fails the test: a truncated search shows nothing.
const MAX_CONFIGURATIONS: usize = 200_000;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Configuration {
    replicas: Vec<Replica>,
    published: BTreeMap<EnvelopeId, Envelope>,
}

/// Runs one script per replica in every interleaving with every delivery (of
/// one envelope, or of a peer's whole state). All replicas start from `setup`.
/// Returns the visible sets reachable once everything is delivered, or the
/// first property that fails.
fn explore(
    setup: &[Quad],
    scripts: &[Vec<Op>],
    join: Join,
) -> Result<BTreeSet<BTreeSet<Quad>>, String> {
    let mut replicas: Vec<_> = (0..scripts.len())
        .map(|i| Replica::new(i as u8, 0))
        .collect();
    // The initial content comes from a writer outside the scripts.
    let mut writer = Replica::new(u8::MAX, 0);
    let initial = writer.commit(writer.prepare(&edit(&[], setup)), join);
    for replica in &mut replicas {
        replica.receive(&[&initial], join);
    }
    let root = Configuration {
        replicas,
        published: BTreeMap::from([(initial.id, initial)]),
    };
    let mut outcomes = BTreeSet::new();
    let mut elements = BTreeSet::new();
    let mut seen = HashSet::from([root.clone()]);
    let mut queue = vec![root];
    while let Some(now) = queue.pop() {
        let mut steps = Vec::new();
        for (i, replica) in now.replicas.iter().enumerate() {
            if !replica.state.is_well_formed() {
                return Err(format!("malformed state {:?}", replica.state));
            }
            // Its own envelopes in the frontier count the operations it has run.
            let done = replica.frontier.iter().filter(|id| id.0 == replica.id);
            if let Some(op) = scripts[i].get(done.count()) {
                let mut next = now.clone();
                let origin = &mut next.replicas[i];
                let envelope = origin.commit(origin.prepare(op), join);
                next.published.insert(envelope.id, envelope);
                steps.push(next);
            }
            for (id, envelope) in &now.published {
                if !replica.frontier.contains(id) {
                    let mut next = now.clone();
                    next.replicas[i].receive(&[envelope], join);
                    steps.push(next);
                }
            }
            for peer in &now.replicas {
                if !peer.frontier.is_subset(&replica.frontier) {
                    let mut next = now.clone();
                    next.replicas[i].join_snapshot(peer, join);
                    steps.push(next);
                }
            }
        }
        if steps.is_empty() {
            outcomes.insert(check_quiescent(&now, join)?);
            elements.insert(now.replicas[0].state.clone());
            elements.extend(now.published.values().map(Envelope::delta));
        }
        for next in steps {
            if seen.insert(next.clone()) {
                queue.push(next);
            }
        }
        if seen.len() > MAX_CONFIGURATIONS {
            return Err("too many configurations; shrink the scenario".into());
        }
    }
    check_laws(&elements, join)?;
    Ok(outcomes)
}

/// `CRDT-SEC-2` once every envelope is everywhere, and duplicate tolerance.
fn check_quiescent(end: &Configuration, join: Join) -> Result<BTreeSet<Quad>, String> {
    let first = &end.replicas[0].state;
    for replica in &end.replicas {
        if &replica.state != first {
            return Err(format!("diverged: {first:?} and {:?}", replica.state));
        }
        for envelope in end.published.values() {
            if &join(first, &envelope.delta()) != first {
                return Err(format!("a duplicate of {envelope:?} changed {first:?}"));
            }
        }
    }
    // Who removed what is recorded in the envelopes, so what must be live can
    // be stated without the join.
    let removed: BTreeSet<Dot> = end
        .published
        .values()
        .flat_map(|envelope| &envelope.removes)
        .map(|&(_, dot)| dot)
        .collect();
    let live = end.published.values().flat_map(|envelope| &envelope.adds);
    let live: BTreeSet<_> = live
        .filter(|(_, dot)| !removed.contains(dot))
        .copied()
        .collect();
    if live != first.live {
        return Err(format!("expected {live:?} live, found {:?}", first.live));
    }
    Ok(first.visible())
}

fn check_laws(elements: &BTreeSet<State>, join: Join) -> Result<(), String> {
    for a in elements {
        if &join(a, a) != a {
            return Err(format!("not idempotent on {a:?}"));
        }
        for b in elements {
            let ab = join(a, b);
            if ab != join(b, a) {
                return Err(format!("not commutative on {a:?} and {b:?}"));
            }
            for c in elements {
                if join(&ab, c) != join(a, &join(b, c)) {
                    return Err(format!("not associative on {a:?}, {b:?} and {c:?}"));
                }
            }
        }
    }
    Ok(())
}

const fn quad(subject: u8, graph: Option<u8>) -> Quad {
    Quad { subject, graph }
}

fn edit(delete: &[Quad], insert: &[Quad]) -> Op {
    Op::Edit {
        delete: delete.to_vec(),
        insert: insert.to_vec(),
    }
}

const Q: Quad = quad(1, None);
const R: Quad = quad(2, None);
const Q_IN_G: Quad = quad(1, Some(0));
const R_IN_G: Quad = quad(2, Some(0));

/// The visible sets given as slices.
fn outcomes(sets: &[&[Quad]]) -> BTreeSet<BTreeSet<Quad>> {
    sets.iter()
        .map(|set| set.iter().copied().collect())
        .collect()
}

#[test]
fn an_insert_wins_over_a_removal_that_did_not_observe_it() {
    let scripts = [vec![edit(&[Q], &[])], vec![edit(&[], &[Q])]];
    // Empty only when the removal saw the insertion first.
    assert_eq!(explore(&[Q], &scripts, join), Ok(outcomes(&[&[], &[Q]])));
}

#[test]
fn a_pattern_update_touches_only_what_its_origin_saw() {
    let scripts = [
        vec![Op::Move {
            from: None,
            to: Some(0),
        }],
        vec![edit(&[], &[R])],
    ];
    assert_eq!(
        explore(&[Q], &scripts, join),
        Ok(outcomes(&[&[Q_IN_G, R], &[Q_IN_G, R_IN_G]]))
    );
}

#[test]
fn equal_triples_in_two_graphs_are_independent() {
    let scripts = [vec![edit(&[Q_IN_G], &[])], vec![edit(&[Q_IN_G], &[Q_IN_G])]];
    assert_eq!(
        explore(&[Q, Q_IN_G], &scripts, join),
        Ok(outcomes(&[&[Q], &[Q, Q_IN_G]]))
    );
}

#[test]
fn repeated_inserts_removals_and_a_bystander_converge() {
    let scripts = [
        vec![edit(&[], &[Q]), edit(&[], &[Q])],
        vec![edit(&[Q], &[])],
        vec![edit(&[], &[R])],
    ];
    assert_eq!(explore(&[], &scripts, join), Ok(outcomes(&[&[R], &[Q, R]])));
}

/// The checker is only evidence if it notices a wrong join.
#[test]
fn broken_joins_are_caught() {
    let drop_context: Join = |a, b| State {
        context: a.context.clone(),
        ..join(a, b)
    };
    let union_of_live: Join = |a, b| State {
        live: a.live.union(&b.live).copied().collect(),
        ..join(a, b)
    };
    let intersection_of_live: Join = |a, b| State {
        live: a.live.intersection(&b.live).copied().collect(),
        ..join(a, b)
    };
    let one_side_forgets_removals: Join = |a, b| State {
        live: join(a, b).live.union(&b.live).copied().collect(),
        ..join(a, b)
    };
    let removal_by_quad: Join = |a, b| {
        let mut out = join(a, b);
        let kept = |quad: &Quad| {
            let gone = |x: &State, y: &State| {
                x.visible().contains(quad)
                    && !y.visible().contains(quad)
                    && x.live
                        .iter()
                        .any(|(q, dot)| q == quad && y.context.contains(dot))
            };
            !gone(a, b) && !gone(b, a)
        };
        out.live.retain(|(quad, _)| kept(quad));
        out
    };
    let scripts = [
        vec![edit(&[Q], &[]), edit(&[], &[R])],
        vec![edit(&[], &[Q])],
    ];
    assert!(explore(&[Q], &scripts, join).is_ok());
    for (name, broken) in [
        ("drop_context", drop_context),
        ("union_of_live", union_of_live),
        ("intersection_of_live", intersection_of_live),
        ("one_side_forgets_removals", one_side_forgets_removals),
        ("removal_by_quad", removal_by_quad),
    ] {
        assert!(explore(&[Q], &scripts, broken).is_err(), "{name}");
    }
}
