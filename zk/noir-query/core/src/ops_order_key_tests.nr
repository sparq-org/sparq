//! The orders of ORDER BY, MIN and MAX on lists of terms in their order.
use crate::ops_core_suite::table_cell;
use crate::ops_order_key::{canonical_words, check_noncharacters, compare, compare_at, CLASS, noncharacters, RANKS, spelling, Spelling, UNITS, valid_string, value};
use crate::ops_sequence::test_opening;
use crate::suite_constants::{
    DT_BOOLEAN, DT_DATE, DT_DATETIME, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_INTEGER, DT_LANGSTRING, DT_STRING,
};
use crate::suite_entry::BoundedTermOpening;
use crate::table::TermCell;
use std::collections::bounded_vec::BoundedVec;

#[test]
fn words_hold_a_class_and_twenty_seven_characters() {
    assert_eq(UNITS[0] * 512, CLASS);
    assert_eq(UNITS[26], 1);
}

#[test]
fn the_first_different_word_decides() {
    assert_eq(compare([1, 2, 3], [1, 2, 3]), (false, true));
    assert_eq(compare([1, 2, 3], [1, 3, 0]), (true, false));
    assert_eq(compare([2, 0, 0], [1, 9, 9]), (false, false));
    let top = CLASS * 512 - 1;
    assert_eq(compare([0], [top]), (true, false));
    assert_eq(compare([top], [0]), (false, false));
    assert_eq(compare([], []), (false, true));
}

#[test(should_fail_with = "difference of two keys")]
fn a_later_difference_is_no_claim() { let _ = compare_at([1, 5], [2, 1], [false, true], false, false); }
#[test(should_fail_with = "difference of two keys")]
fn different_words_are_not_equal() { let _ = compare_at([1, 5], [1, 6], [false, false], false, true); }
#[test(should_fail_with = "difference of two keys")]
fn two_differences_are_no_claim() { let _ = compare_at([1, 5], [2, 6], [true, true], true, false); }
#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_smaller_word_is_not_larger() { let _ = compare_at([1, 5], [1, 6], [false, true], false, false); }
#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_larger_word_is_not_smaller() { let _ = compare_at([1, 6], [1, 5], [false, true], true, false); }
#[test(should_fail_with = "call to assert_max_bit_size")]
fn equal_words_have_no_difference() { let _ = compare_at([1, 5], [1, 5], [false, true], false, false); }

// The start of a written character: an escape has a backslash, its letter and
// its digits.
fn start(b: u8) -> u32 {
    let mut letter: u8 = 0;
    let mut digits: u8 = 0;
    if (b < 32) | (b == 127) { letter = 117; digits = b; }
    let short: [(u8, u8); 5] = [(8, 98), (9, 116), (10, 110), (12, 102), (13, 114)];
    for pair in short { if b == pair.0 { letter = pair.1; digits = 0; } }
    if (b == 34) | (b == 92) { letter = b; }
    if letter != 0 { 92 * 65536 + letter as u32 * 256 + digits as u32 } else { b as u32 * 65536 }
}

#[test]
unconstrained fn ranks_follow_the_written_characters() {
    let end = 34 * 65536;
    let noncharacter = 92 * 65536 + 117 * 256 + 190;
    for a in 0..256 {
        let x = start(a as u8);
        assert(RANKS[a].lt(512) & (RANKS[a] != 0));
        for b in 0..256 { assert_eq(RANKS[a].lt(RANKS[b]), x < start(b as u8)); }
        assert((RANKS[a].lt(crate::ops_order_key::LITERAL_END) == (x < end)) & (RANKS[a] != crate::ops_order_key::LITERAL_END));
        assert((RANKS[a].lt(crate::ops_order_key::NONCHARACTER) == (x < noncharacter)) & (RANKS[a] != crate::ops_order_key::NONCHARACTER));
    }
}

fn literal(text: [u8; 8], len: u32, dt: Field, datatype: [u8; 8], tag: [u8; 4], tag_len: u32) -> (TermCell, BoundedTermOpening<8, 8, 4>) {
    let mut cell = crate::table::unbound();
    cell.bound = true;
    cell.kind = 3;
    cell.dt = dt;
    let mut datatype_len = 0;
    for b in datatype { if b != 0 { datatype_len = datatype_len + 1; } }
    (cell, BoundedTermOpening {
        bound: true, kind: 3, lexical: text, lexical_len: len, datatype, datatype_len,
        language: tag, language_len: tag_len, key: [0; 31],
    })
}

