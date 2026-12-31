//! Which named graphs support each solution of a query over all of them.

use super::algebra::{
    all_of, anchored, certain, children, edit, joined, name_shared_blanks, reads, restrict, scope,
    set_time, walk, Vars,
};
use super::{now, QueryError};
use oxrdf::{NamedNode, Term, Variable};
use spargebra::algebra::{Expression as E, GraphPattern as G, PropertyPathExpression as P};
use spargebra::term::{GroundTerm, NamedNodePattern as N, TermPattern as T, TriplePattern};
use spargebra::Query;
use sparq_core::Graph;
use sparq_engine::{PreparedQuery, QueryBudget, QueryResult};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The answer of [`cite`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cited {
    pub vars: Vec<String>,
    pub rows: Vec<CitedRow>,
}

/// One solution with its sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitedRow {
    /// One entry for each of [`Cited::vars`].
    pub values: Vec<Option<Term>>,
    /// The names of the graphs with the triples that this solution was made of.
    pub sources: BTreeSet<NamedNode>,
}

/// The solutions of a SELECT query over `graph`, each with the named graphs that support it. For
/// an ASK query that is true, this is one row without values.
///
/// The default graph of `graph` has to be the union of its named graphs. If several graphs have
/// a triple, all of them are sources. The sources of an aggregate are those of its whole group,
/// and an ASK gets those of one solution. What is not there has no source, so MINUS and NOT
/// EXISTS add none. Neither does an EXISTS inside of another expression than `&&` and `||`.
///
/// ```
/// use sparq_core::Graph;
/// use sparq_fedclient::cite;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let data = Graph::load_dataset(
///     "<urn:ann> <urn:knows> <urn:ben> .
///      <urn:ann> <urn:knows> <urn:ben> <urn:doc:1> .
///      <urn:ben> <urn:likes> <urn:tea> .
///      <urn:ben> <urn:likes> <urn:tea> <urn:doc:2> .",
///     "nquads",
/// )?;
/// let found = cite(&data, "SELECT ?x { <urn:ann> <urn:knows>/<urn:likes> ?x }")?;
/// let sources: Vec<_> = found.rows[0].sources.iter().map(|s| s.as_str()).collect();
/// assert_eq!(sources, ["urn:doc:1", "urn:doc:2"]);
/// # Ok(())
/// # }
/// ```
pub fn cite(graph: &Graph, sparql: &str) -> Result<Cited, QueryError> {
    cite_with_budget(graph, sparql, &QueryBudget::unlimited())
}

/// [`cite`] with limits. The deadline is for the whole call. The others count for the query and
/// for each search for sources, of which there is about one per triple pattern.
pub fn cite_with_budget(
    graph: &Graph,
    sparql: &str,
    budget: &QueryBudget,
) -> Result<Cited, QueryError> {
    let parsed = PreparedQuery::parse(sparql).map_err(QueryError::Syntax)?;
    let (mut pattern, dataset, is_ask) = match parsed.query().clone() {
        Query::Select {
            pattern, dataset, ..
        } => (pattern, dataset, false),
        Query::Ask {
            pattern, dataset, ..
        } => (pattern, dataset, true),
        _ => return Err(QueryError::Unsupported("CONSTRUCT and DESCRIBE".into())),
    };
    if dataset.is_some() {
        return Err(QueryError::Unsupported("FROM".into()));
    }
    let mut has_service = false;
    walk(&pattern, &mut |g| {
        has_service |= matches!(g, G::Service { .. })
    });
    if has_service {
        return Err(QueryError::Unsupported("SERVICE".into()));
    }
    // All evaluations have the same time.
    set_time(&mut pattern, &now()?);
    if is_ask {
        pattern = G::Slice {
            inner: Box::new(all_of(pattern)),
            start: 0,
            length: Some(1),
        };
    }
    let run = |pattern| {
        let query = Query::Select {
            pattern,
            dataset: None,
            base_iri: None,
        };
        let versions = parsed.versions().to_vec();
        PreparedQuery::from_query_with_versions(query, versions)
            .and_then(|query| sparq_engine::query_prepared_with_budget(graph, &query, budget))
            .map_err(QueryError::Engine)
    };
    let answer = run(pattern.clone())?;

    name_shared_blanks(&mut pattern);
    let mut top = &pattern;
    while let G::Slice { inner, .. }
    | G::Distinct { inner }
    | G::Reduced { inner }
    | G::OrderBy { inner, .. } = top
    {
        top = inner;
    }
    let citer = Citer {
        any_node: !anchored(&pattern, &Vars::new()),
    };
    let mut sources: HashMap<Vec<Option<Term>>, BTreeSet<NamedNode>> = HashMap::new();
    if !answer.is_empty() {
        let known = few(&answer, &certain(top, false));
        for pattern in citer.cite(top) {
            let inner = Box::new(match &known {
                Some((table, vars)) => {
                    let mut pattern = restrict(&pattern, table, vars);
                    edit(&mut pattern, &mut |g| start_with(table, g), &mut |_| {});
                    project(pattern, &answer.vars)
                }
                None => pattern,
            });
            for mut row in run(G::Distinct { inner })?.rows {
                let source = row.pop().flatten();
                let sources = sources.entry(row).or_default();
                if let Some(Term::NamedNode(name)) = source {
                    sources.insert(name);
                }
            }
        }
    }
    let all = || sources.values().flatten().cloned().collect();
    let rows = answer.rows.into_iter().map(|values| CitedRow {
        // UUID() and the like give a row other values each time. Then all sources count.
        sources: sources.get(&values).cloned().unwrap_or_else(all),
        values: if is_ask { Vec::new() } else { values },
    });
    let vars = answer.vars.iter().filter(|_| !is_ask);
    Ok(Cited {
        rows: rows.collect(),
        vars: vars.map(|v| v.as_str().to_owned()).collect(),
    })
}

