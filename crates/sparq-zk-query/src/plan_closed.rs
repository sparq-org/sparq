//! Closed-world algebra extension. Tags in this module are independent of core tags.

use crate::plan::{Expr, NodeId, ParameterId, Slot, Var};

/// Boolean expressions containing correlated existence tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Predicate {
    Expression(Expr),
    Arithmetic(crate::closed_arith::Comparison),
    Exists(Vec<NodeId>),
    /// Uncorrelated EXISTS: the body is evaluated once and a row passes when
    /// some body row is compatible with it on their shared variables.
    SemiJoin(NodeId),
    /// FILTER-only identity membership: the variable is bound and the same term
    /// as one of `count` IRI or simple-literal constants. Like an IN list, the
    /// constants fill `IN_CAPACITY` public slots from `start`, so the plan shape
    /// does not depend on the list.
    Membership {
        variable: Var,
        start: crate::plan::ParameterId,
        count: crate::plan::ParameterId,
    },
    Not(Box<Predicate>),
    And(Box<Predicate>, Box<Predicate>),
    Or(Box<Predicate>, Box<Predicate>),
}

/// An aggregate reads a variable or a checked expression result column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupAggregate {
    pub variable: Var,
    pub kind: crate::interp_closed_group::AggregateKind,
    pub operand: Option<Var>,
    pub distinct: bool,
    /// An absent computed value signals expression failure. Absent
    /// variable bindings are skipped without an error.
    pub evaluated: bool,
}

impl GroupAggregate {
    pub(crate) fn needs_error_mask(aggregates: &[Self]) -> bool {
        aggregates.iter().any(|a| a.evaluated)
    }
}

/// Set-valued property path repetition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathQuantifier {
    OneOrMore,
    ZeroOrMore,
    ZeroOrOne,
}

/// New closed operators extend this enum without changing core dispatch again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClosedOperator {
    /// Exact bag join with a private inverse map over canonical output rows.
    Join {
        left: NodeId,
        right: NodeId,
    },
    /// Complete directed relation over a bounded table of single-step pairs.
    PathReach {
        edges: NodeId,
        seed: Option<ParameterId>,
        /// A sequence prefix table and its midpoint column. Restricts
        /// variable origins without treating them as fixed RDF terms.
        origins: Option<(NodeId, u32)>,
        quantifier: PathQuantifier,
        /// Named graph seed table and graph slot, including the reserved issuer slot.
        /// The default graph uses `None`.
        scope: Option<(NodeId, u32)>,
    },
    PathMatch {
        input: NodeId,
        ends: [Slot; 2],
    },
    PathNegated {
        ends: [Slot; 2],
        excluded: Vec<ParameterId>,
        scope: Option<(NodeId, u32)>,
    },
    CredentialProfile {
        lexical_capacity: u32,
        literal_capacity: u32,
        literal_types: u8,
        issuers: Vec<(u32, u32)>,
    },
    GraphScan {
        pattern: [Slot; 3],
        selector: Slot,
        context: Option<NodeId>,
    },
    DatasetScan {
        pattern: [Slot; 3],
    },
    Group {
        input: NodeId,
        keys: Vec<Var>,
        aggregates: Vec<GroupAggregate>,
    },
    LeftJoin {
        left: NodeId,
        right: NodeId,
        condition: Option<Expr>,
        context: Option<NodeId>,
    },
    Minus {
        left: NodeId,
        right: NodeId,
    },
    Union {
        left: NodeId,
        right: NodeId,
    },
    Extend {
        input: NodeId,
        variable: Var,
        value: Slot,
        context: Option<NodeId>,
    },
    BindBoolean {
        input: NodeId,
        variable: Var,
        predicate: Predicate,
        context: Option<NodeId>,
    },
    Substitute {
        input: NodeId,
        context: NodeId,
    },
    Filter {
        input: NodeId,
        predicate: Predicate,
        context: Option<NodeId>,
    },
    /// One constrained outer row, overlaid on any enclosing substitution.
    Capture {
        input: NodeId,
        row: u32,
        parent: Option<NodeId>,
    },
    /// A substituted BGP scan. Bound captures constrain terms but do not bind columns.
    Scan {
        pattern: [Slot; 3],
        context: NodeId,
        credential: Option<u32>,
    },
    GraphSeed {
        context: NodeId,
        credential: u32,
        name: u32,
        selector: Slot,
    },
    Graph {
        input: NodeId,
        context: NodeId,
        name: u32,
        selector: Slot,
    },
    Unit {
        context: NodeId,
    },
}

