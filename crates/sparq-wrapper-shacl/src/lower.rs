//! From shapes to Rust types.

use crate::error::Error;
use crate::schema::{Arity, Class, Field, Property, Schema, Type, Value, Values};
use oxrdf::vocab::rdf;
use oxrdf::Term;
use sparq_core::Graph;
use sparq_shacl::view::GraphView;
use sparq_shacl::{is_well_formed_literal, Component, Path, Shape, ShapesModel, Target};
use sparq_wrapper::TermKind;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const SH: &str = "http://www.w3.org/ns/shacl#";

/// The parameters that the generated types check, and the statements about a shape that
/// don't decide whether a node conforms. `sh:` statements with other predicates are
/// constraints that a type can't check.
const KNOWN: [&str; 28] = [
    "agentInstruction",
    "and",
    "class",
    "closed",
    "codeIdentifier",
    "datatype",
    "deactivated",
    "defaultValue",
    "description",
    "group",
    "hasValue",
    "ignoredProperties",
    "in",
    "maxCount",
    "message",
    "minCount",
    "name",
    "node",
    "nodeKind",
    "order",
    "path",
    "property",
    "severity",
    "targetClass",
    "targetNode",
    "targetObjectsOf",
    "targetSubjectsOf",
    "targetWhere",
];

/// The names that the generated code uses for something else.
const TAKEN: [&str; 4] = ["Option", "Self", "String", "Vec"];

/// SHACL allows this, but a struct is an IRI or a blank node.
const LITERAL: &str = "properties of literals";

/// How to generate the types.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    /// Leaves out the constraints that a type can't check, such as `sh:pattern`, and names
    /// them in its documentation. Otherwise a shape with one is an error.
    pub allow_unchecked: bool,
}

/// Makes the Rust types for the node shapes of a shapes graph.
///
/// A node shape has a type if it has a target class, or an IRI and properties or
/// `sh:closed`.
pub fn schema(shapes: &Graph, options: Options) -> Result<Schema, Error> {
    let model = ShapesModel::parse(shapes);
    let ill_formed = model
        .ill_formed()
        .iter()
        .map(|c| (&c.node, format!("<{}>: {}", c.predicate, c.message)));
    let rejected = model.pre_binding_failures().iter().map(|f| (&f.node, f.message.clone()));
    let errors = ill_formed.chain(rejected).map(|(node, message)| match node {
        Term::BlankNode(_) => ("a blank node".to_owned(), message),
        node => (node.to_string(), message),
    });
    if let Some((node, message)) = errors.min() {
        return Err(Error::IllFormed { node, message });
    }
    if model.is_incomplete() {
        return Err(Error::TooLarge);
    }
    let graph = GraphView::new(shapes);
    Lowering {
        annotated: annotated(&graph),
        graph,
        shapes: &model.shapes,
        options,
        names: HashMap::new(),
        targets: BTreeMap::new(),
        done: HashMap::new(),
        open: HashSet::new(),
        schema: Schema::default(),
    }
    .run()
}

/// The subjects of statements that `sh:deactivated` switches off one by one.
fn annotated(graph: &GraphView<'_>) -> HashSet<Term> {
    let mut subjects = HashSet::new();
    for reifier in graph.subjects_of(&format!("{SH}deactivated")) {
        for statement in graph.objects(&reifier, rdf::REIFIES.as_str()) {
            if let Term::Triple(statement) = statement {
                subjects.insert(statement.subject.into());
            }
        }
    }
    subjects
}

/// Where the properties of a struct come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Source {
    /// A shape that the node conforms to.
    Shape(usize),
    /// The `sh:property` and `sh:closed` statements of a property shape, which are about
    /// its values.
    Own(usize),
}

/// What the constraints of a shape are about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// The node of a struct.
    Node,
    /// The values of a property shape.
    Values,
    /// Each value of a property shape, through `sh:node` or `sh:and`.
    EachValue,
}

