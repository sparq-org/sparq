//! The shapes model: parsing a shapes graph into [`Shape`] structs with their
//! targets, paths and constraint components.

use crate::node_expr::Computed;
use crate::parameters::{parse_declaration, ComponentParameter};
use crate::path::Path;
use crate::report::SeverityPolicy;
use crate::view::{GraphView, RDFS_SUBCLASS_OF, RDF_TYPE};
use oxrdf::{Literal, Term};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::Id;
use sparq_core::Graph;
use std::collections::BTreeMap;
use std::sync::Arc;

mod syntax_rules;

pub const SH: &str = "http://www.w3.org/ns/shacl#";
/// The local names of the parameters of the built-in constraint components.
const BUILT_IN_PARAMETERS: [&str; 47] = [
    "and",
    "class",
    "closed",
    "datatype",
    "disjoint",
    "equals",
    "expression",
    "flags",
    "hasValue",
    "ignoredProperties",
    "in",
    "languageIn",
    "lessThan",
    "lessThanOrEquals",
    "maxCount",
    "maxExclusive",
    "maxInclusive",
    "maxLength",
    "maxListLength",
    "memberShape",
    "minCount",
    "minExclusive",
    "minInclusive",
    "minLength",
    "minListLength",
    "node",
    "nodeByExpression",
    "nodeKind",
    "not",
    "or",
    "pattern",
    "property",
    "qualifiedMaxCount",
    "qualifiedMinCount",
    "qualifiedValueShape",
    "qualifiedValueShapesDisjoint",
    "reificationRequired",
    "reifierShape",
    "rootClass",
    "singleLine",
    "someValue",
    "sparql",
    "subsetOf",
    "uniqueLang",
    "uniqueMembers",
    "uniqueValuesFor",
    "xone",
];
/// The predicates of a shape whose values [`ShapesModel::complete_shapes`] parses.
const EXPRESSION_PREDICATES: &[&str] = &[
    "targetNode",
    "values",
    "defaultValue",
    "deactivated",
    #[cfg(feature = "shacl-af")]
    "expression",
    #[cfg(feature = "shacl-af")]
    "nodeByExpression",
];
#[cfg(not(feature = "shacl-af"))]
const NEEDS_FEATURE: &str = "is not SPARQL-based and needs the feature shacl-af";
const RDFS_CLASS: &str = "http://www.w3.org/2000/01/rdf-schema#Class";
const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
const XSD_ANY_URI: &str = "http://www.w3.org/2001/XMLSchema#anyURI";
/// (sq-c1v3e) The datatype the SHACL syntax rules give every
/// count/length parameter (`sh:minCount`, `sh:maxLength`, …).
const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";

pub(crate) fn sh(local: &str) -> String {
    [SH, local].concat()
}

/// How a shape selects its focus nodes.
#[derive(Debug, Clone)]
pub enum Target {
    /// sh:targetNode — the node itself (need not occur in the data graph).
    Node(Term),
    /// sh:targetClass — all SHACL instances of the class in the data graph.
    Class(Term),
    /// Implicit class target: the shape is itself an rdfs:Class (or, SHACL 1.2,
    /// an `sh:ShapeClass` — a class that is also a node shape).
    ImplicitClass(Term),
    /// sh:targetSubjectsOf — all subjects of the predicate.
    SubjectsOf(String),
    /// sh:targetObjectsOf — all objects of the predicate.
    ObjectsOf(String),
    /// (sq-rnkdh) SHACL 1.2 `sh:targetWhere [ <inline shape> ]`: the
    /// focus nodes are every data-graph node that CONFORMS to the inline (object)
    /// shape. The `usize` is the inline shape's id in [`ShapesModel::shapes`].
    Where(usize),
    /// (sq-rnkdh) SHACL 1.2 computed target, such as
    /// `sh:targetNode [ sh:select … ]` or `sh:targetNode [ shnex:instancesOf … ]`: the
    /// focus nodes are the output nodes of the node expression, evaluated with the shape as
    /// its focus node. The index is into the model's table of expressions.
    Sparql(usize),
}

/// One occurrence of a constraint component on a shape.
#[derive(Debug, Clone)]
pub enum Component {
    Class(Term),
    /// (sq-sx15d) `sh:class` with a SHACL-list object
    /// (`sh:class ( ex:A ex:B )`, SHACL 1.2): a value node conforms iff it is a
    /// SHACL instance of ANY listed class (`sh:ClassConstraintComponent`).
    /// Mirrors the disjunctive `sh:datatype` / `sh:nodeKind` list spelling; a
    /// single IRI object stays [`Component::Class`].
    ClassIn(Vec<Term>),
    /// `sh:datatype` — the allowed-datatype set (SHACL §4.5.2). A single IRI
    /// object is a singleton set; the SHACL-1.2 disjunctive list form
    /// `sh:datatype ( xsd:string rdf:langString )` is the multi-element set. A
    /// value node conforms iff it is a literal whose (well-formed) datatype is in
    /// the set. (sq-vg3y) extended from a single IRI to the set form.
    Datatype(Vec<String>),
    /// `sh:nodeKind` — the allowed node-kind set (SHACL §4.6.1). A single IRI is a
    /// singleton set; the SHACL-1.2 disjunctive list form
    /// `sh:nodeKind ( sh:BlankNode sh:IRI )` is the multi-element set. A value
    /// node conforms iff its kind matches ANY listed kind. (sq-vg3y).
    NodeKind(Vec<String>),
    MinCount(u64),
    MaxCount(u64),
    MinExclusive(Term),
    MinInclusive(Term),
    MaxExclusive(Term),
    MaxInclusive(Term),
    MinLength(u64),
    MaxLength(u64),
    Pattern {
        source: String,
        flags: Option<String>,
    },
    LanguageIn(Vec<String>),
    UniqueLang,
    /// (sq-sx15d) `sh:equals` — the value set of the shape's path must
    /// equal the value set of the comparand. SHACL 1.2 lets the comparand be a
    /// full property [`Path`] (often an RDF-list sequence), not just a predicate
    /// IRI; a bare IRI parses to a trivial [`Path::Predicate`], so the SHACL 1.0
    /// `-001` predicate form stays backward-compatible.
    Equals(Path),
    /// (sq-sx15d) `sh:disjoint` — the value set of the shape's path
    /// must be disjoint from the comparand's. The comparand is a [`Path`] (SHACL
    /// 1.2 list/path form; a bare IRI is a trivial path).
    Disjoint(Path),
    /// (sq-sx15d) `sh:lessThan` — every path value must be `<` every
    /// comparand value. The comparand is a [`Path`] (SHACL 1.2).
    LessThan(Path),
    /// (sq-sx15d) `sh:lessThanOrEquals` — every path value must be
    /// `<=` every comparand value. The comparand is a [`Path`] (SHACL 1.2).
    LessThanOrEquals(Path),
    /// (sq-sx15d) `sh:subsetOf` (SHACL 1.2) — the value set of the
    /// shape's path must be a SUBSET of the comparand path's value set
    /// (`sh:SubsetOfConstraintComponent`). One result per path value absent from
    /// the comparand set. The comparand is a [`Path`].
    SubsetOf(Path),
    /// (sq-sx15d) `sh:someValue` (SHACL 1.2) — EXISTENTIAL: at least
    /// one value node must conform to the nested shape
    /// (`sh:SomeValueConstraintComponent`). The index is into
    /// [`ShapesModel::shapes`]. One result on the focus/path when NONE conform.
    SomeValue(usize),
    /// (sq-sx15d) `sh:singleLine true` (SHACL 1.2) — each string value
    /// must contain no line-break characters (LF/CR/FF/VT)
    /// (`sh:SingleLineConstraintComponent`). `sh:singleLine false` imposes no
    /// constraint (not parsed into a component).
    SingleLine,
    /// (sq-sx15d) `sh:rootClass` (SHACL 1.2) — each value node must be
    /// an IRI equal to or a transitive `rdfs:subClassOf`-descendant of the class,
    /// or any member of a class-list operand (`sh:RootClassConstraintComponent`).
    RootClass(Term),
    Not(usize),
    And(Vec<usize>),
    Or(Vec<usize>),
    Xone(Vec<usize>),
    Node(usize),
    /// sh:property — a child property shape validated against the same focus.
    Property(usize),
    /// (sq-0mjfd) `sh:reifierShape` (SHACL 1.2 §4.x) — for each value
    /// node `v` of this PROPERTY shape's path `p`, the *reifiers* of the asserted
    /// triple `(focus, p, v)` (the subjects of `?r rdf:reifies <<(focus p v)>>`,
    /// the RDF-1.2 reified-annotation `{| … |}` form) must each conform to the
    /// referenced shape (`shape` indexes [`ShapesModel::shapes`]). With
    /// `required = true` (`sh:reificationRequired true`), a value that has NO
    /// reifier is ALSO a violation. One result (on focus/path, `sh:value` = the
    /// offending value) per value whose reifier set fails — component
    /// `sh:ReifierShapeConstraintComponent`. Only meaningful for a single-predicate
    /// path (the reified triple needs a predicate); a non-predicate path yields no
    /// reifiers and (unless required) conforms vacuously.
    ReifierShape { shape: usize, required: bool },
    Qualified {
        shape: usize,
        min: Option<u64>,
        max: Option<u64>,
        disjoint: bool,
        /// The qualified value shapes of all property shapes of the parent, each
        /// after the id of its property shape. Those of the other property
        /// shapes are the siblings for sh:qualifiedValueShapesDisjoint.
        siblings: Arc<[(usize, usize)]>,
    },
    Closed {
        ignored: Vec<Term>,
        /// (sq-vg3y) SHACL-1.2 "close by types" mode: `sh:closed
        /// sh:ByTypes`. When `false` (`sh:closed true`), the allowed predicate set
        /// P is the IRIs reachable from THIS shape via `sh:property/sh:path`. When
        /// `true`, P is recomputed PER value node from its `rdf:type`s via the
        /// `collectProperties` algorithm (SHACL §4.8.1), plus `rdf:type`.
        by_types: bool,
    },
    HasValue(Term),
    In(Vec<Term>),
    /// (sq-vg3y) `sh:memberShape` — SHACL-1.2 list-member shape
    /// (`sh:MemberShapeConstraintComponent`, SHACL §4.x). Each value node must be a
    /// well-formed SHACL list, and every member of that list must conform to the
    /// referenced shape. The index is into [`ShapesModel::shapes`].
    MemberShape(usize),
    /// (sq-vg3y) `sh:uniqueMembers true` — value nodes must be SHACL
    /// lists whose members are pairwise distinct (`sh:UniqueMembersConstraintComponent`).
    UniqueMembers,
    /// `sh:uniqueMembers false`: value nodes must be SHACL lists, whose members may
    /// repeat (`sh:UniqueMembersConstraintComponent`).
    RepeatedMembers,
    /// (sq-vg3y) `sh:maxListLength` — value nodes must be SHACL lists
    /// with at most N members (`sh:MaxListLengthConstraintComponent`).
    MaxListLength(u64),
    /// (sq-vg3y) `sh:minListLength` — value nodes must be SHACL lists
    /// with at least N members (`sh:MinListLengthConstraintComponent`).
    MinListLength(u64),
    /// (sq-vg3y) `sh:uniqueValuesFor` — the values of the listed
    /// properties of a value node must be unique across all target nodes of the
    /// shape (`sh:UniqueValuesForConstraintComponent`, SHACL §4.x). One or more
    /// property IRIs (a single IRI is a singleton; a SHACL list gives a composite
    /// key).
    UniqueValuesFor(Vec<String>),
    /// sh:sparql — a SPARQL-based constraint (SHACL §5.2). The index is into
    /// `ShapesModel::sparql`.
    Sparql(usize),
    /// A SPARQL-based constraint COMPONENT (SHACL §6) that activated on
    /// this shape because the shape uses the component's parameter predicates.
    /// `component` indexes `ShapesModel::components`; `args` are the bound
    /// parameter values, each with its index into the component's `parameters` (an
    /// absent optional one has no entry). A component with a sole parameter has one occurrence
    /// per value of it. The validator pre-binds each as `$paramName`.
    CustomSparql {
        component: usize,
        args: Vec<(usize, Term)>,
        /// Index into the model's `path_validators` store of a
        /// per-shape validator with the shape's property path substituted for `$PATH`
        /// query variable (SHACL §6.3), present only when the shape is a PROPERTY
        /// shape, the chosen validator references `$PATH`, and the substituted
        /// query re-parses. When set it OVERRIDES the component's shared
        /// (path-free) validator for this occurrence; otherwise the shared
        /// validator is used as-is (node shapes, or `$PATH`-free validators). An
        /// index (not the value) keeps the crate-private validator type off this
        /// public enum.
        path_validator: Option<usize>,
    },
    /// (sq-mk9n, `shacl-af`) `sh:expression` — the SHACL-AF
    /// *Expression Constraint* (`sh:ExpressionConstraintComponent`): a value node
    /// `v` is violated when the node expression does NOT evaluate to `{ true }`
    /// for `v` as focus. The index is into `ShapesModel::expressions` (the
    /// parsed node expression is held there, off the public `Component` enum).
    #[cfg(feature = "shacl-af")]
    Expression(usize),
    /// (sq-3w6n, `shacl-af`) `sh:nodeByExpression` — the SHACL-AF
    /// *Node-by-Expression Constraint* (`sh:NodeByExpressionConstraintComponent`):
    /// for each value node `v`, the node expression is evaluated against `v` as
    /// focus to a set of node-shape terms `s`; `v` is violated when it does NOT
    /// conform to some `s`. (Like `sh:node`, but the shape is computed by the
    /// expression rather than fixed.) The index is into
    /// `ShapesModel::expressions` (shared store with `sh:expression`).
    #[cfg(feature = "shacl-af")]
    NodeByExpression(usize),
}

/// (sq-pb0wm) Per-constraint-statement RDF-1.2 reified-annotation
/// overrides for ONE [`Component`] occurrence (SHACL 1.2 Core, the
/// `misc/{deactivated-003,message-002,severity-003}` entries). When a constraint
/// triple `(shapeNode, P, O)` carries a `{| … |}` annotation — parsed as
/// `_:r rdf:reifies <<( shapeNode P O )>> . _:r sh:deactivated|sh:message|sh:severity V`
/// — the annotation overrides JUST that occurrence: `deactivated` suppresses only
/// that constraint (not the whole shape), and `messages` / `severity` replace the
/// shape-level message / severity for ONLY that constraint's results. A constraint
/// with several parameters, such as `sh:pattern` with `sh:flags`, can carry it on the
/// triple of any of them. Held in a vector PARALLEL to [`Shape::components`] (a
/// [`Self::default`] entry means no override). Distinct from the shape-level
/// [`Shape::deactivated`] / [`Shape::messages`] / [`Shape::severity`].
#[derive(Debug, Clone, Default)]
pub(crate) struct ComponentMeta {
    /// `{| sh:deactivated true |}` on this constraint statement: suppress this
    /// occurrence only (the rest of the shape still validates).
    pub deactivated: bool,
    /// The node expressions of `{| sh:deactivated [ … ] |}`, any of which can suppress this
    /// occurrence for a focus node. See [`ShapesModel::deactivations`].
    pub deactivated_by: Vec<Term>,
    /// `{| sh:message "…" |}` on this statement: the result message(s) for this
    /// occurrence's violations, overriding the shape's `sh:message`. Empty ⇒ no
    /// per-statement message override (inherit the shape's). Shared, because many
    /// custom constraints can use one statement.
    pub messages: Arc<[Term]>,
    /// `{| sh:severity sh:Warning |}` on this statement: the result severity for
    /// this occurrence's violations, overriding the shape's. `None` ⇒ inherit.
    pub severity: Option<String>,
}

/// The constraints of a shape while it is parsed, each with the statements that declare it.
#[derive(Default)]
struct Constraints {
    components: Vec<Component>,
    /// Whether a reifier names a statement of the shape. Only then are `statements` kept.
    annotated: bool,
    /// The position in `components`, the predicate and the object.
    statements: Vec<(usize, String, Term)>,
}

impl Constraints {
    /// Adds `component`, declared by values of `sh:` predicates given by their local names.
    fn push(&mut self, component: Component, statements: &[(&str, &Term)]) {
        let statements = statements.iter().map(|&(name, value)| (sh(name), value));
        self.push_declared(component, statements);
    }

    fn push_declared<'t>(
        &mut self,
        component: Component,
        statements: impl Iterator<Item = (String, &'t Term)>,
    ) {
        if self.annotated {
            let at = self.components.len();
            let statements = statements.map(|(predicate, value)| (at, predicate, value.clone()));
            self.statements.extend(statements);
        }
        self.components.push(component);
    }

    /// Moves the constraints to `shape`, with what the annotations of their statements say.
    fn finish(self, g: &GraphView, node: &Term, shape: &mut Shape) {
        let metas = vec![ComponentMeta::default(); self.components.len()];
        shape.qualified_min_meta = metas.clone();
        shape.qualified_max_meta = metas.clone();
        shape.component_meta = metas;
        let mut read: FxHashMap<(&str, &Term), ComponentMeta> = FxHashMap::default();
        for (i, predicate, value) in &self.statements {
            let annotation = read
                .entry((predicate, value))
                .or_insert_with(|| ComponentMeta::of_statement(g, node, predicate, value));
            let add = |metas: &mut Vec<ComponentMeta>| {
                let at = || (node.clone(), iri(predicate));
                metas[*i].add(node, annotation, |bytes| {
                    crate::expansion::take_bytes(g, bytes, at)
                });
            };
            // One component stands for two constraints, a least and a greatest count. They
            // share the other parameters.
            if matches!(self.components[*i], Component::Qualified { .. }) {
                if *predicate != sh("qualifiedMaxCount") {
                    add(&mut shape.qualified_min_meta);
                }
                if *predicate != sh("qualifiedMinCount") {
                    add(&mut shape.qualified_max_meta);
                }
            } else {
                add(&mut shape.component_meta);
            }
        }
        drop(read);
        shape.components = self.components;
    }
}

