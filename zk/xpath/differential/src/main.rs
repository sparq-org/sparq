//! [SONNET-4.6] XPath differential harness — PROOF M1 (`sq-3x7dl.14.2`).
//!
//! Generates a Noir test file asserting that each `noir_XPath` primitive returns
//! EXACTLY what sparq's own trusted Rust SPARQL/XSD scalar evaluator returns, over a
//! unicode-aware corpus. The generated file is compiled against the released
//! `sparq-org/noir_XPath` face repo by `zk/xpath/scripts/run_differential_harness.sh`.
//!
//! ## The oracle
//!
//! `sparq_engine::query` — the same evaluator that answers a real SPARQL `BIND`. Every
//! expected value in the generated file is READ BACK from a `BIND(<expr> AS ?out)` over a
//! one-row graph, never hand-written. Two secondary cross-checks run over each oracle
//! answer and HARD-FAIL generation on disagreement, so a lossy or wrong oracle answer can
//! never be silently pinned into the circuit's test suite:
//!
//! * **IEEE cross-check** — every `xs:double` and `xs:float` result is recomputed with native
//!   Rust (the hardware IEEE-754 reference) and compared BIT-for-BIT.
//! * **F&O cross-check** — every `fn:substring` result is recomputed with an explicit
//!   XPath F&O 3.1 §5.4.3 `fn:substring` window reference implemented here.
//!
//! That F&O reference is itself cross-checked, in this file's own unit tests, against
//! **CPython string slicing** — an out-of-repo, codepoint-indexed statement of the same
//! window — so the multibyte rows do not rest on two in-repo references agreeing with
//! each other. See `tests::fo_substring_agrees_with_cpython_slicing`.
//!
//! Where a cross-check fires, generation ABORTS: an engine answer that disagrees with the
//! reference is never pinned into the circuit's tests. The two such divergences this
//! harness found (the `fn:substring` window for `start < 1`, and the sign of a zero
//! `fn:round` result) were fixed in sparq-engine (#4275, #4276), so every row is
//! oracle-derived and also matches the reference.
//!
//! ## HONEST TCB STATEMENT
//!
//! This harness is **VERIFICATION, not proof**. Its trusted computing base is:
//!
//! 1. **sparq's Rust XSD evaluator** — itself UNAUDITED; it is the repo's reference
//!    semantics, not a proven-correct implementation. The cross-checks above cover only
//!    the doubles and `fn:substring`.
//! 2. **The SAMPLE** — the corpus is hand-picked edge cases, not exhaustive. A wrong
//!    answer on an unsampled input is not caught.
//! 3. **The Noir → ACIR → Barretenberg lowering** — entirely untrusted-but-unchecked here.
//!    `nargo test` exercises witness generation only; nothing below ACIR is covered.
//!
//! No soundness or privacy claim is made or implied by a green run of this harness. The
//! ZK estate remains research-grade and NOT externally audited (`sq-qhy4`).
//!
//! ## Usage
//!
//! ```text
//! sparq-xpath-differential --output PATH           # generate the oracle Noir test file
//! sparq-xpath-differential --inject-fault PATH     # the same with one wrong value in every test
//! sparq-xpath-differential --check-fault-run LOG   # judge `nargo test --format json` on that file
//! sparq-xpath-differential --circuit PATH          # the same tests as one Noir program
//! sparq-xpath-differential --check-circuit LOG     # judge `nargo info --json` on that program
//! sparq-xpath-differential --check-exports LIB_NR  # look for a codepoint-positional substring
//! ```
//!
//! Fault injection is the non-vacuity self-test: `nargo test` on the corrupted file must
//! fail in EVERY test function, each at its corrupted value. If one passes, it is not wired
//! to the circuit and its green run is meaningless. See [`check_fault_run`].
//! [`check_circuit`] covers what that can't see: a call that the compiler already worked out
//! fails on a wrong value too, but no circuit was involved.

mod table;
mod temporal;
mod values;

use sparq_core::Graph;
use std::fmt::Write as FmtWrite;

// ---------------------------------------------------------------------------
// Oracle — sparq's own Rust SPARQL/XSD scalar evaluator
// ---------------------------------------------------------------------------

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// The one-row dataset every probe evaluates over. `BIND` must neither add nor drop a
/// row, so a row count other than 1 is a harness bug, not a value difference.
fn oracle_graph() -> Graph {
    Graph::load_str("<http://ex/s> <http://ex/p> <http://ex/o> .", "ntriples")
        .expect("the one-row oracle graph must parse")
}

/// Evaluate `BIND(<expr> AS ?out)` and return the single row's `?out` as a term string
/// (`None` when the expression raised an error, i.e. `?out` is unbound).
fn oracle_term(g: &Graph, expr: &str) -> Option<String> {
    let q = format!(
        "PREFIX xsd: <{XSD}>\nSELECT ?out WHERE {{ ?s <http://ex/p> ?o BIND({expr} AS ?out) }}"
    );
    let r = sparq_engine::query(g, &q)
        .unwrap_or_else(|e| panic!("oracle query failed for `{expr}`: {e}"));
    assert_eq!(r.rows.len(), 1, "BIND must keep exactly one row for `{expr}`");
    r.rows[0][0].as_ref().map(|t| t.to_string())
}

/// Strip `"lex"^^<datatype>` / `"lex"` down to the lexical form, asserting the datatype.
/// `dt` is the XSD local name, or `""` for a plain (untyped) literal.
fn lexical(term: &str, dt: &str, expr: &str) -> String {
    let suffix = if dt.is_empty() { String::new() } else { format!("^^<{XSD}{dt}>") };
    let body = term
        .strip_suffix(&suffix)
        .unwrap_or_else(|| panic!("oracle `{expr}` returned {term}, expected datatype xsd:{dt}"));
    let inner = body
        .strip_prefix('"')
        .and_then(|b| b.strip_suffix('"'))
        .unwrap_or_else(|| panic!("oracle `{expr}` returned a non-literal term {term}"));
    // The term writer escapes `\` and `"`; the corpus avoids both, so a surviving
    // backslash means the corpus grew a case this un-escaper cannot honestly decode.
    assert!(!inner.contains('\\'), "oracle `{expr}` returned an escaped literal {term}");
    inner.to_string()
}

fn oracle_bool(g: &Graph, expr: &str) -> bool {
    let t = oracle_term(g, expr).unwrap_or_else(|| panic!("oracle `{expr}` errored, wanted a boolean"));
    lexical(&t, "boolean", expr) == "true"
}

fn oracle_int(g: &Graph, expr: &str) -> i64 {
    let t = oracle_term(g, expr).unwrap_or_else(|| panic!("oracle `{expr}` errored, wanted an integer"));
    lexical(&t, "integer", expr).parse().unwrap_or_else(|e| panic!("oracle `{expr}`: {e}"))
}

/// An integer, or a decimal without a fraction. SPARQL often returns the second for the first.
fn oracle_number(g: &Graph, expr: &str) -> i128 {
    number(&oracle_term(g, expr).unwrap_or_else(|| panic!("oracle `{expr}` errored, wanted a number")), expr)
}

fn number(term: &str, expr: &str) -> i128 {
    let lexical = [format!("\"^^<{XSD}integer>"), format!("\"^^<{XSD}decimal>")]
        .iter()
        .find_map(|end| term.strip_prefix('"')?.strip_suffix(end.as_str()))
        .unwrap_or_else(|| panic!("oracle `{expr}` returned {term}, wanted a number"));
    let whole = lexical.strip_suffix(".0").unwrap_or(lexical);
    whole.parse().unwrap_or_else(|_| panic!("the circuit can't return {term}, the answer to `{expr}`"))
}

fn oracle_plain_string(g: &Graph, expr: &str) -> String {
    let t = oracle_term(g, expr).unwrap_or_else(|| panic!("oracle `{expr}` errored, wanted a string"));
    lexical(&t, "", expr)
}

/// An `xs:double` oracle answer, as IEEE-754 bits.
///
/// CROSS-CHECK: `expect_ieee` is the same value recomputed with native Rust `f64`. A
/// mismatch means either sparq's evaluator or its double serializer lost the value, so
/// the case must NOT be pinned as-is — generation aborts.
fn oracle_double_bits(g: &Graph, expr: &str, expect_ieee: f64) -> u64 {
    let t = oracle_term(g, expr).unwrap_or_else(|| panic!("oracle `{expr}` errored, wanted a double"));
    let lex = lexical(&t, "double", expr);
    let parsed: f64 = lex.parse().unwrap_or_else(|e| panic!("oracle `{expr}` lexical {lex:?}: {e}"));
    assert_eq!(
        parsed.to_bits(),
        expect_ieee.to_bits(),
        "IEEE CROSS-CHECK FAILED for `{expr}`: sparq-engine says {lex:?} \
         (bits 0x{:016x}), native Rust f64 says {expect_ieee:?} (bits 0x{:016x}). \
         Do not pin this case — fix the engine or file a follow-up.",
        parsed.to_bits(),
        expect_ieee.to_bits()
    );
    parsed.to_bits()
}

/// [`oracle_double_bits`] for an `xs:float` answer.
fn oracle_float_bits(g: &Graph, expr: &str, expect_ieee: f32) -> u32 {
    let t = oracle_term(g, expr).unwrap_or_else(|| panic!("oracle `{expr}` errored, wanted a float"));
    let lex = lexical(&t, "float", expr);
    let parsed: f32 = lex.parse().unwrap_or_else(|e| panic!("oracle `{expr}` lexical {lex:?}: {e}"));
    assert_eq!(
        parsed.to_bits(),
        expect_ieee.to_bits(),
        "IEEE CROSS-CHECK FAILED for `{expr}`: sparq-engine says {lex:?}, native Rust f32 \
         says {expect_ieee:?}. Do not pin this case — fix the engine or file a follow-up."
    );
    parsed.to_bits()
}

/// Evaluate an aggregate such as `MIN(?x)` over a group of integers. `None` is the unbound
/// answer that SPARQL gives for the `MIN` and `MAX` of an empty group.
fn oracle_aggregate(g: &Graph, aggregate: &str, group: &[i64]) -> Option<i64> {
    let values: Vec<String> = group.iter().map(i64::to_string).collect();
    let values = values.join(" ");
    let q = format!("SELECT ({aggregate} AS ?out) WHERE {{ VALUES ?x {{ {values} }} }}");
    let r = sparq_engine::query(g, &q).unwrap_or_else(|e| panic!("oracle query failed for `{q}`: {e}"));
    assert_eq!(r.rows.len(), 1, "an aggregate without GROUP BY has one row: `{q}`");
    let term = r.rows[0][0].as_ref()?.to_string();
    Some(number(&term, &q).try_into().unwrap_or_else(|_| panic!("`{q}` returned {term}")))
}

// ---------------------------------------------------------------------------
// Spec references used as cross-checks
// ---------------------------------------------------------------------------

/// XPath F&O 3.1 §5.4.3 `fn:substring` — `fn:substring($s, $start, $length)` over CODEPOINTS.
///
/// The window is `round(start) <= p < round(start) + round(length)` on 1-based positions
/// and is NOT shifted when `start < 1`: a start below 1 CONSUMES part of the length
/// budget. `substring("12345", 0, 3)` is therefore `"12"`, not `"123"`.
fn fo_substring(s: &str, start: i64, length: i64) -> String {
    let end = start.saturating_add(length); // exclusive
    s.chars()
        .enumerate()
        .filter_map(|(i, c)| {
            let pos = i as i64 + 1;
            (pos >= start && pos < end).then_some(c)
        })
        .collect()
}

/// The CODEPOINT → BYTE position conversion for `fn:substring` (`sq-hjvte`).
///
/// `noir_XPath`'s `substring` windows **byte** positions in the logical content (its own
/// documented caveat), while `fn:substring` / SPARQL `SUBSTR` — and the `string_length`
/// that `sq-3x7dl.6` made codepoint-counting — window **codepoint** positions. Composing
/// the two, e.g. `substring(s, i, string_length(s))`, is therefore wrong for any
/// multibyte input. This is the *convert positions at the boundary* half of that bead:
/// given the F&O CODEPOINT window parameters, return the equivalent BYTE window
/// `(start, length)`, already NORMALIZED (`start >= 1`, `length >= 0`) so neither side
/// has to clamp again.
///
/// The window rule is [`fo_substring`]'s, unchanged — this only re-expresses the SAME
/// window in byte units, which is why the two are pinned against each other by
/// [`tests::codepoint_window_to_byte_window_reproduces_the_fo_window`].
///
/// SCOPE, honestly: this converts on the HOST, which requires the host to know the
/// string's bytes. It does NOT make the in-circuit primitive codepoint-positional — for a
/// PRIVATE (witness) string the conversion has to happen in-circuit, and that stays a
/// `noir_XPath` change under `sq-hjvte`. What it buys here is (a) an executable,
/// oracle-checked statement of the conversion rule, and (b) multibyte coverage of the
/// byte-window primitive, which the corpus previously had none of by construction.
fn codepoint_window_to_byte_window(s: &str, start: i64, length: i64) -> (i64, i64) {
    let end = start.saturating_add(length); // exclusive, in CODEPOINTS
    // The F&O window is contiguous, so the selected bytes are exactly
    // [first selected char's offset, last selected char's end offset).
    let mut lo: Option<usize> = None;
    let mut hi = 0usize;
    for (i, (offset, ch)) in s.char_indices().enumerate() {
        let pos = i as i64 + 1;
        if pos >= start && pos < end {
            lo.get_or_insert(offset);
            hi = offset + ch.len_utf8();
        }
    }
    match lo {
        // Byte positions are 1-based, exactly like the codepoint ones.
        Some(lo) => ((lo + 1) as i64, (hi - lo) as i64),
        // Empty window — any normalized zero-length window will do; pick the canonical one.
        None => (1, 0),
    }
}

