//! Closed-world lowering; correlated scans implement substitution before evaluation.

use super::{
    scalar::{Consumer, Site},
    Builder,
};
use crate::{
    plan::*,
    plan_closed::{ClosedOperator as C, Predicate},
    Error,
};
use spargebra::algebra::{Expression, GraphPattern};

/// The core lowering has one dispatch hook; later closed families register here.
pub(super) fn handles(pattern: &GraphPattern, outer: bool) -> bool {
    use GraphPattern as G;
    match pattern {
        G::Join { .. }
        | G::LeftJoin { .. }
        | G::Minus { .. }
        | G::Union { .. }
        | G::Extend { .. }
        | G::Graph { .. }
        | G::Group { .. } => true,
        G::Filter { expr, .. } => has_exists(expr) || super::closed_arith::has_arithmetic(expr),
        G::Project { .. } => !outer,
        _ => false,
    }
}

/// The value is a number, or an error.
fn numeric_result(e: &Expression) -> bool {
    use Expression as E;
    matches!(
        e,
        E::Add(..)
            | E::Subtract(..)
            | E::Multiply(..)
            | E::Divide(..)
            | E::UnaryMinus(_)
            | E::UnaryPlus(_)
    )
}

/// Every value of the predicate is a Boolean, or an error.
fn boolean_predicate(predicate: &Predicate, plan: &Plan) -> bool {
    fn boolean(e: &Expr, plan: &Plan) -> bool {
        match e {
            Expr::Term(Slot::Parameter(p)) => matches!(
                &plan.parameters[*p as usize],
                Parameter::Term(oxrdf::Term::Literal(l))
                    if l.datatype() == oxrdf::vocab::xsd::BOOLEAN
            ),
            Expr::Term(Slot::Variable(v)) => {
                plan.variable_names[*v as usize] == "#expression-error"
            }
            Expr::Call(TermOp::If, args) => args[1..].iter().all(|e| boolean(e, plan)),
            Expr::Call(op, _) => op.boolean(),
            _ => true,
        }
    }
    match predicate {
        Predicate::Expression(e) => boolean(e, plan),
        _ => true,
    }
}

