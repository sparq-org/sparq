use crate::ops_construct::{assert_graph, blank, column, constant, construct};
use crate::table::{Table, empty, TermCell, unbound};

fn term(kind: u8, enc: Field) -> TermCell {
    TermCell { bound: true, kind, enc, key_class: 0, key: 0, dt: 0, lang: 0, scope: 0 }
}

fn bag() -> Table<2, 1> {
    Table { len: 2, rows: [[term(1, 7)]; 2] }
}

fn graph() -> Table<2, 3> {
    Table { len: 2, rows: [[term(2, 1), term(1, 8), term(1, 7)], [term(2, 2), term(1, 8), term(1, 7)]] }
}

#[test]
fn fresh_per_occurrence() {
    construct(bag(), [[blank(1), constant(term(1, 8)), column(0)]], [[2, 0], [1, 0]], graph());
}

#[test(should_fail_with = "CONSTRUCT missing triple")]
fn omitted_pair() {
    construct(bag(), [[column(0); 3]], [[0; 2]; 2], empty());
}

#[test(should_fail_with = "CONSTRUCT extra triple")]
fn invalid_pair_cannot_justify_a_triple() {
    construct(bag(), [[constant(unbound()); 3]], [[0; 2]; 2], graph());
}

#[test(should_fail_with = "CONSTRUCT duplicate triple")]
fn repeated_output() {
    let result = Table { len: 2, rows: [[term(1, 7); 3]; 2] };
    construct(bag(), [[column(0); 3]], [[0; 2]; 2], result);
}

#[test(should_fail_with = "released blank label")]
fn collapsed_solutions() {
    let mut result = empty::<2, 3>();
    result.len = 1;
    result.rows[0] = graph().rows[0];
    construct(bag(), [[blank(1), constant(term(1, 8)), column(0)]], [[1, 0]; 2], result);
}

#[test(should_fail_with = "released blank label")]
fn split_subject_and_object() {
    let mut result = empty::<2, 3>();
    result.len = 1;
    result.rows[0] = [term(2, 1), term(1, 7), term(2, 2)];
    let input = Table { len: 1, rows: [[term(1, 7)], [unbound()]] };
    construct(input, [[blank(1), column(0), blank(1)]], [[1, 2], [0, 0]], result);
}

#[test(should_fail_with = "table order")]
fn descending_output() {
    let mut result = graph();
    result.rows = [result.rows[1], result.rows[0]];
    construct(bag(), [[blank(1), constant(term(1, 8)), column(0)]], [[1, 0], [2, 0]], result);
}

#[test]
fn order_profile_fresh_per_duplicate() {
    let input = Table { len: 64, rows: [[term(1, 7)]; 64] };
    let mut result = empty::<64, 3>();
    result.len = 64;
    let mut labels = [[0; 2]; 64];
    for i in 0..64 {
        result.rows[i] = [term(2, (i + 1) as Field), term(1, 8), term(1, 7)];
        labels[i][0] = i + 1;
    }
    construct(input, [[blank(1), constant(term(1, 8)), column(0)]], labels, result);
}

// Two solutions have the triples a, b and a again, and one that is no triple.
fn listed(result: Table<4, 3>, at: [u16; 4], source: [u16; 4]) {
    let (a, b) = ([term(1, 5), term(1, 8), term(1, 7)], [term(1, 6), term(1, 8), term(1, 7)]);
    let rows = if result.len == 2 { [1, 1, 0, 0] } else { [1, 1, 1, 0] };
    assert_graph([a, b, a, [unbound(); 3]], [1, 1, 1, 0], result, rows, at, source);
}
fn both() -> Table<4, 3> {
    let mut result = empty::<4, 3>();
    result.len = 2;
    result.rows[0] = [term(1, 5), term(1, 8), term(1, 7)];
    result.rows[1] = [term(1, 6), term(1, 8), term(1, 7)];
    result
}

#[test]
fn each_producer_of_a_triple_is_accepted() {
    listed(both(), [0, 1, 0, 4], [0, 1, 4, 4]);
    listed(both(), [0, 1, 0, 4], [2, 1, 4, 4]);
}
#[test(should_fail_with = "CONSTRUCT missing triple")]
fn a_triple_has_the_place_of_its_equal() { listed(both(), [1, 1, 0, 4], [2, 1, 4, 4]); }
#[test(should_fail_with = "CONSTRUCT missing triple")]
fn a_valid_triple_has_a_place() { listed(both(), [0, 1, 4, 4], [0, 1, 4, 4]); }
#[test(should_fail_with = "CONSTRUCT missing triple")]
fn an_invalid_triple_has_no_place() { listed(both(), [0, 1, 0, 0], [0, 1, 4, 4]); }
#[test(should_fail_with = "CONSTRUCT missing triple")]
fn no_triple_has_a_place_behind_the_result() { listed(both(), [0, 1, 2, 4], [0, 1, 4, 4]); }
#[test(should_fail_with = "CONSTRUCT extra triple")]
fn a_row_names_a_triple_at_its_place() { listed(both(), [0, 1, 0, 4], [0, 0, 4, 4]); }
#[test(should_fail_with = "CONSTRUCT extra triple")]
fn a_row_names_a_valid_triple() { listed(both(), [0, 1, 0, 4], [0, 3, 4, 4]); }
#[test(should_fail_with = "CONSTRUCT extra triple")]
fn each_row_names_a_triple() { listed(both(), [0, 1, 0, 4], [0, 4, 4, 4]); }
#[test(should_fail_with = "CONSTRUCT missing triple")]
fn the_payload_of_a_triple_is_shown() {
    let mut result = both();
    result.rows[0][2].dt = 3;
    listed(result, [0, 1, 0, 4], [0, 1, 4, 4]);
}
#[test(should_fail_with = "CONSTRUCT missing triple")]
fn a_shown_term_has_no_key() {
    let mut result = both();
    result.rows[0][2].key_class = 1;
    listed(result, [0, 1, 0, 4], [0, 1, 4, 4]);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_triple_is_shown_once() {
    let mut result = both();
    result.rows[2] = result.rows[1];
    result.len = 3;
    listed(result, [0, 1, 0, 4], [0, 1, 1, 4]);
}
#[test]
fn only_real_triples_are_shown() {
    // A literal subject, a blank predicate and an unbound object are none.
    let input = Table { len: 1, rows: [[term(3, 5)], [unbound()]] };
    let slots = [[column(0), constant(term(1, 8)), constant(term(1, 7))], [constant(term(1, 7)), blank(1), column(0)]];
    construct(input, slots, [[0; 2]; 4], empty::<4, 3>());
    let nothing = [[constant(term(1, 7)), constant(term(1, 8)), constant(unbound())]];
    construct(input, nothing, [[0; 2]; 2], empty::<2, 3>());
}

#[test(should_fail_with = "released blank label")]
fn a_fresh_node_is_no_node_of_the_data() {
    // The node of the data has the number and the scope of the first fresh one.
    let mut node = term(2, 1);
    node.scope = 1;
    let input = Table { len: 1, rows: [[node], [unbound()]] };
    let mut result = empty::<2, 3>();
    result.len = 1;
    result.rows[0] = [term(2, 1), term(1, 8), term(2, 1)];
    construct(input, [[blank(1), constant(term(1, 8)), column(0)]], [[1, 1], [0, 0]], result);
}
