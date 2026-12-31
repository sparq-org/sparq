//! What Rust types generated from SHACL shapes need at run time.
//!
//! `sparq-wrapper-gen` writes a struct for each node shape, with a [`Model`]
//! implementation that uses this module. [`Model::load`] checks a node against the
//! constraints in [`Model::SHAPE`] and reads it into the struct. [`Model::save`] writes
//! the struct back and changes nothing in the graph unless the result conforms.
//!
//! The module knows nothing about SHACL: a [`Shape`] is a table of plain values, and no
//! shapes graph is read at run time.

pub use crate::proposed::codecs::LangString;
pub use crate::TermKind;
pub use oxrdf::{BaseDirection, BlankNode, Literal, NamedNode, NamedOrBlankNode, Term};

use crate::{Dataset, Node, Store, StoreError};
use oxrdf::vocab::{rdf, rdfs, xsd};
use oxrdf::NamedNodeRef;
use sparq_core::numeric_literal_valid;
use sparq_core::temporal::Timeline;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;

/// A struct that stands for one node of a graph.
///
/// `sparq-wrapper-gen` writes the implementations. The fields of a struct are in the
/// order of the [`Shape::properties`] that allow a value.
pub trait Model: Sized {
    /// The constraints that [`Self::load`] checks.
    const SHAPE: Shape;

    /// The node.
    fn id(&self) -> &NamedOrBlankNode;

    /// Reads the fields of a node that conforms to [`Self::SHAPE`]. Use [`Self::load`].
    fn read_fields(id: NamedOrBlankNode, fields: &mut Fields<'_, '_>) -> Result<Self, LoadError>;

