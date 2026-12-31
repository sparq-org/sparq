//! Adapts authenticated suite keys to the shared expression gadgets.
//! Value comparisons use checked keys and authenticated lexical openings.

use crate::table::{TermCell, Table, unbound};
use crate::ops_core::Boolean;
use crate::suite_constants::{
    DT_STRING, DT_LANGSTRING, DT_DATE, DT_DATETIME, DT_DATETIMESTAMP, DT_INTEGER, DT_DECIMAL,
    DT_DOUBLE, DT_FLOAT, DT_BOOLEAN,
};
use crate::expr_core::{Lane, truth};
use crate::{expr_core, expr_compare};

// The constants that one IN list can have.
global LIST: u32 = 16;

pub struct Step {
    pub op: u8,
    pub a: u32,
    pub b: u32,
    pub parameter: u32,
    pub comparison: u8,
}
struct Value {
    term: TermCell,
    boolean: (Lane<bool>, bool),
    is_boolean: bool,
}
fn error() -> Value { boolean(truth(false, true)) }
fn boolean(value: (Lane<bool>, bool)) -> Value {
    Value { term: unbound(), boolean: value, is_boolean: true }
}
fn term(value: TermCell) -> Value {
    Value { term: value, boolean: truth(false, true), is_boolean: false }
}

pub(crate) fn numeric_class(c: TermCell) -> bool {
    let numeric = crate::term_key::integer_datatype(c.dt)
        | (c.dt == DT_DECIMAL) | (c.dt == DT_DOUBLE) | (c.dt == DT_FLOAT);
    (c.kind == 3) & numeric & (c.key_class != 0)
}

// A value read adds this to the class of a literal whose key alone gives the
// wrong comparison: a string that has no value, and a dateTimeStamp that has
// one. Only the evaluator sees such a class. Its results drop it.
pub(crate) global MARK: u8 = 0x80;

pub(crate) fn marked(mut cell: TermCell) -> TermCell {
    cell.key_class = cell.key_class + MARK;
    cell
}

pub(crate) fn unmarked(mut cell: TermCell) -> TermCell {
    if cell.key_class >= MARK { cell.key_class = cell.key_class - MARK; }
    cell
}

/// Mark the public constants that the plan lists.
pub fn operands<let P: u32, let N: u32>(
    mut parameters: [TermCell; P], positions: [u32; N],
) -> [TermCell; P] {
    for i in 0..N { parameters[positions[i]] = marked(parameters[positions[i]]); }
    parameters
}

/// Leading scalar word of a checked suite temporal key, with canonical padding.
/// The input includes the suite class header; the result is its biased time word.
pub fn temporal_payload(key:Field) -> Field {
    let bytes=key.to_be_bytes::<32>();
    let mut instant:u64=0;
    for i in 2..10 {instant=instant*256+bytes[i] as u64;}
    for i in 10..32 {assert(bytes[i]==0,"temporal key zero tail");}
    instant as Field
}

/// Extract a scalar from a checked packed key whose class is supplied separately.
/// The bounded word reconstructs the complete key, including its zero tail.
pub fn temporal_payload_for_class(key:Field,class:u8) -> Field {
    let payload_scale:Field = 0x100000000000000000000000000000000000000000000;
    let prefix=class as Field*0x1000000000000000000000000000000000000000000000000000000000000;
    let word=(key-prefix)/payload_scale;
    // A byte header and bounded scalar reconstruct an integer below the field
    // modulus, so this representation has no modular wrap.
    word.assert_max_bit_size::<64>();
    word
}

pub(crate) fn term_contract(cell:TermCell) -> crate::expr_term_contract::TermCell {
    crate::expr_term_contract::TermCell {bound:cell.bound,kind:cell.kind,enc:cell.enc,
        key_class:cell.key_class,key:cell.key,dt:cell.dt,lang:cell.lang,credential:cell.scope}
}

// A checked key decides the effective Boolean value of every literal except a
// value that the key does not hold. The holder refuses to prove that one.
fn key_ebv(cell: TermCell) -> (Lane<bool>, bool) {
    let class = cell.key_class;
    let prefix = class as Field * crate::ops_closed_numeric::PREFIX;
    let literal = cell.bound & (cell.kind == 3);
    let nan = crate::ops_key_number::nan(cell);
    assert(!literal | (class != 0x7f) | nan, "effective Boolean value without a key");
    if literal & (class == 1) {
        truth(cell.key != prefix + crate::ops_closed_numeric::OFFSET, false)
    } else if literal & (class == 2) {
        truth(temporal_payload_for_class(cell.key, 2) != 0x8000000000000000, false)
    } else if literal & ((class == 5) | (class == 6)) {
        truth(cell.key != prefix, false)
    } else {
        truth(literal & (class == 7), !(literal & ((class == 7) | nan)))
    }
}
fn ebv(value: Value) -> (Lane<bool>, bool) {
    if value.is_boolean { value.boolean } else { key_ebv(value.term) }
}

