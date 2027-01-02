//! `materialize_owl_rl`, `inconsistencies` and [`MaterializedOwlGraph`] against a plain
//! reading of the rule tables of OWL 2 RL (Profiles, section 4.3) on small random documents.
//!
//! The reader below tries every rule on every combination of triples until nothing is new. It
//! has the rules of the tables but for the two families that the engine leaves out, and four
//! that the engine adds:
//!
//! * left out: every class, property and term is related to itself (scm-cls, scm-op, scm-dp,
//!   eq-ref), and the rules about datatypes;
//! * added: `owl:differentFrom` is symmetric, `owl:inverseOf` exchanges domain and range,
//!   `owl:Thing` and `owl:Nothing` are classes where they are mentioned, and two different
//!   literal values are not the same.

use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};
use sparq_reason::{inconsistencies, materialize_owl_rl, MaterializedOwlGraph};
use std::collections::BTreeSet;

type Triple = [Id; 3];

const RULES: &str = "
?x owl:sameAs ?y => ?y owl:sameAs ?x
?x owl:sameAs ?y . ?y owl:sameAs ?z => ?x owl:sameAs ?z
?s owl:sameAs ?t . ?s ?p ?o => ?t ?p ?o
?p owl:sameAs ?q . ?s ?p ?o => ?s ?q ?o
?o owl:sameAs ?q . ?s ?p ?o => ?s ?p ?q
?p rdfs:domain ?c . ?x ?p ?y => ?x a ?c
?p rdfs:range ?c . ?x ?p ?y => ?y a ?c
?p a owl:FunctionalProperty . ?x ?p ?y . ?x ?p ?z => ?y owl:sameAs ?z
?p a owl:InverseFunctionalProperty . ?y ?p ?x . ?z ?p ?x => ?y owl:sameAs ?z
?p a owl:SymmetricProperty . ?x ?p ?y => ?y ?p ?x
?p a owl:TransitiveProperty . ?x ?p ?y . ?y ?p ?z => ?x ?p ?z
?p rdfs:subPropertyOf ?q . ?x ?p ?y => ?x ?q ?y
?p owl:equivalentProperty ?q . ?x ?p ?y => ?x ?q ?y
?p owl:equivalentProperty ?q . ?x ?q ?y => ?x ?p ?y
?p owl:inverseOf ?q . ?x ?p ?y => ?y ?q ?x
?p owl:inverseOf ?q . ?x ?q ?y => ?y ?p ?x
?x owl:someValuesFrom ?y . ?x owl:onProperty ?p . ?u ?p ?v . ?v a ?y => ?u a ?x
?x owl:someValuesFrom owl:Thing . ?x owl:onProperty ?p . ?u ?p ?v => ?u a ?x
?x owl:allValuesFrom ?y . ?x owl:onProperty ?p . ?u a ?x . ?u ?p ?v => ?v a ?y
?x owl:hasValue ?y . ?x owl:onProperty ?p . ?u a ?x => ?u ?p ?y
?x owl:hasValue ?y . ?x owl:onProperty ?p . ?u ?p ?y => ?u a ?x
?x owl:maxCardinality 1 . ?x owl:onProperty ?p . ?u a ?x . ?u ?p ?y . ?u ?p ?z => ?y owl:sameAs ?z
?x owl:maxQualifiedCardinality 1 . ?x owl:onProperty ?p . ?x owl:onClass ?c . ?u a ?x . ?u ?p ?y . ?y a ?c . ?u ?p ?z . ?z a ?c => ?y owl:sameAs ?z
?x owl:maxQualifiedCardinality 1 . ?x owl:onProperty ?p . ?x owl:onClass owl:Thing . ?u a ?x . ?u ?p ?y . ?u ?p ?z => ?y owl:sameAs ?z
?c rdfs:subClassOf ?d . ?x a ?c => ?x a ?d
?c owl:equivalentClass ?d . ?x a ?c => ?x a ?d
?c owl:equivalentClass ?d . ?x a ?d => ?x a ?c
?c rdfs:subClassOf ?d . ?d rdfs:subClassOf ?e => ?c rdfs:subClassOf ?e
?c owl:equivalentClass ?d => ?c rdfs:subClassOf ?d . ?d rdfs:subClassOf ?c
?c rdfs:subClassOf ?d . ?d rdfs:subClassOf ?c => ?c owl:equivalentClass ?d
?c rdfs:subPropertyOf ?d . ?d rdfs:subPropertyOf ?e => ?c rdfs:subPropertyOf ?e
?c owl:equivalentProperty ?d => ?c rdfs:subPropertyOf ?d . ?d rdfs:subPropertyOf ?c
?c rdfs:subPropertyOf ?d . ?d rdfs:subPropertyOf ?c => ?c owl:equivalentProperty ?d
?p rdfs:domain ?c . ?c rdfs:subClassOf ?d => ?p rdfs:domain ?d
?q rdfs:domain ?c . ?p rdfs:subPropertyOf ?q => ?p rdfs:domain ?c
?p rdfs:range ?c . ?c rdfs:subClassOf ?d => ?p rdfs:range ?d
?q rdfs:range ?c . ?p rdfs:subPropertyOf ?q => ?p rdfs:range ?c
?c owl:hasValue ?i . ?c owl:onProperty ?p . ?d owl:hasValue ?i . ?d owl:onProperty ?q . ?p rdfs:subPropertyOf ?q => ?c rdfs:subClassOf ?d
?c owl:someValuesFrom ?y . ?c owl:onProperty ?p . ?d owl:someValuesFrom ?z . ?d owl:onProperty ?p . ?y rdfs:subClassOf ?z => ?c rdfs:subClassOf ?d
?c owl:someValuesFrom ?y . ?c owl:onProperty ?p . ?d owl:someValuesFrom ?y . ?d owl:onProperty ?q . ?p rdfs:subPropertyOf ?q => ?c rdfs:subClassOf ?d
?c owl:allValuesFrom ?y . ?c owl:onProperty ?p . ?d owl:allValuesFrom ?z . ?d owl:onProperty ?p . ?y rdfs:subClassOf ?z => ?c rdfs:subClassOf ?d
?c owl:allValuesFrom ?y . ?c owl:onProperty ?p . ?d owl:allValuesFrom ?y . ?d owl:onProperty ?q . ?p rdfs:subPropertyOf ?q => ?d rdfs:subClassOf ?c
?x owl:differentFrom ?y => ?y owl:differentFrom ?x
?p owl:inverseOf ?q . ?p rdfs:domain ?c => ?q rdfs:range ?c
?p owl:inverseOf ?q . ?p rdfs:range ?c => ?q rdfs:domain ?c
?p owl:inverseOf ?q . ?q rdfs:domain ?c => ?p rdfs:range ?c
?p owl:inverseOf ?q . ?q rdfs:range ?c => ?p rdfs:domain ?c
";