impl ComponentMeta {
    /// What the reifiers of the statement `(node, predicate, value)` say.
    fn of_statement(g: &GraphView, node: &Term, predicate: &str, value: &Term) -> Self {
        let Some(subject) = subject_of(node) else {
            return Self::default();
        };
        let predicate = oxrdf::NamedNode::new_unchecked(predicate);
        let statement = oxrdf::Triple::new(subject, predicate, value.clone());
        let reifiers = g.subjects(RDF_REIFIES, &Term::Triple(Box::new(statement)));
        let mut messages = Vec::new();
        let mut meta = Self::default();
        let mut deciding = 0;
        for r in &reifiers {
            let (deactivated, expression) = deactivation(g, r);
            meta.deactivated |= deactivated;
            meta.deactivated_by.extend(expression);
            deciding += usize::from(g.object(r, &sh("deactivated")).is_some());
            messages.extend(g.objects(r, &sh("message")));
            check_messages(g, r);
            for value in g.objects(r, &sh("severity")) {
                if let Term::NamedNode(severity) = value {
                    meta.set_severity(node, severity.as_str());
                } else {
                    let message = "the value of sh:severity must be an IRI";
                    crate::expansion::note(r, "severity", message);
                }
            }
        }
        if deciding > 1 {
            let message = "only one annotation of a statement can have sh:deactivated";
            crate::expansion::note(node, "deactivated", message);
        }
        meta.messages = messages.into();
        meta
    }

    /// Takes the severity that an annotation of a constraint of the shape `node` gives.
    fn set_severity(&mut self, node: &Term, severity: &str) {
        let given = self.severity.as_deref();
        if given.is_some_and(|other| other != severity) {
            let message = "the annotations of a constraint must have at most one sh:severity";
            crate::expansion::note(node, "severity", message);
        }
        self.severity = Some(severity.to_owned());
    }

    /// Adds the annotation of another parameter of the same constraint of the shape `node`.
    /// `fits` says whether so many bytes of messages may be copied.
    fn add(&mut self, node: &Term, other: &Self, fits: impl FnOnce(usize) -> bool) {
        self.deactivated |= other.deactivated;
        self.deactivated_by.extend_from_slice(&other.deactivated_by);
        if let Some(severity) = &other.severity {
            self.set_severity(node, severity);
        }
        if self.messages.is_empty() {
            self.messages = other.messages.clone();
        } else if !other.messages.is_empty() {
            let both = || self.messages.iter().chain(&*other.messages);
            let bytes = |m: &Term| crate::expansion::LONG_TEXT.max(crate::expansion::long_text(m));
            if fits(both().map(bytes).sum()) {
                self.messages = both().cloned().collect();
            }
        }
    }

    /// Whether this carries any per-statement override (cheap "is the default"
    /// probe so eval can skip the override path for the common un-annotated case).
    pub fn is_empty(&self) -> bool {
        !self.deactivated
            && self.deactivated_by.is_empty()
            && self.messages.is_empty()
            && self.severity.is_none()
    }
}

impl PreparedComponentValidator {
    /// Whether the validator query text references the `$PATH` / `?PATH` query
    /// variable — i.e. it must be re-parsed per property shape with the shape's
    /// path substituted (SHACL §6.3). A cheap textual probe (the whole-token
    /// match is done by `substitute_path_var`); a false positive only costs a
    /// re-parse that produces the same query.
    pub fn references_path(&self) -> bool {
        self.raw.contains("PATH")
    }

    /// Re-parses this validator with `$PATH` / `?PATH` substituted by the SPARQL
    /// property-path expression `pp` (SHACL §6.3 pre-binds `$PATH` to the property
    /// shape's path). Returns `None` if the substituted query no longer parses
    /// (ill-formed → the component occurrence is then skipped, lenient).
    pub fn with_path(
        &self,
        g: &GraphView,
        node: &Term,
        pp: &str,
    ) -> Option<PreparedComponentValidator> {
        let query = path_substituted_len(&self.raw, pp) - self.prefixes;
        if !crate::expansion::take_query(g, node, "propertyValidator", self.prefixes, query) {
            return None;
        }
        let substituted = substitute_path_var(&self.raw, pp);
        let prepared = crate::sparql::PreparedValidator::build(&substituted, self.is_ask)?;
        Some(PreparedComponentValidator {
            prepared,
            messages: self.messages.clone(),
            raw: String::new(),
            prefixes: 0,
            is_ask: self.is_ask,
            shape_variables: self.shape_variables,
        })
    }
}

/// A SPARQL-based constraint component declaration (SHACL §6.2): its
/// parameters and a validator. The validator is chosen by shape kind at
/// evaluation time: `sh:nodeValidator` for node shapes, `sh:propertyValidator`
/// for property shapes, falling back to the generic `sh:validator`. Each carries
/// a `sh:ask` or `sh:select` query (compiled into [`PreparedValidator`]).
#[derive(Debug, Clone)]
pub(crate) struct ComponentDef {
    /// The component's node (for diagnostics / `sh:sourceConstraintComponent`).
    pub node: Term,
    pub parameters: Vec<ComponentParameter>,
    /// How many of `parameters` are not optional.
    pub mandatory: usize,
    /// Generic validator (`sh:validator`) — used when no kind-specific one fits.
    pub validator: Option<PreparedComponentValidator>,
    /// `sh:nodeValidator` — preferred for node shapes.
    pub node_validator: Option<PreparedComponentValidator>,
    /// `sh:propertyValidator` — preferred for property shapes.
    pub property_validator: Option<PreparedComponentValidator>,
}

impl ComponentDef {
    /// The validator to run for a shape of the given kind: the kind-specific one
    /// if present, else the generic `sh:validator` (SHACL §6.2.2).
    pub fn validator_for(&self, is_property_shape: bool) -> Option<&PreparedComponentValidator> {
        let specific = if is_property_shape {
            self.property_validator.as_ref()
        } else {
            self.node_validator.as_ref()
        };
        specific.or(self.validator.as_ref())
    }
}

/// A compiled component validator: the parsed ASK/SELECT query plus
/// its own `sh:message` template (SHACL §6.3 uses the validator's `sh:message`
/// for the produced results).
#[derive(Debug, Clone)]
pub(crate) struct PreparedComponentValidator {
    pub prepared: crate::sparql::PreparedValidator,
    pub messages: Arc<[Term]>,
    /// The validator's full query text (prefixes already prepended) and whether
    /// it is an `sh:ask`. Retained so a `sh:propertyValidator` can be RE-PARSED
    /// per property shape with the shape's path substituted for the `$PATH`
    /// query variable (SHACL §6.3 pre-binds `$PATH` to the shape's property path,
    /// which — being a property PATH, not a term — cannot go through the VALUES
    /// table the other pre-bindings use, so it is a textual substitution like the
    /// §5.2 `sh:sparql` path). Empty in the results of [`Self::with_path`].
    pub raw: String,
    /// The length of the prefix declarations in `raw`.
    pub prefixes: usize,
    pub is_ask: bool,
    /// The variables that the query reads about its shape. A parameter with the same
    /// name takes precedence.
    pub shape_variables: crate::sparql::ShapeVariables,
}

/// A `sh:sparql` constraint's components (SHACL §5.2): the `sh:select` query,
/// its `sh:prefixes` declarations and an optional constraint-level `sh:message`.
/// The parsed/validated query is held in [`crate::sparql::PreparedSparql`]; a
/// `None` prepared form means the query was ill-formed (and the constraint is
/// skipped, matching this crate's lenient handling of ill-formed shapes).
#[derive(Debug, Clone)]
pub(crate) struct SparqlConstraint {
    /// (sq-mue75) The `sh:SPARQLConstraint` node (the object of
    /// `sh:sparql`), stamped onto each result as `sh:sourceConstraint` (SHACL
    /// §5.2.2).
    pub node: Term,
    /// The raw `sh:select` text. It and `prefixes` are dropped once parsed.
    pub select: String,
    pub current_shape: Option<Term>,
    /// PREFIX declarations assembled from `sh:prefixes` (`sh:declare` →
    /// `sh:prefix` / `sh:namespace`), prepended to `select` before parsing.
    pub prefixes: Arc<str>,
    /// The constraint's first message template, used below a bound `?message`.
    pub message: Option<String>,
    /// (sq-rnkdh) The constraint node's own `sh:severity` IRI, if any.
    /// SHACL 1.2 lets a `sh:SPARQLConstraint` declare a `sh:severity` that
    /// OVERRIDES the enclosing shape's severity for the results it produces
    /// (`sparql/node/sparql-001`: a `sh:Warning` constraint on an otherwise
    /// default-`Violation` shape). `None` ⇒ inherit the shape's severity.
    pub severity: Option<String>,
    /// `sh:deactivated true` on the constraint node.
    pub deactivated: bool,
    /// The node expression of `sh:deactivated` on the constraint node.
    pub deactivated_by: Option<Term>,
    /// The parsed query; `None` if `select` did not parse as a SELECT — the
    /// constraint is then skipped.
    pub prepared: Option<crate::sparql::PreparedSparql>,
}

#[derive(Debug)]
pub struct Shape {
    /// The shape's node in the shapes graph.
    pub node: Term,
    /// `Some` for property shapes (subjects of sh:path).
    pub path: Option<Path>,
    pub targets: Vec<Target>,
    pub components: Vec<Component>,
    /// (sq-pb0wm) Per-constraint-statement RDF-1.2 reified-annotation
    /// overrides, PARALLEL to [`Self::components`] (index `i` describes
    /// `components[i]`). A `ComponentMeta::default` entry means "no annotation".
    /// See [`ComponentMeta`].
    pub(crate) component_meta: Vec<ComponentMeta>,
    /// (sq-7os4t) Overrides on the qualified minimum/maximum count
    /// statements. These are parallel to `components`, but kept separate because
    /// one `Component::Qualified` can emit results caused by either statement.
    pub(crate) qualified_min_meta: Vec<ComponentMeta>,
    pub(crate) qualified_max_meta: Vec<ComponentMeta>,
    /// Severity IRI (default sh:Violation).
    pub severity: String,
    /// sh:message literals, copied into results.
    pub messages: Vec<Term>,
    pub deactivated: bool,
    pub(crate) conditions: Vec<usize>,
    /// Child property shapes (sh:property) — also feeds sh:closed.
    pub property_children: Vec<usize>,
    /// (sq-rnkdh) SHACL 1.2 `sh:values` with a node expression that is no
    /// constant: when present, the value nodes of this (property)
    /// shape include the output nodes of the expression (index into
    /// [`ShapesModel::computed`]) as well as nodes reached through `sh:path`.
    /// The reported `sh:resultPath` is still the shape's `sh:path`.
    pub(crate) value_expr: Option<usize>,
    pub(crate) value_constant: Option<Term>,
    pub(crate) default_constant: Option<Term>,
    pub(crate) default_expr: Option<usize>,
    pub(crate) deactivated_expr: Option<usize>,
}

impl Shape {
    /// The shape at `node` without constraints: what it is before its statements are read.
    fn new(node: Term) -> Shape {
        Shape {
            node,
            path: None,
            targets: Vec::new(),
            components: Vec::new(),
            component_meta: Vec::new(),
            qualified_min_meta: Vec::new(),
            qualified_max_meta: Vec::new(),
            severity: sh("Violation"),
            messages: Vec::new(),
            deactivated: false,
            conditions: Vec::new(),
            property_children: Vec::new(),
            value_expr: None,
            value_constant: None,
            default_constant: None,
            default_expr: None,
            deactivated_expr: None,
        }
    }
}

/// Puts the records of a batch of shapes in nested order. [`ShapesModel::shape_id`]
/// parses one shape after the other, while the records of a shape belong
/// at the place where the first shape that refers to it does so.
struct RecordOrder {
    first: usize,
    /// The first referrer of each shape in the batch.
    referrers: Vec<usize>,
    /// The start of each shape and each first reference, with the record
    /// counts at that point and the shape referred to.
    marks: Vec<([usize; 2], Option<usize>)>,
    /// The index in `marks` of the start of each shape parsed so far.
    starts: Vec<usize>,
}

impl RecordOrder {
    fn new(referrers: Vec<usize>, first: usize) -> Self {
        Self {
            first,
            referrers,
            marks: Vec::new(),
            starts: Vec::new(),
        }
    }

    fn start_shape(&mut self, at: [usize; 2]) {
        self.starts.push(self.marks.len());
        self.marks.push((at, None));
    }

    fn refer(&mut self, id: usize, at: [usize; 2]) {
        let current = self.first + self.starts.len() - 1;
        // The batch root has no referrer inside the batch.
        let Some(index) = id.checked_sub(self.first).filter(|&i| i > 0) else {
            return;
        };
        if self.referrers.get(index) == Some(&current) {
            self.referrers[index] = usize::MAX;
            self.marks.push((at, Some(id)));
        }
    }

    fn restore(
        self,
        ill_formed: &mut Vec<IllFormedConstruct>,
        failures: &mut Vec<PreBindingFailure>,
    ) {
        let base = self.marks[0].0;
        if [ill_formed.len(), failures.len()] == base {
            return;
        }
        // The records between two marks move together.
        let mut order = Vec::with_capacity(self.marks.len());
        let mut pending = vec![0];
        while let Some(mark) = pending.pop() {
            order.push(mark);
            if let Some((_, Some(child))) = self.marks.get(mark + 1) {
                pending.push(mark + 1);
                pending.push(self.starts[child - self.first]);
            }
        }
        self.reorder(ill_formed, 0, &order);
        self.reorder(failures, 1, &order);
    }

    fn reorder<T>(&self, records: &mut Vec<T>, kind: usize, order: &[usize]) {
        let base = self.marks[0].0[kind];
        let end = records.len();
        let mut moved: Vec<Option<T>> = records.drain(base..).map(Some).collect();
        for &mark in order {
            let start = self.marks[mark].0[kind];
            let stop = self.marks.get(mark + 1).map_or(end, |(at, _)| at[kind]);
            let segment = moved[start - base..stop - base].iter_mut();
            records.extend(segment.filter_map(Option::take));
        }
    }
}

