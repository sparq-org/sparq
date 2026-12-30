//! Rising sequences of fields, in the order of their canonical values.

global SHIFT: Field = 0x40000000000000000000000000000000;
// The largest field value in the two parts of a split.
global TOP: [Field; 2] = [0x2833e84879b9709143e1f593f0000000, 0xc19139cb84c680a6e14116da06056174];

/// Numbers that start with a field and grow by the step to each next one. A
/// split of a field or a step is a number at or above zero. The last number is
/// their sum. If that is below the modulus, so are all numbers before it. Then
/// every number is the canonical value of its field, and none is below the
/// number before it.
struct Ascent { sum: [Field; 2] }

impl Ascent {
    fn from(first: Field) -> Self {
        // Safety: checked_split gives the only condition on a split.
        Ascent { sum: checked_split(first, unsafe { parts_of(first) }) }
    }

    // From a to b, which is at least one more if strict.
    fn rise(&mut self, a: Field, b: Field, strict: Field) {
        // Safety: checked_split gives the only condition on a split.
        let step = checked_split(b - a - strict, unsafe { step_of(a, b, strict) });
        self.sum = [self.sum[0] + step[0] + strict, self.sum[1] + step[1]];
    }

    // The sum of at most 2^12 numbers is below the modulus.
    fn end(self) {
        // Safety: a carry that puts both differences in range proves the bound.
        let carry = unsafe { carry_of(self.sum[0]) };
        carry.assert_max_bit_size::<14>();
        (TOP[0] - self.sum[0] + carry * SHIFT).assert_max_bit_size::<126>();
        (TOP[1] - self.sum[1] - carry).assert_max_bit_size::<128>();
    }
}

// Parts of 126 and 128 bits. Many fields have two such splits.
fn checked_split(value: Field, parts: [Field; 2]) -> [Field; 2] {
    parts[0].assert_max_bit_size::<126>();
    parts[1].assert_max_bit_size::<128>();
    assert(parts[0] + parts[1] * SHIFT == value, "parts of a field");
    parts
}

// The assertion here only names what is wrong. It proves nothing.
unconstrained fn step_of(a: Field, b: Field, strict: Field) -> [Field; 2] {
    assert(a.lt(b) | ((strict == 0) & (a == b)), "field order");
    parts_of(b - a - strict)
}

unconstrained fn parts_of(value: Field) -> [Field; 2] {
    let (low, high) = std::field::bn254::decompose(value);
    let base = 0x40000000000000000000000000000000;
    [(low as u128 % base) as Field, high * 4 + (low as u128 / base) as Field]
}

unconstrained fn carry_of(low: Field) -> Field {
    if TOP[0].lt(low) { parts_of(low - TOP[0] + SHIFT - 1)[1] } else { 0 }
}

/// Assert a < b, or a <= b if not strict.
pub(crate) fn assert_order(a: Field, b: Field, strict: bool) {
    let mut ascent = Ascent::from(a);
    ascent.rise(a, b, strict as Field);
    ascent.end();
}

/// Assert that the values rise. Each one is above the value before it where
/// `strict` is one, and not below it where it is zero.
pub(crate) fn assert_rising<let N: u32>(values: [Field; N], strict: [Field; N]) {
    let mut before = [0; N];
    for i in 1..N { before[i] = values[i - 1]; }
    assert_steps(before, values, strict);
}

// Each value rises from the one in `before`. That is the previous value, or
// zero for a value of zero.
fn assert_steps<let N: u32>(before: [Field; N], values: [Field; N], strict: [Field; N]) {
    std::static_assert(N < 0x1000, "values in one ascent");
    if N > 1 {
        let mut ascent = Ascent::from(values[0]);
        for i in 1..N { ascent.rise(before[i], values[i], strict[i]); }
        ascent.end();
    }
}

/// Assert that the first `count` values rise strictly. The others are zero.
pub(crate) fn assert_prefix_rises<let N: u32>(values: [Field; N], count: u32) {
    let mut before = [0; N];
    let mut strict = [0; N];
    for i in 1..N {
        strict[i] = (i < count) as Field;
        before[i] = strict[i] * values[i - 1];
    }
    assert_steps(before, values, strict);
}

