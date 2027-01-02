use crate::ops_construct::{blank, column, constant, construct};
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

#[test(should_fail_with = "CONSTRUCT blank identity")]
fn collapsed_solutions() {
    let mut result = empty::<2, 3>();
    result.len = 1;
    result.rows[0] = graph().rows[0];
    construct(bag(), [[blank(1), constant(term(1, 8)), column(0)]], [[1, 0]; 2], result);
}

#[test(should_fail_with = "CONSTRUCT blank identity")]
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
