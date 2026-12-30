//! Exact bounded join with a private inverse mapping for the canonical output.
//! The number of matches and rising pairs of equal output rows constrain a bijection.
use crate::table::{Table, TermCell, check_table, empty, identity, packed, positions, Positions, same_row, unbound};
use crate::matches::{live, matches};

pub fn join<let A:u32,let B:u32,let R:u32,let VA:u32,let VB:u32,let V:u32>(
    left:Table<A,VA>,right:Table<B,VB>,ac:[u32;V],bc:[u32;V],
    pairs:[[u32;2];R],out:Table<R,V>) {
    checked_join(left, right, ac, bc, false, pairs, false, out);
}

/// A join whose shared columns are bound in every row. Others are refused.
pub fn join_bound<let A:u32,let B:u32,let R:u32,let VA:u32,let VB:u32,let V:u32>(
    left:Table<A,VA>,right:Table<B,VB>,ac:[u32;V],bc:[u32;V],
    pairs:[[u32;2];R],out:Table<R,V>) {
    checked_join(left, right, ac, bc, true, pairs, false, out);
}

// An unmatched OPTIONAL row carries the public right capacity as a
// sentinel. It must be the only result for that left occurrence.
pub fn optional<let A:u32,let B:u32,let R:u32,let VA:u32,let VB:u32,let V:u32>(
    left:Table<A,VA>,right:Table<B,VB>,ac:[u32;V],bc:[u32;V],
    pairs:[[u32;2];R],out:Table<R,V>) {
    checked_join(left, right, ac, bc, false, pairs, true, out);
}

/// An OPTIONAL whose shared columns are bound in every row. Others are refused.
pub fn optional_bound<let A:u32,let B:u32,let R:u32,let VA:u32,let VB:u32,let V:u32>(
    left:Table<A,VA>,right:Table<B,VB>,ac:[u32;V],bc:[u32;V],
    pairs:[[u32;2];R],out:Table<R,V>) {
    checked_join(left, right, ac, bc, true, pairs, true, out);
}

fn checked_join<let A:u32,let B:u32,let R:u32,let VA:u32,let VB:u32,let V:u32>(
    left:Table<A,VA>,right:Table<B,VB>,ac:[u32;V],bc:[u32;V],bound:bool,
    pairs:[[u32;2];R],optional:bool,out:Table<R,V>) {
    // Every left occurrence contributes at most max(1, B) rows.
    std::static_assert((A as u64) * (B as u64) <= 1048576, "closed join pair count");
    check_table(left);check_table(right);check_table(out);
    // The number of matches does not depend on the inverse map. An inactive
    // right slot cannot suppress the fallback for a left occurrence.
    let found = matches(left, right, ac, bc, bound, false);
    let pairs = checked_pairs(found.counts, left.len, live(right), pairs, optional, out.len);
    if found.named {
        // The sentinel has no name.
        let names = pairs.left.read(found.left);
        let expected = pairs.right.read(found.right);
        for r in 0..R { assert(names[r] * (1 - pairs.fallback[r]) == expected[r], "join pair compatibility"); }
    }
    assert_merged(left, right, ac, bc, found.named, pairs, out);
}

/// The rows of the two tables that make each output row, and none for padding.
pub(crate) struct Pairs<let A: u32, let B: u32, let R: u32> {
    pub(crate) left: Positions<A, R>,
    pub(crate) right: Positions<B, R>,
    // One for a left row without a match. It has no right row.
    pub(crate) fallback: [Field; R],
    order: [Field; R],
}

