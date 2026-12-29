//! Complete grouping over checked tables, shared by every aggregate.
use crate::table::{Positions, positions, small, Table, TermCell, check_table, identity, packed, same_row, same_term};

/// Tags: COUNT(*)=0, COUNT=1, SUM=2, MIN=3, MAX=4, AVG=5, SAMPLE=6.
/// COUNT(*) uses the input width as its column.
pub struct Aggregate { pub kind: u8, pub column: u32, pub distinct: bool }

/// The output row that holds the group of each input row. Padding has no group.
/// Its slot is zero, so that a memory can be indexed by it.
pub struct Groups<let A: u32, let R: u32> { at: Positions<R, A>, pub(crate) slot: [u32; A] }

impl<let A: u32, let R: u32> Groups<A, R> {
    pub(crate) fn new(at: [u16; A], len: u32) -> Self {
        let mut slot = [0; A];
        for i in 0..A { if i < len { slot[i] = at[i] as u32; } }
        Groups { at: positions(at), slot }
    }

    // One value per group, as each of its rows sees it.
    fn share(self, values: [Field; R]) -> [Field; A] { self.at.read(values) }

    // The sum of the values in each group. Padding has the value zero.
    pub(crate) fn sums(self, values: [Field; A]) -> [Field; R] {
        let mut result = [0; R];
        if small::<A, R>() {
            for g in 0..R { for i in 0..A { result[g] += (self.slot[i] == g) as Field * values[i]; } }
        } else {
            for i in 0..A { result[self.slot[i]] += values[i]; }
        }
        result
    }

    /// The row with the largest merit in each group, or A if all are zero.
    /// Merits are below 2^29, and only those of zero can be equal.
    pub(crate) fn winners(self, merits: [Field; A]) -> Positions<A, R> {
        // Safety: winners_at accepts exactly the positions described above.
        let at = unsafe { best(self.slot, merits) };
        self.winners_at(merits, at)
    }

    fn winners_at(self, merits: [Field; A], at: [u16; R]) -> Positions<A, R> {
        let winners: Positions<A, R> = positions(at);
        let top = winners.read(merits);
        let home = winners.read(self.slot.map(|g: u32| g as Field + 1));
        for g in 0..R {
            let expected = if top[g] == 0 { [A as Field, 0] } else { [at[g] as Field, g as Field + 1] };
            assert([at[g] as Field, home[g]] == expected, "group member");
        }
        // A row whose merit is above the top wraps out of the range.
        let bound = self.share(top);
        for i in 0..A { (bound[i] - merits[i]).assert_max_bit_size::<30>(); }
        winners
    }
}

unconstrained fn best<let A: u32, let R: u32>(slot: [u32; A], merits: [Field; A]) -> [u16; R] {
    let mut at = [A as u16; R];
    let mut top = [0; R];
    for i in 0..A {
        let merit = merits[i] as u32;
        if merit > top[slot[i]] { at[slot[i]] = i as u16; top[slot[i]] = merit; }
    }
    at
}

// The public output capacity bounds every group.
pub fn partitions<let A: u32, let V: u32, let R: u32, let W: u32, let G: u32>(
    input: Table<A, V>, out: Table<R, W>, columns: [u32; G],
) -> Groups<A, R> {
    check_table(input);
    check_table(out);
    assert(G <= W);
    for c in columns { assert(c < V); }
    if G == 0 {
        assert(out.len == 1, "global group");
        Groups::new([0; A], A)
    } else {
        // Safety: partitions_at accepts exactly the group of every input row
        // and the first member of every group.
        let (at, first) = unsafe { members_of(input, out, columns) };
        partitions_at(input, out, columns, at, first)
    }
}

