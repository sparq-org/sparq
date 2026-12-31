#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt;

use oxrdf::{BlankNode, GraphName, NamedOrBlankNode, Term, Triple, Variable};
use oxttl::n3::{N3Parser, N3Quad, N3Term};
use sparq_jsonld::rdf_text::{check_n3, TextBudget};

mod solve;

pub use solve::{Changes, Conflict, GraphView, Limits, ResolveError, Triples};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const SOLID_PATCH: &str = "http://www.w3.org/ns/solid/terms#Patch";
const SOLID_INSERT_DELETE_PATCH: &str = "http://www.w3.org/ns/solid/terms#InsertDeletePatch";
const SOLID_INSERTS: &str = "http://www.w3.org/ns/solid/terms#inserts";
const SOLID_DELETES: &str = "http://www.w3.org/ns/solid/terms#deletes";
const SOLID_WHERE: &str = "http://www.w3.org/ns/solid/terms#where";

/// A term in a triple pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PatTerm {
    /// A concrete RDF term.
    Term(Term),
    /// A variable (`?x`), bound by the `solid:where` conditions.
    Var(Variable),
    /// A blank node of the `solid:where` formula. It stands for any term, like a variable, and the
    /// same label is the same term; it never means the graph's own blank node of that label. `_:x`
    /// and `?x` are unrelated.
    WhereBlank(String),
}

/// A triple pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PatTriple {
    /// The subject.
    pub subject: PatTerm,
    /// The predicate.
    pub predicate: PatTerm,
    /// The object.
    pub object: PatTerm,
}

impl PatTriple {
    fn terms(&self) -> [&PatTerm; 3] {
        [&self.subject, &self.predicate, &self.object]
    }
}

/// A patch: the conditions, and the triples to delete and insert once they are met.
///
/// [`parse`] makes a valid one. A patch made by hand must keep to the same rule that every
/// variable in `deletes` and `inserts` is in `conditions`; [`resolve`](N3Patch::resolve) refuses it
/// otherwise.
#[derive(Debug, Default, Clone)]
pub struct N3Patch {
    /// The `solid:where` patterns. Empty: the patch is unconditional.
    pub conditions: Vec<PatTriple>,
    /// The `solid:deletes` template.
    pub deletes: Vec<PatTriple>,
    /// The `solid:inserts` template.
    pub inserts: Vec<PatTriple>,
}

/// Why a patch document was refused. The protocol's answer is `422` for all but
/// [`BaseIri`](PatchError::BaseIri), which is the caller's mistake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchError {
    /// The base IRI is not one.
    BaseIri(String),
    /// The document is not N3, or its terms expand or nest too far for its size. The detail can
    /// quote the document.
    Syntax(String),
    /// The document breaks a rule for patches. The text is fixed: it never quotes the document.
    Invalid(&'static str),
    /// A variable of the inserts or deletes that the conditions do not have.
    UnboundVariable(String),
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BaseIri(e) => write!(f, "invalid base IRI: {e}"),
            Self::Syntax(e) => write!(f, "invalid N3: {e}"),
            Self::Invalid(rule) => f.write_str(rule),
            Self::UnboundVariable(v) => write!(
                f,
                "variable ?{v} appears in solid:inserts/deletes but not in solid:where"
            ),
        }
    }
}

impl std::error::Error for PatchError {}

