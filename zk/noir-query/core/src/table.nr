//! Bounded, canonically ordered tables for the research query method.
//! Cells enter the proof path through the authenticated suite adapter.

pub struct TermCell {
    pub bound: bool,
    pub kind: u8,
    pub enc: Field,
    pub key_class: u8,
    pub key: Field,
    pub dt: Field,
    pub lang: Field,
    pub scope: u32,
}

pub fn unbound() -> TermCell {
    TermCell { bound: false, kind: 0, enc: 0, key_class: 0, key: 0, dt: 0, lang: 0, scope: 0 }
}

pub fn same_term(a: TermCell, b: TermCell) -> bool {
    (a.bound == b.bound) & (!a.bound | ((a.kind == b.kind) & (a.enc == b.enc) & (a.scope == b.scope)))
}

pub fn equal_cell(a: TermCell, b: TermCell) -> bool {
    (a.bound == b.bound) & (a.kind == b.kind) & (a.enc == b.enc)
        & (a.key_class == b.key_class) & (a.key == b.key)
        & (a.dt == b.dt) & (a.lang == b.lang) & (a.scope == b.scope)
}

pub fn metadata_fields(cell:TermCell) -> [Field;4] {
    [cell.key_class as Field,cell.key,cell.dt,cell.lang]
}

pub fn check_cell(cell: TermCell) {
    let unused = 1 - cell.bound as Field;
    for field in packed(cell) { assert(unused * field == 0, "unbound padding"); }
    // The kind is 1, 2 or 3, or zero in an unbound cell.
    let kind = cell.kind as Field;
    let low = (kind - 1) * (kind - 2);
    assert(low * (kind - 3) == 0 - 6 * unused, "term kind");
    assert((kind - 2) * cell.scope as Field == 0, "term scope");
}

pub struct Table<let R: u32, let V: u32> {
    pub rows: [[TermCell; V]; R],
    pub len: u32,
}

pub fn empty<let R: u32, let V: u32>() -> Table<R, V> {
    Table { rows: [[unbound(); V]; R], len: 0 }
}

pub fn equal_row<let V: u32>(a: [TermCell; V], b: [TermCell; V]) -> bool {
    let mut same = true;
    for v in 0..V { same = same & equal_cell(a[v], b[v]); }
    same
}

pub fn same_row<let V: u32>(a: [TermCell; V], b: [TermCell; V]) -> bool {
    let mut same = true;
    for v in 0..V { same = same & same_term(a[v], b[v]); }
    same
}

pub fn row_less<let V: u32>(a: [TermCell; V], b: [TermCell; V]) -> bool {
    // The first column that differs decides. Without one, the last column does.
    let mut x = order_fields(a[V - 1]);
    let mut y = order_fields(b[V - 1]);
    for i in 1..V {
        let v = V - 1 - i;
        if !same_term(a[v], b[v]) { x = order_fields(a[v]); y = order_fields(b[v]); }
    }
    (!x.bound & y.bound)
        | (x.bound & y.bound & (crate::term::field_lt(x.enc, y.enc)
            | ((x.enc == y.enc) & crate::term::bounded_lt::<40>(x.tie, y.tie))))
}
// Terms of one encoding are ordered by kind and then by credential scope.
struct OrderFields { bound: bool, enc: Field, tie: Field }
fn order_fields(c: TermCell) -> OrderFields {
    OrderFields { bound: c.bound, enc: c.enc, tie: c.kind as Field * 0x100000000 + c.scope as Field }
}

pub(crate) fn check_storage<let R:u32,let V:u32>(table:Table<R,V>) {
    assert(table.len<=R,"table capacity");
    for i in 0..R {for v in 0..V {
        check_cell(table.rows[i][v]);
        assert((i<table.len)|!table.rows[i][v].bound,"table padding");
    }}
}

/// The rows of a table are in the order of their terms. Equal rows are neighbours.
pub fn check_table<let R: u32, let V: u32>(table: Table<R, V>) {
    check_storage(table);
    // Safety: this only names what is wrong. It proves nothing.
    let live = unsafe { ordered(table) };
    check_rows(table, live, false);
}

