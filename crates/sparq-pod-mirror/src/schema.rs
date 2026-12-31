//! Statements about classes and properties, and queries that take them into account.

use oxrdf::vocab::{rdf, rdfs};
use oxrdf::{NamedNode, NamedNodeRef, Term, Variable};
use spargebra::algebra::{
    AggregateExpression as A, Expression as E, Function, GraphPattern as G, OrderExpression as O,
    PropertyPathExpression as P,
};
use spargebra::term::{GroundTerm, NamedNodePattern as N, TermPattern as T, TriplePattern};
use spargebra::Query;
use sparq_core::Graph;
use sparq_engine::PreparedQuery;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A statement about a class or a property, such as that each student is a person.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Axiom {
    pub subject: NamedNode,
    pub predicate: NamedNode,
    pub object: NamedNode,
    /// The resource or vocabulary that says it.
    pub source: NamedNode,
}

/// A query with the statements that it takes into account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewritten {
    /// Its solutions over the data are those of the original query over the data with all that
    /// follows from it.
    pub query: String,
    /// The statements that can add a solution.
    pub axioms: Vec<Axiom>,
}

/// What the reader believes about classes and properties.
///
/// These statements count, if both of their ends are IRIs: `rdfs:subClassOf`,
/// `rdfs:subPropertyOf`, `rdfs:domain`, `rdfs:range`, `owl:equivalentClass`,
/// `owl:equivalentProperty`, `owl:inverseOf`, and the types `owl:SymmetricProperty` and
/// `owl:TransitiveProperty`. All others are ignored, and so are those about the terms of RDF, RDFS
/// and OWL themselves.
///
/// **Who may say what.** If anyone could say that everybody with a name is a customer, this would
/// change what the data of all others means. So a statement counts only if it comes from where the
/// term is defined that it says something about. "A student is a person" is about students, and
/// "`p` is the inverse of `q`" has two halves, one about `p` and one about `q`.
/// [`trust`](Self::trust) makes an exception for what the reader has chosen.
#[derive(Debug, Clone, Default)]
pub struct Schema {
    /// What a class includes directly.
    classes: BTreeMap<NamedNode, BTreeMap<Concept, Axiom>>,
    /// What a property includes directly, for both directions of it.
    roles: BTreeMap<Role, BTreeMap<Role, Axiom>>,
    transitive: BTreeMap<NamedNode, Axiom>,
}

/// A property in one of its directions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Role {
    name: NamedNode,
    inverse: bool,
}

impl Role {
    fn turned(&self) -> Role {
        Role {
            name: self.name.clone(),
            inverse: !self.inverse,
        }
    }
}

/// Something with an IRI that the data can have or not.
trait Named: Ord + Clone {
    fn name(&self) -> &NamedNode;
}

impl Named for Role {
    fn name(&self) -> &NamedNode {
        &self.name
    }
}

impl Named for Concept {
    fn name(&self) -> &NamedNode {
        match self {
            Concept::Class(name) | Concept::With(Role { name, .. }) => name,
        }
    }
}

/// Things of one kind.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Concept {
    Class(NamedNode),
    /// Those that have this property.
    With(Role),
}

const RESERVED: [&str; 4] = [
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
    "http://www.w3.org/2000/01/rdf-schema#",
    "http://www.w3.org/2002/07/owl#",
    "http://www.w3.org/2001/XMLSchema#",
];

fn reserved(name: &NamedNode) -> bool {
    RESERVED.iter().any(|ns| name.as_str().starts_with(ns))
}

impl Schema {
    /// Takes all statements of `graph`, for example a mapping that the reader has written or
    /// chosen. `source` is what [`Axiom::source`] says later.
    pub fn trust(&mut self, source: &NamedNode, graph: &Graph) {
        self.read(source, graph, |_| true);
    }

    /// Takes the statements of `graph` about terms whose IRIs start with `namespace`. The graph
    /// has to be what the namespace leads to on the web, such as the document behind
    /// `http://xmlns.com/foaf/0.1/`.
    pub fn vocabulary(&mut self, namespace: &NamedNode, graph: &Graph) {
        self.read(namespace, graph, |term| {
            term.as_str().starts_with(namespace.as_str())
        });
    }

