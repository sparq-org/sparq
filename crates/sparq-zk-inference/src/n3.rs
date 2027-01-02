//! Derivations by rules in Notation3, for the circuits `n3_*`.
//!
//! The rules are a document of their own, which somebody commits to, as others commit to the
//! facts: a proof says whose rules it used. [`Rules::parse`] accepts what the circuits prove
//! (`sparq_zk_compose::n3` describes that part of Notation3) and refuses everything else.

use oxrdf::{Literal, NamedNode, Term};
use serde_json::{json, Value};
use sparq_reason::n3::{parser, Rule, Term as N3Term};
use sparq_reason::{why_n3_document, ExplainOpts, ProofTree};
use sparq_zk::commit::GraphCommitment;
use sparq_zk::encode::encode_term;
use sparq_zk::field::Fr;
use sparq_zk_compose::manifest::FieldHex;
use sparq_zk_compose::n3::{N3Builtin, N3Premise, N3Rule, N3RuleSet, N3Slot};

use crate::{
    at_most, filled, graph_inputs, hex, no_row, row, steps, zero, Error, ProgramInputs, Step,
};

/// A compiled circuit and what it has room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    /// The package in `zk/compose`.
    pub name: &'static str,
    /// The number of rules.
    pub rules: usize,
    /// The number of patterns before the arrow of a rule.
    pub premises: usize,
    /// The number of patterns after the arrow of a rule.
    pub conclusions: usize,
    /// The number of steps of a derivation.
    pub steps: usize,
    /// The number of variables of a rule.
    pub variables: usize,
    /// The number of different numbers in the calculations of a derivation.
    pub numbers: usize,
}

impl Program {
    /// The circuit of a proof, by the name of its package.
    pub fn named(name: &str) -> Option<&'static Program> {
        PROGRAMS.iter().find(|program| program.name == name)
    }
}

/// The compiled circuits, smallest first.
pub const PROGRAMS: [Program; 3] = [
    Program {
        name: "n3_k1_n16_r2_p2_c1_m4_v4",
        rules: 2,
        premises: 2,
        conclusions: 1,
        steps: 4,
        variables: 4,
        numbers: 0,
    },
    Program {
        name: "n3_k1_n16_r4_p3_c1_m8_v4",
        rules: 4,
        premises: 3,
        conclusions: 1,
        steps: 8,
        variables: 4,
        numbers: 0,
    },
    Program {
        name: "n3_k1_n16_r2_p3_c1_m4_v4_o4",
        rules: 2,
        premises: 3,
        conclusions: 1,
        steps: 4,
        variables: 4,
        numbers: 4,
    },
];

/// A place in a pattern of a rule.
#[derive(Clone, Debug)]
enum Slot {
    Term(Term),
    Variable(usize),
    /// A new blank node, which no circuit can make.
    New,
    /// The predicate of a comparison. The circuit knows it from the number of the comparison.
    Unused,
}

#[derive(Clone, Debug)]
struct Pattern {
    builtin: N3Builtin,
    slots: [Slot; 3],
}

impl Pattern {
    /// The places that have to be known before a calculation or a comparison.
    fn reads(&self) -> &[Slot] {
        match self.builtin {
            N3Builtin::None => &[],
            builtin if builtin.is_arithmetic() => &self.slots[..2],
            _ => &self.slots,
        }
    }

    /// The places that are known afterwards.
    fn gives(&self) -> &[Slot] {
        match self.builtin {
            N3Builtin::None => &self.slots,
            builtin if builtin.is_arithmetic() => &self.slots[2..],
            _ => &[],
        }
    }
}

#[derive(Clone, Debug)]
struct Shape {
    premises: Vec<Pattern>,
    conclusions: Vec<[Slot; 3]>,
    variables: usize,
}

/// Rules that somebody can commit to.
#[derive(Clone, Debug)]
pub struct Rules {
    source: String,
    shapes: Vec<Shape>,
    set: N3RuleSet,
}

