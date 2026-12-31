//! `ops_core_list` against the comparison of the value with each constant, and
//! with claims of the holder that are wrong.
use crate::expr_compare::EQ;
use crate::ops_core_expr::marked;
use crate::ops_core_list::{check, Claim, contains, HIGHEST, List, list, LOWEST, ordered_list};
use crate::ops_key_number_tests::{dates, edges};
use crate::ops_value::{decimal_images, DecimalImages, read_time, time_constant, TimeOperand};
use crate::ops_value_tests::{literal, numbers, others, spelled, Spelling, term, Term};
use crate::suite_constants::{
    DT_BOOLEAN, DT_DATE, DT_DATETIME, DT_DATETIMESTAMP, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_INTEGER, DT_STRING,
};
use crate::table::{TermCell, unbound};

// The cell as a value read or the parameter array has it.
unconstrained fn read<let L: u32>(t: Term<L>) -> TermCell {
    let stamp = (t.cell.dt == DT_DATETIMESTAMP) & (t.at.valid | t.at.beyond);
    if stamp | ((t.cell.dt == DT_STRING) & t.ill_typed) { marked(t.cell) } else { t.cell }
}

struct Needle { cell: TermCell, images: DecimalImages, time: TimeOperand<65> }

unconstrained fn value(t: Term<65>) -> Needle {
    let cell = read(t);
    Needle { cell, images: decimal_images(t.raw, cell.dt == DT_FLOAT), time: read_time(cell, t.raw) }
}

unconstrained fn listed<let N: u32>(cells: [TermCell; N], count: u32) -> List<N> {
    list(cells.map(|c: TermCell| time_constant(c)), count)
}

#[inline_never]
unconstrained fn found<let N: u32>(all: List<N>, x: Needle) -> (bool, bool) { contains(all, x.cell, x.images, x.time) }

unconstrained fn cell<let M: u32>(text: str<M>, dt: Field) -> TermCell { read(term::<65>(literal(text, dt))) }
unconstrained fn needle<let M: u32>(text: str<M>, dt: Field) -> Needle { value(term(literal(text, dt))) }

// Whether keys can decide these two, or they are one term.
unconstrained fn decided(x: Term<65>, y: Term<65>) -> bool {
    let long = |t: Term<65>| (t.cell.key_class == 0x7f) & ((t.cell.dt == DT_INTEGER) | (t.cell.dt == DT_DECIMAL));
    let clock = |t: Term<65>| (t.cell.dt == DT_DATETIME) | (t.cell.dt == DT_DATETIMESTAMP);
    let formed = |t: Term<65>| (t.cell.dt == DT_DATE) | clock(t);
    let far = |t: Term<65>| formed(t) & (t.at.valid | t.at.beyond) & ((t.cell.key_class == 0x7f) | (t.cell.dt == DT_DATETIMESTAMP));
    let floating = |t: Term<65>| ((t.cell.dt == DT_FLOAT) | (t.cell.dt == DT_DOUBLE)) & (t.cell.key_class != 0);
    let timed = formed(x) & (x.at.valid | x.at.beyond) & (clock(x) == clock(y));
    (x.cell.enc == y.cell.enc)
        | !((long(y) & (floating(x) | long(x))) | (far(y) & timed) | (x.at.beyond & formed(x) & formed(y)))
}

unconstrained fn agree<let A: u32, let B: u32>(left: [Spelling<65>; A], right: [Spelling<65>; B]) {
    let mut terms: [Term<65>; B] = [term(right[0]); B];
    for j in 1..B { terms[j] = term(right[j]); }
    let cells = terms.map(|t: Term<65>| read(t));
    for i in 0..A {
        let t = term(left[i]);
        let x = value(t);
        let mut expected = [(false, false); B];
        for j in 0..B {
            let (result, error) = spelled(t, terms[j], EQ);
            expected[j] = (result.value & !error, error);
        }
        // Each constant alone, then five of them, in this and in that order.
        for j in 0..B {
            if decided(t, terms[j]) {
                assert(found(listed([cells[j]], 1), x) == expected[j], "one constant");
                assert(found(listed([cells[j]], 0), x) == (false, false), "no constant");
            }
            let mut some = [cells[0]; 5];
            let mut hit = false;
            let mut failed = false;
            let mut clear = true;
            for k in 0..5 {
                let at = (j + k * 7) % B;
                some[if j % 2 == 0 { k } else { 4 - k }] = cells[at];
                hit = hit | expected[at].0;
                failed = failed | expected[at].1;
                clear = clear & decided(t, terms[at]);
            }
            if clear { assert(found(listed(some, 5), x) == (hit, failed & !hit), "five constants"); }
        }
    }
}

