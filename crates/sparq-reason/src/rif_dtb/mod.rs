//! The datatypes and built-ins of
//! [RIF-DTB](https://www.w3.org/TR/rif-dtb/) (`rif-builtins`).
//!
//! [`Builtin`] names them. The N3 engine evaluates a call for the predicates `func:…`, `pred:…` and the datatype casts, and the RIF
//! front end ([`crate::rif`]) lowers its calls to the same predicates.
//!
//! # Values, not spellings
//!
//! Arguments are read as data values. `1`, `1.0` and `"01"^^xs:byte` are
//! one value, `1` and `1.0E0` are two, and two `xs:dateTime` constants with different
//! timezone offsets are two values that `pred:dateTime-equal` finds equal. Results are
//! written in one canonical form, an exact number as `xs:integer` whenever it is whole.
//!
//! # Where the standard says nothing
//!
//! RIF-DTB leaves a call unspecified when an argument is outside the domain: a string
//! where a number is wanted, a division by zero, a list position past the end, a
//! date without timezone where one is needed. Such a call has no value here and no truth
//! value either, so a rule that needs one does not fire.
//!
//! A value that exists but that this implementation cannot give is reported as a cut
//! instead, so that nothing is concluded from its absence. That holds for numbers beyond
//! 38 digits, for regular expressions with back-references, Unicode block names or a class
//! that is excluded from while case is ignored, and for `func:intersect` and `func:except`
//! when their result has an item twice, where the sources disagree.

mod eval;
mod strings;
mod temporal;
mod value;

pub(crate) use eval::{call, Host};
pub(crate) use value::{canonical, same};

use crate::n3::Term;

/// The namespace of the RIF functions.
pub(crate) const FUNC: &str = "http://www.w3.org/2007/rif-builtin-function#";
/// The namespace of the RIF predicates.
pub(crate) const PRED: &str = "http://www.w3.org/2007/rif-builtin-predicate#";
/// The start of the IRIs that stand for the `rif:local` constants of a RIF document. Such a
/// constant is no IRI there.
pub(crate) const LOCAL: &str = "urn:sparq:rif:local:";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// Why a call has no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Miss {
    /// An argument is outside the built-in's domain, or the function is an error there.
    Undefined,
    /// The value exists, but the exact arithmetic or the regular expressions used here
    /// cannot produce it.
    Unrepresentable,
}

/// A step of an evaluation.
pub(crate) type Step<T> = Result<T, Miss>;

/// `None` as [`Miss::Undefined`].
fn defined<T>(v: Option<T>) -> Step<T> {
    v.ok_or(Miss::Undefined)
}

/// `None` of a checked exact operation as [`Miss::Unrepresentable`].
fn exact<T>(v: Option<T>) -> Step<T> {
    v.ok_or(Miss::Unrepresentable)
}

/// The result of a call.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Output {
    /// The value of a function.
    Term(Term),
    /// The truth value of a predicate.
    Truth(bool),
}