/// XPath F&O 3.1 §4.4.4 `fn:round` for `xs:double`: round to nearest, TIES TOWARD +∞
/// (`0.5 -> 1`, `-0.5 -> -0.0`, `-1.5 -> -1`), preserving the sign of a zero result.
fn fo_round_double(v: f64) -> f64 {
    if v.is_nan() || v.is_infinite() || v == 0.0 {
        return v;
    }
    // Not `(v + 0.5).floor()`: that sum rounds the number just below 0.5 up to 1.
    let r = if v - v.floor() < 0.5 { v.floor() } else { v.ceil() };
    // A negative input rounding to zero yields NEGATIVE zero per F&O.
    if r == 0.0 && v.is_sign_negative() {
        -0.0
    } else {
        r
    }
}

// ---------------------------------------------------------------------------
// Corpus
// ---------------------------------------------------------------------------

/// One corpus string: the logical value, plus the Noir `str<CAP>` capacity it is stored
/// in. `cap > value.len()` exercises the NUL-padding path (Noir strings are fixed-width
/// byte buffers whose logical content ends at the first NUL).
struct S {
    value: &'static str,
    cap: usize,
}

const fn s(value: &'static str, cap: usize) -> S {
    S { value, cap }
}

/// Unicode-aware string corpus. Byte length != codepoint count for every entry after the
/// first three — which is exactly the STRLEN edge the qt3 corpus does not cover.
fn string_corpus() -> Vec<S> {
    vec![
        s("hello", 5),          // ASCII, exact capacity
        s("", 0),               // empty
        s("hello", 10),         // NUL-PADDED: logical length 5 in a str<10> buffer
        s("é", 2),              // U+00E9 — 2 bytes, 1 codepoint
        s("aé", 3),             // mixed ASCII + 2-byte
        s("naïve", 6),          // 6 bytes, 5 codepoints
        s("日本語", 9),          // 3-byte codepoints
        s("𝄞", 4),              // U+1D11E — 4-byte (astral) codepoint
        s("e\u{301}", 3),       // combining acute: 2 codepoints, 1 grapheme
        s("ﬀ", 3),              // U+FB00 ligature — 3 bytes, 1 codepoint
        s("日本語", 15),         // multibyte AND NUL-padded
    ]
}

/// (haystack, needle) pairs for CONTAINS / STRSTARTS / STRENDS. UTF-8 is
/// self-synchronizing, so byte-substring matching and codepoint-substring matching agree
/// — these are safe to sample with multibyte content (unlike SUBSTR, see below).
fn pair_corpus() -> Vec<(S, S)> {
    vec![
        (s("hello", 5), s("ell", 3)),
        (s("hello", 5), s("hel", 3)),
        (s("hello", 5), s("llo", 3)),
        (s("hello", 5), s("", 0)),          // empty needle
        (s("hello", 5), s("zzz", 3)),       // absent
        (s("hello", 10), s("llo", 3)),      // NUL-padded haystack
        (s("hello", 5), s("llo", 6)),       // NUL-padded needle (sq-0ylr9)
        (s("hello", 10), s("hell", 4)),     // prefix, not suffix
        (s("naïve", 6), s("ï", 2)),         // multibyte needle, interior
        (s("naïve", 6), s("na", 2)),        // ASCII prefix of multibyte haystack
        (s("naïve", 6), s("ve", 2)),        // ASCII suffix of multibyte haystack
        (s("日本語", 9), s("本", 3)),        // 3-byte needle, interior
        (s("日本語", 9), s("日", 3)),        // 3-byte prefix
        (s("日本語", 9), s("語", 3)),        // 3-byte suffix
        (s("𝄞", 4), s("𝄞", 4)),            // astral, whole
        (s("lo", 10), s("hello", 5)),       // needle longer than logical content
    ]
}

/// `fn:substring` cases whose positions are passed to the circuit **VERBATIM**.
///
/// **ASCII ONLY, deliberately.** `noir_XPath`'s `substring` indexes BYTE positions in the
/// logical content (documented caveat in its `string.nr`; codepoint-positional substring
/// is bead `sq-hjvte`), while SPARQL SUBSTR is codepoint-indexed. The two agree exactly on
/// single-byte content and only there — sampling multibyte HERE would pin a divergence
/// that is a KNOWN, beaded gap rather than a regression. Multibyte content is covered by
/// [`substring_multibyte_corpus`] instead, through the boundary conversion.
///
/// This section is what exercises the primitive's OWN F&O window arithmetic (`start < 1`
/// consuming the length budget, `sq-3x7dl.6`), because only here does the circuit receive
/// an un-normalized window.
///
/// `start < 1` cases carry the F&O window semantics that `sq-3x7dl.6` fixed in the
/// circuit. sparq-engine now agrees, so every row must pass the ordinary
/// oracle/reference equality check and remain a live circuit assertion.
fn substring_corpus() -> Vec<(&'static str, usize, i64, i64)> {
    vec![
        // (value, cap, start, length)
        ("hello", 5, 2, 3),
        ("hello", 5, 1, 5),
        ("hello", 5, 1, 100), // length past the end clamps
        ("hello", 5, 3, 0),   // zero length
        ("hello", 5, 7, 3),   // start past the end
        ("hello", 5, 5, 1),   // last character
        ("hello", 10, 2, 3),  // NUL-padded buffer
        ("12345", 5, 0, 3),   // start < 1  (F&O window: "12")
        ("hello", 5, -2, 4),  // start < 1  (F&O window: "h")
        ("12345", 5, -3, 5),  // start < 1  (F&O window: "1")
        ("hello", 5, -100, 3), // window entirely before the string
    ]
}

/// `fn:substring` cases with **MULTIBYTE** content, driven through
/// [`codepoint_window_to_byte_window`] (`sq-hjvte`).
///
/// The positions below are CODEPOINT positions — what SPARQL `SUBSTR` and `fn:substring`
/// take, and what the oracle is asked for. The generator converts each to the equivalent
/// BYTE window before emitting the call, so the byte-positional primitive is held to the
/// CODEPOINT answer. Every entry has `chars().count() != len()`, which is exactly the
/// regime [`substring_corpus`] cannot reach.
///
/// What this catches that the ASCII section cannot: a byte window that lands mid-codepoint
/// or truncates a trailing continuation byte, a logical-length (NUL) scan that misreads a
/// `>= 0x80` byte, and any per-byte handling that is only correct for 7-bit content. What
/// it deliberately does NOT claim: that the primitive is codepoint-positional. It is not —
/// see the scope note on [`codepoint_window_to_byte_window`].
fn substring_multibyte_corpus() -> Vec<(&'static str, usize, i64, i64)> {
    vec![
        // (value, cap, CODEPOINT start, CODEPOINT length)
        ("naïve", 6, 3, 1),     // the 2-byte codepoint, alone
        ("naïve", 6, 1, 3),     // window ENDING on the 2-byte codepoint
        ("naïve", 6, 3, 100),   // multibyte start, length past the end
        ("naïve", 6, 1, 5),     // whole string: 5 codepoints, 6 bytes
        ("naïve", 6, 4, 2),     // window STARTING after the multibyte codepoint
        ("日本語", 9, 2, 1),     // interior 3-byte codepoint
        ("日本語", 9, 2, 2),     // two 3-byte codepoints
        ("日本語", 15, 2, 2),    // ... in a NUL-PADDED buffer
        ("𝄞", 4, 1, 1),         // astral (4-byte) codepoint
        ("aé", 3, 2, 1),        // ASCII then 2-byte
        ("e\u{301}", 3, 2, 1),  // combining acute: codepoint 2 of a one-grapheme string
        ("ﬀ", 3, 1, 1),         // 3-byte ligature
        ("日本語", 9, 3, 0),     // zero length at a multibyte position
        ("日本語", 9, 4, 2),     // start past the CODEPOINT end (byte length would not be)
        ("日本語", 9, 0, 2),     // start < 1: the F&O window consumes length
    ]
}

/// `op:numeric-divide` on two `xs:integer` operands. F&O 3.1 §4.2.4 `op:numeric-divide`
/// makes this the DECIMAL quotient (`7 div 2 = 3.5`); `noir_XPath` implements the
/// documented double approximation, so the oracle is asked for the double quotient of the
/// promoted operands. Non-exact quotients are the cases the qt3 corpus never recorded.
const DIVIDE_CORPUS: &[(i64, i64)] =
    &[(7, 2), (1, 3), (10, 5), (-7, 2), (7, -2), (-7, -2), (1, 7), (2, 3), (100, 7), (0, 5)];

/// One operand of a mixed numeric comparison.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Operand {
    Int(i64),
    /// An `xs:float`, by its lexical form.
    Float(&'static str),
    /// An `xs:double`, by its lexical form.
    Double(&'static str),
    /// A NaN with these bits. XSD has a single NaN, so the oracle is asked about `"NaN"`,
    /// but a prover picks the bits and may pick any of these.
    FloatNan(u32),
    DoubleNan(u64),
}
use Operand::{Double, DoubleNan, Float, FloatNan, Int};

impl Operand {
    /// The type as `noir_XPath` spells it in `compare_<left>_<right>_<op>`.
    fn kind(self) -> &'static str {
        match self {
            Int(_) => "int",
            Float(_) | FloatNan(_) => "float",
            Double(_) | DoubleNan(_) => "double",
        }
    }

    fn lexical(self) -> String {
        match self {
            Int(n) => n.to_string(),
            Float(lex) | Double(lex) => lex.to_string(),
            FloatNan(_) | DoubleNan(_) => "NaN".to_string(),
        }
    }

    /// The SPARQL expression for the oracle.
    fn sparql(self) -> String {
        let ty = if self.kind() == "int" { "integer" } else { self.kind() };
        format!("xsd:{ty}(\"{}\")", self.lexical())
    }

    /// The bits the circuit is given, after the oracle confirmed that it reads the same
    /// value from the lexical form.
    fn bits(self, g: &Graph) -> u64 {
        let native: f64 = match self {
            Int(_) => unreachable!("an integer operand is written as an integer"),
            FloatNan(bits) => {
                assert!(f32::from_bits(bits).is_nan(), "0x{bits:08x} is not a NaN");
                return bits.into();
            }
            DoubleNan(bits) => {
                assert!(f64::from_bits(bits).is_nan(), "0x{bits:016x} is not a NaN");
                return bits;
            }
            Float(lex) => {
                let native: f32 = lex.parse().unwrap();
                return oracle_float_bits(g, &self.sparql(), native).into();
            }
            Double(lex) => lex.parse().unwrap(),
        };
        oracle_double_bits(g, &self.sparql(), native)
    }

    /// The variable that holds this operand in the generated file.
    fn noir(self, row: usize) -> String {
        format!("{}{row}", &self.kind()[..1])
    }

    /// The line that declares [`Operand::noir`].
    fn binding(self, g: &Graph, row: usize) -> String {
        let name = self.noir(row);
        match self.kind() {
            "int" => format!("    let {name}: i64 = {};", input(self.lexical())),
            "float" => {
                let bits = input(format!("0x{:08x} as u32", self.bits(g)));
                format!("    let {name} = XsdFloat::from_bits({bits});")
            }
            _ => format!("    let {name} = XsdDouble::from_bits({});", input(hex64(self.bits(g)))),
        }
    }

    fn as_f32(self) -> f32 {
        match self {
            Int(n) => n as f32,
            Float(lex) => lex.parse().unwrap(),
            FloatNan(bits) => f32::from_bits(bits),
            Double(_) | DoubleNan(_) => unreachable!("a double is never narrowed to a float"),
        }
    }

    fn as_f64(self) -> f64 {
        match self {
            Int(n) => n as f64,
            Double(lex) => lex.parse().unwrap(),
            DoubleNan(bits) => f64::from_bits(bits),
            Float(_) | FloatNan(_) => self.as_f32().into(),
        }
    }
}

/// The order of two operands after promotion to the wider of their types (XPath 3.1
/// appendix B.1), computed with native Rust arithmetic. `None` means unordered (NaN).
fn native_order(a: Operand, b: Operand) -> Option<std::cmp::Ordering> {
    if a.kind() == "double" || b.kind() == "double" {
        a.as_f64().partial_cmp(&b.as_f64())
    } else {
        a.as_f32().partial_cmp(&b.as_f32())
    }
}

/// `xs:integer` against `xs:double`.
const INT_DOUBLE_CORPUS: &[(Operand, Operand)] = &[
    // Outside [-128, 127]. The circuit once cut integers to 8 bits (sq-3x7dl.5), which
    // made `256 = 0.0` true.
    (Int(256), Double("0")),
    (Int(256), Double("256")),
    (Int(-129), Double("-129")),
    (Int(128), Double("128")),
    (Int(384), Double("128")), // 384 cut to 8 bits is 128
    (Int(9007199254740993), Double("9007199254740992")), // 2^53 + 1 is rounded to 2^53
    (Int(1000000), Double("999999.5")),
    (Int(-1000000), Double("0")),
    // The ends of the integer range. The largest one is rounded up to 2^63.
    (Int(i64::MAX), Double("9223372036854775808")),
    (Int(i64::MIN), Double("-9223372036854775808")),
    // Both zeros are equal to 0, and to nothing next to it.
    (Int(0), Double("0")),
    (Int(0), Double("-0")),
    (Int(1), Double("-0")),
    (Int(-1), Double("-0")),
    (Int(0), Double("5e-324")),
    (Int(0), Double("-5e-324")),
    // NaN is unordered, whatever its bits are.
    (Int(0), Double("NaN")),
    (Int(256), Double("NaN")),
    (Int(-1), DoubleNan(0xfff8_0000_0000_0000)),
    (Int(0), DoubleNan(0x7ff0_0000_0000_0001)),
    // The infinities.
    (Int(i64::MAX), Double("INF")),
    (Int(i64::MIN), Double("-INF")),
    (Int(0), Double("INF")),
    (Int(0), Double("-INF")),
];

