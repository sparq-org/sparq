//! Why a SPARQL query does not return an answer that someone expected.
//!
//! [`why_not`](crate::why_not()) names the absent triples of one basic graph pattern when
//! every variable has a value. [`explain_missing`] takes a whole query and any part of an
//! answer, for example only the name of a person. It follows the query from the outside to
//! the inside and asks the engine at each part whether this part still has a solution with the
//! wanted values. Every statement in the result is therefore an answer of the engine, not
//! a guess.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

use oxrdf::vocab::{rdf, xsd};
use oxrdf::{Literal, NamedNode, Term, Triple, Variable};
use spargebra::algebra::{Expression, Function, GraphPattern};
use spargebra::term::{GroundTerm, NamedNodePattern, TermPattern, TriplePattern};
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::{FunctionRegistry, PreparedQuery, QueryBudget, QueryFailure, QueryResult};

/// The function that stands for a wanted value that SPARQL has no notation for.
const WANTED: &str = "urn:sparq:prov:wantedValue";

/// The start of the names of the variables that take the place of blank nodes in a query.
const BLANK: &str = "sparq_blank_";

/// Parts of a query that lie deeper than this are reported as one part.
const MAX_DEPTH: usize = 64;

/// Why a query does not return an answer.
///
/// All text is SPARQL. A triple pattern or a path has the wanted values in the place of the
/// variables, a larger pattern has them in a `VALUES` table in front. [`Display`] writes the
/// reason in English, with a line for each part of a list.
///
/// [`Display`]: fmt::Display
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Reason {
    /// Nothing in the data matches this triple pattern or property path.
    NoMatch {
        /// The pattern.
        pattern: String,
        /// The terms of a triple pattern that no triple has in that position, for example a
        /// predicate with a spelling mistake.
        unused: Vec<(Position, Term)>,
        /// A match in another graph, or one that differs from the pattern in one wanted value
        /// only.
        instead: Option<String>,
    },
    /// Each of these patterns has matches, but no solution fits all of them. Without any
    /// one of them there would be one.
    NoneTogether {
        /// The patterns, in the order of the query.
        patterns: Vec<String>,
        /// One of the patterns with the values of a solution of all the others: this match is
        /// all that the solution lacks.
        lacks: Option<String>,
    },
    /// Each of these reasons is enough to exclude the answer.
    Every(Vec<Reason>),
    /// No branch of a `UNION` gives the answer. There is one reason for each branch.
    EveryBranch(Vec<Reason>),
    /// The pattern before an `OPTIONAL` has a solution, but the `OPTIONAL` does not add the
    /// wanted values to it.
    Optional(Box<Reason>),
    /// Solutions reach a `FILTER` or `HAVING`, and it rejects all of them.
    Rejected {
        /// The conditions that are to blame.
        conditions: Vec<Condition>,
        /// Whether it takes all of the conditions to reject every solution. Otherwise each of
        /// them does it alone.
        together: bool,
        /// One of the rejected solutions: variables or aggregates of the conditions, and
        /// their values.
        example: Vec<(String, Term)>,
    },
    /// An expression gives the variable another value or none.
    OtherValue {
        /// The variable.
        variable: Variable,
        /// The expression.
        expression: String,
        /// The value in one of the solutions.
        value: Option<Term>,
    },
    /// No solution gives all of these variables a value.
    Unbound {
        /// The variables.
        variables: Vec<Variable>,
    },
    /// No row of a `VALUES` table fits.
    NotListed {
        /// The variables of the table.
        variables: Vec<Variable>,
    },
    /// A `MINUS` removes every solution.
    Removed {
        /// The pattern after `MINUS`.
        pattern: String,
    },
    /// The solution exists, but `LIMIT` or `OFFSET` leaves it out.
    CutOff {
        /// The number after `OFFSET`.
        offset: usize,
        /// The number after `LIMIT`.
        limit: Option<usize>,
    },
    /// There is no such named graph.
    NoGraph {
        /// The name of the graph or a variable.
        name: String,
    },
    /// A part of the query that is not taken apart further has no such solution.
    NoSolution {
        /// The part.
        pattern: String,
    },
}

/// A position in a triple.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Position {
    /// The first position.
    Subject,
    /// The second position.
    Predicate,
    /// The third position.
    Object,
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Subject => "subject",
            Self::Predicate => "predicate",
            Self::Object => "object",
        })
    }
}

/// One condition of a `FILTER` or `HAVING` that rejects solutions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Condition {
    /// The condition.
    pub text: String,
    /// For `EXISTS`: why its pattern has no match.
    pub because: Option<Box<Reason>>,
}

/// Why [`explain_missing`] gives no explanation.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ExplainError {
    /// The text is not a SPARQL query.
    Syntax(String),
    /// The query asks other servers with `SERVICE`. An explanation would ask them many times.
    Service,
    /// The engine stopped, for example at a limit of the budget.
    Failed(QueryFailure),
}

impl fmt::Display for ExplainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(error) => write!(f, "{error}"),
            Self::Service => f.write_str("a query with SERVICE can't be explained"),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ExplainError {}

/// Explains why `query` has no answer with the values in `answer`.
///
/// `answer` may name only some of the variables that the query returns. An empty one asks why
/// the query has no answers at all. The result is `None` if there is such an answer. For `ASK`
/// and `CONSTRUCT` the question is about the solutions of the pattern after `WHERE`.
///
/// Values are compared as terms: `1` and `1.0` are different. A blank node in `answer` means
/// the node of `graph` with that label.
///
/// ```
/// use std::collections::HashMap;
/// use oxrdf::{Literal, Variable};
///
/// let graph = sparq_core::Graph::load_str(
///     "PREFIX : <http://example.org/>
///      :alice :name \"Alice\" ; :age 17 . :bob :name \"Bob\" ; :age 40 .",
///     "turtle",
/// )?;
/// let query = "PREFIX : <http://example.org/>
///     SELECT ?name WHERE { ?person :name ?name ; :age ?age FILTER(?age >= 18) }";
/// let alice = HashMap::from([(Variable::new("name")?, Literal::from("Alice").into())]);
/// let reason = sparq_prov::explain_missing(&graph, query, &alice)?.unwrap();
/// assert_eq!(
///     reason.to_string(),
///     "FILTER (?age >= 18) rejects every solution that reaches it, for example ?age = 17",
/// );
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
/// The text is not a SPARQL query, it uses `SERVICE`, or the engine can't evaluate it.
pub fn explain_missing(
    graph: &Graph,
    query: &str,
    answer: &HashMap<Variable, Term>,
) -> Result<Option<Reason>, ExplainError> {
    explain_missing_with(
        graph,
        query,
        answer,
        &QueryBudget::unlimited(),
        &FunctionRegistry::new(),
    )
}

