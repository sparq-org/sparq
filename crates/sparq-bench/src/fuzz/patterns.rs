//! Random graph patterns (#8122): basic patterns, `OPTIONAL`, `UNION`, `MINUS`, `EXISTS`,
//! subqueries, groups in braces, `BIND`, `VALUES`, filters and property paths, nested in each
//! other.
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
//! | Inside `EXISTS`, a group in braces, a branch of `UNION` or a subquery that tests an outer variable which it does not bind | Jena 5.2 reads the variable as unbound in some shapes. The group of `EXISTS` itself and `OPTIONAL` do test such variables. |
//! | `MINUS` with two shared variables of which the left side can leave one unbound | Jena 5.2 also removes rows that disagree with the right side. |
//! | `ex:p\|^ex:p` | Oxigraph 0.5 gives each pair once, also when both sides have it. |

use super::Rng;

/// Triples of one query. It bounds the size of the largest cross product: a graph has at most
/// sixteen subjects, and Jena's worker sends at most 16 MiB.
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
        _ => return None,
    };
    if !rng.chance(3, 4) {
        return None;
    }
    let mut patterns = Patterns {
        rng,
        triples: TRIPLES,
        fresh: 0,
        in_exists: false,
        own_only: false,
    };
    let (body, scope) = patterns.group(2, Some(first));
    Some(patterns.head(&body, &scope))
}

struct Patterns<'a> {
    rng: &'a mut Rng,
    /// Triples that may still be written.
    triples: u8,
    /// The number of names given out so far.
    fresh: u8,
    in_exists: bool,
    /// Tests and computed values use the variables of their own group only.
    own_only: bool,
}

const NODES: &[&str] = &["?x", "?y", "?z"];
const NUMBERS: &[&str] = &["?a", "?b"];
/// All names that more than one group may use. None of them is the start of another name.
const SHARED: &[&str] = &["?x", "?y", "?z", "?a", "?b", "?n"];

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
        match self.rng.below(6) {
            0 => format!("SELECT (COUNT(*) AS ?rows) WHERE {body}"),
            1 if some => {
                let vars = self.some(scope).join(" ");
                format!("SELECT DISTINCT {vars} WHERE {body}")
            }
            2 if some => {
                let vars = self.some(scope).join(" ");
                format!("SELECT {vars} WHERE {body}")
            }
            _ => format!("SELECT * WHERE {body}"),
        }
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
        if first == Some(Element::Triples) || self.rng.chance(7, 8) {
            parts.push(self.triples(&mut scope));
        }
        if let Some(first) = first {
            parts.push(self.element(first, depth, &mut scope));
        }
        for _ in 0..self.rng.below(3) {
            let next = match self.rng.below(if depth == 0 { 5 } else { 12 }) {
                0 => Element::Triples,
                1 | 2 => Element::Filter,
                3 => Element::Bind,
                4 => Element::Values,
                5 | 6 => Element::Optional,
                8 if !self.in_exists => Element::Minus,
                7 | 8 => Element::Union,
                9 => Element::Exists,
                10 => Element::Group,
                _ => Element::Subquery,
            };
            parts.push(self.element(next, depth, &mut scope));
        }
        (format!("{{ {} }}", parts.join(" ")), scope)
    }

    /// A group in braces, a branch of `UNION`, or the body of a subquery.
    fn nested(&mut self, depth: u8) -> (String, Scope) {
        let outer = std::mem::replace(&mut self.own_only, self.in_exists);
        let group = self.group(depth, None);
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
                let ((left, one), (right, two)) = (self.nested(d), self.nested(d));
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
                let (inner, vars) = self.nested(d);
                vars.0.iter().for_each(|(v, bound)| scope.add(v, *bound));
                inner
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
            let known: Vec<_> = NODES.iter().copied().filter(|n| scope.has(n)).collect();
            let subject = if known.is_empty() || self.rng.chance(1, 6) {
                self.pick(NODES)
            } else {
                self.pick(&known)
            };
            scope.add(subject, true);
            let (predicate, object) = match self.rng.below(8) {
                0..=2 => (
                    self.pick(&["ex:p", "ex:p", "^ex:p", "ex:p/ex:p", "ex:p+"]),
                    self.pick(NODES),
                ),
                3..=5 => ("ex:age", self.pick(NUMBERS)),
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
                let var = self.variable(scope, SHARED);
                format!("{not}bound({var})")
            }
            4 => {
                let not = self.pick(&["", "!"]);
                let (one, two) = (self.variable(scope, NODES), self.variable(scope, NODES));
                format!("{not}sameTerm({one}, {two})")
            }
            5 => {
                let (one, two) = (self.variable(scope, NUMBERS), self.variable(scope, NUMBERS));
                format!("{one} < {two} + {}", self.rng.below(40))
            }
            6 => {
                let node = self.variable(scope, NODES);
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
            2 => format!("STR({})", self.variable(scope, NODES)),
            3 => {
                let var = self.variable(scope, SHARED);
                format!("bound({var})")
            }
            _ => self.variable(scope, NODES),
        }
    }

    fn values(&mut self, scope: &mut Scope) -> String {
        let node = self.variable(scope, NODES);
        let nodes: Vec<_> = (0..1 + self.rng.below(4))
            .map(|_| match self.rng.below(8) {
                0 => "UNDEF".to_string(),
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
        let (mut body, inner) = self.nested(depth);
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
    use super::super::case;
    use std::collections::BTreeSet;

    const CATEGORIES: [&str; 6] = ["bgp", "optional", "union", "minus", "exists", "subquery"];

    /// The operator that opens each group, with those that stand around it.
    fn groups(query: &str) -> Vec<Vec<&str>> {
        let (mut open, mut all) = (Vec::new(), Vec::new());
        let mut before = "";
        for word in query.split_whitespace() {
            match word {
                "{" => {
                    open.push(before);
                    all.push(open.clone());
                }
                "}" => {
                    open.pop();
                }
                _ => {}
            }
            before = word;
        }
        all
    }

    #[test]
    fn operators_stand_inside_each_other() {
        let words = ["OPTIONAL", "UNION", "MINUS", "EXISTS", "WHERE"];
        let mut seen = BTreeSet::new();
        for cat in CATEGORIES {
            for seed in 0..2000 {
                let query = case(seed, cat).1;
                for group in groups(&query) {
                    // The first WHERE is the query itself.
                    let mut around: Vec<_> = group[1..]
                        .iter()
                        .filter_map(|word| words.into_iter().find(|w| w == word))
                        .collect();
                    let inner = around.pop();
                    let in_exists = around.contains(&"EXISTS");
                    assert!(inner != Some("MINUS") || !in_exists, "{query}");
                    seen.extend(around.pop().zip(inner));
                }
            }
        }
        let mut expected: BTreeSet<_> = words
            .iter()
            .flat_map(|outer| words.iter().map(move |inner| (*outer, *inner)))
            .collect();
        expected.remove(&("EXISTS", "MINUS"));
        assert_eq!(seen, expected);
    }

    #[test]
    fn most_queries_have_an_answer() {
        for cat in CATEGORIES {
            let answered = (0..400)
                .filter(|&seed| {
                    let (data, query) = case(seed, cat);
                    let graph = sparq_core::Graph::load_str(&data, "turtle").unwrap();
                    !sparq_engine::query(&graph, &query).unwrap().is_empty()
                })
                .count();
            assert!(answered > 200, "{cat}: {answered} of 400");
        }
    }
}