fn as_cell(v: Value) -> TermCell {
    if v.is_boolean {
        let (value, err) = v.boolean;
        assert(!value.capacity, "computed Boolean capacity");
        if err { unbound() } else { crate::ops_text::boolean(value.value) }
    } else { v.term }
}

fn alternative(v: Value) -> (Lane<TermCell>, bool) {
    let c = as_cell(v);
    (expr_core::lane(c), !c.bound)
}

// TermOp in plan.rs. Identity and boundness never inspect a comparison key.
fn call(op: u8, a: Value, b: Value, other: Value) -> Value {
    if op == 15 {
        let (v, err) = expr_core::choose(ebv(a), alternative(b), alternative(other));
        assert(!v.capacity, "conditional capacity");
        term(if err { unbound() } else { v.value })
    } else if op == 16 {
        let (v, _) = expr_core::coalesce([alternative(a), alternative(b)], unbound());
        term(v.value)
    } else {
        let c = as_cell(a);
        if op == 9 {
            boolean(expr_core::bound(term_contract(c)))
        } else if op <= 12 {
            boolean(truth(c.kind == op - 9, !c.bound))
        } else if op == 13 {
            boolean(truth(numeric_class(c), !c.bound))
        } else if op == 14 {
            let d = as_cell(b);
            boolean(expr_compare::same_term(
                (expr_core::lane(term_contract(c)), !c.bound),
                (expr_core::lane(term_contract(d)), !d.bound),
            ))
        } else {
            // Public table lookup has an explicit entry for UNDEF.
            boolean(truth(crate::table::same_term(c, as_cell(b)), false))
        }
    }
}

pub(crate) fn keyless_exact(cell: TermCell) -> bool {
    (cell.key_class == 0x7f) & ((cell.dt == DT_DECIMAL) | crate::term_key::integer_datatype(cell.dt))
}

// No key holds the instant of this literal, if it has one.
pub(crate) fn keyless_time(cell: TermCell) -> bool {
    (cell.dt == DT_DATETIMESTAMP)
        | ((cell.key_class == 0x7f) & ((cell.dt == DT_DATE) | (cell.dt == DT_DATETIME)))
}

pub(crate) fn valued(c: TermCell) -> bool {
    (c.dt == DT_LANGSTRING) | ((c.key_class != 0) & ((c.key_class < MARK) | (c.dt != DT_STRING)))
}

// Table 8 on two terms with checked keys. The compiler admits a pair that
// keys cannot decide only at a site that opens both spellings.
fn compare_terms(op: u8, a: TermCell, b: TermCell) -> (Lane<bool>, bool) {
    let equality = op == expr_compare::EQ;
    let same = crate::table::same_term(a, b);
    let family = (a.dt == b.dt) & valued(a) & valued(b);
    let clock = |c: TermCell| (c.dt == DT_DATETIME) | (c.dt == DT_DATETIMESTAMP);
    if !a.bound | !b.bound { truth(false, true) }
    else if (a.kind != 3) | (b.kind != 3) { truth(equality & same, !equality) }
    else if equality & same { truth(!crate::ops_key_number::nan(a), false) }
    else if numeric_class(a) & numeric_class(b) {
        if keyless_exact(a) | keyless_exact(b) {
            // A compact key never equals a value without one.
            let decided = (a.key_class == 1) | (b.key_class == 1);
            assert(equality & decided, "comparison without a lexical form");
            truth(false, false)
        } else { crate::ops_key_number::compare(a, b, op) }
    } else if family & (a.dt == DT_BOOLEAN) {
        let x = a.key != 5 * crate::ops_closed_numeric::PREFIX;
        let y = b.key != 5 * crate::ops_closed_numeric::PREFIX;
        truth(expr_compare::relation(x == y, !x & y, x & !y, op), false)
    } else if (family & (a.dt == DT_DATE)) | (valued(a) & valued(b) & clock(a) & clock(b)) {
        assert(!keyless_time(a) & !keyless_time(b), "comparison without a lexical form");
        // A key holds the instant of a value without a timezone as UTC.
        expr_compare::time_relation(
            temporal_payload_for_class(a.key, a.key_class) as u64,
            temporal_payload_for_class(b.key, b.key_class) as u64, true, false, op,
        )
    } else if family & (a.dt == DT_STRING) & !equality {
        // A short key is NUL-free. If a prefix has the same payload
        // it must continue past that short string, even for U+0000.
        // Two potential prefixes use the lexical evaluator instead.
        assert((a.key_class != 7) | (b.key_class != 7), "string comparison capacity");
        let x = a.key - a.key_class as Field * crate::ops_closed_numeric::PREFIX;
        let y = b.key - b.key_class as Field * crate::ops_closed_numeric::PREFIX;
        let eq = (x == y) & (a.key_class == b.key_class);
        let lt = crate::term::bounded_lt::<248>(x, y) | ((x == y) & (a.key_class < b.key_class));
        truth(expr_compare::relation(eq, lt, !eq & !lt, op), false)
    } else { truth(false, !equality | !valued(a) | !valued(b)) }
}