// `counts` holds the number of matches of each left row.
pub(crate) fn checked_pairs<let A: u32, let B: u32, let R: u32>(
    counts: [Field; A], len: u32, rights: [bool; B], pairs: [[u32; 2]; R], optional: bool, out: u32,
) -> Pairs<A, B, R> {
    let mut count = 0;
    let mut unmatched = [0; A];
    for i in 0..A {
        if optional { unmatched[i] = ((i < len) & (counts[i] == 0)) as Field; }
        count += counts[i] + unmatched[i];
    }
    // The sum is below 2^21.
    assert(!crate::term::bounded_lt::<28>(R as Field, count), "operator capacity");
    assert(out as Field == count, "operator length");
    // Safety: the loop below gives every position its only possible value.
    let at = unsafe { places::<A, B, R>(pairs, out) };
    let mut fallback = [0; R];
    let mut order = [0; R];
    for r in 0..R {
        let active = (r < out) as Field;
        let (first, second) = (pairs[r][0] as Field, pairs[r][1] as Field);
        assert((1 - active) * first == 0, "join pair padding");
        assert((1 - active) * second == 0, "join pair padding");
        assert(at[r][0] as Field == first + (1 - active) * A as Field, "join pair index");
        assert(at[r][1] as Field == second + (1 - active) * B as Field, "join pair index");
        if optional { fallback[r] = active * (second == B as Field) as Field; }
        // The sentinel needs its own position after the last real pair.
        order[r] = first * (B as Field + 1) + second;
    }
    let left: Positions<A, R> = positions(at.map(|p: [u16; 2]| p[0]));
    let right: Positions<B, R> = positions(at.map(|p: [u16; 2]| p[1]));
    let mut present = [0; A];
    for i in 0..A { present[i] = (i < len) as Field; }
    let present = left.read(present);
    let partners = right.read(rights.map(|b: bool| b as Field));
    let alone = left.read(unmatched);
    for r in 0..R {
        let active = (r < out) as Field;
        assert(present[r] == active, "join pair index");
        assert(partners[r] == active - fallback[r], "join pair index");
        if optional { assert(alone[r] == fallback[r], "join fallback"); }
    }
    Pairs { left, right, fallback, order }
}

unconstrained fn places<let A: u32, let B: u32, let R: u32>(pairs: [[u32; 2]; R], len: u32) -> [[u16; 2]; R] {
    let mut at = [[A as u16, B as u16]; R];
    for r in 0..R { if r < len { at[r] = [pairs[r][0] as u16, pairs[r][1] as u16]; } }
    at
}

// Each output row has the terms of its pair, and equal rows have rising pairs.
// An unbound cell is zero in every field, as is the row of no position.
pub(crate) fn assert_merged<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32, let V: u32>(
    left: Table<A, VA>, right: Table<B, VB>, ac: [u32; V], bc: [u32; V], matched: bool, pairs: Pairs<A, B, R>,
    out: Table<R, V>,
) {
    for v in 0..V {
        let shared = (ac[v] < VA) & (bc[v] < VB);
        let mut cells = [[0; 5]; R];
        let mut open = [1; R];
        if ac[v] < VA {
            let column = left.rows.map(|row: [TermCell; VA]| row[ac[v]]);
            for f in 0..5 {
                let read = pairs.left.read(column.map(|c: TermCell| packed(c)[f]));
                for r in 0..R { cells[r][f] = read[r]; }
            }
            if shared & !matched {
                let bound = pairs.left.read(column.map(|c: TermCell| c.bound as Field));
                for r in 0..R { open[r] = 1 - bound[r]; }
            }
        }
        if (bc[v] < VB) & !(shared & matched) {
            let column = right.rows.map(|row: [TermCell; VB]| row[bc[v]]);
            let mut other = [[0; 5]; R];
            for f in 0..5 {
                let read = pairs.right.read(column.map(|c: TermCell| packed(c)[f]));
                for r in 0..R { other[r][f] = read[r]; }
            }
            if shared {
                let bound = pairs.right.read(column.map(|c: TermCell| c.bound as Field));
                let own = left.rows.map(|row: [TermCell; VA]| identity(row[ac[v]])[1]);
                let own = pairs.left.read(own);
                let tag = pairs.right.read(column.map(|c: TermCell| identity(c)[1]));
                for r in 0..R {
                    let both = (1 - open[r]) * bound[r];
                    std::as_witness(both);
                    assert(both * (own[r] - tag[r]) == 0, "join pair compatibility");
                    assert(both * (cells[r][1] - other[r][1]) == 0, "join pair compatibility");
                }
            }
            for r in 0..R { for f in 0..5 { cells[r][f] += open[r] * other[r][f]; } }
        }
        for r in 0..R { assert(cells[r] == packed(out.rows[r][v]), "operator rows"); }
    }
    for r in 1..R {
        let equal = (r < out.len) & same_row(out.rows[r - 1], out.rows[r]);
        // A difference that is not positive wraps out of the range.
        // Safety: the next line gives the gap its only possible value.
        let gap = unsafe { rise(equal, pairs.order[r - 1], pairs.order[r]) };
        assert(gap == equal as Field * (pairs.order[r] - pairs.order[r - 1] - 1), "join pair order");
        gap.assert_max_bit_size::<28>();
    }
}

