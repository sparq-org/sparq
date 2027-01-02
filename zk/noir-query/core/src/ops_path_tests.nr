use crate::ops_closed_dataset::unit_context;
use crate::ops_core::Dataset;
use crate::ops_path::{reach, reach_from};
use crate::table::{TermCell, Table, append, empty, unbound};

fn iri(enc: Field) -> TermCell {
    TermCell { bound: true, kind: 1, enc, key_class: 0, key: 0, dt: 0, lang: 0, scope: 0 }
}

fn pairs<let N: u32, let R: u32>(items: [[Field; 2]; N]) -> Table<R, 2> {
    let mut table = empty();
    for i in 0..N { table = append(table, [iri(items[i][0]), iri(items[i][1])], true); }
    table
}

fn graph<let D: u32>(items: [[Field; 2]; D]) -> Dataset<D> {
    let mut rows = [[unbound(); 3]; D];
    for i in 0..D { rows[i] = [iri(items[i][0]), iri(9), iri(items[i][1])]; }
    Dataset { rows, active: [true; D], graphs: [unbound(); D] }
}

#[test]
fn path_accepts_positive_cycle_and_deduplicates_alternative_edges() {
    let dataset = graph([[1, 2], [2, 1]]);
    let repeated: Table<4, 2> = pairs([[1, 2], [1, 2], [2, 1], [2, 1]]);
    let closure: Table<2, 2> = pairs([[1, 1], [1, 2]]);
    reach(dataset, unit_context(), repeated, iri(1), false, true, closure);
}

#[test]
fn path_optional_seeds_all_graph_nodes_but_never_counts_two_steps() {
    let dataset = graph([[1, 2], [2, 3], [4, 5]]);
    let edges: Table<2, 2> = pairs([[1, 2], [2, 3]]);
    let out: Table<8, 2> = pairs([[1, 1], [1, 2], [2, 2], [2, 3], [3, 3], [4, 4], [5, 5]]);
    reach(dataset, unit_context(), edges, unbound(), true, false, out);
}

#[test(should_fail_with = "path missing seed or capacity")]
fn path_rejects_missing_direct_pair() {
    let edges: Table<2, 2> = pairs([[1, 2]]);
    reach(graph([[1, 2]]), unit_context(), edges, iri(1), false, true, empty::<2, 2>());
}

#[test(should_fail_with = "path missing seed or capacity")]
fn path_rejects_missing_absent_constant_identity() {
    reach(graph([[1, 2]]), unit_context(), empty::<2, 2>(), iri(8), true, true, empty::<2, 2>());
}

#[test(should_fail_with = "path missing seed or capacity")]
fn path_rejects_missing_unrelated_object_identity() {
    let mut dataset = graph([[1, 2], [2, 3]]);
    dataset.rows[1][1] = iri(8);
    let edges: Table<2, 2> = pairs([[1, 2]]);
    let out: Table<4, 2> = pairs([[1, 1], [1, 2], [2, 2]]);
    reach(dataset, unit_context(), edges, unbound(), true, true, out);
}

#[test(should_fail_with = "path not at fixpoint or capacity")]
fn path_rejects_prefix_when_closure_exceeds_compiled_table() {
    let chain = [[1, 2], [2, 3], [3, 4]];
    let edges: Table<4, 2> = pairs(chain);
    let prefix: Table<2, 2> = pairs([[1, 2], [1, 3]]);
    reach(graph(chain), unit_context(), edges, iri(1), false, true, prefix);
}

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_disconnected_cycle_even_when_claim_is_closed() {
    let evidence = [[1, 2], [3, 4], [4, 3]];
    let edges: Table<4, 2> = pairs(evidence);
    let false_fixpoint: Table<4, 2> = pairs([[1, 2], [1, 3], [1, 4]]);
    reach(graph(evidence), unit_context(), edges, iri(1), false, true, false_fixpoint);
}

#[test(should_fail_with = "path duplicate pair")]
fn path_rejects_duplicate_pair() {
    let edges: Table<2, 2> = pairs([[1, 2]]);
    let duplicate: Table<2, 2> = pairs([[1, 2], [1, 2]]);
    reach(graph([[1, 2]]), unit_context(), edges, iri(1), false, true, duplicate);
}

#[test(should_fail_with = "path endpoint payload")]
fn path_rejects_changed_metadata_for_same_endpoint_identity() {
    let evidence = [[1, 2]];
    let edges: Table<2, 2> = pairs(evidence);
    let mut out = edges;
    out.rows[0][1].key = 3;
    reach(graph(evidence), unit_context(), edges, iri(1), false, true, out);
}