/// The rules that conclude `false`.
const CLASHES: &str = "
?x owl:differentFrom ?x
?x owl:sameAs ?y . ?x owl:differentFrom ?y
?p a owl:IrreflexiveProperty . ?x ?p ?x
?p a owl:AsymmetricProperty . ?x ?p ?y . ?y ?p ?x
?p owl:propertyDisjointWith ?q . ?x ?p ?y . ?x ?q ?y
?x owl:sourceIndividual ?s . ?x owl:assertionProperty ?p . ?x owl:targetIndividual ?o . ?s ?p ?o
?x owl:sourceIndividual ?s . ?x owl:assertionProperty ?p . ?x owl:targetValue ?o . ?s ?p ?o
?x a owl:Nothing
?c owl:complementOf ?d . ?x a ?c . ?x a ?d
?x owl:maxCardinality 0 . ?x owl:onProperty ?p . ?u a ?x . ?u ?p ?y
?x owl:maxQualifiedCardinality 0 . ?x owl:onProperty ?p . ?x owl:onClass ?c . ?u a ?x . ?u ?p ?y . ?y a ?c
?x owl:maxQualifiedCardinality 0 . ?x owl:onProperty ?p . ?x owl:onClass owl:Thing . ?u a ?x . ?u ?p ?y
?c owl:disjointWith ?d . ?x a ?c . ?x a ?d
";