impl ClosedOperator {
    pub fn inputs(&self) -> Vec<NodeId> {
        match self {
            Self::GraphScan { context, .. } => context.iter().copied().collect(),
            Self::CredentialProfile { .. } | Self::DatasetScan { .. } => vec![],
            Self::PathReach {
                edges,
                origins,
                scope,
                ..
            } => {
                let mut ids = vec![*edges];
                ids.extend(origins.map(|(input, _)| input));
                ids.extend(scope.map(|(context, _)| context));
                ids
            }
            Self::Group { input, .. } | Self::PathMatch { input, .. } => vec![*input],
            Self::PathNegated { scope, .. } => scope.iter().map(|(context, _)| *context).collect(),
            Self::LeftJoin {
                left,
                right,
                context,
                ..
            } => {
                let mut ids = vec![*left, *right];
                ids.extend(context);
                ids
            }
            Self::Join { left, right }
            | Self::Minus { left, right }
            | Self::Union { left, right } => vec![*left, *right],
            Self::Extend { input, context, .. } => {
                let mut ids = vec![*input];
                ids.extend(context);
                ids
            }
            Self::Substitute { input, context } => vec![*input, *context],
            Self::BindBoolean {
                input,
                predicate,
                context,
                ..
            }
            | Self::Filter {
                input,
                predicate,
                context,
            } => {
                let mut ids = vec![*input];
                ids.extend(context);
                predicate.inputs(&mut ids);
                ids
            }
            Self::Capture { input, parent, .. } => {
                let mut ids = vec![*input];
                ids.extend(parent);
                ids
            }
            Self::Scan { context, .. }
            | Self::Unit { context }
            | Self::GraphSeed { context, .. } => vec![*context],
            Self::Graph { input, context, .. } => vec![*input, *context],
        }
    }

