//! Wiring for closed relations. All constraints live in library gadgets.
use super::*;
use crate::plan_closed::{ClosedOperator as C, Predicate};

fn term(p: u32, ids: &[u32]) -> String {
    format!(
        "parameters[{}]",
        ids.iter().position(|x| *x == p).expect("term parameter")
    )
}
// Pin the public argument's exact RDF spelling in the plan, and check the
// same opening against the parameter supplied by the verifier. Use its
// actual dimensions to keep a short search pattern inexpensive.
fn fixed_operand(expr: &Expr, plan: &Plan, ids: &[u32], rows: u32) -> Result<String, Error> {
    let Expr::Term(Slot::Parameter(p)) = expr else {
        unreachable!("public lexical operand")
    };
    let value = crate::lexical::constant(expr, plan);
    let [l, d, g] = crate::lexical::dimensions(value).map(|n| n.max(1));
    let parts = crate::witness::term_opening_fields(Some(value), l, d, g)?
        .into_iter()
        .map(|(key, value)| format!("{key}: {value}"))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        "[core::ops_lexical::constant::<{l}, {d}, {g}>({}, core::suite_entry::BoundedTermOpening {{ {parts} }}); {rows}]",
        term(*p, ids)
    ))
}

// These subtrees can contain only arithmetic operators and parameter
// slots whose RDF spellings are part of the verifier's plan encoding.
// Compute both rounded images here, avoiding a parser per literal per row.
fn known_amount(e: &Expr, plan: &Plan) -> Option<String> {
    use crate::numeric::{amount, Number, Operand};
    let mut private = false;
    e.visit_variables(&mut |_| private = true);
    if private {
        return None;
    }
    let result = amount(e, &|slot| {
        let Slot::Parameter(id) = slot else {
            unreachable!()
        };
        assert!(plan.folded_terms.contains(id));
        let Parameter::Term(term) = &plan.parameters[*id as usize] else {
            unreachable!("folded operand")
        };
        Operand::constant(term)
    });
    // A valid literal outside i128 still participates in exact comparisons.
    // Emit its checked lexical operand instead of folding it into an error.
    if result.beyond.is_some() || result.lost {
        return None;
    }
    let value = result.number.unwrap_or(Number::integer(0));
    let (mant, scale) = value.exact().map_or((0, 0), |d| (d.mant, d.scale));
    Some(format!(
        "core::ops_number::folded(core::ops_number::known({}, {}, {}, {}, {scale}, {}, {}), {})",
        result.number.is_some(),
        value.rank(),
        mant < 0,
        mant.unsigned_abs(),
        value.num().f32().to_bits(),
        value.num().f64().to_bits(),
        result.identity,
    ))
}

// Keep the arithmetic tree in value space until its last comparison.
// Its inputs have already been tied to the signed columns or to folded
// parameters. No intermediate RDF spelling or private program is needed.
fn numeric_tree(
    e: &Expr,
    plan: &Plan,
    ids: &[u32],
    words: usize,
    column: &impl Fn(Var) -> String,
) -> Result<String, Error> {
    if matches!(e, Expr::Term(Slot::Parameter(_)) | Expr::Call(..)) {
        if let Some(known) = known_amount(e, plan) {
            return Ok(known);
        }
    }
    let visit = |arg| numeric_tree(arg, plan, ids, words, column);
    let term = |arg: &Expr| -> Result<String, Error> {
        match arg {
            Expr::Term(Slot::Parameter(_)) => Ok(format!(
                "core::ops_value::fixed::<_, _, _, {words}>({}[0])",
                fixed_operand(arg, plan, ids, 1)?
            )),
            Expr::Term(Slot::Variable(v)) => Ok(format!("value_{}[r]", column(*v))),
            _ => unreachable!("direct term operand"),
        }
    };
    let prefix = "core::ops_number";
    Ok(match e {
        Expr::Term(Slot::Variable(v)) => format!("{prefix}::operand(number_{}[r])", column(*v)),
        Expr::Term(Slot::Parameter(_)) => format!(
            "{prefix}::operand({prefix}::read({})[0])",
            fixed_operand(e, plan, ids, 1)?
        ),
        Expr::Call(op, args) => format!(
            "{prefix}::combine({}, {}, {})",
            visit(&args[0])?,
            visit(&args[1])?,
            *op as u8 - TermOp::Add as u8
        ),
        Expr::Compare(op, a, b) if matches!((&**a, &**b), (Expr::Term(_), Expr::Term(_))) => {
            format!(
                "core::ops_value::compare({}, {}, {})",
                term(a)?,
                term(b)?,
                *op as u8
            )
        }
        Expr::Compare(op, a, b) => {
            format!(
                "{prefix}::relation({}, {}, {})",
                visit(a)?,
                visit(b)?,
                *op as u8
            )
        }
        Expr::And(a, b) | Expr::Or(a, b) => {
            let op = if matches!(e, Expr::And(..)) {
                "and"
            } else {
                "or"
            };
            format!(
                "core::expr_core::logical_{op}({}, {})",
                visit(a)?,
                visit(b)?
            )
        }
        Expr::Not(a) => format!("core::expr_core::logical_not({})", visit(a)?),
        Expr::In(a, list) => {
            let mut bindings = String::new();
            let mut result = "core::expr_core::truth(false, false)".to_string();
            let mut direct = false;
            let mut promoted = false;
            for arg in list {
                let test = if matches!((&**a, arg), (Expr::Term(_), Expr::Term(_))) {
                    if !direct {
                        write!(bindings, "let rdf = {}; ", term(a)?).unwrap();
                        direct = true;
                    }
                    format!("core::ops_value::compare(rdf, {}, 0)", term(arg)?)
                } else {
                    if !promoted {
                        write!(bindings, "let needle = {}; ", visit(a)?).unwrap();
                        promoted = true;
                    }
                    format!("{prefix}::relation(needle, {}, 0)", visit(arg)?)
                };
                result = format!("core::expr_core::logical_or({result}, {test})");
            }
            format!("{{ {bindings}{result} }}")
        }
        Expr::InList { .. } => unreachable!("arithmetic IN has an expression list"),
    })
}