fn resource(kind: u8, text: [u8; 8], len: u32) -> (TermCell, BoundedTermOpening<8, 8, 4>) {
    let (mut cell, mut raw) = literal(text, len, 0, [0; 8], [0; 4], 0);
    cell.kind = kind;
    raw.kind = kind;
    (cell, raw)
}

// The words of a value key for a text of capacity L.
struct Key<let L: u32> { words: [Field; L / 27 + 5] }

fn assert_order<let R: u32, let L: u32>(keys: [(Key<L>, u32); R]) {
    assert_places(keys.map(|k: (Key<L>, u32)| (k.0.words, k.1)));
}

// Compare every pair of a list. The second part of an entry is its place.
fn assert_places<let R: u32, let N: u32>(keys: [([Field; N], u32); R]) {
    for a in keys { for b in keys {
        let (before, tied) = compare(a.0, b.0);
        assert_eq(before, a.1 < b.1);
        assert_eq(tied, a.1 == b.1);
    } }
}

#[test]
unconstrained fn canonical_order_of_written_terms() {
    let string = |text: [u8; 8], len: u32| literal(text, len, DT_STRING, [120, 0, 0, 0, 0, 0, 0, 0], [0; 4], 0);
    let tagged = |tag: [u8; 4], len: u32| literal([97, 0, 0, 0, 0, 0, 0, 0], 1, DT_LANGSTRING, [121, 0, 0, 0, 0, 0, 0, 0], tag, len);
    let typed = |text: [u8; 8], len: u32, name: [u8; 8]| literal(text, len, 5, name, [0; 4], 0);
    let terms = [
        (crate::table::unbound(), std::mem::zeroed()),
        resource(2, [0; 8], 0),
        resource(1, [97, 33, 0, 0, 0, 0, 0, 0], 2),   // <a!>
        resource(1, [97, 0, 0, 0, 0, 0, 0, 0], 1),    // <a>
        resource(1, [97, 98, 0, 0, 0, 0, 0, 0], 2),   // <ab>
        string([97, 32, 0, 0, 0, 0, 0, 0], 2),        // "a "
        string([97, 33, 0, 0, 0, 0, 0, 0], 2),        // "a!"
        string([97, 0, 0, 0, 0, 0, 0, 0], 1),         // "a"
        tagged([100, 101, 0, 0], 2),                  // "a"@de
        tagged([100, 101, 45, 97], 4),                // "a"@de-a
        typed([97, 0, 0, 0, 0, 0, 0, 0], 1, [98, 45, 0, 0, 0, 0, 0, 0]), // "a"^^<b->
        typed([97, 0, 0, 0, 0, 0, 0, 0], 1, [98, 0, 0, 0, 0, 0, 0, 0]),  // "a"^^<b>
        string([97, 90, 0, 0, 0, 0, 0, 0], 2),        // "aZ"
        string([97, 34, 0, 0, 0, 0, 0, 0], 2),        // "a\""
        string([97, 92, 0, 0, 0, 0, 0, 0], 2),        // "a\\"
        string([97, 8, 0, 0, 0, 0, 0, 0], 2),         // "a\b"
        string([97, 10, 0, 0, 0, 0, 0, 0], 2),        // "a\n"
        string([97, 9, 0, 0, 0, 0, 0, 0], 2),         // "a\t"
        string([97, 0, 0, 0, 0, 0, 0, 0], 2),         // "a\u0000"
        string([97, 0, 1, 0, 0, 0, 0, 0], 3),         // "a\u0000\u0001"
        string([97, 1, 0, 0, 0, 0, 0, 0], 2),         // "a\u0001"
        string([97, 127, 0, 0, 0, 0, 0, 0], 2),       // "a\u007F"
        string([97, 239, 191, 190, 0, 0, 0, 0], 4),   // "a\uFFFE"
        string([97, 239, 191, 191, 0, 0, 0, 0], 4),   // "a\uFFFF"
        string([97, 97, 0, 0, 0, 0, 0, 0], 2),        // "aa"
        string([97, 239, 190, 128, 0, 0, 0, 0], 4),   // "a" U+FF80
        string([97, 239, 191, 189, 0, 0, 0, 0], 4),   // "a" U+FFFD
    ];
    let mut keys = [([0; 2], 0); 27];
    for i in 0..27 {
        let (c, raw) = terms[i];
        let s: Spelling<1, 1> = spelling(c, raw);
        keys[i] = (canonical_words(c, s), i);
    }
    assert_places(keys);
}