    /// Takes the statements of a resource about itself and its parts, such as
    /// `https://alice.example/terms#Friend` in `https://alice.example/terms`.
    pub fn resource(&mut self, name: &NamedNode, graph: &Graph) {
        let document = |iri: &str| iri.split('#').next().unwrap_or_default().to_owned();
        let own = document(name.as_str());
        self.read(name, graph, |term| document(term.as_str()) == own);
    }

    fn read(&mut self, source: &NamedNode, graph: &Graph, defines: impl Fn(&NamedNode) -> bool) {
        let owl = |name: &str| NamedNode::new_unchecked(format!("{}{name}", RESERVED[2]));
        let role = |name: &NamedNode, inverse| Role {
            name: name.clone(),
            inverse,
        };
        let [same_class, same_property, inverse_of, symmetric, transitive] = [
            "equivalentClass",
            "equivalentProperty",
            "inverseOf",
            "SymmetricProperty",
            "TransitiveProperty",
        ]
        .map(owl);
        let named = |name: NamedNodeRef| name.into_owned();
        let predicates = [
            named(rdf::TYPE),
            named(rdfs::SUB_CLASS_OF),
            named(rdfs::SUB_PROPERTY_OF),
            named(rdfs::DOMAIN),
            named(rdfs::RANGE),
            same_class.clone(),
            same_property.clone(),
            inverse_of.clone(),
        ];
        let mut predicates: BTreeMap<_, _> = predicates
            .into_iter()
            .filter_map(|p| Some((graph.id_of(&p.clone().into())?, p)))
            .collect();
        let has = |name: &NamedNode| graph.id_of(&name.clone().into()).is_some();
        if !has(&symmetric) && !has(&transitive) {
            predicates.retain(|_, p| p.as_ref() != rdf::TYPE);
        }
        // So it is for most resources.
        if predicates.is_empty() {
            return;
        }
        for [s, p, o] in graph.iter_ids() {
            let Some(predicate) = predicates.get(&p) else {
                continue;
            };
            let ends = (graph.dict().term(s), graph.dict().term(o));
            let (Term::NamedNode(subject), Term::NamedNode(object)) = ends else {
                continue;
            };
            let (a, b) = (subject.clone(), object.clone());
            let axiom = Axiom {
                subject,
                predicate: predicate.clone(),
                object,
                source: source.clone(),
            };
            let is_type = predicate.as_ref() == rdf::TYPE;
            if reserved(&a) || (reserved(&b) && !is_type) {
                continue;
            }
            let (from_a, from_b) = (defines(&a), defines(&b));
            if is_type {
                if from_a && b == symmetric {
                    self.add_role(role(&a, false), role(&a, true), &axiom);
                } else if from_a && b == transitive {
                    self.transitive.entry(a).or_insert(axiom);
                }
            } else if predicate.as_ref() == rdfs::DOMAIN || predicate.as_ref() == rdfs::RANGE {
                if from_a {
                    let with = role(&a, predicate.as_ref() == rdfs::RANGE);
                    self.add_concept(Concept::With(with), b, &axiom);
                }
            } else if predicate.as_ref() == rdfs::SUB_CLASS_OF || *predicate == same_class {
                if from_a {
                    self.add_concept(Concept::Class(a.clone()), b.clone(), &axiom);
                }
                if from_b && *predicate == same_class {
                    self.add_concept(Concept::Class(b), a, &axiom);
                }
            } else {
                let turned = *predicate == inverse_of;
                if from_a {
                    self.add_role(role(&a, false), role(&b, turned), &axiom);
                }
                if from_b && predicate.as_ref() != rdfs::SUB_PROPERTY_OF {
                    self.add_role(role(&b, false), role(&a, turned), &axiom);
                }
            }
        }
    }

    fn add_concept(&mut self, narrow: Concept, wide: NamedNode, axiom: &Axiom) {
        let known = self.classes.entry(wide).or_default();
        known.entry(narrow).or_insert_with(|| axiom.clone());
    }

    fn add_role(&mut self, narrow: Role, wide: Role, axiom: &Axiom) {
        for (narrow, wide) in [(narrow.turned(), wide.turned()), (narrow, wide)] {
            let known = self.roles.entry(wide).or_default();
            known.entry(narrow).or_insert_with(|| axiom.clone());
        }
    }