/// [`explain_missing`] with limits and with extension functions.
///
/// The explanation evaluates several queries for each part of `query`. Each has the limits of
/// `budget`; a deadline holds for all of them together.
/// Functions that are installed with [`sparq_engine::with_functions`] are not seen: pass them
/// as `functions`.
///
/// # Errors
/// As for [`explain_missing`], and if a limit is reached.
pub fn explain_missing_with(
    graph: &Graph,
    query: &str,
    answer: &HashMap<Variable, Term>,
    budget: &QueryBudget,
    functions: &FunctionRegistry,
) -> Result<Option<Reason>, ExplainError> {
    let (query, versions) = sparq_engine::parse_versioned_query(SparqlParser::new(), query)
        .map_err(|error| ExplainError::Syntax(error.to_string()))?;
    let (Query::Select { pattern, .. }
    | Query::Ask { pattern, .. }
    | Query::Construct { pattern, .. }
    | Query::Describe { pattern, .. }) = &query;
    let names = invented_names(pattern)?;

    let wanted = Wanted {
        values: answer.iter().map(|(v, t)| (v.clone(), t.clone())).collect(),
        bound: answer.keys().cloned().collect(),
    };
    let terms: Vec<Term> = wanted.values.values().cloned().collect();
    let mut registry = FunctionRegistry::new();
    for iri in functions.iris() {
        if let Some(function) = functions.get(iri).cloned() {
            registry.register(iri, move |arguments: &[Term]| function(arguments));
        }
    }
    registry.register(WANTED, move |arguments: &[Term]| match arguments {
        [Term::Literal(index)] => index
            .value()
            .parse()
            .ok()
            .and_then(|index: usize| terms.get(index).cloned())
            .ok_or_else(|| "no such value".to_owned()),
        _ => Err("one number is needed".to_owned()),
    });

    let mut explainer = Explainer {
        graph,
        budget,
        query: &query,
        versions: &versions,
        terms: wanted.values.values().cloned().collect(),
        names,
        graphs: Vec::new(),
        depth: 0,
    };
    sparq_engine::with_functions(&registry, || {
        if explainer.has_solution(pattern, &wanted)? {
            return Ok(None);
        }
        explainer.explain(pattern, &wanted).map(Some)
    })
}

/// The values that a solution must have. A part of a query may leave a variable without a
/// value, if another part can give it one.
#[derive(Clone)]
struct Wanted {
    /// A solution must not give these variables other values.
    values: BTreeMap<Variable, Term>,
    /// A solution must give these variables a value. All of them are in `values`.
    bound: BTreeSet<Variable>,
}

impl Wanted {
    /// Requires values only for the variables that `keep` accepts.
    fn bound_if(&self, keep: impl Fn(&Variable) -> bool) -> Self {
        Self {
            values: self.values.clone(),
            bound: self.bound.iter().filter(|v| keep(v)).cloned().collect(),
        }
    }

    /// Forgets the variables that `keep` does not accept.
    fn only(&self, keep: impl Fn(&Variable) -> bool) -> Self {
        let mut wanted = self.bound_if(&keep);
        wanted.values.retain(|variable, _| keep(variable));
        wanted
    }

    fn without(&self, variable: &Variable) -> Self {
        self.only(|v| v != variable)
    }
}

struct Explainer<'a> {
    graph: &'a Graph,
    budget: &'a QueryBudget,
    query: &'a Query,
    versions: &'a [String],
    /// The arguments of the function [`WANTED`].
    terms: Vec<Term>,
    /// The invented names in the parsed query as they are printed, and what to print instead.
    names: Vec<(String, String)>,
    /// The names in the `GRAPH` clauses around the part that is looked at.
    graphs: Vec<NamedNodePattern>,
    depth: usize,
}

