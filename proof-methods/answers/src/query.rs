//! A positive algebra allowlist, shared by admission and statement selection.
use super::*;
use oxrdf::{Term, Triple, Variable};
use spargebra::{
    Query, SparqlParser,
    algebra::{Expression as E, GraphPattern as G, OrderExpression},
    term::{NamedNodePattern, TermPattern, TriplePattern},
};
use sparq_proved_evaluator_model::authenticated_rdf as auth;

/// Parse a query under the SPARQL 1.2 rules that every method shares.
fn algebra(query: &str) -> Outcome<Query> {
    auth::check_query(query).map_err(|_| Rejection::UnsupportedQuery)?;
    SparqlParser::new()
        .parse_query(query)
        .map_err(|_| Rejection::UnsupportedQuery)
}

pub(crate) fn parse(query: &str) -> Outcome<Query> {
    let query = algebra(query)?;
    if query.dataset().is_some() || !matches!(query, Query::Ask { .. } | Query::Select { .. }) {
        return Err(Rejection::UnsupportedQuery);
    }
    Ok(query)
}

pub(crate) fn check(
    req: &Request,
    method: &Declaration,
    result: Option<&Answer>,
) -> Outcome<Vec<TriplePattern>> {
    let exact =
        method.iri == sparq_zk_exact::METHOD && method.suite == sparq_merkle_suite::columns::SUITE;
    // Original ASK also passed the carrier's positive algebra checks at
    // both endpoints. In particular, they exclude unary sign expressions.
    let profile = zkrdf::extended_profile(method);
    let extended = profile.is_some();
    if exact {
        // The shared rules come first, so a refused query is not a size error.
        auth::check_query(&req.query).map_err(|_| Rejection::UnsupportedQuery)?;
        let plan = sparq_zk_exact::Plan::bounded(&req.query, 1, req.max_result_size).map_err(
            |e| match e {
                sparq_zk_exact::Error::Capacity => Rejection::Capacity,
                _ => Rejection::UnsupportedQuery,
            },
        )?;
        if method.parameters.get("dataConditions") != exact::parameter(plan.conditions()).as_ref() {
            return Err(Rejection::NeededConditions(
                sparq_zk_exact::ConditionSet::new(plan.conditions()),
            ));
        }
    } else if let Some(profile) = profile {
        if req.max_result_size == 0 {
            return Err(Rejection::ResultSize);
        }
        zkrdf::admit(profile, &req.query)?;
    }
    let query = if exact || extended {
        algebra(&req.query)?
    } else {
        parse(&req.query)?
    };
    let mut patterns = Vec::new();
    // Only the pinned masked-view extension can prove an individual projection.
    // Its native allowlist also runs inside the proof and verification calls.
    let pattern = if extended {
        match &query {
            Query::Ask { pattern, .. }
            | Query::Select { pattern, .. }
            | Query::Construct { pattern, .. } => pattern,
            _ => return Err(Rejection::UnsupportedQuery),
        }
    } else {
        let pattern = admitted_pattern(method, &query)?;
        if matches!(query, Query::Select { .. }) && !projected_order(pattern) {
            return Err(Rejection::UnsupportedQuery);
        }
        if !exact {
            collect(pattern, method, &mut patterns)?;
        }
        pattern
    };
    if let Some(answer) = result {
        match (&query, answer) {
            (Query::Construct { .. }, Answer::Construct { nquads }) if exact => {
                let g = sparq_zk_exact::Construct::from_nquads(nquads)
                    .map_err(|_| Rejection::ResultForm)?;
                if g.len() > req.max_result_size as usize {
                    return Err(Rejection::ResultSize);
                }
            }
            (Query::Ask { .. }, Answer::Ask(value)) => {
                if method.result_kind == ResultKind::Contained && !value {
                    return Err(Rejection::RequiresCompleteDataset);
                }
            }
            (Query::Construct { .. }, Answer::Construct { nquads }) if extended => {
                if nquads.is_empty() {
                    return Err(Rejection::ResultForm);
                }
                if nquads.lines().count() > req.max_result_size as usize {
                    return Err(Rejection::ResultSize);
                }
            }
            (Query::Select { .. }, Answer::Select { variables, rows }) => {
                if rows.len() > req.max_result_size as usize {
                    return Err(Rejection::ResultSize);
                }
                if method.disclosure == Disclosure::MaskedStatements
                    && (rows.is_empty() || rows.iter().flatten().any(Option::is_none))
                {
                    return Err(Rejection::ResultForm);
                }
                // Authenticated matches fill the limit or refuse.
                if extended
                    && matches!(pattern, G::Slice { length, .. } if *length != Some(rows.len()))
                {
                    return Err(Rejection::ResultForm);
                }
                // The circuit numbers blanks before its public sort. The ordered
                // and typed matches keep the row sequence of their proofs.
                let own_form = [
                    sparq_zk_query::request::METHOD,
                    sparq_zkrdf::matches_iri(),
                    sparq_zkrdf::typed_matches_iri(),
                ];
                if !own_form.contains(&method.iri) {
                    // The exact method declares its own ORDER BY sequence.
                    let check = if exact {
                        auth::check_select_with_method_order
                    } else {
                        auth::check_select
                    };
                    check(&query, variables, rows).map_err(|_| Rejection::ResultForm)?;
                    return Ok(patterns);
                }
                let inner = match pattern {
                    G::Slice { inner, .. } if extended => inner.as_ref(),
                    _ => pattern,
                };
                let inner = match inner {
                    G::Distinct { inner } => inner.as_ref(),
                    _ => inner,
                };
                let G::Project {
                    variables: expected,
                    ..
                } = inner
                else {
                    return Err(Rejection::ResultForm);
                };
                if !expected
                    .iter()
                    .map(|v| v.as_str())
                    .eq(variables.iter().map(String::as_str))
                    || rows.iter().any(|row| {
                        row.len() != variables.len()
                            || row.iter().flatten().any(|s| {
                                s.trim_start().starts_with("<<")
                                    || !s.parse::<Term>().is_ok_and(|t| t.to_string() == *s)
                            })
                    })
                {
                    return Err(Rejection::ResultForm);
                }
            }
            _ => return Err(Rejection::ResultForm),
        }
    }
    Ok(patterns)
}