#[test]
unconstrained fn a_list_of_numbers_holds_what_equals_one_of_them() { agree(numbers(), numbers()); }

#[test]
unconstrained fn a_list_of_other_literals_holds_what_equals_one_of_them() { agree(others(), others()); }

#[test]
unconstrained fn a_list_of_dates_holds_what_equals_one_of_them() { agree(dates(), dates()); }

#[test]
unconstrained fn a_list_tells_numbers_from_other_literals() {
    agree(numbers(), others());
    agree(others(), numbers());
}

#[test]
unconstrained fn a_list_rounds_as_the_comparison_does() { agree(edges(), edges()); }

#[test]
unconstrained fn an_iri_or_nothing_in_a_list() {
    let mut iri = unbound();
    iri.bound = true;
    iri.kind = 1;
    iri.enc = 7;
    let x = needle("1", DT_INTEGER);
    let other = Needle { cell: iri, images: x.images, time: x.time };
    let none = Needle { cell: unbound(), images: x.images, time: x.time };
    let all = listed([iri, cell("1", DT_INTEGER), cell("a", DT_INTEGER)], 3);
    assert(found(all, other) == (true, false));
    assert(found(all, x) == (true, false));
    assert(found(all, none) == (false, true));
    assert(found(listed([unbound(), iri], 2), none) == (false, true));
    // Nothing is in an empty list, and that is no error.
    assert(found(listed([iri], 0), none) == (false, false));
    assert(found(all, needle("2", DT_INTEGER)) == (false, true));
    iri.enc = 8;
    assert(found(all, Needle { cell: iri, images: x.images, time: x.time }) == (false, false));
    // Another kind or scope is another term.
    iri.enc = 7;
    iri.kind = 2;
    assert(found(all, Needle { cell: iri, images: x.images, time: x.time }) == (false, false));
    iri.kind = 1;
    iri.scope = 1;
    assert(found(all, Needle { cell: iri, images: x.images, time: x.time }) == (false, false));
    assert(found(listed([unbound(), cell("1", DT_INTEGER)], 2), needle("2", DT_INTEGER)) == (false, true));
}

unconstrained fn refused<let M: u32, let N: u32>(x: str<M>, dt: Field, y: str<N>, to: Field) {
    let _ = found(listed([cell(y, to)], 1), needle(x, dt));
}

#[test(should_fail_with="comparison without a lexical form")]
unconstrained fn a_long_constant_and_a_double() {
    refused("0.1", DT_DOUBLE, "0.0000000000000000000000001", DT_DECIMAL);
}
#[test(should_fail_with="comparison without a lexical form")]
unconstrained fn two_long_numbers() {
    refused("0.00000000000000000000000010", DT_DECIMAL, "0.0000000000000000000000001", DT_DECIMAL);
}
#[test(should_fail_with="comparison without a lexical form")]
unconstrained fn a_long_date_constant() { refused("2024-02-29", DT_DATE, "2024-02-29Z", DT_DATE); }
#[test(should_fail_with="comparison without a lexical form")]
unconstrained fn a_long_time_constant_and_a_long_time() {
    refused("2024-02-29T00:00:00.000001Z", DT_DATETIME, "2024-02-29T00:00:00Z", DT_DATETIMESTAMP);
}
#[test(should_fail_with="calendar range")]
unconstrained fn a_time_outside_the_timeline() {
    refused("999999999999999999-01-01T00:00:00Z", DT_DATETIME, "2024-02-29T00:00:00Z", DT_DATETIME);
}

