//! Admission from the workspace SPARQL parser. Refusals always name the construct.

mod closed;
mod closed_arith;
mod closed_graph;
mod closed_group;
mod closed_join;
mod construct;
pub mod expr;
#[cfg(test)]
mod expr_functions_semantics;
#[cfg(test)]
mod expr_functions_tests;
#[cfg(test)]
mod expr_live_targets;
pub mod expr_plan;
#[cfg(test)]
mod expr_semantics;
#[cfg(test)]
mod expr_target_tests;
#[cfg(test)]
mod expr_test_support;
#[cfg(test)]
mod expr_tests;
mod n0;
mod normal;
mod order;
mod paths;
mod public;
mod scalar;

use crate::{capacity::Bounds, plan::*, Error};
use spargebra::{
    algebra::GraphPattern,
    term::{TermPattern, TriplePattern},
    SparqlParser,
};

pub(crate) const MAX_PARAMETERS: usize = 1024;
pub(crate) const MAX_NODES: usize = 256;

/// Lower a self-contained query using only public request bounds.
pub fn lower(query: &str, bounds: Bounds) -> Result<Plan, Error> {
    lower_with_table_rows(query, bounds, None)
}

pub(crate) fn lower_with_table_rows(
    query: &str,
    bounds: Bounds,
    table_rows: Option<&[u32]>,
) -> Result<Plan, Error> {
    let capacity = bounds.capacity()?;
    let parsed = SparqlParser::new()
        .with_preserved_path_sequences()
        .parse_query(query)
        .map_err(|e| {
            if SparqlParser::new().parse_update(query).is_ok() {
                Error::Excluded("SPARQL Update".into())
            } else {
                Error::Parse(e.to_string())
            }
        })?;
    if let Some(dataset) = parsed.dataset() {
        return Err(Error::Excluded(if dataset.default.is_empty() {
            "FROM NAMED".into()
        } else {
            "FROM".into()
        }));
    }
    let scalar_query = spargebra::Query::Select {
        dataset: None,
        pattern: GraphPattern::default(),
        base_iri: parsed.base_iri().cloned(),
    };
    let mut template = Vec::new();
    let (mut pattern, form) = match parsed {
        spargebra::Query::Select { pattern, .. } => (pattern, ResultForm::Select),
        spargebra::Query::Ask { pattern, .. } => (pattern, ResultForm::Ask),
        spargebra::Query::Construct {
            pattern,
            template: triples,
            ..
        } => {
            template = triples;
            (pattern, ResultForm::Construct)
        }
        spargebra::Query::Describe { .. } => return Err(Error::Excluded("DESCRIBE".into())),
    };
    normal::normalize(&mut pattern, query);
    n0::check_exclusions(&pattern)?;
    let mut disclosure = crate::disclosure::Disclosure::default();
    if form == ResultForm::Select {
        disclosure.order = crate::disclosure::order(&mut pattern)?;
    } else if form == ResultForm::Construct {
        // A final unsliced sort cannot change the graph. Slices stay in the plan.
        crate::disclosure::order(&mut pattern)?;
    }
    let mut builder = Builder {
        blanks: Default::default(),
        optional_rows: Default::default(),
        private_members: false,
        scalar_query,
        plan: Plan {
            bounds,
            capacity,
            opening_profile: crate::capacity::OpeningProfile::default(),
            envelope_features: crate::plan::EnvelopeFeatures::default(),
            issuer_suite: crate::plan::IssuerSuite::default(),
            commitment_hash: crate::plan::CommitmentHash::default(),
            credential_quad_bounds: vec![],
            member_domains: Default::default(),
            tested_pairs: Default::default(),
            pair_tables: Default::default(),
            member_scans: Default::default(),
            row_buckets: false,
            nodes: vec![],
            parameters: vec![],
            variable_names: vec![],
            result: 0,
            form,
            template: Vec::new(),
            scalar_program: false,
            folded_terms: vec![],
            disclosure,
        },
    };
    // The parser wraps ASK in a projection. Neither projected columns nor
    // their multiplicity affect a bare existence test. Keep any slice intact.
    let body = match &pattern {
        GraphPattern::Project { inner, .. } if form == ResultForm::Ask => inner.as_ref(),
        _ => &pattern,
    };
    builder.plan.result = match body {
        GraphPattern::Bgp { patterns }
            if form == ResultForm::Ask
                && patterns.iter().any(|p| {
                    matches!(p.subject, TermPattern::BlankNode(_))
                        || matches!(p.object, TermPattern::BlankNode(_))
                }) =>
        {
            builder.existential_bgp(patterns)?
        }
        GraphPattern::Path { .. } if form == ResultForm::Ask => builder.pattern(body, true)?,
        _ => builder.pattern(&pattern, true)?,
    };
    if form == ResultForm::Construct {
        builder.construct(template)?;
    }
    builder.plan.check_lexical_sources()?;
    builder.plan.split_disclosure();
    builder.plan.check_openings()?;
    builder.plan.check_public_arithmetic()?;
    // Existential variables can disappear from the answer even when many
    // distinct source triples match. Their private scans cover the dataset.
    if !builder.blanks.is_empty() {
        for i in 0..builder.plan.nodes.len() {
            let node = &builder.plan.nodes[i];
            if matches!(node.operator, Operator::Scan(_))
                && builder
                    .blanks
                    .values()
                    .any(|v| node.output.variables.contains(v))
            {
                builder.plan.reserve_members(i as NodeId);
            }
        }
    }
    crate::lexical::pin_dimensions(&mut builder.plan);
    // The ceiling is provisional until the verifier's table buckets are installed.
    if let Some(rows) = table_rows {
        return crate::plan_closed::with_row_bounds(builder.plan, bounds, rows);
    }
    builder.plan.size_member_scans()?;
    builder.plan.read_capacities()?;
    builder.plan.check_graph_capacity()?;
    Ok(builder.plan)
}