impl Explainer<'_> {
    /// The reason why `pattern` has no solution with the wanted values. The caller has checked
    /// that it has none.
    fn explain(&mut self, pattern: &GraphPattern, wanted: &Wanted) -> Result<Reason, ExplainError> {
        let scope = self.scope(pattern);
        let variables: Vec<Variable> = wanted.bound.difference(&scope).cloned().collect();
        if !variables.is_empty() {
            return Ok(Reason::Unbound { variables });
        }
        if self.depth == MAX_DEPTH {
            return Ok(self.no_solution(pattern, wanted));
        }
        self.depth += 1;
        let reason = self.explain_part(pattern, wanted);
        self.depth -= 1;
        reason
    }

    fn explain_part(
        &mut self,
        pattern: &GraphPattern,
        wanted: &Wanted,
    ) -> Result<Reason, ExplainError> {
        use GraphPattern as G;
        match pattern {
            G::Bgp { .. } | G::Path { .. } | G::Join { .. } => self.explain_join(pattern, wanted),
            G::Distinct { inner } | G::Reduced { inner } | G::OrderBy { inner, .. } => {
                self.explain(inner, wanted)
            }
            G::Project { inner, variables } => {
                let hidden = |name: &NamedNodePattern| match name {
                    NamedNodePattern::NamedNode(_) => false,
                    NamedNodePattern::Variable(name) => !variables.contains(name),
                };
                if self.graphs.iter().any(hidden) {
                    // A variable inside may have the name of the graph's variable outside.
                    return Ok(self.no_solution(pattern, wanted));
                }
                self.explain(inner, &wanted.only(|v| variables.contains(v)))
            }
            G::Slice {
                inner,
                start,
                length,
            } => {
                if !self.has_solution(inner, wanted)? {
                    return self.explain(inner, wanted);
                }
                Ok(Reason::CutOff {
                    offset: *start,
                    limit: *length,
                })
            }
            G::Union { .. } => {
                let mut reasons = Vec::new();
                for branch in chain(pattern, |p| match p {
                    G::Union { left, right } => Some((left, right)),
                    _ => None,
                }) {
                    reasons.push(self.explain(branch, wanted)?);
                }
                Ok(Reason::EveryBranch(reasons))
            }
            G::Graph { name, inner } => {
                let any = G::Graph {
                    name: name.clone(),
                    inner: Box::default(),
                };
                if !self.has_solution(&any, &wanted.bound_if(|_| false))? {
                    return Ok(Reason::NoGraph {
                        name: named_node(name, wanted).to_string(),
                    });
                }
                self.graphs.push(name.clone());
                let reason = self.explain(inner, wanted);
                self.graphs.pop();
                reason
            }
            G::Filter { expr, inner } => self.explain_filter(expr, inner, wanted),
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                let optional = self.scope(right);
                let before = wanted.bound_if(|v| !optional.contains(v));
                if !self.has_solution(left, &before)? {
                    return self.explain(left, &before);
                }
                // A solution with the wanted values from the OPTIONAL would be one of the join.
                let mut joined = join([&**left, &**right]);
                if let Some(expr) = expression {
                    joined = filter(expr.clone(), joined);
                }
                Ok(Reason::Optional(Box::new(self.explain(&joined, wanted)?)))
            }
            G::Extend {
                inner,
                variable,
                expression,
            } => {
                let others = wanted.without(variable);
                if !self.has_solution(inner, &others)? {
                    return self.explain(inner, &others);
                }
                let example = self.example(pattern, &others, vec![variable.clone()])?;
                Ok(Reason::OtherValue {
                    variable: variable.clone(),
                    expression: self.text(expression),
                    value: example.into_iter().next().map(|(_, value)| value),
                })
            }
            G::Minus { left, right } => {
                if !self.has_solution(left, wanted)? {
                    return self.explain(left, wanted);
                }
                Ok(Reason::Removed {
                    pattern: self.text(right),
                })
            }
            G::Values { variables, .. } => Ok(Reason::NotListed {
                variables: variables.clone(),
            }),
            G::Group {
                inner, variables, ..
            } => {
                let keys = wanted.only(|v| variables.contains(v));
                if !self.has_solution(inner, &keys)? {
                    return self.explain(inner, &keys);
                }
                Ok(self.no_solution(pattern, wanted))
            }
            _ => Ok(self.no_solution(pattern, wanted)),
        }
    }

    /// Finds the parts of a join that have no solution, or else the parts that have none
    /// together.
    fn explain_join(
        &mut self,
        pattern: &GraphPattern,
        wanted: &Wanted,
    ) -> Result<Reason, ExplainError> {
        let parts = parts_of_join(pattern);
        if let [part] = &parts[..] {
            return if is_triple_or_path(part) {
                self.no_match(part, wanted)
            } else {
                self.explain(part, wanted)
            };
        }

        let scopes: Vec<BTreeSet<Variable>> = parts.iter().map(|part| self.scope(part)).collect();
        // Another part can give a value to a variable that this selection leaves open.
        let wanted_from = |selection: &[usize]| {
            wanted.bound_if(|v| {
                (0..parts.len()).all(|i| selection.contains(&i) || !scopes[i].contains(v))
            })
        };
        let mut reasons = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let wanted = wanted_from(&[i]);
            if !self.has_solution(part, &wanted)? {
                reasons.push(self.explain(part, &wanted)?);
            }
        }
        match reasons.len() {
            0 => {}
            1 => return Ok(reasons.remove(0)),
            _ => return Ok(Reason::Every(reasons)),
        }

        // Parts that share no open variable can't exclude each other. So only connected
        // selections are asked for, and never the product of two unrelated patterns.
        let select = |selection: &[usize]| join(selection.iter().map(|&i| &parts[i]));
        let all: Vec<usize> = (0..parts.len()).collect();
        let fails = |explainer: &Self, selections: Vec<Vec<usize>>| {
            for selection in selections {
                if !explainer.has_solution(&select(&selection), &wanted_from(&selection))? {
                    return Ok(Some(selection));
                }
            }
            Ok(None)
        };
        let mut open = &wanted.values;
        let mut blamed = fails(self, groups(&all, &scopes, open))?;
        // Or each of several parts relies on another one to give a variable its wanted value.
        let none = BTreeMap::new();
        if blamed.is_none() {
            open = &none;
            blamed = fails(self, groups(&all, &scopes, open))?;
        }
        let Some(mut blamed) = blamed else {
            return Ok(self.no_solution(pattern, wanted));
        };
        let connected = |selection: &[usize]| groups(selection, &scopes, open);
        for part in all {
            if !blamed.contains(&part) {
                continue;
            }
            let rest: Vec<usize> = blamed.iter().copied().filter(|&i| i != part).collect();
            if let Some(fewer) = fails(self, connected(&rest))? {
                blamed = fewer;
            }
        }

        let joined = select(&blamed);
        let wanted = wanted_from(&blamed);
        if self.has_solution(&joined, &wanted.bound_if(|_| false))? {
            // The values fit, but a variable stays without one.
            let mut variables = wanted.bound.clone();
            for variable in &wanted.bound {
                let fewer = |v: &Variable| v != variable && variables.contains(v);
                if !self.has_solution(&joined, &wanted.bound_if(fewer))? {
                    variables.remove(variable);
                }
            }
            return Ok(Reason::Unbound {
                variables: variables.into_iter().collect(),
            });
        }
        // The pattern with the fewest wanted values is the least likely to be one that the
        // expected answer comes from.
        let lacking = blamed
            .iter()
            .copied()
            .rev()
            .filter(|&i| is_triple_or_path(&parts[i]))
            .min_by_key(|&i| {
                let known = scopes[i].iter().filter(|v| wanted.values.contains_key(v));
                known.count()
            });
        let mut lacks = None;
        if let Some(lacking) = lacking {
            let rest: Vec<usize> = blamed.iter().copied().filter(|&i| i != lacking).collect();
            let mut found = wanted.bound_if(|_| false);
            for selection in connected(&rest) {
                let variables = selection.iter().flat_map(|&i| &scopes[i]).cloned();
                let variables: BTreeSet<Variable> = variables.collect();
                let example = self.example(
                    &select(&selection),
                    &wanted_from(&selection),
                    variables.into_iter().collect(),
                )?;
                found.values.extend(example);
            }
            lacks = Some(self.with_values(&parts[lacking], &found));
        }
        Ok(Reason::NoneTogether {
            patterns: blamed
                .iter()
                .map(|&i| self.with_values(&parts[i], &wanted))
                .collect(),
            lacks,
        })
    }

    /// Explains a triple pattern or a property path without a match.
    fn no_match(&mut self, part: &GraphPattern, wanted: &Wanted) -> Result<Reason, ExplainError> {
        let elsewhere = self.elsewhere(part, wanted)?;
        if elsewhere.is_some() {
            return Ok(Reason::NoMatch {
                pattern: self.with_values(part, wanted),
                unused: Vec::new(),
                instead: elsewhere,
            });
        }

        let nothing = wanted.only(|_| false);
        let mut unused = Vec::new();
        if let GraphPattern::Bgp { patterns } = &substitute(part, wanted) {
            for triple in patterns {
                for (position, term, alone) in constants(triple) {
                    if !self.has_solution(&alone, &nothing)? {
                        unused.push((position, term));
                    }
                }
            }
        }

        let mut instead = None;
        for variable in changeable(part) {
            if wanted.values.contains_key(variable) {
                instead = self.one_match(part, &wanted.without(variable))?;
            }
            if instead.is_some() {
                break;
            }
        }
        Ok(Reason::NoMatch {
            pattern: self.with_values(part, wanted),
            unused,
            instead,
        })
    }

    /// A match in the default graph or a named graph, wherever the query looks for it.
    fn elsewhere(
        &mut self,
        part: &GraphPattern,
        wanted: &Wanted,
    ) -> Result<Option<String>, ExplainError> {
        let scope = scope_of(part);
        let wanted = wanted.only(|variable| scope.contains(variable));
        let any = NamedNodePattern::Variable(Variable::new_unchecked("sparq_graph"));
        let graphs = std::mem::take(&mut self.graphs);
        let mut found = self.one_match(part, &wanted)?;
        if found.is_none() {
            self.graphs.push(any);
            found = self.one_match(part, &wanted)?;
        }
        self.graphs = graphs;
        Ok(found)
    }

    /// The text of a triple pattern or a property path with the values of one match.
    fn one_match(
        &self,
        part: &GraphPattern,
        wanted: &Wanted,
    ) -> Result<Option<String>, ExplainError> {
        let variables = self.scope(part).into_iter().collect();
        let example = self.example(part, wanted, variables)?;
        Ok((!example.is_empty()).then(|| {
            let found = Wanted {
                values: example.into_iter().collect(),
                bound: BTreeSet::new(),
            };
            self.with_values(part, &found)
        }))
    }

    fn explain_filter(
        &mut self,
        expr: &Expression,
        inner: &GraphPattern,
        wanted: &Wanted,
    ) -> Result<Reason, ExplainError> {
        if !self.has_solution(inner, wanted)? {
            return self.explain(inner, wanted);
        }
        let conditions = chain(expr, |e| match e {
            Expression::And(left, right) => Some((left, right)),
            _ => None,
        });
        let filtered = |selection: &[&Expression]| {
            selection
                .iter()
                .fold(inner.clone(), |p, &expr| filter(expr.clone(), p))
        };

        let mut blamed = Vec::new();
        for &condition in &conditions {
            if !self.has_solution(&filtered(&[condition]), wanted)? {
                blamed.push(condition);
            }
        }
        let together = blamed.is_empty();
        if together {
            blamed.clone_from(&conditions);
            for condition in conditions {
                let rest: Vec<&Expression> = blamed
                    .iter()
                    .copied()
                    .filter(|&c| !std::ptr::eq(c, condition))
                    .collect();
                if !self.has_solution(&filtered(&rest), wanted)? {
                    blamed = rest;
                }
            }
        }

        let scope = self.scope(inner);
        let mut used = BTreeSet::new();
        let mut texts = Vec::new();
        for condition in blamed {
            used.extend(used_in(condition));
            texts.push(Condition {
                text: self.condition(condition),
                because: self.explain_exists(condition, inner, wanted)?.map(Box::new),
            });
        }
        used.retain(|variable| scope.contains(variable));
        let example = self.example(inner, wanted, used.into_iter().collect())?;
        Ok(Reason::Rejected {
            conditions: texts,
            together,
            example: example
                .into_iter()
                .map(|(variable, value)| (self.text(&variable), value))
                .collect(),
        })
    }

    /// The text of a condition. The parser reads `a != b` as `!(a = b)`.
    fn condition(&self, condition: &Expression) -> String {
        if let Expression::Not(negated) = condition {
            if let Expression::Equal(left, right) = &**negated {
                return self.text(&format!("({left} != {right})"));
            }
        }
        self.text(condition)
    }

    /// Why the pattern of an `EXISTS` has no match, if it is simple enough for a join to mean
    /// the same.
    fn explain_exists(
        &mut self,
        condition: &Expression,
        inner: &GraphPattern,
        wanted: &Wanted,
    ) -> Result<Option<Reason>, ExplainError> {
        let Expression::Exists(pattern) = condition else {
            return Ok(None);
        };
        // A variable of the outer solution is not visible in every nested part of a join.
        let simple = parts_of_join(pattern).iter().all(is_triple_or_path);
        let joined = join([inner, &**pattern]);
        if !simple || self.has_solution(&joined, wanted)? {
            return Ok(None);
        }
        self.explain(&joined, wanted).map(Some)
    }

    fn no_solution(&self, pattern: &GraphPattern, wanted: &Wanted) -> Reason {
        Reason::NoSolution {
            pattern: self.with_values(pattern, wanted),
        }
    }

    /// The text of a part, without invented names, and as short as SPARQL allows.
    fn text(&self, part: &impl ToString) -> String {
        let mut text = part.to_string().replace(&format!("?{BLANK}"), "_:");
        for (invented, name) in &self.names {
            text = text.replace(invented, name);
        }
        let text = text.replace(&format!(" {} ", rdf::TYPE), " a ");
        short_integers(text.trim_end_matches(" ."))
    }

    /// The text of a part with the wanted values. A triple pattern or a path has them in the
    /// place of the variables, any other part has them in a `VALUES` table in front.
    fn with_values(&self, part: &GraphPattern, wanted: &Wanted) -> String {
        let mut shown = substitute(part, wanted);
        if !is_triple_or_path(part) {
            if let (Some(values), _) = table(wanted, &self.scope(part)) {
                shown = join([&values, part]);
            }
        }
        if let GraphPattern::Bgp { patterns } = part {
            for triple in patterns {
                // A literal can't stand in the place of a predicate.
                if let NamedNodePattern::Variable(variable) = &triple.predicate {
                    if let Some(Term::Literal(value)) = wanted.values.get(variable) {
                        let (variable, value) = (variable.clone().into(), value.clone().into());
                        shown = filter(
                            Expression::Equal(Box::new(variable), Box::new(value)),
                            shown,
                        );
                    }
                }
            }
        }
        let pattern = self
            .graphs
            .iter()
            .rev()
            .fold(shown, |inner, name| GraphPattern::Graph {
                name: named_node(name, wanted),
                inner: Box::new(inner),
            });
        self.text(&pattern)
    }

    fn in_graph(&self, pattern: GraphPattern) -> GraphPattern {
        self.graphs
            .iter()
            .rev()
            .fold(pattern, |inner, name| GraphPattern::Graph {
                name: name.clone(),
                inner: Box::new(inner),
            })
    }

    /// The variables that a solution of this part can have.
    fn scope(&self, pattern: &GraphPattern) -> BTreeSet<Variable> {
        let mut scope = scope_of(pattern);
        for name in &self.graphs {
            if let NamedNodePattern::Variable(name) = name {
                scope.insert(name.clone());
            }
        }
        scope
    }

    /// `pattern`, restricted to the solutions with the wanted values.
    fn restricted(&self, pattern: &GraphPattern, wanted: &Wanted) -> GraphPattern {
        let scope = self.scope(pattern);
        let mut restricted = self.in_graph(pattern.clone());
        for variable in &wanted.bound {
            restricted = filter(Expression::Bound(variable.clone()), restricted);
        }

        let (values, computed) = table(wanted, &scope);
        if let Some(values) = values {
            restricted = join([&values, &restricted]);
        }
        for (variable, term) in computed {
            let index = self
                .terms
                .iter()
                .position(|t| t == term)
                .unwrap_or_default();
            let value = GraphPattern::Extend {
                inner: Box::default(),
                variable: variable.clone(),
                expression: Expression::FunctionCall(
                    Function::Custom(NamedNode::new_unchecked(WANTED)),
                    vec![Expression::Literal(Literal::from(index as u64))],
                ),
            };
            restricted = join([&value, &restricted]);
        }
        restricted
    }

    fn has_solution(&self, pattern: &GraphPattern, wanted: &Wanted) -> Result<bool, ExplainError> {
        let result = self.evaluate(Query::Ask {
            dataset: self.query.dataset().cloned(),
            pattern: self.restricted(pattern, wanted),
            base_iri: self.query.base_iri().cloned(),
        })?;
        Ok(!result.is_empty())
    }

    /// The values that one solution gives the variables. Empty if there is no solution.
    fn example(
        &self,
        pattern: &GraphPattern,
        wanted: &Wanted,
        variables: Vec<Variable>,
    ) -> Result<Vec<(Variable, Term)>, ExplainError> {
        let result = self.evaluate(Query::Select {
            dataset: self.query.dataset().cloned(),
            pattern: GraphPattern::Slice {
                inner: Box::new(GraphPattern::Project {
                    inner: Box::new(self.restricted(pattern, wanted)),
                    variables,
                }),
                start: 0,
                length: Some(1),
            },
            base_iri: self.query.base_iri().cloned(),
        })?;
        let values = result.rows.into_iter().next().unwrap_or_default();
        Ok(result
            .vars
            .into_iter()
            .zip(values)
            .filter_map(|(variable, value)| Some((variable, value?)))
            .collect())
    }

    fn evaluate(&self, query: Query) -> Result<QueryResult, ExplainError> {
        let query = PreparedQuery::from_query_with_versions(query, self.versions.to_vec())
            .map_err(ExplainError::Syntax)?;
        sparq_engine::query_prepared_with_budget_detailed(self.graph, &query, self.budget)
            .map_err(ExplainError::Failed)
    }
}

