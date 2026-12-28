//! Lexical key checks over the complete input of a value-consuming operator.
//! The authenticated term encoding binds each opening directly to its row;
//! there is no private source index or witness-selected subset of active rows.
//! Each check returns the table that the evaluator reads. It marks the class of
//! a literal whose key alone gives the wrong comparison.
use crate::table::{Table, equal_cell};
use crate::suite_entry::BoundedTermOpening;

pub fn check<let R:u32,let V:u32,let K:u32,let L:u32,let D:u32,let G:u32>(
    input:Table<R,V>,raw:[[BoundedTermOpening<L,D,G>;K];R],columns:[u32;K]) {
    let _view=check_with_parameters(input,raw,columns,[crate::table::unbound()]);
}

/// Public parameter cells are re-encoded by the verifier from its stored request.
/// Exact equality establishes their canonical key without a private lexical input.
/// The key of a string does not show whether the string has a value.
pub fn check_with_parameters<let R:u32,let V:u32,let K:u32,let L:u32,let P:u32,let D:u32,let G:u32>(
    input:Table<R,V>,raw:[[BoundedTermOpening<L,D,G>;K];R],columns:[u32;K],parameters:[crate::table::TermCell;P]) -> Table<R,V> {
    check_mode::<R,V,K,L,P,0,D,G>(input,raw,columns,parameters)
}

/// Equality and membership of plain strings use authenticated RDF identity.
/// Typed literals remain value consumers on every active input row.
pub fn check_identity_equalities<let R:u32,let V:u32,let K:u32,let L:u32,let P:u32,let D:u32,let G:u32>(
    input:Table<R,V>,raw:[[BoundedTermOpening<L,D,G>;K];R],columns:[u32;K],parameters:[crate::table::TermCell;P]) -> Table<R,V> {
    check_mode::<R,V,K,L,P,1,D,G>(input,raw,columns,parameters)
}
/// Reads whose columns carry compile-time datatype profiles (`ops_core_suite::READ_*`).
pub fn check_profiled<let R:u32,let V:u32,let K:u32,let L:u32,let P:u32,let D:u32,let G:u32>(
    input:Table<R,V>,raw:[[BoundedTermOpening<L,D,G>;K];R],columns:[u32;K],profiles:[u32;K],parameters:[crate::table::TermCell;P]) -> Table<R,V> {
    check_profiled_mode::<R,V,K,L,P,0,D,G>(input,raw,columns,profiles,parameters)
}
pub fn check_identity_profiled<let R:u32,let V:u32,let K:u32,let L:u32,let P:u32,let D:u32,let G:u32>(
    input:Table<R,V>,raw:[[BoundedTermOpening<L,D,G>;K];R],columns:[u32;K],profiles:[u32;K],parameters:[crate::table::TermCell;P]) -> Table<R,V> {
    check_profiled_mode::<R,V,K,L,P,1,D,G>(input,raw,columns,profiles,parameters)
}
fn check_mode<let R:u32,let V:u32,let K:u32,let L:u32,let P:u32,let IDENTITY_STRINGS:u32,let D:u32,let G:u32>(
    input:Table<R,V>,raw:[[BoundedTermOpening<L,D,G>;K];R],columns:[u32;K],parameters:[crate::table::TermCell;P]) -> Table<R,V> {
    check_profiled_mode::<R,V,K,L,P,IDENTITY_STRINGS,D,G>(input,raw,columns,[crate::ops_core_suite::READ_ALL;K],parameters)
}
fn check_profiled_mode<let R:u32,let V:u32,let K:u32,let L:u32,let P:u32,let IDENTITY_STRINGS:u32,let D:u32,let G:u32>(
    input:Table<R,V>,raw:[[BoundedTermOpening<L,D,G>;K];R],columns:[u32;K],profiles:[u32;K],parameters:[crate::table::TermCell;P]) -> Table<R,V> {
    assert(input.len<=R,"read table capacity");
    let mut view=input;
    for k in 0..K {
        assert(columns[k]<V,"read column");
        for r in 0..R {
            let cell=input.rows[r][columns[k]];
            let mut public=false;
            let mut marked=false;
            for p in 0..P {public=public | equal_cell(cell,parameters[p]);}
            // Matching a parameter with an unavailable key does not
            // supply the spelling that its comparisons read.
            public = public & (cell.key_class != 0x7f) & (cell.key_class != 0)
                & (cell.key_class != 6) & (cell.key_class != 7);
            let identity_only=(IDENTITY_STRINGS==1) & (cell.dt==crate::suite_constants::DT_STRING);
            let opened=(r<input.len) & cell.bound & (cell.kind==3) & !public & !identity_only;
            if opened {
                let keys = profiles[k] & crate::ops_core_suite::READ_ALL;
                let numeric = (profiles[k] & crate::ops_core_suite::READ_NUMERIC_VALID) != 0;
                if numeric {
                    let checked = crate::ops_core_suite::numeric_class_opening(raw[r][k]);
                    assert(equal_cell(checked,cell),"read opening differs from input cell");
                }
                if !numeric | (keys != 0) {
                    let (checked,mark)=crate::ops_core_suite::checked_profiled_literal(cell,raw[r][k],keys);
                    assert(equal_cell(checked,cell),"read opening differs from input cell");
                    marked=mark;
                }
            } else {
                let opening=raw[r][k];
                assert(!opening.bound & (opening.kind==0) & (opening.lexical_len==0)
                    & (opening.datatype_len==0) & (opening.language_len==0)
                    & (opening.lexical==[0;L]) & (opening.datatype==[0;D])
                    & (opening.language==[0;G]) & (opening.key==[0;31]),"unused read opening padding");
            }
            if marked {view.rows[r][columns[k]]=crate::ops_core_expr::marked(cell);}
        }
    }
    view
}