    /// A tagged, length-prefixed encoding; constants remain public parameter slots, and an
    /// expression occurrence also encodes the constant's class (see `Plan::canonical_bytes`).
    pub(crate) fn canonical_bytes(&self, parameters: &[crate::plan::Parameter]) -> Vec<u8> {
        let mut w = Writer(vec![], parameters);
        match self {
            Self::Join { left, right } => {
                w.byte(16);
                w.id(*left);
                w.id(*right);
            }
            Self::PathReach {
                edges,
                seed,
                origins,
                quantifier,
                scope,
            } => {
                if let Some((input, column)) = origins {
                    w.byte(20);
                    w.id(*input);
                    w.id(*column);
                } else {
                    w.byte(17);
                }
                w.id(*edges);
                w.optional(*seed);
                w.byte(match quantifier {
                    PathQuantifier::OneOrMore => 0,
                    PathQuantifier::ZeroOrMore => 1,
                    PathQuantifier::ZeroOrOne => 2,
                });
                w.graph_scope(*scope);
            }
            Self::PathMatch { input, ends } => {
                w.byte(18);
                w.id(*input);
                for end in ends {
                    w.slot(end);
                }
            }
            Self::PathNegated {
                ends,
                excluded,
                scope,
            } => {
                w.byte(19);
                for end in ends {
                    w.slot(end);
                }
                w.id(excluded.len() as u32);
                for p in excluded {
                    w.id(*p);
                }
                w.graph_scope(*scope);
            }
            Self::CredentialProfile {
                lexical_capacity,
                literal_capacity,
                literal_types,
                issuers,
            } => {
                w.byte(14);
                w.id(*lexical_capacity);
                w.id(*literal_capacity);
                w.byte(*literal_types);
                w.id(issuers.len() as u32);
                for (a, b) in issuers {
                    w.id(*a);
                    w.id(*b);
                }
            }
            Self::GraphScan {
                pattern,
                selector,
                context,
            } => {
                w.byte(13);
                w.optional(*context);
                w.slot(selector);
                for s in pattern {
                    w.slot(s);
                }
            }
            Self::DatasetScan { pattern } => {
                w.byte(12);
                for s in pattern {
                    w.slot(s);
                }
            }
            Self::Group {
                input,
                keys,
                aggregates,
            } => {
                let evaluated = GroupAggregate::needs_error_mask(aggregates);
                w.byte(if evaluated { 21 } else { 11 });
                w.id(*input);
                w.id(keys.len() as u32);
                for key in keys {
                    w.id(*key);
                }
                w.id(aggregates.len() as u32);
                for a in aggregates {
                    w.id(a.variable);
                    w.byte(a.kind as u8);
                    w.optional(a.operand);
                    w.byte(u8::from(a.distinct));
                    if evaluated {
                        w.byte(u8::from(a.evaluated));
                    }
                }
            }
            Self::LeftJoin {
                left,
                right,
                condition,
                context,
            } => {
                w.byte(0);
                w.id(*left);
                w.id(*right);
                w.optional(*context);
                w.byte(u8::from(condition.is_some()));
                if let Some(e) = condition {
                    w.expr(e);
                }
            }
            Self::Minus { left, right } => {
                w.byte(1);
                w.id(*left);
                w.id(*right);
            }
            Self::Union { left, right } => {
                w.byte(2);
                w.id(*left);
                w.id(*right);
            }
            Self::Extend {
                input,
                variable,
                value,
                context,
            } => {
                w.byte(3);
                w.id(*input);
                w.id(*variable);
                w.slot(value);
                w.optional(*context);
            }
            Self::BindBoolean {
                input,
                variable,
                predicate,
                context,
            } => {
                w.byte(15);
                w.id(*input);
                w.id(*variable);
                w.optional(*context);
                w.predicate(predicate, context.is_some(), false);
            }
            Self::Substitute { input, context } => {
                w.byte(10);
                w.id(*input);
                w.id(*context);
            }
            Self::Filter {
                input,
                predicate,
                context,
            } => {
                w.byte(4);
                w.id(*input);
                w.optional(*context);
                w.predicate(predicate, context.is_some(), false);
            }
            Self::Capture { input, row, parent } => {
                w.byte(5);
                w.id(*input);
                w.id(*row);
                w.optional(*parent);
            }
            Self::Scan {
                pattern,
                context,
                credential,
            } => {
                w.byte(6);
                w.id(*context);
                w.optional(*credential);
                for s in pattern {
                    w.slot(s);
                }
            }
            Self::GraphSeed {
                context,
                credential,
                name,
                selector,
            } => {
                w.byte(8);
                w.id(*context);
                w.id(*credential);
                w.id(*name);
                w.slot(selector);
            }
            Self::Graph {
                input,
                context,
                name,
                selector,
            } => {
                w.byte(9);
                w.id(*input);
                w.id(*context);
                w.id(*name);
                w.slot(selector);
            }
            Self::Unit { context } => {
                w.byte(7);
                w.id(*context);
            }
        }
        w.0
    }
}
impl Predicate {
    /// Include identity-only operands. Reads of other tables are tracked by inputs().
    pub(crate) fn visit_variables(&self, visit: &mut impl FnMut(Var)) {
        match self {
            Self::Expression(e) => e.visit_variables(visit),
            Self::Arithmetic(e) => {
                e.left.visit_variables(visit);
                e.right.visit_variables(visit);
            }
            Self::Membership { variable, .. } => visit(*variable),
            Self::Not(a) => a.visit_variables(visit),
            Self::And(a, b) | Self::Or(a, b) => {
                a.visit_variables(visit);
                b.visit_variables(visit);
            }
            Self::Exists(_) | Self::SemiJoin(_) => (),
        }
    }