/// `at` holds the group of each input row, or R for padding, and `first` the
/// first member of each group, or A for padding. Both tables are checked.
///
/// The keys of a live input row equal those of its live group. The output is
/// sorted by its keys first, so equal keys would be neighbours. No two groups
/// share their keys, and each row has one possible group. Every live group
/// has a member, whose cells it shows.
fn partitions_at<let A: u32, let V: u32, let R: u32, let W: u32, let G: u32>(
    input: Table<A, V>, out: Table<R, W>, columns: [u32; G], at: [u16; A], first: [u16; R],
) -> Groups<A, R> {
    let groups: Positions<R, A> = positions(at);
    let members: Positions<A, R> = positions(first);
    let mut live = [0; R];
    let mut named = [0; A];
    for r in 0..R { live[r] = (r < out.len) as Field; }
    for i in 0..A { named[i] = (i < input.len) as Field * (at[i] as Field + 1); }
    let active = groups.read(live);
    for i in 0..A { assert(active[i] == (i < input.len) as Field, "missing group"); }
    let names = members.read(named);
    for r in 0..R { assert(names[r] == live[r] * (r as Field + 1), "unknown group"); }
    let starts = groups.read(first.map(|i: u16| i as Field));
    // No member is before the first one. A difference below zero wraps out of the range.
    for i in 0..A { ((i as Field - starts[i]) * active[i]).assert_max_bit_size::<14>(); }
    for k in 0..G {
        let keys = input.rows.map(|row: [TermCell; V]| row[columns[k]]);
        let shown = out.rows.map(|row: [TermCell; W]| row[k]);
        for f in 0..2 {
            let expected = groups.read(shown.map(|c: TermCell| identity(c)[f]));
            for i in 0..A { assert(expected[i] == identity(keys[i])[f], "missing group"); }
        }
        for f in 0..5 {
            let cells = members.read(keys.map(|c: TermCell| packed(c)[f]));
            for r in 0..R { assert(cells[r] == packed(shown[r])[f], "group payload"); }
        }
    }
    for r in 1..R {
        let mut same = r < out.len;
        for k in 0..G { same = same & same_term(out.rows[r - 1][k], out.rows[r][k]); }
        assert(!same, "duplicate group");
    }
    Groups::new(at, input.len)
}

// The assertions here only name what is wrong. They prove nothing.
unconstrained fn members_of<let A: u32, let V: u32, let R: u32, let W: u32, let G: u32>(
    input: Table<A, V>, out: Table<R, W>, columns: [u32; G],
) -> ([u16; A], [u16; R]) {
    let mut at = [R as u16; A];
    let mut first = [A as u16; R];
    for i in 0..input.len {
        for r in 0..out.len {
            let mut same = true;
            for k in 0..G { same = same & same_term(input.rows[i][columns[k]], out.rows[r][k]); }
            if same {
                assert(at[i] == R as u16, "duplicate group");
                at[i] = r as u16;
                if first[r] == A as u16 { first[r] = i as u16; }
            }
        }
        assert(at[i] != R as u16, "missing group");
    }
    for r in 0..out.len { assert(first[r] != A as u16, "unknown group"); }
    (at, first)
}

pub struct Members<let A: u32> {
    pub(crate) selected: [bool; A],
    pub(crate) errors: [bool; A],
}

// DISTINCT is per group and keeps the first of equal terms, or of equal rows
// for COUNT(*). An unbound operand is an error of its row.
pub fn members<let A: u32, let V: u32, let R: u32>(
    input: Table<A, V>, groups: Groups<A, R>, spec: Aggregate,
) -> Members<A> {
    assert(spec.column <= V);
    let mut terms = [[0; 2]; A];
    let mut errors = [false; A];
    let mut selected = [false; A];
    for i in 0..A {
        let value = if spec.column < V { input.rows[i][spec.column] } else { crate::table::unbound() };
        errors[i] = !value.bound;
        let term = identity(value);
        terms[i] = [term[0], term[1] * 0x10000 + groups.slot[i] as Field];
        let mut duplicate = false;
        if spec.distinct {
            for j in 0..i {
                let same = (spec.kind != 0) | same_row(input.rows[i], input.rows[j]);
                duplicate = duplicate | (same & (terms[i] == terms[j]));
            }
        }
        selected[i] = (i < input.len) & !duplicate;
    }
    Members { selected, errors }
}

