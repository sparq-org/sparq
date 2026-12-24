//! Exact CONSTRUCT on the projected solution bag. Research grade and externally unaudited.
use crate::table::{Table, TermCell, check_table, equal_row, same_row, same_term, unbound};

// Slots are wired by the plan. Fresh indices start at one and repeat within a solution.
pub struct Slot {
    column: u32,
    variable: bool,
    constant: TermCell,
    fresh: u32,
}

pub fn column(index: u32) -> Slot {
    Slot { column: index, variable: true, constant: unbound(), fresh: 0 }
}

pub fn constant(value: TermCell) -> Slot {
    Slot { column: 0, variable: false, constant: value, fresh: 0 }
}

pub fn blank(index: u32) -> Slot {
    Slot { column: 0, variable: false, constant: unbound(), fresh: index }
}

fn instantiate<let V: u32>(row: [TermCell; V], r: u32, slot: Slot) -> TermCell {
    let mut cell = slot.constant;
    for v in 0..V {
        if slot.variable & (slot.column == v) { cell = row[v]; }
    }
    if slot.fresh != 0 {
        cell = TermCell { bound: true, kind: 2, enc: slot.fresh as Field, scope: r + 1,
            key_class: 0, key: 0, dt: 0, lang: 0 };
    }
    cell.key_class = 0;
    cell.key = 0;
    cell
}

struct Identity {
    active: bool,
    fresh: bool,
    cell: TermCell,
    label: u32,
}

// The verifier derives the public labels from RDFC-1.0. Prove one bijection
// between the instantiated blanks and those labels, including across positions.
// The fresh tag keeps (row, template index) apart from all scoped input blanks.
fn check_pair(a: Identity, b: Identity) {
    let identical = (a.fresh == b.fresh) & same_term(a.cell, b.cell);
    assert(!(a.active & b.active) | (identical == (a.label == b.label)), "CONSTRUCT blank identity");
}

pub fn construct<let R: u32, let V: u32, let T: u32, let N: u32>(
    input: Table<R, V>, template: [[Slot; 3]; T], labels: [[u32; 2]; N], result: Table<N, 3>,
) {
    check_table(input);
    check_table(result);
    let mut witnessed = [false; N];
    let mut identities = [[Identity { active: false, fresh: false, cell: unbound(), label: 0 }; 2]; N];
    for r in 0..R {
        for t in 0..T {
            let i = r * T + t;
            let mut triple = [unbound(); 3];
            for p in 0..3 { triple[p] = instantiate(input.rows[r], r, template[t][p]); }
            let valid = (r < input.len) & triple[0].bound & (triple[0].kind != 3)
                & (triple[1].kind == 1) & triple[2].bound;
            for b in 0..2 {
                let p = b * 2;
                let active = valid & (triple[p].kind == 2);
                identities[i][b] = Identity { active, fresh: template[t][p].fresh != 0,
                    cell: triple[p], label: labels[i][b] };
                if active {
                    triple[p] = TermCell { bound: true, kind: 2, enc: labels[i][b] as Field,
                        scope: 0, key_class: 0, key: 0, dt: 0, lang: 0 };
                }
            }
            // A match can cover many pairs, but every active output needs a producer.
            let mut covered = false;
            for j in 0..N {
                let hit = (j < result.len) & equal_row(triple, result.rows[j]);
                covered = covered | hit;
                witnessed[j] = witnessed[j] | (valid & hit);
            }
            assert(!valid | covered, "CONSTRUCT missing triple");
        }
    }
    for i in 0..N {
        assert((i >= result.len) | witnessed[i], "CONSTRUCT extra triple");
        // check_table establishes nondecreasing order.
        if i > 0 {
            assert((i >= result.len) | !same_row(result.rows[i-1], result.rows[i]), "CONSTRUCT duplicate triple");
        }
        for b in 0..2 {
            for j in 0..N {
                for c in 0..2 {
                    if (j < i) | ((j == i) & (c < b)) { check_pair(identities[i][b], identities[j][c]); }
                }
            }
        }
    }
}