    /// Both schemas together.
    pub fn extend(&mut self, other: &Schema) {
        for (wide, narrow) in &other.classes {
            for (narrow, axiom) in narrow {
                self.add_concept(narrow.clone(), wide.clone(), axiom);
            }
        }
        for (wide, narrow) in &other.roles {
            for (narrow, axiom) in narrow {
                self.add_role(narrow.clone(), wide.clone(), axiom);
            }
        }
        for (name, axiom) in &other.transitive {
            let known = self.transitive.entry(name.clone());
            known.or_insert_with(|| axiom.clone());
        }
    }

    /// The classes, and then the properties, that include others.
    pub fn names(&self) -> (BTreeSet<&NamedNode>, BTreeSet<&NamedNode>) {
        let roles = self.roles.keys().map(|role| &role.name);
        (self.classes.keys().collect(), roles.collect())
    }

    /// The other classes and properties whose data also counts for `name`, if they are `known`.
    pub fn below(
        &self,
        name: &NamedNode,
        known: impl Fn(&NamedNode) -> bool,
    ) -> BTreeSet<NamedNode> {
        let mut rewriter = Rewriter::new(self, &known, String::new());
        let (mut below, roles) = rewriter.below_class(name);
        let role = Role {
            name: name.clone(),
            inverse: false,
        };
        let roles = roles.into_iter().chain(rewriter.below_role(&role).known);
        below.extend(roles.map(|role| role.name));
        below.remove(name);
        below
    }

    /// Puts what follows from the schema into a query, so that whoever has the data needs no
    /// reasoner. `known` can leave out classes and properties that the data doesn't have.
    ///
    /// - The result is the same as for a copy of the data to which all that follows was added. That
    ///   is so for the default graph as a whole, and for each named graph on its own.
    /// - What follows counts once, as every triple does, however many reasons there are.
    /// - A variable in the place of a property also finds properties that follow. The schema
    ///   itself is not a part of the data.
    /// - `SERVICE` and `LATERAL` are errors. So are `!`, and `a` if the schema has a statement
    ///   about classes, inside of a path with `*`, `+` or `?`.
    pub fn rewrite(
        &self,
        sparql: &str,
        known: impl Fn(&NamedNode) -> bool,
    ) -> Result<Rewritten, String> {
        let parsed = PreparedQuery::parse(sparql)?;
        let mut query = parsed.query().clone();
        // The parts that are added need variables of their own.
        let mut own = "the_kind".to_owned();
        while sparql.contains(&own) {
            own.push('_');
        }
        let mut rewriter = Rewriter::new(self, &known, own);
        let (Query::Select { pattern, .. }
        | Query::Ask { pattern, .. }
        | Query::Construct { pattern, .. }
        | Query::Describe { pattern, .. }) = &mut query;
        *pattern = rewriter.pattern(pattern)?;
        // The version can change what a query means.
        let versions = parsed.versions().iter();
        let versions: String = versions.map(|v| format!("VERSION \"{v}\" ")).collect();
        Ok(Rewritten {
            axioms: rewriter.axioms.into_iter().cloned().collect(),
            query: versions + &query.to_string(),
        })
    }
}

struct Rewriter<'a> {
    schema: &'a Schema,
    known: &'a dyn Fn(&NamedNode) -> bool,
    axioms: BTreeSet<&'a Axiom>,
    /// The start of the names of new variables.
    own: String,
    count: usize,
    /// The variables for the blank nodes of the query. They can't stand for one thing in two parts
    /// of a pattern otherwise.
    blanks: HashMap<String, Variable>,
}

/// What a class or property includes, itself among them.
struct Below<K> {
    all: BTreeSet<K>,
    /// Those that the data has.
    known: BTreeSet<K>,
}

impl<'a> Rewriter<'a> {
    fn new(schema: &'a Schema, known: &'a dyn Fn(&NamedNode) -> bool, own: String) -> Self {
        Rewriter {
            schema,
            known,
            axioms: BTreeSet::new(),
            own,
            count: 0,
            blanks: HashMap::new(),
        }
    }

    fn variable(&mut self) -> Variable {
        self.count += 1;
        Variable::new_unchecked(format!("{}{}", self.own, self.count))
    }

