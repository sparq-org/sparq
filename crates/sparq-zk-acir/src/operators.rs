//! Exact table gadgets. Each live input occurrence selects one destination.
//! Occupancy is checked in both directions, including empty answers.
use crate::{
    circuit::{Circuit, ONE, W, ZERO},
    scalar,
    suite::{same, Quad},
    term::{self, TermWire},
    Public,
};
use ark_ff::Field;
use sparq_merkle_suite::key_class;
use sparq_zk::Fr;
use sparq_zk_query::{
    interp::{Table, Trace},
    plan::{Compare, Expr, Operator, Parameter, Plan, ResultForm, Slot, TermOp, Var, IN_CAPACITY},
    plan_closed::{ClosedOperator as Closed, Predicate},
    Error,
};

#[derive(Clone)]
struct Row {
    live: W,
    cells: Vec<TermWire>,
}
type Rows = Vec<Row>;
fn clear_keys(c: &Circuit, cell: &mut TermWire) {
    cell[3] = c.zero();
    cell[4] = c.zero();
}
fn choose(c: &Circuit, flag: W, a: TermWire, b: TermWire) -> TermWire {
    std::array::from_fn(|i| c.select(flag, a[i], b[i]))
}
fn lookup(row: &Row, schema: &[Var], v: Var) -> Option<TermWire> {
    schema.iter().position(|&x| x == v).map(|i| row.cells[i])
}
fn same_row(c: &Circuit, a: &Row, b: &Row) -> W {
    a.cells
        .iter()
        .zip(&b.cells)
        .fold(c.one(), |flag, (&x, &y)| c.mul(flag, same(c, x, y)))
}
fn row_order(c: &Circuit, a: &[TermWire], b: &[TermWire]) -> (W, W) {
    let mut less = c.zero();
    let mut equal = c.one();
    for (x, y) in a.iter().zip(b) {
        for j in [0, 2, 1, 7] {
            let lt = match j {
                0 => c.and_not(y[j], x[j]),
                2 => c.field_lt(x[j], y[j]),
                _ => c.lt(x[j], y[j], 32),
            };
            less = c.add(less, c.mul(equal, lt));
            equal = c.mul(equal, c.eq(x[j], y[j]));
        }
    }
    (less, equal)
}
fn order(c: &Circuit, a: &Row, b: &Row, strict: bool) {
    let (less, equal) = row_order(c, &a.cells, &b.cells);
    c.implies(
        b.live,
        if strict { less } else { c.add(less, equal) },
        c.one(),
    );
}
fn table(
    c: &Circuit,
    cap: usize,
    width: usize,
    hint: Option<&Table>,
    bound: W,
    set: bool,
) -> Result<Rows, Error> {
    let rows = hint.map_or(&[][..], |t| t.rows.as_slice());
    if rows.len() > cap {
        return Err(Error::Capacity("ACIR table".into()));
    }
    if rows.iter().any(|r| r.len() != width) {
        return Err(Error::Invalid("ACIR table width".into()));
    }
    let mut out = Vec::new();
    for i in 0..cap {
        let live = c.bit(i < rows.len());
        let mut cells = Vec::new();
        for j in 0..width {
            let value = rows.get(i).map(|r| r[j]).unwrap_or_default();
            value.validate()?;
            let cell = term::fields(value).map(|w| c.input(w));
            for w in cell {
                c.zero_unless(live, w);
            }
            cells.push(cell);
        }
        let row = Row { live, cells };
        if let Some(last) = out.last() {
            order(c, last, &row, set);
            c.zero_unless(last.live, live);
        }
        out.push(row);
    }
    c.range(c.sub(bound, c.sum(out.iter().map(|r| r.live))), 32);
    Ok(out)
}

fn matches_row(c: &Circuit, row: &Row, dst: &Row) -> bool {
    c.val(row.live) == ONE
        && c.val(dst.live) == ONE
        && row
            .cells
            .iter()
            .zip(&dst.cells)
            .all(|(a, b)| [0, 1, 2, 7].into_iter().all(|k| c.val(a[k]) == c.val(b[k])))
}

// Every candidate has one forward index. A destination can contribute at
// most one reverse hit, since its source index can equal only one position.
// Inactive destinations point past the last candidate. Equality of the hit
// and live counts therefore covers every live destination exactly once.
fn indexed_route(c: &Circuit, candidates: &[Row], out: &[Row], set: bool) {
    let n = candidates.len() as u64;
    let mut sources = vec![n; out.len()];
    let mut targets = Vec::new();
    for (i, row) in candidates.iter().enumerate() {
        let target = out
            .iter()
            .enumerate()
            .position(|(j, dst)| (set || sources[j] == n) && matches_row(c, row, dst));
        if let Some(j) = target {
            sources[j] = sources[j].min(i as u64);
        }
        targets.push(c.input(target.unwrap_or_default() as u64));
    }
    check_indices(c, candidates, out, set, sources, targets);
}

fn check_indices(
    c: &Circuit,
    candidates: &[Row],
    out: &[Row],
    set: bool,
    sources: Vec<u64>,
    targets: Vec<W>,
) {
    let n = candidates.len() as u64;
    let reverse = c.rom(
        sources
            .into_iter()
            .zip(out)
            .map(|(i, dst)| {
                let source = c.input(i);
                c.implies(c.not(dst.live), source, c.constant(n));
                source
            })
            .collect(),
    );
    let columns: Vec<_> = (0..out[0].cells.len() * 8)
        .map(|k| c.rom(out.iter().map(|r| r.cells[k / 8][k % 8]).collect()))
        .collect();
    let mut hits = Vec::new();
    for (i, (row, index)) in candidates.iter().zip(targets).enumerate() {
        c.zero_unless(row.live, index);
        let source = c.read(&reverse, index);
        let position = c.constant(i as u64);
        let first = if set {
            // All hits have the same identity. The reverse hit must be
            // the earliest one and supplies the remaining payload.
            // Every source lies in [0, n]: an inactive output row fixes
            // it to n, and the hit count below forces each live output row's
            // source to equal some candidate position. So position - source
            // lies in (-n, n), and any width w with n < 2^w far below the
            // field order separates its signs. Widths under eight use the
            // byte-wide table bb already builds instead of a table of their own.
            c.range(
                c.mul(row.live, c.sub(position, source)),
                (n.ilog2() + 1).max(8),
            );
            c.mul(row.live, c.eq(position, source))
        } else {
            c.implies(row.live, source, position);
            row.live
        };
        hits.push(first);
        for (k, rom) in columns.iter().enumerate() {
            let required = if matches!(k % 8, 0 | 1 | 2 | 7) {
                row.live
            } else {
                first
            };
            c.implies(required, row.cells[k / 8][k % 8], c.read(rom, index));
        }
    }
    c.constrain(c.sum(hits), c.sum(out.iter().map(|r| r.live)));
}