pub(super) fn has_exists(e: &Expression) -> bool {
    use Expression as E;
    match e {
        E::Exists(_) => true,
        E::Not(a) | E::UnaryPlus(a) | E::UnaryMinus(a) => has_exists(a),
        E::And(a, b)
        | E::Or(a, b)
        | E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => has_exists(a) || has_exists(b),
        E::In(a, bs) => has_exists(a) || bs.iter().any(has_exists),
        E::If(a, b, c) => has_exists(a) || has_exists(b) || has_exists(c),
        E::Coalesce(args) | E::FunctionCall(_, args) => args.iter().any(has_exists),
        _ => false,
    }
}
impl Builder {
    fn closed_push(&mut self, op: C, variables: Vec<Var>) -> Result<NodeId, Error> {
        self.push(Operator::Closed(op), variables)
    }
    fn merged_schema(&self, a: NodeId, b: NodeId) -> Vec<Var> {
        let mut vars = self.schema(a);
        vars.extend(self.schema(b));
        vars.sort_unstable();
        vars.dedup();
        vars
    }
    /// The body can be evaluated once, without substitution, when every
    /// variable it shares with the outer row is bound on both sides: it is a
    /// join of triple patterns and GRAPH blocks whose FILTERs read only
    /// variables those patterns bind, and the shared variables are certainly
    /// bound in the outer input. Then substitution equals a compatible-row test.
    fn uncorrelated(&self, body: &GraphPattern, input: NodeId) -> bool {
        let mut bound = vec![];
        if !uncorrelated_shape(body, &mut bound) {
            return false;
        }
        let schema = self.schema(input);
        let certain = self.certain(input, false);
        let shared: Vec<Var> = bound
            .iter()
            .filter_map(|name| self.plan.variable_names.iter().position(|v| v == name))
            .map(|i| i as Var)
            .filter(|v| schema.contains(v))
            .collect();
        !shared.is_empty() && shared.iter().all(|v| certain.contains(v))
    }
    /// Rows that come from public VALUES or an empty group. There are few, and
    /// each one has bounds of its own, so tests on merged rows run once for each.
    fn public_rows(&self, id: NodeId) -> bool {
        let operator = &self.plan.nodes[id as usize].operator;
        match super::row_bound_input(operator) {
            Some(input) => self.public_rows(input),
            None => matches!(
                operator,
                Operator::Values(_) | Operator::Unit | Operator::Closed(C::Unit { .. })
            ),
        }
    }
    /// The columns that decide which rows of `left` a test of merged rows keeps:
    /// all that every row binds. None if the test, or the merge with a row
    /// binding `right`, reads a column of `left` that a row can leave unbound.
    fn deciding(&self, left: NodeId, right: &[Var], e: &Expression) -> Option<Vec<Var>> {
        let schema = self.schema(left);
        let certain = self.certain(left, true);
        let mut reads = Vec::new();
        expression_variables(e, &mut reads);
        let decided = |v: &Var| {
            certain.contains(v)
                || !(has_exists(e)
                    || right.contains(v)
                    || reads.contains(&self.plan.variable_names[*v as usize]))
        };
        schema.iter().all(decided).then_some(certain)
    }
    /// Rows of `left` that a semijoin with this node finds are those with a
    /// compatible row of `right` whose merge passes the test. Two rows of `left`
    /// that agree on the `keys` have the same merges, except for columns that the
    /// test does not read.
    fn passing_keys(&mut self, passing: NodeId, keys: Vec<Var>) -> Result<NodeId, Error> {
        if self.schema(passing) == keys {
            return Ok(passing);
        }
        self.push(Operator::Project(passing), keys)
    }
    /// A body whose FILTER reads the outer row: test it once on the join of the
    /// outer rows with the patterns, instead of once per outer row.
    fn filtered_body(
        &mut self,
        body: &GraphPattern,
        input: NodeId,
    ) -> Result<Option<NodeId>, Error> {
        let GraphPattern::Filter { expr, inner } = body else {
            return Ok(None);
        };
        let mut bound = vec![];
        if self.public_rows(input) || !uncorrelated_shape(inner, &mut bound) {
            return Ok(None);
        }
        let shared: Vec<Var> = self
            .schema(input)
            .into_iter()
            .filter(|&v| bound.contains(&self.plan.variable_names[v as usize]))
            .collect();
        let Some(keys) = self.deciding(input, &shared, expr) else {
            return Ok(None);
        };
        if matches!(&**inner, GraphPattern::Bgp { patterns } if patterns.is_empty()) {
            let passing = self.closed_filter(input, expr, None, None)?;
            return self.passing_keys(passing, keys).map(Some);
        }
        let right = self.closed_in(inner, None, None)?;
        let merged = self.join(input, right)?;
        self.plan.reserve_pairs(merged)?;
        let passing = self.closed_filter(merged, expr, None, None)?;
        let found = self.passing_keys(passing, keys)?;
        // One row can pass with many others, all of which are in the table.
        self.plan.reserve_tested(merged, true)?;
        Ok(Some(found))
    }
    /// Variables bound in every row of `id` (conservative: unknown forms bind
    /// none). The semijoin rule knows only the first forms, `every` more.
    fn certain(&self, id: NodeId, every: bool) -> Vec<Var> {
        let node = &self.plan.nodes[id as usize];
        let mut vars = match &node.operator {
            Operator::Scan(_) | Operator::Closed(C::GraphScan { .. } | C::DatasetScan { .. }) => {
                node.output.variables.clone()
            }
            Operator::Join(a, b) => {
                let mut v = self.certain(*a, every);
                v.extend(self.certain(*b, every));
                v
            }
            Operator::Filter(a, _)
            | Operator::Project(a)
            | Operator::Distinct(a)
            | Operator::Closed(
                C::Filter { input: a, .. }
                | C::Capture {
                    input: a,
                    parent: None,
                    ..
                }
                | C::Extend { input: a, .. }
                | C::BindBoolean { input: a, .. },
            ) => self.certain(*a, every),
            _ if !every => vec![],
            Operator::Values(rows) => {
                let columns = node.output.variables.iter().enumerate();
                let bound = columns.filter(|(i, _)| rows.iter().all(|row| row[*i].is_some()));
                bound.map(|(_, &v)| v).collect()
            }
            Operator::Closed(C::Scan { .. } | C::PathMatch { .. } | C::PathNegated { .. }) => {
                node.output.variables.clone()
            }
            Operator::Slice { input: a, .. }
            | Operator::Ordered { input: a, .. }
            | Operator::Concat { groups: a, .. }
            | Operator::Closed(
                C::LeftJoin { left: a, .. }
                | C::Minus { left: a, .. }
                | C::Compute { input: a, .. }
                | C::Substitute { input: a, .. },
            ) => self.certain(*a, true),
            Operator::Closed(C::Union { left, right }) => {
                let mut v = self.certain(*left, true);
                let right = self.certain(*right, true);
                v.retain(|v| right.contains(v));
                v
            }
            Operator::Closed(C::Capture {
                input,
                parent: Some(parent),
                ..
            }) => {
                let mut v = self.certain(*input, true);
                v.extend(self.certain(*parent, true));
                v
            }
            Operator::Closed(C::Graph {
                input, selector, ..
            }) => {
                let mut v = self.certain(*input, true);
                if let Slot::Variable(name) = selector {
                    v.push(*name);
                }
                v
            }
            Operator::Closed(C::Group { input, keys, .. }) => {
                let mut v = self.certain(*input, true);
                v.retain(|v| keys.contains(v));
                v
            }
            _ => vec![],
        };
        vars.retain(|v| node.output.variables.contains(v));
        vars
    }
    /// A FILTER's top-level AND/OR tree, where error and false both reject:
    /// `?v = c` and `?v IN (c...)` over IRIs and simple literals become identity
    /// membership. BIND and NOT keep the value comparison.
    fn filter_predicate(
        &mut self,
        e: &Expression,
        input: NodeId,
        context: Option<NodeId>,
        graph: Option<u32>,
    ) -> Result<Predicate, Error> {
        use Expression as E;
        if let Some((variable, constants)) = membership(e) {
            if let Some(v) = self.plan.variable_names.iter().position(|n| n == variable) {
                let v = v as Var;
                // Captured variables can be unbound in the local table.
                // The expression predicate reads the capture overlay.
                if self.schema(input).contains(&v)
                    && context.is_none_or(|c| !self.schema(c).contains(&v))
                    && constants.len() <= crate::plan::IN_CAPACITY
                {
                    let start = self.plan.parameters.len() as ParameterId;
                    for i in 0..crate::plan::IN_CAPACITY {
                        // Padding slots are never compared (k < count).
                        let term = constants.get(i).unwrap_or(&constants[0]).clone();
                        self.parameter(Parameter::Term(term));
                    }
                    let count = self.parameter(Parameter::Index(constants.len() as u32));
                    return Ok(Predicate::Membership {
                        variable: v,
                        start,
                        count,
                    });
                }
            }
        }
        match e {
            E::And(a, b) | E::Or(a, b) if has_membership(e) => {
                let a = Box::new(self.filter_predicate(a, input, context, graph)?);
                let b = Box::new(self.filter_predicate(b, input, context, graph)?);
                Ok(if matches!(e, E::And(..)) {
                    Predicate::And(a, b)
                } else {
                    Predicate::Or(a, b)
                })
            }
            _ => self.closed_predicate(e, input, context, graph),
        }
    }
    fn capture(
        &mut self,
        input: NodeId,
        row: u32,
        parent: Option<NodeId>,
    ) -> Result<NodeId, Error> {
        self.plan.check_capture(input, row)?;
        let vars = parent.map_or_else(|| self.schema(input), |p| self.merged_schema(input, p));
        self.closed_push(C::Capture { input, row, parent }, vars)
    }

