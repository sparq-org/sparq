//! Wiring for closed relations. All constraints live in library gadgets.
use super::*;
use crate::plan_closed::{ClosedOperator as C, Predicate};

fn columns(from: &[Var], to: &[Var]) -> String {
    if to.is_empty() {
        return array([from.len().max(1).to_string()]);
    }
    array(to.iter().map(|v| {
        from.iter()
            .position(|x| x == v)
            .unwrap_or(from.len().max(1))
            .to_string()
    }))
}
fn term(p: u32, ids: &[u32]) -> String {
    format!(
        "parameters[{}]",
        ids.iter().position(|x| *x == p).expect("term parameter")
    )
}
fn steps(e: &Expr, vars: &[Var], ids: &[u32], plan: &Plan) -> String {
    let mut out = vec![];
    let indices = plan
        .parameters
        .iter()
        .enumerate()
        .filter_map(|(i, p)| matches!(p, Parameter::Index(_)).then_some(i as u32))
        .collect::<Vec<_>>();
    expression(e, vars, ids, &indices, &mut out);
    array(out.iter().map(Step::source))
}
// A chain of IF(same identity, constant, next) over one column can use
// one bounded lookup. More complex trees use the same step program as FILTER.
fn public_column(expr: &Expr, input: NodeId, schema: &[Var], ids: &[u32]) -> Option<String> {
    let constant = |e: &Expr| match e {
        Expr::Term(Slot::Parameter(p)) => Some(term(*p, ids)),
        Expr::Term(Slot::Variable(v)) if !schema.contains(v) => {
            Some("core::table::unbound()".into())
        }
        _ => None,
    };
    let mut rest = expr;
    let mut pairs = vec![];
    let mut column = None;
    while let Expr::Call(TermOp::If, args) = rest {
        let [Expr::Call(TermOp::Matches, test), value, next] = args.as_slice() else {
            return None;
        };
        let [Expr::Term(Slot::Variable(var)), key] = test.as_slice() else {
            return None;
        };
        let index = schema.iter().position(|v| v == var)?;
        if column.replace(index).is_some_and(|prior| prior != index) {
            return None;
        }
        pairs.push(array([constant(key)?, constant(value)?]));
        rest = next;
    }
    let default = constant(rest)?;
    Some(if let Some(column) = column {
        format!(
            "ops_core_expr::lookup(t{input}, {column}, {}, {default})",
            array(pairs)
        )
    } else {
        format!("ops_core_expr::constant(t{input}, {default})")
    })
}

