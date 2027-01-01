//! The steps of a query, without a request to any source.
//!
//! [`Federation::explain`] runs the same code as [`Federation::query`]. Where that asks the
//! sources or the engine, this takes a note and continues with one solution that has a made-up
//! value for each variable.

use super::algebra::{certain, children, exists, expressions, joined, operands, scope, walk};
use super::graphs::quads;
use super::{
    one, parse, plan_terms, table_id, Ask, Federation, Keys, Place, QueryError, Run, Work, G,
};
use crate::planner::render_pattern_clause;
use crate::select::Select;
use crate::Relation;
use oxrdf::vocab::xsd;
use oxrdf::{Literal, NamedNode, Term, Variable};
use spargebra::algebra::{Expression, OrderExpression};
use spargebra::term::NamedNodePattern;
use spargebra::Query;
use sparq_fedplan::{PatternSources, SourceCandidate};
use std::collections::{BTreeMap, HashMap};

/// How a federation answers a query.
#[derive(Clone)]
#[non_exhaustive]
pub struct Explanation {
    /// In their order. If a step finds nothing, those that depend on it are left out.
    pub steps: Vec<Step>,
}

/// One step of an [`Explanation`].
#[derive(Clone)]
#[non_exhaustive]
pub struct Step {
    /// The triple patterns that it reads.
    pub patterns: Vec<Matches>,
    /// Only solutions with values of the steps before are needed, for these variables. The
    /// requests list the values, unless there are too many.
    pub values: Vec<String>,
    /// The variables of its solutions.
    pub vars: Vec<String>,
    /// Whether it is repeated as long as there are new values, to follow a path.
    pub repeated: bool,
    /// What is done.
    pub action: Action,
}

/// Who can have triples for a pattern.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Matches {
    /// The triple pattern in SPARQL, with its GRAPH if it has one.
    pub pattern: String,
    /// The members by their index, each with an estimate of how many such triples it has. That
    /// is `None` without statistics.
    pub members: Vec<(usize, Option<f64>)>,
}

/// What a [`Step`] does.
#[derive(Clone)]
#[non_exhaustive]
pub enum Action {
    /// Join patterns whose triples are at different members. [`Select::requests`] has the
    /// requests for this `selection`. If no member has triples for one of the patterns, nothing
    /// is asked.
    Join {
        /// The patterns with their filters.
        select: Box<Select>,
        /// The members for each pattern.
        selection: Vec<PatternSources>,
    },
    /// Ask each of these `members` for the same.
    Ask {
        /// The members by their index.
        members: Vec<usize>,
        /// The text of the request, with `…` in place of the values.
        query: String,
    },
    /// Evaluate a part of the query in this process.
    Here(Operation),
}

/// What is evaluated in this process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    /// The solutions of an earlier step, by its index.
    Step(usize),
    /// An operator of SPARQL and what it works on.
    Operator(String, Vec<Operation>),
}

/// How large a query is. To explain it takes more time and memory with each pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct QuerySize {
    /// The number of triple patterns, also in EXISTS. Each predicate in a path counts.
    pub patterns: usize,
    /// How deep its operators and expressions are nested.
    pub depth: usize,
    /// The length of its text with all names in full.
    pub bytes: usize,
}

impl QuerySize {
    /// Measure a query.
    pub fn of(sparql: &str) -> Result<QuerySize, QueryError> {
        let query = parse(sparql)?;
        let g = pattern_of(&query);
        let (mut patterns, mut depth) = (0, 0);
        quads(g, &None, &mut |_, _| patterns += 1);
        let (mut groups, mut tests) = (vec![(g, 1)], vec![]);
        while !groups.is_empty() || !tests.is_empty() {
            if let Some((g, at)) = groups.pop() {
                depth = depth.max(at);
                groups.extend(children(g).into_iter().map(|g| (g, at + 1)));
                tests.extend(expressions(g).into_iter().map(|e| (e, at + 1)));
            }
            if let Some((e, at)) = tests.pop() {
                depth = depth.max(at);
                tests.extend(operands(e).into_iter().map(|e| (e, at + 1)));
                if let Expression::Exists(g) = e {
                    groups.push((g, at + 1));
                }
            }
        }
        Ok(QuerySize {
            patterns,
            depth,
            bytes: query.to_string().len(),
        })
    }
}

