// AUTHORED-BY Codex GPT-6
//! Generate one path expression, then render it in the same surrounding pattern for
//! each engine. The ordinary SELECT projection keeps intermediate nodes private.

use super::{Case, Rng};

const GRAPH: &str = "http://ex/routes";
const EDGES: &str = include_str!("path-edges.nt");

fn data(rng: &mut Rng) -> String {
    // The first block supplies a cycle, two labels for n0 → n1, and two routes
    // n0 → n3 through different midpoints. Sample additional edges independently.
    // All four nodes occur, including when a path can match zero steps.
    let (base, more) = EDGES.split_once("\n\n").unwrap();
    let mut graph = format!("{base}\n");
    for edge in more.lines() {
        if rng.chance(1, 5) {
            graph.push_str(edge);
            graph.push('\n');
        }
    }
    graph
}

enum Path {
    Edge(&'static str),
    Negated(&'static str, &'static str),
    Reverse(Box<Path>),
    Sequence(Box<Path>, Box<Path>),
    Alternative(Box<Path>, Box<Path>),
    Repeat(Box<Path>, char),
}

impl Path {
    fn random(rng: &mut Rng, depth: u8) -> Self {
        let predicate = |r: &mut Rng| if r.chance(1, 2) { "ex:p" } else { "ex:q" };
        if depth == 0 {
            return if rng.chance(1, 6) {
                Self::Negated(predicate(rng), predicate(rng))
            } else {
                Self::Edge(predicate(rng))
            };
        }
        let child = |r: &mut Rng| Box::new(Self::random(r, depth - 1));
        match rng.below(9) {
            0 => Self::Reverse(child(rng)),
            1 | 2 => Self::Sequence(child(rng), child(rng)),
            3 | 4 => Self::Alternative(child(rng), child(rng)),
            5 => Self::Repeat(child(rng), '?'),
            6 => Self::Repeat(child(rng), '*'),
            7 => Self::Repeat(child(rng), '+'),
            _ => Self::random(rng, 0),
        }
    }

    fn expression(&self) -> String {
        match self {
            Self::Edge(predicate) => predicate.to_string(),
            Self::Negated(a, b) => format!("!({a}|^{b})"),
            Self::Reverse(p) => format!("^({})", p.expression()),
            Self::Sequence(a, b) => format!("({}/{})", a.expression(), b.expression()),
            Self::Alternative(a, b) => format!("({}|{})", a.expression(), b.expression()),
            Self::Repeat(p, op) => format!("({}){op}", p.expression()),
        }
    }

    // Express inverse compositions for ARQ with the direction on each step.
    // Reversing a sequence also exchanges the two operands.
    fn jena(&self, reverse: bool) -> String {
        match self {
            Self::Reverse(p) => p.jena(!reverse),
            Self::Sequence(a, b) => {
                let (a, b) = if reverse { (b, a) } else { (a, b) };
                format!("({}/{})", a.jena(reverse), b.jena(reverse))
            }
            Self::Alternative(a, b) => format!("({}|{})", a.jena(reverse), b.jena(reverse)),
            Self::Repeat(p, op) => format!("({}){op}", p.jena(reverse)),
            Self::Negated(a, b) if reverse => format!("!({b}|^{a})"),
            Self::Edge(p) if reverse => format!("^{p}"),
            _ => self.expression(),
        }
    }

