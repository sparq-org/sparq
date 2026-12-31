//! Rules together with RDF graphs, as
//! [RIF RDF and OWL Compatibility](https://www.w3.org/TR/rif-rdf-owl/) combines them.
//!
//! The graphs become facts, and the semantics of the graphs becomes rules (the embedding in
//! the appendix of the standard). A triple is a frame, a blank node a local constant that
//! nothing else knows, and an RDF list the list of its items.

use super::resolve::{resolve, Resolved};
use super::{lower_term, Atom, Condition, Document, RifError, Rule, Term};
use super::{RDF_TYPE, RIF_LOCAL};
use crate::n3::parser::RDF_NIL;
use crate::rif_dtb::{canonical, Builtin, Datatype, Miss};
use sparq_core::dict::{Dict, Id};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
const REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
const LIST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#List";
const PLAIN_LITERAL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#PlainLiteral";
const XML_LITERAL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#XMLLiteral";
const RIF_IRI: &str = "http://www.w3.org/2007/rif#iri";

/// What RDF graphs mean when rules import them. Each semantics concludes all that the one
/// before it does.
///
/// RDF and RDFS are those of [RDF Semantics](https://www.w3.org/TR/2004/REC-rdf-mt-20040210/)
/// of 2004, which RIF refers to.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Regime {
    /// The triples and nothing else.
    Simple,
    /// Predicates are properties, and the words of the RDF vocabulary have their types.
    Rdf,
    /// Classes, subclasses, subproperties, domains and ranges.
    Rdfs,
}

/// Why a graph cannot be combined with rules.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum GraphError {
    /// A literal of the type `rif:iri`, `rif:local` or `rdf:PlainLiteral`. The standard asks
    /// to reject such a graph.
    ReservedDatatype {
        /// The literal in N-Triples.
        literal: String,
    },
    /// A term of RDF 1.2 that RIF doesn't know: a triple term, or a string with a direction.
    Rdf12 {
        /// The term in N-Triples.
        term: String,
    },
    /// A list with a name, or with two values in one cell. RIF would have to make two
    /// constants equal, which is not supported.
    EqualLists {
        /// The cell in N-Triples.
        cell: String,
    },
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GraphError::ReservedDatatype { literal } => {
                write!(f, "an RDF graph for RIF must not hold the literal {literal}")
            }
            GraphError::Rdf12 { term } => write!(f, "RIF has no term for {term}"),
            GraphError::EqualLists { cell } => {
                write!(f, "the list cell {cell} has a name or two values, so that two terms are equal")
            }
        }
    }
}

impl std::error::Error for GraphError {}

/// RIF rules and RDF graphs that are true together.
///
/// ```
/// use sparq_core::Graph;
/// use sparq_reason::rif::{Atom, Combination, Condition, Document, Regime, Rule, Term};
/// let iri = |name: &str| Term::Iri(format!("http://ex/{name}"));
/// let x = Term::Var("x".into());
/// // Every person is mortal, and the graph says that women are persons.
/// let person = Atom::Member { obj: x.clone(), class: iri("Person") };
/// let mortal = Atom::Relation { name: iri("mortal"), args: vec![x] };
/// let rules = Document { rules: vec![Rule::implies(vec![mortal], vec![person])] };
/// let graph = "<http://ex/Woman> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://ex/Person> .
///              <http://ex/ann> a <http://ex/Woman> .";
/// let (dict, triples) = Graph::parse_to_triples(graph, "turtle").unwrap();
/// let mut both = Combination::from(rules);
/// both.add_graph(Regime::Rdfs, &dict, &triples).unwrap();
/// let ann = Atom::Relation { name: iri("mortal"), args: vec![iri("ann")] };
/// assert_eq!(both.entails(&Condition { any: vec![vec![ann]] }), Ok(Some(true)));
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combination {
    rules: Document,
    /// The names of local constants.
    taken: BTreeSet<String>,
    /// The triples.
    frames: Vec<[Term; 3]>,
    /// The semantics of all graphs, or `None` without a graph.
    regime: Option<Regime>,
    /// Whether a graph has a literal that is no value of its datatype.
    ill_typed: bool,
}

impl From<Document> for Combination {
    fn from(rules: Document) -> Self {
        let taken = rules.locals();
        Combination { rules, taken, frames: Vec::new(), regime: None, ill_typed: false }
    }
}

impl Combination {
    /// The rules, without the graphs.
    pub fn rules(&self) -> &Document {
        &self.rules
    }

    /// The semantics of the graphs, which is the strongest one that a graph was added with.
    pub fn regime(&self) -> Option<Regime> {
        self.regime
    }