/// The terms that a predicate compares without arithmetic.
fn compared<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    let mut pair = |a: &'a Expr, b: &'a Expr| {
        if matches!((a, b), (Expr::Term(_), Expr::Term(_))) {
            out.extend([a, b]);
        }
    };
    match e {
        Expr::Compare(_, a, b) => pair(a, b),
        Expr::In(a, list) => list.iter().for_each(|b| pair(a, b)),
        Expr::And(a, b) | Expr::Or(a, b) => {
            compared(a, out);
            compared(b, out);
        }
        Expr::Not(a) => compared(a, out),
        _ => (),
    }
}

/// The compared columns of the predicates in these bindings, and the number
/// of field words that hold each operand (`ops_position` in the Noir core).
fn compared_columns(
    plan: &Plan,
    input: NodeId,
    bindings: &[(Var, Expr)],
    width: impl Fn(Var) -> u32,
) -> (Vec<Var>, usize) {
    let mut operands = vec![];
    for (_, e) in bindings {
        if let Expr::Call(TermOp::NumericPredicate, _) = e {
            if text_order(plan, input, e).is_none() {
                compared(&e.extra_arguments()[0], &mut operands);
            }
        }
    }
    let mut columns = vec![];
    let mut bytes = 1;
    for operand in operands {
        bytes = bytes.max(match operand {
            Expr::Term(Slot::Variable(v)) => {
                columns.push(*v);
                width(*v) as usize
            }
            constant => crate::lexical::dimensions(crate::lexical::constant(constant, plan))[0],
        });
    }
    (columns, bytes.div_ceil(31).max(2 * bytes.div_ceil(72)))
}

fn steps(e: &Expr, vars: &[Var], ids: &[u32], plan: &Plan) -> String {
    array(instructions(e, vars, ids, plan).iter().map(Step::source))
}

