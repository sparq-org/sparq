//! Why a shapes graph has no Rust types.

use std::fmt;

/// Why a shapes graph has no Rust types. Shapes and terms are written as in N-Triples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The shapes graph breaks a syntax rule of SHACL.
    IllFormed {
        /// The node with the statement that breaks it.
        node: String,
        /// The rule.
        message: String,
    },
    /// Parts of the shapes graph refer to each other so often that sparq didn't read all.
    TooLarge,
    /// No node shape has a target class, or an IRI and properties or `sh:closed`.
    NoShape,
    /// No node, or none that has a property, can conform to the shape.
    Contradiction {
        /// The shape.
        shape: String,
        /// The predicate whose values can't conform, unless it is the node itself.
        predicate: Option<String>,
        /// The constraints that exclude each other.
        reason: String,
    },
    /// The generated type can't check a constraint of the shape. See
    /// [`Options::allow_unchecked`](crate::Options::allow_unchecked).
    Unsupported {
        /// The shape.
        shape: String,
        /// The predicate, for a constraint on its values.
        predicate: Option<String>,
        /// The constraint.
        constraint: String,
    },
    /// A shape refers to itself through `sh:node`, `sh:and` or `sh:property`.
    Recursive {
        /// The shape.
        shape: String,
    },
    /// Two types, or two fields of one type, would have the same name.
    /// `sh:codeIdentifier` gives a shape or a class another name.
    SameName {
        /// The Rust name.
        name: String,
        /// The first shape, class or predicate.
        first: String,
        /// The second one.
        second: String,
    },
    /// No Rust name can be made for a shape, a class or a predicate, or the name is that of
    /// a type that the generated code uses. `sh:codeIdentifier` gives it another name.
    NoName {
        /// The shape, class or predicate.
        node: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const RENAME: &str = "give one another name with sh:codeIdentifier";
        match self {
            Self::IllFormed { node, message } => write!(f, "{node} is ill-formed: {message}"),
            Self::NoShape => f.write_str(
                "there is no node shape with a target class, or with an IRI and properties",
            ),
            Self::TooLarge => f.write_str("the shapes refer to each other too often"),
            Self::Contradiction {
                shape,
                predicate: Some(predicate),
                reason,
            } => write!(f, "{shape}: no value of {predicate} can conform: {reason}"),
            Self::Contradiction { shape, reason, .. } => {
                write!(f, "{shape}: no node can conform: {reason}")
            }
            Self::Unsupported {
                shape,
                predicate,
                constraint,
            } => {
                write!(f, "{shape}: a Rust type can't check {constraint}")?;
                match predicate {
                    Some(predicate) => write!(f, " on the values of {predicate}"),
                    None => Ok(()),
                }
            }
            Self::Recursive { shape } => {
                write!(f, "{shape} refers to itself; sh:class makes a reference instead")
            }
            Self::SameName {
                name,
                first,
                second,
            } => write!(f, "{first} and {second} are both named {name}; {RENAME}"),
            Self::NoName { node } => write!(f, "{node} has no usable Rust name; {RENAME}"),
        }
    }
}

impl std::error::Error for Error {}
