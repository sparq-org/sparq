//! Numeric bytecode wiring over the shared arithmetic and comparison gadgets.
use crate::table::{TermCell,Table};
use crate::ops_core::Boolean;
use crate::expr_core::{Lane,Numeric};
use crate::ops_closed_numeric::{PREFIX};
use crate::suite_constants::{CLASS_DECIMAL,CLASS_DOUBLE,DT_DECIMAL};
pub struct Step {pub op:u8,pub a:u32,pub b:u32,pub parameter:u32}
pub fn integer(c:TermCell)->(Lane<Numeric>,bool){
    if !c.bound {(crate::expr_core::lane(crate::expr_core::zero_numeric()),true)} else {
        let numeric=(c.kind==3)&(c.key_class==CLASS_DECIMAL)&(crate::term_key::integer_datatype(c.dt)|(c.dt==DT_DECIMAL));
        assert(c.key_class!=127,"numeric capacity");
        assert(c.key_class!=CLASS_DOUBLE,"floating-point arithmetic");
        if numeric {crate::ops_closed_numeric::read(c.key-PREFIX,c.dt==DT_DECIMAL)}
        else {(crate::expr_core::lane(crate::expr_core::zero_numeric()),true)}
    }
}
fn binary(a:(Lane<Numeric>,bool),b:(Lane<Numeric>,bool),op:u8)->(Lane<Numeric>,bool){
    // The exact kernel uses a common decimal scale. Preserve the promoted
    // datatype of the operands, including integer subtypes promoted to integer.
    let (mut result,error)=crate::ops_closed_numeric::binary(a,b,op);
    result.value.ty=crate::expr_arith::promoted_type(a.0.value.ty,b.0.value.ty,false);
    (result,error)
}
pub fn add(a:(Lane<Numeric>,bool),b:(Lane<Numeric>,bool))->(Lane<Numeric>,bool){binary(a,b,crate::expr_arith::ADD)}
pub fn subtract(a:(Lane<Numeric>,bool),b:(Lane<Numeric>,bool))->(Lane<Numeric>,bool){binary(a,b,crate::expr_arith::SUB)}
pub fn multiply(a:(Lane<Numeric>,bool),b:(Lane<Numeric>,bool))->(Lane<Numeric>,bool){binary(a,b,crate::expr_arith::MUL)}
pub fn compare(a:(Lane<Numeric>,bool),b:(Lane<Numeric>,bool),op:u8)->Boolean{
    let (v,e)=crate::ops_closed_numeric::compare(a,b,op);
    assert(!v.capacity,"numeric capacity");Boolean{value:v.value,is_error:e}
}
pub fn evaluate<let R:u32,let V:u32,let P:u32,let E:u32>(input:Table<R,V>,parameters:[TermCell;P],steps:[Step;E],op:u8,left:u32,right:u32)->[Boolean;R]{
    crate::table::check_table(input);
    evaluate_rows(input,parameters,steps,op,left,right)
}

pub fn evaluate_overlaid<let R:u32,let V:u32,let C:u32,let VC:u32,let W:u32,let P:u32,let E:u32>(
    input:Table<R,V>,context:Table<C,VC>,columns:[u32;W],context_cols:[u32;W],
    parameters:[TermCell;P],steps:[Step;E],op:u8,left:u32,right:u32,
)->[Boolean;R] {
    let rows=crate::ops_closed_common::overlay(input,context,columns,context_cols);
    evaluate_rows(rows,parameters,steps,op,left,right)
}

fn evaluate_rows<let R:u32,let V:u32,let P:u32,let E:u32>(input:Table<R,V>,parameters:[TermCell;P],steps:[Step;E],op:u8,left:u32,right:u32)->[Boolean;R]{
    assert((left<E)&(right<E),"integer roots");
    for s in 0..E {let step=steps[s];
        if step.op==0 {assert(step.parameter<=V,"integer column");}
        else if step.op==1 {assert(step.parameter<P,"integer parameter");}
        else {assert((step.a<s)&(step.b<s),"integer topology");assert((step.op>=2)&(step.op<=4),"integer opcode");}
    }
    let mut output=[Boolean{value:false,is_error:true};R];
    for r in 0..R {if r<input.len {
        let mut values=[(crate::expr_core::lane(crate::expr_core::zero_numeric()),true);E];
        let mut nonnumeric=[false;E];
        for s in 0..E {
            let step=steps[s];
            if step.op<=1 {
                let mut c=crate::table::unbound();
                if step.op==0 {
                    for v in 0..V {if v==step.parameter {c=input.rows[r][v];}}
                } else {
                    assert(step.parameter<P,"integer parameter");
                    c=parameters[step.parameter];
                }
                values[s]=integer(c);
                nonnumeric[s] = c.bound & ((c.kind != 3)
                    | (crate::ops_core_expr::valued(c) & !crate::ops_core_expr::numeric_class(c)));
            }
            else {assert((step.a<s)&(step.b<s),"integer topology");let a=values[step.a];let b=values[step.b];
                if step.op==2 {values[s]=add(a,b);}else if step.op==3 {values[s]=subtract(a,b);}else {assert(step.op==4,"integer opcode");values[s]=multiply(a,b);}}
        }
        assert((left<E)&(right<E),"integer roots");
        let numeric=compare(values[left],values[right],op);
        // A number differs from a resource and from a literal with another kind
        // of value. A literal without a value raises an error.
        let unlike=(nonnumeric[left] & !values[right].1) | (nonnumeric[right] & !values[left].1);
        output[r]=if (op==crate::expr_compare::EQ) & unlike {
            Boolean{value:false,is_error:false}
        } else {numeric};
    }}
    output
}