/// The wanted values of the variables in `scope` as a `VALUES` table, and those that such a
/// table can't hold.
fn table<'a>(
    wanted: &'a Wanted,
    scope: &BTreeSet<Variable>,
) -> (Option<GraphPattern>, Vec<(&'a Variable, &'a Term)>) {
    let (mut variables, mut row, mut others) = (Vec::new(), Vec::new(), Vec::new());
    for (variable, term) in &wanted.values {
        if !scope.contains(variable) {
            continue;
        }
        let ground = match term {
            Term::NamedNode(node) => GroundTerm::NamedNode(node.clone()),
            Term::Literal(literal) => GroundTerm::Literal(literal.clone()),
            Term::BlankNode(_) | Term::Triple(_) => {
                others.push((variable, term));
                continue;
            }
        };
        variables.push(variable.clone());
        row.push(Some(ground));
    }
    let values = (!variables.is_empty()).then(|| GraphPattern::Values {
        variables,
        bindings: vec![row],
    });
    (values, others)
}

fn is_triple_or_path(pattern: &GraphPattern) -> bool {
    matches!(
        pattern,
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. }
    )
}

/// Writes `"5"^^<http://www.w3.org/2001/XMLSchema#integer>` as `5`.
fn short_integers(text: &str) -> String {
    let datatype = format!("\"^^{}", xsd::INTEGER);
    let mut short = String::new();
    let mut rest = text;
    while let Some(end) = rest.find(&datatype) {
        let number = rest[..end].rfind('"').map_or(end, |quote| quote + 1);
        let digits = rest[number..end]
            .strip_prefix('-')
            .unwrap_or(&rest[number..end]);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            short.push_str(&rest[..number - 1]);
            short.push_str(&rest[number..end]);
        } else {
            short.push_str(&rest[..end + datatype.len()]);
        }
        rest = &rest[end + datatype.len()..];
    }
    short + rest
}

