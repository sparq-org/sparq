//! The minimal, dependency-free JSON value model (`Json` AST).
//!
//! (sq-oy1f.23) Moved **verbatim** out of `sparq-engine`'s JSON-LD writer
//! (`serialize/compact.rs`) so the whole document-level JSON-LD 1.1 pipeline can share one
//! JSON value type without pulling in `serde_json`. The move is behaviour-neutral: the
//! engine re-exports this type at its old path (`sparq_engine::serialize::compact::Json`,
//! aliased `JsonLdValue`), so its writer and every downstream consumer keep compiling and
//! emitting byte-identical output.
//!
//! Object members preserve **insertion order** (the writer is order-deterministic), so an
//! object is a `Vec<(String, Json)>` rather than a hash map.

use crate::fx::FxMap;
use std::fmt::Write as _;

/// A minimal JSON value used as the working representation for the JSON-LD pipeline. Object
/// members preserve insertion order so the emitted document is deterministic.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    /// A JSON string.
    Str(String),
    /// A pre-rendered JSON scalar token (`true`, `false`, a number). Stored verbatim so
    /// the writer's lossless native-coercion text is preserved byte-for-byte.
    Raw(String),
    /// A JSON array.
    Arr(Vec<Json>),
    /// A JSON object, members in insertion order.
    Obj(Vec<(String, Json)>),
}

impl Default for Json {
    /// The default JSON value is an empty object — the natural "no context" value for a
    /// processed active context's raw `@context`.
    fn default() -> Json {
        Json::Obj(Vec::new())
    }
}

impl Json {
    /// Whether two values are equal, whatever the order of the object members.
    pub(crate) fn same_value(&self, other: &Json) -> bool {
        match (self, other) {
            (Json::Arr(a), Json::Arr(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same_value(b))
            }
            (Json::Obj(a), Json::Obj(b)) => {
                let sorted = |members: &[(String, Json)]| {
                    let mut order: Vec<usize> = (0..members.len()).collect();
                    order.sort_by(|&i, &j| members[i].0.cmp(&members[j].0));
                    order
                };
                a.len() == b.len()
                    && sorted(a).into_iter().zip(sorted(b)).all(|(i, j)| {
                        a[i].0 == b[j].0 && a[i].1.same_value(&b[j].1)
                    })
            }
            _ => self == other,
        }
    }

    /// Constructs a JSON `null`.
    pub(crate) fn null() -> Json {
        Json::Raw("null".to_string())
    }

    /// True iff this is a JSON `null`.
    pub(crate) fn is_null(&self) -> bool {
        matches!(self, Json::Raw(r) if r == "null")
    }

    /// True iff this is a string, number, or boolean (not `null`).
    pub(crate) fn is_scalar(&self) -> bool {
        match self {
            Json::Str(_) => true,
            Json::Raw(r) => r != "null",
            _ => false,
        }
    }

    /// True iff this is a map with an `@list` entry; other entries are allowed.
    pub(crate) fn is_list_object(&self) -> bool {
        self.get("@list").is_some()
    }

    /// True iff this is a map with an `@value` entry; other entries are allowed.
    pub(crate) fn is_value_object(&self) -> bool {
        self.get("@value").is_some()
    }

    /// Constructs an empty JSON object.
    pub fn obj() -> Json {
        Json::Obj(Vec::new())
    }

    /// Inserts/overwrites a member, preserving first-insertion position for an existing key.
    /// A no-op on a non-object value.
    pub fn set(&mut self, key: &str, val: Json) {
        if let Json::Obj(members) = self {
            if let Some(slot) = members.iter_mut().find(|(k, _)| k == key) {
                slot.1 = val;
            } else {
                members.push((key.to_string(), val));
            }
        }
    }

    /// Borrows the value of member `key`, or `None` if this is not an object or the key is
    /// absent.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Mutably borrows the value of member `key`, or `None` if this is not an object or the
    /// key is absent.
    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut Json> {
        match self {
            Json::Obj(members) => members.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// This value as a slice of items: an array's items, or any other value as a
    /// one-element slice.
    pub(crate) fn items(&self) -> &[Json] {
        match self {
            Json::Arr(items) => items,
            other => std::slice::from_ref(other),
        }
    }

    /// The number of values in this one plus the bytes of its keys and scalars.
    pub(crate) fn size(&self) -> usize {
        1 + match self {
            Json::Str(s) | Json::Raw(s) => s.len(),
            Json::Arr(items) => items.iter().map(Json::size).sum(),
            Json::Obj(members) => members.iter().map(|(k, v)| k.len() + v.size()).sum(),
        }
    }

    /// How many arrays and objects lie inside one another here.
    pub(crate) fn nesting(&self) -> usize {
        match self {
            Json::Str(_) | Json::Raw(_) => 0,
            Json::Arr(items) => 1 + items.iter().map(Json::nesting).max().unwrap_or(0),
            Json::Obj(members) => 1 + members.iter().map(|(_, v)| v.nesting()).max().unwrap_or(0),
        }
    }

    /// The bytes that a copy counts as in the work budget: its text, or more if most of the work
    /// is in many tiny values.
    pub(crate) fn copy_size(&self) -> usize {
        self.size().max(self.held() / 8)
    }

    /// About how many bytes of memory this value takes.
    pub(crate) fn held(&self) -> usize {
        // The smallest allocation, besides the text or the items in it.
        const ALLOCATION: usize = 32;
        let text = |s: &str| ALLOCATION + s.len();
        std::mem::size_of::<Json>()
            + match self {
                Json::Str(s) | Json::Raw(s) => text(s),
                Json::Arr(items) => ALLOCATION + items.iter().map(Json::held).sum::<usize>(),
                Json::Obj(members) => {
                    let member = |(k, v): &(String, Json)| std::mem::size_of::<String>() + text(k) + v.held();
                    ALLOCATION + members.iter().map(member).sum::<usize>()
                }
            }
    }

    /// Borrows the inner string of a [`Json::Str`], or `None` for any other variant.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// True iff this is a [`Json::Obj`].
    pub fn is_obj(&self) -> bool {
        matches!(self, Json::Obj(_))
    }

    /// Serialises this value as canonical minified JSON into `out`.
    pub fn write(&self, out: &mut String) {
        match self {
            Json::Str(s) => write_string(s, out),
            Json::Raw(r) => out.push_str(r),
            Json::Arr(items) => {
                out.push('[');
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    it.write(out);
                }
                out.push(']');
            }
            Json::Obj(members) => {
                out.push('{');
                for (i, (k, v)) in members.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_string(k, out);
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }

    /// Parses a JSON text into a [`Json`] value. (sq-oy1f.24) A minimal,
    /// dependency-free recursive-descent parser used to read remote `@context` and
    /// `@import` documents retrieved through a [`DocumentLoader`](crate::loader::DocumentLoader).
    ///
    /// Numbers, `true`, `false`, and `null` are preserved verbatim as [`Json::Raw`] scalar
    /// tokens; strings are unescaped. Duplicate object keys keep the last value (first
    /// position). Object member order is preserved. Arrays and objects nested deeper than
    /// [`MAX_DEPTH`] are rejected, so the recursive walks over a parsed value stay within
    /// the stack.
    pub fn parse(input: &str) -> Result<Json, JsonParseError> {
        let mut p = Parser {
            bytes: input.as_bytes(),
            pos: 0,
            depth: 0,
        };
        p.skip_ws();
        let value = p.parse_value()?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err(p.error("trailing characters after JSON value"));
        }
        Ok(value)
    }
}

/// An error from [`Json::parse`]: a human-readable message and the byte offset into the
/// input at which parsing failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonParseError {
    /// A human-readable description of the failure.
    pub message: String,
    /// The byte offset into the input at which the error was detected.
    pub position: usize,
}

impl std::fmt::Display for JsonParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JSON parse error at byte {}: {}", self.position, self.message)
    }
}

