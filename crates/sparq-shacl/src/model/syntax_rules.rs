//! The syntax rules of SHACL 1.2 on how many values of a property a shape has, on the type of
//! the values, and on which shapes can have the property. Validation applies the shapes that
//! break them all the same.

use oxrdf::Term;
use rustc_hash::FxHashSet;
use sparq_core::dict::Id;

use super::{is_message, is_string, sh, Component, ShapesModel, NO_MESSAGE};
use crate::parameters::is_boolean;
use crate::path::Path;
use crate::view::GraphView;

/// The SHACL properties of which a shape has at most one value.
const AT_MOST_ONE: [&str; 27] = [
    "severity",
    "deactivated",
    "values",
    "defaultValue",
    "datatype",
    "nodeKind",
    "minCount",
    "maxCount",
    "minExclusive",
    "minInclusive",
    "maxExclusive",
    "maxInclusive",
    "minLength",
    "maxLength",
    "singleLine",
    "languageIn",
    "uniqueLang",
    "minListLength",
    "maxListLength",
    "uniqueMembers",
    "in",
    // "Shapes that have more than one value for any of the parameters of such components",
    // those with several parameters, "are ill-formed".
    "pattern",
    "flags",
    "closed",
    "ignoredProperties",
    "reifierShape",
    "reificationRequired",
];

/// The parameters of the two components that count the values conforming to a shape.
const QUALIFIED: [&str; 4] = [
    "qualifiedValueShape",
    "qualifiedMinCount",
    "qualifiedMaxCount",
    "qualifiedValueShapesDisjoint",
];

/// The values of these are of the type `xsd:boolean`.
const BOOLEANS: [&str; 7] = [
    "deactivated",
    "singleLine",
    "uniqueLang",
    "uniqueMembers",
    "closed",
    "reificationRequired",
    "qualifiedValueShapesDisjoint",
];

/// "Node shapes cannot have any value for" these.
const PROPERTY_SHAPES_ONLY: [&str; 6] = [
    "minCount",
    "maxCount",
    "uniqueLang",
    "lessThan",
    "lessThanOrEquals",
    "qualifiedValueShape",
];

/// A property shape with one of these needs an IRI as its path.
const PREDICATE_PATH_ONLY: [&str; 3] = ["values", "defaultValue", "reifierShape"];

impl ShapesModel {
    /// Records the shapes and SPARQL-based constraints that break one of these rules.
    pub(super) fn record_broken_rules(&mut self, g: &GraphView) {
        let mut broken = Vec::new();
        self.repeated(g, &mut broken);
        self.misplaced(g, &mut broken);
        self.mistyped(g, &mut broken);
        self.wrong_kind_of_shape(g, &mut broken);
        if broken.is_empty() {
            return;
        }
        // A statement with a wrong value, or a property shape without its path, is on record
        // for that alone.
        let on_record = self.ill_formed.iter();
        let mut recorded: FxHashSet<(Term, String)> = on_record
            .map(|construct| (construct.node.clone(), construct.predicate.clone()))
            .collect();
        for Broken(node, name, message) in broken {
            let pathless = PROPERTY_SHAPES_ONLY.contains(&name)
                && recorded.contains(&(node.clone(), sh("path")));
            if !pathless && recorded.insert((node.clone(), sh(name))) {
                self.record_applied(&node, name, message);
            }
        }
    }

    /// The nodes with more values than they can have.
    fn repeated(&self, g: &GraphView, broken: &mut Vec<Broken>) {
        let constraints: FxHashSet<&Term> = self
            .shapes
            .iter()
            .flat_map(|shape| &shape.components)
            .filter_map(|component| match component {
                Component::Sparql(constraint) => Some(&self.sparql[*constraint].node),
                _ => None,
            })
            .collect();
        for name in AT_MOST_ONE.into_iter().chain(QUALIFIED) {
            // The parse of the constraints checks their `sh:deactivated`.
            let at_constraint = |node: &Term| name == "severity" && constraints.contains(node);
            for node in g.subjects_with_several(&sh(name)) {
                if self.by_node.contains_key(&node) || at_constraint(&node) {
                    let message = format!("sh:{name} must have at most one value");
                    broken.push(Broken(node, name, message));
                }
            }
        }
    }