fn compare(op: u8, a: Value, b: Value) -> (Lane<bool>, bool) {
    assert(op <= 4, "comparison instruction");
    if a.is_boolean & b.is_boolean {
        let (x, failed) = a.boolean;
        let (y, unavailable) = b.boolean;
        let (x_true, y_true) = (x.value, y.value);
        (Lane {
            value: expr_compare::relation(x_true == y_true, !x_true & y_true, x_true & !y_true, op)
                & !failed & !unavailable,
            capacity: x.capacity | y.capacity,
        }, failed | unavailable)
    } else { compare_terms(op, as_cell(a), as_cell(b)) }
}

pub fn evaluate<let R: u32, let V: u32, let P: u32, let E: u32>(
    input: Table<R, V>, parameters: [TermCell; P], steps: [Step; E],
) -> [Boolean; R] {
    evaluate_indexed(input,parameters,[0],steps)
}
fn check_steps<let P:u32,let I:u32,let E:u32>(steps:[Step;E],indices:[u32;I]) {
    for s in 0..E {
        let step=steps[s];
        if step.op == 1 {
            assert(step.parameter < P, "expression parameter");
        } else if step.op == 8 {
            assert(step.a < s, "expression topology");
            assert(step.b < I, "IN length parameter");
            assert((step.parameter as u64 + LIST as u64) <= P as u64, "IN term parameters");
            let count=indices[step.b];
            assert(count <= LIST, "IN list capacity");
        } else if (step.op != 0) & (step.op != 7) {
            assert((step.a < s) & (step.b < s), "expression topology");
            assert(((step.op >= 2) & (step.op <= 6)) | ((step.op >= 9) & (step.op <= 17)), "expression opcode");
            if step.op == 15 { assert(step.parameter < s, "conditional topology"); }
            if (step.op == 2) | (step.op == 6) {
                assert(step.comparison <= 4, "comparison instruction");
                assert((step.op != 6) | (step.comparison == 0), "membership comparison instruction");
            }
        }
    }
}
pub fn evaluate_indexed<let R:u32, let V:u32, let P:u32, let I:u32, let E:u32>(
    input:Table<R,V>, parameters:[TermCell;P], indices:[u32;I], steps:[Step;E],
) -> [Boolean;R] {
    let values = evaluate_rows(input, parameters, indices, steps);
    flags(values)
}

fn flags<let R: u32>(values: [Value; R]) -> [Boolean; R] {
    let mut results = [Boolean {value: false, is_error: true}; R];
    for r in 0..R {
        let root = ebv(values[r]);
        let (_, is_error) = root;
        results[r] = Boolean { value: expr_core::filter_accept(root), is_error };
    }
    results
}

/// Scalar plans over ground values retain canonical order when keys are
/// stripped. Constrain the premise at the release boundary as well.
pub fn select_ground<let R: u32, let V: u32>(input: Table<R, V>, result: Table<R, V>) {
    crate::table::check_table(input);
    let mut released = input;
    for r in 0..R {
        for v in 0..V {
            assert(input.rows[r][v].kind != 2, "blank in ground result");
            released.rows[r][v].key_class = 0;
            released.rows[r][v].key = 0;
        }
    }
    crate::table::assert_ordered(released, result);
}

pub fn constant<let R: u32, let V: u32>(input: Table<R, V>, value: TermCell) -> [TermCell; R] {
    let mut cells = [unbound(); R];
    for r in 0..R {
        if r < input.len { cells[r] = value; }
    }
    cells
}

/// Ordered IF chain. Use full identity including unboundness. The first
/// matching key wins even when its associated expression is an error.
pub fn lookup<let R: u32, let V: u32, let N: u32>(
    input: Table<R, V>, column: u32, pairs: [[TermCell; 2]; N], fallback: TermCell,
) -> [TermCell; R] {
    assert(column < V, "scalar lookup column");
    let mut cells = constant(input, fallback);
    for r in 0..R {
        let mut found = false;
        for pair in pairs {
            let hit = crate::table::same_term(input.rows[r][column], pair[0]);
            if (r < input.len) & hit & !found { cells[r] = pair[1]; }
            found = found | hit;
        }
    }
    cells
}

pub fn terms<let R:u32, let V:u32, let P:u32, let I:u32, let E:u32>(
    input:Table<R,V>, parameters:[TermCell;P], indices:[u32;I], steps:[Step;E],
) -> [TermCell;R] {
    let values = evaluate_rows(input, parameters, indices, steps);
    let mut cells = [unbound(); R];
    for r in 0..R { cells[r] = unmarked(as_cell(values[r])); }
    cells
}

