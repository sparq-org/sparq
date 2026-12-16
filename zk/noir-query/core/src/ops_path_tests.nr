use crate::ops_closed_dataset::unit_context;
use crate::ops_core::Dataset;
use crate::ops_path::reach;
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
