//! Contract controls for the suite-key bridges and shared numeric expression bridge.
use crate::ops_closed_arith::{integer,add,subtract,multiply,compare};
use crate::table::{TermCell,Table,unbound,empty,append};
use crate::ops_closed_numeric::{encode,OFFSET,PREFIX};
use crate::ops_closed_group::Aggregate;
fn int(n:u64)->TermCell {
    let mut c=encode(OFFSET+n as Field*1000000000000000000,false);c.key=c.key+PREFIX;
    c.lang=crate::suite_constants::LANG_EMPTY;c
}
fn input()->Table<4,1>{crate::table::canonicalize(append(append(empty(),[int(1)],true),[int(2)],true))}
fn sum(out:Table<4,1>){crate::ops_closed_group_plan::group(input(),out,[],[Aggregate{kind:2,column:0,distinct:false}]);}
#[test] fn group_bridge_honest(){sum(append(empty(),[int(3)],true));}
#[test(should_fail_with="operator length")] fn group_bridge_missing(){sum(empty());}
#[test(should_fail_with="operator length")] fn group_bridge_extra(){sum(append(append(empty(),[int(3)],true),[int(3)],true));}
#[test(should_fail_with="table order")] fn group_bridge_reordered(){
    let a=input();let mut out=crate::table::canonicalize(a);let t=out.rows[0];out.rows[0]=out.rows[1];out.rows[1]=t;
    crate::ops_closed_group_plan::group(a,out,[0],[]);
}
#[test(should_fail_with="table padding")] fn group_bridge_padding(){let mut out=append(empty(),[int(3)],true);out.rows[3]=[int(9)];sum(out);}
#[test(should_fail_with="operator capacity")] fn group_bridge_overflow(){crate::ops_closed_group_plan::group(input(),empty::<0,1>(),[],[Aggregate{kind:2,column:0,distinct:false}]);}
#[test(should_fail_with="operator rows")] fn group_bridge_hidden_sum_operand(){sum(append(empty(),[int(1)],true));}
#[test(should_fail_with="operator rows")] fn group_bridge_wrong_encoding(){let mut c=int(3);c.enc=c.enc+1;sum(append(empty(),[c],true));}
#[test(should_fail_with="numeric language")] fn group_bridge_wrong_language(){let mut c=int(3);c.lang=0;sum(append(empty(),[c],true));}
#[test(should_fail_with = "aggregate integer key is fractional")]
fn group_bridge_rejects_fractional_integer_result() {
    let _invalid = encode(OFFSET + 1, false);
}

#[test(should_fail_with = "suite numeric key prefix")]
fn group_bridge_missing_numeric_prefix() {
    let mut c = int(3);
    c.key = c.key - PREFIX;
    let _invalid = crate::ops_closed_group_plan::normalize(c);
}

#[test(should_fail_with = "suite numeric key prefix")]
fn group_bridge_extra_numeric_prefix() {
    let mut c = int(3);
    c.key = c.key + PREFIX;
    let _invalid = crate::ops_closed_group_plan::normalize(c);
}

#[test] fn group_bridge_empty_sum_is_zero(){crate::ops_closed_group_plan::group(empty::<4,1>(),append(empty::<4,1>(),[int(0)],true),[],[Aggregate{kind:2,column:0,distinct:false}]);}
fn iri(n:Field)->TermCell{TermCell{bound:true,kind:1,enc:n,key_class:0,key:0,dt:0,lang:0,scope:0}}
fn dataset()->crate::ops_core::Dataset<4>{crate::ops_core::Dataset{rows:[[iri(1),iri(2),iri(3)],[unbound();3],[iri(1),iri(2),iri(3)],[unbound();3]],active:[true,false,true,false],graphs:[unbound();4]}}
fn graph_out()->Table<4,2>{crate::table::canonicalize(append(append(empty(),[iri(3),crate::ops_closed_dataset::graph_name(0)],true),[iri(3),crate::ops_closed_dataset::graph_name(1)],true))}
fn graph(out:Table<4,2>){crate::ops_closed_dataset::graph_scan(dataset(),[0,2],[2,2],crate::ops_closed_dataset::unit_context(),[2,2,0,1],[1;4],[iri(1),iri(2),unbound(),unbound()],out);}
#[test] fn graph_scan_honest(){graph(graph_out());}
#[test(should_fail_with="operator length")] fn graph_scan_missing(){let mut out=graph_out();out.len=1;out.rows[1]=[unbound();2];graph(out);}
#[test(should_fail_with="operator length")] fn graph_scan_extra(){let mut out=graph_out();out=append(out,out.rows[1],true);graph(out);}
#[test(should_fail_with="table order")] fn graph_scan_reordered(){let mut out=graph_out();let row=out.rows[0];out.rows[0]=out.rows[1];out.rows[1]=row;graph(out);}
#[test(should_fail_with="table padding")] fn graph_scan_padding(){let mut out=graph_out();out.rows[3]=out.rows[0];graph(out);}
#[test(should_fail_with="operator capacity")] fn graph_scan_overflow(){crate::ops_closed_dataset::graph_scan(dataset(),[0,2],[2,2],crate::ops_closed_dataset::unit_context(),[2,2,0,1],[1;4],[iri(1),iri(2),unbound(),unbound()],empty::<1,2>());}
#[test(should_fail_with="operator length")] fn graph_scan_hidden_matching_graph(){let mut out=graph_out();out.len=0;out.rows=[[unbound();2];4];graph(out);}
#[test] fn default_scan_honest(){crate::ops_closed_dataset::scan(dataset(),crate::ops_closed_dataset::unit_context(),[1,1,0],[1;3],[iri(1),iri(2),unbound()],append(empty::<4,1>(),[iri(3)],true));}

