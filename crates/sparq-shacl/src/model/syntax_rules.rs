//! The syntax rules of SHACL 1.2 that limit how many values of a property a shape has, and
//! those that keep a property away from some shapes.

use oxrdf::Term;
use rustc_hash::FxHashSet;
use sparq_core::dict::Id;

use super::{sh, Component, ShapesModel};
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
                self.record_ill_formed(&node, name, message);
                self.ill_formed_parameters += 1;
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
}

/// The node, the local name of the property, and the rule that they break.
struct Broken(Term, &'static str, String);