    /// Add a graph, with its terms in `dict`. All graphs get the strongest semantics.
    pub fn add_graph(&mut self, regime: Regime, dict: &Dict, triples: &[[Id; 3]]) -> Result<(), GraphError> {
        let mut graph = GraphReader::new(dict, triples)?;
        let mut taken = self.taken.clone();
        let mut frames = Vec::with_capacity(triples.len());
        for t in triples {
            // The cells of a list are the list.
            if graph.lists.contains_key(&t[0]) && [graph.first, graph.rest].contains(&t[1]) {
                continue;
            }
            let [s, p, o] = t.map(|id| graph.term(id, &mut taken));
            frames.push([s?, p?, o?]);
        }
        self.ill_typed |= graph.ill_typed;
        self.taken = taken;
        self.frames.append(&mut frames);
        self.regime = self.regime.max(Some(regime));
        Ok(())
    }

    /// Everything as one document: the rules, the triples as facts, and the semantics of
    /// the graphs as rules.
    pub fn document(&self) -> Document {
        self.embed(&[])
    }

    /// The closure of [`Combination::document`]. It has no triples of terms that nothing
    /// names, such as `rdf:_7`, whose number is endless.
    pub fn closure(&self, dict: &mut Dict) -> Result<Vec<[Id; 3]>, RifError> {
        self.document().closure(dict)
    }

    /// Whether `condition` is true in every interpretation that makes the rules and the
    /// graphs true.
    ///
    /// `None` means that this is not known, for the reasons of [`Document::entails`] and for
    /// these:
    ///
    /// * The answer depends on values that nothing names. Every list has the property
    ///   `rdf:first`, and in RDFS everything is an `rdfs:Resource`, so a rule or a question
    ///   about any such thing has endlessly many matches.
    /// * A graph contradicts itself, or has a literal that is no value of its datatype.
    /// * A rule concludes something about `rdf:first` or `rdf:rest`.
    pub fn entails(&self, condition: &Condition) -> Result<Option<bool>, RifError> {
        let Some(regime) = self.regime else { return self.rules.entails(condition) };
        let (asked, goal) = condition.as_rules(&mut self.taken.clone());
        let document = self.embed(&asked);
        let mut dict = Dict::new();
        let (answer, closure) = document.concludes(&goal, true, &mut dict)?;
        if answer != Some(false) || (self.ill_typed && regime >= Regime::Rdf) {
            return Ok(answer.filter(|&a| a));
        }
        let own = self.rules.rules.iter().chain(&asked).map(with_empty_list);
        let known = Names::new(regime, &dict, &closure, &self.frames);
        for rule in own {
            for rule in with_list_cells(&rule, None) {
                let Resolved { rule, satisfiable } = resolve(&rule)?;
                if satisfiable && !known.finite(&rule) {
                    return Ok(None);
                }
            }
        }
        Ok(known.consistent.then_some(false))
    }

    /// The rules and `asked` with the graphs and their semantics.
    fn embed(&self, asked: &[Rule]) -> Document {
        let rules = self.rules.rules.iter().chain(asked);
        let Some(regime) = self.regime else {
            return Document { rules: rules.cloned().collect() };
        };
        let mut rules: Vec<Rule> = rules.map(with_empty_list).collect();
        let lists = rules.iter().any(|r| r.head.iter().chain(&r.body).any(mentions_lists))
            || self.frames.iter().flatten().any(is_about_lists);
        let mut semantics = Semantics::default();
        if lists {
            let mut taken = self.taken.clone();
            taken.extend(Document { rules: asked.to_vec() }.locals());
            semantics.lists(&rules, super::apart("list", &taken));
        }
        if regime >= Regime::Rdf {
            semantics.rdf(&rules, &self.frames);
        }
        if regime >= Regime::Rdfs {
            semantics.rdfs(&rules);
        }
        if let Some(list) = &semantics.list {
            rules = rules.iter().flat_map(|rule| with_list_cells(rule, Some(list))).collect();
        }
        let triples = self.frames.iter().chain(&semantics.facts).cloned();
        rules.extend(triples.map(|[obj, pred, val]| Rule::fact(Atom::Frame { obj, pred, val })));
        rules.append(&mut semantics.rules);
        Document { rules }
    }
}

/// Reads the terms of one graph.
struct GraphReader<'a> {
    dict: &'a Dict,
    first: Id,
    rest: Id,
    /// The item and the next cell of each cell that belongs to a whole list.
    lists: BTreeMap<Id, (Id, Id)>,
    /// The local constants of blank nodes and of ill-typed literals.
    locals: BTreeMap<Id, Term>,
    ill_typed: bool,
}