/// Parses and validates a `text/n3` patch. `base` supplies the initial base IRI.
/// The document can also declare a base for relative IRIs.
///
/// # Errors
///
/// Returns [`PatchError`] for an invalid base, syntax or text limit errors,
/// invalid patch structure or unbound template variables.
pub fn parse(document: &[u8], base: Option<&str>) -> Result<N3Patch, PatchError> {
    let mut parser = N3Parser::new();
    if let Some(base) = base {
        parser = parser
            .with_base_iri(base)
            .map_err(|e| PatchError::BaseIri(e.to_string()))?;
    }
    // The parser names each `{ … }` with a blank node of its own and gives the triples inside it
    // that graph name. The description of the patch is in the default graph.
    let refused = |e: &str| PatchError::Syntax(e.to_owned());
    check_n3(document, base.map_or(0, str::len)).map_err(refused)?;
    let mut budget = TextBudget::for_document(document.len());
    let mut quads = Vec::new();
    for quad in parser.for_slice(document) {
        let quad = quad.map_err(|e| PatchError::Syntax(e.to_string()))?;
        budget.count(&quad).map_err(refused)?;
        quads.push(quad);
    }

    // `[ … ]`, `( … )` and a path `:a!:b` are blank nodes too, and the triples that describe them
    // are in the default graph. A formula is in one triple there: the one that states its role.
    let mut mentions: HashMap<&BlankNode, usize> = HashMap::new();
    for q in quads.iter().filter(|q| q.graph_name.is_default_graph()) {
        for term in [&q.subject, &q.object] {
            if let N3Term::BlankNode(b) = term {
                *mentions.entry(b).or_default() += 1;
            }
        }
    }
    // The name of a formula is the parser's own, so the document does not have it as a label.
    let text = std::str::from_utf8(document).map_err(|e| PatchError::Syntax(e.to_string()))?;
    let labelled = |b: &BlankNode| text.contains(&format!("_:{}", b.as_str()));
    let formulas: HashSet<&BlankNode> = quads
        .iter()
        .filter_map(|q| match &q.graph_name {
            GraphName::BlankNode(b) => Some(b),
            _ => None,
        })
        .collect();
    let mut patch: Option<&N3Term> = None;
    let mut typed = false;
    let (mut inserts, mut deletes, mut conditions) = (None, None, None);
    for q in quads.iter().filter(|q| q.graph_name.is_default_graph()) {
        let N3Term::NamedNode(predicate) = &q.predicate else {
            return Err(PatchError::Invalid(
                "patch description predicate must be an IRI",
            ));
        };
        let formula = match predicate.as_str() {
            RDF_TYPE => match &q.object {
                N3Term::NamedNode(class) if class.as_str() == SOLID_INSERT_DELETE_PATCH => {
                    typed = true;
                    None
                }
                N3Term::NamedNode(class) if class.as_str() == SOLID_PATCH => None,
                _ => continue,
            },
            SOLID_INSERTS => Some(&mut inserts),
            SOLID_DELETES => Some(&mut deletes),
            SOLID_WHERE => Some(&mut conditions),
            // Anything else the document says is not about how to patch.
            _ => continue,
        };
        match &q.subject {
            N3Term::NamedNode(_) => {}
            N3Term::BlankNode(b) if !formulas.contains(b) => {}
            _ => {
                return Err(PatchError::Invalid(
                    "the patch resource must be an IRI or a blank node",
                ));
            }
        }
        if **patch.get_or_insert(&q.subject) != q.subject {
            return Err(PatchError::Invalid(
                "an N3 patch must describe exactly one patch resource",
            ));
        }
        if let Some(formula) = formula {
            let N3Term::BlankNode(graph) = &q.object else {
                return Err(PatchError::Invalid(
                    "solid:inserts/deletes/where object must be a formula",
                ));
            };
            if mentions.get(graph) != Some(&1) || labelled(graph) {
                return Err(PatchError::Invalid(
                    "solid:inserts/deletes/where object must be a formula",
                ));
            }
            if formula.replace(graph).is_some() {
                return Err(PatchError::Invalid(
                    "a patch may have at most one each of solid:inserts, solid:deletes and solid:where",
                ));
            }
        }
    }
    if !typed {
        return Err(PatchError::Invalid(
            "an N3 patch must have a resource of type solid:InsertDeletePatch",
        ));
    }

    let read = |formula, kind| read_formula(&quads, &formulas, formula, kind);
    let patch = N3Patch {
        conditions: read(conditions, Formula::Conditions)?,
        deletes: read(deletes, Formula::Template)?,
        inserts: read(inserts, Formula::Template)?,
    };
    if patch.deletes.is_empty() && patch.inserts.is_empty() {
        return Err(PatchError::Invalid(
            "an N3 patch must specify at least one of solid:inserts / solid:deletes",
        ));
    }
    let bound: HashSet<&PatTerm> = patch.conditions.iter().flat_map(PatTriple::terms).collect();
    for term in patch
        .deletes
        .iter()
        .chain(&patch.inserts)
        .flat_map(PatTriple::terms)
    {
        if let PatTerm::Var(v) = term {
            if !bound.contains(term) {
                return Err(PatchError::UnboundVariable(v.as_str().to_owned()));
            }
        }
    }
    Ok(patch)
}

#[derive(Clone, Copy, PartialEq)]
enum Formula {
    Conditions,
    Template,
}

fn read_formula(
    quads: &[N3Quad],
    formulas: &HashSet<&BlankNode>,
    formula: Option<&BlankNode>,
    kind: Formula,
) -> Result<Vec<PatTriple>, PatchError> {
    let Some(formula) = formula else {
        return Ok(Vec::new());
    };
    let term = |t: &N3Term| match t {
        N3Term::NamedNode(n) => Ok(PatTerm::Term(n.clone().into())),
        N3Term::Literal(l) => Ok(PatTerm::Term(l.clone().into())),
        N3Term::Variable(v) => Ok(PatTerm::Var(v.clone())),
        N3Term::BlankNode(b) if formulas.contains(b) => Err(PatchError::Invalid(
            "a formula in an N3 patch may not contain another formula",
        )),
        N3Term::BlankNode(_) if kind == Formula::Template => Err(PatchError::Invalid(
            "blank nodes are not allowed in solid:inserts / solid:deletes",
        )),
        N3Term::BlankNode(b) => Ok(PatTerm::WhereBlank(b.as_str().to_owned())),
        N3Term::Triple(_) => Err(PatchError::Invalid(
            "quoted triples are not allowed in an N3 Patch",
        )),
    };
    quads
        .iter()
        .filter(|q| matches!(&q.graph_name, GraphName::BlankNode(g) if g == formula))
        .map(|q| {
            if matches!(q.subject, N3Term::Literal(_)) {
                return Err(PatchError::Invalid(LITERAL_SUBJECT));
            }
            if matches!(q.predicate, N3Term::Literal(_) | N3Term::BlankNode(_)) {
                return Err(PatchError::Invalid(PREDICATE_NOT_IRI));
            }
            Ok(PatTriple {
                subject: term(&q.subject)?,
                predicate: term(&q.predicate)?,
                object: term(&q.object)?,
            })
        })
        .collect()
}

const LITERAL_SUBJECT: &str = "a patch triple subject cannot be a literal";
const PREDICATE_NOT_IRI: &str = "a patch triple predicate must be an IRI";

/// The triple of three terms, or the rule it breaks.
fn triple(subject: Term, predicate: Term, object: Term) -> Result<Triple, &'static str> {
    let subject: NamedOrBlankNode = match subject {
        Term::NamedNode(n) => n.into(),
        Term::BlankNode(b) => b.into(),
        Term::Literal(_) => return Err(LITERAL_SUBJECT),
        Term::Triple(_) => return Err("a patch triple subject cannot be a quoted triple"),
    };
    let Term::NamedNode(predicate) = predicate else {
        return Err(PREDICATE_NOT_IRI);
    };
    Ok(Triple::new(subject, predicate, object))
}
