//! `EXISTS` as SPARQL 1.1 defines it: put the terms of the tested solution in the place of its
//! variables, and ask whether the group has a solution. These tests do that in the text of the
//! group, and compare the answer with the one of the engine.

use sparq_core::Graph;
use sparq_engine::query;

const PREFIX: &str = "PREFIX : <http://e/> ";

const DATA: &str = "@prefix : <http://e/> .
    :a :p :b , 1 ; :q :a . :b :p :c ; :q 2 , :c . :c :q :b ; :p 1 .
    :r :says <<( :a :p :b )>> , <<( :b :p 2 )>> ; :p <<( :a :p :b )>> .
    :g { :a :p :c ; :q 1 . :b :q :a . }
    :h { :b :p 2 , :b . :c :q :c . }";

/// The tested solutions. An empty text stands for a variable without a value.
const SOLUTIONS: [[&str; 4]; 7] = [
    [":a", ":b", "1", ":g"],
    [":b", ":a", "2", ":h"],
    [":c", ":c", "1", ":none"],
    [":b", "", "3", ":g"],
    ["", ":c", "", ""],
    [":a", ":a", "1", ""],
    [":r", "", "<<( :a :p :b )>>", ""],
];
const NAMES: [&str; 4] = ["?s", "?t", "?n", "?g"];

fn ask(graph: &Graph, text: &str) -> Result<bool, String> {
    query(graph, text).map(|r| !r.rows.is_empty())
}

/// The group with the terms of the solution in the place of its variables.
fn substitute(group: &str, solution: [&str; 4]) -> String {
    let mut out = group.to_string();
    for (name, term) in NAMES.iter().zip(solution) {
        if !term.is_empty() {
            out = out.replace(name, term);
        }
    }
    out
}

/// The tested solutions that have an answer, by the definition and by the engine. The engine
/// gets them one by one and all at once, because it can evaluate the group once for many.
fn answers(graph: &Graph, group: &str) -> [Vec<(usize, bool)>; 3] {
    let expected: Vec<_> = (0..SOLUTIONS.len())
        .filter_map(|i| {
            let text = format!("{PREFIX} ASK {{ {} }}", substitute(group, SOLUTIONS[i]));
            Some((i, ask(graph, &text).ok()?))
        })
        .collect();
    let test = |rows: &[usize]| {
        let values: String = rows
            .iter()
            .map(|&i| {
                let terms = SOLUTIONS[i].map(|term| if term.is_empty() { "UNDEF" } else { term });
                format!("({i} {}) ", terms.join(" "))
            })
            .collect();
        let text = format!(
            "{PREFIX} SELECT ?i {{ VALUES (?i {}) {{ {values}}} FILTER EXISTS {{ {group} }} }}",
            NAMES.join(" ")
        );
        let found = query(graph, &text)
            .unwrap_or_else(|e| panic!("{e}: {text}"))
            .rows;
        let found: Vec<_> = found
            .iter()
            .map(|row| row[0].as_ref().unwrap().to_string())
            .collect();
        rows.iter()
            .map(|i| (*i, found.iter().any(|f| f.starts_with(&format!("\"{i}\"")))))
            .collect::<Vec<_>>()
    };
    let rows: Vec<_> = expected.iter().map(|&(i, _)| i).collect();
    if rows.is_empty() {
        return Default::default();
    }
    let single = rows.iter().flat_map(|&i| test(&[i])).collect();
    [test(&rows), single, expected]
}

/// Random groups that also have a meaning after the substitution: no `BOUND(?s)`, no
/// `BIND(1 AS ?s)`, no `VALUES ?s` and no `SELECT ?s`. The same holds for a nested `EXISTS`, so
/// it has a variable of its own for these places.
struct Groups {
    state: u64,
    nested: usize,
}