impl<'a> GraphReader<'a> {
    fn new(dict: &'a Dict, triples: &[[Id; 3]]) -> Result<Self, GraphError> {
        let id = |iri: &str| dict.lookup(&oxrdf::NamedNode::new_unchecked(iri).into());
        let (first, rest, nil) = (id(FIRST), id(REST), id(RDF_NIL));
        let mut graph =
            GraphReader { dict, first, rest, lists: BTreeMap::new(), locals: BTreeMap::new(), ill_typed: false };
        if rest == 0 {
            return Ok(graph);
        }
        let mut cells: BTreeMap<Id, [BTreeSet<Id>; 2]> = BTreeMap::new();
        // The cells before each cell.
        let mut before: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
        for &[s, p, o] in triples {
            if p == first {
                cells.entry(s).or_default()[0].insert(o);
            } else if p == rest && cells.entry(s).or_default()[1].insert(o) {
                before.entry(o).or_default().push(s);
            }
        }
        // From the end of a list to its start: each cell with an item belongs to a list.
        let mut ends = vec![nil];
        while let Some(end) = ends.pop() {
            for &cell in before.get(&end).into_iter().flatten() {
                let [items, next] = &cells[&cell];
                let Some(&item) = items.first() else { continue };
                let blank = matches!(dict.term(cell), oxrdf::Term::BlankNode(_));
                if !blank || items.len() > 1 || next.len() > 1 {
                    return Err(GraphError::EqualLists { cell: dict.term(cell).to_string() });
                }
                graph.lists.insert(cell, (item, end));
                ends.push(cell);
            }
        }
        if cells.contains_key(&nil) {
            return Err(GraphError::EqualLists { cell: dict.term(nil).to_string() });
        }
        Ok(graph)
    }

    fn term(&mut self, id: Id, taken: &mut BTreeSet<String>) -> Result<Term, GraphError> {
        if self.lists.contains_key(&id) {
            let mut items = Vec::new();
            let mut cell = id;
            while let Some(&(item, next)) = self.lists.get(&cell) {
                items.push(self.term(item, taken)?);
                cell = next;
            }
            return Ok(Term::List(items));
        }
        if let Some(local) = self.locals.get(&id) {
            return Ok(local.clone());
        }
        let term = self.dict.term(id);
        let (lex, datatype) = match &term {
            oxrdf::Term::NamedNode(n) if n.as_str() == RDF_NIL => return Ok(Term::List(Vec::new())),
            oxrdf::Term::NamedNode(n) => return Ok(Term::Iri(n.as_str().to_string())),
            oxrdf::Term::BlankNode(_) => return Ok(self.local(id, &term, taken)),
            oxrdf::Term::Literal(l) if l.direction().is_none() => match l.language() {
                Some(tag) => (format!("{}@{tag}", l.value()), PLAIN_LITERAL),
                None if [RIF_IRI, RIF_LOCAL, PLAIN_LITERAL].contains(&l.datatype().as_str()) => {
                    return Err(GraphError::ReservedDatatype { literal: term.to_string() });
                }
                None => (l.value().to_string(), l.datatype().as_str()),
            },
            other => return Err(GraphError::Rdf12 { term: other.to_string() }),
        };
        let literal = Term::Lit { lex, datatype: datatype.to_string() };
        if Datatype::from_iri(datatype).is_some() && !has_value(&literal) {
            self.ill_typed = true;
            return Ok(self.local(id, &term, taken));
        }
        Ok(literal)
    }

    /// A new local constant for the term `id`.
    fn local(&mut self, id: Id, term: &oxrdf::Term, taken: &mut BTreeSet<String>) -> Term {
        let name = super::apart(&term.to_string(), taken);
        taken.insert(name.clone());
        self.locals.entry(id).or_insert(Term::local(name)).clone()
    }
}

/// Whether a literal of a known datatype is one of its values, also where it is too large.
fn has_value(literal: &Term) -> bool {
    canonical(&lower_term(literal)) != Err(Miss::Undefined)
}

/// `rule` with the empty list for `rdf:nil`, which names it.
fn with_empty_list(rule: &Rule) -> Rule {
    let list = |t: &Term| {
        t.map_leaves(&mut |leaf| match leaf {
            Term::Iri(i) if i == RDF_NIL => Term::List(Vec::new()),
            other => other.clone(),
        })
    };
    let all = |atoms: &[Atom]| atoms.iter().map(|a| a.map(&mut |t| list(t))).collect();
    Rule { head: all(&rule.head), body: all(&rule.body) }
}