#[test(should_fail_with="calendar range")]
unconstrained fn a_date_outside_the_timeline() {
    refused("999999999999999999-01-01", DT_DATE, "2024-02-29", DT_DATE);
}

// The list is 1, 2.0, 5e-1 as a double, 5e-1 as a float, a date and "true".
unconstrained fn sample() -> List<6> {
    listed(
        [
            cell("2.0", DT_DECIMAL), cell("1", DT_INTEGER), cell("5e-1", DT_DOUBLE), cell("5e-1", DT_FLOAT),
            cell("2024-02-29", DT_DATE), cell("true", DT_BOOLEAN),
        ],
        6,
    )
}

unconstrained fn claimed<let M: u32>(text: str<M>, dt: Field, claim: Claim) {
    let x = needle(text, dt);
    let _ = check(sample(), x.cell, x.images, x.time, claim);
}

unconstrained fn key<let M: u32>(text: str<M>, dt: Field) -> Field { cell(text, dt).key }

unconstrained fn half() -> Field { key("5e-1", DT_DOUBLE) }

unconstrained fn nothing() -> Claim { Claim { found: false, at: 0, place: 0, float: 0, double: 0 } }

unconstrained fn exactly(value: Field) -> Claim { Claim { found: false, at: 0, place: 0, float: value, double: value } }

#[test]
unconstrained fn honest_claims_pass() {
    let one = key("1", DT_DOUBLE);
    claimed("1", DT_INTEGER, Claim { found: true, at: 1, place: 0, float: one, double: one });
    claimed("0.5", DT_DECIMAL, Claim { found: true, at: 2, place: 0, float: half(), double: half() });
    claimed("0.5", DT_DECIMAL, Claim { found: true, at: 3, place: 0, float: half(), double: half() });
    claimed("1", DT_DOUBLE, Claim { found: true, at: 1, place: 1, float: 0, double: 0 });
    claimed("1.5", DT_DOUBLE, Claim { found: false, at: 0, place: 1, float: 0, double: 0 });
    claimed("7", DT_DOUBLE, Claim { found: false, at: 0, place: 2, float: 0, double: 0 });
    claimed("a", DT_STRING, nothing());
}