// An outermost DISTINCT or REDUCED can order only by its result variables.
// Any other key could give the copies of one row different positions.
fn projected_order(mut pattern: &G) -> bool {
    while let G::Slice { inner, .. } = pattern {
        pattern = inner;
    }
    let (G::Distinct { inner } | G::Reduced { inner }) = pattern else {
        return true;
    };
    let G::Project { inner, variables } = inner.as_ref() else {
        return true;
    };
    let G::OrderBy { expression, .. } = inner.as_ref() else {
        return true;
    };
    expression.iter().all(|key| {
        let (OrderExpression::Asc(key) | OrderExpression::Desc(key)) = key;
        matches!(key, E::Variable(v) if variables.contains(v))
    })
}

fn admitted_pattern<'a>(method: &Declaration, query: &'a Query) -> Outcome<&'a G> {
    // Query profiles describe algebra. The method determines which result
    // can be established for each query form, even when profiles coincide.
    let pattern = match (method.is_open_world(), method.result_kind, query) {
        (true, ResultKind::Contained, Query::Ask { pattern, .. }) => {
            // ASK has one implicit projection. A further projection is a subquery.
            match pattern {
                G::Project { inner, .. } => inner.as_ref(),
                _ => pattern,
            }
        }
        (true, ResultKind::Contained, Query::Select { .. }) => {
            return Err(Rejection::RequiresCompleteDataset);
        }
        (false, ResultKind::Exact, Query::Construct { pattern, .. })
            if method.iri == sparq_zk_exact::METHOD =>
        {
            pattern
        }
        (false, ResultKind::Exact, Query::Ask { pattern, .. } | Query::Select { pattern, .. }) => {
            pattern
        }
        _ => return Err(Rejection::UnsupportedQuery),
    };
    Ok(pattern)
}