impl Rules {
    /// Reads a Notation3 document that holds rules only.
    ///
    /// A calculation or a comparison is moved behind the patterns that give it its numbers,
    /// so its place in the text does not matter.
    pub fn parse(source: &str) -> Result<Self, Error> {
        let document = parser::parse(source).map_err(Error::Rules)?;
        if !document.facts.is_empty() {
            return Err(Error::Rules("facts belong to the committed graph".into()));
        }
        if !document.backward_rules.is_empty() {
            return Err(Error::Rules("a rule is written with <=".into()));
        }
        let shapes = document
            .rules
            .iter()
            .map(shape)
            .collect::<Result<Vec<_>, _>>()?;
        let set = N3RuleSet {
            rules: shapes
                .iter()
                .map(Shape::encoded)
                .collect::<Result<_, _>>()?,
        };
        set.admit()?;
        Ok(Rules {
            source: source.to_owned(),
            shapes,
            set,
        })
    }

    /// The number that the author of the rules signs. It depends on the circuit, because the
    /// unused places are part of it.
    pub fn commitment(&self, program: &Program) -> Result<Fr, Error> {
        Ok(self.set.commit(program.premises, program.conclusions)?)
    }

    /// Whether the rule at this place gives the conclusion of the step.
    pub(crate) fn fires(&self, place: usize, step: &Step, steps: &[Step]) -> bool {
        self.shapes[place].fires(step, steps).is_some()
    }

    /// The smallest circuit with room for the rules and for a derivation of this size.
    fn program(&self, steps: usize, numbers: usize) -> Result<&'static Program, Error> {
        let largest = |of: fn(&Shape) -> usize| self.shapes.iter().map(of).max().unwrap_or(0);
        let needs = |p: &Program| {
            [
                ("rules", self.shapes.len(), p.rules),
                (
                    "patterns before an arrow",
                    largest(|s| s.premises.len()),
                    p.premises,
                ),
                (
                    "patterns after an arrow",
                    largest(|s| s.conclusions.len()),
                    p.conclusions,
                ),
                ("variables in a rule", largest(|s| s.variables), p.variables),
                ("steps", steps, p.steps),
                ("numbers in calculations", numbers, p.numbers),
            ]
        };
        if let Some(fits) = PROGRAMS
            .iter()
            .find(|p| needs(p).iter().all(|(_, count, room)| count <= room))
        {
            return Ok(fits);
        }
        // The largest circuit of its kind says what there is too much of: the ones that
        // calculate have less room for everything else.
        let kind = |p: &&Program| (p.numbers > 0) == (numbers > 0);
        let largest = PROGRAMS.iter().rfind(kind).expect("a circuit of each kind");
        for (what, count, limit) in needs(largest) {
            at_most(what, count, limit)?;
        }
        unreachable!("the largest circuit has room for what fits into any of its kind")
    }
}

impl Slot {
    fn encoded(&self) -> Result<N3Slot, Error> {
        Ok(match self {
            Slot::Term(term) => {
                // Rules hold no blank nodes, so the salt of a graph plays no part.
                let field = encode_term(term, &zero());
                let field = field.ok_or_else(|| Error::Term(term.to_string()))?;
                N3Slot::Const(FieldHex::from_field(&field))
            }
            Slot::Variable(index) => N3Slot::Var(*index as u32),
            Slot::New => N3Slot::Existential,
            Slot::Unused => N3Slot::Const(FieldHex::from_field(&zero())),
        })
    }
}

impl Shape {
    fn encoded(&self) -> Result<N3Rule, Error> {
        let pattern = |[a, b, c]: &[Slot; 3]| -> Result<[N3Slot; 3], Error> {
            Ok([a.encoded()?, b.encoded()?, c.encoded()?])
        };
        let mut rule = N3Rule {
            premises: Vec::with_capacity(self.premises.len()),
            conclusions: Vec::with_capacity(self.conclusions.len()),
        };
        for premise in &self.premises {
            rule.premises.push(N3Premise {
                builtin: premise.builtin,
                slots: pattern(&premise.slots)?,
            });
        }
        for conclusion in &self.conclusions {
            rule.conclusions.push(pattern(conclusion)?);
        }
        Ok(rule)
    }
}