fn route(c: &Circuit, candidates: Rows, out: &[Row], set: bool) {
    if out.len() >= 4 && candidates.len() >= out.len() {
        return indexed_route(c, &candidates, out, set);
    }
    let mut seen = vec![c.zero(); out.len()];
    for row in candidates {
        let mut selected = false;
        let mut flags = Vec::new();
        for (j, dst) in out.iter().enumerate() {
            let take = !selected && matches_row(c, &row, dst) && (set || c.val(seen[j]) == ZERO);
            selected |= take;
            let flag = c.bit(take);
            flags.push(flag);
            let first = if set { c.and_not(flag, seen[j]) } else { flag };
            for (a, b) in row.cells.iter().zip(&dst.cells) {
                for k in 0..8 {
                    c.implies(
                        if matches!(k, 0 | 1 | 2 | 7) {
                            flag
                        } else {
                            first
                        },
                        a[k],
                        b[k],
                    );
                }
            }
            seen[j] = c.add(seen[j], first);
        }
        c.constrain(c.sum(flags), row.live);
    }
    for (count, row) in seen.into_iter().zip(out) {
        c.constrain(count, row.live);
    }
}

fn compatibility(c: &Circuit, a: &Row, sa: &[Var], b: &Row, sb: &[Var]) -> W {
    let mut live = c.mul(a.live, b.live);
    for (i, &v) in sa.iter().enumerate() {
        if let Some(y) = lookup(b, sb, v) {
            let x = a.cells[i];
            live = c.mul(live, c.or(c.not(c.mul(x[0], y[0])), same(c, x, y)));
        }
    }
    live
}