/// All shapes parsed from a shapes graph, indexed densely (cycle-safe).
pub struct ShapesModel {
    #[cfg(feature = "shacl-af")]
    pub(crate) rule_entailment: bool,
    pub shapes: Vec<Shape>,
    pub(crate) source: Graph,
    /// See [`Self::with_sub_class_of_in_shapes_graph`].
    pub(crate) sub_class_of_in_shapes_graph: bool,
    by_node: FxHashMap<Term, usize>,
    /// Set while [`Self::shape_id`] parses a batch of shapes.
    records: Option<RecordOrder>,
    /// Subjects of the statements that some `rdf:reifies` object names.
    reified: rustc_hash::FxHashSet<oxrdf::NamedOrBlankNode>,
    /// The SHACL instances of `sh:PropertyShape`.
    property_shapes: rustc_hash::FxHashSet<Term>,
    /// The shapes that are also classes, so that the instances of the class are a target.
    shape_classes: rustc_hash::FxHashSet<Term>,
    /// How many of the shapes [`Self::complete_shapes`] has completed.
    completed: usize,
    /// Nodes [`Self::register_expression_shapes`] has already walked.
    expression_nodes: rustc_hash::FxHashSet<Term>,
    /// Shapes that have at least one target — the validation entry points.
    pub targeted: Vec<usize>,
    /// SPARQL-based constraints (`sh:sparql`), referenced by [`Component::Sparql`].
    pub(crate) sparql: Vec<SparqlConstraint>,
    /// (sq-rnkdh) SHACL 1.2 node expressions, those that are not SPARQL-based with the feature
    /// `shacl-af`, that compute targets
    /// ([`Target::Sparql`]), value nodes ([`Shape::value_expr`], [`Shape::default_expr`])
    /// or whether a shape is deactivated. Off the public surface (the type is
    /// crate-private), like `sparql` / `path_validators`.
    pub(crate) computed: Vec<Computed>,
    /// The index in `computed` of each expression that can deactivate a single constraint. One
    /// that cannot be evaluated is on record as ill-formed instead.
    deactivations: FxHashMap<Term, usize>,
    /// SPARQL-based constraint COMPONENTS (`sh:ConstraintComponent`,
    /// SHACL §6) declared in the shapes graph, referenced by
    /// [`Component::CustomSparql`]. The registry is keyed (for activation) on the
    /// mandatory parameter predicates each component declares.
    pub(crate) components: Vec<ComponentDef>,
    /// The `(component, parameter)` indexes that each parameter predicate belongs to.
    parameter_index: FxHashMap<Id, Vec<(usize, usize)>>,
    /// (sq-wys) Per-shape `sh:propertyValidator`s re-parsed with the
    /// shape's path substituted for the `$PATH` query variable (SHACL §6.3),
    /// referenced by [`Component::CustomSparql`]'s `path_validator` index. Kept
    /// off the public `Component` enum so the (crate-private) prepared-validator
    /// type is not exposed (same pattern as `sparql` / `expressions`).
    pub(crate) path_validators: Vec<PreparedComponentValidator>,
    /// The `path_validators` index for each component and path, while parsing.
    path_validator_ids: FxHashMap<usize, FxHashMap<String, Option<usize>>>,
    /// The `sh:sparql` constraints that [`check_path_use`] has seen, while parsing.
    path_checked: FxHashSet<Term>,
    /// The results of [`Self::by_types_nodes`] so far.
    by_types_nodes: std::sync::Mutex<FxHashMap<String, Arc<FxHashSet<Term>>>>,
    /// (sq-mk9n, `shacl-af`) The node and the parsed form of each `sh:expression` and
    /// `sh:nodeByExpression`, referenced by [`Component::Expression`] and
    /// [`Component::NodeByExpression`]. Kept off the public `Component`
    /// enum so the (crate-private) node-expression type is not exposed.
    #[cfg(feature = "shacl-af")]
    pub(crate) expressions: Vec<(Term, crate::rules::NodeExpr)>,
    /// (sq-0mjfd) SHACL-SPARQL pre-binding FAILURES discovered at
    /// parse: a `sh:sparql` constraint (or a SPARQL-based constraint-component
    /// validator) whose query violates the pre-binding rules (MINUS / VALUES /
    /// SERVICE / AS re-binding
    /// one). A conformant processor MUST signal a *failure* for these (W3C SHACL
    /// §3.4), surfaced through [`crate::validate_strict`]. Empty in the common
    /// (well-formed) case; the lenient default [`crate::validate`] ignores them
    /// (the constraint is simply skipped, as for any other ill-formed shape).
    pub(crate) pre_binding_failures: Vec<PreBindingFailure>,
    /// (sq-5q76d) An explicit `sh:conformanceDisallows` severity set
    /// declared in the shapes graph (on any `sh:ValidationReport` node, SHACL 1.2
    /// Core §3.9). When present it OVERRIDES the default disallowed set
    /// ({Violation, Warning, Info}) used to compute `ValidationReport::conforms`,
    /// so e.g. a graph that only disallows `sh:Violation` conforms despite a
    /// `sh:Warning` result (`core/validation-reports/conformance-disallows-001`).
    /// `None` ⇒ the default set applies.
    pub(crate) conformance_disallows: Option<Vec<String>>,
    /// (sq-11a) Ill-formed shapes-graph CONSTRUCTS discovered at parse:
    /// a construct that violates the SHACL syntax rules (an unparsable `sh:path`,
    /// a non-integer `sh:minCount`, a malformed SHACL list, a literal where a
    /// shape or IRI is required, …). The lenient [`crate::validate`] skips each
    /// such construct exactly as before (this vec only RECORDS the skip);
    /// [`crate::validate_strict`] reports them as a failure (the W3C test-suite
    /// `sht:Failure` outcome). Empty for a well-formed shapes graph.
    pub(crate) ill_formed: Vec<IllFormedConstruct>,
    /// How many of `ill_formed` leave no part of the shapes out: those about the parameters of
    /// constraint components, and those of [`Self::record_applied`].
    ill_formed_but_applied: usize,
    /// Whether a path or expression beyond the [`crate::expansion`] limits was left out.
    /// Nothing may then depend on a node conforming.
    pub(crate) incomplete: bool,
    /// The constraints from the second and later values of components' sole parameters.
    further_constraints: usize,
    /// The list triples read so far, against [`crate::expansion::list_allowance`].
    list_triples: usize,
    #[cfg(feature = "shacl-af")]
    pub(crate) derivations: crate::derived::Derivations,
}

/// A SHACL-SPARQL processing failure: an admission violation recorded during
/// parsing, or a solution-declared failure recorded during strict validation.
/// [`ShapesModel::pre_binding_failures`] contains only the parse-time records.
#[derive(Debug, Clone)]
pub struct PreBindingFailure {
    /// The constraint or validator node associated with the failure.
    pub node: Term,
    /// A human-readable explanation of the processing failure.
    pub message: String,
}

/// (sq-11a) One ill-formed shapes-graph construct recorded at parse:
/// the node carrying it, the SHACL predicate whose value violates the SHACL
/// syntax rules, and why. See [`ShapesModel::ill_formed`].
#[derive(Debug, Clone)]
pub struct IllFormedConstruct {
    /// The shapes-graph node carrying the ill-formed construct (usually the shape).
    pub node: Term,
    /// The full IRI of the SHACL predicate whose value is ill-formed (e.g. `sh:minCount`).
    pub predicate: String,
    /// A human-readable explanation (the violated syntax rule).
    pub message: String,
}

impl ShapesModel {
    pub fn parse(shapes_graph: &Graph) -> ShapesModel {
        Self::parse_as(shapes_graph, SeverityPolicy::Shacl12)
    }

    /// Whether the `rdfs:subClassOf` triples of the shapes graph count too when a node of the
    /// data graph is checked for its class: the parameter `subClassOfInShapesGraph` of
    /// SHACL 1.2 Core. Without it only those of the data graph count.
    ///
    /// This applies wherever SHACL itself looks at classes (`sh:targetClass`, implicit class
    /// targets, `sh:class`, `sh:rootClass`, `shnex:instancesOf`), in validation and in the
    /// rules that run with this model. The `rdf:type` triples always come from the data
    /// graph, and a property path or a SPARQL query of a shape sees the data graph as it is.
    ///
    /// ```
    /// use sparq_shacl::{validate_with_model, ShapesModel};
    ///
    /// let data = sparq_core::Graph::load_str("<urn:rex> a <urn:Dog> .", "turtle")?;
    /// let shapes = sparq_core::Graph::load_str(
    ///     "@prefix sh: <http://www.w3.org/ns/shacl#> .
    ///      <urn:Dog> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <urn:Animal> .
    ///      <urn:S> sh:targetClass <urn:Animal> ;
    ///        sh:property [ sh:path <urn:name> ; sh:minCount 1 ] .",
    ///     "turtle")?;
    /// let model = ShapesModel::parse(&shapes);
    /// assert!(validate_with_model(&data, &model).conforms);
    /// let model = model.with_sub_class_of_in_shapes_graph(true);
    /// assert!(!validate_with_model(&data, &model).conforms);
    /// # Ok::<(), String>(())
    /// ```
    #[must_use]
    pub fn with_sub_class_of_in_shapes_graph(mut self, on: bool) -> ShapesModel {
        self.sub_class_of_in_shapes_graph = on;
        self
    }

    /// `data` as the shapes see it.
    pub(crate) fn view<'g>(&'g self, data: &'g Graph) -> GraphView<'g> {
        let shapes = self.sub_class_of_in_shapes_graph.then_some(&self.source);
        GraphView::new(data).with_classes_of(shapes)
    }

    /// [`Self::parse`] under the syntax rules of the given SHACL version.
    pub(crate) fn parse_as(shapes_graph: &Graph, version: SeverityPolicy) -> ShapesModel {
        let g = GraphView::new(shapes_graph);
        crate::expansion::take_exceeded();
        crate::expansion::take_left_out();
        let mut m = crate::expansion::shared(&g, || Self::parse_graph(shapes_graph, version));
        m.note_limits();
        m
    }

    /// Records what the [`crate::expansion`] limits left out.
    fn note_limits(&mut self) {
        self.incomplete |= crate::expansion::take_exceeded();
        if let Some((node, predicate)) = crate::expansion::take_left_out() {
            self.ill_formed.push(IllFormedConstruct {
                node,
                predicate: match predicate {
                    Term::NamedNode(p) => p.into_string(),
                    other => other.to_string(),
                },
                message: "the shapes use the same long texts too often to read them all".into(),
            });
        } else if self.incomplete && self.ill_formed.is_empty() {
            self.ill_formed.push(IllFormedConstruct {
                node: oxrdf::NamedNode::new_unchecked(sh("ShapesGraph")).into(),
                predicate: sh("shapesGraph"),
                message: "the shapes use the same parts too often to read them all".into(),
            });
        }
    }

    /// A model without shapes.
    fn new(source: Graph) -> ShapesModel {
        ShapesModel {
            shapes: Vec::new(),
            source,
            sub_class_of_in_shapes_graph: false,
            #[cfg(feature = "shacl-af")]
            rule_entailment: false,
            by_node: FxHashMap::default(),
            records: None,
            reified: Default::default(),
            property_shapes: Default::default(),
            shape_classes: Default::default(),
            expression_nodes: Default::default(),
            targeted: Vec::new(),
            sparql: Vec::new(),
            computed: Vec::new(),
            deactivations: Default::default(),
            completed: 0,
            components: Vec::new(),
            parameter_index: FxHashMap::default(),
            path_validators: Vec::new(),
            path_validator_ids: Default::default(),
            path_checked: Default::default(),
            by_types_nodes: Default::default(),
            #[cfg(feature = "shacl-af")]
            expressions: Vec::new(),
            pre_binding_failures: Vec::new(),
            conformance_disallows: None,
            ill_formed: Vec::new(),
            ill_formed_but_applied: 0,
            incomplete: false,
            further_constraints: 0,
            list_triples: 0,
            #[cfg(feature = "shacl-af")]
            derivations: Default::default(),
        }
    }

    fn parse_graph(shapes_graph: &Graph, version: SeverityPolicy) -> ShapesModel {
        let g = GraphView::new(shapes_graph);
        let mut m = Self::new(shapes_graph.fork());
        m.conformance_disallows = parse_conformance_disallows(&g);
        m.reified = g
            .triples(None, Some(RDF_REIFIES), None)
            .into_iter()
            .filter_map(|[_, _, o]| match o {
                Term::Triple(t) => Some(t.subject),
                _ => None,
            })
            .collect();

        // SHACL §6: discover SPARQL-based constraint components FIRST, so
        // shape parsing can activate them against the parameter predicates a shape uses.
        // (sq-0mjfd) A component validator with an unsound pre-binding is
        // recorded as a failure (surfaced by `validate_strict`).
        m.components =
            discover_components(&g, version, &mut m.pre_binding_failures, &mut m.ill_formed);
        m.ill_formed_but_applied = m.ill_formed.len();
        for (c, component) in m.components.iter().enumerate() {
            for (p, parameter) in component.parameters.iter().enumerate() {
                if let Some(predicate) = g.pred_id(&parameter.predicate) {
                    m.parameter_index.entry(predicate).or_default().push((c, p));
                }
            }
        }

        // Unsupported entailment declarations remain strict failures. With
        // shacl-af, recognized SHACL 1.2 rule regimes execute before validation.
        for [s, _, o] in g.triples(None, Some(&sh("entailment")), None) {
            #[cfg(feature = "shacl-af")]
            if o == Term::NamedNode(oxrdf::NamedNode::new_unchecked(sh("RulesEntailment")))
                || g.is_instance_of(&o, &Term::NamedNode(oxrdf::NamedNode::new_unchecked(sh("RuleSet"))))
            {
                m.rule_entailment = true;
                continue;
            }
            m.record_ill_formed(
                &s,
                "entailment",
                format!(
                    "unsupported entailment regime {}",
                    o
                ),
            );
        }

        // Shape discovery: every node that the definition of a shape in SHACL 1.2 Core names,
        // except the values of other shapes, which are read with those.
        let mut roots = g.instances_of(&iri(&sh("NodeShape")));
        let property_shapes = g.instances_of(&iri(&sh("PropertyShape")));
        roots.extend(property_shapes.iter().cloned());
        m.property_shapes = property_shapes.into_iter().collect();
        let typed_shapes: FxHashSet<Term> = roots.iter().cloned().collect();
        // `sh:ShapeClass` is a subclass of both `sh:NodeShape` and `rdfs:Class`.
        let mut shape_classes = g.instances_of(&iri(&sh("ShapeClass")));
        roots.extend(shape_classes.iter().cloned());
        for pred in [
            "targetNode",
            "targetClass",
            "targetSubjectsOf",
            "targetObjectsOf",
            "targetWhere",
        ] {
            roots.extend(g.subjects_of(&sh(pred)));
        }
        // A condition is a shape even when its owner is an inference rule.
        roots.extend(
            g.objects_of(&sh("condition"))
                .into_iter()
                .filter(|condition| matches!(condition, Term::NamedNode(_) | Term::BlankNode(_))),
        );
        // Implicit class targets: a shape that is also a class. The shapes graph can declare
        // its type, such as `owl:Class`, to be a subclass of `rdfs:Class`.
        let (typed, others): (Vec<Term>, Vec<Term>) = g
            .instances_of(&iri(RDFS_CLASS))
            .into_iter()
            .partition(|class| typed_shapes.contains(class));
        shape_classes.extend(typed);
        for class in crate::view::dedup(shape_classes.clone()) {
            if matches!(class, Term::BlankNode(_)) {
                m.ill_formed.push(IllFormedConstruct {
                    node: class,
                    predicate: RDF_TYPE.to_string(),
                    message: "a shape that is also a class must be an IRI".to_string(),
                });
            }
        }
        // A node with the type `rdfs:Class` itself needs no other type to be read as a shape.
        shape_classes.extend(others.into_iter().filter(|c| g.has_type(c, RDFS_CLASS)));
        roots.extend(shape_classes.iter().cloned());
        m.shape_classes = shape_classes.into_iter().collect();
        // Whatever has a parameter is a shape. The data can name it with `sh:shape`, and an
        // expression can compute its name, so nothing in this graph needs to refer to it.
        let custom = m.components.iter().flat_map(|c| &c.parameters);
        let parameters = BUILT_IN_PARAMETERS.iter().map(|name| sh(name));
        for predicate in parameters.chain(custom.map(|p| p.predicate.clone())) {
            let subjects = g.subjects_of(&predicate).into_iter();
            roots.extend(subjects.filter(|node| matches!(node, Term::NamedNode(_))));
        }

        for root in crate::view::dedup(roots) {
            m.shape_id(&g, &root);
        }

        // Custom bodies can contain inline shapes even when the call site does not.
        for [_, _, body] in g.triples(None, Some(&sh("bodyExpression")), None) {
            m.register_expression_shapes(shapes_graph, &body);
        }

        m.complete_shapes(shapes_graph);

        // Validation entry points: shapes with targets.
        m.targeted = (0..m.shapes.len())
            .filter(|&i| !m.shapes[i].targets.is_empty())
            .collect();
        m.record_broken_rules(&g);
        m.check_parameter_values(&g);
        m.path_validator_ids = Default::default();
        m.path_checked = Default::default();
        #[cfg(feature = "shacl-af")]
        {
            m.derivations = crate::derived::Derivations::of(&m);
        }
        m
    }

    /// "Shapes that do not conform with the constraints declared for the parameters are
    /// ill-formed": checks the parameter values that shapes give to constraint components
    /// against the declarations, as far as [`is_value_check`] constraints decide it.
    fn check_parameter_values(&mut self, g: &GraphView) {
        if self.components.is_empty() {
            return;
        }
        let already_recorded = self.ill_formed.len();
        let unconstrained: FxHashSet<Id> = ["path", "optional", "name", "description", "order"]
            .map(sh)
            .iter()
            .map(String::as_str)
            .chain([RDF_TYPE])
            .filter_map(|predicate| g.pred_id(predicate))
            .collect();
        // One shape per constrained declaration node, with nothing but its value checks.
        let mut declarations = Self::new(self.source.fork());
        let mut members_read = 0;
        'components: for component in &self.components {
            for parameter in &component.parameters {
                // Built-in parameters have their own syntax rules, and vocabularies that
                // declare them can be stricter.
                let built_in = parameter.predicate.strip_prefix(SH);
                if built_in.is_some_and(|name| BUILT_IN_PARAMETERS.contains(&name)) {
                    continue;
                }
                for node in &parameter.nodes {
                    if declarations.by_node.contains_key(node)
                        || g.predicate_ids(node).is_subset(&unconstrained)
                    {
                        continue;
                    }
                    // Declarations can share a list, and each reads it.
                    let within_limit = ["datatype", "nodeKind", "languageIn", "in"]
                        .iter()
                        .flat_map(|list| g.objects(node, &sh(list)))
                        .all(|list| {
                            let members = g.list(&list).len();
                            crate::expansion::count(&mut members_read, members, g)
                        });
                    if !within_limit {
                        self.ill_formed.push(IllFormedConstruct {
                            node: node.clone(),
                            predicate: sh("parameter"),
                            message: "the parameter declarations list too many values to check"
                                .to_string(),
                        });
                        break 'components;
                    }
                    let mut shape = Shape::new(node.clone());
                    shape.path = Some(Path::Predicate(parameter.predicate.clone()));
                    shape.deactivated = g.objects(node, &sh("deactivated")).iter().any(
                        |o| !matches!(o, Term::Literal(l) if matches!(l.value(), "false" | "0")),
                    );
                    let mut constraints = self.constraints_of(node);
                    declarations.parse_value_ranges(g, node, &mut constraints);
                    declarations.parse_value_sets(g, node, &mut constraints);
                    constraints.finish(g, node, &mut shape);
                    // Parsing evaluates only these.
                    let kept: Vec<bool> = shape.components.iter().map(is_value_check).collect();
                    let mut keep = kept.iter();
                    shape.components.retain(|_| *keep.next().unwrap());
                    let mut keep = kept.iter();
                    shape.component_meta.retain(|_| *keep.next().unwrap());
                    let id = declarations.shapes.len();
                    declarations.by_node.insert(node.clone(), id);
                    declarations.shapes.push(shape);
                }
            }
        }
        // A declaration that is also in `self.shapes` has these on record already.
        self.ill_formed.extend(
            declarations
                .ill_formed
                .iter()
                .filter(|construct| !self.by_node.contains_key(&construct.node))
                .cloned(),
        );