pub(crate) fn integer(value:u8) -> BoundedTermOpening<65,41,1> {
    let mut raw=crate::ops_core_profile::empty::<65>();raw.bound=true;raw.kind=3;
    raw.lexical[0]=48+value;raw.lexical_len=1;
    let dt="http://www.w3.org/2001/XMLSchema#integer".as_bytes();
    raw.datatype_len=dt.len();for i in 0..dt.len() {raw.datatype[i]=dt[i];}
    let key:Field=0x1800000000000000000000000000000000000000000000000000000000000
        + value as Field*1000000000000000000;
    let bytes=key.to_be_bytes::<32>();for i in 0..31 {raw.key[i]=bytes[i+1];}
    raw
}
fn cell<let L: u32, let D: u32, let G: u32>(raw: BoundedTermOpening<L, D, G>) -> crate::table::TermCell {
    let opened=crate::suite_entry::open_bounded_cell(raw,0);
    crate::table::TermCell {bound:opened.bound(),kind:opened.kind(),enc:opened.identity(),
        key_class:opened.key_class(),key:opened.key(),dt:opened.datatype(),lang:opened.language(),scope:opened.credential()}
}
fn input() -> Table<2,1> {
    // Both rows are checked even when a later consumer keeps only one of them.
    Table {rows:[[cell(integer(1))],[cell(integer(2))]],len:2}
}
#[test]
fn reads_check_every_active_input_row() {check(input(),[[integer(1)],[integer(2)]],[0]);}
#[test]
fn reads_accept_empty_unbound_and_identity_only_cells() {
    let raw=[[crate::ops_core_profile::empty::<65>()];2];
    check(crate::table::empty::<2,1>(),raw,[0]);
    let mut table=crate::table::empty::<2,1>();table.len=2;
    table.rows[1][0]=crate::table::TermCell {bound:true,kind:1,enc:7,key_class:0,key:0,dt:0,lang:0,scope:0};
    check(table,raw,[0]);
}
#[test]
fn reads_accept_exact_verifier_parameter_cells() {
    let raw=[[crate::ops_core_profile::empty::<65>()];2];
    check_with_parameters(input(),raw,[0],[cell(integer(1)),cell(integer(2))]);
}
#[test(should_fail_with="key requires literal")]
fn reads_cannot_reuse_a_parameter_for_a_different_cell() {
    let raw=[[crate::ops_core_profile::empty::<65>()];2];
    check_with_parameters(input(),raw,[0],[cell(integer(2))]);
}
#[test(should_fail_with="key requires literal")]
fn reads_public_match_includes_value_metadata() {
    let raw=[[crate::ops_core_profile::empty::<65>()];2];
    let mut parameter=cell(integer(1));parameter.key=parameter.key+1;
    check_with_parameters(input(),raw,[0],[parameter,cell(integer(2))]);
}
#[test(should_fail_with="key disagrees with lexical form")]
fn reads_refuse_swapped_lexical() {
    let mut swapped=integer(1);swapped.lexical[0]=50;check(input(),[[swapped],[integer(2)]],[0]);
}
#[test(should_fail_with="datatype specialization differs")]
fn reads_refuse_swapped_datatype() {
    let mut swapped=integer(1);
    swapped.datatype=[0;41];let dt="http://www.w3.org/2001/XMLSchema#decimal".as_bytes();
    swapped.datatype_len=dt.len();for i in 0..dt.len() {swapped.datatype[i]=dt[i];}
    check(input(),[[swapped],[integer(2)]],[0]);
}
#[test(should_fail_with="read opening differs from input cell")]
fn reads_refuse_a_different_quad_opening() {check(input(),[[integer(2)],[integer(2)]],[0]);}
#[test(should_fail_with="key disagrees with lexical form")]
fn reads_check_non_minimum_input_keys() {
    let mut raw=integer(2);raw.key[30]=raw.key[30]+1;
    let mut table=input();table.rows[1][0]=cell(raw);check(table,[[integer(1)],[raw]],[0]);
}
#[test(should_fail_with="key disagrees with lexical form")]
fn reads_check_rows_a_later_filter_rejects() {
    let mut raw=integer(1);raw.key[30]=raw.key[30]+1;
    let mut table=input();table.rows[0][0]=cell(raw);check(table,[[raw],[integer(2)]],[0]);
}
#[test(should_fail_with="unused read opening padding")]
fn reads_have_canonical_inactive_padding() {
    let mut table=input();table.len=1;table.rows[1]=[crate::table::unbound()];
    check(table,[[integer(1)],[integer(2)]],[0]);
}
// check_bytes constrains the sum of unused chunks to zero bits.
#[test(should_fail_with="call to assert_max_bit_size")]
fn reads_have_canonical_scalar_backing() {
    let mut raw=integer(1);raw.lexical[64]=1;
    check(input(),[[raw],[integer(2)]],[0]);
}
#[test(should_fail_with="read table capacity")]
fn reads_cannot_truncate_an_overflowing_input() {
    let mut table=input();table.len=3;check(table,[[integer(1)],[integer(2)]],[0]);
}
#[test(should_fail_with="read column")]
fn reads_cannot_select_another_column() {check(input(),[[integer(1)],[integer(2)]],[1]);}