impl std::error::Error for JsonParseError {}

/// The message of an error for arrays and objects that nest too deeply.
pub(crate) const NESTS_TOO_DEEPLY: &str = "arrays and objects nest too deeply";

/// How deeply [`Json::parse`] lets arrays and objects nest.
pub const MAX_DEPTH: usize = 256;

/// How deeply arrays and objects may nest in JSON-LD from an untrusted source before it reaches
/// a JSON-LD processor that recurses per nesting level (such as `oxjsonld`), and how long a chain
/// of term definitions may be (see [`crate::untrusted`]). About the depth `serde_json` allows by
/// default (it stops one level short of this). Check nesting alone with [`check_nesting`].
pub const MAX_UNTRUSTED_NESTING: usize = 128;

/// Check that arrays and objects in `bytes` nest no deeper than `max_depth`, without recursion
/// and without building a value.
///
/// Brackets inside JSON strings (including after an escaped quote) do not count. Nothing else
/// about the input is validated: malformed JSON within the bound passes and is left to the real
/// parser to reject. Run it before handing untrusted bytes to a parser whose stack use grows
/// with nesting depth, so an over-deep document fails with an error instead of overflowing the
/// stack (which aborts a native process and leaves a wasm instance unusable). For input that
/// arrives in pieces, feed each piece to a [`NestingCheck`] instead.
///
/// # Errors
///
/// A [`JsonParseError`] at the byte offset of the first opening bracket past `max_depth`.
pub fn check_nesting(bytes: &[u8], max_depth: usize) -> Result<(), JsonParseError> {
    NestingCheck::new(max_depth).feed(bytes)
}

/// The incremental form of [`check_nesting`]: feed the input in consecutive pieces, in order,
/// and each call checks its piece with the string and depth state the earlier pieces left.
/// Splitting the input anywhere (inside a string or an escape included) gives the same result
/// as checking it whole. After an error, stop feeding: the state past it is unspecified.
#[derive(Clone, Debug)]
pub struct NestingCheck {
    max_depth: usize,
    depth: usize,
    in_string: bool,
    escaped: bool,
    /// The deepest nesting fed so far.
    deepest: usize,
    /// Bytes fed so far, so an error names an offset into the whole input.
    offset: usize,
}

impl NestingCheck {
    /// A check that allows arrays and objects to nest `max_depth` deep, with no input fed yet.
    #[must_use]
    pub fn new(max_depth: usize) -> Self {
        Self {
            max_depth,
            depth: 0,
            in_string: false,
            escaped: false,
            deepest: 0,
            offset: 0,
        }
    }

    /// The deepest array and object nesting in the input fed so far.
    #[must_use]
    pub fn deepest(&self) -> usize {
        self.deepest
    }

    /// Check the next piece of the input.
    ///
    /// # Errors
    ///
    /// A [`JsonParseError`] at the offset (into the whole input) of the first opening bracket
    /// past the bound.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<(), JsonParseError> {
        for (index, &byte) in bytes.iter().enumerate() {
            if self.in_string {
                match byte {
                    _ if self.escaped => self.escaped = false,
                    b'\\' => self.escaped = true,
                    b'"' => self.in_string = false,
                    _ => {}
                }
                continue;
            }
            match byte {
                b'"' => self.in_string = true,
                b'{' | b'[' => {
                    self.depth += 1;
                    self.deepest = self.deepest.max(self.depth);
                    if self.depth > self.max_depth {
                        return Err(JsonParseError {
                            message: NESTS_TOO_DEEPLY.to_string(),
                            position: self.offset + index,
                        });
                    }
                }
                b'}' | b']' => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
        }
        self.offset += bytes.len();
        Ok(())
    }
}

/// Parses the items of a top-level array one at a time, or those of the `@graph` array of an
/// object that has just a `@context` before it.
pub(crate) struct ArrayItems<'a> {
    parser: Parser<'a>,
    /// The last item has been parsed.
    done: bool,
    /// The `@context`, if the array is in an object.
    pub(crate) context: Option<Json>,
}