fn evaluate_rows<let R:u32, let V:u32, let P:u32, let I:u32, let E:u32>(
    input:Table<R,V>, parameters:[TermCell;P], indices:[u32;I], steps:[Step;E],
) -> [Value;R] {
    let empty = crate::ops_core_profile::empty::<1>();
    opened_rows(
        input, parameters, indices, steps, [[empty]; R], [(0, 0, false); E],
    )
}

// The compiler fixes each parameter family, read column and direction.
// Reuse the expression program's control flow, including skipped branches.
pub fn evaluate_opened<
    let R: u32, let V: u32, let P: u32, let I: u32, let E: u32,
    let K: u32, let L: u32, let D: u32, let G: u32,
>(
    input: Table<R,V>, parameters: [TermCell;P], indices: [u32;I], steps: [Step;E],
    raw: [[crate::suite_entry::BoundedTermOpening<L,D,G>; K]; R],
    reads: [(u8, u32, bool); E],
) -> [Boolean; R] {
    flags(opened_rows(input, parameters, indices, steps, raw, reads))
}

// What the steps read of an opened column, and its column of the table.
struct Column {
    source: u32,
    // The rank of an exact number, its two images, its digits, and an instant.
    rank: bool,
    image: bool,
    digits: bool,
    clock: bool,
}

// The compiler emits a read next to the step that names the column.
fn columns<let K: u32, let E: u32>(steps: [Step; E], reads: [(u8, u32, bool); E]) -> [Column; K] {
    let mut out: [Column; K] = std::mem::zeroed();
    for s in 0..E {
        let step = steps[s];
        let (family, column, reverse) = reads[s];
        if family != 0 {
            assert(column < K, "read column");
            if step.op == 0 { out[column].source = step.parameter; }
            out[column].rank = out[column].rank | (family == 2);
            // Only column pairs, lists and other literals can promote an
            // exact number without a key.
            out[column].image = out[column].image | (family == 1) | (family == 7);
        }
        if (step.op == 2) | (step.op == 6) {
            let timed = (family == 3) | (family == 4) | ((family != 0) & (step.comparison == 0));
            if timed {
                let name = steps[if reverse { step.b } else { step.a }];
                assert(name.op == 0, "read of a computed term");
                out[column].source = name.parameter;
                out[column].clock = true;
            }
            let (left, i, _) = reads[step.a];
            let (right, j, _) = reads[step.b];
            if (left != 0) & (right != 0) & (steps[step.a].op == 0) & (steps[step.b].op == 0) {
                out[i].clock = true;
                out[i].digits = true;
                out[j].clock = true;
                out[j].digits = true;
            }
        } else if (step.op == 8) & (family != 0) {
            assert(steps[step.a].op == 0, "read of a computed term");
            out[column].source = steps[step.a].parameter;
            out[column].clock = true;
        }
    }
    out
}

// The public constants that an opened column meets. All rows share them.
fn constants<let P: u32, let E: u32>(
    parameters: [TermCell; P], steps: [Step; E], reads: [(u8, u32, bool); E],
) -> [crate::ops_value::TimeConstant; P] {
    let mut met = [false; P];
    for s in 0..E {
        let step = steps[s];
        let (family, _, reverse) = reads[s];
        if family != 0 {
            if (step.op == 2) | (step.op == 6) {
                let other = steps[if reverse { step.a } else { step.b }];
                if other.op == 1 { met[other.parameter] = true; }
            } else if step.op == 8 {
                for i in 0..LIST { met[step.parameter + i] = true; }
            }
        }
    }
    let mut out = [crate::ops_value::time_constant(unbound()); P];
    for p in 0..P { if met[p] { out[p] = crate::ops_value::time_constant(parameters[p]); } }
    out
}

fn opened_rows<
    let R: u32, let V: u32, let P: u32, let I: u32, let E: u32,
    let K: u32, let L: u32, let D: u32, let G: u32,
