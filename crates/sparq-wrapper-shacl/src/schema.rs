//! The Rust types of a shapes graph, before they are written as text.

use oxrdf::Term;
use sparq_wrapper::TermKind;

/// The Rust types of a shapes graph, sorted by their names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schema {
    /// The structs.
    pub types: Vec<Type>,
    /// Empty types that name a class for a reference. No shape, or more than one, has such
    /// a class as its target.
    pub classes: Vec<Class>,
}

/// A class without a struct of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    /// The name of the Rust type.
    pub name: String,
    /// The IRI of the class.
    pub iri: String,
}

/// A struct for the nodes that conform to a shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Type {
    /// The name of the struct.
    pub name: String,
    /// The shape, as N-Triples writes it. Several shapes are separated by `, `.
    pub shape: String,
    /// The IRIs of the target classes.
    pub classes: Vec<String>,
    /// The constraints on the node.
    pub focus: Values,
    /// The properties, sorted by their predicates.
    pub properties: Vec<Property>,
    /// The predicates that a closed shape allows.
    pub closed: Option<Vec<String>>,
    /// The constraints that the struct doesn't check.
    pub unchecked: Vec<String>,
}

/// The values of one predicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    /// The IRI of the predicate.
    pub predicate: String,
    /// The least number of values.
    pub min: u64,
    /// The greatest number of values.
    pub max: Option<u64>,
    /// The constraints on each value.
    pub values: Values,
    /// Terms that have to be among the values.
    pub has: Vec<Term>,
    /// The value of a node without one.
    pub default: Option<Term>,
    /// The field of the struct. A property that may have no value has none.
    pub field: Option<Field>,
    /// The constraints that the struct doesn't check.
    pub unchecked: Vec<String>,
}

/// Constraints on a single term.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Values {
    /// The allowed kinds of terms.
    pub kinds: Option<Vec<TermKind>>,
    /// The IRIs of the allowed datatypes.
    pub datatypes: Option<Vec<String>>,
    /// The term is an instance of one class of each group.
    pub classes: Vec<Vec<String>>,
    /// The allowed terms.
    pub one_of: Option<Vec<Term>>,
}

/// A field of a struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// The name of the field.
    pub name: String,
    /// How many values it holds.
    pub arity: Arity,
    /// The type of one value.
    pub value: Value,
}

/// How many values a field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arity {
    /// Exactly one: `T`.
    Required,
    /// At most one: `Option<T>`.
    Optional,
    /// Any other number, which is checked: `Vec<T>`.
    Many,
}

/// The Rust type of one value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A type of the standard library, such as `i32`.
    Scalar(&'static str),
    /// A type of `sparq_wrapper::model`, such as `Literal`.
    Term(&'static str),
    /// A reference to the node of a struct, or to an instance of a class.
    Ref(String),
    /// A nested struct.
    Nested(String),
}
