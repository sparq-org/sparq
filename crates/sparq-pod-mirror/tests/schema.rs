//! Queries over data with what follows from a schema, against a copy of the data to which a
//! reasoner has added all that follows.

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_fedclient::{
    cite, more_data_only_adds, solutions_equal, Answer, BindJoin, Capability, Federation, Member,
    PatternProbeConfig,
};
use sparq_pod_mirror::{Axiom, Mirror, Schema};
use sparq_pod_testbed::{person, Readers, Testbed, World};
use sparq_reason::{materialize, Profile};
use std::collections::BTreeSet;
use std::fmt::Write;
use std::sync::Arc;

const PREFIXES: &str = "PREFIX : <urn:> PREFIX owl: <http://www.w3.org/2002/07/owl#> \
                        PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#> ";

fn turtle(text: &str) -> Graph {
    let prefixes = PREFIXES.replace("PREFIX", "@prefix").replace("> ", "> . ");
    Graph::load_str(&(prefixes + text), "turtle").unwrap()
}

fn iri(name: &str) -> NamedNode {
    NamedNode::new(name).unwrap()
}

/// The triples of `data` with all that follows from `schema`, one per line.
fn closure(data: &str, schema: &str) -> Vec<String> {
    let graph = turtle(&format!("{data} {schema}"));
    let mut dict = graph.dict().clone();
    let mut triples: Vec<_> = graph.iter_ids().collect();
    materialize(Profile::OwlRl, &mut dict, &mut triples);
    let mut lines = Vec::new();
    for triple in triples {
        let [s, p, o] = triple.map(|id| dict.term(id).to_string());
        let of_schema = |term: &str| term.contains("/owl#") || term.contains("/rdf-schema#");
        if !of_schema(&p) && !of_schema(&o) && !s.starts_with('"') {
            lines.push(format!("{s} {p} {o}"));
        }
    }
    lines
}

/// A dataset with each document as a named graph and `union` as the default graph.
fn dataset(union: &[String], documents: &[(String, Vec<String>)]) -> Graph {
    let mut text = String::new();
    for line in union {
        writeln!(text, "{line} .").unwrap();
    }
    for (name, lines) in documents {
        for line in lines {
            writeln!(text, "{line} <urn:{name}> .").unwrap();
        }
    }
    Graph::load_dataset(&text, "nquads").unwrap()
}

/// The solutions of a query, sorted.
fn solutions(data: &Graph, query: &str) -> Vec<String> {
    let found = sparq_engine::query(data, query).unwrap_or_else(|e| panic!("{query}: {e}"));
    let mut rows: Vec<_> = found.rows.iter().map(|row| show(row)).collect();
    rows.sort();
    rows
}

fn show(row: &[Option<Term>]) -> String {
    let value = |value: &Option<Term>| value.as_ref().map_or("-".into(), Term::to_string);
    row.iter().map(value).collect::<Vec<_>>().join(" ")
}

