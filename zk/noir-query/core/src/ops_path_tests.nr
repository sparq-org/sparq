use crate::ops_closed_dataset::unit_context;
use crate::ops_core::Dataset;
use crate::ops_path::{Nodes, Walks, check_walks, marked, reach, reach_from, reach_seed};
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
    reach_seed(dataset, unit_context(), repeated, iri(1), false, true, closure);
}

#[test]
fn path_optional_seeds_all_graph_nodes_but_never_counts_two_steps() {
    let dataset = graph([[1, 2], [2, 3], [4, 5]]);
    let edges: Table<2, 2> = pairs([[1, 2], [2, 3]]);
    let out: Table<8, 2> = pairs([[1, 1], [1, 2], [2, 2], [2, 3], [3, 3], [4, 4], [5, 5]]);
    reach(dataset, unit_context(), edges, true, false, out);
}

#[test(should_fail_with = "path missing seed or capacity")]
fn path_rejects_missing_direct_pair() {
    let edges: Table<2, 2> = pairs([[1, 2]]);
    reach_seed(graph([[1, 2]]), unit_context(), edges, iri(1), false, true, empty::<2, 2>());
}

#[test(should_fail_with = "path missing seed or capacity")]
fn path_rejects_missing_absent_constant_identity() {
    reach_seed(graph([[1, 2]]), unit_context(), empty::<2, 2>(), iri(8), true, true, empty::<2, 2>());
}

#[test(should_fail_with = "path missing seed or capacity")]
fn path_rejects_missing_unrelated_object_identity() {
    let mut dataset = graph([[1, 2], [2, 3]]);
    dataset.rows[1][1] = iri(8);
    let edges: Table<2, 2> = pairs([[1, 2]]);
    let out: Table<4, 2> = pairs([[1, 1], [1, 2], [2, 2]]);
    reach(dataset, unit_context(), edges, true, true, out);
}

#[test(should_fail_with = "path not at fixpoint or capacity")]
fn path_rejects_prefix_when_closure_exceeds_compiled_table() {
    let chain = [[1, 2], [2, 3], [3, 4]];
    let edges: Table<4, 2> = pairs(chain);
    let prefix: Table<2, 2> = pairs([[1, 2], [1, 3]]);
    reach_seed(graph(chain), unit_context(), edges, iri(1), false, true, prefix);
}

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_disconnected_cycle_even_when_claim_is_closed() {
    let evidence = [[1, 2], [3, 4], [4, 3]];
    let edges: Table<4, 2> = pairs(evidence);
    let false_fixpoint: Table<4, 2> = pairs([[1, 2], [1, 3], [1, 4]]);
    reach_seed(graph(evidence), unit_context(), edges, iri(1), false, true, false_fixpoint);
}

#[test(should_fail_with = "path duplicate pair")]
fn path_rejects_duplicate_pair() {
    let edges: Table<2, 2> = pairs([[1, 2]]);
    let duplicate: Table<2, 2> = pairs([[1, 2], [1, 2]]);
    reach_seed(graph([[1, 2]]), unit_context(), edges, iri(1), false, true, duplicate);
}

#[test(should_fail_with = "path endpoint payload")]
fn path_rejects_changed_metadata_for_same_endpoint_identity() {
    let evidence = [[1, 2]];
    let edges: Table<2, 2> = pairs(evidence);
    let mut out = edges;
    out.rows[0][1].key = 3;
    reach_seed(graph(evidence), unit_context(), edges, iri(1), false, true, out);
}

#[test(should_fail_with = "table order")]
fn path_rejects_out_of_order_pairs() {
    let evidence = [[1, 2], [1, 3]];
    let edges: Table<2, 2> = pairs(evidence);
    let out: Table<2, 2> = pairs([[1, 3], [1, 2]]);
    reach_seed(graph(evidence), unit_context(), edges, iri(1), false, true, out);
}

#[test(should_fail_with = "table padding")]
fn path_rejects_unused_pair_payload() {
    let evidence = [[1, 2]];
    let edges: Table<2, 2> = pairs(evidence);
    let mut out = edges;
    out.rows[1] = [iri(1), iri(2)];
    reach_seed(graph(evidence), unit_context(), edges, iri(1), false, true, out);
}

#[test(should_fail_with = "table capacity")]
fn path_rejects_out_of_bounds_length() {
    let evidence = [[1, 2], [1, 3]];
    let edges: Table<2, 2> = pairs(evidence);
    let mut out = edges;
    out.len = 3;
    reach_seed(graph(evidence), unit_context(), edges, iri(1), false, true, out);
}