fn instructions(e: &Expr, vars: &[Var], ids: &[u32], plan: &Plan) -> Vec<Step> {
    let mut out = vec![];
    let indices = plan
        .parameters
        .iter()
        .enumerate()
        .filter_map(|(i, p)| matches!(p, Parameter::Index(_)).then_some(i as u32))
        .collect::<Vec<_>>();
    expression(e, vars, ids, &indices, &mut out);
    out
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

// An ordering with a known string result can only compare strings.
// In particular, a case expansion need not become a numeric parser input.
fn text_order(plan: &Plan, input: NodeId, e: &Expr) -> Option<(Compare, Var, Var)> {
    let Expr::Call(TermOp::NumericPredicate, args) = e else {
        return None;
    };
    let Expr::Compare(op, a, b) = &args[1] else {
        return None;
    };
    let (Expr::Term(Slot::Variable(x)), Expr::Term(Slot::Variable(y))) = (&**a, &**b) else {
        return None;
    };
    let string = |v| {
        matches!(
            plan.producer(input, v),
            Some(
                TermOp::Str
                    | TermOp::Lang
                    | TermOp::EncodeForUri
                    | TermOp::Tz
                    | TermOp::StrBefore
                    | TermOp::StrAfter
                    | TermOp::Concat
                    | TermOp::StrLang
                    | TermOp::SubStr
                    | TermOp::Sha256
                    | TermOp::Sha384
                    | TermOp::Sha512
                    | TermOp::UCase
                    | TermOp::LCase
                    | TermOp::Replace
                    | TermOp::CastString
            )
        )
    };
    (*op != Compare::Equal && (string(*x) || string(*y))).then_some((*op, *x, *y))
}

// A context has at most one row. Its binding is constant across a
// join only if the other side cannot supply a local alternative. In
// particular an unbound shared capture can match different local values.
fn captured_column(plan: &Plan, mut input: NodeId, column: Var) -> bool {
    let has = |id: NodeId, v: Var| plan.nodes[id as usize].output.variables.contains(&v);
    loop {
        input = match &plan.nodes[input as usize].operator {
            Operator::Closed(C::Capture { .. }) => return true,
            Operator::Closed(C::Extend {
                input: previous,
                variable,
                value,
                context,
            }) => {
                if *variable == column {
                    return matches!((value, context), (Slot::Variable(v), Some(outer))
                        if has(*outer, *v) && !has(*previous, *v));
                }
                *previous
            }
            Operator::Join(left, right) => match (has(*left, column), has(*right, column)) {
                (true, false) => *left,
                (false, true) => *right,
                _ => return false,
            },
            _ => return false,
        };
    }
}

// The distinct casts of one source column, in their first projected order.
// Repeated targets and different conversions share a single gadget call.
fn casts(bindings: &[(Var, Expr)], columns: &BTreeMap<Var, usize>, column: usize) -> Vec<TermOp> {
    let mut found = Vec::new();
    for (_, e) in bindings {
        if let Some((op, v)) = e.lexical() {
            if op.cast() && columns[&v] == column && !found.contains(&op) {
                found.push(op);
            }
        }
    }
    found
}

fn lexical_columns(
    op: &C,
    input: NodeId,
    i: usize,
    wiring: &mut Wiring<'_>,
    out: &mut String,
) -> Result<BTreeMap<Var, usize>, Error> {
    let plan = wiring.plan;
    let bindings = match op {
        C::Compute { bindings, .. } => bindings.as_slice(),
        _ => &[],
    };
    let columns = crate::lexical::columns(op, &plan.nodes[input as usize].output.variables);
    let (compared, words) = compared_columns(plan, input, bindings, |v| {
        wiring.widths[input as usize].operand(columns[&v]).object
    });
    for (&variable, column) in &columns {
        let compared = compared.contains(&variable);
        let limits = wiring.widths[input as usize].operand(*column);
        let (source, col, side) = plan.lexical_source(input, *column);
        let rows = plan.nodes[source as usize].output.capacity;
        let ordered = op.orders_operand(variable);
        if ordered {
            writeln!(wiring.inputs, "    ranks_{i}_{column}: [u32; {rows}],").unwrap();
        }
        let name = format!("lexical_{i}_{column}");
        writeln!(
            wiring.inputs,
            "    {name}: [core::suite_entry::BoundedTermOpening<{}, {}, {}>; {rows}],",
            limits.object, limits.datatype, limits.language
        )
        .unwrap();
        let open = format!("core::ops_lexical::open(t{source}, {col}, {name})");
        let mut numeric = matches!(op, C::Group { aggregates, .. }
            if aggregates.iter().any(|a| a.total() && a.operand == Some(variable)));
        let casts = casts(bindings, &columns, *column);
        for (_, e) in bindings {
            if e.lexical().is_some_and(|(op, _)| op.number() && !op.cast())
                && text_order(plan, input, e).is_none()
            {
                e.visit_variables(&mut |v| numeric |= columns[&v] == *column);
            }
        }
        if let Some(side) = side {
            let gather = format!("t{input}, {column}, closed_pairs_{input}, {side}");
            if ordered {
                // Both readers authenticate the same occurrence map. They
                // share a single opening even when a total needs the column.
                writeln!(out, "    let opened_{i}_{column} = {open};").unwrap();
                writeln!(out, "    let ranked_{i}_{column} = core::ops_extrema::joined(opened_{i}_{column}, ranks_{i}_{column}, t{source}.len, {gather});").unwrap();
                if numeric {
                    writeln!(out, "    let number_{i}_{column} = core::ops_number::joined(opened_{i}_{column}, {gather}).1;").unwrap();
                }
            } else if !casts.is_empty() {
                writeln!(out, "    let (opened_{i}_{column}, cast_{i}_{column}) = core::ops_cast::joined({open}, {gather});").unwrap();
            } else if compared {
                writeln!(out, "    let (opened_{i}_{column}, number_{i}_{column}, value_{i}_{column}) = core::ops_value::joined::<_, _, _, _, _, _, {words}>({open}, {gather});").unwrap();
            } else if numeric {
                writeln!(out, "    let (opened_{i}_{column}, number_{i}_{column}) = core::ops_number::joined({open}, {gather});").unwrap();
            } else {
                writeln!(
                    out,
                    "    let opened_{i}_{column} = core::ops_lexical::joined({open}, {gather});"
                )
                .unwrap();
            }
        } else {
            writeln!(out, "    let opened_{i}_{column} = {open};").unwrap();
            if ordered {
                writeln!(
                    out,
                    "    let ranked_{i}_{column} = core::ops_extrema::read(opened_{i}_{column}, ranks_{i}_{column}, t{source}.len);"
                )
                .unwrap();
            }
        }
        // A cast reads its string operands without XML whitespace. The
        // same checked digits also serve arithmetic on the column.
        let reader = if casts.is_empty() { "number" } else { "cast" };
        // The gather checks the entire captured cell at each
        // occurrence and supplies empty values for padding.
        let captured = side.is_none() && captured_column(plan, input, variable);
        let capture = format!("[opened_{i}_{column}[0]], t{input}, {column}, [[0, 0]; {rows}], 0");
        if compared && captured && casts.is_empty() {
            writeln!(out, "    let (_row_{i}_{column}, number_{i}_{column}, value_{i}_{column}) = core::ops_value::joined::<_, _, _, _, _, _, {words}>({capture});").unwrap();
        } else if (numeric || !casts.is_empty()) && side.is_none() {
            let parsed = if captured {
                format!("joined({capture}).1")
            } else {
                format!("read(opened_{i}_{column})")
            };
            writeln!(
                out,
                "    let {reader}_{i}_{column} = core::ops_{reader}::{parsed};"
            )
            .unwrap();
        }
        if !casts.is_empty() {
            if numeric {
                writeln!(
                    out,
                    "    let number_{i}_{column} = core::ops_cast::numbers(cast_{i}_{column});"
                )
                .unwrap();
            }
            // A cast to a decimal reads either the opened spelling or 350
            // bytes for a double. It adds at most three bytes to them.
            let rows = plan.nodes[input as usize].output.capacity;
            let width = limits.object;
            let text = width.max(350) + 3;
            let count = casts.len();
            let ops = casts.iter().map(|&op| op as u8).collect::<Vec<_>>();
            writeln!(out, "    let casts_{i}_{column} = core::ops_cast::project::<{rows}, {width}, {count}, {text}>(cast_{i}_{column}, {ops:?}, scales);").unwrap();
        }
        if compared && (!casts.is_empty() || !(captured || side.is_some())) {
            writeln!(out, "    let value_{i}_{column} = core::ops_value::operands::<_, _, _, _, {words}>(opened_{i}_{column}, number_{i}_{column});").unwrap();
        }
        if bindings.iter().any(|(_, e)| {
            e.lexical()
                .is_some_and(|(op, v)| op.calendar() && columns[&v] == *column)
        }) {
            writeln!(
                out,
                "    let date_{i}_{column} = core::ops_calendar::parse(opened_{i}_{column});"
            )
            .unwrap();
        }
    }
    Ok(columns)
}

// Rows that bind all their shared columns match by one name per row. The
// other gadgets compare the cells of every pair.
fn bound_suffix(plan: &Plan, left: NodeId, right: NodeId) -> &'static str {
    if plan.binds_shared(left, right) {
        "_bound"
    } else {
        ""
    }
}

