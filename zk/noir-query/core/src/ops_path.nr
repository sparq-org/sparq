//! Exact set-valued property paths over a bounded relation of single steps.

use crate::ops_closed_common::project_row;
use crate::ops_core::Dataset;
use crate::table::{TermCell, Table, append, assert_canonicalized, check_table, empty, equal_cell, same_row, same_term, unbound};

fn pair_matches<let R: u32>(out: Table<R, 2>, pair: [TermCell; 2], required: bool) -> [bool; R] {
    let mut matches = [false; R];
    for i in 0..R {
        matches[i] = required & (i < out.len) & same_row(pair, out.rows[i]);
    }
    matches
}

fn any<let R: u32>(bits: [bool; R]) -> bool {
    let mut result = false;
    for i in 0..R { result = result | bits[i]; }
    result
}

fn payload<let D: u32>(dataset: Dataset<D>, seed: TermCell, term: TermCell) -> TermCell {
    let mut first = if seed.bound & same_term(seed, term) { seed } else { unbound() };
    for i in 0..D {
        for side in 0..2 {
            let cell = dataset.rows[i][side * 2];
            if dataset.active[i] & !first.bound & same_term(cell, term) { first = cell; }
        }
    }
    first
}

pub fn reach<let D: u32, let C: u32, let V: u32, let E: u32, let R: u32>(
    dataset: Dataset<D>, context: Table<C, V>, edges: Table<E, 2>, seed: TermCell,
    reflexive: bool, repeat: bool, out: Table<R, 2>,
) {
    closure(dataset, context, edges, seed, [true; E], [[true; 2]; D], reflexive, repeat, out);
}

fn contains<let A: u32, let W: u32>(prefix: Table<A, W>, column: u32, node: TermCell) -> bool {
    let mut found = false;
    for i in 0..A {
        found = found | ((i < prefix.len) & same_term(prefix.rows[i][column], node));
    }
    found
}

/// Start a suffix only at midpoints in the checked prefix. A variable
/// midpoint can take a zero-length step only at an actual graph node.
pub fn reach_from<let D: u32, let C: u32, let V: u32, let E: u32, let R: u32, let A: u32, let W: u32>(
    dataset: Dataset<D>, context: Table<C, V>, edges: Table<E, 2>, prefix: Table<A, W>,
    column: u32, reflexive: bool, repeat: bool, out: Table<R, 2>,
) {
    assert(column < W, "path midpoint column");
    check_table(prefix);
    let mut starts = [false; E];
    for e in 0..E { starts[e] = contains(prefix, column, edges.rows[e][0]); }
    let mut identities = [[false; 2]; D];
    if reflexive {
        for n in 0..D {
            for side in 0..2 {
                identities[n][side] = contains(prefix, column, dataset.rows[n][side * 2]);
            }
        }
    }
    // Membership checks cost one prefix scan per edge and endpoint.
    // Successor steps below still use every edge, including other origins.
    closure(dataset, context, edges, unbound(), starts, identities, reflexive, repeat, out);
}

// A pair is at distance zero exactly when it is one of the checked
// starting pairs. Discover the other distances by a breadth-first walk.
// The circuit below checks every distance, target and padding slot.
unconstrained fn walks<let E: u32, let R: u32>(
    seeded: [bool; R], edges: Table<E, 2>, out: Table<R, 2>,
) -> ([u32; R], [[u32; E]; R]) {
    let mut distance = [0; R];
    let mut visited = seeded;
    let mut queue = [0; R];
    let mut count: u32 = 0;
    let mut targets = [[0; E]; R];
    for i in 0..R {
        if seeded[i] {
            queue[count] = i;
            count = count + 1;
        }
        if i < out.len {
            for e in 0..E {
                if (e < edges.len) & same_term(out.rows[i][1], edges.rows[e][0]) {
                    let pair = [out.rows[i][0], edges.rows[e][1]];
                    for j in 0..R {
                        if (j < out.len) & same_row(pair, out.rows[j]) {
                            targets[i][e] = j;
                        }
                    }
                }
            }
        }
    }
    for t in 0..R {
        if t < count {
            let i = queue[t];
            for e in 0..E {
                let j = targets[i][e];
                if (e < edges.len) & same_term(out.rows[i][1], edges.rows[e][0]) & !visited[j] {
                    visited[j] = true;
                    distance[j] = distance[i] + 1;
                    queue[count] = j;
                    count = count + 1;
                }
            }
        }
    }
    (distance, targets)
}