    /// The shapes with a property that their path, or the lack of one, rules out.
    fn misplaced(&self, g: &GraphView, broken: &mut Vec<Broken>) {
        let used = |names: &[&'static str]| -> Vec<(&'static str, Id)> {
            let ids = names
                .iter()
                .map(|name| Some((*name, g.pred_id(&sh(name))?)));
            ids.flatten().collect()
        };
        let counting = used(&PROPERTY_SHAPES_ONLY);
        let predicate_only = used(&PREDICATE_PATH_ONLY);
        for shape in &self.shapes {
            let (names, why) = match &shape.path {
                Some(Path::Predicate(_)) => continue,
                Some(_) => (&predicate_only, "needs an sh:path that is an IRI"),
                None => (&counting, "is only for property shapes"),
            };
            if names.is_empty() {
                continue;
            }
            let predicates = g.predicate_ids(&shape.node);
            for (name, _) in names.iter().filter(|(_, id)| predicates.contains(id)) {
                broken.push(Broken(shape.node.clone(), name, format!("sh:{name} {why}")));
            }
        }
    }

    /// The shapes with a literal of a wrong type, or with another value that is applied though
    /// it breaks a rule. The parse of the shapes has recorded the values that can't be applied.
    fn mistyped(&self, g: &GraphView, broken: &mut Vec<Broken>) {
        let mut check = |name: &'static str, is_wrong: &dyn Fn(&Term) -> bool, message: &str| {
            for [node, _, value] in g.triples(None, Some(&sh(name)), None) {
                if is_wrong(&value) && self.by_node.contains_key(&node) {
                    broken.push(Broken(node, name, message.to_owned()));
                }
            }
        };
        for name in BOOLEANS {
            let is_wrong = |o: &Term| matches!(o, Term::Literal(_)) && !is_boolean(o);
            check(
                name,
                &is_wrong,
                &format!("the value of sh:{name} must be an xsd:boolean"),
            );
        }
        for name in ["pattern", "flags"] {
            let message = format!("the value of sh:{name} must be an xsd:string");
            check(name, &|o| !is_string(o), &message);
        }
        let unknown = |o: &Term| matches!(o, Term::Literal(l) if l.value().contains(|flag| !"smixq".contains(flag)));
        check(
            "flags",
            &unknown,
            "sh:flags can have only the flags s, m, i, x and q",
        );
        check("message", &|o| !is_message(o), NO_MESSAGE);
        let is_blank = |o: &Term| matches!(o, Term::BlankNode(_));
        check(
            "targetClass",
            &is_blank,
            "the value of sh:targetClass must be an IRI",
        );
    }

    /// The node shapes with a path, and the shapes that refer to a property shape where only a
    /// node shape can be.
    fn wrong_kind_of_shape(&self, g: &GraphView, broken: &mut Vec<Broken>) {
        let is_property_shape = |shape: usize| self.shapes[shape].path.is_some();
        for class in ["NodeShape", "ShapeClass"] {
            for node in g.instances_of(&super::iri(&sh(class))) {
                if self
                    .by_node
                    .get(&node)
                    .is_some_and(|shape| is_property_shape(*shape))
                {
                    let message = "a shape of the type sh:NodeShape cannot have sh:path".to_owned();
                    broken.push(Broken(node, "path", message));
                }
            }
        }
        for shape in &self.shapes {
            for component in &shape.components {
                let (name, other) = match component {
                    Component::Node(other) => ("node", other),
                    Component::MemberShape(other) => ("memberShape", other),
                    Component::ReifierShape { shape, .. } => ("reifierShape", shape),
                    _ => continue,
                };
                if is_property_shape(*other) {
                    let message = format!("the value of sh:{name} must be a node shape");
                    broken.push(Broken(shape.node.clone(), name, message));
                }
            }
        }
    }
}

/// The node, the local name of the property, and the rule that they break.
struct Broken(Term, &'static str, String);
