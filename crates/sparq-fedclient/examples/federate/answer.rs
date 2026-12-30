//! Answer a SELECT without SERVICE over several SPARQL endpoints.
//!
//! The basic graph patterns go to the endpoints through [`Select::stream`]. `sparq-engine`
//! evaluates everything around them (OPTIONAL, UNION, aggregates, ORDER BY). It reads the
//! solutions of each pattern from a SERVICE handler in this process.

use oxrdf::{NamedNode, Variable};
use spargebra::algebra::{Expression, GraphPattern as G, OrderExpression};
use spargebra::term::NamedNodePattern;
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::{with_local_services, LocalServiceRegistry, LocalServiceRows, PreparedQuery};
use sparq_fedclient::discovery::{discover, Fetcher};
use sparq_fedclient::pushdown::expression_vars;
use sparq_fedclient::select::Select;
use sparq_fedclient::{
    select_sources_with_pattern_probes, Capability, FederatedSource, PatternProbeConfig,
    PatternProbeSession, ProbeSource, StreamOptions,
};
use sparq_fedplan::{SourceDescriptor, SourceId};
use std::sync::Arc;

/// One endpoint, with what discovery found out about it.
pub struct Member {
    pub url: String,
    pub source: Arc<dyn FederatedSource + Send + Sync>,
    pub capability: Capability,
    pub descriptor: Option<SourceDescriptor>,
}

impl Member {
    pub fn discover(
        url: &str,
        source: Arc<dyn FederatedSource + Send + Sync>,
        fetcher: &dyn Fetcher,
    ) -> Result<Member, String> {
        let found = discover(url, fetcher)?;
        Ok(Member {
            url: url.to_owned(),
            source,
            capability: found.capability.into(),
            descriptor: found.descriptor,
        })
    }
}

/// The answer as SPARQL 1.1 Query Results JSON. `fetcher` probes the members that publish no
/// statistics for a pattern.
pub fn answer(query: &str, members: &[Member], fetcher: &dyn Fetcher) -> Result<String, String> {
    let parsed = SparqlParser::new()
        .parse_query(query)
        .map_err(|e| format!("Invalid SPARQL: {e}"))?;
    let Query::Select {
        dataset: None,
        pattern,
        base_iri,
    } = parsed
    else {
        return Err("Use a SELECT query without FROM".into());
    };
    let mut plan = Plan {
        members,
        probes: PatternProbeSession::new(fetcher, PatternProbeConfig::default()),
        services: LocalServiceRegistry::new(),
    };
    let pattern = match Select::from_algebra(pattern.clone()) {
        // The whole query is one pattern, so its projection and LIMIT can be pushed too.
        Ok(select) => plan.under_modifiers(pattern, select)?,
        Err(_) => plan.replace(pattern)?,
    };
    let local = PreparedQuery::from(Query::Select {
        dataset: None,
        pattern,
        base_iri,
    });
    with_local_services(&plan.services, || {
        sparq_engine::query_json_prepared(&Graph::new(), &local)
    })
}

struct Plan<'a> {
    members: &'a [Member],
    probes: PatternProbeSession<'a>,
    services: LocalServiceRegistry,
}