fn pattern_of(query: &Query) -> &G {
    let (Query::Select { pattern, .. }
    | Query::Construct { pattern, .. }
    | Query::Describe { pattern, .. }
    | Query::Ask { pattern, .. }) = query;
    pattern
}

impl Federation<'_> {
    /// The steps in which [`query`](Self::query) answers this query. No member is asked for
    /// anything, except for the probes if there is a prober.
    ///
    /// The steps are those for a query that finds something and compares no blank nodes. In
    /// their requests, a name such as `<?g>` stands for a value of this variable.
    pub fn explain(&self, sparql: &str) -> Result<Explanation, QueryError> {
        let now = Literal::new_typed_literal("(the start of the query)", xsd::DATE_TIME);
        let (query, sources) = self.prepare(sparql, &now)?;
        let mut run = Run::new(&sources, &self.options, &query, Notes::default());
        let result = match &query {
            Query::Select { pattern, .. } => {
                run.solve(pattern, None)?;
                None
            }
            Query::Ask { pattern, .. } => {
                run.solve(&one(pattern), None)?;
                Some("ASK: is there a solution?".to_owned())
            }
            Query::Construct {
                template, pattern, ..
            } => {
                run.solve(pattern, None)?;
                let patterns = template.clone();
                Some(format!("CONSTRUCT {{ {} }}", G::Bgp { patterns }))
            }
            Query::Describe { pattern, .. } => {
                run.describe(pattern)?;
                Some("DESCRIBE: the triples about these nodes".to_owned())
            }
        };
        if let Some(result) = result {
            run.work.made(0, &|| result.clone(), Relation::default());
        }
        let mut steps = run.work.steps;
        name_values(&query, sparql, &mut steps);
        Ok(Explanation { steps })
    }
}

/// The steps so far.
#[derive(Default)]
struct Notes {
    steps: Vec<Step>,
    uses: Vec<Use>,
    /// The step that each table comes from.
    tables: HashMap<usize, usize>,
}

/// What becomes of the solutions of a step.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// Nothing yet. `true` if there are any.
    Open(bool),
    /// An EXISTS reads them.
    LookUp,
    /// Another step reads them.
    Done,
}

impl Notes {
    fn add(&mut self, step: Step, found: bool) {
        self.steps.push(step);
        self.uses.push(Use::Open(found));
    }

    /// The steps since `start` that have this use. They are done after that.
    fn take(&mut self, start: usize, wanted: impl Fn(Use) -> bool) -> Vec<Operation> {
        let uses = self.uses.iter_mut().enumerate().skip(start);
        let taken = uses.filter(|(_, u)| wanted(**u)).map(|(i, u)| {
            *u = Use::Done;
            Operation::Step(i)
        });
        taken.collect()
    }

    /// The operators in a pattern over tables.
    fn local(&mut self, g: &G) -> Operation {
        if let Some(id) = table_id(g) {
            return match self.tables.remove(&id) {
                Some(step) => {
                    self.uses[step] = Use::Done;
                    Operation::Step(step)
                }
                None => Operation::Operator("No solutions".into(), vec![]),
            };
        }
        let mut parts = match g {
            G::Join { .. } => joined(g),
            g => children(g),
        };
        // Those for each graph, and so on.
        parts.retain(|g| !matches!(g, G::Bgp { patterns } if patterns.is_empty()));
        let mut parts: Vec<Operation> = parts.into_iter().map(|g| self.local(g)).collect();
        if expressions(g).into_iter().any(|e| !exists(e).is_empty()) {
            parts.extend(self.take(0, |u| u == Use::LookUp));
        }
        Operation::Operator(operator(g), parts)
    }
}

