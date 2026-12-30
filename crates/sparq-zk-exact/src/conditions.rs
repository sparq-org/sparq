//! The verifier names exactly what successful evaluation will disclose.
use std::fmt;

/// An additional property that the relation proves about the selected data.
/// The derived order is the lexicographic order of the wire names.
///
/// [`Self::FewRows`] is about every selected credential. The others are about
/// the evaluated operands of live rows.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Condition {
    /// For each predicate that a pattern names and that has no page of its
    /// own, every selected credential has at most eight statements.
    FewRows,
    /// A potentially distinguishing key or choice is not a blank node.
    NoBlankKey,
    /// A private IRI order key fits the reversible thirty-byte encoding.
    ShortIri,
    /// Character operations use short text and no opaque literals.
    ShortText,
    /// Each exact aggregate total fits its integer or fixed-point interval.
    TotalRange,
}

impl Condition {
    pub(crate) const ALL: [Self; 5] = [
        Self::FewRows,
        Self::NoBlankKey,
        Self::ShortIri,
        Self::ShortText,
        Self::TotalRange,
    ];

    /// The canonical name in `dataConditions`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FewRows => "few-rows",
            Self::NoBlankKey => "no-blank-key",
            Self::ShortIri => "short-iri",
            Self::ShortText => "short-text",
            Self::TotalRange => "total-range",
        }
    }

    // The position in a setup header. A new condition takes the next free
    // one, so the headers of all other circuits stay as they are.
    const fn bit(self) -> u8 {
        match self {
            Self::NoBlankKey => 1,
            Self::ShortIri => 1 << 1,
            Self::ShortText => 1 << 2,
            Self::TotalRange => 1 << 3,
            Self::FewRows => 1 << 4,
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
        Self(conditions.iter().fold(0, |bits, &c| bits | c.bit()))
    }

    pub(crate) fn bits(self) -> u8 {
        self.0
    }

    pub(crate) fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// Whether a condition is about the evaluated operands of live rows.
    pub(crate) fn on_operands(self) -> bool {
        self.0 & !Condition::FewRows.bit() != 0
    }

    pub(crate) fn contains(self, c: Condition) -> bool {
        self.0 & c.bit() != 0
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
