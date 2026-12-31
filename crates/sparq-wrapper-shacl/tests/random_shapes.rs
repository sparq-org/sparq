//! Random shapes and data: the checks of a generated type and the SHACL validator accept
//! the same nodes.

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_shacl::{validate_focus_nodes, ShapesModel};
use sparq_wrapper::model::{Constant, Property, Shape, Values};
use sparq_wrapper::{Dataset, Node, Store};
use sparq_wrapper_shacl::schema::{self, Schema, Value};
use sparq_wrapper_shacl::{lower, Error, Options};
use std::collections::BTreeMap;
use std::fmt::Write;

const PREFIXES: &str = "@prefix ex: <http://example.org/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix sh: <http://www.w3.org/ns/shacl#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

const PREDICATES: [&str; 4] = ["ex:p0", "ex:p1", "ex:p2", "rdf:type"];
const NODES: [&str; 6] = ["ex:n0", "ex:n1", "ex:n2", "ex:n3", "_:b0", "_:b1"];
const CLASSES: [&str; 3] = ["ex:C0", "ex:C1", "ex:C2"];
const LITERALS: [&str; 20] = [
    "\"a\"",
    "\"b\"",
    "\"a\"@en",
    "\"a\"@de",
    "1",
    "\"01\"^^xsd:integer",
    "\"x\"^^xsd:integer",
    "true",
    "\"1\"^^xsd:boolean",
    "\"7\"^^xsd:byte",
    "\"300\"^^xsd:byte",
    "1.5e0",
    "\"2026-02-28\"^^xsd:date",
    "\"2026-02-30\"^^xsd:date",
    "\"23:59:59.5Z\"^^xsd:time",
    "\"25:00:00\"^^xsd:time",
    "\"2026-02-28T12:00:00\"^^xsd:dateTime",
    "\"2026-02-28T12:00:00+15:00\"^^xsd:dateTime",
    "\"2026-02-28T12:00:00Z\"^^xsd:dateTimeStamp",
    "\"2026-02-28T12:00:00\"^^xsd:dateTimeStamp",
];
const DATATYPES: [&str; 10] = [
    "xsd:string",
    "rdf:langString",
    "xsd:integer",
    "xsd:boolean",
    "xsd:byte",
    "xsd:double",
    "xsd:date",
    "xsd:time",
    "xsd:dateTime",
    "xsd:dateTimeStamp",
];
const KINDS: [&str; 6] = [
    "sh:IRI",
    "sh:BlankNode",
    "sh:Literal",
    "sh:BlankNodeOrIRI",
    "sh:BlankNodeOrLiteral",
    "sh:IRIOrLiteral",
];

fn constant(r: &mut Random) -> &'static str {
    if r.one_in(3) {
        r.pick(&NODES[..4])
    } else {
        r.pick(&LITERALS)
    }
}

/// Constraints on one term.
fn on_values(r: &mut Random, out: &mut String) {
    if r.one_in(4) {
        let _ = write!(out, " sh:nodeKind {} ;", r.pick(&KINDS));
    }
    if r.one_in(4) {
        let _ = match r.below(3) {
            0 => write!(out, " sh:datatype ( {} {} ) ;", r.pick(&DATATYPES), r.pick(&DATATYPES)),
            _ => write!(out, " sh:datatype {} ;", r.pick(&DATATYPES)),
        };
    } else if r.one_in(5) {
        let _ = match r.below(3) {
            0 => write!(out, " sh:class ( {} {} ) ;", r.pick(&CLASSES), r.pick(&CLASSES)),
            _ => write!(out, " sh:class {} ;", r.pick(&CLASSES)),
        };
    }
    if r.one_in(8) {
        let terms: Vec<_> = (0..1 + r.below(4)).map(|_| constant(r)).collect();
        let _ = write!(out, " sh:in ( {} ) ;", terms.join(" "));
    }
}

/// `sh:node` and `sh:and` for shapes after `shape`, so that none refers to itself.
fn on_shapes(r: &mut Random, shape: usize, out: &mut String) {
    if shape + 1 < SHAPES && r.one_in(4) {
        let mut other = || shape + 1 + r.below(SHAPES - shape - 1);
        let _ = match other() % 2 {
            0 => write!(out, " sh:node ex:S{} ;", other()),
            _ => write!(out, " sh:and ( ex:S{} ex:S{} ) ;", other(), other()),
        };
    }
}