// The assertion here only names what is wrong. It proves nothing.
unconstrained fn rise(required: bool, a: Field, b: Field) -> Field {
    assert(!required | a.lt(b), "join pair order");
    if required { b - a - 1 } else { 0 }
}

fn optional_pair(pairs: [[u32; 2]; 2]) {
    let a = Table { len: 2, rows: [[iri(1)], [iri(2)]] };
    let b = Table { len: 1, rows: [[iri(1), iri(3)]] };
    let out = Table { len: 2, rows: [[iri(1), iri(3)], [iri(2), crate::table::unbound()]] };
    optional(a, b, [0, 1], [0, 1], pairs, out);
}

#[test]
fn indexed_optional_keeps_unmatched_rows() { optional_pair([[0, 0], [1, 1]]); }

#[test(should_fail_with = "join fallback")]
fn indexed_optional_rejects_false_fallback() { optional_pair([[0, 1], [1, 1]]); }

#[test(should_fail_with = "join fallback")]
fn indexed_optional_rejects_false_match() { optional_pair([[0, 0], [1, 0]]); }

#[test(should_fail_with = "join pair index")]
fn indexed_optional_rejects_invalid_sentinel() { optional_pair([[0, 0], [1, 2]]); }

#[test(should_fail_with = "join pair order")]
fn indexed_optional_rejects_reusing_an_unmatched_occurrence() {
    let a = Table { len: 2, rows: [[iri(1)], [iri(1)]] };
    optional(a, crate::table::empty::<1, 1>(), [0], [0], [[0, 1], [0, 1]], a);
}

fn iri(n:Field)->TermCell {TermCell{bound:true,kind:1,enc:n,key_class:0,key:0,dt:0,lang:0,scope:0}}
fn left()->Table<4,2>{crate::table::append(crate::table::append(crate::table::empty(),[iri(1),iri(10)],true),[iri(2),iri(11)],true)}
fn right()->Table<4,2>{crate::table::append(crate::table::append(crate::table::empty(),[iri(1),iri(20)],true),[iri(2),iri(21)],true)}
fn expected()->Table<4,3>{crate::table::append(crate::table::append(crate::table::empty(),[iri(1),iri(10),iri(20)],true),[iri(2),iri(11),iri(21)],true)}
fn relation(out:Table<4,3>){join(left(),right(),[0,1,2],[0,2,1],[[0,0],[1,1],[0,0],[0,0]],out);}
#[test] fn closed_join_honest(){relation(expected());}
#[test(should_fail_with="operator length")] fn closed_join_missing(){let mut out=expected();out.len=1;out.rows[1]=[crate::table::unbound();3];join(left(),right(),[0,1,2],[0,2,1],[[0,0];4],out);}
#[test(should_fail_with="operator length")] fn closed_join_extra(){let out=expected();relation(crate::table::append(out,out.rows[1],true));}
#[test(should_fail_with="table order")] fn closed_join_reordered(){let mut out=expected();let a=out.rows[0];out.rows[0]=out.rows[1];out.rows[1]=a;relation(out);}
#[test(should_fail_with="table padding")] fn closed_join_padding(){let mut out=expected();out.rows[3]=out.rows[0];relation(out);}
#[test(should_fail_with="operator capacity")] fn closed_join_overflow(){join(left(),right(),[0,1,2],[0,2,1],[[0,0]],crate::table::empty::<1,3>());}
#[test(should_fail_with="join pair index")] fn closed_join_cannot_select_padding(){join(left(),right(),[0,1,2],[0,2,1],[[2,0],[1,1],[0,0],[0,0]],expected());}
#[test(should_fail_with="join pair padding")] fn closed_join_pair_padding_is_canonical(){join(left(),right(),[0,1,2],[0,2,1],[[0,0],[1,1],[1,0],[0,0]],expected());}
#[test(should_fail_with="join pair order")] fn closed_join_cannot_repeat_a_matching_pair(){
    let a=crate::table::append(crate::table::append(crate::table::empty::<2,1>(),[iri(1)],true),[iri(1)],true);
    join(a,crate::table::append(crate::table::empty::<1,1>(),[iri(1)],true),[0],[0],[[0,0],[0,0]],a);
}
#[test] fn closed_join_preserves_bag_multiplicity(){
    let a=crate::table::append(crate::table::append(crate::table::empty::<2,1>(),[iri(1)],true),[iri(1)],true);
    join(a,crate::table::append(crate::table::empty::<1,1>(),[iri(1)],true),[0],[0],[[0,0],[1,0]],a);
}

