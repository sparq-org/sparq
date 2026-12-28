//! Split only a terminal SELECT. Every retained input column remains in the
//! answer. In particular a predicate on a discarded row is never public.
use crate::{
    interp::{self, row_key, Cell, ResultValue, Row},
    interp_closed_order::OrderKey,
    plan::{CanonicalOrder, Expr, Operator, Parameter, Plan, ResultForm, Slot, Var},
    plan_closed::{ClosedOperator as C, Predicate},
    Error,
};
use spargebra::algebra::{Expression, GraphPattern as G, OrderExpression};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Disclosure {
    pub distinct: bool,
    pub order: Vec<OrderKey>,
    pub projection: Vec<Var>,
    pub bindings: Vec<C>,
    pub folded: bool,
}

/// Only peel the outer ORDER BY when every key can be checked from the release.
/// A Slice or a subquery is a barrier even if today's parameters seem benign.
pub(crate) fn order(pattern: &mut G) -> Result<Vec<OrderKey>, Error> {
    let project = match pattern {
        G::Distinct { inner } => inner.as_mut(),
        _ => pattern,
    };
    let G::Project { inner, variables } = project else {
        return Ok(vec![]);
    };
    let G::OrderBy {
        inner: input,
        expression,
    } = inner.as_mut()
    else {
        return Ok(vec![]);
    };
    let mut keys = vec![];
    for item in expression {
        let (expr, descending) = match item {
            OrderExpression::Asc(e) => (e, false),
            OrderExpression::Desc(e) => (e, true),
        };
        let Expression::Variable(v) = expr else {
            return Ok(vec![]);
        };
        let Some(column) = variables.iter().position(|x| x == v) else {
            return Ok(vec![]);
        };
        keys.push(OrderKey { column, descending });
    }
    *inner = std::mem::take(input);
    Ok(keys)
}

impl Plan {
    /// The terminal DISTINCT proves set equality. The verifier checks uniqueness.
    pub fn released_set(&self) -> bool {
        self.released_distinct()
            && matches!(
                self.nodes[self.result as usize].operator,
                Operator::Distinct(_)
            )
    }

    /// No two released rows are equal. The circuit proves this below a slice
    /// or a sort, and the verifier checks it in every case.
    pub fn released_distinct(&self) -> bool {
        self.disclosure.distinct
    }

    /// Released variables in query order, including verifier-computed columns.
    pub fn released_variables(&self) -> &[Var] {
        if self.disclosure.bindings.is_empty() {
            &self.result_schema().variables
        } else {
            &self.disclosure.projection
        }
    }