impl Groups {
    fn next(&mut self, n: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 16) as usize % n
    }

    fn pick<'a>(&mut self, options: &[&'a str]) -> &'a str {
        options[self.next(options.len())]
    }

    fn local(&mut self) -> &'static str {
        match self.nested {
            0 => self.pick(&["?x", "?x", "?y", "?z"]),
            1 => "?u",
            _ => "?v",
        }
    }

    fn node(&mut self) -> &'static str {
        if self.nested > 0 && self.next(4) == 0 {
            return self.local();
        }
        self.pick(&["?s", "?s", "?t", "?x", "?x", "?y", ":a"])
    }

    fn object(&mut self) -> &'static str {
        if self.nested > 0 && self.next(4) == 0 {
            return self.local();
        }
        self.pick(&["?s", "?t", "?n", "?x", "?y", "?y", "?z", ":b", "1"])
    }

    fn triple(&mut self) -> String {
        let predicate = self.pick(&[":p", ":q", ":p", ":q", "?z", ":p/:q", ":p+", "(:p|^:q)"]);
        let (subject, object) = (self.node(), self.object());
        match self.next(8) {
            0 => format!("?r :says ?w , <<( {subject} :p {object} )>> . "),
            _ => format!("{subject} {predicate} {object} . "),
        }
    }

    fn condition(&mut self) -> String {
        let (a, b) = (self.object(), self.object());
        match self.next(5) {
            0 => format!("BOUND({})", self.local()),
            1 => format!("!BOUND({})", self.local()),
            2 => format!("{a} = {b}"),
            3 => format!("COALESCE({a}, 1) != {b}"),
            _ => format!("sameTerm({a}, {b})"),
        }
    }

    fn part(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.triple();
        }
        match self.next(18) {
            0..=2 => self.triple(),
            3..=6 => format!("MINUS {{ {} }} ", self.group(depth - 1)),
            7 => format!("OPTIONAL {{ {} }} ", self.group(depth - 1)),
            8 => format!(
                "{{ {} }} UNION {{ {} }} ",
                self.group(depth - 1),
                self.group(depth - 1)
            ),
            9 => format!("FILTER({}) ", self.condition()),
            10 => {
                let not = self.pick(&["", "NOT "]);
                self.nested += 1;
                let group = self.group(depth - 1);
                self.nested -= 1;
                format!("FILTER {not}EXISTS {{ {group} }} ")
            }
            11 => {
                let name = self.pick(&["?g", ":g", ":h", "?x"]);
                format!("GRAPH {name} {{ {} }} ", self.group(depth - 1))
            }
            12 => format!("BIND({} AS {}) ", self.object(), self.local()),
            13 => {
                let values = self.pick(&[":a :b", ":c UNDEF", "1 2 :a"]);
                format!("VALUES {} {{ {values} }} ", self.local())
            }
            14 => {
                let (distinct, name) = (self.pick(&["", "DISTINCT "]), self.local());
                format!(
                    "{{ SELECT {distinct}{name} {{ {} }} }} ",
                    self.group(depth - 1)
                )
            }
            15 | 16 if cfg!(feature = "lateral") => format!("LATERAL {{ {} }} ", self.group(depth - 1)),
            _ => format!("{{ {} }} ", self.group(depth - 1)),
        }
    }

    fn group(&mut self, depth: usize) -> String {
        (0..=self.next(3)).map(|_| self.part(depth)).collect()
    }
}

fn check(graph: &Graph, group: &str) -> usize {
    let [together, single, expected] = answers(graph, group);
    assert_eq!(together, expected, "all solutions at once: {group}");
    assert_eq!(single, expected, "one solution at a time: {group}");
    expected.len()
}

#[test]
fn random_groups_have_the_answer_of_the_substituted_text() {
    let graph = Graph::load_dataset(DATA, "trig").unwrap();
    let count = std::env::var("SPARQ_GROUPS").map_or(1_000, |n| n.parse().unwrap());
    let mut groups = Groups {
        state: 0x9E37_79B9_7F4A_7C15,
        nested: 0,
    };
    let tested: usize = (0..count).map(|_| check(&graph, &groups.group(3))).sum();
    assert!(tested > 4 * count, "only {tested} answers compared");
}

