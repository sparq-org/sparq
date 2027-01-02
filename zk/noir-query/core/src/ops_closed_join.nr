//! Exact bounded join with a private inverse mapping for the canonical output.
//! Complete pair counting and ordered equal-binding runs constrain a bijection.
use crate::table::{TermCell,Table,empty,unbound,check_table,equal_row,same_row};
use crate::ops_closed_common::compatible;

pub fn join<let A:u32,let B:u32,let R:u32,let VA:u32,let VB:u32,let V:u32>(
    left:Table<A,VA>,right:Table<B,VB>,ac:[u32;V],bc:[u32;V],
    pairs:[[u32;2];R],out:Table<R,V>) {
    checked_join(left, right, ac, bc, pairs, false, out);
}

// An unmatched OPTIONAL row carries the public right capacity as a
// sentinel. It must be the only result for that left occurrence.
pub fn optional<let A:u32,let B:u32,let R:u32,let VA:u32,let VB:u32,let V:u32>(
    left:Table<A,VA>,right:Table<B,VB>,ac:[u32;V],bc:[u32;V],
    pairs:[[u32;2];R],out:Table<R,V>) {
    checked_join(left, right, ac, bc, pairs, true, out);
}

fn checked_join<let A:u32,let B:u32,let R:u32,let VA:u32,let VB:u32,let V:u32>(
    left:Table<A,VA>,right:Table<B,VB>,ac:[u32;V],bc:[u32;V],
    pairs:[[u32;2];R],optional:bool,out:Table<R,V>) {
    // Every left occurrence contributes at most max(1, B) rows.
    std::static_assert((A as u64) * (B as u64) <= 1048576, "closed join pair count");
    check_table(left);check_table(right);check_table(out);
    for v in 0..V {assert((ac[v]<=VA)&(bc[v]<=VB),"join column");}
    let mut count: u32 = 0;
    let mut unmatched = [false; A];
    // Count independently of the inverse map. An inactive right slot
    // cannot suppress the fallback for a left occurrence.
    for i in 0..A {
        let mut found = false;
        for j in 0..B {
            let (matches, _, _) = compatible(left.rows[i], right.rows[j], ac, bc);
            let active = (i < left.len) & (j < right.len) & matches;
            count = count + active as u32;
            found = found | active;
        }
        unmatched[i] = optional & (i < left.len) & !found;
        count = count + unmatched[i] as u32;
    }
    assert(count<=R,"operator capacity");
    assert(out.len==count,"operator length");
    for r in 0..R {
        let active = r < out.len;
        let fallback = optional & (pairs[r][1] == B);
        let valid = (pairs[r][0] < left.len) & ((pairs[r][1] < right.len) | fallback);
        assert(!active|valid,"join pair index");
        assert(active|((pairs[r][0]==0)&(pairs[r][1]==0)),"join pair padding");
        if A > 0 {
            let ai = if active & (pairs[r][0] < A) { pairs[r][0] } else { 0 };
            assert(!active | (fallback == unmatched[ai]), "join fallback");
            let mut row = crate::ops_closed_common::project_row(left.rows[ai], ac);
            if B > 0 {
                let bi = if active & (pairs[r][1] < B) { pairs[r][1] } else { 0 };
                let (matches, _, merged) = compatible(left.rows[ai], right.rows[bi], ac, bc);
                assert(!active | fallback | matches, "join pair compatibility");
                if !fallback { row = merged; }
            }
            assert(!active | equal_row(row, out.rows[r]), "operator rows");
        }
        if r > 0 {
            // The sentinel needs its own position after the last real pair.
            let stride = B as u64 + 1;
            let previous = pairs[r-1][0] as u64 * stride + pairs[r-1][1] as u64;
            let current = pairs[r][0] as u64 * stride + pairs[r][1] as u64;
            assert(!active|!same_row(out.rows[r-1],out.rows[r])|(previous<current),"join pair order");
        }
    }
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