pub(super) fn indexed_join(
    i: usize,
    left: NodeId,
    right: NodeId,
    method: &str,
    wiring: &mut Wiring<'_>,
    out: &mut String,
) {
    let nodes = &wiring.plan.nodes;
    let output = &nodes[i].output;
    let cols = |id: NodeId| columns(&nodes[id as usize].output.variables, &output.variables);
    let bound = bound_suffix(wiring.plan, left, right);
    writeln!(
        wiring.inputs,
        "    closed_pairs_{i}: [[u32; 2]; {}],",
        output.capacity
    )
    .unwrap();
    writeln!(
        out,
        "    core::ops_closed_join::{method}{bound}(t{left}, t{right}, {}, {}, closed_pairs_{i}, t{i});",
        cols(left),
        cols(right)
    )
    .unwrap();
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
        emit_reads(i, wiring, out)?;
    }
    let schema = |id: NodeId| plan.nodes[id as usize].output.variables.as_slice();
    let vars = &plan.nodes[i].output.variables;
    let cols = |id: NodeId| columns(schema(id), vars);
    match op {
        C::LeftJoin {
            left,
            right,
            condition,
            ..
        } if plan.indexed_optional(condition.as_ref()) => {
            indexed_join(i, *left, *right, "optional", wiring, out)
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
                let capacities = &wiring.capacities;
                let mut offset = 0;
                for (c, n) in capacities.iter().enumerate() {
                    writeln!(out,"    core::ops_closed_issuer_standin::issuer_identity(dataset_{}, {offset}, {n}, credential_proof_{c}.pk, credential_flags[{c}], {registry});",capacities.len()-1).unwrap();
                    offset += n;
                }
                let messages = array(
                    (0..plan.capacity().credentials).map(|c| format!("opened_{c}.message()")),
                );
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
            origins,
            quantifier,
            scope,
        } => {
            use crate::plan_closed::PathQuantifier as Q;
            let (dataset, context) = path_source(*scope, wiring, out);
            let reflexive = *quantifier != Q::OneOrMore;
            let repeat = *quantifier != Q::ZeroOrOne;
            if let Some((prefix, column)) = origins {
                writeln!(out, "    core::ops_path::reach_from({dataset}, {context}, t{edges}, t{prefix}, {column}, {reflexive}, {repeat}, t{i});").unwrap();
            } else if let Some(seed) = seed {
                let seed = term(*seed, ids);
                writeln!(out, "    core::ops_path::reach_seed({dataset}, {context}, t{edges}, {seed}, {reflexive}, {repeat}, t{i});").unwrap();
            } else {
                writeln!(out, "    core::ops_path::reach({dataset}, {context}, t{edges}, {reflexive}, {repeat}, t{i});").unwrap();
            }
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
        } => {
            lexical_columns(op, *input, i, wiring, out)?;
            group_source(*input, keys, aggregates, i, wiring, out);
        }
        C::Union { left, right } => writeln!(
            out,
            "    core::ops_closed_union::union(t{left}, t{right}, {}, {}, t{i});",
            cols(*left),
            cols(*right)
        )
        .unwrap(),
        C::Minus { left, right } => writeln!(
            out,
            "    core::ops_closed_negation::minus{}(t{left}, t{right}, {}, t{i});",
            bound_suffix(plan, *left, *right),
            columns(schema(*right), schema(*left))
        )
        .unwrap(),
        C::Compute { input, bindings } => {
            let columns = lexical_columns(op, *input, i, wiring, out)?;
            let mut targets = Vec::new();
            let mut values = Vec::new();
            for (v, expr) in bindings {
                let target = vars.iter().position(|x| x == v).expect("computed column");
                targets.push(target.to_string());
                if let Some((op, variable)) = expr.lexical() {
                    let opened = |v: Var| format!("opened_{i}_{}", columns[&v]);
                    let args = expr.extra_arguments();
                    let rhs = |number: bool| -> Result<String, Error> {
                        Ok(match &args[0] {
                            Expr::Term(Slot::Variable(v)) if number => {
                                format!("number_{i}_{}", columns[v])
                            }
                            Expr::Term(Slot::Variable(v)) => opened(*v),
                            param => {
                                let rows = plan.nodes[*input as usize].output.capacity;
                                let fixed = fixed_operand(param, plan, ids, rows)?;
                                if number {
                                    format!("core::ops_number::read({fixed})")
                                } else {
                                    fixed
                                }
                            }
                        })
                    };
                    if op == TermOp::LiteralComparison {
                        let (cmp, literal) = crate::lexical::comparison(args, plan);
                        let source = opened(variable);
                        let oxrdf::Term::Literal(literal) = literal else {
                            unreachable!("literal comparison")
                        };
                        let bytes = literal.value().as_bytes();
                        let code = cmp as u8;
                        if literal.datatype() == oxrdf::vocab::xsd::STRING {
                            values.push(format!(
                                "core::ops_text::compare_literal({source}, {bytes:?}, {code})"
                            ));
                        } else {
                            let single = literal.value().parse::<f32>().expect("number").to_bits();
                            let double = literal.value().parse::<f64>().expect("number").to_bits();
                            values.push(format!("core::ops_number::compare_literal({source}, {bytes:?}, {code}, {single}, {double})"));
                        }
                        continue;
                    }
                    if let Some((cmp, x, y)) = text_order(plan, *input, expr) {
                        values.push(format!(
                            "core::ops_text::order({}, {}, {})",
                            opened(x),
                            opened(y),
                            cmp as u8,
                        ));
                        continue;
                    }
                    if op == TermOp::NumericPredicate {
                        let tree = if matches!(args[0], Expr::Term(_)) {
                            let name = format!("{i}_{}", columns[&variable]);
                            format!("core::ops_value::ebv(core::ops_value::read(opened_{name}[r], number_{name}[r]))")
                        } else {
                            let (_, words) = compared_columns(plan, *input, bindings, |v| {
                                wiring.widths[*input as usize].operand(columns[&v]).object
                            });
                            numeric_tree(&args[0], plan, ids, words, &|v| {
                                format!("{i}_{}", columns[&v])
                            })?
                        };
                        let rows = plan.nodes[*input as usize].output.capacity;
                        let name = format!("predicate_{i}_{target}");
                        writeln!(
                            out,
                            "    let mut {name} = [core::table::unbound(); {rows}];"
                        )
                        .unwrap();
                        writeln!(out, "    for r in 0..{rows} {{ {name}[r] = core::ops_number::predicate({tree}); }}").unwrap();
                        values.push(name);
                        continue;
                    }
                    if op.cast() {
                        let column = columns[&variable];
                        let slot = casts(bindings, &columns, column)
                            .iter()
                            .position(|&x| x == op)
                            .expect("shared cast");
                        values.push(format!("casts_{i}_{column}[{slot}]"));
                        continue;
                    }
                    if op.number() {
                        let left = format!("number_{i}_{}", columns[&variable]);
                        values.push(if op.binary_number() {
                            format!(
                                "core::ops_number::binary({left}, {}, {}, scales)",
                                rhs(true)?,
                                op as u8
                            )
                        } else {
                            format!("core::ops_number::project({left}, {}, scales)", op as u8)
                        });
                        continue;
                    }
                    if op.pattern() {
                        values.push(crate::pattern::generate(op, &opened(variable), args, plan));
                        continue;
                    }
                    if op.case_mapping() {
                        values.push(format!(
                            "core::ops_text::change_case({}, {}_table, {})",
                            opened(variable),
                            if op == TermOp::UCase {
                                "upper"
                            } else {
                                "lower"
                            },
                            op == TermOp::UCase
                        ));
                        continue;
                    }
                    if op == TermOp::MakeIri {
                        let base = crate::lexical::base_iri(args, plan);
                        let mut bytes = base.as_bytes().to_vec();
                        if bytes.is_empty() {
                            bytes.push(0);
                        }
                        values.push(format!(
                            "core::ops_lexical::make_iri({}, {bytes:?}, {})",
                            opened(variable),
                            base.len()
                        ));
                        continue;
                    }
                    if op == TermOp::SubStr {
                        let range = crate::lexical::slice(&crate::lexical::constants(args, plan));
                        let (first, end) = range.unwrap_or_default();
                        values.push(format!(
                            "core::ops_text::substring({}, {first}, {end}, {})",
                            opened(variable),
                            range.is_some()
                        ));
                        continue;
                    }
                    if op.text_pair() {
                        values.push(format!(
                            "core::ops_text::binary({}, {}, {})",
                            opened(variable),
                            rhs(false)?,
                            op as u8
                        ));
                        continue;
                    }
                    let (module, source) = if op.calendar() {
                        ("ops_calendar", "date")
                    } else if op.digest() {
                        ("ops_digest", "opened")
                    } else {
                        ("ops_lexical", "opened")
                    };
                    values.push(format!(
                        "core::{module}::project({source}_{i}_{}, {})",
                        columns[&variable], op as u8
                    ));
                    continue;
                }
                values.push(
                    public_column(expr, *input, schema(*input), ids).unwrap_or_else(|| {
                        let program = steps(expr, schema(*input), ids, plan);
                        let (view, operands) = (view(i, *input, wiring), operands(plan));
                        format!("ops_core_expr::terms({view}, {operands}, indices, {program})")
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
            plan.check_capture(*input, *row)?;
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
                Some(c) => (view(i, *c, wiring), columns(schema(*c), &ev)),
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
            writeln!(out,"    core::ops_closed_negation::left_join_indexed([t{left}, {}], [t{right}, {}], {}, {}, {ctx}, {}, {cc}, {}, indices, {program}, {}, t{i});",view(i,*left,wiring),view(i,*right,wiring),cols(*left),cols(*right),columns(vars,&ev),operands(plan),condition.is_some()).unwrap();
        }
        C::BindBoolean {
            input,
            variable,
            predicate,
            context,
        } => {
            let value = predicate_source(predicate, *input, *context, i, &mut 0, wiring, ids, out);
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
            let value =
                predicate_source(predicate, *input, *context, i, &mut next, wiring, ids, out);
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
    wiring: &Wiring<'_>,
    ids: &[u32],
    out: &mut String,
) -> String {
    let plan = wiring.plan;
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
                "{}, {}, {}, {}",
                view(node, input, wiring),
                view(node, c, wiring),
                columns(input_vars, &vars),
                columns(context_vars, &vars)
            )
        } else {
            view(node, input, wiring)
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
            "    let {name} = core::ops_closed_negation::semi_join{}(t{input}, t{right}, {});",
            bound_suffix(plan, input, *right),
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
            writeln!(out,"    let {name} = core::ops_closed_arith::{function}({source}, {}, {program}, {}, {left}, {right});",operands(plan),e.op as u8).unwrap();
        }
        Predicate::Expression(e) => {
            let (source, vars) = expression_input();
            let program = instructions(e, &vars, ids, plan);
            let opened = if context.is_none() && wiring.mode != GenerationMode::Operator {
                wiring.widths[node]
                    .sites
                    .iter()
                    .find(|site| site.input == input)
                    .and_then(|site| {
                        let reads = parameter_reads(&program, &site.columns, ids, plan)?;
                        Some(format!(", {}, {reads}", site.name(node)))
                    })
            } else {
                None
            };
            let function = if context.is_some() {
                "evaluate_overlaid"
            } else if opened.is_some() {
                "evaluate_opened"
            } else {
                "evaluate_indexed"
            };
            writeln!(
                out,
                "    let {name} = core::ops_closed_expr::{function}({source}, {}, indices, {}{});",
                operands(plan),
                array(program.iter().map(Step::source)),
                opened.unwrap_or_default()
            )
            .unwrap();
        }
        Predicate::Not(a) => {
            let a = predicate_source(a, input, context, node, next, wiring, ids, out);
            writeln!(
                out,
                "    let {name} = core::ops_closed_common::combine({a}, {a}, 0);"
            )
            .unwrap();
        }
        Predicate::And(a, b) | Predicate::Or(a, b) => {
            let a = predicate_source(a, input, context, node, next, wiring, ids, out);
            let b = predicate_source(b, input, context, node, next, wiring, ids, out);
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

fn aggregate_spec(a: &crate::plan_closed::GroupAggregate, column: usize) -> String {
    format!(
        "core::ops_closed_group_plan::Aggregate {{ kind: {}, column: {column}, distinct: {} }}",
        a.kind as u8, a.distinct
    )
}

fn group_source(
    input: NodeId,
    keys: &[Var],
    aggregates: &[crate::plan_closed::GroupAggregate],
    i: usize,
    wiring: &Wiring<'_>,
    out: &mut String,
) {
    use crate::interp_closed_group::AggregateKind as K;
    let source = &wiring.plan.nodes[input as usize].output;
    let sentinel = source.abi_width();
    let column = |v| {
        source
            .variables
            .iter()
            .position(|&x| x == v)
            .expect("group column")
    };
    let columns = array(keys.iter().map(|&v| column(v).to_string()));
    let group = "core::ops_closed_group_plan";
    writeln!(
        out,
        "    let groups_{i} = {group}::partitions(t{input}, t{i}, {columns});"
    )
    .unwrap();
    let mut shared = BTreeMap::new();
    let mut extrema = BTreeMap::new();
    let mut results = Vec::new();
    for (m, a) in aggregates.iter().enumerate() {
        let c = a.operand.map(column).unwrap_or(sentinel);
        let spec = aggregate_spec(a, c);
        let id = *shared
            .entry((c, a.distinct, a.total(), a.lexical))
            .or_insert(m);
        let selection = format!("selection_{i}_{id}");
        let value = format!("value_{i}_{id}");
        if id == m {
            writeln!(
                out,
                "    let {selection} = {group}::members(t{input}, groups_{i}, {spec});"
            )
            .unwrap();
            if a.total() {
                writeln!(out, "    let {value} = core::ops_number::accumulate(number_{i}_{c}, {selection}, groups_{i});").unwrap();
            }
        }
        results.push(if a.total() {
            let width = wiring.widths[input as usize].operand(c).object;
            format!(
                "core::ops_number::aggregate::<{width}>({value}[g], {}, scales)",
                a.kind == K::Avg
            )
        } else if a.lexical {
            let maximum = a.kind == K::Max;
            let result = extrema.entry((id, maximum)).or_insert_with(|| {
                let name = format!("value_{i}_{m}");
                writeln!(out, "    let {name} = core::ops_extrema::extremum(ranked_{i}_{c}, {selection}, groups_{i}, {maximum});").unwrap();
                name
            });
            format!("{result}[g]")
        } else {
            let function = if a.kind == K::Sample { "samples" } else { "counts" };
            let name = format!("value_{i}_{m}");
            writeln!(out, "    let {name} = {group}::{function}(t{input}, groups_{i}, {selection}, {spec});").unwrap();
            format!("{name}[g]")
        });
    }
    writeln!(out, "    {group}::check_promoted(t{i}, {columns}, |g| {{").unwrap();
    writeln!(out, "        {}", array(results)).unwrap();
    writeln!(out, "    }});").unwrap();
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

pub(super) fn text_filter(
    site: &crate::plan_reads::TextFilter,
    i: usize,
    wiring: &mut Wiring<'_>,
    ids: &[u32],
    out: &mut String,
) -> Result<(), Error> {
    use crate::plan_reads::{TextOperand, TextStep as S};
    let plan = wiring.plan;
    let input = site.input;
    let n = plan.nodes[input as usize].output.capacity;
    let [l, d, g] = wiring.widths[i].widths;
    let ty = format!("core::suite_entry::BoundedTermOpening<{l}, {d}, {g}>");
    if wiring.mode != GenerationMode::Operator {
        emit_reads(i, wiring, out)?;
    }
    for (k, operand) in site.operands.iter().enumerate() {
        let name = operand.name(i, k);
        let rhs = match *operand {
            TextOperand::Column(c) => {
                writeln!(wiring.inputs, "    {name}: [{ty}; {n}],").unwrap();
                format!("core::ops_concat::string_column(t{input}, {c}, {name})")
            }
            TextOperand::Parameter(p) => {
                writeln!(wiring.inputs, "    {name}: {ty},").unwrap();
                format!(
                    "[core::ops_concat::string_parameter({}, {name}); {n}]",
                    term(p, ids)
                )
            }
        };
        writeln!(out, "    let operand_{i}_{k} = {rhs};").unwrap();
    }
    let mut next = 0;
    for (k, step) in site.steps.iter().enumerate() {
        let combine = |a, b, op| {
            format!("core::ops_closed_common::combine(test_{i}_{a}, test_{i}_{b}, {op})")
        };
        let rhs = match step {
            S::Ordinary(p) => predicate_source(p, input, None, i, &mut next, wiring, ids, out),
            S::Not(a) => combine(a, a, 0),
            S::And(a, b) => combine(a, b, 1),
            S::Or(a, b) => combine(a, b, 2),
            S::Compare(op, a, b) => {
                let descending = matches!(op, Compare::Greater | Compare::GreaterOrEqual);
                let inclusive = matches!(op, Compare::LessOrEqual | Compare::GreaterOrEqual);
                format!("core::ops_concat::compare_openings(operand_{i}_{a}, operand_{i}_{b}, {descending}, {inclusive})")
            }
        };
        writeln!(out, "    let test_{i}_{k} = {rhs};").unwrap();
    }
    let last = site.steps.len() - 1;
    writeln!(
        out,
        "    ops_core::filter(t{input}, test_{i}_{last}, t{i});"
    )
    .unwrap();
    Ok(())
}

// The table that an evaluator reads: the checked one where the node has a
// value read of this input.
fn view(node: usize, input: NodeId, wiring: &Wiring<'_>) -> String {
    let site = wiring.widths[node].sites.iter().find(|s| s.input == input);
    match site.filter(|_| wiring.mode != GenerationMode::Operator) {
        Some(site) => site.view(node),
        None => format!("t{input}"),
    }
}

fn emit_reads(i: usize, wiring: &mut Wiring<'_>, out: &mut String) -> Result<(), Error> {
    let plan = wiring.plan;
    let inputs = &mut wiring.inputs;
    for site in &wiring.widths[i].sites {
        let name = site.name(i);
        let view = site.view(i);
        out.push_str(&crate::codegen::flag_view(&view, site.input, &site.flags));
        if site.columns.is_empty() {
            continue;
        }
        emit_read_input(
            inputs,
            &name,
            plan,
            wiring.widths,
            site.input,
            &site.columns,
        )?;
        let operands = operands(plan);
        let input = if site.flags.is_empty() {
            format!("t{}", site.input)
        } else {
            view.clone()
        };
        let columns = array(site.columns.iter().map(usize::to_string));
        writeln!(
            out,
            "    let {view} = core::ops_core_reads::check_profiled({input}, {name}, {columns}, {}, {operands});",
            array(site.profiles.iter().map(u32::to_string))
        )
        .unwrap();
    }
    Ok(())
}
