//! Exact CONSTRUCT on the projected solution bag. Research grade and externally unaudited.
use crate::table::{
    check_rows, check_table, identity, ordered, packed, Positions, positions, repeats, Table, TermCell, unbound,
};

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

// The triple of a solution, and whether it is one.
fn triple_of<let V: u32>(row: [TermCell; V], r: u32, live: bool, slots: [Slot; 3]) -> ([TermCell; 3], bool) {
    let mut triple = [unbound(); 3];
    for p in 0..3 { triple[p] = instantiate(row, r, slots[p]); }
    let valid = live & triple[0].bound & (triple[0].kind != 3) & (triple[1].kind == 1) & triple[2].bound;
    (triple, valid)
}

/// The result holds each triple of the solutions once, in order. Its blank
/// nodes have the labels that the verifier derives with RDFC-1.0.
pub fn construct<let R: u32, let V: u32, let T: u32, let N: u32>(
    input: Table<R, V>, template: [[Slot; 3]; T], labels: [[u32; 2]; N], result: Table<N, 3>,
) {
    check_table(input);
    let mut triples = [[unbound(); 3]; N];
    let mut valid = [0; N];
    let mut keys = [[[0; 2]; 1]; 2 * N];
    let mut blanks = [false; 2 * N];
    let mut names: [u32; 2 * N] = [0; 2 * N];
    for r in 0..R { for t in 0..T {
        let i = r * T + t;
        let (mut triple, holds) = triple_of(input.rows[r], r, r < input.len, template[t]);
        for b in 0..2 {
            let p = b * 2;
            let blank = holds & (triple[p].kind == 2);
            // A fresh node is another one than any node of the data. Its tag
            // has the third kind, which no blank node has.
            let mut key = identity(triple[p]);
            key[1] += if template[t][p].fresh != 0 { 0x100000000 } else { 0 };
            keys[2 * i + b] = [key];
            blanks[2 * i + b] = blank;
            names[2 * i + b] = labels[i][b];
            if blank {
                triple[p] = TermCell { bound: true, kind: 2, enc: labels[i][b] as Field,
                    scope: 0, key_class: 0, key: 0, dt: 0, lang: 0 };
            }
        }
        triples[i] = triple;
        valid[i] = holds as Field;
    } }
    // Two of these nodes have one label exactly if they are one node.
    crate::classes::assert_labels(keys, blanks, names);
    // Safety: assert_graph accepts only the places of equal triples.
    let (at, source) = unsafe { places(triples, valid, result) };
    assert_graph(triples, valid, result, at, source);
}

// Every valid triple is at its place in the result, and no other triple has a
// place. Every row of the result names a triple whose place it is.
pub(crate) fn assert_graph<let N: u32>(
    triples: [[TermCell; 3]; N], valid: [Field; N], result: Table<N, 3>, at: [u16; N], source: [u16; N],
) {
    // Safety: this only names what is wrong. It proves nothing.
    let rows = unsafe { distinct_rows(result) };
    check_rows(result, rows, true);
    let at: Positions<N, N> = positions(at);
    let source: Positions<N, N> = positions(source);
    let mut live = [0; N];
    for j in 0..N { live[j] = (j < result.len) as Field; }
    let shown = at.read(live);
    for i in 0..N { assert(shown[i] == valid[i], "CONSTRUCT missing triple"); }
    for p in 0..3 { for f in 0..5 {
        let held = at.read(result.rows.map(|row: [TermCell; 3]| packed(row[p])[f]));
        for i in 0..N { assert(held[i] == valid[i] * packed(triples[i][p])[f], "CONSTRUCT missing triple"); }
    } }
    let mut own = [0; N];
    for i in 0..N { own[i] = valid[i] * (at.at(i) as Field + 1); }
    let named = source.read(own);
    for j in 0..N { assert(named[j] == live[j] * (j as Field + 1), "CONSTRUCT extra triple"); }
}

unconstrained fn distinct_rows<let N: u32>(result: Table<N, 3>) -> [Field; N] {
    assert(!repeats(result), "CONSTRUCT duplicate triple");
    ordered(result)
}

unconstrained fn places<let N: u32>(
    triples: [[TermCell; 3]; N], valid: [Field; N], result: Table<N, 3>,
) -> ([u16; N], [u16; N]) {
    let mut at = [N as u16; N];
    let mut source = [N as u16; N];
    for i in 0..N { if valid[i] == 1 {
        for j in 0..N {
            if (j < result.len) & crate::table::equal_row(triples[i], result.rows[j]) {
                at[i] = j as u16;
                source[j] = i as u16;
            }
        }
    } }
    (at, source)
}