/// The constraints of several shapes, all of which have to hold.
#[derive(Default)]
struct Conditions {
    kinds: Option<BTreeSet<u8>>,
    datatypes: Option<BTreeSet<String>>,
    classes: BTreeSet<BTreeSet<String>>,
    one_of: Option<BTreeMap<String, Term>>,
    has: BTreeMap<String, Term>,
    closed: Option<BTreeSet<String>>,
    properties: Vec<usize>,
    structs: BTreeSet<Source>,
    unchecked: BTreeSet<String>,
}

const KINDS: [TermKind; 4] = [
    TermKind::NamedNode,
    TermKind::BlankNode,
    TermKind::Literal,
    TermKind::Triple,
];

/// The positions in [`KINDS`] that a `sh:nodeKind` value allows.
fn kinds_of(iri: &str) -> &'static [u8] {
    match iri.strip_prefix(SH).unwrap_or(iri) {
        "IRI" => &[0],
        "BlankNode" => &[1],
        "Literal" => &[2],
        "TripleTerm" => &[3],
        "BlankNodeOrIRI" => &[0, 1],
        "BlankNodeOrLiteral" => &[1, 2],
        "IRIOrLiteral" => &[0, 2],
        _ => &[],
    }
}

fn kind_of(term: &Term) -> u8 {
    match term {
        Term::NamedNode(_) => 0,
        Term::BlankNode(_) => 1,
        Term::Literal(_) => 2,
        Term::Triple(_) => 3,
    }
}

fn restrict<T: Ord>(set: &mut Option<BTreeSet<T>>, allowed: BTreeSet<T>) {
    match set {
        Some(set) => set.retain(|item| allowed.contains(item)),
        None => *set = Some(allowed),
    }
}

/// The IRIs among the terms.
fn iris<'t>(terms: impl IntoIterator<Item = &'t Term>) -> BTreeSet<String> {
    let iri = |term: &Term| match term {
        Term::NamedNode(iri) => Some(iri.as_str().to_owned()),
        _ => None,
    };
    terms.into_iter().filter_map(iri).collect()
}

/// Whether generated code can compare a term with another graph's.
fn is_constant(term: &Term) -> bool {
    matches!(term, Term::NamedNode(_) | Term::Literal(_))
}

impl Conditions {
    fn one_of(&mut self, predicate: &str, terms: &[Term]) {
        if !terms.iter().all(is_constant) {
            let what = format!("sh:{predicate} with a blank node or a triple term");
            self.unchecked.insert(what);
            return;
        }
        let terms: BTreeMap<_, _> = terms.iter().map(|t| (t.to_string(), t.clone())).collect();
        match &mut self.one_of {
            Some(allowed) => allowed.retain(|term, _| terms.contains_key(term)),
            None => self.one_of = Some(terms),
        }
    }

    /// Whether the term has an allowed kind and datatype.
    fn fits(&self, term: &Term) -> bool {
        self.kinds.as_ref().is_none_or(|kinds| kinds.contains(&kind_of(term)))
            && self.datatypes.as_ref().is_none_or(|datatypes| {
                matches!(term, Term::Literal(literal)
                    if datatypes.contains(literal.datatype().as_str())
                        && is_well_formed_literal(literal))
            })
    }