    // Follow row-preserving or reducing operators without resizing an
    // earlier table that may already have its own capture skeleton.
    fn bound_public_rows(&mut self, id: NodeId) -> Result<u32, Error> {
        let mut node = &self.plan.nodes[id as usize];
        let mut capacity = node.output.capacity;
        loop {
            if let Some(input) = super::row_bound_input(&node.operator) {
                node = &self.plan.nodes[input as usize];
                capacity = capacity.min(node.output.capacity);
            } else {
                // Duplicates and UNDEF each contribute one occurrence.
                let rows = match &node.operator {
                    Operator::Values(rows) => rows.len().max(1) as u32,
                    Operator::Unit | Operator::Closed(C::Unit { .. }) => 1,
                    _ => break,
                };
                capacity = capacity.min(crate::capacity::row_bucket(rows)?);
                break;
            }
        }
        self.plan.nodes[id as usize].output.capacity = capacity;
        Ok(capacity)
    }

    fn capture_rows(&mut self, id: NodeId) -> Result<u32, Error> {
        // A table of pairs already has the room that a test of them needs.
        self.plan.reserve_every_test()?;
        let rows = self.bound_public_rows(id)?;
        // ASK paths can already have a complete private member domain.
        // Install it before unrolling one capture per outer slot.
        if self.private_members {
            self.plan.reserve_members(id);
        } else if !self.plan.member_domains.contains_key(&(id as usize)) {
            return Ok(rows);
        }
        self.plan.apply_member_bounds()?;
        Ok(self.plan.nodes[id as usize].output.capacity)
    }

    // Joining one captured occurrence cannot enlarge the right input.
    fn bound_singleton_merge(
        &mut self,
        capture: NodeId,
        right: NodeId,
        merged: NodeId,
    ) -> Result<(), Error> {
        self.plan.nodes[capture as usize].output.capacity = crate::capacity::row_bucket(1)?;
        self.plan.nodes[merged as usize].output.capacity = self.bound_public_rows(right)?;
        Ok(())
    }

    /// An unrolled OPTIONAL would need one capture per pair of row slots.
    /// Keep the old plans wherever that expansion fits. For a plain BGP,
    /// substitution just restricts matching triples on bound variables.
    /// A compatibility test leaves each unbound variable free to match.
    fn optional_bgp(
        &mut self,
        body: &GraphPattern,
        input: NodeId,
    ) -> Result<Option<NodeId>, Error> {
        let rows = self.plan.capacity.rows_per_table as usize;
        if rows * rows < super::MAX_NODES || !matches!(body, GraphPattern::Bgp { .. }) {
            return Ok(None);
        }
        let Operator::Join(left, right) = self.plan.nodes[input as usize].operator else {
            return Ok(None);
        };
        if !matches!(
            self.plan.nodes[left as usize].operator,
            Operator::Closed(C::Capture { parent: None, .. })
        ) {
            return Ok(None);
        }
        self.bound_singleton_merge(left, right, input)?;
        self.closed_in(body, None, None).map(Some)
    }