    /// Follows `direct` from `start`, and notes the statements that lead back from what the data
    /// has.
    fn below<K: Named>(
        &mut self,
        start: &K,
        direct: impl Fn(&K) -> Vec<(K, &'a Axiom)>,
    ) -> Below<K> {
        let mut wider: BTreeMap<K, Vec<(K, &'a Axiom)>> = BTreeMap::new();
        let mut all = BTreeSet::from([start.clone()]);
        let mut open = vec![start.clone()];
        while let Some(wide) = open.pop() {
            for (narrow, axiom) in direct(&wide) {
                let steps = wider.entry(narrow.clone()).or_default();
                steps.push((wide.clone(), axiom));
                if all.insert(narrow.clone()) {
                    open.push(narrow);
                }
            }
        }
        let has = |node: &&K| (self.known)(node.name());
        let known: BTreeSet<_> = all.iter().filter(has).cloned().collect();
        open.extend(known.iter().cloned());
        while let Some(narrow) = open.pop() {
            for (wide, axiom) in wider.remove(&narrow).unwrap_or_default() {
                self.axioms.insert(axiom);
                open.push(wide);
            }
        }
        Below { all, known }
    }

    fn below_role(&mut self, role: &Role) -> Below<Role> {
        let schema = self.schema;
        self.below(role, |role| schema.narrow_roles(role))
    }

    /// The classes and the properties whose things are in `class`.
    fn below_class(&mut self, class: &NamedNode) -> (BTreeSet<NamedNode>, BTreeSet<Role>) {
        let schema = self.schema;
        let direct = |concept: &Concept| -> Vec<_> {
            match concept {
                Concept::Class(class) => {
                    let narrow = schema.classes.get(class).into_iter().flatten();
                    narrow.map(|(c, axiom)| (c.clone(), axiom)).collect()
                }
                Concept::With(role) => {
                    let narrow = schema.narrow_roles(role).into_iter();
                    narrow.map(|(r, a)| (Concept::With(r), a)).collect()
                }
            }
        };
        let start = Concept::Class(class.clone());
        let (mut classes, mut roles) = (BTreeSet::new(), BTreeSet::new());
        for concept in self.below(&start, direct).known {
            match concept {
                Concept::Class(class) => drop(classes.insert(class)),
                Concept::With(role) => drop(roles.insert(role)),
            }
        }
        (classes, roles)
    }

    /// The path for all that `name` stands for. None means `name` alone.
    ///
    /// If a transitive property is below `name`, then steps along anything below that one can
    /// follow each other. Below such a property it makes no difference which step is which.
    fn role(&mut self, name: &NamedNode) -> Option<P> {
        let role = Role {
            name: name.clone(),
            inverse: false,
        };
        let below = self.below_role(&role);
        let schema = self.schema;
        let mut single = below.known;
        let mut paths = Vec::new();
        let mut repeated: Vec<BTreeSet<Role>> = Vec::new();
        for role in &below.all {
            let Some(axiom) = schema.transitive.get(&role.name) else {
                continue;
            };
            let steps = self.below_role(role).known;
            if !steps.is_empty() {
                self.axioms.insert(axiom);
                repeated.push(steps);
            }
        }
        for (i, steps) in repeated.iter().enumerate() {
            single.retain(|role| !steps.contains(role));
            let inside = |(j, other): (usize, &BTreeSet<Role>)| {
                j != i && steps.is_subset(other) && (steps != other || j < i)
            };
            if !repeated.iter().enumerate().any(inside) {
                let steps = one_of(steps).expect("it is not empty");
                paths.push(P::OneOrMore(Box::new(steps)));
            }
        }
        if paths.is_empty() && single.iter().all(|r| *r == role) {
            return None;
        }
        one_of(&single).into_iter().chain(paths).reduce(either)
    }

    fn pattern(&mut self, pattern: &G) -> Result<G, String> {
        let boxed = |this: &mut Self, inner: &G| this.pattern(inner).map(Box::new);
        Ok(match pattern {
            G::Bgp { patterns } => {
                let mut plain = Vec::new();
                let mut others = Vec::new();
                for triple in patterns {
                    let s = self.named(&triple.subject);
                    let o = self.named(&triple.object);
                    match self.triple(&s, &triple.predicate, &o) {
                        Some(other) => others.push(other),
                        None => plain.push(TriplePattern {
                            subject: s,
                            predicate: triple.predicate.clone(),
                            object: o,
                        }),
                    }
                }
                let plain = G::Bgp { patterns: plain };
                others.into_iter().fold(plain, join)
            }
            G::Path {
                subject,
                path,
                object,
            } => {
                let (s, o) = (self.named(subject), self.named(object));
                self.path(&s, path, &o)?
            }
            G::Join { left, right } => G::Join {
                left: boxed(self, left)?,
                right: boxed(self, right)?,
            },
            G::LeftJoin {
                left,
                right,
                expression,
            } => G::LeftJoin {
                left: boxed(self, left)?,
                right: boxed(self, right)?,
                expression: match expression {
                    Some(expression) => Some(self.expression(expression)?),
                    None => None,
                },
            },
            G::Filter { expr, inner } => G::Filter {
                expr: self.expression(expr)?,
                inner: boxed(self, inner)?,
            },
            G::Union { left, right } => G::Union {
                left: boxed(self, left)?,
                right: boxed(self, right)?,
            },
            G::Graph { name, inner } => G::Graph {
                name: name.clone(),
                inner: boxed(self, inner)?,
            },
            G::Extend {
                inner,
                variable,
                expression,
            } => G::Extend {
                inner: boxed(self, inner)?,
                variable: variable.clone(),
                expression: self.expression(expression)?,
            },
            G::Minus { left, right } => G::Minus {
                left: boxed(self, left)?,
                right: boxed(self, right)?,
            },
            G::Values { .. } => pattern.clone(),
            G::OrderBy { inner, expression } => {
                let order = expression.iter().map(|order| {
                    Ok(match order {
                        O::Asc(e) => O::Asc(self.expression(e)?),
                        O::Desc(e) => O::Desc(self.expression(e)?),
                    })
                });
                let expression = order.collect::<Result<_, String>>()?;
                G::OrderBy {
                    inner: boxed(self, inner)?,
                    expression,
                }
            }
            G::Project { inner, variables } => G::Project {
                inner: boxed(self, inner)?,
                variables: variables.clone(),
            },
            G::Distinct { inner } => G::Distinct {
                inner: boxed(self, inner)?,
            },
            G::Reduced { inner } => G::Reduced {
                inner: boxed(self, inner)?,
            },
            G::Slice {
                inner,
                start,
                length,
            } => G::Slice {
                inner: boxed(self, inner)?,
                start: *start,
                length: *length,
            },
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                let mut changed = self.pattern(inner)?;
                let all = |(_, a): &(_, A)| matches!(a, A::CountSolutions { distinct: true });
                if aggregates.iter().any(all) {
                    // It would count the variables for blank nodes.
                    changed = project(changed, scope(inner));
                }
                let aggregates = aggregates.iter().map(|(variable, aggregate)| {
                    let aggregate = match aggregate {
                        A::CountSolutions { .. } => aggregate.clone(),
                        A::FunctionCall {
                            name,
                            expr,
                            distinct,
                        } => A::FunctionCall {
                            name: name.clone(),
                            expr: self.expression(expr)?,
                            distinct: *distinct,
                        },
                    };
                    Ok((variable.clone(), aggregate))
                });
                G::Group {
                    aggregates: aggregates.collect::<Result<_, String>>()?,
                    inner: Box::new(changed),
                    variables: variables.clone(),
                }
            }
            G::Service { .. } | G::Lateral { .. } => {
                return Err("SERVICE and LATERAL are not supported with a schema".into())
            }
        })
    }

    /// With a variable in the place of a blank node.
    fn named(&mut self, term: &T) -> T {
        match term {
            T::BlankNode(b) => {
                if let Some(known) = self.blanks.get(b.as_str()) {
                    return known.clone().into();
                }
                let new = self.variable();
                self.blanks.insert(b.as_str().to_owned(), new.clone());
                new.into()
            }
            T::Triple(t) => T::Triple(Box::new(TriplePattern {
                subject: self.named(&t.subject),
                predicate: t.predicate.clone(),
                object: self.named(&t.object),
            })),
            term => term.clone(),
        }
    }

    /// The pattern for a triple and all from which it follows. None means the triple alone.
    fn triple(&mut self, s: &T, p: &N, o: &T) -> Option<G> {
        let mut parts = Vec::new();
        match (p, o) {
            (N::NamedNode(p), T::NamedNode(class)) if p.as_ref() == rdf::TYPE => {
                let (classes, roles) = self.below_class(class);
                if roles.is_empty() && classes.iter().all(|c| c == class) {
                    return None;
                }
                parts.extend(self.typed(s, &classes));
                parts.extend(self.with(s, &roles));
            }
            (N::NamedNode(p), T::Variable(class)) if p.as_ref() == rdf::TYPE => {
                parts = self.types(s, class);
                if parts.is_empty() {
                    return None;
                }
                parts.push(one(s, p.clone(), o));
            }
            (N::NamedNode(p), _) => {
                let path = self.role(p)?;
                parts.push(along(s, path, o));
            }
            (N::Variable(p), _) => {
                parts = self.anything(s, p, o);
                if parts.is_empty() {
                    return None;
                }
                parts.push(one(s, p.clone(), o));
            }
        }
        let mut variables = Vec::new();
        for term in [s, &p.clone().into(), o] {
            variables_of(term, &mut variables);
        }
        Some(self.once(parts, variables))
    }

    /// The solutions of all parts together, each once.
    fn once(&mut self, parts: Vec<G>, mut variables: Vec<Variable>) -> G {
        let mut all = parts.into_iter().reduce(union).expect("there is a part");
        if variables.is_empty() {
            // SELECT needs one.
            let any = self.variable();
            let same = table(vec![any.clone()], vec![vec![rdf::TYPE.into_owned()]]);
            all = join(all, same);
            variables.push(any);
        }
        G::Distinct {
            inner: Box::new(project(all, variables)),
        }
    }

    /// `s` with one of these types.
    fn typed(&mut self, s: &T, classes: &BTreeSet<NamedNode>) -> Option<G> {
        let first = classes.first()?;
        if classes.len() == 1 {
            return Some(one(s, rdf::TYPE.into_owned(), &first.clone().into()));
        }
        let class = self.variable();
        let values = classes.iter().map(|c| vec![c.clone()]).collect();
        let types = one(s, rdf::TYPE.into_owned(), &class.clone().into());
        Some(join(types, table(vec![class], values)))
    }

    /// `s` with one of these properties.
    fn with(&mut self, s: &T, roles: &BTreeSet<Role>) -> Option<G> {
        let path = one_of(roles)?;
        let other = self.variable();
        Some(along(s, path, &other.into()))
    }

    /// All ways in which `s` can have a type that the data doesn't say.
    fn types(&mut self, s: &T, class: &Variable) -> Vec<G> {
        let schema = self.schema;
        let mut classes = Vec::new();
        let mut roles = [Vec::new(), Vec::new()];
        for wide in schema.classes.keys() {
            let (narrow, with) = self.below_class(wide);
            let narrow = narrow.into_iter().filter(|narrow| narrow != wide);
            classes.extend(narrow.map(|narrow| vec![narrow, wide.clone()]));
            for role in with {
                roles[usize::from(role.inverse)].push(vec![role.name, wide.clone()]);
            }
        }
        let mut parts = Vec::new();
        if !classes.is_empty() {
            let narrow = self.variable();
            let types = one(s, rdf::TYPE.into_owned(), &narrow.clone().into());
            parts.push(join(types, table(vec![narrow, class.clone()], classes)));
        }
        let other = T::from(self.variable());
        for (inverse, roles) in roles.into_iter().enumerate() {
            if !roles.is_empty() {
                let role = self.variable();
                let triple = turned(s, role.clone(), &other, inverse == 1);
                parts.push(join(triple, table(vec![role, class.clone()], roles)));
            }
        }
        parts
    }

    /// All triples with `s`, `p` and `o` that follow from others.
    fn anything(&mut self, s: &T, p: &Variable, o: &T) -> Vec<G> {
        let schema = self.schema;
        let mut parts = Vec::new();
        let mut pairs = Vec::new();
        let named = schema.roles.keys().map(|role| &role.name);
        let named: BTreeSet<_> = named.chain(schema.transitive.keys()).collect();
        for wide in named {
            let Some(path) = self.role(wide) else {
                continue;
            };
            if let Some(narrow) = choice(&path) {
                pairs.extend(narrow.into_iter().map(|n| vec![n.clone(), wide.clone()]));
            } else {
                let wide = table(vec![p.clone()], vec![vec![wide.clone()]]);
                parts.push(join(along(s, path, o), wide));
            }
        }
        if !pairs.is_empty() {
            let role = self.variable();
            let triple = one(s, role.clone(), o);
            parts.push(join(triple, table(vec![role, p.clone()], pairs)));
        }
        let types = match o {
            T::Variable(class) => self.types(s, class),
            T::NamedNode(class) => {
                let (classes, roles) = self.below_class(class);
                let types = self.typed(s, &classes);
                types.into_iter().chain(self.with(s, &roles)).collect()
            }
            _ => Vec::new(),
        };
        let a = table(vec![p.clone()], vec![vec![rdf::TYPE.into_owned()]]);
        parts.extend(types.into_iter().map(|types| join(types, a.clone())));
        parts
    }

    fn path(&mut self, s: &T, path: &P, o: &T) -> Result<G, String> {
        Ok(match path {
            P::NamedNode(p) => {
                let changed = self.triple(s, &p.clone().into(), o);
                changed.unwrap_or_else(|| one(s, p.clone(), o))
            }
            P::Reverse(path) => self.path(o, path, s)?,
            P::Sequence(a, b) => {
                let middle = self.variable().into();
                join(self.path(s, a, &middle)?, self.path(&middle, b, o)?)
            }
            P::Alternative(a, b) => union(self.path(s, a, o)?, self.path(s, b, o)?),
            P::ZeroOrOne(p) => along(s, P::ZeroOrOne(Box::new(self.inside(p)?)), o),
            P::ZeroOrMore(p) => along(s, P::ZeroOrMore(Box::new(self.inside(p)?)), o),
            P::OneOrMore(p) => along(s, P::OneOrMore(Box::new(self.inside(p)?)), o),
            P::NegatedPropertySet(not) => {
                let p = self.variable();
                let mut parts = self.anything(s, &p, o);
                if parts.is_empty() {
                    return Ok(along(s, path.clone(), o));
                }
                parts.push(one(s, p.clone(), o));
                let not = not.iter().map(|name| name.clone().into()).collect();
                let not = E::Not(Box::new(E::In(Box::new(p.into()), not)));
                let parts = parts.into_iter().map(|part| filter(part, not.clone()));
                let parts = parts.collect();
                let mut variables = Vec::new();
                variables_of(s, &mut variables);
                variables_of(o, &mut variables);
                self.once(parts, variables)
            }
        })
    }

    /// The same for a path inside of one that repeats, where only paths can be.
    fn inside(&mut self, path: &P) -> Result<P, String> {
        let mut boxed = |path: &P| self.inside(path).map(Box::new);
        Ok(match path {
            P::NamedNode(p) if p.as_ref() == rdf::TYPE => {
                if !self.schema.classes.is_empty() {
                    return Err("rdf:type is not supported inside of a repeated path".into());
                }
                path.clone()
            }
            P::NamedNode(p) => self.role(p).unwrap_or_else(|| path.clone()),
            P::Reverse(p) => P::Reverse(boxed(p)?),
            P::Sequence(a, b) => P::Sequence(boxed(a)?, boxed(b)?),
            P::Alternative(a, b) => P::Alternative(boxed(a)?, boxed(b)?),
            P::ZeroOrOne(p) => P::ZeroOrOne(boxed(p)?),
            P::ZeroOrMore(p) => P::ZeroOrMore(boxed(p)?),
            P::OneOrMore(p) => P::OneOrMore(boxed(p)?),
            P::NegatedPropertySet(_) => {
                return Err("! is not supported inside of a repeated path".into())
            }
        })
    }

    fn expression(&mut self, e: &E) -> Result<E, String> {
        let mut boxed = |e: &E| self.expression(e).map(Box::new);
        Ok(match e {
            E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) => e.clone(),
            E::Or(a, b) => E::Or(boxed(a)?, boxed(b)?),
            E::And(a, b) => E::And(boxed(a)?, boxed(b)?),
            E::Equal(a, b) => E::Equal(boxed(a)?, boxed(b)?),
            E::SameTerm(a, b) => E::SameTerm(boxed(a)?, boxed(b)?),
            E::Greater(a, b) => E::Greater(boxed(a)?, boxed(b)?),
            E::GreaterOrEqual(a, b) => E::GreaterOrEqual(boxed(a)?, boxed(b)?),
            E::Less(a, b) => E::Less(boxed(a)?, boxed(b)?),
            E::LessOrEqual(a, b) => E::LessOrEqual(boxed(a)?, boxed(b)?),
            E::Add(a, b) => E::Add(boxed(a)?, boxed(b)?),
            E::Subtract(a, b) => E::Subtract(boxed(a)?, boxed(b)?),
            E::Multiply(a, b) => E::Multiply(boxed(a)?, boxed(b)?),
            E::Divide(a, b) => E::Divide(boxed(a)?, boxed(b)?),
            E::UnaryPlus(a) => E::UnaryPlus(boxed(a)?),
            E::UnaryMinus(a) => E::UnaryMinus(boxed(a)?),
            E::Not(a) => E::Not(boxed(a)?),
            E::If(a, b, c) => E::If(boxed(a)?, boxed(b)?, boxed(c)?),
            E::In(a, list) => {
                let a = boxed(a)?;
                let list = list.iter().map(|e| self.expression(e));
                E::In(a, list.collect::<Result<_, _>>()?)
            }
            E::Coalesce(list) => {
                let list = list.iter().map(|e| self.expression(e));
                E::Coalesce(list.collect::<Result<_, _>>()?)
            }
            E::FunctionCall(name, list) => {
                let list = list.iter().map(|e| self.expression(e));
                E::FunctionCall(name.clone(), list.collect::<Result<_, _>>()?)
            }
            E::Exists(pattern) => E::Exists(Box::new(self.pattern(pattern)?)),
        })
    }
}

