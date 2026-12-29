//! Credential graphs use scoped blank nodes. The issuer graph uses a reserved IRI.
//! The authenticated profile constrains credential order through the suite adapter.
use crate::table::{TermCell, Table, unbound, empty, append, assert_sorted, check_table, assert_table, same_term};
use crate::ops_closed_common::{get, project_row};
pub fn seed<let C: u32, let R: u32, let V: u32>(
    context: Table<C, V>, credential_count: u32, credential: u32,
    name: TermCell, capture: u32, constant: TermCell, out: Table<R, V>,
) {
    seed_graph(context, credential < credential_count, name, capture, constant, out);
}
pub fn issuer_seed<let C: u32, let R: u32, let V: u32>(
    context: Table<C, V>, present: bool, capture: u32, constant: TermCell, out: Table<R, V>,
) {
    seed_graph(context, present, crate::ops_core_suite::verified_issuers_graph(), capture, constant, out);
}
fn seed_graph<let C: u32, let R: u32, let V: u32>(
    context: Table<C, V>, present: bool, name: TermCell, capture: u32, constant: TermCell, out: Table<R, V>,
) {
    check_table(context); assert(context.len <= 1, "capture cardinality");
    crate::table::check_cell(constant); check_name(name);
    let captured = get(context.rows[0], capture);
    let selected = if captured.bound {captured} else {constant};
    let active = (context.len > 0) & present & (!selected.bound | same_term(selected, name));
    assert_table(append(empty(), context.rows[0], active), out);
}
pub fn graph<let A: u32, let C: u32, let R: u32, let VA: u32, let VC: u32, let V: u32>(
    input: Table<A, VA>, context: Table<C, VC>, columns: [u32; V], target: u32, capture: u32,
    name: TermCell, out: Table<R, V>,
) {
    check_table(input); check_table(context); check_name(name);
    assert(context.len <= 1, "capture cardinality"); assert(target <= V, "graph column");
    let mut rows = [[unbound(); V]; A];
    let mut take = [false; A];
    let captured = get(context.rows[0], capture);
    for i in 0..A {
        let mut row = project_row(input.rows[i], columns);
        let mut matches = (i < input.len) & (context.len > 0);
        for v in 0..V {if target == v {
            matches = matches & (!row[v].bound | same_term(row[v], name));
            if !captured.bound {row[v] = name;}
        }}
        rows[i] = row;
        take[i] = matches;
    }
    assert_sorted(rows, take, out);
}

fn check_name(name: TermCell) {
    crate::table::check_cell(name);
    assert((name.bound & (name.kind == 2)) | same_term(name, crate::ops_core_suite::verified_issuers_graph()), "graph name");
}

#[test(should_fail_with = "graph name")]
fn graph_name_rejects_other_iris() {
    check_name(crate::ops_core_suite::issuer_predicate());
}