    pub(super) fn closed_predicate(
        &mut self,
        e: &Expression,
        input: NodeId,
        context: Option<NodeId>,
        graph: Option<u32>,
    ) -> Result<Predicate, Error> {
        use Expression as E;
        Ok(match e {
            E::Exists(body) => {
                if context.is_none() && graph.is_none() {
                    if self.uncorrelated(body, input) {
                        return Ok(Predicate::SemiJoin(self.closed_in(body, None, None)?));
                    }
                    if let Some(id) = self.optional_bgp(body, input)? {
                        return Ok(Predicate::SemiJoin(id));
                    }
                    if let Some(id) = self.filtered_body(body, input)? {
                        return Ok(Predicate::SemiJoin(id));
                    }
                    // A single triple has at most one match per input quad.
                    // If the full scan fits, compatibility implements substitution
                    // even when some outer rows leave a variable unbound.
                    let bounds = self.plan.bounds;
                    if matches!(body.as_ref(), GraphPattern::Bgp { patterns } if patterns.len() == 1)
                        && bounds.credentials * bounds.quads_per_credential <= bounds.rows_per_table
                    {
                        return Ok(Predicate::SemiJoin(self.closed_in(body, None, None)?));
                    }
                }
                // The predicate array must match the input table. Size that
                // table before duplicating the body for each possible row.
                let mut rights = vec![];
                for row in 0..self.capture_rows(input)? {
                    let capture = self.capture(input, row, context)?;
                    rights.push(self.closed_in(body, Some(capture), graph)?);
                }
                Predicate::Exists(rights)
            }
            E::Not(a) if has_exists(a) || super::closed_arith::has_exact_comparison(a) => {
                Predicate::Not(Box::new(self.closed_predicate(a, input, context, graph)?))
            }
            E::And(a, b) if has_exists(e) || super::closed_arith::has_exact_comparison(e) => {
                Predicate::And(
                    Box::new(self.closed_predicate(a, input, context, graph)?),
                    Box::new(self.closed_predicate(b, input, context, graph)?),
                )
            }
            E::Or(a, b) if has_exists(e) || super::closed_arith::has_exact_comparison(e) => {
                Predicate::Or(
                    Box::new(self.closed_predicate(a, input, context, graph)?),
                    Box::new(self.closed_predicate(b, input, context, graph)?),
                )
            }
            _ if has_exists(e) => {
                return Err(Error::Unsupported("EXISTS in a value expression".into()))
            }
            _ if super::closed_arith::has_exact_comparison(e) => {
                // The public fallback only knows local columns. A read of
                // the outer row anywhere in a remaining tree is not UNDEF.
                if let Some(outer) = context {
                    let mut reads = Vec::new();
                    expression_variables(e, &mut reads);
                    if self
                        .schema(outer)
                        .iter()
                        .any(|&v| reads.contains(&self.plan.variable_names[v as usize]))
                    {
                        return Err(Error::Unsupported(format!("arithmetic expression {e}")));
                    }
                }
                self.arithmetic_predicate(e, input)?
            }
            _ if context.is_none() => Predicate::Expression(self.filter_expression(e, input)?),
            _ => Predicate::Expression(self.expression(e)?),
        })
    }
    // A computed aggregate operand has the same checked value and error
    // semantics as BIND. Only the consumer of a failed binding differs.
    pub(super) fn closed_filter(
        &mut self,
        input: NodeId,
        expr: &Expression,
        context: Option<NodeId>,
        graph: Option<u32>,
    ) -> Result<NodeId, Error> {
        if context.is_none() && !has_exists(expr) {
            if let Some(filtered) = self.computed_filter(input, expr)? {
                return Ok(filtered);
            }
        }
        let output = self.schema(input);
        let (input, expr) = self.predicate_columns(input, context, expr, Consumer::Boolean)?;
        let schema = self.schema(input);
        let hidden = schema != output;
        let filter = if hidden && matches!(expr, Expression::Variable(_)) {
            let predicate = self.expression(&expr)?;
            self.push(Operator::Filter(input, predicate), schema)?
        } else {
            let predicate = self.filter_predicate(&expr, input, context, graph)?;
            self.closed_push(
                C::Filter {
                    input,
                    predicate,
                    context,
                },
                schema,
            )?
        };
        if hidden {
            self.push(Operator::Project(filter), output)
        } else {
            Ok(filter)
        }
    }

    fn left_join(
        &mut self,
        left: NodeId,
        right: NodeId,
        condition: Option<Expr>,
        context: Option<NodeId>,
    ) -> Result<NodeId, Error> {
        self.closed_push(
            C::LeftJoin {
                left,
                right,
                condition,
                context,
            },
            self.merged_schema(left, right),
        )
    }

    fn right_only(&self, e: &Expression, left: NodeId, context: Option<NodeId>) -> bool {
        let mut reads = Vec::new();
        expression_variables(e, &mut reads)
            && [Some(left), context].into_iter().flatten().all(|id| {
                self.schema(id)
                    .iter()
                    .all(|&v| !reads.contains(&self.plan.variable_names[v as usize]))
            })
    }