fn collect(g: &G, method: &Declaration, out: &mut Vec<TriplePattern>) -> Outcome<()> {
    match g {
        G::Bgp { patterns } => {
            if patterns
                .iter()
                .any(|p| matches!(p.object, TermPattern::Triple(_)))
            {
                return Err(Rejection::UnsupportedQuery);
            }
            out.extend_from_slice(patterns);
        }
        G::Extend { inner, .. } => {
            collect(inner, method, out)?;
            return Err(Rejection::UnsupportedQuery);
        }
        G::Project { .. } | G::Distinct { .. } if method.result_kind == ResultKind::Contained => {
            return Err(Rejection::UnsupportedQuery);
        }
        // Only the verifier supplies this graph. Its patterns (even wildcards)
        // do not require disclosure of any optional credential statements.
        G::Graph {
            name: NamedNodePattern::NamedNode(n),
            inner,
        } if n.as_str() == sparq_zk_query::credential::VERIFIED_ISSUERS => {
            collect(inner, method, &mut Vec::new())?
        }
        G::Project { inner, .. } | G::Distinct { inner } | G::Graph { inner, .. } => {
            collect(inner, method, out)?
        }
        G::Minus { .. } if method.is_open_world() => {
            return Err(Rejection::RequiresCompleteDataset);
        }
        G::Join { left, right } | G::Union { left, right } | G::Minus { left, right } => {
            collect(left, method, out)?;
            collect(right, method, out)?;
        }
        G::Filter { inner, expr } => {
            collect(inner, method, out)?;
            expression(expr, inner, method, out)?;
        }
        G::LeftJoin { .. } | G::Group { .. } | G::Slice { .. } if method.is_open_world() => {
            return Err(Rejection::RequiresCompleteDataset);
        }
        _ => return Err(Rejection::UnsupportedQuery),
    }
    Ok(())
}

// A FILTER over a selective view may only use variables bound in every
// solution of its input. Both branches of a UNION must bind the variable.
fn certainly_bound(input: &G, variable: &Variable) -> bool {
    match input {
        G::Bgp { .. } => {
            let mut bound = false;
            input.on_in_scope_variable(|v| bound |= v == variable);
            bound
        }
        G::Graph { name, inner } => {
            matches!(name, NamedNodePattern::Variable(v) if v == variable)
                || certainly_bound(inner, variable)
        }
        G::Filter { inner, .. } => certainly_bound(inner, variable),
        G::Join { left, right } => {
            certainly_bound(left, variable) || certainly_bound(right, variable)
        }
        G::Union { left, right } => {
            certainly_bound(left, variable) && certainly_bound(right, variable)
        }
        _ => false,
    }
}

fn expression(e: &E, input: &G, method: &Declaration, out: &mut Vec<TriplePattern>) -> Outcome<()> {
    match e {
        E::Variable(v)
            if (method.disclosure == Disclosure::MatchingStatements
                || method.suite == sd::SUITE)
                && !certainly_bound(input, v) =>
        {
            Err(Rejection::UnsupportedQuery)
        }
        E::Variable(_) | E::NamedNode(_) | E::Literal(_) => Ok(()),
        E::Greater(a, b)
        | E::Less(a, b)
        | E::GreaterOrEqual(a, b)
        | E::LessOrEqual(a, b)
        | E::Equal(a, b)
        | E::And(a, b)
        | E::Or(a, b) => {
            expression(a, input, method, out)?;
            expression(b, input, method, out)
        }
        E::Not(a) => expression(a, input, method, out),
        E::Exists(_) if method.is_open_world() => Err(Rejection::RequiresCompleteDataset),
        E::Exists(inner) => collect(inner, method, out),
        _ => Err(Rejection::UnsupportedQuery),
    }
}

pub(crate) fn matches(p: &TriplePattern, t: &Triple) -> bool {
    let term = |pattern: &TermPattern, value: &Term| match pattern {
        TermPattern::NamedNode(n) => matches!(value,Term::NamedNode(v) if v==n),
        TermPattern::Literal(n) => matches!(value,Term::Literal(v) if v==n),
        TermPattern::BlankNode(_) | TermPattern::Variable(_) => true,
        TermPattern::Triple(_) => false,
    };
    let subject = Term::from(t.subject.clone());
    if p.subject == p.object && subject != t.object {
        return false;
    }
    let pred = match &p.predicate {
        NamedNodePattern::NamedNode(n) => n == &t.predicate,
        NamedNodePattern::Variable(v) => {
            let same = |p: &TermPattern| matches!(p, TermPattern::Variable(var) if var == v);
            let is_pred = |value: &Term| matches!(value, Term::NamedNode(n) if n == &t.predicate);
            (!same(&p.subject) || is_pred(&subject)) && (!same(&p.object) || is_pred(&t.object))
        }
    };
    pred && term(&p.subject, &subject) && term(&p.object, &t.object)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_world_admission_follows_the_declaration_across_method_iris() {
        let ask = SparqlParser::new().parse_query("ASK { ?s ?p ?o }").unwrap();
        let select = SparqlParser::new()
            .parse_query("SELECT * { ?s ?p ?o }")
            .unwrap();
        for mut method in [SelectiveDisclosure.declaration(), ZkRdf.declaration()] {
            method.iri = "urn:other:method";
            admitted_pattern(&method, &ask).unwrap();
            assert_eq!(
                admitted_pattern(&method, &select),
                Err(Rejection::RequiresCompleteDataset)
            );
            method.result_kind = ResultKind::Exact;
            assert_eq!(
                admitted_pattern(&method, &ask),
                Err(Rejection::UnsupportedQuery)
            );
        }
    }
}