/// xorshift64*
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }

    fn of<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.below(list.len())]
    }

    fn axiom(&mut self) -> String {
        let classes = [":A", ":B", ":C", ":D"];
        let properties = [":p", ":q", ":r"];
        let (a, b) = (self.of(&classes), self.of(&classes));
        let (p, q) = (self.of(&properties), self.of(&properties));
        match self.below(11) {
            0 | 1 => format!("{a} rdfs:subClassOf {b} ."),
            2 => format!("{a} owl:equivalentClass {b} ."),
            3 | 4 => format!("{p} rdfs:subPropertyOf {q} ."),
            5 => format!("{p} owl:equivalentProperty {q} ."),
            6 => format!("{} rdfs:domain {a} .", self.of(&[":p", ":q", ":l"])),
            7 => format!("{} rdfs:range {a} .", self.of(&[":p", ":q", ":l"])),
            8 => format!("{p} owl:inverseOf {q} ."),
            9 => format!("{p} a owl:SymmetricProperty . :m rdfs:subPropertyOf :l ."),
            _ => format!("{p} a owl:TransitiveProperty ."),
        }
    }

    fn data(&mut self) -> String {
        let nodes = [":n1", ":n2", ":n3", ":n4", ":n5"];
        let s = self.of(&nodes);
        match self.below(8) {
            0 | 1 => format!("{s} a {} .", self.of(&[":A", ":B", ":C"])),
            2 => format!("{s} {} {} .", self.of(&[":l", ":m"]), self.of(&["1", "2"])),
            _ => format!("{s} {} {} .", self.of(&[":p", ":q", ":r"]), self.of(&nodes)),
        }
    }

    fn triple(&mut self) -> String {
        let nodes = ["?a", "?b", "?c", "?d", ":n1", ":n2", "_:x"];
        let (s, o) = (self.of(&nodes), self.of(&nodes));
        let p = self.of(&[":p", ":q", ":r"]);
        let q = self.of(&[":p", ":q", ":r"]);
        match self.below(20) {
            0..=2 => format!("{s} a {} .", self.of(&[":A", ":B", ":C", ":D"])),
            3 => format!("{s} a {} .", self.of(&["?a", "?c", "?d"])),
            4 => format!("{s} ?{} {o} .", self.of(&["a", "p", "p"])),
            5 => format!("{s} {} {} .", self.of(&[":l", ":m"]), self.of(&["?b", "1"])),
            6 => format!("{s} {p}/{q} {o} ."),
            7 => format!("{s} {p}+ {o} ."),
            // A path of length zero can start at any node, and only there the inferred types
            // would count as nodes.
            8 => format!(":n1 {p}* {o} ."),
            9 => format!(":n2 {p}?/^{q} {o} ."),
            10 => format!("{s} ({p}|^{q})+ {o} ."),
            11 => format!("{s} !{p} {o} ."),
            12 => format!("{s} {p}|a {o} ."),
            13 => format!("{s} {p}/a {} .", self.of(&[":A", "?c"])),
            _ => format!("{s} {p} {o} ."),
        }
    }

    fn pattern(&mut self, depth: usize) -> String {
        let triple = |rng: &mut Rng| rng.triple().replace("_:x", "?x");
        let mut out = triple(self);
        for _ in 0..self.below(3) {
            if depth == 0 {
                out += &format!(" {}", triple(self));
                continue;
            }
            let inner = self.pattern(depth - 1);
            out += &match self.below(9) {
                0 => format!(" {{ {inner} }} UNION {{ {} }}", self.pattern(depth - 1)),
                1 => format!(" OPTIONAL {{ {inner} }}"),
                2 => format!(" MINUS {{ {inner} }}"),
                3 => format!(" FILTER(?a != ?b || EXISTS {{ {inner} }})"),
                4 => format!(" FILTER NOT EXISTS {{ {inner} }}"),
                5 => format!(" {{ SELECT ?a (COUNT(*) AS ?n) {{ {inner} }} GROUP BY ?a }}"),
                6 => format!(" GRAPH {} {{ {inner} }}", self.of(&["?g", ":d1"])),
                _ => format!(" {}", self.triple().replace("_:x", "?y")),
            };
        }
        out
    }
}

#[test]
fn answers_have_all_that_follows() {
    let counts = std::thread::scope(|scope| {
        let part = |i| scope.spawn(move || compare((1..=400).skip(i).step_by(4)));
        let parts: Vec<_> = (0..4).map(part).collect();
        let parts = parts.into_iter().map(|part| part.join().unwrap());
        parts.reduce(|a, b| [a[0] + b[0], a[1] + b[1], a[2] + b[2]])
    });
    let [more, too_large, sources] = counts.unwrap();
    assert!(more > 200 && too_large < 100 && sources > 300, "{counts:?}");
}