/// The same for a table with checked storage. `live` comes from `ordered`. With
/// `distinct` no two rows are equal.
pub(crate) fn check_rows<let R: u32, let V: u32>(table: Table<R, V>, live: [Field; R], distinct: bool) {
    for i in 0..R { assert(live[i] == (i < table.len) as Field, "table order"); }
    // Rows without columns are equal.
    if V > 0 {
        crate::ascent::assert_keys_rise(table.rows.map(|row: [TermCell; V]| row.map(identity)), live, [true; V], distinct);
    } else if distinct { assert(table.len <= 1, "equal rows"); }
}

pub(crate) unconstrained fn ordered<let R: u32, let V: u32>(table: Table<R, V>) -> [Field; R] {
    let mut live = [0; R];
    for i in 0..R { if i < table.len {
        live[i] = 1;
        if (i > 0) & (V > 0) { assert(!row_less(table.rows[i], table.rows[i - 1]), "table order"); }
    } }
    live
}

pub(crate) unconstrained fn repeats<let R: u32, let V: u32>(table: Table<R, V>) -> bool {
    let mut found = false;
    for i in 1..R { if i < table.len { found = found | same_row(table.rows[i], table.rows[i - 1]); } }
    found
}

/// A cell in five fields. The types of the small ones bound them, so that
/// their sum determines each of them.
pub(crate) fn packed(cell: TermCell) -> [Field; 5] {
    [
        cell.bound as Field + cell.kind as Field * 0x2 + cell.key_class as Field * 0x200
            + cell.scope as Field * 0x20000,
        cell.enc, cell.key, cell.dt, cell.lang,
    ]
}

/// What same_term compares, in two fields.
pub(crate) fn identity(cell: TermCell) -> [Field; 2] {
    [cell.enc, cell.bound as Field * 0x10000000000 + cell.kind as Field * 0x100000000 + cell.scope as Field]
}

/// For each output row the position of an input row, or A for none.
/// A small table compares every position. A larger one is a memory with an
/// empty entry at its end, so that its cost grows with A + R and not with A * R.
pub(crate) struct Positions<let A: u32, let R: u32> {
    at: [u16; R],
    hits: [[bool; A]; R],
}
pub(crate) fn small<let A: u32, let R: u32>() -> bool { A * R <= 3 * (A + R) }

pub(crate) fn positions<let A: u32, let R: u32>(at: [u16; R]) -> Positions<A, R> {
    std::static_assert(A < 0x4000, "table positions");
    let mut hits = [[false; A]; R];
    if small::<A, R>() {
        for r in 0..R { for i in 0..A { hits[r][i] = at[r] == i as u16; } }
    }
    Positions { at, hits }
}

impl<let A: u32, let R: u32> Positions<A, R> {
    pub(crate) fn at(self, r: u32) -> u32 { self.at[r] as u32 }
    pub(crate) fn read(self, values: [Field; A]) -> [Field; R] {
        let mut result = [0; R];
        if small::<A, R>() {
            for r in 0..R { for i in 0..A { result[r] += self.hits[r][i] as Field * values[i]; } }
        } else {
            let mut memory = [0; A + 1];
            for i in 0..A { memory[i] = values[i]; }
            for r in 0..R { result[r] = memory[self.at[r] as u32]; }
        }
        result
    }
}

// The rows at the given positions, as the output lists them. Every live
// output row reads a taken input row, and no other output row does.
fn assert_rows_at<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], taken: [Field; A], out: Table<R, V>, at: Positions<A, R>,
) {
    let live = at.read(taken);
    for r in 0..R { assert(live[r] == (r < out.len) as Field, "canonical permutation"); }
    // Storage checks leave empty cells after the last live row.
    assert_payload(rows, out.rows, at);
}

fn assert_payload<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], out: [[TermCell; V]; R], at: Positions<A, R>,
) {
    for v in 0..V {
        let mut columns = [[0; A]; 5];
        for i in 0..A {
            let cell = packed(rows[i][v]);
            for f in 0..5 { columns[f][i] = cell[f]; }
        }
        for f in 0..5 {
            let read = at.read(columns[f]);
            for r in 0..R { assert(read[r] == packed(out[r][v])[f], "canonical payload"); }
        }
    }
}