>(
    input: Table<R,V>, parameters: [TermCell;P], indices: [u32;I], steps: [Step;E],
    raw: [[crate::suite_entry::BoundedTermOpening<L,D,G>; K]; R],
    reads: [(u8, u32, bool); E],
) -> [Value; R] {
    std::static_assert(E > 0, "expression root");
    check_steps::<P,I,E>(steps,indices);
    let mut results = [error(); R];
    let columns: [Column; K] = columns(steps, reads);
    let constants = constants(parameters, steps, reads);
    let mut lists: [crate::ops_core_list::List<LIST>; E] = std::mem::zeroed();
    for s in 0..E {
        let step = steps[s];
        if (step.op == 8) & (reads[s].0 != 0) {
            let mut items = [std::mem::zeroed(); LIST];
            for i in 0..LIST { items[i] = constants[step.parameter + i]; }
            lists[s] = crate::ops_core_list::list(items, indices[step.b]);
        }
    }
    for r in 0..R {
        // Outside the row's condition, the read checker shares each parse.
        let mut ranks = [(0, false); K];
        let mut images = [std::mem::zeroed(); K];
        let mut digits = [[0; 2 * (L / 72) + 2]; K];
        let mut times = [std::mem::zeroed(); K];
        for k in 0..K {
            let cell = input.rows[r][columns[k].source];
            if columns[k].rank { ranks[k] = crate::ops_value::decimal_rank(raw[r][k], columns[k].clock); }
            if columns[k].image {
                // Only an exact number without a key reads its images, and it
                // always has an opening. A longer number can have too many digits.
                if (L <= crate::term_image::MAX_DIGITS) | ((r < input.len) & keyless_exact(cell)) {
                    images[k] = crate::ops_value::decimal_images(raw[r][k], cell.dt == DT_FLOAT);
                }
            }
            if columns[k].digits { digits[k] = crate::ops_value::decimal_words(raw[r][k]); }
            if columns[k].clock { times[k] = crate::ops_value::read_time(cell, raw[r][k]); }
        }
        if r < input.len {
        let mut values = [error(); E];
        for s in 0..E {
            let step = steps[s];
            // The generator emits each subtree contiguously in postorder.
            // For IF, (a,b] is the true branch and (b,j) the false branch.
            // For COALESCE, the second alternative is (a,j). A skipped
            // subtree keeps error() in its slots and never consumes a key.
            let mut active = true;
            for j in 0..E {
                let parent = steps[j];
                if (parent.a < s) & (s < j) {
                    if parent.op == 15 {
                        let (condition, failed) = ebv(values[parent.a]);
                        active = active & !failed & (condition.value == (s <= parent.b));
                    } else if parent.op == 16 {
                        active = active & !as_cell(values[parent.a]).bound;
                    }
                }
            }
            if !active {
                values[s] = error();
            } else if step.op == 0 {
                let mut cell = unbound();
                for v in 0..V { if step.parameter == v { cell = input.rows[r][v]; } }
                values[s] = term(cell);
            } else if step.op == 1 {
                values[s] = term(parameters[step.parameter]);
            } else if step.op == 7 {
                values[s] = boolean(truth(false, false));
            } else if step.op == 8 {
                let needle = values[step.a];
                let (opened, column, _) = reads[s];
                if opened != 0 {
                    let (found, failed) = crate::ops_core_list::contains(
                        lists[s], needle.term, images[column], times[column],
                    );
                    values[s] = boolean(truth(found, failed));
                } else {
                    let mut result = truth(false, false);
                    for i in 0..LIST {
                        if i < indices[step.b] {
                            let item = parameters[step.parameter + i];
                            result = expr_core::logical_or(result, compare(0, needle, term(item)));
                        }
                    }
                    values[s] = boolean(result);
                }
            } else {
                let a = values[step.a]; let b = values[step.b];
                if step.op >= 9 {
                    let other = if step.op == 15 { values[step.parameter] } else { error() };
                    values[s] = call(step.op, a, b, other);
                } else if (step.op == 2) | (step.op == 6) {
                    let (family, column, reverse) = reads[s];
                    let cell = if reverse { b.term } else { a.term };
                    let temporal = ((family == 3) | (family == 4) | (step.comparison == 0))
                        & keyless_time(cell);
                    let unavailable = (cell.key_class == 0x7f) & !crate::ops_key_number::nan(cell);
                    let (left, i, _) = reads[step.a];
                    let (right, j, _) = reads[step.b];
                    let x = keyless_time(a.term);
                    let y = keyless_time(b.term);
                    let columns = (steps[step.a].op == 0) & (steps[step.b].op == 0)
                        & (left != 0) & (right != 0);
                    let u = keyless_exact(a.term);
                    let v = keyless_exact(b.term);
                    if columns & (x | y) {
                        assert(i < K);
                        assert(j < K);
                        let u = times[i];
                        let v = times[j];
                        let equal = if x & y { crate::ops_value::time_equality(u, v) }
                            else {
                                let other = crate::ops_value::time_constant(if x { b.term } else { a.term });
                                crate::ops_value::time_parameter(if x { u } else { v }, other, 0)
                            };
                        values[s] = boolean(equal);
                    } else if columns & (u | v) {
                        assert(i < K);
                        assert(j < K);
                        let equal = if u & v {
                            truth(digits[i] == digits[j], false)
                        } else {
                            let image = if u { images[i] } else { images[j] };
                            let other = if u { b.term } else { a.term };
                            crate::ops_value::decimal_parameter(image, other)
                        };
                        values[s] = boolean(equal);
                    } else if (family == 7) & keyless_exact(cell) & (step.comparison == 0) {
                        assert(column < K);
                        let other = if reverse { a.term } else { b.term };
                        values[s] = boolean(crate::ops_value::decimal_parameter(images[column], other));
                    } else if (family != 0) & (temporal | unavailable) {
                        let at = if reverse { step.a } else { step.b };
                        let constant = if steps[at].op == 1 { constants[steps[at].parameter] }
                            else { crate::ops_value::time_constant(values[at].term) };
                        let op = if !reverse | (step.comparison == 0) { step.comparison }
                            else if step.comparison <= 2 { step.comparison + 2 }
                            else { step.comparison - 2 };
                        assert(column < K);
                        values[s] = boolean(crate::ops_value::compare_parameter(
                            cell, ranks[column], times[column], constant, family - 1, op,
                        ));
                    } else {
                        values[s] = boolean(compare(step.comparison, a, b));
                    }
                } else if step.op == 3 {
                    values[s] = boolean(expr_core::logical_and(ebv(a), ebv(b)));
                } else if step.op == 4 {
                    values[s] = boolean(expr_core::logical_or(ebv(a), ebv(b)));
                } else {
                    values[s] = boolean(expr_core::logical_not(ebv(a)));
                }
            }
        }
        results[r] = values[E - 1];
        }
    }
    results
}