    pub(crate) fn split_disclosure(&mut self) {
        if self.form != ResultForm::Select {
            return;
        }
        // The outermost level ends in Project or Ordered, then DISTINCT,
        // then a slice. Ordered applies its own projection and slice.
        let mut head = self.result;
        let mut modifiers = 0;
        let mut input = loop {
            match &self.nodes[head as usize].operator {
                Operator::Slice { input, .. } => head = *input,
                Operator::Distinct(input) => {
                    self.disclosure.distinct = true;
                    head = *input;
                }
                Operator::Project(input) => break *input,
                Operator::Ordered {
                    input, distinct, ..
                } => {
                    self.disclosure.distinct |= distinct;
                    break *input;
                }
                _ => return,
            }
            modifiers += 1;
        };
        if self.result - head != modifiers {
            return;
        }
        let projection = self.result_schema().variables.clone();
        let sorted: Vec<Option<Var>> = match &self.nodes[head as usize].operator {
            Operator::Ordered { input, keys, .. } => {
                let schema = &self.nodes[*input as usize].output.variables;
                keys.iter().map(|k| k.column.map(|c| schema[c])).collect()
            }
            _ => vec![],
        };
        let mut columns = projection.clone();
        // The lowered graph is topological. Peel a contiguous tail only, so
        // no other consumer (including a captured EXISTS) can refer to it.
        while input + 1 + self.disclosure.bindings.len() as u32 == head {
            let Operator::Closed(op) = &self.nodes[input as usize].operator else {
                break;
            };
            let mut reads = Vec::new();
            let (source, target) = match op {
                C::Extend {
                    input,
                    variable,
                    value,
                    context: None,
                } => {
                    if let Slot::Variable(v) = value {
                        reads.push(*v);
                    }
                    (*input, *variable)
                }
                C::BindBoolean {
                    input,
                    variable,
                    predicate,
                    context: None,
                } if op.inputs() == [*input] => {
                    predicate.visit_variables(&mut |v| reads.push(v));
                    (*input, *variable)
                }
                _ => break,
            };
            if source + 1 != input
                || !projection.contains(&target)
                || sorted.contains(&Some(target))
                || self
                    .disclosure
                    .order
                    .iter()
                    .any(|k| projection[k.column] == target)
                || !reads.iter().all(|v| {
                    projection.contains(v)
                        && self.nodes[source as usize].output.variables.contains(v)
                })
            {
                break;
            }
            self.disclosure.bindings.push(op.clone());
            columns.retain(|&v| v != target);
            input = source;
        }
        if self.disclosure.bindings.is_empty() {
            return;
        }
        self.disclosure.bindings.reverse();
        self.disclosure.projection = projection;
        let removed = self.disclosure.bindings.len() as u32;
        self.nodes.drain(input as usize + 1..head as usize);
        self.result -= removed;
        // Every later node belongs to the outermost level, and each reads the
        // node before it.
        let schema = self.nodes[input as usize].output.variables.clone();
        for id in input + 1..=self.result {
            let node = &mut self.nodes[id as usize];
            node.output.variables.clone_from(&columns);
            match &mut node.operator {
                Operator::Project(source)
                | Operator::Distinct(source)
                | Operator::Slice { input: source, .. } => *source = id - 1,
                Operator::Ordered {
                    input: source,
                    keys,
                    ..
                } => {
                    *source = id - 1;
                    for (key, var) in keys.iter_mut().zip(&sorted) {
                        key.column = var.map(|v| {
                            schema
                                .iter()
                                .position(|&x| x == v)
                                .expect("sort key below the split")
                        });
                    }
                }
                _ => unreachable!("outermost solution modifiers"),
            }
        }
        let domains = std::mem::take(&mut self.member_domains);
        self.member_domains = domains
            .into_iter()
            .filter(|(id, _)| *id <= input as usize || *id >= head as usize)
            .map(|(id, bound)| {
                let shift = if id >= head as usize { removed } else { 0 };
                (id - shift as usize, bound)
            })
            .collect();
    }

    /// Rebuild each expression solely from the proved columns, in dependency
    /// order. Never use the presentation's proposed value as an operand.
    pub(crate) fn expand_row(
        &self,
        base: &[Cell],
        params: &[Option<Cell>],
        terms: &crate::lexical::Terms,
    ) -> Result<Row, Error> {
        let mut vars = self.result_schema().variables.clone();
        let mut row = base.to_vec();
        for op in &self.disclosure.bindings {
            let (var, cell) = match op {
                C::Extend {
                    variable, value, ..
                } => (
                    *variable,
                    match value {
                        Slot::Parameter(p) => params[*p as usize].expect("term"),
                        Slot::Variable(v) => interp::lookup(&vars, &row, *v),
                    },
                ),
                C::BindBoolean {
                    variable,
                    predicate,
                    ..
                } => (
                    *variable,
                    interp::closed::Predicates {
                        params,
                        tables: &[],
                        plan: self,
                        terms: Some(terms),
                    }
                    .boolean(predicate, 0, &vars, &row)?,
                ),
                _ => unreachable!("projection binding"),
            };
            vars.push(var);
            row.push(cell);
        }
        Ok(self
            .released_variables()
            .iter()
            .map(|v| interp::lookup(&vars, &row, *v))
            .collect())
    }

    /// Convert the complete result to the narrower statement. Witnesses can
    /// supply a proposed table, only Answer::encode_for_plan verifies it.
    pub(crate) fn circuit_result(&self, value: &ResultValue) -> Result<ResultValue, Error> {
        let ResultValue::Select { variables, rows } = value else {
            return Ok(value.clone());
        };
        self.check_release(variables, rows)?;
        if self.disclosure.bindings.is_empty() && self.disclosure.order.is_empty() {
            return Ok(value.clone());
        }
        Ok(self.project_result(rows))
    }

