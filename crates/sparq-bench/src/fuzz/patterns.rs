//! Random graph patterns (#8122): basic patterns, `OPTIONAL`, `UNION`, `MINUS`, `EXISTS`,
//! subqueries, groups in braces, `BIND`, `VALUES`, filters and property paths, nested in each
//! other. The category `graph` adds `GRAPH`, `FROM` and `FROM NAMED` (#8161).
//!
//! A small set of variables is shared by all levels. So an inner group often reuses a variable
//! that the outer one binds, leaves unbound or can't see, which is what the scope rules of
//! SPARQL §18.2 are about.
//!
//! Some combinations are not generated. A difference between the references has to be reviewed
//! by hand, so an engine that is known to depart would fail the run:
//!
//! | Not generated | Why |
//! |---|---|
//! | `MINUS` inside `EXISTS` | The 2013 text replaces the outer variables before `MINUS` compares domains, the SPARQL 1.2 draft keeps them. sparq follows the 2013 text (`skills/sparql-query/exists-minus.md`), Oxigraph does not. |
//! | Inside `EXISTS`, a subquery that uses an outer variable without selecting it | sparq gives the subquery the outer value, as the 1.2 draft does. Oxigraph and Jena do not. |
//! | Inside `EXISTS`, a group in braces, a branch of `UNION`, a `GRAPH` or a subquery that tests an outer variable which it does not bind | Jena 5.2 reads the variable as unbound in some shapes. The group of `EXISTS` itself and `OPTIONAL` do test such variables. |
//! | `MINUS` with two shared variables of which the left side can leave one unbound | Jena 5.2 also removes rows that disagree with the right side. |
//! | `ex:p\|^ex:p` | Oxigraph 0.5 gives each pair once, also when both sides have it. |
//! | `GRAPH ?g` with `MINUS`, a subquery or no triples of its own, or with `?g` inside, unless the group always binds it and has no inner group | Oxigraph 0.5 reads `?g` as bound inside, evaluates a subquery over all graphs, and does not repeat a group without triples for each graph. |
//! | `GRAPH` with a fixed name and no triples of its own | Oxigraph 0.5 has a solution also when the dataset has no such graph. |
//! | More than one `FROM` without `DISTINCT`, or with a `COUNT` | Oxigraph 0.5 repeats a statement that is in two of the graphs. `dataset_blank_nodes.rs` in `sparq-engine` tests the merge. |
//! | The same `FROM NAMED` twice | Jena 5.2 refuses it. |

use super::{graphs, Rng};

/// Triples of one query. It bounds the size of the largest cross product: a graph has at most
/// sixteen subjects, and Jena's worker sends at most 64 MiB.
const TRIPLES: u8 = 5;

/// The kinds of element that a group can have after its first triples.
#[derive(Clone, Copy, PartialEq)]
enum Element {
    Triples,
    Optional,
    Union,
    Minus,
    Exists,
    Subquery,
    Group,
    Graph,
    Filter,
    Bind,
    Values,
}

/// `None` when this seed keeps one of the older shapes of `gen_query`. Other categories draw
/// nothing here, so the seeds that `case` pins keep their queries.
pub(super) fn query(rng: &mut Rng, category: &str) -> Option<String> {
    let first = match category {
        "bgp" => Element::Triples,
        "optional" => Element::Optional,
        "union" => Element::Union,
        "minus" => Element::Minus,
        "exists" => Element::Exists,
        "subquery" => Element::Subquery,
        "graph" => Element::Graph,
        _ => return None,
    };
    if !rng.chance(3, 4) {
        return None;
    }
    let mut patterns = Patterns {
        rng,
        triples: TRIPLES,
        fresh: 0,
        graphs: category == "graph",
        in_exists: false,
        own_only: false,
        any_graph: false,
        start: false,
    };
    let (body, scope) = patterns.group(2, Some(first));
    Some(patterns.head(&body, &scope))
}