struct Builder {
    blanks: std::collections::BTreeMap<String, Var>,
    // Keep unrounded prefix sums while lowering a bag of OPTIONAL branches.
    optional_rows: std::collections::BTreeMap<NodeId, u32>,
    private_members: bool,
    scalar_query: spargebra::Query,
    plan: Plan,
}

// Each output occurrence comes from a distinct occurrence of this input.
fn row_bound_input(operator: &Operator) -> Option<NodeId> {
    use crate::plan_closed::ClosedOperator as C;
    match *operator {
        Operator::Filter(input, _)
        | Operator::Project(input)
        | Operator::Distinct(input)
        | Operator::Slice { input, .. }
        | Operator::Closed(
            C::Compute { input, .. }
            | C::Extend { input, .. }
            | C::BindBoolean { input, .. }
            | C::Filter { input, .. }
            | C::Substitute { input, .. }
            | C::Minus { left: input, .. },
        ) => Some(input),
        _ => None,
    }
}

impl Builder {
    // Correlated predicates generate one branch per input slot. They must
    // see the private input bound while lowering the body of a reduction.
    fn member_input(
        &mut self,
        lower: impl FnOnce(&mut Self) -> Result<NodeId, Error>,
    ) -> Result<NodeId, Error> {
        let outer = std::mem::replace(&mut self.private_members, true);
        let result = lower(self);
        self.private_members = outer;
        result
    }

