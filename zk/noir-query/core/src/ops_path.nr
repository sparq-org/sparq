//! Exact set-valued property paths over a bounded relation of single steps.
//!
//! Each term gets a small number, so that a pair of terms is one field. Every
//! pair names the step or the node that it starts from, or the step and the
//! earlier pair that it follows. That shows that no pair is invented. Every
//! step from a pair has to end at a pair, which shows that none is left out.

use crate::ascent::assert_keys_rise;
use crate::ops_closed_common::project_row;
use crate::ops_core::Dataset;
use crate::table::{
    TermCell, Table, assert_sorted, check_table, identity, packed, positions, same_term, unbound,
};

// Every number of a term is below NONE. A pair is its first number plus SPAN
// times its second one.
global NONE: Field = 0x2000;
global SPAN: Field = 0x4000;

fn pair(from: Field, to: Field) -> Field { from + SPAN * to }

/// The distinct terms of some cells, in the order of their identities. The
/// number of a term is its place here. The last cell is empty, so there is a
/// place behind the last term. `first` is the position of the first cell with
/// the term, and of an empty cell at a place without a term.
pub(crate) struct Nodes<let N: u32> {
    enc: [Field; N],
    tag: [Field; N],
    first: [u16; N],
    live: [Field; N],
    // The number of the term of each cell.
    of: [u16; N],
    // The packed cells.
    cells: [[Field; N]; 5],
}

impl<let N: u32> Nodes<N> {
    fn new(cells: [TermCell; N], used: [bool; N]) -> Self {
        // Safety: from checks the first cells and the places.
        let (first, of) = unsafe { number(cells, used) };
        Nodes::from(cells, used, first, of)
    }

    // The terms rise strictly, the place of each cell holds its term, and no
    // cell is before the first one of its term. A cell that is not in use
    // counts as empty. Its last three fields can stay, because an endpoint
    // of a pair is never empty.
    pub(crate) fn from(cells: [TermCell; N], used: [bool; N], first: [u16; N], of: [u16; N]) -> Self {
        std::static_assert(N < 0x2000, "path terms");
        let mut enc = [0; N];
        let mut tag = [0; N];
        let mut columns = [[0; N]; 5];
        for i in 0..N - 1 {
            let fields = packed(cells[i]);
            let used = used[i] as Field;
            enc[i] = used * fields[1];
            tag[i] = used * identity(cells[i])[1];
            columns[0][i] = used * fields[0];
            columns[1][i] = enc[i];
            for f in 2..5 { columns[f][i] = fields[f]; }
        }
        let at = positions(first);
        let node_enc = at.read(enc);
        let node_tag = at.read(tag);
        // An empty cell is the only one with a zero tag.
        let live = node_tag.map(|t: Field| (t != 0) as Field);
        for k in 1..N { assert(live[k] * (1 - live[k - 1]) == 0, "path terms"); }
        let mut keys = [[[0; 2]; 1]; N];
        for k in 0..N { keys[k] = [[node_enc[k], node_tag[k]]]; }
        assert_keys_rise(keys, live, [true], true);
        for i in 0..N {
            let k = of[i] as u32;
            assert(node_enc[k] == enc[i], "path terms");
            assert(node_tag[k] == tag[i], "path terms");
            if i < N - 1 {
                let gap = used[i] as Field * cells[i].bound as Field * (i as Field - first[k] as Field);
                gap.assert_max_bit_size::<14>();
            }
        }
        Nodes { enc: node_enc, tag: node_tag, first, live, of, cells: columns }
    }

    // The number of the term of a cell. An empty cell gets a place without a term.
    fn find(self, cell: TermCell) -> u16 {
        // Safety: at checks the place.
        self.at(unsafe { place(self.enc, self.tag, identity(cell)) }, cell)
    }

    pub(crate) fn at(self, k: u16, cell: TermCell) -> u16 {
        let term = identity(cell);
        assert(self.enc[k as u32] == term[0], "path step term");
        assert(self.tag[k as u32] == term[1], "path step term");
        k
    }

    // The same for a cell that has to equal the first cell of its term.
    fn find_first(self, cell: TermCell) -> u16 {
        // Safety: at_first checks the place.
        self.at_first(unsafe { place(self.enc, self.tag, identity(cell)) }, cell)
    }

    pub(crate) fn at_first(self, k: u16, cell: TermCell) -> u16 {
        let position = self.first[k as u32] as u32;
        let fields = packed(cell);
        for f in 0..5 { assert(self.cells[f][position] == fields[f], "path endpoint payload"); }
        k
    }
}