impl Work for Notes {
    const NOTES: bool = true;

    fn ask(run: &mut Run<'_, Self>, ask: Ask<'_>) -> Result<Relation, QueryError> {
        let mut patterns = Vec::new();
        quads(ask.g, &run.place(), &mut |place, t| {
            let text = clause(place.as_ref(), t.to_string());
            if !patterns.iter().any(|known: &Matches| known.pattern == text) {
                patterns.push(run.matches(text, place, &plan_terms(t), &run.sources.at(place, t)));
            }
        });
        let values = ask.keys.map(|k| k.rows.vars.clone()).unwrap_or_default();
        let mut query = ask.query.sparql;
        if !values.is_empty() {
            let vars: Vec<String> = values.iter().map(|v| format!("?{v}")).collect();
            let vars = match &vars[..] {
                [v] => v.clone(),
                vars => format!("({})", vars.join(" ")),
            };
            query = query.replace(&ask.place, &format!("VALUES {vars} {{ … }}"));
        }
        let step = Step {
            patterns,
            values,
            vars: ask.query.project.clone(),
            repeated: false,
            action: Action::Ask {
                members: ask.sources.to_vec(),
                query,
            },
        };
        run.work.add(step, true);
        let values = run.values(ask.g).unwrap_or_default();
        Ok(solution(ask.query.project, &values, ask.keys))
    }

    fn stream(
        run: &mut Run<'_, Self>,
        select: &Select,
        selection: Vec<PatternSources>,
        keys: Option<&Keys>,
        _enough: Option<u64>,
        _shown: &[Variable],
    ) -> Result<Relation, QueryError> {
        let place = select.scope.graph.as_ref();
        let patterns = select.bgp.patterns.iter().zip(&selection);
        let patterns = patterns.map(|(t, from)| {
            let text = render_pattern_clause(t).unwrap_or_else(|e| e.to_string());
            run.matches(clause(place, text), &place.cloned(), t, &from.candidates)
        });
        let found = selection.iter().all(|p| !p.candidates.is_empty());
        let all = select.bgp.patterns.iter().flat_map(crate::planner::pattern_vars);
        let mut vars: Vec<String> = Vec::new();
        for v in select.scope.and(all.collect()) {
            if !vars.contains(&v) {
                vars.push(v);
            }
        }
        let step = Step {
            patterns: patterns.collect(),
            values: keys.map(|k| k.rows.vars.clone()).unwrap_or_default(),
            vars: vars.clone(),
            repeated: false,
            action: Action::Join {
                select: Box::new(select.clone()),
                selection,
            },
        };
        run.work.add(step, found);
        Ok(if found {
            let values = vars.iter().map(Variable::new_unchecked).map(made_up).collect();
            solution(vars, &values, keys)
        } else {
            Relation { vars, rows: vec![] }
        })
    }

    fn evaluate(run: &mut Run<'_, Self>, tree: G) -> Result<Relation, QueryError> {
        let values = run.values(&tree);
        let vars: Vec<String> = scope(&tree).into_iter().map(Variable::into_string).collect();
        let mut core = &tree;
        while let G::Project { inner, .. } = core {
            core = inner;
        }
        let step = match table_id(core) {
            // To leave out variables is no step.
            Some(id) => run.work.tables.remove(&id),
            None => {
                let step = Step {
                    patterns: vec![],
                    values: vec![],
                    vars: vec![],
                    repeated: false,
                    action: Action::Here(run.work.local(&tree)),
                };
                run.work.add(step, true);
                Some(run.work.steps.len() - 1)
            }
        };
        if let Some(step) = step {
            run.work.steps[step].vars.clone_from(&vars);
            run.work.uses[step] = Use::Open(values.is_some());
        }
        let mut used = Vec::new();
        walk(&tree, &mut |g| used.extend(table_id(g)));
        run.tables.retain(|id, _| !used.contains(id));
        Ok(match values {
            Some(values) => solution(vars, &values, None),
            None => Relation { vars, rows: vec![] },
        })
    }