struct Context<'a> {
    plan: &'a Plan,
    c: &'a Circuit,
    tables: Vec<Rows>,
    terms: Vec<TermWire>,
    indices: Vec<W>,
    reads: scalar::Reads,
}
impl Context<'_> {
    fn schema(&self, id: u32) -> &[Var] {
        &self.plan.nodes()[id as usize].output.variables
    }
    fn input(&self, id: u32) -> &[Row] {
        &self.tables[id as usize]
    }
    fn slot(&self, row: &Row, schema: &[Var], s: &Slot) -> TermWire {
        match *s {
            Slot::Parameter(p) => self.terms[p as usize],
            Slot::Variable(v) => lookup(row, schema, v).unwrap_or([self.c.zero(); 8]),
        }
    }
    fn scan(
        &self,
        data: &[Quad],
        schema: &[Var],
        pattern: &[Slot],
        graph: Option<&Slot>,
        excluded: &[u32],
    ) -> Rows {
        let c = self.c;
        let mut rows = vec![];
        for q in data {
            if graph.is_none() && q.reserved {
                continue;
            }
            let mut cells = vec![None; schema.len()];
            let mut live = q.active;
            // A negated property set binds only the endpoints. Its inverse
            // and the bag union of directions are lowered by the planner.
            for &p in excluded {
                live = c.and_not(live, same(c, q.cells[1], self.terms[p as usize]));
            }
            let values = q
                .cells
                .into_iter()
                .enumerate()
                .filter_map(|(i, cell)| (pattern.len() == 3 || i != 1).then_some(cell));
            for (slot, value) in pattern.iter().chain(graph).zip(values) {
                let expected = match *slot {
                    Slot::Parameter(p) => Some(self.terms[p as usize]),
                    Slot::Variable(v) => {
                        let k = schema.iter().position(|&x| x == v).expect("scan column");
                        cells[k].replace(value)
                    }
                };
                if let Some(cell) = expected {
                    live = c.mul(live, same(c, cell, value));
                }
            }
            rows.push(Row {
                live,
                cells: cells
                    .into_iter()
                    .map(|v| v.unwrap_or([c.zero(); 8]))
                    .collect(),
            });
        }
        rows
    }
    fn join(&self, left: u32, right: u32, schema: &[Var], optional: bool) -> Rows {
        let c = self.c;
        let (sa, sb) = (self.schema(left), self.schema(right));
        let mut rows = vec![];
        for a in self.input(left) {
            let mut unmatched = a.live;
            for b in self.input(right) {
                let live = compatibility(c, a, sa, b, sb);
                if optional {
                    unmatched = c.and_not(unmatched, live);
                }
                let cells = schema
                    .iter()
                    .map(|&v| match (lookup(a, sa, v), lookup(b, sb, v)) {
                        (Some(x), Some(y)) => choose(c, x[0], x, y),
                        (Some(x), _) | (_, Some(x)) => x,
                        _ => [c.zero(); 8],
                    })
                    .collect();
                rows.push(Row { live, cells });
            }
            if optional {
                let cells = schema
                    .iter()
                    .map(|&v| lookup(a, sa, v).unwrap_or([c.zero(); 8]))
                    .collect();
                rows.push(Row {
                    live: unmatched,
                    cells,
                });
            }
        }
        rows
    }
    fn rows(&self, op: &Operator, schema: &[Var], data: &[Quad]) -> Result<Rows, Error> {
        let c = self.c;
        let z = [c.zero(); 8];
        Ok(match op {
            Operator::Unit => vec![Row {
                live: c.one(),
                cells: vec![],
            }],
            Operator::Scan(p) | Operator::Closed(Closed::DatasetScan { pattern: p }) => {
                self.scan(data, schema, p, None, &[])
            }
            Operator::Closed(Closed::PathNegated {
                ends,
                excluded,
                scope: None,
            }) => self.scan(data, schema, ends, None, excluded),
            Operator::Closed(Closed::GraphScan {
                pattern,
                selector,
                context,
            }) if context.is_none_or(|id| self.schema(id).is_empty()) => {
                let mut candidates = self.scan(data, schema, pattern, Some(selector), &[]);
                if let Some(id) = context {
                    for row in &mut candidates {
                        row.live = c.mul(row.live, self.input(*id)[0].live);
                    }
                }
                candidates
            }
            Operator::Closed(Closed::Capture {
                input,
                row,
                parent: None,
            }) if self.schema(*input).is_empty() => self
                .input(*input)
                .get(*row as usize)
                .cloned()
                .into_iter()
                .collect(),
            Operator::Join(a, b) => self.join(*a, *b, schema, false),
            Operator::Closed(Closed::LeftJoin {
                left,
                right,
                condition: None,
                context: None,
            }) => self.join(*left, *right, schema, true),
            Operator::Closed(Closed::Union { left, right }) => [*left, *right]
                .into_iter()
                .flat_map(|id| {
                    self.input(id).iter().map(move |r| Row {
                        live: r.live,
                        cells: schema
                            .iter()
                            .map(|&v| lookup(r, self.schema(id), v).unwrap_or(z))
                            .collect(),
                    })
                })
                .collect(),
            Operator::Closed(Closed::Minus { left, right }) => {
                let (sa, sb) = (self.schema(*left), self.schema(*right));
                self.input(*left)
                    .iter()
                    .map(|a| {
                        let mut live = a.live;
                        for b in self.input(*right) {
                            let overlap = sa.iter().enumerate().fold(c.zero(), |hit, (i, &v)| {
                                lookup(b, sb, v)
                                    .map_or(hit, |y| c.or(hit, c.mul(a.cells[i][0], y[0])))
                            });
                            let remove = c.mul(overlap, compatibility(c, a, sa, b, sb));
                            live = c.and_not(live, remove);
                        }
                        Row {
                            live,
                            cells: a.cells.clone(),
                        }
                    })
                    .collect()
            }
            Operator::Values(v) => v
                .iter()
                .map(|r| Row {
                    live: c.one(),
                    cells: r
                        .iter()
                        .map(|p| p.map_or(z, |i| self.terms[i as usize]))
                        .collect(),
                })
                .collect(),
            Operator::Project(a) => self
                .input(*a)
                .iter()
                .map(|row| Row {
                    live: row.live,
                    cells: schema
                        .iter()
                        .map(|v| lookup(row, self.schema(*a), *v).unwrap_or(z))
                        .collect(),
                })
                .collect(),
            Operator::Distinct(a) => {
                let rows = self.input(*a);
                rows.iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let mut out = r.clone();
                        if i > 0 {
                            out.live = c.and_not(out.live, same_row(c, r, &rows[i - 1]));
                        }
                        out
                    })
                    .collect()
            }
            Operator::Slice {
                input,
                offset,
                limit,
            } => {
                let offset = self.indices[*offset as usize];
                let end = limit.map(|p| c.add(offset, self.indices[p as usize]));
                self.input(*input)
                    .iter()
                    .enumerate()
                    .map(|(i, row)| {
                        let j = c.constant(i as u32);
                        let mut live = c.and_not(row.live, c.lt(j, offset, 32));
                        if let Some(n) = end {
                            live = c.mul(live, c.lt(j, n, 33));
                        }
                        Row {
                            live,
                            cells: row.cells.clone(),
                        }
                    })
                    .collect()
            }
            Operator::Filter(input, e) => {
                self.filter(*input, &Predicate::Expression(e.clone()), None, schema)?
            }
            Operator::Closed(Closed::Filter {
                input,
                predicate,
                context,
            }) if context.is_none_or(|id| self.schema(id).is_empty()) => {
                self.filter(*input, predicate, None, schema)?
            }
            Operator::Closed(Closed::BindBoolean {
                input,
                predicate,
                variable,
                context: None,
            }) => self.filter(*input, predicate, Some(*variable), schema)?,
            Operator::Closed(Closed::Compute { input, bindings }) => {
                self.compute(*input, bindings, schema)?
            }
            Operator::Closed(Closed::Extend {
                input,
                variable,
                value,
                context: None,
            }) => {
                let sa = self.schema(*input);
                self.input(*input)
                    .iter()
                    .map(|row| Row {
                        live: row.live,
                        cells: schema
                            .iter()
                            .map(|v| {
                                if v == variable {
                                    self.slot(row, sa, value)
                                } else {
                                    lookup(row, sa, *v).unwrap_or(z)
                                }
                            })
                            .collect(),
                    })
                    .collect()
            }
            Operator::Closed(Closed::Group {
                input,
                keys,
                aggregates,
            }) => self.group(*input, keys, aggregates, schema)?,
            _ => return Err(Error::Unsupported("ACIR closed operator".into())),
        })
    }
}