#[test(should_fail_with="constant of the list")]
unconstrained fn an_equal_term_is_not_hidden() { claimed("1", DT_INTEGER, exactly(key("1", DT_DOUBLE))); }
#[test(should_fail_with="constant of the list")]
unconstrained fn an_equal_value_is_not_hidden() { claimed("+1.00", DT_DECIMAL, exactly(key("1", DT_DOUBLE))); }
#[test(should_fail_with="constant of the list")]
unconstrained fn an_equal_truth_value_is_not_hidden() { claimed("1", DT_BOOLEAN, nothing()); }
#[test(should_fail_with="constant of the list")]
unconstrained fn an_equal_image_is_not_hidden() { claimed("0.5", DT_DECIMAL, exactly(half())); }
#[test(should_fail_with="constant of the list")]
unconstrained fn an_equal_string_is_not_hidden() {
    let x = needle("a", DT_STRING);
    let _ = check(listed([cell("a", DT_STRING)], 1), x.cell, x.images, x.time, nothing());
}
#[test]
unconstrained fn two_differences_do_not_cancel() {
    let x = needle("a", DT_STRING);
    let mut near = x.cell;
    // The tag of a scope counts in steps of sixteen.
    near.scope += 1;
    for shift in [16, -16] {
        near.enc = x.cell.enc + shift;
        assert(check(listed([near], 1), x.cell, x.images, x.time, nothing()) == (false, false));
    }
}
#[test(should_fail_with="exact number below")]
unconstrained fn an_exact_number_at_the_place_is_not_hidden() {
    claimed("1", DT_DOUBLE, Claim { found: false, at: 0, place: 1, float: 0, double: 0 });
}
#[test(should_fail_with="exact number above")]
unconstrained fn an_exact_number_behind_the_place_is_not_hidden() {
    claimed("1", DT_DOUBLE, Claim { found: false, at: 0, place: 0, float: 0, double: 0 });
}
#[test(should_fail_with="exact number above")]
unconstrained fn an_exact_number_is_not_passed_over() {
    claimed("7", DT_DOUBLE, Claim { found: false, at: 0, place: 1, float: 0, double: 0 });
}
#[test(should_fail_with="exact number below")]
unconstrained fn a_smaller_value_has_no_later_place() {
    claimed("0", DT_DOUBLE, Claim { found: false, at: 0, place: 2, float: 0, double: 0 });
}
#[test(should_fail_with="constant of the list")]
unconstrained fn another_constant_is_not_equal() {
    let one = key("1", DT_DOUBLE);
    claimed("1", DT_INTEGER, Claim { found: true, at: 0, place: 0, float: one, double: one });
}
#[test(should_fail_with="constant of the list")]
unconstrained fn the_place_says_nothing_about_an_exact_number() {
    let one = key("1", DT_DOUBLE);
    claimed("1", DT_INTEGER, Claim { found: true, at: 0, place: 2, float: one, double: one });
}
#[test(should_fail_with="constant of the list")]
unconstrained fn the_place_says_nothing_about_another_term() {
    claimed("a", DT_STRING, Claim { found: true, at: 0, place: 2, float: 0, double: 0 });
}
#[test(should_fail_with="constant of the list")]
unconstrained fn an_exact_number_beside_the_place_is_not_equal() {
    claimed("1.5", DT_DOUBLE, Claim { found: true, at: 1, place: 1, float: 0, double: 0 });
}
#[test(should_fail_with="constant of the list")]
unconstrained fn an_equal_exact_number_is_the_named_one() {
    claimed("1", DT_DOUBLE, Claim { found: true, at: 0, place: 1, float: 0, double: 0 });
}
#[test(should_fail_with="constant of the list")]
unconstrained fn a_constant_behind_the_count_is_not_in_the_list() {
    let x = needle("1", DT_INTEGER);
    let one = key("1", DT_DOUBLE);
    let _ = check(
        listed([cell("2", DT_INTEGER), cell("1", DT_INTEGER)], 1), x.cell, x.images, x.time,
        Claim { found: true, at: 1, place: 0, float: one, double: one },
    );
}
#[test(should_fail_with="binary64 image of an exact number")]
unconstrained fn a_wrong_binary64_image() {
    claimed("0.5", DT_DECIMAL, Claim { found: false, at: 0, place: 0, float: half(), double: key("1", DT_DOUBLE) });
}
#[test(should_fail_with="binary32 image of an exact number")]
unconstrained fn a_wrong_binary32_image() {
    claimed("0.5", DT_DECIMAL, Claim { found: false, at: 0, place: 0, float: key("1", DT_DOUBLE), double: half() });
}

unconstrained fn ordered(edit: fn(&mut [Field; 4]) -> ()) {
    let constants = [cell("2", DT_INTEGER), cell("1", DT_INTEGER)].map(|c: TermCell| time_constant(c));
    let mut order = [LOWEST, constants[1].cell.key, constants[0].cell.key, HIGHEST];
    edit(&mut order);
    let _ = ordered_list(constants, 2, order);
}

#[test]
unconstrained fn the_order_of_the_constants_passes() { ordered(|_| {}); }
#[test(should_fail_with="class of a constant")]
unconstrained fn the_class_of_a_constant_fixes_its_datatype() {
    let mut half = cell("5e-1", DT_DOUBLE);
    half.dt = DT_DECIMAL;
    let _ = listed([half], 1);
}
#[test(should_fail_with="exact constant")]
unconstrained fn every_exact_constant_has_a_place() { ordered(|order| { order[1] = order[2]; }); }
#[test(should_fail_with="lower end of the constants")]
unconstrained fn the_lower_end_is_no_constant() { ordered(|order| { order[0] = order[1]; }); }
#[test(should_fail_with="upper end of the constants")]
unconstrained fn the_upper_end_is_no_constant() { ordered(|order| { order[3] = order[2]; }); }
#[test(should_fail)]
unconstrained fn the_constants_are_in_order() {
    ordered(|order| {
        let first = order[1];
        order[1] = order[2];
        order[2] = first;
    });
}