impl Plan<'_> {
    fn under_modifiers(&mut self, pattern: G, select: Select) -> Result<G, String> {
        Ok(match pattern {
            G::Slice {
                inner,
                start,
                length,
            } => G::Slice {
                inner: Box::new(self.under_modifiers(*inner, select)?),
                start,
                length,
            },
            G::Project { inner, variables } => G::Project {
                inner: Box::new(self.under_modifiers(*inner, select)?),
                variables,
            },
            G::OrderBy { inner, expression } => G::OrderBy {
                inner: Box::new(self.under_modifiers(*inner, select)?),
                expression,
            },
            group => self.service(group, select)?,
        })
    }

    /// Replace the largest groups that one [`Select`] can hold.
    fn replace(&mut self, pattern: G) -> Result<G, String> {
        if matches!(pattern, G::Bgp { .. } | G::Join { .. } | G::Filter { .. }) {
            let mut variables = Vec::new();
            pattern.on_in_scope_variable(|v| {
                if !variables.contains(v) {
                    variables.push(v.clone());
                }
            });
            let whole = G::Project {
                inner: Box::new(pattern.clone()),
                variables,
            };
            if let Ok(select) = Select::from_algebra(whole) {
                return self.service(pattern, select);
            }
        }
        let mut child = |p: Box<G>| self.replace(*p).map(Box::new);
        Ok(match pattern {
            G::Join { left, right } => G::Join {
                left: child(left)?,
                right: child(right)?,
            },
            G::Union { left, right } => G::Union {
                left: child(left)?,
                right: child(right)?,
            },
            G::Minus { left, right } => G::Minus {
                left: child(left)?,
                right: child(right)?,
            },
            G::LeftJoin {
                left,
                right,
                expression,
            } => G::LeftJoin {
                left: child(left)?,
                right: child(right)?,
                expression: expression.map(no_exists).transpose()?,
            },
            G::Filter { expr, inner } => G::Filter {
                inner: child(inner)?,
                expr: no_exists(expr)?,
            },
            G::Extend {
                inner,
                variable,
                expression,
            } => G::Extend {
                inner: child(inner)?,
                variable,
                expression: no_exists(expression)?,
            },
            G::OrderBy { inner, expression } => {
                for key in &expression {
                    let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = key;
                    no_exists(e.clone())?;
                }
                G::OrderBy {
                    inner: child(inner)?,
                    expression,
                }
            }
            G::Project { inner, variables } => G::Project {
                inner: child(inner)?,
                variables,
            },
            G::Distinct { inner } => G::Distinct {
                inner: child(inner)?,
            },
            G::Reduced { inner } => G::Reduced {
                inner: child(inner)?,
            },
            G::Slice {
                inner,
                start,
                length,
            } => G::Slice {
                inner: child(inner)?,
                start,
                length,
            },
            G::Group {
                inner,
                variables,
                aggregates,
            } => G::Group {
                inner: child(inner)?,
                variables,
                aggregates,
            },
            values @ G::Values { .. } => values,
            G::Bgp { patterns } if patterns.is_empty() => G::Bgp { patterns },
            other => return Err(format!("This part is not supported: {other}")),
        })
    }

    /// Plan `select`, which has the solutions of `group`, and read them from a local SERVICE.
    fn service(&mut self, group: G, select: Select) -> Result<G, String> {
        let sources: Vec<ProbeSource<'_>> = self
            .members
            .iter()
            .map(|m| ProbeSource {
                endpoint: &m.url,
                descriptor: m.descriptor.as_ref(),
            })
            .collect();
        let selection = select_sources_with_pattern_probes(&select.bgp, &sources, &mut self.probes);
        let caps: Vec<_> = self.members.iter().map(|m| m.capability.clone()).collect();
        let residual = select.residual(&select.requests(&selection, &caps)?);
        let descriptors: Vec<_> = self
            .members
            .iter()
            .map(|m| {
                m.descriptor
                    .clone()
                    .unwrap_or_else(|| SourceDescriptor::builder(SourceId::new(&m.url)).build())
            })
            .collect();
        let sources: Vec<_> = self.members.iter().map(|m| Arc::clone(&m.source)).collect();
        let name = format!("urn:sparq:federate:{}", self.services.len());
        self.services.register(name.clone(), move |request| {
            let answers = select.stream(
                &selection,
                &descriptors,
                &caps,
                &sources,
                &StreamOptions::default(),
            )?;
            // Leave out the variables that stand for blank nodes of the query.
            let (columns, vars): (Vec<usize>, Vec<Variable>) = request
                .vars()
                .iter()
                .filter_map(|v| {
                    let i = answers.vars.iter().position(|a| a == v.as_str())?;
                    Some((i, v.clone()))
                })
                .unzip();
            let mut rows = Vec::new();
            for solution in answers.solutions {
                let cells = solution.map_err(|e| e.to_string())?.cells;
                rows.push(columns.iter().map(|&i| cells[i].clone()).collect());
            }
            Ok(LocalServiceRows::new(vars, rows))
        });
        let service = G::Service {
            name: NamedNodePattern::NamedNode(NamedNode::new_unchecked(name)),
            inner: Box::new(group),
            silent: false,
        };
        Ok(match residual {
            Some(expr) => G::Filter {
                expr,
                inner: Box::new(service),
            },
            None => service,
        })
    }
}

/// The patterns inside an EXISTS would be looked up in the empty local graph.
fn no_exists(e: Expression) -> Result<Expression, String> {
    if expression_vars(&e, &mut Vec::new()) {
        Ok(e)
    } else {
        Err("EXISTS is not supported".into())
    }
}