/// The id of `a`, `prefix:name`, `:name` or a number.
fn id(dict: &mut Dict, name: &str) -> Id {
    if name.parse::<u8>().is_ok() {
        let datatype = oxrdf::NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#nonNegativeInteger");
        return dict.intern(&oxrdf::Literal::new_typed_literal(name, datatype).into());
    }
    let (prefix, local) = if name == "a" { ("rdf", "type") } else { name.split_once(':').unwrap() };
    let namespace = match prefix {
        "rdf" => "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
        "rdfs" => "http://www.w3.org/2000/01/rdf-schema#",
        "owl" => "http://www.w3.org/2002/07/owl#",
        _ => "http://ex/",
    };
    dict.intern_iri(&format!("{namespace}{local}"))
}

#[derive(Clone, Copy)]
enum Slot {
    Is(Id),
    Var(u8),
}
type Atom = [Slot; 3];
/// The values of the variables `?a` to `?z`.
type Row = [Option<Id>; 26];

fn atoms(dict: &mut Dict, text: &str) -> Vec<Atom> {
    let slot = |word: &str, dict: &mut Dict| match word.strip_prefix('?') {
        Some(v) => Slot::Var(v.as_bytes()[0] - b'a'),
        None => Slot::Is(id(dict, word)),
    };
    text.split(" . ")
        .map(|atom| {
            let mut words = atom.split_whitespace().map(|w| slot(w, dict));
            [words.next().unwrap(), words.next().unwrap(), words.next().unwrap()]
        })
        .collect()
}

#[derive(Default)]
struct Facts {
    all: FxHashSet<Triple>,
    by_predicate: FxHashMap<Id, Vec<Triple>>,
}

impl Facts {
    fn insert(&mut self, t: Triple) -> bool {
        let new = self.all.insert(t);
        if new {
            self.by_predicate.entry(t[1]).or_default().push(t);
        }
        new
    }

    fn with<'a>(&'a self, predicate: Id) -> impl Iterator<Item = Triple> + 'a {
        self.by_predicate.get(&predicate).into_iter().flatten().copied()
    }

    fn join(&self, atoms: &[Atom], row: Row, found: &mut impl FnMut(&Row)) {
        let Some((atom, rest)) = atoms.split_first() else { return found(&row) };
        let value = |slot: Slot| match slot {
            Slot::Is(id) => Some(id),
            Slot::Var(v) => row[v as usize],
        };
        let mut fits = |t: Triple| {
            let mut row = row;
            for (slot, id) in atom.iter().zip(t) {
                let expected = match *slot {
                    Slot::Is(expected) => expected,
                    Slot::Var(v) => *row[v as usize].get_or_insert(id),
                };
                if expected != id {
                    return;
                }
            }
            self.join(rest, row, found);
        };
        match value(atom[1]) {
            Some(p) => self.with(p).for_each(&mut fits),
            None => self.all.iter().copied().for_each(&mut fits),
        }
    }
}

struct Tables {
    rules: Vec<(Vec<Atom>, Vec<Atom>)>,
    clashes: Vec<Vec<Atom>>,
}

impl Tables {
    fn read(dict: &mut Dict) -> Tables {
        let lines = |text: &'static str| text.lines().filter(|l| !l.is_empty());
        let rules = lines(RULES).map(|l| l.split_once(" => ").unwrap());
        let rules = rules.map(|(p, c)| (atoms(dict, p), atoms(dict, c))).collect();
        Tables { rules, clashes: lines(CLASHES).map(|l| atoms(dict, l)).collect() }
    }