#[test]
fn order_profile_depth_eight() {
    let chain: [[Field; 2]; 8] = [[1,2], [2,3], [3,4], [4,5], [5,6], [6,7], [7,8], [8,9]];
    let closure: Table<8,2> = pairs([[1,2], [1,3], [1,4], [1,5], [1,6], [1,7], [1,8], [1,9]]);
    reach_seed(graph(chain), unit_context(), pairs::<8,8>(chain), iri(1), false, true, closure);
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

// A graph with the terms 5, 7 and 5 again, and an empty cell.
fn numbered(first: [u16; 4], of: [u16; 4]) -> Nodes<4> {
    let mut last = iri(5);
    last.key = 3;
    Nodes::from([iri(7), iri(5), last, unbound()], [true; 4], first, of)
}

#[test]
fn path_numbers_terms_in_order_and_keeps_the_first_cell() {
    let nodes = numbered([1, 0, 3, 3], [1, 0, 0, 3]);
    assert(nodes.at_first(0, iri(5)) == 0);
    assert(nodes.at(1, iri(7)) == 1);
    assert(nodes.at(2, unbound()) == 2);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn path_rejects_two_numbers_for_one_term() { let _ = numbered([1, 2, 0, 3], [2, 0, 1, 3]); }

#[test(should_fail_with = "call to assert_max_bit_size")]
fn path_rejects_unordered_terms() { let _ = numbered([0, 1, 3, 3], [0, 1, 1, 3]); }

#[test(should_fail_with = "path terms")]
fn path_rejects_a_term_behind_an_empty_place() { let _ = numbered([1, 3, 0, 3], [2, 0, 0, 3]); }

#[test(should_fail_with = "path terms")]
fn path_rejects_a_cell_at_another_term() { let _ = numbered([1, 0, 3, 3], [0, 0, 0, 3]); }

#[test(should_fail_with = "path terms")]
fn path_rejects_a_cell_at_a_term_of_another_kind() {
    let mut blank = iri(5);
    blank.kind = 2;
    let _ = Nodes::from([iri(5), blank, unbound()], [true; 3], [0, 1, 2], [0, 0, 2]);
}

#[test(should_fail_with = "path step term")]
fn path_rejects_a_step_at_a_term_of_another_kind() {
    let mut blank = iri(5);
    blank.kind = 2;
    let _ = numbered([1, 0, 3, 3], [1, 0, 0, 3]).at(0, blank);
}

#[test(should_fail_with = "path terms")]
fn path_rejects_a_missing_term() { let _ = numbered([1, 3, 3, 3], [1, 0, 0, 3]); }

#[test(should_fail_with = "call to assert_max_bit_size")]
fn path_rejects_a_later_cell_as_the_first_one() { let _ = numbered([2, 0, 3, 3], [1, 0, 0, 3]); }

#[test(should_fail_with = "path endpoint payload")]
fn path_rejects_a_pair_with_an_unused_cell() {
    let nodes = Nodes::from([iri(7), iri(5), unbound()], [true, false, true], [0, 1, 2], [0, 1, 2]);
    let _ = nodes.at_first(1, iri(5));
}

#[test(should_fail_with = "path step term")]
fn path_rejects_a_step_at_another_term() {
    let _ = numbered([1, 0, 3, 3], [1, 0, 0, 3]).at(1, iri(5));
}

// The steps 1 to 2 and 2 to 3, and an empty one. The pairs (1, 2), (1, 3) and
// (2, 3), and an empty one.
fn walked(w: Walks<4>, targets: [Field; 4], reflexive: bool) {
    let sources = [1, 1, 2, 9];
    let mut keys = [0; 4];
    for j in 0..4 { keys[j] = sources[j] + 0x4000 * targets[j]; }
    check_walks([1, 2, 0x2009], [2, 3, 9], sources, targets, [1, 1, 1, 0], keys, w, reflexive, true);
}

fn honest() -> Walks<4> {
    Walks { same: [false; 4], later: [false, true, false, false], step: [0, 1, 1, 0], before: [0; 4], rank: [0, 1, 0, 0] }
}

#[test]
fn path_walk_follows_the_steps() { walked(honest(), [2, 3, 3, 9], false); }

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_a_walk_that_ends_elsewhere() { walked(honest(), [2, 2, 3, 9], false); }

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_a_first_step_from_elsewhere() {
    let mut w = honest();
    w.later[1] = false;
    walked(w, [2, 3, 3, 9], false);
}

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_a_walk_from_another_source() {
    let mut w = honest();
    w.before[1] = 2;
    w.rank[1] = 5;
    walked(w, [2, 3, 3, 9], false);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn path_rejects_a_pair_that_follows_itself() {
    // The step 3 to 3 would follow the pair (2, 3).
    check_walks([3], [3], [2], [3], [1], [2 + 0x4000 * 3],
        Walks { same: [false], later: [true], step: [0], before: [0], rank: [0] }, false, true);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn path_rejects_a_rank_that_does_not_rise() {
    let mut w = honest();
    w.rank[1] = 0;
    walked(w, [2, 3, 3, 9], false);
}

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_two_nodes_as_one() {
    let mut w = honest();
    w.same[2] = true;
    walked(w, [2, 3, 3, 9], true);
}

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_a_node_with_itself_without_a_step() {
    let mut w = honest();
    w.same[2] = true;
    walked(w, [2, 3, 2, 9], false);
}

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_an_empty_step() {
    let mut w = honest();
    w.step[2] = 2;
    walked(w, [2, 3, 9, 9], false);
}

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_an_identity_of_an_absent_midpoint() {
    let prefix: Table<2,2> = pairs([[4,1], [5,8]]);
    let out: Table<4,2> = pairs([[1,1], [1,2], [8,8]]);
    reach_from(graph([[1,2]]), unit_context(), pairs::<1,1>([[1,2]]), prefix, 1, true, true, out);
}

#[test(should_fail_with = "path unreachable pair")]
fn path_rejects_pairs_in_an_empty_context() {
    let none: Table<1,1> = empty();
    reach_seed(graph([[1,2]]), none, pairs::<1,1>([[1,2]]), iri(1), false, true, pairs::<1,1>([[1,2]]));
}

#[test(should_fail_with = "path missing seed or capacity")]
fn path_from_any_node_rejects_a_missing_step() {
    reach(graph([[1,2], [3,4]]), unit_context(), pairs::<2,2>([[1,2], [3,4]]), false, true, pairs::<1,2>([[1,2]]));
}

#[test(should_fail_with = "path not at fixpoint or capacity")]
fn path_from_any_node_rejects_a_missing_walk() {
    let chain = [[1,2], [2,3]];
    reach(graph(chain), unit_context(), pairs::<2,2>(chain), false, true, pairs::<2,3>(chain));
}

#[test(should_fail_with = "path unreachable pair")]
fn path_from_a_seed_rejects_another_source() {
    let chain = [[1,2], [3,4]];
    reach_seed(graph(chain), unit_context(), pairs::<2,2>(chain), iri(1), false, true, pairs::<2,2>(chain));
}

#[test(should_fail_with = "path seed")]
fn path_from_a_seed_needs_a_term() {
    let chain = [[1,2], [3,4]];
    reach_seed(graph(chain), unit_context(), pairs::<2,2>(chain), unbound(), false, true, pairs::<2,2>(chain));
}

#[test]
fn path_marks_the_places_of_numbers() {
    assert(marked::<4, 3>([2, 0, 2], [1, 1, 0], [1, 3, 2, 3]) == [1, 0, 1, 0]);
}

#[test(should_fail_with = "path place")]
fn path_rejects_a_place_that_is_left_out() {
    let _ = marked::<4, 3>([2, 0, 2], [1, 1, 0], [1, 3, 3, 3]);
}

#[test]
fn path_marks_only_a_place_at_its_position() {
    assert(marked::<4, 3>([2, 0, 2], [1, 1, 0], [1, 0, 2, 1]) == [1, 0, 1, 0]);
}

// Empty cells come first in the order of a table.
fn without_terms<let N: u32, let R: u32>(items: [[Field; 2]; N]) -> Table<R, 2> {
    let mut table = append(empty(), [unbound(); 2], true);
    for i in 0..N { table = append(table, [iri(items[i][0]), iri(items[i][1])], true); }
    table
}

#[test(should_fail_with = "path endpoint")]
fn path_rejects_a_pair_without_terms() {
    let out: Table<4, 2> = without_terms([[1,1], [1,2], [2,2]]);
    reach(graph([[1,2]]), unit_context(), pairs::<1,1>([[1,2]]), true, false, out);
}

#[test(should_fail_with = "path step")]
fn path_rejects_a_step_without_terms() {
    let edges: Table<2, 2> = without_terms([[1,2]]);
    reach(graph([[1,2]]), unit_context(), edges, true, false, pairs::<3,4>([[1,1], [1,2], [2,2]]));
}
