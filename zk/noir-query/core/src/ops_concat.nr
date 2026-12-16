//! GROUP_CONCAT over a complete group relation and its original solution bag.
use crate::table::{Table, TermCell, check_table, same_term, equal_cell};
use crate::suite_entry::BoundedTermOpening;
use std::collections::bounded_vec::BoundedVec;

fn string_cell<let L: u32>(text: BoundedVec<u8,L>) -> TermCell {
    let dt = "http://www.w3.org/2001/XMLSchema#string".as_bytes();
    let (_, key) = crate::term_key::recompute(text, crate::suite_constants::DT_STRING);
    let term = crate::term::open_term(3, text, BoundedVec::from_parts_unchecked(dt, 39),
        BoundedVec::<u8,0>::new(), key.to_be_bytes::<31>(), 0);
    crate::ops_core_suite::table_cell(term)
}

fn collect<let A: u32, let V: u32, let G: u32, let W: u32, let L: u32, let S: u32,
    let D: u32, let T: u32>(
    input: Table<A,V>, group: [TermCell;W], keys: [u32;G], column: u32, distinct: bool,
    separator: [u8;S], reads: [BoundedTermOpening<L,D,T>;A],
) -> TermCell {
    let mut text: BoundedVec<u8, A * (L + S)> = BoundedVec::new();
    let mut included = [false; A];
    let mut started = false;
    for i in 0..A {
        let cell = input.rows[i][column];
        let mut take = (i < input.len) & cell.bound;
        for k in 0..G {
            take = take & same_term(group[k], input.rows[i][keys[k]]);
        }
        if distinct {
            for j in 0..A {
                if j < i {
                    take = take & !(included[j] & same_term(cell, input.rows[j][column]));
                }
            }
        }
        included[i] = take;
        if take & started {
            for j in 0..S { text.push(separator[j]); }
        }
        for j in 0..L {
            if take & (j < reads[i].lexical_len) { text.push(reads[i].lexical[j]); }
        }
        started = started | take;
    }
    string_cell(text)
}

pub fn concat<let A: u32, let V: u32, let G: u32, let B: u32, let W: u32,
    let R: u32, let O: u32, let L: u32, let S: u32,
    let D: u32, let T: u32>(
    input: Table<A,V>, groups: Table<B,W>, keys: [u32;G], column: u32, distinct: bool,
    separator: [u8;S], inline: bool, permutation: [u32; A],
    reads: [BoundedTermOpening<L,D,T>;A], out: Table<R,O>,
) {
    // VALUES uses its public source sequence. All other input tables have
    // already been checked by the producer. The unit table has a dummy column.
    std::static_assert((O == W + 1) | ((G == 0) & (O == 1) & (W == 1)), "concat shape");
    std::static_assert(G <= W, "concat keys");
    assert(column < V, "concat column");
    for key in keys { assert(key < V, "concat key"); }
    let members = crate::ops_sequence::permuted(input, permutation);
    for i in 0..A {
        crate::ops_sequence::check_read(members.rows[i][column], reads[i]);
        if inline {
            assert(permutation[i] == i, "concat public sequence");
        } else if i > 0 {
            let (before, tied) = crate::ops_sequence::lexical_order(reads[i-1], reads[i]);
            assert((i >= members.len) | before | tied, "concat member order");
        }
    }
    check_table(groups);
    check_table(out);
    assert(out.len == groups.len, "concat group count");
    if G == 0 { assert(groups.len == 1, "concat global group"); }
    for i in 0..B {
        if (G != 0) | (i == 0) {
            if i < groups.len {
                for j in 0..O-1 {
                    assert(equal_cell(groups.rows[i][j], out.rows[i][j]), "concat group");
                }
                let literal = collect(members, groups.rows[i], keys, column, distinct, separator, reads);
                assert(equal_cell(literal, out.rows[i][O-1]), "concat text");
            }
        }
    }
}

#[test]
fn order_concat_profile_wide_language() {
    let mut credentials: [crate::ops_core_profile::QuadOpening<256,256>; 1] = std::mem::zeroed();
    let mut object = credentials[0].object;
    object.kind = 3;
    let dt = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString".as_bytes();
    for i in 0..53 { object.datatype[i] = dt[i]; }
    object.datatype_len = 53;
    object.language[0] = 102;
    object.language[1] = 114;
    object.language_len = 2;
    object.lexical_len = 128;
    let mut expected = [0; 257];
    for i in 0..64 {
        object.lexical[2*i] = 195;
        object.lexical[2*i+1] = 169;
    }
    for i in 0..128 {
        expected[i] = object.lexical[i];
        expected[129+i] = object.lexical[i];
    }
    expected[128] = 44;
    credentials[0].object = object;
    let raw = crate::ops_core_profile::normalize(credentials, 1)[0].object;
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let result = string_cell(BoundedVec::from_parts_unchecked(expected, 257));
    let unit = Table { len: 1, rows: [[crate::table::unbound()]] };
    concat(Table { len: 2, rows: [[cell]; 2] }, unit, [], 0, false, [44], false, [0,1],
        [raw; 2], Table { len: 1, rows: [[result]] });
}