/// The shape of a rule, with its variables numbered in the order of the text.
fn shape(rule: &Rule) -> Result<Shape, Error> {
    let mut names = Vec::new();
    let mut premises = Vec::with_capacity(rule.premise.len());
    for [subject, predicate, object] in &rule.premise {
        let builtin = match predicate {
            N3Term::Iri(iri) => N3Builtin::classify(iri)?,
            _ => N3Builtin::None,
        };
        let slots = match (builtin, subject) {
            (N3Builtin::None, _) => [
                slot(subject, &mut names)?,
                slot(predicate, &mut names)?,
                slot(object, &mut names)?,
            ],
            (_, N3Term::List(operands)) if builtin.is_arithmetic() && operands.len() == 2 => [
                slot(&operands[0], &mut names)?,
                slot(&operands[1], &mut names)?,
                slot(object, &mut names)?,
            ],
            _ if builtin.is_arithmetic() => {
                return Err(Error::Rules(
                    "a calculation needs a list of two numbers".into(),
                ))
            }
            _ => [
                slot(subject, &mut names)?,
                Slot::Unused,
                slot(object, &mut names)?,
            ],
        };
        premises.push(Pattern { builtin, slots });
    }
    let mut conclusions = Vec::with_capacity(rule.conclusion.len());
    for [s, p, o] in &rule.conclusion {
        conclusions.push([
            slot(s, &mut names)?,
            slot(p, &mut names)?,
            slot(o, &mut names)?,
        ]);
    }
    Ok(Shape {
        premises: ordered(premises, names.len()),
        conclusions,
        variables: names.len(),
    })
}

fn slot<'a>(term: &'a N3Term, names: &mut Vec<&'a str>) -> Result<Slot, Error> {
    Ok(match term {
        N3Term::Var(name) => {
            Slot::Variable(names.iter().position(|n| n == name).unwrap_or_else(|| {
                names.push(name);
                names.len() - 1
            }))
        }
        N3Term::Blank(_) => Slot::New,
        N3Term::Iri(iri) => Slot::Term(
            NamedNode::new(iri)
                .map_err(|_| Error::Term(iri.clone()))?
                .into(),
        ),
        N3Term::Lit(value, datatype, None) => {
            let datatype = NamedNode::new(datatype).map_err(|_| Error::Term(datatype.clone()))?;
            Slot::Term(Literal::new_typed_literal(value, datatype).into())
        }
        N3Term::Lit(value, _, Some(language)) => Slot::Term(
            Literal::new_language_tagged_literal(value, language)
                .map_err(|_| Error::Term(format!("{value:?}@{language}")))?
                .into(),
        ),
        N3Term::List(_) | N3Term::Formula(_) | N3Term::Triple(_) => {
            return Err(Error::Rules(
                "a pattern holds a list, a formula or a triple".into(),
            ))
        }
    })
}

/// Puts each calculation and comparison behind the patterns that it needs. What never gets
/// its numbers keeps its place, and [`N3RuleSet::admit`] says what is missing.
fn ordered(mut waiting: Vec<Pattern>, variables: usize) -> Vec<Pattern> {
    let mut known = vec![false; variables];
    let mut ordered = Vec::with_capacity(waiting.len());
    while !waiting.is_empty() {
        let is_known = |slot: &Slot| !matches!(slot, Slot::Variable(v) if !known[*v]);
        let ready = waiting.iter().position(|p| p.reads().iter().all(is_known));
        let next = waiting.remove(ready.unwrap_or(0));
        for slot in next.gives() {
            if let Slot::Variable(v) = slot {
                known[*v] = true;
            }
        }
        ordered.push(next);
    }
    ordered
}

