//! A positive algebra allowlist, shared by admission and statement selection.
use super::*;
use oxrdf::{Term, Triple, Variable};
use spargebra::{
    Query, SparqlParser,
    algebra::{Expression as E, GraphPattern as G},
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
    // Original ASK also passed the carrier's positive algebra checks at
    // both endpoints. In particular, they exclude unary sign expressions.
    let profile = zkrdf::extended_profile(method);
    let extended = profile.is_some();
    if extended && req.max_result_size == 0 {
        return Err(Rejection::ResultSize);
    }
    let query = if let Some(profile) = profile {
        zkrdf::admit(profile, &req.query)?;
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
        collect(pattern, method, &mut patterns)?;
        pattern
    };
    if let Some(answer) = result {
        match (&query, answer) {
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
                // The circuit numbers blanks before its public sort. Both
                // zkRDF matches profiles use lexical N-Triples order.
                if method.iri != sparq_zk_query::request::METHOD
                    && !matches!(
                        profile,
                        Some(sparq_zkrdf::Profile::Matches | sparq_zkrdf::Profile::TypedMatches)
                    )
                {
                    auth::check_select(&query, variables, rows)
                        .map_err(|_| Rejection::ResultForm)?;
                    return Ok(patterns);
                }
                let pattern = match pattern {
                    G::Slice {
                        inner,
                        length: Some(n),
                        ..
                    } if extended && *n == rows.len() => inner.as_ref(),
                    other => other,
                };
                let inner = match pattern {
                    G::Distinct { inner } => inner.as_ref(),
                    _ => pattern,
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