    pub(crate) fn inputs(&self, ids: &mut Vec<NodeId>) {
        match self {
            Self::Expression(_) | Self::Arithmetic(_) | Self::Membership { .. } => (),
            Self::Exists(rights) => ids.extend(rights),
            Self::SemiJoin(right) => ids.push(*right),
            Self::Not(a) => a.inputs(ids),
            Self::And(a, b) | Self::Or(a, b) => {
                a.inputs(ids);
                b.inputs(ids);
            }
        }
    }
}
struct Writer<'a>(Vec<u8>, &'a [crate::plan::Parameter]);
impl Writer<'_> {
    fn byte(&mut self, n: u8) {
        self.0.push(n);
    }
    fn id(&mut self, n: u32) {
        self.0.extend(n.to_le_bytes());
    }
    fn optional(&mut self, n: Option<u32>) {
        self.byte(u8::from(n.is_some()));
        if let Some(n) = n {
            self.id(n);
        }
    }
    fn graph_scope(&mut self, scope: Option<(NodeId, u32)>) {
        self.optional(scope.map(|(context, _)| context));
        if let Some((_, credential)) = scope {
            self.id(credential);
        }
    }
    fn slot(&mut self, s: &Slot) {
        match s {
            Slot::Variable(v) => {
                self.byte(0);
                self.id(*v);
            }
            Slot::Parameter(p) => {
                self.byte(1);
                self.id(*p);
            }
        }
    }
    fn expr(&mut self, e: &Expr) {
        use crate::plan::Compare;
        match e {
            Expr::Term(s) => {
                self.byte(0);
                self.slot(s);
                if let Slot::Parameter(p) = s {
                    self.byte(crate::plan::class_byte(self.1, *p));
                }
            }
            Expr::Compare(op, a, b) => {
                self.byte(1);
                self.byte(match op {
                    Compare::Equal => 0,
                    Compare::Less => 1,
                    Compare::LessOrEqual => 2,
                    Compare::Greater => 3,
                    Compare::GreaterOrEqual => 4,
                });
                self.expr(a);
                self.expr(b);
            }
            Expr::And(a, b) | Expr::Or(a, b) => {
                self.byte(if matches!(e, Expr::And(..)) { 2 } else { 3 });
                self.expr(a);
                self.expr(b);
            }
            Expr::Not(a) => {
                self.byte(4);
                self.expr(a);
            }
            Expr::InList {
                value,
                start,
                count,
            } => {
                self.byte(6);
                self.expr(value);
                self.id(*start);
                self.id(*count);
            }
            Expr::In(a, bs) => {
                self.byte(5);
                self.expr(a);
                self.id(bs.len() as u32);
                for b in bs {
                    self.expr(b);
                }
            }
        }
    }
    fn predicate(&mut self, p: &Predicate, with_context: bool, combined: bool) {
        match p {
            Predicate::Arithmetic(e) => {
                // Arithmetic in a Boolean tree contributes a full column read profile.
                // Standalone arithmetic already used that profile.
                self.byte(match (with_context, combined) {
                    (false, false) => 5,
                    (true, false) => 8,
                    (false, true) => 10,
                    (true, true) => 11,
                });
                self.0.extend(e.canonical_bytes());
            }
            Predicate::Expression(e) => {
                // Contextual predicates evaluate a row-aligned overlay of checked tables.
                self.byte(if with_context { 9 } else { 0 });
                self.expr(e);
            }
            Predicate::Exists(ids) => {
                self.byte(1);
                self.id(ids.len() as u32);
                for id in ids {
                    self.id(*id);
                }
            }
            Predicate::SemiJoin(right) => {
                self.byte(6);
                self.id(*right);
            }
            Predicate::Membership {
                variable,
                start,
                count,
            } => {
                self.byte(7);
                self.id(*variable);
                self.id(*start);
                self.id(*count);
                self.id(crate::plan::IN_CAPACITY as u32);
            }
            Predicate::Not(a) => {
                self.byte(2);
                self.predicate(a, with_context, combined);
            }
            Predicate::And(a, b) | Predicate::Or(a, b) => {
                self.byte(if matches!(p, Predicate::And(..)) {
                    3
                } else {
                    4
                });
                self.predicate(a, with_context, true);
                self.predicate(b, with_context, true);
            }
        }
    }
}

/// Use `body` for tables in EXISTS and NOT EXISTS bodies and `outer` elsewhere.
/// A larger limit preserves the compiled bucket of a capture input. A smaller
/// limit that would invalidate the captures is rejected by [`with_row_bounds`].
/// Pass the result to [`with_row_bounds`] with `max(outer, body)` as the ceiling.
pub fn exists_row_bounds(plan: &crate::plan::Plan, outer: u32, body: u32) -> Vec<u32> {
    use crate::plan::Operator;

    let mut rows = vec![outer; plan.nodes.len()];
    let mut stack = vec![];
    for node in &plan.nodes {
        if let Operator::Closed(
            ClosedOperator::Filter { predicate, .. }
            | ClosedOperator::BindBoolean { predicate, .. },
        ) = &node.operator
        {
            predicate.inputs(&mut stack);
        }
    }
    while let Some(id) = stack.pop() {
        let id = id as usize;
        if rows[id] == body {
            continue;
        }
        rows[id] = body;
        // A captured outer row belongs to the outer side.
        if !matches!(
            plan.nodes[id].operator,
            Operator::Closed(ClosedOperator::Capture { .. })
        ) {
            stack.extend(plan.nodes[id].operator.inputs());
        }
    }
    // Resolve both limits first. A nested capture can read a body table,
    // and widening its input would require another branch for each new slot.
    for node in &plan.nodes {
        if let Operator::Closed(ClosedOperator::Capture { input, .. }) = node.operator {
            let input = input as usize;
            rows[input] = rows[input].min(plan.nodes[input].output.capacity);
        }
    }
    rows
}