impl Schema {
    fn narrow_roles(&self, role: &Role) -> Vec<(Role, &Axiom)> {
        let narrow = self.roles.get(role).into_iter().flatten();
        narrow.map(|(r, axiom)| (r.clone(), axiom)).collect()
    }
}

/// The names in a path that is only a choice of them.
fn choice(path: &P) -> Option<Vec<&NamedNode>> {
    match path {
        P::NamedNode(p) => Some(vec![p]),
        P::Alternative(a, b) => Some([choice(a)?, choice(b)?].concat()),
        _ => None,
    }
}

fn one_of(roles: &BTreeSet<Role>) -> Option<P> {
    let paths = roles.iter().map(|role| {
        let name = P::NamedNode(role.name.clone());
        match role.inverse {
            true => P::Reverse(Box::new(name)),
            false => name,
        }
    });
    paths.reduce(either)
}

fn either(a: P, b: P) -> P {
    P::Alternative(Box::new(a), Box::new(b))
}

fn one(s: &T, p: impl Into<N>, o: &T) -> G {
    G::Bgp {
        patterns: vec![TriplePattern {
            subject: s.clone(),
            predicate: p.into(),
            object: o.clone(),
        }],
    }
}

/// `s` can't be a literal, although a path could start at one.
fn along(s: &T, path: P, o: &T) -> G {
    let path = G::Path {
        subject: s.clone(),
        path,
        object: o.clone(),
    };
    resource(s, path)
}

