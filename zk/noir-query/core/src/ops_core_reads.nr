//! Value reads over the complete input of an operator.
//! A table cell authenticates the identity of its term: kind, encoding and scope.
//! The datatype, language and key of a literal cell are claims until they are
//! opened. The checks here and `ops_lexical::check_read` rebuild the cell from its
//! bytes, on every active row; there is no private source index or
//! witness-selected subset of active rows. A consumer that inspects no more than
//! the identity needs no read.
//! Each check returns the table that the evaluator reads. It marks the class of
//! a literal whose key alone gives the wrong comparison.
use crate::table::{Table, equal_cell,packed};
use crate::suite_entry::BoundedTermOpening;

pub fn check<let R:u32,let V:u32,let K:u32,let L:u32,let D:u32,let G:u32>(
    input:Table<R,V>,raw:[[BoundedTermOpening<L,D,G>;K];R],columns:[u32;K]) {
    let _view=check_profiled(input,raw,columns,[crate::ops_core_suite::READ_ALL;K],[crate::table::unbound()]);
}

/// Reads whose columns carry compile-time datatype profiles (`ops_core_suite::READ_*`).
/// Public parameter cells are re-encoded by the verifier from its stored request.
/// Exact equality establishes the metadata and key of a cell without a private
/// lexical input.
pub fn check_profiled<let R:u32,let V:u32,let K:u32,let L:u32,let P:u32,let D:u32,let G:u32>(
    input:Table<R,V>,raw:[[BoundedTermOpening<L,D,G>;K];R],columns:[u32;K],profiles:[u32;K],parameters:[crate::table::TermCell;P]) -> Table<R,V> {
    assert(input.len<=R,"read table capacity");
    // Copy cell by cell. The compiler then sees that the view has the same
    // values as the input, and all their readers share their work.
    let mut view:Table<R,V> =crate::table::empty();
    view.len=input.len;
    for r in 0..R {for v in 0..V {view.rows[r][v]=input.rows[r][v];}}
    for k in 0..K {
        assert(columns[k]<V,"read column");
        for r in 0..R {
            let cell=input.rows[r][columns[k]];
            let mut marked=false;
            // Safety: the named parameter is compared. Without one, the cell
            // needs its opening.
            let mut public=equals_named(cell,parameters,unsafe {named(cell,parameters)});
            // Matching a parameter with an unavailable key does not
            // supply the spelling that its comparisons read.
            // The key of a string does not show whether the string has a value.
            public = public & (cell.key_class != 0x7f) & (cell.key_class != 0)
                & (cell.key_class != 6) & (cell.key_class != 7);
            let values=crate::ops_core_suite::read_values(raw[r][k],cell.dt,profiles[k]);
            let opened=(r<input.len) & cell.bound & (cell.kind==3) & !public;
            if opened {
                let (checked,mark)=crate::ops_core_suite::checked_profiled_literal(cell,raw[r][k],profiles[k],values);
                assert(equal_cell(checked,cell),"read opening differs from input cell");
                marked=mark;
            } else {
                assert(crate::suite_entry::is_absent(raw[r][k]),"unused read opening padding");
            }
            view.rows[r][columns[k]].key_class=if marked {crate::ops_core_expr::marked(cell).key_class} else {cell.key_class};
        }
    }
    view
}

fn equals_named<let P:u32>(cell:crate::table::TermCell,parameters:[crate::table::TermCell;P],claim:(bool,u32)) -> bool {
    let (public,at)=claim;
    let constants=parameters.map(packed);
    let held=packed(cell);
    if public {for f in 0..5 {assert(held[f]==constants[at][f],"named public constant");}}
    public
}

unconstrained fn named<let P:u32>(cell:crate::table::TermCell,parameters:[crate::table::TermCell;P]) -> (bool,u32) {
    let mut out=(false,0);
    for p in 0..P {if equal_cell(cell,parameters[p]) {out=(true,p);}}
    out
}