/// `xs:integer` against `xs:float`. The integer is promoted to `xs:float`, which is exact
/// up to 2^24 only.
const INT_FLOAT_CORPUS: &[(Operand, Operand)] = &[
    (Int(256), Float("0")),
    (Int(-129), Float("-129")),
    (Int(384), Float("128")),
    (Int(1000000), Float("999999.5")),
    (Int(16777216), Float("16777216")),
    (Int(16777217), Float("16777216")), // 2^24 + 1 is a tie and goes to the even 2^24
    (Int(16777219), Float("16777220")), // 2^24 + 3 is a tie and goes to the even 2^24 + 4
    (Int(-16777217), Float("-16777216")),
    // Just above the middle of two floats. Rounding to a double first would lose the last
    // bit, make it a tie, and end at the lower float.
    (Int(1152921573326323713), Float("1152921642045800448")),
    (Int(1152921573326323713), Float("1152921504606846976")),
    (Int(i64::MAX), Float("9223372036854775808")),
    (Int(i64::MIN), Float("-9223372036854775808")),
    (Int(0), Float("0")),
    (Int(0), Float("-0")),
    (Int(1), Float("-0")),
    (Int(0), Float("1e-45")),
    (Int(0), Float("-1e-45")),
    (Int(0), Float("NaN")),
    (Int(16777217), Float("NaN")),
    (Int(-1), FloatNan(0xffc0_0000)),
    (Int(0), FloatNan(0x7f80_0001)),
    (Int(i64::MAX), Float("INF")),
    (Int(i64::MIN), Float("-INF")),
];

/// `xs:float` against `xs:double`. The float is promoted, which is always exact.
const FLOAT_DOUBLE_CORPUS: &[(Operand, Operand)] = &[
    (Float("0.5"), Double("0.5")),
    (Float("0.1"), Double("0.1")), // the float nearest to 0.1 is larger than the double
    (Float("0.1"), Double("0.10000000149011612")),
    (Float("16777216"), Double("16777217")),
    // The smallest float above zero is an ordinary double.
    (Float("1e-45"), Double("1.401298464324817e-45")),
    (Float("1.1754942e-38"), Double("1.1754942106924411e-38")), // the largest subnormal float
    (Float("1e-45"), Double("0")),
    (Float("3.4028235e38"), Double("3.4028234663852886e38")), // the largest float
    (Float("INF"), Double("1e300")),
    (Float("0"), Double("-0")),
    (Float("-0"), Double("0")),
    (Float("-0"), Double("-5e-324")),
    (Float("INF"), Double("INF")),
    (Float("-INF"), Double("-INF")),
    (Float("-INF"), Double("INF")),
    (Float("NaN"), Double("NaN")),
    (Float("NaN"), Double("0")),
    (Float("0"), Double("NaN")),
    (FloatNan(0x7f80_0001), Double("INF")),
    (Float("INF"), DoubleNan(0x7ff0_0000_0000_0001)),
];

/// Integer groups for `MIN` and `MAX`. The empty one is the `sq-3x7dl.8` edge.
const MIN_MAX_CORPUS: &[&[i64]] = &[
    &[],
    &[5],
    &[3, -7, 5],
    // An implementation that starts at 0 instead of the first value is wrong on these.
    &[7, 8],
    &[-2, -1],
    &[0, i64::MIN, i64::MAX],
];

/// Integer groups for `SUM`, `AVG` and `COUNT(DISTINCT …)`. Their averages are whole numbers,
/// because `noir_XPath` cuts any other to one.
const SUM_CORPUS: &[&[i64]] = &[
    &[],
    &[-5],
    &[3, -7, 10],
    &[4, 4, 4],
    &[2, 1, 2, 1, 4],
    &[i64::MAX, i64::MIN + 1],
];

/// `xs:dayTimeDuration` pairs in microseconds, with their lexical forms.
const DAY_TIME_RATIO_CORPUS: &[(&str, i64, &str, i64)] = &[
    // sq-3x7dl.9: the circuit once answered 1 here instead of 1.5.
    ("PT1H", 3_600_000_000, "PT40M", 2_400_000_000),
    ("PT1S", 1_000_000, "PT3S", 3_000_000),
    ("-P1D", -86_400_000_000, "PT7H", 25_200_000_000),
    ("PT0.000001S", 1, "-P1D", -86_400_000_000),
    ("PT1H", 3_600_000_000, "PT60M", 3_600_000_000),
    ("PT0S", 0, "PT1H", 3_600_000_000),
];

/// `xs:yearMonthDuration` pairs in months, with their lexical forms.
const YEAR_MONTH_RATIO_CORPUS: &[(&str, i64, &str, i64)] = &[
    ("P3Y", 36, "P2Y", 24),
    ("P1Y", 12, "-P5M", -5),
    ("P1M", 1, "P3M", 3),
    ("P12M", 12, "P1Y", 12),
    ("P0M", 0, "P1Y", 12),
];

/// `xs:double -> xs:integer` casts (`fn:round` is NOT applied — the cast truncates toward
/// zero per F&O 3.1 §19.1.2.4 "Casting to xs:integer").
const CAST_CORPUS: &[&str] = &["3.9", "-3.9", "0", "-0.5", "2.5", "9007199254740992", "-2.5"];

/// `fn:round` on `xs:double`.
const ROUND_CORPUS: &[&str] = &["2.5", "-2.5", "0.5", "1.5", "-1.5", "2.4999", "-0.5", "0", "-3"];

/// Pre-1970 (and epoch-straddling) `xs:dateTime` instants. The negative epoch is the
/// `sq-3x7dl.7` edge: a `u64` cast of the two's-complement epoch corrupts every component.
const DATETIME_CORPUS: &[(&str, i64, u8, u8, u8, u8, u8)] = &[
    // (lexical, year, month, day, hour, minute, second)
    ("1969-07-20T20:17:40Z", 1969, 7, 20, 20, 17, 40),
    ("1901-12-13T20:45:52Z", 1901, 12, 13, 20, 45, 52),
    ("1969-12-31T23:59:59Z", 1969, 12, 31, 23, 59, 59),
    ("1970-01-01T00:00:00Z", 1970, 1, 1, 0, 0, 0),
    ("1970-01-01T00:00:01Z", 1970, 1, 1, 0, 0, 1),
    ("1968-02-29T12:00:00Z", 1968, 2, 29, 12, 0, 0),
    ("2024-06-15T08:09:10Z", 2024, 6, 15, 8, 9, 10),
];

// ---------------------------------------------------------------------------
// Noir literal rendering
// ---------------------------------------------------------------------------

/// Render `value` as a Noir `str<cap>` literal, NUL-padding to the declared capacity.
/// Multibyte UTF-8 is emitted verbatim (Noir string literals are byte buffers, and its
/// own test suite pins `let s: str<2> = "é";`).
fn noir_str(value: &str, cap: usize) -> String {
    assert!(
        value.len() <= cap,
        "corpus entry {value:?} is {} bytes but declares capacity {cap}",
        value.len()
    );
    assert!(
        !value.contains('"') && !value.contains('\\') && !value.contains('\0'),
        "corpus entry {value:?} needs escaping this renderer deliberately does not do"
    );
    let mut out = String::from("\"");
    out.push_str(value);
    for _ in value.len()..cap {
        out.push_str("\\0");
    }
    out.push('"');
    out
}

/// A SPARQL string literal for the oracle query. Same no-escaping contract as `noir_str`.
fn sparql_str(value: &str) -> String {
    assert!(!value.contains('"') && !value.contains('\\'));
    format!("\"{value}\"")
}

/// An input of the circuit, see [`INPUT_FN`].
fn input(literal: impl std::fmt::Display) -> String {
    format!("input({literal})")
}

/// Every value that a generated call gets goes through this Noir function.
///
/// Called with literals, the compiler works out the whole answer itself and leaves a
/// circuit without a single constraint: the run would compare the oracle with the
/// compiler's constant folding. The result of an unconstrained function is a witness, as in
/// a real proof, and `black_box` keeps the compiler from running that function too.
const INPUT_FN: &str = "\
unconstrained fn witness<T>(value: T) -> T {
    value
}

/// Hides a value from the compiler, so that the circuit has to work out the answer.
fn input<T>(value: T) -> T {
    // Safety: any value is allowed here, just as a prover may pick any input.
    unsafe { witness(black_box(value)) }
}
";

fn hex64(bits: u64) -> String {
    format!("0x{bits:016x} as u64")
}

/// Rewrite ONE comment line so it holds only ASCII.
///
/// `noirc` (1.0.0-beta.21) hard-errors with `Non-ASCII character in comment` on any
/// multibyte byte inside `//` or `///`, while happily accepting multibyte STRING
/// literals — which this corpus exists to exercise. So the comments are transliterated
/// on the way out instead of the prose being written in a degraded style: typographic
/// punctuation maps to its ASCII spelling, and anything else becomes an explicit
/// `\u{...}` escape. For the unicode corpus rows that escape is strictly more precise
/// than the glyph, because the assertion underneath is about CODEPOINTS.
fn ascii_comment(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for ch in line.chars() {
        match ch {
            c if c.is_ascii() => out.push(c),
            '\u{2014}' => out.push_str("--"),        // em dash
            '\u{2013}' => out.push('-'),             // en dash
            '\u{2192}' => out.push_str("->"),        // rightwards arrow
            '\u{2194}' => out.push_str("<->"),       // left right arrow
            '\u{221e}' => out.push_str("infinity"),  // infinity
            '\u{00a7}' => out.push_str("sec. "),     // section sign
            '\u{2018}' | '\u{2019}' => out.push('\''),
            '\u{201c}' | '\u{201d}' => out.push('"'),
            other => out.push_str(&format!("\\u{{{:x}}}", other as u32)),
        }
    }
    out
}

/// Post-pass over the whole generated file: transliterate every comment line, leave code
/// (and its multibyte string literals) byte-for-byte alone, and PROVE the result satisfies
/// noirc's rule — so a future prose edit cannot silently re-red the `nargo` lane.
fn asciify_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let is_comment = line.trim_start().starts_with("//");
        // Every comment this generator emits sits on its own line, which is what makes the
        // line-based split above exact. A trailing comment (or a corpus value containing
        // `//`) would need this pass to understand string literals — fail loudly rather
        // than emit a file noirc will reject.
        assert!(
            is_comment || !line.contains("//"),
            "generated code line carries an unsanitized trailing comment; teach \
             asciify_comments about it: {}",
            line
        );
        let rewritten = if is_comment { ascii_comment(line) } else { line.to_string() };
        assert!(
            !is_comment || rewritten.is_ascii(),
            "comment line is still non-ASCII after transliteration; add the character to \
             ascii_comment: {}",
            rewritten
        );
        out.push_str(&rewritten);
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// Generation
// ---------------------------------------------------------------------------

/// The message of a corrupted assertion, so that a failure can be told from any other. The
/// line numbers in nargo's output can't do that: they are off in a file with multibyte
/// strings.
const FAULT_MESSAGE: &str = "wrong on purpose";

/// One line fault injection corrupts, plus its corrupted form and the generated Noir
/// `#[test]` it lives in.
struct FaultSite {
    /// The generated test function this site sits inside. One site per test function.
    test_fn: String,
    original: String,
    faulty: String,
}

/// The fault sites available for injection — **one per generated Noir `#[test]`**.
#[derive(Default)]
struct Faults {
    sites: Vec<FaultSite>,
}

impl Faults {
    /// Offer a candidate site for `test_fn`; the FIRST offer per test function wins, so a
    /// generator loop can offer on every row without special-casing its first iteration.
    fn offer(&mut self, test_fn: &str, original: &str, faulty: String) {
        assert_ne!(original, faulty, "fault site for {test_fn} is not actually corrupted");
        if self.sites.iter().any(|s| s.test_fn == test_fn) {
            return;
        }
        let assertion = faulty.strip_suffix(");").expect("a fault site is an assertion");
        self.sites.push(FaultSite {
            test_fn: test_fn.to_string(),
            original: original.to_string(),
            faulty: format!("{assertion}, \"{FAULT_MESSAGE}\");"),
        });
    }
}

/// The names of the generated test functions in `src`, in file order.
fn emitted_test_fns(src: &str) -> Vec<String> {
    src.lines()
        .filter_map(|l| l.strip_prefix("fn ")?.strip_suffix("() {"))
        .map(str::to_string)
        .collect()
}

/// The LIVE assertion lines of `src`, keyed by the generated `#[test]` they sit in.
fn live_assertions_by_test(src: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in src.lines() {
        if let Some(name) = line.strip_prefix("fn ").and_then(|l| l.strip_suffix("() {")) {
            out.push((name.to_string(), Vec::new()));
        } else if line.trim_start().starts_with("assert(") {
            out.last_mut()
                .expect("an assertion was emitted outside any test function")
                .1
                .push(line.trim().to_string());
        }
    }
    out
}

/// Running assertion count, so the generated file can state its own coverage and an
/// accidentally-empty section cannot pass silently.
#[derive(Default)]
struct Counts {
    /// Every LIVE assertion in the generated file.
    assertions: usize,
}