impl<'a> ArrayItems<'a> {
    /// `None` if `input` has another form, or is not valid JSON.
    pub(crate) fn new(input: &'a str) -> Option<Self> {
        let mut parser = Parser {
            bytes: input.as_bytes(),
            pos: 0,
            depth: 1,
        };
        parser.skip_ws();
        let mut context = None;
        if parser.eat(b'{') {
            parser.key("\"@context\"")?;
            let start = parser.pos;
            parser.skip_value()?;
            let end = parser.pos;
            parser.eat(b',').then_some(())?;
            parser.key("\"@graph\"")?;
            // Another member could change what the array means, so there must be none.
            let graph = parser.pos;
            parser.skip_value()?;
            let ends = parser.eat(b'}') && parser.pos == parser.bytes.len();
            if !ends || parser.bytes[graph] != b'[' {
                return None;
            }
            parser.pos = start;
            context = Some(parser.parse_value().ok()?);
            parser.skip_ws();
            if parser.pos != end {
                return None;
            }
            parser.pos = graph;
            // The array is in the object.
            parser.depth = 2;
        }
        if !parser.eat(b'[') {
            return None;
        }
        let done = parser.peek() == Some(b']');
        Some(Self { parser, done, context })
    }

    /// The next item. `None` only once the whole text has turned out to be valid JSON.
    pub(crate) fn next(&mut self) -> Result<Option<Json>, JsonParseError> {
        let parser = &mut self.parser;
        parser.skip_ws();
        if self.done {
            if parser.eat(b']') && parser.depth == 2 {
                parser.eat(b'}');
            }
            return match parser.pos == parser.bytes.len() {
                true => Ok(None),
                false => Err(parser.error("trailing characters after JSON value")),
            };
        }
        let item = parser.parse_value()?;
        parser.skip_ws();
        match parser.peek() {
            Some(b',') => parser.pos += 1,
            Some(b']') => self.done = true,
            _ => return Err(parser.error("expected ',' or ']'")),
        }
        Ok(Some(item))
    }
}

/// A minimal recursive-descent JSON parser over the input bytes.
struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    /// Arrays and objects open around the current position.
    depth: usize,
}

impl Parser<'_> {
    fn error(&self, msg: &str) -> JsonParseError {
        JsonParseError {
            message: msg.to_string(),
            position: self.pos,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// Consumes `byte` and the whitespace after it, if it is next.
    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.pos += 1;
            self.skip_ws();
        }
        found
    }

    /// Consumes the member key `key`, given with its quotes, up to its value.
    fn key(&mut self, key: &str) -> Option<()> {
        self.bytes[self.pos..].starts_with(key.as_bytes()).then_some(())?;
        self.pos += key.len();
        self.skip_ws();
        self.eat(b':').then_some(())
    }

    /// Moves past the next value and the whitespace after it. This only finds the end of a
    /// valid value; what it accepts may not be one. `None` if the text ends first.
    fn skip_value(&mut self) -> Option<()> {
        let mut open = 0usize;
        loop {
            match self.peek()? {
                b'"' => {
                    self.pos += 1;
                    while self.peek()? != b'"' {
                        self.pos += 1 + usize::from(self.peek() == Some(b'\\'));
                    }
                }
                b'{' | b'[' => open += 1,
                b'}' | b']' => open = open.checked_sub(1)?,
                _ if open == 0 => {
                    // A number or literal; its last byte is consumed below.
                    let more = |b: &u8| !matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r');
                    while self.bytes.get(self.pos + 1).is_some_and(more) {
                        self.pos += 1;
                    }
                }
                _ => {}
            }
            self.pos += 1;
            if open == 0 {
                self.skip_ws();
                return Some(());
            }
        }
    }

    fn parse_value(&mut self) -> Result<Json, JsonParseError> {
        match self.peek() {
            Some(b'{' | b'[') => {
                if self.depth >= MAX_DEPTH {
                    return Err(self.error("arrays and objects nest too deeply"));
                }
                self.depth += 1;
                let value = if self.peek() == Some(b'{') {
                    self.parse_object()
                } else {
                    self.parse_array()
                };
                self.depth -= 1;
                value
            }
            Some(b'"') => Ok(Json::Str(self.parse_string()?)),
            Some(b't') => self.parse_literal("true", Json::Raw("true".to_string())),
            Some(b'f') => self.parse_literal("false", Json::Raw("false".to_string())),
            Some(b'n') => self.parse_literal("null", Json::Raw("null".to_string())),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            _ => Err(self.error("expected a JSON value")),
        }
    }

    fn parse_literal(&mut self, word: &str, value: Json) -> Result<Json, JsonParseError> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(self.error("invalid literal"))
        }
    }

    fn parse_number(&mut self) -> Result<Json, JsonParseError> {
        // (sq-oy1f.24) Enforce the RFC 8259 number grammar strictly:
        //   number = [ "-" ] int [ frac ] [ exp ]
        //   int    = "0" / ( digit1-9 *DIGIT )   (no leading zeros)
        //   frac   = "." 1*DIGIT                 (a "." requires a digit)
        //   exp    = ("e" / "E") ["+" / "-"] 1*DIGIT
        // A minimal, remote-context parser must not silently accept malformed forms such as
        // `01`, `1.`, or `1e`, otherwise invalid JSON is treated as valid.
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        // Integer part: a lone "0", or a 1-9 lead followed by any digits.
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.error("invalid number: expected a digit")),
        }
        // Fraction: "." then at least one digit.
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error("invalid number: fraction requires a digit"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        // Exponent: e/E, optional sign, then at least one digit.
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error("invalid number: exponent requires a digit"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| self.error("invalid number"))?;
        Ok(Json::Raw(raw.to_string()))
    }

    fn parse_string(&mut self) -> Result<String, JsonParseError> {
        // Consumes the opening quote.
        self.pos += 1;
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return Err(self.error("unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1; // now at the escape character
                    match self.peek() {
                        Some(b'"') => self.push_simple_escape(&mut out, '"'),
                        Some(b'\\') => self.push_simple_escape(&mut out, '\\'),
                        Some(b'/') => self.push_simple_escape(&mut out, '/'),
                        Some(b'b') => self.push_simple_escape(&mut out, '\u{08}'),
                        Some(b'f') => self.push_simple_escape(&mut out, '\u{0C}'),
                        Some(b'n') => self.push_simple_escape(&mut out, '\n'),
                        Some(b'r') => self.push_simple_escape(&mut out, '\r'),
                        Some(b't') => self.push_simple_escape(&mut out, '\t'),
                        Some(b'u') => self.push_unicode_escape(&mut out)?,
                        _ => return Err(self.error("invalid escape")),
                    }
                }
                // (sq-oy1f.24) RFC 8259 forbids raw control characters
                // (U+0000..=U+001F) inside a string; they must be escaped. Reject them so a
                // malformed remote `@context`/`@import` document is not treated as valid.
                Some(b) if b < 0x20 => {
                    return Err(self.error("unescaped control character in string"));
                }
                Some(_) => {
                    // (sq-hmd7l.42) Copy the maximal run of plain bytes (no
                    // quote, no backslash, no control character) in one step, validating
                    // UTF-8 once per run. The previous per-character path ran
                    // `str::from_utf8` over the WHOLE remaining input for every character
                    // — O(n²) on the document, and the dominant cost of the parse+expand
                    // pipeline on a ~10 KB document (measured with `perf`, work box,
                    // NON-canonical).
                    let start = self.pos;
                    while let Some(&b) = self.bytes.get(self.pos) {
                        if b == b'"' || b == b'\\' || b < 0x20 {
                            break;
                        }
                        self.pos += 1;
                    }
                    match std::str::from_utf8(&self.bytes[start..self.pos]) {
                        Ok(run) => out.push_str(run),
                        Err(e) => {
                            // Report the error at the first invalid byte — exactly where
                            // the old per-character path stopped.
                            self.pos = start + e.valid_up_to();
                            return Err(self.error("invalid UTF-8"));
                        }
                    }
                }
            }
        }
    }

    /// Pushes a single-character escape (`self.pos` is at the escape letter) and steps past it.
    fn push_simple_escape(&mut self, out: &mut String, c: char) {
        out.push(c);
        self.pos += 1;
    }

    /// Handles a `\u` escape (and a surrogate pair). `self.pos` is at `u`; on return it is
    /// positioned just past the last consumed hex digit.
    fn push_unicode_escape(&mut self, out: &mut String) -> Result<(), JsonParseError> {
        let cp = self.read_hex4_after_u()?;
        if (0xD800..=0xDBFF).contains(&cp) {
            // High surrogate: a low surrogate `\uXXXX` must follow.
            if self.bytes[self.pos..].starts_with(b"\\u") {
                self.pos += 1; // skip the '\', leaving pos at 'u'
                let lo = self.read_hex4_after_u()?;
                if !(0xDC00..=0xDFFF).contains(&lo) {
                    return Err(self.error("invalid low surrogate"));
                }
                let c = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                out.push(char::from_u32(c).ok_or_else(|| self.error("invalid code point"))?);
                Ok(())
            } else {
                Err(self.error("unpaired high surrogate"))
            }
        } else if (0xDC00..=0xDFFF).contains(&cp) {
            Err(self.error("unexpected low surrogate"))
        } else {
            out.push(char::from_u32(cp).ok_or_else(|| self.error("invalid code point"))?);
            Ok(())
        }
    }

    /// Reads the four hex digits of a `\u` escape. `self.pos` is at `u`; on return it is
    /// positioned just past the fourth hex digit.
    fn read_hex4_after_u(&mut self) -> Result<u32, JsonParseError> {
        let digits = self.bytes.get(self.pos + 1..self.pos + 5);
        let digits = digits.ok_or_else(|| self.error("truncated \\u escape"))?;
        let cp = hex4(digits).ok_or_else(|| self.error("invalid \\u escape"))?;
        self.pos += 5;
        Ok(cp)
    }

    fn parse_array(&mut self) -> Result<Json, JsonParseError> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            self.skip_ws();
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err(self.error("expected ',' or ']'")),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Json, JsonParseError> {
        self.pos += 1; // '{'
        let mut members = Vec::new();
        let mut positions = FxMap::default();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(members));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.error("expected a string key"));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.error("expected ':'"));
            }
            self.pos += 1;
            self.skip_ws();
            let value = self.parse_value()?;
            // The last duplicate wins, in the place of the first.
            match position(&members, &key, &mut positions) {
                Some(known) => members[known].1 = value,
                None => members.push((key, value)),
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(members));
                }
                _ => return Err(self.error("expected ',' or '}'")),
            }
        }
    }
}