        let mut uses: Vec<(&Term, &ComponentParameter)> = Vec::new();
        for shape in &self.shapes {
            let mut previous = None;
            for occurrence in &shape.components {
                let Component::CustomSparql {
                    component, args, ..
                } = occurrence
                else {
                    continue;
                };
                // The occurrences for the values of a sole parameter are adjacent.
                if previous.replace(*component) == Some(*component) {
                    continue;
                }
                let parameters = &self.components[*component].parameters;
                uses.extend(args.iter().map(|(p, _)| (&shape.node, &parameters[*p])));
            }
        }
        let violations = crate::eval::violating(
            &declarations,
            uses.into_iter().map(|(node, parameter)| {
                let ids = parameter.nodes.iter();
                let ids = ids.filter_map(|n| declarations.by_node.get(n).copied());
                ((node, parameter), node, ids)
            }),
        );
        for (node, parameter) in violations {
            self.ill_formed.push(IllFormedConstruct {
                node: node.clone(),
                predicate: parameter.predicate.clone(),
                message: format!(
                    "the value of <{}> violates the constraints that its parameter declares",
                    parameter.predicate
                ),
            });
        }
        self.ill_formed_but_applied += self.ill_formed.len() - already_recorded;
    }

    /// The shapes-graph nodes for which `sh:closed sh:ByTypes` allows `property`,
    /// by the `collectProperties` algorithm of SHACL 1.2 §4.8.1 read backwards.
    /// A node allows the paths of its property shapes. A class also allows what its
    /// superclasses and the shapes that target it do, and a node shape what the
    /// shapes that it names via `sh:node` do.
    pub(crate) fn by_types_nodes(&self, property: &str) -> Arc<FxHashSet<Term>> {
        if let Some(nodes) = self.by_types_nodes.lock().unwrap().get(property) {
            return nodes.clone();
        }
        let g = GraphView::new(&self.source);
        let path = iri(property);
        let mut pending: Vec<Term> = g
            .subjects(&sh("path"), &path)
            .iter()
            .filter(|shape| g.object(shape, &sh("path")).as_ref() == Some(&path))
            .flat_map(|shape| g.subjects(&sh("property"), shape))
            .collect();
        let shape_class = iri(&sh("ShapeClass"));
        let [class, node_shape] = [iri(RDFS_CLASS), iri(&sh("NodeShape"))];
        let is_a = |node: &Term, kind| {
            g.is_instance_of(node, kind) || g.is_instance_of(node, &shape_class)
        };
        let mut nodes = FxHashSet::default();
        while let Some(node) = pending.pop() {
            if nodes.insert(node.clone()) {
                let mut classes = g.subjects(RDFS_SUBCLASS_OF, &node);
                classes.extend(g.objects(&node, &sh("targetClass")));
                pending.extend(classes.into_iter().filter(|c| is_a(c, &class)));
                let shapes = g.subjects(&sh("node"), &node).into_iter();
                pending.extend(shapes.filter(|s| is_a(s, &node_shape)));
            }
        }
        let nodes = Arc::new(nodes);
        let mut known = self.by_types_nodes.lock().unwrap();
        known.insert(property.to_string(), nodes.clone());
        nodes
    }

    /// (sq-0mjfd) The SHACL-SPARQL pre-binding FAILURES discovered while
    /// parsing this shapes graph: a `sh:sparql` constraint or constraint-component
    /// validator whose query the pre-binding rules forbid (MINUS / VALUES /
    /// SERVICE / AS re-binding
    /// one). A conformant processor MUST signal a *failure* for these (W3C SHACL
    /// §3.4); [`crate::validate_strict`] returns an `Err` when this is non-empty.
    /// Empty in the common (well-formed) case.
    pub fn pre_binding_failures(&self) -> &[PreBindingFailure] {
        &self.pre_binding_failures
    }

    /// (sq-11a) The ill-formed shapes-graph CONSTRUCTS discovered while
    /// parsing this shapes graph — constructs that violate the SHACL syntax rules
    /// (an unparsable `sh:path`, a non-integer `sh:minCount`, a malformed SHACL
    /// list, a literal where a shape or IRI is required, …). The lenient
    /// [`crate::validate`] SKIPS each such construct (unchanged policy; this only
    /// records the skip) and (sq-c1v3e) surfaces each record as a
    /// [`crate::ShapeDiagnostic`] on the report; [`crate::validate_strict`]
    /// returns an `Err` when this is non-empty — the W3C test-suite `sht:Failure`
    /// outcome. Empty for a well-formed shapes graph. Detection is parse-time and
    /// construct-local; it is NOT a full SHACL-of-SHACL syntax check (README).
    pub fn ill_formed(&self) -> &[IllFormedConstruct] {
        &self.ill_formed
    }

    /// Whether a limit left out a part of the shapes graph, because its shapes use the same
    /// lists, texts, paths or queries too often. A report of [`crate::validate`] for such a
    /// model never conforms, and [`crate::validate_strict`] refuses it.
    pub fn is_incomplete(&self) -> bool {
        self.incomplete
    }

    /// Whether an ill-formed construct or a rejected query makes the verdicts of shapes
    /// unreliable. What is reported and applied nevertheless does not count.
    pub(crate) fn has_unreliable_shapes(&self) -> bool {
        self.ill_formed.len() > self.ill_formed_but_applied || !self.pre_binding_failures.is_empty()
    }

    /// (sq-11a) Records one ill-formed construct (see [`Self::ill_formed`]).
    fn record_ill_formed(&mut self, node: &Term, pred: &str, message: String) {
        self.ill_formed.push(IllFormedConstruct {
            node: node.clone(),
            predicate: sh(pred),
            message,
        });
    }

    /// The same for a construct that is applied as if it were well-formed.
    fn record_applied(&mut self, node: &Term, pred: &str, message: String) {
        self.record_ill_formed(node, pred, message);
        self.ill_formed_but_applied += 1;
    }

    /// (sq-11a) Syntax-rule check for a predicate whose value must be an
    /// IRI or (SHACL 1.2) a well-formed SHACL list of IRIs (`sh:datatype` /
    /// `sh:nodeKind` / `sh:uniqueValuesFor` / `sh:class`). Records an ill-formed
    /// construct for anything else; never alters what the caller builds.
    ///
    /// Returns the terms that `o` denotes: itself, or the members of its list.
    /// Empty for anything else, and for a list that [`Self::list`] refuses.
    fn iri_or_iri_list(&mut self, g: &GraphView, node: &Term, pred: &str, o: &Term) -> Vec<Term> {
        match o {
            Term::NamedNode(_) => return vec![o.clone()],
            Term::BlankNode(_) => {
                let Some((members, well_formed)) = self.list(g, node, pred, o) else {
                    return Vec::new();
                };
                if !well_formed {
                    self.record_ill_formed(
                        node,
                        pred,
                        format!(
                            "the value of sh:{} must be an IRI or a well-formed SHACL list of IRIs",
                            pred
                        ),
                    );
                } else if !members.iter().all(|m| matches!(m, Term::NamedNode(_))) {
                    self.record_ill_formed(
                        node,
                        pred,
                        format!("every member of the sh:{} list must be an IRI", pred),
                    );
                }
                return members;
            }
            _ => self.record_ill_formed(
                node,
                pred,
                format!("the value of sh:{} must be an IRI, got a literal", pred),
            ),
        }
        Vec::new()
    }

    /// The members of the list at `head`, the value of `pred`, and whether it is a
    /// well-formed SHACL list. Many shapes can name one list and each reads it, so
    /// this records the constraint as left out once they have read too much.
    fn list(
        &mut self,
        g: &GraphView,
        node: &Term,
        pred: &str,
        head: &Term,
    ) -> Option<(Vec<Term>, bool)> {
        let list = self.read_list(g, head);
        if list.is_none() {
            crate::expansion::exceed();
            self.record_ill_formed(
                node,
                pred,
                "the shapes use the same lists too often to read them all".to_string(),
            );
        }
        list
    }

    fn read_list(&mut self, g: &GraphView, head: &Term) -> Option<(Vec<Term>, bool)> {
        let left = crate::expansion::list_allowance(g).checked_sub(self.list_triples)?;
        let list = g.list_within(head, left);
        self.list_triples = match &list {
            Some((_, _, read)) => self.list_triples + read,
            None => usize::MAX, // no shorter list after this one either
        };
        list.map(|(members, well_formed, _)| (members, well_formed))
    }

    /// (sq-c1v3e) Syntax-rule check for the count/length parameters
    /// (`sh:minCount` / `sh:maxCount` / `sh:minLength` / `sh:maxLength` /
    /// `sh:minListLength` / `sh:maxListLength` / `sh:qualifiedMinCount` /
    /// `sh:qualifiedMaxCount`): the value must be a literal with DATATYPE
    /// `xsd:integer` and an integer lexical form — `"3"^^xsd:string` is
    /// integer-lexical but ill-formed (bare Turtle `3` types as `xsd:integer`, so
    /// ordinary shapes graphs — including every W3C-suite fixture — are
    /// unaffected). An integer that is no `u64` is recorded too where leaving the
    /// constraint out is wrong. Records only; never alters what the caller builds.
    fn check_integer_literal(&mut self, node: &Term, pred: &str, o: &Term) {
        let well_formed = matches!(o, Term::Literal(l)
            if l.datatype().as_str() == XSD_INTEGER && is_integer_lexical(l.value()));
        if !well_formed {
            self.record_ill_formed(
                node,
                pred,
                format!("the value of sh:{} must be an xsd:integer-typed literal", pred),
            );
        } else if count(o).is_none() {
            // Without a limit that fits, the constraint is left out. That is right for a
            // negative least count and a huge greatest one, which hold for every node.
            let negative = matches!(o, Term::Literal(l) if l.value().starts_with('-'));
            let greatest = pred.to_ascii_lowercase().contains("max");
            let message = match (negative, greatest) {
                (true, true) => "must not be negative",
                (true, false) if pred == "minListLength" => "must not be negative",
                (false, false) => "is too large",
                _ => return,
            };
            self.record_ill_formed(node, pred, format!("the value of sh:{pred} {message}"));
        }
    }

    /// (sq-11a) Syntax-rule check for a shape-valued object (`sh:not` /
    /// `sh:node` / `sh:property` / an `sh:and` list member, …): a shape is an IRI
    /// or blank node, never a literal. Records only; the caller still interns the
    /// degenerate shape (which validates nothing) exactly as before.
    fn check_shape_ref(&mut self, node: &Term, pred: &str, o: &Term) {
        if matches!(o, Term::Literal(_)) {
            self.record_ill_formed(
                node,
                pred,
                format!(
                    "the value of sh:{} must be a shape (an IRI or blank node), got a literal",
                    pred
                ),
            );
        }
    }

    /// Intern a shape or rule's conditions and their shape-class superclasses.
    pub(crate) fn condition_ids(&mut self, g: &GraphView, owner: &Term) -> Vec<usize> {
        for condition in g.objects(owner, &sh("condition")) {
            if !matches!(condition, Term::NamedNode(_) | Term::BlankNode(_)) {
                self.record_ill_formed(owner, "condition", "expected a shape".into());
            }
        }
        condition_terms(g, owner)
            .iter()
            .map(|condition| self.shape_id(g, condition))
            .collect()
    }

    /// (sq-5q76d) The shapes-graph-declared `sh:conformanceDisallows`
    /// severity set (full IRIs), or `None` when the graph declares none (the
    /// default {Violation, Warning, Info} then applies). Used by
    /// [`crate::validate_with_model`] to compute `ValidationReport::conforms`.
    pub fn conformance_disallows(&self) -> Option<&[String]> {
        self.conformance_disallows.as_deref()
    }

    /// Completes the shapes that were read since the last call: what can only be read when
    /// every shape has its id. A node expression can check any declared shape.
    fn complete_shapes(&mut self, shapes_graph: &Graph) {
        let g = GraphView::new(shapes_graph);
        let first = self.completed;
        #[cfg(feature = "shacl-af")]
        let (mut expressions, mut switches) = (Vec::new(), Vec::new());
        // The expressions that can deactivate a constraint. Constraints can share one.
        let mut seen: FxHashSet<Term> = FxHashSet::default();
        // An expression can hold new shapes, with expressions of their own.
        while self.completed < self.shapes.len() {
            let sid = self.completed;
            self.completed += 1;
            #[cfg_attr(not(feature = "shacl-af"), allow(unused_mut))]
            let mut deactivations = self.deactivations_of(sid);
            for predicate in EXPRESSION_PREDICATES {
                for expr in self.expressions_of(&g, sid, predicate) {
                    #[cfg(not(feature = "shacl-af"))]
                    {
                        let _ = expr;
                        self.record_expression(sid, predicate, NEEDS_FEATURE);
                    }
                    #[cfg(feature = "shacl-af")]
                    {
                        self.register_expression_shapes(shapes_graph, &expr);
                        let node = &self.shapes[sid].node;
                        let meta = ComponentMeta::of_statement(&g, node, &sh(predicate), &expr);
                        deactivations.extend_from_slice(&meta.deactivated_by);
                        expressions.push((sid, *predicate, expr, meta));
                    }
                }
            }
            for expr in deactivations {
                if self.deactivations.contains_key(&expr) || !seen.insert(expr.clone()) {
                    continue;
                }
                if is_query_expression(&g, &expr) {
                    if let Some(idx) = self.intern_select_expr(&g, &expr) {
                        self.deactivations.insert(expr, idx);
                    }
                    continue;
                }
                #[cfg(not(feature = "shacl-af"))]
                self.record_deactivation(&expr, NEEDS_FEATURE);
                #[cfg(feature = "shacl-af")]
                {
                    self.register_expression_shapes(shapes_graph, &expr);
                    switches.push(expr);
                }
            }
        }
        self.link_siblings(first);
        #[cfg(feature = "shacl-af")]
        {
            for (sid, predicate, expr, meta) in expressions {
                match crate::node_expr::parse_node_expr(&g, self, &expr) {
                    Some(parsed) => self.attach_expression(sid, predicate, &expr, meta, parsed),
                    None => self.record_expression(sid, predicate, "is unsupported or ill-formed"),
                }
            }
            for expr in switches {
                match crate::node_expr::parse_node_expr(&g, self, &expr) {
                    Some(parsed) => {
                        self.deactivations.insert(expr, self.computed.len());
                        self.computed.push(Computed::Expression(parsed));
                    }
                    None => self.record_deactivation(&expr, "is unsupported or ill-formed"),
                }
            }
        }
        for (node, predicate, message) in crate::expansion::take_notes() {
            self.record_ill_formed(&node, predicate, message.into());
        }
    }

    fn record_expression(&mut self, sid: usize, predicate: &str, why: &str) {
        let node = self.shapes[sid].node.clone();
        let message = format!("the sh:{predicate} node expression {why}");
        self.record_ill_formed(&node, predicate, message);
    }

    fn record_deactivation(&mut self, expr: &Term, why: &str) {
        let message = format!("the node expression that can deactivate a constraint {why}");
        self.record_ill_formed(expr, "deactivated", message);
    }

    /// The node expressions that can deactivate single constraints of the shape `sid`.
    fn deactivations_of(&self, sid: usize) -> Vec<Term> {
        let shape = &self.shapes[sid];
        let metas = [
            &shape.component_meta,
            &shape.qualified_min_meta,
            &shape.qualified_max_meta,
        ];
        let annotations = metas.into_iter().flatten().flat_map(|m| &m.deactivated_by);
        let queries = shape.components.iter().filter_map(|c| match c {
            Component::Sparql(idx) => self.sparql[*idx].deactivated_by.as_ref(),
            _ => None,
        });
        annotations.chain(queries).cloned().collect()
    }

    /// The indexes in `computed` of those of the expressions `by` that can be evaluated. `by`
    /// are the `deactivated_by` of a constraint.
    pub(crate) fn deactivations<'a>(
        &'a self,
        by: impl IntoIterator<Item = &'a Term> + 'a,
    ) -> impl Iterator<Item = usize> + 'a {
        by.into_iter()
            .filter_map(|expr| self.deactivations.get(expr).copied())
    }

    /// The values of `predicate` that are parsed as node expressions once all shapes are read.
    /// [`Self::parse_shape`] reads the constants and the SPARQL-based expressions.
    fn expressions_of(&self, g: &GraphView, sid: usize, predicate: &str) -> Vec<Term> {
        let mut values = g.objects(&self.shapes[sid].node, &sh(predicate));
        match predicate {
            "expression" | "nodeByExpression" => return values,
            "targetNode" => {}
            // At most one value.
            _ => values.truncate(1),
        }
        values.retain(|v| matches!(v, Term::BlankNode(_)) && !is_query_expression(g, v));
        values
    }

    #[cfg(feature = "shacl-af")]
    fn attach_expression(
        &mut self,
        sid: usize,
        predicate: &str,
        expr: &Term,
        meta: ComponentMeta,
        parsed: crate::node_expr::NodeExpr,
    ) {
        if matches!(predicate, "expression" | "nodeByExpression") {
            let idx = self.expressions.len();
            self.expressions.push((expr.clone(), parsed));
            let component = match predicate {
                "expression" => Component::Expression(idx),
                _ => Component::NodeByExpression(idx),
            };
            let shape = &mut self.shapes[sid];
            shape.components.push(component);
            // The vectors stay parallel to `components`.
            shape.component_meta.push(meta);
            shape.qualified_min_meta.push(ComponentMeta::default());
            shape.qualified_max_meta.push(ComponentMeta::default());
            return;
        }
        let idx = self.computed.len();
        self.computed.push(Computed::Expression(parsed));
        let shape = &mut self.shapes[sid];
        match predicate {
            "targetNode" => shape.targets.push(Target::Sparql(idx)),
            "values" => shape.value_expr = Some(idx),
            "defaultValue" => shape.default_expr = Some(idx),
            _ => shape.deactivated_expr = Some(idx),
        }
    }

    /// Gives the qualified value shapes below the shapes from `first` on their siblings: the
    /// qualified shapes of the other property shapes that share a parent.
    fn link_siblings(&mut self, first: usize) {
        for parent in first..self.shapes.len() {
            let children = self.shapes[parent].property_children.clone();
            if children.len() < 2 {
                continue;
            }
            let mut quals: Vec<(usize, usize)> = Vec::new(); // (child, its qualified shape)
            for &c in &children {
                quals.extend(
                    self.shapes[c]
                        .components
                        .iter()
                        .filter_map(|comp| match comp {
                            Component::Qualified { shape, .. } => Some((c, *shape)),
                            _ => None,
                        }),
                );
            }
            let quals: Arc<[(usize, usize)]> = quals.into();
            for child in children {
                for comp in &mut self.shapes[child].components {
                    if let Component::Qualified { siblings, .. } = comp {
                        *siblings = quals.clone();
                    }
                }
            }
        }
    }

    /// (sq-mue75) Registers the inline filter/function shapes a
    /// standalone node expression references (the public `eval_node_expression`
    /// seam): the same on-demand inline-shape registration the `sh:expression`
    /// constraint parse does, so a `findFirst`/`matchAll`/`nodesMatching`/
    /// `filterShape` over an anonymous `[ … ]` shape resolves at eval time.
    pub(crate) fn register_node_expr_shapes(&mut self, shapes_graph: &Graph, expr: &Term) {
        crate::expansion::shared(&GraphView::new(shapes_graph), || {
            self.register_expression_shapes(shapes_graph, expr);
            self.complete_shapes(shapes_graph);
        });
    }

    /// Walks an expression term registering inline `sh:filterShape` / function
    /// filter shapes (`shnex:`/`sh:` `findFirst`/`matchAll`/`nodesMatching`) as
    /// shapes so they resolve. Each node is walked once per model.
    fn register_expression_shapes(&mut self, shapes_graph: &Graph, expr: &Term) {
        const SHNEX: &str = "http://www.w3.org/ns/shacl-node-expr#";
        let g = GraphView::new(shapes_graph);
        let predicates: Vec<String> = ["filterShape", "findFirst", "matchAll", "nodesMatching"]
            .into_iter()
            .flat_map(|local| [format!("{SHNEX}{local}"), sh(local)])
            .collect();
        let mut pending = vec![expr.clone()];
        while let Some(term) = pending.pop() {
            if matches!(term, Term::Literal(_)) || !self.expression_nodes.insert(term.clone()) {
                continue;
            }
            for pred in &predicates {
                if let Some(shape_term) = g.object(&term, pred) {
                    self.read_shape(shapes_graph, &shape_term);
                }
            }
            // Nested operand expressions and list members, first one on top.
            for (_, operand) in g.predicate_objects(&term).into_iter().rev() {
                if matches!(operand, Term::BlankNode(_)) {
                    pending.push(operand);
                }
            }
        }
    }

    pub fn by_node(&self, node: &Term) -> Option<usize> {
        self.by_node.get(node).copied()
    }

    /// (sq-mk9n, `shacl-af`) Ensures `node` is parsed as a shape and
    /// returns its id, parsing it on demand from `shapes_graph` if it was not
    /// discovered by top-level root discovery. SHACL-AF node-expression *filter
    /// shapes* (`sh:filterShape`, `shnex:findFirst`/`matchAll`/`nodesMatching`)
    /// may be **inline anonymous** shapes (e.g. `[ sh:minInclusive 3 ]`) that
    /// carry no `rdf:type`/target, so they are not roots; this lets the function
    /// registry register such a shape and then check conformance against it.
    /// `None` only if `node` is a literal (literals are never shapes).
    #[cfg(feature = "shacl-af")]
    pub(crate) fn ensure_shape(&mut self, shapes_graph: &Graph, node: &Term) -> Option<usize> {
        crate::expansion::shared(&GraphView::new(shapes_graph), || {
            let id = self.read_shape(shapes_graph, node);
            self.complete_shapes(shapes_graph);
            id
        })
    }

    /// As [`Self::ensure_shape`], but leaves the shape to [`Self::complete_shapes`].
    fn read_shape(&mut self, shapes_graph: &Graph, node: &Term) -> Option<usize> {
        if matches!(node, Term::Literal(_)) {
            return None;
        }
        if let Some(id) = self.by_node(node) {
            return Some(id);
        }
        let g = GraphView::new(shapes_graph);
        let before = crate::expansion::take_exceeded();
        let id = self.shape_id(&g, node);
        self.note_limits();
        if before {
            crate::expansion::exceed();
        }
        Some(id)
    }

    /// The id of the shape rooted at `node`, parsing it and the shapes it
    /// refers to on first sight.
    fn shape_id(&mut self, g: &GraphView, node: &Term) -> usize {
        let at = self.record_counts();
        if let Some(&id) = self.by_node.get(node) {
            if let Some(records) = &mut self.records {
                records.refer(id, at);
            }
            return id;
        }
        // Every shape reachable from here gets its id first, depth first in
        // the order `parse_shape` refers to them. The parse below then finds
        // each reference registered, cyclic ones included.
        let first = self.shapes.len();
        let mut referrers = Vec::new();
        let mut pending = vec![(node.clone(), first)];
        // Once a limit is hit, which the caller reports, the shapes left get no constraints.
        let limits = crate::limits::Limits::current();
        while let Some((node, referrer)) = pending.pop() {
            // The first one always gets its id.
            if self.shapes.len() > first && limits.stopped(0) {
                break;
            }
            if self.by_node.contains_key(&node) {
                continue;
            }
            let id = self.shapes.len();
            let refs = self.shape_refs(g, &node).into_iter().rev();
            pending.extend(refs.map(|child| (child, id)));
            referrers.push(referrer);
            self.by_node.insert(node.clone(), id);
            self.shapes.push(Shape::new(node));
        }
        let batch = first..self.shapes.len();
        let outer = self.records.replace(RecordOrder::new(referrers, first));
        for id in batch {
            if limits.stopped(0) {
                self.records = outer;
                crate::expansion::exceed();
                return first;
            }
            let at = self.record_counts();
            if let Some(records) = &mut self.records {
                records.start_shape(at);
            }
            let node = self.shapes[id].node.clone();
            self.shapes[id] = self.parse_shape(g, &node);
        }
        if let Some(records) = std::mem::replace(&mut self.records, outer) {
            records.restore(&mut self.ill_formed, &mut self.pre_binding_failures);
        }
        first
    }

    /// The shapes that the shape at `node` refers to, in the order in which
    /// [`Self::parse_shape`] asks for them.
    fn shape_refs(&mut self, g: &GraphView, node: &Term) -> Vec<Term> {
        let g = &NodeView::new(g, node);
        let mut out = condition_terms(g, node);
        for local in [
            "targetWhere",
            "memberShape",
            "not",
            "and",
            "or",
            "xone",
            "node",
            "someValue",
            "property",
            "reifierShape",
            "qualifiedValueShape",
        ] {
            let objects = g.objects(node, &sh(local));
            if matches!(local, "and" | "or" | "xone") {
                let lists = objects.iter().filter_map(|list| self.read_list(g, list));
                out.extend(lists.flat_map(|(members, _)| members));
            } else {
                out.extend(objects);
            }
        }
        out
    }

    /// The `sh:ignoredProperties` list at `o`. (sq-11a) It must be a well-formed SHACL
    /// list of IRIs; recorded when not, and read up to where it breaks.
    fn ignored_properties(&mut self, g: &GraphView, node: &Term, o: &Term) -> Option<Vec<Term>> {
        let (members, well_formed) = self.list(g, node, "ignoredProperties", o)?;
        if !well_formed {
            self.record_ill_formed(
                node,
                "ignoredProperties",
                "the value of sh:ignoredProperties must be a well-formed SHACL list".to_string(),
            );
        } else if !members.iter().all(|m| matches!(m, Term::NamedNode(_))) {
            self.record_ill_formed(
                node,
                "ignoredProperties",
                "every member of the sh:ignoredProperties list must be an IRI".to_string(),
            );
        }
        Some(members)
    }

    fn record_counts(&self) -> [usize; 2] {
        [self.ill_formed.len(), self.pre_binding_failures.len()]
    }

    /// The empty set of constraints of the shape at `node`.
    fn constraints_of(&self, node: &Term) -> Constraints {
        Constraints {
            annotated: subject_of(node).is_some_and(|node| self.reified.contains(&node)),
            ..Constraints::default()
        }
    }

    /// The value type, count, range and string constraints of `node`.
    fn parse_value_ranges(&mut self, g: &GraphView, node: &Term, c: &mut Constraints) {
        // (sq-vg3y) `sh:datatype` / `sh:nodeKind` accept either a single
        // IRI or the SHACL-1.2 disjunctive SHACL-list form (`( a b )`). `iri_set`
        // returns the IRI set for either spelling; an empty set (e.g. a literal
        // object, or an ill-formed list) contributes no constraint.
        for o in g.objects(node, &sh("datatype")) {
            // (sq-11a) Recorded when ill-formed; built as before.
            let dts = iri_set(self.iri_or_iri_list(g, node, "datatype", &o));
            if !dts.is_empty() {
                c.push(Component::Datatype(dts), &[("datatype", &o)]);
            }
        }
        for o in g.objects(node, &sh("nodeKind")) {
            // (sq-11a) Recorded when ill-formed; built as before.
            let kinds = iri_set(self.iri_or_iri_list(g, node, "nodeKind", &o));
            // (sq-ehq4g) Each kind must be one of the SIX sh:* node
            // kinds (SHACL §4.6.1); recorded when not, then built as before (an
            // unknown kind matches no value node at eval, unchanged).
            for kind in &kinds {
                if !is_node_kind_iri(kind) {
                    self.record_ill_formed(
                        node,
                        "nodeKind",
                        format!(
                            "the value of sh:nodeKind must be one of the seven sh:* node kinds, got <{}>",
                            kind
                        ),
                    );
                } else if matches!(o, Term::BlankNode(_)) && kind.contains("Or") {
                    let message = "a list for sh:nodeKind can't have the kinds that are unions";
                    self.record_applied(node, "nodeKind", message.to_string());
                }
            }
            if !kinds.is_empty() {
                c.push(Component::NodeKind(kinds), &[("nodeKind", &o)]);
            }
        }
        for (pred, ctor) in [
            ("minCount", Component::MinCount as fn(u64) -> Component),
            ("maxCount", Component::MaxCount as fn(u64) -> Component),
            ("minLength", Component::MinLength as fn(u64) -> Component),
            ("maxLength", Component::MaxLength as fn(u64) -> Component),
        ] {
            for o in g.objects(node, &sh(pred)) {
                // (sq-11a / sq-c1v3e) Recorded when not an
                // xsd:integer-typed integer literal; built exactly as before (a
                // `"3"^^xsd:string` still builds the component leniently).
                self.check_integer_literal(node, pred, &o);
                if let Some(n) = count(&o) {
                    c.push(ctor(n), &[(pred, &o)]);
                }
            }
        }
        for (pred, ctor) in [
            (
                "minExclusive",
                Component::MinExclusive as fn(Term) -> Component,
            ),
            (
                "minInclusive",
                Component::MinInclusive as fn(Term) -> Component,
            ),
            (
                "maxExclusive",
                Component::MaxExclusive as fn(Term) -> Component,
            ),
            (
                "maxInclusive",
                Component::MaxInclusive as fn(Term) -> Component,
            ),
        ] {
            for o in g.objects(node, &sh(pred)) {
                // (sq-11a) A non-literal range comparand is ill-formed
                // (syntax rule: a literal); recorded, and still built as before
                // (at eval nothing compares against it, unchanged).
                if !matches!(o, Term::Literal(_)) {
                    self.record_ill_formed(
                        node,
                        pred,
                        format!("the value of sh:{} must be a literal", pred),
                    );
                }
                c.push(ctor(o.clone()), &[(pred, &o)]);
            }
        }
        // (sq-11a) A non-literal sh:flags is ill-formed (syntax rule: a
        // string literal); recorded, then ignored exactly as before. (An
        // uncompilable REGEX stays an eval-time diagnostic, NOT a failure — the
        // documented Rust-vs-XPath regex-dialect boundary, sq-lz99x.)
        let flags = g.object(node, &sh("flags"));
        if let Some(o) = &flags {
            if !matches!(o, Term::Literal(_)) {
                self.record_ill_formed(
                    node,
                    "flags",
                    "the value of sh:flags must be a string literal".to_string(),
                );
            }
        }
        for o in g.objects(node, &sh("pattern")) {
            if let Term::Literal(l) = &o {
                let mut statements = vec![("pattern", &o)];
                statements.extend(flags.as_ref().map(|flags| ("flags", flags)));
                let pattern = Component::Pattern {
                    source: l.value().to_string(),
                    flags: flags.as_ref().and_then(|flags| match flags {
                        Term::Literal(l) => Some(l.value().to_string()),
                        _ => None,
                    }),
                };
                c.push(pattern, &statements);
            } else {
                // (sq-11a) Recorded, then skipped exactly as before.
                self.record_ill_formed(
                    node,
                    "pattern",
                    "the value of sh:pattern must be a string literal".to_string(),
                );
            }
        }
        for o in g.objects(node, &sh("languageIn")) {
            // (sq-11a) The value must be a well-formed SHACL list of
            // literals; recorded when not, then built leniently as before.
            let Some((members, well_formed)) = self.list(g, node, "languageIn", &o) else {
                continue;
            };
            if !well_formed {
                self.record_ill_formed(
                    node,
                    "languageIn",
                    "the value of sh:languageIn must be a well-formed SHACL list".to_string(),
                );
            } else if !members.iter().all(|m| matches!(m, Term::Literal(_))) {
                self.record_ill_formed(
                    node,
                    "languageIn",
                    "every member of the sh:languageIn list must be a string literal".to_string(),
                );
            } else if !members.iter().all(is_string) {
                let message = "every member of the sh:languageIn list must be an xsd:string";
                self.record_applied(node, "languageIn", message.to_string());
            }
            let tags: Vec<String> = members
                .into_iter()
                .filter_map(|t| match t {
                    Term::Literal(l) => Some(l.value().to_string()),
                    _ => None,
                })
                .collect();
            c.push(Component::LanguageIn(tags), &[("languageIn", &o)]);
        }
        if let Some(o) = g
            .object(node, &sh("uniqueLang"))
            .filter(|o| is_true(Some(o)))
        {
            c.push(Component::UniqueLang, &[("uniqueLang", &o)]);
        }
    }

    /// `sh:singleLine`, `sh:hasValue` and `sh:in`.
    fn parse_value_sets(&mut self, g: &GraphView, node: &Term, c: &mut Constraints) {
        // (sq-sx15d) `sh:singleLine true` (SHACL 1.2): string values must
        // contain no line-break characters. `sh:singleLine false` (or any non-true
        // object) imposes no constraint.
        if let Some(o) = g
            .object(node, &sh("singleLine"))
            .filter(|o| is_true(Some(o)))
        {
            c.push(Component::SingleLine, &[("singleLine", &o)]);
        }
        for o in g.objects(node, &sh("hasValue")) {
            c.push(Component::HasValue(o.clone()), &[("hasValue", &o)]);
        }
        for o in g.objects(node, &sh("in")) {
            // (sq-11a) The value must be a well-formed SHACL list;
            // recorded when not, then built leniently (truncated tail) as before.
            let Some((members, well_formed)) = self.list(g, node, "in", &o) else {
                continue;
            };
            if !well_formed {
                self.record_ill_formed(
                    node,
                    "in",
                    "the value of sh:in must be a well-formed SHACL list".to_string(),
                );
            }
            c.push(Component::In(members), &[("in", &o)]);
        }
    }

    fn parse_shape(&mut self, g: &GraphView, node: &Term) -> Shape {
        let g = &NodeView::new(g, node);
        // (sq-11a) An unparsable `sh:path` expression (or more than one
        // `sh:path` value — the syntax rules require exactly one) is ill-formed:
        // recorded for the strict channel, then skipped exactly as before (the
        // shape keeps `path: None`).
        let path_objects = g.objects(node, &sh("path"));
        if path_objects.len() > 1 {
            self.record_ill_formed(
                node,
                "path",
                "a property shape must have exactly one sh:path value".to_string(),
            );
        }
        // (sq-ehq4g) A node explicitly typed `sh:PropertyShape` with NO
        // `sh:path` is ill-formed (the syntax rules give a property shape exactly
        // one). Recorded, then parsed as the same degenerate no-path shape as
        // before. The untyped `sh:property [ … ]` spelling is checked at its use
        // site (the `sh:property` loop), which this type guard keeps single-shot.
        if path_objects.is_empty() && self.property_shapes.contains(node) {
            self.record_ill_formed(
                node,
                "path",
                "a property shape must have exactly one sh:path value".to_string(),
            );
        }
        let path = path_objects
            .into_iter()
            .next()
            .and_then(|p| match Path::parse(g, &p) {
                Ok(parsed) => Some(parsed),
                Err(e) => {
                    self.record_ill_formed(node, "path", format!("ill-formed sh:path: {}", e));
                    None
                }
            });
        // (sq-c1v3e) A non-IRI `sh:severity` is ill-formed (syntax rule
        // severity-nodeKind: the value is an IRI — sh:Info/Warning/Violation or a
        // custom severity). Recorded; the shape keeps the default severity below,
        // exactly as before.
        for o in g.objects(node, &sh("severity")) {
            if !matches!(o, Term::NamedNode(_)) {
                self.record_ill_formed(
                    node,
                    "severity",
                    "the value of sh:severity must be an IRI".to_string(),
                );
            }
        }
        let mut shape = Shape {
            node: node.clone(),
            path,
            targets: Vec::new(),
            components: Vec::new(),
            component_meta: Vec::new(),
            qualified_min_meta: Vec::new(),
            qualified_max_meta: Vec::new(),
            severity: match g.object(node, &sh("severity")) {
                Some(Term::NamedNode(n)) => n.as_str().to_string(),
                _ => sh("Violation"),
            },
            messages: g.objects(node, &sh("message")),
            deactivated: matches!(
                g.object(node, &sh("deactivated")),
                Some(Term::Literal(l)) if l.value() == "true"
            ),
            conditions: self.condition_ids(g, node),
            property_children: Vec::new(),
            value_expr: None,
            value_constant: None,
            default_constant: None,
            default_expr: None,
            deactivated_expr: None,
        };

        // Targets.
        for t in g.objects(node, &sh("targetNode")) {
            // (sq-rnkdh) SHACL 1.2: a `sh:targetNode` object that is a
            // SPARQL-based node expression (`[ sh:select … ]` / `[ sh:sparqlExpr … ]`)
            // COMPUTES the target nodes; a constant is a target node itself.
            // A rejected query selects nothing.
            // [`Self::complete_shapes`] adds the targets of other expressions.
            match self.intern_select_expr(g, &t) {
                Some(idx) => shape.targets.push(Target::Sparql(idx)),
                None if is_query_expression(g, &t) || matches!(t, Term::BlankNode(_)) => {}
                None => shape.targets.push(Target::Node(t)),
            }
        }
        for t in g.objects(node, &sh("targetClass")) {
            // (sq-11a) A literal is never a class (syntax rule
            // targetClass-nodeKind); the target below matches nothing, as before.
            if matches!(t, Term::Literal(_)) {
                self.record_ill_formed(
                    node,
                    "targetClass",
                    "the value of sh:targetClass must be an IRI, got a literal".to_string(),
                );
            }
            shape.targets.push(Target::Class(t));
        }
        for t in g.objects(node, &sh("targetSubjectsOf")) {
            if let Term::NamedNode(n) = t {
                shape
                    .targets
                    .push(Target::SubjectsOf(n.as_str().to_string()));
            } else {
                // (sq-11a) Recorded, then skipped exactly as before.
                self.record_ill_formed(
                    node,
                    "targetSubjectsOf",
                    "the value of sh:targetSubjectsOf must be a predicate IRI".to_string(),
                );
            }
        }
        for t in g.objects(node, &sh("targetObjectsOf")) {
            if let Term::NamedNode(n) = t {
                shape
                    .targets
                    .push(Target::ObjectsOf(n.as_str().to_string()));
            } else {
                // (sq-11a) Recorded, then skipped exactly as before.
                self.record_ill_formed(
                    node,
                    "targetObjectsOf",
                    "the value of sh:targetObjectsOf must be a predicate IRI".to_string(),
                );
            }
        }
        // (sq-rnkdh) SHACL 1.2 `sh:targetWhere`: the focus nodes are the
        // data-graph nodes that CONFORM to the inline (object) shape. Parse the
        // object as a shape on demand (it may be an inline anonymous shape with no
        // `rdf:type`/target, so it is not a top-level root) and record its id.
        for t in g.objects(node, &sh("targetWhere")) {
            self.check_shape_ref(node, "targetWhere", &t);
            let inner = self.shape_id(g, &t);
            shape.targets.push(Target::Where(inner));
        }
        // Implicit class target: the shape node is itself a class.
        if matches!(node, Term::NamedNode(_)) && self.shape_classes.contains(node) {
            shape.targets.push(Target::ImplicitClass(node.clone()));
        }

        // Values supplement the path; defaults apply only to an empty union.
        if let Some(v) = g.object(node, &sh("values")) {
            shape.value_expr = self.intern_select_expr(g, &v);
            if !matches!(v, Term::BlankNode(_)) {
                shape.value_constant = Some(v);
            }
        }
        if let Some(v) = g.object(node, &sh("defaultValue")) {
            shape.default_expr = self.intern_select_expr(g, &v);
            if !matches!(v, Term::BlankNode(_)) {
                shape.default_constant = Some(v);
            }
        }
        if let Some(v) = g.object(node, &sh("deactivated")) {
            shape.deactivated_expr = self.intern_select_expr(g, &v);
        }

        let mut constraints = self.constraints_of(node);
        let c = &mut constraints;
        // (sq-sx15d) `sh:class` accepts a single class IRI/blank node or
        // the SHACL-1.2 disjunctive SHACL-list form `( ex:A ex:B )` — a value node
        // conforms iff it is an instance of ANY listed class. A blank-node object
        // that is a well-formed SHACL list (≥1 member) is the disjunctive form;
        // any other object is a single class. Mirrors the `sh:datatype` /
        // `sh:nodeKind` disjunctive handling above.
        for o in g.objects(node, &sh("class")) {
            // (sq-11a) Recorded when ill-formed (a literal, or a blank
            // node that is not a well-formed IRI list — a shapes-graph blank node
            // never denotes a data-graph class); the component is built as before.
            let members = self.iri_or_iri_list(g, node, "class", &o);
            match &o {
                Term::BlankNode(_) if !members.is_empty() => {
                    c.push(Component::ClassIn(members), &[("class", &o)]);
                }
                // Left out, and on record.
                Term::BlankNode(_) if self.list_triples == usize::MAX => {}
                _ => c.push(Component::Class(o.clone()), &[("class", &o)]),
            }
        }
        self.parse_value_ranges(g, node, c);
        // (sq-sx15d) `sh:equals` / `sh:disjoint` / `sh:lessThan` /
        // `sh:lessThanOrEquals` / `sh:subsetOf` carry a comparand SHACL property
        // PATH in SHACL 1.2 (often an RDF-list sequence), not just a predicate
        // IRI. Parse the comparand with the same `Path` parser used for `sh:path`
        // (a bare NamedNode → `Path::Predicate`, so the SHACL-1.0 predicate forms
        // stay backward-compatible); an ill-formed comparand is dropped (lenient).
        for (pred, ctor) in [
            ("equals", Component::Equals as fn(Path) -> Component),
            ("disjoint", Component::Disjoint as fn(Path) -> Component),
            ("lessThan", Component::LessThan as fn(Path) -> Component),
            (
                "lessThanOrEquals",
                Component::LessThanOrEquals as fn(Path) -> Component,
            ),
            ("subsetOf", Component::SubsetOf as fn(Path) -> Component),
        ] {
            for o in g.objects(node, &sh(pred)) {
                match Path::parse(g, &o) {
                    Ok(path) => c.push(ctor(path), &[(pred, &o)]),
                    Err(e) => {
                        // (sq-11a) Recorded, then dropped exactly as before.
                        self.record_ill_formed(
                            node,
                            pred,
                            format!("ill-formed sh:{} comparand path: {}", pred, e),
                        );
                    }
                }
            }
        }
        // Keep the parameter term so list operands and annotations retain identity.
        for o in g.objects(node, &sh("rootClass")) {
            self.iri_or_iri_list(g, node, "rootClass", &o);
            c.push(Component::RootClass(o.clone()), &[("rootClass", &o)]);
        }
        self.parse_value_sets(g, node, c);
        // (sq-vg3y) `sh:maxListLength` / `sh:minListLength` (SHACL-1.2):
        // value nodes must be SHACL lists with at most / at least N members.
        for (pred, ctor) in [
            (
                "maxListLength",
                Component::MaxListLength as fn(u64) -> Component,
            ),
            (
                "minListLength",
                Component::MinListLength as fn(u64) -> Component,
            ),
        ] {
            for o in g.objects(node, &sh(pred)) {
                // (sq-11a / sq-c1v3e) As for the count/length
                // constraints above: recorded when not an xsd:integer-typed
                // integer literal (a negative integer is a well-formed silent
                // skip); built exactly as before.
                self.check_integer_literal(node, pred, &o);
                if let Some(n) = count(&o) {
                    c.push(ctor(n), &[(pred, &o)]);
                }
            }
        }
        // `sh:uniqueMembers` (SHACL-1.2): value nodes must be SHACL lists, and with
        // `true` their members must be pairwise distinct.
        match g.object(node, &sh("uniqueMembers")) {
            Some(o) if is_true(Some(&o)) => {
                c.push(Component::UniqueMembers, &[("uniqueMembers", &o)]);
            }
            Some(Term::Literal(l)) if l.datatype() == oxrdf::vocab::xsd::BOOLEAN => {
                c.push(Component::RepeatedMembers, &[("uniqueMembers", &l.into())]);
            }
            _ => {}
        }
        // (sq-vg3y) `sh:uniqueValuesFor` (SHACL-1.2): one property IRI or
        // a SHACL list of property IRIs forming a composite uniqueness key.
        for o in g.objects(node, &sh("uniqueValuesFor")) {
            // (sq-11a) Recorded when ill-formed; built as before.
            let props = iri_set(self.iri_or_iri_list(g, node, "uniqueValuesFor", &o));
            if !props.is_empty() {
                c.push(
                    Component::UniqueValuesFor(props),
                    &[("uniqueValuesFor", &o)],
                );
            }
        }
        // `sh:closed`: SHACL-1.0 boolean (`true`) or SHACL-1.2 `sh:ByTypes`
        // (close-by-types). Any other object (or `false`) is not a closing form.
        // (sq-vg3y) added the `sh:ByTypes` spelling.
        let ignored_list = g.object(node, &sh("ignoredProperties"));
        let ignored = match &ignored_list {
            Some(o) => self.ignored_properties(g, node, o),
            None => Some(Vec::new()),
        };
        let closed = g.object(node, &sh("closed"));
        let by_types = matches!(&closed, Some(Term::NamedNode(n)) if n.as_str() == sh("ByTypes"));
        match closed {
            Some(o) if by_types || is_true(Some(&o)) => {
                if let Some(ignored) = ignored {
                    let mut statements = vec![("closed", &o)];
                    statements.extend(ignored_list.as_ref().map(|o| ("ignoredProperties", o)));
                    c.push(Component::Closed { ignored, by_types }, &statements);
                }
            }
            // (sq-11a) Any other object is ill-formed (syntax rule: an
            // xsd:boolean literal, or the SHACL-1.2 sh:ByTypes IRI) — EXCEPT the
            // well-formed boolean lexicals "false"/"0"/"1" ("false"/"0" mean "not
            // closed"; the non-canonical true "1" is a pre-existing lenient
            // non-close in this parser, which is a limitation, not ill-formedness).
            Some(o) if !matches!(&o, Term::Literal(l) if is_boolean_lexical(l.value())) => {
                self.record_ill_formed(
                    node,
                    "closed",
                    "the value of sh:closed must be a boolean literal or sh:ByTypes".to_string(),
                );
            }
            _ => {}
        }
        // (sq-vg3y) `sh:memberShape` (SHACL-1.2): each value node must be
        // a well-formed SHACL list whose members all conform to the referenced
        // shape. Recursive (the member shape is parsed/interned like sh:node).
        for o in g.objects(node, &sh("memberShape")) {
            // (sq-11a) A literal shape ref is recorded as ill-formed;
            // the degenerate shape is still interned (validating nothing) as before.
            self.check_shape_ref(node, "memberShape", &o);
            let id = self.shape_id(g, &o);
            c.push(Component::MemberShape(id), &[("memberShape", &o)]);
        }

        // Shape-referencing components (recursive).
        let nots = g.objects(node, &sh("not"));
        for o in nots {
            self.check_shape_ref(node, "not", &o);
            let id = self.shape_id(g, &o);
            c.push(Component::Not(id), &[("not", &o)]);
        }
        for (pred, ctor) in [
            ("and", Component::And as fn(Vec<usize>) -> Component),
            ("or", Component::Or as fn(Vec<usize>) -> Component),
            ("xone", Component::Xone as fn(Vec<usize>) -> Component),
        ] {
            for o in g.objects(node, &sh(pred)) {
                // (sq-11a) The value must be a well-formed SHACL list of
                // shapes; recorded when not (or when a member is a literal), then
                // built leniently (truncated tail / degenerate member) as before.
                let Some((members, well_formed)) = self.list(g, node, pred, &o) else {
                    continue;
                };
                if well_formed {
                    for m in &members {
                        self.check_shape_ref(node, pred, m);
                    }
                } else {
                    self.record_ill_formed(
                        node,
                        pred,
                        format!("the value of sh:{} must be a well-formed SHACL list", pred),
                    );
                }
                let ids: Vec<usize> = members.iter().map(|s| self.shape_id(g, s)).collect();
                c.push(ctor(ids), &[(pred, &o)]);
            }
        }
        for o in g.objects(node, &sh("node")) {
            self.check_shape_ref(node, "node", &o);
            let id = self.shape_id(g, &o);
            c.push(Component::Node(id), &[("node", &o)]);
        }
        // (sq-sx15d) `sh:someValue` (SHACL 1.2): EXISTENTIAL — at least
        // one value node must conform to the referenced (nested) shape. Parsed/
        // interned recursively like `sh:node`; the quantifier is inverted at eval
        // time (a violation iff NO value conforms).
        for o in g.objects(node, &sh("someValue")) {
            self.check_shape_ref(node, "someValue", &o);
            let id = self.shape_id(g, &o);
            c.push(Component::SomeValue(id), &[("someValue", &o)]);
        }
        for o in g.objects(node, &sh("property")) {
            self.check_shape_ref(node, "property", &o);
            // (sq-ehq4g) The value of sh:property must be a PROPERTY
            // shape, i.e. carry an sh:path (syntax rules; a pathless child would
            // silently validate nothing). A literal value is already recorded
            // above; an explicitly-typed `sh:PropertyShape` records once in its
            // own parse instead. The degenerate child is still interned as before.
            if !matches!(o, Term::Literal(_))
                && !self.property_shapes.contains(&o)
                && g.objects(&o, &sh("path")).is_empty()
            {
                self.record_ill_formed(
                    &o,
                    "path",
                    "a property shape (the value of sh:property) must have exactly one sh:path value"
                        .to_string(),
                );
            }
            let id = self.shape_id(g, &o);
            c.push(Component::Property(id), &[("property", &o)]);
            shape.property_children.push(id);
        }
        // (sq-0mjfd) `sh:reifierShape` (SHACL 1.2): the reifiers of each
        // value's asserted triple must conform to the referenced shape. Parsed/
        // interned like `sh:node`; `sh:reificationRequired true` additionally
        // requires a reifier to exist.
        for o in g.objects(node, &sh("reifierShape")) {
            self.check_shape_ref(node, "reifierShape", &o);
            let id = self.shape_id(g, &o);
            let required = g.object(node, &sh("reificationRequired"));
            let mut statements = vec![("reifierShape", &o)];
            statements.extend(required.as_ref().map(|o| ("reificationRequired", o)));
            let required = is_true(required.as_ref());
            c.push(
                Component::ReifierShape {
                    shape: id,
                    required,
                },
                &statements,
            );
        }
        // (sq-11a / sq-c1v3e) Non-xsd:integer qualified counts are
        // ill-formed (checked once per shape node, not per qualified shape);
        // negative integers stay a well-formed silent skip, as for the
        // count/length constraints above. (sq-c1v3e) A qualified count
        // WITHOUT `sh:qualifiedValueShape` is the symmetric partial-parameter
        // case of the sq-ehq4g rule below: the qualified-cardinality component
        // (SHACL §4.7.5–6) is then missing its mandatory `sh:qualifiedValueShape`
        // parameter (SHACL §2.3.2). Recorded; the count stays inert as before.
        let qualified_shapes = g.objects(node, &sh("qualifiedValueShape"));
        for pred in ["qualifiedMinCount", "qualifiedMaxCount"] {
            if let Some(o) = g.object(node, &sh(pred)) {
                self.check_integer_literal(node, pred, &o);
                if qualified_shapes.is_empty() {
                    self.record_ill_formed(
                        node,
                        pred,
                        format!(
                            "a shape with sh:{} must also have sh:qualifiedValueShape",
                            pred
                        ),
                    );
                }
            }
        }
        // (sq-ehq4g) `sh:qualifiedValueShape` with NEITHER
        // `sh:qualifiedMinCount` nor `sh:qualifiedMaxCount` is ill-formed: both
        // qualified-cardinality constraint components (SHACL §4.7.5–6) then miss a
        // mandatory parameter, and a shape with values for SOME but not all
        // mandatory parameters of a component is ill-formed (SHACL §2.3.2).
        // Recorded once per shape node; the inert component is built as before.
        if !qualified_shapes.is_empty()
            && g.object(node, &sh("qualifiedMinCount")).is_none()
            && g.object(node, &sh("qualifiedMaxCount")).is_none()
        {
            self.record_ill_formed(
                node,
                "qualifiedValueShape",
                "a shape with sh:qualifiedValueShape must also have sh:qualifiedMinCount or sh:qualifiedMaxCount"
                    .to_string(),
            );
        }
        for o in qualified_shapes {
            self.check_shape_ref(node, "qualifiedValueShape", &o);
            let id = self.shape_id(g, &o);
            let num = |p: &str| count(&g.object(node, &sh(p))?);
            let others = [
                "qualifiedMinCount",
                "qualifiedMaxCount",
                "qualifiedValueShapesDisjoint",
            ]
            .map(|name| (name, g.object(node, &sh(name))));
            let mut statements = vec![("qualifiedValueShape", &o)];
            statements.extend(
                others
                    .iter()
                    .filter_map(|(name, o)| Some((*name, o.as_ref()?))),
            );
            let qualified = Component::Qualified {
                shape: id,
                min: num("qualifiedMinCount"),
                max: num("qualifiedMaxCount"),
                disjoint: is_true(others[2].1.as_ref()),
                siblings: Arc::default(),
            };
            c.push(qualified, &statements);
        }

        // sh:sparql — SPARQL-based constraints (SHACL §5.2). The object is a node
        // carrying sh:select (required), sh:prefixes, sh:message, sh:deactivated.
        // On a property shape, $PATH in the query is pre-bound to the path.
        // (sq-11a) The boolean-valued constraint predicates: a value
        // outside the xsd:boolean lexical space is ill-formed (recorded, then
        // ignored exactly as before — each site above/below only reacts to "true").
        for pred in [
            "uniqueLang",
            "uniqueMembers",
            "singleLine",
            "deactivated",
            "reificationRequired",
            "qualifiedValueShapesDisjoint",
        ] {
            for o in g.objects(node, &sh(pred)) {
                if !(matches!(&o, Term::Literal(l) if is_boolean_lexical(l.value()))
                    || (pred == "deactivated"
                        && (shape.deactivated_expr.is_some()
                            || matches!(&o, Term::BlankNode(_)) && !is_query_expression(g, &o))))
                {
                    self.record_ill_formed(
                        node,
                        pred,
                        format!("the value of sh:{} must be a boolean literal", pred),
                    );
                }
            }
        }

        let shape_path = shape.path.clone();
        for sp in g.objects(node, &sh("sparql")) {
            if let Some(idx) = self.parse_sparql_constraint(g, &sp, shape_path.as_ref()) {
                self.sparql[idx].current_shape = Some(node.clone());
                c.push(Component::Sparql(idx), &[("sparql", &sp)]);
            } else {
                // (sq-11a) No `sh:select` string literal on the
                // constraint node (SHACL-SPARQL §5.2.1 requires exactly one):
                // recorded, then skipped exactly as before. (A PRESENT but
                // unparsable/non-SELECT query is recorded inside
                // `parse_sparql_constraint` instead — sq-ehq4g.)
                self.record_ill_formed(
                    &sp,
                    "select",
                    "an sh:sparql constraint must carry an sh:select string literal".to_string(),
                );
            }
        }

        // SHACL §6: activate each declared constraint component whose
        // MANDATORY parameter predicates the shape all uses. The bound parameter
        // values are captured now and pre-bound as `$paramName` at evaluation time.
        // The shape's SPARQL property-path form, used for `$PATH` pre-binding on
        // property-shape component activations (computed once).
        let path_pp = shape_path.as_ref().and_then(Path::to_sparql_property_path);
        // The values of the parameters in use, per component.
        let mut used: BTreeMap<usize, BTreeMap<usize, Arc<[Term]>>> = BTreeMap::new();
        if !self.parameter_index.is_empty() {
            for predicate in g.predicate_ids(node) {
                let mut values: Option<Arc<[Term]>> = None;
                for &(c, p) in self.parameter_index.get(&predicate).into_iter().flatten() {
                    let predicate = &self.components[c].parameters[p].predicate;
                    let values = values.get_or_insert_with(|| g.objects(node, predicate).into());
                    used.entry(c).or_default().insert(p, values.clone());
                }
            }
        }
        let mut repeated: Vec<IllFormedConstruct> = Vec::new();
        let mut left_out: Vec<IllFormedConstruct> = Vec::new();
        for (component, used) in used {
            let comp = &self.components[component];
            let sole = comp.parameters.len() == 1;
            if !sole {
                for (&p, _) in used.iter().filter(|(_, values)| values.len() > 1) {
                    repeated.push(IllFormedConstruct {
                        node: node.clone(),
                        predicate: comp.parameters[p].predicate.clone(),
                        message: format!(
                            "more than one value for a parameter of {}, which has several parameters",
                            comp.node
                        ),
                    });
                }
            }
            let mandatory = used.keys().filter(|&&p| !comp.parameters[p].optional);
            if mandatory.count() < comp.mandatory {
                continue;
            }
            // On a property shape, pre-bind `$PATH` (SHACL §6.3):
            // re-parse the chosen validator with the shape's property-path
            // expression substituted for the `$PATH` query variable. `$PATH`
            // is a property PATH (not a term), so — like the §5.2 `sh:sparql`
            // path — it is a textual substitution rather than a VALUES row.
            let mut path_validator = None;
            let validator = shape_path.as_ref().and_then(|_| comp.validator_for(true));
            if let Some(validator) = validator.filter(|v| v.references_path()) {
                path_validator = path_pp.as_deref().and_then(|pp| {
                    let known = self.path_validator_ids.entry(component).or_default();
                    if let Some(&id) = known.get(pp) {
                        return id;
                    }
                    let id = validator.with_path(g, &comp.node, pp).map(|v| {
                        self.path_validators.push(v);
                        self.path_validators.len() - 1
                    });
                    known.insert(pp.to_owned(), id);
                    id
                });
                if path_validator.is_none() {
                    // With `$PATH` unbound, the query would ask about every predicate.
                    let message = "a constraint component cannot use this path in its query";
                    crate::expansion::note(node, "path", message);
                    continue;
                }
            }
            let mut occurrence = |args: Vec<(usize, Term)>| {
                // Many components can share a parameter, and each gets a copy of its value.
                let bytes = args.iter().map(|(_, value)| crate::expansion::long_text(value));
                let predicate = |p: usize| iri(&comp.parameters[p].predicate);
                let at = || (node.clone(), predicate(args.first().map_or(0, |(p, _)| *p)));
                if !crate::expansion::take_bytes(g, bytes.sum(), at) {
                    return;
                }
                // A copy, because the component takes the values.
                let declared = if c.annotated {
                    args.clone()
                } else {
                    Vec::new()
                };
                let custom = Component::CustomSparql {
                    component,
                    args,
                    path_validator,
                };
                let name = |p: usize| comp.parameters[p].predicate.clone();
                c.push_declared(custom, declared.iter().map(|(p, value)| (name(*p), value)));
            };
            if sole {
                // Each value of a sole parameter declares its own constraint. Many components
                // can share the parameter, so the number of further ones is limited.
                let values = &used[&0];
                let further = values.len() - 1;
                let all = crate::expansion::count(&mut self.further_constraints, further, g);
                if !all {
                    left_out.push(IllFormedConstruct {
                        node: node.clone(),
                        predicate: comp.parameters[0].predicate.clone(),
                        message: format!("too many values for the parameter of {}", comp.node),
                    });
                }
                for value in &values[..if all { values.len() } else { 1 }] {
                    occurrence(vec![(0, value.clone())]);
                }
            } else {
                let first = |(p, values): (usize, Arc<[Term]>)| Some((p, values.first()?.clone()));
                occurrence(used.into_iter().filter_map(first).collect());
            }
        }
        self.ill_formed_but_applied += repeated.len();
        self.ill_formed.extend(repeated);
        self.ill_formed.extend(left_out);
        constraints.finish(g, node, &mut shape);

        shape
    }

    /// (sq-rnkdh) Interns a SHACL 1.2 **SPARQL-based node expression**
    /// (`[ sh:select "…" ]` or `[ sh:sparqlExpr "…" ]`, with optional
    /// `sh:prefixes`) into [`Self::computed`], returning its index. `None` when
    /// `node` carries neither (so the caller falls back to the literal/term reading
    /// — e.g. a plain `sh:targetNode` IRI), or when the derived query is ill-formed
    /// (dropped leniently, like an ill-formed `sh:sparql`, but also recorded for the strict
    /// channel). A query that breaks the pre-binding rules is recorded
    /// as a failure and dropped too.
    fn intern_select_expr(&mut self, g: &GraphView, node: &Term) -> Option<usize> {
        // Only blank-node / IRI node-expression resources carry these predicates; a
        // literal `sh:targetNode` is a target node, never an expression.
        if matches!(node, Term::Literal(_)) {
            return None;
        }
        let prepared = crate::sparql::expression_query(g, node)?;
        if let Err(violation) = prepared.check(&["this"]) {
            self.pre_binding_failures.push(PreBindingFailure {
                node: node.clone(),
                message: violation.message(),
            });
            return None;
        }
        let idx = self.computed.len();
        self.computed.push(Computed::Query(Box::new(prepared)));
        Some(idx)
    }

    /// Parses one `sh:sparql` constraint node into a [`SparqlConstraint`],
    /// interning it into [`Self::sparql`] and returning its index. `None` when the
    /// node has no `sh:select` literal (an ill-formed constraint — skipped).
    /// `shape_path` is the enclosing (property) shape's path, used to pre-bind the
    /// `$PATH` query variable (SHACL §5.2.1) when present.
    fn parse_sparql_constraint(
        &mut self,
        g: &GraphView,
        node: &Term,
        shape_path: Option<&Path>,
    ) -> Option<usize> {
        let raw_select = query_text(g, node, "select")?;
        // $PATH pre-binding: substitute the property path's SPARQL property-path
        // form for $PATH / ?PATH in the query text (a property-shape feature).
        let prefixes = self.collect_prefixes(g, node);
        let pp = shape_path.and_then(Path::to_sparql_property_path);
        let length = match &pp {
            Some(pp) => path_substituted_len(&raw_select, pp),
            None => raw_select.len(),
        };
        let fits = crate::expansion::take_query(g, node, "select", prefixes.len(), length);
        let names_path = raw_select.contains("PATH");
        let select = match &pp {
            Some(pp) if fits => substitute_path_var(&raw_select, pp),
            _ => raw_select.clone(),
        };
        let message = match g.object(node, &sh("message")) {
            Some(Term::Literal(l)) => Some(l.value().to_string()),
            _ => None,
        };
        check_messages(g, node);
        let (deactivated, deactivated_by) = deactivation(g, node);
        // (sq-rnkdh) A constraint-level `sh:severity` IRI overrides the
        // shape's default severity for this constraint's results (SHACL 1.2).
        // (sq-c1v3e) A non-IRI value is ill-formed, as at shape level;
        // recorded, then the shape's severity is inherited exactly as before.
        let severity = match g.object(node, &sh("severity")) {
            Some(Term::NamedNode(n)) => Some(n.as_str().to_string()),
            Some(_) => {
                self.record_ill_formed(
                    node,
                    "severity",
                    "the value of sh:severity must be an IRI".to_string(),
                );
                None
            }
            None => None,
        };
        let mut constraint = SparqlConstraint {
            node: node.clone(),
            select,
            current_shape: None,
            prefixes,
            message,
            severity,
            deactivated,
            deactivated_by,
            prepared: None,
        };
        // (sq-0mjfd) A pre-binding violation is recorded as a FAILURE
        // (surfaced by `validate_strict`) and the constraint is then dropped
        // (`prepared = None`), so the lenient `validate` simply skips it.
        constraint.prepared = match crate::sparql::PreparedSparql::build(&constraint) {
            _ if !fits => None,
            Ok(prepared) => {
                // (sq-ehq4g) A PRESENT `sh:select` whose (post-`$PATH`-
                // substitution) text does not parse as a SPARQL SELECT query is
                // ill-formed (SHACL-SPARQL §5.2.1): recorded for the strict
                // channel, then skipped exactly as before (`prepared: None`).
                // FAIL-CLOSED boundary: "does not parse" is relative to THIS
                // engine's vendored SPARQL parser (see the crate README).
                if prepared.is_none() {
                    self.record_ill_formed(
                        node,
                        "select",
                        "the sh:select query of an sh:sparql constraint must parse as a SPARQL SELECT query"
                            .to_string(),
                    );
                }
                if let Some(query) = &prepared {
                    if let Some(message) = query.misuse(names_path) {
                        crate::expansion::note(node, "select", message);
                    }
                    if names_path && pp.is_some() && self.path_checked.insert(node.clone()) {
                        check_path_use(g, node, &constraint.prefixes, &raw_select);
                    }
                }
                prepared
            }
            Err(violation) => {
                self.pre_binding_failures.push(PreBindingFailure {
                    node: node.clone(),
                    message: violation.message(),
                });
                None
            }
        };
        constraint.select = String::new();
        constraint.prefixes = Arc::default();
        let idx = self.sparql.len();
        self.sparql.push(constraint);
        Some(idx)
    }

    /// Assembles SPARQL `PREFIX` declarations from a constraint node's
    /// `sh:prefixes` (SHACL §5.2.1): each `sh:prefixes` object is a prefix
    /// declarations resource that, directly or via `owl:imports`, declares
    /// `sh:declare` nodes carrying `sh:prefix` (the short name) and `sh:namespace`
    /// (the IRI). owl:imports chasing is followed one level (cycle-guarded).
    fn collect_prefixes(&self, g: &GraphView, node: &Term) -> Arc<str> {
        collect_prefixes_from(g, &g.objects(node, &sh("prefixes")))
    }
}