    /// Every group beneath EXISTS starts from the outer solution. Its terms are
    /// not columns of the operands, so the domains overlap wherever that
    /// solution binds a variable. Likewise a GRAPH name that both operands bind.
    /// Overlapping domains leave the rows without a compatible one.
    fn minus(
        &mut self,
        left: NodeId,
        right: NodeId,
        mut context: Option<NodeId>,
    ) -> Result<NodeId, Error> {
        let schema = self.schema(left);
        let other = self.schema(right);
        let mut overlap = false;
        let mut undecided = false;
        while let Some(outer) = context {
            let (shared, certain) = match &self.plan.nodes[outer as usize].operator {
                Operator::Closed(C::GraphSeed {
                    context: parent,
                    selector,
                    ..
                }) => {
                    context = Some(*parent);
                    let Slot::Variable(name) = selector else {
                        continue;
                    };
                    (
                        schema.contains(name) && other.contains(name),
                        self.certain(left, true).contains(name)
                            && self.certain(right, true).contains(name),
                    )
                }
                _ => {
                    context = None;
                    (
                        !self.schema(outer).is_empty(),
                        !self.certain(outer, true).is_empty(),
                    )
                }
            };
            overlap |= shared && certain;
            undecided |= shared;
        }
        if overlap {
            let predicate = Predicate::Not(Box::new(Predicate::SemiJoin(right)));
            let filter = C::Filter {
                input: left,
                predicate,
                context: None,
            };
            return self.closed_push(filter, schema);
        }
        if undecided {
            return Err(Error::Unsupported(
                "MINUS beside an outer solution that can be empty".into(),
            ));
        }
        self.closed_push(C::Minus { left, right }, schema)
    }

    fn union_branch(&mut self, previous: Option<NodeId>, right: NodeId) -> Result<NodeId, Error> {
        let Some(left) = previous else {
            return Ok(right);
        };
        self.closed_push(C::Union { left, right }, self.merged_schema(left, right))
    }

    /// The merges that pass, and the left rows without one. All merges are in
    /// one table, so this needs left rows that the merges can name.
    fn optional_pairs(
        &mut self,
        left: NodeId,
        right: NodeId,
        expr: &Expression,
        context: Option<NodeId>,
        graph: Option<u32>,
    ) -> Result<Option<NodeId>, Error> {
        if self.public_rows(left) {
            return Ok(None);
        }
        let Some(keys) = self.deciding(left, &self.schema(right), expr) else {
            return Ok(None);
        };
        let merged = self.join(left, right)?;
        self.plan.reserve_pairs(merged)?;
        let passing = self.closed_filter(merged, expr, context, graph)?;
        // Every merge that passes is a row of the result.
        self.plan.reserve_tested(merged, false)?;
        let found = self.passing_keys(passing, keys)?;
        let predicate = Predicate::Not(Box::new(Predicate::SemiJoin(found)));
        let filter = C::Filter {
            input: left,
            predicate,
            context: None,
        };
        let alone = self.closed_push(filter, self.schema(left))?;
        self.union_branch(Some(passing), alone).map(Some)
    }

    /// Filter compatible merges per left occurrence. Rejoining a surviving
    /// extension to its own singleton is the identity, and an empty selection
    /// produces exactly that singleton. A padded capture contributes nothing.
    fn optional_filter(
        &mut self,
        left: NodeId,
        right: NodeId,
        expr: &Expression,
        context: Option<NodeId>,
        graph: Option<u32>,
    ) -> Result<NodeId, Error> {
        // A condition that reads only left bindings can be checked once
        // per left row. A right binding could fill an unbound left column,
        // so evaluate shared reads on the actual compatible merge below.
        let mut reads = Vec::new();
        if expression_variables(expr, &mut reads)
            && (super::scalar::needs_merge(expr)
                || self.undecided_condition(expr, left, right, context))
            && reads.iter().all(|name| {
                self.schema(right)
                    .iter()
                    .all(|&v| self.plan.variable_names[v as usize] != *name)
            })
        {
            let (prepared, condition) =
                self.prepare_columns(left, context, expr, Site::Merge, Consumer::Boolean)?;
            if matches!(condition, Expression::Variable(_)) {
                let flag = self.expression(&condition)?;
                let joined = self.left_join(prepared, right, Some(flag), context)?;
                return self.push(Operator::Project(joined), self.merged_schema(left, right));
            }
        }
        if let Some(joined) = self.optional_pairs(left, right, expr, context, graph)? {
            return Ok(joined);
        }
        let mut slots = match &self.plan.nodes[left as usize].operator {
            Operator::Unit | Operator::Closed(C::Unit { .. }) => 1,
            Operator::Values(rows) if rows.len() <= 1 => 1,
            _ if self.private_members => self.capture_rows(left)?,
            _ => self.plan.nodes[left as usize].output.capacity,
        };
        // One captured occurrence and at most one public VALUES row
        // have at most one compatible merge. A fallback replaces a
        // failed merge. Keep the normal buckets for EXISTS captures.
        let singleton = !has_exists(expr)
            && matches!(&self.plan.nodes[right as usize].operator, Operator::Values(rows) if rows.len() <= 1);
        // Bound the left side before expanding a large square or a
        // singleton merge. A preceding FILTER cannot add occurrences to
        // its VALUES input. Private member bounds were installed above.
        let compact = (slots as usize).pow(2) >= super::MAX_NODES;
        if compact || (singleton && slots > 1 && !self.private_members) {
            slots = self.bound_public_rows(left)?;
        }
        let mut output = None;
        for row in 0..slots {
            let one = if slots == 1 {
                left
            } else {
                self.capture(left, row, None)?
            };
            let merged = self.join(one, right)?;
            if compact {
                self.bound_singleton_merge(one, right, merged)?;
            }
            if compact || singleton {
                if singleton {
                    self.plan.nodes[merged as usize].output.capacity = 1;
                }
                self.optional_rows
                    .insert(merged, self.plan.nodes[merged as usize].output.capacity);
            }
            let passing = self.closed_filter(merged, expr, context, graph)?;
            let branch = self.left_join(one, passing, None, None)?;
            // Filtering and singleton fallback cannot exceed the merge
            // bucket. Only the union needs room for all occurrences.
            let capacity = self.plan.nodes[merged as usize].output.capacity;
            self.plan.nodes[passing as usize].output.capacity = capacity;
            self.plan.nodes[branch as usize].output.capacity = capacity;
            if compact {
                self.optional_rows.insert(branch, capacity);
            }
            output = Some(self.union_branch(output, branch)?);
        }
        Ok(output.expect("positive row capacity"))
    }