    fn variable(&mut self, name: &str) -> Var {
        if let Some(i) = self.plan.variable_names.iter().position(|v| v == name) {
            i as Var
        } else {
            let id = self.plan.variable_names.len() as Var;
            self.plan.variable_names.push(name.into());
            id
        }
    }
    fn parameter(&mut self, parameter: Parameter) -> ParameterId {
        let id = self.plan.parameters.len() as ParameterId;
        self.plan.parameters.push(parameter);
        id
    }
    fn push(&mut self, mut operator: Operator, variables: Vec<Var>) -> Result<NodeId, Error> {
        use crate::plan_closed::ClosedOperator as C;
        // All FILTER paths, including optimized GRAPH scans, arrive here.
        match &mut operator {
            Operator::Filter(_, expr) => crate::disclosure::fold(expr, &mut self.plan),
            Operator::Closed(C::Filter { predicate, .. }) => {
                crate::disclosure::fold_closed(predicate, &mut self.plan);
            }
            _ => (),
        }
        if self.plan.nodes.len() >= MAX_NODES
            || variables.len() > 16
            || self.plan.parameters.len() > MAX_PARAMETERS
        {
            return Err(Error::Capacity("plan structure".into()));
        }
        let id = self.plan.nodes.len() as NodeId;
        // Only propagate the tighter bounds from compact OPTIONAL branches.
        // Existing capture layouts keep their original public buckets.
        let ceiling = self.plan.capacity.rows_per_table;
        let rows = |id| {
            self.optional_rows
                .get(&id)
                .copied()
                .unwrap_or(ceiling)
                .min(ceiling)
        };
        let count = match &operator {
            // Preserve duplicates. Round each output, never the partial sum.
            Operator::Closed(C::Union { left, right }) => rows(*left) + rows(*right),
            Operator::Join(left, right) if rows(*left).min(rows(*right)) < ceiling => {
                // A default-graph scan can match each quad at most once.
                let bound = |id: NodeId| match self.plan.nodes[id as usize].operator {
                    Operator::Scan(_) | Operator::Closed(C::DatasetScan { .. }) => {
                        rows(id).min(self.plan.quad_bound())
                    }
                    _ => rows(id),
                };
                bound(*left) * bound(*right)
            }
            _ => row_bound_input(&operator).map_or(ceiling, rows),
        };
        let capacity = if count < ceiling {
            self.optional_rows.insert(id, count);
            // A predicate on a known singleton needs only one opening.
            // Verifier-selected buckets and the result ABI are unchanged.
            if count == 1 {
                1
            } else {
                crate::capacity::row_bucket(count)?
            }
        } else {
            ceiling
        };
        self.plan.nodes.push(Node {
            operator,
            output: Schema {
                variables,
                capacity,
                order: CanonicalOrder::TermEncoding,
            },
        });
        Ok(id)
    }
    fn schema(&self, node: NodeId) -> Vec<Var> {
        self.plan.nodes[node as usize].output.variables.clone()
    }
    fn join(&mut self, a: NodeId, b: NodeId) -> Result<NodeId, Error> {
        let mut variables = self.schema(a);
        variables.extend(self.schema(b));
        variables.sort_unstable();
        variables.dedup();
        self.push(Operator::Join(a, b), variables)
    }
    fn triple_scan(&mut self, pattern: &TriplePattern) -> Result<NodeId, Error> {
        let slots = [
            self.slot(&pattern.subject)?,
            self.named_slot(&pattern.predicate),
            self.slot(&pattern.object)?,
        ];
        let variables = paths::variables(&slots);
        self.push(Operator::Scan(slots), variables)
    }

    // Preserve all occurrences on the left with at least one matching
    // right row. The right side is a predicate, never a multiplicity.
    fn private_semijoin(&mut self, input: NodeId, right: NodeId) -> Result<NodeId, Error> {
        use crate::plan_closed::{ClosedOperator, Predicate};
        let filter = self.push(
            Operator::Closed(ClosedOperator::Filter {
                input,
                predicate: Predicate::SemiJoin(right),
                context: None,
            }),
            self.schema(input),
        )?;
        self.plan.reserve_members(filter);
        Ok(filter)
    }