/// (sq-d1dw, `shacl-af`) Crate-internal accessor to the shared
/// `sh:prefixes` collector for the SHACL-AF rules module (`sh:SPARQLRule`'s
/// `sh:construct` reuses the same `sh:declare`/`owl:imports` prefix machinery as
/// `sh:sparql`). Gated to the feature so it adds nothing when SHACL-AF is off.
#[cfg(feature = "shacl-af")]
pub(crate) fn collect_prefixes_for(g: &GraphView, prefix_roots: &[Term]) -> Arc<str> {
    collect_prefixes_from(g, prefix_roots)
}

/// Assembles SPARQL `PREFIX` declarations from a set of `sh:prefixes`
/// declaration resources (SHACL §5.2.1 / §6.3): each root, directly or via
/// `owl:imports`, declares `sh:declare` nodes carrying `sh:prefix` (short name)
/// and `sh:namespace` (IRI). owl:imports chasing is followed transitively
/// (cycle-guarded). Shared by the `sh:sparql` and constraint-component paths.
pub(crate) fn collect_prefixes_from(g: &GraphView, prefix_roots: &[Term]) -> Arc<str> {
    crate::expansion::prefixes(g, prefix_roots, || assemble_prefixes(g, prefix_roots))
}

fn assemble_prefixes(g: &GraphView, prefix_roots: &[Term]) -> String {
    /// The least that reading one declaration counts for.
    const DECLARATION: usize = 128;
    const OWL_IMPORTS: &str = "http://www.w3.org/2002/07/owl#imports";
    let mut out = String::new();
    let mut known: FxHashMap<String, String> = FxHashMap::default();
    let mut seen_decls: rustc_hash::FxHashSet<Term> = rustc_hash::FxHashSet::default();
    let mut roots: Vec<Term> = prefix_roots.to_vec();
    if roots.is_empty() {
        for ty in [
            "http://www.w3.org/2002/07/owl#Ontology".to_string(),
            sh("DataGraph"),
            sh("ShapesGraph"),
            sh("RulesGraph"),
        ] {
            roots.extend(g.instances_of(&iri(&ty)));
        }
    }
    let mut visited_roots: rustc_hash::FxHashSet<Term> = rustc_hash::FxHashSet::default();
    let mut i = 0;
    while i < roots.len() {
        let root = roots[i].clone();
        i += 1;
        if !visited_roots.insert(root.clone()) {
            continue;
        }
        roots.extend(
            g.triples(
                None,
                Some("http://www.w3.org/2002/07/owl#versionIRI"),
                Some(&root),
            )
            .into_iter()
            .map(|[s, _, _]| s),
        );
        // Follow owl:imports transitively (cycle-guarded by visited_roots).
        for imp in g.objects(&root, OWL_IMPORTS) {
            roots.push(imp);
        }
        for decl in g.objects(&root, &sh("declare")) {
            if !seen_decls.insert(decl.clone()) {
                continue;
            }
            let (prefixes, namespaces) = (
                g.objects(&decl, &sh("prefix")),
                g.objects(&decl, &sh("namespace")),
            );
            let is_string = |l: &Literal| l.datatype().as_str() == XSD_STRING;
            let is_iri = |l: &Literal| l.datatype().as_str() == XSD_ANY_URI;
            if !matches!((prefixes.as_slice(), namespaces.as_slice()),
                ([Term::Literal(p)], [Term::Literal(n)]) if is_string(p) && (is_string(n) || is_iri(n)))
            {
                let message = "a prefix declaration must have one sh:prefix string and one sh:namespace string or xsd:anyURI";
                crate::expansion::note(&decl, "declare", message);
            }
            let prefix = match prefixes.into_iter().next() {
                Some(Term::Literal(l)) => l.value().to_string(),
                _ => continue,
            };
            let ns = match namespaces.into_iter().next() {
                Some(Term::Literal(l)) => l.value().to_string(),
                Some(Term::NamedNode(n)) => n.as_str().to_string(),
                _ => continue,
            };
            let bytes = DECLARATION + prefix.len() + ns.len();
            if !crate::expansion::take_bytes(g, bytes, || (root.clone(), iri(&sh("declare")))) {
                return out;
            }
            out.push_str(&format!("PREFIX {prefix}: <{ns}>\n"));
            if known.entry(prefix).or_insert_with(|| ns.clone()) != &ns {
                let message = "the prefix of this declaration also has another namespace";
                crate::expansion::note(&decl, "prefix", message);
            }
        }
    }
    out
}