pub(super) fn generate(
    op: &C,
    i: usize,
    wiring: &mut Wiring<'_>,
    ids: &[u32],
    out: &mut String,
) -> Result<(), Error> {
    let plan = wiring.plan;
    if wiring.mode != GenerationMode::Operator {
        emit_reads(i, plan, &mut wiring.inputs, out);
    }
    let schema = |id: NodeId| plan.nodes[id as usize].output.variables.as_slice();
    let vars = &plan.nodes[i].output.variables;
    let cols = |id: NodeId| columns(schema(id), vars);
    match op {
        C::Join { left, right } => {
            writeln!(
                wiring.inputs,
                "    closed_pairs_{i}: [[u32; 2]; {}],",
                plan.nodes[i].output.capacity
            )
            .unwrap();
            writeln!(out,"    core::ops_closed_join::join(t{left}, t{right}, {}, {}, closed_pairs_{i}, t{i});",cols(*left),cols(*right)).unwrap();
        }
        C::CredentialProfile {
            lexical_capacity,
            literal_capacity,
            literal_types,
            issuers,
        } => {
            if *lexical_capacity != 64
                || !matches!(
                    (*literal_types, *literal_capacity),
                    (1, 16) | (6, 16) | (7, 64) | (31, 64)
                )
            {
                return Err(Error::Unsupported(
                    "closed credential literal profile".into(),
                ));
            }
            if wiring.mode != GenerationMode::Operator {
                if issuers.is_empty() {
                    return Err(Error::Unsupported(
                        "credential graph issuer registry (lane E)".into(),
                    ));
                }
                let registry = array(
                    issuers
                        .iter()
                        .map(|(a, b)| format!("[{},{}]", term(*a, ids), term(*b, ids))),
                );
                for c in 0..plan.capacity().credentials {
                    writeln!(out,"    core::ops_closed_opening::profile_literal_capacity(credential_{c}, counts[{c}], {literal_capacity});").unwrap();
                }
                let capacities = &wiring.capacities;
                let mut offset = 0;
                for (c, n) in capacities.iter().enumerate() {
                    writeln!(out,"    core::ops_closed_issuer_standin::issuer_identity(dataset_{}, {offset}, {n}, credential_proof_{c}.pk, credential_flags[{c}], {registry});",capacities.len()-1).unwrap();
                    offset += n;
                }
                let messages =
                    array((0..plan.capacity().credentials).map(|c| format!("opened_{c}.message()")));
                writeln!(out,"    core::ops_closed_dataset::canonical_credentials({messages}, credential_count);").unwrap();
            }
            let source = &wiring.source;
            writeln!(
                out,
                "    core::ops_closed_opening::literal_types({source}, {literal_types});"
            )
            .unwrap();
            writeln!(out, "    ops_core::unit(t{i});").unwrap();
        }
        C::GraphScan {
            pattern,
            selector,
            context,
        } => graph_scan_source(pattern, selector, *context, i, wiring, ids, out),
        C::DatasetScan { pattern } => scan_source(pattern, None, None, i, wiring, ids, out),
        C::PathReach {
            edges,
            seed,
            quantifier,
            scope,
        } => {
            use crate::plan_closed::PathQuantifier as Q;
            let (dataset, context) = path_source(*scope, wiring, out);
            let start = seed.map_or_else(|| wiring.unbound(), |p| term(p, ids));
            let reflexive = *quantifier != Q::OneOrMore;
            let repeat = *quantifier != Q::ZeroOrOne;
            writeln!(out, "    core::ops_path::reach({dataset}, {context}, t{edges}, {start}, {reflexive}, {repeat}, t{i});").unwrap();
        }
        C::PathMatch { input, ends } => {
            let constants = path_constants(ends, ids, wiring);
            let columns = array((0..vars.len().max(1)).map(|i| {
                vars.get(i)
                    .and_then(|v| ends.iter().rposition(|s| *s == Slot::Variable(*v)))
                    .unwrap_or(2)
                    .to_string()
            }));
            let same_endpoint = matches!(ends, [Slot::Variable(a), Slot::Variable(b)] if a == b);
            writeln!(out, "    core::ops_path::bind(t{input}, {constants}, {same_endpoint}, {columns}, t{i});").unwrap();
        }
        C::PathNegated {
            ends,
            excluded,
            scope,
        } => {
            let (dataset, context) = path_source(*scope, wiring, out);
            let constants = path_constants(ends, ids, wiring);
            let slots = array(ends.iter().map(|s| {
                match s {
                    Slot::Variable(v) => vars.iter().position(|x| x == v).expect("path column"),
                    Slot::Parameter(_) => vars.len().max(1),
                }
                .to_string()
            }));
            let excluded = array(excluded.iter().map(|p| term(*p, ids)));
            writeln!(out, "    core::ops_path::negated({dataset}, {context}, {excluded}, {slots}, {constants}, t{i});").unwrap();
        }
        C::Group {
            input,
            keys,
            aggregates,
        } => group_source(*input, keys, aggregates, i, plan, out),
        C::Union { left, right } => writeln!(
            out,
            "    core::ops_closed_union::union(t{left}, t{right}, {}, {}, t{i});",
            cols(*left),
            cols(*right)
        )
        .unwrap(),
        C::Minus { left, right } => writeln!(
            out,
            "    core::ops_closed_negation::minus(t{left}, t{right}, {}, t{i});",
            columns(schema(*right), schema(*left))
        )
        .unwrap(),
        C::Compute { input, bindings } => {
            let mut targets = Vec::new();
            let mut values = Vec::new();
            for (v, expr) in bindings {
                let target = vars.iter().position(|x| x == v).expect("computed column");
                targets.push(target.to_string());
                values.push(
                    public_column(expr, *input, schema(*input), ids).unwrap_or_else(|| {
                        let program = steps(expr, schema(*input), ids, plan);
                        format!("ops_core_expr::terms(t{input}, parameters, indices, {program})")
                    }),
                );
            }
            writeln!(
                out,
                "    core::ops_closed_extend::computed(t{input}, {}, {}, {}, t{i});",
                cols(*input),
                array(targets),
                array(values)
            )
            .unwrap();
        }
        C::Extend {
            input,
            variable,
            value,
            context,
        } => {
            let target = vars
                .iter()
                .position(|v| v == variable)
                .expect("BIND target");
            let (src, c, is_constant) = match value {
                Slot::Variable(v) => (
                    schema(*input)
                        .iter()
                        .position(|x| x == v)
                        .unwrap_or(schema(*input).len().max(1)),
                    wiring.unbound(),
                    false,
                ),
                Slot::Parameter(p) => (0, term(*p, ids), true),
            };
            let (ctx, capture) = match context {
                Some(id) => (
                    format!("t{id}"),
                    match value {
                        Slot::Variable(v) => schema(*id)
                            .iter()
                            .position(|x| x == v)
                            .unwrap_or(schema(*id).len().max(1)),
                        _ => schema(*id).len().max(1),
                    },
                ),
                None => ("core::table::empty::<1,1>()".into(), 1),
            };
            writeln!(out,"    core::ops_closed_extend::extend_context(t{input}, {}, {target}, {src}, {c}, {is_constant}, {ctx}, {capture}, t{i});",cols(*input)).unwrap();
        }
        C::Substitute { input, context } => writeln!(
            out,
            "    core::ops_closed_substitute::values(t{input}, t{context}, {}, t{i});",
            columns(schema(*context), schema(*input))
        )
        .unwrap(),
        C::Capture { input, row, parent } => {
            let (ctx, pc, has) = match parent {
                Some(p) => (format!("t{p}"), cols(*p), true),
                None => (
                    "core::table::empty::<1, 1>()".into(),
                    array(std::iter::repeat_n("1".into(), vars.len().max(1))),
                    false,
                ),
            };
            writeln!(out,"    core::ops_closed_substitute::capture(t{input}, {row}, {ctx}, {has}, {}, {pc}, t{i});",cols(*input)).unwrap();
        }
        C::Unit { context } => writeln!(
            out,
            "    core::ops_closed_substitute::unit(t{context}, t{i});"
        )
        .unwrap(),
        C::GraphSeed {
            context,
            credential,
            name,
            selector,
        } => {
            let (column, constant) = match selector {
                Slot::Variable(v) => (
                    schema(*context)
                        .iter()
                        .position(|x| x == v)
                        .unwrap_or(schema(*context).len().max(1)),
                    wiring.unbound(),
                ),
                Slot::Parameter(p) => (schema(*context).len().max(1), term(*p, ids)),
            };
            if *credential == plan.capacity.credentials {
                let present = wiring.has_issuer_graph();
                writeln!(out,"    core::ops_closed_graph::issuer_seed(t{context}, {present}, {column}, {constant}, t{i});").unwrap();
            } else {
                let name = graph_name(*name, plan);
                writeln!(out,"    core::ops_closed_graph::seed(t{context}, credential_count, {credential}, {name}, {column}, {constant}, t{i});").unwrap();
            }
        }
        C::Graph {
            input,
            context,
            name,
            selector,
        } => {
            let (target, capture) = match selector {
                Slot::Variable(v) => (
                    vars.iter().position(|x| x == v).expect("graph target"),
                    schema(*context)
                        .iter()
                        .position(|x| x == v)
                        .unwrap_or(schema(*context).len().max(1)),
                ),
                _ => (vars.len().max(1), schema(*context).len().max(1)),
            };
            let name = graph_name(*name, plan);
            writeln!(out,"    core::ops_closed_graph::graph(t{input}, t{context}, {}, {target}, {capture}, {name}, t{i});",cols(*input)).unwrap();
        }
        C::Scan {
            pattern,
            context,
            credential,
        } => {
            scan_source(pattern, Some(*context), *credential, i, wiring, ids, out);
        }
        C::LeftJoin {
            left,
            right,
            condition,
            context,
        } => {
            let mut ev = vars.clone();
            if let Some(c) = context {
                ev.extend(schema(*c));
                ev.sort_unstable();
                ev.dedup();
            }
            let (ctx, cc) = match context {
                Some(c) => (format!("t{c}"), columns(schema(*c), &ev)),
                None => (
                    "core::table::empty::<1, 1>()".into(),
                    array(std::iter::repeat_n("1".into(), ev.len().max(1))),
                ),
            };
            let program = condition
                .as_ref()
                .map(|e| steps(e, &ev, ids, plan))
                .unwrap_or_else(|| {
                    array([Step {
                        op: 7,
                        ..Step::default()
                    }
                    .source()])
                });
            writeln!(out,"    core::ops_closed_negation::left_join_indexed(t{left}, t{right}, {}, {}, {ctx}, {}, {cc}, parameters, indices, {program}, {}, t{i});",cols(*left),cols(*right),columns(vars,&ev),condition.is_some()).unwrap();
        }
        C::BindBoolean {
            input,
            variable,
            predicate,
            context,
        } => {
            let value = predicate_source(predicate, *input, *context, i, &mut 0, plan, ids, out);
            let target = vars
                .iter()
                .position(|v| v == variable)
                .expect("BIND column");
            writeln!(
                out,
                "    core::ops_closed_extend::boolean(t{input}, {}, {target}, {value}, t{i});",
                cols(*input)
            )
            .unwrap();
        }
        C::Filter {
            input,
            predicate,
            context,
        } => {
            let mut next = 0;
            let value = predicate_source(predicate, *input, *context, i, &mut next, plan, ids, out);
            writeln!(out, "    ops_core::filter(t{input}, {value}, t{i});").unwrap();
        }
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn predicate_source(
    p: &Predicate,
    input: NodeId,
    context: Option<NodeId>,
    node: usize,
    next: &mut usize,
    plan: &Plan,
    ids: &[u32],
    out: &mut String,
) -> String {
    let name = format!("closed_predicate_{node}_{}", *next);
    *next += 1;
    let expression_input = || {
        let input_vars = &plan.nodes[input as usize].output.variables;
        let mut vars = input_vars.clone();
        let source = if let Some(c) = context {
            let context_vars = &plan.nodes[c as usize].output.variables;
            vars.extend(context_vars);
            vars.sort_unstable();
            vars.dedup();
            format!(
                "t{input}, t{c}, {}, {}",
                columns(input_vars, &vars),
                columns(context_vars, &vars)
            )
        } else {
            format!("t{input}")
        };
        (source, vars)
    };
    match p {
        Predicate::Exists(rights) => writeln!(
            out,
            "    let {name} = core::ops_closed_negation::existence({});",
            array(rights.iter().map(|id| format!("t{id}")))
        )
        .unwrap(),
        Predicate::Membership {
            variable,
            start,
            count,
        } => {
            let index = plan.parameters[..*count as usize]
                .iter()
                .filter(|p| matches!(p, Parameter::Index(_)))
                .count();
            writeln!(
                out,
                "    let {name} = core::ops_closed_expr::membership(t{input}, {}, {}, indices[{index}]);",
                plan.nodes[input as usize]
                    .output
                    .variables
                    .iter()
                    .position(|v| v == variable)
                    .expect("membership column"),
                array((*start..*start + crate::plan::IN_CAPACITY as u32).map(|p| term(p, ids)))
            )
            .unwrap()
        }
        Predicate::SemiJoin(right) => writeln!(
            out,
            "    let {name} = core::ops_closed_negation::semi_join(t{input}, t{right}, {});",
            columns(
                &plan.nodes[*right as usize].output.variables,
                &plan.nodes[input as usize].output.variables
            )
        )
        .unwrap(),
        Predicate::Arithmetic(e) => {
            let (source, vars) = expression_input();
            let function = if context.is_some() {
                "evaluate_overlaid"
            } else {
                "evaluate"
            };
            let (program, left, right) = arithmetic_steps(e, &vars, ids);
            writeln!(out,"    let {name} = core::ops_closed_arith::{function}({source}, parameters, {program}, {}, {left}, {right});",e.op as u8).unwrap();
        }
        Predicate::Expression(e) => {
            let (source, vars) = expression_input();
            let function = if context.is_some() {
                "evaluate_overlaid"
            } else {
                "evaluate_indexed"
            };
            writeln!(
                out,
                "    let {name} = core::ops_closed_expr::{function}({source}, parameters, indices, {});",
                steps(e, &vars, ids, plan)
            )
            .unwrap();
        }
        Predicate::Not(a) => {
            let a = predicate_source(a, input, context, node, next, plan, ids, out);
            writeln!(
                out,
                "    let {name} = core::ops_closed_common::combine({a}, {a}, 0);"
            )
            .unwrap();
        }
        Predicate::And(a, b) | Predicate::Or(a, b) => {
            let a = predicate_source(a, input, context, node, next, plan, ids, out);
            let b = predicate_source(b, input, context, node, next, plan, ids, out);
            writeln!(
                out,
                "    let {name} = core::ops_closed_common::combine({a}, {b}, {});",
                if matches!(p, Predicate::And(..)) {
                    1
                } else {
                    2
                }
            )
            .unwrap();
        }
    }
    name
}

fn group_source(
    input: NodeId,
    keys: &[Var],
    aggregates: &[crate::plan_closed::GroupAggregate],
    i: usize,
    plan: &Plan,
    out: &mut String,
) {
    let vars = &plan.nodes[input as usize].output.variables;
    let column = |v: Var| {
        vars.iter()
            .position(|x| *x == v)
            .unwrap_or(vars.len().max(1))
    };
    let columns = array(keys.iter().map(|v| column(*v).to_string()));
    let specs = array(aggregates.iter().map(|a| {
        format!(
            "core::ops_closed_group::Aggregate {{ kind: {}, column: {}, distinct: {} }}",
            a.kind as u8,
            a.operand.map(column).unwrap_or(vars.len().max(1)),
            a.distinct
        )
    }));
    if aggregates.iter().any(|a| a.expression) {
        let flags = array(aggregates.iter().map(|a| a.expression.to_string()));
        writeln!(out, "    core::ops_closed_group_plan::expressions(t{input}, t{i}, {columns}, {specs}, {flags});").unwrap();
    } else {
        writeln!(
            out,
            "    core::ops_closed_group_plan::group(t{input}, t{i}, {columns}, {specs});"
        )
        .unwrap();
    }
}

fn scan_source(
    pattern: &[Slot; 3],
    context: Option<NodeId>,
    credential: Option<u32>,
    i: usize,
    wiring: &mut Wiring<'_>,
    ids: &[u32],
    out: &mut String,
) {
    let plan = wiring.plan;
    let vars = &plan.nodes[i].output.variables;
    let ctxvars = context
        .map(|c| plan.nodes[c as usize].output.variables.as_slice())
        .unwrap_or(&[]);
    let mapping = array(pattern.iter().map(|s| {
        match s {
            Slot::Variable(v) => vars
                .iter()
                .position(|a| a == v)
                .expect("scan column")
                .to_string(),
            _ => vars.len().max(1).to_string(),
        }
    }));
    let captures = array(pattern.iter().map(|s| {
        match s {
            Slot::Variable(v) => ctxvars
                .iter()
                .position(|a| a == v)
                .unwrap_or(ctxvars.len().max(1))
                .to_string(),
            _ => ctxvars.len().max(1).to_string(),
        }
    }));
    let constants = array(pattern.iter().map(|s| match s {
        Slot::Parameter(p) => term(*p, ids),
        _ => format!("core::table::{}", wiring.unbound()),
    }));
    let selected = selected_dataset(credential, wiring, out);
    let ctx = context
        .map(|c| format!("t{c}"))
        .unwrap_or_else(|| "core::ops_closed_dataset::unit_context()".into());
    writeln!(out,"    core::ops_closed_dataset::scan({selected}, {ctx}, {mapping}, {captures}, {constants}, t{i});").unwrap();
}

fn path_constants(ends: &[Slot; 2], ids: &[u32], wiring: &mut Wiring<'_>) -> String {
    array(ends.iter().map(|s| match s {
        Slot::Parameter(p) => term(*p, ids),
        Slot::Variable(_) => wiring.unbound(),
    }))
}

fn path_source(
    scope: Option<(NodeId, u32)>,
    wiring: &mut Wiring<'_>,
    out: &mut String,
) -> (String, String) {
    let dataset = selected_dataset(scope.map(|(_, credential)| credential), wiring, out);
    let context = scope.map_or_else(
        || "core::ops_closed_dataset::unit_context()".into(),
        |(id, _)| format!("t{id}"),
    );
    (dataset, context)
}

fn selected_dataset(credential: Option<u32>, wiring: &mut Wiring<'_>, out: &mut String) -> String {
    let total: u32 = wiring.capacities.iter().sum();
    let source = &wiring.source;
    let capacities = &wiring.capacities;
    match credential {
        Some(c) if c == wiring.plan.capacity.credentials => {
            if wiring.has_issuer_graph() {
                ensure_graphs(wiring, out);
                format!("core::ops_closed_dataset::named(closed_named_dataset, {total}, {c})")
            } else {
                format!("core::ops_closed_dataset::named({source}, {total}, 0)")
            }
        }
        Some(c) => format!(
            "core::ops_closed_dataset::named({source}, {}, {})",
            capacities.iter().take(c as usize).sum::<u32>(),
            capacities[c as usize]
        ),
        None => "dataset".into(),
    }
}

fn arithmetic_steps(
    e: &crate::closed_arith::Comparison,
    schema: &[Var],
    ids: &[u32],
) -> (String, usize, usize) {
    fn emit(
        e: &crate::closed_arith::Integer,
        schema: &[Var],
        ids: &[u32],
        steps: &mut Vec<String>,
    ) -> usize {
        use crate::closed_arith::Integer as I;
        let (op, a, b, parameter) = match e {
            I::Term(Slot::Variable(v)) => (
                0,
                0,
                0,
                schema
                    .iter()
                    .position(|x| x == v)
                    .unwrap_or(schema.len().max(1)),
            ),
            I::Term(Slot::Parameter(p)) => {
                (1, 0, 0, ids.iter().position(|x| x == p).expect("term"))
            }
            I::Add(a, b) | I::Subtract(a, b) | I::Multiply(a, b) => {
                let av = emit(a, schema, ids, steps);
                let bv = emit(b, schema, ids, steps);
                (
                    match e {
                        I::Add(..) => 2,
                        I::Subtract(..) => 3,
                        _ => 4,
                    },
                    av,
                    bv,
                    0,
                )
            }
        };
        let i = steps.len();
        steps.push(format!(
            "core::ops_closed_arith::Step {{op:{op},a:{a},b:{b},parameter:{parameter}}}"
        ));
        i
    }
    let mut steps = vec![];
    let a = emit(&e.left, schema, ids, &mut steps);
    let b = emit(&e.right, schema, ids, &mut steps);
    (array(steps), a, b)
}

fn graph_scan_source(
    pattern: &[Slot; 3],
    selector: &Slot,
    context: Option<NodeId>,
    i: usize,
    wiring: &mut Wiring<'_>,
    ids: &[u32],
    out: &mut String,
) {
    let plan = wiring.plan;
    let vars = &plan.nodes[i].output.variables;
    let ctxvars = context
        .map(|id| plan.nodes[id as usize].output.variables.as_slice())
        .unwrap_or(&[]);
    let mapping = array(pattern.iter().chain(std::iter::once(selector)).map(|s| {
        match s {
            Slot::Variable(v) => vars
                .iter()
                .position(|a| a == v)
                .expect("graph scan schema")
                .to_string(),
            _ => vars.len().max(1).to_string(),
        }
    }));
    let captures = array(pattern.iter().chain(std::iter::once(selector)).map(|s| {
        match s {
            Slot::Variable(v) => ctxvars
                .iter()
                .position(|a| a == v)
                .unwrap_or(ctxvars.len().max(1))
                .to_string(),
            _ => ctxvars.len().max(1).to_string(),
        }
    }));
    let constants = array(
        pattern
            .iter()
            .chain(std::iter::once(selector))
            .map(|s| match s {
                Slot::Parameter(p) => term(*p, ids),
                _ => format!("core::table::{}", wiring.unbound()),
            }),
    );
    ensure_graphs(wiring, out);
    let ctx = context
        .map(|id| format!("t{id}"))
        .unwrap_or_else(|| "core::ops_closed_dataset::unit_context()".into());
    writeln!(out,"    core::ops_closed_dataset::graph_scan_bound(closed_named_dataset, {ctx}, {mapping}, {captures}, {constants}, t{i});").unwrap();
}

fn graph_name(index: u32, plan: &Plan) -> String {
    if index == plan.capacity.credentials {
        "core::ops_core_suite::verified_issuers_graph()".into()
    } else {
        format!("core::ops_closed_dataset::graph_name_request({index}, request_digest)")
    }
}

fn ensure_graphs(wiring: &mut Wiring<'_>, out: &mut String) {
    if wiring.graphs_emitted {
        return;
    }
    wiring.graphs_emitted = true;
    let source = &wiring.source;
    let capacities = &wiring.capacities;
    let mut offset = 0;
    let offsets = array(capacities.iter().map(|n| {
        let o = offset;
        offset += n;
        o.to_string()
    }));
    let lengths = array(capacities.iter().map(u32::to_string));
    if wiring.fixture_issuers {
        let total = capacities.iter().sum::<u32>() + capacities.len() as u32;
        writeln!(out,"    let credential_graphs = core::ops_closed_dataset::request_graphs({source}, {offsets}, {lengths}, request_digest);").unwrap();
        writeln!(out,"    let closed_named_dataset = core::ops_closed_dataset::with_fixture_issuers::<_, _, {total}>(credential_graphs, {offsets}, {lengths}, credential_count);").unwrap();
    } else {
        writeln!(out,"    let closed_named_dataset = core::ops_closed_dataset::request_graphs({source}, {offsets}, {lengths}, request_digest);").unwrap();
    }
}

fn emit_reads(i: usize, plan: &Plan, inputs: &mut String, out: &mut String) {
    for site in crate::reads_closed::sites(plan, i) {
        let name = site.name(i);
        let lexical = plan.opening_profile().limits().object;
        writeln!(
            inputs,
            "    {name}: [[core::suite_entry::BoundedTermOpening<{lexical}, 41, 1>; {}]; {}],",
            site.columns.len(),
            plan.nodes[site.input as usize].output.capacity
        )
        .unwrap();
        let columns = array(site.columns.iter().map(usize::to_string));
        if site.profiled() {
            let checker = if site.identity_strings {
                "check_identity_profiled"
            } else {
                "check_profiled"
            };
            writeln!(
                out,
                "    core::ops_core_reads::{checker}(t{}, {name}, {columns}, {}, parameters);",
                site.input,
                array(site.profiles.iter().map(u32::to_string))
            )
            .unwrap();
        } else {
            let checker = if site.identity_strings {
                "check_identity_equalities"
            } else {
                "check_with_parameters"
            };
            writeln!(
                out,
                "    core::ops_core_reads::{checker}(t{}, {name}, {columns}, parameters);",
                site.input
            )
            .unwrap();
        }
    }
}