/// COUNT for each group: the selected rows, or those with a bound operand.
pub fn counts<let A: u32, let V: u32, let R: u32>(
    input: Table<A, V>, groups: Groups<A, R>, members: Members<A>, spec: Aggregate,
) -> [TermCell; R] {
    assert((spec.kind == 0) | (spec.column < V));
    let mut counted = [0; A];
    for i in 0..A {
        let present = if spec.kind == 0 { true } else { input.rows[i][spec.column].bound };
        counted[i] = (members.selected[i] & present) as Field;
    }
    crate::ops_lexical::counts::<A, R>(groups.sums(counted))
}

/// SAMPLE for each group: its first least bound term, or none.
pub fn samples<let A: u32, let V: u32, let R: u32>(
    input: Table<A, V>, groups: Groups<A, R>, members: Members<A>, spec: Aggregate,
) -> [TermCell; R] {
    let rows = input.rows.map(|row: [TermCell; V]| [row[spec.column]]);
    let mut taken = [false; A];
    for i in 0..A { taken[i] = members.selected[i] & rows[i][0].bound; }
    // Safety: samples_at accepts exactly these positions.
    let at = unsafe { least(rows, taken, groups.slot) };
    samples_at(rows, taken, groups, at)
}

// The sample is a taken row of its group, and no taken row is before it.
fn samples_at<let A: u32, let R: u32>(
    rows: [[TermCell; 1]; A], taken: [bool; A], groups: Groups<A, R>, at: [u16; R],
) -> [TermCell; R] {
    let winners: Positions<A, R> = positions(at);
    let mut home = [0; A];
    let mut keys = [[0; 2]; A];
    for i in 0..A {
        home[i] = taken[i] as Field * (groups.slot[i] as Field + 1);
        let term = identity(rows[i][0]);
        keys[i] = [term[0], term[1] * 0x10000 + i as Field];
    }
    let home = winners.read(home);
    for g in 0..R {
        assert(home[g] == if at[g] == A as u16 { 0 } else { g as Field + 1 }, "group member");
    }
    let enc = groups.share(winners.read(keys.map(|key: [Field; 2]| key[0])));
    let tag = groups.share(winners.read(keys.map(|key: [Field; 2]| key[1])));
    for i in 0..A {
        let before = crate::term::field_lt(keys[i][0], enc[i])
            | ((keys[i][0] == enc[i]) & crate::term::bounded_lt::<60>(keys[i][1], tag[i]));
        // The tag of a bound sample is never zero.
        assert(!taken[i] | (!before & (tag[i] != 0)), "group sample");
    }
    crate::table::rows_at(rows, winners).map(|row: [TermCell; 1]| row[0])
}

unconstrained fn least<let A: u32, let R: u32>(
    rows: [[TermCell; 1]; A], taken: [bool; A], slot: [u32; A],
) -> [u16; R] {
    let mut at = [A as u16; R];
    for i in 0..A { if taken[i] {
        let g = slot[i];
        let first = at[g] == A as u16;
        if first | crate::table::row_less(rows[i], rows[if first { i } else { at[g] as u32 }]) { at[g] = i as u16; }
    } }
    at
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
    let id = |n: Field| named(n);
    let none = crate::table::unbound();
    let input = Table {
        rows: [[id(1), none], [id(1), none], [id(1), id(7)], [id(1), id(7)], [id(2), id(7)], [none; 2]], len: 5,
    };
    let groups: Groups<6, 2> = Groups::new([0, 0, 0, 0, 1, 2], 5);
    let distinct = members(input, groups, Aggregate { kind: 1, column: 1, distinct: true });
    assert_eq(distinct.selected, [true, false, true, false, true, false]);
    assert_eq(distinct.errors, [true, true, false, false, false, true]);
    let all = members(input, groups, Aggregate { kind: 1, column: 1, distinct: false });
    assert_eq(all.selected, [true, true, true, true, true, false]);
}