fn property(r: &mut Random, shape: usize, depth: usize) -> String {
    let mut out = format!("[ sh:path {} ;", r.pick(&PREDICATES));
    if r.one_in(3) {
        let _ = write!(out, " sh:minCount {} ;", r.pick(&[0, 1, 1, 2]));
    }
    if r.one_in(2) {
        let _ = write!(out, " sh:maxCount {} ;", r.pick(&[0, 1, 1, 1, 2]));
    }
    on_values(r, &mut out);
    if r.one_in(8) {
        let _ = write!(out, " sh:hasValue {} ;", constant(r));
    }
    if r.one_in(12) {
        let _ = write!(out, " sh:defaultValue {} ;", constant(r));
    }
    if r.one_in(20) {
        out += " sh:deactivated true ;";
    }
    on_shapes(r, shape, &mut out);
    if depth < 2 && r.one_in(8) {
        let _ = write!(out, " sh:property {} ;", property(r, shape, depth + 1));
        closed(r, &mut out);
    }
    out + " ]"
}

fn closed(r: &mut Random, out: &mut String) {
    if r.one_in(4) {
        let _ = write!(out, " sh:closed true ; sh:ignoredProperties ( rdf:type {} ) ;", r.pick(&PREDICATES));
    }
}

const SHAPES: usize = 3;

fn shapes(r: &mut Random) -> String {
    let mut out = PREFIXES.to_owned();
    for shape in 0..SHAPES {
        let _ = write!(out, "ex:S{shape} a sh:NodeShape ;");
        if r.one_in(3) {
            let _ = write!(out, " sh:targetClass {} ;", r.pick(&CLASSES));
        }
        if r.one_in(4) {
            on_values(r, &mut out);
        }
        if r.one_in(25) {
            let _ = write!(out, " sh:hasValue {} ;", constant(r));
        }
        if r.one_in(25) {
            out += " sh:deactivated true ;";
        }
        on_shapes(r, shape, &mut out);
        closed(r, &mut out);
        for _ in 0..r.below(4) {
            let _ = write!(out, "\n  sh:property {} ;", property(r, shape, 0));
        }
        out += " .\n";
    }
    out
}

fn data(r: &mut Random) -> String {
    let mut out = PREFIXES.to_owned();
    if r.one_in(2) {
        out += "ex:C1 rdfs:subClassOf ex:C0 . ex:C2 rdfs:subClassOf ex:C1 .\n";
    }
    for node in NODES {
        for _ in 0..r.below(5) {
            let predicate = r.pick(&PREDICATES);
            let object = match predicate {
                "rdf:type" => r.pick(&CLASSES),
                _ if r.one_in(3) => r.pick(&NODES),
                _ => r.pick(&LITERALS),
            };
            let _ = writeln!(out, "{node} {predicate} {object} .");
        }
    }
    out
}

/// The tables of generated code, made at run time.
struct Types(BTreeMap<String, (Shape, Vec<(Property, String)>)>);

fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

fn text(text: &str) -> &'static str {
    String::leak(text.to_owned())
}

fn texts(texts: &[String]) -> &'static [&'static str] {
    texts.iter().map(|t| text(t)).collect::<Vec<_>>().leak()
}

fn term(term: &Term) -> Constant {
    match term {
        Term::NamedNode(iri) => Constant::Iri(text(iri.as_str())),
        Term::Literal(literal) => match literal.language() {
            Some(tag) => Constant::Tagged(text(literal.value()), text(tag), literal.direction()),
            None => Constant::Typed(text(literal.value()), text(literal.datatype().as_str())),
        },
        other => panic!("{other} is no constant"),
    }
}

fn values(values: &schema::Values) -> Values {
    let constants = |terms: &Vec<Term>| &*terms.iter().map(term).collect::<Vec<_>>().leak();
    Values {
        kinds: values.kinds.as_ref().map(|kinds| &**leak(kinds.clone())),
        datatypes: values.datatypes.as_ref().map(|d| texts(d)),
        classes: values.classes.iter().map(|c| texts(c)).collect::<Vec<_>>().leak(),
        one_of: values.one_of.as_ref().map(constants),
    }
}

impl Types {
    fn new(schema: &Schema) -> Self {
        let mut types = BTreeMap::new();
        for ty in &schema.types {
            let (mut properties, mut nested) = (Vec::new(), Vec::new());
            for p in &ty.properties {
                let property = Property {
                    predicate: text(&p.predicate),
                    min: p.min,
                    max: p.max,
                    values: values(&p.values),
                    has: p.has.iter().map(term).collect::<Vec<_>>().leak(),
                    default: p.default.as_ref().map(term),
                };
                properties.push(property);
                if let Some(Value::Nested(name)) = p.field.as_ref().map(|field| &field.value) {
                    nested.push((property, name.clone()));
                }
            }
            let shape = Shape {
                node: text(&ty.shape),
                classes: texts(&ty.classes),
                focus: values(&ty.focus),
                properties: properties.leak(),
                closed: ty.closed.as_ref().map(|iris| texts(iris)),
            };
            types.insert(ty.name.clone(), (shape, nested));
        }
        Self(types)
    }