fn repeated_scan_dataset() -> (crate::ops_core::Dataset<1>, Table<1,1>) {
    let mut subject = iri(1);
    subject.key = 11;
    let mut object = subject;
    object.key = 22;
    let mut graph = subject;
    graph.key = 33;
    let data = crate::ops_core::Dataset {
        rows: [[subject, iri(9), object]], active: [true], graphs: [graph],
    };
    (data, append(empty(), [subject], true))
}

#[test]
fn default_scan_keeps_the_first_position_of_a_repeated_variable() {
    let (data, out) = repeated_scan_dataset();
    crate::ops_closed_dataset::scan(
        data, crate::ops_closed_dataset::unit_context(),
        [0, 1, 0], [1; 3], [unbound(), iri(9), unbound()], out,
    );
}

#[test]
fn graph_scan_keeps_the_first_position_of_a_repeated_variable() {
    let (data, out) = repeated_scan_dataset();
    crate::ops_closed_dataset::graph_scan_bound(
        data, crate::ops_closed_dataset::unit_context(),
        [0, 1, 0, 0], [1; 4], [unbound(), iri(9), unbound(), unbound()], out,
    );
}

fn scattered_scan(first: Field, last: Field) {
    let cell = |enc: Field, key: Field| {
        let mut c = iri(enc);
        c.key = key;
        c
    };
    let p = iri(9);
    let rows = [
        [cell(5, 1), p, iri(7)], [cell(3, 2), p, iri(7)], [cell(1, 3), iri(8), iri(7)],
        [cell(5, 4), p, iri(7)], [cell(4, 5), p, iri(7)], [cell(3, 6), p, iri(7)],
    ];
    // The fifth row is hidden, so its subject must not appear.
    let data = crate::ops_core::Dataset {
        rows, active: [true, true, true, true, false, true], graphs: [unbound(); 6],
    };
    let mut out = append(empty::<4, 1>(), [cell(3, first)], true);
    out = append(out, [cell(5, last)], true);
    crate::ops_closed_dataset::scan(
        data, crate::ops_closed_dataset::unit_context(),
        [0, 1, 1], [1; 3], [unbound(), p, iri(7)], out,
    );
}

#[test]
fn default_scan_orders_rows_and_keeps_the_first_payload() { scattered_scan(2, 1); }

#[test(should_fail_with = "operator rows")]
fn default_scan_rejects_a_later_payload() { scattered_scan(6, 1); }

fn collected(target: [u32; 3], source: [u32; 2]) {
    let mut later = iri(3);
    later.key = 1;
    crate::ops_core::collect(
        [true, true, false], [[iri(3)], [later], [iri(4)]],
        append(empty::<2, 1>(), [iri(3)], true), target, source,
    );
}

#[test]
fn collected_rows_accept_the_first_position() { collected([0; 3], [0; 2]); }

#[test(should_fail_with = "scan first payload")]
fn collected_rows_reject_a_later_position() { collected([0; 3], [1, 0]); }

#[test(should_fail_with = "scan extra binding")]
fn collected_rows_reject_a_position_without_a_match() { collected([0; 3], [2, 0]); }

#[test(should_fail_with = "scan completeness or capacity")]
fn collected_rows_reject_a_target_past_the_table() { collected([1, 0, 0], [0; 2]); }

