//! Cases with hundreds to thousands of subjects (#8197).
//!
//! The engine has other methods for larger inputs: sort keys in columns, hash joins of whole
//! scans, blocks of rows, several threads. The graphs of `gen_graph` have at most sixteen
//! subjects, so they never reach these. One seed in `SHARE` of the categories below gets a
//! larger graph and a query of its own.
//!
//! The query is one connected pattern in most cases, and `rows` keeps an estimate of its answer,
//! so that an answer stays small enough for Jena's worker. Oxigraph needs its optimizer here:
//! without it, every join compares all pairs of rows. So a filter only names variables that its
//! group binds, or that `EXISTS` gets from outside.

use super::Rng;

const SHARE: u64 = 128;

/// Rows of an answer that is written out with about five columns, of one with at most three, and
/// of one that is counted or cut.
const FULL: f64 = 12_000.0;
const NARROW: f64 = 40_000.0;
const COUNTED: f64 = 150_000.0;
/// Nodes that a path visits, summed over all rows that it starts from.
const WALKED: f64 = 10_000_000.0;

/// Some joins use several threads from 50,000 rows on each side, and `ex:p` has two for each
/// subject.
const HUGE: u64 = 27_000;

pub(super) fn case(rng: &mut Rng, category: &str) -> Option<(String, String)> {
    let first = match category {
        "all" | "bgp" | "distinct" | "order" | "limit" | "aggregate" | "filter" => None,
        "ask" | "construct" => None,
        "optional" => Some(Part::Optional),
        "union" => Some(Part::Union),
        "minus" => Some(Part::Minus),
        "exists" => Some(Part::Exists),
        "antijoin" => Some(Part::Unbound),
        "subquery" => Some(Part::Subquery),
        "values" => Some(Part::Values),
        "bind" => Some(Part::Bind),
        "path" => Some(Part::Path),
        _ => return None,
    };
    if !rng.chance(1, SHARE) {
        return None;
    }
    Some(large(rng, category, first))
}

fn large(rng: &mut Rng, category: &str, first: Option<Part>) -> (String, String) {
    let mut parts = Vec::from_iter(first);
    // Only this category has `=`, so that a difference in the others has another cause. The two
    // groups share no variable, so the graph is small and there is nothing else in the query.
    let equal = category == "filter" && rng.chance(1, 3);
    if equal {
        parts = vec![Part::Equal];
    } else {
        for _ in parts.len() as u64..rng.below(4) {
            parts.push(PARTS[rng.below(PARTS.len() as u64) as usize]);
        }
    }
    let simple = parts.iter().all(|part| SIMPLE.contains(part));
    let subjects = match rng.below(12) {
        _ if equal => 300 + rng.below(200),
        0..=5 => 300 + rng.below(300),
        10 | 11 if simple && !parts.contains(&Part::Path) => HUGE + rng.below(4000),
        8.. if simple => 4000 + rng.below(4000),
        _ => 1000 + rng.below(1000),
    };
    let data = graph(rng, subjects);
    let star = rng.chance(1, 3);
    let mut query = Large {
        rng,
        subjects: subjects as f64,
        used: 0,
        star,
        climbed: false,
        any_predicate: false,
    };
    let query = query.query(category, &parts);
    (data, query)
}

/// Oxigraph compares all pairs of rows in some joins of the other parts.
const SIMPLE: &[Part] = &[Part::Triples, Part::Path, Part::Filter];

const PARTS: &[Part] = &[
    Part::Triples,
    Part::Optional,
    Part::Union,
    Part::Minus,
    Part::Exists,
    Part::Unbound,
    Part::Subquery,
    Part::Values,
    Part::Bind,
    Part::Path,
    Part::Filter,
    Part::Filter,
];