/// Apply verifier-selected row buckets. Private reduction inputs always
/// reserve their complete public dataset domains, including when a bucket
/// is smaller. The final capacities belong to the canonical plan encoding.
pub fn with_row_bounds(
    mut plan: crate::plan::Plan,
    bounds: crate::capacity::Bounds,
    rows: &[u32],
) -> Result<crate::plan::Plan, crate::Error> {
    use crate::{capacity::Bounds, plan::Operator, Error};
    if bounds.credentials != plan.bounds.credentials
        || bounds.quads_per_credential != plan.bounds.quads_per_credential
        || rows.len() != plan.nodes.len()
        || rows.iter().any(|&r| r == 0 || r > bounds.rows_per_table)
    {
        return Err(Error::Capacity("per-table row bounds".into()));
    }
    let capacity = bounds.capacity()?;
    // An OPTIONAL with an existence condition has one fallback branch per
    // original left slot. Compare its effective width after restoring
    // private inputs that exceed the requested bucket.
    let mut captures = Vec::new();
    for node in &plan.nodes {
        let Operator::Closed(ClosedOperator::LeftJoin { left, .. }) = node.operator else {
            continue;
        };
        let Operator::Closed(ClosedOperator::Capture { input, .. }) =
            plan.nodes[left as usize].operator
        else {
            continue;
        };
        captures.push((input as usize, plan.nodes[input as usize].output.capacity));
    }
    for (node, &r) in plan.nodes.iter_mut().zip(rows) {
        let rounded = Bounds {
            rows_per_table: r,
            ..bounds
        }
        .capacity()?
        .rows_per_table;
        // Exact limits avoid a second private/public table-length channel.
        if r != rounded {
            return Err(Error::Capacity("per-table row bucket".into()));
        }
        node.output.capacity = rounded;
    }
    // Reserve complete private inputs before checking capture cardinalities.
    plan.bounds = bounds;
    for (&index, (_, original)) in &mut plan.member_domains {
        *original = plan.nodes[index].output.capacity;
    }
    plan.size_member_scans()?;
    if captures
        .iter()
        .any(|&(input, width)| plan.nodes[input].output.capacity != width)
    {
        return Err(Error::Capacity(
            "OPTIONAL row bucket requires matching capture skeleton".into(),
        ));
    }
    for i in 0..plan.nodes.len() {
        if let crate::plan::Operator::Join(left, right) = plan.nodes[i].operator {
            if [
                plan.nodes[left as usize].output.capacity,
                plan.nodes[right as usize].output.capacity,
                plan.nodes[i].output.capacity,
            ]
            .into_iter()
            .any(|r| r > 4)
            {
                plan.nodes[i].operator =
                    crate::plan::Operator::Closed(ClosedOperator::Join { left, right });
            }
        }
    }
    // The shared public result ABI uses this bucket. Other tables carry their
    // own capacities above; the request ceiling remains in plan.bounds.
    plan.capacity = crate::capacity::Capacity {
        rows_per_table: plan.result_schema().capacity,
        ..capacity
    };
    plan.read_capacities()?;
    plan.check_graph_capacity()?;
    Ok(plan)
}

pub(crate) fn check_capture_rows(plan: &crate::plan::Plan) -> Result<(), crate::Error> {
    use crate::Error;
    fn predicate(p: &Predicate, bound: u32, nodes: &[crate::plan::Node]) -> Result<(), Error> {
        match p {
            Predicate::Exists(rights) => {
                if rights.len() != bound as usize
                    || rights
                        .windows(2)
                        .any(|ids| nodes[ids[0] as usize].output != nodes[ids[1] as usize].output)
                {
                    return Err(Error::Capacity(
                        "EXISTS row bucket requires matching capture skeleton".into(),
                    ));
                }
            }
            Predicate::Not(a) => predicate(a, bound, nodes)?,
            Predicate::And(a, b) | Predicate::Or(a, b) => {
                predicate(a, bound, nodes)?;
                predicate(b, bound, nodes)?;
            }
            _ => (),
        }
        Ok(())
    }
    for node in &plan.nodes {
        if let crate::plan::Operator::Closed(
            ClosedOperator::Filter {
                input,
                predicate: p,
                ..
            }
            | ClosedOperator::BindBoolean {
                input,
                predicate: p,
                ..
            },
        ) = &node.operator
        {
            predicate(p, plan.nodes[*input as usize].output.capacity, &plan.nodes)?;
        }
    }
    Ok(())
}

pub(crate) fn check_row_bound(node: &crate::plan::Node, len: usize) -> Result<(), crate::Error> {
    if len > node.output.capacity as usize {
        return Err(crate::Error::Capacity("per-table operator output".into()));
    }
    Ok(())
}