/// How many answers have more than the data says, how many queries were left out, and how many
/// solutions had enough sources.
fn compare(seeds: impl Iterator<Item = u64>) -> [usize; 3] {
    let (mut more, mut too_large, mut sources) = (0, 0, 0);
    for seed in seeds {
        let rng = &mut Rng(seed * 7919);
        let axioms = 1 + rng.below(5);
        let schema: String = (0..axioms).map(|_| rng.axiom()).collect();
        let documents: Vec<(String, String)> = (0..4)
            .map(|i| {
                let triples = 1 + rng.below(4);
                (format!("d{i}"), (0..triples).map(|_| rng.data()).collect())
            })
            .collect();
        let graph = |schema: &str, documents: &[(String, String)]| {
            let all: String = documents.iter().map(|(_, text)| &text[..]).collect();
            let each = documents.iter();
            let each: Vec<_> = each
                .map(|(name, text)| (name.clone(), closure(text, schema)))
                .collect();
            dataset(&closure(&all, schema), &each)
        };
        let (data, whole) = (graph("", &documents), graph(&schema, &documents));
        let mut rules = Schema::default();
        rules.trust(&iri("urn:mine"), &turtle(&schema));
        for _ in 0..5 {
            let depth = rng.below(3);
            let pattern = rng.pattern(depth);
            let query = format!("{PREFIXES} SELECT ?a ?b ?c ?p {{ {pattern} }}");
            let budget = QueryBudget {
                max_rows: Some(500),
                ..QueryBudget::unlimited()
            };
            if sparq_engine::query_with_budget(&whole, &query, &budget).is_err() {
                too_large += 1;
                continue;
            }
            let want = solutions(&whole, &query);
            for all in [true, false] {
                let known = |name: &NamedNode| all || data.id_of(&name.clone().into()).is_some();
                let rewritten = rules.rewrite(&query, known).unwrap();
                assert_eq!(
                    solutions(&data, &rewritten.query),
                    want,
                    "seed {seed}: {schema}\n{documents:?}\n{query}\n{}",
                    rewritten.query
                );
                if !all && want != solutions(&data, &query) {
                    more += 1;
                    assert!(!rewritten.axioms.is_empty());
                }
            }

            // The sources of a solution are enough for it.
            if !more_data_only_adds(&query) || seed % 5 != 0 {
                continue;
            }
            let rewritten = rules.rewrite(&query, |_| true).unwrap().query;
            for row in cite(&data, &rewritten).unwrap().rows {
                let is_source = |(name, _): &&(String, String)| {
                    row.sources.contains(&iri(&format!("urn:{name}")))
                };
                let some: Vec<_> = documents.iter().filter(is_source).cloned().collect();
                let some = solutions(&graph(&schema, &some), &query);
                assert!(some.contains(&show(&row.values)), "{query}: {row:?}");
                sources += 1;
            }
        }
    }
    [more, too_large, sources]
}