/// `rule` in one form for each way to meet the frames that the cells of a list can meet:
/// those with a variable predicate, `rdf:first` or `rdf:rest`. The cells of a list are not
/// stored as triples. A pattern with the predicate itself finds them if its subject is known,
/// so a form for them has a condition that `list`, which holds all lists, has the subject.
fn with_list_cells(rule: &Rule, list: Option<&Term>) -> Vec<Rule> {
    let frames = cell_frames(rule);
    let mut forms = vec![rule.clone()];
    if !has_few_forms(&frames) {
        return forms;
    }
    for [obj, pred, _] in frames {
        for i in 0..forms.len() {
            let mut form = |cell: Option<&str>| {
                let mut form = forms[i].clone();
                form.body.extend(cell.map(|cell| Atom::Equal { left: pred.clone(), right: iri(cell) }));
                let listed = list.map(|name| Atom::Relation { name: name.clone(), args: vec![obj.clone()] });
                form.body.splice(..0, listed);
                forms.push(form);
            };
            if pred.is_var() {
                form(Some(FIRST));
                form(Some(REST));
            } else {
                form(None);
            }
        }
    }
    forms
}

/// Whether [`with_list_cells`] makes forms for these frames. Otherwise the rule stays as it
/// is, and an answer that needs the other forms is not known.
fn has_few_forms(frames: &[[&Term; 3]]) -> bool {
    let ways = frames.iter().map(|[_, pred, _]| if pred.is_var() { 3 } else { 2 });
    ways.fold(1_usize, usize::saturating_mul) <= 64
}

/// The frames of the body that the cells of a list can meet.
fn cell_frames(rule: &Rule) -> Vec<[&Term; 3]> {
    let frames = rule.body.iter().filter_map(|atom| match atom {
        Atom::Frame { obj, pred, val } if pred.is_var() || is_cell(pred) => Some([obj, pred, val]),
        _ => None,
    });
    frames.collect()
}

/// Whether `t` is `rdf:first` or `rdf:rest`.
fn is_cell(t: &Term) -> bool {
    matches!(t, Term::Iri(i) if i == FIRST || i == REST)
}

fn is_about_lists(t: &Term) -> bool {
    match t {
        Term::Iri(i) => [FIRST, REST, LIST].contains(&i.as_str()),
        Term::List(_) | Term::External { op: Builtin::MakeList, .. } => true,
        Term::External { args, .. } => args.iter().any(is_about_lists),
        Term::Lit { .. } | Term::Var(_) => false,
    }
}

fn mentions_lists(atom: &Atom) -> bool {
    let mut found = matches!(atom, Atom::Builtin { op: Builtin::MakeList | Builtin::IsList, .. });
    atom.each_term(&mut |t| found |= is_about_lists(t));
    found
}

fn iri(i: &str) -> Term {
    Term::Iri(i.to_string())
}

fn rdf(name: &str) -> Term {
    Term::Iri(format!("{RDF}{name}"))
}

fn rdfs(name: &str) -> Term {
    Term::Iri(format!("{RDFS}{name}"))
}

/// The number `n` of `rdf:_n`.
fn is_numbered(iri: &str) -> bool {
    iri.strip_prefix(RDF).and_then(|name| name.strip_prefix('_')).is_some_and(|n| {
        !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
    })
}

/// The semantics of RDF graphs, as facts and rules.
#[derive(Default)]
struct Semantics {
    /// The name of the relation that holds every list that something names, if there can be
    /// any.
    list: Option<Term>,
    /// The constants that are values of datatypes.
    literals: BTreeSet<Term>,
    facts: BTreeSet<[Term; 3]>,
    rules: Vec<Rule>,
}

impl Semantics {
    fn rule(&mut self, head: &[[&Term; 3]], body: &[[&Term; 3]]) {
        let frames = |ts: &[[&Term; 3]]| -> Vec<Atom> {
            ts.iter()
                .map(|[s, p, o]| Atom::Frame { obj: (*s).clone(), pred: (*p).clone(), val: (*o).clone() })
                .collect()
        };
        self.rules.push(Rule::implies(frames(head), frames(body)));
    }

    /// Finds the lists in the triples, in the conclusions of `rules`, in their conditions and
    /// in other lists.
    fn lists(&mut self, rules: &[Rule], name: String) {
        let name = Term::local(name);
        let list = |t: &Term| Atom::Relation { name: name.clone(), args: vec![t.clone()] };
        let [x, y] = ["x", "y"].map(var);
        let is_list = |t: &Term| Atom::Builtin { op: Builtin::IsList, args: vec![t.clone()] };
        let frame = |pred: Term| Atom::Frame { obj: x.clone(), pred, val: y.clone() };
        for found in [&x, &y] {
            self.rules.push(Rule::implies(vec![list(found)], vec![frame(var("p")), is_list(found)]));
        }
        for (atom, args) in relations(rules) {
            for arg in args {
                self.rules.push(Rule::implies(vec![list(&arg)], vec![atom.clone(), is_list(&arg)]));
            }
        }
        for atom in rules.iter().filter(|r| !r.body.is_empty()).flat_map(|r| r.head.iter().chain(&r.body)) {
            atom.each_term(&mut |t| {
                constants(t, &mut |c| {
                    if let Term::List(_) = c {
                        self.rules.push(Rule::fact(list(&c)));
                    }
                });
            });
        }
        self.rules.push(Rule::implies(vec![list(&y)], vec![list(&x), frame(iri(FIRST)), is_list(&y)]));
        self.rules.push(Rule::implies(vec![list(&y)], vec![list(&x), frame(iri(REST))]));
        self.list = Some(name);
    }