    /// Hands the fields to `writer`. Use [`Self::save`].
    fn write_fields(&self, writer: &mut Writer<'_>);

    /// Reads a node, or says which constraint it breaks.
    fn load(node: &Node<'_>) -> Result<Self, LoadError> {
        let id = resource(node.focus())
            .ok_or_else(|| LoadError::at(node, None, Problem::Kind(node.focus().clone())))?;
        Self::SHAPE.check(node)?;
        let mut fields = Fields {
            node,
            properties: Self::SHAPE.properties.iter(),
        };
        Self::read_fields(id, &mut fields)
    }

    /// Reads every instance of the shape's target classes, in the order of their terms.
    ///
    /// Instances of subclasses count, as for `sh:targetClass`. The result is empty for a
    /// shape without a target class.
    fn load_all(dataset: Dataset<'_>) -> Result<Vec<Self>, LoadError> {
        let mut nodes = BTreeMap::new();
        for class in Self::SHAPE.classes {
            let mut classes = vec![dataset.node(NamedNode::new_unchecked(*class))];
            let mut seen = HashSet::new();
            while let Some(class) = classes.pop() {
                if seen.insert(class.focus().clone()) {
                    nodes.extend(class.r#in(&rdf::TYPE.into()).map(|n| (n.focus().to_string(), n)));
                    classes.extend(class.r#in(&rdfs::SUB_CLASS_OF.into()));
                }
            }
        }
        nodes.values().map(Self::load).collect()
    }

    /// Writes the struct to an owned store.
    ///
    /// The values of each property that the shape describes are replaced, also those of
    /// nested structs; other properties of the node stay. A value that is in the graph
    /// already keeps its spelling, so saving an unchanged struct changes nothing. A node
    /// that isn't an instance of the shape's target classes becomes one. A nested node
    /// that is no longer referred to stays in the graph.
    ///
    /// Everything is written in one step. If the node doesn't conform afterwards, or two
    /// structs give one node different values, the graph is as it was before.
    fn save(&self, store: &mut Store<'_>) -> Result<(), SaveError> {
        let mut changes = Changes::default();
        changes.add(self);
        let (inserts, deletes) = changes.against(store.dataset())?;
        let graph = store.graph_mut().map_err(SaveError::Store)?;
        let failed = |message| SaveError::Store(StoreError::Graph(message));
        graph.apply_delta(&inserts, &deletes).map_err(failed)?;
        let Err(error) = Self::load(&store.node(self.id().clone())) else {
            return Ok(());
        };
        let graph = store.graph_mut().map_err(SaveError::Store)?;
        graph.apply_delta(&deletes, &inserts).map_err(failed)?;
        Err(SaveError::Shape(error))
    }
}

/// The constraints on a node that a generated struct checks.
#[derive(Debug, Clone, Copy)]
pub struct Shape {
    /// The shape in the shapes graph, as N-Triples writes it.
    pub node: &'static str,
    /// The IRIs of its target classes.
    pub classes: &'static [&'static str],
    /// The constraints on the node itself.
    pub focus: Values,
    /// The constraints on its properties, one entry for each predicate.
    pub properties: &'static [Property],
    /// The only predicates that a node of a closed shape may have.
    pub closed: Option<&'static [&'static str]>,
}

/// The constraints on the values of one predicate.
#[derive(Debug, Clone, Copy)]
pub struct Property {
    /// The IRI of the predicate.
    pub predicate: &'static str,
    /// The least number of values.
    pub min: u64,
    /// The greatest number of values.
    pub max: Option<u64>,
    /// The constraints on each value.
    pub values: Values,
    /// Terms that have to be among the values.
    pub has: &'static [Constant],
    /// The value of a node without one.
    pub default: Option<Constant>,
}

/// Constraints on a single term.
#[derive(Debug, Clone, Copy)]
pub struct Values {
    /// The allowed kinds of terms.
    pub kinds: Option<&'static [TermKind]>,
    /// The allowed datatypes. The text of the literal has to be valid for its datatype.
    pub datatypes: Option<&'static [&'static str]>,
    /// The term has to be an instance of one class of each group.
    pub classes: &'static [&'static [&'static str]],
    /// The allowed terms.
    pub one_of: Option<&'static [Constant]>,
}

impl Values {
    /// Allows every term.
    pub const ANY: Self = Self {
        kinds: None,
        datatypes: None,
        classes: &[],
        one_of: None,
    };
}

/// A term of the shapes graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Constant {
    /// An IRI.
    Iri(&'static str),
    /// A literal without a language tag: its text and the IRI of its datatype.
    Typed(&'static str, &'static str),
    /// A literal with a language tag: its text, the tag and its base direction.
    Tagged(&'static str, &'static str, Option<BaseDirection>),
}

impl Constant {
    /// The term as a value.
    pub fn term(self) -> Term {
        match self {
            Self::Iri(iri) => NamedNode::new_unchecked(iri).into(),
            Self::Typed(text, datatype) => {
                Literal::new_typed_literal(text, NamedNode::new_unchecked(datatype)).into()
            }
            Self::Tagged(text, tag, None) => {
                Literal::new_language_tagged_literal_unchecked(text, tag).into()
            }
            Self::Tagged(text, tag, Some(direction)) => {
                Literal::new_directional_language_tagged_literal_unchecked(text, tag, direction)
                    .into()
            }
        }
    }
}

impl Shape {
    /// Checks the node, its properties and, for a closed shape, its predicates.
    ///
    /// Nested structs are checked when they are read.
    pub fn check(&self, node: &Node<'_>) -> Result<(), LoadError> {
        let error = |predicate, problem| LoadError::at(node, predicate, problem);
        self.focus.check(node).map_err(|problem| error(None, problem))?;
        if let Some(allowed) = self.closed {
            for (predicate, value) in statements(node) {
                if !allowed.contains(&predicate.as_str()) {
                    return Err(error(Some(predicate.as_str()), Problem::Closed(value)));
                }
            }
        }
        for property in self.properties {
            let error = |problem| error(Some(property.predicate), problem);
            let values = property.values_of(node);
            let found = values.len() as u64;
            if found < property.min || property.max.is_some_and(|max| found > max) {
                return Err(error(property.count(found)));
            }
            for value in &values {
                property.values.check(value).map_err(error)?;
            }
            for constant in property.has {
                let constant = constant.term();
                if values.iter().all(|value| *value.focus() != constant) {
                    return Err(error(Problem::Missing(constant)));
                }
            }
        }
        Ok(())
    }
}

impl Property {
    fn values_of<'g>(&self, node: &Node<'g>) -> Vec<Node<'g>> {
        let mut values: Vec<_> = node.out(&NamedNode::new_unchecked(self.predicate)).collect();
        if let (true, Some(default)) = (values.is_empty(), self.default) {
            values.push(node.dataset().node(default.term()));
        }
        values
    }

    fn count(&self, found: u64) -> Problem {
        Problem::Count {
            min: self.min,
            max: self.max,
            found,
        }
    }
}

