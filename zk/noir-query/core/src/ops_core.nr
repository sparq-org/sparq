//! Exact core table relations. Each expected row is constructed inside the gadget.

use crate::table::{
    Positions, Table, TermCell, append, assert_table, check_credential_cells, check_table, empty, identity, packed,
    positions, same_row, same_term, unbound,
};

pub struct Dataset<let D: u32> {
    pub rows: [[TermCell; 3]; D],
    pub active: [bool; D],
    pub graphs: [TermCell; D],
}

/// Retain active rows carrying a named graph, including verified-issuer assertions.
pub fn named_view<let D: u32>(dataset: Dataset<D>) -> Dataset<D> {
    let mut result = dataset;
    for i in 0..D {
        result.active[i] = dataset.active[i] & dataset.graphs[i].bound;
    }
    result
}

/// Supplied-cell assembly for isolated operator fixtures.
pub fn open_dataset<let C: u32, let N: u32, let D: u32>(
    credentials: [[[TermCell; 4]; N]; C], counts: [u32; C], credential_count: u32,
    bounds: [u32; 3],
) -> Dataset<D> {
    std::static_assert(D == C * N, "dataset capacity shape");
    assert((bounds[0] > 0) & (bounds[0] <= C), "credential request bound");
    assert((bounds[1] > 0) & (bounds[1] <= N), "quad request bound");
    assert(credential_count <= bounds[0], "credential count");
    let mut dataset = Dataset {rows: [[unbound(); 3]; D], active: [false; D], graphs: [unbound();D]};
    for c in 0..C {
        assert(counts[c] <= bounds[1], "quad count");
        assert((c < credential_count) | (counts[c] == 0), "credential padding count");
        check_credential_cells(credentials[c], counts[c], c);
        for n in 0..N {
            dataset.rows[c * N + n] = [credentials[c][n][0], credentials[c][n][1], credentials[c][n][2]];
            dataset.active[c * N + n] = n < counts[c];
        }
    }
    dataset
}

pub fn check_bound<let R: u32, let V: u32>(table: Table<R, V>, bound: u32) {
    assert((bound > 0) & (bound <= R), "row request bound");
    assert(table.len <= bound, "row request capacity");
}

pub fn check_parameters<let P: u32>(parameters: [TermCell; P], used: u32) {
    assert(used <= P, "parameter shape");
    for p in 0..P {
        crate::table::check_cell(parameters[p]);
        if p < used {
            assert(parameters[p].bound & (parameters[p].scope == 0), "public constant");
        } else {
            assert(crate::table::equal_cell(parameters[p], unbound()), "parameter padding");
        }
    }
}

pub fn check_indices<let I: u32>(indices: [u32; I], used: u32) {
    assert(used <= I, "index shape");
    for i in 0..I { assert((i < used) | (indices[i] == 0), "index padding"); }
}

pub fn unit<let R: u32, let V: u32>(out: Table<R, V>) {
    assert_table(append(empty(), [unbound(); V], true), out);
}

pub fn values<let P: u32, let R: u32, let V: u32>(cells: [[TermCell; V]; P], out: Table<R, V>) {
    crate::table::assert_sorted(cells, [true; P], out);
}

/// Pattern slots are column indices, with V denoting a public constant.
pub fn scan<let D: u32, let R: u32, let V: u32>(
    dataset: [[TermCell; 3]; D], active: [bool; D],
    slots: [u32; 3], constants: [TermCell; 3], out: Table<R, V>,
    target: [u32; D], source: [u32; R],
) {
    let mut matched = [false; D];
    let mut projected = [[unbound(); V]; D];
    for i in 0..D {
        let (matches,row)=scan_row::<V>(dataset[i],active[i],slots,constants);
        matched[i] = matches;
        projected[i] = row;
    }
    collect(matched, projected, out, target, source);
}

// The table holds each distinct matching row once, in order, with the payload
// of its first position. target and source are witnesses. Distinct output
// rows leave one valid target per match, so a source that is itself a match
// and precedes every other match of its row is the first one.
pub(crate) fn collect<let D: u32, let R: u32, let V: u32>(
    matched: [bool; D], projected: [[TermCell; V]; D], out: Table<R, V>,
    target: [u32; D], source: [u32; R],
) {
    crate::table::check_storage(out);
    // Safety: this only names what is wrong. It proves nothing.
    let rows = unsafe { distinct_rows(out) };
    collected(matched, projected, out, rows, target, source);
}

