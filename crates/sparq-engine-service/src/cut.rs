//! Notices an answer that isn't whole. Virtuoso, which runs DBpedia, stops at a number of solutions
//! or after a time, and still reports a success. Only its headers tell.

use super::SERVICE_CUT_MARKER;
use spargebra::algebra::GraphPattern;
use spargebra::term::NamedNodePattern;
use spargebra::{Query, SparqlParser};

/// An error if the headers of the endpoint say that it left out solutions of `query`.
pub(super) fn check<'a>(
    endpoint: &str,
    query: &str,
    status: u16,
    header: impl Fn(&'static str) -> Option<&'a str>,
) -> Result<(), String> {
    // The administrator can choose another status than 206 (`HTTP_ANYTIME_STATUS`).
    if status == 206 || header("X-SQL-State").is_some_and(|state| state.trim() == "S1TAT") {
        return Err(format!(
            "SERVICE: endpoint {endpoint} ran out of time and returned only a part of the answer"
        ));
    }
    // Virtuoso sends this header if it found as many solutions as it returns at most.
    let Some(limit) = header("X-SPARQL-MaxRows").and_then(|n| n.trim().parse::<usize>().ok())
    else {
        return Ok(());
    };
    match SparqlParser::new().parse_query(query) {
        Ok(Query::Select { pattern, .. }) if at_most(&pattern).is_some_and(|n| n <= limit) => {
            Ok(())
        }
        _ => Err(format!(
            "SERVICE: endpoint {endpoint} {SERVICE_CUT_MARKER} of {limit} solutions \
             (a SELECT with a LIMIT inside SERVICE asks for a part)"
        )),
    }
}

/// How many solutions `p` can have, if its form gives a bound.
fn at_most(p: &GraphPattern) -> Option<usize> {
    use GraphPattern as G;
    match p {
        G::Slice { inner, length, .. } => at_most(inner).into_iter().chain(*length).min(),
        G::Values { bindings, .. } => Some(bindings.len()),
        G::Bgp { patterns } if patterns.is_empty() => Some(1),
        G::Group { variables, .. } if variables.is_empty() => Some(1),
        G::Group { inner, .. }
        | G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::OrderBy { inner, .. }
        | G::Filter { inner, .. }
        | G::Extend { inner, .. }
        | G::Minus { left: inner, .. }
        | G::Graph {
            name: NamedNodePattern::NamedNode(_),
            inner,
        } => at_most(inner),
        G::Join { left, right } | G::Lateral { left, right } => {
            at_most(left)?.checked_mul(at_most(right)?)
        }
        G::LeftJoin { left, right, .. } => at_most(left)?.checked_mul(at_most(right)?.max(1)),
        G::Union { left, right } => at_most(left)?.checked_add(at_most(right)?),
        G::Bgp { .. } | G::Path { .. } | G::Graph { .. } | G::Service { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The result for an endpoint that returns at most `limit` solutions.
    fn limited(limit: &str, query: &str) -> Result<(), String> {
        check("http://e/", query, 200, |name| {
            (name == "X-SPARQL-MaxRows").then_some(limit)
        })
    }

    #[test]
    fn a_request_with_fewer_solutions_than_the_limit_is_whole() {
        // The most solutions of each pattern.
        for (group, most) in [
            ("{ SELECT * { ?s ?p ?o } LIMIT 6 }", 6),
            ("{ SELECT DISTINCT ?s { ?s ?p ?o } ORDER BY ?s LIMIT 6 }", 6),
            (
                "{ SELECT * { { SELECT * { ?s ?p ?o } LIMIT 6 } } LIMIT 7 }",
                6,
            ),
            ("{ SELECT * { VALUES ?s { 1 2 3 } } OFFSET 1 }", 3),
            ("VALUES ?s { 1 2 3 } { SELECT * { ?s ?p ?o } LIMIT 5 }", 15),
            ("{ SELECT (COUNT(*) AS ?n) { ?s ?p ?o } }", 1),
            (
                "{ SELECT ?s (COUNT(*) AS ?n) { VALUES ?s { 1 2 3 } } GROUP BY ?s }",
                3,
            ),
            ("VALUES ?s { 1 2 3 } BIND(?s + 1 AS ?t) FILTER(?t > 2)", 3),
            ("VALUES ?s { 1 2 3 } OPTIONAL { VALUES ?t { 1 2 } }", 6),
            ("VALUES ?s { 1 2 3 } OPTIONAL { VALUES ?t {} }", 3),
            ("VALUES ?s { 1 2 3 } MINUS { ?s ?p ?o }", 3),
            ("{ VALUES ?s { 1 2 3 } } UNION { VALUES ?s { 4 5 } }", 5),
            ("GRAPH <http://g/> { VALUES ?s { 1 2 3 } }", 3),
            ("", 1),
        ] {
            let query = format!("SELECT * {{ {group} }}");
            assert_eq!(limited(&most.to_string(), &query), Ok(()), "{group}");
            assert!(limited(&(most - 1).to_string(), &query).is_err(), "{group}");
        }
        for endless in [
            "?s ?p ?o",
            "?s <http://p>* ?o",
            "GRAPH ?g { VALUES ?s { 1 } }",
            "VALUES ?s { 1 } ?s ?p ?o",
            "VALUES ?s { 1 } OPTIONAL { ?s ?p ?o }",
            "{ VALUES ?s { 1 } } UNION { ?s ?p ?o }",
            "{ SELECT ?s { ?s ?p ?o } GROUP BY ?s }",
        ] {
            assert!(
                limited("1000", &format!("SELECT * {{ {endless} }}")).is_err(),
                "{endless}"
            );
        }
    }

    #[test]
    fn the_errors_name_the_endpoint() {
        let all = "SELECT * { ?s ?p ?o }";
        assert_eq!(
            limited(" 10 ", all).unwrap_err(),
            "SERVICE: endpoint http://e/ cut the answer off at its limit of 10 solutions \
             (a SELECT with a LIMIT inside SERVICE asks for a part)"
        );
        assert_eq!(limited("many", all), Ok(()));
        let state = |status, state| {
            check("http://e/", all, status, |name| {
                (name == "X-SQL-State").then_some(state)
            })
        };
        let late =
            "SERVICE: endpoint http://e/ ran out of time and returned only a part of the answer";
        assert_eq!(state(200, "S1TAT").unwrap_err(), late);
        assert_eq!(state(206, "").unwrap_err(), late);
        assert_eq!(state(200, "00000"), Ok(()));
    }
}