impl Values {
    fn check(&self, node: &Node<'_>) -> Result<(), Problem> {
        let term = node.focus();
        if self.kinds.is_some_and(|kinds| !kinds.contains(&TermKind::of(term))) {
            return Err(Problem::Kind(term.clone()));
        }
        if let Some(datatypes) = self.datatypes {
            let fits = |literal: &Literal| {
                datatypes.contains(&literal.datatype().as_str()) && valid_text(literal)
            };
            if !matches!(term, Term::Literal(literal) if fits(literal)) {
                return Err(Problem::Datatype(term.clone()));
            }
        }
        for classes in self.classes {
            if !is_instance(node, classes) {
                return Err(Problem::Class {
                    value: term.clone(),
                    classes,
                });
            }
        }
        if let Some(allowed) = self.one_of {
            if allowed.iter().all(|constant| constant.term() != *term) {
                return Err(Problem::NotListed(term.clone()));
            }
        }
        Ok(())
    }
}

/// Whether the text of a literal is valid for its datatype. The text of a datatype that
/// sparq has no rule for counts as valid.
fn valid_text(literal: &Literal) -> bool {
    let (text, datatype) = (literal.value(), literal.datatype());
    if datatype == xsd::BOOLEAN {
        matches!(text, "true" | "false" | "1" | "0")
    } else if datatype == xsd::DATE_TIME {
        Timeline::parse_datetime(text).is_some()
    } else if datatype == xsd::DATE_TIME_STAMP {
        Timeline::parse_datetime(text).is_some_and(|time| time.tz.is_some())
    } else if datatype == xsd::DATE {
        Timeline::parse_date(text).is_some()
    } else if datatype == xsd::TIME {
        Timeline::parse_datetime(&format!("2000-01-01T{text}")).is_some()
    } else {
        !is_number(datatype) || numeric_literal_valid(text, datatype.as_str())
    }
}

fn is_number(datatype: NamedNodeRef<'_>) -> bool {
    sparq_core::is_integer_datatype(datatype.as_str())
        || [xsd::DECIMAL, xsd::FLOAT, xsd::DOUBLE].contains(&datatype)
}

/// Whether a type of the node, or a superclass of one, is among the classes.
fn is_instance(node: &Node<'_>, classes: &[&str]) -> bool {
    let mut seen = HashSet::new();
    let mut found: Vec<_> = node.out(&rdf::TYPE.into()).collect();
    while let Some(class) = found.pop() {
        if matches!(class.focus(), Term::NamedNode(iri) if classes.contains(&iri.as_str())) {
            return true;
        }
        if seen.insert(class.focus().clone()) {
            found.extend(class.out(&rdfs::SUB_CLASS_OF.into()));
        }
    }
    false
}

/// The predicates and objects of a node.
fn statements(node: &Node<'_>) -> Vec<(NamedNode, Term)> {
    let graph = node.graph;
    let Some(subject) = graph.id_of(node.focus()) else {
        return Vec::new();
    };
    let scan = graph.store().scan(&[Some(subject), None, None]);
    let mut statements = Vec::with_capacity(scan.rows.len());
    for row in scan.rows.iter() {
        let [_, predicate, object] = scan.to_spo(row);
        if let Term::NamedNode(predicate) = graph.dict().term(predicate) {
            statements.push((predicate, graph.dict().term(object)));
        }
    }
    statements
}

fn resource(term: &Term) -> Option<NamedOrBlankNode> {
    match term {
        Term::NamedNode(iri) => Some(iri.clone().into()),
        Term::BlankNode(node) => Some(node.clone().into()),
        _ => None,
    }
}

/// A Rust value that stands for one term.
pub trait Value: Sized {
    /// Whether the exact term matters. Otherwise two literals of a datatype with the same
    /// value, such as `1` and `01`, are the same to [`Model::save`].
    const EXACT: bool = false;