fn join<'a>(parts: impl IntoIterator<Item = &'a GraphPattern>) -> GraphPattern {
    parts
        .into_iter()
        .cloned()
        .reduce(|left, right| GraphPattern::Join {
            left: Box::new(left),
            right: Box::new(right),
        })
        .unwrap_or_default()
}

fn filter(expr: Expression, inner: GraphPattern) -> GraphPattern {
    GraphPattern::Filter {
        expr,
        inner: Box::new(inner),
    }
}

/// The operands of a chain of one binary operator, from left to right.
fn chain<'a, T>(
    whole: &'a T,
    split: impl Fn(&'a T) -> Option<(&'a Box<T>, &'a Box<T>)>,
) -> Vec<&'a T> {
    let mut operands = Vec::new();
    let mut open = vec![whole];
    while let Some(next) = open.pop() {
        match split(next) {
            Some((left, right)) => open.extend([&**right, &**left]),
            None => operands.push(next),
        }
    }
    operands
}

/// The parts of a join: every triple pattern, every path, and every other pattern as a whole.
/// Blank nodes become variables, because they can connect two parts.
fn parts_of_join(pattern: &GraphPattern) -> Vec<GraphPattern> {
    let mut parts = Vec::new();
    for part in chain(pattern, |p| match p {
        GraphPattern::Join { left, right } => Some((left, right)),
        _ => None,
    }) {
        match part {
            GraphPattern::Bgp { patterns } => {
                parts.extend(patterns.iter().map(|triple| GraphPattern::Bgp {
                    patterns: vec![open_triple(triple)],
                }));
            }
            GraphPattern::Path {
                subject,
                path,
                object,
            } => parts.push(GraphPattern::Path {
                subject: open_term(subject),
                path: path.clone(),
                object: open_term(object),
            }),
            _ => parts.push(part.clone()),
        }
    }
    parts
}