#[test]
fn reads_plain_string_identity_needs_no_value_key() {
    let mut string=crate::table::unbound();string.bound=true;string.kind=3;
    string.dt=crate::suite_constants::DT_STRING;string.enc=7;string.key_class=6;string.key=17;
    check_identity_equalities(Table{rows:[[string]],len:1},[[crate::ops_core_profile::empty::<65>()]],[0],[crate::table::unbound()]);
}
#[test(should_fail_with="key requires literal")]
fn reads_typed_membership_still_needs_a_value_key() {
    check_identity_equalities(input(),[[crate::ops_core_profile::empty::<65>()];2],[0],[crate::table::unbound()]);
}
fn string_raw() -> BoundedTermOpening<65,41,1> {
    let mut raw=crate::ops_core_profile::empty::<65>();raw.bound=true;raw.kind=3;
    raw.lexical[0]=55;raw.lexical_len=1;
    let dt="http://www.w3.org/2001/XMLSchema#string".as_bytes();
    raw.datatype_len=dt.len();for i in 0..dt.len() {raw.datatype[i]=dt[i];}
    raw
}
#[test]
fn profiled_reads_check_values_inside_the_column_profile() {
    let numeric=crate::ops_core_suite::READ_INTEGER+crate::ops_core_suite::READ_DECIMAL;
    check_profiled(input(),[[integer(1)],[integer(2)]],[0],[numeric],[crate::table::unbound()]);
}
#[test(should_fail_with="key disagrees with lexical form")]
fn profiled_reads_still_check_keys() {
    let numeric=crate::ops_core_suite::READ_INTEGER;
    let mut swapped=integer(1);swapped.lexical[0]=50;
    check_profiled(input(),[[swapped],[integer(2)]],[0],[numeric],[crate::table::unbound()]);
}
// Ordering against a date constant never consumes a numeric key.
#[test]
fn profiled_reads_leave_a_supported_datatype_outside_the_profile_unchecked() {
    let mut forged=integer(1);forged.lexical[0]=57;
    check_profiled(input(),[[forged],[integer(2)]],[0],[crate::ops_core_suite::READ_DATE],[crate::table::unbound()]);
}
#[test]
fn profiled_reads_leave_a_string_in_a_numeric_column_unchecked() {
    let numeric=crate::ops_core_suite::READ_INTEGER+crate::ops_core_suite::READ_DECIMAL;
    let mut table=input();
    table.rows[1][0]=crate::table::TermCell {bound:true,kind:3,enc:7,key_class:6,key:0,dt:crate::suite_constants::DT_STRING,lang:0,scope:0};
    check_profiled(table,[[integer(1)],[string_raw()]],[0],[numeric],[crate::table::unbound()]);
}
#[test(should_fail_with="datatype specialization differs")]
fn profiled_reads_reject_substituted_integer_facets() {
    let numeric=crate::ops_core_suite::READ_INTEGER+crate::ops_core_suite::READ_DECIMAL;
    let mut table=input();
    table.rows[1][0].dt=crate::suite_constants::DT_LONG;
    check_profiled(table,[[integer(1)],[integer(2)]],[0],[numeric],[crate::table::unbound()]);
}
// A string and a number differ. An order between them is an error for every
// key payload, which a read for the order leaves unchecked.
#[test]
fn unchecked_out_of_profile_comparisons_ignore_key_payload() {
    let string = crate::table::TermCell {
        bound: true, kind: 3, enc: 7, key_class: 6, dt: crate::suite_constants::DT_STRING,
        key: 6 * 0x1000000000000000000000000000000000000000000000000000000000000,
        lang: 0, scope: 0,
    };
    let number = cell(integer(1));
    let mut strings = Table { rows: [[string]; 2], len: 2 };
    strings.rows[1][0].key += 0x3100000000000000000000000000000000000000000000000000000000;
    let mut numbers = Table { rows: [[number]; 2], len: 2 };
    numbers.rows[0][0].key += 1;
    numbers.rows[1][0].key += 2;
    let step = |op: u8, a: u32, b: u32, comparison: u8|
        crate::ops_core_expr::Step { op, a, b, parameter: 0, comparison };
    for pair in [(strings, number), (numbers, string)] {
        for comparison in [0, 1, 2, 3, 4] {
            let program = [step(0, 0, 0, 0), step(1, 0, 0, 0), step(2, 0, 1, comparison), step(5, 2, 2, 0)];
            for result in crate::ops_core_expr::evaluate(pair.0, [pair.1], program) {
                assert_eq(result.value, comparison == 0);
                assert_eq(result.is_error, comparison != 0);
            }
        }
    }
}
// The view marks a string without a value. A public constant does not state
// whether the equal string has one.
#[test]
fn reads_mark_a_string_without_a_value() {
    let mut raw=string_raw();
    raw.lexical[0]=239;raw.lexical[1]=191;raw.lexical[2]=190;raw.lexical_len=3;
    raw.key=crate::term_key::string_key(std::collections::bounded_vec::BoundedVec::<u8,3>::from_array([239,191,190])).1.to_be_bytes::<31>();
    let table=Table {rows:[[cell(raw)]],len:1};
    let view=check_with_parameters(table,[[raw]],[0],[crate::table::unbound()]);
    assert_eq(view.rows[0][0].key_class,crate::ops_core_expr::MARK+6);
    let same=check_with_parameters(table,[[raw]],[0],[cell(raw)]);
    assert(equal_cell(same.rows[0][0],view.rows[0][0]));
    let mut good=raw;
    good.lexical[2]=189;
    good.key[3]=189;
    let table=Table {rows:[[cell(good)]],len:1};
    let view=check_with_parameters(table,[[good]],[0],[cell(raw)]);
    assert(equal_cell(view.rows[0][0],cell(good)));
}
#[test(should_fail_with="class disagrees with datatype")]
fn a_public_string_needs_its_opening() {
    let table=Table {rows:[[cell(string_raw())]],len:1};
    let empty=crate::ops_core_profile::empty::<65>();
    let _=check_with_parameters(table,[[empty]],[0],[cell(string_raw())]);
}
#[test]
fn profiled_temporal_reads_report_mixed_ordering_errors() {
    let step=|op:u8,a:u32,b:u32,comparison:u8| crate::ops_core_expr::Step {op,a,b,parameter:0,comparison};
    let profile=crate::ops_core_suite::READ_DATE+crate::ops_core_suite::READ_DATETIME;
    for time in [false,true] {
        let raw=epoch(time,true);
        let other=cell(epoch(!time,true));
        let table=Table {rows:[[cell(raw)]],len:1};
        check_profiled(table,[[raw]],[0],[profile],[other]);
        for comparison in [1,2,3,4] {
            let compared=crate::ops_core_expr::evaluate(table,[other],
                [step(0,0,0,0),step(1,0,0,0),step(2,0,1,comparison)])[0];
            assert(!compared.value & compared.is_error);
        }
    }
}

