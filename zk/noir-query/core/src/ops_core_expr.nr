//! Adapts authenticated suite keys to the shared expression gadgets.
//! Value comparisons use checked keys and authenticated lexical openings.

use crate::table::{TermCell, Table, unbound};
use crate::ops_core::Boolean;
use crate::suite_constants::{DT_STRING, DT_LANGSTRING, DT_INTEGER, DT_DECIMAL, DT_DOUBLE,
    DT_FLOAT, DT_BOOLEAN, DT_NONPOSITIVEINTEGER, DT_NEGATIVEINTEGER,
    DT_LONG, DT_INT, DT_SHORT, DT_BYTE, DT_NONNEGATIVEINTEGER, DT_UNSIGNEDLONG,
    DT_UNSIGNEDINT, DT_UNSIGNEDSHORT, DT_UNSIGNEDBYTE, DT_POSITIVEINTEGER};
use crate::expr_core::{Lane, Scalar, StringLane, TemporalLane, truth,
    zero_numeric, TERM, BOOLEAN, NUMERIC, STRING, DATE, DATETIME};
use crate::{expr_core, expr_compare};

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

fn numeric_or_boolean(dt:Field) -> bool {
    (dt == DT_INTEGER) | (dt == DT_DECIMAL) | (dt == DT_DOUBLE) | (dt == DT_FLOAT)
        | (dt == DT_BOOLEAN) | (dt == DT_NONPOSITIVEINTEGER) | (dt == DT_NEGATIVEINTEGER)
        | (dt == DT_LONG) | (dt == DT_INT) | (dt == DT_SHORT) | (dt == DT_BYTE)
        | (dt == DT_NONNEGATIVEINTEGER) | (dt == DT_UNSIGNEDLONG) | (dt == DT_UNSIGNEDINT)
        | (dt == DT_UNSIGNEDSHORT) | (dt == DT_UNSIGNEDBYTE) | (dt == DT_POSITIVEINTEGER)
}
pub(crate) fn numeric_class(c: TermCell) -> bool {
    (c.kind == 3) & numeric_or_boolean(c.dt) & (c.dt != DT_BOOLEAN) & (c.key_class != 0)
}
fn is_string(cell:TermCell) -> bool {
    cell.bound & (cell.kind == 3) & ((cell.key_class == 6) | (cell.key_class == 7))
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

// Ordering uses the checked short-string key, whose zero padding preserves order.
// Equality of strings with the same datatype delegates directly to shared term
// identity. Other pairs retain the shared class and error dispatch.
fn scalar(cell: TermCell, effective_boolean: bool, class_only:bool) -> (Lane<Scalar<32>>, bool) {
    let mut value = Scalar {
        tag: TERM, valid: true, boolean: false, number: zero_numeric(),
        string: StringLane { bytes: [0; 32], len: 0, lang: 0 },
        temporal: TemporalLane { key_class: 0, key: 0 },
        term: term_contract(cell),
    };
    let invalid_ebv = cell.bound & (cell.kind == 3) & (cell.key_class == 0)
        & numeric_or_boolean(cell.dt);
    if cell.bound & (cell.kind == 3) {
        let nan = crate::ops_key_number::nan(cell);
        let prefix: Field = cell.key_class as Field * 0x1000000000000000000000000000000000000000000000000000000000000;
        if invalid_ebv & effective_boolean {
            value.tag = if cell.dt == DT_BOOLEAN { BOOLEAN } else { NUMERIC };
            value.valid = false;
        } else if cell.key_class == 1 {
            // EBV needs only the zero test. Comparisons below use the
            // complete checked key, including the largest signed integers.
            value.tag = NUMERIC;
            let zero = prefix + crate::ops_closed_numeric::OFFSET;
            value.number.magnitude = (cell.key != zero) as Field * expr_core::SCALE;
        } else if effective_boolean & keyless_exact(cell) {
            // Zero always has a compact key.
            value.tag = NUMERIC;
            value.number.magnitude = expr_core::SCALE;
        } else if (cell.key_class == 2) | nan {
            value.tag = NUMERIC;
            if effective_boolean & !nan {
                let word = temporal_payload_for_class(cell.key, 2);
                value.number.magnitude = (word != 0x8000000000000000) as Field * expr_core::SCALE;
            }
        } else if cell.key_class == 5 {
            value.tag = BOOLEAN;
            value.boolean = cell.key != prefix;
        } else if (cell.key_class == 3) | (cell.key_class == 4) | (cell.key_class == 8) {
            value.tag = if cell.key_class == 8 { DATE } else { DATETIME };
            value.temporal = TemporalLane { key_class: cell.key_class, key: temporal_payload_for_class(cell.key,cell.key_class) };
        } else if (cell.key_class == 6) | (cell.key_class == 7) {
            value.tag = STRING;
            value.string.lang = if cell.dt == DT_STRING { 0 } else { cell.lang };
            if class_only {
                value.string.lang = if cell.dt == DT_STRING {0} else {1};
            } else if effective_boolean {
                let nonempty = (cell.key_class == 7) | (cell.key != prefix);
                value.string.len = nonempty as u32;
                value.string.bytes[0] = nonempty as u8;
            } else {
                assert(cell.key_class == 6, "string comparison capacity");
                let bytes = crate::term::key_bytes(cell.key);
                for i in 0..30 {
                    value.string.bytes[i] = bytes[i + 1];
                    if bytes[i + 1] != 0 { value.string.len = i + 1; }
                }
            }
        }
    }
    (expr_core::lane(value), !cell.bound)
}
fn ebv(value: Value) -> (Lane<bool>, bool) {
    if value.is_boolean { value.boolean }
    else {
        assert(!value.term.bound | (value.term.dt != DT_LANGSTRING), "language-tagged effective boolean value not yet supported");
        expr_core::ebv(scalar(value.term, true, false))
    }
}
// Equality classifies strings from their datatype. Their scalar payload
// is unused; RDF identity remains in enc, while other types keep checked values.
fn equality_view(mut cell:TermCell) -> TermCell {
    if cell.bound & (cell.kind == 3) & ((cell.dt == DT_STRING) | (cell.dt == DT_LANGSTRING)) {
        cell.key_class=6;
        cell.key=6*0x1000000000000000000000000000000000000000000000000000000000000;
    }
    cell
}

// Both possible literal encodings are public. Derive them with the suite
// encoder once, then constrain the per-row choice and error padding.
fn boolean_cell(value: bool) -> TermCell {
    let (cell, _) = crate::expr_to_term::boolean::<crate::ops_closed_extend::SuiteEncoder>(
        truth(value, false),
    );
    crate::ops_closed_extend::table_cell(cell.value)
}

fn as_cell(v: Value) -> TermCell {
    if v.is_boolean {
        let (value, err) = v.boolean;
        assert(!value.capacity, "computed Boolean capacity");
        let yes = comptime { boolean_cell(true) };
        let no = comptime { boolean_cell(false) };
        if err { unbound() } else if value.value { yes } else { no }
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

// Stamps have no suite key. Other temporal values can lie outside
// the compact year or fractional precision of their key.
fn keyless_time(cell: TermCell) -> bool {
    (cell.dt == crate::suite_constants::DT_DATETIMESTAMP)
        | ((cell.key_class == 0x7f) & ((cell.dt == crate::suite_constants::DT_DATE)
            | (cell.dt == crate::suite_constants::DT_DATETIME)))
}

fn calendar_type(cell: TermCell) -> bool {
    (cell.dt == crate::suite_constants::DT_DATE)
        | (cell.dt == crate::suite_constants::DT_DATETIME)
        | (cell.dt == crate::suite_constants::DT_DATETIMESTAMP)
}

// No key places this value on the timeline, if it has a place at all.
fn unplaced(cell: TermCell) -> bool {
    calendar_type(cell) & ((cell.key_class == 0) | (cell.key_class == 0x7f))
}

// Distinct literals of one datatype without a key. Such a pair is unequal
// for a schema datatype and a type error for every other datatype.
fn untyped_pair(a: TermCell, b: TermCell) -> bool {
    a.bound & b.bound & (a.kind == 3) & (b.kind == 3) & (a.key_class == 0)
        & (b.key_class == 0) & (a.dt == b.dt) & (a.dt != DT_LANGSTRING)
        & !numeric_or_boolean(a.dt) & !calendar_type(a) & !crate::table::same_term(a, b)
}

fn compare(op: u8, a: Value, b: Value, membership: bool) -> (Lane<bool>, bool) {
    assert(op <= 4, "comparison instruction");
    assert(!membership | (op == 0), "membership comparison instruction");
    let mixed = a.is_boolean != b.is_boolean;
    let a = if mixed { term(as_cell(a)) } else { a };
    let b = if mixed { term(as_cell(b)) } else { b };
    if a.is_boolean & b.is_boolean {
        let (av, ae) = a.boolean; let (bv, be) = b.boolean;
        let mut left = scalar(unbound(), false, false);
        let mut right = left;
        let (mut x, _) = left; let (mut y, _) = right;
        x.value.tag = BOOLEAN; x.value.boolean = av.value; x.value.term.bound = true;
        x.capacity = av.capacity;
        y.value.tag = BOOLEAN; y.value.boolean = bv.value; y.value.term.bound = true;
        y.capacity = bv.capacity;
        left = (x, ae); right = (y, be);
        if membership { expr_compare::in_list(left, [right]) }
        else { expr_compare::value_compare(left, right, op) }
    } else if !a.is_boolean & !b.is_boolean {
        let a = if op==0 {equality_view(a.term)}else{a.term};
        let b = if op==0 {equality_view(b.term)}else{b.term};
        if !a.bound | !b.bound { truth(false, true) } else {
        let identity_pair = (op == 0) & ((a.kind != 3) | (b.kind != 3)
            | ((a.dt == DT_STRING) & (b.dt == DT_STRING)));
        if identity_pair {
            expr_compare::same_term((Lane {value:term_contract(a),capacity:false},false),
                (Lane {value:term_contract(b),capacity:false},false))
        } else {
        if a.bound & b.bound & (a.kind == 3) & (b.kind == 3) {
            let strings = is_string(a) & is_string(b);
            assert((op == 0) | !strings | ((a.dt != DT_LANGSTRING) & (b.dt != DT_LANGSTRING)
                & ((a.lang == 0) | (a.dt == DT_STRING)) & ((b.lang == 0) | (b.dt == DT_STRING))), "language-tagged string ordering not yet supported");
        }
        let string_pair = is_string(a) & is_string(b);
        let same_string_type = string_pair & (a.dt == b.dt);
        if (op != 0) & string_pair {
            // A short key is NUL-free. If a prefix has the same payload
            // it must continue past that short string, even for U+0000.
            // Two potential prefixes use the lexical evaluator instead.
            assert((a.key_class != 7) | (b.key_class != 7), "string comparison capacity");
            let x = a.key - a.key_class as Field * crate::ops_closed_numeric::PREFIX;
            let y = b.key - b.key_class as Field * crate::ops_closed_numeric::PREFIX;
            let eq = (x == y) & (a.key_class == b.key_class);
            let lt = x.lt(y) | ((x == y) & (a.key_class < b.key_class));
            truth(expr_compare::relation(eq, lt, !eq & !lt, op), false)
        } else if (op == 0) & ((a.dt == DT_LANGSTRING) | (b.dt == DT_LANGSTRING)) {
            // A tagged string is unequal to every other literal, except that an
            // ill-typed calendar value is an error. A keyless one that may be
            // valid uses the opened path.
            truth(crate::table::same_term(a, b), unplaced(a) | unplaced(b))
        } else if (op == 0) & (keyless_time(a) | keyless_time(b)) {
            // Another calendar operand uses the opened path. A Boolean,
            // numeric or plain string parameter is a type error.
            let same = crate::table::same_term(a, b);
            truth(same, !same)
        } else if (op == 0) & (keyless_exact(a) | keyless_exact(b)) {
            // Compatible noncompact pairs and IEEE promotion use openings.
            let other = if keyless_exact(a) { b } else { a };
            truth(false, other.key_class != 1)
        } else if (op == 0) & same_string_type {
            expr_compare::same_term((Lane {value:term_contract(a),capacity:false},false),
                (Lane {value:term_contract(b),capacity:false},false))
        } else {
        // Under equality, same-type strings have already taken the identity arm.
        // The remaining scalar dispatch needs only string classes, never bytes.
        let class_only = !string_pair | (op == 0);
        let (mut x, xe) = scalar(a, false, class_only);
        let (mut y, ye) = scalar(b, false, class_only);
        let result = if (x.value.tag == NUMERIC) & (y.value.tag == NUMERIC) {
            crate::ops_key_number::compare(a, b, op)
        } else {
            x.value.number = zero_numeric(); y.value.number = zero_numeric();
            if membership { expr_compare::in_list((x, xe), [(y, ye)]) }
            else { expr_compare::value_compare((x, xe), (y, ye), op) }
        };
        // Credential-local blank labels retain their distinct scopes.
        if op == 0 { expr_core::logical_and(result, truth(a.scope == b.scope, false)) }
        else { result }
        }
        }
        }
    } else {
        assert(false, "comparison of boolean expression and term not yet supported");
        truth(false, true)
    }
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
            assert((step.parameter as u64 + 16) <= P as u64, "IN term parameters");
            let count=indices[step.b];
            assert(count <= 16, "IN list capacity");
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
    for r in 0..R { cells[r] = as_cell(values[r]); }
    cells
}

fn evaluate_rows<let R:u32, let V:u32, let P:u32, let I:u32, let E:u32>(
    input:Table<R,V>, parameters:[TermCell;P], indices:[u32;I], steps:[Step;E],
) -> [Value;R] {
    let empty = crate::ops_core_profile::empty::<1>();
    opened_rows(
        input, parameters, indices, steps, [[empty]; R], [(0, 0, false); E],
        [[std::mem::zeroed()]; R],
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
    // Only column pairs, lists and OtherLiteral parameters can promote
    // a keyless decimal to IEEE. Share both images across the program.
    let mut images = [[std::mem::zeroed(); K]; R];
    for k in 0..K {
        let mut promote = false;
        for s in 0..E {
            let (family, column, _) = reads[s];
            promote = promote | ((column == k) & ((family == 1) | (family == 7)));
        }
        if promote {
            for r in 0..R {
                // A noncompact numeric read always has a checked opening,
                // even when the term equals a public request parameter.
                if (r < input.len) & (raw[r][k].key[0] == 0x7f) {
                    images[r][k] = crate::ops_value::decimal_images(raw[r][k]);
                }
            }
        }
    }
    flags(opened_rows(input, parameters, indices, steps, raw, reads, images))
}

// The read checker binds these bytes to the datatype of the row's cell.
fn schema_datatype<let L: u32, let D: u32, let G: u32>(
    raw: crate::suite_entry::BoundedTermOpening<L, D, G>,
) -> bool {
    let prefix = "http://www.w3.org/2001/XMLSchema#".as_bytes();
    let mut matches = true;
    for i in 0..33 {
        matches = matches & if i < D { raw.datatype[i] == prefix[i] } else { false };
    }
    matches
}

fn opened_rows<
    let R: u32, let V: u32, let P: u32, let I: u32, let E: u32,
    let K: u32, let L: u32, let D: u32, let G: u32,
>(
    input: Table<R,V>, parameters: [TermCell;P], indices: [u32;I], steps: [Step;E],
    raw: [[crate::suite_entry::BoundedTermOpening<L,D,G>; K]; R],
    reads: [(u8, u32, bool); E],
    images: [[crate::ops_value::DecimalImages; K]; R],
) -> [Value; R] {
    std::static_assert(E > 0, "expression root");
    check_steps::<P,I,E>(steps,indices);
    let mut results = [error(); R];
    let mut equalities = [false; K];
    let mut ranked = [false; K];
    for s in 0..E {
        let (family, column, _) = reads[s];
        for k in 0..K {
            equalities[k] = equalities[k] | ((column == k) & ((family == 1) | (family == 7)));
            ranked[k] = ranked[k] | ((column == k) & (family == 2));
        }
    }
    for r in 0..R {
        // Outside the row's condition, the read checker shares this parse.
        let mut ranks = [(0, false); K];
        for k in 0..K {
            if ranked[k] { ranks[k] = crate::ops_value::decimal_rank(raw[r][k]); }
        }
        if r < input.len {
        let mut schema = [false; K];
        for k in 0..K {
            if equalities[k] { schema[k] = schema_datatype(raw[r][k]); }
        }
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
                let count = indices[step.b];
                let needle = values[step.a];
                let (opened, column, _) = reads[s];
                let temporal = (opened != 0) & keyless_time(needle.term);
                let time = if temporal {
                    assert(column < K);
                    crate::ops_value::read_time(needle.term, raw[r][column])
                } else { std::mem::zeroed() };
                let decimal = (opened != 0) & keyless_exact(needle.term);
                assert(!decimal | (column < K));
                let mut result = truth(false, false);
                for i in 0..16 {
                    if i < count {
                        let item = parameters[step.parameter + i];
                        let equal = if temporal { crate::ops_value::time_parameter(time, item, 0) }
                            else if decimal { crate::ops_value::decimal_parameter(images[r][column], item) }
                            else if (opened != 0) & untyped_pair(needle.term, item) { truth(false, !schema[column]) }
                            else { compare(0, needle, term(item), true) };
                        result = expr_core::logical_or(result, equal);
                    }
                }
                values[s] = boolean(result);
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
                        let u = crate::ops_value::read_time(a.term, raw[r][i]);
                        let v = crate::ops_value::read_time(b.term, raw[r][j]);
                        let equal = if x & y { crate::ops_value::time_equality(u, v) }
                            else if x { crate::ops_value::time_parameter(u, b.term, 0) }
                            else { crate::ops_value::time_parameter(v, a.term, 0) };
                        values[s] = boolean(equal);
                    } else if columns & (u | v) {
                        assert(i < K);
                        assert(j < K);
                        let equal = if u & v {
                            crate::ops_value::decimal_equality(raw[r][i], raw[r][j])
                        } else {
                            let image = if u { images[r][i] } else { images[r][j] };
                            let other = if u { b.term } else { a.term };
                            crate::ops_value::decimal_parameter(image, other)
                        };
                        values[s] = boolean(equal);
                    } else if columns & untyped_pair(a.term, b.term) {
                        assert(i < K);
                        values[s] = boolean(truth(false, !schema[i]));
                    } else if (family == 7) & (step.comparison == 0) & untyped_pair(a.term, b.term) {
                        assert(column < K);
                        values[s] = boolean(truth(false, !schema[column]));
                    } else if (family == 7) & keyless_exact(cell) & (step.comparison == 0) {
                        assert(column < K);
                        let other = if reverse { a.term } else { b.term };
                        values[s] = boolean(crate::ops_value::decimal_parameter(images[r][column], other));
                    } else if (family != 0) & (temporal | unavailable) {
                        let parameter = if reverse { a.term } else { b.term };
                        let op = if !reverse | (step.comparison == 0) { step.comparison }
                            else if step.comparison <= 2 { step.comparison + 2 }
                            else { step.comparison - 2 };
                        assert(column < K);
                        values[s] = boolean(if (family == 2) & (op != 0) {
                            crate::ops_value::compare_rank(cell, ranks[column], parameter, op)
                        } else {
                            crate::ops_value::compare_parameter(cell, raw[r][column], parameter, family - 1, op)
                        });
                    } else {
                        values[s] = boolean(compare(step.comparison, a, b, step.op == 6));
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
    input.rows[63][0] = boolean_cell(false);
    let steps = [
        Step { op: 0, a: 0, b: 0, parameter: 0, comparison: 0 },
        Step { op: 9, a: 0, b: 0, parameter: 0, comparison: 0 },
    ];
    let cells = terms(input, [unbound()], [0], steps);
    let yes = boolean_cell(true);
    let no = boolean_cell(false);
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
    let calendar = crate::term_key::calendar(text, false);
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
    parameters[0] = boolean_cell(true);
    let steps = [load, member];
    let reads = [none, (1, 0, false)];
    // An earlier type error is masked only by an active matching member.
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
    let images = crate::ops_value::decimal_images(raw);
    let (double, double_error) = crate::ops_value::decimal_parameter(images, parameters[1]);
    parameters[1].dt = DT_FLOAT;
    let (single, single_error) = crate::ops_value::decimal_parameter(images, parameters[1]);
    assert(single.value & !single_error);
    assert(!double.value & !double_error);
}

// A pair whose datatypes settle the result needs no spelling. Negation
// keeps a type error, so an error cannot stand in for an unequal value.
#[test]
fn keyless_values_differ_from_tagged_strings_without_an_error() {
    let mut tagged = unbound();
    tagged.bound = true;
    tagged.kind = 3;
    tagged.enc = 1;
    tagged.dt = DT_LANGSTRING;
    tagged.lang = 7;
    let mut other = tagged;
    other.enc = 2;
    let step = |op: u8, a: u32, b: u32| Step { op, a, b, parameter: 0, comparison: 0 };
    let steps = [step(0, 0, 0), step(1, 0, 0), step(2, 0, 1), step(5, 2, 2)];
    let reversed = [step(0, 0, 0), step(1, 0, 0), step(2, 1, 0), step(5, 2, 2)];
    let check = |cell: TermCell, unequal: bool| {
        let input = Table { len: 1, rows: [[cell]] };
        for program in [steps, reversed] {
            let result = evaluate(input, [tagged], program)[0];
            assert_eq(result.value, unequal);
            assert_eq(result.is_error, !unequal);
        }
    };
    // Any schema or foreign datatype, ill-typed numbers and Booleans, a wide
    // number, another tagged string and a resource.
    other.dt = 99;
    check(other, true);
    for dt in [DT_INTEGER, DT_DECIMAL, DT_BOOLEAN, DT_DOUBLE] {
        other.dt = dt;
        check(other, true);
    }
    other.dt = DT_DECIMAL;
    other.key_class = 0x7f;
    check(other, true);
    other.key_class = 0;
    other.dt = DT_LANGSTRING;
    check(other, true);
    other.kind = 1;
    other.dt = 0;
    check(other, true);
    other.kind = 3;
    // An ill-typed date has no value to differ from the string.
    other.dt = crate::suite_constants::DT_DATE;
    check(other, false);
    other.key_class = 8;
    other.key = 8 * crate::ops_closed_numeric::PREFIX;
    check(other, true);
}

#[test]
fn schema_literals_without_a_key_are_unequal_only_with_their_datatype_opened() {
    let mut time = unbound();
    time.bound = true;
    time.kind = 3;
    time.enc = 1;
    time.dt = 99;
    let mut later = time;
    later.enc = 2;
    let mut raw = crate::ops_core_profile::empty::<8>();
    let schema = "http://www.w3.org/2001/XMLSchema#time".as_bytes();
    raw.datatype_len = schema.len();
    for i in 0..schema.len() { raw.datatype[i] = schema[i]; }
    let mut foreign = raw;
    foreign.datatype[0] = 120;
    let step = |op: u8, a: u32, b: u32, parameter: u32|
        Step { op, a, b, parameter, comparison: 0 };
    let none = (0, 0, false);
    let pair = [step(0, 0, 0, 0), step(1, 0, 0, 0), step(2, 0, 1, 0)];
    let list = [step(0, 0, 0, 0), step(8, 0, 0, 0)];
    let columns = [step(0, 0, 0, 0), step(0, 0, 0, 1), step(2, 0, 1, 0)];
    let one = Table { len: 1, rows: [[time]] };
    let two = Table { len: 1, rows: [[time, later]] };
    for known in [true, false] {
        let raw = if known { raw } else { foreign };
        let parameter = evaluate_opened(one, [later], [0], pair, [[raw]], [none, none, (7, 0, false)])[0];
        let member = evaluate_opened(one, [later; 16], [1], list, [[raw]], [none, (1, 0, false)])[0];
        let column = evaluate_opened(
            two, [later], [0], columns, [[raw, raw]], [(1, 0, false), (1, 1, false), none],
        )[0];
        for result in [parameter, member, column] {
            assert(!result.value);
            assert_eq(result.is_error, !known);
        }
        let same = evaluate_opened(one, [time], [0], pair, [[raw]], [none, none, (7, 0, false)])[0];
        assert(same.value & !same.is_error);
        // Another datatype is a type error for every pair.
        later.dt = 98;
        let mixed = evaluate_opened(one, [later], [0], pair, [[raw]], [none, none, (7, 0, false)])[0];
        assert(!mixed.value & mixed.is_error);
        later.dt = 99;
    }
}

#[test]
fn wide_exact_numbers_are_true_and_calendar_values_have_no_boolean() {
    let mut cell = unbound();
    cell.bound = true;
    cell.kind = 3;
    cell.enc = 1;
    cell.key_class = 0x7f;
    cell.dt = DT_DECIMAL;
    let load = [Step { op: 0, a: 0, b: 0, parameter: 0, comparison: 0 }];
    let wide = evaluate(Table { len: 1, rows: [[cell]] }, [unbound()], load)[0];
    assert(wide.value & !wide.is_error);
    cell.dt = crate::suite_constants::DT_DATETIME;
    let time = evaluate(Table { len: 1, rows: [[cell]] }, [unbound()], load)[0];
    assert(!time.value & time.is_error);
}