/// Why `conclusion` follows from the committed graph by the rules, or `None` if it doesn't.
/// Blank nodes have the labels of the canonical graph.
pub fn explain(
    graph: &GraphCommitment,
    rules: &Rules,
    conclusion: &[Term; 3],
) -> Result<Option<ProofTree>, Error> {
    let term = |term: &Term| {
        Ok(match term {
            Term::NamedNode(iri) => N3Term::Iri(iri.as_str().to_owned()),
            Term::BlankNode(node) => N3Term::Blank(node.as_str().to_owned()),
            Term::Literal(l) => N3Term::Lit(
                l.value().to_owned(),
                l.datatype().as_str().to_owned(),
                l.language().map(str::to_owned),
            ),
            Term::Triple(_) => return Err(Error::Term(term.to_string())),
        })
    };
    let [s, p, o] = conclusion;
    let conclusion = [term(s)?, term(p)?, term(o)?];
    // The facts come first: a declaration of the rules, such as `@forAll`, is not for them.
    let mut document = String::new();
    for fact in &graph.canonical.triples {
        document.push_str(&format!("{fact} .\n"));
    }
    document.push_str(&rules.source);
    why_n3_document(&document, &conclusion, ExplainOpts::default()).map_err(Error::Rules)
}

/// The inputs for a proof that the last triple of `proof` follows from the graph by `rules`.
/// The proof names a rule by its place in the document of [`Rules::parse`], as [`explain`]
/// does.
pub fn inputs(
    graph: &GraphCommitment,
    rules: &Rules,
    proof: &ProofTree,
    challenge: Fr,
) -> Result<ProgramInputs, Error> {
    let steps = steps(graph, proof)?;
    let mut places = Vec::with_capacity(steps.len());
    for step in &steps {
        let place = |name: &str| {
            place(name)
                .filter(|&place| place < rules.shapes.len())
                .ok_or_else(|| Error::UnknownRule(name.to_owned()))
        };
        places.push(step.rule.map(place).transpose()?);
    }
    inputs_for(graph, rules, &steps, &places, challenge)
}

/// The place of a rule in its document, from the name that the reasoner gives it.
pub(crate) fn place(name: &str) -> Option<usize> {
    name.strip_prefix("n3-rule-")?.parse().ok()
}

/// [`inputs`] for the steps of a proof, with the place of the rule that each of them uses.
pub(crate) fn inputs_for(
    graph: &GraphCommitment,
    rules: &Rules,
    steps: &[Step],
    places: &[Option<usize>],
    challenge: Fr,
) -> Result<ProgramInputs, Error> {
    // Before the search, which is only quick for small rules.
    rules.program(steps.len(), 0)?;
    let mut firings = Vec::with_capacity(steps.len());
    let mut numbers: Vec<i128> = Vec::new();
    for (step, place) in steps.iter().zip(places) {
        let Some(index) = *place else {
            firings.push(None);
            continue;
        };
        let shape = &rules.shapes[index];
        let (conclusion, values) = shape.fires(step, steps).ok_or_else(|| step.fails())?;
        for slot in shape.premises.iter().flat_map(|p| match p.builtin {
            N3Builtin::None => &[][..],
            _ => &p.slots,
        }) {
            // The unused place of a comparison is no number.
            let number = value(slot, &values).and_then(integer);
            numbers.extend(number.filter(|n| !numbers.contains(n)));
        }
        firings.push(Some((index, conclusion, values)));
    }
    let program = rules.program(steps.len(), numbers.len())?;

    let root = steps[steps.len() - 1].encoded;
    let rules_root = rules.commitment(program)?;
    let mut inputs = graph_inputs(graph, &challenge)?;
    inputs.add("rules_root", hex(&rules_root));
    inputs.add("root", row(&root));
    rules.add(program, &mut inputs);
    inputs.add("node_count", json!(steps.len()));
    let mut add = |name, unused: Value, of: &dyn Fn(&Firing) -> Value| {
        let values = firings
            .iter()
            .map(|f| f.as_ref().map_or(unused.clone(), of))
            .collect();
        inputs.add(
            name,
            Value::Array(filled(values, program.steps, unused.clone())),
        );
    };
    add("node_is_leaf", json!(true), &|_| json!(false));
    add("node_rule", json!(0), &|(rule, _, _)| json!(rule));
    add("node_concl", json!(0), &|(_, conclusion, _)| {
        json!(conclusion)
    });
    let mut substitutions = Vec::with_capacity(steps.len());
    for firing in &firings {
        let mut fields = Vec::new();
        for term in firing.iter().flat_map(|(_, _, values)| values) {
            let term = term.as_ref().expect("an admitted rule binds each variable");
            let field = encode_term(term, &graph.salt);
            fields.push(field.ok_or_else(|| Error::Term(term.to_string()))?);
        }
        substitutions.push(filled(fields, program.variables, zero()));
    }
    let unused = vec![zero(); program.variables];
    let substitutions = filled(substitutions, program.steps, unused);
    inputs.add(
        "node_subst",
        substitutions
            .iter()
            .map(|s| s.iter().map(hex).collect::<Value>())
            .collect(),
    );
    let conclusions = steps.iter().map(|step| step.encoded).collect();
    inputs.add(
        "node_out",
        filled(conclusions, program.steps, no_row())
            .iter()
            .map(row)
            .collect(),
    );
    if program.numbers > 0 {
        let numbers = filled(numbers, program.numbers, 0);
        inputs.add("num_neg", numbers.iter().map(|n| *n < 0).collect());
        inputs.add(
            "num_mag",
            numbers.iter().map(|n| n.unsigned_abs() as u64).collect(),
        );
    }
    Ok(ProgramInputs {
        program: program.name,
        prover_toml: inputs.0,
        public_inputs: public_inputs(challenge, graph.commitment, rules_root, root),
    })
}

