//! Numbers, booleans and strings: arithmetic, comparisons, casts, string functions, hashes.
//!
//! The answers for `xs:double` and `xs:float` are also worked out with native Rust, see
//! [`oracle_double_bits`].

use super::table::{op, Check, Difference, Operand, Section};
use super::{
    fo_round_double, hex64, input, noir_str, oracle_bool, oracle_double_bits, oracle_float_bits, oracle_number,
    oracle_plain_string, oracle_term, sparql_str,
};
use sparq_core::Graph;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Value {
    Integer(i64),
    Boolean(bool),
    Double(f64),
    Float(f32),
    /// A string in a buffer of that many bytes. NUL fills the rest.
    Text(&'static str, usize),
}
use Value::{Boolean, Double, Float, Integer, Text};

/// Where an operation has one operand.
const NONE: Value = Integer(0);

fn floating(value: f64, shown: String) -> String {
    if value.is_infinite() { if value > 0.0 { "INF".into() } else { "-INF".into() } } else { shown }
}

impl Operand for Value {
    fn sparql(self) -> String {
        match self {
            Integer(n) => n.to_string(),
            Boolean(b) => b.to_string(),
            Double(v) => format!("\"{}\"^^xsd:double", floating(v, format!("{v:e}"))),
            Float(v) => format!("\"{}\"^^xsd:float", floating(v.into(), format!("{v:e}"))),
            Text(s, _) => sparql_str(s),
        }
    }

    fn noir(self) -> String {
        match self {
            Integer(n) => input(n),
            Boolean(b) => input(b),
            Double(v) => format!("XsdDouble::from_bits({})", input(hex64(v.to_bits()))),
            Float(v) => format!("XsdFloat::from_bits({})", input(format!("0x{:08x} as u32", v.to_bits()))),
            Text(s, capacity) => input(noir_str(s, capacity)),
        }
    }

    fn lengths(self) -> (usize, usize) {
        if let Text(s, capacity) = self { (capacity, s.len()) } else { (0, 0) }
    }
}

/// What an operation returns.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Boolean,
    Integer,
    /// With the same operation in Rust.
    Double(fn(f64, f64) -> f64),
    Float(fn(f32, f32) -> f32),
    /// The bytes in a buffer of that size, and their number.
    Text(usize),
    /// An integer or a boolean, and whether the string was one.
    ParsedInteger,
    ParsedBoolean,
}

impl super::table::Kind<Value> for Kind {
    fn checks(self, g: &Graph, expr: &str, row: (Value, Value)) -> Vec<Check> {
        let parsed = oracle_term(g, expr).is_some();
        let validity = Check::boolean("{}.1", parsed);
        match self {
            Kind::Boolean => vec![Check::boolean("{}", oracle_bool(g, expr))],
            Kind::Integer => vec![Check::integer("{}", oracle_number(g, expr))],
            Kind::Double(native) => {
                let native = match row {
                    (Double(a), Double(b)) => native(a, b),
                    (Double(a), _) => native(a, 0.0),
                    (Float(a), _) => native(a.into(), 0.0),
                    (Integer(a), _) => native(a as f64, 0.0),
                    _ => unreachable!("{expr}"),
                };
                if native.is_nan() {
                    assert_eq!(oracle_term(g, expr), Some(format!("\"NaN\"^^<{}double>", super::XSD)), "{expr}");
                    return vec![Check::boolean("{}.is_nan()", true)];
                }
                let bits = oracle_double_bits(g, expr, native);
                vec![Check { read: "{}.to_bits()".into(), right: hex64(bits), wrong: hex64(bits ^ 1) }]
            }
            Kind::Float(native) => {
                let native = match row {
                    (Float(a), Float(b)) => native(a, b),
                    (Float(a), _) => native(a, 0.0),
                    (Double(a), _) => native(a as f32, 0.0),
                    (Integer(a), _) => native(a as f32, 0.0),
                    _ => unreachable!("{expr}"),
                };
                if native.is_nan() {
                    assert_eq!(oracle_term(g, expr), Some(format!("\"NaN\"^^<{}float>", super::XSD)), "{expr}");
                    return vec![Check::boolean("{}.is_nan()", true)];
                }
                let bits = oracle_float_bits(g, expr, native);
                let shown = |bits: u32| format!("0x{bits:08x}");
                vec![Check { read: "{}.to_bits()".into(), right: shown(bits), wrong: shown(bits ^ 1) }]
            }
            Kind::Text(size) => {
                let text = oracle_plain_string(g, expr);
                let size = if size == 0 { row.0.lengths().0 } else { size };
                let bytes = format!("{}.as_bytes()", noir_str(&text, size));
                let wrong = format!("{}.as_bytes()", noir_str(&"?".repeat(size), size));
                vec![Check { read: "{}.0".into(), right: bytes, wrong }, Check::integer("{}.1", text.len() as i128)]
            }
            Kind::ParsedInteger if parsed => vec![validity, Check::integer("{}.0", oracle_number(g, expr))],
            Kind::ParsedBoolean if parsed => vec![validity, Check::boolean("{}.0", oracle_bool(g, expr))],
            Kind::ParsedInteger | Kind::ParsedBoolean => vec![validity],
        }
    }
}