// `out` has checked storage.
pub(crate) fn collected<let D: u32, let R: u32, let V: u32>(
    matched: [bool; D], projected: [[TermCell; V]; D], out: Table<R, V>, rows: [Field; R],
    target: [u32; D], source: [u32; R],
) {
    crate::table::check_rows(out, rows, true);
    let matches = matched.map(|m: bool| m as Field);
    let mut live = [0; R];
    for r in 0..R { live[r] = (r < out.len) as Field; }
    // Memory reads replace a comparison of every position with every row.
    let targets: Positions<R, D> = chosen(matches, target);
    let sources: Positions<D, R> = chosen(live, source);
    let shown = targets.read(live);
    for i in 0..D { assert(shown[i] == matches[i], "scan completeness or capacity"); }
    let found = sources.read(matches);
    for r in 0..R { assert(found[r] == live[r], "scan extra binding"); }
    for v in 0..V {
        for f in 0..2 {
            let expected = targets.read(out.rows.map(|row: [TermCell; V]| identity(row[v])[f]));
            for i in 0..D {
                assert(expected[i] == matches[i] * identity(projected[i][v])[f], "scan completeness or capacity");
            }
        }
        for f in 0..5 {
            let cells = sources.read(projected.map(|row: [TermCell; V]| packed(row[v])[f]));
            for r in 0..R { assert(cells[r] == packed(out.rows[r][v])[f], "scan first payload"); }
        }
    }
    // No match is before the source of its row. A difference below zero wraps out of the range.
    let first = targets.read(source.map(|i: u32| i as Field));
    for i in 0..D {
        // Safety: this only names what is wrong. It proves nothing.
        let gap = unsafe { distance(matched[i], first[i], i as Field) };
        assert(gap == matches[i] * (i as Field - first[i]), "scan first payload");
        gap.assert_max_bit_size::<14>();
    }
}

unconstrained fn distinct_rows<let R: u32, let V: u32>(out: Table<R, V>) -> [Field; R] {
    assert(!crate::table::repeats(out), "scan distinct bindings");
    crate::table::ordered(out)
}

unconstrained fn distance(required: bool, a: Field, b: Field) -> Field {
    assert(!required | !b.lt(a), "scan first payload");
    if required { b - a } else { 0 }
}

// The given positions where `used` is one, and none elsewhere.
fn chosen<let A: u32, let R: u32>(used: [Field; R], given: [u32; R]) -> Positions<A, R> {
    // Safety: the loop gives every position its only possible value.
    let at = unsafe { used_positions::<A, R>(used, given) };
    for r in 0..R { assert(at[r] as Field == used[r] * (given[r] as Field - A as Field) + A as Field, "scan position"); }
    positions(at)
}

unconstrained fn used_positions<let A: u32, let R: u32>(used: [Field; R], given: [u32; R]) -> [u16; R] {
    let mut at = [A as u16; R];
    for r in 0..R { if used[r] == 1 { at[r] = given[r] as u16; } }
    at
}

fn scan_row<let V:u32>(triple:[TermCell;3],active:bool,slots:[u32;3],constants:[TermCell;3])->(bool,[TermCell;V]) {
    let mut matches=active;
    let mut row=[unbound();V];
    for p in 0..3 {
        assert(slots[p]<=V,"scan column");
        if slots[p]==V {matches=matches&same_term(triple[p],constants[p]);}
        for v in 0..V {if slots[p]==v {
            let (compatible, cell) = bind_scan_cell(row[v], triple[p]);
            matches = matches & compatible;
            row[v] = cell;
        }}
    }
    (matches,row)
}

// SCAN keeps the first position's payload and matches later positions by term identity.
pub(crate) fn bind_scan_cell(first: TermCell, next: TermCell) -> (bool, TermCell) {
    (!first.bound | same_term(first, next), if first.bound { first } else { next })
}

pub struct Boolean { pub value: bool, pub is_error: bool }

pub fn filter<let A: u32, let R: u32, let V: u32>(
    input: Table<A, V>, predicates: [Boolean; A], out: Table<R, V>,
) {
    let mut selected=[false;A];
    for i in 0..A {selected[i]=predicates[i].value&!predicates[i].is_error;}
    crate::table::assert_selection(input,selected,out);
}

pub fn project<let A: u32, let R: u32, let VA: u32, let V: u32>(
    input: Table<A, VA>, columns: [u32; V], out: Table<R, V>,
) {
    check_table(input);
    let mut expected=empty::<A,V>();expected.len=input.len;
    for i in 0..A {
        let mut row=[unbound();V];
        for v in 0..V {
            assert(columns[v]<=VA,"project column");
            for c in 0..VA {if c==columns[v] {row[v]=input.rows[i][c];}}
        }
        expected.rows[i]=row;
    }
    let mut prefix=true;
    for v in 0..V {prefix=prefix&(columns[v]==v);}
    // A leading-column projection preserves the input's canonical row order.
    if prefix {crate::table::assert_ordered(expected,out);}
    else {crate::table::assert_canonicalized(expected,out);}
}

pub fn distinct<let A: u32, let R: u32, let V: u32>(input: Table<A, V>, out: Table<R, V>) {
    let mut first = [true; A];
    // Canonical input order places every equal binding in one contiguous run.
    for i in 1..A { first[i] = !same_row(input.rows[i], input.rows[i-1]); }
    crate::table::assert_selection(input, first, out);
}