fn plain<let L: u32>(text: [u8; L], len: u32) -> [Field; L / 27 + 1] {
    let (c, mut raw) = literal([0; 8], 0, DT_STRING, [0; 8], [0; 4], 0);
    let raw = BoundedTermOpening {
        bound: true, kind: 3, lexical: text, lexical_len: len, datatype: raw.datatype, datatype_len: 0,
        language: raw.language, language_len: 0, key: raw.key,
    };
    let s: Spelling<L / 27 + 1, 1> = spelling(c, raw);
    s.plain
}

#[test]
unconstrained fn string_order_puts_prefixes_first() {
    let terms = [([0; 3], 0), ([97, 0, 0], 1), ([97, 0, 0], 2), ([97, 0, 98], 3), ([97, 98, 0], 2)];
    let mut keys = [([0; 1], 0); 5];
    for i in 0..5 { keys[i] = (plain(terms[i].0, terms[i].1), i); }
    assert_places(keys);
}

#[test]
unconstrained fn texts_of_every_length_fill_their_words() {
    // Each text extends the one before it, over the end of two words.
    let mut keys = [([0; 3], 0); 61];
    let mut text = [0; 60];
    for i in 0..61 {
        keys[i] = (plain(text, i), i);
        if i < 60 { text[i] = 200 - i as u8; }
    }
    assert_places(keys);
}

#[test]
fn strings_without_xml_characters_are_not_valid() {
    assert(valid_string([97, 0, 0], 1) & valid_string([0; 3], 0));
    assert(valid_string([239, 191, 189], 3));
    assert(!valid_string([97, 0, 0], 2) & !valid_string([97, 0, 98], 3));
    assert(!valid_string([239, 191, 190], 3) & !valid_string([97, 239, 191, 191], 4));
    assert_eq(noncharacters([97, 239, 191, 191, 239, 191, 190, 239, 191]), [false, true, false, false, true, false, false, false, false]);
}

#[test(should_fail_with = "noncharacter")]
fn a_noncharacter_cannot_be_kept_back() { check_noncharacters([239, 191, 190, 0], [false; 4]); }
#[test(should_fail_with = "noncharacter")]
fn the_other_noncharacter_cannot_be_kept_back() { check_noncharacters([97, 239, 191, 191], [false; 4]); }
#[test(should_fail_with = "noncharacter")]
fn a_character_is_no_noncharacter() { check_noncharacters([239, 191, 189, 0], [true, false, false, false]); }
#[test(should_fail_with = "noncharacter")]
fn no_noncharacter_starts_in_the_last_two_bytes() { check_noncharacters([97, 97, 239, 191], [false, false, true, false]); }

