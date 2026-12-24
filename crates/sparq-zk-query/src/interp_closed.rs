//! Exact closed relations over complete input tables.

use super::*;
use crate::plan_closed::{ClosedOperator as C, Predicate};

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate(
    op: &C,
    node: &Node,
    plan: &Plan,
    tables: &[Table],
    default_graph: &[[Cell; 4]],
    input_dataset: &Dataset,
    params: &[Option<Cell>],
    lexical: &mut crate::lexical::Terms,
) -> Result<Vec<Row>, Error> {
    let needs_graphs = crate::credential_graphs::is_profile(plan)
        || matches!(
            op,
            C::GraphScan { .. }
                | C::GraphSeed { .. }
                | C::Graph { .. }
                | C::Scan {
                    credential: Some(_),
                    ..
                }
                | C::PathReach { scope: Some(_), .. }
                | C::PathNegated { scope: Some(_), .. }
        );
    if needs_graphs && !input_dataset.counts.is_empty() && input_dataset.graph_request.is_none() {
        return Err(Error::Unsupported(
            "complete credential graph view; use evaluate_cells_for_request or evaluate_for_request"
                .into(),
        ));
    }
    let graph_name = |index| {
        if index == plan.capacity.credentials {
            Ok(input_dataset.issuer_graph)
        } else {
            crate::credential::credential_graph(
                input_dataset.graph_request.unwrap_or_default(),
                index,
            )
            .map(Some)
        }
    };
    let rows = |id: NodeId| &tables[id as usize].rows;
    let schema = |id: NodeId| plan.nodes[id as usize].output.variables.as_slice();
    let vars = &node.output.variables;
    let selected_graph = |index| {
        let graph = graph_name(index)?;
        Ok::<_, Error>(
            input_dataset
                .quads
                .iter()
                .filter(move |q| graph.is_some_and(|g| q[3].same_term(g))),
        )
    };
    let path_source = |scope: Option<(NodeId, u32)>| {
        let triple = |q: &[Cell; 4]| [q[0], q[1], q[2]];
        let triples = match scope {
            Some((_, index)) => selected_graph(index)?.map(triple).collect(),
            None => default_graph.iter().map(triple).collect::<Vec<_>>(),
        };
        Ok::<_, Error>(triples)
    };
    let context_row = |context: Option<NodeId>, base_vars: &[Var], base: &[Cell]| {
        let mut all = base_vars.to_vec();
        if let Some(c) = context {
            all.extend(schema(c));
            all.sort_unstable();
            all.dedup();
        }
        let row = all
            .iter()
            .map(|v| {
                let outer = context
                    .and_then(|c| rows(c).first().map(|r| lookup(schema(c), r, *v)))
                    .unwrap_or_default();
                if outer.bound {
                    outer
                } else {
                    lookup(base_vars, base, *v)
                }
            })
            .collect::<Row>();
        (all, row)
    };
    Ok(match op {
        C::Join { left, right }
        | C::LeftJoin {
            left,
            right,
            condition: None,
            ..
        } => crate::interp_closed_join::evaluate(
            &tables[*left as usize],
            schema(*left),
            &tables[*right as usize],
            schema(*right),
            vars,
            node.output.capacity as usize,
            matches!(op, C::LeftJoin { .. }).then_some(plan.nodes[*right as usize].output.capacity),
        )?
        .into_iter()
        .map(|(row, _)| row)
        .collect(),
        C::CredentialProfile { literal_types, .. } => {
            crate::credential_graphs::check_literal_types(
                *literal_types,
                &complete_credentials(input_dataset)?,
            )?;
            vec![vec![]]
        }
        C::GraphScan {
            pattern,
            selector,
            context,
        } => {
            let slots = [
                pattern[0].clone(),
                pattern[1].clone(),
                pattern[2].clone(),
                selector.clone(),
            ];
            scan_rows(
                &slots,
                vars,
                input_dataset.quads.iter().filter(|q| q[3].bound),
                params,
                context.map(|c| (schema(c), rows(c).first().map(Vec::as_slice))),
            )
        }
        C::DatasetScan { pattern } => scan_rows(pattern, vars, default_graph.iter(), params, None),
        C::PathReach {
            edges,
            seed,
            origins,
            quantifier,
            scope,
        } => {
            if scope.is_some_and(|(id, _)| rows(id).is_empty()) {
                vec![]
            } else {
                let source = path_source(*scope)?;
                super::path::reach(
                    rows(*edges),
                    source.iter().flat_map(|q| [q[0], q[2]]),
                    seed.map(|p| params[p as usize].expect("path seed")),
                    origins.map(|(input, column)| (rows(input).as_slice(), column as usize)),
                    *quantifier,
                    node.output.capacity as usize,
                )?
            }
        }
        C::PathMatch { input, ends } => super::path::bind(rows(*input), ends, vars, params),
        C::PathNegated {
            ends,
            excluded,
            scope,
        } => {
            if scope.is_some_and(|(id, _)| rows(id).is_empty()) {
                vec![]
            } else {
                super::path::negated(&path_source(*scope)?, ends, excluded, vars, params)
            }
        }
        C::Group {
            input,
            keys,
            aggregates,
        } => {
            crate::interp_closed_group_plan::evaluate(
                &tables[*input as usize],
                schema(*input),
                keys,
                aggregates,
                lexical,
            )?
            .rows
        }
        C::Union { left, right } => [*left, *right]
            .into_iter()
            .flat_map(|id| {
                rows(id)
                    .iter()
                    .map(move |r| vars.iter().map(|v| lookup(schema(id), r, *v)).collect())
            })
            .collect(),
        C::Minus { left, right } => rows(*left)
            .iter()
            .filter(|a| {
                !rows(*right).iter().any(|b| {
                    let mut shared = false;
                    let mut compatible = true;
                    for v in schema(*left) {
                        let l = lookup(schema(*left), a, *v);
                        let r = lookup(schema(*right), b, *v);
                        shared |= l.bound && r.bound;
                        compatible &= !l.bound || !r.bound || l.same_term(r);
                    }
                    shared && compatible
                })
            })
            .cloned()
            .collect(),
        C::LeftJoin {
            left,
            right,
            condition: Some(condition),
            context,
        } => {
            let mut output = vec![];
            for a in rows(*left) {
                let mut matched = false;
                for b in rows(*right) {
                    let mut compatible = true;
                    let merged: Row = vars
                        .iter()
                        .map(|v| {
                            let l = lookup(schema(*left), a, *v);
                            let r = lookup(schema(*right), b, *v);
                            compatible &= !l.bound || !r.bound || l.same_term(r);
                            if l.bound {
                                l
                            } else {
                                r
                            }
                        })
                        .collect();
                    if compatible {
                        let (eval_vars, eval_row) = context_row(*context, vars, &merged);
                        let (pass, error) = eval_opened::<false>(
                            condition,
                            &eval_vars,
                            &eval_row,
                            params,
                            &plan.parameters,
                            Some(lexical),
                        )?
                        .ebv()?;
                        if pass && !error {
                            matched = true;
                            output.push(merged);
                        }
                    }
                }
                if !matched {
                    output.push(vars.iter().map(|v| lookup(schema(*left), a, *v)).collect());
                }
            }
            output
        }
        C::Compute { input, bindings } => {
            let source = schema(*input);
            let mut output = vec![];
            for row in rows(*input) {
                let mut result: Row = vars.iter().map(|v| lookup(source, row, *v)).collect();
                for (var, expr) in bindings {
                    let column = vars.iter().position(|v| v == var).expect("computed column");
                    result[column] = if let Some((op, variable)) = expr.lexical() {
                        lexical.evaluate(
                            op,
                            lookup(source, row, variable),
                            expr.extra_arguments(),
                            plan,
                            |v| lookup(source, row, v),
                        )?
                    } else {
                        eval_opened::<false>(
                            expr,
                            source,
                            row,
                            params,
                            &plan.parameters,
                            Some(lexical),
                        )?
                        .cell()?
                    };
                }
                output.push(result);
            }
            output
        }
        C::Extend {
            input,
            variable,
            value,
            context,
        } => rows(*input)
            .iter()
            .map(|r| {
                let (sv, sr) = context_row(*context, schema(*input), r);
                vars.iter()
                    .map(|v| {
                        if v == variable {
                            match value {
                                Slot::Variable(v) => lookup(&sv, &sr, *v),
                                Slot::Parameter(p) => params[*p as usize].expect("term parameter"),
                            }
                        } else {
                            lookup(schema(*input), r, *v)
                        }
                    })
                    .collect()
            })
            .collect(),
        C::Substitute { input, context } => {
            let mut output = vec![];
            if let Some(c) = rows(*context).first() {
                for r in rows(*input) {
                    let mut matches = true;
                    let row = schema(*input)
                        .iter()
                        .map(|v| {
                            let outer = lookup(schema(*context), c, *v);
                            let value = lookup(schema(*input), r, *v);
                            matches &= !outer.bound || !value.bound || outer.same_term(value);
                            if outer.bound {
                                Cell::default()
                            } else {
                                value
                            }
                        })
                        .collect();
                    if matches {
                        output.push(row);
                    }
                }
            }
            output
        }
        C::Capture { input, row, parent } => {
            if let Some(r) = rows(*input).get(*row as usize) {
                if parent.is_some_and(|p| rows(p).is_empty()) {
                    vec![]
                } else {
                    let (_, r) = context_row(*parent, schema(*input), r);
                    vec![r]
                }
            } else {
                vec![]
            }
        }
        C::Unit { context } => {
            if rows(*context).is_empty() {
                vec![]
            } else {
                vec![vec![]]
            }
        }
        C::GraphSeed {
            context,
            credential,
            name,
            selector,
        } => {
            let graph = graph_name(*name)?;
            let selected = match selector {
                Slot::Parameter(p) => params[*p as usize].expect("graph selector"),
                Slot::Variable(v) => rows(*context)
                    .first()
                    .map(|r| lookup(schema(*context), r, *v))
                    .unwrap_or_default(),
            };
            let present = *credential == plan.capacity.credentials
                || (*credential as usize) < input_dataset.counts.len();
            if present && graph.is_some_and(|graph| !selected.bound || selected.same_term(graph)) {
                rows(*context).clone()
            } else {
                vec![]
            }
        }
        C::Graph {
            input,
            context,
            name,
            selector,
        } => {
            let Some(graph) = graph_name(*name)? else {
                return Ok(vec![]);
            };
            let mut output = vec![];
            if let Some(c) = rows(*context).first() {
                for row in rows(*input) {
                    let captured = match selector {
                        Slot::Variable(v) => lookup(schema(*context), c, *v).bound,
                        _ => false,
                    };
                    let mut result = vars
                        .iter()
                        .map(|v| lookup(schema(*input), row, *v))
                        .collect::<Row>();
                    let mut compatible = true;
                    if let Slot::Variable(v) = selector {
                        let col = vars.iter().position(|x| x == v).expect("graph variable");
                        compatible = !result[col].bound || result[col].same_term(graph);
                        if !captured {
                            result[col] = graph;
                        }
                    }
                    if compatible {
                        output.push(result);
                    }
                }
            }
            output
        }
        C::Scan {
            pattern,
            context,
            credential,
        } => {
            let capture = Some((schema(*context), rows(*context).first().map(Vec::as_slice)));
            if let Some(index) = credential {
                scan_rows(pattern, vars, selected_graph(*index)?, params, capture)
            } else {
                scan_rows(pattern, vars, default_graph.iter(), params, capture)
            }
        }
        C::BindBoolean {
            input,
            variable,
            predicate,
            context,
        } => {
            let mut output = vec![];
            for (i, r) in rows(*input).iter().enumerate() {
                let (eval_vars, eval_row) = context_row(*context, schema(*input), r);
                let bound = Predicates {
                    params,
                    tables,
                    plan,
                    terms: Some(lexical),
                }
                .boolean::<false>(predicate, i, &eval_vars, &eval_row)?;
                output.push(
                    vars.iter()
                        .map(|v| {
                            if v == variable {
                                bound
                            } else {
                                lookup(schema(*input), r, *v)
                            }
                        })
                        .collect(),
                );
            }
            output
        }
        C::Filter {
            input,
            predicate,
            context,
        } => {
            let mut output = vec![];
            for (i, r) in rows(*input).iter().enumerate() {
                let (vars, row) = context_row(*context, schema(*input), r);
                let (v, e) = Predicates {
                    params,
                    tables,
                    plan,
                    terms: Some(lexical),
                }
                .value::<false>(predicate, i, &vars, &row)?;
                if v && !e {
                    output.push(r.clone());
                }
            }
            output
        }
    })
}