    /// The closure of `document`. A class, property or term that is the same as itself is
    /// left out unless `reflexive`.
    fn closure(&self, dict: &mut Dict, document: &[Triple], reflexive: bool) -> Facts {
        let mut n = |name: &str| id(dict, name);
        let (ty, same, class) = (n("a"), n("owl:sameAs"), n("owl:Class"));
        let (first, rest, nil) = (n("rdf:first"), n("rdf:rest"), n("rdf:nil"));
        let (sub_class, chain, key) = (n("rdfs:subClassOf"), n("owl:propertyChainAxiom"), n("owl:hasKey"));
        let (all_of, any_of, one_of) = (n("owl:intersectionOf"), n("owl:unionOf"), n("owl:oneOf"));
        let equalities = [same, n("owl:equivalentClass"), n("owl:equivalentProperty")];
        let mut facts = Facts::default();
        for &t in document {
            facts.insert(t);
        }
        for name in [n("owl:Thing"), n("owl:Nothing")] {
            if document.iter().flatten().any(|&t| t == name) {
                facts.insert([name, ty, class]);
            }
        }
        loop {
            let mut new = Vec::new();
            for (premise, conclusion) in &self.rules {
                facts.join(premise, Row::default(), &mut |row| {
                    new.extend(conclusion.iter().map(|atom| {
                        atom.map(|slot| match slot {
                            Slot::Is(id) => id,
                            Slot::Var(v) => row[v as usize].unwrap(),
                        })
                    }));
                });
            }
            let lists = |predicate: Id| {
                let read = |[s, _, head]: Triple| {
                    let mut members = Vec::new();
                    let mut cell = head;
                    while cell != nil {
                        let of = |p: Id| facts.with(p).find(|t| t[0] == cell).map(|t| t[2]);
                        members.push(of(first)?);
                        cell = of(rest)?;
                        if members.len() > 9 {
                            return None; // a circle
                        }
                    }
                    (!members.is_empty()).then_some((s, members))
                };
                facts.with(predicate).filter_map(read).collect::<Vec<_>>()
            };
            let has = |x: Id, c: Id| facts.all.contains(&[x, ty, c]);
            let instances = |c: Id| facts.with(ty).filter(move |t| t[2] == c).map(|t| t[0]);
            for (p, properties) in lists(chain) {
                let mut paths: Vec<_> = facts.with(properties[0]).map(|t| (t[0], t[2])).collect();
                for &q in &properties[1..] {
                    let longer = |(x, y)| facts.with(q).filter(move |t| t[0] == y).map(move |t| (x, t[2]));
                    paths = paths.into_iter().flat_map(longer).collect();
                }
                new.extend(paths.into_iter().map(|(x, y)| [x, p, y]));
            }
            for (c, properties) in lists(key) {
                for x in instances(c) {
                    let shares = |y: Id, p: Id| {
                        facts.with(p).any(|t| t[0] == x && facts.all.contains(&[y, p, t[2]]))
                    };
                    let equal = instances(c).filter(|&y| properties.iter().all(|&p| shares(y, p)));
                    new.extend(equal.map(|y| [x, same, y]));
                }
            }
            for (c, classes) in lists(all_of) {
                let in_all = instances(classes[0]).filter(|&x| classes.iter().all(|&d| has(x, d)));
                new.extend(in_all.map(|x| [x, ty, c]));
                new.extend(classes.iter().map(|&d| [c, sub_class, d]));
            }
            for (c, classes) in lists(any_of) {
                new.extend(classes.iter().map(|&d| [d, sub_class, c]));
            }
            for (c, individuals) in lists(one_of) {
                new.extend(individuals.iter().map(|&x| [x, ty, c]));
            }
            let literal = |id: Id| matches!(dict.term(id), oxrdf::Term::Literal(_));
            let mut grown = false;
            for t in new {
                if (reflexive || t[0] != t[2] || !equalities.contains(&t[1])) && !literal(t[1]) {
                    grown |= facts.insert(t);
                }
            }
            if !grown {
                return facts;
            }
        }
    }

    fn inconsistent(&self, dict: &mut Dict, closure: &Facts) -> bool {
        let mut clash = false;
        for premise in &self.clashes {
            closure.join(premise, Row::default(), &mut |_| clash = true);
        }
        // The literals of the documents all have different values, but for 1 and 1.0.
        let mut equal = closure.with(id(dict, "owl:sameAs")).map(|t| [t[0], t[2]].map(|id| dict.term(id)));
        clash || equal.any(|pair| match pair {
            [oxrdf::Term::Literal(a), oxrdf::Term::Literal(b)] => {
                a != b && !(a.value().starts_with('1') && b.value().starts_with('1'))
            }
            _ => false,
        })
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
        (self.0 >> 33) as usize % n
    }