    /// The constraints on the term, or the ones that exclude each other.
    fn values(&mut self) -> Result<Values, &'static str> {
        let instance = !self.classes.is_empty();
        if instance && self.datatypes.is_some() {
            return Err("a literal is no instance of a class");
        }
        let allowed: &[u8] = match (instance, &self.datatypes) {
            (true, _) => &[0, 1],
            (_, Some(_)) => &[2],
            _ => &[0, 1, 2, 3],
        };
        if let Some(kinds) = &mut self.kinds {
            kinds.retain(|kind| allowed.contains(kind));
            if kinds.is_empty() {
                return Err("sh:nodeKind excludes the other constraints");
            }
        }
        if self.datatypes.as_ref().is_some_and(BTreeSet::is_empty) {
            return Err("the datatypes exclude each other");
        }
        if let Some(mut terms) = self.one_of.take() {
            terms.retain(|_, term| self.fits(term) && allowed.contains(&kind_of(term)));
            if terms.is_empty() {
                return Err("no term of sh:in or sh:hasValue conforms to the other constraints");
            }
            self.infer(terms.values());
            self.one_of = Some(terms);
        }
        let listed = |name| self.one_of.as_ref().is_none_or(|terms| terms.contains_key(name));
        let excluded = |(name, term)| !listed(name) || !self.fits(term);
        if self.has.iter().any(excluded) {
            return Err("the term of sh:hasValue doesn't conform to the other constraints");
        }
        let kinds = |kinds: &BTreeSet<u8>| kinds.iter().map(|&k| KINDS[usize::from(k)]).collect();
        Ok(Values {
            kinds: self.kinds.as_ref().map(kinds),
            datatypes: self.datatypes.as_ref().map(|set| set.iter().cloned().collect()),
            classes: self.classes.iter().map(|set| set.iter().cloned().collect()).collect(),
            one_of: self.one_of.as_ref().map(|terms| terms.values().cloned().collect()),
        })
    }

    /// Whether the constraints allow literals only.
    fn is_literal(&self) -> bool {
        self.datatypes.is_some()
            || self.kinds.as_ref().is_some_and(|kinds| kinds.iter().all(|&kind| kind == 2))
    }

    /// Terms of one kind or datatype say as much as `sh:nodeKind` or `sh:datatype`.
    fn infer<'t>(&mut self, terms: impl Iterator<Item = &'t Term>) {
        let (mut kinds, mut datatypes) = (BTreeSet::new(), BTreeSet::new());
        for term in terms {
            kinds.insert(kind_of(term));
            if let Term::Literal(literal) = term {
                let valid = is_well_formed_literal(literal);
                datatypes.insert(valid.then(|| literal.datatype().as_str().to_owned()));
            }
        }
        if kinds.len() == 1 && datatypes.len() <= 1 {
            match datatypes.pop_first() {
                Some(datatype) => {
                    let datatype = datatype.map(|datatype| BTreeSet::from([datatype]));
                    self.datatypes = self.datatypes.take().or(datatype);
                }
                None => self.kinds = Some(kinds),
            }
        }
    }
}

/// A type while it is being made.
struct Lowering<'a> {
    graph: GraphView<'a>,
    shapes: &'a [Shape],
    options: Options,
    annotated: HashSet<Term>,
    /// The names of the structs that aren't made for a field.
    names: HashMap<usize, String>,
    /// The names of the structs for each target class.
    targets: BTreeMap<String, Vec<String>>,
    /// The structs so far, and those not finished.
    done: HashMap<BTreeSet<Source>, String>,
    open: HashSet<BTreeSet<Source>>,
    schema: Schema,
}

