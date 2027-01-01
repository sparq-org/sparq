//! Named graphs. A pattern in GRAPH reads the triples that all sources together have in a graph
//! of that name.
//!
//! For a constant name, everything in the GRAPH is evaluated as usual, only in that graph. For a
//! variable, [`spread`] moves the GRAPH to the triple patterns, so that each request covers all
//! graphs. Where this would mean something else, the graphs are evaluated one after the other.

use super::algebra::{certain, children, exists, expressions, nullable, predicates, scope, step};
use oxrdf::Variable;
use spargebra::algebra::{Expression as E, GraphPattern as G};
use spargebra::term::{NamedNodePattern, TriplePattern};

/// The graph that a pattern reads: the default graph, a named one, or each named one.
pub(super) type Place = Option<NamedNodePattern>;

/// Call `f` with each triple pattern in `g`, also those of paths and EXISTS, and with its graph.
/// They are in the order of the query.
/// What is in a SERVICE is no pattern for the sources. `place` is the graph around `g`.
pub(super) fn quads(g: &G, place: &Place, f: &mut impl FnMut(&Place, &TriplePattern)) {
    let mut todo = vec![(g, place.clone())];
    while let Some((g, place)) = todo.pop() {
        match g {
            G::Service { .. } => continue,
            G::Bgp { patterns } => patterns.iter().for_each(|t| f(&place, t)),
            G::Path { path, .. } => {
                // The variables of a step have nothing to do with the one of the graph.
                let any = |name: &NamedNodePattern| matches!(name, NamedNodePattern::Variable(_));
                let place = match &place {
                    Some(name) if any(name) => Some(Variable::new_unchecked("g").into()),
                    place => place.clone(),
                };
                predicates(path).into_iter().for_each(|p| f(&place, &step(p)));
            }
            _ => {}
        }
        let inside = match g {
            G::Graph { name, .. } => Some(name.clone()),
            _ => place.clone(),
        };
        let inner = expressions(g).into_iter().flat_map(exists);
        todo.extend(inner.rev().map(|g| (g, place.clone())));
        todo.extend(children(g).into_iter().rev().map(|g| (g, inside.clone())));
    }
}

/// Basic graph patterns of which each solution of `g` matches at least one. `None` if `g` can
/// have solutions without any triple. Such a pattern depends on whether its graph exists.
pub(super) fn needs(g: &G) -> Option<Vec<G>> {
    match g {
        G::Bgp { patterns } if !patterns.is_empty() => Some(vec![g.clone()]),
        G::Path { path, .. } if !nullable(path) => {
            let steps = predicates(path).into_iter().map(|p| G::Bgp {
                patterns: vec![step(p)],
            });
            Some(steps.collect())
        }
        G::Join { left, right } | G::Lateral { left, right } => {
            needs(left).or_else(|| needs(right))
        }
        G::Union { left, right } => Some([needs(left)?, needs(right)?].concat()),
        G::LeftJoin { left, .. } | G::Minus { left, .. } => needs(left),
        G::Group { variables, .. } if variables.is_empty() => None,
        G::Filter { inner, .. }
        | G::Extend { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. }
        | G::Group { inner, .. } => needs(inner),
        G::Bgp { .. }
        | G::Path { .. }
        | G::Values { .. }
        | G::Graph { .. }
        | G::Service { .. } => None,
    }
}

/// Whether the text of `g` has the variable anywhere.
pub(super) fn uses(g: &G, v: &str) -> bool {
    let end = |rest: &str| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    let text = g.to_string();
    let mut after = text.split('?').skip(1).filter_map(|rest| rest.strip_prefix(v));
    after.any(end)
}

/// `GRAPH ?name { g }` with the GRAPH around the basic graph patterns only, if that means the
/// same: the solutions of all graphs together, each with its graph.
pub(super) fn spread(name: &Variable, g: &G) -> Option<G> {
    let whole = matches!(g, G::Bgp { patterns } if !patterns.is_empty());
    // In the GRAPH, the variable has no value. Around the triple patterns it has one.
    (whole || !uses(g, name.as_str())).then(|| each(name, g))?
}