pub(crate) struct Predicates<'a> {
    pub params: &'a [Option<Cell>],
    pub tables: &'a [Table],
    pub plan: &'a Plan,
    pub terms: Option<&'a crate::lexical::Terms>,
}

impl Predicates<'_> {
    pub(crate) fn boolean<const RELEASED: bool>(
        &self,
        p: &Predicate,
        index: usize,
        vars: &[Var],
        row: &[Cell],
    ) -> Result<Cell, Error> {
        let (value, error) = self.value::<RELEASED>(p, index, vars, row)?;
        if error {
            Ok(Cell::default())
        } else {
            crate::credential::SuiteEncoder.encode(&oxrdf::Literal::from(value).into())
        }
    }

    pub(crate) fn value<const RELEASED: bool>(
        &self,
        p: &Predicate,
        index: usize,
        vars: &[Var],
        row: &[Cell],
    ) -> Result<(bool, bool), Error> {
        let Self {
            params,
            tables,
            plan,
            terms,
        } = *self;
        Ok(match p {
            Predicate::Arithmetic(e) => e.evaluate(vars, row, params)?,
            Predicate::Expression(e) => {
                eval_opened::<RELEASED>(e, vars, row, params, &plan.parameters, terms)?.ebv()?
            }
            Predicate::Exists(ids) => (!tables[ids[index] as usize].rows.is_empty(), false),
            Predicate::Membership {
                variable,
                start,
                count,
            } => {
                let Parameter::Index(count) = plan.parameters[*count as usize] else {
                    return Err(Error::Invalid("membership length parameter".into()));
                };
                if count as usize > crate::plan::IN_CAPACITY {
                    return Err(Error::Capacity("IN list".into()));
                }
                let cell = vars
                    .iter()
                    .position(|v| v == variable)
                    .map_or(Cell::default(), |i| row[i]);
                let found = (*start..*start + count)
                    .any(|p| params[p as usize].is_some_and(|c| cell.same_term(c)));
                (cell.bound && found, false)
            }
            Predicate::SemiJoin(id) => {
                let schema = &plan.nodes[*id as usize].output.variables;
                let found = tables[*id as usize].rows.iter().any(|b| {
                    vars.iter().zip(row).all(|(v, l)| {
                        let r = lookup(schema, b, *v);
                        !l.bound || !r.bound || l.same_term(r)
                    })
                });
                (found, false)
            }
            Predicate::Not(a) => {
                let (v, e) = self.value::<RELEASED>(a, index, vars, row)?;
                (!v, e)
            }
            Predicate::And(a, b) | Predicate::Or(a, b) => {
                let (a, ae) = self.value::<RELEASED>(a, index, vars, row)?;
                let (b, be) = self.value::<RELEASED>(b, index, vars, row)?;
                if matches!(p, Predicate::And(..)) {
                    (a && b, (ae || be) && !(!a && !ae || !b && !be))
                } else {
                    (a || b, (ae || be) && !(a && !ae || b && !be))
                }
            }
        })
    }
}

fn complete_credentials(dataset: &Dataset) -> Result<Vec<CredentialCells>, Error> {
    let mut credentials = vec![CredentialCells { quads: vec![] }; dataset.counts.len()];
    let named = dataset.quads.iter().any(|q| q[3].bound);
    for q in &dataset.quads {
        if dataset
            .issuer_graph
            .is_some_and(|graph| q[3].same_term(graph))
        {
            continue;
        }
        if q[3].bound {
            if q[3].kind != 2 || q[3].scope == 0 || q[3].scope as usize > credentials.len() {
                return Err(Error::Invalid("credential graph identity".into()));
            }
            credentials[q[3].scope as usize - 1]
                .quads
                .push([q[0], q[1], q[2], Cell::default()]);
        } else if !named && !credentials.is_empty() {
            credentials[0].quads.push(*q);
        }
    }
    Ok(credentials)
}