// A path can have many edges but few matches at the joining endpoint.
// The last edge in the public domain must still contribute to the join.
fn path_join_at_last_slot(pair: [u32; 2]) {
    let mut edges = crate::table::empty::<64,1>();
    for i in 0..64 { edges = crate::table::append(edges, [iri(i as Field + 1)], true); }
    let last = Table { len: 1, rows: [[iri(64)]] };
    join(edges, last, [0], [0], [pair], last);
}
#[test]
fn order_profile_path_join() { path_join_at_last_slot([63, 0]); }
#[test(should_fail_with = "join pair compatibility")]
fn order_profile_path_join_reject_wrong_edge() { path_join_at_last_slot([62, 0]); }

fn two() -> Table<4, 1> { Table { rows: [[iri(1)], [iri(2)], [unbound()], [unbound()]], len: 2 } }
fn one() -> Table<4, 1> { Table { rows: [[iri(1)], [unbound()], [unbound()], [unbound()]], len: 1 } }

fn rows_literal(enc:Field,key:Field) -> TermCell {
    TermCell {bound:true,kind:3,enc,key_class:1,key,dt:5,lang:7,scope:0}
}

#[test]
fn join_honest() { join(two(),Table {rows:[[]],len:1},[0],[0],[[0,0],[1,0],[0,0],[0,0]],two()); }

#[test(should_fail_with = "operator length")]
fn join_missing() { join(two(),Table {rows:[[]],len:1},[0],[0],[[0,0],[1,0],[0,0],[0,0]],one()); }

#[test(should_fail_with = "operator length")]
fn join_extra() { join(two(),Table {rows:[[]],len:1},[0],[0],[[0,0],[1,0],[0,0],[0,0]],Table {rows:[[iri(1)],[iri(2)],[iri(3)],[unbound()]],len:3}); }

#[test(should_fail_with = "table order")]
fn join_reordered() { join(two(),Table {rows:[[]],len:1},[0],[0],[[0,0],[1,0],[0,0],[0,0]],Table {rows:[[iri(2)],[iri(1)],[unbound()],[unbound()]],len:2}); }

#[test(should_fail_with = "table padding")]
fn join_padding() { join(two(),Table {rows:[[]],len:1},[0],[0],[[0,0],[1,0],[0,0],[0,0]],Table {rows:[[iri(1)],[iri(2)],[iri(3)],[unbound()]],len:2}); }

#[test(should_fail_with = "operator capacity")]
fn join_overflow() { join(two(),two(),[0,1],[1,0],[[0,0];2],empty::<2,2>()); }

#[test]
fn blank_scope_join() {
    let mut a = iri(1); a.kind = 2; a.scope = 1;
    let mut b = a; b.scope = 2;
    join(Table{rows:[[a]],len:1},Table{rows:[[b]],len:1},[0],[0],[[0,0];2],empty::<2,1>());
}
#[test]
fn values_unbound_join_compatibility_preserves_multiplicity() {
    join(Table{rows:[[unbound()],[iri(1)]],len:2},Table{rows:[[iri(1)]],len:1},[0],[0],[[0,0],[1,0]],Table{rows:[[iri(1)],[iri(1)]],len:2});
}