    fn of<'a>(&mut self, words: &'a str) -> &'a str {
        let words: Vec<&str> = words.split(' ').collect();
        words[self.below(words.len())]
    }
}

const CLASSES: &str = ":A :B :C :D";
const PROPERTIES: &str = ":p :q :r :s";
const INDIVIDUALS: &str = ":a :b :c :d :e";
const PROPERTY_KINDS: &str = "owl:SymmetricProperty owl:TransitiveProperty owl:FunctionalProperty \
     owl:InverseFunctionalProperty owl:AsymmetricProperty owl:IrreflexiveProperty";
const SCHEMA: &str = "a rdfs:subClassOf rdfs:subPropertyOf rdfs:domain rdfs:range owl:sameAs \
     owl:equivalentClass owl:equivalentProperty owl:inverseOf owl:differentFrom owl:hasValue \
     owl:someValuesFrom owl:allValuesFrom owl:onProperty owl:intersectionOf owl:unionOf owl:oneOf \
     owl:hasKey owl:propertyChainAxiom";

/// A document of 8 to 30 statements. `simple` leaves out what the graph that takes changes
/// can only do by starting again. One document in three says something about the words of RDFS
/// and OWL themselves.
struct Document<'a> {
    random: &'a mut Random,
    dict: &'a mut Dict,
    triples: Vec<Triple>,
    cells: usize,
}