fn each(name: &Variable, g: &G) -> Option<G> {
    let of = |g: &G| each(name, g).map(Box::new);
    Some(match g {
        G::Bgp { patterns } if !patterns.is_empty() => G::Graph {
            name: name.clone().into(),
            inner: Box::new(g.clone()),
        },
        G::Join { left, right } => match (pure(left), pure(right)) {
            (true, true) => return None,
            (true, false) => G::Join {
                left: left.clone(),
                right: of(right)?,
            },
            (false, true) => G::Join {
                left: of(left)?,
                right: right.clone(),
            },
            (false, false) => G::Join {
                left: of(left)?,
                right: of(right)?,
            },
        },
        G::Union { left, right } => G::Union {
            left: of(left)?,
            right: of(right)?,
        },
        G::LeftJoin {
            left,
            right,
            expression,
        } => G::LeftJoin {
            left: of(left)?,
            right: if pure(right) { right.clone() } else { of(right)? },
            expression: match expression {
                Some(e) => Some(value(name, e)?),
                None => None,
            },
        },
        G::Minus { left, right } => {
            let shown = scope(right);
            if !scope(left).iter().any(|v| shown.contains(v)) {
                // Without a common variable, nothing is taken away.
                return each(name, left);
            }
            if certain(left, false).is_disjoint(&certain(right, false)) {
                return None;
            }
            G::Minus {
                left: of(left)?,
                right: if pure(right) { right.clone() } else { of(right)? },
            }
        }
        G::Filter { expr, inner } => G::Filter {
            expr: value(name, expr)?,
            inner: of(inner)?,
        },
        G::Extend {
            inner,
            variable,
            expression,
        } => G::Extend {
            inner: of(inner)?,
            variable: variable.clone(),
            expression: value(name, expression)?,
        },
        // Without a LIMIT, the order gets lost at the end of the GRAPH.
        G::OrderBy { inner, .. } => return each(name, inner),
        G::Project { inner, variables } => G::Project {
            inner: of(inner)?,
            variables: [&variables[..], std::slice::from_ref(name)].concat(),
        },
        G::Distinct { inner } => G::Distinct { inner: of(inner)? },
        G::Reduced { inner } => G::Reduced { inner: of(inner)? },
        G::Group {
            inner,
            variables,
            aggregates,
        } if !variables.is_empty() && expressions(g).into_iter().all(|e| exists(e).is_empty()) => {
            G::Group {
                inner: of(inner)?,
                variables: [&variables[..], std::slice::from_ref(name)].concat(),
                aggregates: aggregates.clone(),
            }
        }
        _ => return None,
    })
}

/// The same for the patterns of the EXISTS in `e`.
fn value(name: &Variable, e: &E) -> Option<E> {
    let of = |e: &E| value(name, e).map(Box::new);
    Some(match e {
        e if exists(e).into_iter().all(pure) => e.clone(),
        E::Exists(g) => E::Exists(Box::new(each(name, g)?)),
        E::And(a, b) => E::And(of(a)?, of(b)?),
        E::Or(a, b) => E::Or(of(a)?, of(b)?),
        E::Not(a) => E::Not(of(a)?),
        _ => return None,
    })
}

/// Whether `g` reads no data at all.
fn pure(g: &G) -> bool {
    let mut pure = true;
    super::walk(g, &mut |g| {
        pure &= match g {
            G::Bgp { patterns } => patterns.is_empty(),
            G::Path { .. } | G::Graph { .. } | G::Service { .. } => false,
            _ => true,
        }
    });
    pure
}