macro_rules! datatypes {
    ($($(#[$m:meta])* $variant:ident = $ns:ident $name:literal,)*) => {
        /// A datatype RIF-DTB requires, as the target of a cast or a guard predicate.
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        #[non_exhaustive]
        pub enum Datatype { $($(#[$m])* $variant,)* }

        impl Datatype {
            /// Every datatype.
            pub const ALL: &'static [Datatype] = &[$(Datatype::$variant,)*];

            /// The local name, which is also the end of the guard predicates' names.
            pub fn name(self) -> &'static str {
                match self { $(Datatype::$variant => $name,)* }
            }

            fn namespace(self) -> &'static str {
                match self { $(Datatype::$variant => $ns,)* }
            }

            fn from_name(name: &str) -> Option<Datatype> {
                Some(match name { $($name => Datatype::$variant,)* _ => return None })
            }
        }
    };
}

datatypes! {
    /// `xs:anyURI`.
    AnyUri = XSD "anyURI",
    /// `xs:base64Binary`.
    Base64Binary = XSD "base64Binary",
    /// `xs:boolean`.
    Boolean = XSD "boolean",
    /// `xs:date`.
    Date = XSD "date",
    /// `xs:dateTime`.
    DateTime = XSD "dateTime",
    /// `xs:dateTimeStamp`.
    DateTimeStamp = XSD "dateTimeStamp",
    /// `xs:double`.
    Double = XSD "double",
    /// `xs:float`.
    Float = XSD "float",
    /// `xs:hexBinary`.
    HexBinary = XSD "hexBinary",
    /// `xs:decimal`.
    Decimal = XSD "decimal",
    /// `xs:integer`.
    Integer = XSD "integer",
    /// `xs:long`.
    Long = XSD "long",
    /// `xs:int`.
    Int = XSD "int",
    /// `xs:short`.
    Short = XSD "short",
    /// `xs:byte`.
    Byte = XSD "byte",
    /// `xs:nonNegativeInteger`.
    NonNegativeInteger = XSD "nonNegativeInteger",
    /// `xs:positiveInteger`.
    PositiveInteger = XSD "positiveInteger",
    /// `xs:unsignedLong`.
    UnsignedLong = XSD "unsignedLong",
    /// `xs:unsignedInt`.
    UnsignedInt = XSD "unsignedInt",
    /// `xs:unsignedShort`.
    UnsignedShort = XSD "unsignedShort",
    /// `xs:unsignedByte`.
    UnsignedByte = XSD "unsignedByte",
    /// `xs:nonPositiveInteger`.
    NonPositiveInteger = XSD "nonPositiveInteger",
    /// `xs:negativeInteger`.
    NegativeInteger = XSD "negativeInteger",
    /// `xs:string`.
    String = XSD "string",
    /// `xs:normalizedString`.
    NormalizedString = XSD "normalizedString",
    /// `xs:token`.
    Token = XSD "token",
    /// `xs:language`.
    Language = XSD "language",
    /// `xs:Name`.
    Name = XSD "Name",
    /// `xs:NCName`.
    NcName = XSD "NCName",
    /// `xs:NMTOKEN`.
    NmToken = XSD "NMTOKEN",
    /// `xs:time`.
    Time = XSD "time",
    /// `xs:dayTimeDuration`.
    DayTimeDuration = XSD "dayTimeDuration",
    /// `xs:yearMonthDuration`.
    YearMonthDuration = XSD "yearMonthDuration",
    /// `rdf:PlainLiteral`.
    PlainLiteral = RDF "PlainLiteral",
    /// `rdf:XMLLiteral`.
    XmlLiteral = RDF "XMLLiteral",
}

impl Datatype {
    /// The datatype of an IRI.
    pub fn from_iri(iri: &str) -> Option<Datatype> {
        let name = iri.strip_prefix(XSD).or_else(|| iri.strip_prefix(RDF))?;
        Datatype::from_name(name).filter(|d| iri.starts_with(d.namespace()))
    }

    /// The datatype's IRI.
    pub fn iri(self) -> String {
        format!("{}{}", self.namespace(), self.name())
    }
}

/// How many inputs a call takes: the least number, and the most where there is one.
type Inputs = (usize, Option<usize>);

macro_rules! inputs {
    ($n:literal) => { ($n, Some($n)) };
    ($n:literal to $m:literal) => { ($n, Some($m)) };
    ($n:literal or more) => { ($n, None) };
}

macro_rules! builtins {
    ($($(#[$m:meta])* $variant:ident = $ns:ident $name:literal $(| $alias:literal)* ($($inputs:tt)*),)*) => {
        /// A built-in function or predicate of RIF-DTB: an externally defined `func:` or
        /// `pred:` term, a cast to a datatype, or a guard on a datatype.
        ///
        /// A **predicate** ([`Builtin::is_filter`]) only has inputs. A **function**
        /// computes one value from its inputs, which [`crate::rif::Atom::Builtin`] keeps
        /// as its last argument.
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        #[non_exhaustive]
        pub enum Builtin {
            $(#[doc = concat!("`", builtins!(@prefix $ns), $name, "`.")] $(#[$m])* $variant,)*
            /// The cast to a datatype, named by the datatype's own IRI (`xs:integer`).
            Cast(Datatype),
            /// `pred:is-literal-DATATYPE`: whether the argument is a value of the datatype.
            IsLiteral(Datatype),
            /// `pred:is-literal-not-DATATYPE`: whether the argument is a data value that the
            /// datatype does not have.
            IsLiteralNot(Datatype),
        }

        impl Builtin {
            const NAMED: &'static [Builtin] = &[$(Builtin::$variant,)*];

            fn local(self) -> Option<(&'static str, &'static str)> {
                Some(match self {
                    $(Builtin::$variant => ($ns, $name),)*
                    Builtin::Cast(_) | Builtin::IsLiteral(_) | Builtin::IsLiteralNot(_) => return None,
                })
            }

            fn named(ns: &str, name: &str) -> Option<Builtin> {
                Some(match name {
                    $($name $(| $alias)* if ns == $ns => Builtin::$variant,)*
                    _ => return None,
                })
            }

            /// How many inputs the call takes, without a function's result: the least
            /// number, and the most (`None` when there is no upper bound).
            pub fn inputs(self) -> (usize, Option<usize>) {
                const fn check(i: Inputs) -> Inputs { i }
                match self {
                    $(Builtin::$variant => check(inputs!($($inputs)*)),)*
                    Builtin::Cast(_) | Builtin::IsLiteral(_) | Builtin::IsLiteralNot(_) => (1, Some(1)),
                }
            }
        }
    };
    (@prefix FUNC) => { "func:" };
    (@prefix PRED) => { "pred:" };
}

builtins! {
    // Terms
    LiteralNotIdentical = PRED "literal-not-identical" (2),
    /// The first argument is an IRI and the second its text.
    IriString = PRED "iri-string" (2),
    // Numbers
    NumericEqual = PRED "numeric-equal" (2),
    NumericNotEqual = PRED "numeric-not-equal" (2),
    NumericLessThan = PRED "numeric-less-than" (2),
    NumericGreaterThan = PRED "numeric-greater-than" (2),
    NumericNotGreaterThan = PRED "numeric-less-than-or-equal" | "numeric-not-greater-than" (2),
    NumericNotLessThan = PRED "numeric-greater-than-or-equal" | "numeric-not-less-than" (2),
    NumericAdd = FUNC "numeric-add" (2),
    NumericSubtract = FUNC "numeric-subtract" (2),
    NumericMultiply = FUNC "numeric-multiply" (2),
    NumericDivide = FUNC "numeric-divide" (2),
    /// The quotient cut off towards zero.
    NumericIntegerDivide = FUNC "numeric-integer-divide" (2),
    /// The remainder, with the sign of the dividend.
    NumericMod = FUNC "numeric-mod" | "numeric-integer-mod" (2),
    // Booleans
    BooleanNot = FUNC "not" (1),
    BooleanEqual = PRED "boolean-equal" (2),
    BooleanLessThan = PRED "boolean-less-than" (2),
    BooleanGreaterThan = PRED "boolean-greater-than" (2),
    // Strings
    StringCompare = FUNC "compare" (2 to 3),
    StringConcat = FUNC "concat" (2 or more),
    /// The last input is the separator.
    StringJoin = FUNC "string-join" (2 or more),
    StringSubstring = FUNC "substring" (2 to 3),
    StringLength = FUNC "string-length" (1),
    StringUpperCase = FUNC "upper-case" (1),
    StringLowerCase = FUNC "lower-case" (1),
    StringEncodeForUri = FUNC "encode-for-uri" (1),
    StringIriToUri = FUNC "iri-to-uri" (1),
    StringEscapeHtmlUri = FUNC "escape-html-uri" (1),
    StringSubstringBefore = FUNC "substring-before" (2 to 3),
    StringSubstringAfter = FUNC "substring-after" (2 to 3),
    /// Replaces every match of a regular expression.
    StringReplace = FUNC "replace" (3 to 4),
    StringContains = PRED "contains" (2 to 3),
    StringStartsWith = PRED "starts-with" (2 to 3),
    StringEndsWith = PRED "ends-with" (2 to 3),
    /// A search for a regular expression.
    StringMatches = PRED "matches" (2 to 3),
    // Dates and times
    YearFromDateTime = FUNC "year-from-dateTime" (1),
    MonthFromDateTime = FUNC "month-from-dateTime" (1),
    DayFromDateTime = FUNC "day-from-dateTime" (1),
    HoursFromDateTime = FUNC "hours-from-dateTime" (1),
    MinutesFromDateTime = FUNC "minutes-from-dateTime" (1),
    SecondsFromDateTime = FUNC "seconds-from-dateTime" (1),
    YearFromDate = FUNC "year-from-date" (1),
    MonthFromDate = FUNC "month-from-date" (1),
    DayFromDate = FUNC "day-from-date" (1),
    HoursFromTime = FUNC "hours-from-time" (1),
    MinutesFromTime = FUNC "minutes-from-time" (1),
    SecondsFromTime = FUNC "seconds-from-time" (1),
    TimezoneFromDateTime = FUNC "timezone-from-dateTime" (1),
    TimezoneFromDate = FUNC "timezone-from-date" (1),
    TimezoneFromTime = FUNC "timezone-from-time" (1),
    YearsFromDuration = FUNC "years-from-duration" (1),
    MonthsFromDuration = FUNC "months-from-duration" (1),
    DaysFromDuration = FUNC "days-from-duration" (1),
    HoursFromDuration = FUNC "hours-from-duration" (1),
    MinutesFromDuration = FUNC "minutes-from-duration" (1),
    SecondsFromDuration = FUNC "seconds-from-duration" (1),
    SubtractDateTimes = FUNC "subtract-dateTimes" (2),
    SubtractDates = FUNC "subtract-dates" (2),
    SubtractTimes = FUNC "subtract-times" (2),
    AddYearMonthDurations = FUNC "add-yearMonthDurations" (2),
    SubtractYearMonthDurations = FUNC "subtract-yearMonthDurations" (2),
    MultiplyYearMonthDuration = FUNC "multiply-yearMonthDuration" (2),
    DivideYearMonthDuration = FUNC "divide-yearMonthDuration" (2),
    DivideYearMonthDurationByYearMonthDuration =
        FUNC "divide-yearMonthDuration-by-yearMonthDuration" (2),
    AddDayTimeDurations = FUNC "add-dayTimeDurations" (2),
    SubtractDayTimeDurations = FUNC "subtract-dayTimeDurations" (2),
    MultiplyDayTimeDuration = FUNC "multiply-dayTimeDuration" (2),
    DivideDayTimeDuration = FUNC "divide-dayTimeDuration" (2),
    DivideDayTimeDurationByDayTimeDuration =
        FUNC "divide-dayTimeDuration-by-dayTimeDuration" (2),
    AddYearMonthDurationToDateTime = FUNC "add-yearMonthDuration-to-dateTime" (2),
    AddYearMonthDurationToDate = FUNC "add-yearMonthDuration-to-date" (2),
    AddDayTimeDurationToDateTime = FUNC "add-dayTimeDuration-to-dateTime" (2),
    AddDayTimeDurationToDate = FUNC "add-dayTimeDuration-to-date" (2),
    AddDayTimeDurationToTime = FUNC "add-dayTimeDuration-to-time" (2),
    SubtractYearMonthDurationFromDateTime =
        FUNC "subtract-yearMonthDuration-from-dateTime" (2),
    SubtractYearMonthDurationFromDate = FUNC "subtract-yearMonthDuration-from-date" (2),
    SubtractDayTimeDurationFromDateTime = FUNC "subtract-dayTimeDuration-from-dateTime" (2),
    SubtractDayTimeDurationFromDate = FUNC "subtract-dayTimeDuration-from-date" (2),
    SubtractDayTimeDurationFromTime = FUNC "subtract-dayTimeDuration-from-time" (2),
    DateTimeEqual = PRED "dateTime-equal" (2),
    DateTimeNotEqual = PRED "dateTime-not-equal" (2),
    DateTimeLessThan = PRED "dateTime-less-than" (2),
    DateTimeGreaterThan = PRED "dateTime-greater-than" (2),
    DateTimeNotGreaterThan = PRED "dateTime-less-than-or-equal" (2),
    DateTimeNotLessThan = PRED "dateTime-greater-than-or-equal" (2),
    DateEqual = PRED "date-equal" (2),
    DateNotEqual = PRED "date-not-equal" (2),
    DateLessThan = PRED "date-less-than" (2),
    DateGreaterThan = PRED "date-greater-than" (2),
    DateNotGreaterThan = PRED "date-less-than-or-equal" (2),
    DateNotLessThan = PRED "date-greater-than-or-equal" (2),
    TimeEqual = PRED "time-equal" (2),
    TimeNotEqual = PRED "time-not-equal" (2),
    TimeLessThan = PRED "time-less-than" (2),
    TimeGreaterThan = PRED "time-greater-than" (2),
    TimeNotGreaterThan = PRED "time-less-than-or-equal" (2),
    TimeNotLessThan = PRED "time-greater-than-or-equal" (2),
    DurationEqual = PRED "duration-equal" (2),
    DurationNotEqual = PRED "duration-not-equal" (2),
    YearMonthDurationLessThan = PRED "yearMonthDuration-less-than" (2),
    YearMonthDurationGreaterThan = PRED "yearMonthDuration-greater-than" (2),
    YearMonthDurationNotGreaterThan = PRED "yearMonthDuration-less-than-or-equal" (2),
    YearMonthDurationNotLessThan = PRED "yearMonthDuration-greater-than-or-equal" (2),
    DayTimeDurationLessThan = PRED "dayTimeDuration-less-than" (2),
    DayTimeDurationGreaterThan = PRED "dayTimeDuration-greater-than" (2),
    DayTimeDurationNotGreaterThan = PRED "dayTimeDuration-less-than-or-equal" (2),
    DayTimeDurationNotLessThan = PRED "dayTimeDuration-greater-than-or-equal" (2),
    // Text with a language tag
    PlainLiteralFromStringLang = FUNC "PlainLiteral-from-string-lang" (2),
    StringFromPlainLiteral = FUNC "string-from-PlainLiteral" (1),
    LangFromPlainLiteral = FUNC "lang-from-PlainLiteral" (1),
    PlainLiteralCompare = FUNC "PlainLiteral-compare" (2),
    PlainLiteralLength = FUNC "PlainLiteral-length" (1),
    MatchesLanguageRange = PRED "matches-language-range" (2),
    // Lists
    IsList = PRED "is-list" (1),
    /// The second argument is an item of the first.
    ListContains = PRED "list-contains" (2),
    MakeList = FUNC "make-list" (0 or more),
    ListLength = FUNC "count" (1),
    /// The item at a position; -1 is the last.
    ListGet = FUNC "get" (2),
    /// The items from one position up to, not including, another.
    ListSublist = FUNC "sublist" (2 to 3),
    ListAppend = FUNC "append" (2 or more),
    ListConcatenate = FUNC "concatenate" (1 or more),
    ListInsertBefore = FUNC "insert-before" (3),
    ListRemove = FUNC "remove" (2),
    ListReverse = FUNC "reverse" (1),
    ListIndexOf = FUNC "index-of" (2),
    ListUnion = FUNC "union" (1 or more),
    ListDistinctValues = FUNC "distinct-values" (1),
    ListIntersect = FUNC "intersect" (2),
    ListExcept = FUNC "except" (2),
}

impl Builtin {
    /// The built-in an IRI names, if it is one of RIF-DTB.
    pub fn from_iri(iri: &str) -> Option<Builtin> {
        if let Some(name) = iri.strip_prefix(FUNC) {
            return Builtin::named(FUNC, name);
        }
        if let Some(name) = iri.strip_prefix(PRED) {
            if let Some(b) = Builtin::named(PRED, name) {
                return Some(b);
            }
            let guard = name.strip_prefix("is-literal-")?;
            return match guard.strip_prefix("not-") {
                Some(d) => Datatype::from_name(d).map(Builtin::IsLiteralNot),
                None => Datatype::from_name(guard).map(Builtin::IsLiteral),
            };
        }
        Datatype::from_iri(iri).map(Builtin::Cast)
    }

    /// The IRI RIF-DTB gives the built-in.
    pub fn iri(self) -> String {
        match (self.local(), self) {
            (Some((ns, name)), _) => format!("{ns}{name}"),
            (_, Builtin::Cast(d)) => d.iri(),
            (_, Builtin::IsLiteral(d)) => format!("{PRED}is-literal-{}", d.name()),
            (_, Builtin::IsLiteralNot(d)) => format!("{PRED}is-literal-not-{}", d.name()),
            _ => unreachable!("every other variant has a local name"),
        }
    }

    /// Every built-in.
    pub fn all() -> impl Iterator<Item = Builtin> {
        let each = |f: fn(Datatype) -> Builtin| Datatype::ALL.iter().copied().map(f);
        Builtin::NAMED
            .iter()
            .copied()
            .chain(each(Builtin::Cast))
            .chain(each(Builtin::IsLiteral))
            .chain(each(Builtin::IsLiteralNot))
    }

    /// `true` for the **predicate** built-ins, whose arguments are all inputs; `false` for
    /// the **function** built-ins, where a call's last argument is the computed value.
    pub fn is_filter(self) -> bool {
        match (self.local(), self) {
            (Some((ns, _)), _) => ns == PRED,
            (_, b) => !matches!(b, Builtin::Cast(_)),
        }
    }

    /// Whether the call takes any number of inputs from a least number on.
    pub fn is_variadic(self) -> bool {
        self.inputs().1.is_none()
    }

    /// Whether a call may have `n` inputs.
    pub fn takes(self, n: usize) -> bool {
        let (min, max) = self.inputs();
        n >= min && max.is_none_or(|m| n <= m)
    }

    /// Whether an input is a list the evaluation walks, so that a list written as RDF
    /// cells has to be read from the store.
    pub(crate) fn walks_a_list(self, input: usize) -> bool {
        match self {
            Builtin::ListConcatenate | Builtin::ListUnion | Builtin::ListIntersect | Builtin::ListExcept => true,
            Builtin::IsList
            | Builtin::ListContains
            | Builtin::ListLength
            | Builtin::ListGet
            | Builtin::ListSublist
            | Builtin::ListAppend
            | Builtin::ListInsertBefore
            | Builtin::ListRemove
            | Builtin::ListReverse
            | Builtin::ListIndexOf
            | Builtin::ListDistinctValues => input == 0,
            _ => false,
        }
    }
}
