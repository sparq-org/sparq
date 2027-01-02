//! Every way to apply an update leaves the same dataset, and it answers like one that was loaded.

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::{QueryBudget, QueryResult};

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }

    /// One of the words.
    fn pick<'a>(&mut self, words: &'a str) -> &'a str {
        let count = words.split(' ').count();
        words.split(' ').nth(self.below(count)).unwrap()
    }

    fn graph(&mut self) -> &'static str {
        self.pick("<e:g1> <e:g2> <e:g3> <e:g1>")
    }

    fn subject(&mut self) -> &'static str {
        self.pick("<e:a> <e:b> <e:c> <e:g1>")
    }

    fn predicate(&mut self) -> &'static str {
        self.pick("<e:p> <e:q> <e:r> <e:p>")
    }

    fn object(&mut self) -> &'static str {
        self.pick(
            "<e:a> <e:b> 1 2 \"01\"^^xsd:integer 1.0 1.5 1e0 \"x\" \"x\"@en -7 true 300 \"\" 10 \
             \"2020-01-01\"^^xsd:date \"NaN\"^^xsd:double <<(<e:a><e:p>1)>>",
        )
    }

    fn triples(&mut self, blank: bool, vars: bool) -> String {
        let mut out = String::new();
        for _ in 0..=self.below(4) {
            let s = match self.below(6) {
                0 if blank => self.pick("_:b _:c"),
                1 | 2 if vars => self.pick("?s ?o"),
                _ => self.subject(),
            };
            let p = if vars && self.below(5) == 0 {
                "?p"
            } else {
                self.predicate()
            };
            let o = match self.below(6) {
                0 if blank => self.pick("_:b []"),
                1..=3 if vars => self.pick("?o ?s"),
                _ => self.object(),
            };
            out += &format!("{s} {p} {o} . ");
        }
        out
    }

    /// Triples in the default graph and in named graphs.
    fn quads(&mut self, blank: bool, vars: bool) -> String {
        let mut out = String::new();
        for _ in 0..=self.below(2) {
            let triples = self.triples(blank, vars);
            out += &match self.below(3) {
                0 => triples,
                1 if vars => format!("GRAPH ?g {{ {triples} }} "),
                _ => format!("GRAPH {} {{ {triples} }} ", self.graph()),
            };
        }
        out
    }

    fn pattern(&mut self) -> String {
        let core = match self.below(6) {
            0 | 1 => format!("?s {} ?o", self.predicate()),
            2 => format!("GRAPH ?g {{ ?s {} ?o }}", self.predicate()),
            3 => format!("GRAPH {} {{ ?s ?p ?o }}", self.graph()),
            4 => "?s ?p ?o . OPTIONAL { GRAPH ?g { ?s ?p ?o } }".into(),
            _ => format!(
                "{{ ?s ?p ?o }} UNION {{ GRAPH ?g {{ ?s {} ?o }} }}",
                self.predicate()
            ),
        };
        let filter = match self.below(6) {
            0 => " FILTER(isNumeric(?o))",
            1 => " FILTER(?o >= 1)",
            2 => " FILTER NOT EXISTS { GRAPH <e:g2> { ?s ?any ?o } }",
            3 => " MINUS { ?s <e:q> ?o }",
            _ => "",
        };
        core + filter
    }

    fn target(&mut self) -> String {
        if self.below(3) == 0 {
            "DEFAULT".into()
        } else {
            format!("GRAPH {}", self.graph())
        }
    }

    fn operation(&mut self) -> String {
        match self.below(20) {
            0..=5 => format!("INSERT DATA {{ {} }}", self.quads(true, false)),
            6..=8 => format!("DELETE DATA {{ {} }}", self.quads(false, false)),
            9 | 10 => format!(
                "INSERT {{ {} }} WHERE {{ {} }}",
                self.quads(true, true),
                self.pattern()
            ),
            11 => format!(
                "DELETE {{ {} }} WHERE {{ {} }}",
                self.quads(false, true),
                self.pattern()
            ),
            12 | 13 => format!(
                "DELETE {{ {} }} INSERT {{ {} }} WHERE {{ {} }}",
                self.quads(false, true),
                self.quads(true, true),
                self.pattern()
            ),
            14 => format!(
                "WITH {} DELETE {{ {} }} INSERT {{ {} }} WHERE {{ {} }}",
                self.graph(),
                self.quads(false, true),
                self.quads(true, true),
                self.pattern()
            ),
            15 => format!(
                "INSERT {{ {} }} USING {} USING NAMED {} WHERE {{ {} }}",
                self.quads(true, true),
                self.graph(),
                self.graph(),
                self.pattern()
            ),
            16 => format!("DELETE WHERE {{ {} }}", self.quads(false, true)),
            17 => {
                let target = match self.below(5) {
                    0 => "DEFAULT".into(),
                    1 => "NAMED".into(),
                    2 => "ALL".into(),
                    _ => format!("GRAPH {}", self.graph()),
                };
                format!("{} SILENT {target}", self.pick("CLEAR DROP"))
            }
            18 => format!("CREATE SILENT GRAPH {}", self.graph()),
            _ => format!(
                "{} SILENT {} TO {}",
                self.pick("COPY MOVE ADD"),
                self.target(),
                self.target()
            ),
        }
    }

    fn update(&mut self) -> String {
        let operations: Vec<_> = (0..=self.below(3)).map(|_| self.operation()).collect();
        format!(
            "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> {}",
            operations.join(" ; ")
        )
    }
}