fn round_double(a: f64, _: f64) -> f64 {
    fo_round_double(a)
}

fn round_float(a: f32, _: f32) -> f32 {
    // Exact: half more than a float fits in a double.
    fo_round_double(a.into()) as f32
}

pub(super) const SECTIONS: &[Section<Value, Kind>] = &[
    Section {
        name: "integer",
        title: "xs:integer: arithmetic, order and rounding.",
        operations: &[
            op("numeric_equal_int({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("numeric_less_than_int({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("numeric_greater_than_int({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("numeric_le_int({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("numeric_ge_int({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("min_int({a}, {b})", "IF({a} < {b}, {a}, {b})", Kind::Integer),
            op("max_int({a}, {b})", "IF({a} > {b}, {a}, {b})", Kind::Integer),
            op("numeric_add_int({a}, {b})", "{a} + {b}", Kind::Integer),
            op("numeric_subtract_int({a}, {b})", "{a} - {b}", Kind::Integer),
            op("numeric_multiply_int({a}, {b})", "{a} * {b}", Kind::Integer),
            op("numeric_unary_plus_int({a})", "+ {a}", Kind::Integer),
            op("numeric_unary_minus_int({a})", "- ({a})", Kind::Integer),
            op("abs_int({a})", "ABS({a})", Kind::Integer),
            op("round_int({a})", "ROUND({a})", Kind::Integer),
            op("ceil_int({a})", "CEIL({a})", Kind::Integer),
            op("floor_int({a})", "FLOOR({a})", Kind::Integer),
            op("fn_boolean_from_integer({a})", "{a} && true", Kind::Boolean),
            op("integer_to_string::<20>({a})", "STR({a})", Kind::Text(20)),
            op("fn_string_from_integer::<20>({a})", "STR({a})", Kind::Text(20)),
        ],
        rows: &[
            (Integer(7), Integer(-3)),
            (Integer(0), Integer(-1)),
            (Integer(i64::MAX), Integer(0)),
            (Integer(i64::MIN + 1), Integer(0)),
            (Integer(-3_037_000_499), Integer(3_037_000_499)),
        ],
        both: true,
    },
    // Two sections, because the compiler merges an assertion with its opposite: `a < b` is false
    // where `a >= b` is true.
    Section {
        name: "boolean",
        title: "xs:boolean.",
        operations: &[
            op("boolean_equal({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("boolean_less_than({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("boolean_greater_than({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("logical_and({a}, {b})", "{a} && {b}", Kind::Boolean),
            op("logical_or({a}, {b})", "{a} || {b}", Kind::Boolean),
            op("fn_number_from_bool({a})", "xsd:integer({a})", Kind::Integer),
        ],
        rows: BOOLEANS,
        both: false,
    },
    Section {
        name: "boolean_opposites",
        title: "xs:boolean, the operations that say the opposite, and xs:string(xs:boolean).",
        operations: &[
            op("boolean_le({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("boolean_ge({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("fn_not({a})", "! {a}", Kind::Boolean),
            op("boolean_to_string({a})", "STR({a})", Kind::Text(5)),
        ],
        rows: BOOLEANS,
        both: false,
    },
    Section {
        name: "double",
        title: "xs:double: arithmetic, order and rounding.",
        operations: &[
            op("numeric_equal_double({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("numeric_less_than_double({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("numeric_greater_than_double({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("numeric_le_double({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("numeric_ge_double({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("numeric_add_double({a}, {b})", "{a} + {b}", Kind::Double(|a, b| a + b)),
            op("numeric_subtract_double({a}, {b})", "{a} - {b}", Kind::Double(|a, b| a - b)),
            op("numeric_multiply_double({a}, {b})", "{a} * {b}", Kind::Double(|a, b| a * b)),
            op("numeric_divide_double({a}, {b})", "{a} / {b}", Kind::Double(|a, b| a / b)),
            op("abs_double({a})", "ABS({a})", Kind::Double(|a, _| a.abs())),
            op("round_double({a})", "ROUND({a})", Kind::Double(round_double)),
            op("ceil_double({a})", "CEIL({a})", Kind::Double(|a, _| a.ceil())),
            op("floor_double({a})", "FLOOR({a})", Kind::Double(|a, _| a.floor())),
            op("cast_double_to_float({a})", "xsd:float({a})", Kind::Float(|a, _| a)),
        ],
        rows: &[
            (Double(0.1), Double(0.2)),
            (Double(-2.5), Double(0.5)),
            (Double(0.0), Double(-0.0)),
            (Double(f64::INFINITY), Double(f64::NEG_INFINITY)),
            (Double(f64::NAN), Double(1.0)),
            // The result is too large, or too small for a normal number.
            (Double(f64::MAX), Double(1e292)),
            (Double(f64::MIN_POSITIVE), Double(3.0)),
            (Double(5e-324), Double(-0.5)),
            // Ties and the numbers next to them.
            (Double(0.49999999999999994), Double(4503599627370497.5)),
            (Double(16777217.0), Double(-1e-46)),
        ],
        both: true,
    },
    Section {
        name: "float",
        title: "xs:float: arithmetic, order and rounding.",
        operations: &[
            op("numeric_equal_float({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("numeric_less_than_float({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("numeric_greater_than_float({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("numeric_le_float({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("numeric_ge_float({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("numeric_add_float({a}, {b})", "{a} + {b}", Kind::Float(|a, b| a + b)),
            op("numeric_subtract_float({a}, {b})", "{a} - {b}", Kind::Float(|a, b| a - b)),
            op("numeric_multiply_float({a}, {b})", "{a} * {b}", Kind::Float(|a, b| a * b)),
            op("numeric_divide_float({a}, {b})", "{a} / {b}", Kind::Float(|a, b| a / b)),
            op("abs_float({a})", "ABS({a})", Kind::Float(|a, _| a.abs())),
            op("round_float({a})", "ROUND({a})", Kind::Float(round_float)),
            op("ceil_float({a})", "CEIL({a})", Kind::Float(|a, _| a.ceil())),
            op("floor_float({a})", "FLOOR({a})", Kind::Float(|a, _| a.floor())),
        ],
        rows: &[
            (Float(0.1), Float(0.2)),
            (Float(-2.5), Float(0.5)),
            (Float(0.0), Float(-0.0)),
            (Float(f32::INFINITY), Float(f32::NEG_INFINITY)),
            (Float(f32::NAN), Float(1.0)),
            (Float(f32::MAX), Float(1e31)),
            (Float(f32::MIN_POSITIVE), Float(3.0)),
            (Float(1e-45), Float(-0.5)),
            (Float(0.49999997), Float(8388607.5)),
        ],
        both: true,
    },
    Section {
        name: "small_integer_cast",
        title: "Casts between xs:integer and the floating point types.",
        operations: &[
            op("cast_integer_to_double({a})", "xsd:double({a})", Kind::Double(|a, _| a)),
            op("cast_integer_to_float({a})", "xsd:float({a})", Kind::Float(|a, _| a)),
        ],
        rows: &[(Integer(0), NONE), (Integer(127), NONE), (Integer(-128), NONE), (Integer(-3), NONE)],
        both: false,
    },
    Section {
        name: "float_to_integer",
        title: "xs:integer(xs:float): cut toward zero.",
        operations: &[op("cast_float_to_integer({a}).unwrap()", "xsd:integer({a})", Kind::Integer)],
        rows: &[
            (Float(3.9), NONE),
            (Float(-3.9), NONE),
            (Float(-0.5), NONE),
            (Float(8388607.5), NONE),
            (Float(16777216.0), NONE),
            // The largest float below 2^63. The circuit refuses -2^63 itself.
            (Float(9223371487098961920.0), NONE),
            (Float(-9223371487098961920.0), NONE),
            (Float(1e-45), NONE),
        ],
        both: false,
    },
    Section {
        name: "integer_from_string",
        title: "xs:integer(xs:string).",
        operations: &[
            op("string_to_integer({a}.as_bytes(), {la})", "xsd:integer({a})", Kind::ParsedInteger),
            op("fn_number_from_string({a})", "xsd:integer({a})", Kind::ParsedInteger),
        ],
        rows: &[
            (Text("42", 2), NONE),
            (Text("-0042", 8), NONE),
            (Text("+7", 4), NONE),
            (Text("-0", 2), NONE),
            (Text("9223372036854775807", 20), NONE),
            (Text("-9223372036854775807", 20), NONE),
            (Text("", 2), NONE),
            (Text("-", 1), NONE),
            (Text("1-", 2), NONE),
            (Text("1 2", 3), NONE),
            (Text("12a", 4), NONE),
            (Text("0x1f", 4), NONE),
            (Text("\u{661}", 2), NONE),
        ],
        both: false,
    },
    Section {
        name: "boolean_from_string",
        title: "xs:boolean(xs:string), and the effective boolean value of a string.",
        operations: &[
            op("string_to_boolean({a}.as_bytes(), {la})", "xsd:boolean({a})", Kind::ParsedBoolean),
            op("fn_boolean_from_string({a}.as_bytes(), {la})", "{a} && true", Kind::Boolean),
        ],
        rows: &[
            (Text("true", 8), NONE),
            (Text("false", 5), NONE),
            (Text("1", 1), NONE),
            (Text("0", 2), NONE),
            (Text("", 1), NONE),
            (Text("True", 4), NONE),
            (Text("tru", 3), NONE),
            (Text("truex", 5), NONE),
            (Text("01", 2), NONE),
        ],
        both: false,
    },
    Section {
        name: "string_order",
        title: "Strings by codepoint. UTF-8 keeps that order in its bytes.",
        operations: &[
            op("string_equal({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("codepoint_equal({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("string_less_than({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("string_greater_than({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("string_le({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("string_ge({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("compare({a}, {b})", "IF({a} < {b}, -1, IF({a} > {b}, 1, 0))", Kind::Integer),
            op("anyuri_equal({a}, {b})", "STRDT({a}, xsd:anyURI) = STRDT({b}, xsd:anyURI)", Kind::Boolean),
            op("anyuri_less_than({a}, {b})", "STRDT({a}, xsd:anyURI) < STRDT({b}, xsd:anyURI)", Kind::Boolean),
            op("anyuri_greater_than({a}, {b})", "STRDT({a}, xsd:anyURI) > STRDT({b}, xsd:anyURI)", Kind::Boolean),
        ],
        rows: &[
            (Text("abc", 3), Text("abd", 3)),
            (Text("abc", 8), Text("abc", 3)),
            (Text("ab", 4), Text("abc", 3)),
            (Text("", 2), Text("a", 1)),
            (Text("", 1), Text("", 4)),
            (Text("Z", 2), Text("a", 2)),
            (Text("z", 1), Text("\u{e9}", 2)),
            // UTF-16 has these two the other way round.
            (Text("\u{ff5e}", 4), Text("\u{1f600}", 4)),
            // One letter and two codepoints that look the same.
            (Text("\u{e9}", 3), Text("e\u{301}", 3)),
        ],
        both: true,
    },
    Section {
        name: "string_case",
        title: "fn:upper-case and fn:lower-case over ASCII.",
        operations: &[
            op("upper_case({a})", "UCASE({a})", Kind::Text(0)),
            op("lower_case({a})", "LCASE({a})", Kind::Text(0)),
        ],
        rows: &[(Text("aZ09-Zm", 8), NONE), (Text("@AZ[`az{", 8), NONE), (Text("", 1), NONE)],
        both: false,
    },
    Section {
        name: "string_parts",
        title: "fn:concat, fn:substring-before, fn:substring-after and literal patterns.",
        operations: &[
            op(
                "concat_bytes::<{N}, {M}, 24>({a}.as_bytes(), {la}, {b}.as_bytes(), {lb})",
                "CONCAT({a}, {b})",
                Kind::Text(24),
            ),
            op("substring_before({a}, {b})", "STRBEFORE({a}, {b})", Kind::Text(0)),
            op("substring_after({a}, {b})", "STRAFTER({a}, {b})", Kind::Text(0)),
            op("matches_literal({a}, {b}, input(false))", "REGEX({a}, {b})", Kind::Boolean),
            op("matches_literal({a}, {b}, input(true))", "REGEX({a}, {b}, \"i\")", Kind::Boolean),
            op("matches_prefix({a}, {b}, input(false))", "REGEX({a}, CONCAT(\"^\", {b}))", Kind::Boolean),
            op("matches_prefix({a}, {b}, input(true))", "REGEX({a}, CONCAT(\"^\", {b}), \"i\")", Kind::Boolean),
            op("matches_anchored({a}, {b}, input(false))", "REGEX({a}, CONCAT(\"^\", {b}, \"$\"))", Kind::Boolean),
            op("matches_anchored({a}, {b}, input(true))", "REGEX({a}, CONCAT(\"^\", {b}, \"$\"), \"i\")", Kind::Boolean),
        ],
        rows: &[
            (Text("banana", 8), Text("an", 2)),
            (Text("banana", 6), Text("na", 4)),
            (Text("Banana", 6), Text("BANANA", 6)),
            (Text("aab", 3), Text("ab", 2)),
            (Text("abc", 3), Text("abcd", 4)),
            (Text("abc", 4), Text("x", 1)),
            (Text("abc", 4), Text("", 1)),
            (Text("", 1), Text("a", 1)),
            (Text("", 2), Text("", 2)),
            (Text("caf\u{e9} \u{1f600}!", 12), Text("\u{1f600}", 4)),
            (Text("\u{65e5}\u{672c}\u{8a9e}", 9), Text("\u{672c}", 6)),
        ],
        both: false,
    },
    Section {
        name: "replace",
        title: "fn:replace with a literal pattern, which is the second value of each comment.",
        operations: &[
            op("replace_literal::<{N}, {M}, 2, 16>({a}, {b}, input(\"xy\"))", "REPLACE({a}, {b}, \"xy\")", Kind::Text(16)),
            op("replace_literal::<{N}, {M}, 1, 16>({a}, {b}, input(\"\\0\"))", "REPLACE({a}, {b}, \"\")", Kind::Text(16)),
        ],
        rows: &[
            (Text("banana", 8), Text("an", 2)),
            (Text("aaaa", 4), Text("aa", 3)),
            (Text("aaa", 3), Text("aa", 2)),
            (Text("abc", 3), Text("x", 1)),
            (Text("caf\u{e9}", 6), Text("\u{e9}", 2)),
            (Text("abc", 4), Text("abc", 3)),
        ],
        both: false,
    },
    Section {
        name: "normalize_space",
        title: "fn:normalize-space, in SPARQL two calls of REPLACE.",
        operations: &[op(
            "normalize_space({a})",
            "REPLACE(REPLACE({a}, \" +\", \" \"), \"^ | $\", \"\")",
            Kind::Text(0),
        )],
        rows: &[
            (Text("  a  b c ", 12), NONE),
            (Text("a b", 3), NONE),
            // Not the empty string: the circuit reads before the start of its buffer and stops.
        ],
        both: false,
    },
    Section {
        name: "encode_for_uri",
        title: "fn:encode-for-uri.",
        operations: &[op("encode_for_uri::<{N}, 48>({a})", "ENCODE_FOR_URI({a})", Kind::Text(48))],
        rows: &[
            (Text("aZ09-_.~", 8), NONE),
            (Text("a b/c?d#e&f", 12), NONE),
            (Text("!*'()%+", 7), NONE),
            (Text("caf\u{e9} \u{1f600}", 12), NONE),
            (Text("", 1), NONE),
        ],
        both: false,
    },
    Section {
        name: "lang_matches",
        title: "SPARQL `LANGMATCHES`.",
        operations: &[op("lang_matches({a}, {b})", "LANGMATCHES({a}, {b})", Kind::Boolean)],
        rows: &[
            (Text("en", 2), Text("en", 2)),
            (Text("en-GB", 8), Text("EN", 2)),
            (Text("en-gb-oed", 9), Text("en-GB", 5)),
            (Text("enx", 3), Text("en", 2)),
            (Text("en", 2), Text("en-GB", 5)),
            (Text("en", 4), Text("*", 1)),
            (Text("", 2), Text("*", 3)),
            (Text("en", 2), Text("", 1)),
            (Text("de-CH", 5), Text("*-CH", 4)),
            (Text("en-GB", 5), Text("en-", 3)),
        ],
        both: false,
    },
    Section {
        name: "sha2",
        title: "SPARQL `SHA256`, `SHA384` and `SHA512`, also over two blocks.",
        operations: &[
            op("sha256_hex({a})", "SHA256({a})", Kind::Text(64)),
            op("sha384_hex({a})", "SHA384({a})", Kind::Text(96)),
            op("sha512_hex({a})", "SHA512({a})", Kind::Text(128)),
        ],
        rows: &[
            (Text("", 1), NONE),
            (Text("caf\u{e9}", 8), NONE),
            // The length does not fit into the first block of SHA-256 any more.
            (Text(FIFTY_SIX, 60), NONE),
        ],
        both: false,
    },
];

const BOOLEANS: &[(Value, Value)] = &[
    (Boolean(true), Boolean(false)),
    (Boolean(false), Boolean(true)),
    (Boolean(true), Boolean(true)),
    (Boolean(false), Boolean(false)),
];
const FIFTY_SIX: &str = "01234567890123456789012345678901234567890123456789012345";

pub(super) const DIFFERENCES: &[Difference<Value, Kind>] = &[
    Difference {
        reason: "Only the letters of ASCII change.",
        operation: op("upper_case({a})", "UCASE({a})", Kind::Text(0)),
        row: (Text("\u{e9}", 2), NONE),
        noir: &["\"\u{e9}\".as_bytes()", "2"],
    },
    Difference {
        reason: "The same for the flag `i` of a pattern.",
        operation: op("matches_literal({a}, {b}, input(true))", "REGEX({a}, {b}, \"i\")", Kind::Boolean),
        row: (Text("\u{e9}", 2), Text("\u{c9}", 2)),
        noir: &["false"],
    },
    Difference {
        reason: "A string without a language tag has the tag \"\", which the range \"\" matches.",
        operation: op("lang_matches({a}, {b})", "LANGMATCHES({a}, {b})", Kind::Boolean),
        row: (Text("", 1), Text("", 1)),
        noir: &["false"],
    },
    Difference {
        reason: "A buffer for the pattern that is larger than the one for the string matches nothing.",
        operation: op("matches_literal({a}, {b}, input(false))", "REGEX({a}, {b})", Kind::Boolean),
        row: (Text("abc", 3), Text("b", 4)),
        noir: &["false"],
    },
    Difference {
        reason: "Spaces around the number do not count in XPath.",
        operation: op("string_to_integer({a}.as_bytes(), {la})", "xsd:integer({a})", Kind::ParsedInteger),
        row: (Text(" 5", 2), NONE),
        noir: &["false", "0"],
    },
    Difference {
        reason: "The same for a boolean.",
        operation: op("string_to_boolean({a}.as_bytes(), {la})", "xsd:boolean({a})", Kind::ParsedBoolean),
        row: (Text("true ", 5), NONE),
        noir: &["false", "false"],
    },
    Difference {
        reason: "Two signs pass, and count as the last one.",
        operation: op("fn_number_from_string({a})", "xsd:integer({a})", Kind::ParsedInteger),
        row: (Text("+-1", 3), NONE),
        noir: &["true"],
    },
];