fn open_triple(triple: &TriplePattern) -> TriplePattern {
    TriplePattern {
        subject: open_term(&triple.subject),
        predicate: triple.predicate.clone(),
        object: open_term(&triple.object),
    }
}

fn open_term(term: &TermPattern) -> TermPattern {
    match term {
        TermPattern::BlankNode(node) => {
            TermPattern::Variable(Variable::new_unchecked(format!("{BLANK}{}", node.as_str())))
        }
        TermPattern::Triple(triple) => TermPattern::Triple(Box::new(open_triple(triple))),
        _ => term.clone(),
    }
}

/// Splits a selection of parts into groups that share no variable without a wanted value.
fn groups(
    selection: &[usize],
    scopes: &[BTreeSet<Variable>],
    wanted: &BTreeMap<Variable, Term>,
) -> Vec<Vec<usize>> {
    let mut groups: Vec<(HashSet<&Variable>, Vec<usize>)> = Vec::new();
    for &part in selection {
        let mut variables: HashSet<&Variable> = scopes[part]
            .iter()
            .filter(|variable| !wanted.contains_key(variable))
            .collect();
        let mut parts = vec![part];
        groups.retain_mut(|group| {
            if group.0.is_disjoint(&variables) {
                return true;
            }
            variables.extend(group.0.drain());
            parts.append(&mut group.1);
            false
        });
        parts.sort_unstable();
        groups.push((variables, parts));
    }
    groups.into_iter().map(|(_, parts)| parts).collect()
}

fn scope_of(pattern: &GraphPattern) -> BTreeSet<Variable> {
    let mut scope = BTreeSet::new();
    pattern.on_in_scope_variable(|variable| {
        scope.insert(variable.clone());
    });
    scope
}

/// Puts the wanted values into a triple pattern or a property path.
fn substitute(pattern: &GraphPattern, wanted: &Wanted) -> GraphPattern {
    match pattern {
        GraphPattern::Bgp { patterns } => GraphPattern::Bgp {
            patterns: patterns.iter().map(|t| triple_with(t, wanted)).collect(),
        },
        GraphPattern::Path {
            subject,
            path,
            object,
        } => GraphPattern::Path {
            subject: term_with(subject, wanted),
            path: path.clone(),
            object: term_with(object, wanted),
        },
        _ => pattern.clone(),
    }
}

fn triple_with(triple: &TriplePattern, wanted: &Wanted) -> TriplePattern {
    TriplePattern {
        subject: term_with(&triple.subject, wanted),
        predicate: named_node(&triple.predicate, wanted),
        object: term_with(&triple.object, wanted),
    }
}

fn term_with(pattern: &TermPattern, wanted: &Wanted) -> TermPattern {
    match pattern {
        TermPattern::Variable(variable) => wanted
            .values
            .get(variable)
            .map_or_else(|| pattern.clone(), as_pattern),
        TermPattern::Triple(triple) => TermPattern::Triple(Box::new(triple_with(triple, wanted))),
        _ => pattern.clone(),
    }
}

fn as_pattern(term: &Term) -> TermPattern {
    match term {
        Term::NamedNode(node) => TermPattern::NamedNode(node.clone()),
        Term::BlankNode(node) => TermPattern::BlankNode(node.clone()),
        Term::Literal(literal) => TermPattern::Literal(literal.clone()),
        Term::Triple(triple) => {
            let Triple {
                subject,
                predicate,
                object,
            } = &**triple;
            TermPattern::Triple(Box::new(TriplePattern {
                subject: as_pattern(&subject.clone().into()),
                predicate: NamedNodePattern::NamedNode(predicate.clone()),
                object: as_pattern(object),
            }))
        }
    }
}