/// The rows at the given positions, and an unbound one for none.
pub(crate) fn rows_at<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], at: Positions<A, R>,
) -> [[TermCell; V]; R] {
    // Safety: the packed cells determine the cells.
    let out = unsafe { gather(rows, at.at) };
    assert_payload(rows, out, at);
    out
}

unconstrained fn gather<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], at: [u16; R],
) -> [[TermCell; V]; R] {
    at.map(|i: u16| if i as u32 < A { rows[i as u32] } else { [unbound(); V] })
}

/// Two tables with checked storage hold the same rows. A row can occur more
/// than once on either side.
pub(crate) fn assert_same_set<let A: u32, let R: u32, let V: u32>(input: Table<A, V>, out: Table<R, V>) {
    // Safety: are_shown accepts only positions of equal rows.
    let at = unsafe { shown(input, out) };
    // Safety: are_shown accepts only positions of equal rows.
    let source = unsafe { shown(out, input) };
    assert(are_shown(input, out, at), "released set missing binding");
    assert(are_shown(out, input, source), "released set extra binding");
}

// Whether every row of `rows` reads its equal among the rows of `other`.
fn are_shown<let A: u32, let R: u32, let V: u32>(rows: Table<A, V>, other: Table<R, V>, at: [u16; A]) -> bool {
    let at: Positions<R, A> = positions(at);
    let mut live = [0; R];
    for r in 0..R { live[r] = (r < other.len) as Field; }
    let found = at.read(live);
    let mut all = true;
    for i in 0..A { all = all & ((i >= rows.len) | (found[i] == 1)); }
    for v in 0..V { for f in 0..5 {
        let read = at.read(other.rows.map(|row: [TermCell; V]| packed(row[v])[f]));
        for i in 0..A { all = all & ((i >= rows.len) | (read[i] == packed(rows.rows[i][v])[f])); }
    } }
    all
}

// The place of each row in the other table, or none.
unconstrained fn shown<let A: u32, let R: u32, let V: u32>(rows: Table<A, V>, other: Table<R, V>) -> [u16; A] {
    let mut at = [R as u16; A];
    for i in 0..A { if i < rows.len {
        for r in 0..R { if (r < other.len) & equal_row(rows.rows[i], other.rows[r]) { at[i] = r as u16; } }
    } }
    at
}

// Refuse unless a < b for two positions, where required.
fn assert_rising(a: u16, b: u16, required: bool) {
    // The difference of two 16-bit numbers cannot wrap back into this range.
    ((b as Field - a as Field - 1) * required as Field).assert_max_bit_size::<14>();
}

/// The taken rows in canonical order, with every duplicate and the complete
/// payload. Equal bindings keep the order of the input.
///
/// The positions are a witness. The output is sorted, so equal rows are
/// neighbours, whose positions rise. Rows with different bindings have
/// different positions. So no taken row is used twice, and the equal counts
/// leave none out.
pub fn assert_sorted<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], take: [bool; A], out: Table<R, V>,
) {
    check_table(out);
    // Safety: assert_sorted_at accepts exactly the positions described above.
    let at = unsafe { sorted_positions(rows, take, out) };
    assert_sorted_at(rows, take, out, at);
}

fn taken<let A: u32>(take: [bool; A], len: u32, capacity: u32) -> [Field; A] {
    let mut count: u32 = 0;
    let mut result = [0; A];
    for i in 0..A { result[i] = take[i] as Field; count += take[i] as u32; }
    assert(count <= capacity, "operator capacity");
    assert(count == len, "operator length");
    result
}

pub(crate) fn assert_sorted_at<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], take: [bool; A], out: Table<R, V>, at: [u16; R],
) {
    let taken = taken(take, out.len, R);
    assert_rows_at(rows, taken, out, positions(at));
    for r in 1..R {
        assert_rising(at[r - 1], at[r], (r < out.len) & same_row(out.rows[r - 1], out.rows[r]));
    }
}

