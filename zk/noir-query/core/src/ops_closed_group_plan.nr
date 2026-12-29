//! Complete grouping over checked tables, shared by every aggregate.
use crate::table::{TermCell,Table,check_table,same_row,same_term};

/// Tags: COUNT(*)=0, COUNT=1, SUM=2, MIN=3, MAX=4, AVG=5, SAMPLE=6.
/// COUNT(*) uses the input width as its column.
pub struct Aggregate { pub kind: u8, pub column: u32, pub distinct: bool }

// The public output capacity bounds every group. Checking membership in
// both directions proves coverage and rules out duplicate or invented keys.
pub fn partitions<let A: u32, let V: u32, let R: u32, let W: u32, let G: u32>(
    input: Table<A, V>, out: Table<R, W>, columns: [u32; G],
) -> [[bool; A]; R] {
    check_table(input);
    check_table(out);
    assert(G <= W);
    for c in columns { assert(c < V); }
    if G == 0 { assert(out.len == 1, "global group"); }
    let mut groups = [[false; A]; R];
    let mut covered = [false; A];
    for r in 0..R {
        let mut found = false;
        for i in 0..A {
            let mut member = (r < out.len) & (i < input.len);
            for k in 0..G {
                let a = input.rows[i][columns[k]];
                let b = out.rows[r][k];
                member = member & same_term(a, b);
            }
            if member & !found {
                for k in 0..G {
                    assert(crate::table::equal_cell(input.rows[i][columns[k]], out.rows[r][k]));
                }
            }
            groups[r][i] = member;
            assert(!(covered[i] & member), "duplicate group");
            covered[i] = covered[i] | member;
            found = found | member;
        }
        if G > 0 { assert(found == (r < out.len), "unknown group"); }
    }
    for i in 0..A { assert(covered[i] == (i < input.len), "missing group"); }
    groups
}

pub struct Members<let A: u32> {
    pub(crate) selected: [bool; A],
    pub(crate) errors: [bool; A],
}

// DISTINCT is per group and keeps the first of equal terms, or of equal rows
// for COUNT(*). An unbound operand is an error of its row.
pub fn members<let A: u32, let V: u32, let G: u32>(
    input: Table<A, V>, columns: [u32; G], spec: Aggregate,
) -> Members<A> {
    assert(spec.column <= V);
    let mut values = [crate::table::unbound(); A];
    let mut errors = [false; A];
    let mut selected = [false; A];
    for i in 0..A {
        if spec.column < V { values[i] = input.rows[i][spec.column]; }
        errors[i] = !values[i].bound;
        let mut duplicate = false;
        if spec.distinct {
            for j in 0..i {
                let mut same = if spec.kind == 0 { same_row(input.rows[i], input.rows[j]) }
                    else { same_term(values[i], values[j]) };
                for c in columns { same = same & same_term(input.rows[i][c], input.rows[j][c]); }
                duplicate = duplicate | same;
            }
        }
        selected[i] = (i < input.len) & !duplicate;
    }
    Members { selected, errors }
}

// Partitions assign each active row to exactly one group. Padding
// is never selected, so its destination can safely be the first slot.
pub(crate) fn destination<let A: u32, let R: u32>(groups: [[bool; A]; R], i: u32) -> u32 {
    assert(i < A, "aggregate input");
    let mut slot = 0_u32;
    for g in 0..R {
        if groups[g][i] { slot = g; }
    }
    assert(slot < R, "aggregate destination");
    slot
}

pub fn in_group<let A: u32>(members: Members<A>, group: [bool; A]) -> Members<A> {
    let mut selected = members.selected;
    for i in 0..A { selected[i] = selected[i] & group[i]; }
    Members { selected, errors: members.errors }
}

pub fn count_or_sample<let A: u32, let V: u32>(
    input: Table<A, V>, members: Members<A>, spec: Aggregate,
) -> TermCell {
    let mut count: Field = 0;
    let mut sample = crate::table::unbound();
    for i in 0..A {
        if members.selected[i] {
            if spec.kind == 0 { count = count + 1; }
            else {
                assert(spec.column < V);
                let c = input.rows[i][spec.column];
                count = count + c.bound as Field;
                if c.bound & (!sample.bound | crate::table::row_less([c], [sample])) { sample = c; }
            }
        }
    }
    if spec.kind == 6 { sample } else { crate::ops_lexical::integer(false, count) }
}

// Use the same output schema as partitions. A global reduction has one
// result even when every input is absent. All output padding is checked
// by partitions before the generated aggregate callback runs.
pub fn check_promoted<Env, let R: u32, let W: u32, let G: u32, let M: u32>(
    out: Table<R, W>, _columns: [u32; G], compute: fn[Env](u32) -> [TermCell; M],
) {
    std::static_assert(G + M == W, "group output shape");
    let limit = if G == 0 { 1 } else { R };
    for g in 0..limit {
        let expected = compute(g);
        if g < out.len {
            for m in 0..M {
                assert(crate::table::equal_cell(out.rows[g][G + m], expected[m]), "aggregate value");
            }
        }
    }
}

#[test]
fn distinct_members_keep_the_first_of_equal_terms_per_group() {
    let id = |n: Field| {
        let mut c = crate::table::unbound();
        c.bound = true;
        c.kind = 1;
        c.enc = n;
        c
    };
    let none = crate::table::unbound();
    let input = Table {
        rows: [[id(1), none], [id(1), none], [id(1), id(7)], [id(1), id(7)], [id(2), id(7)], [none; 2]], len: 5,
    };
    let distinct = members(input, [0], Aggregate { kind: 1, column: 1, distinct: true });
    assert_eq(distinct.selected, [true, false, true, false, true, false]);
    assert_eq(distinct.errors, [true, true, false, false, false, true]);
    let all = members(input, [0], Aggregate { kind: 1, column: 1, distinct: false });
    assert_eq(all.selected, [true, true, true, true, true, false]);
}

// Two input groups, with keys 1 and 2, against the given output keys.
fn grouped(keys: [Field; 3], len: u32) {
    let id = |n: Field| {
        let mut c = crate::table::unbound();
        if n != 0 {
            c.bound = true;
            c.kind = 1;
            c.enc = n;
        }
        c
    };
    let input = Table { rows: [[id(1)], [id(1)], [id(2)], [id(0)]], len: 3 };
    let groups = partitions(input, Table { rows: [[id(keys[0])], [id(keys[1])], [id(keys[2])]], len }, [0]);
    assert_eq(groups, [[true, true, false, false], [false, false, true, false], [false; 4]]);
}
#[test]
fn each_key_has_one_group() { grouped([1, 2, 0], 2); }
#[test(should_fail_with="duplicate group")]
fn a_repeated_group_is_refused() { grouped([1, 2, 2], 3); }
#[test(should_fail_with="unknown group")]
fn an_invented_group_is_refused() { grouped([1, 2, 3], 3); }
#[test(should_fail_with="missing group")]
fn an_omitted_group_is_refused() { grouped([1, 0, 0], 1); }