#[test(should_fail_with = "table order")]
fn path_rejects_out_of_order_pairs() {
    let evidence = [[1, 2], [1, 3]];
    let edges: Table<2, 2> = pairs(evidence);
    let out: Table<2, 2> = pairs([[1, 3], [1, 2]]);
    reach(graph(evidence), unit_context(), edges, iri(1), false, true, out);
}

#[test(should_fail_with = "table padding")]
fn path_rejects_unused_pair_payload() {
    let evidence = [[1, 2]];
    let edges: Table<2, 2> = pairs(evidence);
    let mut out = edges;
    out.rows[1] = [iri(1), iri(2)];
    reach(graph(evidence), unit_context(), edges, iri(1), false, true, out);
}

#[test(should_fail_with = "table capacity")]
fn path_rejects_out_of_bounds_length() {
    let evidence = [[1, 2], [1, 3]];
    let edges: Table<2, 2> = pairs(evidence);
    let mut out = edges;
    out.len = 3;
    reach(graph(evidence), unit_context(), edges, iri(1), false, true, out);
}

#[test]
fn order_profile_depth_eight() {
    let chain: [[Field; 2]; 8] = [[1,2], [2,3], [3,4], [4,5], [5,6], [6,7], [7,8], [8,9]];
    let closure: Table<8,2> = pairs([[1,2], [1,3], [1,4], [1,5], [1,6], [1,7], [1,8], [1,9]]);
    reach(graph(chain), unit_context(), pairs::<8,8>(chain), iri(1), false, true, closure);
}

#[test]
fn order_profile_depth_eight_from_midpoints() {
    let chain: [[Field; 2]; 8] = [[1,2], [2,3], [3,4], [4,5], [5,6], [6,7], [7,8], [8,9]];
    // The first column is unrelated. Midpoint 10 is absent. Midpoint 9
    // occurs only as an object. Vertex 1 appears twice in the prefix bag.
    let prefix: Table<4,2> = pairs([[2,1], [3,1], [4,10], [5,9]]);
    let closure: Table<10,2> = pairs([[1,1], [1,2], [1,3], [1,4], [1,5],
        [1,6], [1,7], [1,8], [1,9], [9,9]]);
    reach_from(graph(chain), unit_context(), pairs::<8,8>(chain), prefix, 1, true, true, closure);
}

fn suffix(out: Table<4,2>, column: u32) {
    let edges = [[1,2], [2,3], [4,5]];
    let prefix: Table<2,2> = pairs([[4,1]]);
    reach_from(graph(edges), unit_context(), pairs::<3,3>(edges), prefix, column, true, true, out);
}

#[test(should_fail_with = "path missing seed or capacity")]
fn path_rejects_missing_midpoint_identity() { suffix(pairs([[1,2], [1,3]]), 1); }

#[test(should_fail_with = "path not at fixpoint or capacity")]
fn path_rejects_suffix_cut_at_non_midpoint() { suffix(pairs([[1,1], [1,2]]), 1); }

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_unrelated_suffix_origin() { suffix(pairs([[1,1], [1,2], [1,3], [4,5]]), 1); }

#[test(should_fail_with = "path midpoint column")]
fn path_rejects_invalid_midpoint_column() { suffix(empty(), 2); }

fn check_path_hint(distance: [u32; 3], targets: [[u32; 2]; 3]) {
    let edges: Table<2, 2> = pairs([[1, 2], [2, 3]]);
    let out: Table<3, 2> = pairs([[1, 2], [1, 3]]);
    let reached = crate::ops_path::check_walks([true, false, false], edges, out, distance, targets);
    assert(reached == [true, true, false], "path unreachable pair");
}

#[test(should_fail_with = "path successor index")]
fn path_rejects_out_of_range_successor() {
    check_path_hint([0, 1, 0], [[0, 3], [0, 0], [0, 0]]);
}

#[test(should_fail_with = "path not at fixpoint or capacity")]
fn path_rejects_wrong_successor() {
    check_path_hint([0, 1, 0], [[0, 0], [0, 0], [0, 0]]);
}

#[test(should_fail_with = "path initial distance")]
fn path_rejects_nonzero_seed_distance() {
    check_path_hint([1, 1, 0], [[0, 1], [0, 0], [0, 0]]);
}

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_fake_start() {
    check_path_hint([0, 0, 0], [[0, 1], [0, 0], [0, 0]]);
}

#[test(should_fail_with = "path distance shortcut")]
fn path_rejects_inflated_distance() {
    check_path_hint([0, 2, 0], [[0, 1], [0, 0], [0, 0]]);
}

#[test(should_fail_with = "path successor padding")]
fn path_rejects_unused_successor() {
    check_path_hint([0, 1, 0], [[0, 1], [0, 0], [1, 0]]);
}