fn named_node(pattern: &NamedNodePattern, wanted: &Wanted) -> NamedNodePattern {
    if let NamedNodePattern::Variable(variable) = pattern {
        if let Some(Term::NamedNode(node)) = wanted.values.get(variable) {
            return NamedNodePattern::NamedNode(node.clone());
        }
    }
    pattern.clone()
}

/// Each IRI and literal of a triple pattern, and a pattern with nothing else in it.
fn constants(triple: &TriplePattern) -> Vec<(Position, Term, GraphPattern)> {
    let open = || TriplePattern {
        subject: Variable::new_unchecked("s").into(),
        predicate: Variable::new_unchecked("p").into(),
        object: Variable::new_unchecked("o").into(),
    };
    let term = |pattern: &TermPattern| match pattern {
        TermPattern::NamedNode(node) => Some(Term::from(node.clone())),
        TermPattern::Literal(literal) => Some(literal.clone().into()),
        _ => None,
    };
    let mut constants = Vec::new();
    let mut add = |position, term, triple| {
        let patterns = vec![triple];
        constants.push((position, term, GraphPattern::Bgp { patterns }));
    };
    if let Some(subject) = term(&triple.subject) {
        let mut alone = open();
        alone.subject = triple.subject.clone();
        add(Position::Subject, subject, alone);
    }
    if let NamedNodePattern::NamedNode(predicate) = &triple.predicate {
        let mut alone = open();
        alone.predicate = predicate.clone().into();
        add(Position::Predicate, predicate.clone().into(), alone);
    }
    if let Some(object) = term(&triple.object) {
        let mut alone = open();
        alone.object = triple.object.clone();
        add(Position::Object, object, alone);
    }
    constants
}

fn variable_of(term: &TermPattern) -> Option<&Variable> {
    match term {
        TermPattern::Variable(variable) => Some(variable),
        _ => None,
    }
}

/// The variables of a triple pattern or path, the most likely one to have another value first.
fn changeable(pattern: &GraphPattern) -> Vec<&Variable> {
    let (subject, predicate, object) = match pattern {
        GraphPattern::Bgp { patterns } => match &patterns[..] {
            [triple] => (&triple.subject, Some(&triple.predicate), &triple.object),
            _ => return Vec::new(),
        },
        GraphPattern::Path {
            subject, object, ..
        } => (subject, None, object),
        _ => return Vec::new(),
    };
    let predicate = predicate.and_then(|predicate| match predicate {
        NamedNodePattern::Variable(variable) => Some(variable),
        NamedNodePattern::NamedNode(_) => None,
    });
    [variable_of(object), variable_of(subject), predicate]
        .into_iter()
        .flatten()
        .collect()
}

/// A part of a query.
#[derive(Clone, Copy)]
enum Node<'a> {
    Pattern(&'a GraphPattern),
    Expression(&'a Expression),
}

/// Visits a part and everything in it. It needs no more stack for a deeper query.
fn walk<'a>(whole: Node<'a>, mut visit: impl FnMut(Node<'a>)) {
    use Expression as E;
    use GraphPattern as G;
    let mut open = vec![whole];
    while let Some(node) = open.pop() {
        visit(node);
        let mut patterns: Vec<&GraphPattern> = Vec::new();
        let mut expressions: Vec<&Expression> = Vec::new();
        match node {
            Node::Pattern(pattern) => match pattern {
                G::Bgp { .. } | G::Path { .. } | G::Values { .. } => {}
                G::Join { left, right }
                | G::Union { left, right }
                | G::Minus { left, right }
                | G::Lateral { left, right } => patterns.extend([&**left, &**right]),
                G::LeftJoin {
                    left,
                    right,
                    expression,
                } => {
                    patterns.extend([&**left, &**right]);
                    expressions.extend(expression);
                }
                G::Filter { expr, inner } => {
                    patterns.push(inner);
                    expressions.push(expr);
                }
                G::Extend {
                    inner, expression, ..
                } => {
                    patterns.push(inner);
                    expressions.push(expression);
                }
                G::Graph { inner, .. }
                | G::Service { inner, .. }
                | G::OrderBy { inner, .. }
                | G::Project { inner, .. }
                | G::Distinct { inner }
                | G::Reduced { inner }
                | G::Slice { inner, .. }
                | G::Group { inner, .. } => patterns.push(inner),
            },
            Node::Expression(expression) => match expression {
                E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) => {}
                E::Exists(pattern) => patterns.push(pattern),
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
                | E::Divide(a, b) => expressions.extend([&**a, &**b]),
                E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => expressions.push(a),
                E::In(a, list) => {
                    expressions.push(a);
                    expressions.extend(list);
                }
                E::If(a, b, c) => expressions.extend([&**a, &**b, &**c]),
                E::Coalesce(list) | E::FunctionCall(_, list) => expressions.extend(list),
            },
        }
        open.extend(patterns.into_iter().map(Node::Pattern));
        open.extend(expressions.into_iter().map(Node::Expression));
    }
}

/// The variables in a condition, also those in the patterns after `EXISTS`.
fn used_in(condition: &Expression) -> BTreeSet<Variable> {
    let mut used = BTreeSet::new();
    walk(Node::Expression(condition), |node| match node {
        Node::Expression(Expression::Variable(variable) | Expression::Bound(variable)) => {
            used.insert(variable.clone());
        }
        Node::Expression(_) => {}
        Node::Pattern(pattern) => used.extend(scope_of(pattern)),
    });
    used
}

