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
    check_table(out);
    let active = context.len > 0;
    let mut seeded = [false; R];
    let mut complete = true;
    for e in 0..E {
        let edge = edges.rows[e];
        let required = active & (e < edges.len) & (!seed.bound | same_term(seed, edge[0]));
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
                let required = active & !seed.bound & dataset.active[n];
                let hits = pair_matches(out, [node, node], required);
                complete = complete & (!required | any(hits));
                for i in 0..R { seeded[i] = seeded[i] | hits[i]; }
            }
        }
    }
    assert(complete, "path missing seed or capacity");

    let mut reached = seeded;
    if repeat {
        let mut successor = [[false; R]; R];
        let mut closed = true;
        for i in 0..R {
            let pair = out.rows[i];
            for e in 0..E {
                let edge = edges.rows[e];
                let step = (i < out.len) & (e < edges.len) & same_term(pair[1], edge[0]);
                let hits = pair_matches(out, [pair[0], edge[1]], step);
                closed = closed & (!step | any(hits));
                for j in 0..R { successor[i][j] = successor[i][j] | hits[j]; }
            }
        }
        assert(closed, "path not at fixpoint or capacity");
        // Every shortest derivation visits at most R distinct pair rows.
        // Starting from the checked seeds rules out disconnected cycles.
        for _ in 1..R {
            let mut next = reached;
            for i in 0..R {
                for j in 0..R { next[j] = next[j] | (reached[i] & successor[i][j]); }
            }
            reached = next;
        }
    }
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
    dataset: Dataset<D>, context: Table<C, VC>, excluded: [TermCell; P], slots: [u32; 2],
    constants: [TermCell; 2], out: Table<R, V>,
) {
    let mut enabled = dataset.active;
    let mut triples = dataset.rows;
    for i in 0..D {
        enabled[i] = enabled[i] & (context.len > 0);
        for j in 0..P {
            enabled[i] = enabled[i] & !same_term(triples[i][1], excluded[j]);
        }
        // The surviving predicate is existential. Clearing this position lets
        // the scan check one binding per endpoint pair across all predicates.
        triples[i][1] = unbound();
    }
    crate::ops_core::scan(triples, enabled, [slots[0], V, slots[1]],
        [constants[0], unbound(), constants[1]], out);
}