// The assertions here only name what is wrong. They prove nothing.
unconstrained fn sorted_positions<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], take: [bool; A], out: Table<R, V>,
) -> [u16; R] {
    let _ = taken(take, out.len, R);
    let mut at = [A as u16; R];
    let mut used = [false; A];
    for r in 0..R { if r < out.len {
        for i in 0..A {
            if (at[r] == A as u16) & take[i] & !used[i] & same_row(rows[i], out.rows[r]) {
                at[r] = i as u16;
                used[i] = true;
                assert(equal_row(rows[i], out.rows[r]), "canonical payload");
            }
        }
        assert(at[r] != A as u16, "canonical permutation");
    } }
    at
}

/// Verify a stable canonical permutation without constructing a sorted table.
pub fn assert_canonicalized<let A:u32,let R:u32,let V:u32>(input:Table<A,V>,out:Table<R,V>) {
    check_storage(input);
    let mut take = [false; A];
    for i in 0..A { take[i] = i < input.len; }
    assert_sorted(input.rows, take, out);
}

/// Verify an unchanged row order, including complete cell payloads and padding.
pub fn assert_ordered<let A:u32,let R:u32,let V:u32>(input:Table<A,V>,out:Table<R,V>) {
    check_storage(input);check_table(out);
    assert(input.len<=R,"operator capacity");
    assert(input.len==out.len,"operator length");
    for i in 0..A {if i<R {
        assert(same_row(input.rows[i],out.rows[i]),"canonical permutation");
        for v in 0..V {assert(metadata_fields(input.rows[i][v])==metadata_fields(out.rows[i][v]),"canonical payload");}
    }}
}

/// Verify the complete stable subsequence chosen by the supplied row predicates.
pub fn assert_selection<let A: u32, let R: u32, let V: u32>(
    input: Table<A, V>, selected: [bool; A], out: Table<R, V>,
) {
    check_table(input);
    check_table(out);
    let mut take = [false; A];
    for i in 0..A { take[i] = (i < input.len) & selected[i]; }
    assert_subsequence(input.rows, take, out);
}

/// The taken rows in the order of the input. `out` has checked storage.
///
/// The positions of the output rows rise, so no row is used twice, and the
/// equal counts leave none out.
pub fn assert_subsequence<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], take: [bool; A], out: Table<R, V>,
) {
    if small::<A, R>() {
        // Compute each destination. This costs less than checking a position.
        let taken = taken(take, out.len, R);
        let mut fields = [[[0; 5]; V]; R];
        let mut count = 0;
        for i in 0..A {
            for r in 0..R { if r <= i {
                let hit = taken[i] * (count == r as Field) as Field;
                for v in 0..V {
                    let cell = packed(rows[i][v]);
                    for f in 0..5 { fields[r][v][f] += hit * cell[f]; }
                }
            } }
            count += taken[i];
        }
        for r in 0..R { for v in 0..V {
            assert(fields[r][v] == packed(out.rows[r][v]), "operator rows");
        } }
    } else {
        // Safety: assert_subsequence_at accepts exactly the rising positions.
        let at = unsafe { subsequence_positions(rows, take, out) };
        assert_subsequence_at(rows, take, out, at);
    }
}

pub(crate) fn assert_subsequence_at<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], take: [bool; A], out: Table<R, V>, at: [u16; R],
) {
    let taken = taken(take, out.len, R);
    assert_rows_at(rows, taken, out, positions(at));
    for r in 1..R { assert_rising(at[r - 1], at[r], r < out.len); }
}

// The assertions here only name what is wrong. They prove nothing.
unconstrained fn subsequence_positions<let A: u32, let R: u32, let V: u32>(
    rows: [[TermCell; V]; A], take: [bool; A], out: Table<R, V>,
) -> [u16; R] {
    let _ = taken(take, out.len, R);
    let mut at = [A as u16; R];
    let mut count = 0_u32;
    for i in 0..A { if take[i] {
        at[count] = i as u16;
        assert(equal_row(rows[i], out.rows[count]), "operator rows");
        count += 1;
    } }
    at
}

pub fn append<let R: u32, let V: u32>(mut table: Table<R, V>, row: [TermCell; V], active: bool) -> Table<R, V> {
    assert(!active | (table.len < R), "operator capacity");
    for i in 0..R { if active & (table.len == i) { table.rows[i] = row; } }
    table.len = table.len + active as u32;
    table
}