    fn tabled(&mut self, id: usize, rows: &Relation) {
        let open = |i: &usize| self.uses[*i] == Use::Open(!rows.rows.is_empty());
        let open: Vec<usize> = (0..self.steps.len()).rev().filter(open).collect();
        let vars = |i: &&usize| &self.steps[**i].vars;
        let same = open.iter().find(|i| *vars(i) == rows.vars);
        let more = || open.iter().find(|i| rows.vars.iter().all(|v| vars(i).contains(v)));
        if let Some(&step) = same.or_else(more) {
            self.tables.insert(id, step);
            self.uses[step] = Use::Done;
        }
    }

    fn untabled(&mut self, id: usize, rows: &Relation) {
        if let Some(step) = self.tables.remove(&id) {
            self.uses[step] = Use::Open(!rows.rows.is_empty());
        }
    }

    fn looked_up(&mut self, start: usize) {
        self.repeat(start);
        for u in &mut self.uses[start..] {
            if matches!(u, Use::Open(_)) {
                *u = Use::LookUp;
            }
        }
    }

    fn made(&mut self, start: usize, how: &dyn Fn() -> String, rows: Relation) -> Relation {
        self.repeat(start);
        let open = self.uses[start..].contains(&Use::Open(true));
        let found = open || !rows.rows.is_empty();
        let parts = self.take(start, |u| matches!(u, Use::Open(_)));
        let step = Step {
            patterns: vec![],
            values: vec![],
            vars: rows.vars.clone(),
            repeated: false,
            action: Action::Here(Operation::Operator(how(), parts)),
        };
        self.add(step, found);
        if found {
            let values = rows.vars.iter().map(Variable::new_unchecked).map(made_up).collect();
            solution(rows.vars, &values, None)
        } else {
            Relation { vars: rows.vars, rows: vec![] }
        }
    }

    fn steps(&self) -> usize {
        self.steps.len()
    }
}

impl Notes {
    /// Combine the steps since `start` that differ only in the values they are for.
    fn repeat(&mut self, start: usize) {
        let here = |s: &Step| matches!(s.action, Action::Here(_));
        if self.steps[start..].iter().any(here) || self.tables.values().any(|s| *s >= start) {
            return;
        }
        let mut i = start;
        while i < self.steps.len() {
            match (start..i).find(|&j| self.steps[j].same(&self.steps[i])) {
                Some(j) => {
                    self.steps[j].repeated = true;
                    self.steps.remove(i);
                    self.uses.remove(i);
                }
                None => i += 1,
            }
        }
    }
}

impl Step {
    /// Whether both send the same requests, except for the values.
    fn same(&self, other: &Step) -> bool {
        let read = |s: &Step| -> Vec<String> {
            let mut read: Vec<String> = s.patterns.iter().map(|p| p.pattern.clone()).collect();
            match &s.action {
                Action::Join { select, .. } => {
                    read.extend(select.filters.iter().map(|f| f.expr.clone()));
                }
                Action::Ask { query, .. } => read.push(query.clone()),
                Action::Here(_) => {}
            }
            read
        };
        self.values == other.values && read(self) == read(other)
    }

    /// Call `f` with each text in this step that can have a name of a variable.
    fn texts(&mut self, f: &mut impl FnMut(&mut String)) {
        fn local(l: &mut Operation, f: &mut impl FnMut(&mut String)) {
            if let Operation::Operator(name, parts) = l {
                f(name);
                parts.iter_mut().for_each(|part| local(part, f));
            }
        }
        self.values.iter_mut().chain(&mut self.vars).for_each(&mut *f);
        match &mut self.action {
            Action::Join { .. } => {}
            Action::Ask { query, .. } => f(query),
            Action::Here(l) => local(l, f),
        }
    }
}