/// The number that the hex digits of a `\u` escape stand for.
pub(crate) fn hex4(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0, |number, &digit| Some(number * 16 + char::from(digit).to_digit(16)?))
}

/// Up to this many members, a key is looked up by scanning.
const LINEAR_LOOKUP: usize = 32;

/// The position of `key` in an object under construction, whose keys are distinct and to which
/// members are only appended. `positions` starts empty and indexes the members once there are
/// many, so building an object takes linear time.
pub(crate) fn position(
    members: &[(String, Json)],
    key: &str,
    positions: &mut FxMap<String, usize>,
) -> Option<usize> {
    if members.len() <= LINEAR_LOOKUP {
        return members.iter().position(|(k, _)| k == key);
    }
    for (i, (k, _)) in members.iter().enumerate().skip(positions.len()) {
        positions.insert(k.clone(), i);
    }
    positions.get(key).copied()
}

/// Appends `s` to `out` as a quoted JSON string literal: the two mandatory escapes (`"`, `\`),
/// the short escapes `\b` `\t` `\n` `\f` `\r`, and `\u00xx` (lowercase hex) for the remaining
/// C0 controls. Everything else, including non-ASCII, passes through verbatim.
///
/// `sparq_core::json` is the workspace's general escaper. This one is separate because this
/// crate has no mandatory dependencies, and it differs in using `\b` and `\f`.
pub fn write_string(s: &str, out: &mut String) {
    out.push('"');
    // Copy runs of bytes that need no escaping in one go; only `"`, `\\` and control
    // characters (all ASCII, so never inside a multi-byte sequence) are rewritten.
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let short = match b {
            b'"' | b'\\' => b,
            b'\n' => b'n',
            b'\r' => b'r',
            b'\t' => b't',
            0x08 => b'b',
            0x0C => b'f',
            b if b < 0x20 => 0,
            _ => continue,
        };
        // Adjacent escapes have nothing between them to copy.
        if start < i {
            out.push_str(&s[start..i]);
        }
        if short == 0 {
            let _ = write!(out, "\\u{:04x}", b);
        } else {
            out.push('\\');
            out.push(char::from(short));
        }
        start = i + 1;
    }
    out.push_str(&s[start..]);
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every Unicode scalar value, alone and between other text, escapes as RFC 8259 asks.
    #[test]
    fn write_string_escapes_every_scalar_value() {
        let mut got = String::new();
        for c in '\0'..=char::MAX {
            let escaped = match c {
                '"' => "\\\"".to_string(),
                '\\' => "\\\\".to_string(),
                '\u{08}' => "\\b".to_string(),
                '\u{0C}' => "\\f".to_string(),
                '\n' => "\\n".to_string(),
                '\r' => "\\r".to_string(),
                '\t' => "\\t".to_string(),
                '\0'..='\u{1F}' => format!("\\u{:04x}", c as u32),
                c => c.to_string(),
            };
            for (input, want) in [
                (c.to_string(), format!("\"{escaped}\"")),
                (
                    format!("é{c}{c}\n名{c}"),
                    format!("\"é{escaped}{escaped}\\n名{escaped}\""),
                ),
            ] {
                got.clear();
                write_string(&input, &mut got);
                assert_eq!(got, want, "U+{:04X}", c as u32);
            }
        }
    }

    fn nested_objects(depth: usize) -> String {
        format!("{}1{}", "{\"p\":".repeat(depth), "}".repeat(depth))
    }

    #[test]
    fn check_nesting_accepts_up_to_the_bound_and_rejects_past_it() {
        assert_eq!(check_nesting(nested_objects(128).as_bytes(), 128), Ok(()));
        let over = nested_objects(129);
        let err = check_nesting(over.as_bytes(), 128).unwrap_err();
        // The 129th `{` is the first one past the bound: 128 prefixes of `{"p":` before it.
        assert_eq!(err.position, 128 * "{\"p\":".len());
        assert_eq!(err.message, "arrays and objects nest too deeply");
        let arrays = format!("{}{}", "[".repeat(3), "]".repeat(3));
        assert_eq!(check_nesting(arrays.as_bytes(), 3), Ok(()));
        assert!(check_nesting(arrays.as_bytes(), 2).is_err());
        // Mixed arrays and objects count together.
        assert!(check_nesting(br#"[{"a":[{"b":1}]}]"#, 3).is_err());
        assert_eq!(check_nesting(br#"[{"a":[{"b":1}]}]"#, 4), Ok(()));
    }

    #[test]
    fn a_nesting_check_knows_the_deepest_level() {
        for (text, deepest) in [("1", 0), ("[]", 1), ("[[],[],{}]", 2), (r#"{"a":[[1]],"b":[]}"#, 3)] {
            let mut check = NestingCheck::new(9);
            check.feed(text.as_bytes()).unwrap();
            assert_eq!(check.deepest(), deepest, "{text}");
        }
    }

    #[test]
    fn check_nesting_ignores_brackets_inside_strings() {
        let deep_text = format!("{{\"p\":\"{}\"}}", "{[".repeat(10_000));
        assert_eq!(check_nesting(deep_text.as_bytes(), 1), Ok(()));
        // An escaped quote does not end the string, and an escaped backslash does not escape
        // the closing quote after it.
        assert_eq!(check_nesting(br#"{"p":"\"{{{{"}"#, 1), Ok(()));
        assert!(check_nesting(br#"{"p":"\\"}"#, 1).is_ok());
        assert!(check_nesting(br#"{"p":"\\",  "q":{}}"#, 1).is_err());
    }

    #[test]
    fn nesting_check_gives_the_same_answer_however_the_input_is_split() {
        let inputs = [
            nested_objects(4),
            nested_objects(5),
            r#"{"p":"\\\"{{{{{","q":[[1]]}"#.to_string(),
            r#"{"p":"\\","q":[[[1]]]}"#.to_string(),
        ];
        for input in &inputs {
            let whole = check_nesting(input.as_bytes(), 4);
            for split in 0..=input.len() {
                let (head, tail) = input.as_bytes().split_at(split);
                let mut check = NestingCheck::new(4);
                let pieces = check.feed(head).and_then(|()| check.feed(tail));
                assert_eq!(pieces, whole, "{input} split at {split}");
            }
        }
        assert!(check_nesting(inputs[1].as_bytes(), 4).is_err());
        assert!(check_nesting(inputs[3].as_bytes(), 3).is_err());
        assert_eq!(check_nesting(inputs[2].as_bytes(), 3), Ok(()));
    }

    #[test]
    fn check_nesting_handles_huge_depth_without_recursing() {
        // Far past any stack: the check itself must stay iterative.
        let deep = "[".repeat(10_000_000);
        assert!(check_nesting(deep.as_bytes(), MAX_UNTRUSTED_NESTING).is_err());
        let closed = format!("{}{}", "[".repeat(1_000_000), "]".repeat(1_000_000));
        assert_eq!(check_nesting(closed.as_bytes(), 1_000_000), Ok(()));
        // Stray closers never underflow into a negative depth that would hide later opens.
        let stray = format!("{}{}", "]".repeat(10), "[".repeat(3));
        assert!(check_nesting(stray.as_bytes(), 2).is_err());
    }

    #[test]
    fn null_and_object_predicates() {
        // Expected columns: null, scalar, list object, value object.
        for (input, expected) in [
            ("null", [true, false, false, false]),
            ("42", [false, true, false, false]),
            ("true", [false, true, false, false]),
            ("false", [false, true, false, false]),
            (r#""null""#, [false, true, false, false]),
            ("[]", [false, false, false, false]),
            ("{}", [false, false, false, false]),
            (r#"{"@list":[]}"#, [false, false, true, false]),
            (r#"{"@value":null}"#, [false, false, false, true]),
            (r#"{"@value":1,"extra":2}"#, [false, false, false, true]),
            (r#"{"@list":null,"extra":2}"#, [false, false, true, false]),
            (r#"{"value":1,"list":[]}"#, [false, false, false, false]),
            (r#"{"@list":[],"@value":1}"#, [false, false, true, true]),
        ] {
            let value = Json::parse(input).unwrap();
            assert_eq!(value == Json::null(), expected[0], "{input}");
            let actual = [
                value.is_null(),
                value.is_scalar(),
                value.is_list_object(),
                value.is_value_object(),
            ];
            assert_eq!(actual, expected, "{input}");
        }
    }

    #[test]
    fn same_value_ignores_only_the_order_of_members() {
        let values = [
            r#"{"a":1,"b":[1,{"c":2,"d":3}]}"#,
            r#"{"a":1,"b":[1,{"c":2,"d":4}]}"#,
            r#"{"a":1,"b":[1,{"c":2,"e":3}]}"#,
            r#"{"a":1,"b":[{"c":2,"d":3},1]}"#,
            r#"{"a":1,"b":[1]}"#,
            r#"{"a":1,"b":[]}"#,
            r#"{"a":1}"#,
            "{}",
            "[]",
            "[1,2]",
            "[2,1]",
            "1",
            r#""1""#,
        ]
        .map(|text| Json::parse(text).unwrap());
        for (i, a) in values.iter().enumerate() {
            for (j, b) in values.iter().enumerate() {
                assert_eq!(a.same_value(b), i == j, "{a:?} and {b:?}");
            }
        }
        let reordered = Json::parse(r#"{"b":[1,{"d":3,"c":2}],"a":1}"#).unwrap();
        assert!(reordered.same_value(&values[0]) && values[0].same_value(&reordered));
        assert!(!reordered.same_value(&values[1]));
    }

    #[test]
    fn sizes_count_what_a_value_holds() {
        // Four values, a key of two bytes, and scalars of one and three.
        let value = Json::parse(r#"{"ab":[1,"xyz"]}"#).unwrap();
        assert_eq!(value.size(), 4 + 2 + 1 + 3);
        for (text, nesting) in
            [("1", 0), (r#""[[""#, 0), ("[]", 1), ("{}", 1), (r#"[[],{"a":[1],"b":2},3]"#, 3)]
        {
            assert_eq!(Json::parse(text).unwrap().nesting(), nesting, "{text}");
        }
        // Many tiny values cost more memory than text, and each of them the same.
        let zeros = |n: usize| Json::Arr(vec![Json::Raw("0".into()); n]);
        let held = |n| zeros(n).held();
        assert_eq!(held(1000) - held(0), 1000 * Json::Raw("0".into()).held());
        assert!(held(1) - held(0) > std::mem::size_of::<Json>());
        assert_eq!(zeros(1000).copy_size(), held(1000) / 8);
        // A member holds its key, a string of the same size as a value's text, besides the value.
        let key = std::mem::size_of::<String>() + Json::Str("abc".into()).held() - std::mem::size_of::<Json>();
        let object = Json::Obj(vec![("abc".into(), Json::Raw("0".into())); 1000]);
        assert_eq!(object.held() - Json::obj().held(), 1000 * (key + Json::Raw("0".into()).held()));
        let text = Json::Str("x".repeat(1000));
        assert_eq!(text.copy_size(), text.size());
        assert_eq!(text.held() - Json::Str(String::new()).held(), 1000);
    }

    #[test]
    fn default_is_empty_object() {
        assert_eq!(Json::default(), Json::Obj(Vec::new()));
        assert!(Json::default().is_obj());
    }

    #[test]
    fn obj_constructs_empty_object() {
        let o = Json::obj();
        assert_eq!(o, Json::Obj(Vec::new()));
        assert!(o.is_obj());
    }

    #[test]
    fn set_inserts_and_preserves_position_then_overwrites() {
        let mut o = Json::obj();
        o.set("a", Json::Str("1".into()));
        o.set("b", Json::Str("2".into()));
        o.set("a", Json::Str("3".into())); // overwrite keeps first position
        assert_eq!(
            o,
            Json::Obj(vec![
                ("a".into(), Json::Str("3".into())),
                ("b".into(), Json::Str("2".into())),
            ])
        );
        // set() on a non-object is a no-op.
        let mut arr = Json::Arr(vec![]);
        arr.set("x", Json::Raw("true".into()));
        assert_eq!(arr, Json::Arr(vec![]));
    }

    #[test]
    fn get_borrows_member_or_none() {
        let mut o = Json::obj();
        o.set("k", Json::Raw("42".into()));
        assert_eq!(o.get("k"), Some(&Json::Raw("42".into())));
        assert_eq!(o.get("missing"), None);
        // get() on a non-object is None.
        assert_eq!(Json::Str("x".into()).get("k"), None);
    }

    #[test]
    fn get_mut_and_items_give_the_values_themselves() {
        let mut value = Json::parse(r#"{"a":1,"b":[2,3]}"#).unwrap();
        *value.get_mut("b").unwrap() = Json::Raw("4".into());
        assert_eq!(value, Json::parse(r#"{"a":1,"b":4}"#).unwrap());
        assert_eq!(value.get_mut("c"), None);
        assert_eq!(Json::Arr(vec![value.clone()]).get_mut("a"), None);
        assert_eq!(value.items(), [value.clone()]);
        assert_eq!(Json::Arr(vec![value.clone(), Json::null()]).items(), [value, Json::null()]);
    }

    /// The context and the items of `text`, read one by one.
    fn read_items(text: &str) -> Result<(Option<Json>, Vec<Json>), &'static str> {
        let mut array = ArrayItems::new(text).ok_or("another form")?;
        let mut items = Vec::new();
        while let Some(item) = array.next().map_err(|_| "not JSON")? {
            items.push(item);
        }
        Ok((array.context, items))
    }

    #[test]
    fn array_items_are_those_of_the_whole_document() {
        for text in [
            "[]",
            " [ ] ",
            "[1]",
            "\n[ 1 ,\t{\"a\":[2]},\"]\" ]\r\n",
            r#"{"@context":{"a":"]}"},"@graph":[1,[2]]}"#,
            r#" { "@context" : "\\\"," , "@graph" : [ ] } "#,
            r#"{"@context":[{"a":1},null],"@graph":[{"b":"\\"},"\"]"]}"#,
            r#"{"@context":true ,"@graph":[true ,false]}"#,
            r#"{"@context":-12.5e3,"@graph":[1]}"#,
        ] {
            let whole = Json::parse(text).unwrap();
            let context = whole.get("@context").cloned();
            let expected = whole.get("@graph").unwrap_or(&whole).items().to_vec();
            assert_eq!(read_items(text), Ok((context, expected)), "{text}");
        }
        for text in [
            "",
            "1",
            "{}",
            r#"{"@context":1}"#,
            r#"{"@graph":[]}"#,
            r#"{"@graph":[],"@context":1}"#,
            r#"{"@context":1,"@graph":{}}"#,
            r#"{"@context":1,"@graph":"["}"#,
            r#"{"@context":1,"@graph":[],"a":1}"#,
            r#"{"@context":1,"@graph":[]} 1"#,
            r#"{"@context":1,"@graph":[]"#,
            // Not JSON, for the parser of whole documents to report.
            r#"{"@context":,"@graph":[]}"#,
            r#"{"@context":1 2,"@graph":[]}"#,
            r#"{"@context":tru,"@graph":[]}"#,
            r#"{"@context":[1},"@graph":[]}"#,
            r#"{"@context"1,"@graph":[]}"#,
            r#"{"@context":1 "@graph":[]}"#,
            r#"{"@context":"\"#,
        ] {
            assert_eq!(read_items(text), Err("another form"), "{text}");
        }
        for text in
            ["[", "[1", "[1,", "[1,]", "[,1]", "[1 2]", "[1}", "[1]]", "[1]}", "[] 1", r#"{"@context":1,"@graph":[1,]}"#]
        {
            assert_eq!(read_items(text), Err("not JSON"), "{text}");
            assert!(Json::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn array_items_may_nest_as_deeply_as_in_the_whole_document() {
        for (before, after) in [("", ""), (r#"{"@context":null,"@graph":"#, "}")] {
            for depth in MAX_DEPTH - 3..=MAX_DEPTH + 1 {
                let text = format!("{before}{}{}{after}", "[".repeat(depth), "]".repeat(depth));
                let read = read_items(&text);
                assert_ne!(read, Err("another form"));
                assert_eq!(read.is_ok(), Json::parse(&text).is_ok(), "{depth} in {before}");
            }
        }
    }

    #[test]
    fn as_str_only_for_strings() {
        assert_eq!(Json::Str("hi".into()).as_str(), Some("hi"));
        assert_eq!(Json::Raw("1".into()).as_str(), None);
        assert_eq!(Json::obj().as_str(), None);
    }

    #[test]
    fn is_obj_discriminates() {
        assert!(Json::obj().is_obj());
        assert!(!Json::Arr(vec![]).is_obj());
        assert!(!Json::Str("x".into()).is_obj());
    }

    #[test]
    fn write_emits_canonical_minified_json_with_escaping() {
        let mut o = Json::obj();
        o.set("s", Json::Str("a\"b\\c\n\t".into()));
        o.set("n", Json::Raw("3.5".into()));
        o.set(
            "a",
            Json::Arr(vec![Json::Raw("true".into()), Json::Str("x".into())]),
        );
        let mut out = String::new();
        o.write(&mut out);
        assert_eq!(out, "{\"s\":\"a\\\"b\\\\c\\n\\t\",\"n\":3.5,\"a\":[true,\"x\"]}");
    }

    #[test]
    fn write_escapes_c0_controls_as_lower_hex() {
        let mut out = String::new();
        Json::Str("\u{01}\u{1f}".into()).write(&mut out);
        // A quote, the two C0 controls as `\u00XX` lower-hex, then a quote.
        assert_eq!(out, "\"\\u0001\\u001f\"");
    }

    #[test]
    fn write_uses_the_short_escapes_in_keys_and_values() {
        let s = "\u{8}\t\n\u{b}\u{c}\r\"\\/\u{7f}é";
        let mut o = Json::obj();
        o.set(s, Json::Str(s.into()));
        let mut out = String::new();
        o.write(&mut out);
        let literal = "\"\\b\\t\\n\\u000b\\f\\r\\\"\\\\/\u{7f}é\"";
        assert_eq!(out, format!("{{{literal}:{literal}}}"));
    }

    #[test]
    fn parse_scalars_are_preserved_as_raw_tokens() {
        assert_eq!(Json::parse("true").unwrap(), Json::Raw("true".into()));
        assert_eq!(Json::parse("false").unwrap(), Json::Raw("false".into()));
        assert_eq!(Json::parse("null").unwrap(), Json::Raw("null".into()));
        assert_eq!(Json::parse("  42 ").unwrap(), Json::Raw("42".into()));
        assert_eq!(Json::parse("-3.5e10").unwrap(), Json::Raw("-3.5e10".into()));
        assert_eq!(Json::parse(r#""hi""#).unwrap(), Json::Str("hi".into()));
    }

    #[test]
    fn a_wide_object_keeps_its_order_and_its_last_duplicates() {
        let member = |i: usize, v: usize| format!(r#""k{i}":{v}"#);
        let mut text: Vec<_> = (0..100).map(|i| member(i, i)).collect();
        // One duplicate from before the object was indexed, and one from after.
        text.extend([member(3, 1000), member(70, 2000), member(100, 100)]);
        let Json::Obj(members) = Json::parse(&format!("{{{}}}", text.join(","))).unwrap() else {
            panic!("not an object")
        };
        let expected: Vec<_> = (0..=100)
            .map(|i| {
                let v = match i {
                    3 => 1000,
                    70 => 2000,
                    _ => i,
                };
                (format!("k{i}"), Json::Raw(v.to_string()))
            })
            .collect();
        assert_eq!(members, expected);
    }

    #[test]
    fn parse_object_preserves_order_and_last_duplicate_wins() {
        let v = Json::parse(r#"{"b": 1, "a": "x", "b": 2}"#).unwrap();
        assert_eq!(
            v,
            Json::Obj(vec![
                ("b".into(), Json::Raw("2".into())),
                ("a".into(), Json::Str("x".into())),
            ])
        );
    }

    #[test]
    fn parse_nested_arrays_and_objects() {
        let v = Json::parse(r#"{"@context": {"n": "x"}, "list": [1, "two", true, null]}"#).unwrap();
        let ctx = v.get("@context").unwrap();
        assert_eq!(ctx.get("n"), Some(&Json::Str("x".into())));
        let list = v.get("list").unwrap();
        assert_eq!(
            list,
            &Json::Arr(vec![
                Json::Raw("1".into()),
                Json::Str("two".into()),
                Json::Raw("true".into()),
                Json::Raw("null".into()),
            ])
        );
        assert_eq!(Json::parse("[]").unwrap(), Json::Arr(vec![]));
        assert_eq!(Json::parse("{}").unwrap(), Json::obj());
    }

    #[test]
    fn parse_decodes_string_escapes_including_unicode_and_surrogates() {
        // Two-char escapes: quote, backslash, newline, tab, and `\/`.
        let input = "\"a\\\"b\\\\c\\n\\t\\/A\"";
        assert_eq!(Json::parse(input).unwrap(), Json::Str("a\"b\\c\n\t/A".into()));
        // A BMP `\u` escape (U+00E9 "é").
        assert_eq!(Json::parse("\"\\u00e9\"").unwrap(), Json::Str("é".into()));
        // A surrogate-pair escape `😀` encoding U+1F600 ("😀").
        assert_eq!(
            Json::parse("\"\\uD83D\\uDE00\"").unwrap(),
            Json::Str("\u{1F600}".into())
        );
        assert_eq!(Json::parse(r#"" \b\f\r""#).unwrap(), Json::Str(" \u{8}\u{c}\r".into()));
        // An escape that the text cuts off.
        for text in [r#""\"#, r#""\u"#, r#""\u00"#, r#""\u00e9"#, r#""\ud83d\u"#] {
            assert!(Json::parse(text).is_err(), "{text}");
        }
        // A lone (unpaired) high surrogate is rejected.
        assert!(Json::parse("\"\\uD83D\"").is_err());
    }

    /// (sq-hmd7l.42) The run-copying string fast path: plain runs (including
    /// multi-byte UTF-8) interleaved with escapes and terminators must decode exactly as
    /// the old per-character path did, and invalid UTF-8 must still be reported at the
    /// first invalid byte.
    #[test]
    fn parse_string_run_fast_path_preserves_semantics() {
        // A long plain ASCII run (exercises the run copy, not the per-char path).
        let long = "x".repeat(2048);
        assert_eq!(
            Json::parse(&format!("\"{long}\"")).unwrap(),
            Json::Str(long.clone())
        );
        // Multi-byte UTF-8 inside a run, runs split by escapes on both sides.
        assert_eq!(
            Json::parse("\"héllo wörld\\n后半 run🚀\"").unwrap(),
            Json::Str("héllo wörld\n后半 run🚀".into())
        );
        // A run terminated by a control character still errors (the run must stop there),
        // and the error position points at the offending byte just past the run — the
        // run loop must not swallow or misattribute the terminator. (`Json::parse` takes
        // `&str`, and the run loop only breaks at ASCII bytes — never mid-UTF-8-sequence
        // — so the defensive invalid-UTF-8 arm is unreachable from the public API.)
        let e = Json::parse("\"abcd\u{01}\"").unwrap_err();
        assert_eq!(e.position, 5, "error must point at the offending byte after the run");
        // An unterminated long run still reports "unterminated string", not a panic/hang.
        assert!(Json::parse(&format!("\"{long}")).is_err());
    }

    #[test]
    fn parse_rejects_malformed_input() {
        assert!(Json::parse("{").is_err());
        assert!(Json::parse("[1,]").is_err());
        assert!(Json::parse(r#"{"k": }"#).is_err());
        assert!(Json::parse("nul").is_err());
        assert!(Json::parse("1 2").is_err()); // trailing characters
        assert!(Json::parse(r#""unterminated"#).is_err());
        let err = Json::parse("@").unwrap_err();
        assert!(err.to_string().contains("byte 0"));
    }

    #[test]
    fn parse_rejects_unescaped_control_char_in_string() {
        // RFC 8259 forbids raw control chars (U+0000..=U+001F) inside a string.
        assert!(Json::parse("\"a\u{01}b\"").is_err());
        assert!(Json::parse("\"tab\there\"").is_err()); // literal TAB
        assert!(Json::parse("\"nl\nhere\"").is_err()); // literal newline
        // The escaped forms remain accepted.
        assert_eq!(Json::parse("\"\\t\"").unwrap(), Json::Str("\t".into()));
    }

    #[test]
    fn parse_wants_four_hex_digits_in_a_unicode_escape() {
        assert_eq!(Json::parse(r#""\u00e9""#).unwrap(), Json::Str("é".into()));
        for text in [r#""\u+0e9""#, r#""\u-0e9""#, r#""\u0e9""#, r#""\ud83d\u+E00""#, r#""\u 0e9""#] {
            assert!(Json::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn parse_rejects_malformed_numbers() {
        // Leading zeros are forbidden (int = "0" / digit1-9 *DIGIT).
        assert!(Json::parse("01").is_err());
        assert!(Json::parse("-01").is_err());
        assert!(Json::parse("00").is_err());
        // A fraction requires at least one digit.
        assert!(Json::parse("1.").is_err());
        assert!(Json::parse("1.e5").is_err());
        // An exponent requires at least one digit.
        assert!(Json::parse("1e").is_err());
        assert!(Json::parse("1e+").is_err());
        assert!(Json::parse("1E-").is_err());
        // A lone sign / no integer part is invalid.
        assert!(Json::parse("-").is_err());
        assert!(Json::parse(".5").is_err());
        // Well-formed forms still parse (including a bare "0").
        assert_eq!(Json::parse("0").unwrap(), Json::Raw("0".into()));
        assert_eq!(Json::parse("-0.5e-2").unwrap(), Json::Raw("-0.5e-2".into()));
        assert_eq!(Json::parse("10").unwrap(), Json::Raw("10".into()));
    }
}