#[test]
fn scalar_boolean_terms_at_row_capacity() {
    let mut input = crate::table::empty::<64, 1>();
    input.len = 64;
    input.rows[63][0] = crate::ops_text::boolean(false);
    let steps = [
        Step { op: 0, a: 0, b: 0, parameter: 0, comparison: 0 },
        Step { op: 9, a: 0, b: 0, parameter: 0, comparison: 0 },
    ];
    let cells = terms(input, [unbound()], [0], steps);
    let yes = crate::ops_text::boolean(true);
    let no = crate::ops_text::boolean(false);
    for i in 0..64 {
        assert(crate::table::equal_cell(cells[i], if i == 63 { yes } else { no }));
    }
    assert(crate::table::equal_cell(as_cell(error()), unbound()));
}

#[test]
fn opened_stamp_compares_by_instant_in_both_directions_and_lists() {
    let mut stamp = unbound();
    stamp.bound = true;
    stamp.kind = 3;
    stamp.dt = crate::suite_constants::DT_DATETIMESTAMP;
    stamp.enc = 1;
    let mut raw = crate::ops_core_profile::empty::<29>();
    raw.lexical = "2024-01-01T05:45:00.123+05:45".as_bytes();
    raw.lexical_len = 29;
    let text = std::collections::bounded_vec::BoundedVec::<u8, 24>::from_array(
        "2024-01-01T00:00:00.123Z".as_bytes(),
    );
    let calendar = crate::term_calendar::calendar(text, false);
    let mut target = stamp;
    target.enc = 2;
    target.dt = crate::suite_constants::DT_DATETIME;
    target.key = calendar.key;
    target.key_class = calendar.class;
    let input = Table { len: 1, rows: [[stamp]] };
    let load = Step { op: 0, a: 0, b: 0, parameter: 0, comparison: 0 };
    let parameter = Step { op: 1, a: 0, b: 0, parameter: 0, comparison: 0 };
    let none = (0, 0, false);
    for direction in 0..2 {
        let equal = Step { op: 2, a: direction, b: 1 - direction, parameter: 0, comparison: 0 };
        let hit = evaluate_opened(
            input, [target], [0], [load, parameter, equal], [[raw]],
            [none, none, (4, 0, direction == 1)],
        )[0];
        assert(hit.value & !hit.is_error);
    }
    let member = Step { op: 8, a: 0, b: 0, parameter: 0, comparison: 0 };
    let mut parameters = [target; 16];
    parameters[0] = crate::ops_text::boolean(true);
    let steps = [load, member];
    let reads = [none, (1, 0, false)];
    // A member of another kind differs. One without a value is an error,
    // which only an active matching member masks.
    let differs = evaluate_opened(input, parameters, [1], steps, [[raw]], reads)[0];
    assert(!differs.value & !differs.is_error);
    parameters[0].key_class = 0;
    let miss = evaluate_opened(input, parameters, [1], steps, [[raw]], reads)[0];
    assert(!miss.value & miss.is_error);
    let hit = evaluate_opened(input, parameters, [2], steps, [[raw]], reads)[0];
    assert(hit.value & !hit.is_error);
    raw.lexical_len = 23;
    let invalid = evaluate_opened(input, parameters, [2], steps, [[raw]], reads)[0];
    assert(!invalid.value & invalid.is_error);
    // Identity is reflexive for the same ill-typed RDF literal.
    parameters[0] = stamp;
    let same = evaluate_opened(input, parameters, [1], steps, [[raw]], reads)[0];
    assert(same.value & !same.is_error);
}