fn int_operand()->TermCell {
    let mut c=crate::table::unbound();
    c.bound=true;
    c.kind=3;
    c.key_class=1;
    c.dt=crate::suite_constants::DT_INT;
    c.key=PREFIX+crate::ops_closed_numeric::OFFSET+crate::expr_core::SCALE;
    c
}

#[test]
fn derived_integer_promotes_to_integer_or_decimal() {
    let mut c=int_operand();
    let n=integer(c);
    let (sum,error)=add(n,n);
    assert(!error & !sum.capacity);
    assert_eq(sum.value.ty,crate::expr_core::INTEGER);
    assert_eq(sum.value.magnitude,2*crate::expr_core::SCALE);
    c.dt=crate::suite_constants::DT_DECIMAL;
    assert_eq(add(n,integer(c)).0.value.ty,crate::expr_core::DECIMAL);
}

#[test(should_fail_with="floating-point arithmetic")]
fn floating_operand_cannot_be_an_expression_error() {
    let mut c=crate::table::unbound();
    c.bound=true;
    c.kind=3;
    c.key_class=crate::suite_constants::CLASS_DOUBLE;
    c.dt=crate::suite_constants::DT_FLOAT;
    let _number=integer(c);
}

// Compare (n + n) with a term parameter, including errors in the sum.
fn compare_term(n:TermCell,other:TermCell,op:u8)->Boolean {
    let row=Table{rows:[[n]],len:1};
    let steps=[Step{op:0,a:0,b:0,parameter:0},Step{op:2,a:0,b:0,parameter:0},
               Step{op:1,a:0,b:0,parameter:0}];
    evaluate_rows(row,[other],steps,op,1,2)[0]
}

fn resource(kind:u8)->TermCell {
    let mut c=crate::table::unbound();
    c.bound=true;
    c.kind=kind;
    c
}

#[test]
fn equality_with_another_kind_of_value_is_false() {
    let mut c=crate::table::unbound();
    c.bound=true;
    c.kind=3;
    c.dt=crate::suite_constants::DT_LANGSTRING;
    let eq=compare_term(int_operand(),c,crate::expr_compare::EQ);
    assert(!eq.value & !eq.is_error);
    // A string with a value differs too. A literal without one is an error.
    c.dt=crate::suite_constants::DT_STRING;
    c.key_class=6;
    let eq=compare_term(int_operand(),c,crate::expr_compare::EQ);
    assert(!eq.value & !eq.is_error);
    assert(compare_term(int_operand(),c,crate::expr_compare::LT).is_error);
    assert(compare_term(int_operand(),crate::ops_core_expr::marked(c),crate::expr_compare::EQ).is_error);
    c.key_class=0;
    c.dt=crate::suite_constants::DT_BOOLEAN;
    assert(compare_term(int_operand(),c,crate::expr_compare::EQ).is_error);
}

#[test]
fn numeric_equality_distinguishes_resources_from_errors() {
    for kind in [1,2] {
        let eq=compare_term(int_operand(),resource(kind),crate::expr_compare::EQ);
        assert(!eq.value & !eq.is_error);
        assert(compare_term(int_operand(),resource(kind),crate::expr_compare::LT).is_error);
        assert(compare_term(crate::table::unbound(),resource(kind),crate::expr_compare::EQ).is_error);
    }
}

#[test(should_fail_with="numeric capacity")]
fn resource_equality_preserves_capacity() {
    let mut n=int_operand();
    n.key=PREFIX+crate::ops_closed_numeric::OFFSET+crate::expr_core::EXACT_LIMIT;
    let _eq=compare_term(n,resource(1),crate::expr_compare::EQ);
}