#[test(should_fail_with = "join column")]
fn join_column_must_belong_to_the_schema() {
    join(empty::<2,1>(),empty::<2,1>(),[2],[0],[[0,0];2],empty::<2,1>());
}

fn rows_join_payload(out:TermCell) {
    join(Table{rows:[[rows_literal(9,11)]],len:1},Table{rows:[[]],len:1},
        [0],[0],[[0,0]],Table{rows:[[out]],len:1});
}
#[test]
fn rows_join_preserves_bag_multiplicity() {
    let left=Table{rows:[[iri(1)],[iri(1)]],len:2};
    join(left,Table{rows:[[]],len:1},[0],[0],[[0,0],[1,0]],left);
}
#[test(should_fail_with = "operator capacity")]
fn rows_join_cannot_reuse_an_output_occurrence() {
    join(Table{rows:[[iri(1)],[iri(1)]],len:2},Table{rows:[[]],len:1},[0],[0],[[0,0]],
        Table{rows:[[iri(1)]],len:1});
}
#[test(should_fail_with="operator length")]
fn rows_join_cannot_emit_a_pair_twice() {
    join(Table{rows:[[iri(1)]],len:1},Table{rows:[[]],len:1},[0],[0],[[0,0];2],
        Table{rows:[[iri(1)],[iri(1)]],len:2});
}
#[test]
fn rows_join_preserves_duplicate_payload_order() {
    let left=Table{rows:[[rows_literal(9,11)],[rows_literal(9,22)]],len:2};
    join(left,Table{rows:[[]],len:1},[0],[0],[[0,0],[1,0]],left);
}
#[test(should_fail_with="operator rows")]
fn rows_join_refuses_swapped_duplicate_payloads() {
    join(Table{rows:[[rows_literal(9,11)],[rows_literal(9,22)]],len:2},
        Table{rows:[[]],len:1},[0],[0],[[0,0],[1,0]],Table{rows:[[rows_literal(9,22)],[rows_literal(9,11)]],len:2});
}
#[test]
fn rows_join_shared_bindings_keep_the_left_payload() {
    let left=Table{rows:[[rows_literal(9,11)]],len:1};
    join(left,Table{rows:[[rows_literal(9,22)]],len:1},[0],[0],[[0,0]],left);
}
#[test]
fn rows_join_unbound_compatibility_retains_the_bound_cell() {
    join(Table{rows:[[unbound()]],len:1},Table{rows:[[iri(2)]],len:1},
        [0],[0],[[0,0]],Table{rows:[[iri(2)]],len:1});
}
#[test]
fn rows_join_skips_an_incompatible_pair_before_a_match() {
    join(Table{rows:[[iri(1)]],len:1},Table{rows:[[iri(0)],[iri(1)]],len:2},
        [0],[0],[[0,1]],Table{rows:[[iri(1)]],len:1});
}
#[test(should_fail_with="operator length")]
fn rows_join_incompatible_pairs_cannot_contribute() {
    join(Table{rows:[[iri(1)]],len:1},Table{rows:[[iri(2)]],len:1},
        [0],[0],[[0,0]],Table{rows:[[iri(1)]],len:1});
}
#[test(should_fail_with = "operator rows")]
fn rows_join_authenticates_the_output_identity() {
    join(Table{rows:[[iri(1)]],len:1},Table{rows:[[]],len:1},
        [0],[0],[[0,0]],Table{rows:[[iri(2)]],len:1});
}
#[test(should_fail_with="operator rows")]
fn rows_join_authenticates_the_key_class() {let mut out=rows_literal(9,11);out.key_class=2;rows_join_payload(out);}
#[test(should_fail_with="operator rows")]
fn rows_join_authenticates_the_key() {let mut out=rows_literal(9,11);out.key=12;rows_join_payload(out);}
#[test(should_fail_with="operator rows")]
fn rows_join_authenticates_the_datatype() {let mut out=rows_literal(9,11);out.dt=8;rows_join_payload(out);}
#[test(should_fail_with="operator rows")]
fn rows_join_authenticates_the_language() {let mut out=rows_literal(9,11);out.lang=8;rows_join_payload(out);}
#[test]
fn rows_join_covers_a_full_left_input_bucket() {
    let mut left=crate::table::empty::<32,1>();left.len=32;
    let mut pairs = [[0,0];32];
    for i in 0..32 {left.rows[i]=[iri(i as Field+1)]; pairs[i]=[i,0];}
    join(left,Table{rows:[[]],len:1},[0],[0],pairs,left);
}