/// The names that the parser invents: variables for aggregates, which are printed as the
/// aggregate, and labels for `[]` and for the steps of a path, which are printed as a number.
/// Refuses a query with `SERVICE`.
fn invented_names(query: &GraphPattern) -> Result<Vec<(String, String)>, ExplainError> {
    use GraphPattern as G;
    let mut names = Vec::new();
    let mut labels = Vec::new();
    let mut service = false;
    walk(Node::Pattern(query), |node| match node {
        Node::Pattern(G::Bgp { patterns }) => {
            for triple in patterns {
                labels.extend([&triple.subject, &triple.object]);
            }
        }
        Node::Pattern(G::Path {
            subject, object, ..
        }) => labels.extend([subject, object]),
        Node::Pattern(G::Group { aggregates, .. }) => {
            for (variable, aggregate) in aggregates {
                names.push((variable.to_string(), aggregate.to_string()));
            }
        }
        Node::Pattern(G::Service { .. }) => service = true,
        _ => {}
    });
    if service {
        return Err(ExplainError::Service);
    }

    let mut numbered = BTreeMap::new();
    while let Some(term) = labels.pop() {
        match term {
            // A random number in hexadecimal digits.
            TermPattern::BlankNode(node) if node.as_str().len() > 24 => {
                let number = numbered.len() + 1;
                numbered.entry(node.to_string()).or_insert(number);
            }
            TermPattern::Triple(triple) => labels.extend([&triple.subject, &triple.object]),
            _ => {}
        }
    }
    names.extend(
        numbered
            .into_iter()
            .map(|(label, number)| (label, format!("_:anon{number}"))),
    );
    Ok(names)
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, 0)
    }
}

impl Reason {
    fn write(&self, f: &mut fmt::Formatter<'_>, indent: usize) -> fmt::Result {
        let list = |f: &mut fmt::Formatter<'_>, reasons: &[Self]| {
            for reason in reasons {
                item(f, indent)?;
                reason.write(f, indent + 1)?;
            }
            Ok(())
        };
        match self {
            Self::NoMatch {
                pattern,
                unused,
                instead,
            } => {
                write!(f, "nothing matches {pattern}")?;
                for (position, term) in unused {
                    let term = short_integers(&term.to_string());
                    write!(f, "; no triple has the {position} {term}")?;
                }
                if let Some(instead) = instead {
                    write!(f, "; there is {instead}")?;
                }
                Ok(())
            }
            Self::NoneTogether { patterns, lacks } => {
                f.write_str("each of these patterns has matches, but none fit together")?;
                if let Some(lacks) = lacks {
                    write!(f, "; one solution lacks only {lacks}")?;
                }
                for pattern in patterns {
                    item(f, indent)?;
                    f.write_str(pattern)?;
                }
                Ok(())
            }
            Self::Every(reasons) => {
                f.write_str("each of these reasons is enough:")?;
                list(f, reasons)
            }
            Self::EveryBranch(reasons) => {
                f.write_str("no branch of the UNION gives it:")?;
                list(f, reasons)
            }
            Self::Optional(reason) => {
                f.write_str("the OPTIONAL does not give it: ")?;
                reason.write(f, indent)
            }
            Self::Rejected {
                conditions,
                together,
                example,
            } => {
                let texts: Vec<&str> = conditions.iter().map(|c| c.text.as_str()).collect();
                if *together {
                    write!(f, "FILTER ({})", texts.join(" && "))?;
                } else {
                    let filters: Vec<String> = texts
                        .iter()
                        .map(|text| match in_brackets(text) {
                            true => format!("FILTER {text}"),
                            false => format!("FILTER ({text})"),
                        })
                        .collect();
                    f.write_str(&filters.join(" and also "))?;
                }
                f.write_str(" rejects every solution that reaches it")?;
                for (i, (name, value)) in example.iter().enumerate() {
                    let separator = if i == 0 { ", for example" } else { "," };
                    write!(
                        f,
                        "{separator} {name} = {}",
                        short_integers(&value.to_string())
                    )?;
                }
                for reason in conditions.iter().filter_map(|c| c.because.as_ref()) {
                    item(f, indent)?;
                    reason.write(f, indent + 1)?;
                }
                Ok(())
            }
            Self::OtherValue {
                variable,
                expression,
                value: Some(value),
            } => {
                let value = short_integers(&value.to_string());
                write!(f, "{variable} is {expression}, for example {value}")
            }
            Self::OtherValue {
                variable,
                expression,
                value: None,
            } => write!(f, "{variable} is {expression}, which has no value"),
            Self::Unbound { variables } => {
                write!(f, "no solution has a value for {}", names(variables))
            }
            Self::NotListed { variables } => {
                write!(f, "no row of VALUES ({}) fits", names(variables))
            }
            Self::Removed { pattern } => {
                write!(f, "MINUS {{ {pattern} }} removes every solution")
            }
            Self::CutOff { offset, limit } => {
                f.write_str("the solution exists, but")?;
                if let Some(limit) = limit {
                    write!(f, " LIMIT {limit}")?;
                }
                if *offset > 0 {
                    write!(f, " OFFSET {offset}")?;
                }
                f.write_str(" leaves it out")
            }
            Self::NoGraph { name } if name.starts_with('?') => {
                f.write_str("there are no named graphs")
            }
            Self::NoGraph { name } => write!(f, "there is no named graph {name}"),
            Self::NoSolution { pattern } => write!(f, "this part has no such solution: {pattern}"),
        }
    }
}

/// Whether the first bracket of an expression closes at its end.
fn in_brackets(text: &str) -> bool {
    let mut depth = 0;
    let end = text.find(|c| {
        depth += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        depth == 0
    });
    end == Some(text.len() - 1)
}

fn item(f: &mut fmt::Formatter<'_>, indent: usize) -> fmt::Result {
    write!(f, "\n{:width$}- ", "", width = indent * 2)
}

fn names(variables: &[Variable]) -> String {
    let names: Vec<String> = variables.iter().map(ToString::to_string).collect();
    names.join(" ")
}

#[cfg(test)]
mod tests {
    #[test]
    fn integers_are_written_as_numbers() {
        let long = |value: &str| format!("\"{value}\"^^<http://www.w3.org/2001/XMLSchema#integer>");
        for (value, short) in [("7", "7"), ("-12", "-12"), ("07", "07")] {
            let text = format!("?x = {} || ?y = \"7\"", long(value));
            let expected = format!("?x = {short} || ?y = \"7\"");
            assert_eq!(super::short_integers(&text), expected);
        }
        for value in ["", "-", "seven", "7.0", "--7"] {
            let text = format!("{} {} ", long(value), long("7"));
            assert_eq!(super::short_integers(&text), format!("{} 7 ", long(value)));
        }
    }
}