    // Preserve multiplicity in Oxigraph with a UNION per alternative and a
    // distinct join variable per sequence. Reachability uses endpoint sets,
    // so its operand stays a path, even when the operand contains an alternative.
    fn oxigraph(&self, s: &str, o: &str, next: &mut usize) -> String {
        match self {
            Self::Alternative(a, b) => {
                let left = a.oxigraph(s, o, next);
                let right = b.oxigraph(s, o, next);
                format!("{{ {left} }} UNION {{ {right} }}")
            }
            Self::Sequence(a, b) => {
                let mid = format!("?mid{next}");
                *next += 1;
                let left = a.oxigraph(s, &mid, next);
                let right = b.oxigraph(&mid, o, next);
                format!("{{ {left} }} {{ {right} }}")
            }
            Self::Reverse(p) => p.oxigraph(o, s, next),
            Self::Negated(a, b) => {
                format!("{{ {s} !{a} {o} }} UNION {{ {o} !{b} {s} }}")
            }
            Self::Edge(_) | Self::Repeat(_, _) => format!("{s} {} {o}", self.expression()),
        }
    }
}

pub(super) fn generate(rng: &mut Rng) -> Case {
    let data = data(rng);
    let path = Path::random(rng, 3);
    let (s, o, vars) = match rng.below(8) {
        0 => ("ex:n0", "?o", "?o"),
        1 => ("?s", "ex:n3", "?s"),
        2 => ("ex:n0", "ex:n3", "(1 AS ?hit)"),
        3 => ("?s", "?s", "?s"),
        _ => ("?s", "?o", "?s ?o"),
    };
    let ground = !s.starts_with('?') && !o.starts_with('?');
    let context = if ground { 0 } else { rng.below(8) };
    let bound = if o == "ex:n3" || (s == "?s" && rng.chance(1, 2)) {
        s
    } else {
        o
    };
    let anchor = if bound == "?o" {
        "?anchor ex:p ?o"
    } else {
        "?s ex:p ?anchor"
    };
    let named = rng.chance(1, 5).then_some(GRAPH);
    let variable_graph = named.is_some() && rng.chance(1, 2);
    let wrap = |pattern: String, constant_graph: bool| {
        let (vars, body) = match context {
            1 => (vars, format!("{anchor} . {{ {pattern} }}")),
            2 => (vars, format!("{anchor} OPTIONAL {{ {pattern} }}")),
            3 => (vars, format!("{{ {anchor} }} UNION {{ {pattern} }}")),
            4 => (bound, format!("{anchor} MINUS {{ {pattern} }}")),
            5 => (bound, format!("{anchor} FILTER EXISTS {{ {pattern} }}")),
            6 => (
                vars,
                format!("{anchor} . {{ SELECT {vars} WHERE {{ {pattern} }} }}"),
            ),
            _ => (vars, pattern),
        };
        let (projection, body) = match named {
            // In a one-graph dataset the name can be projected directly.
            Some(g) if variable_graph && constant_graph => (
                format!("(<{g}> AS ?g) {vars}"),
                format!("GRAPH <{g}> {{ {body} }}"),
            ),
            Some(_) if variable_graph => (format!("?g {vars}"), format!("GRAPH ?g {{ {body} }}")),
            Some(g) => (vars.into(), format!("GRAPH <{g}> {{ {body} }}")),
            None => (vars.into(), body),
        };
        format!("PREFIX ex: <http://ex/>\nSELECT {projection} WHERE {{ {body} }}")
    };
    let query = wrap(format!("{s} {} {o}", path.expression()), false);
    let jena = wrap(format!("{s} {} {o}", path.jena(false)), false);
    let expanded = wrap(path.oxigraph(s, o, &mut 0), ground);
    Case {
        data,
        oxigraph: (expanded != query).then_some(expanded),
        jena: (jena != query).then_some(jena),
        query,
        named,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::oracle::{Oracle, Oxigraph};
    use crate::fuzz::{generate, sparq_answer};
    use sparq_core::Graph;
    use sparq_difftest::answer::{Answer, Compared, Table};
    use sparq_difftest::{Solution, Term};

    #[test]
    fn bag_operators_count_routes_and_reachability_counts_endpoints() {
        let data = EDGES.split_once("\n\n").unwrap().0;
        let graph = Graph::load_str(data, "turtle").unwrap();
        let p = || Box::new(Path::Edge("ex:p"));
        let q = || Box::new(Path::Edge("ex:q"));
        let seq = || Box::new(Path::Sequence(p(), q()));
        for (path, endpoints) in [
            (Path::Alternative(p(), q()), vec![1, 1, 2]),
            (Path::Sequence(p(), q()), vec![3, 3]),
            (
                Path::Sequence(Box::new(Path::Alternative(p(), q())), q()),
                vec![3, 3, 3],
            ),
            (Path::Repeat(seq(), '?'), vec![0, 3]),
            (Path::Negated("ex:p", "ex:q"), vec![1, 3]),
        ] {
            let query = |pattern: String| {
                format!("PREFIX ex: <http://ex/>\nSELECT ?o WHERE {{ {pattern} }}")
            };
            let case = Case {
                data: data.into(),
                query: query(format!("ex:n0 {} ?o", path.expression())),
                oxigraph: Some(query(path.oxigraph("ex:n0", "?o", &mut 0))),
                jena: None,
                named: None,
            };
            let expected = Answer::Solutions(Table {
                vars: vec!["o".into()],
                rows: endpoints
                    .into_iter()
                    .map(|endpoint| {
                        Solution::from([("o".into(), Term::Iri(format!("http://ex/n{endpoint}")))])
                    })
                    .collect(),
            });
            for actual in [
                sparq_answer(&graph, &case.query).unwrap(),
                Oxigraph.eval_case(&case).unwrap(),
            ] {
                assert_eq!(
                    actual.compare(&expected, &[], false),
                    Ok(Compared::Multiset),
                    "{}",
                    case.query
                );
            }
        }
    }

    #[test]
    fn seeded_paths_compare_all_bindings_in_their_graph() {
        let mut named_rows = 0;
        for seed in 0..512 {
            let case = generate(seed, "path");
            let graph = case
                .dataset(Graph::load_str(&case.data, "turtle").unwrap())
                .unwrap();
            let answer = sparq_answer(&graph, &case.query).unwrap();
            let reference = Oxigraph.eval_case(&case).unwrap();
            assert_eq!(
                answer.compare(&reference, &[], false),
                Ok(Compared::Multiset),
                "seed={seed} {}",
                case.query
            );
            if let Some(normalized) = case.jena {
                let equivalent = sparq_answer(&graph, &normalized).unwrap();
                assert_eq!(
                    answer.compare(&equivalent, &[], false),
                    Ok(Compared::Multiset),
                    "seed={seed} {normalized}"
                );
            }
            if case.named.is_some() && case.query.contains("GRAPH ?g") {
                let Answer::Solutions(t) = answer else {
                    panic!()
                };
                for row in t.rows {
                    assert!(matches!(&row["g"], Term::Iri(name) if name == "http://ex/routes"));
                    named_rows += 1;
                }
            }
        }
        assert!(named_rows > 0);
    }
}