/// The public inputs that a verifier expects: a proof for `challenge` that `conclusion`
/// (see [`encode`](crate::encode)) follows from the graph with this commitment by the rules
/// with this one ([`Rules::commitment`] for the circuit of the proof).
pub fn public_inputs(challenge: Fr, commitment: Fr, rules: Fr, conclusion: [Fr; 3]) -> Vec<Fr> {
    let mut inputs = vec![challenge, commitment, rules];
    inputs.extend(conclusion);
    inputs
}

/// The rule that a step uses, which of its conclusions, and the value of each variable.
type Firing = (usize, usize, Vec<Option<Term>>);

impl Rules {
    /// The rules, filled up to the size of the circuit.
    fn add(&self, program: &Program, inputs: &mut crate::Inputs) {
        let unused = || {
            let zero = || N3Slot::Const(FieldHex::from_field(&zero()));
            [zero(), zero(), zero()]
        };
        let rules = filled(
            self.set.rules.clone(),
            program.rules,
            N3Rule {
                premises: Vec::new(),
                conclusions: Vec::new(),
            },
        );
        let length = |of: fn(&N3Rule) -> usize| rules.iter().map(of).collect::<Value>();
        inputs.add("rule_count", json!(self.set.rules.len()));
        inputs.add("prem_len", length(|rule| rule.premises.len()));
        inputs.add("concl_len", length(|rule| rule.conclusions.len()));

        let premises: Vec<Vec<N3Premise>> = rules
            .iter()
            .map(|r| {
                filled(
                    r.premises.clone(),
                    program.premises,
                    N3Premise::join(unused()),
                )
            })
            .collect();
        let tags = |rule: &Vec<N3Premise>| rule.iter().map(|p| p.builtin.tag()).collect::<Value>();
        inputs.add("prem_builtin", premises.iter().map(tags).collect());
        let premises: Vec<Vec<[N3Slot; 3]>> = premises
            .into_iter()
            .map(|r| r.into_iter().map(|p| p.slots).collect())
            .collect();
        let conclusions = rules
            .iter()
            .map(|r| filled(r.conclusions.clone(), program.conclusions, unused()))
            .collect();
        for (side, rules) in [("prem", premises), ("concl", conclusions)] {
            let each = |of: fn(&N3Slot) -> Value| -> Value {
                let pattern = |slots: &[N3Slot; 3]| slots.iter().map(of).collect::<Value>();
                rules
                    .iter()
                    .map(|r| r.iter().map(pattern).collect::<Value>())
                    .collect()
            };
            inputs.add(&format!("{side}_kind"), each(|slot| json!(parts(slot).0)));
            inputs.add(&format!("{side}_konst"), each(|slot| json!(parts(slot).1)));
            inputs.add(&format!("{side}_var"), each(|slot| json!(parts(slot).2)));
        }
    }
}