    /// RDF: every predicate is a property, and an XML literal is an `rdf:XMLLiteral`.
    fn rdf(&mut self, rules: &[Rule], frames: &[[Term; 3]]) {
        let [x, y, p, a, property] = [var("x"), var("y"), var("p"), rdf("type"), rdf("Property")];
        self.rule(&[[&p, &a, &property]], &[[&x, &p, &y]]);
        for name in ["type", "subject", "predicate", "object", "first", "rest", "value"] {
            self.facts.insert([rdf(name), a.clone(), property.clone()]);
        }
        if self.list.is_some() {
            self.facts.insert([Term::List(Vec::new()), a.clone(), rdf("List")]);
        }
        // One of the endless `rdf:_n` stands for those that nothing names.
        let mut numbered = BTreeSet::from([rdf("_1")]);
        let mut each = |t: &Term| {
            t.map_leaves(&mut |leaf| {
                match leaf {
                    Term::Iri(i) if is_numbered(i) => numbered.insert(leaf.clone()),
                    Term::Lit { datatype, .. } if Datatype::from_iri(datatype).is_some() && has_value(leaf) => {
                        self.literals.insert(leaf.clone())
                    }
                    _ => false,
                };
                leaf.clone()
            });
        };
        frames.iter().flatten().for_each(&mut each);
        for atom in rules.iter().flat_map(|r| r.head.iter().chain(&r.body)) {
            atom.each_term(&mut each);
        }
        for property_n in numbered {
            self.facts.insert([property_n, a.clone(), property.clone()]);
        }
        for literal in &self.literals {
            if matches!(literal, Term::Lit { datatype, .. } if datatype == XML_LITERAL) {
                self.facts.insert([literal.clone(), a.clone(), rdf("XMLLiteral")]);
            }
        }
    }