    // A bare ASK needs only existence. A leaf can be checked by semijoin
    // when one neighbour contains every variable it shares with the rest.
    // This preserves the correlation of shared blanks without materializing
    // a potentially much larger bag of combinations. Cyclic cores still join.
    fn existential_bgp(&mut self, patterns: &[TriplePattern]) -> Result<NodeId, Error> {
        let mut nodes = Vec::new();
        for pattern in patterns {
            let scan = self.triple_scan(pattern)?;
            self.plan.reserve_members(scan);
            nodes.push(scan);
        }
        let mut occurrences = vec![0usize; self.plan.variable_names.len()];
        for &id in &nodes {
            for var in self.schema(id) {
                occurrences[var as usize] += 1;
            }
        }
        while nodes.len() > 1 {
            let vars = |id: NodeId| &self.plan.nodes[id as usize].output.variables;
            let pair = nodes.iter().enumerate().find_map(|(i, &leaf)| {
                let parent = nodes.iter().position(|&id| {
                    id != leaf
                        && vars(leaf)
                            .iter()
                            .all(|v| occurrences[*v as usize] == 1 || vars(id).contains(v))
                })?;
                Some((i, parent))
            });
            let Some((i, parent)) = pair else { break };
            let leaf = nodes[i];
            let input = nodes[parent];
            for &v in vars(leaf) {
                occurrences[v as usize] -= 1;
            }
            nodes[parent] = self.private_semijoin(input, leaf)?;
            nodes.remove(i);
        }
        nodes[1..]
            .iter()
            .try_fold(nodes[0], |a, &b| self.join(a, b))
    }

    fn pattern(&mut self, pattern: &GraphPattern, outer: bool) -> Result<NodeId, Error> {
        use GraphPattern as G;
        if let Some(ordered) = self.ordered(pattern, outer)? {
            return Ok(ordered);
        }
        match pattern {
            _ if closed::handles(pattern, outer) => self.closed_pattern(pattern, None),
            G::Path {
                subject,
                path,
                object,
            } => self.path_pattern(
                subject,
                path,
                object,
                None,
                outer && self.plan.form == ResultForm::Ask,
            ),
            G::Bgp { patterns } => {
                let mut input = None;
                for pattern in patterns {
                    let scan = self.triple_scan(pattern)?;
                    input = Some(match input {
                        None => scan,
                        Some(a) => self.join(a, scan)?,
                    });
                }
                match input {
                    Some(id) => Ok(id),
                    None => self.push(Operator::Unit, vec![]),
                }
            }
            G::Join { left, right } => {
                let a = self.pattern(left, false)?;
                let b = self.pattern(right, false)?;
                self.join(a, b)
            }
            G::Filter { expr, inner } => {
                let input = self.pattern(inner, false)?;
                if let Some(filtered) = self.computed_filter(input, expr)? {
                    return Ok(filtered);
                }
                let expression = self.filter_expression(expr, input)?;
                self.push(Operator::Filter(input, expression), self.schema(input))
            }
            G::Project { inner, variables } => {
                if !outer {
                    return Err(Error::Unsupported("subquery".into()));
                }
                let input = self.pattern(inner, false)?;
                let schema = variables
                    .iter()
                    .map(|v| self.variable(v.as_str()))
                    .collect();
                self.push(Operator::Project(input), schema)
            }
            G::Distinct { inner } => {
                let input = self.member_input(|b| b.pattern(inner, outer))?;
                self.push(Operator::Distinct(input), self.schema(input))
            }
            G::Slice {
                inner,
                start,
                length,
            } => {
                let input = self.pattern(inner, outer)?;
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
            G::Values {
                variables,
                bindings,
            } => {
                if bindings.len() > self.plan.bounds.rows_per_table as usize {
                    return Err(Error::Capacity("VALUES table".into()));
                }
                let schema = variables
                    .iter()
                    .map(|v| self.variable(v.as_str()))
                    .collect();
                let rows = bindings
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|v| v.clone().map(|t| self.parameter(Parameter::Term(t.into()))))
                            .collect()
                    })
                    .collect();
                self.push(Operator::Values(rows), schema)
            }
            G::Service { .. } => Err(Error::Excluded("SERVICE".into())),
            other => Err(Error::Unsupported(
                match other {
                    G::LeftJoin { .. } => "OPTIONAL",
                    G::Union { .. } => "UNION",
                    G::Graph { .. } => "GRAPH",
                    G::Extend { .. } => "BIND / SELECT expression",
                    G::Minus { .. } => "MINUS",
                    G::OrderBy { .. } => "ORDER BY",
                    G::Group { .. } => "GROUP BY / aggregate / HAVING",
                    G::Lateral { .. } => "LATERAL",
                    _ => unreachable!("handled operator"),
                }
                .into(),
            )),
        }
    }
}