impl Lowering<'_> {
    fn run(mut self) -> Result<Schema, Error> {
        let mut roots = BTreeMap::new();
        for (id, shape) in self.shapes.iter().enumerate() {
            let classes = target_classes(shape);
            if shape.path.is_some() || shape.deactivated {
                continue;
            }
            let named = matches!(shape.node, Term::NamedNode(_)) && self.has_properties(id)?;
            if named || !classes.is_empty() {
                let name = match (self.type_name(&shape.node, true), classes.first()) {
                    (Err(_), Some(class)) if classes.len() == 1 => {
                        self.type_name(&class_node(class), true)
                    }
                    (name, _) => name,
                }?;
                for class in classes {
                    self.targets.entry(class).or_default().push(name.clone());
                }
                self.names.insert(id, name.clone());
                if let Some(first) = roots.insert(name.clone(), id) {
                    return Err(same_name(name, &self.shapes[first].node, &shape.node));
                }
            }
        }
        if roots.is_empty() {
            return Err(Error::NoShape);
        }
        for id in roots.into_values() {
            let shape = &self.shapes[id];
            let place = match target_classes(shape).first() {
                Some(class) => format!("a shape for <{class}>"),
                None => String::new(),
            };
            self.struct_of(BTreeSet::from([Source::Shape(id)]), "", place)?;
        }
        self.schema.types.sort_by(|a, b| a.name.cmp(&b.name));
        self.schema.classes.sort_by(|a, b| a.name.cmp(&b.name));
        let types = self.schema.types.iter().map(|t| (&t.name, t.shape.clone()));
        let classes = self.schema.classes.iter().map(|c| (&c.name, format!("<{}>", c.iri)));
        let mut names = BTreeMap::new();
        for (name, second) in types.chain(classes) {
            if let Some(first) = names.insert(name, second.clone()) {
                let name = name.clone();
                return Err(Error::SameName {
                    name,
                    first,
                    second,
                });
            }
        }
        Ok(self.schema)
    }

    /// Whether the shape says something about properties of the node.
    fn has_properties(&self, shape: usize) -> Result<bool, Error> {
        let (mut open, mut seen) = (vec![shape], HashSet::new());
        while let Some(id) = open.pop() {
            let shape = &self.shapes[id];
            if shape.deactivated || !seen.insert(id) {
                continue;
            }
            if shape.path.is_some() {
                return Ok(true);
            }
            for component in &shape.components {
                match component {
                    Component::Property(_) | Component::Closed { .. } => return Ok(true),
                    Component::Node(other) => open.push(*other),
                    Component::And(others) => open.extend(others),
                    _ => {}
                }
            }
        }
        Ok(false)
    }

    /// The name of the struct for these shapes, which is made if it is new. `name` and
    /// `place` are the name and the description of one whose shapes have no IRI.
    fn struct_of(
        &mut self,
        sources: BTreeSet<Source>,
        name: &str,
        place: String,
    ) -> Result<String, Error> {
        if let Some(name) = self.done.get(&sources) {
            return Ok(name.clone());
        }
        let iri = |source: &Source| match source {
            Source::Shape(id) | Source::Own(id) => match &self.shapes[*id].node {
                Term::NamedNode(iri) => Some(iri.to_string()),
                _ => None,
            },
        };
        let shape = match sources.iter().map(iri).collect::<Option<BTreeSet<_>>>() {
            Some(iris) => iris.into_iter().collect::<Vec<_>>().join(", "),
            None => place,
        };
        if !self.open.insert(sources.clone()) {
            return Err(Error::Recursive { shape });
        }
        let name = match (sources.first(), sources.len()) {
            (Some(Source::Shape(id)), 1) if self.names.contains_key(id) => self.names[id].clone(),
            _ => name.to_owned(),
        };
        let ty = self.lower_struct(&sources, name.clone(), shape)?;
        self.schema.types.push(ty);
        self.open.remove(&sources);
        self.done.insert(sources, name.clone());
        Ok(name)
    }

    fn lower_struct(
        &mut self,
        sources: &BTreeSet<Source>,
        name: String,
        shape: String,
    ) -> Result<Type, Error> {
        let mut node = Conditions::default();
        let mut classes = BTreeSet::new();
        for &source in sources {
            match source {
                Source::Own(id) => self.own_properties(id, &mut node),
                Source::Shape(id) if self.shapes[id].path.is_some() => node.properties.push(id),
                Source::Shape(id) => {
                    classes.extend(target_classes(&self.shapes[id]));
                    self.collect(id, Role::Node, &mut node, &mut Vec::new(), &shape)?;
                }
            }
        }
        let contradiction = |predicate: Option<&str>, reason: &str| Error::Contradiction {
            shape: shape.clone(),
            predicate: predicate.map(|iri| format!("<{iri}>")),
            reason: reason.to_owned(),
        };

        let mut groups = BTreeMap::<String, BTreeSet<usize>>::new();
        for &id in &node.properties {
            match &self.shapes[id].path {
                _ if self.shapes[id].deactivated => {}
                Some(Path::Predicate(iri)) => drop(groups.entry(iri.clone()).or_default().insert(id)),
                Some(path) => drop(node.unchecked.insert(format!("the path {}", path.to_turtle()))),
                None => {}
            }
        }
        let typed = rdf::TYPE.as_str();
        if let Some(allowed) = &node.closed {
            if !classes.is_empty() && !allowed.contains(typed) {
                let reason = "it has a target class, but it is closed and doesn't allow rdf:type";
                return Err(contradiction(None, reason));
            }
        }
        let mut properties = Vec::new();
        for (predicate, group) in groups {
            let allowed = node.closed.as_ref().is_none_or(|allowed| allowed.contains(&predicate));
            let error = |reason: &str| contradiction(Some(&predicate), reason);
            let parent = (&*name, &*shape);
            properties.push(self.lower_property(parent, &predicate, &group, allowed, &error)?);
        }
        let fields = properties.iter().filter_map(|p| Some((&p.field.as_ref()?.name, p)));
        let mut names = BTreeMap::new();
        for (field, property) in fields {
            if let Some(first) = names.insert(field, &property.predicate) {
                return Err(Error::SameName {
                    name: format!("{name}::{field}"),
                    first: format!("<{first}>"),
                    second: format!("<{}>", property.predicate),
                });
            }
        }
        let focus = node.values().map_err(|reason| contradiction(None, reason))?;
        if node.is_literal() {
            return Err(Error::Unsupported {
                shape,
                predicate: None,
                constraint: LITERAL.to_owned(),
            });
        }
        Ok(Type {
            unchecked: self.unchecked(node.unchecked, &shape, None)?,
            name,
            shape,
            classes: classes.into_iter().collect(),
            focus,
            properties,
            closed: node.closed.map(|set| set.into_iter().collect()),
        })
    }

    fn unchecked(
        &self,
        constraints: BTreeSet<String>,
        shape: &str,
        predicate: Option<&str>,
    ) -> Result<Vec<String>, Error> {
        match constraints.first() {
            Some(constraint) if !self.options.allow_unchecked => Err(Error::Unsupported {
                shape: shape.to_owned(),
                predicate: predicate.map(|iri| format!("<{iri}>")),
                constraint: constraint.clone(),
            }),
            _ => Ok(constraints.into_iter().collect()),
        }
    }

    /// Puts the property shapes with one predicate together. A closed shape may not allow it.
    fn lower_property(
        &mut self,
        parent: (&str, &str),
        predicate: &str,
        group: &BTreeSet<usize>,
        allowed: bool,
        error: &dyn Fn(&str) -> Error,
    ) -> Result<Property, Error> {
        let mut all = Conditions::default();
        let (mut min, mut max) = (0, None::<u64>);
        let mut defaults = BTreeMap::new();
        for &id in group {
            for component in &self.shapes[id].components {
                match component {
                    Component::MinCount(n) => min = min.max(*n),
                    Component::MaxCount(n) => max = Some(max.map_or(*n, |max| max.min(*n))),
                    _ => {}
                }
            }
            let default = self.graph.objects(&self.shapes[id].node, &format!("{SH}defaultValue"));
            defaults.insert(default.iter().map(Term::to_string).collect::<Vec<_>>(), default);
            self.collect(id, Role::Values, &mut all, &mut Vec::new(), parent.1)?;
        }
        // The default of one shape isn't a value for another one.
        let default = match defaults.into_values().collect::<Vec<_>>().as_slice() {
            [default] if default.is_empty() => None,
            [default] if default.len() == 1 && is_constant(&default[0]) => Some(default[0].clone()),
            _ => {
                all.unchecked.insert("sh:defaultValue".to_owned());
                None
            }
        };
        // A default isn't a statement, so a closed shape has it.
        if !allowed && default.is_none() {
            if min > 0 || !all.has.is_empty() {
                return Err(error("the shape is closed and doesn't allow the predicate"));
            }
            max = Some(0);
        }
        if max.is_some_and(|max| min > max) {
            return Err(error("sh:minCount is greater than sh:maxCount"));
        }
        let none = max == Some(0);
        let values = if none {
            Values::default()
        } else {
            all.values().map_err(error)?
        };
        let count = |n: usize| n as u64;
        if max.is_some_and(|max| count(all.has.len()) > max) {
            return Err(error("there are more terms with sh:hasValue than sh:maxCount allows"));
        }
        if !none && values.one_of.as_ref().is_some_and(|terms| count(terms.len()) < min) {
            return Err(error("sh:in has fewer terms than sh:minCount asks for"));
        }
        let field = if none {
            None
        } else {
            let name = self.field_name(predicate, group)?;
            let arity = match (min, max) {
                (0, Some(1)) => Arity::Optional,
                (_, Some(1)) => Arity::Required,
                _ => Arity::Many,
            };
            let value = if all.structs.is_empty() {
                self.value_type(&values)?
            } else if all.is_literal() {
                return Err(Error::Unsupported {
                    shape: parent.1.to_owned(),
                    predicate: Some(format!("<{predicate}>")),
                    constraint: LITERAL.to_owned(),
                });
            } else {
                let inner = format!("{}{}", parent.0, camel_case(&name));
                let place = format!("the values of <{predicate}> in {}", parent.1);
                Value::Nested(self.struct_of(all.structs.clone(), &inner, place)?)
            };
            Some(Field { name, arity, value })
        };
        Ok(Property {
            predicate: predicate.to_owned(),
            min,
            max,
            values,
            has: all.has.into_values().collect(),
            default,
            field,
            unchecked: self.unchecked(all.unchecked, parent.1, Some(predicate))?,
        })
    }

    fn value_type(&mut self, values: &Values) -> Result<Value, Error> {
        if !values.classes.is_empty() {
            return self.reference(&values.classes);
        }
        if let Some(datatypes) = &values.datatypes {
            return Ok(match &datatypes[..] {
                [datatype] => scalar(datatype),
                _ => Value::Term("Literal"),
            });
        }
        Ok(Value::Term(match values.kinds.as_deref() {
            Some([TermKind::NamedNode]) => "NamedNode",
            Some([TermKind::BlankNode]) => "BlankNode",
            Some([TermKind::Literal]) => "Literal",
            Some([TermKind::NamedNode, TermKind::BlankNode]) => "NamedOrBlankNode",
            _ => "Term",
        }))
    }

    /// A reference to the struct of the first class that has one, or to the first class.
    fn reference(&mut self, classes: &[Vec<String>]) -> Result<Value, Error> {
        let single: Vec<_> = classes.iter().filter(|c| c.len() == 1).map(|c| &c[0]).collect();
        for class in &single {
            if let Some([name]) = self.targets.get(*class).map(Vec::as_slice) {
                return Ok(Value::Ref(name.clone()));
            }
        }
        let Some(&class) = single.first() else {
            return Ok(Value::Term("NamedOrBlankNode"));
        };
        let name = self.type_name(&class_node(class), false)?;
        if self.schema.classes.iter().all(|known| known.iri != *class) {
            self.schema.classes.push(Class {
                name: name.clone(),
                iri: class.clone(),
            });
        }
        Ok(Value::Ref(name))
    }

    /// Adds the constraints of a shape. `place` describes the struct they are for.
    fn collect(
        &self,
        id: usize,
        role: Role,
        into: &mut Conditions,
        open: &mut Vec<usize>,
        place: &str,
    ) -> Result<(), Error> {
        let shape = &self.shapes[id];
        if shape.deactivated {
            return Ok(());
        }
        if open.contains(&id) {
            let shape = place.to_owned();
            return Err(Error::Recursive { shape });
        }
        open.push(id);
        let mut other = false;
        for component in &shape.components {
            match component {
                // For a node this says nothing new: its struct is the one being made.
                Component::Property(_) | Component::Closed { .. } => {
                    into.structs.insert(Source::Own(id));
                }
                Component::Node(shape) => self.conforms_to(*shape, role, into, open, place)?,
                Component::And(shapes) => {
                    for shape in shapes {
                        self.conforms_to(*shape, role, into, open, place)?;
                    }
                }
                Component::MinCount(_) | Component::MaxCount(_) => {}
                Component::Class(class) => drop(into.classes.insert(iris([class]))),
                Component::ClassIn(classes) => drop(into.classes.insert(iris(classes))),
                Component::Datatype(iris) => {
                    restrict(&mut into.datatypes, iris.iter().cloned().collect());
                }
                Component::NodeKind(iris) => {
                    let kinds = iris.iter().flat_map(|iri| kinds_of(iri)).copied().collect();
                    restrict(&mut into.kinds, kinds);
                }
                Component::In(terms) => into.one_of("in", terms),
                Component::HasValue(term) if role == Role::Values && is_constant(term) => {
                    into.has.insert(term.to_string(), term.clone());
                }
                Component::HasValue(term) => into.one_of("hasValue", std::slice::from_ref(term)),
                _ => other = true,
            }
        }
        if role != Role::Values {
            self.own_properties(id, into);
        }
        let known = into.unchecked.len();
        for (predicate, value) in self.graph.predicate_objects(&shape.node) {
            let Term::NamedNode(predicate) = predicate else {
                continue;
            };
            let Some(name) = predicate.as_str().strip_prefix(SH) else {
                continue;
            };
            if !KNOWN.contains(&name) {
                into.unchecked.insert(format!("sh:{name}"));
            } else if name == "deactivated" && !matches!(value, Term::Literal(_)) {
                into.unchecked.insert("sh:deactivated with an expression".to_owned());
            }
        }
        if self.annotated.contains(&shape.node) {
            into.unchecked.insert("sh:deactivated on a single constraint".to_owned());
        }
        if other && into.unchecked.len() == known {
            into.unchecked.insert("a constraint component of the shapes graph".to_owned());
        }
        open.pop();
        Ok(())
    }

    /// Adds `sh:node` or a member of `sh:and`.
    fn conforms_to(
        &self,
        id: usize,
        role: Role,
        into: &mut Conditions,
        open: &mut Vec<usize>,
        place: &str,
    ) -> Result<(), Error> {
        let shape = &self.shapes[id];
        if shape.deactivated {
            Ok(())
        } else if role == Role::Node && shape.path.is_some() {
            into.properties.push(id);
            Ok(())
        } else if role != Role::Node && self.has_properties(id)? {
            into.structs.insert(Source::Shape(id));
            Ok(())
        } else {
            let role = if role == Role::Node { role } else { Role::EachValue };
            self.collect(id, role, into, open, place)
        }
    }

    /// Adds the `sh:property` and `sh:closed` statements of a shape.
    fn own_properties(&self, id: usize, into: &mut Conditions) {
        let shape = &self.shapes[id];
        for component in &shape.components {
            match component {
                Component::Property(property) => into.properties.push(*property),
                Component::Closed { by_types: true, .. } => {
                    into.unchecked.insert("sh:closed sh:ByTypes".to_owned());
                }
                Component::Closed { ignored, .. } => {
                    let own = shape.property_children.iter().filter_map(|&child| {
                        match &self.shapes[child].path {
                            Some(Path::Predicate(iri)) => Some(iri.clone()),
                            _ => None,
                        }
                    });
                    restrict(&mut into.closed, iris(ignored).into_iter().chain(own).collect());
                }
                _ => {}
            }
        }
    }

    fn code_identifier(&self, node: &Term) -> Option<String> {
        self.graph.str_object(node, &format!("{SH}codeIdentifier"))
    }

    fn type_name(&self, node: &Term, is_shape: bool) -> Result<String, Error> {
        let name = self.code_identifier(node).or_else(|| {
            let name = local_name(node)?;
            let short = name.strip_suffix("Shape").filter(|_| is_shape);
            Some(short.filter(|short| !short.is_empty()).unwrap_or(name).to_owned())
        });
        name.map(|name| camel_case(&name))
            .filter(|name| is_identifier(name) && !TAKEN.contains(&name.as_str()))
            .ok_or_else(|| Error::NoName {
                node: node.to_string(),
            })
    }

    fn field_name(&self, predicate: &str, shapes: &BTreeSet<usize>) -> Result<String, Error> {
        let names = shapes.iter().filter_map(|&id| self.code_identifier(&self.shapes[id].node));
        let node = class_node(predicate);
        let name = names.min().or_else(|| local_name(&node).map(str::to_owned));
        let mut name = name.map(|name| snake_case(&name)).unwrap_or_default();
        if !is_identifier(&name) {
            let node = node.to_string();
            return Err(Error::NoName { node });
        }
        if name == "id" || KEYWORDS.contains(&name.as_str()) {
            name.push('_');
        }
        Ok(name)
    }
}