/// The `WHERE` of an update over named graphs.
pub(super) struct Where {
    pub(super) body: String,
    /// The variables that a solution can bind.
    pub(super) vars: Vec<String>,
    /// `FROM` and `FROM NAMED` clauses, or nothing.
    pub(super) dataset: String,
}

pub(super) fn update_where(rng: &mut Rng, triples: u8) -> Where {
    let mut patterns = Patterns {
        rng,
        triples,
        fresh: 0,
        graphs: true,
        in_exists: false,
        own_only: false,
        any_graph: false,
        start: false,
    };
    let number = patterns.rng.below(2 * patterns.operators());
    let first = if number < patterns.operators() {
        patterns.operator(number)
    } else {
        Element::Triples
    };
    let (body, scope) = patterns.group(2, Some(first));
    let mut dataset = patterns.from();
    if merges(&dataset) && body.contains("COUNT(") {
        dataset.clear();
    }
    Where {
        body,
        vars: scope.vars().map(str::to_string).collect(),
        dataset,
    }
}

/// Whether the default graph is made of more than one graph.
pub(super) fn merges(dataset: &str) -> bool {
    dataset.matches("FROM ex:").count() > 1
}

struct Patterns<'a> {
    rng: &'a mut Rng,
    /// Triples that may still be written.
    triples: u8,
    /// The number of names given out so far.
    fresh: u8,
    /// The query reads named graphs.
    graphs: bool,
    in_exists: bool,
    /// Tests and computed values use the variables of their own group only.
    own_only: bool,
    /// Inside `GRAPH` with a variable.
    any_graph: bool,
    /// The next group starts with triples.
    start: bool,
}

const NODES: &[&str] = &["?x", "?y", "?z"];
/// `?g` mostly has the name of a graph, about which the data says little.
const NODES_AND_GRAPHS: &[&str] = &["?x", "?y", "?z", "?x", "?y", "?z", "?g"];
const NUMBERS: &[&str] = &["?a", "?b"];
/// All names that more than one group may use. None of them is the start of another name.
const SHARED: &[&str] = &["?x", "?y", "?z", "?a", "?b", "?n", "?g"];

/// The variables that a group shows to the outside, in the order of their first use, and
/// whether every solution binds them.
#[derive(Default)]
struct Scope(Vec<(String, bool)>);

impl Scope {
    fn add(&mut self, var: &str, bound: bool) {
        match self.0.iter_mut().find(|(v, _)| v == var) {
            Some((_, b)) => *b |= bound,
            None => self.0.push((var.to_string(), bound)),
        }
    }

    fn vars(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(v, _)| v.as_str())
    }

    fn has(&self, var: &str) -> bool {
        self.vars().any(|v| v == var)
    }

    fn binds(&self, var: &str) -> bool {
        self.0.iter().any(|(v, bound)| v == var && *bound)
    }
}