/// Each query has one place where something follows. So its result is wrong if that place is left
/// out.
#[test]
fn every_part_of_a_query_is_rewritten() {
    let schema = ":N rdfs:subClassOf :W . :p rdfs:subPropertyOf :q . :l rdfs:domain :L .";
    let text = ":a a :N ; :p :c . :b a :M ; :p :a . :e a :N ; :p :a . :g :p :c . :c :l 3 .
                :f :says <<( :a :p :c )>> , <<( :b :p :c )>> .";
    let data = dataset(&closure(text, ""), &[]);
    let whole = dataset(&closure(text, schema), &[]);
    let mut rules = Schema::default();
    rules.trust(&iri("urn:mine"), &turtle(schema));

    let mut queries: Vec<String> = [
        "SELECT ?x { VALUES ?x { :a :b } ?x a :W }",
        "SELECT ?x { ?x a :W } ORDER BY ?x OFFSET 1 LIMIT 1",
        "SELECT ?x { ?x :p ?y } ORDER BY DESC(EXISTS { ?x a :W }) DESC(?x) LIMIT 1",
        "SELECT ?x { ?x :p ?y } ORDER BY (EXISTS { ?x a :W }) ?x LIMIT 1",
        "SELECT DISTINCT ?y { ?x :q ?y }",
        "SELECT REDUCED ?x { ?x a :W ; a :N }",
        "SELECT (COUNT(DISTINCT *) AS ?n) { _:z :q ?x }",
        "SELECT (COUNT(*) AS ?n) { _:z :q ?x }",
        "SELECT (COUNT(DISTINCT ?x) AS ?n) { ?x a :W }",
        "SELECT (SUM(IF(EXISTS { ?x a :W }, 1, 0)) AS ?n) { ?x :p ?y }",
        "SELECT ?y { ?x a :W . ?f :says <<( ?x :p ?y )>> }",
        "SELECT ?y { _:x a :W . ?f :says <<( _:x :p ?y )>> }",
        "SELECT ?x { ?x ^(:q/:q) ?y }",
        "SELECT ?x { ?x (^:q|:says) :b }",
        "SELECT ?x { ?x (:q/:q|:says) :c }",
        "SELECT ?x { :f ?r <<( ?x :p :c )>> . ?x a :W }",
        "SELECT ?x { ?x (:q/:q)+ :c }",
        "SELECT ?x { ?x (:says?/^:q)+ :b }",
        "SELECT ?x { ?x ((:says|:p)*/:q)+ :c }",
        "SELECT ?x { ?x ((:says|:p)+/:q)+ :c }",
        "SELECT ?x { ?x (^:q)+ :b }",
        "SELECT ?p { :a ?p :c }",
        "SELECT ?x ?p { ?x ?p :W }",
        "SELECT ?x ?p { ?x ?p 3 . ?x a :L }",
        "SELECT ?x ?the_kind1 { ?x a :W ; :p ?the_kind1 }",
        "SELECT ?x { ?x :p ?y OPTIONAL { ?x a :M } FILTER(!BOUND(?z) && EXISTS { ?x a :W }) }",
        "SELECT ?x ?z { ?x :p ?y OPTIONAL { ?x a ?z FILTER EXISTS { ?x a :W } } }",
    ]
    .map(String::from)
    .into();
    let [yes, one] = ["EXISTS { ?x a :W }", "IF(EXISTS { ?x a :W }, 1, 2)"];
    let mut values = vec![
        format!("!({yes})"),
        format!("+{one}"),
        format!("-{one}"),
        format!("IF(true, {yes}, 1)"),
        format!("IF(false, 1, {yes})"),
        format!("{one} IN (1, 3)"),
        format!("1 IN (3, {one})"),
        format!("COALESCE(?none, {yes})"),
        format!("STR({yes})"),
    ];
    for operator in ["||", "&&"] {
        let other = operator == "&&";
        values.push(format!("{yes} {operator} {other}"));
        values.push(format!("{other} {operator} {yes}"));
    }
    for operator in ["=", ">", ">=", "<", "<=", "+", "-", "*", "/"] {
        let other = if operator == "=" { "1" } else { "1.5" };
        values.push(format!("{one} {operator} {other}"));
        values.push(format!("{other} {operator} {one}"));
    }
    values.push(format!("sameTerm({one}, 1)"));
    values.push(format!("sameTerm(1, {one})"));
    let bind = |value| format!("SELECT ?x ?v {{ ?x :p ?y BIND({value} AS ?v) }}");
    queries.extend(values.into_iter().map(bind));
    for query in queries {
        let query = PREFIXES.to_owned() + &query;
        let want = solutions(&whole, &query);
        assert_ne!(solutions(&data, &query), want, "{query}");
        let rewritten = rules.rewrite(&query, |_| true).unwrap().query;
        assert_eq!(solutions(&data, &rewritten), want, "{query}\n{rewritten}");
    }
    let query = "CONSTRUCT { ?x a <urn:T> } WHERE { ?x a <urn:W> }";
    let rewritten = rules.rewrite(query, |_| true).unwrap().query;
    let graph = sparq_engine::construct(&data, &rewritten).unwrap();
    assert_eq!(graph.len(), 2);
}

/// `source: subject predicate object`, with the last part of each name.
fn short(axioms: &[Axiom]) -> Vec<String> {
    let name = |iri: &NamedNode| {
        let iri = iri.as_str();
        iri[iri.rfind(['#', '/', ':']).unwrap() + 1..].to_owned()
    };
    let show = |a: &Axiom| {
        let [source, s, p, o] = [&a.source, &a.subject, &a.predicate, &a.object].map(name);
        format!("{source}: {s} {p} {o}")
    };
    axioms.iter().map(show).collect()
}