struct SortRow<let V: u32> { row: [TermCell; V], active: bool, ordinal: u32 }

fn exchange<let V: u32>(a: SortRow<V>, b: SortRow<V>) -> (SortRow<V>, SortRow<V>) {
    let less = (b.active & !a.active) | (a.active & b.active &
        (row_less(b.row, a.row) | (same_row(b.row, a.row) & (b.ordinal < a.ordinal))));
    (if less { b } else { a }, if less { a } else { b })
}

pub fn canonicalize<let R: u32, let V: u32>(mut table: Table<R, V>) -> Table<R, V> {
    if R == 4 {
        let mut rows = [[unbound(); V]; 4];
        // Index the generic input only within its own bound.
        for i in 0..R { rows[i] = table.rows[i]; }
        let a = SortRow { row: rows[0], active: 0 < table.len, ordinal: 0 };
        let b = SortRow { row: rows[1], active: 1 < table.len, ordinal: 1 };
        let c = SortRow { row: rows[2], active: 2 < table.len, ordinal: 2 };
        let d = SortRow { row: rows[3], active: 3 < table.len, ordinal: 3 };
        let (a, b) = exchange(a, b); let (c, d) = exchange(c, d);
        let (a, c) = exchange(a, c); let (b, d) = exchange(b, d);
        let (b, c) = exchange(b, c);
        rows = [a.row, b.row, c.row, d.row];
        for i in 0..R { table.rows[i] = rows[i]; }
    } else if (R == 8) | (R == 16) | (R == 32) | (R == 64) {
        let mut wires = [SortRow {row:[unbound();V],active:false,ordinal:0};R];
        for i in 0..R {
            wires[i] = SortRow {row:table.rows[i],active:i < table.len,ordinal:i};
        }
        // Bitonic stages compare a total key including the original ordinal.
        // Reversing intermediate runs therefore preserves stable final order.
        for stage in 0..6 {
            let width = 1u32 << (stage + 1);
            if width <= R {
                for pass in 0..6 {
                    if pass <= stage {
                        let stride = width >> (pass + 1);
                        for i in 0..R {
                            let partner = i ^ stride;
                            if i < partner {
                                let (low, high) = exchange(wires[i],wires[partner]);
                                let ascending = (i & width) == 0;
                                wires[i] = if ascending {low} else {high};
                                wires[partner] = if ascending {high} else {low};
                            }
                        }
                    }
                }
            }
        }
        for i in 0..R {table.rows[i] = wires[i].row;}
    } else {
        for _ in 0..R {
            for i in 0..R - 1 {
                if (i + 1 < table.len) & row_less(table.rows[i + 1], table.rows[i]) {
                    let row = table.rows[i];
                    table.rows[i] = table.rows[i + 1];
                    table.rows[i + 1] = row;
                }
            }
        }
    }
    table
}

pub fn assert_table<let R: u32, let V: u32>(expected: Table<R, V>, out: Table<R, V>) {
    check_table(out);
    assert(expected.len == out.len, "operator length");
    for i in 0..R { assert(equal_row(expected.rows[i], out.rows[i]), "operator rows"); }
}

/// Validate supplied operator-fixture cells. Authentication is a separate entry point.
pub fn check_credential_cells<let N: u32>(quads: [[TermCell; 4]; N], len: u32, credential_index: u32) {
    assert(len <= N, "credential capacity");
    for i in 0..N {
        for p in 0..4 {
            check_cell(quads[i][p]);
            assert((i < len) | equal_cell(quads[i][p], unbound()), "credential padding");
        }
        if i < len {
            assert(quads[i][0].bound & quads[i][1].bound & quads[i][2].bound, "triple bound");
            assert((quads[i][0].kind != 3) & (quads[i][1].kind == 1), "triple positions");
            assert(!quads[i][3].bound, "credential named graph not yet supported");
            for p in 0..3 {
                assert((quads[i][p].kind != 2) | (quads[i][p].scope == credential_index + 1), "credential blank-node scope");
            }
        }
    }
}