/// A place of a rule as the circuit has it: the kind, the term, the variable.
fn parts(slot: &N3Slot) -> (u32, &str, u32) {
    match slot {
        N3Slot::Const(term) => (0, &term.0, 0),
        N3Slot::Var(variable) => (1, "0", *variable),
        N3Slot::Existential => unreachable!("an admitted rule makes no blank nodes"),
    }
}

impl Shape {
    /// Finds out how the conclusion of a step follows from its premises: by which conclusion
    /// of the rule, and with which values.
    fn fires(&self, step: &Step, steps: &[Step]) -> Option<(usize, Vec<Option<Term>>)> {
        let facts: Vec<_> = step
            .premises
            .iter()
            .map(|&i| &steps[i].conclusion)
            .collect();
        self.conclusions
            .iter()
            .enumerate()
            .find_map(|(index, conclusion)| {
                let mut values = vec![None; self.variables];
                matches(conclusion, &step.conclusion, &mut values)
                    .then(|| solve(&self.premises, &facts, values))
                    .flatten()
                    .map(|values| (index, values))
            })
    }
}

/// Values with which each pattern is one of the facts and each calculation is right.
fn solve(
    premises: &[Pattern],
    facts: &[&[Term; 3]],
    mut values: Vec<Option<Term>>,
) -> Option<Vec<Option<Term>>> {
    let Some((pattern, rest)) = premises.split_first() else {
        return Some(values);
    };
    if pattern.builtin == N3Builtin::None {
        return facts.iter().find_map(|fact| {
            let mut values = values.clone();
            matches(&pattern.slots, fact, &mut values)
                .then(|| solve(rest, facts, values))
                .flatten()
        });
    }
    let [first, second, third] = &pattern.slots;
    let number = |slot| value(slot, &values).and_then(integer);
    let holds = if pattern.builtin.is_arithmetic() {
        let (a, b) = (number(first)?, number(second)?);
        let result = match pattern.builtin {
            N3Builtin::Sum => a + b,
            N3Builtin::Difference => a - b,
            _ => a.checked_mul(b)?,
        };
        let result = Literal::new_typed_literal(result.to_string(), oxrdf::vocab::xsd::INTEGER);
        let result = Term::from(result);
        integer(&result)?;
        matches_term(third, &result, &mut values)
    } else {
        let (a, b) = (number(first)?, number(third)?);
        match pattern.builtin {
            N3Builtin::GreaterThan => a > b,
            N3Builtin::LessThan => a < b,
            N3Builtin::NotGreaterThan => a <= b,
            N3Builtin::NotLessThan => a >= b,
            _ => a == b,
        }
    };
    holds.then(|| solve(rest, facts, values)).flatten()
}

fn matches(pattern: &[Slot; 3], fact: &[Term; 3], values: &mut [Option<Term>]) -> bool {
    pattern
        .iter()
        .zip(fact)
        .all(|(slot, term)| matches_term(slot, term, values))
}

/// Whether the place holds the term. A variable without a value gets it.
fn matches_term(slot: &Slot, term: &Term, values: &mut [Option<Term>]) -> bool {
    match slot {
        Slot::Term(known) => known == term,
        Slot::Variable(index) => values[*index].get_or_insert_with(|| term.clone()) == term,
        Slot::New | Slot::Unused => false,
    }
}

fn value<'a>(slot: &'a Slot, values: &'a [Option<Term>]) -> Option<&'a Term> {
    match slot {
        Slot::Term(term) => Some(term),
        Slot::Variable(index) => values[*index].as_ref(),
        Slot::New | Slot::Unused => None,
    }
}

/// The number that a circuit can calculate with: an `xsd:integer` in its canonical form,
/// with a size of up to 64 bits.
fn integer(term: &Term) -> Option<i128> {
    let Term::Literal(literal) = term else {
        return None;
    };
    let number: i128 = literal.value().parse().ok()?;
    let canonical = literal.datatype() == oxrdf::vocab::xsd::INTEGER
        && number.to_string() == literal.value()
        && u64::try_from(number.unsigned_abs()).is_ok();
    canonical.then_some(number)
}