fn same_name(name: String, first: &Term, second: &Term) -> Error {
    let mut nodes = [first.to_string(), second.to_string()];
    nodes.sort();
    let [first, second] = nodes;
    Error::SameName {
        name,
        first,
        second,
    }
}

fn class_node(iri: &str) -> Term {
    oxrdf::NamedNode::new_unchecked(iri).into()
}

fn target_classes(shape: &Shape) -> BTreeSet<String> {
    iris(shape.targets.iter().filter_map(|target| match target {
        Target::Class(class) | Target::ImplicitClass(class) => Some(class),
        _ => None,
    }))
}

/// The Rust type for the values of a datatype. A datatype without one is a literal.
fn scalar(datatype: &str) -> Value {
    if datatype == rdf::LANG_STRING.as_str() {
        return Value::Term("LangString");
    }
    let Some(name) = datatype.strip_prefix("http://www.w3.org/2001/XMLSchema#") else {
        return Value::Term("Literal");
    };
    Value::Scalar(match name {
        "string" => "String",
        "boolean" => "bool",
        "integer" | "nonNegativeInteger" | "positiveInteger" | "nonPositiveInteger"
        | "negativeInteger" => "i128",
        "long" => "i64",
        "int" => "i32",
        "short" => "i16",
        "byte" => "i8",
        "unsignedLong" => "u64",
        "unsignedInt" => "u32",
        "unsignedShort" => "u16",
        "unsignedByte" => "u8",
        "float" => "f32",
        "double" => "f64",
        _ => return Value::Term("Literal"),
    })
}