/// A statement counts if the source defines the term that it is about.
#[test]
fn only_the_owner_of_a_term_says_what_it_means() {
    let graph = turtle(
        "<https://a.example/v#C> rdfs:subClassOf <https://b.example/D> .
         <https://b.example/D> owl:equivalentClass <https://a.example/v#E> .
         <https://a.example/v#p> rdfs:subPropertyOf <https://b.example/q> ;
            owl:inverseOf <https://b.example/r> ; rdfs:range <https://b.example/D> .
         <https://b.example/q> owl:equivalentProperty <https://a.example/v#s> ;
            rdfs:domain <https://b.example/D> ;
            a owl:SymmetricProperty , owl:TransitiveProperty .",
    );
    let rules = |add: &dyn Fn(&mut Schema)| {
        let mut schema = Schema::default();
        add(&mut schema);
        let all = "PREFIX a: <https://a.example/v#> PREFIX b: <https://b.example/> \
                   ASK { ?x a b:D , a:E ; a:p ?y ; b:q ?y ; b:r ?y ; a:s ?y }";
        let axioms = schema.rewrite(all, |_| true).unwrap().axioms;
        let known = short(&axioms).into_iter();
        let known = known.map(|axiom| axiom.split_once(": ").unwrap().1.to_owned());
        known.collect::<Vec<_>>()
    };
    let of_a = [
        "C subClassOf D",
        "p inverseOf r",
        "p range D",
        "p subPropertyOf q",
        "q equivalentProperty s",
        "D equivalentClass E",
    ];
    let of_b = [
        "p inverseOf r",
        "D equivalentClass E",
        "q equivalentProperty s",
        "q domain D",
        "q type SymmetricProperty",
        "q type TransitiveProperty",
    ];
    let set = |names: &[&str]| {
        names
            .iter()
            .map(|n| (*n).to_owned())
            .collect::<BTreeSet<_>>()
    };
    let found = |add: &dyn Fn(&mut Schema)| rules(add).into_iter().collect::<BTreeSet<_>>();
    let (a, b) = (iri("https://a.example/v"), iri("https://b.example/"));
    assert_eq!(found(&|s| s.resource(&a, &graph)), set(&of_a));
    assert_eq!(
        found(&|s| s.resource(&iri("https://a.example/v#x"), &graph)),
        set(&of_a)
    );
    assert_eq!(found(&|s| s.vocabulary(&b, &graph)), set(&of_b));
    let all = [of_a, of_b].concat();
    assert_eq!(found(&|s| s.trust(&iri("urn:mine"), &graph)), set(&all));
    let both = found(&|s| {
        s.resource(&a, &graph);
        let mut other = Schema::default();
        other.vocabulary(&b, &graph);
        s.extend(&other);
    });
    assert_eq!(both, set(&all));
    // The folder of a resource and its other parts are not the resource.
    for other in [
        "https://a.example/",
        "https://a.example/v/w",
        "https://a.example/v2",
    ] {
        assert_eq!(found(&|s| s.resource(&iri(other), &graph)), set(&[]));
    }
}

/// These would change what all data means, or need more than a query can say.
#[test]
fn other_statements_are_ignored() {
    let graph = turtle(
        ":p rdfs:subPropertyOf rdfs:subClassOf . rdfs:label rdfs:subPropertyOf :q .
         :q rdfs:domain rdfs:Resource . :C rdfs:subClassOf [ a owl:Restriction ] .
         :C rdfs:subClassOf owl:Thing . _:b rdfs:subClassOf :C . :q a owl:FunctionalProperty .
         :q rdfs:range \"C\" . :a owl:sameAs :b . :C a rdfs:Class . :q rdfs:label \"q\" .",
    );
    let mut schema = Schema::default();
    schema.trust(&iri("urn:mine"), &graph);
    assert_eq!(schema.names(), Default::default());
    let query = "SELECT ?x WHERE { ?x a <urn:C> ; <urn:q> ?y ; ?p ?z . }";
    let rewritten = schema.rewrite(query, |_| true).unwrap();
    assert_eq!(rewritten.axioms, []);
    let data = turtle(":x a :C ; :q 1 .");
    assert_eq!(solutions(&data, &rewritten.query), solutions(&data, query));
}

/// A path that another one contains would only make the query longer.
#[test]
fn a_query_has_no_part_twice() {
    let transitive = ":p a owl:TransitiveProperty . :q a owl:TransitiveProperty .
                      :q rdfs:subPropertyOf :r .";
    for (more, paths) in [
        ("", 1),
        (":p rdfs:subPropertyOf :q .", 1),
        (":p owl:equivalentProperty :q .", 1),
        (":p rdfs:subPropertyOf :r .", 2),
    ] {
        let mut schema = Schema::default();
        let graph = turtle(&format!("{transitive} {more}"));
        schema.trust(&iri("urn:mine"), &graph);
        let query = schema.rewrite("ASK { ?x <urn:r> ?y }", |_| true);
        let query = query.unwrap().query;
        assert_eq!(query.matches('+').count(), paths, "{more} {query}");
    }
}