// Both epoch spellings have a zero time word before biasing. Changing the
// first day of the month to day zero keeps the datatype but invalidates it.
fn epoch(time:bool, valid:bool) -> BoundedTermOpening<65,41,1> {
    let mut raw=crate::ops_core_profile::empty::<65>();
    raw.bound=true;
    raw.kind=3;
    let lexical="1970-01-01T00:00:00Z".as_bytes();
    let datatype="http://www.w3.org/2001/XMLSchema#dateTime".as_bytes();
    raw.lexical_len=if time {20} else {10};
    raw.datatype_len=if time {41} else {37};
    for i in 0..20 {if i<raw.lexical_len {raw.lexical[i]=lexical[i];}}
    for i in 0..41 {if i<raw.datatype_len {raw.datatype[i]=datatype[i];}}
    if valid {
        raw.key[0]=if time {3} else {8};
        raw.key[1]=128;
    } else {
        raw.lexical[9]=48;
    }
    raw
}

fn equality_read(raw:BoundedTermOpening<65,41,1>, other:crate::table::TermCell) -> Table<1,1> {
    let table=Table {rows:[[cell(raw)]],len:1};
    let profile=crate::ops_core_suite::READ_ALL & !crate::ops_core_suite::READ_STRING;
    check_identity_profiled(table,[[raw]],[0],[profile],[other]);
    table
}