impl Document<'_> {
    fn random(random: &mut Random, dict: &mut Dict, simple: bool) -> Vec<Triple> {
        let mut d = Document { random, dict, triples: Vec::new(), cells: 0 };
        for _ in 0..1 + d.random.below(4) {
            d.rdfs();
        }
        for _ in 0..1 + d.random.below(5) {
            match simple {
                true => d.simple_axiom(),
                false => d.axiom(),
            }
        }
        if d.random.below(3) == 0 {
            d.about_the_words();
        }
        for _ in 0..2 + d.random.below(6) {
            let (s, p) = (d.random.of(INDIVIDUALS), d.random.of(PROPERTIES));
            let o = d.value();
            d.say(s, p, &o);
        }
        for _ in 0..d.random.below(4) {
            let (s, c) = (d.random.of(INDIVIDUALS), d.random.of(CLASSES));
            d.say(s, "a", c);
        }
        d.triples
    }

    fn say(&mut self, s: &str, p: &str, o: &str) {
        let object = match o.strip_prefix('"') {
            None => id(self.dict, o),
            Some("1") => self.dict.intern(&oxrdf::Literal::from(1).into()),
            Some("2") => self.dict.intern(&oxrdf::Literal::from(2).into()),
            Some("x") => self.dict.intern(&oxrdf::Literal::from("x").into()),
            Some("en") => self.dict.intern(&oxrdf::Literal::new_language_tagged_literal_unchecked("x", "en").into()),
            Some(_) => {
                let decimal = oxrdf::vocab::xsd::DECIMAL;
                self.dict.intern(&oxrdf::Literal::new_typed_literal("1.0", decimal).into())
            }
        };
        let t = [id(self.dict, s), id(self.dict, p), object];
        if !self.triples.contains(&t) {
            self.triples.push(t);
        }
    }

    /// An individual or, one time in seven, a literal.
    fn value(&mut self) -> String {
        let words = if self.random.below(7) == 0 { "\"1 \"2 \"x \"en \"1.0" } else { INDIVIDUALS };
        self.random.of(words).to_string()
    }

    fn cell(&mut self) -> String {
        self.cells += 1;
        format!(":n{}", self.cells)
    }

    fn list(&mut self, members: &str) -> String {
        let mut next = "rdf:nil".to_string();
        for _ in 0..1 + self.random.below(3) {
            let (cell, member) = (self.cell(), self.random.of(members));
            self.say(&cell, "rdf:first", member);
            self.say(&cell, "rdf:rest", &next);
            next = cell;
        }
        next
    }

    fn rdfs(&mut self) {
        let (c, d) = (self.random.of(CLASSES), self.random.of(CLASSES));
        let (p, q) = (self.random.of(PROPERTIES), self.random.of(PROPERTIES));
        match self.random.below(4) {
            0 => self.say(c, "rdfs:subClassOf", d),
            1 => self.say(p, "rdfs:subPropertyOf", q),
            2 => self.say(p, "rdfs:domain", c),
            _ => self.say(p, "rdfs:range", c),
        }
    }

    fn simple_axiom(&mut self) {
        let (c, d) = (self.random.of(CLASSES), self.random.of(CLASSES));
        let (p, q) = (self.random.of(PROPERTIES), self.random.of(PROPERTIES));
        let (x, y) = (self.random.of(INDIVIDUALS), self.random.of(INDIVIDUALS));
        match self.random.below(7) {
            0 | 1 => self.say(p, "owl:inverseOf", q),
            2 => self.say(p, "a", "owl:SymmetricProperty"),
            3 => self.say(p, "owl:equivalentProperty", q),
            4 => self.say(c, "owl:equivalentClass", d),
            5 => self.say(x, "owl:differentFrom", y),
            _ => self.say(p, "a", "owl:TransitiveProperty"),
        }
    }

    fn axiom(&mut self) {
        let (c, d) = (self.random.of(CLASSES), self.random.of(CLASSES));
        let (p, q) = (self.random.of(PROPERTIES), self.random.of(PROPERTIES));
        match self.random.below(15) {
            0..=3 => self.restriction(),
            4 => self.simple_axiom(),
            5 => {
                let kind = self.random.of(PROPERTY_KINDS);
                self.say(p, "a", kind);
            }
            6 => {
                let list = self.list(PROPERTIES);
                self.say(p, "owl:propertyChainAxiom", &list);
            }
            7 => {
                let list = self.list(CLASSES);
                self.say(c, "owl:intersectionOf", &list);
            }
            8 => {
                let list = self.list(CLASSES);
                self.say(c, "owl:unionOf", &list);
            }
            9 => {
                let list = self.list(INDIVIDUALS);
                self.say(c, "owl:oneOf", &list);
            }
            10 | 11 => {
                let list = self.list(PROPERTIES);
                self.say(c, "owl:hasKey", &list);
            }
            12 => {
                let (x, y) = (self.random.of(INDIVIDUALS), self.random.of(INDIVIDUALS));
                self.say(x, "owl:sameAs", y);
            }
            13 => {
                let relation = self.random.of("owl:disjointWith owl:complementOf");
                self.say(c, relation, d);
            }
            _ => self.say(p, "owl:propertyDisjointWith", q),
        }
    }

    fn restriction(&mut self) {
        let named = self.random.below(3) > 0;
        let r = if named { self.random.of(CLASSES).to_string() } else { self.cell() };
        let (p, c, n) = (self.random.of(PROPERTIES), self.random.of(CLASSES), self.random.of("0 1"));
        self.say(&r, "owl:onProperty", p);
        match self.random.below(6) {
            0 => self.say(&r, "owl:someValuesFrom", c),
            1 => self.say(&r, "owl:someValuesFrom", "owl:Thing"),
            2 => self.say(&r, "owl:allValuesFrom", c),
            3 => {
                let value = self.value();
                self.say(&r, "owl:hasValue", &value);
            }
            4 => self.say(&r, "owl:maxCardinality", n),
            _ => {
                self.say(&r, "owl:maxQualifiedCardinality", n);
                let of = self.random.of(":A :B :C :D owl:Thing");
                self.say(&r, "owl:onClass", of);
            }
        }
        if !named {
            let x = self.random.of(INDIVIDUALS);
            match self.random.below(4) {
                0 => self.say(c, "rdfs:subClassOf", &r),
                1 => self.say(&r, "rdfs:subClassOf", c),
                2 => self.say(c, "owl:equivalentClass", &r),
                _ => self.say(x, "a", &r),
            }
        }
    }

    /// A statement from which a statement in the words of RDFS or OWL can follow, or that says
    /// something about every such statement.
    fn about_the_words(&mut self) {
        let (p, c, word) = (self.random.of(PROPERTIES), self.random.of(CLASSES), self.random.of(SCHEMA));
        let (kind, side) = (self.random.of(PROPERTY_KINDS), self.random.of("rdfs:domain rdfs:range"));
        match self.random.below(6) {
            0 | 1 => self.say(p, "rdfs:subPropertyOf", word),
            2 => self.say(word, "rdfs:subPropertyOf", p),
            3 => self.say(c, "rdfs:subClassOf", kind),
            4 => self.say(p, side, kind),
            _ => self.say(word, side, c),
        }
    }
}