    /// Reads a term whose kind and datatype were checked.
    fn read(node: &Node<'_>) -> Result<Self, Problem>;

    /// Reads a term, or a node with its properties.
    fn load(node: &Node<'_>, property: &Property) -> Result<Self, LoadError> {
        Self::read(node).map_err(|problem| LoadError::at(node, Some(property.predicate), problem))
    }

    /// The term, with the datatype that the shape asks for.
    fn term(&self, datatype: Option<&'static str>) -> Term;

    /// Hands over what else the value stands for.
    fn add_to(&self, _changes: &mut Changes) {}
}

/// The kind of a term isn't the one of the Rust type.
fn unexpected<T>(node: &Node<'_>) -> Result<T, Problem> {
    Err(Problem::Kind(node.focus().clone()))
}

fn literal<'a>(node: &'a Node<'_>) -> Result<&'a Literal, Problem> {
    match node.focus() {
        Term::Literal(literal) => Ok(literal),
        _ => unexpected(node),
    }
}

fn typed(text: String, datatype: Option<&str>, default: NamedNodeRef<'_>) -> Term {
    let datatype = datatype.unwrap_or(default.as_str());
    Literal::new_typed_literal(text, NamedNode::new_unchecked(datatype)).into()
}

macro_rules! integers {
    ($($integer:ty),*) => { $(
        /// An integer datatype. A greater number than the type holds is
        /// [`Problem::OutOfRange`].
        impl Value for $integer {
            fn read(node: &Node<'_>) -> Result<Self, Problem> {
                literal(node)?.value().parse().map_err(|_| Problem::OutOfRange(node.focus().clone()))
            }

            fn term(&self, datatype: Option<&'static str>) -> Term {
                typed(self.to_string(), datatype, xsd::INTEGER)
            }
        }
    )* };
}
integers!(i8, i16, i32, i64, i128, u8, u16, u32, u64);

macro_rules! floats {
    ($($float:ty, $datatype:expr);*) => { $(
        impl Value for $float {
            fn read(node: &Node<'_>) -> Result<Self, Problem> {
                literal(node)?.value().parse().map_err(|_| Problem::Datatype(node.focus().clone()))
            }

            fn term(&self, datatype: Option<&'static str>) -> Term {
                let text = if self.is_infinite() {
                    if *self > 0.0 { "INF".to_owned() } else { "-INF".to_owned() }
                } else {
                    format!("{self:E}")
                };
                typed(text, datatype, $datatype)
            }
        }
    )* };
}
floats!(f32, xsd::FLOAT; f64, xsd::DOUBLE);

impl Value for bool {
    fn read(node: &Node<'_>) -> Result<Self, Problem> {
        Ok(matches!(literal(node)?.value(), "true" | "1"))
    }

    fn term(&self, datatype: Option<&'static str>) -> Term {
        typed(self.to_string(), datatype, xsd::BOOLEAN)
    }
}

impl Value for String {
    fn read(node: &Node<'_>) -> Result<Self, Problem> {
        Ok(literal(node)?.value().to_owned())
    }

    fn term(&self, datatype: Option<&'static str>) -> Term {
        typed(self.clone(), datatype, xsd::STRING)
    }
}

/// `rdf:langString`. A language tag that isn't valid is written as it is, and
/// [`Model::save`] refuses it.
impl Value for LangString {
    fn read(node: &Node<'_>) -> Result<Self, Problem> {
        crate::proposed::codecs::decode_lang_string(literal(node)?)
            .map_err(|_| Problem::Datatype(node.focus().clone()))
    }

    fn term(&self, _: Option<&'static str>) -> Term {
        crate::proposed::codecs::encode_lang_string(&self.value, &self.language)
            // Without its tag the literal has another datatype.
            .unwrap_or_else(|_| Literal::new_simple_literal(&self.value))
            .into()
    }
}

macro_rules! terms {
    ($($term:ty, $pattern:pat => $value:expr);*) => { $(
        impl Value for $term {
            const EXACT: bool = true;

            fn read(node: &Node<'_>) -> Result<Self, Problem> {
                match node.focus().clone() {
                    $pattern => Ok($value),
                    #[allow(unreachable_patterns)]
                    _ => unexpected(node),
                }
            }

            fn term(&self, _: Option<&'static str>) -> Term {
                self.clone().into()
            }
        }
    )* };
}
terms!(
    Term, term => term;
    Literal, Term::Literal(literal) => literal;
    NamedNode, Term::NamedNode(iri) => iri;
    BlankNode, Term::BlankNode(node) => node
);

impl Value for NamedOrBlankNode {
    const EXACT: bool = true;

    fn read(node: &Node<'_>) -> Result<Self, Problem> {
        resource(node.focus()).map_or_else(|| unexpected(node), Ok)
    }

    fn term(&self, _: Option<&'static str>) -> Term {
        self.clone().into()
    }
}

/// A nested struct.
impl<T: Model> Value for T {
    const EXACT: bool = true;

    fn read(node: &Node<'_>) -> Result<Self, Problem> {
        unexpected(node)
    }

    fn load(node: &Node<'_>, _: &Property) -> Result<Self, LoadError> {
        T::load(node)
    }

    fn term(&self, _: Option<&'static str>) -> Term {
        self.id().clone().into()
    }

    fn add_to(&self, changes: &mut Changes) {
        changes.add(self);
    }
}

/// A reference to a node that another struct describes.
///
/// For a class that no shape or several shapes describe, `T` is an empty type that only
/// names the class.
pub struct Ref<T> {
    node: NamedOrBlankNode,
    of: PhantomData<fn() -> T>,
}

impl<T> Ref<T> {
    /// A reference to a node.
    pub fn new(node: impl Into<NamedOrBlankNode>) -> Self {
        Self {
            node: node.into(),
            of: PhantomData,
        }
    }

    /// The node.
    pub fn node(&self) -> &NamedOrBlankNode {
        &self.node
    }
}

impl<T: Model> Ref<T> {
    /// A reference to the node of a struct.
    pub fn to(model: &T) -> Self {
        Self::new(model.id().clone())
    }

    /// Reads the node.
    pub fn load(&self, dataset: Dataset<'_>) -> Result<T, LoadError> {
        T::load(&dataset.node(self.node.clone()))
    }
}

// Not derived: that would ask the same of `T`.
impl<T> Clone for Ref<T> {
    fn clone(&self) -> Self {
        Self::new(self.node.clone())
    }
}

impl<T> PartialEq for Ref<T> {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
    }
}

impl<T> Eq for Ref<T> {}

impl<T> Hash for Ref<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.node.hash(state);
    }
}