fn substitution_scan(out_key: Field) {
    let (data, mut out) = repeated_scan_dataset();
    let row = data.rows[0];
    out.rows[0][0].key = out_key;
    crate::ops_closed_substitute::scan::<1, 1, 1, 1, 1, 1, 1>(
        [[[row[0], row[1], row[2], unbound()]]], [1], 1, [1; 3],
        crate::ops_closed_dataset::unit_context(), [0, 1, 0], [1; 3],
        [unbound(), iri(9), unbound()], false, 0, out,
    );
}

#[test]
fn substitution_scan_keeps_the_first_position_payload() {
    substitution_scan(11);
}

#[test(should_fail_with = "operator rows")]
fn substitution_scan_rejects_the_later_position_payload() {
    substitution_scan(22);
}

#[test(should_fail_with="operator length")] fn default_scan_missing(){crate::ops_closed_dataset::scan(dataset(),crate::ops_closed_dataset::unit_context(),[1,1,0],[1;3],[iri(1),iri(2),unbound()],empty::<4,1>());}
#[test(should_fail_with="operator length")] fn default_scan_extra(){crate::ops_closed_dataset::scan(dataset(),crate::ops_closed_dataset::unit_context(),[1,1,0],[1;3],[iri(1),iri(2),unbound()],append(append(empty::<4,1>(),[iri(3)],true),[iri(3)],true));}
#[test(should_fail_with="table order")] fn default_scan_reordered(){let mut d=dataset();d.rows[2][2]=iri(4);let out=append(append(empty::<4,1>(),[iri(4)],true),[iri(3)],true);crate::ops_closed_dataset::scan(d,crate::ops_closed_dataset::unit_context(),[1,1,0],[1;3],[iri(1),iri(2),unbound()],out);}
#[test(should_fail_with="table padding")] fn default_scan_padding(){let mut out=append(empty::<4,1>(),[iri(3)],true);out.rows[3]=[iri(3)];crate::ops_closed_dataset::scan(dataset(),crate::ops_closed_dataset::unit_context(),[1,1,0],[1;3],[iri(1),iri(2),unbound()],out);}
#[test(should_fail_with="operator capacity")] fn default_scan_overflow(){crate::ops_closed_dataset::scan(dataset(),crate::ops_closed_dataset::unit_context(),[1,1,0],[1;3],[iri(1),iri(2),unbound()],empty::<0,1>());}
#[test] fn integer_arithmetic_signed_and_error_lanes(){
    let a=integer(int(30));let b=integer(int(10));assert(compare(multiply(a,b),integer(int(300)),0).value);
    let negative=subtract(b,a);assert(compare(add(negative,a),b,0).value);
    assert(multiply(integer(unbound()),a).1);
}
#[test(should_fail)] fn integer_multiplication_overflow_is_unsatisfiable(){let n=crate::expr_core::exact(crate::expr_core::INTEGER,false,281474976710656*1000000000000000000);let value=crate::ops_closed_arith::multiply((crate::expr_core::lane(n),false),(crate::expr_core::lane(n),false));assert(!value.0.capacity,"numeric capacity");}
#[test(should_fail_with="canonical credential order")]
fn equal_credential_ranks_are_refused() {
    crate::ops_closed_dataset::canonical_credentials([4,4],2);
}
#[test]
fn canonical_credential_ranks_ignore_padding() {
    crate::ops_closed_dataset::canonical_credentials([1,2,0,0],2);
}
#[test(should_fail_with="canonical credential order")] fn credential_order_is_constrained(){crate::ops_closed_dataset::canonical_credentials([2,1],2);}
#[test]
fn signed_blank_node_cannot_alias_a_credential_graph(){
    let mut lexical=std::collections::bounded_vec::BoundedVec::<u8,8>::new();
    for b in "vcqGraph".as_bytes() {lexical.push(b);}
    let cell=crate::term::open_term(2,lexical,std::collections::bounded_vec::BoundedVec::<u8,0>::new(),std::collections::bounded_vec::BoundedVec::<u8,0>::new(),[0;31],1);
    let raw=TermCell{bound:true,kind:2,enc:cell.identity(),key_class:0,key:0,dt:0,lang:0,scope:1};
    let dataset=crate::ops_core::Dataset{rows:[[raw,iri(2),iri(3)]],active:[true],graphs:[unbound();1]};
    crate::ops_closed_dataset::graph_scan(dataset,[0],[1],crate::ops_closed_dataset::unit_context(),[0,1,1,0],[1;4],[unbound(),iri(2),iri(3),unbound()],empty::<2,1>());
}
#[test]
fn graph_name_domain_is_pinned(){assert(crate::ops_closed_dataset::graph_name(0).enc==crate::term::credential_graph([0;2],0).identity());}

