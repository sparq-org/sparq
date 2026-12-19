//! Admission from the workspace SPARQL parser. Refusals always name the construct.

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
mod scalar;
mod n0;
mod construct;
mod closed;
mod closed_group;
mod closed_graph;
mod closed_join;
mod closed_arith;
mod paths;

use crate::{capacity::Bounds, plan::*, Error};
use spargebra::{algebra::GraphPattern, SparqlParser};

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
    n0::check_exclusions(&pattern)?;
    let mut disclosure = crate::disclosure::Disclosure::default();
    if form == ResultForm::Select {
        disclosure.order = crate::disclosure::order(&mut pattern)?;
        // Only terminal REDUCED chooses set equality at release. Elsewhere
        // retain every occurrence for OFFSET and aggregates, as the engine does.
        if let GraphPattern::Reduced { inner } = pattern {
            pattern = GraphPattern::Distinct { inner };
        }
    } else if form == ResultForm::Construct {
        // A final unsliced sort cannot change the graph. Slices stay in the plan.
        crate::disclosure::order(&mut pattern)?;
    }
    let mut builder = Builder {
        scalar_query,
        plan: Plan {
            bounds,
            capacity,
            opening_profile: crate::capacity::OpeningProfile::default(),
            lexical_widths: Ok(Vec::new()),
            envelope_features: crate::plan::EnvelopeFeatures::default(),
            issuer_suite: crate::plan::IssuerSuite::default(),
            commitment_hash: crate::plan::CommitmentHash::default(),
            credential_quad_bounds: vec![],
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
    builder.plan.result = builder.pattern(&pattern, true)?;
    if form == ResultForm::Construct {
        builder.construct(template)?;
    }
    builder.plan.split_disclosure();
    crate::lexical::pin_dimensions(&mut builder.plan);
    builder.plan.lexical_widths = Ok(crate::lexical::widths(&builder.plan)?);
    // The ceiling is provisional until the verifier's table buckets are installed.
    if let Some(rows) = table_rows {
        return crate::plan_closed::with_row_bounds(builder.plan, bounds, rows);
    }
    builder.plan.check_graph_capacity()?;
    Ok(builder.plan)
}

struct Builder {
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
        // Keep the public bounds established for singleton merges through
        // their predicate columns and filters. UNION preserves duplicates,
        // so both input buckets contribute to its maximum cardinality.
        let ceiling = self.plan.capacity.rows_per_table;
        let rows = |input: NodeId| self.plan.nodes[input as usize].output.capacity;
        let capacity = if let Operator::Closed(C::Union { left, right }) = &operator {
            crate::capacity::row_bucket((rows(*left) + rows(*right)).min(ceiling))?
        } else {
            row_bound_input(&operator).map_or(ceiling, rows)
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
    fn pattern(&mut self, pattern: &GraphPattern, outer: bool) -> Result<NodeId, Error> {
        use GraphPattern as G;
        match pattern {
            _ if closed::handles(pattern, outer) => self.closed_pattern(pattern, None),
            G::Path {
                subject,
                path,
                object,
            } => self.path_pattern(subject, path, object, None),
            G::Bgp { patterns } => {
                let mut input = None;
                for pattern in patterns {
                    let slots = [
                        self.slot(&pattern.subject)?,
                        self.named_slot(&pattern.predicate),
                        self.slot(&pattern.object)?,
                    ];
                    let mut variables: Vec<_> = slots
                        .iter()
                        .filter_map(|s| match s {
                            Slot::Variable(v) => Some(*v),
                            _ => None,
                        })
                        .collect();
                    variables.sort_unstable();
                    variables.dedup();
                    let scan = self.push(Operator::Scan(slots), variables)?;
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
            G::Reduced { inner } => self.pattern(inner, outer),
            G::Distinct { inner } => {
                let input = self.pattern(inner, outer)?;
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