// Two input groups, with keys 1 and 2, against the given output keys.
fn grouped(keys: [Field; 3], len: u32) {
    let id = |n: Field| named(n);
    let input = Table { rows: [[id(1)], [id(1)], [id(2)], [id(0)]], len: 3 };
    let groups = partitions(input, Table { rows: [[id(keys[0])], [id(keys[1])], [id(keys[2])]], len }, [0]);
    assert_eq(groups.slot, [0, 0, 1, 0]);
}
#[test]
fn each_key_has_one_group() { grouped([1, 2, 0], 2); }
#[test(should_fail_with="duplicate group")]
fn a_repeated_group_is_refused() { grouped([1, 2, 2], 3); }
#[test(should_fail_with="unknown group")]
fn an_invented_group_is_refused() { grouped([1, 2, 3], 3); }
#[test(should_fail_with="missing group")]
fn an_omitted_group_is_refused() { grouped([1, 0, 0], 1); }

fn named(n: Field) -> TermCell {
    let mut c = crate::table::unbound();
    if n != 0 {
        c.bound = true;
        c.kind = 1;
        c.enc = n;
    }
    c
}

// Keys 5, 5, 7 and 9 in an input of A rows, and a group for each of them.
fn placed<let A: u32, let R: u32>(at: [u16; 5], first: [u16; 4], key: Field) -> Groups<A, R> {
    let mut input: Table<A, 1> = crate::table::empty();
    let mut out: Table<R, 1> = crate::table::empty();
    let keys = [5, 5, 7, 9];
    for i in 0..4 { input.rows[i][0] = named(keys[i]); }
    for r in 0..3 { out.rows[r][0] = named(keys[r + 1]); }
    // The metadata of an equal term is that of its first row.
    input.rows[1][0].key = 4;
    out.rows[0][0].key = key;
    input.len = 4;
    out.len = 3;
    let mut places = [R as u16; A];
    let mut firsts = [A as u16; R];
    for i in 0..5 { if i < A { places[i] = if at[i] == 99 { R as u16 } else { at[i] }; } }
    for r in 0..4 { firsts[r] = if first[r] == 99 { A as u16 } else { first[r] }; }
    partitions_at(input, out, [0], places, firsts)
}

#[test]
fn a_group_is_found_by_position_in_small_and_large_tables() {
    let small: Groups<4, 4> = placed([0, 0, 1, 2, 99], [0, 2, 3, 99], 0);
    assert_eq(small.slot, [0, 0, 1, 2]);
    let large: Groups<16, 8> = placed([0, 0, 1, 2, 99], [0, 2, 3, 99], 0);
    for i in 0..16 { assert_eq(large.slot[i], [0, 0, 1, 2, 0][if i < 4 { i } else { 4 }]); }
}
#[test(should_fail_with="missing group")]
fn a_row_in_a_group_of_another_key_is_refused() { let _: Groups<16, 8> = placed([0, 0, 2, 1, 99], [0, 3, 2, 99], 0); }
#[test(should_fail_with="missing group")]
fn a_row_without_a_group_is_refused() { let _: Groups<16, 8> = placed([0, 99, 1, 2, 99], [0, 2, 3, 99], 0); }
#[test(should_fail_with="missing group")]
fn padding_in_a_group_is_refused() { let _: Groups<16, 8> = placed([0, 0, 1, 2, 2], [0, 2, 3, 99], 0); }
#[test(should_fail_with="missing group")]
fn a_small_table_refuses_a_row_without_a_group() { let _: Groups<4, 4> = placed([0, 77, 1, 2, 99], [0, 2, 3, 99], 0); }
#[test(should_fail_with="unknown group")]
fn a_member_of_another_group_is_refused() { let _: Groups<16, 8> = placed([0, 0, 1, 2, 99], [0, 3, 3, 99], 0); }
#[test(should_fail_with="unknown group")]
fn a_group_without_a_member_is_refused() { let _: Groups<16, 8> = placed([0, 0, 1, 2, 99], [0, 99, 3, 99], 0); }
#[test(should_fail)]
fn a_later_member_is_not_the_first() { let _: Groups<16, 8> = placed([0, 0, 1, 2, 99], [1, 2, 3, 99], 4); }
#[test(should_fail_with="group payload")]
fn a_group_shows_the_cells_of_its_first_member() { let _: Groups<16, 8> = placed([0, 0, 1, 2, 99], [0, 2, 3, 99], 4); }