impl<T> fmt::Debug for Ref<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Ref").field(&self.node).finish()
    }
}

impl<T> Value for Ref<T> {
    const EXACT: bool = true;

    fn read(node: &Node<'_>) -> Result<Self, Problem> {
        NamedOrBlankNode::read(node).map(Self::new)
    }

    fn term(&self, _: Option<&'static str>) -> Term {
        self.node.clone().into()
    }
}

/// The values of a node, one property after the other.
pub struct Fields<'a, 'g> {
    node: &'a Node<'g>,
    properties: std::slice::Iter<'static, Property>,
}

/// The next property that has a field.
fn next_property(properties: &mut std::slice::Iter<'static, Property>) -> &'static Property {
    properties
        .find(|property| property.max != Some(0))
        .expect("a generated struct has one field for each property that allows a value")
}

impl<'g> Fields<'_, 'g> {
    fn next(&mut self) -> (&'static Property, Vec<Node<'g>>) {
        let property = next_property(&mut self.properties);
        (property, property.values_of(self.node))
    }

    /// The only value of the next property.
    pub fn required<T: Value>(&mut self) -> Result<T, LoadError> {
        let (property, values) = self.next();
        match &values[..] {
            [value] => T::load(value, property),
            _ => Err(self.count(property, &values)),
        }
    }

    /// The only value of the next property, if it has one.
    pub fn optional<T: Value>(&mut self) -> Result<Option<T>, LoadError> {
        let (property, values) = self.next();
        match &values[..] {
            [] => Ok(None),
            [value] => T::load(value, property).map(Some),
            _ => Err(self.count(property, &values)),
        }
    }

    /// The values of the next property.
    pub fn many<T: Value>(&mut self) -> Result<Vec<T>, LoadError> {
        let (property, values) = self.next();
        values.iter().map(|value| T::load(value, property)).collect()
    }

    fn count(&self, property: &Property, values: &[Node<'_>]) -> LoadError {
        let problem = property.count(values.len() as u64);
        LoadError::at(self.node, Some(property.predicate), problem)
    }
}

/// What [`Model::save`] is going to write.
#[derive(Default)]
pub struct Changes {
    values: BTreeMap<(String, &'static str), Written>,
    classes: BTreeMap<(String, &'static str), Term>,
    /// The first property with different values in two structs.
    conflict: Option<(Term, &'static str)>,
}

struct Written {
    subject: Term,
    property: &'static Property,
    exact: bool,
    terms: Vec<Term>,
}

type Triples = Vec<[Term; 3]>;

impl Changes {
    fn add<T: Model>(&mut self, model: &T) {
        let id = model.id();
        let shape = T::SHAPE;
        // The struct has the types of the node in a field.
        let own = |property: &Property| property.predicate == rdf::TYPE.as_str();
        if !shape.properties.iter().any(own) {
            let of = |class: &&'static str| ((id.to_string(), *class), id.clone().into());
            self.classes.extend(shape.classes.iter().map(of));
        }
        model.write_fields(&mut Writer {
            subject: id.clone().into(),
            properties: shape.properties.iter(),
            changes: self,
        });
    }

    fn write(&mut self, written: Written) {
        let predicate = written.property.predicate;
        let set = |terms: &[Term]| terms.iter().map(Term::to_string).collect::<BTreeSet<_>>();
        match self.values.entry((written.subject.to_string(), predicate)) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(written);
            }
            std::collections::btree_map::Entry::Occupied(entry) => {
                if set(&entry.get().terms) != set(&written.terms) {
                    self.conflict.get_or_insert((written.subject, predicate));
                }
            }
        }
    }

    /// The triples to insert and to delete.
    fn against(self, dataset: Dataset<'_>) -> Result<(Triples, Triples), SaveError> {
        if let Some((node, predicate)) = self.conflict {
            let predicate = NamedNode::new_unchecked(predicate);
            return Err(SaveError::Conflict { node, predicate });
        }
        let (mut inserts, mut deletes) = (Vec::new(), Vec::new());
        for Written { subject, property, exact, mut terms } in self.values.into_values() {
            let predicate = NamedNode::new_unchecked(property.predicate);
            let triple = |term| [subject.clone(), predicate.clone().into(), term];
            let all: Vec<_> = dataset.node(subject.clone()).out(&predicate).values().collect();
            let mut old = all.clone();
            if old.is_empty() && property.default.is_some_and(|term| terms == [term.term()]) {
                continue;
            }
            // First the same terms, then others with the same value.
            old.retain(|old| match terms.iter().position(|new| new == old) {
                Some(new) => {
                    terms.swap_remove(new);
                    false
                }
                None => true,
            });
            if !exact {
                old.retain(|old| match terms.iter().position(|new| same_value(new, old)) {
                    Some(new) => {
                        terms.swap_remove(new);
                        false
                    }
                    None => true,
                });
            }
            // A term can be there twice.
            terms.sort_by_cached_key(Term::to_string);
            terms.dedup();
            terms.retain(|term| !all.contains(term));
            inserts.extend(terms.into_iter().map(triple));
            deletes.extend(old.into_iter().map(triple));
        }
        for ((_, class), node) in self.classes {
            if !is_instance(&dataset.node(node.clone()), &[class]) {
                let class = NamedNode::new_unchecked(class);
                inserts.push([node, rdf::TYPE.into(), class.into()]);
            }
        }
        Ok((inserts, deletes))
    }
}

/// Whether two terms are literals of one datatype with the same value.
fn same_value(a: &Term, b: &Term) -> bool {
    let (Term::Literal(a), Term::Literal(b)) = (a, b) else {
        return false;
    };
    fn same<T: std::str::FromStr>(a: &str, b: &str, same: impl Fn(&T, &T) -> bool) -> bool {
        matches!((a.parse(), b.parse()), (Ok(a), Ok(b)) if same(&a, &b))
    }
    let datatype = a.datatype();
    if datatype != b.datatype() || !valid_text(a) || !valid_text(b) {
        return false;
    }
    let (a, b) = (a.value(), b.value());
    if datatype == xsd::BOOLEAN {
        matches!(a, "true" | "1") == matches!(b, "true" | "1")
    } else if datatype == xsd::FLOAT {
        same(a, b, |a: &f32, b| a.to_bits() == b.to_bits())
    } else if datatype == xsd::DOUBLE {
        same(a, b, |a: &f64, b| a.to_bits() == b.to_bits())
    } else {
        sparq_core::is_integer_datatype(datatype.as_str()) && same(a, b, i128::eq)
    }
}

/// Takes the fields of a struct, one property after the other.
pub struct Writer<'c> {
    subject: Term,
    properties: std::slice::Iter<'static, Property>,
    changes: &'c mut Changes,
}

impl Writer<'_> {
    /// Writes the only value of the next property.
    pub fn required<T: Value>(&mut self, value: &T) {
        self.values(std::slice::from_ref(value));
    }

    /// Writes the only value of the next property, or none.
    pub fn optional<T: Value>(&mut self, value: &Option<T>) {
        self.values(value.as_slice());
    }

    /// Writes the values of the next property.
    pub fn many<T: Value>(&mut self, values: &[T]) {
        self.values(values);
    }

    fn values<T: Value>(&mut self, values: &[T]) {
        let property = next_property(&mut self.properties);
        let datatype = property.values.datatypes.and_then(|names| names.first().copied());
        self.changes.write(Written {
            subject: self.subject.clone(),
            property,
            exact: T::EXACT,
            terms: values.iter().map(|value| value.term(datatype)).collect(),
        });
        for value in values {
            value.add_to(self.changes);
        }
    }
}