// The first cell of each term, in rising order, and the place of each cell.
unconstrained fn number<let N: u32>(cells: [TermCell; N], used: [bool; N]) -> ([u16; N], [u16; N]) {
    let terms = cells.map(|cell: TermCell| identity(cell));
    let mut first = [N as u16 - 1; N];
    let mut count = 0;
    for i in 0..N { if used[i] & cells[i].bound {
        // The place behind all smaller terms.
        let mut k = 0;
        while (k < count) & (terms[first[k] as u32] != terms[i]) {
            let x = terms[first[k] as u32];
            let y = terms[i];
            if x[0].lt(y[0]) | ((x[0] == y[0]) & x[1].lt(y[1])) { k += 1; } else { break; }
        }
        if (k == count) | (terms[first[k] as u32] != terms[i]) {
            for j in 0..count - k { first[count - j] = first[count - j - 1]; }
            first[k] = i as u16;
            count += 1;
        }
    } }
    let mut of = [N as u16 - 1; N];
    for i in 0..N { if used[i] & cells[i].bound {
        for k in 0..count { if terms[first[k] as u32] == terms[i] { of[i] = k as u16; } }
    } }
    (first, of)
}

unconstrained fn place<let N: u32>(enc: [Field; N], tag: [Field; N], term: [Field; 2]) -> u16 {
    let mut found = N as u16 - 1;
    for k in 0..N { if [enc[k], tag[k]] == term { found = k as u16; break; } }
    found
}

/// The pairs that a walk from any node reaches.
pub fn reach<let D: u32, let C: u32, let V: u32, let E: u32, let R: u32>(
    dataset: Dataset<D>, context: Table<C, V>, edges: Table<E, 2>, reflexive: bool, repeat: bool,
    out: Table<R, 2>,
) {
    closure::<_, _, _, _, _, 0>(dataset, context, edges, unbound(), [], false, reflexive, repeat, out);
}

/// The pairs that a walk from the seed reaches. It can be absent from the graph.
pub fn reach_seed<let D: u32, let C: u32, let V: u32, let E: u32, let R: u32>(
    dataset: Dataset<D>, context: Table<C, V>, edges: Table<E, 2>, seed: TermCell,
    reflexive: bool, repeat: bool, out: Table<R, 2>,
) {
    assert(seed.bound, "path seed");
    closure::<_, _, _, _, _, 0>(dataset, context, edges, seed, [], true, reflexive, repeat, out);
}

/// Start a suffix only at midpoints in the checked prefix. A variable
/// midpoint can take a zero-length step only at an actual graph node.
pub fn reach_from<let D: u32, let C: u32, let V: u32, let E: u32, let R: u32, let A: u32, let W: u32>(
    dataset: Dataset<D>, context: Table<C, V>, edges: Table<E, 2>, prefix: Table<A, W>,
    column: u32, reflexive: bool, repeat: bool, out: Table<R, 2>,
) {
    assert(column < W, "path midpoint column");
    check_table(prefix);
    let origins = prefix.rows.map(|row: [TermCell; W]| row[column]);
    closure(dataset, context, edges, unbound(), origins, false, reflexive, repeat, out);
}

// How each pair is reached. A pair can be a node with itself, or it ends with
// a step. Before that step comes nothing, or an earlier pair.
pub(crate) struct Walks<let R: u32> {
    pub(crate) same: [bool; R],
    pub(crate) later: [bool; R],
    pub(crate) step: [u16; R],
    pub(crate) before: [u16; R],
    pub(crate) rank: [u16; R],
}

unconstrained fn walks<let E: u32, let R: u32>(
    from: [Field; E], to: [Field; E], steps: u32, sources: [Field; R], targets: [Field; R], len: u32,
    reflexive: bool, repeat: bool,
) -> Walks<R> {
    let mut w = Walks { same: [false; R], later: [false; R], step: [0; R], before: [0; R], rank: [0; R] };
    let mut queue = [0; R];
    let mut seen = [false; R];
    let mut count = 0;
    for j in 0..R { if j < len {
        if reflexive & (sources[j] == targets[j]) { w.same[j] = true; seen[j] = true; }
        if !seen[j] { for e in 0..steps {
            if (from[e] == sources[j]) & (to[e] == targets[j]) { w.step[j] = e as u16; seen[j] = true; break; }
        } }
        if seen[j] { queue[count] = j; count += 1; }
    } }
    if repeat { for t in 0..R { if t < count {
        let i = queue[t];
        for e in 0..steps { if from[e] == targets[i] { for j in 0..len {
            if !seen[j] & (sources[j] == sources[i]) & (targets[j] == to[e]) {
                seen[j] = true;
                w.later[j] = true;
                w.step[j] = e as u16;
                w.before[j] = i as u16;
                w.rank[j] = w.rank[i] + 1;
                queue[count] = j;
                count += 1;
            }
        } } }
    } } }
    w
}