impl Patterns<'_> {
    fn pick<'s>(&mut self, from: &[&'s str]) -> &'s str {
        from[self.rng.below(from.len() as u64) as usize]
    }

    fn head(&mut self, body: &str, scope: &Scope) -> String {
        let some = !scope.0.is_empty();
        let mut from = self.from();
        let merge = merges(&from);
        if merge && body.contains("COUNT(") {
            from.clear();
        }
        match self.rng.below(6) {
            _ if merge && some => {
                let vars = self.some(scope).join(" ");
                format!("SELECT DISTINCT {vars} {from}WHERE {body}")
            }
            0 => format!("SELECT (COUNT(*) AS ?rows) {from}WHERE {body}"),
            1 if some => {
                let vars = self.some(scope).join(" ");
                format!("SELECT DISTINCT {vars} {from}WHERE {body}")
            }
            2 if some => {
                let vars = self.some(scope).join(" ");
                format!("SELECT {vars} {from}WHERE {body}")
            }
            _ => format!("SELECT * {from}WHERE {body}"),
        }
    }

    /// Some queries over named graphs choose their own dataset.
    fn from(&mut self) -> String {
        let mut clauses = String::new();
        if self.graphs && self.rng.chance(1, 4) {
            // The first two are of both kinds in most queries, or there is little to find.
            let first = self.rng.below(2);
            for i in 0..1 + self.rng.below(5) {
                let kind = if i < 2 {
                    ["FROM", "FROM NAMED"][((first + i) % 2) as usize]
                } else {
                    self.pick(&["FROM", "FROM NAMED"])
                };
                let clause = format!("{kind} {} ", self.pick(graphs::NAMES));
                if !clauses.contains(&clause) {
                    clauses.push_str(&clause);
                }
            }
        }
        clauses
    }

    fn nodes(&self) -> &'static [&'static str] {
        if self.graphs {
            NODES_AND_GRAPHS
        } else {
            NODES
        }
    }

    /// All names that a test may use.
    fn names(&self) -> &'static [&'static str] {
        &SHARED[..SHARED.len() - usize::from(!self.graphs)]
    }

    /// One or more of the variables.
    fn some(&mut self, scope: &Scope) -> Vec<String> {
        let keep = self.rng.below(scope.0.len() as u64) as usize;
        (0..)
            .zip(scope.vars())
            .filter(|&(i, _)| i == keep || self.rng.chance(1, 2))
            .map(|(_, v)| v.to_string())
            .collect()
    }

    fn group(&mut self, depth: u8, first: Option<Element>) -> (String, Scope) {
        let mut scope = Scope::default();
        let mut parts = Vec::new();
        // A group can also start with OPTIONAL, UNION and so on.
        if std::mem::take(&mut self.start) {
            self.triples = self.triples.max(1);
            parts.push(self.triples(&mut scope));
        } else if first == Some(Element::Triples) || self.rng.chance(7, 8) {
            parts.push(self.triples(&mut scope));
        }
        if let Some(first) = first {
            parts.push(self.element(first, depth, &mut scope));
        }
        for _ in 0..self.rng.below(3) {
            let operators = if depth == 0 { 0 } else { self.operators() };
            let next = match self.rng.below(5 + operators) {
                0 => Element::Triples,
                1 | 2 => Element::Filter,
                3 => Element::Bind,
                4 => Element::Values,
                n => self.operator(n - 5),
            };
            parts.push(self.element(next, depth, &mut scope));
        }
        (format!("{{ {} }}", parts.join(" ")), scope)
    }

    fn operators(&self) -> u64 {
        if self.graphs {
            11
        } else {
            7
        }
    }

    fn operator(&self, number: u64) -> Element {
        match number {
            0 | 1 => Element::Optional,
            3 if !self.in_exists && !self.any_graph => Element::Minus,
            2 | 3 => Element::Union,
            4 => Element::Exists,
            5 => Element::Group,
            6 if self.any_graph => Element::Group,
            6 => Element::Subquery,
            _ => Element::Graph,
        }
    }

    /// A group in braces, a branch of `UNION`, or the body of a subquery or of `GRAPH`.
    fn nested(&mut self, depth: u8, first: Option<Element>) -> (String, Scope) {
        let outer = std::mem::replace(&mut self.own_only, self.in_exists);
        let group = self.group(depth, first);
        self.own_only = outer;
        group
    }

    fn element(&mut self, element: Element, depth: u8, scope: &mut Scope) -> String {
        let d = depth.saturating_sub(1);
        match element {
            Element::Triples => self.triples(scope),
            Element::Optional => {
                let (inner, vars) = self.group(d, None);
                vars.vars().for_each(|v| scope.add(v, false));
                format!("OPTIONAL {inner}")
            }
            Element::Union => {
                let ((left, one), (right, two)) = (self.nested(d, None), self.nested(d, None));
                for v in one.vars().chain(two.vars()) {
                    scope.add(v, one.binds(v) && two.binds(v));
                }
                format!("{left} UNION {right}")
            }
            Element::Minus => {
                let (mut inner, vars) = self.group(d, None);
                let shared: Vec<_> = vars.vars().filter(|v| scope.has(v)).collect();
                if shared.len() > 1 {
                    for var in shared.iter().filter(|v| !scope.binds(v)) {
                        inner = inner.replace(var, &self.name());
                    }
                }
                format!("MINUS {inner}")
            }
            Element::Exists => {
                let not = self.pick(&["", "NOT "]);
                let outer = std::mem::replace(&mut self.in_exists, true);
                let exists = format!("{not}EXISTS {}", self.group(d, None).0);
                self.in_exists = outer;
                if self.rng.chance(1, 4) {
                    let other = self.condition(scope);
                    let op = self.pick(&["&&", "||"]);
                    format!("FILTER({exists} {op} {other})")
                } else {
                    format!("FILTER {exists}")
                }
            }
            Element::Subquery => self.subquery(d, scope),
            Element::Group => {
                let (inner, vars) = self.nested(d, None);
                vars.0.iter().for_each(|(v, bound)| scope.add(v, *bound));
                inner
            }
            Element::Graph => {
                let name = if self.rng.chance(1, 2) {
                    self.pick(graphs::NAMES)
                } else {
                    self.pick(&["?g", "?g", "?g", "?g", "?g", "?x"])
                };
                let outer = self.any_graph;
                self.any_graph |= name.starts_with('?');
                self.start = true;
                let number = self.rng.below(2 * self.operators());
                let first = (d > 0 && number < self.operators()).then(|| self.operator(number));
                let (mut inner, mut vars) = self.nested(d, first);
                self.any_graph = outer;
                if name.starts_with('?') {
                    let simple = vars.binds(name) && inner.matches('{').count() == 1;
                    if inner.contains(name) && !simple {
                        let local = self.name();
                        inner = inner.replace(name, &local);
                        for (var, _) in vars.0.iter_mut().filter(|(v, _)| v == name) {
                            var.clone_from(&local);
                        }
                    }
                    vars.add(name, true);
                }
                vars.0.iter().for_each(|(v, bound)| scope.add(v, *bound));
                format!("GRAPH {name} {inner}")
            }
            Element::Filter => format!("FILTER({})", self.condition(scope)),
            Element::Bind => {
                let value = self.value(scope);
                let name = self.name();
                scope.add(&name, false);
                format!("BIND({value} AS {name})")
            }
            Element::Values => self.values(scope),
        }
    }

    fn name(&mut self) -> String {
        self.fresh += 1;
        format!("?v{}", self.fresh)
    }

    /// One or two triples, mostly about a node that the group already has.
    fn triples(&mut self, scope: &mut Scope) -> String {
        let count = (1 + self.rng.below(2) as u8).min(self.triples);
        self.triples -= count;
        let mut out = String::new();
        for _ in 0..count {
            let known: Vec<_> = self
                .nodes()
                .iter()
                .copied()
                .filter(|n| scope.has(n))
                .collect();
            let subject = if known.is_empty() || self.rng.chance(1, 6) {
                self.pick(self.nodes())
            } else {
                self.pick(&known)
            };
            scope.add(subject, true);
            let (predicate, object) = match self.rng.below(8) {
                0..=2 => (
                    self.pick(&["ex:p", "ex:p", "^ex:p", "ex:p/ex:p", "ex:p+"]),
                    self.pick(self.nodes()),
                ),
                3..=5 => ("ex:age", self.pick(NUMBERS)),
                6 if self.graphs => ("ex:in", "?g"),
                6 => ("ex:name", "?n"),
                _ => ("a", "ex:T"),
            };
            // It has many more answers than one triple.
            if predicate == "ex:p+" {
                self.triples = self.triples.saturating_sub(1);
            }
            if object.starts_with('?') {
                scope.add(object, true);
            }
            out.push_str(&format!("{subject} {predicate} {object} . "));
        }
        out.trim_end().to_string()
    }

    /// A variable that is mostly in scope. A filter over any other one is an error there, even
    /// when an outer group binds it.
    fn variable(&mut self, scope: &Scope, like: &[&'static str]) -> String {
        let known: Vec<_> = scope.vars().filter(|v| like.contains(v)).collect();
        if known.is_empty() && self.own_only {
            return self.name();
        }
        if known.is_empty() || (self.rng.chance(1, 8) && !self.own_only) {
            return self.pick(like).to_string();
        }
        self.pick(&known).to_string()
    }

    fn condition(&mut self, scope: &Scope) -> String {
        match self.rng.below(8) {
            0..=2 => {
                let var = self.variable(scope, NUMBERS);
                let op = self.pick(&["<", "<=", ">", ">="]);
                format!("{var} {op} {}", self.rng.below(120))
            }
            3 => {
                let not = self.pick(&["", "!"]);
                let var = self.variable(scope, self.names());
                format!("{not}bound({var})")
            }
            4 => {
                let not = self.pick(&["", "!"]);
                let (one, two) = (
                    self.variable(scope, self.nodes()),
                    self.variable(scope, self.nodes()),
                );
                format!("{not}sameTerm({one}, {two})")
            }
            5 => {
                let (one, two) = (self.variable(scope, NUMBERS), self.variable(scope, NUMBERS));
                format!("{one} < {two} + {}", self.rng.below(40))
            }
            6 => {
                let node = self.variable(scope, self.nodes());
                let (i, j) = (self.rng.below(8), self.rng.below(8));
                let not = self.pick(&["", "NOT "]);
                format!("{node} {not}IN (ex:n{i}, ex:n{j})")
            }
            _ => {
                let (one, two) = (self.condition(scope), self.condition(scope));
                let op = self.pick(&["&&", "||"]);
                format!("({one} {op} {two})")
            }
        }
    }

    fn value(&mut self, scope: &Scope) -> String {
        match self.rng.below(5) {
            0 => format!("{} + 1", self.variable(scope, NUMBERS)),
            1 => format!("COALESCE({}, 0)", self.variable(scope, NUMBERS)),
            2 => format!("STR({})", self.variable(scope, self.nodes())),
            3 => {
                let var = self.variable(scope, self.names());
                format!("bound({var})")
            }
            _ => self.variable(scope, self.nodes()),
        }
    }

    fn values(&mut self, scope: &mut Scope) -> String {
        let node = self.variable(scope, self.nodes());
        let nodes: Vec<_> = (0..1 + self.rng.below(4))
            .map(|_| match self.rng.below(8) {
                0 => "UNDEF".to_string(),
                _ if node == "?g" => self.pick(graphs::NAMES).to_string(),
                _ => format!("ex:n{}", self.rng.below(8)),
            })
            .collect();
        scope.add(&node, !nodes.iter().any(|n| n == "UNDEF"));
        if self.rng.chance(1, 3) {
            let name = self.name();
            scope.add(&name, true);
            let rows: Vec<_> = (1..)
                .zip(&nodes)
                .map(|(i, n)| format!("({n} {i})"))
                .collect();
            return format!("VALUES ({node} {name}) {{ {} }}", rows.join(" "));
        }
        format!("VALUES {node} {{ {} }}", nodes.join(" "))
    }

    fn subquery(&mut self, depth: u8, scope: &mut Scope) -> String {
        // Its hidden variables join nothing outside, so it often adds a cross product.
        self.triples = self.triples.saturating_sub(1);
        let (mut body, inner) = self.nested(depth, None);
        if inner.0.is_empty() {
            return body;
        }
        let shown = self.some(&inner);
        shown.iter().for_each(|v| scope.add(v, inner.binds(v)));
        if self.in_exists {
            for var in SHARED.iter().filter(|v| !shown.iter().any(|s| s == *v)) {
                body = body.replace(var, &self.name());
            }
        }
        let vars = shown.join(" ");
        match self.rng.below(4) {
            0 => {
                let name = self.name();
                scope.add(&name, true);
                format!("{{ SELECT {vars} (COUNT(*) AS {name}) WHERE {body} GROUP BY {vars} }}")
            }
            1 => format!("{{ SELECT DISTINCT {vars} WHERE {body} }}"),
            _ => format!("{{ SELECT {vars} WHERE {body} }}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{case, graphs};
    use std::collections::BTreeSet;

    const CATEGORIES: [&str; 7] = [
        "bgp", "optional", "union", "minus", "exists", "subquery", "graph",
    ];

    const OPERATORS: [&str; 7] = [
        "OPTIONAL",
        "UNION",
        "MINUS",
        "EXISTS",
        "WHERE",
        "GRAPH ex:g",
        "GRAPH ?",
    ];

    /// The operator that opens each group, after those that stand around it.
    fn groups(query: &str) -> Vec<Vec<&'static str>> {
        let (mut open, mut all) = (Vec::new(), Vec::new());
        for (at, brace) in query.match_indices(['{', '}']) {
            if brace == "}" {
                open.pop();
                continue;
            }
            let mut words = query[..at].split_whitespace().rev();
            let (last, before) = (words.next().unwrap(), words.next().unwrap());
            let opener = OPERATORS.into_iter().find(|operator| {
                *operator == last || format!("{before} {last}").starts_with(operator)
            });
            open.push(opener);
            all.push(open.iter().copied().flatten().collect());
        }
        all
    }

    #[test]
    fn operators_stand_inside_each_other() {
        // `MINUS` and subqueries (`WHERE`) are left out at any depth of these.
        let left_out = [
            ("EXISTS", "MINUS"),
            ("GRAPH ?", "MINUS"),
            ("GRAPH ?", "WHERE"),
        ];
        let mut seen = BTreeSet::new();
        for cat in CATEGORIES {
            for seed in 0..2000 {
                let query = case(seed, cat).1;
                for group in groups(&query) {
                    // The first WHERE is the query itself.
                    let Some((inner, around)) = group[1..].split_last() else {
                        continue;
                    };
                    let wrong = |outer: &&str| left_out.contains(&(*outer, *inner));
                    assert!(!around.iter().any(wrong), "{query}");
                    seen.extend(around.last().map(|outer| (*outer, *inner)));
                }
            }
        }
        let mut expected: BTreeSet<_> = OPERATORS
            .iter()
            .flat_map(|outer| OPERATORS.iter().map(move |inner| (*outer, *inner)))
            .collect();
        expected.retain(|pair| !left_out.contains(pair));
        assert_eq!(seen, expected);
    }

    #[test]
    fn dataset_clauses_leave_out_what_a_reference_gets_wrong() {
        let mut seen = BTreeSet::new();
        for seed in 0..2000 {
            let query = case(seed, "graph").1;
            let clauses: Vec<_> = query
                .split("FROM ")
                .skip(1)
                .map(|clause| clause.split(" WHERE").next().unwrap().trim())
                .collect();
            let plain = clauses.iter().filter(|c| !c.starts_with("NAMED")).count();
            let distinct = query.contains("SELECT DISTINCT") && !query.contains("COUNT(");
            assert!(plain < 2 || distinct, "{query}");
            let different: BTreeSet<_> = clauses.iter().collect();
            assert_eq!(different.len(), clauses.len(), "{query}");
            seen.insert((plain.min(2), (clauses.len() - plain).min(2)));
        }
        let wanted = [(0, 0), (0, 1), (1, 0), (1, 1), (2, 2)];
        assert!(wanted.iter().all(|w| seen.contains(w)), "{seen:?}");
    }

    #[test]
    fn most_queries_have_an_answer() {
        for cat in CATEGORIES {
            let answered = (0..400)
                .filter(|&seed| {
                    let (data, query) = case(seed, cat);
                    let graph = graphs::load(&data).unwrap();
                    !sparq_engine::query(&graph, &query).unwrap().is_empty()
                })
                .count();
            assert!(answered > 200, "{cat}: {answered} of 400");
        }
    }
}