impl Run<'_, Notes> {
    fn matches(
        &self,
        pattern: String,
        place: &Place,
        t: &sparq_fedplan::TriplePattern,
        candidates: &[SourceCandidate],
    ) -> Matches {
        let estimate = |c: &SourceCandidate| {
            let about = &self.sources.descriptors[c.source];
            let part = t.predicate_iri().and_then(|p| about.predicate(p));
            // The statistics are about the default graph, and need predicates to be used.
            let described = place.is_none()
                && self.sources.dataset.is_none()
                && about.predicates().next().is_some();
            let known = if described {
                part.map_or(about.total_triples, |part| part.triples) > 0
            } else {
                // Only a probe gives another number.
                c.estimated_cardinality != self.sources.guess(t)
            };
            (c.source, known.then_some(c.estimated_cardinality))
        };
        Matches {
            pattern,
            members: candidates.iter().map(estimate).collect(),
        }
    }

    /// A solution of a pattern over tables, or `None` if it has none. Variables that may be
    /// without a value are left out. Expressions count as without errors, and filters as true.
    fn values(&self, g: &G) -> Option<Values> {
        let of = |g| self.values(g);
        if let Some(id) = table_id(g) {
            let rows = &self.tables.get(&id)?.rows;
            let row = rows.vars.iter().map(Variable::new_unchecked).zip(rows.rows.first()?);
            return Some(row.filter_map(|(v, cell)| Some((v, cell.clone()?))).collect());
        }
        Some(match g {
            G::Values { bindings, .. } if bindings.is_empty() => return None,
            G::Join { left, right } => {
                let (left, mut values) = (of(left)?, of(right)?);
                values.extend(left);
                values
            }
            G::Union { left, right } => match (of(left), of(right)) {
                (Some(mut left), Some(right)) => {
                    left.retain(|v, _| right.contains_key(v));
                    left
                }
                (left, right) => return left.or(right),
            },
            G::LeftJoin { left, .. } | G::Minus { left, .. } => of(left)?,
            G::Extend {
                inner, variable, ..
            } => {
                let mut values = of(inner)?;
                values.extend([made_up(variable.clone())]);
                values
            }
            G::Project { inner, variables } => {
                let mut values = of(inner)?;
                values.retain(|v, _| variables.contains(v));
                values
            }
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                let mut values = match of(inner) {
                    None if !variables.is_empty() => return None,
                    inner => inner.unwrap_or_default(),
                };
                values.retain(|v, _| variables.contains(v));
                values.extend(aggregates.iter().map(|(v, _)| made_up(v.clone())));
                values
            }
            G::Filter { inner, .. }
            | G::OrderBy { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::Slice { inner, .. } => of(inner)?,
            g => certain(g, false).into_iter().map(made_up).collect(),
        })
    }
}

type Values = BTreeMap<Variable, Term>;

fn made_up(v: Variable) -> (Variable, Term) {
    let value = NamedNode::new_unchecked(v.to_string());
    (v, value.into())
}

/// One solution with these values, or those in `keys` where there are any.
fn solution(vars: Vec<String>, values: &Values, keys: Option<&Keys>) -> Relation {
    let value = |v: &String| {
        let given = keys.and_then(|k| {
            let column = k.rows.vars.iter().position(|w| w == v)?;
            k.rows.rows.first()?[column].clone()
        });
        given.or_else(|| values.get(&Variable::new_unchecked(v)).cloned())
    };
    Relation {
        rows: vec![vars.iter().map(value).collect()],
        vars,
    }
}

/// A triple pattern in its graph.
fn clause(place: Option<&NamedNodePattern>, text: String) -> String {
    match place {
        Some(name) => format!("GRAPH {name} {{ {text} }}"),
        None => text,
    }
}