    /// RDFS: the axiomatic triples and the entailment rules, over all terms that something
    /// names.
    fn rdfs(&mut self, rules: &[Rule]) {
        let [x, y, z, p, q] = ["x", "y", "z", "p", "q"].map(var);
        let [a, sub_class, sub_property] = [rdf("type"), rdfs("subClassOf"), rdfs("subPropertyOf")];
        let [domain, range, member] = [rdfs("domain"), rdfs("range"), rdfs("member")];
        let [class, resource, literal, datatype] =
            [rdfs("Class"), rdfs("Resource"), rdfs("Literal"), rdfs("Datatype")];
        let [property, numbered] = [rdf("Property"), rdfs("ContainerMembershipProperty")];

        for (name, of, to) in [
            (a.clone(), &resource, &class),
            (domain.clone(), &property, &class),
            (range.clone(), &property, &class),
            (sub_property.clone(), &property, &property),
            (sub_class.clone(), &class, &class),
            (rdf("subject"), &rdf("Statement"), &resource),
            (rdf("predicate"), &rdf("Statement"), &resource),
            (rdf("object"), &rdf("Statement"), &resource),
            (member.clone(), &resource, &resource),
            (rdf("first"), &rdf("List"), &resource),
            (rdf("rest"), &rdf("List"), &rdf("List")),
            (rdfs("seeAlso"), &resource, &resource),
            (rdfs("isDefinedBy"), &resource, &resource),
            (rdfs("comment"), &resource, &literal),
            (rdfs("label"), &resource, &literal),
            (rdf("value"), &resource, &resource),
        ] {
            self.facts.insert([name.clone(), domain.clone(), of.clone()]);
            self.facts.insert([name, range.clone(), to.clone()]);
        }
        let numbers: Vec<Term> = (self.facts.iter())
            .filter(|[s, _, _]| matches!(s, Term::Iri(i) if is_numbered(i)))
            .map(|[s, _, _]| s.clone())
            .collect();
        for n in numbers {
            self.facts.insert([n.clone(), a.clone(), numbered.clone()]);
            self.facts.insert([n.clone(), domain.clone(), resource.clone()]);
            self.facts.insert([n, range.clone(), resource.clone()]);
        }
        for (sub, sup) in [(rdf("Alt"), "Container"), (rdf("Bag"), "Container"), (rdf("Seq"), "Container")] {
            self.facts.insert([sub, sub_class.clone(), rdfs(sup)]);
        }
        self.facts.insert([numbered.clone(), sub_class.clone(), property.clone()]);
        self.facts.insert([rdfs("isDefinedBy"), sub_property.clone(), rdfs("seeAlso")]);
        self.facts.insert([rdf("XMLLiteral"), a.clone(), datatype.clone()]);
        self.facts.insert([rdf("XMLLiteral"), sub_class.clone(), literal.clone()]);
        self.facts.insert([datatype.clone(), sub_class.clone(), class.clone()]);

        // What a triple holds is a resource, and so are the constants of the rules.
        self.rule(&[[&x, &a, &resource], [&y, &a, &resource]], &[[&x, &p, &y]]);
        for atom in rules.iter().filter(|r| !r.body.is_empty()).flat_map(|r| r.head.iter().chain(&r.body)) {
            atom.each_term(&mut |t| {
                constants(t, &mut |c| {
                    self.facts.insert([c, a.clone(), resource.clone()]);
                });
            });
        }
        for (atom, args) in relations(rules) {
            let typed = args.into_iter().map(|obj| Atom::Member { obj, class: resource.clone() });
            self.rules.push(Rule::implies(typed.collect(), vec![atom]));
        }

        self.rule(&[[&x, &a, &z]], &[[&p, &domain, &z], [&x, &p, &y]]);
        self.rule(&[[&y, &a, &z]], &[[&p, &range, &z], [&x, &p, &y]]);
        self.rule(&[[&x, &q, &y]], &[[&p, &sub_property, &q], [&x, &p, &y]]);
        self.rule(&[[&x, &a, &y]], &[[&z, &sub_class, &y], [&x, &a, &z]]);
        for (relation, field) in [(&sub_property, &property), (&sub_class, &class)] {
            self.rule(&[[&x, relation, &z], [&x, &a, field]], &[[&x, relation, &y], [&y, relation, &z]]);
            self.rule(&[[&x, relation, &x]], &[[&x, &a, field]]);
        }
        self.rule(&[[&x, &sub_class, &resource]], &[[&x, &a, &class]]);
        self.rule(&[[&x, &sub_property, &member]], &[[&x, &a, &numbered]]);
        self.rule(&[[&x, &sub_class, &literal]], &[[&x, &a, &datatype]]);
        for constant in &self.literals {
            self.facts.insert([constant.clone(), a.clone(), literal.clone()]);
        }
        let calls = |atom: &Atom| {
            let mut found = matches!(atom, Atom::Builtin { op, .. } if !op.is_filter());
            atom.each_term(&mut |t| found |= matches!(t, Term::External { .. } | Term::List(_)));
            found
        };
        if rules.iter().flat_map(|r| r.head.iter().chain(&r.body)).any(calls) {
            // A function can make others. Every literal is either a string or not.
            for (op, class) in [
                (Builtin::IsLiteral(Datatype::String), &literal),
                (Builtin::IsLiteralNot(Datatype::String), &literal),
                (Builtin::IsLiteral(Datatype::XmlLiteral), &rdf("XMLLiteral")),
            ] {
                let member = |class: &Term| Atom::Member { obj: x.clone(), class: class.clone() };
                let test = Atom::Builtin { op, args: vec![x.clone()] };
                self.rules.push(Rule::implies(vec![member(class)], vec![member(&resource), test]));
            }
        }

        if let Some(list) = self.list.clone() {
            // The cells of a list are frames with the domains and ranges of their predicates.
            let list = Atom::Relation { name: list, args: vec![x.clone()] };
            let from = self.rules.len();
            for (cell, holds) in [(rdf("first"), &resource), (rdf("rest"), &rdf("List"))] {
                self.rule(&[[&x, &a, &rdf("List")], [&y, &a, holds]], &[[&x, &cell, &y]]);
                self.rule(&[[&x, &a, &z]], &[[&cell, &domain, &z], [&x, &cell, &y]]);
                self.rule(&[[&y, &a, &z]], &[[&cell, &range, &z], [&x, &cell, &y]]);
            }
            for rule in &mut self.rules[from..] {
                rule.body.insert(0, list.clone());
            }
        }
    }
}

/// An atom for each relation in the conclusions of `rules`, and the variables that are its
/// arguments.
fn relations(rules: &[Rule]) -> Vec<(Atom, Vec<Term>)> {
    let mut found = BTreeSet::new();
    for atom in rules.iter().flat_map(|r| &r.head) {
        if let Atom::Relation { name, args } = atom {
            found.insert((name, args.len()));
        }
    }
    let atom = |(name, arity): (&Term, usize)| {
        let args: Vec<Term> = (0..arity).map(|i| var(&format!("x{i}"))).collect();
        (Atom::Relation { name: name.clone(), args: args.clone() }, args)
    };
    found.into_iter().filter(|&(_, arity)| arity > 0).map(atom).collect()
}