#[test]
fn cross_family_equality_and_membership_follow_the_lexical_form() {
    let step=|op:u8,a:u32,b:u32| crate::ops_core_expr::Step {op,a,b,parameter:0,comparison:0};
    let load=step(0,0,0);
    let parameter=step(1,0,0);
    let negate=step(5,2,2);
    for time in [false,true] {
        let other=if time {cell(epoch(false,true))} else {cell(integer(1))};
        for valid in [true,false] {
            let table=equality_read(epoch(time,valid),other);
            // A date differs from an integer and from a dateTime. An
            // invalid literal is an error, also under negation.
            let comparable = valid;
            for op in [2,6] {
                let compare=step(op,0,1);
                let result=crate::ops_core_expr::evaluate(table,[other],[load,parameter,compare])[0];
                assert(!result.value & (result.is_error == !comparable));
                let negated=crate::ops_core_expr::evaluate(table,[other],[load,parameter,compare,negate])[0];
                assert((negated.value == comparable) & (negated.is_error == !comparable));
            }
            let list=step(8,0,0);
            let not=step(5,1,1);
            let result=crate::ops_core_expr::evaluate_indexed(table,[other;16],[1],[load,list,not])[0];
            assert((result.value == comparable) & (result.is_error == !comparable));
        }
    }
}

fn swap_temporal_class(time:bool, valid:bool) {
    let original=epoch(time,valid);
    let mut changed=original;
    changed.key=epoch(time,!valid).key;
    assert(cell(original).enc == cell(changed).enc);
    assert(cell(original).key_class != cell(changed).key_class);
    let other=if time {cell(epoch(false,true))} else {cell(integer(1))};
    let _=equality_read(changed,other);
}
#[test(should_fail_with="key disagrees with lexical form")]
fn equality_rejects_missing_date_class() {swap_temporal_class(false,true);}
#[test(should_fail_with="key disagrees with lexical form")]
fn equality_rejects_date_class_for_invalid_day() {swap_temporal_class(false,false);}
#[test(should_fail_with="key disagrees with lexical form")]
fn equality_rejects_missing_date_time_class() {swap_temporal_class(true,true);}
#[test(should_fail_with="key disagrees with lexical form")]
fn equality_rejects_date_time_class_for_invalid_day() {swap_temporal_class(true,false);}

