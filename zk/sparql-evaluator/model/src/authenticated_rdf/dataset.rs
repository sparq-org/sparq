//! The input dataset of one presentation and the query evaluation over it.
//!
//! Compiled only for the V5 relation, so the exact guest is unaffected.
use super::{CredentialGraph, Rejected, VERIFIED_ISSUER, VERIFIED_ISSUERS};
use crate::evaluate::{DatasetProfile, admit_query, literal};
use crate::v3;
use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Quad, Term};
use spargebra::Query;
use spargebra::algebra::{AggregateExpression, Expression, GraphPattern, OrderExpression};
use sparq_core::{Graph, dict::Dict};
use sparq_engine::PreparedQuery;
use std::fmt::Write;

/// Parses and admits `request`, builds the dataset of `credentials` (in
/// commitment order) and evaluates the query over it. `built` runs between the
/// last two steps.
pub(super) fn evaluate(
    request: &v3::Request,
    credentials: &[CredentialGraph],
    built: impl FnOnce(),
) -> Result<v3::CanonicalResult, Rejected> {
    let prepared =
        PreparedQuery::parse(&request.query).map_err(|_| Rejected("SPARQL parse rejected"))?;
    let pattern = match prepared.query() {
        Query::Select { pattern, .. }
        | Query::Ask { pattern, .. }
        | Query::Construct { pattern, .. }
        | Query::Describe { pattern, .. } => pattern,
    };
    // The V3 profile admits EXISTS only when no blank node can be substituted
    // into its body. Graph names are blank nodes, and only GRAPH can bind them.
    let blanks = contains_graph(pattern)
        || credentials
            .iter()
            .any(|credential| credential.quads.iter().any(has_blank));
    admit_query(
        prepared.query(),
        if blanks {
            DatasetProfile::GraphResults
        } else {
            DatasetProfile::GraphResultsBlankFree
        },
    )?;
    let graph = build(credentials, &request.policy.dataset)?;
    built();
    v3::evaluate_prepared(&prepared, &graph, &request.policy)
}

fn has_blank(quad: &Quad) -> bool {
    matches!(quad.subject, NamedOrBlankNode::BlankNode(_))
        || matches!(quad.object, Term::BlankNode(_))
}

#[derive(Default)]
struct Triples {
    dict: Dict,
    ids: Vec<[u32; 3]>,
}

impl Triples {
    fn push(&mut self, subject: &Term, predicate: &Term, object: &Term) {
        self.ids
            .push([subject, predicate, object].map(|term| self.dict.intern(term)));
    }

    fn graph(self) -> Graph {
        Graph::from_parts(self.dict, self.ids)
    }
}

/// Counts dataset text bytes without storing the text.
struct Budget(usize);

impl Write for Budget {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0 = self.0.checked_sub(text.len()).ok_or(std::fmt::Error)?;
        Ok(())
    }
}