#[test]
fn a_query_keeps_its_version() {
    let schema = Schema::default();
    let rewritten = schema.rewrite("PREFIX : <urn:> VERSION \"1.2\" ASK { ?s :p 1 }", |_| true);
    let rewritten = rewritten.unwrap().query;
    assert!(rewritten.starts_with("VERSION \"1.2\" ASK"), "{rewritten}");
    assert!(sparq_engine::PreparedQuery::parse(&rewritten).is_ok());
}

#[test]
fn some_queries_are_refused() {
    let mut schema = Schema::default();
    let refused = |schema: &Schema, query: &str| {
        let query = format!("{PREFIXES}{query}");
        schema.rewrite(&query, |_| true).unwrap_err()
    };
    assert!(refused(&schema, "ASK {").contains("error"));
    assert!(refused(&schema, "ASK { SERVICE :s { ?s ?p ?o } }").contains("SERVICE"));
    assert!(refused(&schema, "ASK { ?s ?p ?o LATERAL { ?s :p ?q } }").contains("LATERAL"));
    let types = format!("{PREFIXES} ASK {{ ?s (:p|a)+ ?o }}");
    assert!(schema.rewrite(&types, |_| true).is_ok());
    schema.trust(&iri("urn:mine"), &turtle(":A rdfs:subClassOf :B ."));
    assert!(refused(&schema, "ASK { ?s (:p|a)+ ?o }").contains("rdf:type"));
    assert!(refused(&schema, "ASK { ?s (:p/!:q)* ?o }").contains('!'));
}

#[test]
fn names_have_others_below_them() {
    let mut schema = Schema::default();
    schema.trust(
        &iri("urn:mine"),
        &turtle(
            ":A rdfs:subClassOf :B . :B rdfs:subClassOf :C . :p rdfs:domain :A .
             :q owl:inverseOf :p . :r rdfs:subPropertyOf :q .",
        ),
    );
    let (classes, properties) = schema.names();
    let names = |names: BTreeSet<&NamedNode>| {
        let names = names.into_iter().map(|name| &name.as_str()[4..]);
        names.collect::<String>()
    };
    assert_eq!(
        (names(classes), names(properties)),
        ("ABC".into(), "pq".into())
    );
    for (name, all, some) in [
        ("C", "ABpqr", "Aqr"),
        ("q", "pr", "r"),
        ("r", "", ""),
        ("D", "", ""),
    ] {
        let below = schema.below(&iri(&format!("urn:{name}")), |_| true);
        assert_eq!(names(below.iter().collect()), all, "{name}");
        let known = |name: &NamedNode| "Aqr".contains(&name.as_str()[4..]);
        let below = schema.below(&iri(&format!("urn:{name}")), known);
        assert_eq!(names(below.iter().collect()), some, "{name}");
    }
}

fn addresses(pods: &Testbed) -> Vec<(String, String)> {
    let pods = (0..pods.world().pods.len()).map(|pod| (pods.storage(pod), pods.endpoint(pod)));
    pods.collect()
}

fn load(mirror: &mut Mirror, pods: &Testbed) {
    let addresses = addresses(pods);
    let addresses: Vec<_> = addresses.iter().map(|(s, e)| (&s[..], &e[..])).collect();
    mirror.load(&addresses);
}