fn iri(s: &str) -> Term {
    Term::NamedNode(oxrdf::NamedNode::new_unchecked(s))
}

/// (sq-pb0wm) The RDF-1.2 reification predicate: a reifier `?r` reifies
/// a triple-term via `?r rdf:reifies <<( s p o )>>` (the `{| … |}` annotation).
const RDF_REIFIES: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies";

/// The conditions of a shape or rule, each after its shape-class superclasses.
fn condition_terms(g: &GraphView, owner: &Term) -> Vec<Term> {
    let mut conditions = Vec::new();
    let is_shape_class = |node: &Term| {
        g.is_instance_of(node, &iri(&sh("ShapeClass")))
            || (g.is_instance_of(node, &iri(&sh("NodeShape")))
                && g.is_instance_of(node, &iri(RDFS_CLASS)))
    };
    let mut visited = rustc_hash::FxHashSet::default();
    for condition in g.objects(owner, &sh("condition")) {
        if !matches!(condition, Term::NamedNode(_) | Term::BlankNode(_)) {
            continue;
        }
        if is_shape_class(&condition) {
            let mut pending = g.objects(&condition, RDFS_SUBCLASS_OF);
            while let Some(class) = pending.pop() {
                if visited.insert(class.clone()) {
                    if is_shape_class(&class) {
                        conditions.push(class.clone());
                    }
                    pending.extend(g.objects(&class, RDFS_SUBCLASS_OF));
                }
            }
        }
        conditions.push(condition);
    }
    crate::view::dedup(conditions)
}