fn typed<let L: u32, let D: u32, let M: u32>(
    text: [u8; M], datatype: [u8; D], dt: Field, absolute: bool,
) -> Key<L> {
    let mut bytes = [0; L];
    for i in 0..M { bytes[i] = text[i]; }
    let raw = test_opening(bytes, M, datatype, dt);
    Key { words: value(table_cell(crate::suite_entry::open_bounded_cell(raw, 0)), raw, absolute).words }
}
fn exact<let L: u32, let M: u32>(text: str<M>) -> Key<L> {
    typed::<L, _, M>(text.as_bytes(), "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), DT_DECIMAL, false)
}
fn whole<let L: u32, let M: u32>(text: str<M>) -> Key<L> {
    typed::<L, _, M>(text.as_bytes(), "http://www.w3.org/2001/XMLSchema#integer".as_bytes(), DT_INTEGER, false)
}
fn double<let L: u32, let M: u32>(text: str<M>) -> Key<L> {
    typed::<L, _, M>(text.as_bytes(), "http://www.w3.org/2001/XMLSchema#double".as_bytes(), DT_DOUBLE, false)
}
fn float<let L: u32, let M: u32>(text: str<M>) -> Key<L> {
    typed::<L, _, M>(text.as_bytes(), "http://www.w3.org/2001/XMLSchema#float".as_bytes(), DT_FLOAT, false)
}
fn time<let L: u32, let M: u32>(text: str<M>) -> Key<L> {
    typed::<L, _, M>(text.as_bytes(), "http://www.w3.org/2001/XMLSchema#dateTime".as_bytes(), DT_DATETIME, false)
}
fn class<let N: u32>(words: [Field; N]) -> u8 {
    let bytes = words[0].to_be_bytes::<32>();
    bytes[0] * 32 + bytes[1] / 8
}

#[test]
unconstrained fn numbers_of_all_types_have_one_order() {
    assert_order([
        (double::<48, _>("-INF"), 0), (float("-1E39"), 0), (double("-1E309"), 0),
        (double("-1E39"), 1),
        (whole("-9007199254740993"), 2),
        (double("-9007199254740993E0"), 3), (whole("-9007199254740992"), 3),
        (exact("-9007199254740991.75"), 4), (exact("-9007199254740991.5"), 5),
        (double("-0.1"), 6), (exact("-0.1"), 7),
        (exact("-0.0000000000000000000000000000000000000001"), 8),
        (exact("-0.0"), 9), (whole("0"), 9), (whole("-0"), 9), (float("-0"), 9), (double("0E5"), 9), (double("1E-400"), 9),
        (double("4.9406564584124654e-324"), 10), (float("1.401298464324817e-45"), 11),
        (exact("0.1"), 12), (exact("+00.100"), 12), (double("0.1"), 13), (float("0.1"), 14),
        (exact("0.5"), 15), (float("0.5"), 15), (double("5E-1"), 15),
        (whole("1"), 16), (double("0.99999999999999999999"), 16),
        (exact("1.0000000000000000000000001"), 17), (exact("1.0000000000000000000000002"), 18),
        (double("1.0000000000000002"), 19),
        (whole("16777216"), 20), (float("16777217"), 20), (whole("16777217"), 21), (float("16777219"), 22),
        (whole("9007199254740992"), 23), (double("9007199254740993"), 23),
        (whole("9007199254740993"), 24), (exact("9007199254740993.5"), 25), (whole("9007199254740994"), 26),
        (float("3.4028234663852886e38"), 27), (whole("340282346638528859811704183484516925440"), 27),
        (double("1E39"), 28), (double("1.7976931348623157e308"), 29),
        (double("1.7976931348623159e308"), 30), (float("1E39"), 30), (float("INF"), 30), (double("+INF"), 30),
    ]);
}

#[test]
unconstrained fn long_numbers_compare_by_all_their_digits() {
    // The texts differ in their first digit, their sign and their last place.
    let key = |start: [u8; 3], last: u8| {
        let mut text = [48; 84];
        for i in 0..3 { text[i] = start[i]; }
        text[83] = last;
        typed::<84, 40, 84>(text, "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), DT_DECIMAL, false)
    };
    let (below, small, large) = ("-1.".as_bytes(), "0.0".as_bytes(), "1.0".as_bytes());
    assert_order([
        (key(below, 50), 0), (key(below, 49), 1), (key(below, 48), 2),
        (key(small, 48), 3), (key(small, 49), 4), (key(small, 50), 5),
        (key(large, 48), 6), (key(large, 49), 7), (key(large, 50), 8),
        (whole("-1"), 2), (double("0"), 3), (exact("1"), 6),
    ]);
}

#[test]
unconstrained fn exact_numbers_can_lie_outside_the_finite_range() {
    let xsd = "http://www.w3.org/2001/XMLSchema#decimal".as_bytes();
    let key = |text: [u8; 340]| typed::<340, 40, 340>(text, xsd, DT_DECIMAL, false);
    let mut large = [48; 340];
    large[0] = 57;
    let huge = key(large);
    large[339] = 49;
    let more = key(large);
    large[0] = 45;
    large[1] = 57;
    let least = key(large);
    let mut small = [48; 340];
    small[1] = 46;
    let zero = key(small);
    small[339] = 49;
    let tiny = key(small);
    small[0] = 45;
    small[1] = 48;
    small[2] = 46;
    let below = key(small);
    assert_order([
        (double::<340, _>("-INF"), 0), (least, 1), (double("-1E308"), 2), (below, 3), (zero, 4), (double("-0"), 4),
        (tiny, 5), (double("4.9E-324"), 6), (double("1E308"), 7), (huge, 8), (more, 9), (double("INF"), 10),
    ]);
}

#[test]
unconstrained fn instants_compare_by_all_their_places() {
    assert_order([
        (time::<48, _>("-0001-12-31T23:59:59.9"), 0),
        (time("2024-01-01T23:59:59.99999999999999999999999Z"), 1),
        // A dateTime without a timezone is read in UTC.
        (time("2024-01-02T00:00:00"), 2), (time("2024-01-02T05:45:00.000+05:45"), 2), (time("2024-01-01T24:00:00Z"), 2),
        (time("2024-01-02T00:00:00.0001"), 3),
        (time("2024-01-02T05:45:00.001+05:45"), 4),
        (time("2024-01-02T00:00:00.002"), 5), (time("2024-01-02T00:00:00.00200000Z"), 5), (time("2024-01-02T00:00:00.0020-00:00"), 5),
        (time("2024-01-02T00:00:00.00200000000000000000001Z"), 6),
        (time("2024-01-02T00:00:00.1"), 7), (time("2024-01-02T00:00:01"), 8), (time("12024-01-02T00:00:00.5"), 9), (time("12024-01-02T00:00:00.50001"), 10),
    ]);
    assert_order([
        (time::<120, _>("2024-01-02T00:00:00.002"), 0), (time("2024-01-02T00:00:00.0020-00:00"), 0),
        (time("2024-01-02T00:00:00.002000000000000000000000000000000000000000000000000000000000000000000000000000000001Z"), 1),
        (time("2024-01-02T00:00:00.002000000000000000000000000000000000000000000000000000000000000000000000000000000002Z"), 2),
        (time("2024-01-02T00:00:00.003"), 3), (time("2024-01-02T00:00:01"), 4),
    ]);
}

#[test]
unconstrained fn values_follow_their_classes() {
    let string = "http://www.w3.org/2001/XMLSchema#string".as_bytes();
    let boolean = "http://www.w3.org/2001/XMLSchema#boolean".as_bytes();
    let date = "http://www.w3.org/2001/XMLSchema#date".as_bytes();
    let stamp = "http://www.w3.org/2001/XMLSchema#dateTimeStamp".as_bytes();
    // A dateTimeStamp is ordered by its spelling, whatever its year.
    let stamp_name = crate::term_ids::datatype(BoundedVec::<u8, 46>::from_array(stamp));
    assert_order([
        (double::<48, _>("1E0"), 0),
        (typed("".as_bytes(), string, DT_STRING, false), 1),
        (typed("no".as_bytes(), string, DT_STRING, false), 2),
        (typed("f".as_bytes(), boolean, DT_BOOLEAN, false), 14),
        (typed("false".as_bytes(), boolean, DT_BOOLEAN, false), 3), (typed("0".as_bytes(), boolean, DT_BOOLEAN, false), 3),
        (typed("1".as_bytes(), boolean, DT_BOOLEAN, false), 4), (typed("true".as_bytes(), boolean, DT_BOOLEAN, false), 4),
        (time("1970-01-01T00:00:00Z"), 5),
        (typed("0001-01-01".as_bytes(), date, DT_DATE, false), 6), (typed("2024-02-29Z".as_bytes(), date, DT_DATE, false), 7),
        // All others by their written form.
        (double("-1E++020"), 8), (typed("2024-02-30".as_bytes(), date, DT_DATE, false), 9),
        (typed("999999999999-01-01T00:00:00Z".as_bytes(), stamp, stamp_name, false), 10),
        (double("NaN"), 11), (typed([97, 32], stamp, stamp_name, false), 12),
        (typed([97, 0], string, DT_STRING, false), 13), (typed("f".as_bytes(), boolean, DT_BOOLEAN, false), 14),
    ]);
}

#[test]
unconstrained fn absolute_values_follow_their_classes() {
    let xsd = "http://www.w3.org/2001/XMLSchema#integer".as_bytes();
    let absolute = |text: [u8; 4]| typed::<48, _, _>(text, xsd, DT_INTEGER, true);
    let text = |bytes: [u8; 4]| typed::<48, _, _>(bytes, "http://www.w3.org/2001/XMLSchema#string".as_bytes(), DT_STRING, true);
    let real = |text: [u8; 4]| typed::<48, _, _>(text, "http://www.w3.org/2001/XMLSchema#double".as_bytes(), DT_DOUBLE, true);
    let tenth = typed::<48, _, _>("-0.1".as_bytes(), "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), DT_DECIMAL, true);
    assert_order([
        (text("text".as_bytes()), 0), (real("-0E0".as_bytes()), 1), (absolute("-000".as_bytes()), 1),
        (tenth, 2), (real("-0.1".as_bytes()), 3), (exact("0.10000000000000001"), 4),
        (absolute("-002".as_bytes()), 5), (absolute("0002".as_bytes()), 5), (absolute("0011".as_bytes()), 6),
        (absolute("-012".as_bytes()), 7), (real("-INF".as_bytes()), 8),
        (typed("NaN".as_bytes(), "http://www.w3.org/2001/XMLSchema#double".as_bytes(), DT_DOUBLE, true), 9),
    ]);
}

pub(crate) fn far_date(absolute: bool) -> (TermCell, bool, u8) {
    let dt = "http://www.w3.org/2001/XMLSchema#date".as_bytes();
    let text = "999999999999-01-01".as_bytes();
    let mut raw = crate::ops_core_profile::empty::<65>();
    raw.bound = true;
    raw.kind = 3;
    for i in 0..text.len() { raw.lexical[i] = text[i]; }
    raw.lexical_len = text.len();
    for i in 0..dt.len() { raw.datatype[i] = dt[i]; }
    raw.datatype_len = dt.len();
    raw.key[0] = crate::suite_constants::CLASS_UNREPRESENTABLE;
    let cell = table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let place = value(cell, raw, absolute);
    (cell, place.beyond, class(place.words))
}

#[test]
fn absolute_order_ignores_a_date_outside_the_timeline() {
    assert_eq((far_date(true).1, far_date(true).2), (false, 0));
    assert(far_date(false).1);
}

fn absolute_integer<let M: u32>(text: str<M>) -> u8 {
    class(typed::<48, _, M>(text.as_bytes(), "http://www.w3.org/2001/XMLSchema#integer".as_bytes(), DT_INTEGER, true).words)
}

#[test(should_fail_with = "exact number range")]
fn absolute_order_refuses_an_integer_outside_128_bits() {
    let _ = absolute_integer("170141183460469231731687303715884105728");
}
#[test(should_fail_with = "exact number range")]
fn absolute_order_refuses_the_least_integer() {
    let _ = absolute_integer("-170141183460469231731687303715884105728");
}
#[test]
fn absolute_order_admits_every_integer_whose_result_fits() {
    assert_eq(absolute_integer("-170141183460469231731687303715884105727"), 3);
}

// Even a well-shaped comparison key committed alongside the spelling must
// follow from it. Supply the key of one for another number.
fn keyed_as_one<let M: u32, let D: u32>(text: str<M>, one: str<M>, datatype: [u8; D], dt: Field) {
    let mut raw = test_opening(text.as_bytes(), M, datatype, dt);
    raw.key = test_opening(one.as_bytes(), M, datatype, dt).key;
    let _ = value(table_cell(crate::suite_entry::open_bounded_cell(raw, 0)), raw, false);
}
#[test(should_fail_with = "IEEE key differs from lexical form")]
fn a_supplied_ieee_key_must_match() {
    keyed_as_one("0.1", "1.0", "http://www.w3.org/2001/XMLSchema#double".as_bytes(), DT_DOUBLE);
}
#[test(should_fail_with = "numeric key differs from lexical form")]
fn a_supplied_exact_key_must_match() {
    keyed_as_one("0.1", "1.0", "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), DT_DECIMAL);
}
#[test(should_fail_with = "boolean key differs from lexical form")]
fn a_supplied_boolean_key_must_match() {
    keyed_as_one("0", "1", "http://www.w3.org/2001/XMLSchema#boolean".as_bytes(), DT_BOOLEAN);
}

#[test]
fn time_boundaries() {
    let instant = |s: [u8; 28]| crate::ops_calendar::moment(BoundedVec::<u8, 64>::from_array(s), false, false);
    let last = instant("292277026596-12-04T15:30:07Z".as_bytes());
    assert(last.valid & (last.second == 0xffffffffffffffff));
    let late = instant("292277026596-12-04T15:30:08Z".as_bytes());
    assert(!late.valid & late.beyond & !last.beyond);
    let bad = instant("292277026596-13-04T15:30:08Z".as_bytes());
    assert(!bad.valid & !bad.beyond);
    // Whole seconds must fit before AND after applying the timezone.
    let overflow = "292277026596-12-04T15:30:07-00:01".as_bytes();
    assert(!crate::ops_calendar::moment(BoundedVec::<u8, 64>::from_array(overflow), false, false).valid);
    let early = "-292277022657-01-27T08:29:52Z".as_bytes();
    assert(!crate::ops_calendar::moment(BoundedVec::<u8, 64>::from_array(early), false, false).valid);
    let first = "-292277022657-01-28T00:00:00Z".as_bytes();
    let next = crate::ops_calendar::moment(BoundedVec::<u8, 64>::from_array(first), false, false);
    assert(next.valid & (next.second == 55808));
}