pub fn slice<let A: u32, let R: u32, let V: u32>(input: Table<A, V>, offset: u32, has_limit: bool, limit: u32, out: Table<R, V>) {
    let mut within = [false; A];
    for i in 0..A {
        // Saturating subtraction avoids overflow for an offset past the input.
        let after_offset = if i >= offset { i - offset } else { 0 };
        within[i] = (i >= offset) & (!has_limit | (after_offset < limit));
    }
    crate::table::assert_selection(input, within, out);
}

pub fn ask<let R: u32, let V: u32>(input: Table<R, V>, result: bool) {
    check_table(input);
    assert(result == (input.len > 0), "ASK result");
}

/// Release the rows under the labels of the presentation. The verifier numbers
/// blank nodes by first appearance in the rows it presents, an order that the
/// table does not have. The labels are a witness: two cells hold one label
/// exactly if they hold one blank node.
fn relabel<let R: u32, let V: u32>(input: Table<R, V>, labels: [[u32; V]; R]) -> Table<R, V> {
    let mut released = input;
    let mut keys = [[[0; 2]; 1]; R * V];
    let mut blanks = [false; R * V];
    let mut names: [u32; R * V] = [0; R * V];
    for r in 0..R { for v in 0..V {
        let original = input.rows[r][v];
        let blank = (r < input.len) & original.bound & (original.kind == 2);
        keys[r * V + v] = [crate::table::identity(original)];
        blanks[r * V + v] = blank;
        names[r * V + v] = labels[r][v];
        if blank {
            released.rows[r][v] = TermCell {
                bound: true, kind: 2, enc: labels[r][v] as Field, key_class: 0, key: 0, dt: 0, lang: 0, scope: 0,
            };
        } else {
            released.rows[r][v].key_class = 0;
            released.rows[r][v].key = 0;
        }
    } }
    crate::classes::assert_labels(keys, blanks, names);
    released
}

pub fn select<let R: u32, let V: u32>(
    input: Table<R, V>, labels: [[u32; V]; R], result: Table<R, V>,
) {
    check_table(input);
    crate::table::assert_canonicalized(relabel(input, labels), result);
}

/// Preserve the entire proved sequence including order and duplicates.
/// The table is in presented order, so its own order numbers the blank nodes.
pub fn select_sequence<let R: u32, let V: u32>(input: Table<R, V>, result: Table<R, V>) {
    // Safety: released_sequence accepts one label for each blank node.
    let labels = unsafe { first_labels(input) };
    released_sequence(input, labels, result);
}

pub(crate) fn released_sequence<let R: u32, let V: u32>(
    input: Table<R, V>, labels: [[u32; V]; R], result: Table<R, V>,
) {
    crate::table::check_storage(input);
    assert_first_labels(input, labels);
    let released = relabel(input, labels);
    assert(released.len == result.len, "operator length");
    for i in 0..R {
        assert(crate::table::equal_row(released.rows[i], result.rows[i]), "canonical permutation");
    }
}

// The first blank node has label one. Each later one has the label of an
// earlier one or the next label. Relabelling checks that two nodes have one
// label exactly if they are equal, so a new node has the next label.
pub(crate) fn assert_first_labels<let R: u32, let V: u32>(input: Table<R, V>, labels: [[u32; V]; R]) {
    std::static_assert(R * V < 0x4000, "labels of a sequence");
    let mut last: Field = 0;
    for r in 0..R { for v in 0..V {
        let original = input.rows[r][v];
        let blank = (r < input.len) & original.bound & (original.kind == 2);
        let label = labels[r][v] as Field;
        last += (blank & (label == last + 1)) as Field;
        assert(!blank | (label != 0), "first blank label");
        (blank as Field * (last - label)).assert_max_bit_size::<14>();
    } }
}

unconstrained fn first_labels<let R: u32, let V: u32>(input: Table<R, V>) -> [[u32; V]; R] {
    let mut labels = [[0; V]; R];
    let mut count = 0;
    for r in 0..R { for v in 0..V {
        let original = input.rows[r][v];
        if (r < input.len) & original.bound & (original.kind == 2) {
            for i in 0..r * V + v {
                let (row, column) = (i / V, i % V);
                if (labels[r][v] == 0) & same_term(original, input.rows[row][column]) { labels[r][v] = labels[row][column]; }
            }
            if labels[r][v] == 0 {
                count += 1;
                labels[r][v] = count;
            }
        }
    } }
    labels
}

/// Terminal SELECT only. The verifier checks uniqueness after re-encoding.
pub fn released_set<let A: u32, let R: u32, let V: u32>(
    input: Table<A, V>, labels: [[u32; V]; A], out: Table<R, V>,
) {
    check_table(input);
    let released = relabel(input, labels);
    check_table(out);
    crate::table::assert_same_set(released, out);
}