const GRAPHS: &str = "SELECT * { GRAPH ?g { } }";

const QUERIES: [&str; 26] = [
    "SELECT * { ?s ?p ?o }",
    "SELECT * { GRAPH ?g { ?s ?p ?o } }",
    "SELECT * { ?s <e:p> ?o }",
    "SELECT * { <e:a> ?p ?o }",
    "SELECT * { ?s ?p <e:a> }",
    "SELECT * { ?s <e:p> 1 }",
    "SELECT * { GRAPH <e:g1> { ?s <e:p> ?o } }",
    "SELECT * { GRAPH <e:g2> { ?s ?p <e:a> } }",
    "SELECT * { GRAPH ?g { <e:a> <e:p> ?o } }",
    "SELECT * { ?s ?p ?o FILTER(?o > 1) }",
    "SELECT * { ?s <e:p> ?o FILTER(?o <= 1.5) }",
    "SELECT * { ?s ?p ?o FILTER(?o != 1) }",
    "SELECT * { ?s ?p ?o FILTER(lang(?o) = \"en\") }",
    "SELECT * { ?s <e:p> ?o . ?s <e:q> ?x }",
    "SELECT * { ?s <e:p> ?o . ?o <e:p> ?x }",
    "SELECT * { ?s <e:p> ?o . ?s <e:q> ?x . ?s <e:r> ?y }",
    "SELECT * { ?s ?p ?x . ?x ?q ?y }",
    "SELECT * { ?s <e:p>+ ?o }",
    "SELECT * { GRAPH ?g { ?s <e:p> ?o } ?s <e:p> ?o }",
    "SELECT * { GRAPH ?g { ?s <e:p> ?o . ?s <e:q> ?x } }",
    "SELECT (COUNT(*) AS ?n) { ?s <e:p> ?o }",
    "SELECT ?g (COUNT(*) AS ?n) { GRAPH ?g { ?s ?p ?o } } GROUP BY ?g",
    "SELECT ?p (COUNT(DISTINCT ?s) AS ?n) (MIN(?o) + 0e0 AS ?m) (SUM(?o) AS ?t) { ?s ?p ?o FILTER(isNumeric(?o) && ?o = ?o) } GROUP BY ?p",
    "SELECT DISTINCT ?p { ?s ?p ?o }",
    "SELECT (IF(isNumeric(?o), ?o + 0e0, ?o) AS ?v) { ?s ?p ?o } ORDER BY DESC(?o) LIMIT 4",
    "SELECT * { ?s <e:p> ?o MINUS { ?s <e:q> ?x } }",
];