#[test]
fn exact_answers_follow_the_shared_query_rules() {
    let mut method = ZkRdf.declaration();
    method.iri = sparq_zk_exact::METHOD;
    method.suite = sparq_merkle_suite::columns::SUITE;
    method.result_kind = ResultKind::Exact;
    method.disclosure = Disclosure::OnlyResult;
    let checked = |query: &str| {
        let request = Request {
            query: query.into(),
            challenge: [0; 32],
            audience: "urn:audience".into(),
            valid_from: 0,
            valid_until: 1,
            max_presentation_bytes: 1 << 20,
            max_result_size: 4,
            keys: Vec::new(),
            modes: Vec::new(),
            methods: Vec::new(),
            commitment: None,
            required_checks: Vec::new(),
        };
        check(&request, &method, None).map(drop)
    };
    for query in [
        "ASK { ?s <urn:p> ?o MINUS { ?s <urn:q> ?z } }",
        "ASK { ?s <urn:p> ?o FILTER EXISTS { ?s <urn:q> ?z } }",
        "VERSION '1.2' ASK { ?s <urn:p> ?o }",
    ] {
        assert_eq!(checked(query), Ok(()), "{query}");
    }
    for query in [
        "ASK { ?s <urn:p> ?o FILTER EXISTS { ?s <urn:q> ?z MINUS { ?s <urn:r> ?z } } }",
        "ASK { ?s <urn:p> ?o FILTER NOT EXISTS { ?s <urn:q> ?z MINUS { ?s <urn:r> ?z } } }",
        "VERSION '1.1' ASK { ?s <urn:p> ?o }",
    ] {
        assert_eq!(checked(query), Err(Rejection::UnsupportedQuery), "{query}");
    }
}

#[test]
fn distinct_orders_only_by_result_variables() {
    let admitted = |query: &str| match SparqlParser::new().parse_query(query).unwrap() {
        Query::Select { pattern, .. } => projected_order(&pattern),
        _ => unreachable!(),
    };
    for query in [
        "SELECT DISTINCT ?x { ?x <urn:p> ?y } ORDER BY ?x LIMIT 1",
        "SELECT DISTINCT * { ?x <urn:p> ?y } ORDER BY DESC(?y) ?x",
        "SELECT DISTINCT (STR(?y) AS ?z) { ?x <urn:p> ?y } ORDER BY ASC(?z)",
        "SELECT ?x { ?x <urn:p> ?y } ORDER BY STR(?y) LIMIT 1",
        "SELECT DISTINCT ?x { ?x <urn:p> ?y } LIMIT 1 OFFSET 1",
        "SELECT ?x { { SELECT DISTINCT ?x { ?x <urn:p> ?y } ORDER BY ?y } }",
    ] {
        assert!(admitted(query), "{query}");
    }
    for query in [
        "SELECT DISTINCT ?x { ?x <urn:p> ?y } ORDER BY ?y LIMIT 1",
        "SELECT DISTINCT ?x { ?x <urn:p> ?y } ORDER BY ?x ?y",
        "SELECT REDUCED ?x { ?x <urn:p> ?y } ORDER BY DESC(?y)",
        "SELECT DISTINCT ?x { ?x <urn:p> ?y } ORDER BY STR(?x)",
    ] {
        assert!(!admitted(query), "{query}");
    }
}
