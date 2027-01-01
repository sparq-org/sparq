//! Real proofs of the circuits that derive a new triple from the hidden facts of a committed
//! graph: `derivation_*` (the RDFS rules), `sameas_*` (`owl:sameAs`) and `n3_*` (N3 rules).
//!
//! No manifest carries these proofs yet. Most tests here build the inputs themselves, from
//! real terms, because they also try inputs that no honest prover makes. They show that the
//! compiled programs work with the commitments and terms of this repository: a proof
//! verifies, its public inputs are the expected ones, and a wrong conclusion has no proof.
//! The last test starts at the reasoner, and `sparq-zk-inference` makes the inputs from what
//! it says. The tests of the single constraints are beside the circuits, in
//! `zk/compose/compose_core/src/tests.nr`. Not externally audited (sq-qhy4).

use oxrdf::{vocab::xsd, Literal, NamedNode, Term, Triple};
use serde_json::{json, Value};
use sparq_zk::commit::{commit_triples, GraphCommitment};
use sparq_zk::encode::encode_term;
use sparq_zk::field::{field_to_be_bytes_32, field_to_hex, Fr};
use sparq_zk_compose::driver::{DriverError, ProgramProver};
use sparq_zk_compose::manifest::FieldHex;
use sparq_zk_compose::n3::{N3Premise, N3Rule, N3RuleSet, N3Slot, MATH_NS};
use sparq_zk_compose::sameas::{CanonTable, OWL_SAME_AS};
use sparq_zk_inference::{encode, n3, owl, rdfs, ProgramInputs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

mod support;

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const EX: &str = "https://example.org/";

/// The number of facts that fit into each program here.
const N: usize = 16;

fn zero() -> Fr {
    Fr::from(0u64)
}

fn no_row() -> [Fr; 3] {
    [zero(); 3]
}

fn iri(namespace: &str, name: &str) -> Fr {
    term(NamedNode::new(format!("{namespace}{name}")).unwrap().into())
}

fn integer(value: u64) -> Term {
    Literal::new_typed_literal(value.to_string(), xsd::INTEGER).into()
}

fn term(term: Term) -> Fr {
    encode_term(&term, &zero()).unwrap()
}

fn hex(f: Fr) -> Value {
    json!(field_to_hex(&f))
}

fn row(r: [Fr; 3]) -> Value {
    json!(r.map(hex))
}

/// Fills a list up to the size that the program has.
fn pad<T: Clone>(items: &[T], len: usize, filler: T) -> Vec<T> {
    assert!(
        items.len() <= len,
        "the program is too small for the example"
    );
    let mut items = items.to_vec();
    items.resize(len, filler);
    items
}

/// A committed graph of `example.org`, with an object that is an IRI or a number.
struct Graph {
    commitment: Fr,
    rows: Vec<[Fr; 3]>,
}

fn commit(facts: &[(&str, &str, Term)]) -> GraphCommitment {
    let full = |name: &str| {
        let (prefix, local) = name.split_once(':').unwrap();
        let namespace = match prefix {
            "rdf" => RDF,
            "rdfs" => RDFS,
            "owl" => OWL,
            "ex" => EX,
            _ => return NamedNode::new(name).unwrap(),
        };
        NamedNode::new(format!("{namespace}{local}")).unwrap()
    };
    let triples: Vec<Triple> = facts
        .iter()
        .map(|(s, p, o)| Triple::new(full(s), full(p), o.clone()))
        .collect();
    commit_triples(&triples, zero()).unwrap()
}

impl Graph {
    fn new(facts: &[(&str, &str, Term)]) -> Self {
        let committed = commit(facts);
        let rows = committed
            .canonical
            .triples
            .iter()
            .map(|t| {
                [
                    term(t.subject.clone().into()),
                    term(t.predicate.clone().into()),
                    term(t.object.clone()),
                ]
            })
            .collect();
        Graph {
            commitment: committed.commitment,
            rows,
        }
    }

    fn inputs(&self) -> Vec<(&'static str, Value)> {
        vec![
            ("commitments", json!([hex(self.commitment)])),
            ("counts", json!([self.rows.len()])),
            (
                "enc",
                json!([pad(&self.rows, N, no_row())
                    .into_iter()
                    .map(row)
                    .collect::<Vec<_>>()]),
            ),
        ]
    }
}

fn ex(name: &str) -> Term {
    NamedNode::new(format!("{EX}{name}")).unwrap().into()
}

struct Program {
    prover: ProgramProver,
    dir: PathBuf,
}

const CHALLENGE: u64 = 42;

impl Program {
    fn new(package: &str) -> Self {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let workspace = crates.parent().unwrap().join("zk").join("compose");
        // Two tests may use one package at the same time, and each removes its directory.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let (process, next) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(format!("sparq_{package}_{process}_{next}"));
        std::fs::create_dir_all(&dir).unwrap();
        Program {
            prover: ProgramProver::new(workspace, package).unwrap(),
            dir,
        }
    }

    /// `Prover.toml`: a JSON list, text, number or `true` is written the same way in TOML.
    fn toml(inputs: &[(&str, Value)]) -> String {
        let mut toml = format!("challenge = \"{CHALLENGE}\"\n");
        for (name, value) in inputs {
            toml.push_str(&format!("{name} = {value}\n"));
        }
        toml
    }

    /// Proves, and checks the proof as somebody who knows only the public inputs. The last
    /// three of them are the derived triple.
    fn proves(&self, inputs: &[(&str, Value)], public: &[Fr]) {
        self.proves_toml(&Self::toml(inputs), public);
    }

    fn proves_toml(&self, inputs: &str, public: &[Fr]) {
        let bytes = |fields: &[Fr]| {
            let mut all = field_to_be_bytes_32(&Fr::from(CHALLENGE)).to_vec();
            all.extend(fields.iter().flat_map(field_to_be_bytes_32));
            all
        };
        let made = self
            .prover
            .prove(inputs, &self.dir, "proof")
            .expect("a proof");
        assert_eq!(
            made.public_inputs,
            bytes(public),
            "the public inputs, in their order"
        );
        let key = self.prover.canonical_vk(&self.dir).unwrap();
        let verify = |public: &[Fr]| {
            self.prover
                .verify_with(&made.proof, &bytes(public), &key, &self.dir)
                .unwrap()
        };
        assert!(verify(public));

        let mut other_triple = public.to_vec();
        *other_triple.last_mut().unwrap() += Fr::from(1u64);
        assert!(
            !verify(&other_triple),
            "the proof is about this triple only"
        );
    }

    /// No proof exists, because of the constraint with this message.
    fn refuses(&self, inputs: &[(&str, Value)], message: &str) {
        match self.prover.execute(&Self::toml(inputs), "refused") {
            Err(DriverError::Tool { stderr, .. }) => {
                assert!(
                    stderr.contains(message),
                    "another reason than {message:?}: {stderr}"
                )
            }
            other => panic!("expected {message:?}, got {other:?}"),
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The list with one input replaced.
fn with<'a>(inputs: &[(&'a str, Value)], name: &str, value: Value) -> Vec<(&'a str, Value)> {
    assert!(inputs.iter().any(|(n, _)| *n == name), "no input {name}");
    inputs
        .iter()
        .map(|(n, v)| (*n, if *n == name { value.clone() } else { v.clone() }))
        .collect()
}

const LEAF: u32 = 0;
const RDFS9: u32 = 1;
const RDFS11: u32 = 6;

/// One node of an RDFS derivation: the rule (or `LEAF`), its premises, the conclusion.
type Node = (u32, [[Fr; 3]; 2], [Fr; 3]);

fn rdfs_inputs(
    graph: &Graph,
    schema: [Fr; 5],
    m: usize,
    nodes: &[Node],
) -> Vec<(&'static str, Value)> {
    let count = nodes.len();
    let root = nodes[count - 1].2;
    let nodes = pad(nodes, m, (LEAF, [no_row(); 2], no_row()));
    let mut inputs = graph.inputs();
    inputs.extend([
        ("schema", json!(schema.map(hex))),
        ("root", row(root)),
        ("node_count", json!(count)),
        ("rule", json!(nodes.iter().map(|n| n.0).collect::<Vec<_>>())),
        (
            "prem",
            json!(nodes.iter().map(|n| n.1.map(row)).collect::<Vec<_>>()),
        ),
        (
            "concl",
            json!(nodes.iter().map(|n| row(n.2)).collect::<Vec<_>>()),
        ),
    ]);
    inputs
}

#[test]
fn rdfs_conclusions_have_proofs() {
    let Some(live) = support::gate("rdfs_conclusions_have_proofs", &["nargo", "bb"]) else {
        return;
    };
    let graph = Graph::new(&[
        ("ex:clio", "rdf:type", ex("CompactCar")),
        ("ex:CompactCar", "rdfs:subClassOf", ex("Car")),
        ("ex:Car", "rdfs:subClassOf", ex("Vehicle")),
        ("ex:clio", "ex:owner", ex("alice")),
    ]);
    let [a, sub_class] = [iri(RDF, "type"), iri(RDFS, "subClassOf")];
    let schema = [
        a,
        sub_class,
        iri(RDFS, "subPropertyOf"),
        iri(RDFS, "domain"),
        iri(RDFS, "range"),
    ];
    let [clio, compact, car, vehicle, bike] =
        ["clio", "CompactCar", "Car", "Vehicle", "Bike"].map(|name| iri(EX, name));
    let public = |root: [Fr; 3]| [vec![graph.commitment], schema.to_vec(), root.to_vec()].concat();
    let leaf = |fact: [Fr; 3]| (LEAF, [no_row(); 2], fact);

    let is_compact = [clio, a, compact];
    let compact_is_car = [compact, sub_class, car];
    let car_is_vehicle = [car, sub_class, vehicle];

    // One rule: the Clio is a compact car, and compact cars are cars.
    let small = Program::new("derivation_k1_n16_m4");
    let is_car = [clio, a, car];
    let nodes = [
        leaf(is_compact),
        leaf(compact_is_car),
        (RDFS9, [is_compact, compact_is_car], is_car),
    ];
    let inputs = rdfs_inputs(&graph, schema, 4, &nodes);
    small.proves(&inputs, &public(is_car));
    small.refuses(
        &with(&inputs, "root", row([clio, a, bike])),
        "derivation root not bound to the disclosed derived row",
    );
    let is_bike = [clio, a, bike];
    small.refuses(
        &rdfs_inputs(&graph, schema, 4, &[leaf(is_bike)]),
        "derivation leaf not present in committed graph",
    );

    // Two rules in a row: compact cars are vehicles, so the Clio is one.
    let large = Program::new("derivation_k1_n16_m8");
    let compact_is_vehicle = [compact, sub_class, vehicle];
    let is_vehicle = [clio, a, vehicle];
    let nodes = [
        leaf(is_compact),
        leaf(compact_is_car),
        leaf(car_is_vehicle),
        (RDFS11, [compact_is_car, car_is_vehicle], compact_is_vehicle),
        (RDFS9, [is_compact, compact_is_vehicle], is_vehicle),
    ];
    large.proves(&rdfs_inputs(&graph, schema, 8, &nodes), &public(is_vehicle));
    // Without the middle step the last one has nothing to rest on.
    let gap = [nodes[0], nodes[1], nodes[2], nodes[4]];
    large.refuses(
        &rdfs_inputs(&graph, schema, 8, &gap),
        "derivation premise not grounded",
    );
    support::complete(live);
}

#[test]
fn same_as_conclusions_have_proofs() {
    let Some(live) = support::gate("same_as_conclusions_have_proofs", &["nargo", "bb"]) else {
        return;
    };
    // Three names of one car, and its range under the last of them.
    let graph = Graph::new(&[
        ("ex:clio", OWL_SAME_AS, ex("car7")),
        ("ex:plate-AB123", OWL_SAME_AS, ex("car7")),
        ("ex:plate-AB123", "ex:range", integer(39)),
        ("ex:bike", "ex:range", integer(12)),
    ]);
    let same = iri(OWL_SAME_AS, "");
    let base = [iri(EX, "plate-AB123"), iri(EX, "range"), term(integer(39))];
    let slot = graph.rows.iter().position(|r| *r == base).unwrap();
    let edges: Vec<[FieldHex; 2]> = graph
        .rows
        .iter()
        .filter(|r| r[1] == same)
        .map(|r| [FieldHex::from_field(&r[0]), FieldHex::from_field(&r[2])])
        .collect();
    let table = CanonTable::from_committed_sameas(&edges).entries;
    assert_eq!(table.len(), 3);
    let derived = [iri(EX, "clio"), base[1], base[2]];

    for (package, size) in [("sameas_k1_n16_u4", 4), ("sameas_k1_n16_u8", 8)] {
        let program = Program::new(package);
        let member: Vec<_> = table.iter().map(|e| e.member.to_field().unwrap()).collect();
        let class: Vec<_> = table
            .iter()
            .map(|e| e.representative.to_field().unwrap())
            .collect();
        let parent: Vec<_> = table.iter().map(|e| e.parent).collect();
        let fields = |f: &[Fr]| {
            json!(pad(f, size, zero())
                .into_iter()
                .map(hex)
                .collect::<Vec<_>>())
        };
        let mut inputs = graph.inputs();
        inputs.extend([
            ("sameas_enc", hex(same)),
            ("row", row(derived)),
            ("entry_count", json!(table.len())),
            ("mem", fields(&member)),
            ("rep", fields(&class)),
            ("parent", json!(pad(&parent, size, 0))),
            ("src_graph", json!(0)),
            ("src_slot", json!(slot)),
        ]);
        let public = [vec![graph.commitment, same], derived.to_vec()].concat();
        program.proves(&inputs, &public);

        // The bike has another range, and no link says that it is the car.
        let bike = iri(EX, "bike");
        program.refuses(
            &with(&inputs, "row", row([bike, derived[1], derived[2]])),
            "disclosed row is not the committed triple up to owl:sameAs",
        );
        let mut linked = member.clone();
        *linked.iter_mut().find(|m| **m == iri(EX, "clio")).unwrap() = bike;
        program.refuses(
            &with(&inputs, "mem", fields(&linked)),
            if member[0] == iri(EX, "clio") {
                "canon root is not its own representative"
            } else {
                "canon merge not justified by a committed owl:sameAs triple"
            },
        );
    }
    support::complete(live);
}

/// One node of an N3 derivation: the rule (or `None` for a fact), the values of the
/// variables, and the conclusion.
#[derive(Clone)]
struct N3Node {
    rule: Option<usize>,
    values: Vec<Fr>,
    conclusion: [Fr; 3],
}

/// The inputs of the N3 programs, for rules with up to `p` premises. Both take two rules
/// with one conclusion and four variables, and four nodes. `numbers` is what the
/// calculations use, for the program that has them.
fn n3_inputs(
    graph: &Graph,
    rules: &N3RuleSet,
    nodes: &[N3Node],
    p: usize,
    numbers: Option<[u64; 4]>,
) -> Vec<(&'static str, Value)> {
    let (r, c, m, v) = (2, 1, 4, 4);
    // A slot of a rule as kind, constant and variable.
    let slot = |s: &N3Slot| match s {
        N3Slot::Const(term) => (0, json!(term.0), 0),
        N3Slot::Var(index) => (1, json!("0"), *index),
        N3Slot::Existential => unreachable!("not in these rules"),
    };
    let unused = [
        N3Slot::Const(FieldHex("0x0".into())),
        N3Slot::Const(FieldHex("0x0".into())),
        N3Slot::Const(FieldHex("0x0".into())),
    ];
    let premises: Vec<Vec<N3Premise>> = pad(
        &rules
            .rules
            .iter()
            .map(|rule| pad(&rule.premises, p, N3Premise::join(unused.clone())))
            .collect::<Vec<_>>(),
        r,
        vec![N3Premise::join(unused.clone()); p],
    );
    let conclusions: Vec<Vec<[N3Slot; 3]>> = pad(
        &rules
            .rules
            .iter()
            .map(|rule| pad(&rule.conclusions, c, unused.clone()))
            .collect::<Vec<_>>(),
        r,
        vec![unused.clone(); c],
    );
    let of_premises = |f: &dyn Fn(&N3Slot) -> Value| -> Value {
        premises
            .iter()
            .map(|rule| {
                rule.iter()
                    .map(|a| a.slots.iter().map(f).collect::<Value>())
                    .collect::<Value>()
            })
            .collect()
    };
    let of_conclusions = |f: &dyn Fn(&N3Slot) -> Value| -> Value {
        conclusions
            .iter()
            .map(|rule| {
                rule.iter()
                    .map(|a| a.iter().map(f).collect::<Value>())
                    .collect::<Value>()
            })
            .collect()
    };
    let lengths = |f: &dyn Fn(&N3Rule) -> usize| {
        json!(pad(&rules.rules.iter().map(f).collect::<Vec<_>>(), r, 0))
    };
    let tags =
        |rule: &Vec<N3Premise>| -> Value { rule.iter().map(|a| json!(a.builtin.tag())).collect() };

    let count = nodes.len();
    let root = nodes[count - 1].conclusion;
    let empty = N3Node {
        rule: None,
        values: vec![],
        conclusion: no_row(),
    };
    let nodes = pad(nodes, m, empty);
    let of_nodes = |f: &dyn Fn(&N3Node) -> Value| -> Value { nodes.iter().map(f).collect() };

    let mut inputs = graph.inputs();
    inputs.extend([
        ("rules_root", hex(rules.commit(p, c).unwrap())),
        ("root", row(root)),
        ("rule_count", json!(rules.rules.len())),
        ("prem_len", lengths(&|rule| rule.premises.len())),
        ("concl_len", lengths(&|rule| rule.conclusions.len())),
        ("prem_builtin", premises.iter().map(tags).collect()),
        ("prem_kind", of_premises(&|s| json!(slot(s).0))),
        ("prem_konst", of_premises(&|s| slot(s).1)),
        ("prem_var", of_premises(&|s| json!(slot(s).2))),
        ("concl_kind", of_conclusions(&|s| json!(slot(s).0))),
        ("concl_konst", of_conclusions(&|s| slot(s).1)),
        ("concl_var", of_conclusions(&|s| json!(slot(s).2))),
        ("node_count", json!(count)),
        ("node_is_leaf", of_nodes(&|n| json!(n.rule.is_none()))),
        ("node_rule", of_nodes(&|n| json!(n.rule.unwrap_or(0)))),
        ("node_concl", json!(vec![0; m])),
        (
            "node_subst",
            of_nodes(&|n| pad(&n.values, v, zero()).into_iter().map(hex).collect()),
        ),
        ("node_out", of_nodes(&|n| row(n.conclusion))),
    ]);
    if let Some(numbers) = numbers {
        inputs.extend([
            ("num_neg", json!([false, false, false, false])),
            ("num_mag", json!(numbers)),
        ]);
    }
    inputs
}

#[test]
fn n3_conclusions_have_proofs() {
    let Some(live) = support::gate("n3_conclusions_have_proofs", &["nargo", "bb"]) else {
        return;
    };
    let graph = Graph::new(&[
        ("ex:rental", "ex:renter", ex("alice")),
        ("ex:alice", "ex:employer", ex("acme")),
        ("ex:rental", "ex:dailyRate", integer(45)),
        ("ex:rental", "ex:days", integer(12)),
    ]);
    let constant = |f: Fr| N3Slot::Const(FieldHex::from_field(&f));
    let number = |n| term(integer(n));
    let [rental, alice, acme] = ["rental", "alice", "acme"].map(|name| iri(EX, name));
    let [renter, employer, payer] = ["renter", "employer", "payer"].map(|name| iri(EX, name));
    let [rate, days, total, cheap] =
        ["dailyRate", "days", "total", "WithinBudget"].map(|name| iri(EX, name));
    let a = iri(RDF, "type");
    let var = N3Slot::Var;
    let node = |rule, values: &[Fr], conclusion| N3Node {
        rule,
        values: values.to_vec(),
        conclusion,
    };
    let public = |rules: &N3RuleSet, p, root: [Fr; 3]| {
        [
            vec![graph.commitment, rules.commit(p, 1).unwrap()],
            root.to_vec(),
        ]
        .concat()
    };
    let calculation = |name, slots| N3Premise::builtin(&format!("{MATH_NS}{name}"), slots).unwrap();

    // { ?x :renter ?p . ?p :employer ?firm } => { ?x :payer ?firm }
    let pays = N3Rule {
        premises: vec![
            N3Premise::join([var(0), constant(renter), var(1)]),
            N3Premise::join([var(1), constant(employer), var(2)]),
        ],
        conclusions: vec![[var(0), constant(payer), var(2)]],
    };
    // { ?x :dailyRate ?r . ?x :days ?d . (?r ?d) math:product ?t } => { ?x :total ?t }
    let costs = N3Rule {
        premises: vec![
            N3Premise::join([var(0), constant(rate), var(1)]),
            N3Premise::join([var(0), constant(days), var(2)]),
            calculation("product", [var(1), var(2), var(3)]),
        ],
        conclusions: vec![[var(0), constant(total), var(3)]],
    };
    // { ?x <of> ?n . ?n math:lessThan <limit> } => { ?x a :WithinBudget }
    let within = |of, limit| N3Rule {
        premises: vec![
            N3Premise::join([var(0), constant(of), var(1)]),
            calculation(
                "lessThan",
                [var(1), constant(zero()), constant(number(limit))],
            ),
        ],
        conclusions: vec![[var(0), constant(a), constant(cheap)]],
    };

    // Facts only. The rule set may hold a rule that calculates, but nothing follows by it.
    let joins = Program::new("n3_k1_n16_r2_p2_c1_m4_v4");
    let rules = N3RuleSet {
        rules: vec![pays, within(rate, 1000)],
    };
    let nodes = [
        node(None, &[], [rental, renter, alice]),
        node(None, &[], [alice, employer, acme]),
        node(Some(0), &[rental, alice, acme], [rental, payer, acme]),
    ];
    let inputs = n3_inputs(&graph, &rules, &nodes, 2, None);
    joins.proves(&inputs, &public(&rules, 2, [rental, payer, acme]));
    joins.refuses(
        &with(&inputs, "rules_root", hex(renter)),
        "rule-set commitment mismatch",
    );
    let nodes = [
        node(None, &[], [rental, rate, number(45)]),
        node(Some(1), &[rental, number(45)], [rental, a, cheap]),
    ];
    joins.refuses(
        &n3_inputs(&graph, &rules, &nodes, 2, None),
        "builtin operand is not one of the witnessed numbers",
    );

    // A calculation, and a comparison of its result: 45 * 12 = 540 < 1000.
    let calculates = Program::new("n3_k1_n16_r2_p3_c1_m4_v4_o4");
    let rules = |limit| N3RuleSet {
        rules: vec![costs.clone(), within(total, limit)],
    };
    let nodes = |sum| {
        [
            node(None, &[], [rental, rate, number(45)]),
            node(None, &[], [rental, days, number(12)]),
            node(
                Some(0),
                &[rental, number(45), number(12), number(sum)],
                [rental, total, number(sum)],
            ),
            node(Some(1), &[rental, number(sum)], [rental, a, cheap]),
        ]
    };
    let inputs =
        |limit, sum, numbers| n3_inputs(&graph, &rules(limit), &nodes(sum), 3, Some(numbers));
    calculates.proves(
        &inputs(1000, 540, [45, 12, 540, 1000]),
        &public(&rules(1000), 3, [rental, a, cheap]),
    );
    // A wrong product, a limit that the total doesn't meet, and numbers that are not those
    // of the rule.
    calculates.refuses(
        &inputs(1000, 54, [45, 12, 54, 1000]),
        "math:product builtin does not hold",
    );
    calculates.refuses(
        &inputs(500, 540, [45, 12, 540, 500]),
        "math: comparison builtin does not hold",
    );
    calculates.refuses(
        &inputs(500, 540, [45, 12, 540, 5000]),
        "builtin operand is not one of the witnessed numbers",
    );
    support::complete(live);
}

/// From facts to a proof with nothing written by hand: the reasoner explains a conclusion,
/// and each compiled program for RDFS and for N3 rules accepts the inputs made from that.
#[test]
fn proofs_of_the_reasoner_have_proofs() {
    let Some(live) = support::gate("proofs_of_the_reasoner_have_proofs", &["nargo", "bb"]) else {
        return;
    };
    let challenge = Fr::from(CHALLENGE);
    let node = |text: &str| -> Term { NamedNode::new(text).unwrap().into() };
    let a = node(&format!("{RDF}type"));
    let prove = |program: &str, inputs: ProgramInputs, expected: Vec<Fr>| {
        assert_eq!(inputs.program, program);
        assert_eq!(inputs.public_inputs, expected);
        Program::new(program).proves_toml(&inputs.prover_toml, &expected[1..]);
    };

    // Each rule once: who drives a car uses it, and what is driven is a car, so a vehicle.
    let facts = commit(&[
        ("ex:alice", "ex:drives", ex("clio")),
        ("ex:drives", "rdfs:subPropertyOf", ex("uses")),
        ("ex:uses", "rdfs:subPropertyOf", ex("knows")),
        ("ex:uses", "rdfs:domain", ex("Person")),
        ("ex:drives", "rdfs:range", ex("Car")),
        ("ex:Car", "rdfs:subClassOf", ex("Vehicle")),
        ("ex:Vehicle", "rdfs:subClassOf", ex("Thing")),
        ("ex:alice", "ex:age", integer(34)),
    ]);
    let sub_property = node(&format!("{RDFS}subPropertyOf"));
    let mut used = std::collections::BTreeSet::new();
    for (program, conclusion) in [
        (
            "derivation_k1_n16_m4",
            [ex("drives"), sub_property, ex("knows")],
        ),
        (
            "derivation_k1_n16_m8",
            [ex("alice"), a.clone(), ex("Person")],
        ),
        ("derivation_k1_n16_m8", [ex("clio"), a.clone(), ex("Thing")]),
    ] {
        let proof = rdfs::explain(&facts, &conclusion).expect("it follows");
        used.extend(proof.nodes().iter().map(|node| node.rule.clone()));
        let inputs = rdfs::inputs(&facts, &proof, challenge).unwrap();
        let root = encode(&conclusion, &facts.salt).unwrap();
        prove(
            program,
            inputs,
            rdfs::public_inputs(challenge, facts.commitment, root),
        );
    }
    let rules = [
        "asserted", "rdfs11", "rdfs2", "rdfs3", "rdfs5", "rdfs7", "rdfs9",
    ];
    assert_eq!(used.into_iter().collect::<Vec<_>>(), rules);

    let facts = commit(&[
        ("ex:rental", "ex:renter", ex("alice")),
        ("ex:alice", "ex:employer", ex("acme")),
        ("ex:rental", "ex:dailyRate", integer(45)),
        ("ex:rental", "ex:days", integer(12)),
    ]);
    let payer = "{ ?x ex:renter ?p . ?p ex:employer ?firm } => { ?x ex:payer ?firm } .";
    let budget =
        "{ (?r ?d) math:product ?t . ?x ex:dailyRate ?r . ?x ex:days ?d } => { ?x ex:total ?t } .
                  { ?x ex:total ?t . ?t math:lessThan 1000 } => { ?x a ex:WithinBudget } .";
    for (program, rules, conclusion) in [
        (
            n3::PROGRAMS[0],
            payer,
            [ex("rental"), ex("payer"), ex("acme")],
        ),
        (
            n3::PROGRAMS[2],
            budget,
            [ex("rental"), a.clone(), ex("WithinBudget")],
        ),
    ] {
        let prefixes = format!("@prefix ex: <{EX}> . @prefix math: <{MATH_NS}> .");
        let rules = n3::Rules::parse(&format!("{prefixes} {rules}")).unwrap();
        let proof = n3::explain(&facts, &rules, &conclusion)
            .unwrap()
            .expect("it follows");
        let inputs = n3::inputs(&facts, &rules, &proof, challenge).unwrap();
        let expected = n3::public_inputs(
            challenge,
            facts.commitment,
            rules.commitment(&program).unwrap(),
            encode(&conclusion, &facts.salt).unwrap(),
        );
        prove(program.name, inputs, expected);
    }

    // The rules of OWL are N3 rules too. The verifier learns which ones were used, and
    // builds their commitment from the names.
    let facts = commit(&[
        ("ex:axle", "ex:hasPart", ex("wheel")),
        ("ex:hasPart", "owl:inverseOf", ex("partOf")),
        ("ex:partOf", "rdfs:subPropertyOf", ex("fixedTo")),
        ("ex:fixedTo", "rdfs:domain", ex("Component")),
        ("ex:axle", "ex:weight", integer(18)),
    ]);
    let conclusion = [ex("wheel"), a, ex("Component")];
    let proof = owl::explain(&facts, &conclusion).unwrap();
    let (inputs, names) = owl::inputs(&facts, &proof.expect("it follows"), challenge).unwrap();
    assert_eq!(names, ["prp-dom", "prp-inv1", "scm-dom2"]);
    let expected = n3::public_inputs(
        challenge,
        facts.commitment,
        owl::rules(&names)
            .unwrap()
            .commitment(&n3::PROGRAMS[1])
            .unwrap(),
        encode(&conclusion, &facts.salt).unwrap(),
    );
    prove("n3_k1_n16_r4_p3_c1_m8_v4", inputs, expected);
    support::complete(live);
}