/// `MINUS` next to each kind of pattern. The tested variables stand on its right side only, on
/// its left side only, or on both.
#[test]
fn minus_keeps_the_rule_next_to_every_kind_of_pattern() {
    let graph = Graph::load_dataset(DATA, "trig").unwrap();
    for group in [
        "VALUES ?m { :b :c } MINUS { ?s :p ?m }",
        "VALUES ?m { :b :c } MINUS { VALUES ?m { :b } ?s :p ?m }",
        "VALUES ?m { 1 } ?s :p ?x MINUS { ?s :p ?z }",
        "BIND(:b AS ?m) MINUS { ?s :p ?m }",
        "?s :p ?x MINUS { ?s :p ?z BIND(1 AS ?m) }",
        "?s :p ?x MINUS { ?z :p ?n BIND(?n AS ?x) }",
        "?s :p+ ?x MINUS { ?s :p ?z }",
        "?x :p :b MINUS { ?s (:p|:q)+ ?x }",
        "GRAPH ?g { ?x ?y ?z } MINUS { GRAPH ?g { ?u ?v ?w } }",
        "GRAPH ?u { ?x :p ?z } MINUS { GRAPH ?g { ?x :p ?z } }",
        "GRAPH :g { ?s ?y ?z MINUS { ?s ?v ?w } }",
        "?x :p ?y MINUS { ?s :p ?y FILTER EXISTS { ?y :p ?z } }",
        "?x :p ?y FILTER EXISTS { ?x :p ?z } MINUS { ?s :p ?y }",
        "?x :p ?y FILTER EXISTS { VALUES ?z { 1 :b } MINUS { ?s :p ?z } }",
        "?s :p ?x MINUS { ?s :p ?n }",
        "?s ?x ?n MINUS { ?y ?z ?n }",
        "?r :says ?w , <<( ?s :p ?x )>> MINUS { ?r :says ?w , <<( ?s :p ?z )>> }",
    ] {
        assert!(check(&graph, group) > 0, "{group}");
    }
}

/// The definition gives no meaning to these groups with a term in the place of the variable.
/// Nor does it for a blank node, which is a variable in a pattern. The group is evaluated alone, and then its solutions are
/// compared with the tested one.
#[test]
fn a_variable_that_gets_its_value_in_the_group_is_compared_afterwards() {
    let graph = Graph::load_dataset(
        &format!("{DATA} _:x :p 5 , <<( _:x :p <<( :a :p _:x )>> )>> ."),
        "trig",
    )
    .unwrap();
    for (group, expected) in [
        ("?s :p ?x MINUS { VALUES ?s { :a } }", false),
        ("VALUES ?s { :a :b } ?s :p ?x MINUS { ?s :p ?z }", false),
        ("?s :p ?x MINUS { BIND(:a AS ?s) }", false),
        ("?s :p ?x MINUS { BIND(:b AS ?s) }", true),
        ("?s :p ?x FILTER(BOUND(?s)) MINUS { ?s :p ?z }", false),
        // Only the nested group has no meaning here.
        (
            "?x :p ?y FILTER EXISTS { ?x :p ?z FILTER(BOUND(?s)) } MINUS { ?s :p ?y }",
            true,
        ),
    ] {
        let text = format!("{PREFIX} ASK {{ VALUES ?s {{ :a }} FILTER EXISTS {{ {group} }} }}");
        assert_eq!(ask(&graph, &text), Ok(expected), "{group}");
    }
    let nodes = "?node :p 5 FILTER EXISTS { ?node :p ?x MINUS { ?node :p ?z } }";
    let terms =
        "?s :p ?term FILTER(ISTRIPLE(?term)) FILTER EXISTS { ?x :p ?term MINUS { ?z :p ?term } }";
    assert_eq!(
        ask(&graph, &format!("{PREFIX} ASK {{ {nodes} }}")),
        Ok(false)
    );
    let found = query(&graph, &format!("{PREFIX} SELECT ?s {{ {terms} }}"))
        .unwrap()
        .rows;
    assert_eq!(found.len(), 1, "{found:?}");
}

/// The endpoint doesn't get the tested term. The engine compares it before `MINUS` sees the rows.
#[cfg(feature = "service-local")]
#[test]
fn rows_of_a_service_are_compared_before_minus() {
    use sparq_engine::{with_local_services, LocalServiceRegistry, LocalServiceRows};

    let term = |name: &str| {
        Some(
            oxrdf::NamedNode::new(format!("http://e/{name}"))
                .unwrap()
                .into(),
        )
    };
    let mut services = LocalServiceRegistry::new();
    services.register("http://e/service", move |_| {
        let names = ["s", "m"].map(|name| oxrdf::Variable::new(name).unwrap());
        Ok(LocalServiceRows::new(
            names.to_vec(),
            vec![vec![term("a"), term("b")]],
        ))
    });
    let graph = Graph::load_str(DATA.split(":g {").next().unwrap(), "turtle").unwrap();
    let text = format!(
        "{PREFIX} SELECT ?s {{ VALUES ?s {{ :a :b }}
           FILTER EXISTS {{ VALUES ?m {{ :b }} MINUS {{ SERVICE :service {{ ?s :p ?m }} }} }} }}"
    );
    let rows = with_local_services(&services, || query(&graph, &text))
        .unwrap()
        .rows;
    assert_eq!(rows, [[term("b")]]);
}
