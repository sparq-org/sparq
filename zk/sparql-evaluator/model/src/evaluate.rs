// Every step here executes INSIDE the proved guest, including parsing.
use crate::*;
use oxrdf::{Literal, NamedOrBlankNode, Term};
use spargebra::algebra::{
    AggregateExpression, AggregateFunction, Expression, Function, GraphPattern, OrderExpression,
    PropertyPathExpression,
};
use spargebra::term::{GroundTerm, TermPattern};
use sparq_core::{Graph, dict::Dict};

const TEMPORAL_YEAR_RANGE: (i64, i64) = (1, 1_000_000_000);

/// Admits an entire query, including nested expressions and subqueries.
///
/// # Errors
/// Rejects external graphs/services, graph outputs, nondeterminism, custom
/// functions, unsupported RDF 1.2 terms, and resource exhaustion.
pub fn admit(request: &Request) -> Result<(), Rejected> {
    validate_request(request)?;
    let prepared = sparq_engine::PreparedQuery::parse(&request.query)
        .map_err(|_| Rejected("SPARQL parse rejected"))?;
    prepared.resolve_ebv_semantics(Some(sparq_engine::EbvSemantics::Rec2013))
        .map_err(|_| Rejected("query VERSION contradicts REC 2013 profile"))?;
    admit_query(prepared.query(), DatasetProfile::DefaultOnly)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DatasetProfile {
    DefaultOnly,
    NamedCatalog,
    GraphResults,
    GraphResultsBlankFree,
    #[cfg(feature = "authenticated-rdf")]
    AuthenticatedRdf {
        blank_claims: bool,
    },
}

impl DatasetProfile {
    fn graph_results(self) -> bool {
        matches!(self, Self::GraphResults | Self::GraphResultsBlankFree) || self.authenticated()
    }

    fn authenticated(self) -> bool {
        #[cfg(feature = "authenticated-rdf")]
        if matches!(self, Self::AuthenticatedRdf { .. }) {
            return true;
        }
        false
    }
}

pub(crate) fn admit_query(
    query: &spargebra::Query,
    profile: DatasetProfile,
) -> Result<(), Rejected> {
    if profile.authenticated() && matches!(query, spargebra::Query::Describe { .. }) {
        return Err(Rejected("DESCRIBE is outside the V6 query profile"));
    }
    if let Some(dataset) = query.dataset() {
        if profile.authenticated() {
            return Err(Rejected(
                "FROM and FROM NAMED are outside the V6 query profile",
            ));
        }
        if profile == DatasetProfile::DefaultOnly {
            return Err(Rejected("dataset clauses are not admitted"));
        }
        if dataset.default.len() + dataset.named.as_ref().map_or(0, Vec::len) > 64 {
            return Err(Rejected("dataset clause capacity"));
        }
    }
    let pattern = match query {
        spargebra::Query::Select { pattern, .. } | spargebra::Query::Ask { pattern, .. } => pattern,
        spargebra::Query::Construct { template, pattern, .. } if profile.graph_results() => {
            if template.len() > 64 { return Err(Rejected("V3 template capacity")); }
            for triple in template {
                pattern_term(&triple.subject, profile)?;
                pattern_term(&triple.object, profile)?;
            }
            pattern
        }
        spargebra::Query::Describe { pattern, .. } if profile.graph_results() => pattern,
        _ => return Err(Rejected("only SELECT and ASK are admitted")),
    };
    enum Visit<'a> {
        Pattern(&'a GraphPattern),
        Expression(&'a Expression, &'a GraphPattern),
        Path(&'a PropertyPathExpression),
        ExitExists,
    }
    let mut pending = vec![Visit::Pattern(pattern)];
    let mut fuel = 0;
    let mut exists_captures: Option<std::collections::BTreeSet<&oxrdf::Variable>> = None;
    let mut has_graph = false;
    let mut has_exists = false;
    let mut minus_in_exists = false;
    while let Some(node) = pending.pop() {
        fuel += 1;
        if fuel > 1024 {
            return Err(Rejected("query AST capacity"));
        }
        match node {
            Visit::ExitExists => exists_captures = None,
            Visit::Pattern(p)
                if exists_captures.is_some()
                    && !matches!(
                        p,
                        GraphPattern::Bgp { .. }
                            | GraphPattern::Join { .. }
                            | GraphPattern::Union { .. }
                            | GraphPattern::Filter { .. }
                            | GraphPattern::Minus { .. }
                    )
                    && !(profile.authenticated() && matches!(p, GraphPattern::Graph { .. })) =>
            {
                return Err(Rejected(
                    "EXISTS body is outside the supported substitution profile",
                ));
            }
            Visit::Pattern(p) => match p {
                GraphPattern::Bgp { patterns } => {
                    if patterns.len() > 64 {
                        return Err(Rejected("BGP capacity"));
                    }
                    for p in patterns {
                        pattern_term(&p.subject, profile)?;
                        pattern_term(&p.object, profile)?;
                    }
                }
                GraphPattern::Path {
                    subject,
                    path,
                    object,
                } => {
                    pattern_term(subject, profile)?;
                    pattern_term(object, profile)?;
                    // Lowered sequence intermediates must not hide nullable
                    // composition outside this bounded admitted slice.
                    if path_nullable(path)
                        && (internal_path_node(subject) || internal_path_node(object))
                    {
                        return Err(Rejected("nullable path composition is not admitted"));
                    }
                    pending.push(Visit::Path(path));
                }
                GraphPattern::Join { left, right }
                | GraphPattern::Union { left, right }
                | GraphPattern::Minus { left, right } => {
                    minus_in_exists |=
                        exists_captures.is_some() && matches!(p, GraphPattern::Minus { .. });
                    pending.extend([Visit::Pattern(left), Visit::Pattern(right)]);
                }
                GraphPattern::LeftJoin {
                    left,
                    right,
                    expression,
                } => {
                    pending.extend([Visit::Pattern(left), Visit::Pattern(right)]);
                    if let Some(e) = expression {
                        pending.push(Visit::Expression(e, p));
                    }
                }
                GraphPattern::Filter { expr, inner } => {
                    pending.extend([Visit::Pattern(inner), Visit::Expression(expr, inner)]);
                }
                GraphPattern::Extend {
                    inner, expression, ..
                } => {
                    pending.extend([Visit::Pattern(inner), Visit::Expression(expression, inner)]);
                }
                GraphPattern::Project { inner, variables } => {
                    if variables.len() > 64 {
                        return Err(Rejected("projection capacity"));
                    }
                    pending.push(Visit::Pattern(inner));
                }
                GraphPattern::Distinct { inner }
                | GraphPattern::Reduced { inner }
                | GraphPattern::Slice { inner, .. } => pending.push(Visit::Pattern(inner)),
                GraphPattern::OrderBy { inner, expression } => {
                    pending.push(Visit::Pattern(inner));
                    for e in expression {
                        let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = e;
                        pending.push(Visit::Expression(e, inner));
                    }
                }
                GraphPattern::Group {
                    inner, aggregates, ..
                } => {
                    crate::aggregate_profile::admit(inner, aggregates)?;
                    pending.push(Visit::Pattern(inner));
                    for (_, a) in aggregates {
                        if let AggregateExpression::FunctionCall { name, expr, .. } = a {
                            if matches!(name, AggregateFunction::Custom(_)) {
                                return Err(Rejected("custom aggregate is not admitted"));
                            }
                            pending.push(Visit::Expression(expr, inner));
                        }
                    }
                }
                GraphPattern::Values {
                    variables,
                    bindings,
                } => {
                    if variables.len() > 64 || bindings.len() > MAX_ROWS as usize {
                        return Err(Rejected("VALUES capacity"));
                    }
                    for row in bindings {
                        for cell in row.iter().flatten() {
                            match cell {
                                GroundTerm::NamedNode(_) => {}
                                GroundTerm::Literal(l) => literal(l)?,
                                _ => return Err(Rejected("triple terms are not admitted")),
                            }
                        }
                    }
                }
                GraphPattern::Graph { inner, .. } if profile != DatasetProfile::DefaultOnly => {
                    has_graph = true;
                    pending.push(Visit::Pattern(inner));
                }
                GraphPattern::Graph { .. }
                | GraphPattern::Service { .. }
                | GraphPattern::Lateral { .. } => {
                    return Err(Rejected("GRAPH, SERVICE and LATERAL are not admitted"));
                }
            },
            Visit::Expression(e, scope) => match e {
                Expression::Literal(l) => literal(l)?,
                Expression::NamedNode(_) | Expression::Variable(_) => {}
                Expression::Bound(variable) => {
                    // Literal 2013 substitution has no BOUND(term) rule.
                    // Reject possible captures, while preserving body-local BOUND.
                    if exists_captures
                        .as_ref()
                        .is_some_and(|vars| vars.contains(variable))
                    {
                        return Err(Rejected(
                            "captured BOUND is outside the SPARQL 1.1 substitution profile",
                        ));
                    }
                }
                Expression::Or(a, b)
                | Expression::And(a, b)
                | Expression::Equal(a, b)
                | Expression::SameTerm(a, b)
                | Expression::Greater(a, b)
                | Expression::GreaterOrEqual(a, b)
                | Expression::Less(a, b)
                | Expression::LessOrEqual(a, b)
                | Expression::Add(a, b)
                | Expression::Subtract(a, b)
                | Expression::Multiply(a, b)
                | Expression::Divide(a, b) => {
                    pending.extend([Visit::Expression(a, scope), Visit::Expression(b, scope)]);
                }
                Expression::UnaryPlus(e) | Expression::UnaryMinus(e) | Expression::Not(e) => {
                    pending.push(Visit::Expression(e, scope))
                }
                Expression::Exists(p) => {
                    has_exists = true;
                    if profile == DatasetProfile::GraphResults {
                        return Err(Rejected("V3 EXISTS blank-node correlation is not admitted"));
                    }
                    if exists_captures.is_some() {
                        return Err(Rejected("nested EXISTS is not admitted"));
                    }
                    // LIFO exit marker keeps this context around the complete
                    // subtree, including FILTER operands and UNION branches.
                    let mut captures = std::collections::BTreeSet::new();
                    // Input scope honors subquery projection and MINUS domains;
                    // a possibly unbound variable still counts as a potential capture.
                    scope.on_in_scope_variable(|variable| {
                        captures.insert(variable);
                    });
                    exists_captures = Some(captures);
                    pending.extend([Visit::ExitExists, Visit::Pattern(p)]);
                }
                Expression::If(a, b, c) => pending.extend([
                    Visit::Expression(a, scope),
                    Visit::Expression(b, scope),
                    Visit::Expression(c, scope),
                ]),
                Expression::In(e, args) => {
                    pending.push(Visit::Expression(e, scope));
                    pending.extend(args.iter().map(|e| Visit::Expression(e, scope)));
                }
                Expression::Coalesce(args) => {
                    pending.extend(args.iter().map(|e| Visit::Expression(e, scope)))
                }
                Expression::FunctionCall(f, args) => {
                    match f {
                        Function::Now
                        | Function::Rand
                        | Function::Uuid
                        | Function::StrUuid
                        | Function::BNode
                        | Function::Triple
                        | Function::Subject
                        | Function::Predicate
                        | Function::Object
                        | Function::IsTriple
                        | Function::LangDir
                        | Function::HasLang
                        | Function::HasLangDir
                        | Function::StrLangDir => {
                            return Err(Rejected(
                                "nondeterministic or RDF 1.2 function is not admitted",
                            ));
                        }
                        Function::Custom(name)
                            if !matches!(
                                name.as_str(),
                                "http://www.w3.org/2001/XMLSchema#integer"
                                    | "http://www.w3.org/2001/XMLSchema#decimal"
                                    | "http://www.w3.org/2001/XMLSchema#float"
                                    | "http://www.w3.org/2001/XMLSchema#double"
                                    | "http://www.w3.org/2001/XMLSchema#string"
                                    | "http://www.w3.org/2001/XMLSchema#boolean"
                                    | "http://www.w3.org/2001/XMLSchema#dateTime"
                            ) =>
                        {
                            return Err(Rejected("custom function is not admitted"));
                        }
                        _ => {}
                    }
                    pending.extend(args.iter().map(|e| Visit::Expression(e, scope)));
                }
            },
            Visit::Path(p) => match p {
                PropertyPathExpression::NamedNode(_)
                | PropertyPathExpression::NegatedPropertySet(_) => {}
                // Inverse swaps endpoint roles; alternative is bag union. Neither
                // introduces the variable midpoint of a path sequence.
                PropertyPathExpression::Reverse(p) => pending.push(Visit::Path(p)),
                PropertyPathExpression::Alternative(a, b) => {
                    pending.extend([Visit::Path(a), Visit::Path(b)]);
                }
                PropertyPathExpression::ZeroOrMore(p)
                | PropertyPathExpression::OneOrMore(p)
                | PropertyPathExpression::ZeroOrOne(p) => {
                    if path_nullable(p) {
                        return Err(Rejected("nullable path composition is not admitted"));
                    }
                    pending.push(Visit::Path(p));
                }
                PropertyPathExpression::Sequence(a, b) => {
                    if path_nullable(a) || path_nullable(b) {
                        return Err(Rejected("nullable path composition is not admitted"));
                    }
                    pending.extend([Visit::Path(a), Visit::Path(b)]);
                }
            },
        }
    }
    let blank_claims = match profile {
        #[cfg(feature = "authenticated-rdf")]
        DatasetProfile::AuthenticatedRdf { blank_claims } => blank_claims,
        _ => false,
    };
    // GRAPH correlation uses scoped term identity. The engine's domain-sensitive
    // MINUS substitution does not cover graph switches or blank captures. Keep
    // the old blank-claim rule for default-only queries.
    if blank_claims && !has_graph && has_exists {
        return Err(Rejected("V3 EXISTS blank-node correlation is not admitted"));
    }
    if profile.authenticated() && has_graph && minus_in_exists {
        return Err(Rejected("MINUS inside EXISTS with GRAPH is not admitted"));
    }
    Ok(())
}

fn internal_path_node(term: &TermPattern) -> bool {
    matches!(term, TermPattern::BlankNode(node) if node.as_str().starts_with("#sparq-path#"))
}

// Parser nesting is bounded before this structural predicate runs.
fn path_nullable(path: &PropertyPathExpression) -> bool {
    use PropertyPathExpression as P;
    match path {
        P::NamedNode(_) | P::NegatedPropertySet(_) => false,
        P::ZeroOrMore(_) | P::ZeroOrOne(_) => true,
        P::Reverse(inner) | P::OneOrMore(inner) => path_nullable(inner),
        P::Sequence(left, right) => path_nullable(left) && path_nullable(right),
        P::Alternative(left, right) => path_nullable(left) || path_nullable(right),
    }
}

pub(crate) fn literal(l: &Literal) -> Result<(), Rejected> {
    if l.direction().is_some() {
        Err(Rejected("directional literals are not admitted"))
    } else if !sparq_core::temporal::year_within_capacity(
        l.value(), l.datatype().as_str(), TEMPORAL_YEAR_RANGE.0, TEMPORAL_YEAR_RANGE.1,
    ) {
        Err(Rejected("temporal year capacity"))
    } else {
        Ok(())
    }
}

fn pattern_term(term: &TermPattern, profile: DatasetProfile) -> Result<(), Rejected> {
    match term {
        TermPattern::NamedNode(_) | TermPattern::Variable(_) => Ok(()),
        // The opt-in vendored parser creates these only when lowering a fixed
        // path sequence. Its leading # is forbidden in source blank-node labels.
        // They bind existential intermediates, never RDF blank-node identities.
        TermPattern::BlankNode(_) if internal_path_node(term) || profile.graph_results() => Ok(()),
        TermPattern::Literal(l) => literal(l),
        _ => Err(Rejected(
            "query blank nodes and triple terms are not admitted",
        )),
    }
}

pub(crate) fn term_string(term: &Term) -> Result<String, Rejected> {
    match term {
        Term::NamedNode(_) => {}
        Term::Literal(l) => literal(l)?,
        _ => return Err(Rejected("blank nodes and triple terms are not admitted")),
    }
    Ok(term.to_string())
}

pub(crate) fn ordered(mut p: &GraphPattern) -> bool {
    let mut projected = false;
    loop {
        p = match p {
            GraphPattern::OrderBy { .. } => return true,
            // A second projection crosses the subquery's ToMultiset boundary.
            // Its internal ordering does not order the outer SELECT result.
            GraphPattern::Project { inner, .. } if !projected => {
                projected = true;
                inner
            }
            GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner }
            | GraphPattern::Slice { inner, .. }
            | GraphPattern::Extend { inner, .. } => inner,
            _ => return false,
        };
    }
}

/// Executes the authenticated complete input and produces its public journal.
///
/// There is no host-result witness. The guest calls this exact function, rebuilding
/// dictionary/indexes from validated source triples after checking the anchor.
///
/// # Errors
/// Rejects mismatched anchors, unsupported queries/data, or evaluation/resource errors.
pub fn evaluate(witness: &Witness) -> Result<Journal, Rejected> {
    evaluate_detailed(witness).map_err(Rejected::from)
}

/// Evaluates the same relation while retaining typed execution causes.
///
/// Request, dataset and journal encodings are identical to [`evaluate`].
/// Private execution diagnostics are discarded; a cause comes from the actual
/// engine emitter, never from a diagnostic substring.
///
/// # Errors
/// Returns an existing relation rejection, typed capacity/budget cause, or an
/// ordinary whole-query execution failure. Expression errors remain SPARQL data.
pub fn evaluate_detailed(witness: &Witness) -> Result<Journal, EvaluationError> {
    validate_request(&witness.request)?;
    let request = &witness.request;
    let commitment = dataset_commitment(&witness.dataset, &request.policy)?;
    let provenance = match request.authority {
        DatasetAuthority::VerifierAgreed {
            commitment: expected,
        } => {
            if commitment != expected {
                return Err(Rejected("complete dataset anchor mismatch").into());
            }
            Provenance::VerifierAcceptedCommitment
        }
        DatasetAuthority::HolderDeclared => Provenance::HolderDeclaredOnly,
    };
    let prepared = sparq_engine::PreparedQuery::parse(&request.query)
        .map_err(|_| Rejected("SPARQL parse rejected"))?;
    admit_query(prepared.query(), DatasetProfile::DefaultOnly)?;
    let mut dict = Dict::new();
    let mut triples = Vec::new();
    for triple in oxttl::NTriplesParser::new().for_slice(witness.dataset.ntriples.as_bytes()) {
        let triple = triple.map_err(|_| Rejected("N-Triples parse rejected"))?;
        if triples.len() >= request.policy.max_triples as usize {
            return Err(Rejected("source triple capacity").into());
        }
        let NamedOrBlankNode::NamedNode(subject) = triple.subject else {
            return Err(Rejected("dataset blank nodes are not admitted").into());
        };
        term_string(&triple.object)?;
        triples.push([
            dict.intern(&Term::NamedNode(subject)),
            dict.intern(&Term::NamedNode(triple.predicate)),
            dict.intern(&triple.object),
        ]);
    }
    let graph = Graph::from_parts(dict, triples);
    let result = execute_detailed(&graph, &prepared, request.policy.max_rows)?;
    Ok(Journal {
        version: VERSION,
        request_digest: request_digest(request)?,
        dataset_commitment: commitment,
        provenance,
        result,
    })
}

pub(crate) fn execute_detailed(
    graph: &Graph,
    prepared: &sparq_engine::PreparedQuery,
    max_rows: u32,
) -> Result<CanonicalResult, EvaluationError> {
    let budget = query_budget(max_rows);
    let result = sparq_engine::query_prepared_with_budget_detailed(graph, prepared, &budget)?;
    if result.rows.len() > max_rows as usize {
        return Err(Rejected("result row capacity").into());
    }
    let result = match prepared.query() {
        spargebra::Query::Ask { .. } => CanonicalResult::Ask(!result.rows.is_empty()),
        spargebra::Query::Select { pattern, .. } => {
            let order = if ordered(pattern) {
                RowOrder::Sequence
            } else {
                RowOrder::Bag
            };
            let mut rows = result
                .rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|t| t.as_ref().map(term_string).transpose())
                        .collect::<Result<Vec<_>, _>>()
                })
                .collect::<Result<Vec<_>, _>>()?;
            if order == RowOrder::Bag {
                rows.sort();
            }
            CanonicalResult::Select {
                variables: result.vars.iter().map(|v| v.as_str().to_owned()).collect(),
                order,
                rows,
            }
        }
        _ => return Err(Rejected("query form rejected").into()),
    };
    Ok(result)
}

pub(crate) fn query_budget(max_rows: u32) -> sparq_engine::QueryBudget {
    sparq_engine::QueryBudget {
        max_rows: Some(max_rows as usize),
        temporal_year_range: Some(TEMPORAL_YEAR_RANGE),
        strict_numeric_capacity: true,
        ebv_semantics: Some(sparq_engine::EbvSemantics::Rec2013),
        // Bound computed terms as well as row counts; this is an estimate, not RSS.
        max_bytes: Some(4 * MAX_DATASET_BYTES as usize),
        ..Default::default()
    }
}