// The position of a value, or the other position if there is none.
unconstrained fn index_of<let N: u32>(values: [Field; N], value: Field, other: u16) -> u16 {
    let mut found = other;
    for i in 0..N { if values[i] == value { found = i as u16; break; } }
    found
}

/// Each pair is reached by a walk along the steps. A pair that follows another
/// one has a higher rank, so no cycle of pairs can stand for itself.
pub(crate) fn check_walks<let E: u32, let R: u32>(
    from: [Field; E], to: [Field; E], sources: [Field; R], targets: [Field; R], live: [Field; R],
    keys: [Field; R], w: Walks<R>, reflexive: bool, repeat: bool,
) {
    for j in 0..R {
        let same = if reflexive { live[j] * w.same[j] as Field } else { 0 };
        let stepped = live[j] - same;
        let later = if repeat { stepped * w.later[j] as Field } else { 0 };
        let e = w.step[j] as u32;
        let start = from[e];
        assert(same * (sources[j] - targets[j]) == 0, "path unreachable pair");
        assert(stepped * (to[e] - targets[j]) == 0, "path unreachable pair");
        assert((stepped - later) * (start - sources[j]) == 0, "path unreachable pair");
        if repeat {
            let i = w.before[j] as u32;
            assert(later * (keys[i] - pair(sources[j], start)) == 0, "path unreachable pair");
            (later * (w.rank[j] as Field - w.rank[i] as Field - 1)).assert_max_bit_size::<16>();
        }
    }
}

fn closure<let D: u32, let C: u32, let V: u32, let E: u32, let R: u32, let A: u32>(
    dataset: Dataset<D>, context: Table<C, V>, edges: Table<E, 2>, seed: TermCell,
    origins: [TermCell; A], seeded: bool, reflexive: bool, repeat: bool, out: Table<R, 2>,
) {
    check_table(out);
    let active = (context.len > 0) as Field;

    // The seed comes first, then the nodes of the graph, then the origins.
    let mut cells = [unbound(); 2 * D + A + 2];
    let mut used = [true; 2 * D + A + 2];
    cells[0] = seed;
    for i in 0..D { for side in 0..2 {
        cells[1 + 2 * i + side] = dataset.rows[i][side * 2];
        used[1 + 2 * i + side] = dataset.active[i];
    } }
    for a in 0..A { cells[1 + 2 * D + a] = origins[a]; }
    let nodes = Nodes::new(cells, used);

    // A walk can start at the seed, at an origin, or without both at any node.
    let mut starts = nodes.live;
    let mut in_graph = [1; 2 * D + A + 2];
    if A > 0 {
        let mut numbers = [0; A];
        for a in 0..A { numbers[a] = nodes.of[1 + 2 * D + a] as Field; }
        starts = places_of(numbers, origins.map(|cell: TermCell| cell.bound as Field));
        for k in 0..2 * D + A + 2 { in_graph[k] = (nodes.first[k] <= 2 * D as u16) as Field; }
    }

    let mut sources = [0; R];
    let mut targets = [0; R];
    let mut live = [0; R];
    let mut keys = [0; R];
    for j in 0..R {
        live[j] = (j < out.len) as Field;
        for side in 0..2 { assert(out.rows[j][side].bound as Field == live[j], "path endpoint"); }
        sources[j] = nodes.find_first(out.rows[j][0]) as Field;
        targets[j] = nodes.find_first(out.rows[j][1]) as Field;
        keys[j] = pair(sources[j], targets[j]);
        // An empty row has no terms. So its key is not that of a pair.
        if j > 0 { assert((live[j] == 0) | (keys[j] != keys[j - 1]), "path duplicate pair"); }
    }

    // The numbers where each step starts and ends. An empty step starts at NONE
    // or above, where no pair ends.
    let mut start = [0; E];
    let mut from = [0; E];
    let mut to = [0; E];
    let mut steps = [0; E];
    for e in 0..E {
        steps[e] = (e < edges.len) as Field;
        for side in 0..2 { assert(edges.rows[e][side].bound as Field == steps[e], "path step"); }
        start[e] = nodes.find(edges.rows[e][0]);
        from[e] = start[e] as Field + NONE * (1 - steps[e]);
        to[e] = nodes.find(edges.rows[e][1]) as Field;
    }
    if seeded {
        let reached: [Field; 2 * D + A + 2] = places_of(targets, live);
        if reflexive {
            assert(active * (1 - reached[nodes.of[0] as u32]) == 0, "path missing seed or capacity");
        }
        // All pairs start at the seed. So a step has to be taken if a pair ends where it starts.
        for e in 0..E {
            let missing = active * steps[e] * (1 - reached[to[e] as u32]);
            if !(reflexive & repeat) {
                assert((from[e] != nodes.of[0] as Field) | (missing == 0), "path missing seed or capacity");
            }
            if repeat { assert(reached[start[e] as u32] * missing == 0, "path not at fixpoint or capacity"); }
        }
    } else {
        for e in 0..E {
            let started = if A > 0 { starts[start[e] as u32] } else { 1 };
            assert_holds(keys, active * steps[e] * started, pair(from[e], to[e]), "path missing seed or capacity");
        }
        if reflexive { for k in 0..2 * D + A + 2 {
            let required = active * nodes.live[k] * starts[k] * in_graph[k];
            assert_holds(keys, required, pair(k as Field, k as Field), "path missing seed or capacity");
        } }
        if repeat { for i in 0..R { for e in 0..E {
            let step = (targets[i] == from[e]) as Field;
            assert_holds(keys, step, pair(sources[i], to[e]), "path not at fixpoint or capacity");
        } } }
    }

    // Safety: check_walks accepts only pairs that a walk reaches.
    let w: Walks<R> = unsafe { walks(from, to, edges.len, sources, targets, out.len, reflexive, repeat) };
    check_walks(from, to, sources, targets, live, keys, w, reflexive, repeat);
    for j in 0..R {
        assert(live[j] * (1 - active) == 0, "path unreachable pair");
        // The other pairs of a walk start where its first one does.
        if seeded { assert(live[j] * (sources[j] - nodes.of[0] as Field) == 0, "path unreachable pair"); }
        if A > 0 {
            assert(live[j] * (1 - starts[sources[j] as u32]) == 0, "path unreachable pair");
            if reflexive { assert(live[j] * (1 - in_graph[sources[j] as u32]) == 0, "path unreachable pair"); }
        }
    }
}