fn var(name: &str) -> Term {
    Term::Var(name.to_string())
}

/// Calls `f` with every constant in `t` and with every list of constants.
fn constants(t: &Term, f: &mut impl FnMut(Term)) {
    match t {
        Term::Var(_) => {}
        Term::Iri(_) | Term::Lit { .. } => f(t.clone()),
        Term::External { args, .. } => args.iter().for_each(|t| constants(t, f)),
        Term::List(items) => {
            items.iter().for_each(|t| constants(t, f));
            if is_ground(t) {
                f(t.clone());
            }
        }
    }
}

fn is_ground(t: &Term) -> bool {
    let mut vars = BTreeSet::new();
    t.vars_into(&mut vars);
    vars.is_empty()
}

/// What a closure says about terms that nothing names, to tell whether a condition can only
/// be met by terms that something does name.
///
/// Endlessly many terms have no name: numbers, lists, `rdf:_7`. No triple of the closure
/// has them, but some hold: every list has an `rdf:first`, and in RDFS every term is an
/// `rdfs:Resource`.
struct Names {
    regime: Regime,
    /// Classes that have members without a name.
    classes: BTreeSet<Term>,
    /// Those, and the classes of the `rdf:_n`.
    numbered: BTreeSet<Term>,
    /// Whether nothing in the closure contradicts the semantics or changes what holds for
    /// terms without a name in a way that is not followed here.
    consistent: bool,
}

impl Names {
    fn new(regime: Regime, dict: &Dict, closure: &[[Id; 3]], frames: &[[Term; 3]]) -> Self {
        let id = |t: &Term| match t {
            Term::Iri(i) => dict.lookup(&oxrdf::NamedNode::new_unchecked(i.as_str()).into()),
            _ => 0,
        };
        let cells = [id(&iri(FIRST)), id(&iri(REST))];
        let [a, domain, range] = [rdf("type"), rdfs("domain"), rdfs("range")].map(|t| id(&t));
        let [sub_class, sub_property] = [rdfs("subClassOf"), rdfs("subPropertyOf")].map(|t| id(&t));
        let is = |x: Id, y: Id| x != 0 && x == y;
        let in_rdfs = regime >= Regime::Rdfs;

        // The classes from which the members without a name come.
        let mut classes = BTreeSet::new();
        if regime >= Regime::Rdf {
            classes.insert(id(&rdf("XMLLiteral")));
        }
        if in_rdfs {
            classes.extend([rdf("List"), rdfs("Resource"), rdfs("Literal")].map(|t| id(&t)));
            for &[s, p, o] in closure {
                if (is(p, domain) || is(p, range)) && (is(s, a) && is(p, domain) || cells.contains(&s)) {
                    classes.insert(o);
                }
            }
        }
        let above = |classes: &BTreeSet<Id>| -> BTreeSet<Id> {
            let sup = closure.iter().filter(|t| in_rdfs && is(t[1], sub_class) && classes.contains(&t[0]));
            classes.iter().copied().chain(sup.map(|t| t[2])).filter(|&c| c != 0).collect()
        };
        let classes = above(&classes);
        let mut numbered = classes.clone();
        if regime >= Regime::Rdf {
            numbered.extend([rdf("Property"), rdfs("ContainerMembershipProperty")].map(|t| id(&t)));
        }
        let numbered = above(&numbered);

        let is_blank = |id: Id| matches!(dict.term(id), oxrdf::Term::BlankNode(_));
        // The incomplete lists of the graphs, and the cells of the lists.
        let mut incomplete = frames
            .iter()
            .filter(|t| is_cell(&t[1]))
            .collect::<BTreeSet<_>>()
            .len();
        let mut values: BTreeMap<(Id, Id), usize> = BTreeMap::new();
        let mut consistent = true;
        for &[s, p, o] in closure {
            if cells.iter().any(|&c| is(p, c)) {
                if is_blank(s) {
                    let n = values.entry((s, p)).or_default();
                    *n += 1;
                    consistent &= *n == 1;
                } else {
                    // One more is a conclusion.
                    consistent &= incomplete > 0;
                    incomplete = incomplete.saturating_sub(1);
                }
            }
            // A property above `rdf:type` or a cell holds for terms without a name.
            if is(p, sub_property) && (is(s, a) || cells.iter().any(|&c| is(s, c))) {
                consistent &= s == o || !in_rdfs;
            }
            // A variable that stands for a cell's predicate because a fact names it.
            let named = cells.iter().any(|&c| is(o, c)) && !(is(p, sub_property) && s == o);
            let about = cells.iter().any(|&c| is(s, c))
                && !([a, domain, range].iter().any(|&q| is(p, q)) && numbered.contains(&o))
                && !(is(p, sub_property) && s == o);
            consistent &= !named && !about;
            if regime >= Regime::Rdf && is(p, a) && is(o, id(&rdf("XMLLiteral"))) {
                consistent &= match dict.term(s) {
                    oxrdf::Term::Literal(l) => l.datatype().as_str() == XML_LITERAL,
                    oxrdf::Term::NamedNode(_) => true,
                    // A list is no literal.
                    _ => false,
                };
            }
        }
        let terms = |ids: BTreeSet<Id>| {
            ids.into_iter()
                .filter_map(|id| match dict.term(id) {
                    oxrdf::Term::NamedNode(n) => Some(Term::Iri(n.into_string())),
                    _ => None,
                })
                .collect()
        };
        Names { regime, classes: terms(classes), numbered: terms(numbered), consistent }
    }