/// What a pod says about its own terms counts for the data of others, for as long as the reader
/// may read it. What it says about terms of others doesn't.
#[test]
fn a_pod_defines_its_own_terms() {
    let mut pods = Testbed::start(World::generate(1, 12));
    let terms = format!("{}terms", pods.storage(1));
    let foaf = "http://xmlns.com/foaf/0.1/";
    let schema = "http://www.w3.org/2000/01/rdf-schema#";
    pods.add_unreadable(
        1,
        "terms",
        &format!(
            "<{terms}#Climber> <{schema}subClassOf> <{foaf}Person> .\n\
             <{terms}#Swimmer> <{schema}subClassOf> <{foaf}Person> .\n\
             <{foaf}knows> <{schema}domain> <urn:Customer> .\n"
        ),
    );
    let a = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
    pods.set_readers(1, "terms", Readers::Contacts);
    pods.write(2, "note-0", &format!("<urn:new> {a} <{terms}#Climber> .\n"));
    let mut mirror = Mirror::new(&pods.client(&person(0)));
    load(&mut mirror, &pods);
    let people = format!("SELECT ?x {{ ?x a <{foaf}Person> }}");
    let plain = mirror.query(&people).unwrap();
    assert_eq!(plain.axioms, []);
    let count = plain.found.unwrap().rows.len();

    let mut mirror = mirror.with_schema(Schema::default());
    pods.take_exchanges();
    // Nobody is a swimmer, so nothing follows from that statement.
    assert!(!mirror.uses(&iri(&format!("{terms}#Swimmer"))));
    assert!(mirror.uses(&iri(&format!("{terms}#Climber"))));
    assert!(mirror.uses(&iri(&format!("{schema}subClassOf"))));
    let answer = mirror.query(&people).unwrap();
    assert_eq!(short(&answer.axioms), ["terms: Climber subClassOf Person"]);
    let found = answer.found.unwrap();
    assert_eq!(found.rows.len(), count + 1);
    let new = |row: &&sparq_pod_mirror::CitedRow| row.values == [Some(iri("urn:new").into())];
    let new = found.rows.iter().find(new).unwrap();
    let note = iri(&format!("{}note-0", pods.storage(2)));
    assert_eq!(new.sources, BTreeSet::from([note]));
    // The pod was asked whether its terms can still be read.
    let asked = pods.take_exchanges().remove(1);
    assert!(asked
        .iter()
        .any(|e| e.request.contains(&format!("<{terms}>"))));
    let customers = mirror.query("SELECT ?x { ?x a <urn:Customer> }").unwrap();
    assert_eq!(customers.found.unwrap().rows.len(), 0);

    // Without the right to read it, nothing follows from it.
    pods.set_readers(1, "terms", Readers::Nobody);
    let answer = mirror.query(&people).unwrap();
    assert_eq!(answer.axioms, []);
    assert_eq!(answer.found.unwrap().rows.len(), count);
}

/// The rewritten query needs no reasoner in the pods either.
#[test]
fn a_federation_can_answer_the_rewritten_query() {
    let pods = Testbed::start(World::generate(1, 12));
    let reader = person(0);
    let mut schema = Schema::default();
    let foaf = "http://xmlns.com/foaf/0.1/";
    schema.trust(
        &iri("urn:mine"),
        &turtle(&format!(
            "<{foaf}knows> rdfs:subPropertyOf :reaches ; rdfs:range :Contact .
             :reaches a owl:TransitiveProperty ."
        )),
    );
    let mut mirror = Mirror::new(&pods.client(&reader)).with_schema(schema.clone());
    load(&mut mirror, &pods);
    let http = pods.client(&reader);
    let member = |url: String| Member {
        source: Arc::new(http.endpoint(url.as_str())),
        url,
        capability: Capability {
            bind_join: BindJoin::Values,
            ..Capability::endpoint()
        },
        descriptor: None,
    };
    let members: Vec<_> = pods.endpoints().into_iter().map(member).collect();
    let federation = Federation::new(&members).probing(&http, PatternProbeConfig::default());
    for query in [
        format!("SELECT ?x ?name {{ ?x a <urn:Contact> ; <{foaf}name> ?name }}"),
        format!("SELECT ?x {{ <{reader}> <urn:reaches> ?x }}"),
    ] {
        let rewritten = schema.rewrite(&query, |_| true).unwrap().query;
        let Answer::Solutions(got) = federation.query(&rewritten).unwrap() else {
            panic!("no solutions");
        };
        let want = mirror.query(&query).unwrap().found.unwrap();
        let want: Vec<_> = want.rows.into_iter().map(|row| row.values).collect();
        assert!(!want.is_empty());
        assert!(
            solutions_equal(&got.vars, &got.rows, &got.vars, &want),
            "{query}"
        );
    }
}