    pub(super) fn closed_pattern(
        &mut self,
        pattern: &GraphPattern,
        context: Option<NodeId>,
    ) -> Result<NodeId, Error> {
        self.closed_in(pattern, context, None)
    }
    pub(super) fn closed_in(
        &mut self,
        pattern: &GraphPattern,
        context: Option<NodeId>,
        graph: Option<u32>,
    ) -> Result<NodeId, Error> {
        use GraphPattern as G;
        if context.is_none() && graph.is_none() {
            if let Some(ordered) = self.ordered(pattern, false)? {
                return Ok(ordered);
            }
        }
        match pattern {
            G::Path {
                subject,
                path,
                object,
            } => self.path_pattern(
                subject,
                path,
                object,
                context.map(|node| (node, graph)),
                false,
            ),
            G::Group { .. } if context.is_some() => Err(Error::Unsupported(
                "correlated GROUP BY / aggregate substitution".into(),
            )),
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                let input = self.member_input(|b| b.closed_in(inner, context, graph))?;
                use super::scalar::AggregateEvaluation;
                let public = graph.is_none()
                    && matches!(
                        self.plan.nodes[input as usize].operator,
                        Operator::Values(_)
                    );
                let lexical = match self.aggregate_evaluation(pattern, public)? {
                    AggregateEvaluation::Folded(output) => return Ok(output),
                    AggregateEvaluation::Lexical => true,
                    AggregateEvaluation::Keys => false,
                };
                self.closed_group(input, variables, aggregates, lexical)
            }
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                // Both operands read the same outer solution before joining.
                let a = self.closed_in(left, context, graph)?;
                let b = self.closed_in(right, context, graph)?;
                if let Some(e) = expression {
                    // An empty group adds no bindings. Evaluate the lifted
                    // condition on the captured right table once, retaining
                    // the left join for the empty fallback.
                    if !has_exists(e)
                        && matches!(
                            self.plan.nodes[a as usize].operator,
                            Operator::Closed(C::Unit { .. })
                        )
                    {
                        self.bound_public_rows(a)?;
                        self.bound_public_rows(b)?;
                        let passing = self.closed_filter(b, e, context, graph)?;
                        return self.left_join(a, passing, None, context);
                    }
                    let merge = has_exists(e)
                        || super::scalar::needs_merge(e)
                        || super::closed_arith::has_arithmetic(e)
                        || self.undecided_condition(e, a, b, context);
                    // Only the right side can bind these variables. Test
                    // each right row once instead of once per left row.
                    if merge && !has_exists(e) && self.right_only(e, a, context) {
                        self.bound_public_rows(a)?;
                        self.bound_public_rows(b)?;
                        let passing = self.closed_filter(b, e, context, graph)?;
                        return self.left_join(a, passing, None, context);
                    }
                    if merge {
                        return self.optional_filter(a, b, e, context, graph);
                    }
                }
                // The OPTIONAL condition is evaluated for each pair of slots.
                self.bound_public_rows(a)?;
                self.bound_public_rows(b)?;
                let condition = expression
                    .as_ref()
                    .map(|e| self.expression(e))
                    .transpose()?;
                self.left_join(a, b, condition, context)
            }
            G::Minus { left, right } => {
                let a = self.closed_in(left, context, graph)?;
                let b = self.closed_in(right, context, graph)?;
                self.minus(a, b, context)
            }
            G::Union { left, right } => {
                let a = self.closed_in(left, context, graph)?;
                let b = self.closed_in(right, context, graph)?;
                self.union_branch(Some(a), b)
            }
            G::Extend {
                inner,
                variable,
                expression,
            } => {
                let input = self.closed_in(inner, context, graph)?;
                let var = self.variable(variable.as_str());
                if self.schema(input).contains(&var) {
                    return Err(Error::Unsupported("BIND target already in scope".into()));
                }
                if context.is_some_and(|c| self.schema(c).contains(&var)) {
                    return Err(Error::Unsupported(
                        "EXISTS substitution into BIND target".into(),
                    ));
                }
                if context.is_none() {
                    if let Some(expr) = self.private_predicate(expression, input) {
                        return self.bind_column(input, var, expr);
                    }
                }
                if context.is_none()
                    && super::scalar::computed(expression)
                    && !has_exists(expression)
                {
                    return self.compute(input, var, expression);
                }
                let mut vars = self.schema(input);
                vars.push(var);
                vars.sort_unstable();
                vars.dedup();
                // Classify after lowering. A folded unary sign is a term,
                // and a failed conversion is a missing slot, even in BIND.
                let (input, prepared) = if matches!(expression, Expression::Variable(_)) {
                    (input, expression.clone())
                } else if context.is_some()
                    && (numeric_result(expression)
                        || matches!(expression, Expression::If(..) | Expression::Coalesce(..)))
                {
                    // Without variables the value is a constant of the plan.
                    if let Some(Expr::Term(value)) = self.constant_scalar(expression)? {
                        return self.closed_push(
                            C::Extend {
                                input,
                                variable: var,
                                value,
                                context,
                            },
                            vars,
                        );
                    }
                    if numeric_result(expression) {
                        return Err(Error::Unsupported(format!(
                            "arithmetic expression {expression}"
                        )));
                    }
                    self.predicate_columns(input, context, expression, Consumer::Term)?
                } else {
                    self.predicate_columns(input, context, expression, Consumer::Term)?
                };
                let mut predicate = match &prepared {
                    // An alias copies the term, including numeric values for
                    // which the comparison key cannot represent an EBV.
                    Expression::Variable(_) | Expression::Literal(_) | Expression::NamedNode(_) => {
                        Predicate::Expression(self.expression(&prepared)?)
                    }
                    _ => self.closed_predicate(&prepared, input, context, graph)?,
                };
                if let Predicate::Expression(Expr::Term(value)) = predicate {
                    return self.closed_push(
                        C::Extend {
                            input,
                            variable: var,
                            value,
                            context,
                        },
                        vars,
                    );
                }
                // BindBoolean stores an effective Boolean value. Any other
                // value would be replaced by it.
                if !boolean_predicate(&predicate, &self.plan) {
                    return Err(Error::Unsupported(format!(
                        "captured BIND of a value {expression}"
                    )));
                }
                if super::closed_arith::has_arithmetic(expression) {
                    crate::disclosure::fold_closed(&mut predicate, &mut self.plan);
                }
                self.closed_push(
                    C::BindBoolean {
                        input,
                        variable: var,
                        predicate,
                        context,
                    },
                    vars,
                )
            }
            G::Filter { inner, expr } => {
                let input = self.closed_in(inner, context, graph)?;
                self.closed_filter(input, expr, context, graph)
            }
            G::Project { inner, variables } => {
                // Apply the capture while evaluating the child, including
                // reads of variables omitted from the subquery projection.
                let input = self.closed_in(inner, context, graph)?;
                let vars = variables
                    .iter()
                    .map(|v| self.variable(v.as_str()))
                    .collect();
                self.push(Operator::Project(input), vars)
            }
            G::Graph { name, inner } if super::closed_graph::supported(inner, name) => {
                let selector = self.named_slot(name);
                self.closed_graph_body(inner, context, &selector)
            }
            G::Graph { name, inner } => {
                let selector = self.named_slot(name);
                let context = match context {
                    Some(c) => c,
                    None => {
                        let unit = self.push(Operator::Unit, vec![])?;
                        self.capture(unit, 0, None)?
                    }
                };
                let mut output = None;
                // The final slot represents the reserved issuer graph.
                for credential in 0..=self.plan.capacity.credentials {
                    let name = credential;
                    let seed = self.closed_push(
                        C::GraphSeed {
                            context,
                            credential,
                            name,
                            selector: selector.clone(),
                        },
                        self.schema(context),
                    )?;
                    let input = self.closed_in(inner, Some(seed), Some(credential))?;
                    let mut vars = self.schema(input);
                    if let Slot::Variable(v) = selector {
                        vars.push(v);
                        vars.sort_unstable();
                        vars.dedup();
                    }
                    let branch = self.closed_push(
                        C::Graph {
                            input,
                            context: seed,
                            name,
                            selector: selector.clone(),
                        },
                        vars,
                    )?;
                    output = Some(self.union_branch(output, branch)?);
                }
                Ok(output.expect("credential capacity"))
            }
            G::Bgp { patterns } if context.is_some() => {
                let c = context.expect("substitution context");
                let mut input = None;
                for p in patterns {
                    let slots = [
                        self.slot(&p.subject)?,
                        self.named_slot(&p.predicate),
                        self.slot(&p.object)?,
                    ];
                    let mut vars: Vec<_> = slots
                        .iter()
                        .filter_map(|s| {
                            if let Slot::Variable(v) = s {
                                Some(*v)
                            } else {
                                None
                            }
                        })
                        .collect();
                    vars.sort_unstable();
                    vars.dedup();
                    let scan = self.closed_push(
                        C::Scan {
                            pattern: slots,
                            context: c,
                            credential: graph,
                        },
                        vars,
                    )?;
                    input = Some(match input {
                        None => scan,
                        Some(a) => self.join(a, scan)?,
                    });
                }
                match input {
                    Some(id) => Ok(id),
                    None => self.closed_push(C::Unit { context: c }, vec![]),
                }
            }
            G::Join { .. } => self.closed_join(pattern, context, graph),
            G::Distinct { inner } if context.is_some() => {
                let a = self.closed_in(inner, context, graph)?;
                self.push(Operator::Distinct(a), self.schema(a))
            }
            G::Values { .. } if context.is_some() => {
                let input = self.pattern(pattern, true)?;
                self.closed_push(
                    C::Substitute {
                        input,
                        context: context.expect("substitution"),
                    },
                    self.schema(input),
                )
            }
            G::Slice {
                inner,
                start,
                length,
            } if context.is_some() => {
                let input = self.closed_in(inner, context, graph)?;
                let index =
                    |n: usize| u32::try_from(n).map_err(|_| Error::Capacity("slice index".into()));
                let offset = self.parameter(Parameter::Index(index(*start)?));
                let limit = length
                    .map(|n| index(n).map(|n| self.parameter(Parameter::Index(n))))
                    .transpose()?;
                self.push(
                    Operator::Slice {
                        input,
                        offset,
                        limit,
                    },
                    self.schema(input),
                )
            }
            G::OrderBy { .. } => Err(Error::Unsupported("ORDER BY".into())),
            _ => self.pattern(pattern, true),
        }
    }
}
/// Triple patterns, joins, GRAPH blocks and FILTERs over pattern-bound variables.
fn uncorrelated_shape(p: &GraphPattern, bound: &mut Vec<String>) -> bool {
    use spargebra::term::{NamedNodePattern as N, TermPattern as T};
    use GraphPattern as G;
    let term = |t: &T, bound: &mut Vec<String>| match t {
        T::Variable(v) => {
            bound.push(v.as_str().into());
            true
        }
        T::NamedNode(_) | T::Literal(_) => true,
        _ => false,
    };
    match p {
        G::Bgp { patterns } => patterns.iter().all(|t| {
            if let N::Variable(v) = &t.predicate {
                bound.push(v.as_str().into());
            }
            term(&t.subject, bound) && term(&t.object, bound)
        }),
        G::Join { left, right } => {
            uncorrelated_shape(left, bound) && uncorrelated_shape(right, bound)
        }
        G::Graph { name, inner } => {
            if !uncorrelated_shape(inner, bound) {
                return false;
            }
            if let N::Variable(v) = name {
                bound.push(v.as_str().into());
            }
            true
        }
        G::Filter { expr, inner } => {
            let mut local = vec![];
            let mut used = vec![];
            let independent = uncorrelated_shape(inner, &mut local)
                && expression_variables(expr, &mut used)
                && used.iter().all(|v| local.contains(v));
            bound.extend(local);
            independent
        }
        _ => false,
    }
}
/// Collect direct variable reads. Return false for expressions requiring broader scope.
pub(super) fn expression_variables(e: &Expression, out: &mut Vec<String>) -> bool {
    visit_variables(&mut e.clone(), &mut |v| out.push(v.as_str().into()))
}