/// The operator as in a query, without the patterns that it works on.
fn operator(g: &G) -> String {
    let vars = |vars: &[Variable]| {
        let vars: Vec<String> = vars.iter().map(ToString::to_string).collect();
        vars.join(" ")
    };
    match g {
        G::Join { .. } => "Join".into(),
        G::LeftJoin { expression, .. } => match expression {
            Some(e) => format!("OPTIONAL with FILTER ({e})"),
            None => "OPTIONAL".into(),
        },
        G::Union { .. } => "UNION".into(),
        G::Minus { .. } => "MINUS".into(),
        G::Filter { expr, .. } => format!("FILTER ({expr})"),
        G::Extend {
            variable,
            expression,
            ..
        } => format!("BIND ({expression} AS {variable})"),
        G::OrderBy { expression, .. } => {
            let keys = expression.iter().map(|key| match key {
                OrderExpression::Asc(e) => format!("ASC({e})"),
                OrderExpression::Desc(e) => format!("DESC({e})"),
            });
            format!("ORDER BY {}", keys.collect::<Vec<_>>().join(" "))
        }
        G::Project { variables, .. } => format!("SELECT {}", vars(variables)),
        G::Distinct { .. } => "DISTINCT".into(),
        G::Reduced { .. } => "REDUCED".into(),
        G::Slice { start, length, .. } => {
            let mut text = length.map_or_else(String::new, |n| format!("LIMIT {n}"));
            if *start > 0 {
                text += &format!("{}OFFSET {start}", if text.is_empty() { "" } else { " " });
            }
            text
        }
        G::Group {
            variables,
            aggregates,
            ..
        } => {
            let values = aggregates.iter().map(|(v, a)| format!("({a} AS {v})"));
            let values = values.collect::<Vec<_>>().join(" ");
            if variables.is_empty() {
                format!("All in one group: {values}")
            } else {
                format!("GROUP BY {}: {values}", vars(variables))
            }
        }
        g => g.to_string(),
    }
}

/// The parser makes up long names for aggregates, and for the IRIs of a DESCRIBE.
fn name_values(query: &Query, sparql: &str, steps: &mut [Step]) {
    let mut names = Vec::new();
    walk(pattern_of(query), &mut |g| match g {
        G::Group { aggregates, .. } => names.extend(aggregates.iter().map(|(v, _)| v.clone())),
        G::Extend { variable, .. } => names.push(variable.clone()),
        _ => {}
    });
    names.retain(|v| !sparql.contains(v.as_str()));
    let mut free = "value".to_owned();
    while sparql.contains(&free) {
        free.push('_');
    }
    for (i, name) in names.iter().enumerate() {
        let new = format!("{free}{}", i + 1);
        let mut rename = |text: &mut String| *text = text.replace(name.as_str(), &new);
        steps.iter_mut().for_each(|step| step.texts(&mut rename));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_of_a_query() {
        for (query, patterns, depth) in [
            // SELECT and the pattern.
            ("SELECT * { ?s ?p ?o }", 1, 2),
            ("SELECT * { ?s ?p ?o . ?o ?q ?x }", 2, 2),
            // SELECT, FILTER, `=`, and what it compares.
            ("SELECT * { ?s ?p ?o FILTER(?o = 1) }", 1, 4),
            ("SELECT * { ?s ?p ?o FILTER(!(?o = 1)) }", 1, 5),
            // SELECT, FILTER, NOT, EXISTS, FILTER, `=`, and what it compares.
            ("SELECT * { ?s ?p ?o FILTER NOT EXISTS { ?s ?q ?x FILTER(?x = ?o) } }", 2, 7),
            // SELECT, and one UNION in the other.
            ("SELECT * { { ?s ?p ?o } UNION { ?s ?q ?o } UNION { ?s ?r ?o } }", 3, 4),
        ] {
            let size = QuerySize::of(query).unwrap();
            assert_eq!((size.patterns, size.depth), (patterns, depth), "{query}");
        }
    }
}