fn show(dict: &Dict, triples: impl IntoIterator<Item = Triple>) -> String {
    let short = |id: Id| {
        let term = dict.term(id).to_string();
        term.rsplit(['/', '#']).next().unwrap().trim_end_matches('>').to_string()
    };
    triples.into_iter().map(|t| format!("\n  {}", t.map(short).join(" "))).collect()
}

/// Every conclusion of the tables, no other, and a clash where they have one.
#[test]
fn the_closure_is_that_of_the_rule_tables() {
    let (mut dict, mut random) = (Dict::new(), Random(1));
    let tables = Tables::read(&mut dict);
    let (mut derived, mut clashing) = (0, 0);
    for round in 0..1_200 {
        let document = Document::random(&mut random, &mut dict, round % 4 == 0);
        let mut closure = document.clone();
        let added = materialize_owl_rl(&mut dict, &mut closure);
        let least = tables.closure(&mut dict, &document, false);
        let most = tables.closure(&mut dict, &document, true);
        let closed: FxHashSet<Triple> = closure.iter().copied().collect();
        let missing = least.all.iter().copied().filter(|t| !closed.contains(t));
        let wrong = closure.iter().copied().filter(|t| !most.all.contains(t));
        let (missing, wrong) = (show(&dict, missing), show(&dict, wrong));
        assert!(
            missing.is_empty() && wrong.is_empty(),
            "document {round}:{}\nmissing:{missing}\nwrong:{wrong}",
            show(&dict, document)
        );
        assert_eq!((closure.len(), added), (closed.len(), closed.len() - document.len()), "document {round}");
        let clashes = inconsistencies(&dict, &closure);
        let (at_least, at_most) =
            (tables.inconsistent(&mut dict, &least), tables.inconsistent(&mut dict, &most));
        assert!(
            if clashes.is_empty() { !at_least } else { at_most },
            "document {round}:{}\nclashes: {clashes:?}",
            show(&dict, document)
        );
        derived += added;
        clashing += usize::from(at_least);
    }
    assert!(derived > 10_000 && (100..1_100).contains(&clashing), "{derived} {clashing}");
}

/// A graph that takes changes holds the closure of what is left.
#[test]
fn the_graph_that_takes_changes_agrees() {
    let (mut dict, mut random) = (Dict::new(), Random(2));
    let relation = [id(&mut dict, "owl:equivalentClass"), id(&mut dict, "owl:equivalentProperty")];
    // The closure of a closure relates more classes and properties to themselves.
    let set = |triples: Vec<Triple>| -> BTreeSet<Triple> {
        triples.into_iter().filter(|t| t[0] != t[2] || !relation.contains(&t[1])).collect()
    };
    for round in 0..1_200 {
        let document = Document::random(&mut random, &mut dict, round % 4 != 0);
        let (start, more) = document.split_at(random.below(document.len()));
        let mut graph = MaterializedOwlGraph::new(&mut dict, start);
        let mut left = start.to_vec();
        for &t in more {
            graph.insert(&mut dict, &[t]);
            left.push(t);
            if random.below(3) == 0 {
                let gone = left.swap_remove(random.below(left.len()));
                graph.delete(&mut dict, &[gone]);
            }
        }
        let mut closure = left.clone();
        materialize_owl_rl(&mut dict, &mut closure);
        let (expected, found) = (set(closure.clone()), set(graph.closure()));
        let missing = show(&dict, expected.difference(&found).copied());
        let wrong = show(&dict, found.difference(&expected).copied());
        assert!(expected == found, "round {round}:{}\nmissing:{missing}\nwrong:{wrong}", show(&dict, left));

        materialize_owl_rl(&mut dict, &mut closure);
        assert!(set(closure) == expected, "round {round}: the closure is not closed");
    }
}