pub(crate) fn evaluate(
    c: &Circuit,
    plan: &Plan,
    public: &Public,
    data: &[Quad],
    trace: Option<&Trace>,
    reads: scalar::Reads,
) -> Result<(), Error> {
    if trace.is_some_and(|t| t.tables.len() != plan.nodes().len()) {
        return Err(Error::Invalid("ACIR trace length".into()));
    }
    c.section.set("parameters");
    let mut ctx = Context {
        plan,
        c,
        tables: vec![],
        terms: vec![],
        indices: vec![],
        reads,
    };
    for b in [true, false] {
        ctx.reads.literal(oxrdf::Literal::from(b));
    }
    let mut ti = 68;
    let layout = sparq_zk_query::statement::Layout::new(plan);
    let indices = ti + 8 * layout.parameters;
    let mut ii = indices;
    for p in plan.parameters() {
        match p {
            Parameter::Index(_) => {
                let w = public.words[ii];
                ii += 1;
                c.range(w, 32);
                ctx.indices.push(w);
                ctx.terms.push([c.zero(); 8]);
            }
            Parameter::Term(term) => {
                let t: TermWire = public.words[ti..ti + 8].try_into().unwrap();
                ti += 8;
                c.fix(t[0], 1);
                c.range(t[1], 2);
                c.fix(c.is(t[1], 0), 0);
                c.fix(t[7], 0);
                if trace.is_some() {
                    ctx.reads.record(c, t, term);
                }
                ctx.terms.push(t);
                ctx.indices.push(c.zero());
            }
        }
    }
    // Each empty ABI array still has one entry.
    for &w in public.words[ti..indices]
        .iter()
        .chain(&public.words[ii..indices + layout.indices])
    {
        c.fix(w, 0);
    }
    // An EXISTS over the unit mapping is lowered once per possible
    // outer row. Only row zero can exist. Propagate that static fact,
    // keeping canonical empty tables for every unreachable copy.
    let mut empty = Vec::new();
    for (i, node) in plan.nodes().iter().enumerate() {
        let dead = |id: u32| empty[id as usize];
        let unreachable = match node.operator {
            Operator::Closed(Closed::Capture {
                input,
                row,
                parent: None,
            }) => row > 0 && matches!(plan.nodes()[input as usize].operator, Operator::Unit),
            Operator::Closed(Closed::GraphScan {
                context: Some(id), ..
            }) => dead(id),
            Operator::Join(a, b) => dead(a) || dead(b),
            Operator::Closed(Closed::Filter { input, .. }) | Operator::Filter(input, _) => {
                dead(input)
            }
            _ => false,
        };
        empty.push(unreachable);
        if unreachable {
            if trace.is_some_and(|t| !t.tables[i].rows.is_empty()) {
                return Err(Error::Invalid(
                    "ACIR constraint in unreachable table".into(),
                ));
            }
            ctx.tables.push(vec![
                Row {
                    live: c.zero(),
                    cells: vec![[c.zero(); 8]; node.output.variables.len()]
                };
                node.output.capacity as usize
            ]);
            continue;
        }
        c.section.set("table");
        let released_set = plan.released_set() && i == plan.result_node() as usize;
        let set = released_set
            || matches!(
                node.operator,
                Operator::Scan(_)
                    | Operator::Closed(
                        Closed::GraphScan { .. }
                            | Closed::DatasetScan { .. }
                            | Closed::PathNegated { .. }
                    )
            );
        let schema = &node.output.variables;
        let out = table(
            c,
            node.output.capacity as usize,
            schema.len(),
            trace.map(|t| &t.tables[i]),
            public.words[67],
            set,
        )?;
        c.section.set("operator");
        let candidates = match node.operator {
            // Route every projected occurrence, including duplicates, to a
            // released binding. Internal DISTINCT keeps the private payload.
            Operator::Distinct(input) if released_set => {
                let mut rows = ctx.input(input).to_vec();
                for cell in rows.iter_mut().flat_map(|row| &mut row.cells) {
                    clear_keys(c, cell);
                }
                rows
            }
            _ => ctx.rows(&node.operator, schema, data)?,
        };
        match node.operator {
            Operator::Closed(Closed::Group { .. }) => c.section.set("group output"),
            Operator::Closed(Closed::PathNegated { .. }) => c.section.set("negated path output"),
            _ => {}
        }
        route(c, candidates, &out, set);
        ctx.tables.push(out);
    }
    c.section.set("answer");
    let result = ctx.input(plan.result_node());
    match plan.form() {
        ResultForm::Construct => return Err(Error::Unsupported("CONSTRUCT".into())),
        ResultForm::Ask => c.constrain(public.result[0], result[0].live),
        ResultForm::Select => {
            let width = plan.result_schema().abi_width();
            for (i, chunk) in public.result.chunks_exact(8).enumerate() {
                let mut cell = result
                    .get(i / width)
                    .and_then(|row| row.cells.get(i % width))
                    .copied()
                    .unwrap_or([c.zero(); 8]);
                let graph = c.is(cell[1], 2);
                if c.val(graph) == ONE {
                    return Err(Error::Unsupported(
                        "ACIR credential graph label release".into(),
                    ));
                }
                c.fix(graph, 0);
                if !plan.released_set() {
                    clear_keys(c, &mut cell);
                }
                for (&x, y) in chunk.iter().zip(cell) {
                    c.constrain(x, y);
                }
            }
            c.constrain(
                *public.result.last().unwrap(),
                c.sum(result.iter().map(|r| r.live)),
            );
        }
    }
    Ok(())
}

// SPARQL three-valued logic. Truth and falsity are disjoint. Neither
// flag is set on error, so FILTER drops it and BIND leaves it unbound.
struct Truth {
    yes: W,
    no: W,
}
impl Truth {
    fn known(c: &Circuit, x: W) -> Self {
        Self {
            yes: x,
            no: c.not(x),
        }
    }
    fn not(self) -> Self {
        Self {
            yes: self.no,
            no: self.yes,
        }
    }
    fn and(self, c: &Circuit, other: Self) -> Self {
        Self {
            yes: c.mul(self.yes, other.yes),
            no: c.or(self.no, other.no),
        }
    }
    fn or(self, c: &Circuit, other: Self) -> Self {
        Self {
            yes: c.or(self.yes, other.yes),
            no: c.mul(self.no, other.no),
        }
    }
}

fn require_class(
    c: &Circuit,
    enabled: W,
    term: TermWire,
    class: u8,
    reason: &str,
) -> Result<(), Error> {
    let expected = c.constant(class);
    if c.val(enabled) == ONE && c.val(term[3]) != c.val(expected) {
        return Err(Error::Unsupported(reason.into()));
    }
    c.implies(enabled, term[3], expected);
    Ok(())
}