#[test]
fn reads_numeric_class_accepts_both_errors_and_large_numbers() {
    let mut invalid = integer(1);
    invalid.lexical[0] = 120;
    invalid.key = [0; 31];
    let mut huge = integer(1);
    huge.lexical = [57; 65];
    huge.lexical_len = 65;
    huge.key = [0; 31];
    huge.key[0] = 127;
    let table = Table {rows: [[cell(invalid)], [cell(huge)]], len: 2};
    check_profiled(table, [[invalid], [huge]], [0],
        [crate::ops_core_suite::READ_NUMERIC_VALID], [crate::table::unbound()]);
}

#[test(should_fail_with="numeric class disagrees with lexical form")]
fn reads_numeric_class_rejects_a_forged_error() {
    let mut raw = integer(1);
    raw.key = [0; 31];
    check_profiled(Table {rows: [[cell(raw)]], len: 1}, [[raw]], [0],
        [crate::ops_core_suite::READ_NUMERIC_VALID], [crate::table::unbound()]);
}

#[test(should_fail_with="numeric class disagrees with lexical form")]
fn reads_numeric_class_rejects_a_forged_number() {
    let mut raw = integer(1);
    raw.lexical[0] = 120;
    check_profiled(Table {rows: [[cell(raw)]], len: 1}, [[raw]], [0],
        [crate::ops_core_suite::READ_NUMERIC_VALID], [crate::table::unbound()]);
}

fn double_opening(forge: bool) -> BoundedTermOpening<65,41,1> {
    let mut raw = integer(2);
    let dt = "http://www.w3.org/2001/XMLSchema#double".as_bytes();
    raw.datatype = [0; 41];
    raw.datatype_len = dt.len();
    for i in 0..dt.len() { raw.datatype[i] = dt[i]; }
    raw.key = crate::term_key::float_key(true, false, 0x4000000000000000).1.to_be_bytes::<31>();
    if forge { raw.lexical[0] = 49; }
    raw
}

#[test(should_fail_with="IEEE key differs from lexical form")]
fn numeric_column_rechecks_ieee_spelling() {
    let raw = double_opening(true);
    let _bad = crate::ops_number::read([crate::ops_lexical::constant(cell(raw), raw)]);
}

fn read_double(forge: bool) {
    let raw = double_opening(forge);
    let table = Table { rows: [[cell(raw)]], len: 1 };
    check_profiled(table, [[raw]], [0], [crate::ops_core_suite::READ_INTEGER], [crate::table::unbound()]);
}

#[test]
fn profiled_reads_recompute_promoted_ieee_keys() { read_double(false); }

#[test(should_fail_with="key disagrees with lexical form")]
fn profiled_reads_reject_ieee_key_with_a_different_spelling() { read_double(true); }

fn read_stamp(forge: bool) {
    let mut raw: BoundedTermOpening<20, 46, 1> = BoundedTermOpening {
        bound: true, kind: 3, lexical: "2024-01-01T00:00:00Z".as_bytes(), lexical_len: 20,
        datatype: "http://www.w3.org/2001/XMLSchema#dateTimeStamp".as_bytes(), datatype_len: 46,
        language: [0], language_len: 0, key: [0; 31],
    };
    let original = cell(raw);
    assert(original.dt == crate::suite_constants::DT_DATETIMESTAMP);
    if forge { raw.lexical[3] = 54; }
    // Even equality to a public term gives no comparison key for a stamp.
    check_profiled(Table { rows: [[original]], len: 1 }, [[raw]], [0],
        [crate::ops_core_suite::READ_DATETIME], [original]);
}

#[test]
fn stamp_read_opens_a_parameter_match() { read_stamp(false); }

#[test(should_fail_with="read opening differs from input cell")]
fn stamp_read_rejects_a_substituted_year() { read_stamp(true); }