// Rows 0 to 4 are in the groups 0, 1, 0, 1 and 2, and the last merit is zero.
fn winning<let R: u32>(at: [u16; 4]) -> [Field; R] {
    let groups: Groups<6, R> = Groups::new([0, 1, 0, 1, 2, R as u16], 5);
    let mut places = [6; R];
    for r in 0..4 { places[r] = at[r]; }
    let merits = [3, 9, 8, 1, 0, 0];
    let hinted = groups.winners(merits).read([10, 11, 12, 13, 14, 15]);
    assert_eq([hinted[0], hinted[1], hinted[2], hinted[3]], [12, 11, 0, 0]);
    groups.winners_at(merits, places).read([10, 11, 12, 13, 14, 15])
}
#[test]
fn each_group_has_the_row_with_the_largest_merit() {
    let small: [Field; 4] = winning([2, 1, 6, 6]);
    assert_eq(small, [12, 11, 0, 0]);
    let large: [Field; 8] = winning([2, 1, 6, 6]);
    assert_eq(large, [12, 11, 0, 0, 0, 0, 0, 0]);
}
#[test(should_fail)]
fn a_row_with_a_smaller_merit_does_not_win() { let _: [Field; 8] = winning([0, 1, 6, 6]); }
#[test(should_fail_with="group member")]
fn a_winner_of_another_group_is_refused() { let _: [Field; 8] = winning([1, 1, 6, 6]); }
#[test(should_fail)]
fn a_group_with_a_merit_has_a_winner() { let _: [Field; 8] = winning([6, 1, 6, 6]); }
#[test(should_fail_with="group member")]
fn a_row_without_a_merit_does_not_win() { let _: [Field; 8] = winning([2, 1, 4, 6]); }
#[test(should_fail_with="group member")]
fn a_small_table_refuses_a_winner_outside_the_input() { let _: [Field; 4] = winning([2, 1, 7, 6]); }

// The groups 0, 1 and 2 hold 8, 5, 5 and nothing, 6 and 4, and nothing.
fn sampled(at: [u16; 3]) -> [Field; 3] {
    let terms = [8, 5, 0, 6, 5, 4, 0, 3].map(|n: Field| named(n));
    let groups: Groups<8, 3> = Groups::new([0, 0, 0, 1, 0, 1, 2, 3], 7);
    let mut rows = terms.map(|c: TermCell| [c]);
    // Equal terms can differ here, to tell their rows apart.
    rows[4][0].key = 1;
    let mut taken = [true; 8];
    for i in [2, 6, 7] { taken[i] = false; }
    let hinted = samples(Table { rows, len: 7 }, groups, Members { selected: [true, true, true, true, true, true, true, false], errors: [false; 8] },
        Aggregate { kind: 6, column: 0, distinct: false });
    assert_eq(hinted.map(|c: TermCell| c.enc + 100 * c.key), [5, 4, 0]);
    samples_at(rows, taken, groups, at).map(|c: TermCell| c.enc + 100 * c.key)
}
#[test]
fn a_sample_is_the_first_least_term_of_its_group() { assert_eq(sampled([1, 5, 8]), [5, 4, 0]); }
#[test(should_fail_with="group sample")]
fn a_later_equal_term_is_no_sample() { let _ = sampled([4, 5, 8]); }
#[test(should_fail_with="group sample")]
fn a_larger_term_is_no_sample() { let _ = sampled([0, 5, 8]); }
#[test(should_fail_with="group sample")]
fn a_group_with_a_term_has_a_sample() { let _ = sampled([8, 5, 8]); }
#[test(should_fail_with="group member")]
fn a_term_of_another_group_is_no_sample() { let _ = sampled([5, 5, 8]); }
#[test(should_fail_with="group member")]
fn an_unbound_row_is_no_sample() { let _ = sampled([1, 5, 6]); }