    pub(crate) fn check_release(&self, variables: &[String], rows: &[Row]) -> Result<(), Error> {
        let released = self.released_variables();
        if !variables.iter().map(String::as_str).eq(released
            .iter()
            .map(|&v| self.variable_names[v as usize].as_str()))
        {
            return Err(Error::Invalid("result variables".into()));
        }
        if rows.iter().any(|r| r.len() != released.len()) {
            return Err(Error::Invalid("result row width".into()));
        }
        if rows.len() > self.result_schema().capacity as usize {
            return Err(Error::Capacity("released rows".into()));
        }
        Ok(())
    }

    pub(crate) fn base_row(&self, row: &[Cell]) -> Row {
        self.result_schema()
            .variables
            .iter()
            .map(|v| interp::lookup(self.released_variables(), row, *v))
            .collect()
    }

    pub(crate) fn project_result(&self, rows: &[Row]) -> ResultValue {
        let base = &self.result_schema().variables;
        let mut rows: Vec<Row> = rows.iter().map(|r| self.base_row(r)).collect();
        if self.result_schema().order == CanonicalOrder::TermEncoding
            && (!self.disclosure.bindings.is_empty() || !self.disclosure.order.is_empty())
        {
            rows.sort_by_key(|r| row_key(r));
        }
        ResultValue::Select {
            variables: base
                .iter()
                .map(|&v| self.variable_names[v as usize].clone())
                .collect(),
            rows,
        }
    }
}

/// Fold only EBV positions. An error is observable under NOT, AND and OR.
/// Keep it as an expression, and never turn a capacity refusal into false.
pub(crate) fn fold(expr: &mut Expr, plan: &mut Plan) {
    if matches!(expr, Expr::Term(_)) {
        return;
    }
    let mut constant = true;
    expr.visit_variables(&mut |_| constant = false);
    if constant && plan.parameters.len() < crate::lower::MAX_PARAMETERS {
        if let Ok((value, false)) = interp::constant_ebv(expr, &plan.parameters) {
            *expr = folded_boolean(plan, value);
        }
    } else {
        match expr {
            Expr::And(a, b) | Expr::Or(a, b) => {
                fold(a, plan);
                fold(b, plan);
            }
            Expr::Not(a) => fold(a, plan),
            _ => (),
        }
    }
}

fn folded_boolean(plan: &mut Plan, value: bool) -> Expr {
    let id = plan.parameters.len() as u32;
    plan.parameters
        .push(Parameter::Term(oxrdf::Literal::from(value).into()));
    plan.disclosure.folded = true;
    Expr::Term(Slot::Parameter(id))
}

/// An EXISTS or semijoin can depend on a table even without free variables.
/// Only evaluate a whole predicate when neither input channel is used.
pub(crate) fn fold_closed(p: &mut Predicate, plan: &mut Plan) {
    if let Predicate::Expression(expr) = p {
        return fold(expr, plan);
    }
    let mut tables = Vec::new();
    p.inputs(&mut tables);
    let mut constant = tables.is_empty();
    p.visit_variables(&mut |_| constant = false);
    if constant && plan.parameters.len() < crate::lower::MAX_PARAMETERS {
        if let Ok(params) =
            interp::parameter_cells(&plan.parameters, &crate::credential::SuiteEncoder)
        {
            let values = interp::closed::Predicates {
                params: &params,
                tables: &[],
                plan,
                terms: None,
            };
            if let Ok((value, false)) = values.value(p, 0, &[], &[]) {
                *p = Predicate::Expression(folded_boolean(plan, value));
            }
        }
        return;
    }
    match p {
        Predicate::Arithmetic(cmp) => {
            for side in [&mut cmp.left, &mut cmp.right] {
                side.fold(plan);
            }
        }
        Predicate::And(a, b) | Predicate::Or(a, b) => {
            fold_closed(a, plan);
            fold_closed(b, plan);
        }
        Predicate::Not(a) => fold_closed(a, plan),
        _ => (),
    }
}