// Every possible step must land on the indicated active pair. Every
// non-seed must have a predecessor at distance one less. Thus cycles
// disconnected from the checked starting pairs cannot justify themselves.
// The upper bound on every step makes the distances shortest distances.
pub(crate) fn check_walks<let E: u32, let R: u32>(
    seeded: [bool; R], edges: Table<E, 2>, out: Table<R, 2>,
    distance: [u32; R], targets: [[u32; E]; R],
) -> [bool; R] {
    let mut reached = seeded;
    for i in 0..R {
        assert(distance[i] < R, "path distance bound");
        assert(((i < out.len) & !seeded[i]) | (distance[i] == 0), "path initial distance");
        for e in 0..E {
            let edge = edges.rows[e];
            let step = (i < out.len) & (e < edges.len) & same_term(out.rows[i][1], edge[0]);
            let j = targets[i][e];
            assert(j < R, "path successor index");
            assert(step | (j == 0), "path successor padding");
            let matched = (j < out.len) & same_row(out.rows[j], [out.rows[i][0], edge[1]]);
            assert(!step | matched, "path not at fixpoint or capacity");
            let next = distance[i] + 1;
            assert(!step | (distance[j] <= next), "path distance shortcut");
            reached[j] = reached[j] | (step & (distance[j] == next));
        }
    }
    reached
}

fn closure<let D: u32, let C: u32, let V: u32, let E: u32, let R: u32>(
    dataset: Dataset<D>, context: Table<C, V>, edges: Table<E, 2>, seed: TermCell,
    starts: [bool; E], identities: [[bool; 2]; D], reflexive: bool, repeat: bool, out: Table<R, 2>,
) {
    check_table(out);
    let active = context.len > 0;
    let mut seeded = [false; R];
    let mut complete = true;
    for e in 0..E {
        let edge = edges.rows[e];
        let required = active & (e < edges.len) & starts[e] & (!seed.bound | same_term(seed, edge[0]));
        let hits = pair_matches(out, edge, required);
        complete = complete & (!required | any(hits));
        for i in 0..R { seeded[i] = seeded[i] | hits[i]; }
    }
    if reflexive {
        let required = active & seed.bound;
        let hits = pair_matches(out, [seed, seed], required);
        complete = complete & (!required | any(hits));
        for i in 0..R { seeded[i] = seeded[i] | hits[i]; }
        for n in 0..D {
            for side in 0..2 {
                let node = dataset.rows[n][side * 2];
                let required = active & !seed.bound & dataset.active[n] & identities[n][side];
                let hits = pair_matches(out, [node, node], required);
                complete = complete & (!required | any(hits));
                for i in 0..R { seeded[i] = seeded[i] | hits[i]; }
            }
        }
    }
    assert(complete, "path missing seed or capacity");

    let reached = if repeat {
        // Safety: check_walks constrains every path step and its target
        // index, distance and predecessor. Active rows must be reached.
        let (distance, targets) = unsafe { walks(seeded, edges, out) };
        check_walks(seeded, edges, out, distance, targets)
    } else { seeded };
    for i in 0..R {
        assert((i >= out.len) | reached[i], "path unreachable pair");
        if i > 0 {
            assert((i >= out.len) | !same_row(out.rows[i - 1], out.rows[i]), "path duplicate pair");
        }
        for side in 0..2 {
            let cell = out.rows[i][side];
            assert((i >= out.len) | equal_cell(payload(dataset, seed, cell), cell), "path endpoint payload");
        }
    }
}

pub fn bind<let A: u32, let R: u32, let V: u32>(
    input: Table<A, 2>, constants: [TermCell; 2], same_endpoint: bool, columns: [u32; V],
    out: Table<R, V>,
) {
    let mut expected: Table<A, V> = empty();
    for i in 0..A {
        let row = input.rows[i];
        let selected = (i < input.len) & (!same_endpoint | same_term(row[0], row[1]))
            & (!constants[0].bound | same_term(constants[0], row[0]))
            & (!constants[1].bound | same_term(constants[1], row[1]));
        expected = append(expected, project_row(row, columns), selected);
    }
    assert_canonicalized(expected, out);
}

pub fn negated<let D: u32, let C: u32, let VC: u32, let P: u32, let R: u32, let V: u32>(
    mut dataset: Dataset<D>, context: Table<C, VC>, excluded: [TermCell; P], slots: [u32; 2],
    constants: [TermCell; 2], out: Table<R, V>,
) {
    for i in 0..D {
        for j in 0..P {
            dataset.active[i] = dataset.active[i] & !same_term(dataset.rows[i][1], excluded[j]);
        }
        // The surviving predicate is existential. Clearing this position lets
        // the scan check one binding per endpoint pair across all predicates.
        dataset.rows[i][1] = unbound();
    }
    crate::ops_closed_dataset::scan(dataset, context, [slots[0], V, slots[1]], [VC; 3],
        [constants[0], unbound(), constants[1]], out);
}