    /// Whether the checks of generated code pass. It wouldn't read a literal into a struct,
    /// which conforms to a shape without required properties.
    fn accepts(&self, name: &str, node: &Node<'_>, dataset: Dataset<'_>) -> bool {
        let (shape, nested) = &self.0[name];
        shape.check(node).is_ok()
            && nested.iter().all(|(property, name)| {
                let mut values: Vec<_> =
                    node.out(&NamedNode::new_unchecked(property.predicate)).collect();
                if values.is_empty() {
                    values.extend(property.default.map(|term| dataset.node(term.term())));
                }
                values.iter().all(|value| self.accepts(name, value, dataset))
            })
    }
}

fn iri(local: &str) -> Term {
    NamedNode::new_unchecked(format!("http://example.org/{local}")).into()
}

#[test]
fn generated_types_and_the_validator_accept_the_same_nodes() {
    let rounds = std::env::var("SHAPES_ROUNDS").map_or(400, |n| n.parse().unwrap());
    let mut r = Random(0x2659_5eed_0000_0001);
    let (mut accepted, mut rejected, mut contradictions) = (0, 0, 0);
    for round in 0..rounds {
        let text = shapes(&mut r);
        let graph = Graph::load_str(&text, "turtle").unwrap_or_else(|e| panic!("{e}: {text}"));
        let model = ShapesModel::parse(&graph);
        let schema = lower::schema(&graph, Options::default());
        for _ in 0..3 {
            let data = data(&mut r);
            let graph = Graph::load_str(&data, "turtle").unwrap();
            let store = Store::borrowed(&graph);
            let place = || format!("round {round}\n{text}\n{data}");
            let conforms = |shape: &Term, node: &Term| {
                let id = model.shapes.iter().position(|s| s.node == *shape).unwrap();
                validate_focus_nodes(&graph, &model, &[], &[(id, node.clone())]).conforms
            };
            let nodes = ["n0", "n1", "n2", "n3", "n4"].map(iri);
            let subjects = sparq_shacl::view::GraphView::new(&graph).triples(None, None, None);
            let blank = subjects.into_iter().map(|[s, _, _]| s).filter(Term::is_blank_node);
            let nodes: std::collections::HashSet<_> = nodes.into_iter().chain(blank).collect();
            match &schema {
                Ok(schema) => {
                    let types = Types::new(schema);
                    for ty in schema.types.iter().filter(|ty| ty.name.len() == 2) {
                        for node in &nodes {
                            let expected = conforms(&iri(&ty.name), node);
                            let found =
                                types.accepts(&ty.name, &store.node(node.clone()), store.dataset());
                            assert_eq!(found, expected, "{} {node} {}", ty.name, place());
                            *(if found { &mut accepted } else { &mut rejected }) += 1;
                        }
                    }
                }
                // No node with a value of the predicate conforms.
                Err(Error::Contradiction { shape, predicate, .. }) => {
                    contradictions += 1;
                    // The others are for the values of a property.
                    let Some(shape) = (0..SHAPES)
                        .find(|i| *shape == iri(&format!("S{i}")).to_string())
                        .map(|i| iri(&format!("S{i}")))
                    else {
                        continue;
                    };
                    for node in &nodes {
                        let used = predicate.as_ref().is_none_or(|p| {
                            let p = NamedNode::new_unchecked(p.trim_matches(['<', '>']));
                            store.node(node.clone()).out(&p).len() > 0
                        });
                        assert!(!used || !conforms(&shape, node), "{schema:?} {node} {}", place());
                    }
                }
                // Two property shapes for one predicate, and only one has a default.
                Err(Error::Unsupported { constraint, .. }) if constraint == "sh:defaultValue" => {}
                Err(Error::Unsupported { constraint, .. })
                    if constraint == "properties of literals" => {}
                Err(Error::NoShape) => {}
                Err(error) => panic!("{error}: {}", place()),
            }
        }
    }
    assert!(accepted > rounds && rejected > rounds, "{accepted} {rejected}");
    assert!(contradictions > rounds / 10 && contradictions < rounds * 2, "{contradictions}");
}