#[test]
fn opened_decimal_equality_lists_and_columns() {
    let mut decimal = unbound();
    decimal.bound = true;
    decimal.kind = 3;
    decimal.enc = 1;
    decimal.dt = DT_DECIMAL;
    decimal.key_class = 0x7f;
    decimal.key = 0x7f * crate::ops_closed_numeric::PREFIX;
    let mut raw = crate::ops_core_profile::empty::<22>();
    raw.key[0] = 0x7f;
    raw.lexical = "1.00000000000000000010".as_bytes();
    raw.lexical_len = 22;
    let mut other = decimal;
    other.enc = 2;
    let mut different = raw;
    different.lexical = "1.00000000000000000011".as_bytes();
    let mut same = raw;
    same.lexical[21] = 0;
    same.lexical_len = 21;
    let mut one = decimal;
    one.enc = 3;
    one.key_class = 1;
    one.key = crate::ops_closed_numeric::PREFIX + crate::ops_closed_numeric::OFFSET
        + crate::expr_core::SCALE;
    let input = Table { len: 1, rows: [[decimal, other]] };
    let load = Step { op: 0, a: 0, b: 0, parameter: 0, comparison: 0 };
    let mut second = load;
    second.parameter = 1;
    let mut parameter = load;
    parameter.op = 1;
    let equal = Step { op: 2, a: 0, b: 1, parameter: 0, comparison: 0 };
    let none = (0, 0, false);
    let reads = [(1, 0, false), (1, 1, false), none];
    let steps = [load, second, equal];
    let yes = evaluate_opened(input, [one], [0], steps, [[raw, same]], reads)[0];
    let no = evaluate_opened(input, [one], [0], steps, [[raw, different]], reads)[0];
    assert(yes.value & !yes.is_error);
    assert(!no.value & !no.is_error);
    let exact = evaluate_opened(
        input, [one], [0], [load, parameter, equal], [[raw]], [none, none, (2, 0, false)],
    )[0];
    assert(!exact.value & !exact.is_error);
    let member = Step { op: 8, a: 0, b: 0, parameter: 0, comparison: 0 };
    let mut parameters = [one; 16];
    parameters[1].dt = DT_DOUBLE;
    parameters[1].key_class = 2;
    parameters[1].key = crate::term_key::float_key(true, false, 0x3ff0000000000000).1;
    let list = [load, member];
    let columns = [none, (1, 0, false)];
    let miss = evaluate_opened(input, parameters, [1], list, [[raw]], columns)[0];
    let promoted = evaluate_opened(input, parameters, [2], list, [[raw]], columns)[0];
    assert(!miss.value & !miss.is_error);
    assert(promoted.value & !promoted.is_error);
    // A public double can occur on either side of a comparison.
    let mut reversed = equal;
    reversed.a = 1;
    reversed.b = 0;
    let ieee = evaluate_opened(
        input, [parameters[1]], [0], [load, parameter, reversed], [[raw]], [none, none, (7, 0, true)],
    )[0];
    assert(ieee.value & !ieee.is_error);

    // This value rounds to one only at binary32 precision.
    raw.lexical = "1.00000001000000000010".as_bytes();
    let images = crate::ops_value::decimal_images(raw, false);
    let (double, double_error) = crate::ops_value::decimal_parameter(images, parameters[1]);
    parameters[1].dt = DT_FLOAT;
    let (single, single_error) = crate::ops_value::decimal_parameter(images, parameters[1]);
    assert(single.value & !single_error);
    assert(!double.value & !double_error);
}

fn literal_cell(dt: Field, class: u8, enc: Field) -> TermCell {
    let mut cell = unbound();
    cell.bound = true;
    cell.kind = 3;
    cell.enc = enc;
    cell.dt = dt;
    cell.key_class = class;
    cell.key = (class % MARK) as Field * crate::ops_closed_numeric::PREFIX;
    cell
}