fn rows(result: &QueryResult) -> Vec<String> {
    let mut order: Vec<_> = (0..result.vars.len()).collect();
    order.sort_by_key(|&i| result.vars[i].as_str().to_owned());
    let cell = |term: &Option<Term>| match term {
        None => "-".into(),
        Some(Term::BlankNode(_)) => "[]".into(),
        Some(term) => term.to_string(),
    };
    let row = |row: &Vec<Option<Term>>| {
        order
            .iter()
            .map(|&i| format!("{}={}", result.vars[i], cell(&row[i])))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut rows: Vec<_> = result.rows.iter().map(row).collect();
    rows.sort();
    rows
}

fn answers(graph: &Graph) -> Vec<Vec<String>> {
    QUERIES
        .iter()
        .map(|query| rows(&sparq_engine::query(graph, query).unwrap()))
        .collect()
}

fn quads(graph: &Graph) -> String {
    let mut out = String::new();
    for query in [
        "SELECT ?s ?p ?o { ?s ?p ?o }",
        "SELECT ?s ?p ?o ?g { GRAPH ?g { ?s ?p ?o } }",
    ] {
        for row in sparq_engine::query(graph, query).unwrap().rows {
            row.iter()
                .flatten()
                .for_each(|term| out += &format!("{term} "));
            out += ".\n";
        }
    }
    out
}

#[test]
fn every_way_to_update_gives_the_same_dataset() {
    const START: &str =
        "<e:a> <e:p> 1 . <e:b> <e:q> <e:a> . <e:g1> { <e:a> <e:p> 2 . <e:c> <e:p> <e:a> }";
    let budget = QueryBudget::unlimited();
    for seed in 1..=15_u64 {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let load = || Graph::load_dataset(START, "trig").unwrap();
        let dir =
            std::env::temp_dir().join(format!("sparq-update-ways-{seed}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        load().save_compressed(&dir).unwrap();
        let mut stored = Graph::open(&dir).unwrap();
        let mut packed = load().into_compressed();
        let (mut rebuilt, mut in_place, mut replayed) = (load(), load(), load());
        let mut history = Vec::new();
        while history.len() < 5 {
            let update = random.update();
            let Ok(parsed) = sparq_engine::parse_update_rec2013(&update) else {
                continue;
            };
            rebuilt = sparq_engine::update(&rebuilt, &update).unwrap();
            sparq_engine::update_in_place(&mut in_place, &update).unwrap();
            sparq_engine::update_in_place_atomic(&mut packed, &update).unwrap();
            let effects =
                sparq_engine::update_in_place_capturing(&mut stored.fork(), &update, &budget)
                    .unwrap();
            sparq_engine::apply_effects(&mut stored, &effects).unwrap();
            match random.below(3) {
                0 => stored.compact().unwrap(),
                1 => {
                    drop(stored);
                    stored = Graph::open(&dir).unwrap();
                }
                _ => {}
            }
            let effects = sparq_engine::data_update_effects(&update, &budget).unwrap();
            match effects.or_else(|| {
                sparq_engine::where_update_effects(&replayed, &parsed, None, &budget).unwrap()
            }) {
                Some(effects) => sparq_engine::apply_effects(&mut replayed, &effects).unwrap(),
                None => sparq_engine::update_in_place(&mut replayed, &update).unwrap(),
            }
            history.push(update);

            let loaded = Graph::load_dataset(&quads(&rebuilt), "nquads").unwrap();
            let expected = answers(&loaded);
            let graphs = rows(&sparq_engine::query(&rebuilt, GRAPHS).unwrap());
            for (way, graph) in [
                ("rebuilt", &rebuilt),
                ("in place", &in_place),
                ("compressed", &packed),
                ("effects", &replayed),
                ("stored", &stored),
            ] {
                let same = answers(graph) == expected;
                assert!(same, "seed {seed}, {way}: {history:#?}");
                // A loaded dataset has no empty graphs.
                assert_eq!(
                    rows(&sparq_engine::query(graph, GRAPHS).unwrap()),
                    graphs,
                    "seed {seed}, {way}: {history:#?}"
                );
            }
        }
        drop(stored);
        std::fs::remove_dir_all(&dir).ok();
    }
}