/// The part of an IRI after the last `#`, `/` or `:`.
fn local_name(node: &Term) -> Option<&str> {
    match node {
        Term::NamedNode(iri) => iri.as_str().rsplit(['#', '/', ':']).next(),
        _ => None,
    }
}

/// Splits a name at characters that aren't letters or digits, and before a capital letter
/// that starts a word: `homeURLPath` is `home`, `URL` and `Path`.
fn words(name: &str) -> Vec<String> {
    let chars: Vec<_> = name.chars().collect();
    let mut words = vec![String::new()];
    for (i, &c) in chars.iter().enumerate() {
        let next_is_small = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
        let after_small = i > 0 && !chars[i - 1].is_ascii_uppercase();
        if !c.is_ascii_alphanumeric() || c.is_ascii_uppercase() && (after_small || next_is_small) {
            words.push(String::new());
        }
        if c.is_ascii_alphanumeric() {
            words.last_mut().expect("there is a word").push(c);
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

fn snake_case(name: &str) -> String {
    words(name).join("_").to_ascii_lowercase()
}

fn camel_case(name: &str) -> String {
    let word = |word: String| {
        let (first, rest) = word.split_at(1);
        first.to_ascii_uppercase() + &rest.to_ascii_lowercase()
    };
    words(name).into_iter().map(word).collect()
}

/// Whether a name of letters, digits and `_` is an identifier.
fn is_identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic())
}

/// The keywords of Rust 2024 that consist of small letters.
const KEYWORDS: [&str; 51] = [
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl",
    "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
    "return", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof",
    "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

#[cfg(test)]
mod tests {
    use super::{camel_case, snake_case, KEYWORDS, KNOWN};

    #[test]
    fn names_have_the_case_of_rust() {
        for (name, camel, snake) in [
            ("givenName", "GivenName", "given_name"),
            ("homeURLPath", "HomeUrlPath", "home_url_path"),
            ("HTML", "Html", "html"),
            ("address2", "Address2", "address2"),
            ("postal-code", "PostalCode", "postal_code"),
            ("_a__B", "AB", "a_b"),
            ("aé", "A", "a"),
            ("X509Key", "X509Key", "x509_key"),
            ("", "", ""),
        ] {
            assert_eq!(camel_case(name), camel, "{name}");
            assert_eq!(snake_case(name), snake, "{name}");
        }
        assert!(KEYWORDS.is_sorted() && KNOWN.is_sorted());
    }
}