/// How many solutions there can be, so that only their sources are looked for and not those of
/// all that the pattern has.
const FEW: usize = 1_000;

/// The solutions as a table with the variables of `certain`, if there are few. A table can't have
/// blank nodes, so it is without the variables that have one.
fn few(answer: &QueryResult, certain: &Vars) -> Option<(G, Vars)> {
    if answer.rows.len() > FEW {
        return None;
    }
    let mut columns = Vec::new();
    for (i, variable) in answer.vars.iter().enumerate() {
        let values = answer.rows.iter().map(|row| {
            let value = row[i].clone()?;
            GroundTerm::try_from(value).ok().map(Some)
        });
        if let (true, Some(values)) = (certain.contains(variable), values.collect()) {
            columns.push((variable.clone(), values));
        }
    }
    let (variables, columns): (Vec<_>, Vec<Vec<_>>) = columns.into_iter().unzip();
    let row = |i: usize| columns.iter().map(|column| column[i].clone()).collect();
    let rows: HashSet<Vec<_>> = (0..answer.rows.len()).map(row).collect();
    let vars: Vars = variables.iter().cloned().collect();
    let table = G::Values {
        variables,
        bindings: rows.into_iter().collect(),
    };
    (!vars.is_empty()).then_some((table, vars))
}

/// If `g` joins `table` with a join, makes one join of all parts. The engine goes from left to
/// right then, and the table limits each step.
fn start_with(table: &G, g: &mut G) {
    let changed = match g {
        G::Join { left, right } if **left == *table => {
            let parts = joined(right).into_iter().cloned();
            parts.fold(table.clone(), join)
        }
        _ => return,
    };
    *g = changed;
}

/// Rewrites a pattern so that one more variable, [`source`], has the names of the graphs of its
/// triples. Each part that reads triples gives a pattern of its own, with the same solutions
/// otherwise. In one pattern for all parts, the graphs of each part would multiply.
struct Citer {
    /// Whether a path of length zero can start at any node, just because a triple has it.
    any_node: bool,
}

/// No query can use this name, because of the dot.
fn source() -> Variable {
    Variable::new_unchecked("the.source")
}