/// `g` without the GRAPH in it, and its graph, if `g` is one basic graph pattern in one graph,
/// with modifiers and filters around it.
pub(super) fn lift(mut g: G) -> (G, Place) {
    let mut at = &mut g;
    loop {
        match at {
            G::Slice { inner, .. }
            | G::Project { inner, .. }
            | G::OrderBy { inner, .. }
            | G::Filter { inner, .. } => at = inner,
            G::Graph { name, inner }
                if matches!(name, NamedNodePattern::NamedNode(_))
                    || matches!(**inner, G::Bgp { .. }) =>
            {
                let name = name.clone();
                *at = std::mem::take(&mut **inner);
                return (g, Some(name));
            }
            _ => return (g, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::algebra::tests::{pattern, query};
    use super::*;

    #[test]
    fn the_graph_of_each_pattern() {
        let g = pattern(
            "GRAPH ?x { ?x :a/:b+ ?y } GRAPH :g { ?s :c+ ?o . ?s :d ?o } ?s :e+ ?o \
             SERVICE :m { ?s :f ?o } FILTER EXISTS { ?s :h ?o GRAPH ?z { ?s :i ?o } }",
        );
        let mut found = Vec::new();
        quads(&g, &None, &mut |place, t| {
            let place = place.as_ref().map_or_else(String::new, ToString::to_string);
            found.push(format!("{place} {}", t.predicate));
        });
        found.sort();
        let expected = [
            " <urn:e>", " <urn:h>", "<urn:g> <urn:c>", "<urn:g> <urn:d>",
            // The variable of the graph is not one end of the path.
            "?g <urn:b>", "?x <urn:a>", "?z <urn:i>",
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn patterns_that_need_a_triple() {
        for (text, expected) in [
            ("SELECT * { ?s :p ?o }", true),
            ("SELECT * { ?s :p+ ?o }", true),
            ("SELECT * { ?s :p* ?o }", false),
            ("SELECT * { :a :p ?o OPTIONAL { ?o :q ?x } }", true),
            ("SELECT * { { ?s :p ?o } UNION {} }", false),
            ("SELECT ?s (COUNT(*) AS ?n) { ?s :p ?o } GROUP BY ?s", true),
            ("SELECT (COUNT(*) AS ?n) { ?s :p ?o }", false),
        ] {
            assert_eq!(needs(&query(text)).is_some(), expected, "{text}");
        }
    }

    #[test]
    fn a_name_is_not_a_part_of_another() {
        let g = pattern("?sx :p ?s_ . ?x ?s1 \"?y\"");
        assert!(!uses(&g, "s"));
        assert!(uses(&g, "sx") && uses(&g, "s_") && uses(&g, "s1"));
        assert!(uses(&pattern("?x :p ?s"), "s"));
    }

    /// `GRAPH ?g` goes to the triple patterns.
    #[test]
    fn spread_means_the_same() {
        for (before, after) in [
            (
                "?s :p ?o { SELECT ?o { ?o :q ?x } }",
                "GRAPH ?g { ?s :p ?o } { SELECT ?o ?g { GRAPH ?g { ?o :q ?x } } }",
            ),
            ("?s :p ?o VALUES ?s { :a }", "GRAPH ?g { ?s :p ?o } VALUES ?s { :a }"),
            ("VALUES ?s { :a } ?s :p ?o", "VALUES ?s { :a } GRAPH ?g { ?s :p ?o }"),
            (
                "{ ?s :p ?o } UNION { ?s :q ?o }",
                "{ GRAPH ?g { ?s :p ?o } } UNION { GRAPH ?g { ?s :q ?o } }",
            ),
            (
                "?s :p ?o OPTIONAL { ?s :q ?x FILTER(?x > ?o) }",
                "GRAPH ?g { ?s :p ?o } OPTIONAL { GRAPH ?g { ?s :q ?x } FILTER(?x > ?o) }",
            ),
            (
                "?s :p ?o OPTIONAL { VALUES ?x { :a } }",
                "GRAPH ?g { ?s :p ?o } OPTIONAL { VALUES ?x { :a } }",
            ),
            (
                "?s :p ?o MINUS { ?s :q ?x }",
                "GRAPH ?g { ?s :p ?o } MINUS { GRAPH ?g { ?s :q ?x } }",
            ),
            ("?s :p ?o MINUS { ?x :q ?y }", "GRAPH ?g { ?s :p ?o }"),
            ("?s :p ?o BIND(STR(?o) AS ?x)", "GRAPH ?g { ?s :p ?o } BIND(STR(?o) AS ?x)"),
            ("?s :p ?o FILTER(?o > 1)", "GRAPH ?g { ?s :p ?o } FILTER(?o > 1)"),
            (
                "?s :p ?o FILTER(!EXISTS { ?s :q ?x } && (?o > 1 || EXISTS { ?s :r ?x }))",
                "GRAPH ?g { ?s :p ?o } FILTER(!EXISTS { GRAPH ?g { ?s :q ?x } } && \
                 (?o > 1 || EXISTS { GRAPH ?g { ?s :r ?x } }))",
            ),
            (
                "?s :p ?o FILTER EXISTS { VALUES ?o { 1 } }",
                "GRAPH ?g { ?s :p ?o } FILTER EXISTS { VALUES ?o { 1 } }",
            ),
            ("SELECT ?s { ?s :p ?o }", "SELECT ?s ?g { GRAPH ?g { ?s :p ?o } }"),
            ("SELECT DISTINCT ?s { ?s :p ?o }", "SELECT DISTINCT ?s ?g { GRAPH ?g { ?s :p ?o } }"),
            ("SELECT REDUCED ?s { ?s :p ?o }", "SELECT REDUCED ?s ?g { GRAPH ?g { ?s :p ?o } }"),
            ("SELECT ?s { ?s :p ?o } ORDER BY ?o", "SELECT ?s ?g { GRAPH ?g { ?s :p ?o } }"),
        ] {
            let name = Variable::new_unchecked("g");
            let found = spread(&name, &pattern(&format!("{{ {before} }}")));
            assert_eq!(found, Some(pattern(&format!("{{ {after} }}"))), "{before}");
        }
        let grouped = "SELECT ?s (COUNT(*) AS ?n) { ?s :p ?o } GROUP BY ?s";
        let found = spread(&Variable::new_unchecked("g"), &query(grouped)).unwrap().to_string();
        assert!(found.contains("GROUP BY ?s ?g"), "{found}");
        // Its solutions depend on which graphs exist, or it is not the same in one of them.
        for text in [
            "{}",
            "VALUES ?s { :a } VALUES ?o { 1 }",
            "{} UNION { ?s :p ?o }",
            "?s :p* ?o",
            "?s :p ?g OPTIONAL { ?s :q ?o }",
            "?s :p ?o MINUS { ?x :q ?y OPTIONAL { ?s :r ?y } }",
            "?s :p ?o FILTER(EXISTS { ?s :q ?x } = ?o)",
            "SELECT ?s { ?s :p ?o } LIMIT 1",
            "SELECT (COUNT(*) AS ?n) { ?s :p ?o }",
            "SELECT ?s (SUM(?o + EXISTS { ?s :q ?x }) AS ?n) { ?s :p ?o } GROUP BY ?s",
        ] {
            let name = Variable::new_unchecked("g");
            assert_eq!(spread(&name, &pattern(&format!("{{ {text} }}"))), None, "{text}");
        }
    }

    #[test]
    fn one_graph_around_the_pattern() {
        for (text, name) in [
            ("GRAPH ?g { ?s :p ?o } FILTER(?o > 1)", Some("?g")),
            ("GRAPH :g { ?s :p ?o OPTIONAL { ?s :q ?x } }", Some("<urn:g>")),
            // Each graph has its own solutions.
            ("GRAPH ?g { ?s :p ?o OPTIONAL { ?s :q ?x } }", None),
            ("?s :p ?o", None),
        ] {
            let g = pattern(text);
            let (inner, place) = lift(g.clone());
            assert_eq!(place.map(|name| name.to_string()).as_deref(), name, "{text}");
            assert_eq!(inner == g, name.is_none(), "{text}");
        }
    }
}