/// `ex:p` leads to 0 to 4 others, mostly near ones, so there are triangles, and a few subjects
/// are named very often. `ex:q` leads to one other and `ex:up` to the parent in a tree.
fn graph(rng: &mut Rng, subjects: u64) -> String {
    use std::fmt::Write;
    let mut out = String::from(
        "@prefix ex: <http://ex/> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n",
    );
    let step = 1 + 2 * rng.below(subjects / 2);
    for i in 0..subjects {
        let mut add = |predicate: &str, object: String| {
            writeln!(out, "ex:n{i} ex:{predicate} {object} .").unwrap();
        };
        for _ in 0..rng.below(5) {
            let other = match rng.below(2 * subjects) {
                0..=60 => subjects - 1 - rng.below(4),
                n if n % 3 == 0 => rng.below(subjects),
                _ => (i + 1 + rng.below(8)) % subjects,
            };
            add("p", format!("ex:n{other}"));
        }
        if rng.chance(3, 4) {
            add("q", format!("ex:n{}", (i * step + 7) % subjects));
        }
        if i > 0 {
            add("up", format!("ex:n{}", i / 2));
        }
        if rng.chance(1, 2) {
            add("in", format!("ex:c{}", rng.below(6)));
        }
        if rng.chance(7, 8) {
            add("age", rng.below(subjects / 4).to_string());
        }
        if rng.chance(3, 4) {
            let n = rng.below(subjects / 2);
            // Two types never have the same number. Jena 5.2 orders `1` and `"1"^^xsd:int` by
            // their types, before the next key, and Oxigraph 0.5 stores both as `1`.
            add(
                "val",
                match rng.below(8) {
                    0 => format!("\"{}\"^^xsd:int", n + subjects),
                    1 => format!("\"{n}.5\"^^xsd:decimal"),
                    // Oxigraph stores `-0` as `0`.
                    2 => format!("\"-{}\"^^xsd:integer", n + 1),
                    3 => format!("\"{n}.75E0\"^^xsd:double"),
                    4 => format!("\"{n}.25\"^^xsd:float"),
                    5 => (9_007_199_254_740_990 + n).to_string(),
                    _ => n.to_string(),
                },
            );
        }
        if rng.chance(3, 4) {
            let name = rng.below(subjects / 3);
            let text = [
                "",
                "é",
                "name of ",
                "a long name that is not stored inline ",
            ];
            add("name", format!("\"{}{name}\"", text[rng.below(4) as usize]));
        }
        if rng.chance(1, 4) {
            let tag = ["@en", "@fr", ""][rng.below(3) as usize];
            add("label", format!("\"l{}\"{tag}", rng.below(subjects / 3)));
        }
        if rng.chance(1, 2) {
            let day = rng.below(subjects);
            add(
                "when",
                format!(
                    "\"20{:02}-{:02}-{:02}T{:02}:00:00Z\"^^xsd:dateTime",
                    day / 336 % 90,
                    1 + day / 28 % 12,
                    1 + day % 28,
                    rng.below(24)
                ),
            );
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Triples,
    Optional,
    Union,
    Minus,
    Exists,
    /// `OPTIONAL` and a test that it found nothing.
    Unbound,
    Subquery,
    Values,
    Bind,
    Path,
    Filter,
    /// Another group of triples, and an equality that connects them.
    Equal,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Node,
    /// `ex:age`, a small integer.
    Age,
    /// Any number.
    Number,
    /// A string without a language.
    Text,
    Time,
    /// Others, which are only shown and joined.
    Other,
}

/// Values with an order that SPARQL defines.
const ORDERED: &[Kind] = &[Kind::Node, Kind::Age, Kind::Number, Kind::Text, Kind::Time];
const KINDS: &[Kind] = &[
    Kind::Node,
    Kind::Age,
    Kind::Number,
    Kind::Text,
    Kind::Time,
    Kind::Other,
];

/// What a group binds in every row, and how many rows it has.
#[derive(Clone, Default)]
struct Scope {
    vars: Vec<(String, Kind)>,
    /// Bound in some rows only.
    maybe: Vec<String>,
    rows: f64,
}

impl Scope {
    fn of(&self, kinds: &[Kind]) -> Vec<String> {
        let of_kind = self.vars.iter().filter(|(_, k)| kinds.contains(k));
        of_kind.map(|(v, _)| v.clone()).collect()
    }
}

struct Large<'a> {
    rng: &'a mut Rng,
    subjects: f64,
    used: u8,
    /// All triples of a group are about the same subject.
    star: bool,
    /// The query has a path in the tree of `ex:up`.
    climbed: bool,
    /// The query has a triple with a variable for its predicate. Two of them can have a hundred
    /// times more rows than others.
    any_predicate: bool,
}

impl Large<'_> {
    fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.rng.below(from.len() as u64) as usize].clone()
    }

    fn fresh(&mut self) -> String {
        self.used += 1;
        format!("?v{}", self.used)
    }

    fn node(&mut self) -> String {
        format!("ex:n{}", self.rng.below(self.subjects as u64))
    }

    /// A triple that leads to a value with an order.
    fn value(&mut self, node: &str, scope: &mut Scope) -> (String, f64) {
        let (predicate, kind, factor) = self.pick(&[
            ("ex:age", Kind::Age, 0.9),
            ("ex:val", Kind::Number, 0.75),
            ("ex:name", Kind::Text, 0.75),
            ("ex:when", Kind::Time, 0.5),
        ]);
        let value = self.fresh();
        scope.vars.push((value.clone(), kind));
        (format!("{node} {predicate} {value}"), factor)
    }

    /// Triples that hang together with the variables in `scope`.
    fn triples(&mut self, scope: &mut Scope, count: u64) -> String {
        let mut out = String::new();
        for _ in 0..count {
            let nodes = scope.of(&[Kind::Node]);
            let start = nodes.is_empty();
            let node = match nodes.first() {
                None => self.fresh(),
                Some(first) if self.star => first.clone(),
                Some(_) => self.pick(&nodes),
            };
            // Rows for each row before. The first triple starts from all subjects.
            let (triple, factor) = match self.rng.below(16) {
                0..=2 => {
                    let other = self.fresh();
                    scope.vars.push((other.clone(), Kind::Node));
                    (format!("{node} ex:p {other}"), 2.0)
                }
                3 | 4 => {
                    let other = self.fresh();
                    scope.vars.push((other.clone(), Kind::Node));
                    (format!("{other} ex:p {node}"), 3.0)
                }
                5 | 6 if nodes.len() > 1 => {
                    let other = self.pick(&nodes);
                    (format!("{node} ex:p {other}"), 0.2)
                }
                5..=7 => {
                    let other = self.fresh();
                    scope.vars.push((other.clone(), Kind::Node));
                    let turned = self.rng.chance(1, 2);
                    let (from, to) = if turned {
                        (&other, &node)
                    } else {
                        (&node, &other)
                    };
                    (format!("{from} ex:q {to}"), 0.75)
                }
                8 => (format!("{node} ex:in ex:c{}", self.rng.below(6)), 0.1),
                9 => {
                    let other = self.fresh();
                    scope.vars.push((other.clone(), Kind::Other));
                    (format!("{node} ex:in {other}"), 0.5)
                }
                10 if !start => {
                    let ages = scope.of(&[Kind::Age]);
                    if ages.is_empty() {
                        (format!("{node} ex:p {}", self.node()), 0.01)
                    } else {
                        (format!("{node} ex:age {}", self.pick(&ages)), 0.1)
                    }
                }
                11 if !self.any_predicate => {
                    self.any_predicate = true;
                    let (predicate, other) = (self.fresh(), self.fresh());
                    scope.vars.push((predicate.clone(), Kind::Other));
                    scope.vars.push((other.clone(), Kind::Other));
                    // A node that nothing else binds would be any object here, also a literal.
                    if start || self.rng.chance(1, 2) {
                        (format!("{node} {predicate} {other}"), 7.0)
                    } else {
                        (format!("{other} {predicate} {node}"), 4.0)
                    }
                }
                12 if !scope.of(&[Kind::Age]).is_empty() && scope.rows <= FULL / 4.0 => {
                    // Another subject with the same age.
                    let (other, age) = (self.fresh(), self.pick(&scope.of(&[Kind::Age])));
                    scope.vars.push((other.clone(), Kind::Node));
                    (format!("{other} ex:age {age}"), 4.0)
                }
                13 => {
                    let label = self.fresh();
                    scope.vars.push((label.clone(), Kind::Other));
                    (format!("{node} ex:label {label}"), 0.25)
                }
                _ => self.value(&node, scope),
            };
            if start {
                scope.vars.push((node, Kind::Node));
                scope.rows = self.subjects;
            }
            scope.rows *= factor;
            out.push_str(&triple);
            out.push_str(" . ");
        }
        out
    }

    /// Edges in a row. Their joins have large inputs on both sides.
    fn chain(&mut self, scope: &mut Scope) -> String {
        let mut out = String::new();
        let mut node = self.fresh();
        scope.vars.push((node.clone(), Kind::Node));
        scope.rows = self.subjects;
        for _ in 0..2 + self.rng.below(2) {
            let other = self.fresh();
            scope.vars.push((other.clone(), Kind::Node));
            let (predicate, factor) =
                self.pick(&[("ex:p", 2.0), ("ex:p", 2.0), ("ex:q", 0.75), ("ex:up", 1.5)]);
            scope.rows *= factor;
            let turned = self.rng.chance(1, 3);
            let (from, to) = if turned {
                (&other, &node)
            } else {
                (&node, &other)
            };
            out.push_str(&format!("{from} {predicate} {to} . "));
            node = other;
        }
        out
    }

    /// Triples about a variable of the outer scope. The rest of the inner scope is new.
    fn inner(&mut self, shared: String, count: u64) -> (String, Scope) {
        let mut inner = Scope {
            vars: vec![(shared, Kind::Node)],
            maybe: Vec::new(),
            rows: 1.0,
        };
        let triples = self.triples(&mut inner, count);
        (triples, inner)
    }

    fn shared(&mut self, scope: &Scope) -> String {
        let nodes = scope.of(&[Kind::Node]);
        self.pick(&nodes)
    }

    /// A test, and the share of rows that pass it.
    fn condition(&mut self, scope: &Scope) -> (String, f64) {
        let ages = scope.of(&[Kind::Age]);
        let numbers = scope.of(&[Kind::Age, Kind::Number]);
        let texts = scope.of(&[Kind::Text]);
        let nodes = scope.of(&[Kind::Node]);
        match self.rng.below(8) {
            0..=2 if !ages.is_empty() => {
                let limit = self.rng.below(self.subjects as u64 / 4);
                let (op, share) = self.pick(&[("<", 0.5), (">=", 0.5), (">", 0.5)]);
                (format!("{} {op} {limit}", self.pick(&ages)), share)
            }
            3 | 4 if numbers.len() > 1 => {
                let (a, b) = (self.pick(&numbers), self.pick(&numbers));
                let op = self.pick(&["<", "<=", ">"]);
                (format!("{a} {op} {b}"), 0.6)
            }
            3 | 4 if !numbers.is_empty() => {
                let number = self.pick(&numbers);
                (format!("{number} * 2 < {}", self.subjects / 2.0), 0.6)
            }
            5 | 6 if !texts.is_empty() => {
                let (text, digit) = (self.pick(&texts), self.rng.below(10));
                (
                    match self.rng.below(4) {
                        0 => format!("CONTAINS({text}, \"{digit}\")"),
                        1 => format!("STRSTARTS({text}, \"{digit}\")"),
                        2 => format!("REGEX({text}, \"^[A-M].*{digit}$\", \"i\")"),
                        _ => format!("STRLEN({text}) > {digit}"),
                    },
                    0.5,
                )
            }
            7 if nodes.len() > 1 => {
                let (a, b) = (self.pick(&nodes), self.pick(&nodes));
                (format!("!sameTerm({a}, {b})"), 1.0)
            }
            _ => {
                let node = self.pick(&nodes);
                (
                    format!("STRENDS(STR({node}), \"{}\")", self.rng.below(10)),
                    0.1,
                )
            }
        }
    }

    /// A test in an `OPTIONAL` or `EXISTS`, which also sees the variables outside.
    fn condition_with_outer(&mut self, inner: &Scope, outer: &Scope) -> String {
        let mut pairs = Vec::new();
        for kind in KINDS {
            for a in outer.of(&[*kind]) {
                let others = inner.of(&[*kind]).into_iter().filter(|b| *b != a);
                pairs.extend(others.map(|b| (a.clone(), b)));
            }
        }
        if !pairs.is_empty() && self.rng.chance(1, 3) {
            let (a, b) = self.pick(&pairs);
            return format!("sameTerm({a}, {b})");
        }
        let mut seen = inner.clone();
        seen.vars.extend(outer.vars.iter().cloned());
        self.condition(&seen).0
    }

    fn part(&mut self, part: Part, scope: &mut Scope) -> String {
        let count = 1 + self.rng.below(2);
        match part {
            // A group of its own, which shares one variable with the rest.
            Part::Triples => {
                let shared = self.shared(scope);
                let (group, inner) = self.inner(shared, count);
                scope.rows *= inner.rows;
                scope.vars.extend(inner.vars.into_iter().skip(1));
                format!("{{ {group}}} ")
            }
            Part::Filter => {
                let (test, share) = self.condition(scope);
                scope.rows *= share;
                format!("FILTER({test}) ")
            }
            Part::Equal if self.rng.chance(1, 3) => {
                let texts = scope.of(&[Kind::Text]);
                let ages = scope.of(&[Kind::Age]);
                let number = self.rng.below(self.subjects as u64 / 4);
                let (var, value) = if !texts.is_empty() {
                    (self.pick(&texts), format!("\"name of {number}\""))
                } else if !ages.is_empty() {
                    (self.pick(&ages), number.to_string())
                } else {
                    (self.shared(scope), self.node())
                };
                scope.rows *= 0.05;
                format!("FILTER({var} = {value}) ")
            }
            Part::Equal => {
                let mut other = Scope::default();
                let group = self.triples(&mut other, count);
                let pairs: Vec<_> = [Kind::Age, Kind::Text, Kind::Node]
                    .into_iter()
                    .flat_map(|kind| {
                        let (here, there) = (scope.of(&[kind]), other.of(&[kind]));
                        Some((here.first()?.clone(), there.first()?.clone()))
                    })
                    .collect();
                let (a, b) = self.pick(&pairs);
                scope.rows *= 4.0 * other.rows / self.subjects;
                scope.vars.extend(other.vars);
                format!("{{ {group}}} FILTER({a} = {b}) ")
            }
            Part::Optional | Part::Unbound => {
                let shared = self.shared(scope);
                let (mut group, mut inner) = self.inner(shared.clone(), count);
                while part == Part::Unbound && inner.vars.len() == 1 {
                    // `!bound` needs a variable of the `OPTIONAL` alone.
                    (group, inner) = self.inner(shared.clone(), count);
                }
                let new: Vec<_> = inner.vars[1..].to_vec();
                if self.rng.chance(1, 2) {
                    let test = self.condition_with_outer(&inner, scope);
                    group.push_str(&format!("FILTER({test}) "));
                }
                if part == Part::Unbound {
                    let (var, _) = self.pick(&new);
                    scope.maybe.extend(new.into_iter().map(|(v, _)| v));
                    scope.rows *= 0.5;
                    return format!("OPTIONAL {{ {group}}} FILTER(!bound({var})) ");
                }
                scope.rows *= inner.rows.max(1.0);
                scope.maybe.extend(new.into_iter().map(|(v, _)| v));
                format!("OPTIONAL {{ {group}}} ")
            }
            Part::Union => {
                let shared = self.shared(scope);
                let (left, one) = self.inner(shared.clone(), count);
                let count = 1 + self.rng.below(2);
                let (right, two) = self.inner(shared, count);
                scope.rows *= one.rows + two.rows;
                let new = one.vars.into_iter().chain(two.vars);
                for (var, _) in new {
                    if !scope.vars.iter().any(|(v, _)| *v == var) {
                        scope.maybe.push(var);
                    }
                }
                format!("{{ {left}}} UNION {{ {right}}} ")
            }
            Part::Minus => {
                let shared = self.shared(scope);
                let (mut group, inner) = self.inner(shared, count);
                if self.rng.chance(1, 3) {
                    group.push_str(&format!("FILTER({}) ", self.condition(&inner).0));
                }
                format!("MINUS {{ {group}}} ")
            }
            Part::Exists => {
                let shared = self.shared(scope);
                let (mut group, inner) = self.inner(shared, count);
                if self.rng.chance(1, 2) {
                    let test = self.condition_with_outer(&inner, scope);
                    group.push_str(&format!("FILTER({test}) "));
                }
                scope.rows *= 0.6;
                let not = self.pick(&["", "NOT "]);
                format!("FILTER {not}EXISTS {{ {group}}} ")
            }
            Part::Subquery => {
                let shared = self.shared(scope);
                let (group, inner) = self.inner(shared, count);
                let shared = inner.vars[0].0.clone();
                let name = self.fresh();
                let counted = inner.of(KINDS);
                if counted.len() == 1 || self.rng.chance(1, 3) {
                    return format!("{{ SELECT DISTINCT {shared} WHERE {{ {group}}} }} ");
                }
                let ages = inner.of(&[Kind::Age]);
                let (call, var) = if ages.is_empty() || self.rng.chance(1, 2) {
                    ("COUNT", self.pick(&counted[1..]))
                } else {
                    (self.pick(&["SUM", "MIN", "MAX"]), self.pick(&ages))
                };
                let distinct = self.pick(&["", "DISTINCT "]);
                scope.vars.push((name.clone(), Kind::Age));
                format!(
                    "{{ SELECT {shared} ({call}({distinct}{var}) AS {name}) \
                     WHERE {{ {group}}} GROUP BY {shared} }} "
                )
            }
            Part::Values => {
                let shared = self.shared(scope);
                let count = self.pick(&[1, 5, 60, 400]);
                let nodes: Vec<_> = (0..count).map(|_| self.node()).collect();
                scope.rows *= count as f64 / self.subjects;
                format!("VALUES {shared} {{ {} }} ", nodes.join(" "))
            }
            Part::Bind => {
                let name = self.fresh();
                let ages = scope.of(&[Kind::Age]);
                let (value, kind) = if ages.is_empty() || self.rng.chance(1, 3) {
                    let node = self.shared(scope);
                    (format!("STRAFTER(STR({node}), \"/n\")"), Kind::Text)
                } else {
                    let (a, b) = (self.pick(&ages), self.pick(&ages));
                    (format!("{a} + {b} * 3"), Kind::Age)
                };
                scope.vars.push((name.clone(), kind));
                format!("BIND({value} AS {name}) ")
            }
            Part::Path => {
                let node = self.shared(scope);
                if self.rng.chance(1, 4) {
                    // `ex:p` and `ex:q` lead round in circles, so one end is a constant.
                    let paths = ["ex:p+", "ex:q*", "(ex:q|^ex:up)+", "(ex:p/ex:q)+"];
                    // Oxigraph can walk through the whole graph again for every row. `ex:q` alone
                    // reaches few nodes.
                    let path = match scope.rows * self.subjects <= WALKED {
                        true => self.pick(&paths),
                        false => "ex:q*",
                    };
                    let (from, to) = match self.rng.chance(1, 2) {
                        true => (self.node(), node),
                        false => (node, self.node()),
                    };
                    return format!("{{ {from} {path} {to} }} ");
                }
                let other = self.fresh();
                // The root of the tree has everything below it, so the way down comes once.
                let down = if self.climbed { "ex:up+" } else { "^ex:up+" };
                self.climbed = true;
                let (path, rows) = self.pick(&[
                    ("ex:up+", self.subjects.log2()),
                    (down, self.subjects.log2()),
                    ("ex:up*", self.subjects.log2()),
                    ("ex:up/ex:p", 2.0),
                    ("ex:p/ex:p", 4.0),
                    ("^ex:q/ex:up?", 1.5),
                    ("(ex:up|ex:in)", 1.5),
                    ("ex:up/ex:up+", self.subjects.log2()),
                ]);
                scope.rows *= rows;
                let kind = if path.contains("in") {
                    Kind::Other
                } else {
                    Kind::Node
                };
                scope.vars.push((other.clone(), kind));
                format!("{{ {node} {path} {other} }} ")
            }
        }
    }

    fn query(&mut self, category: &str, parts: &[Part]) -> String {
        let mut scope = Scope::default();
        let mut body = if self.subjects >= HUGE as f64 && self.rng.chance(1, 2) {
            self.chain(&mut scope)
        } else {
            let most = if parts == [Part::Equal] { 2 } else { 4 };
            let count = 1 + self.rng.below(most);
            self.triples(&mut scope, count)
        };
        if matches!(category, "order" | "limit") {
            let node = self.shared(&scope);
            let (triple, factor) = self.value(&node, &mut scope);
            scope.rows *= factor;
            body.push_str(&triple);
            body.push_str(" . ");
        }
        for &part in parts {
            if scope.rows > FULL && matches!(part, Part::Path | Part::Union | Part::Optional) {
                body.push_str(&self.part(Part::Filter, &mut scope));
            }
            let part = self.part(part, &mut scope);
            body.push_str(&part);
        }
        while scope.rows > 2.0 * COUNTED {
            body.push_str(&self.part(Part::Filter, &mut scope));
        }
        let head = self.head(category, &body, &scope);
        format!("PREFIX ex: <http://ex/>\nPREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n{head}")
    }

    fn head(&mut self, category: &str, body: &str, scope: &Scope) -> String {
        let mut all: Vec<_> = scope.vars.iter().map(|(v, _)| v.clone()).collect();
        all.extend(scope.maybe.iter().cloned());
        let short = scope.rows * all.len() as f64 <= 5.0 * FULL;
        let kind = match category {
            "order" => self.rng.below(2),
            "limit" => [0, 0, 7][self.rng.below(3) as usize],
            "aggregate" => 2 + self.rng.below(2),
            "distinct" => 4,
            "ask" => return format!("ASK {{ {body}}}"),
            "construct" => 8,
            _ => self.rng.below(7),
        };
        // Values without an order would make a window depend on the engine.
        let mut some = scope.of(if kind == 4 { KINDS } else { ORDERED });
        let nodes = scope.of(&[Kind::Node]);
        let mut first = self.rng.below(some.len() as u64) as usize;
        if kind < 2 && self.rng.chance(1, 2) {
            first = some
                .iter()
                .position(|v| !nodes.contains(v))
                .unwrap_or(first);
        }
        some.rotate_left(first);
        // One column has no more different values than there are subjects. A row of a group also
        // has its aggregates.
        let most = if kind == 2 { FULL } else { NARROW };
        let columns = if scope.rows < most { 3 } else { 1 };
        let few = 1 + self.rng.below(3).min(columns - 1) as usize;
        some.truncate(few);
        match kind {
            0 => {
                let directions: Vec<_> = some
                    .iter()
                    .map(|v| match self.rng.below(3) {
                        0 => format!("DESC({v})"),
                        _ => v.clone(),
                    })
                    .collect();
                let limit = self.pick(&[1, 10, 100, 1000, 1500, 9000]);
                let offset = self.pick(&["", "", " OFFSET 7", " OFFSET 1100"]);
                format!(
                    "SELECT {} WHERE {{ {body}}} ORDER BY {} LIMIT {limit}{offset}",
                    some.join(" "),
                    directions.join(" ")
                )
            }
            1 if short => {
                let key = self.pick(&some);
                format!("SELECT {} WHERE {{ {body}}} ORDER BY {key}", all.join(" "))
            }
            2 => {
                let mut keys = scope.of(KINDS);
                let count = self.pick(&keys);
                let first = self.rng.below(keys.len() as u64) as usize;
                keys.rotate_left(first);
                keys.truncate(few);
                let keys = keys.join(" ");
                let distinct = self.pick(&["", "DISTINCT "]);
                let mut calls = format!("(COUNT({distinct}{count}) AS ?count)");
                let ages = scope.of(&[Kind::Age]);
                if !ages.is_empty() && self.rng.chance(2, 3) {
                    calls.push_str(&format!(" (SUM({}) AS ?sum)", self.pick(&ages)));
                }
                if self.rng.chance(2, 3) {
                    let best = self.pick(&scope.of(ORDERED));
                    let call = self.pick(&["MIN", "MAX"]);
                    calls.push_str(&format!(" ({call}({best}) AS ?best)"));
                }
                let having = self.pick(&["", "", " HAVING(COUNT(*) > 2)"]);
                format!("SELECT {keys} {calls} WHERE {{ {body}}} GROUP BY {keys}{having}")
            }
            4 => format!("SELECT DISTINCT {} WHERE {{ {body}}}", some.join(" ")),
            5 if short => {
                format!("SELECT {} WHERE {{ {body}}}", all.join(" "))
            }
            5 | 6 if scope.rows < NARROW => {
                format!("SELECT {} WHERE {{ {body}}}", some.join(" "))
            }
            // Any rows will do, but they have to come from the whole answer.
            7 => {
                let limit = self.pick(&[1, 10, 300, 1500, 9000]);
                let offset = self.pick(&["", "", " OFFSET 7", " OFFSET 1100"]);
                format!(
                    "SELECT {} WHERE {{ {body}}} LIMIT {limit}{offset}",
                    some.join(" ")
                )
            }
            8 => {
                let node = self.pick(&nodes);
                if scope.rows < NARROW {
                    let (one, two) = (self.pick(&some), self.pick(&all));
                    format!("CONSTRUCT {{ {node} ex:one {one} ; ex:two {two} }} WHERE {{ {body}}}")
                } else {
                    format!("CONSTRUCT {{ ex:all ex:is {node} }} WHERE {{ {body}}}")
                }
            }
            _ => {
                let count = self.pick(&scope.of(KINDS));
                format!("SELECT (COUNT(*) AS ?rows) (COUNT(DISTINCT {count}) AS ?different) WHERE {{ {body}}}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{order_by_vars, sparq_answer};
    use super::*;
    use sparq_difftest::answer::Answer;

    const LARGE: [&str; 18] = [
        "all",
        "bgp",
        "distinct",
        "order",
        "limit",
        "aggregate",
        "filter",
        "optional",
        "union",
        "minus",
        "exists",
        "antijoin",
        "subquery",
        "values",
        "bind",
        "path",
        "ask",
        "construct",
    ];

    fn cases(category: &'static str, seeds: u64) -> impl Iterator<Item = (String, String)> {
        (0..seeds).filter_map(move |seed| case(&mut Rng::new(seed), category))
    }

    #[test]
    fn a_few_seeds_of_these_categories_are_large() {
        for category in LARGE {
            let sizes: Vec<_> = cases(category, 12_800)
                .map(|(data, _)| data.matches("ex:up").count() + 1)
                .collect();
            assert!(
                (60..140).contains(&sizes.len()),
                "{category}: {}",
                sizes.len()
            );
            assert!(sizes.iter().all(|n| *n >= 300), "{category}");
            assert!(sizes.iter().any(|n| *n > 1000), "{category}");
        }
        assert!(cases("bgp", 40_000).any(|(data, _)| data.contains("ex:n27000 ")));
        assert_eq!(cases("strfn", 12_800).count(), 0);
        assert_eq!(cases("equality", 12_800).count(), 0);
    }

    #[test]
    fn each_part_and_each_form_appears() {
        let queries: Vec<_> = cases("all", 40_000).map(|(_, query)| query).collect();
        for text in [
            "OPTIONAL {",
            "} UNION {",
            "MINUS {",
            "FILTER EXISTS {",
            "FILTER NOT EXISTS {",
            "FILTER(!bound(",
            "{ SELECT DISTINCT",
            ") WHERE { ",
            "VALUES ",
            "BIND(",
            "ex:up+",
            "^ex:q/ex:up?",
            "REGEX(",
            "!sameTerm(",
            " ORDER BY ",
            "DESC(",
            " LIMIT 1000",
            " OFFSET 1100",
            " GROUP BY ",
            " HAVING(",
            "(COUNT(*) AS ?rows)",
            "FILTER(sameTerm(",
            "(ex:q|^ex:up)+ ",
        ] {
            assert!(queries.iter().any(|q| q.contains(text)), "{text}");
        }
        assert!(queries.iter().all(|q| !q.contains(" = ")));
        let equal: Vec<_> = cases("filter", 40_000).map(|(_, query)| query).collect();
        for value in [" = ?v", " = \"name of ", " = ex:n"] {
            assert!(equal.iter().any(|q| q.contains(value)), "{value}");
        }
        let windows = cases("limit", 12_800).filter(|(_, q)| !q.contains(" ORDER BY "));
        assert!(windows.count() > 10);
    }

    /// Two engines may keep different rows of a window unless its order covers every column.
    #[test]
    fn a_window_is_ordered_by_all_its_columns() {
        for category in LARGE {
            for (_, query) in cases(category, 6400) {
                if query.contains(" ORDER BY ") && query.contains(" LIMIT ") {
                    let (_, select) = query.split_once("\nSELECT ").unwrap();
                    let (shown, _) = select.split_once(" WHERE ").unwrap();
                    let keys = order_by_vars(&query).unwrap();
                    assert_eq!(keys.len(), shown.split(' ').count(), "{query}");
                }
            }
        }
    }

    #[test]
    fn most_large_queries_have_an_answer() {
        for category in LARGE {
            let small = cases(category, 12_800).filter(|(data, _)| data.len() < 120_000);
            let mut answered = 0;
            for (data, query) in small.take(20) {
                let graph = super::super::graphs::load(&data).unwrap();
                answered += u8::from(match sparq_answer(&graph, &query).unwrap() {
                    Answer::Boolean(yes) => yes,
                    Answer::Graph(triples) => !triples.is_empty(),
                    Answer::Solutions(answer) => !answer.rows.is_empty(),
                });
            }
            assert!(answered > 10, "{category}: {answered} of 20");
        }
    }
}