#[test]
fn rows_join_excludes_inactive_source_pairs() {
    let input=Table{rows:[[iri(1)],[unbound()]],len:1};
    join(input,input,[0],[0],[[0,0]],Table{rows:[[iri(1)]],len:1});
}

// Twelve rows on each side with four keys, so that the rows get names.
fn named_side(shift: Field) -> Table<16, 2> {
    let mut table = empty();
    table.len = 12;
    for i in 0..12 { table.rows[i] = [iri((i / 3) as Field + 1), iri(shift + i as Field)]; }
    table
}
// Keys 2 to 5 on the right, so that key 1 has no match on the left.
fn named_right() -> Table<16, 2> {
    let mut table = named_side(100);
    for i in 0..12 { table.rows[i][0] = iri((i / 3) as Field + 2); }
    table
}
fn named_pairs(optional: bool) -> ([[u32; 2]; 32], Table<32, 3>) {
    let mut pairs = [[0; 2]; 32];
    let mut out = empty();
    for i in 0..12 {
        if i >= 3 {
            for j in 0..3 {
                pairs[out.len] = [i, i / 3 * 3 - 3 + j];
                out.rows[out.len] = [iri((i / 3) as Field + 1), iri(50 + i as Field), iri(100 + pairs[out.len][1] as Field)];
                out.len += 1;
            }
        } else if optional {
            pairs[out.len] = [i, 16];
            out.rows[out.len] = [iri(1), iri(50 + i as Field), unbound()];
            out.len += 1;
        }
    }
    (pairs, out)
}
#[test]
fn named_rows_join_and_fall_back() {
    let (pairs, out) = named_pairs(false);
    join_bound(named_side(50), named_right(), [0, 1, 2], [0, 2, 1], pairs, out);
    join(named_side(50), named_right(), [0, 1, 2], [0, 2, 1], pairs, out);
    let (pairs, out) = named_pairs(true);
    optional_bound(named_side(50), named_right(), [0, 1, 2], [0, 2, 1], pairs, out);
    optional(named_side(50), named_right(), [0, 1, 2], [0, 2, 1], pairs, out);
}
#[test(should_fail_with = "join pair compatibility")]
fn named_rows_refuse_a_pair_of_two_keys() {
    let (mut pairs, mut out) = named_pairs(false);
    pairs[0][1] = 3;
    out.rows[0][2] = iri(103);
    // The rows of the first left row stay in order.
    let row = out.rows[0]; out.rows[0] = out.rows[1]; out.rows[1] = out.rows[2]; out.rows[2] = row;
    let pair = pairs[0]; pairs[0] = pairs[1]; pairs[1] = pairs[2]; pairs[2] = pair;
    join_bound(named_side(50), named_right(), [0, 1, 2], [0, 2, 1], pairs, out);
}
#[test(should_fail_with = "operator length")]
fn named_rows_refuse_a_missing_pair() {
    let (mut pairs, mut out) = named_pairs(false);
    out.len -= 1;
    pairs[out.len] = [0; 2];
    out.rows[out.len] = [unbound(); 3];
    join_bound(named_side(50), named_right(), [0, 1, 2], [0, 2, 1], pairs, out);
}
#[test(should_fail_with = "join fallback")]
fn named_rows_refuse_a_false_fallback() {
    let (mut pairs, mut out) = named_pairs(true);
    // The first pair of the fourth left row becomes a fallback.
    pairs[3][1] = 16;
    out.rows[3][2] = unbound();
    optional_bound(named_side(50), named_right(), [0, 1, 2], [0, 2, 1], pairs, out);
}
