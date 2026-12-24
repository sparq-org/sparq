//! Bridge between suite-prefixed keys and the complete grouping relation.
use crate::table::{TermCell,Table,check_table};
use crate::ops_closed_group::{Aggregate, NumericTypes, Having};
use crate::ops_closed_numeric::{PREFIX,encode};
use crate::suite_constants::{DT_INTEGER, DT_DECIMAL, LANG_EMPTY};
pub(crate) fn normalize(mut c: TermCell) -> TermCell {
    if c.bound & (c.kind == 3) & (c.key_class == 1) {
        let bytes=c.key.to_be_bytes::<32>();
        assert((bytes[0] == 0) & (bytes[1] == 1), "suite numeric key prefix");
        let lang=LANG_EMPTY;
        assert(c.lang == lang, "numeric language");
        c.key=c.key-PREFIX;c.lang=0;
    }
    c
}
pub fn group<let A:u32,let R:u32,let V:u32,let G:u32,let M:u32,let W:u32>(
    input:Table<A,V>,out:Table<R,W>,columns:[u32;G],specs:[Aggregate;M],
) {
    expressions(input, out, columns, specs, [false; M]);
}

pub fn expressions<let A:u32,let R:u32,let V:u32,let G:u32,let M:u32,let W:u32>(
    input: Table<A,V>, out: Table<R,W>, columns: [u32;G], specs: [Aggregate;M],
    computed: [bool; M],
) {
    check_table(input);check_table(out);
    // The public plan tells us which columns were produced by an expression.
    // Its failure bit is the absence of the checked result on a real row.
    let mut errors = [[false; M]; A];
    for m in 0..M {
        for v in 0..V {
            if computed[m] & (specs[m].column == v) {
                for i in 0..A { errors[i][m] = (i < input.len) & !input.rows[i][v].bound; }
            }
        }
    }
    let mut normalized=input;let mut expected=out;
    for i in 0..A {for v in 0..V {normalized.rows[i][v]=normalize(input.rows[i][v]);}}
    for i in 0..R {for v in 0..W {expected.rows[i][v]=normalize(out.rows[i][v]);}}
    let types=NumericTypes {integer_dt:DT_INTEGER,decimal_dt:DT_DECIMAL};
    let having=Having {enabled:false,column:0,comparison:0,rhs:crate::table::unbound()};
    if (G == 0) & (R > 0) {
        assert(out.len <= 1, "operator length");
        let singleton=Table {rows:[expected.rows[0]],len:expected.len};
        crate::ops_closed_group::group(normalized,singleton,columns,specs,errors,types,having,encode);
    } else {
        crate::ops_closed_group::group(normalized,expected,columns,specs,errors,types,having,encode);
    }
}

// The public output capacity bounds every group. Checking membership in
// both directions proves coverage and rules out duplicate or invented keys.
pub fn partitions<let A: u32, let V: u32, let R: u32, let W: u32, let G: u32>(
    input: Table<A, V>, out: Table<R, W>, columns: [u32; G],
) -> [[bool; A]; R] {
    check_table(input);
    check_table(out);
    assert(G <= W);
    for c in columns { assert(c < V); }
    if G == 0 { assert(out.len == 1, "global group"); }
    let mut groups = [[false; A]; R];
    let mut covered = [false; A];
    for r in 0..R {
        let mut found = false;
        for i in 0..A {
            let mut member = (r < out.len) & (i < input.len);
            for k in 0..G {
                let a = input.rows[i][columns[k]];
                let b = out.rows[r][k];
                member = member & crate::table::same_term(a, b);
            }
            if member & !found {
                for k in 0..G {
                    assert(crate::table::equal_cell(input.rows[i][columns[k]], out.rows[r][k]));
                }
            }
            groups[r][i] = member;
            assert(!(covered[i] & member), "duplicate group");
            covered[i] = covered[i] | member;
            found = found | member;
        }
        if G > 0 { assert(found == (r < out.len), "unknown group"); }
    }
    for i in 0..A { assert(covered[i] == (i < input.len), "missing group"); }
    groups
}

pub struct Members<let A: u32> {
    pub(crate) selected: [bool; A],
    pub(crate) errors: [bool; A],
}

pub fn members<let A: u32, let V: u32, let G: u32>(
    input: Table<A, V>, columns: [u32; G], spec: Aggregate,
    expression: bool, missing: u32,
) -> Members<A> {
    assert((missing <= V) & (spec.column <= V));
    let mut values = [crate::table::unbound(); A];
    let mut errors = [false; A];
    for i in 0..A {
        if spec.column < V { values[i] = input.rows[i][spec.column]; }
        let absent = if missing < V { input.rows[i][missing].bound } else { false };
        assert(!absent | !values[i].bound, "bound member marked missing");
        errors[i] = expression & !values[i].bound & !absent;
    }
    let selected = crate::ops_closed_group::selection(input, columns, values, errors, spec);
    Members { selected, errors }
}

// Partitions assign each active row to exactly one group. Padding
// is never selected, so its destination can safely be the first slot.
pub(crate) fn destination<let A: u32, let R: u32>(groups: [[bool; A]; R], i: u32) -> u32 {
    assert(i < A, "aggregate input");
    let mut slot = 0_u32;
    for g in 0..R {
        if groups[g][i] { slot = g; }
    }
    assert(slot < R, "aggregate destination");
    slot
}

pub fn in_group<let A: u32>(members: Members<A>, group: [bool; A]) -> Members<A> {
    let mut selected = members.selected;
    for i in 0..A { selected[i] = selected[i] & group[i]; }
    Members { selected, errors: members.errors }
}

pub fn count_or_sample<let A: u32, let V: u32>(
    input: Table<A, V>, members: Members<A>, spec: Aggregate,
) -> TermCell {
    let mut count: Field = 0;
    let mut sample = crate::table::unbound();
    for i in 0..A {
        if members.selected[i] {
            if spec.kind == 0 { count = count + 1; }
            else {
                assert(spec.column < V);
                let c = input.rows[i][spec.column];
                count = count + c.bound as Field;
                if c.bound & (!sample.bound | crate::table::row_less([c], [sample])) { sample = c; }
            }
        }
    }
    if spec.kind == 6 { sample } else { crate::ops_lexical::integer(false, count) }
}

// Use the same output schema as partitions. A global reduction has one
// result even when every input is absent. All output padding is checked
// by partitions before the generated aggregate callback runs.
pub fn check_promoted<Env, let R: u32, let W: u32, let G: u32, let M: u32>(
    out: Table<R, W>, _columns: [u32; G], compute: fn[Env](u32) -> [TermCell; M],
) {
    std::static_assert(G + M == W, "group output shape");
    let limit = if G == 0 { 1 } else { R };
    for g in 0..limit {
        let expected = compute(g);
        if g < out.len {
            for m in 0..M {
                assert(crate::table::equal_cell(out.rows[g][G + m], expected[m]), "aggregate value");
            }
        }
    }
}