/// What the generated file imports from `noir_XPath`.
const IMPORTS: &[&str] = &[
    "abs_double, abs_float, abs_int, adjust_date_to_timezone, adjust_datetime_to_timezone,",
    "adjust_time_to_timezone, anyuri_equal, anyuri_greater_than, anyuri_less_than, avg_int,",
    "avg_int_partial, boolean_equal, boolean_ge, boolean_greater_than, boolean_le,",
    "boolean_less_than, boolean_to_string, cast_double_to_float, cast_double_to_integer,",
    "cast_float_to_integer, cast_integer_to_double, cast_integer_to_float, ceil_double, ceil_float,",
    "ceil_int, codepoint_equal, compare, compare_double_float_eq, compare_double_float_ge,",
    "compare_double_float_gt, compare_double_float_le, compare_double_float_lt,",
    "compare_double_int_eq, compare_double_int_ge, compare_double_int_gt, compare_double_int_le,",
    "compare_double_int_lt, compare_float_double_eq, compare_float_double_ge,",
    "compare_float_double_gt, compare_float_double_le, compare_float_double_lt,",
    "compare_float_int_eq, compare_float_int_ge, compare_float_int_gt, compare_float_int_le,",
    "compare_float_int_lt, compare_int_double_eq, compare_int_double_ge, compare_int_double_gt,",
    "compare_int_double_le, compare_int_double_lt, compare_int_float_eq, compare_int_float_ge,",
    "compare_int_float_gt, compare_int_float_le, compare_int_float_lt, concat_bytes, contains,",
    "date_add_duration, date_add_ym_duration, date_equal, date_from_components_with_tz, date_ge,",
    "date_greater_than, date_le, date_less_than, date_subtract_duration, date_subtract_ym_duration,",
    "datetime_add_duration, datetime_add_ym_duration, datetime_difference, datetime_equal,",
    "datetime_from_components, datetime_from_components_with_tz, datetime_ge,",
    "datetime_greater_than, datetime_le, datetime_less_than, datetime_subtract_duration,",
    "datetime_subtract_ym_duration, datetime_timezone_offset, datetime_to_epoch_microseconds,",
    "day_from_date, day_from_datetime, distinct_values, duration_add, duration_divide,",
    "duration_divide_by_duration, duration_equal, duration_from_microseconds, duration_ge,",
    "duration_greater_than, duration_le, duration_less_than, duration_multiply, duration_negate,",
    "duration_subtract, duration_to_microseconds, encode_for_uri, ends_with, floor_double,",
    "floor_float, floor_int, fn_boolean_from_integer, fn_boolean_from_string, fn_not,",
    "fn_number_from_bool, fn_number_from_string, fn_string_from_integer, gyear_equal,",
    "hours_from_datetime, hours_from_time, integer_to_string, lang_matches, logical_and,",
    "logical_or, lower_case, matches_anchored, matches_literal, matches_prefix, max_int,",
    "max_int_partial, max_int_seq, microseconds_from_datetime, microseconds_from_time, min_int,",
    "min_int_partial, min_int_seq, minutes_from_datetime, minutes_from_time, month_from_date,",
    "month_from_datetime, normalize_space, numeric_add_double, numeric_add_float, numeric_add_int,",
    "numeric_divide_double, numeric_divide_float, numeric_divide_int, numeric_divide_int_as_double,",
    "numeric_equal_double, numeric_equal_float, numeric_equal_int, numeric_ge_double,",
    "numeric_ge_float, numeric_ge_int, numeric_greater_than_double, numeric_greater_than_float,",
    "numeric_greater_than_int, numeric_le_double, numeric_le_float, numeric_le_int,",
    "numeric_less_than_double, numeric_less_than_float, numeric_less_than_int,",
    "numeric_multiply_double, numeric_multiply_float, numeric_multiply_int,",
    "numeric_subtract_double, numeric_subtract_float, numeric_subtract_int,",
    "numeric_unary_minus_int, numeric_unary_plus_int, replace_literal, round_double, round_float,",
    "round_int, seconds_from_datetime, seconds_from_time, sha256_hex, sha384_hex, sha512_hex,",
    "starts_with, string_equal, string_ge, string_greater_than, string_le, string_length,",
    "string_less_than, string_to_boolean, string_to_integer, substring, substring_after,",
    "substring_before, subtract_dates, subtract_times, sum_int, sum_int_partial, time_add_duration,",
    "time_equal, time_from_microseconds_with_tz, time_ge, time_greater_than, time_le,",
    "time_less_than, time_subtract_duration, timezone_from_date, timezone_from_datetime,",
    "timezone_from_time, upper_case, XsdDouble, XsdFloat, XsdGYear, XsdYearMonthDuration,",
    "year_from_date, year_from_datetime, ym_duration_add, ym_duration_divide,",
    "ym_duration_divide_by_duration, ym_duration_equal, ym_duration_ge, ym_duration_greater_than,",
    "ym_duration_le, ym_duration_less_than, ym_duration_multiply, ym_duration_negate,",
    "ym_duration_subtract,",
];

fn header(out: &mut String, inject_fault: bool) {
    writeln!(out, "// [SONNET-4.6] GENERATED by zk/xpath/differential/src/main.rs — DO NOT EDIT BY HAND.").unwrap();
    writeln!(out, "// Regenerate: bash zk/xpath/scripts/run_differential_harness.sh --update-committed").unwrap();
    writeln!(out, "//").unwrap();
    writeln!(out, "// PROOF M1 (sq-3x7dl.14.2): no expected value below is hand-written. Each was READ").unwrap();
    writeln!(out, "// BACK from sparq's own Rust SPARQL/XSD scalar evaluator (`sparq_engine::query`, a").unwrap();
    writeln!(out, "// real BIND over a one-row graph).").unwrap();
    writeln!(out, "// Doubles are additionally cross-checked BIT-for-BIT against native Rust f64, and").unwrap();
    writeln!(out, "// fn:substring against an explicit XPath F&O 3.1 sec. 5.4.3 fn:substring window reference;").unwrap();
    writeln!(out, "// a cross-check mismatch ABORTS generation.").unwrap();
    writeln!(out, "//").unwrap();
    writeln!(out, "// TCB, honestly: (1) the sparq Rust XSD evaluator is itself UNAUDITED — it is the").unwrap();
    writeln!(out, "// repo's reference semantics, not a proven implementation; (2) coverage is a").unwrap();
    writeln!(out, "// hand-picked SAMPLE, not exhaustive; (3) the Noir -> ACIR -> Barretenberg").unwrap();
    writeln!(out, "// lowering is NOT covered — `nargo test` exercises witness generation only.").unwrap();
    writeln!(out, "// This is VERIFICATION, not proof. No soundness or privacy claim is made or").unwrap();
    writeln!(out, "// implied; the ZK estate stays research-grade and NOT externally audited (sq-qhy4).").unwrap();
    writeln!(out, "//").unwrap();
    writeln!(out, "// KNOWN SCOPE LIMIT (sq-hjvte): noir_XPath's `substring` indexes BYTE positions in").unwrap();
    writeln!(out, "// the logical content (its own documented caveat), while SPARQL SUBSTR / fn:substring").unwrap();
    writeln!(out, "// index CODEPOINTS -- and `string_length` counts CODEPOINTS too (sq-3x7dl.6), so").unwrap();
    writeln!(out, "// `substring(s, i, string_length(s))` is WRONG for multibyte s. The two units agree").unwrap();
    writeln!(out, "// exactly on single-byte content and only there. Both regimes are covered here:").unwrap();
    writeln!(out, "//   * differential_oracle_substring -- ASCII, positions passed VERBATIM, so it holds").unwrap();
    writeln!(out, "//     noir_XPath to the F&O window arithmetic itself (the start < 1 budget rule).").unwrap();
    writeln!(out, "//   * differential_oracle_substring_multibyte -- multibyte, with each CODEPOINT window").unwrap();
    writeln!(out, "//     converted to the equivalent BYTE window by the generator before the call, so the").unwrap();
    writeln!(out, "//     byte-positional primitive is held to the CODEPOINT answer.").unwrap();
    writeln!(out, "// That conversion is HOST-side and needs the string's bytes. The in-circuit primitive").unwrap();
    writeln!(out, "// is still byte-positional; making it codepoint-positional for a PRIVATE string stays").unwrap();
    writeln!(out, "// open as sq-hjvte in the noir_XPath face repo.").unwrap();
    if inject_fault {
        writeln!(out, "//").unwrap();
        writeln!(out, "// !! INJECT-FAULT BUILD: ONE expected value in EVERY test below is deliberately").unwrap();
        writeln!(out, "// !! wrong. Every test must FAIL, at that value. The rest is the real oracle file.").unwrap();
    }
    writeln!(out).unwrap();
    writeln!(out, "use std::hint::black_box;").unwrap();
    writeln!(out, "use xpath::{{").unwrap();
    for line in IMPORTS {
        writeln!(out, "    {line}").unwrap();
    }
    writeln!(out, "}};").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "{INPUT_FN}").unwrap();
}