#[test(should_fail)]
fn integer_multiplication_rejects_modular_wrap(){let a=crate::ops_closed_numeric::read(OFFSET+761693500506309222409094138289133375*1000000000000000000,false);let b=crate::ops_closed_numeric::read(OFFSET+958703690306430087654759117285840627*1000000000000000000,false);let value=crate::ops_closed_arith::multiply(a,b);assert(!value.0.capacity,"numeric capacity");}
#[test(should_fail_with="operator rows")]
fn group_bridge_empty_group_cannot_claim_a_nonzero_sum(){crate::ops_closed_group_plan::group(empty::<4,1>(),append(empty::<4,1>(),[int(1)],true),[],[Aggregate{kind:2,column:0,distinct:false}]);}

#[test(should_fail_with="named scan requires bound graph")]
fn graph_scan_bound_requires_prepared_graph_names(){
    crate::ops_closed_dataset::graph_scan_bound(dataset(),crate::ops_closed_dataset::unit_context(),[2,2,0,1],[1;4],[iri(1),iri(2),unbound(),unbound()],graph_out());
}
#[test]
fn default_scan_duplicates_do_not_consume_the_output_bucket(){
    let d=crate::ops_core::Dataset{rows:[[iri(1),iri(2),iri(3)];8],active:[true;8],graphs:[unbound();8]};
    crate::ops_closed_dataset::scan(d,crate::ops_closed_dataset::unit_context(),[1,1,0],[1;3],[iri(1),iri(2),unbound()],append(empty::<1,1>(),[iri(3)],true));
}
#[test(should_fail_with="operator capacity")]
fn default_scan_further_distinct_row_overflows_after_duplicates(){
    let mut d=crate::ops_core::Dataset{rows:[[iri(1),iri(2),iri(3)];8],active:[true;8],graphs:[unbound();8]};d.rows[7][2]=iri(4);
    crate::ops_closed_dataset::scan(d,crate::ops_closed_dataset::unit_context(),[1,1,0],[1;3],[iri(1),iri(2),unbound()],append(empty::<1,1>(),[iri(3)],true));
}

#[test]
fn closed_row_bound_accepts_a_smaller_compiled_table(){crate::ops_closed_common::check_bound(append(empty::<4,1>(),[iri(1)],true),32);}
#[test(should_fail_with="table capacity")]
fn closed_row_bound_refuses_compiled_overflow(){let mut input=empty::<4,1>();input.len=5;crate::ops_closed_common::check_bound(input,32);}
#[test(should_fail_with="row request count")]
fn closed_row_bound_preserves_the_public_ceiling(){let input=append(append(empty::<4,1>(),[iri(1)],true),[iri(2)],true);crate::ops_closed_common::check_bound(input,1);}
#[test(should_fail_with="row request bound")]
fn closed_row_bound_refuses_a_zero_request_limit(){crate::ops_closed_common::check_bound(empty::<4,1>(),0);}
#[test]
fn closed_row_bound_preserves_rounded_request_limits(){crate::ops_closed_common::check_bound(append(empty::<4,1>(),[iri(1)],true),3);}

#[test]
fn order_profile_group_by_and_reduced() {
    let input = Table { len: 64, rows: [[iri(1)]; 64] };
    let out = Table { len: 1, rows: [[iri(1), int(64)]] };
    crate::ops_closed_group_plan::group(input, out, [0], [Aggregate { kind: 0, column: 1, distinct: false }]);
    crate::ops_core::select(input, input);
}

#[test]
fn order_profile_dataset() {
    let mut credentials = [[[iri(1), iri(2), iri(3), unbound()]; 256]; 4];
    for c in 0..4 {
        for j in 0..256 {
            credentials[c][j][0] = iri((c * 256 + j + 1) as Field);
        }
    }
    let data = crate::ops_core::open_dataset::<4,256,1024>(credentials, [256; 4], 4, [4, 256, 64]);
    assert(data.active[1023] & (data.rows[1023][0].enc == 1024));
}

fn evaluated_sums(first: TermCell) {
    let rows: Table<2, 2> = append(empty(), [unbound(), unbound()], true);
    let out: Table<1, 2> = append(empty(), [first, int(0)], true);
    let args = [Aggregate { kind: 2, column: 0, distinct: false },
                Aggregate { kind: 2, column: 1, distinct: false }];
    crate::ops_closed_group_plan::expressions(rows, out, [], args, [true, false]);
}

#[test]
fn group_bridge_skips_missing_variables_only() { evaluated_sums(unbound()); }

#[test(should_fail_with = "operator rows")]
fn group_bridge_rejects_zero_for_a_failed_expression() { evaluated_sums(int(0)); }