// For each place whether it is among the numbers.
fn places_of<let N: u32, let M: u32>(numbers: [Field; M], live: [Field; M]) -> [Field; N] {
    // Safety: marked accepts one answer.
    let at = unsafe { positions_of(numbers) };
    marked(numbers, live, at)
}

unconstrained fn positions_of<let N: u32, let M: u32>(numbers: [Field; M]) -> [u16; N] {
    let mut at = [0; N];
    for k in 0..N { at[k] = index_of(numbers, k as Field, M as u16); }
    at
}

/// Only a place that is at its position counts, and the place of every live
/// number has to count.
pub(crate) fn marked<let N: u32, let M: u32>(
    numbers: [Field; M], live: [Field; M], at: [u16; N],
) -> [Field; N] {
    // NONE is no place. So the entry at the end shows nothing.
    let mut values = [NONE; M + 1];
    for i in 0..M { values[i] = numbers[i]; }
    let mut found = [0; N];
    for k in 0..N { found[k] = (values[at[k] as u32] == k as Field) as Field; }
    for i in 0..M { assert(live[i] * (1 - found[numbers[i] as u32]) == 0, "path place"); }
    found
}

fn assert_holds<let N: u32, let M: u32>(
    values: [Field; N], required: Field, value: Field, message: str<M>,
) {
    // Safety: the value at this position has to be the required one.
    let at = unsafe { index_of(values, value, 0) };
    assert(required * (values[at as u32] - value) == 0, message);
}

pub fn bind<let A: u32, let R: u32, let V: u32>(
    input: Table<A, 2>, constants: [TermCell; 2], same_endpoint: bool, columns: [u32; V],
    out: Table<R, V>,
) {
    let mut rows = [[unbound(); V]; A];
    let mut take = [false; A];
    for i in 0..A {
        let row = input.rows[i];
        take[i] = (i < input.len) & (!same_endpoint | same_term(row[0], row[1]))
            & (!constants[0].bound | same_term(constants[0], row[0]))
            & (!constants[1].bound | same_term(constants[1], row[1]));
        rows[i] = project_row(row, columns);
    }
    assert_sorted(rows, take, out);
}

pub fn negated<let D: u32, let C: u32, let VC: u32, let P: u32, let R: u32, let V: u32>(
    mut dataset: Dataset<D>, context: Table<C, VC>, excluded: [TermCell; P], slots: [u32; 2],
    constants: [TermCell; 2], out: Table<R, V>,
) {
    for i in 0..D {
        for j in 0..P {
            dataset.active[i] = dataset.active[i] & !same_term(dataset.rows[i][1], excluded[j]);
        }
        // The surviving predicate is existential. Clearing this position lets
        // the scan check one binding per endpoint pair across all predicates.
        dataset.rows[i][1] = unbound();
    }
    crate::ops_closed_dataset::scan(dataset, context, [slots[0], V, slots[1]], [VC; 3],
        [constants[0], unbound(), constants[1]], out);
}