fn compare(c: &Circuit, op: Compare, a: TermWire, b: TermWire, live: W) -> Result<Truth, Error> {
    let enabled = c.mul(live, c.mul(a[0], b[0]));
    for t in [a, b] {
        let num = c.mul(enabled, c.is(t[3], 1));
        let x = c.mul(num, c.linear(&[(ONE, t[4])], -scalar::bias()));
        scalar::magnitude(c, x)?;
        let literal = c.mul(enabled, c.is(t[1], 3));
        let mut admitted = c.sum([1, 3, 5, 6, 7, 8].map(|k| c.is(t[3], k)));
        if op == Compare::Equal {
            // Public language-tagged and opaque literals carry no scalar key.
            admitted = c.add(admitted, c.is(t[3], 0));
        }
        if c.val(literal) == ONE && c.val(admitted) != ONE {
            return Err(Error::Unsupported("ACIR comparison literal class".into()));
        }
        c.implies(literal, admitted, c.one());
        if op != Compare::Equal {
            c.implies(
                c.mul(literal, c.is(t[3], 6)),
                t[5],
                c.constant(term::dt("string")),
            );
        }
    }
    // A date and a dateTime have different classes, so their ordering is undefined.
    let class = |n| c.mul(c.is(a[3], n), c.is(b[3], n));
    let value = c.sum([class(1), class(3), class(5), class(8)]);
    let (defined, yes) = match op {
        Compare::Equal => {
            let language = c.constant(sparq_merkle_suite::poseidon::hash_bytes(
                sparq_merkle_suite::poseidon::DATATYPE_DOMAIN,
                oxrdf::vocab::rdf::LANG_STRING.as_str().as_bytes(),
            ));
            let opaque = |t: TermWire| c.and_not(c.is(t[3], 0), c.eq(t[5], language));
            let literals = c.mul(c.is(a[1], 3), c.is(b[1], 3));
            let unknown = c.mul(literals, c.or(opaque(a), opaque(b)));
            let identical = same(c, a, b);
            (
                c.or(identical, c.not(unknown)),
                c.select(c.mul(literals, value), c.eq(a[4], b[4]), identical),
            )
        }
        _ => {
            for t in [a, b] {
                let prefix = c.is(t[3], key_class::STRING_PREFIX.into());
                if c.val(enabled) == ONE && c.val(prefix) == ONE {
                    return Err(Error::Unsupported(
                        "ACIR ordering with a string prefix key".into(),
                    ));
                }
                c.forbid(enabled, prefix);
            }
            let lt = |x: W, y: W| c.lt(x, y, Circuit::KEY_BITS);
            (
                c.or(value, class(6)),
                match op {
                    Compare::Less => lt(a[4], b[4]),
                    Compare::Greater => lt(b[4], a[4]),
                    Compare::LessOrEqual => c.not(lt(b[4], a[4])),
                    Compare::GreaterOrEqual => c.not(lt(a[4], b[4])),
                    _ => unreachable!(),
                },
            )
        }
    };
    let ok = c.mul(enabled, defined);
    Ok(Truth {
        yes: c.mul(ok, yes),
        no: c.and_not(ok, yes),
    })
}

