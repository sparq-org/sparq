//! The verifier names exactly what successful evaluation will disclose.
use std::fmt;

/// An additional property proved about evaluated operands of live rows.
/// The derived order is the lexicographic order of the wire names.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum Condition {
    /// A potentially distinguishing key or choice is not a blank node.
    NoBlankKey = 0,
    /// A private IRI order key fits the reversible thirty-byte encoding.
    ShortIri = 1,
    /// Character operations use short text and no opaque literals.
    ShortText = 2,
    /// Each exact aggregate total fits its integer or fixed-point interval.
    TotalRange = 3,
}

impl Condition {
    const ALL: [Self; 4] = [
        Self::NoBlankKey,
        Self::ShortIri,
        Self::ShortText,
        Self::TotalRange,
    ];

    /// The canonical name in `dataConditions`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoBlankKey => "no-blank-key",
            Self::ShortIri => "short-iri",
            Self::ShortText => "short-text",
            Self::TotalRange => "total-range",
        }
    }

    /// Parse one canonical wire name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

/// A small, copyable set for admission errors and setup headers.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub struct ConditionSet(u8);

impl ConditionSet {
    /// Represent a set for diagnostics. Admission compares the original
    /// request list directly, so duplicate and unsorted names are rejected.
    pub fn new(conditions: &[Condition]) -> Self {
        Self(conditions.iter().fold(0, |bits, &c| bits | (1 << c as u8)))
    }

    pub(crate) fn bits(self) -> u8 {
        self.0
    }

    pub(crate) fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub(crate) fn contains(self, c: Condition) -> bool {
        self.0 & (1 << c as u8) != 0
    }

    /// The only list accepted in the request, including the empty case.
    pub fn to_vec(self) -> Vec<Condition> {
        Condition::ALL
            .into_iter()
            .filter(|&c| self.contains(c))
            .collect()
    }
}

impl fmt::Debug for ConditionSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.to_vec().into_iter().map(Condition::as_str))
            .finish()
    }
}