// Rows 3 and 5 of the operator table make a literal without a value an error
// against every other literal. Row 6 makes two other values different. Negation
// keeps the error, so an error cannot stand in for an unequal value.
#[test]
fn literals_of_different_kinds_differ_only_with_values() {
    let step = |op: u8, a: u32, b: u32| Step { op, a, b, parameter: 0, comparison: 0 };
    let steps = [step(0, 0, 0), step(1, 0, 0), step(2, 0, 1), step(5, 2, 2)];
    let check = |a: TermCell, b: TermCell, unequal: bool| {
        for pair in [(a, b), (b, a)] {
            let input = Table { len: 1, rows: [[pair.0]] };
            let result = evaluate(input, [pair.1], steps)[0];
            assert_eq(result.value, unequal);
            assert_eq(result.is_error, !unequal);
        }
        for op in 1..5 {
            assert(compare_terms(op as u8, a, b).1);
        }
    };
    let valued = [
        literal_cell(DT_LANGSTRING, 0, 1), literal_cell(DT_STRING, 6, 2),
        literal_cell(DT_STRING, 7, 3), literal_cell(DT_INTEGER, 1, 4),
        literal_cell(DT_DOUBLE, 2, 5), literal_cell(DT_BOOLEAN, 5, 6),
        literal_cell(DT_DATE, 8, 7), literal_cell(DT_DATETIME, 3, 8),
        literal_cell(DT_DATETIMESTAMP, MARK, 9), literal_cell(DT_DECIMAL, 0x7f, 10),
        literal_cell(DT_DATE, 0x7f, 11), literal_cell(DT_DATETIME, 0x7f, 12),
    ];
    let kind = [0, 1, 1, 2, 2, 3, 4, 5, 5, 2, 4, 5];
    let invalid = [
        literal_cell(99, 0, 21), literal_cell(DT_INTEGER, 0, 22), literal_cell(DT_DOUBLE, 0, 23),
        literal_cell(DT_BOOLEAN, 0, 24), literal_cell(DT_DATE, 0, 25),
        literal_cell(DT_DATETIMESTAMP, 0, 26), literal_cell(DT_STRING, MARK + 6, 27),
        literal_cell(DT_STRING, MARK + 7, 28),
    ];
    for i in 0..12 {
        for j in 0..12 {
            if kind[i] != kind[j] { check(valued[i], valued[j], true); }
        }
        for bad in invalid { check(valued[i], bad, false); }
        let mut resource = valued[i];
        resource.enc = 40;
        resource.kind = 1;
        resource.dt = 0;
        check(valued[i], resource, true);
    }
    for i in 0..8 {
        for j in 0..8 {
            if i != j { check(invalid[i], invalid[j], false); }
        }
        // Every term equals itself.
        let same = compare_terms(0, invalid[i], invalid[i]);
        assert(same.0.value & !same.1);
    }
    // Two tagged strings differ and have no order.
    check(valued[0], literal_cell(DT_LANGSTRING, 0, 41), true);
}

#[test]
fn a_time_without_a_zone_is_read_as_utc() {
    let mut zoned = literal_cell(DT_DATETIME, 3, 1);
    zoned.key += 5 * 0x100000000000000000000000000000000000000000000;
    let mut local = literal_cell(DT_DATETIME, 4, 2);
    local.key += 5 * 0x100000000000000000000000000000000000000000000;
    assert(expr_core::filter_accept(compare_terms(0, zoned, local)));
    assert(!compare_terms(1, zoned, local).0.value & !compare_terms(1, zoned, local).1);
    local.key += 0x100000000000000000000000000000000000000000000;
    assert(expr_core::filter_accept(compare_terms(1, zoned, local)));
}

fn truth_of(cell: TermCell) -> Boolean {
    let load = [Step { op: 0, a: 0, b: 0, parameter: 0, comparison: 0 }];
    evaluate(Table { len: 1, rows: [[cell]] }, [unbound()], load)[0]
}

#[test]
fn only_values_with_a_boolean_have_a_truth_value() {
    let failing = [
        literal_cell(DT_LANGSTRING, 0, 1), literal_cell(DT_BOOLEAN, 0, 2),
        literal_cell(DT_INTEGER, 0, 3), literal_cell(DT_DATE, 8, 4),
        literal_cell(DT_DATETIMESTAMP, MARK, 5), literal_cell(DT_STRING, MARK + 6, 6),
        literal_cell(DT_STRING, MARK + 7, 7), literal_cell(99, 0, 8),
    ];
    for cell in failing { assert(truth_of(cell).is_error); }
    let text = truth_of(literal_cell(DT_STRING, 7, 9));
    assert(text.value & !text.is_error);
    let empty = truth_of(literal_cell(DT_STRING, 6, 10));
    assert(!empty.value & !empty.is_error);
}

#[test(should_fail_with="effective Boolean value without a key")]
fn a_wide_decimal_has_no_truth_value_from_its_key() {
    let _truth = truth_of(literal_cell(DT_DECIMAL, 0x7f, 1));
}

#[test(should_fail_with="comparison without a lexical form")]
fn two_wide_decimals_need_their_spellings() {
    let _equal = compare_terms(0, literal_cell(DT_DECIMAL, 0x7f, 1), literal_cell(DT_DECIMAL, 0x7f, 2));
}

#[test]
fn a_mark_never_leaves_the_evaluator() {
    let bad = literal_cell(DT_STRING, 6, 1);
    let load = [Step { op: 0, a: 0, b: 0, parameter: 0, comparison: 0 }];
    let out = terms(Table { len: 1, rows: [[marked(bad)]] }, [unbound()], [0], load)[0];
    assert(crate::table::equal_cell(out, bad));
    let constants = operands([bad, bad], [1]);
    assert(crate::table::equal_cell(constants[0], bad));
    assert_eq(constants[1].key_class, MARK + 6);
}