fn gen_string_length(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    writeln!(out, "/// fn:string-length — CODEPOINTS, not bytes, and stopping at the NUL terminator.").unwrap();
    writeln!(out, "/// Oracle: SPARQL `STRLEN(<literal>)`.").unwrap();
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn differential_oracle_string_length() {{").unwrap();
    for (i, item) in string_corpus().iter().enumerate() {
        let expr = format!("STRLEN({})", sparql_str(item.value));
        let expected = oracle_int(g, &expr);
        writeln!(out, "    // {expr} -> {expected}").unwrap();
        writeln!(out, "    let s{i}: str<{}> = {};", item.cap, input(noir_str(item.value, item.cap))).unwrap();
        let line = format!("    assert(string_length::<{}>(s{i}) == {expected});", item.cap);
        // The first non-zero-length case is the fault target: +1 makes it provably wrong.
        if expected > 0 {
            f.offer(
                "differential_oracle_string_length",
                &line,
                format!("    assert(string_length::<{}>(s{i}) == {});", item.cap, expected + 1),
            );
        }
        writeln!(out, "{line}").unwrap();
        c.assertions += 1;
    }
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
}

fn gen_string_predicates(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    // (Noir fn, SPARQL builtin)
    for (nfn, builtin) in [("starts_with", "STRSTARTS"), ("ends_with", "STRENDS"), ("contains", "CONTAINS")] {
        writeln!(out, "/// fn:{} — oracle: SPARQL `{builtin}`.", nfn.replace('_', "-")).unwrap();
        writeln!(out, "#[test]").unwrap();
        writeln!(out, "fn differential_oracle_{nfn}() {{").unwrap();
        for (i, (hay, needle)) in pair_corpus().iter().enumerate() {
            let expr = format!("{builtin}({}, {})", sparql_str(hay.value), sparql_str(needle.value));
            let expected = oracle_bool(g, &expr);
            writeln!(out, "    // {expr} -> {expected}").unwrap();
            writeln!(out, "    let h{i}: str<{}> = {};", hay.cap, input(noir_str(hay.value, hay.cap))).unwrap();
            writeln!(out, "    let n{i}: str<{}> = {};", needle.cap, input(noir_str(needle.value, needle.cap))).unwrap();
            let line =
                format!("    assert({nfn}::<{}, {}>(h{i}, n{i}) == {expected});", hay.cap, needle.cap);
            // Flipping the expected boolean is provably wrong whichever way it went.
            f.offer(
                &format!("differential_oracle_{nfn}"),
                &line,
                format!("    assert({nfn}::<{}, {}>(h{i}, n{i}) == {});", hay.cap, needle.cap, !expected),
            );
            writeln!(out, "{line}").unwrap();
            c.assertions += 1;
        }
        writeln!(out, "}}").unwrap();
        writeln!(out).unwrap();
    }
}

/// Which position UNIT the generated `substring` call passes to `noir_XPath`.
#[derive(Clone, Copy, PartialEq)]
enum Positions {
    /// Pass the F&O positions straight through. Sound only for ASCII content, and the
    /// only way the primitive's OWN window arithmetic (`start < 1`) gets exercised.
    Verbatim,
    /// Convert the CODEPOINT window to the equivalent BYTE window
    /// ([`codepoint_window_to_byte_window`]) before the call — the host-side half of
    /// `sq-hjvte`, and what makes multibyte content samplable at all.
    ConvertedToBytes,
}

fn gen_substring(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    writeln!(out, "/// fn:substring — ASCII-only (see the byte-vs-codepoint scope limit above).").unwrap();
    writeln!(out, "/// Oracle: SPARQL `SUBSTR`, cross-checked against the F&O 3.1 sec. 5.4.3 fn:substring").unwrap();
    writeln!(out, "/// window, including the `start < 1` rows whose window consumes part of the length.").unwrap();
    writeln!(out, "///").unwrap();
    writeln!(out, "/// Positions reach the circuit VERBATIM here, which is what holds noir_XPath to the F&O").unwrap();
    writeln!(out, "/// window arithmetic itself (sq-3x7dl.6). Multibyte content is covered separately, by").unwrap();
    writeln!(out, "/// differential_oracle_substring_multibyte.").unwrap();
    substring_section(
        out,
        g,
        c,
        f,
        &SubstringSection {
            test_fn: "differential_oracle_substring",
            var: "",
            corpus: substring_corpus(),
            positions: Positions::Verbatim,
        },
    );
}

fn gen_substring_multibyte(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    writeln!(out, "/// fn:substring over MULTIBYTE content (sq-hjvte). Oracle: SPARQL `SUBSTR`, which is").unwrap();
    writeln!(out, "/// CODEPOINT-indexed, cross-checked against the F&O 3.1 sec. 5.4.3 window reference (and,").unwrap();
    writeln!(out, "/// in the generator's own unit tests, against CPython's codepoint slicing).").unwrap();
    writeln!(out, "///").unwrap();
    writeln!(out, "/// noir_XPath's `substring` windows BYTE positions, so each row's CODEPOINT window is").unwrap();
    writeln!(out, "/// converted to the equivalent BYTE window BY THE GENERATOR and the byte window is what").unwrap();
    writeln!(out, "/// the call below carries -- the row comment shows both. The expected value is still the").unwrap();
    writeln!(out, "/// CODEPOINT answer, so these rows hold the primitive to fn:substring on content where").unwrap();
    writeln!(out, "/// byte and codepoint positions DISAGREE.").unwrap();
    writeln!(out, "///").unwrap();
    writeln!(out, "/// HONEST SCOPE: that conversion happens on the HOST, which knows the string's bytes. It").unwrap();
    writeln!(out, "/// does NOT make the primitive codepoint-positional -- for a PRIVATE (witness) string the").unwrap();
    writeln!(out, "/// conversion has to happen in-circuit, which is still open as sq-hjvte in the noir_XPath").unwrap();
    writeln!(out, "/// face repo. Until then `substring(s, i, string_length(s))` remains WRONG for multibyte s.").unwrap();
    substring_section(
        out,
        g,
        c,
        f,
        &SubstringSection {
            test_fn: "differential_oracle_substring_multibyte",
            var: "m",
            corpus: substring_multibyte_corpus(),
            positions: Positions::ConvertedToBytes,
        },
    );
}

/// The guard on the host-side conversion (#5347): it is only right while `substring` counts
/// bytes, so this pins that it still does.
fn gen_substring_unit(out: &mut String, c: &mut Counts, f: &mut Faults) {
    let test_fn = "substring_still_counts_bytes";
    let (value, start) = ("naïve", 4);
    let byte = value.as_bytes()[start - 1];
    let codepoint = value.chars().nth(start - 1).unwrap();
    assert_ne!(u32::from(byte), u32::from(codepoint), "this row must tell the two units apart");
    writeln!(out, "/// NOT an oracle row. The fourth byte of this string is not its fourth codepoint, and").unwrap();
    writeln!(out, "/// noir_XPath answers with the byte. If this test fails, `substring` counts codepoints:").unwrap();
    writeln!(out, "/// then pass the positions of differential_oracle_substring_multibyte VERBATIM and drop").unwrap();
    writeln!(out, "/// the conversion in the generator (codepoint_window_to_byte_window).").unwrap();
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn {test_fn}() {{").unwrap();
    writeln!(out, "    let (unit, unit_len) = substring::<6, 6>({}, {}, {});", input(noir_str(value, 6)), input(start), input(1)).unwrap();
    writeln!(out, "    assert(unit_len == 1);").unwrap();
    let line = format!("    assert(unit[0] == {byte});");
    f.offer(test_fn, &line, format!("    assert(unit[0] == {});", u32::from(codepoint)));
    writeln!(out, "{line}").unwrap();
    c.assertions += 2;
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
}

/// One generated `fn:substring` test function: which corpus it walks, which position unit
/// its calls carry, and how its generated bindings are named.
struct SubstringSection {
    test_fn: &'static str,
    /// Prefixes the generated bindings so two sections can share row indices without
    /// either colliding with the other's fault site (matched by unique line text).
    var: &'static str,
    corpus: Vec<(&'static str, usize, i64, i64)>,
    positions: Positions,
}

/// Emit one `fn:substring` test function.
fn substring_section(
    out: &mut String,
    g: &Graph,
    c: &mut Counts,
    f: &mut Faults,
    section: &SubstringSection,
) {
    let SubstringSection { test_fn, var, positions, .. } = *section;
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn {test_fn}() {{").unwrap();
    for (i, &(value, cap, start, length)) in section.corpus.iter().enumerate() {
        match positions {
            Positions::Verbatim => assert!(
                value.is_ascii(),
                "a verbatim-position substring corpus must stay ASCII: {value:?}"
            ),
            // A single-byte row here would be indistinguishable from a Verbatim one and
            // would silently stop this section from covering what it exists to cover.
            Positions::ConvertedToBytes => assert!(
                value.chars().count() != value.len(),
                "the multibyte substring corpus must not carry ASCII: {value:?}"
            ),
        }
        let expr = format!("SUBSTR({}, {start}, {length})", sparql_str(value));
        let sparq_answer = oracle_plain_string(g, &expr);
        let spec_answer = fo_substring(value, start, length);
        assert_eq!(
            sparq_answer, spec_answer,
            "F&O CROSS-CHECK FAILED for `{expr}`: sparq-engine {sparq_answer:?} vs F&O \
             {spec_answer:?}. Investigate before pinning — fix the engine or file a follow-up."
        );
        c.assertions += 1 + spec_answer.len();
        // An empty expected result leaves the byte buffer unread; bind it to `_out` so
        // the generated file does not trip Noir's unused-variable warning.
        let bind =
            if spec_answer.is_empty() { format!("_{var}out{i}") } else { format!("{var}out{i}") };
        // The window the CALL carries. Verbatim rows pass the F&O positions through;
        // converted rows carry the byte window, and say so, so the row stays readable as
        // "codepoint question, byte call, codepoint answer".
        let (call_start, call_length) = match positions {
            Positions::Verbatim => (start, length.max(0)),
            Positions::ConvertedToBytes => codepoint_window_to_byte_window(value, start, length),
        };
        writeln!(out, "    // {expr} -> {spec_answer:?}").unwrap();
        if positions == Positions::ConvertedToBytes {
            writeln!(
                out,
                "    // codepoint window ({start}, {length}) -> byte window ({call_start}, {call_length})"
            )
            .unwrap();
        }
        writeln!(out, "    let {var}ss{i}: str<{cap}> = {};", input(noir_str(value, cap))).unwrap();
        writeln!(
            out,
            "    let ({bind}, {var}len{i}) = substring::<{cap}, {cap}>({var}ss{i}, {}, {});",
            input(call_start),
            input(call_length)
        )
        .unwrap();
        let len_line = format!("    assert({var}len{i} == {});", spec_answer.len());
        // The returned length is asserted on every row, empty ones included, so it is
        // always available as this section's fault target.
        f.offer(
            test_fn,
            &len_line,
            format!("    assert({var}len{i} == {});", spec_answer.len() + 1),
        );
        writeln!(out, "{len_line}").unwrap();
        for (j, byte) in spec_answer.as_bytes().iter().enumerate() {
            writeln!(out, "    assert({var}out{i}[{j}] == {byte});").unwrap();
        }
    }
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
}

fn gen_divide(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    writeln!(out, "/// op:numeric-divide on two xs:integer operands — the DECIMAL quotient").unwrap();
    writeln!(out, "/// (F&O 3.1 sec. 4.2.4 op:numeric-divide), implemented as the documented double").unwrap();
    writeln!(out, "/// approximation, and DISTINCT from op:numeric-integer-divide (sq-3x7dl.4").unwrap();
    writeln!(out, "/// de-aliasing). Oracle: SPARQL double division of the promoted operands,").unwrap();
    writeln!(out, "/// bit-cross-checked against native f64.").unwrap();
    writeln!(out, "///").unwrap();
    writeln!(out, "/// The `numeric_divide_int` (idiv) rows are the DE-ALIASING control and are NOT").unwrap();
    writeln!(out, "/// oracle-derived — SPARQL exposes no `idiv` builtin, so their reference is Rust's").unwrap();
    writeln!(out, "/// integer division, which truncates toward zero exactly as F&O 3.1 sec. 4.2.5").unwrap();
    writeln!(out, "/// op:numeric-integer-divide requires.").unwrap();
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn differential_oracle_numeric_divide() {{").unwrap();
    for &(a, b) in DIVIDE_CORPUS {
        assert_ne!(b, 0, "the circuit fail-closes on a zero divisor; that is a should_fail case, not a value case");
        let expr = format!("xsd:double(\"{a}\") / xsd:double(\"{b}\")");
        let bits = oracle_double_bits(g, &expr, (a as f64) / (b as f64));
        writeln!(out, "    // {expr} -> bits {}", hex64(bits)).unwrap();
        let (x, y) = (input(a), input(b));
        let line = format!("    assert(numeric_divide_int_as_double({x}, {y}).to_bits() == {});", hex64(bits));
        // Flip the low mantissa bit: still a valid double literal, never the right one.
        f.offer(
            "differential_oracle_numeric_divide",
            &line,
            format!("    assert(numeric_divide_int_as_double({x}, {y}).to_bits() == {});", hex64(bits ^ 1)),
        );
        writeln!(out, "{line}").unwrap();
        c.assertions += 1;
        // idiv MUST stay a distinct, truncating-toward-zero path.
        writeln!(out, "    assert(numeric_divide_int({x}, {y}) == {});", a / b).unwrap();
        c.assertions += 1;
    }
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
}

fn gen_round(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    writeln!(out, "/// fn:round for xs:double — ties toward +INFINITY (F&O 3.1 sec. 4.4.4 fn:round), sign").unwrap();
    writeln!(out, "/// of zero preserved. Oracle: SPARQL `ROUND`, bit-cross-checked against the F&O").unwrap();
    writeln!(out, "/// reference, including the -0.5 row whose result is NEGATIVE zero.").unwrap();
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn differential_oracle_round_double() {{").unwrap();
    for lex in ROUND_CORPUS {
        let value: f64 = lex.parse().unwrap();
        let bits = input(hex64(value.to_bits()));
        let spec = fo_round_double(value);
        let expr = format!("ROUND(xsd:double(\"{lex}\"))");
        let sparq_bits = {
            let t = oracle_term(g, &expr).unwrap_or_else(|| panic!("oracle `{expr}` errored"));
            lexical(&t, "double", &expr).parse::<f64>().unwrap().to_bits()
        };
        assert_eq!(
            sparq_bits,
            spec.to_bits(),
            "F&O CROSS-CHECK FAILED for `{expr}`: sparq-engine bits 0x{sparq_bits:016x} vs \
             F&O bits 0x{:016x}. Investigate before pinning.",
            spec.to_bits()
        );
        c.assertions += 1;
        writeln!(out, "    // {expr} -> {spec:?}").unwrap();
        let line = format!(
            "    assert(round_double(XsdDouble::from_bits({})).to_bits() == {});",
            bits,
            hex64(spec.to_bits())
        );
        f.offer(
            "differential_oracle_round_double",
            &line,
            format!(
                "    assert(round_double(XsdDouble::from_bits({})).to_bits() == {});",
                bits,
                hex64(spec.to_bits() ^ 1)
            ),
        );
        writeln!(out, "{line}").unwrap();
    }
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
}

/// The three mixed comparisons: one generated test function each, in both operand orders.
fn gen_mixed_compare(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    for corpus in [INT_DOUBLE_CORPUS, INT_FLOAT_CORPUS, FLOAT_DOUBLE_CORPUS] {
        let (left, right) = (corpus[0].0.kind(), corpus[0].1.kind());
        let test_fn = format!("differential_oracle_compare_{left}_{right}");
        writeln!(out, "/// Mixed comparison of {left} and {right}: NaN is unordered, both zeros are equal,").unwrap();
        writeln!(out, "/// and an operand is rounded only when it is promoted to the wider type.").unwrap();
        writeln!(out, "/// Oracle: the SPARQL relational operators, checked against native Rust arithmetic.").unwrap();
        writeln!(out, "#[test]").unwrap();
        writeln!(out, "fn {test_fn}() {{").unwrap();
        for (row, &(a, b)) in corpus.iter().enumerate() {
            assert_eq!((a.kind(), b.kind()), (left, right), "row {row} of {test_fn} mixes other types");
            writeln!(out, "{}\n{}", a.binding(g, row), b.binding(g, row)).unwrap();
            for (nfn, op) in [("eq", "="), ("lt", "<"), ("gt", ">"), ("le", "<="), ("ge", ">=")] {
                for (x, y) in [(a, b), (b, a)] {
                    let expr = format!("{} {op} {}", x.sparql(), y.sparql());
                    let expected = oracle_bool(g, &expr);
                    let native = native_order(x, y).is_some_and(|o| match nfn {
                        "eq" => o.is_eq(),
                        "lt" => o.is_lt(),
                        "gt" => o.is_gt(),
                        "le" => o.is_le(),
                        _ => o.is_ge(),
                    });
                    assert_eq!(
                        expected, native,
                        "IEEE CROSS-CHECK FAILED for `{expr}`: sparq-engine says {expected}, native Rust \
                         says {native}. Do not pin this case — fix the engine or file a follow-up."
                    );
                    let call = format!(
                        "compare_{}_{}_{nfn}({}, {})",
                        x.kind(),
                        y.kind(),
                        x.noir(row),
                        y.noir(row)
                    );
                    writeln!(out, "    // {} {op} {} -> {expected}", x.lexical(), y.lexical()).unwrap();
                    let line = format!("    assert({call} == {expected});");
                    f.offer(&test_fn, &line, format!("    assert({call} == {});", !expected));
                    writeln!(out, "{line}").unwrap();
                    c.assertions += 1;
                }
            }
        }
        writeln!(out, "}}").unwrap();
        writeln!(out).unwrap();
    }
}

/// `fn:min` and `fn:max` over integers, whole arrays and arrays with a length.
fn gen_min_max(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    // What fills the array behind the group: a value that would win if it were read.
    for (nfn, aggregate, filler) in [("min", "MIN", i64::MIN), ("max", "MAX", i64::MAX)] {
        let test_fn = format!("differential_oracle_{nfn}");
        writeln!(out, "/// fn:{nfn} over integers. noir_XPath returns (value, present), and `present` is false").unwrap();
        writeln!(out, "/// for an empty sequence (sq-3x7dl.8). Oracle: SPARQL `{aggregate}`, which leaves the").unwrap();
        writeln!(out, "/// answer unbound for an empty group.").unwrap();
        writeln!(out, "#[test]").unwrap();
        writeln!(out, "fn {test_fn}() {{").unwrap();
        for (row, group) in MIN_MAX_CORPUS.iter().enumerate() {
            let expected = oracle_aggregate(g, &format!("{aggregate}(?x)"), group);
            assert_eq!(expected.is_none(), group.is_empty(), "{aggregate} over {group:?} is {expected:?}");
            let shown = expected.map_or("unbound".to_string(), |v| v.to_string());
            writeln!(out, "    // {aggregate} over {group:?} -> {shown}").unwrap();
            let len = group.len();
            let mut padded = group.to_vec();
            padded.resize(len + 2, filler);
            let calls = [
                (nfn.to_string(), format!("{nfn}_int_seq::<{len}>({})", input(format!("{group:?}")))),
                (format!("{nfn}_partial"), format!(
                        "{nfn}_int_partial::<{}>({}, {})",
                        len + 2,
                        input(format!("{padded:?}")),
                        input(len)
                    ),
                ),
            ];
            for (var, call) in calls {
                let value = if expected.is_some() { format!("{var}{row}") } else { format!("_{var}{row}") };
                writeln!(out, "    let ({value}, {var}_present{row}) = {call};").unwrap();
                let present = expected.is_some();
                let line = format!("    assert({var}_present{row} == {present});");
                f.offer(&test_fn, &line, format!("    assert({var}_present{row} == {});", !present));
                writeln!(out, "{line}").unwrap();
                c.assertions += 1;
                if let Some(expected) = expected {
                    writeln!(out, "    assert({value} == {expected});").unwrap();
                    c.assertions += 1;
                }
            }
        }
        writeln!(out, "}}").unwrap();
        writeln!(out).unwrap();
    }
}

fn gen_sum(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    let test_fn = "differential_oracle_sum";
    writeln!(out, "/// fn:sum, fn:avg and the number of fn:distinct-values over integers. Oracle: SPARQL `SUM`,").unwrap();
    writeln!(out, "/// `AVG` and `COUNT(DISTINCT ...)`. The averages are whole numbers. noir_XPath has none for").unwrap();
    writeln!(out, "/// an empty sequence, where SPARQL answers 0.").unwrap();
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn {test_fn}() {{").unwrap();
    for (row, group) in SUM_CORPUS.iter().enumerate() {
        let len = group.len();
        let mut padded = group.to_vec();
        padded.resize(len + 2, 999);
        writeln!(out, "    let whole{row}: [i64; {len}] = {};", input(format!("{group:?}"))).unwrap();
        writeln!(out, "    let padded{row}: [i64; {}] = {};", len + 2, input(format!("{padded:?}"))).unwrap();
        for (aggregate, calls) in [
            ("SUM(?x)", [format!("sum_int(whole{row})"), format!("sum_int_partial(padded{row}, {})", input(len))]),
            ("AVG(?x)", [format!("avg_int(whole{row})"), format!("avg_int_partial(padded{row}, {})", input(len))]),
            ("COUNT(DISTINCT ?x)", [format!("distinct_values(whole{row}).1"), String::new()]),
        ] {
            if group.is_empty() && aggregate == "AVG(?x)" {
                continue;
            }
            let expected = oracle_aggregate(g, aggregate, group).expect("an answer for every group");
            writeln!(out, "    // {aggregate} over {group:?} -> {expected}").unwrap();
            for call in calls.iter().filter(|call| !call.is_empty()) {
                let line = format!("    assert({call} == {expected});");
                f.offer(test_fn, &line, format!("    assert({call} == {});", expected ^ 1));
                writeln!(out, "{line}").unwrap();
                c.assertions += 1;
            }
        }
    }
    writeln!(out, "}}\n").unwrap();
}

/// The ratio of two durations.
fn gen_duration_ratio(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    let day_time = ("day_time", "duration_divide_by_duration", "duration_from_microseconds");
    let year_month = ("year_month", "ym_duration_divide_by_duration", "XsdYearMonthDuration::new");
    for ((kind, nfn, new), unit, datatype, corpus) in [
        (day_time, "microseconds", "dayTimeDuration", DAY_TIME_RATIO_CORPUS),
        (year_month, "months", "yearMonthDuration", YEAR_MONTH_RATIO_CORPUS),
    ] {
        let test_fn = format!("differential_oracle_{kind}_duration_ratio");
        writeln!(out, "/// The ratio of two durations, which is not cut to an integer (sq-3x7dl.9). SPARQL returns").unwrap();
        writeln!(out, "/// a decimal, noir_XPath a double. Oracle: SPARQL double division of the two lengths in").unwrap();
        writeln!(out, "/// {unit}, bit-cross-checked against native f64 and compared with that decimal.").unwrap();
        writeln!(out, "#[test]").unwrap();
        writeln!(out, "fn {test_fn}() {{").unwrap();
        for &(a_lex, a, b_lex, b) in corpus {
            let expr = format!("xsd:double(\"{a}\") / xsd:double(\"{b}\")");
            let ratio = (a as f64) / (b as f64);
            let bits = oracle_double_bits(g, &expr, ratio);
            let expr = format!("\"{a_lex}\"^^xsd:{datatype} / \"{b_lex}\"^^xsd:{datatype}");
            let decimal = oracle_term(g, &expr).unwrap_or_else(|| panic!("oracle `{expr}` errored"));
            let decimal: f64 = lexical(&decimal, "decimal", &expr).parse().expect("a decimal");
            // The engine keeps 18 digits after the point.
            assert!((decimal - ratio).abs() <= ratio.abs() * f64::EPSILON + 1e-18, "`{expr}` is {decimal}, not {ratio}");
            writeln!(out, "    // {a_lex} / {b_lex} -> {:?}", f64::from_bits(bits)).unwrap();
            let call = format!("{nfn}({new}({}), {new}({}))", input(a), input(b));
            let line = format!("    assert({call}.to_bits() == {});", hex64(bits));
            f.offer(&test_fn, &line, format!("    assert({call}.to_bits() == {});", hex64(bits ^ 1)));
            writeln!(out, "{line}").unwrap();
            c.assertions += 1;
        }
        writeln!(out, "}}").unwrap();
        writeln!(out).unwrap();
    }
}

fn gen_cast(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    writeln!(out, "/// xs:integer(xs:double) — TRUNCATES toward zero (F&O 3.1 sec. 19.1.2.4 \"Casting to").unwrap();
    writeln!(out, "/// xs:integer\"); it does NOT round.").unwrap();
    writeln!(out, "/// Oracle: SPARQL `xsd:integer(xsd:double(...))`.").unwrap();
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn differential_oracle_double_to_integer_cast() {{").unwrap();
    for lex in CAST_CORPUS {
        let value: f64 = lex.parse().unwrap();
        let bits = input(hex64(value.to_bits()));
        let expr = format!("xsd:integer(xsd:double(\"{lex}\"))");
        let expected = oracle_int(g, &expr);
        assert_eq!(
            expected,
            value.trunc() as i64,
            "IEEE CROSS-CHECK FAILED for `{expr}`: sparq-engine says {expected}, truncation says {}",
            value.trunc()
        );
        writeln!(out, "    // {expr} -> {expected}").unwrap();
        let line = format!(
            "    assert(cast_double_to_integer(XsdDouble::from_bits({bits})).unwrap() == {expected});"
        );
        f.offer(
            "differential_oracle_double_to_integer_cast",
            &line,
            format!(
                "    assert(cast_double_to_integer(XsdDouble::from_bits({bits})).unwrap() == {});",
                expected + 1
            ),
        );
        writeln!(out, "{line}").unwrap();
        c.assertions += 1;
    }
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
}

fn gen_datetime(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    writeln!(out, "/// Pre-1970 xs:dateTime. The epoch is a SIGNED microsecond count; the pre-sq-3x7dl.7").unwrap();
    writeln!(out, "/// circuit cast it through u64 and corrupted every extracted component. Oracle:").unwrap();
    writeln!(out, "/// SPARQL YEAR/MONTH/DAY/HOURS/MINUTES/SECONDS over the parsed lexical.").unwrap();
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn differential_oracle_datetime_pre_1970() {{").unwrap();
    for (i, &(lex, year, month, day, hour, minute, second)) in DATETIME_CORPUS.iter().enumerate() {
        let dt = format!("xsd:dateTime(\"{lex}\")");
        // The corpus components are declared, then CONFIRMED against the oracle: the
        // circuit is fed the components and must reproduce what the evaluator extracts.
        let checks: [(&str, &str, i64); 6] = [
            ("YEAR", "year_from_datetime", year),
            ("MONTH", "month_from_datetime", month as i64),
            ("DAY", "day_from_datetime", day as i64),
            ("HOURS", "hours_from_datetime", hour as i64),
            ("MINUTES", "minutes_from_datetime", minute as i64),
            ("SECONDS", "seconds_from_datetime", second as i64),
        ];
        writeln!(out, "    // {dt}").unwrap();
        writeln!(
            out,
            "    let dt{i} = datetime_from_components({}, {}, {}, {}, {}, {}, {});",
            input(year),
            input(month),
            input(day),
            input(hour),
            input(minute),
            input(second),
            input(0)
        )
        .unwrap();
        for (builtin, nfn, declared) in checks {
            // SECONDS is xs:decimal in SPARQL; the corpus keeps whole seconds so the
            // integer-valued comparison below is exact.
            let expr = format!("{builtin}({dt})");
            let got = if builtin == "SECONDS" {
                let t = oracle_term(g, &expr).unwrap_or_else(|| panic!("oracle `{expr}` errored"));
                lexical(&t, "decimal", &expr).parse::<f64>().unwrap() as i64
            } else {
                oracle_int(g, &expr)
            };
            assert_eq!(got, declared, "corpus component for `{expr}` disagrees with the oracle");
            let line = format!("    assert({nfn}(dt{i}) == {got});");
            f.offer(
                "differential_oracle_datetime_pre_1970",
                &line,
                format!("    assert({nfn}(dt{i}) == {});", got + 1),
            );
            writeln!(out, "{line}").unwrap();
            c.assertions += 1;
        }
    }
    // Signed ordering across the epoch boundary — the other half of sq-3x7dl.7.
    writeln!(out, "    // Signed ordering across the 1970 epoch boundary.").unwrap();
    let ordered = oracle_bool(
        g,
        "xsd:dateTime(\"1969-07-20T20:17:40Z\") < xsd:dateTime(\"1970-01-01T00:00:00Z\")",
    );
    writeln!(out, "    assert(datetime_less_than(dt0, dt3) == {ordered});").unwrap();
    c.assertions += 1;
    writeln!(out, "}}").unwrap();
    writeln!(out).unwrap();
}

/// The generated Noir test file.
struct Generated {
    src: String,
    /// Live assertions in it.
    assertions: usize,
}

/// Build the complete Noir test file, with one wrong expected value per test function if
/// `inject_fault` is set.
fn generate_noir_file(inject_fault: bool) -> Generated {
    let g = oracle_graph();
    let mut out = String::with_capacity(128 * 1024);
    let mut counts = Counts::default();
    let mut faults = Faults::default();

    header(&mut out, inject_fault);
    gen_string_length(&mut out, &g, &mut counts, &mut faults);
    gen_string_predicates(&mut out, &g, &mut counts, &mut faults);
    gen_substring(&mut out, &g, &mut counts, &mut faults);
    gen_substring_multibyte(&mut out, &g, &mut counts, &mut faults);
    gen_substring_unit(&mut out, &mut counts, &mut faults);
    gen_divide(&mut out, &g, &mut counts, &mut faults);
    gen_round(&mut out, &g, &mut counts, &mut faults);
    gen_mixed_compare(&mut out, &g, &mut counts, &mut faults);
    gen_cast(&mut out, &g, &mut counts, &mut faults);
    gen_datetime(&mut out, &g, &mut counts, &mut faults);
    gen_min_max(&mut out, &g, &mut counts, &mut faults);
    gen_sum(&mut out, &g, &mut counts, &mut faults);
    gen_duration_ratio(&mut out, &g, &mut counts, &mut faults);
    table::sections((&mut out, &g, &mut counts, &mut faults), temporal::SECTIONS);
    table::sections((&mut out, &g, &mut counts, &mut faults), values::SECTIONS);
    writeln!(out, "/// NOT oracle rows: here noir_XPath gives another answer than SPARQL and XPath. If this test").unwrap();
    writeln!(out, "/// fails, it may have been repaired. Then move the row in the generator from DIFFERENCES to").unwrap();
    writeln!(out, "/// its section.").unwrap();
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn {}() {{", table::KNOWN_DIFFERENCES).unwrap();
    table::differences((&mut out, &g, &mut counts, &mut faults), "temporal", temporal::DIFFERENCES);
    table::differences((&mut out, &g, &mut counts, &mut faults), "value", values::DIFFERENCES);
    writeln!(out, "}}\n").unwrap();

    writeln!(out, "// Coverage: {} live assertions (0 commented out).", counts.assertions).unwrap();

    // noirc rejects non-ASCII inside comments (but not inside string literals), so the
    // comment prose is transliterated before the file is handed to nargo. Runs BEFORE
    // fault injection so the site match below is against the final text.
    let mut src = asciify_comments(&out);

    // EVERY generated `#[test]` must have offered a site, or the self-test would silently
    // stop covering a whole section — exactly the vacuity it exists to rule out.
    let sites: Vec<&str> = faults.sites.iter().map(|s| s.test_fn.as_str()).collect();
    assert_eq!(sites, emitted_test_fns(&src), "every generated test needs exactly one fault site");

    for site in &faults.sites {
        let found = src.lines().filter(|l| *l == site.original).count();
        assert_eq!(found, 1, "the fault site for {} is not a unique line", site.test_fn);
        if inject_fault {
            src = src.replacen(&format!("{}\n", site.original), &format!("{}\n", site.faulty), 1);
        }
    }

    Generated { src, assertions: counts.assertions }
}

// ---------------------------------------------------------------------------
// Checks on what nargo and noir_XPath give back
// ---------------------------------------------------------------------------

/// Judge `nargo test --format json` over the file that `--inject-fault` wrote: EVERY test
/// function has to fail, and at its corrupted value.
///
/// The exit status of that run says only that some test failed, so sections that can no
/// longer fail would hide behind one that still can. The JSON events name each test and
/// carry the message of the assertion that failed. A test that fails at its corrupted
/// value, and passed in the clean run just before, is wired to the circuit.
fn check_fault_run(log: &str, tests: &[String]) -> Result<(), String> {
    let mut verdicts: Vec<(String, String, String)> = Vec::new();
    for line in log.lines().filter(|l| l.starts_with('{')) {
        let event: serde_json::Value =
            serde_json::from_str(line).map_err(|e| format!("not a JSON event: {line}: {e}"))?;
        let text = |key: &str| event[key].as_str().unwrap_or_default().to_string();
        if text("type") == "test" && text("event") != "started" {
            verdicts.push((text("name"), text("event"), text("stdout")));
        }
    }

    let mut problems = String::new();
    for test in tests {
        let found: Vec<_> = verdicts.iter().filter(|(name, ..)| name == test).collect();
        let problem = match found.as_slice() {
            [(_, event, stdout)] if event == "failed" && stdout.contains(FAULT_MESSAGE) => continue,
            [(_, event, stdout)] if event == "failed" => {
                format!("failed, but not at its corrupted value: {stdout}")
            }
            [(_, event, _)] => format!("ended with `{event}` although its expected value is wrong"),
            other => format!("has {} results, wanted one", other.len()),
        };
        writeln!(problems, "{test}: {problem}").unwrap();
    }
    if verdicts.len() != tests.len() {
        writeln!(problems, "{} tests ran, {} were generated", verdicts.len(), tests.len()).unwrap();
    }
    if problems.is_empty() { Ok(()) } else { Err(problems) }
}

/// The generated tests as one Noir program, so that `nargo info` can size them. `#[fold]`
/// keeps each a circuit of its own.
fn as_program(src: &str) -> String {
    let calls: String = emitted_test_fns(src).iter().map(|name| format!("    {name}();\n")).collect();
    format!("{}\nfn main() {{\n{calls}}}\n", src.replace("#[test]\n", "#[fold]\n"))
}

/// Judge `nargo info --json` over the program that `--circuit` wrote. An assertion that the
/// compiler can't decide by itself costs at least one opcode, so a test with fewer opcodes
/// than assertions is, at least partly, not a comparison with a circuit.
fn check_circuit(log: &str, tests: &[(String, Vec<String>)]) -> Result<(), String> {
    let info: serde_json::Value = serde_json::from_str(log).map_err(|e| format!("not JSON: {e}"))?;
    let functions = info["programs"][0]["functions"].as_array().ok_or("no functions in the output")?;
    let mut problems = String::new();
    for (name, assertions) in tests {
        let opcodes = functions.iter().find(|f| f["name"] == **name).and_then(|f| f["opcodes"].as_u64());
        if opcodes.is_none_or(|n| n < assertions.len() as u64) {
            let found = opcodes.map_or("no circuit".to_string(), |n| format!("{n} opcodes"));
            writeln!(problems, "{name}: {found} for {} assertions", assertions.len()).unwrap();
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems) }
}

/// The substring functions of `noir_XPath` that this harness knows, all positional in
/// bytes or without positions.
const KNOWN_SUBSTRING_EXPORTS: &[&str] = &["substring", "substring_after", "substring_before"];

/// Substring functions that `noir_XPath`'s `lib.nr` exports and this harness does not know
/// (#5347). One that counts codepoints makes [`codepoint_window_to_byte_window`] dead
/// weight, and the multibyte rows should call it directly. Its name can't be known in
/// advance, so any new one is reported.
fn new_substring_exports(lib_nr: &str) -> Result<Vec<String>, String> {
    let code: String = lib_nr.lines().map(|l| l.split("//").next().unwrap_or_default()).collect::<Vec<_>>().join(" ");
    let exported: Vec<&str> = code
        .split(';')
        .filter_map(|item| item.split_once("pub use "))
        .flat_map(|(_, list)| list.split(|ch: char| !(ch.is_alphanumeric() || ch == '_')))
        .filter(|name| name.contains("substring") && !name.starts_with("stub_"))
        .collect();
    for known in KNOWN_SUBSTRING_EXPORTS {
        if !exported.contains(known) {
            return Err(format!("`{known}` is not exported, so this is not the list of exports"));
        }
    }
    Ok(exported
        .into_iter()
        .filter(|name| !KNOWN_SUBSTRING_EXPORTS.contains(name))
        .map(str::to_string)
        .collect())
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

const USAGE: &str = "usage: sparq-xpath-differential (--output PATH | --inject-fault PATH \
                     | --check-fault-run LOG | --circuit PATH | --check-circuit LOG \
                     | --check-exports LIB_NR)";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [mode, path] = args.as_slice() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let read = || std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));

    let failure = match mode.as_str() {
        "--output" | "--inject-fault" | "--circuit" => {
            let mut generated = generate_noir_file(mode == "--inject-fault");
            if mode == "--circuit" {
                generated.src = as_program(&generated.src);
            }
            if let Some(parent) = std::path::Path::new(path).parent() {
                std::fs::create_dir_all(parent).expect("create output directory");
            }
            std::fs::write(path, &generated.src).unwrap_or_else(|e| panic!("write {path}: {e}"));
            eprintln!("wrote {path}: {} live assertions", generated.assertions);
            return;
        }
        "--check-fault-run" => match check_fault_run(&read(), &emitted_test_fns(&generate_noir_file(true).src)) {
            Ok(()) => return,
            Err(problems) => format!("the fault run does not prove every test function:\n{problems}"),
        },
        "--check-circuit" => match check_circuit(&read(), &live_assertions_by_test(&generate_noir_file(false).src)) {
            Ok(()) => return,
            Err(problems) => format!("the compiler decided these tests without a circuit:\n{problems}"),
        },
        "--check-exports" => match new_substring_exports(&read()) {
            Ok(new) if new.is_empty() => return,
            Ok(new) => format!(
                "noir_XPath exports new substring functions: {}. If one counts codepoints, call it \
                 from differential_oracle_substring_multibyte and drop the conversion \
                 (codepoint_window_to_byte_window). If not, add it to KNOWN_SUBSTRING_EXPORTS.",
                new.join(", ")
            ),
            Err(problem) => format!("can't read the exports in {path}: {problem}"),
        },
        other => format!("unknown argument: {other}\n{USAGE}"),
    };
    eprintln!("ERROR: {failure}");
    std::process::exit(1);
}

// ---------------------------------------------------------------------------
// Unit tests — the guards that keep the harness honest
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// The F&O window reference, pinned against the spec's own worked examples.
    #[test]
    fn fo_substring_matches_the_spec_examples() {
        assert_eq!(fo_substring("motor car", 6, 3), " ca");
        assert_eq!(fo_substring("metadata", 4, 3), "ada");
        assert_eq!(fo_substring("12345", 0, 3), "12");
        assert_eq!(fo_substring("12345", -3, 5), "1");
        assert_eq!(fo_substring("12345", 5, -3), "");
        assert_eq!(fo_substring("hello", -100, 3), "");
        // Codepoint-indexed, not byte-indexed.
        assert_eq!(fo_substring("naïve", 3, 1), "ï");
    }

    /// The `sq-hjvte` boundary conversion is EXACTLY the F&O window re-expressed in byte
    /// units: taking `length` bytes from `start` (1-based, in bytes) out of the SAME string
    /// must reproduce [`fo_substring`] byte-for-byte. Checked over the whole multibyte
    /// corpus AND over every window in a small exhaustive sweep, so an off-by-one at a
    /// codepoint boundary cannot hide behind a hand-picked case.
    ///
    /// This is the property the generated multibyte rows rest on: it is what makes
    /// "call the BYTE-positional primitive with the converted window" equivalent to
    /// "call a CODEPOINT-positional primitive with the original window".
    #[test]
    fn codepoint_window_to_byte_window_reproduces_the_fo_window() {
        // Taking the converted window out of `s` — the byte-positional read the circuit
        // performs, modelled here so the equivalence is asserted rather than assumed.
        fn byte_window(s: &str, start: i64, length: i64) -> &[u8] {
            let lo = (start - 1) as usize;
            &s.as_bytes()[lo..lo + length as usize]
        }

        let mut checked = 0usize;
        let mut multibyte_windows = 0usize;
        for &(value, _, start, length) in substring_multibyte_corpus().iter() {
            let (b_start, b_len) = codepoint_window_to_byte_window(value, start, length);
            assert!(b_start >= 1 && b_len >= 0, "the converted window must be normalized");
            assert_eq!(
                byte_window(value, b_start, b_len),
                fo_substring(value, start, length).as_bytes(),
                "conversion diverges from the F&O window for ({value:?}, {start}, {length})"
            );
            checked += 1;
        }
        assert!(checked >= 10, "the multibyte corpus shrank to {checked} rows");

        // Exhaustive sweep over every window a small corpus admits, negative starts and
        // lengths included. `fo_substring` is the reference; the conversion must never
        // disagree with it, at any offset, on any string.
        for value in ["naïve", "日本語", "𝄞a", "e\u{301}x", "ﬀ", "aé日", "ascii", ""] {
            for start in -4i64..=8 {
                for length in -2i64..=8 {
                    let (b_start, b_len) = codepoint_window_to_byte_window(value, start, length);
                    assert_eq!(
                        byte_window(value, b_start, b_len),
                        fo_substring(value, start, length).as_bytes(),
                        "conversion diverges for ({value:?}, {start}, {length})"
                    );
                    if !value.is_ascii() && b_len > 0 {
                        multibyte_windows += 1;
                    }
                }
            }
        }
        // A sweep that never produced a non-empty window on multibyte content would pass
        // while proving nothing.
        assert!(multibyte_windows > 100, "the sweep hit only {multibyte_windows} live windows");
    }

    /// THIRD, out-of-repo reference for the CODEPOINT window: **CPython string slicing**.
    ///
    /// [`fo_substring`] is this file's F&O reference and sparq-engine is the oracle — both
    /// live in this repository, so agreeing with each other is weaker evidence than it
    /// looks. CPython's `str` is a sequence of CODEPOINTS, so `s[start-1 : start+length-1]`
    /// (both ends floored at 0) is an independent statement of the same window, written by
    /// someone else, in another language. Every substring case the generator emits — ASCII
    /// and multibyte — is checked against it, and a disagreement FAILS: it would mean the
    /// reference the multibyte rows are pinned to is itself wrong.
    ///
    /// If `python3` is absent the check cannot run. That is reported loudly and skipped
    /// rather than quietly passed — on such a box this test is not evidence of anything.
    #[test]
    fn fo_substring_agrees_with_cpython_slicing() {
        let cases: Vec<(&str, i64, i64)> = substring_corpus()
            .iter()
            .chain(substring_multibyte_corpus().iter())
            .map(|&(v, _, start, length)| (v, start, length))
            .collect();

        // Every character goes out as an explicit \U000xxxxx escape, so the program text
        // is pure ASCII and no quoting, encoding or normalization step sits between this
        // corpus and CPython's view of it.
        let mut prog = String::from("cases = [\n");
        for &(value, start, length) in &cases {
            prog.push_str("    (\"");
            for ch in value.chars() {
                prog.push_str(&format!("\\U{:08X}", ch as u32));
            }
            prog.push_str(&format!("\", {start}, {length}),\n"));
        }
        prog.push_str(
            "]\n\
             for s, start, length in cases:\n\
             \x20   # XPath F&O 3.1 sec. 5.4.3 fn:substring: the 1-based window\n\
             \x20   # [start, start + length) over CODEPOINTS, as a Python slice.\n\
             \x20   out = s[max(start - 1, 0):max(start + length - 1, 0)]\n\
             \x20   print(','.join(str(ord(ch)) for ch in out))\n",
        );

        let run = std::process::Command::new("python3").arg("-c").arg(&prog).output();
        let out = match run {
            Ok(out) => out,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!(
                    "SKIPPED fo_substring_agrees_with_cpython_slicing: python3 is not installed, \
                     so the CPython cross-check verified NOTHING on this machine."
                );
                return;
            }
            Err(e) => panic!("running python3 failed: {e}"),
        };
        assert!(
            out.status.success(),
            "the CPython reference program failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let stdout = String::from_utf8(out.stdout).expect("python3 emitted non-UTF-8");
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines.len(), cases.len(), "CPython returned the wrong number of answers");
        for ((value, start, length), line) in cases.iter().zip(lines) {
            let ours: String = fo_substring(value, *start, *length)
                .chars()
                .map(|c| (c as u32).to_string())
                .collect::<Vec<_>>()
                .join(",");
            assert_eq!(
                line, ours,
                "CPython slicing and the F&O reference disagree on ({value:?}, {start}, {length}): \
                 python {line:?} vs harness {ours:?}"
            );
        }
    }

    /// `fn:round` ties go toward +INFINITY and a negative argument rounding to zero keeps
    /// its sign — the two properties the circuit's `round_double` implements.
    #[test]
    fn fo_round_ties_toward_positive_infinity() {
        assert_eq!(fo_round_double(2.5), 3.0);
        assert_eq!(fo_round_double(-2.5), -2.0);
        assert_eq!(fo_round_double(0.5), 1.0);
        assert_eq!(fo_round_double(-1.5), -1.0);
        assert_eq!(fo_round_double(2.4999), 2.0);
        // The largest double below one half, which `(v + 0.5).floor()` rounds up.
        assert_eq!(fo_round_double(0.49999999999999994), 0.0);
        assert!(fo_round_double(-0.5).is_sign_negative() && fo_round_double(-0.5) == 0.0);
        assert!(fo_round_double(f64::NAN).is_nan());
    }

    /// The two circuit edges `noir_XPath` FIXED — the F&O window for `start < 1`
    /// (`sq-3x7dl.6`) and negative zero out of `fn:round` — must reach the circuit as LIVE
    /// assertions carrying the F&O value. If they were ever emitted commented out, or the
    /// oracle regressed to its old answers (#4275, #4276), a `noir_XPath` regression on an
    /// edge it advertises as fixed would go undetected. This test is that guard.
    #[test]
    fn fixed_edges_reach_the_circuit_as_live_assertions() {
        let src = generate_noir_file(false).src;

        // No assertion may be emitted commented out, in any section.
        let smothered: Vec<&str> =
            src.lines().map(str::trim).filter(|l| l.starts_with("// assert(")).collect();
        assert!(
            smothered.is_empty(),
            "assertions emitted COMMENTED OUT (they cannot fail, so they verify nothing): {:#?}",
            smothered
        );

        let live: Vec<&str> =
            src.lines().map(str::trim).filter(|l| l.starts_with("assert(")).collect();
        let require = |want: &str| {
            assert!(live.contains(&want), "missing LIVE assertion `{}`", want);
        };

        // substring("12345", 0, 3) == "12" — the F&O window, NOT the old engine's "123".
        // Located by corpus content so a corpus edit cannot silently orphan this guard.
        let i = substring_corpus()
            .iter()
            .position(|&(v, _, start, len)| (v, start, len) == ("12345", 0, 3))
            .expect("the substring corpus must keep the (\"12345\", 0, 3) F&O window case");
        require(&format!("assert(len{} == 2);", i));
        require(&format!("assert(out{}[0] == 49);", i)); // b'1'
        require(&format!("assert(out{}[1] == 50);", i)); // b'2'

        // round_double(-0.5) == -0.0 — the F&O sign of zero, NOT the old engine's +0.0. Built
        // with the generator's own renderers so the two cannot drift apart.
        assert!(ROUND_CORPUS.contains(&"-0.5"), "the round corpus must keep the -0.5 case");
        require(&format!(
            "assert(round_double(XsdDouble::from_bits({})).to_bits() == {});",
            input(hex64((-0.5f64).to_bits())),
            hex64((-0.0f64).to_bits())
        ));
    }

    /// The oracle itself agrees with F&O on the two edges it used to get wrong (#4275,
    /// #4276), so neither can come back as a silent oracle/reference split.
    #[test]
    fn oracle_matches_fo_on_the_formerly_divergent_edges() {
        let g = oracle_graph();
        assert_eq!(oracle_plain_string(&g, "SUBSTR(\"12345\", 0, 3)"), fo_substring("12345", 0, 3));
        assert_eq!(oracle_plain_string(&g, "SUBSTR(\"hello\", -2, 4)"), fo_substring("hello", -2, 4));
        let t = oracle_term(&g, "ROUND(xsd:double(\"-0.5\"))").expect("ROUND must not error");
        let bits = lexical(&t, "double", "ROUND").parse::<f64>().unwrap().to_bits();
        assert_eq!(bits, fo_round_double(-0.5).to_bits());
    }

    /// The corpus must actually exercise the edges the bead names, otherwise a green run
    /// proves nothing about them.
    #[test]
    fn corpus_covers_the_beaded_edges() {
        // Multibyte and NUL-padding in the string corpus.
        let corpus = string_corpus();
        assert!(corpus.iter().any(|s| !s.value.is_ascii()), "no multibyte STRLEN case");
        assert!(corpus.iter().any(|s| s.cap > s.value.len()), "no NUL-padded case");
        assert!(corpus.iter().any(|s| s.value.chars().count() == 1 && s.value.len() == 4), "no astral case");
        // start < 1 in the substring corpus (sq-3x7dl.6).
        assert!(substring_corpus().iter().any(|&(_, _, start, _)| start < 1));
        // Multibyte substring coverage through the boundary conversion (sq-hjvte). The
        // whole point of that section is content where the byte and codepoint units
        // DISAGREE, so a row whose window happens to be byte-identical proves nothing on
        // its own — require the corpus to carry rows where the converted window actually
        // moved, an astral codepoint, and a NUL-padded multibyte buffer.
        let multibyte = substring_multibyte_corpus();
        assert!(
            multibyte.iter().all(|&(v, _, _, _)| v.chars().count() != v.len()),
            "an ASCII row in the multibyte substring corpus covers nothing new"
        );
        assert!(
            multibyte
                .iter()
                .filter(|&&(v, _, start, length)| codepoint_window_to_byte_window(v, start, length)
                    != (start, length.max(0)))
                .count()
                >= 5,
            "too few rows where the byte window actually differs from the codepoint window"
        );
        assert!(
            multibyte.iter().any(|&(v, _, _, _)| v.chars().count() == 1 && v.len() == 4),
            "no astral substring case"
        );
        assert!(
            multibyte.iter().any(|&(v, cap, _, _)| cap > v.len()),
            "no NUL-padded multibyte substring case"
        );
        assert!(
            multibyte.iter().any(|&(_, _, start, _)| start < 1),
            "no start < 1 multibyte substring case"
        );
        // A non-exact quotient (sq-3x7dl.4).
        assert!(DIVIDE_CORPUS.iter().any(|&(a, b)| a % b != 0));
        // Mixed comparisons (sq-3x7dl.5): an integer that 8 bits would change, NaN, both
        // zeros and both infinities, against each type.
        let mixed = [INT_DOUBLE_CORPUS, INT_FLOAT_CORPUS, FLOAT_DOUBLE_CORPUS];
        for corpus in mixed {
            let has = |lex: &str| corpus.iter().any(|&(a, b)| a.lexical() == lex || b.lexical() == lex);
            for lex in ["NaN", "0", "-0", "INF", "-INF"] {
                assert!(has(lex), "no {lex} against {}", corpus[0].1.kind());
            }
        }
        for corpus in &mixed[..2] {
            assert!(corpus.iter().any(|&(a, _)| matches!(a, Int(n) if i64::from(n as i8) != n)));
        }
        // An integer that ends at another float if it is rounded to a double first.
        assert!(INT_FLOAT_CORPUS
            .iter()
            .any(|&(a, _)| matches!(a, Int(n) if n as f32 != (n as f64) as f32)));
        // MIN and MAX (sq-3x7dl.8): the empty group, and groups on one side of zero.
        assert!(MIN_MAX_CORPUS.iter().any(|group| group.is_empty()));
        assert!(MIN_MAX_CORPUS.iter().any(|group| group.iter().min() > Some(&0)));
        assert!(MIN_MAX_CORPUS.iter().any(|group| !group.is_empty() && group.iter().max() < Some(&0)));
        // Ratios of durations that are not integers (sq-3x7dl.9).
        for corpus in [DAY_TIME_RATIO_CORPUS, YEAR_MONTH_RATIO_CORPUS] {
            assert!(corpus.iter().any(|&(_, a, _, b)| a % b != 0));
        }
        // A pre-1970 dateTime (sq-3x7dl.7).
        assert!(DATETIME_CORPUS.iter().any(|&(_, y, ..)| y < 1970));
    }

    /// Generation is DETERMINISTIC: same oracle, same corpus, same bytes. The committed
    /// golden file's drift guard depends on this.
    #[test]
    fn generation_is_deterministic() {
        assert_eq!(generate_noir_file(false).src, generate_noir_file(false).src);
    }

    /// noirc hard-errors on a non-ASCII byte inside a comment, so the generated file's
    /// comments must be pure ASCII — while the multibyte STRING literals that are the whole
    /// point of the unicode corpus must survive untouched. Both halves are pinned here,
    /// because a violation only shows up in the (toolchain-gated) `nargo` leg otherwise.
    #[test]
    fn generated_comments_are_ascii_but_literals_keep_their_multibyte() {
        for inject_fault in [false, true] {
            let src = generate_noir_file(inject_fault).src;
            for line in src.lines() {
                if line.trim_start().starts_with("//") {
                    assert!(line.is_ascii(), "noirc rejects this comment: {}", line);
                }
            }
            assert!(
                src.contains("(\"\u{65e5}\u{672c}\u{8a9e}"),
                "the multibyte corpus literal was mangled by the comment pass"
            );
        }
        // The transliteration itself: prose punctuation becomes its ASCII spelling, and an
        // arbitrary codepoint becomes an explicit escape rather than being dropped.
        assert_eq!(ascii_comment("// a \u{2014} b \u{00a7}5.4.3"), "// a -- b sec. 5.4.3");
        assert_eq!(ascii_comment("// STRLEN(\"\u{e9}\")"), "// STRLEN(\"\\u{e9}\")");
    }

    /// `--inject-fault` corrupts exactly one live assertion in every generated test and
    /// changes nothing else, so a failure at that value is about that test.
    #[test]
    fn inject_fault_corrupts_one_live_assertion_in_every_generated_test() {
        let clean = generate_noir_file(false);
        let faulty = generate_noir_file(true);
        let (a, b) = (live_assertions_by_test(&clean.src), live_assertions_by_test(&faulty.src));
        assert_eq!(a.len(), 53, "the generated file must still carry 53 test functions");
        assert_eq!(a.iter().map(|(_, l)| l.len()).sum::<usize>(), clean.assertions);

        for ((name, before), (faulty_name, after)) in a.iter().zip(&b) {
            assert_eq!(name, faulty_name);
            assert_eq!(before.len(), after.len(), "an assertion was added or dropped in {name}");
            let changed: Vec<_> = after.iter().filter(|line| !before.contains(line)).collect();
            assert_eq!(changed.len(), 1, "wanted one corrupted assertion in {name}: {changed:?}");
            assert!(changed[0].contains(FAULT_MESSAGE));
        }
        assert_eq!(b.len(), 53);
        assert_eq!(clean.src.matches(FAULT_MESSAGE).count(), 0);
    }

    /// A circuit whose inputs are literals has no constraints: the compiler works out the
    /// answer. So every argument of a call has to come from `input` or from a variable.
    #[test]
    fn every_value_reaches_the_circuit_as_a_hidden_input() {
        /// `line` without its `input(...)` groups and its `::<...>` sizes.
        fn without_inputs(line: &str) -> String {
            let mut rest = line.to_string();
            while let Some(start) = rest.find("::<") {
                let end = start + rest[start..].find('>').unwrap();
                rest.replace_range(start..=end, "");
            }
            while let Some(start) = rest.find("input(") {
                let (mut depth, mut end) = (0usize, start);
                for (at, ch) in rest[start..].char_indices() {
                    depth = match ch {
                        '(' => depth + 1,
                        ')' => depth - 1,
                        _ => depth,
                    };
                    if ch == ')' && depth == 0 {
                        end = start + at;
                        break;
                    }
                }
                rest.replace_range(start..=end, "_");
            }
            rest
        }
        let literal = |ch: char| ch.is_ascii_digit() || matches!(ch, '-' | '"' | '[');

        let src = generate_noir_file(false).src;
        let mut calls = 0;
        for line in src.lines().map(str::trim).filter(|l| l.starts_with("let ") || l.starts_with("assert(")) {
            let bare = without_inputs(line);
            // The expected value stands behind the comparison and stays a literal.
            let call = bare.split(" == ").next().unwrap();
            let call = call.split_once(" = ").map_or(call, |(_, value)| value);
            assert!(!call.starts_with(literal), "a literal reaches the circuit: {line}");
            for before in ["(", ", "] {
                for (at, _) in call.match_indices(before) {
                    let argument = &call[at + before.len()..];
                    assert!(!argument.starts_with(literal), "a literal reaches the circuit: {line}");
                }
            }
            calls += 1;
        }
        assert!(calls > 900, "only {calls} lines checked");
    }

    /// What nargo prints for a test that ended with `event`.
    fn event(name: &str, event: &str, stdout: &str) -> String {
        let started = serde_json::json!({"type": "test", "event": "started", "name": name});
        let ended = serde_json::json!({"type": "test", "event": event, "name": name, "stdout": stdout});
        format!("{started}\n{ended}\n")
    }

    /// The fault run counts only if every test failed, and at its corrupted value.
    #[test]
    fn check_fault_run_wants_every_test_to_fail_at_its_fault() {
        let names = emitted_test_fns(&generate_noir_file(false).src);
        let failure = format!("Assertion failed: {FAULT_MESSAGE}");
        let run = |change: &dyn Fn(&str) -> Option<String>| {
            let log: String = names
                .iter()
                .map(|name| change(name).unwrap_or_else(|| event(name, "failed", &failure)))
                .collect();
            check_fault_run(&format!("{{\"type\":\"suite\",\"event\":\"started\"}}\n{log}"), &names)
        };
        assert_eq!(run(&|_| None), Ok(()));

        for victim in &names {
            for (what, log) in [
                ("ended with `ok`", event(victim, "ok", "")),
                ("not at its corrupted value", event(victim, "failed", "Failed constraint")),
                ("has 0 results", String::new()),
                ("has 2 results", event(victim, "failed", &failure).repeat(2)),
            ] {
                let problems = run(&|name| (name == victim).then(|| log.clone())).unwrap_err();
                assert!(problems.starts_with(&format!("{victim}: ")), "{problems}");
                assert!(problems.contains(what), "{problems}");
            }
        }
        // A compile error leaves no events, and a test this file does not know is no proof.
        assert!(check_fault_run("error: Aborting due to 1 previous error", &names).is_err());
        let unknown = run(&|name| {
            (name == names[0]).then(|| event(name, "failed", &failure) + &event("other", "failed", &failure))
        });
        assert_eq!(unknown, Err("54 tests ran, 53 were generated\n".to_string()));
    }

    /// A test counts as a circuit only if the compiler left something to check for each of
    /// its assertions.
    #[test]
    fn check_circuit_wants_constraints_in_every_test() {
        let tests = live_assertions_by_test(&generate_noir_file(false).src);
        let info = |change: Option<(&str, Option<usize>)>| {
            let functions: Vec<_> = tests
                .iter()
                .filter_map(|(name, assertions)| {
                    let opcodes = match change {
                        Some((victim, opcodes)) if victim == name => opcodes?,
                        _ => assertions.len(),
                    };
                    Some(serde_json::json!({"name": name, "opcodes": opcodes}))
                })
                .collect();
            check_circuit(&serde_json::json!({"programs": [{"functions": functions}]}).to_string(), &tests)
        };
        assert_eq!(info(None), Ok(()));
        for (name, assertions) in &tests {
            for opcodes in [None, Some(0), Some(assertions.len() - 1)] {
                let problems = info(Some((name, opcodes))).unwrap_err();
                assert!(problems.starts_with(&format!("{name}: ")), "{problems}");
                assert_eq!(problems.lines().count(), 1, "{problems}");
            }
        }
        assert!(check_circuit("", &tests).is_err());
        assert!(check_circuit("{\"programs\":[]}", &tests).is_err());
    }

    /// The program for `nargo info` calls every test, each as a circuit of its own.
    #[test]
    fn the_program_calls_every_generated_test() {
        let src = generate_noir_file(false).src;
        let program = as_program(&src);
        assert!(!program.contains("#[test]"));
        let names = emitted_test_fns(&src);
        assert_eq!(program.matches("#[fold]\nfn ").count(), names.len());
        let main = program.split_once("fn main() {\n").expect("a main function").1;
        for name in names {
            assert!(main.contains(&format!("    {name}();\n")), "main does not call {name}");
        }
    }

    /// #5347: a substring function that this harness does not know has to be looked at.
    #[test]
    fn a_new_substring_function_is_reported() {
        let known = "// a substring_comment;\npub use string::{\n    starts_with, substring,\n    \
                     substring_after, substring_before,\n};\npub use stubs::{stub_fnsubstring};\n";
        assert_eq!(new_substring_exports(known), Ok(vec![]));
        let new = known.replace("substring,\n", "substring, substring_codepoints, // new\n");
        assert_eq!(new_substring_exports(&new), Ok(vec!["substring_codepoints".to_string()]));
        let elsewhere = format!("{known}pub use utf8::codepoint_substring;\n");
        assert_eq!(new_substring_exports(&elsewhere), Ok(vec!["codepoint_substring".to_string()]));
        // Not the file with the exports, or not in a form this can read.
        assert!(new_substring_exports("").is_err());
        assert!(new_substring_exports(&known.replace("substring_after, ", "")).is_err());
    }
}
