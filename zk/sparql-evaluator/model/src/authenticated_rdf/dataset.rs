//! The input dataset of one presentation and the query evaluation over it.
//!
//! Compiled only for the V5 relation, so the exact guest is unaffected.
use super::{CredentialGraph, Rejected, VERIFIED_ISSUER, VERIFIED_ISSUERS};
use crate::evaluate::{DatasetProfile, admit_query, literal};
use crate::v3;
use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Quad, Term, Variable};
use spargebra::Query;
use spargebra::algebra::{
    AggregateExpression, AggregateFunction, Expression, GraphPattern, OrderExpression,
};
use spargebra::term::{NamedNodePattern, TermPattern};
use sparq_core::{Graph, dict::Dict};
use sparq_engine::{EbvSemantics, PreparedQuery};
use std::fmt::Write;

/// Effective boolean value rules of the V5 relation: those of SPARQL 1.2, where
/// an ill-typed boolean or number is an error. Methods that evaluate the query
/// themselves use the same rules.
pub const EBV_SEMANTICS: EbvSemantics = EbvSemantics::Draft20260912;

/// Checks a query against the SPARQL 1.2 rules of this relation.
///
/// Every method that answers under the relation's semantics calls this before
/// it evaluates, so holder, verifier and guest refuse the same queries. It is
/// necessary, not sufficient: [`super::evaluate`] also applies its own profile.
///
/// # Errors
/// Rejects an unparsable query, `DESCRIBE`, a dataset clause (`FROM`, `FROM
/// NAMED`), a `VERSION` other than SPARQL 1.2 and `MINUS` inside `EXISTS` or
/// `NOT EXISTS`. The relation defines the dataset, so a query cannot select
/// another one. SPARQL 1.2 keeps the outer solution in the
/// solution domains that such a `MINUS` compares; the engine substitutes it.
pub fn check_query(query: &str) -> Result<(), Rejected> {
    prepare(query).map(drop)
}

fn prepare(query: &str) -> Result<PreparedQuery, Rejected> {
    let prepared = PreparedQuery::parse(query).map_err(|_| Rejected("SPARQL parse rejected"))?;
    if matches!(prepared.query(), Query::Describe { .. }) {
        return Err(Rejected("DESCRIBE is not admitted"));
    }
    check_dataset_clause(&prepared)?;
    check_version(&prepared)?;
    check_exists(&prepared)?;
    Ok(prepared)
}

fn check_dataset_clause(prepared: &PreparedQuery) -> Result<(), Rejected> {
    if prepared.query().dataset().is_some() {
        return Err(Rejected("dataset clauses are not admitted"));
    }
    Ok(())
}

fn check_version(prepared: &PreparedQuery) -> Result<(), Rejected> {
    if prepared.versions().iter().any(|version| version != "1.2") {
        return Err(Rejected("query VERSION contradicts the SPARQL 1.2 profile"));
    }
    Ok(())
}

fn check_exists(prepared: &PreparedQuery) -> Result<(), Rejected> {
    if find(where_clause(prepared.query()), false, &|p, in_exists| {
        in_exists && matches!(p, GraphPattern::Minus { .. })
    }) {
        return Err(Rejected("MINUS inside EXISTS is not admitted"));
    }
    Ok(())
}

/// [`check_query`] for a query over the credential graphs and issuer graph.
///
/// # Errors
/// As [`check_query`]. Also rejects a query with both `GRAPH` and `EXISTS`:
/// graph names are blank nodes, and evaluation admits `EXISTS` only when no
/// blank node can be substituted into its body.
pub fn check_dataset_query(query: &str) -> Result<(), Rejected> {
    check_graph_exists(&prepare(query)?)
}

fn check_graph_exists(prepared: &PreparedQuery) -> Result<(), Rejected> {
    let pattern = where_clause(prepared.query());
    if contains_graph(pattern) && find(pattern, false, &|_, in_exists| in_exists) {
        return Err(Rejected("EXISTS with GRAPH is not admitted"));
    }
    Ok(())
}

/// [`v3::query_shape`] under the rules of this relation; see
/// [`check_dataset_query`]. It reports `DESCRIBE` as a shape, so that the caller
/// can name that refusal.
///
/// # Errors
/// As [`v3::query_shape`].
#[cfg(not(target_os = "zkvm"))]
pub fn query_shape(query: &str) -> Result<v3::QueryShape, v3::ShapeError> {
    v3::classify(query, |prepared| {
        check_version(prepared).map_err(|_| v3::ShapeError::Version)?;
        check_dataset_clause(prepared)
            .and_then(|()| check_exists(prepared))
            .and_then(|()| check_graph_exists(prepared))
            .map_err(v3::ShapeError::NotAdmitted)
    })
}

/// Parses and admits `request`, builds the dataset of `credentials` (in
/// commitment order) and evaluates the query over it. `built` runs between the
/// last two steps.
pub(super) fn evaluate(
    request: &v3::Request,
    credentials: &[CredentialGraph],
    built: impl FnOnce(),
) -> Result<v3::CanonicalResult, Rejected> {
    let prepared = prepare(&request.query)?;
    let pattern = where_clause(prepared.query());
    // The V3 profile admits EXISTS only when no blank node can be substituted
    // into its body. Graph names are blank nodes, and only GRAPH can bind them,
    // because `prepare` refuses a dataset clause.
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
    if blanks {
        check_concatenation(pattern, credentials)?;
    }
    let graph = build(credentials, &request.policy.dataset)?;
    built();
    v3::evaluate_prepared(&prepared, &graph, &request.policy)
}