impl Context<'_> {
    fn membership(
        &self,
        row: &Row,
        term: TermWire,
        start: u32,
        count: u32,
        identity: bool,
    ) -> Result<Truth, Error> {
        let c = self.c;
        let n = self.indices[count as usize];
        c.range(c.sub(c.constant(IN_CAPACITY as u32), n), 32);
        let mut result = Truth::known(c, c.zero());
        for j in 0..IN_CAPACITY {
            let active = c.lt(c.constant(j as u32), n, 32);
            let item = self.terms[start as usize + j];
            let v = if identity {
                Truth::known(c, c.mul(term[0], same(c, term, item)))
            } else {
                compare(c, Compare::Equal, term, item, c.mul(row.live, active))?
            };
            result = result.or(c, Truth::known(c, active).and(c, v));
        }
        Ok(result)
    }
    // Keyless literals in VALUES can use public parameters in place of
    // private openings. Match every cell field, including datatype and tag.
    fn equality_read(&self, cell: TermWire) -> TermWire {
        let c = self.c;
        let public = self.terms.iter().fold(c.zero(), |found, param| {
            let equal = cell
                .iter()
                .zip(param)
                .fold(c.one(), |eq, (&x, &y)| c.mul(eq, c.eq(x, y)));
            c.or(found, equal)
        });
        choose(c, c.mul(public, c.is(cell[3], 0)), [c.zero(); 8], cell)
    }

    fn expr(&self, row: &Row, sa: &[Var], e: &Expr) -> Result<Truth, Error> {
        let c = self.c;
        let eval = |e| self.expr(row, sa, e);
        let read = |s: &Slot| -> Result<TermWire, Error> {
            let cell = self.slot(row, sa, s);
            if matches!(s, Slot::Variable(_)) {
                let checked = match e {
                    Expr::Compare(Compare::Equal, ..) | Expr::In(..) | Expr::InList { .. } => {
                        self.equality_read(cell)
                    }
                    _ => cell,
                };
                self.reads.check(c, checked, row.live, self.plan)?;
            }
            Ok(cell)
        };
        let term = |e: &Expr| {
            if let Expr::Term(s) = e {
                read(s)
            } else {
                Err(Error::Unsupported("ACIR nested value".into()))
            }
        };
        Ok(match e {
            Expr::Call(..) => return Err(Error::Unsupported("ACIR scalar call".into())),
            Expr::Compare(op, a, b) => compare(c, *op, term(a)?, term(b)?, row.live)?,
            Expr::In(lhs, options) => {
                let x = term(lhs)?;
                let mut v = Truth::known(c, c.zero());
                for rhs in options {
                    v = v.or(c, compare(c, Compare::Equal, x, term(rhs)?, row.live)?);
                }
                v
            }
            Expr::And(a, b) => eval(a)?.and(c, eval(b)?),
            Expr::Or(a, b) => eval(a)?.or(c, eval(b)?),
            Expr::Not(a) => eval(a)?.not(),
            Expr::InList {
                value,
                start,
                count,
            } => self.membership(row, term(value)?, *start, *count, false)?,
            Expr::Term(s) => {
                let x = read(s)?;
                require_class(
                    c,
                    c.mul(row.live, x[0]),
                    x,
                    key_class::BOOLEAN,
                    "ACIR effective boolean value of a non-boolean term",
                )?;
                let zero = c.eq(x[4], c.constant(Fr::from(5) * crate::circuit::pow2(240)));
                Truth {
                    yes: c.and_not(x[0], zero),
                    no: c.mul(x[0], zero),
                }
            }
        })
    }
    fn predicate(
        &self,
        index: usize,
        row: &Row,
        sa: &[Var],
        e: &Predicate,
    ) -> Result<Truth, Error> {
        let c = self.c;
        let eval = |e| self.predicate(index, row, sa, e);
        Ok(match e {
            Predicate::Expression(e) => self.expr(row, sa, e)?,
            Predicate::And(a, b) => eval(a)?.and(c, eval(b)?),
            Predicate::Or(a, b) => eval(a)?.or(c, eval(b)?),
            Predicate::Not(a) => eval(a)?.not(),
            Predicate::Membership {
                variable,
                start,
                count,
            } => self.membership(
                row,
                lookup(row, sa, *variable).unwrap_or([c.zero(); 8]),
                *start,
                *count,
                true,
            )?,
            Predicate::Exists(ids) => {
                let id = ids
                    .get(index)
                    .ok_or_else(|| Error::Capacity("ACIR EXISTS rows".into()))?;
                Truth::known(c, self.input(*id)[0].live)
            }
            Predicate::SemiJoin(b) => Truth::known(
                c,
                self.input(*b).iter().fold(c.zero(), |hit, r| {
                    c.or(hit, compatibility(c, row, sa, r, self.schema(*b)))
                }),
            ),
            _ => return Err(Error::Unsupported("ACIR correlated predicate".into())),
        })
    }
    fn boolean(&self, v: Truth) -> TermWire {
        let c = self.c;
        let term = |v: bool| {
            term::fixed(
                c,
                &sparq_merkle_suite::poseidon::term_cell(&oxrdf::Literal::from(v).into(), 0)
                    .unwrap(),
            )
        };
        let otherwise = choose(c, v.no, term(false), [c.zero(); 8]);
        choose(c, v.yes, term(true), otherwise)
    }
    fn bind(&self, row: &Row, sa: &[Var], values: &[(Var, TermWire)], schema: &[Var]) -> Row {
        let cell = |&v: &Var| {
            let value = values.iter().find(|x| x.0 == v).map(|x| x.1);
            value
                .or_else(|| lookup(row, sa, v))
                .unwrap_or([self.c.zero(); 8])
        };
        Row {
            live: row.live,
            cells: schema.iter().map(cell).collect(),
        }
    }
    /// Columns that hold the equality of two variables. The Noir circuit opens
    /// both terms, since their keys may not decide it. `compare` refuses a term
    /// whose key does not decide it.
    fn compute(&self, id: u32, bindings: &[(Var, Expr)], schema: &[Var]) -> Result<Rows, Error> {
        let sa = self.schema(id);
        let variable = |e: &Expr| matches!(e, Expr::Term(Slot::Variable(_)));
        let row = |r: &Row| {
            let mut values = Vec::with_capacity(bindings.len());
            for (v, e) in bindings {
                let equality = match e {
                    Expr::Call(TermOp::NumericPredicate, args) => args.get(1),
                    _ => None,
                };
                let Some(e @ Expr::Compare(Compare::Equal, a, b)) = equality else {
                    return Err(Error::Unsupported("ACIR closed operator".into()));
                };
                if !variable(a) || !variable(b) {
                    return Err(Error::Unsupported("ACIR closed operator".into()));
                }
                values.push((*v, self.boolean(self.expr(r, sa, e)?)));
            }
            Ok(self.bind(r, sa, &values, schema))
        };
        self.input(id).iter().map(row).collect()
    }
    fn filter(
        &self,
        id: u32,
        e: &Predicate,
        bind: Option<Var>,
        schema: &[Var],
    ) -> Result<Rows, Error> {
        let c = self.c;
        let sa = self.schema(id);
        let mut rows = vec![];
        for (index, r) in self.input(id).iter().enumerate() {
            let v = self.predicate(index, r, sa, e)?;
            if let Some(var) = bind {
                rows.push(self.bind(r, sa, &[(var, self.boolean(v))], schema));
            } else {
                rows.push(Row {
                    live: c.mul(r.live, v.yes),
                    cells: r.cells.clone(),
                });
            }
        }
        Ok(rows)
    }
}

use sparq_zk_query::{interp_closed_group::AggregateKind as Kind, plan_closed::GroupAggregate};