impl Citer {
    fn cite(&self, g: &G) -> Vec<G> {
        let each =
            |inner: &G, f: &dyn Fn(G) -> G| self.cite(inner).into_iter().map(f).collect::<Vec<_>>();
        // The changed `inner` with the same variables, joined with `g`, which alone says which
        // solutions remain or what the aggregates are.
        let beside = |inner: &G, variables: &[Variable]| {
            each(inner, &|inner| {
                left_join(g.clone(), project(inner, variables))
            })
        };
        match g {
            G::Bgp { patterns } => {
                let patterns: Vec<_> = patterns.iter().map(named_triple).collect();
                let cited = patterns.iter().map(|triple| {
                    let all = patterns.clone();
                    join(G::Bgp { patterns: all }, within(one(triple.clone())))
                });
                cited.collect()
            }
            G::Path {
                subject,
                path,
                object,
            } => {
                // The path itself is for the solutions without a step.
                let cited = self.path(subject, path, object, &mut 0).into_iter();
                cited.map(|cited| union(g.clone(), cited)).collect()
            }
            G::Values { .. } => vec![],
            G::Graph { name, inner } => {
                let expression = match name {
                    N::NamedNode(n) => n.clone().into(),
                    N::Variable(v) => v.clone().into(),
                };
                let mut cited = vec![extend(g.clone(), source(), expression)];
                for inner in nested(inner) {
                    // Each solution also counts for a graph inside of this one.
                    cited.extend(self.cite(inner).into_iter().map(|c| join(g.clone(), c)));
                }
                cited
            }
            G::Join { left, right } => {
                let mut cited = each(left, &|left| join(left, (**right).clone()));
                cited.extend(each(right, &|right| join((**left).clone(), right)));
                cited
            }
            G::Lateral { left, right } => {
                let lateral = |left: G, right: G| G::Lateral {
                    left: Box::new(left),
                    right: Box::new(right),
                };
                let mut cited = each(left, &|left| lateral(left, (**right).clone()));
                cited.extend(each(right, &|right| lateral((**left).clone(), right)));
                cited
            }
            G::Union { left, right } => {
                let mut cited = each(left, &|left| union(left, (**right).clone()));
                cited.extend(each(right, &|right| union((**left).clone(), right)));
                cited
            }
            G::Minus { left, right } => each(left, &|left| G::Minus {
                left: Box::new(left),
                right: right.clone(),
            }),
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                let optional = |left: G, right: G| G::LeftJoin {
                    left: Box::new(left),
                    right: Box::new(right),
                    expression: expression.clone(),
                };
                let mut cited = each(left, &|left| optional(left, (**right).clone()));
                cited.extend(each(right, &|right| optional((**left).clone(), right)));
                let outside = [scope(left), scope(right)].concat();
                for e in expression.iter().flat_map(positive) {
                    let shared = shared(&outside, e);
                    let with = |e| left_join((**right).clone(), project(e, &shared));
                    cited.extend(each(e, &|e| optional((**left).clone(), with(e))));
                }
                cited
            }
            G::Filter { expr, inner } => {
                let outside = scope(inner);
                let known = outside.iter().cloned().collect();
                // In an EXISTS, a filter can use variables from outside. Without that part, the
                // sources can be too many and never too few.
                let parts = conjuncts(expr).into_iter();
                let kept = parts.filter(|e| reads(e).is_subset(&known)).cloned();
                let kept = kept.reduce(|a, b| E::And(Box::new(a), Box::new(b)));
                let filter = |inner: G| match &kept {
                    Some(expr) => G::Filter {
                        expr: expr.clone(),
                        inner: Box::new(inner),
                    },
                    None => inner,
                };
                let mut cited = each(inner, &filter);
                for e in positive(expr) {
                    let shared = shared(&outside, e);
                    let with = |e| left_join(filter((**inner).clone()), project(e, &shared));
                    cited.extend(each(e, &with));
                }
                cited
            }
            G::Extend {
                inner,
                variable,
                expression,
            } => each(inner, &|inner| {
                extend(inner, variable.clone(), expression.clone())
            }),
            G::OrderBy { inner, .. } | G::Distinct { inner } | G::Reduced { inner } => {
                self.cite(inner)
            }
            G::Project { inner, variables } => each(inner, &|inner| project(inner, variables)),
            G::Slice { inner, .. } => beside(inner, &scope(inner)),
            G::Group {
                inner, variables, ..
            } => beside(inner, variables),
            G::Service { .. } => unreachable!("refused before"),
        }
    }

    /// The patterns for each step that a path from `s` to `o` can take. `nodes` counts the
    /// variables for nodes on the way.
    fn path(&self, s: &T, path: &P, o: &T, nodes: &mut usize) -> Vec<G> {
        let mut node = || {
            *nodes += 1;
            T::from(Variable::new_unchecked(format!("node.{nodes}")))
        };
        match path {
            P::NamedNode(_) | P::NegatedPropertySet(_) => vec![within(along(s, path, o))],
            P::Reverse(p) => self.path(o, p, s, nodes),
            P::Sequence(a, b) => {
                let middle = node();
                let first = self.path(s, a, &middle, nodes).into_iter();
                let first = first.map(|step| join(step, along(&middle, b, o)));
                let second = self.path(&middle, b, o, nodes).into_iter();
                let second = second.map(|step| join(along(s, a, &middle), step));
                first.chain(second).collect()
            }
            P::Alternative(a, b) => {
                let mut steps = self.path(s, a, o, nodes);
                steps.extend(self.path(s, b, o, nodes));
                steps
            }
            P::ZeroOrOne(p) => {
                let mut steps = self.path(s, p, o, nodes);
                steps.extend(self.stay(s, o));
                steps
            }
            P::ZeroOrMore(p) | P::OneOrMore(p) => {
                let any = P::ZeroOrMore(p.clone());
                let (from, to) = (node(), node());
                let steps = self.path(&from, p, &to, nodes).into_iter();
                let mut steps: Vec<G> = steps
                    .map(|step| join(join(along(s, &any, &from), step), along(&to, &any, o)))
                    .collect();
                if let P::ZeroOrMore(_) = path {
                    steps.extend(self.stay(s, o));
                }
                steps
            }
        }
    }

    /// The triples with `s`, if `o` can be the same node for that reason alone.
    fn stay(&self, s: &T, o: &T) -> Vec<G> {
        let (T::Variable(s), T::Variable(o), true) = (s, o, self.any_node) else {
            return vec![];
        };
        let other = T::from(Variable::new_unchecked("node.other"));
        [(s.clone().into(), other.clone()), (other, s.clone().into())]
            .map(|(subject, object)| {
                let predicate = Variable::new_unchecked("node.predicate").into();
                let triple = within(one(TriplePattern {
                    subject,
                    predicate,
                    object,
                }));
                if s == o {
                    triple
                } else {
                    extend(triple, o.clone(), s.clone().into())
                }
            })
            .into()
    }
}