/// Assert that the keys rise up to the last live one, where `live` is one. With
/// `strictly` no two of them are equal. The first term that differs decides.
///
/// A term is a field and a tag below 2^42. Equal fields are ordered by their
/// tags. The terms of a key that is not live are zero, and so are those in a
/// column that is not used.
pub(crate) fn assert_keys_rise<let N: u32, let G: u32>(
    keys: [[[Field; 2]; G]; N], live: [Field; N], used: [bool; G], strictly: bool,
) {
    let mut columns = 0;
    let mut only = 0;
    for g in 0..G { if used[g] { columns += 1; only = g; } }
    // The terms that decide between each key and the one before it.
    let mut before = [[0; 2]; N];
    let mut after = [[0; 2]; N];
    let mut strict = [0; N];
    for i in 1..N {
        let mut x = keys[i - 1][only];
        let mut y = keys[i][only];
        for k in 0..G {
            let g = G - 1 - k;
            if (g < only) & used[g] & (keys[i - 1][g] != keys[i][g]) { x = keys[i - 1][g]; y = keys[i][g]; }
        }
        before[i] = [live[i] * x[0], live[i] * x[1]];
        after[i] = y;
        // Safety: a pair whose field does not rise strictly has rising tags.
        strict[i] = unsafe { less(before[i][0], y[0]) } as Field;
        let gap = (1 - strict[i]) * (y[1] - before[i][1] - strictly as Field * live[i]);
        gap.assert_max_bit_size::<42>();
    }
    if columns == 1 {
        assert_steps(before.map(|x: [Field; 2]| x[0]), keys.map(|key: [[Field; 2]; G]| key[only][0]), strict);
    } else {
        for i in 1..N {
            let mut ascent = Ascent::from(before[i][0]);
            ascent.rise(before[i][0], after[i][0], strict[i]);
            ascent.end();
        }
    }
}

unconstrained fn less(a: Field, b: Field) -> bool { a.lt(b) }

global EDGES: [Field; 9] = [0, 1, SHIFT - 1, SHIFT, SHIFT + 1, 0x100000000000000000000000000000000,
    TOP[1] * SHIFT, -2, -1];

#[test]
fn every_pair_in_order_is_accepted() {
    for i in 0..9 { for j in i..9 { assert_order(EDGES[i], EDGES[j], i < j); } }
    assert_rising(EDGES, [1; 9]);
    assert_rising([-1; 9], [0; 9]);
}
// The checks behind the hints: no carry makes up for a sum above the modulus.
unconstrained fn ends(i: u32, j: u32, strict: bool) -> bool {
    let first = parts_of(EDGES[i]);
    let step = parts_of(EDGES[j] - EDGES[i] - strict as Field);
    let low = parts_of(first[0] + step[0] + strict as Field);
    let high = first[1] + step[1] + low[1];
    high.lt(TOP[1]) | ((high == TOP[1]) & !TOP[0].lt(low[0]))
}
#[test]
fn a_sum_below_the_modulus_means_order() {
    for i in 0..9 { for j in 0..9 {
        // Safety: a test of the arithmetic.
        unsafe {
            assert_eq(ends(i, j, true), i < j);
            assert_eq(ends(i, j, false), i <= j);
        }
    } }
}
#[test(should_fail_with="field order")]
fn a_falling_pair_is_refused() { assert_order(5, 4, false); }
#[test(should_fail_with="field order")]
fn an_equal_pair_is_not_strict() { assert_order(5, 5, true); }
#[test(should_fail_with="field order")]
fn the_largest_field_has_no_successor() { assert_order(-1, 0, true); }
#[test(should_fail_with="field order")]
fn a_late_fall_is_refused() { assert_rising([1, 5, 9, 8], [0; 4]); }
fn keys(rows: [[Field; 4]; 3], live: u32, strictly: bool) {
    let mut terms = [[[0; 2]; 3]; 3];
    let mut flags = [0; 3];
    for i in 0..3 {
        terms[i] = [[rows[i][0], rows[i][1]], [0, 0], [rows[i][2], rows[i][3]]];
        flags[i] = (i < live) as Field;
    }
    assert_keys_rise(terms, flags, [true, false, true], strictly);
}
fn prefix(values: [Field; 4], count: u32) { assert_prefix_rises(values, count); }
#[test]
fn a_prefix_can_be_empty_or_full() {
    prefix([0; 4], 0);
    prefix([-1, 0, 0, 0], 1);
    prefix([1, 5, -1, 0], 3);
    prefix([1, 5, -2, -1], 4);
}
#[test(should_fail_with="field order")]
fn a_prefix_rises_strictly() { prefix([1, 5, 5, 0], 3); }

#[test]
fn the_first_term_that_differs_decides() {
    keys([[1, 2, 9, 9], [1, 3, 0, 0], [2, 0, 0, 0]], 3, true);
    keys([[1, 2, 3, 4], [1, 2, 3, 5], [1, 2, 4, 0]], 3, true);
    keys([[1, 2, 3, 4], [1, 2, 3, 4], [0, 0, 0, 0]], 2, false);
}
#[test(should_fail_with="assert_max_bit_size")]
fn equal_keys_do_not_rise_strictly() { keys([[1, 2, 3, 4], [1, 2, 3, 4], [0, 0, 0, 0]], 2, true); }
#[test(should_fail_with="assert_max_bit_size")]
fn a_tag_cannot_fall() { keys([[1, 2, 3, 4], [1, 2, 3, 3], [0, 0, 0, 0]], 2, false); }
#[test(should_fail_with="field order")]
fn a_later_term_cannot_repair_the_first() { keys([[2, 2, 3, 4], [1, 9, 9, 9], [0, 0, 0, 0]], 2, false); }