impl Context<'_> {
    fn group(
        &self,
        id: u32,
        keys: &[Var],
        aggregates: &[GroupAggregate],
        schema: &[Var],
    ) -> Result<Rows, Error> {
        let c = self.c;
        let rows = self.input(id);
        let cell = |i: usize, v: &Var| lookup(&rows[i], self.schema(id), *v).expect("group schema");
        let mut groups = Vec::new();
        // With no keys the global group exists even on empty input.
        for i in 0..if keys.is_empty() { 1 } else { rows.len() } {
            let mut live = if keys.is_empty() {
                c.one()
            } else {
                rows[i].live
            };
            let mut members = Vec::new();
            for (j, r) in rows.iter().enumerate() {
                let member = keys
                    .iter()
                    .fold(r.live, |hit, k| c.mul(hit, same(c, cell(i, k), cell(j, k))));
                if j < i {
                    live = c.and_not(live, member);
                }
                members.push(member);
            }
            let mut cells = Vec::new();
            for v in schema {
                if let Some(agg) = aggregates.iter().find(|a| a.variable == *v) {
                    cells.push(self.aggregate(id, agg, &members)?);
                } else {
                    cells.push(cell(i, v));
                }
            }
            groups.push(Row { live, cells });
        }
        Ok(groups)
    }

    fn aggregate(&self, id: u32, a: &GroupAggregate, members: &[W]) -> Result<TermWire, Error> {
        let c = self.c;
        let rows = self.input(id);
        let blank = [c.zero(); 8];
        let operand = |j: usize| {
            a.operand
                .and_then(|v| lookup(&rows[j], self.schema(id), v))
                .unwrap_or(blank)
        };
        let mut value = blank;
        let mut count = c.zero();
        let mut total = c.zero();
        let mut decimal = c.zero();
        let mut error = c.zero();
        for (i, &member) in members.iter().enumerate() {
            let t = operand(i);
            let mut take = member;
            if a.distinct {
                for (j, &prior) in members[..i].iter().enumerate() {
                    let duplicate = if a.kind == Kind::CountAll {
                        same_row(c, &rows[i], &rows[j])
                    } else {
                        same(c, t, operand(j))
                    };
                    take = c.and_not(take, c.mul(duplicate, prior));
                }
            }
            if matches!(a.kind, Kind::CountAll | Kind::Count) {
                count = c.add(
                    count,
                    if a.kind == Kind::CountAll {
                        take
                    } else {
                        c.mul(take, t[0])
                    },
                );
                continue;
            }
            if a.kind == Kind::Sample {
                // SAMPLE takes the first bound term in canonical identity
                // order, independent of the order of the other columns.
                let (less, _) = row_order(c, &[t], &[value]);
                let best = c.or(c.not(value[0]), less);
                value = choose(c, c.mul(c.mul(take, t[0]), best), t, value);
                continue;
            }
            self.reads.check(c, t, rows[i].live, self.plan)?;
            if a.kind != Kind::Max {
                // A total and MIN fail on an unbound operand. MAX skips it.
                error = c.or(error, c.and_not(take, t[0]));
            }
            take = c.mul(take, t[0]);
            require_class(
                c,
                take,
                t,
                key_class::DECIMAL,
                "ACIR nonnumeric aggregate operand",
            )?;
            let x = c.mul(take, c.linear(&[(ONE, t[4])], -scalar::bias()));
            scalar::magnitude(c, x)?;
            match a.kind {
                Kind::Sum | Kind::Avg => {
                    if a.kind == Kind::Avg {
                        count = c.add(count, take);
                    } else {
                        decimal = c.or(
                            decimal,
                            c.mul(take, c.eq(t[5], c.constant(term::dt("decimal")))),
                        );
                    }
                    total = c.add(total, x);
                    scalar::magnitude(c, total)?;
                }
                Kind::Min | Kind::Max => {
                    // MIN keeps the first of equal values and MAX the last.
                    let lt = c.lt(t[4], value[4], Circuit::KEY_BITS);
                    let better = if a.kind == Kind::Min { lt } else { c.not(lt) };
                    let best = c.or(c.not(value[0]), better);
                    value = choose(c, c.mul(take, best), t, value);
                }
                _ => return Err(Error::Unsupported("ACIR aggregate".into())),
            }
        }
        match a.kind {
            Kind::Count | Kind::CountAll => {
                for i in 0..=rows.len() {
                    let literal = oxrdf::Literal::from(i as i64);
                    self.reads.literal(literal.clone());
                    let cell = sparq_merkle_suite::poseidon::term_cell(&literal.into(), 0).unwrap();
                    value = choose(c, c.is(count, i as u32), term::fixed(c, &cell), value);
                }
            }
            Kind::Sum => value = scalar::numeric(c, &self.reads, total, decimal)?,
            Kind::Avg => {
                let empty = c.is(count, 0);
                let present = c.not(empty);
                // AVG of no values is zero, whatever the operands failed on.
                error = c.mul(error, present);
                // Empty AVG is integer zero. A nonempty exact decimal has
                // a bounded scaled quotient. The product of this magnitude
                // and a u32 count cannot wrap in the circuit field.
                let divisor = c.add(count, empty);
                let sum = c.and_not(total, error);
                let mean = average(c, sum, divisor)?;
                value = scalar::numeric(c, &self.reads, mean, present)?;
            }
            _ => {}
        }
        Ok(choose(c, error, blank, value))
    }
}