/// `g` with its triples in the graph [`source`].
fn within(g: G) -> G {
    G::Graph {
        name: source().into(),
        inner: Box::new(g),
    }
}

fn along(s: &T, path: &P, o: &T) -> G {
    let (subject, object) = (s.clone(), o.clone());
    match path {
        P::NamedNode(n) => one(TriplePattern {
            subject,
            predicate: n.clone().into(),
            object,
        }),
        path => G::Path {
            subject,
            path: path.clone(),
            object,
        },
    }
}

fn one(triple: TriplePattern) -> G {
    G::Bgp {
        patterns: vec![triple],
    }
}

fn join(left: G, right: G) -> G {
    G::Join {
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn left_join(left: G, right: G) -> G {
    G::LeftJoin {
        left: Box::new(left),
        right: Box::new(right),
        expression: None,
    }
}

fn union(left: G, right: G) -> G {
    G::Union {
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn extend(inner: G, variable: Variable, expression: E) -> G {
    G::Extend {
        inner: Box::new(inner),
        variable,
        expression,
    }
}

/// `variables` of `g` and [`source`].
fn project(g: G, variables: &[Variable]) -> G {
    G::Project {
        inner: Box::new(g),
        variables: [variables, &[source()]].concat(),
    }
}

/// Those of `variables` that `g` can bind.
fn shared(variables: &[Variable], g: &G) -> Vec<Variable> {
    let mut found = scope(g);
    found.retain(|v| variables.contains(v));
    found
}

/// The outermost GRAPH patterns inside of `g`.
fn nested(g: &G) -> Vec<&G> {
    match g {
        G::Graph { .. } => vec![g],
        g => children(g).into_iter().flat_map(nested).collect(),
    }
}

/// The parts of an `&&`.
fn conjuncts(e: &E) -> Vec<&E> {
    match e {
        E::And(a, b) => [conjuncts(a), conjuncts(b)].concat(),
        e => vec![e],
    }
}

/// The pattern of each EXISTS that can make `e` true.
fn positive(e: &E) -> Vec<&G> {
    match e {
        E::And(a, b) | E::Or(a, b) => [positive(a), positive(b)].concat(),
        E::Exists(g) => vec![g],
        _ => vec![],
    }
}

/// A variable for a blank node, because only a variable can join two patterns.
fn named(t: &T) -> T {
    match t {
        T::BlankNode(b) => Variable::new_unchecked(format!("blank.{}", b.as_str())).into(),
        T::Triple(t) => T::Triple(Box::new(named_triple(t))),
        t => t.clone(),
    }
}

fn named_triple(t: &TriplePattern) -> TriplePattern {
    TriplePattern {
        subject: named(&t.subject),
        predicate: t.predicate.clone(),
        object: named(&t.object),
    }
}