pub(super) fn visit_variables(
    e: &mut Expression,
    visit: &mut impl FnMut(&mut spargebra::term::Variable),
) -> bool {
    use Expression as E;
    let mut local = true;
    visit_leaves(e, &mut |leaf| match leaf {
        E::Variable(v) => visit(v),
        E::Bound(v) => {
            visit(v);
            local = false;
        }
        E::Exists(_) => local = false,
        _ => (),
    });
    local
}

/// Visit each variable, constant, BOUND and EXISTS of the expression.
pub(super) fn visit_leaves(e: &mut Expression, visit: &mut impl FnMut(&mut Expression)) {
    use Expression as E;
    match e {
        E::Variable(_) | E::Bound(_) | E::Exists(_) | E::NamedNode(_) | E::Literal(_) => visit(e),
        E::Or(a, b)
        | E::And(a, b)
        | E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => {
            visit_leaves(a, visit);
            visit_leaves(b, visit);
        }
        E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => visit_leaves(a, visit),
        E::In(a, list) => {
            visit_leaves(a, visit);
            list.iter_mut().for_each(|b| visit_leaves(b, visit));
        }
        E::If(a, b, c) => {
            visit_leaves(a, visit);
            visit_leaves(b, visit);
            visit_leaves(c, visit);
        }
        E::Coalesce(args) | E::FunctionCall(_, args) => {
            args.iter_mut().for_each(|a| visit_leaves(a, visit));
        }
    }
}
fn has_membership(e: &Expression) -> bool {
    match e {
        Expression::And(a, b) | Expression::Or(a, b) => has_membership(a) || has_membership(b),
        _ => membership(e).is_some(),
    }
}
/// `?v = c`, `c = ?v` or `?v IN (c...)` where every `c` is an IRI or a simple
/// literal, so `=` is true exactly when the terms are the same.
fn membership(e: &Expression) -> Option<(&str, Vec<oxrdf::Term>)> {
    use Expression as E;
    let constant = |e: &Expression| match e {
        E::NamedNode(n) => Some(oxrdf::Term::from(n.clone())),
        E::Literal(l) if l.language().is_none() && l.datatype() == oxrdf::vocab::xsd::STRING => {
            Some(oxrdf::Term::from(l.clone()))
        }
        _ => None,
    };
    match e {
        E::Equal(a, b) => match (&**a, &**b) {
            (E::Variable(v), c) | (c, E::Variable(v)) => Some((v.as_str(), vec![constant(c)?])),
            _ => None,
        },
        E::In(a, cs) if !cs.is_empty() => match &**a {
            E::Variable(v) => Some((v.as_str(), cs.iter().map(constant).collect::<Option<_>>()?)),
            _ => None,
        },
        _ => None,
    }
}