/// A [`GraphView`] that looks up only the predicates one node has. A shape has
/// few of the many predicates that its parse asks for.
struct NodeView<'v> {
    view: &'v GraphView<'v>,
    node: &'v Term,
    predicates: rustc_hash::FxHashSet<Term>,
}

impl<'v> NodeView<'v> {
    fn new(view: &'v GraphView<'v>, node: &'v Term) -> Self {
        let statements = view.predicate_objects(node).into_iter();
        Self {
            view,
            node,
            predicates: statements.map(|(p, _)| p).collect(),
        }
    }

    fn objects(&self, s: &Term, p: &str) -> Vec<Term> {
        if s == self.node && !self.predicates.contains(&iri(p)) {
            return Vec::new();
        }
        self.view.objects(s, p)
    }

    fn object(&self, s: &Term, p: &str) -> Option<Term> {
        self.objects(s, p).into_iter().next()
    }
}

impl<'v> std::ops::Deref for NodeView<'v> {
    type Target = GraphView<'v>;

    fn deref(&self) -> &Self::Target {
        self.view
    }
}

/// (sq-vg3y) The set of IRIs an object denotes when a constraint
/// parameter accepts "an IRI or a SHACL list of IRIs" (`sh:datatype` /
/// `sh:nodeKind` / `sh:uniqueValuesFor`, SHACL-1.2). A single IRI → singleton; a
/// SHACL-list head → its IRI members (non-IRI members dropped). Anything else →
/// empty (no constraint contributed).
/// (sq-11a) True iff `s` is a valid `xsd:integer` lexical form (an
/// optional sign then one or more ASCII digits).
fn is_integer_lexical(s: &str) -> bool {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// What the `sh:deactivated` of `node`, a constraint or a reifier of its statement, says:
/// whether it is `true`, or else the node expression that decides for each focus node.
fn deactivation(g: &GraphView, node: &Term) -> (bool, Option<Term>) {
    let values = g.objects(node, &sh("deactivated"));
    let is_expression = |v: &Term| matches!(v, Term::BlankNode(_)) || is_query_expression(g, v);
    let well_formed = match values.as_slice() {
        [] => true,
        [value @ Term::Literal(_)] => crate::parameters::is_boolean(value),
        [value] => is_expression(value),
        _ => false,
    };
    if !well_formed {
        let message = "the value of sh:deactivated must be one boolean literal or node expression";
        crate::expansion::note(node, "deactivated", message);
    }
    let first = values.into_iter().next();
    (is_true(first.as_ref()), first.filter(is_expression))
}

/// Notes a value of `sh:message` of `node`, an annotation or a SPARQL-based constraint, that
/// is no message.
fn check_messages(g: &GraphView, node: &Term) {
    if !g.objects(node, &sh("message")).iter().all(is_message) {
        crate::expansion::note(node, "message", NO_MESSAGE);
    }
}

const NO_MESSAGE: &str = "the value of sh:message must be a string, also with a language, or HTML";

fn is_message(o: &Term) -> bool {
    let html = |l: &Literal| l.datatype() == oxrdf::vocab::rdf::HTML;
    is_string(o) || matches!(o, Term::Literal(l) if l.language().is_some() || html(l))
}

fn is_string(o: &Term) -> bool {
    matches!(o, Term::Literal(l) if l.datatype() == oxrdf::vocab::xsd::STRING)
}

/// Whether a flag such as `sh:uniqueLang` is set.
fn is_true(value: Option<&Term>) -> bool {
    matches!(value, Some(Term::Literal(l)) if l.value() == "true")
}

/// `node` as the subject of a statement.
fn subject_of(node: &Term) -> Option<oxrdf::NamedOrBlankNode> {
    match node {
        Term::NamedNode(n) => Some(n.clone().into()),
        Term::BlankNode(b) => Some(b.clone().into()),
        _ => None,
    }
}

/// The number that `o` gives as a limit. None if it is negative or too large for a count.
fn count(o: &Term) -> Option<u64> {
    let Term::Literal(l) = o else { return None };
    let number: i128 = l.value().parse().ok()?;
    number.try_into().ok()
}

/// (sq-11a) True iff `s` is a valid `xsd:boolean` lexical form.
fn is_boolean_lexical(s: &str) -> bool {
    matches!(s, "true" | "false" | "0" | "1")
}

/// True iff `iri` is a supported `sh:nodeKind`: the RDF node kinds,
/// their pairwise unions, or `sh:TripleTerm`. Anything else — including another `sh:`-namespace IRI — is
/// an ill-formed `sh:nodeKind` value.
fn is_node_kind_iri(iri: &str) -> bool {
    iri.strip_prefix(SH).is_some_and(|local| {
        matches!(
            local,
            "BlankNode"
                | "IRI"
                | "Literal"
                | "BlankNodeOrIRI"
                | "BlankNodeOrLiteral"
                | "IRIOrLiteral"
                | "TripleTerm"
        )
    })
}

fn iri_set(terms: Vec<Term>) -> Vec<String> {
    terms
        .into_iter()
        .filter_map(|term| match term {
            Term::NamedNode(n) => Some(n.into_string()),
            _ => None,
        })
        .collect()
}

/// Whether a constraint is decided by a value alone, without data, other shapes or
/// queries. Parsing evaluates only these.
fn is_value_check(c: &Component) -> bool {
    matches!(
        c,
        Component::Datatype(_)
            | Component::NodeKind(_)
            | Component::MinExclusive(_)
            | Component::MinInclusive(_)
            | Component::MaxExclusive(_)
            | Component::MaxInclusive(_)
            | Component::MinLength(_)
            | Component::MaxLength(_)
            | Component::Pattern { .. }
            | Component::LanguageIn(_)
            | Component::SingleLine
            | Component::HasValue(_)
            | Component::In(_)
    )
}

/// SHACL §6.2: discover the `sh:ConstraintComponent` declarations in
/// the shapes graph and compile their parameters + validators. A component is
/// kept only if it has at least one parameter and at least one usable validator
/// (a generic / node / property validator with a parsable `sh:ask`/`sh:select`).
/// Broken parameter rules are recorded in `ill_formed` either way.
fn discover_components(
    g: &GraphView,
    version: SeverityPolicy,
    failures: &mut Vec<PreBindingFailure>,
    ill_formed: &mut Vec<IllFormedConstruct>,
) -> Vec<ComponentDef> {
    let mut out = Vec::new();
    // SHACL §6.2: a component node is a SHACL instance of sh:ConstraintComponent —
    // i.e. typed sh:ConstraintComponent OR any rdfs:subClassOf-descendant of it
    // (the W3C suite declares `ex:ConstraintComponent rdfs:subClassOf
    // sh:ConstraintComponent` and types components with that subclass).
    for node in g.instances_of(&iri(&sh("ConstraintComponent"))) {
        if crate::limits::Limits::current().stopped(0) {
            crate::expansion::exceed();
            break;
        }
        let parameters = parse_declaration(g, &node, version, ill_formed);
        if parameters.is_empty() {
            continue; // a parameter-less component cannot activate by predicate use
        }
        // (sq-0mjfd) A validator query pre-binds `$this`, `$value`, `$currentShape`,
        // `$shapesGraph` and each parameter (§6.3); a pre-binding violation in any
        // validator is a FAILURE for this component (the ASK
        // `unsupported-sparql-006` re-binds `?value`), which then does not run.
        let before = failures.len();
        let mut slot = |slot| parse_validator(g, &node, slot, &parameters, failures);
        let validator = slot("validator");
        let node_validator = slot("nodeValidator");
        let property_validator = slot("propertyValidator");
        if failures.len() > before {
            continue;
        }
        if validator.is_none() && node_validator.is_none() && property_validator.is_none() {
            continue; // no usable validator — skip (lenient)
        }
        out.push(ComponentDef {
            node,
            mandatory: parameters.iter().filter(|p| !p.optional).count(),
            parameters,
            validator,
            node_validator,
            property_validator,
        });
    }
    out
}

/// (sq-5q76d) An explicit `sh:conformanceDisallows` severity set
/// declared in the shapes graph (SHACL 1.2 Core §3.9). Collects the IRI objects
/// of every `sh:conformanceDisallows` triple (a `sh:ValidationReport` may declare
/// several, e.g. `sh:Violation`, `sh:Warning`). `None` when none is declared (the
/// default disallowed set then applies). The W3C
/// `conformance-disallows-001` entry declares it on the EXPECTED report node,
/// which — because that test's shapes graph is the whole file — is visible here.
fn parse_conformance_disallows(g: &GraphView) -> Option<Vec<String>> {
    let mut set: Vec<String> = Vec::new();
    for [_, _, o] in g.triples(None, Some(&sh("conformanceDisallows")), None) {
        if let Term::NamedNode(n) = o {
            let iri = n.as_str().to_string();
            if !set.contains(&iri) {
                set.push(iri);
            }
        }
    }
    if set.is_empty() {
        None
    } else {
        Some(set)
    }
}

/// The first usable value of `slot` (`sh:validator` / `sh:nodeValidator` /
/// `sh:propertyValidator`) of the component `node`. (sq-0mjfd) A query that breaks the
/// pre-binding rules goes to `failures`, and what breaks a syntax rule is noted.
fn parse_validator(
    g: &GraphView,
    node: &Term,
    slot: &'static str,
    parameters: &[ComponentParameter],
    failures: &mut Vec<PreBindingFailure>,
) -> Option<PreparedComponentValidator> {
    let mut pre_bound = vec!["this", "value", "currentShape", "shapesGraph"];
    pre_bound.extend(parameters.iter().map(|p| p.var.as_str()));
    let mut usable = None;
    for v in g.objects(node, &sh(slot)) {
        // The kind of validator that the slot is for comes first.
        let kinds = match slot {
            "validator" => ["ask", "select"],
            _ => ["select", "ask"],
        };
        let Some((kind, text)) = kinds
            .into_iter()
            .find_map(|kind| Some((kind, query_text(g, &v, kind)?)))
        else {
            crate::expansion::note(
                node,
                slot,
                "a validator must have an sh:ask or sh:select query",
            );
            continue;
        };
        // A validator without prefixes of its own uses those of the component (SHACL §6.3),
        // with the `sh:declare`/`owl:imports` chasing of the `sh:sparql` path.
        let mut roots = g.objects(node, &sh("prefixes"));
        roots.extend(g.objects(&v, &sh("prefixes")));
        let prefixes = collect_prefixes_from(g, &roots);
        if !crate::expansion::take_query(g, node, slot, prefixes.len(), text.len()) {
            continue;
        }
        let raw = format!("{prefixes}\n{text}");
        let is_ask = kind == "ask";
        let Some(prepared) = crate::sparql::PreparedValidator::build(&raw, is_ask) else {
            let message =
                "the query of a validator must parse as the ASK or SELECT query it is given as";
            crate::expansion::note(node, slot, message);
            continue;
        };
        if let Err(violation) = prepared.check(&pre_bound) {
            failures.push(PreBindingFailure {
                node: node.clone(),
                message: violation.message(),
            });
            continue;
        }
        if kind != kinds[0] {
            let message = "sh:validator is for ASK queries, sh:nodeValidator and sh:propertyValidator are for SELECT queries";
            crate::expansion::note(node, slot, message);
        }
        if let Some(message) = prepared.misuse(text.contains("PATH")) {
            crate::expansion::note(node, slot, message);
        }
        if usable.is_some() {
            continue;
        }
        let mut messages = g.objects(&v, &sh("message"));
        if messages.is_empty() {
            messages = g.objects(node, &sh("message"));
        }
        let shape_variables = prepared
            .shape_variables()
            .without(|name| parameters.iter().any(|p| p.var == name));
        usable = Some(PreparedComponentValidator {
            prepared,
            messages: messages.into(),
            raw,
            prefixes: prefixes.len(),
            is_ask,
            shape_variables,
        });
    }
    usable
}

/// Notes when the `sh:select` query of `node`, before a path takes the place of `$PATH`, has
/// that variable where SHACL 1.2 SPARQL §4.1 does not allow it.
fn check_path_use(g: &GraphView, node: &Term, prefixes: &str, select: &str) {
    if !crate::expansion::take_query(g, node, "select", prefixes.len(), select.len()) {
        return;
    }
    let query = crate::sparql::PreparedValidator::build(&format!("{prefixes}\n{select}"), false);
    let message = match &query {
        Some(query) => query.misuse(true),
        None => Some(crate::sparql::PATH_USE),
    };
    if let Some(message) = message {
        crate::expansion::note(node, "select", message);
    }
}

/// The query, or a part of one, that `node` gives with the SHACL predicate `local`.
pub(crate) fn query_text(g: &GraphView, node: &Term, local: &'static str) -> Option<String> {
    let values = g.objects(node, &sh(local));
    let text = values.iter().find_map(|value| match value {
        Term::Literal(l) => Some(l),
        _ => None,
    })?;
    if values.len() > 1 || text.datatype().as_str() != XSD_STRING {
        let message = "a query must be given as one string without a language tag";
        crate::expansion::note(node, local, message);
    }
    Some(text.value().to_string())
}

/// The most bytes that [`substitute_path_var`] returns.
fn path_substituted_len(select: &str, pp: &str) -> usize {
    let copies = select.matches("PATH").count();
    copies.saturating_mul(pp.len()).saturating_add(select.len())
}

/// Whether `node` is a SPARQL-based node expression, well-formed or not.
fn is_query_expression(g: &GraphView, node: &Term) -> bool {
    !matches!(node, Term::Literal(_))
        && ["select", "sparqlExpr"]
            .iter()
            .any(|key| matches!(g.object(node, &sh(key)), Some(Term::Literal(_))))
}

/// Substitutes the `$PATH` / `?PATH` query variable (a SHACL property-shape
/// SPARQL pre-binding) with the SPARQL property-path expression `pp`, replacing
/// only WHOLE variable tokens (so `$PATHWAY` is left alone). SHACL §5.2.1.
fn substitute_path_var(select: &str, pp: &str) -> String {
    let mut out = String::with_capacity(select.len());
    let mut rest = select;
    while let Some(pos) = rest.find(['$', '?']) {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..]; // starts with $ or ?
        let body = &tail[1..];
        // Whole-token match of "PATH" delimited by a non-identifier char.
        let is_path_var = body.strip_prefix("PATH").is_some_and(|after| {
            after
                .chars()
                .next()
                .map(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'))
                .unwrap_or(true)
        });
        if is_path_var {
            out.push_str(pp);
            rest = &body[4..]; // past "PATH"
        } else {
            // Not the PATH var: keep the sigil and continue past it.
            out.push_str(&tail[..1]);
            rest = body;
        }
    }
    out.push_str(rest);
    out
}