/// Refuses `GROUP_CONCAT` over a variable that may hold a blank node. `STR` has
/// no value for one, and the engine would concatenate its dataset label.
///
/// A variable holds no blank node when each of its occurrences is a predicate,
/// the object of a constant predicate without blank objects in the credentials,
/// or a constant binding. Admission leaves only variables and constants as
/// operands.
fn check_concatenation(
    pattern: &GraphPattern,
    credentials: &[CredentialGraph],
) -> Result<(), Rejected> {
    let blank_object = |predicate: &NamedNode| {
        credentials.iter().any(|credential| {
            credential.quads.iter().any(|quad| {
                quad.predicate == *predicate && matches!(quad.object, Term::BlankNode(_))
            })
        })
    };
    let may_be_blank = |v: &Variable| {
        let is = |t: &TermPattern| matches!(t, TermPattern::Variable(x) if x == v);
        find(pattern, false, &|p, _| match p {
            GraphPattern::Bgp { patterns } => patterns.iter().any(|t| {
                is(&t.subject)
                    || is(&t.object)
                        && match &t.predicate {
                            NamedNodePattern::NamedNode(p) => blank_object(p),
                            NamedNodePattern::Variable(_) => true,
                        }
            }),
            GraphPattern::Path {
                subject, object, ..
            } => is(subject) || is(object),
            GraphPattern::Graph { name, .. } => {
                matches!(name, NamedNodePattern::Variable(x) if x == v)
            }
            GraphPattern::Extend {
                variable,
                expression,
                ..
            } => {
                variable == v
                    && !matches!(
                        expression,
                        Expression::Literal(_) | Expression::NamedNode(_)
                    )
            }
            GraphPattern::Group { aggregates, .. } => aggregates.iter().any(|(x, _)| x == v),
            _ => false,
        })
    };
    if find(pattern, false, &|p, _| match p {
        GraphPattern::Group { aggregates, .. } => aggregates.iter().any(|(_, a)| {
            matches!(a, AggregateExpression::FunctionCall {
                name: AggregateFunction::GroupConcat { .. },
                expr: Expression::Variable(v),
                ..
            } if may_be_blank(v))
        }),
        _ => false,
    }) {
        return Err(Rejected("GROUP_CONCAT over blank nodes is not admitted"));
    }
    Ok(())
}

fn where_clause(query: &Query) -> &GraphPattern {
    match query {
        Query::Select { pattern, .. }
        | Query::Ask { pattern, .. }
        | Query::Construct { pattern, .. }
        | Query::Describe { pattern, .. } => pattern,
    }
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
    find(pattern, false, &|p, _| {
        matches!(p, GraphPattern::Graph { .. })
    })
}

type Test<'a> = &'a dyn Fn(&GraphPattern, bool) -> bool;

/// Whether `test` holds for `pattern` or a pattern inside it, including inside
/// expressions. `in_exists` states whether `EXISTS` encloses the pattern.
fn find(pattern: &GraphPattern, in_exists: bool, test: Test<'_>) -> bool {
    use GraphPattern as G;
    let sub = |p: &GraphPattern| find(p, in_exists, test);
    let expr = |e: &Expression| find_in(e, test);
    if test(pattern, in_exists) {
        return true;
    }
    match pattern {
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } => false,
        G::Join { left, right }
        | G::Union { left, right }
        | G::Minus { left, right }
        | G::Lateral { left, right } => sub(left) || sub(right),
        G::LeftJoin {
            left,
            right,
            expression,
        } => sub(left) || sub(right) || expression.as_ref().is_some_and(expr),
        G::Filter { inner, expr: e }
        | G::Extend {
            inner,
            expression: e,
            ..
        } => sub(inner) || expr(e),
        G::OrderBy { inner, expression } => {
            sub(inner)
                || expression.iter().any(|order| {
                    let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = order;
                    expr(e)
                })
        }
        G::Group {
            inner, aggregates, ..
        } => {
            sub(inner)
                || aggregates.iter().any(|(_, aggregate)| match aggregate {
                    AggregateExpression::CountSolutions { .. } => false,
                    AggregateExpression::FunctionCall { expr: e, .. } => expr(e),
                })
        }
        G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. }
        | G::Graph { inner, .. }
        | G::Service { inner, .. } => sub(inner),
    }
}

fn find_in(expression: &Expression, test: Test<'_>) -> bool {
    use Expression as E;
    let expr = |e: &Expression| find_in(e, test);
    match expression {
        E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) => false,
        E::Exists(pattern) => find(pattern, true, test),
        E::UnaryPlus(e) | E::UnaryMinus(e) | E::Not(e) => expr(e),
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
        | E::Divide(a, b) => expr(a) || expr(b),
        E::In(e, choices) => expr(e) || choices.iter().any(expr),
        E::If(a, b, c) => expr(a) || expr(b) || expr(c),
        E::Coalesce(args) | E::FunctionCall(_, args) => args.iter().any(expr),
    }
}