/// Builds one named graph per credential, the issuer graph and, as the default
/// graph, the RDF merge of the credential graphs.
///
/// The graph name of the credential at index `i` is the blank node `g{i}`, and
/// that credential's blank nodes become `k{i}_{label}`. The first letters differ,
/// so no graph name is a node of a credential, and no node is shared by two.
/// Source capacities count the credential triples, each once.
fn build(credentials: &[CredentialGraph], policy: &crate::v2::Policy) -> Result<Graph, Rejected> {
    if credentials.len() + 1 > policy.max_named_graphs as usize {
        return Err(Rejected("V5 named graph capacity"));
    }
    let verified_issuer = Term::from(NamedNode::new_unchecked(VERIFIED_ISSUER));
    let mut remaining = policy.max_triples;
    let mut text = Budget(policy.max_dataset_bytes as usize);
    let mut merged = Triples::default();
    let mut issuers = Triples::default();
    let mut named = Vec::with_capacity(credentials.len() + 1);
    for (index, credential) in credentials.iter().enumerate() {
        let scoped = |node: &BlankNode| {
            Term::from(BlankNode::new_unchecked(format!(
                "k{index}_{}",
                node.as_str()
            )))
        };
        let mut claims = Triples::default();
        for quad in &credential.quads {
            remaining = remaining
                .checked_sub(1)
                .ok_or(Rejected("V5 source quad capacity"))?;
            let subject = match &quad.subject {
                NamedOrBlankNode::BlankNode(node) => scoped(node),
                NamedOrBlankNode::NamedNode(node) => node.clone().into(),
            };
            let predicate = Term::from(quad.predicate.clone());
            let object = match &quad.object {
                Term::BlankNode(node) => scoped(node),
                Term::Literal(value) => {
                    literal(value)?;
                    quad.object.clone()
                }
                Term::NamedNode(_) => quad.object.clone(),
                Term::Triple(_) => return Err(Rejected("RDF 1.2 triple terms are not admitted")),
            };
            writeln!(text, "{subject} {predicate} {object} .")
                .map_err(|_| Rejected("V5 source byte capacity"))?;
            claims.push(&subject, &predicate, &object);
            merged.push(&subject, &predicate, &object);
        }
        let name = Term::from(BlankNode::new_unchecked(format!("g{index}")));
        issuers.push(
            &name,
            &verified_issuer,
            &NamedNode::new_unchecked(&credential.issuer).into(),
        );
        named.push((name, claims.graph()));
    }
    named.push((
        NamedNode::new_unchecked(VERIFIED_ISSUERS).into(),
        issuers.graph(),
    ));
    let mut dataset = merged.graph();
    dataset
        .extend_named(named)
        .map_err(|_| Rejected("V5 named graph construction"))?;
    Ok(dataset)
}

/// Whether `pattern` contains a `GRAPH` pattern, including inside expressions.
#[must_use]
pub fn contains_graph(pattern: &GraphPattern) -> bool {
    use GraphPattern as G;
    match pattern {
        G::Graph { .. } => true,
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } => false,
        G::Join { left, right }
        | G::Union { left, right }
        | G::Minus { left, right }
        | G::Lateral { left, right } => contains_graph(left) || contains_graph(right),
        G::LeftJoin {
            left,
            right,
            expression,
        } => {
            contains_graph(left)
                || contains_graph(right)
                || expression.as_ref().is_some_and(expression_contains_graph)
        }
        G::Filter { inner, expr }
        | G::Extend {
            inner,
            expression: expr,
            ..
        } => contains_graph(inner) || expression_contains_graph(expr),
        G::OrderBy { inner, expression } => {
            contains_graph(inner)
                || expression.iter().any(|order| {
                    let (OrderExpression::Asc(expr) | OrderExpression::Desc(expr)) = order;
                    expression_contains_graph(expr)
                })
        }
        G::Group {
            inner, aggregates, ..
        } => {
            contains_graph(inner)
                || aggregates.iter().any(|(_, aggregate)| match aggregate {
                    AggregateExpression::CountSolutions { .. } => false,
                    AggregateExpression::FunctionCall { expr, .. } => {
                        expression_contains_graph(expr)
                    }
                })
        }
        G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. }
        | G::Service { inner, .. } => contains_graph(inner),
    }
}

fn expression_contains_graph(expression: &Expression) -> bool {
    use Expression as E;
    match expression {
        E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) => false,
        E::Exists(pattern) => contains_graph(pattern),
        E::UnaryPlus(expr) | E::UnaryMinus(expr) | E::Not(expr) => expression_contains_graph(expr),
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
        | E::Divide(a, b) => expression_contains_graph(a) || expression_contains_graph(b),
        E::In(expr, choices) => {
            expression_contains_graph(expr) || choices.iter().any(expression_contains_graph)
        }
        E::If(a, b, c) => {
            expression_contains_graph(a)
                || expression_contains_graph(b)
                || expression_contains_graph(c)
        }
        E::Coalesce(args) | E::FunctionCall(_, args) => args.iter().any(expression_contains_graph),
    }
}