fn average(c: &Circuit, sum: W, divisor: W) -> Result<W, Error> {
    let q = c.val(sum) * c.val(divisor).inverse().unwrap_or(ZERO);
    if q.min(-q) >= crate::circuit::pow2(112) {
        return Err(Error::Capacity("ACIR average precision".into()));
    }
    let mean = c.input(q);
    c.assert_zero(Some((ONE, mean, divisor)), &[(-ONE, sum)], ZERO);
    Ok(mean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equality_and_membership_reopen_the_temporal_key_class() {
        use oxrdf::{vocab::xsd, Literal, Term};
        use sparq_zk_query::{capacity::Bounds, lower::lower};

        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 1,
            rows_per_table: 1,
        };
        let plan = lower("ASK {}", bounds).unwrap();
        let date = Literal::new_typed_literal("1970-01-01", xsd::DATE);
        let time = Literal::new_typed_literal("1970-01-01T00:00:00Z", xsd::DATE_TIME);
        for (literal, other) in [(date.clone(), Literal::from(1)), (time, date)] {
            let value = Term::from(literal.clone());
            let variable = Box::new(Expr::Term(Slot::Variable(0)));
            let equal = Expr::Compare(
                Compare::Equal,
                variable.clone(),
                Box::new(Expr::Term(Slot::Parameter(0))),
            );
            let member = Expr::InList {
                value: variable,
                start: 0,
                count: 0,
            };
            for expr in [equal, member] {
                let negated = Expr::Not(Box::new(expr));
                for (missing_class, missing_key) in [(false, false), (true, false), (true, true)] {
                    let c = Circuit::default();
                    let mut cell = term::object(&c, Some(&value), 32).unwrap().cell;
                    let param = term::object(&c, Some(&other.clone().into()), 32)
                        .unwrap()
                        .cell;
                    let ctx = Context {
                        plan: &plan,
                        c: &c,
                        tables: vec![],
                        terms: vec![param; IN_CAPACITY],
                        indices: vec![c.one()],
                        reads: scalar::Reads::default(),
                    };
                    ctx.reads.record(&c, cell, &value);
                    // Preserve the RDF identity and datatype. Check the class
                    // separately and together with a matching empty key.
                    if missing_class {
                        cell[3] = c.zero();
                    }
                    if missing_key {
                        cell[4] = c.zero();
                    }
                    let row = Row {
                        live: c.one(),
                        cells: vec![cell],
                    };
                    let result = ctx.expr(&row, &[0], &negated).unwrap();
                    if missing_class {
                        assert_eq!(
                            c.check(),
                            Err(Error::Invalid("ACIR constraint in scalar".into()))
                        );
                    } else {
                        c.check().unwrap();
                        assert_eq!((c.val(result.yes), c.val(result.no)), (ONE, ZERO));
                    }
                }
            }
            // The direct profile refuses ill-typed private literals at admission.
            let invalid = Literal::new_typed_literal("x", literal.datatype());
            assert_eq!(
                term::object(&Circuit::default(), Some(&invalid.into()), 32).err(),
                Some(Error::Unsupported("ACIR ill-typed literal".into()))
            );
        }
    }

    #[test]
    fn mixed_temporal_equality_is_false_and_ordering_is_an_expression_error() {
        let c = Circuit::default();
        let value = |text: &str, datatype: oxrdf::NamedNodeRef<'_>| {
            let literal = oxrdf::Literal::new_typed_literal(text, datatype);
            term::fixed(
                &c,
                &sparq_merkle_suite::poseidon::term_cell(&literal.into(), 0).unwrap(),
            )
        };
        let date = value("2026-01-01", oxrdf::vocab::xsd::DATE);
        let time = value("2026-01-01T00:00:00Z", oxrdf::vocab::xsd::DATE_TIME);
        let same = compare(&c, Compare::Equal, date, date, c.one()).unwrap();
        assert_eq!(c.val(same.yes), ONE);
        let different = compare(&c, Compare::Equal, date, time, c.one()).unwrap();
        assert_eq!(c.val(different.no), ONE);
        for (left, right) in [(date, time), (time, date)] {
            for op in [
                Compare::Less,
                Compare::LessOrEqual,
                Compare::Greater,
                Compare::GreaterOrEqual,
            ] {
                let result = compare(&c, op, left, right, c.one()).unwrap();
                assert_eq!((c.val(result.yes), c.val(result.no)), (ZERO, ZERO));
            }
        }
        c.check().unwrap();
    }

    #[test]
    fn average_requires_an_exact_bounded_quotient() {
        let c = Circuit::default();
        let one = c.one();
        let three = c.constant(3);
        assert!(matches!(average(&c, one, three), Err(Error::Capacity(_))));
        c.perturb_input.set(Some(0));
        average(&c, three, one).unwrap();
        assert!(c.check().is_err());
    }

    #[test]
    fn routing_rejects_a_target_past_the_last_destination() {
        for set in [false, true] {
            for target in [4u32, 0] {
                let c = Circuit::default();
                // The first source and its entire payload are zero. Even a
                // zero-valued read satisfies all the other routing equations.
                let rows = [true, false, false, false].map(|live| Row {
                    live: c.bit(live),
                    cells: vec![[c.zero(); 8]],
                });
                check_indices(
                    &c,
                    &rows,
                    &rows,
                    set,
                    vec![0, 4, 4, 4],
                    [target, 0, 0, 0].map(|i| c.input(i)).to_vec(),
                );
                assert_eq!(c.check().is_ok(), target == 0, "set={set}");
                if !set {
                    // Bag routing needs no other range checks.
                    assert!(c.stats.borrow().contains_key("RANGE"));
                }
            }
        }
    }

    #[test]
    fn routing_binds_inactive_targets_and_every_live_identity() {
        for live in [false, true] {
            let c = Circuit::default();
            let row = |live, id: u32| {
                let mut cell = [c.zero(); 8];
                cell[2] = c.input(id);
                Row {
                    live: c.bit(live),
                    cells: vec![cell],
                }
            };
            check_indices(
                &c,
                &[row(live, 0)],
                &[row(false, 0), row(live, 1)],
                true,
                vec![1, u64::from(!live)],
                vec![c.one()],
            );
            assert!(c.check().is_err());
        }
    }

    #[test]
    fn reverse_indices_cover_each_live_destination_and_bind_first_payload() {
        // Equal identities with distinct payloads expose choosing a later
        // source, even if the forward map and total cardinality agree.
        let check = |set, targets: [u32; 2], sources, second_live, payload| {
            let c = Circuit::default();
            let row = |live, key: u32| {
                let mut cell = [c.zero(); 8];
                cell[4] = c.input(key);
                Row {
                    live: c.bit(live),
                    cells: vec![cell],
                }
            };
            check_indices(
                &c,
                &[row(true, 5), row(true, 6)],
                &[
                    row(true, payload),
                    row(second_live, if second_live { 6 } else { 5 }),
                ],
                set,
                sources,
                targets.map(|x| c.input(x)).to_vec(),
            );
            c.check().is_ok()
        };
        assert!(check(true, [0, 0], vec![0, 2], false, 5));
        assert!(!check(true, [0, 0], vec![1, 2], false, 6));
        assert!(!check(true, [0, 0], vec![0, 2], false, 6));
        assert!(!check(true, [0, 0], vec![0, 2], true, 5));
        assert!(check(false, [0, 1], vec![0, 1], true, 5));
        assert!(!check(false, [0, 1], vec![0, 0], true, 5));
        assert!(!check(true, [1, 1], vec![2, 0], false, 5));
    }

    #[test]
    fn neither_lost_nor_invented_occurrences_fit_the_routing_relation() {
        for (n, m) in [(1, 0), (0, 1), (2, 1), (1, 2), (2, 2)] {
            let c = Circuit::default();
            let r = Row {
                live: c.one(),
                cells: vec![],
            };
            route(&c, vec![r.clone(); n], &vec![r; m], false);
            assert_eq!(c.check().is_ok(), n == m);
        }
    }
}