/// Why a node can't be read into a struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError(Box<(Term, Option<NamedNode>, Problem)>);

impl LoadError {
    fn at(node: &Node<'_>, predicate: Option<&str>, problem: Problem) -> Self {
        let predicate = predicate.map(NamedNode::new_unchecked);
        Self(Box::new((node.focus().clone(), predicate, problem)))
    }

    /// The node that breaks a constraint.
    pub fn node(&self) -> &Term {
        &self.0 .0
    }

    /// The predicate whose values break it, unless the node itself does.
    pub fn predicate(&self) -> Option<&NamedNode> {
        self.0 .1.as_ref()
    }

    /// What is wrong.
    pub fn problem(&self) -> &Problem {
        &self.0 .2
    }
}

/// The constraint that a term breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// There are too few or too many values.
    Count {
        /// The least number of values.
        min: u64,
        /// The greatest number of values.
        max: Option<u64>,
        /// The number of values.
        found: u64,
    },
    /// The term is of another kind.
    Kind(Term),
    /// The term isn't a literal with an allowed datatype and a valid text.
    Datatype(Term),
    /// The term isn't an instance of any of these classes.
    Class {
        /// The term.
        value: Term,
        /// The IRIs of the classes.
        classes: &'static [&'static str],
    },
    /// The term isn't among the allowed ones.
    NotListed(Term),
    /// This term isn't among the values.
    Missing(Term),
    /// The shape is closed and doesn't allow this value's predicate.
    Closed(Term),
    /// The integer is valid, but it doesn't fit into the Rust type.
    OutOfRange(Term),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (node, predicate, problem) = &*self.0;
        write!(f, "{node}")?;
        if let Some(predicate) = predicate {
            write!(f, ", {predicate}")?;
        }
        write!(f, ": {problem}")
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Count { min, max: None, found } => {
                write!(f, "{found} values, expected at least {min}")
            }
            Self::Count { min, max: Some(max), found } if min == max => {
                write!(f, "{found} values, expected {min}")
            }
            Self::Count { min, max: Some(max), found } => {
                write!(f, "{found} values, expected {min} to {max}")
            }
            Self::Kind(term) => write!(f, "{term} is of the wrong kind"),
            Self::Datatype(term) => write!(f, "{term} isn't a valid literal of the datatype"),
            Self::Class { value, classes } => {
                write!(f, "{value} isn't an instance of <{}>", classes.join("> or <"))
            }
            Self::NotListed(term) => write!(f, "{term} isn't an allowed value"),
            Self::Missing(term) => write!(f, "the value {term} is missing"),
            Self::Closed(term) => write!(f, "the shape is closed, but there is the value {term}"),
            Self::OutOfRange(term) => write!(f, "{term} doesn't fit into the Rust type"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Why a struct wasn't written. The graph is unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// The result wouldn't conform to the shape.
    Shape(LoadError),
    /// Two structs have different values for a property of one node.
    Conflict {
        /// The node.
        node: Term,
        /// The predicate.
        predicate: NamedNode,
    },
    /// The store is borrowed, or its graph refused the change.
    Store(StoreError),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shape(error) => error.fmt(f),
            Self::Conflict { node, predicate } => {
                write!(f, "{node}, {predicate}: two structs have different values")
            }
            Self::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Shape(error) => Some(error),
            Self::Conflict { .. } => None,
            Self::Store(error) => Some(error),
        }
    }
}