/// The table with the full cells of Boolean columns that this circuit computed.
/// Such a cell is one of two public terms, and its identity shows which one.
pub fn flags<let R:u32,let V:u32,let K:u32>(input:Table<R,V>,columns:[u32;K]) -> Table<R,V> {
    let yes=crate::ops_text::boolean(true);
    let no=crate::ops_text::boolean(false);
    let mut view=input;
    for k in 0..K {
        assert(columns[k]<V,"read column");
        for r in 0..R {
            let cell=input.rows[r][columns[k]];
            let value=cell.enc==yes.enc;
            let known=(cell.kind==3) & (value | (cell.enc==no.enc));
            assert(!cell.bound | known,"computed Boolean");
            view.rows[r][columns[k]]=if !cell.bound {crate::table::unbound()} else if value {yes} else {no};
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
    let _=check_profiled(input(),raw,[0],[crate::ops_core_suite::READ_ALL],[cell(integer(1)),cell(integer(2))]);
}
#[test(should_fail_with="key requires literal")]
fn reads_cannot_reuse_a_parameter_for_a_different_cell() {
    let raw=[[crate::ops_core_profile::empty::<65>()];2];
    let _=check_profiled(input(),raw,[0],[crate::ops_core_suite::READ_ALL],[cell(integer(2))]);
}
#[test(should_fail_with="key requires literal")]
fn reads_public_match_includes_value_metadata() {
    let raw=[[crate::ops_core_profile::empty::<65>()];2];
    let mut parameter=cell(integer(1));parameter.key=parameter.key+1;
    let _=check_profiled(input(),raw,[0],[crate::ops_core_suite::READ_ALL],[parameter,cell(integer(2))]);
}
#[test]
fn an_absent_opening_has_no_other_field() {
    let zero=crate::ops_core_profile::empty::<65>();
    assert(crate::suite_entry::is_absent(zero));
    let mut all=[zero;9];
    all[0].bound=true;all[1].kind=1;all[2].lexical[64]=1;all[3].lexical_len=1;all[4].datatype[40]=1;
    all[5].datatype_len=1;all[6].language[0]=1;all[7].language_len=1;all[8].key[30]=1;
    for raw in all {assert(!crate::suite_entry::is_absent(raw));}
}
#[test]
fn a_public_constant_can_have_any_place() {
    let all=[cell(integer(2)),cell(integer(1)),cell(integer(2))];
    assert(equals_named(cell(integer(2)),all,(true,0)) & equals_named(cell(integer(2)),all,(true,2)));
    assert(equals_named(cell(integer(1)),all,(true,1)) & !equals_named(cell(integer(3)),all,(false,0)));
}
#[test(should_fail_with="named public constant")]
fn another_constant_is_not_the_public_one() {
    let _=equals_named(cell(integer(1)),[cell(integer(2)),cell(integer(1))],(true,0));
}
#[test(should_fail_with="named public constant")]
fn a_constant_with_another_datatype_is_not_the_public_one() {
    let mut parameter=cell(integer(1));parameter.dt=parameter.dt+1;
    let _=equals_named(cell(integer(1)),[parameter],(true,0));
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
    // The signed key of this string is not the key of its lexical form.
    let mut raw=string_raw();raw.key[1]=57;
    let _=check_profiled(Table{rows:[[cell(raw)]],len:1},[[raw]],[0],[STRINGS_BY_IDENTITY],[crate::table::unbound()]);
}
#[test(should_fail_with="key requires literal")]
fn reads_typed_membership_still_needs_a_value_key() {
    let _=check_profiled(input(),[[crate::ops_core_profile::empty::<65>()];2],[0],[STRINGS_BY_IDENTITY],[crate::table::unbound()]);
}
global STRINGS_BY_IDENTITY:u32=crate::ops_core_suite::READ_ALL-crate::ops_core_suite::READ_STRING;
// A number and a string differ, but equal strings with other spellings do too.
#[test(should_fail_with="read opening differs from input cell")]
fn identity_strings_cannot_claim_the_datatype() {
    let mut table=input();
    table.rows[0][0].dt=crate::suite_constants::DT_STRING;
    let _=check_profiled(table,[[integer(1)],[integer(2)]],[0],[STRINGS_BY_IDENTITY],[crate::table::unbound()]);
}
fn claimed(change:fn(&mut crate::table::TermCell),profile:u32) {
    let mut table=input();
    let mut second=table.rows[1][0];change(&mut second);table.rows[1][0]=second;
    let _=check_profiled(table,[[integer(1)],[integer(2)]],[0],[profile],[crate::table::unbound()]);
}
// The read's profile does not cover the claimed datatype.
#[test(should_fail_with="read opening differs from input cell")]
fn reads_refuse_a_claimed_datatype_outside_the_profile() {
    claimed(|c| {c.dt=crate::suite_constants::DT_DATE;},crate::ops_core_suite::READ_INTEGER);
}
#[test(should_fail_with="read opening differs from input cell")]
fn reads_refuse_an_unknown_claimed_datatype() {claimed(|c| {c.dt=99;},crate::ops_core_suite::READ_ALL);}
#[test(should_fail_with="read opening differs from input cell")]
fn reads_refuse_a_claimed_language() {claimed(|c| {c.lang=1;},crate::ops_core_suite::READ_INTEGER);}
#[test(should_fail_with="read opening differs from input cell")]
fn reads_refuse_a_claimed_key_class() {claimed(|c| {c.key_class=0;},crate::ops_core_suite::READ_INTEGER);}
fn string_raw() -> BoundedTermOpening<65,41,1> {
    let mut raw=crate::ops_core_profile::empty::<65>();raw.bound=true;raw.kind=3;
    raw.lexical[0]=55;raw.lexical_len=1;
    let dt="http://www.w3.org/2001/XMLSchema#string".as_bytes();
    raw.datatype_len=dt.len();for i in 0..dt.len() {raw.datatype[i]=dt[i];}
    raw.key[0]=6;
    raw
}
#[test]
fn profiled_reads_check_values_inside_the_column_profile() {
    let numeric=crate::ops_core_suite::READ_INTEGER+crate::ops_core_suite::READ_DECIMAL;
    let _=check_profiled(input(),[[integer(1)],[integer(2)]],[0],[numeric],[crate::table::unbound()]);
}
#[test(should_fail_with="key disagrees with lexical form")]
fn profiled_reads_still_check_keys() {
    let numeric=crate::ops_core_suite::READ_INTEGER;
    let mut swapped=integer(1);swapped.lexical[0]=50;
    let _=check_profiled(input(),[[swapped],[integer(2)]],[0],[numeric],[crate::table::unbound()]);
}
// Ordering against a date constant never consumes a numeric key.
#[test]
fn profiled_reads_leave_a_supported_datatype_outside_the_profile_unchecked() {
    let mut forged=integer(1);forged.lexical[0]=57;
    let mut table=input();table.rows[0][0]=cell(forged);
    let _=check_profiled(table,[[forged],[integer(2)]],[0],[crate::ops_core_suite::READ_DATE],[crate::table::unbound()]);
}
#[test]
fn profiled_reads_leave_a_string_in_a_numeric_column_unchecked() {
    let numeric=crate::ops_core_suite::READ_INTEGER+crate::ops_core_suite::READ_DECIMAL;
    let mut table=input();
    table.rows[1][0]=cell(string_raw());
    let _=check_profiled(table,[[integer(1)],[string_raw()]],[0],[numeric],[crate::table::unbound()]);
}
#[test(should_fail_with="datatype specialization differs")]
fn profiled_reads_reject_substituted_integer_facets() {
    let numeric=crate::ops_core_suite::READ_INTEGER+crate::ops_core_suite::READ_DECIMAL;
    let mut table=input();
    table.rows[1][0].dt=crate::suite_constants::DT_LONG;
    let _=check_profiled(table,[[integer(1)],[integer(2)]],[0],[numeric],[crate::table::unbound()]);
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
    let view=check_profiled(table,[[raw]],[0],[crate::ops_core_suite::READ_ALL],[crate::table::unbound()]);
    assert_eq(view.rows[0][0].key_class,crate::ops_core_expr::MARK+6);
    let same=check_profiled(table,[[raw]],[0],[crate::ops_core_suite::READ_ALL],[cell(raw)]);
    assert(equal_cell(same.rows[0][0],view.rows[0][0]));
    let mut good=raw;
    good.lexical[2]=189;
    good.key[3]=189;
    let table=Table {rows:[[cell(good)]],len:1};
    let view=check_profiled(table,[[good]],[0],[crate::ops_core_suite::READ_ALL],[cell(raw)]);
    assert(equal_cell(view.rows[0][0],cell(good)));
}
#[test(should_fail_with="key requires literal")]
fn a_public_string_needs_its_opening() {
    let table=Table {rows:[[cell(string_raw())]],len:1};
    let empty=crate::ops_core_profile::empty::<65>();
    let _=check_profiled(table,[[empty]],[0],[crate::ops_core_suite::READ_ALL],[cell(string_raw())]);
}
#[test]
fn profiled_temporal_reads_report_mixed_ordering_errors() {
    let step=|op:u8,a:u32,b:u32,comparison:u8| crate::ops_core_expr::Step {op,a,b,parameter:0,comparison};
    let profile=crate::ops_core_suite::READ_DATE+crate::ops_core_suite::READ_DATETIME;
    for time in [false,true] {
        let raw=epoch(time,true);
        let other=cell(epoch(!time,true));
        let table=Table {rows:[[cell(raw)]],len:1};
        let _=check_profiled(table,[[raw]],[0],[profile],[other]);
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
    let _=check_profiled(table,[[raw]],[0],[profile],[other]);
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
    let _=check_profiled(table, [[invalid], [huge]], [0],
        [crate::ops_core_suite::READ_NUMERIC_VALID], [crate::table::unbound()]);
}

#[test(should_fail_with="numeric class disagrees with lexical form")]
fn reads_numeric_class_rejects_a_forged_error() {
    let mut raw = integer(1);
    raw.key = [0; 31];
    let _=check_profiled(Table {rows: [[cell(raw)]], len: 1}, [[raw]], [0],
        [crate::ops_core_suite::READ_NUMERIC_VALID], [crate::table::unbound()]);
}

#[test(should_fail_with="numeric class disagrees with lexical form")]
fn reads_numeric_class_rejects_a_forged_number() {
    let mut raw = integer(1);
    raw.lexical[0] = 120;
    let _=check_profiled(Table {rows: [[cell(raw)]], len: 1}, [[raw]], [0],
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
    let _=check_profiled(table, [[raw]], [0], [crate::ops_core_suite::READ_INTEGER], [crate::table::unbound()]);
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
    let _=check_profiled(Table { rows: [[original]], len: 1 }, [[raw]], [0],
        [crate::ops_core_suite::READ_DATETIME], [original]);
}

#[test]
fn stamp_read_opens_a_parameter_match() { read_stamp(false); }

#[test(should_fail_with="read opening differs from input cell")]
fn stamp_read_rejects_a_substituted_year() { read_stamp(true); }
fn flag_table() -> Table<3,2> {
    let mut table=crate::table::empty::<3,2>();
    table.len=3;
    // Only the identity of a cell binds a claimed key or datatype.
    table.rows[0][1]=crate::ops_text::boolean(true);
    table.rows[0][1].key=7;
    table.rows[1][1]=crate::ops_text::boolean(false);
    table
}
#[test]
fn flags_are_read_by_their_identity() {
    let view=flags(std::hint::black_box(flag_table()),[1]);
    assert(equal_cell(view.rows[0][1],crate::ops_text::boolean(true)));
    assert(equal_cell(view.rows[1][1],crate::ops_text::boolean(false)));
    assert(!view.rows[2][1].bound);
}
#[test(should_fail_with="computed Boolean")]
fn flags_refuse_another_term() {
    let mut table=flag_table();
    table.rows[2][1]=cell(integer(1));
    let _=flags(std::hint::black_box(table),[1]);
}