fn turned(s: &T, p: Variable, o: &T, inverse: bool) -> G {
    match inverse {
        true => resource(s, one(o, p, s)),
        false => one(s, p, o),
    }
}

/// The solutions in which `term` is no literal.
fn resource(term: &T, inner: G) -> G {
    let T::Variable(v) = term else {
        return inner;
    };
    let literal = E::FunctionCall(Function::IsLiteral, vec![v.clone().into()]);
    filter(inner, E::Not(Box::new(literal)))
}

fn filter(inner: G, expr: E) -> G {
    G::Filter {
        expr,
        inner: Box::new(inner),
    }
}

fn join(left: G, right: G) -> G {
    G::Join {
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn union(left: G, right: G) -> G {
    G::Union {
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn project(inner: G, variables: Vec<Variable>) -> G {
    G::Project {
        inner: Box::new(inner),
        variables,
    }
}

fn table(variables: Vec<Variable>, rows: Vec<Vec<NamedNode>>) -> G {
    let row = |row: Vec<NamedNode>| {
        let row = row.into_iter().map(|name| Some(GroundTerm::from(name)));
        row.collect()
    };
    G::Values {
        variables,
        bindings: rows.into_iter().map(row).collect(),
    }
}

fn variables_of(term: &T, found: &mut Vec<Variable>) {
    match term {
        T::Variable(v) if !found.contains(v) => found.push(v.clone()),
        T::Triple(t) => {
            variables_of(&t.subject, found);
            variables_of(&t.predicate.clone().into(), found);
            variables_of(&t.object, found);
        }
        _ => {}
    }
}

fn scope(pattern: &G) -> Vec<Variable> {
    let mut found = BTreeSet::new();
    pattern.on_in_scope_variable(|v| {
        found.insert(v.as_str().to_owned());
    });
    found.into_iter().map(Variable::new_unchecked).collect()
}