    /// Whether the body of `rule` holds for finitely many terms, all of which the closure
    /// names.
    fn finite(&self, rule: &Rule) -> bool {
        // The IRI of an `rdf:_n` tells it from the others.
        let by_iri = rule.body.iter().any(|a| matches!(a, Atom::Builtin { op: Builtin::IriString, .. }));
        let strict = self.named(rule, true, &BTreeSet::new());
        let named = if by_iri { strict } else { self.named(rule, false, &strict) };
        let is_named = |t: &Term| matches!(t, Term::Var(v) if named.contains(v)) || is_ground(t);
        has_few_forms(&cell_frames(rule))
            && rule.body.iter().all(|atom| match self.endless(atom, by_iri) {
                Some([obj, pred, _]) => {
                    // A list that is written out is read as it stands.
                    let mut vars = BTreeSet::new();
                    obj.vars_into(&mut vars);
                    is_named(obj) || (is_cell(pred) && vars.is_subset(&named))
                }
                None => true,
            })
    }

    /// The variables of `rule` whose values the closure names. `sure` are those that cannot
    /// stand for the predicate of a list cell.
    fn named(&self, rule: &Rule, by_iri: bool, sure: &BTreeSet<String>) -> BTreeSet<String> {
        let mut named = BTreeSet::new();
        let all = |t: &Term, named: &BTreeSet<String>| {
            let mut vars = BTreeSet::new();
            t.vars_into(&mut vars);
            vars.is_subset(named)
        };
        loop {
            let before = named.len();
            for atom in &rule.body {
                if let Atom::Builtin { .. } = atom {
                    continue;
                }
                let holds = match self.endless(atom, by_iri) {
                    None => true,
                    Some([obj, pred, _]) => {
                        all(obj, &named) || matches!(pred, Term::Var(p) if sure.contains(p))
                    }
                };
                if holds {
                    atom.each_term(&mut |t| t.vars_into(&mut named));
                }
            }
            if named.len() == before {
                return named;
            }
        }
    }

    /// `atom` as a triple, if it can hold for a subject without a name. With `by_iri` also
    /// where that is an `rdf:_n`.
    fn endless<'a>(&self, atom: &'a Atom, by_iri: bool) -> Option<[&'a Term; 3]> {
        let is = |t: &Term, i: &str| matches!(t, Term::Iri(j) if j == i);
        let member = |obj: &'a Term, pred: &'a Term, class: &'a Term| {
            let classes = if by_iri { &self.numbered } else { &self.classes };
            let endless = self.regime >= Regime::Rdf && (class.is_var() || classes.contains(class));
            endless.then_some([obj, pred, class])
        };
        match atom {
            Atom::Member { obj, class } => member(obj, class, class),
            Atom::Frame { obj, pred, val } if is(pred, RDF_TYPE) => member(obj, pred, val),
            Atom::Frame { obj, pred, val } => {
                let numbered = by_iri
                    && self.regime >= Regime::Rdfs
                    && [rdfs("domain"), rdfs("range"), rdfs("subPropertyOf")].contains(pred);
                (pred.is_var() || is(pred, FIRST) || is(pred, REST) || numbered).then_some([obj, pred, val])
            }
            Atom::Subclass { .. } | Atom::Relation { .. } => None,
            Atom::Equal { .. } | Atom::Builtin { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_properties() {
        for (name, is) in [("_1", true), ("_20", true), ("_0", false), ("_01", false), ("_", false), ("_1a", false)] {
            assert_eq!(is_numbered(&format!("{RDF}{name}")), is, "{name}");
        }
        assert!(!is_numbered("http://ex/_1"));
    }
}
