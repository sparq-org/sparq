//! JSON logical sources: a JSONPath iterator picks the records of a file, and JSONPath
//! references read the values of one record.
//!
//! The file is read as a stream. The steps of the iterator that select one name, one index
//! from the front, or everything are followed while reading, and only the value they lead to is
//! kept in memory. `$.people[*]` therefore holds one person at a time. From the first other
//! step on (`..name`, `[-1]`, a slice, a list of selectors), the value reached so far is kept
//! as a whole.
//!
//! Supported are the selectors of [RFC 9535](https://www.rfc-editor.org/rfc/rfc9535) except
//! filters (`?…`), which are an error.

use super::{Record, RowIter, Value, XSD_BOOLEAN, XSD_DOUBLE, XSD_INTEGER};
use json_event_parser::{JsonEvent, ReaderJsonParser};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};

/// Deepest nesting inside one record. The walks over a record are recursive.
const MAX_DEPTH: usize = 256;
/// Most values that one reference may give for one record.
pub(super) const MAX_VALUES: usize = 1_000_000;

// ---------------------------------------------------------------------------------------------
// JSONPath
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Selector {
    Name(String),
    Index(i64),
    Wildcard,
    Slice {
        start: Option<i64>,
        end: Option<i64>,
        step: i64,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct Segment {
    /// `..`: applies to the value and to everything inside it.
    descendant: bool,
    selectors: Vec<Selector>,
}

impl Segment {
    /// The only selector, if a reader can follow it without seeing the rest of the value.
    fn streamable(&self) -> Option<&Selector> {
        match (self.descendant, self.selectors.as_slice()) {
            (false, [s @ (Selector::Name(_) | Selector::Wildcard)]) => Some(s),
            (false, [s @ Selector::Index(i)]) if *i >= 0 => Some(s),
            _ => None,
        }
    }
}

/// A parsed JSONPath expression, with its text for messages.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct JsonPath {
    text: String,
    segments: Vec<Segment>,
}

/// May `c` stand in a name after a dot? RFC 9535 allows letters, digits, `_` and everything
/// outside ASCII. `-`, `@`, `:` and `$` are common in keys and can't be anything else here.
fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '@' | ':' | '$') || !c.is_ascii()
}

struct PathParser<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> PathParser<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn eat(&mut self, token: &str) -> bool {
        let hit = self.rest().starts_with(token);
        if hit {
            self.pos += token.len();
        }
        hit
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
    }

    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!(
            "invalid JSONPath {:?}: {what} at position {}",
            self.text,
            self.pos + 1
        ))
    }

    /// A name after a dot, or at the start of a reference that has no `$`.
    fn name(&mut self) -> Result<Selector, String> {
        let rest = self.rest();
        let end = rest.find(|c| !is_name_char(c)).unwrap_or(rest.len());
        if end == 0 {
            return self.err("expected a name (other keys go in brackets, as in $['first name'])");
        }
        self.pos += end;
        Ok(Selector::Name(rest[..end].to_owned()))
    }

    /// What follows a dot: `*`, a bracket (`$.[*]`, common in older mappings) or a name.
    fn after_dot(&mut self, descendant: bool) -> Result<Segment, String> {
        if self.peek() == Some('[') {
            return self.bracket(descendant);
        }
        let selector = if self.eat("*") {
            Selector::Wildcard
        } else {
            self.name()?
        };
        Ok(Segment {
            descendant,
            selectors: vec![selector],
        })
    }

    fn bracket(&mut self, descendant: bool) -> Result<Segment, String> {
        self.pos += 1;
        let mut selectors = Vec::new();
        loop {
            self.skip_space();
            selectors.push(self.selector()?);
            self.skip_space();
            if self.eat("]") {
                return Ok(Segment {
                    descendant,
                    selectors,
                });
            }
            if !self.eat(",") {
                return self.err("expected ',' or ']'");
            }
        }
    }

    fn selector(&mut self) -> Result<Selector, String> {
        match self.peek() {
            Some('*') => {
                self.pos += 1;
                Ok(Selector::Wildcard)
            }
            Some(quote @ ('\'' | '"')) => self.quoted(quote),
            Some('?' | '(') => self.err("filters are not supported"),
            _ => {
                let start = self.integer()?;
                self.skip_space();
                if !self.eat(":") {
                    return match start {
                        Some(i) => Ok(Selector::Index(i)),
                        None => self.err("expected a quoted name, a number or '*'"),
                    };
                }
                self.skip_space();
                let end = self.integer()?;
                self.skip_space();
                let step = if self.eat(":") {
                    self.skip_space();
                    self.integer()?.unwrap_or(1)
                } else {
                    1
                };
                Ok(Selector::Slice { start, end, step })
            }
        }
    }

    fn integer(&mut self) -> Result<Option<i64>, String> {
        let rest = self.rest();
        let sign = usize::from(rest.starts_with('-'));
        let digits = rest[sign..].bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return if sign == 1 {
                self.err("expected a number after '-'")
            } else {
                Ok(None)
            };
        }
        let text = &rest[..sign + digits];
        // RFC 9535: no leading zeros, no "-0", and at most what a double holds exactly.
        let exact = |i: &i64| i.unsigned_abs() < 1 << 53 && i.to_string() == text;
        match text.parse::<i64>().ok().filter(exact) {
            Some(i) => {
                self.pos += text.len();
                Ok(Some(i))
            }
            None => self.err("invalid number"),
        }
    }

    fn quoted(&mut self, quote: char) -> Result<Selector, String> {
        self.pos += 1;
        let mut name = String::new();
        loop {
            let Some(c) = self.peek() else {
                return self.err("the quoted name does not end");
            };
            self.pos += c.len_utf8();
            if c == quote {
                return Ok(Selector::Name(name));
            }
            if c != '\\' {
                name.push(c);
                continue;
            }
            let Some(e) = self.peek() else {
                return self.err("the quoted name does not end");
            };
            self.pos += e.len_utf8();
            name.push(match e {
                'b' => '\u{8}',
                'f' => '\u{c}',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                '/' | '\\' => e,
                _ if e == quote => e,
                'u' => {
                    let high = self.hex4()?;
                    let units = if (0xD800..0xDC00).contains(&high) && self.eat("\\u") {
                        vec![high, self.hex4()?]
                    } else {
                        vec![high]
                    };
                    match char::decode_utf16(units)
                        .collect::<Result<Vec<_>, _>>()
                        .as_deref()
                    {
                        Ok([c]) => *c,
                        _ => return self.err("invalid \\u escape"),
                    }
                }
                _ => return self.err("invalid escape in a quoted name"),
            });
        }
    }

    fn hex4(&mut self) -> Result<u16, String> {
        match self
            .rest()
            .get(..4)
            .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            Some(h) => {
                self.pos += 4;
                u16::from_str_radix(h, 16).map_err(|e| e.to_string())
            }
            None => self.err("invalid \\u escape"),
        }
    }
}

impl JsonPath {
    /// Parses an expression. Without a leading `$` it starts at the record: `name` is `$.name`,
    /// as mappings for the first version of RML write it.
    pub(super) fn parse(text: &str) -> Result<JsonPath, String> {
        let mut p = PathParser { text, pos: 0 };
        let mut segments = Vec::new();
        // `$` alone, or before a step, is the root. In `$ref` it belongs to the name.
        let rooted = text == "$" || text.starts_with("$.") || text.starts_with("$[");
        if rooted {
            p.pos = 1;
        } else if p.peek() != Some('[') {
            segments.push(p.after_dot(false)?);
        }
        while p.pos < text.len() {
            segments.push(if p.eat("..") {
                p.after_dot(true)?
            } else if p.eat(".") {
                p.after_dot(false)?
            } else if p.peek() == Some('[') {
                p.bracket(false)?
            } else {
                return p.err("expected '.' or '['");
            });
        }
        Ok(JsonPath {
            text: text.to_owned(),
            segments,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------------------------

/// A JSON value. Numbers keep their text, and members their order.
#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// The member `name`. Which of two equal keys counts is not defined, so that is an error.
    fn member(&self, name: &str) -> Result<Option<&Json>, String> {
        let Json::Object(members) = self else {
            return Ok(None);
        };
        let mut hits = members.iter().filter(|(k, _)| k == name).map(|(_, v)| v);
        let first = hits.next();
        match hits.next() {
            None => Ok(first),
            Some(_) => Err(format!("the key {name:?} occurs twice in one JSON object")),
        }
    }
}

/// Adds what `selector` picks from `value` to `out`.
fn select<'a>(value: &'a Json, selector: &Selector, out: &mut Vec<&'a Json>) -> Result<(), String> {
    match (selector, value) {
        (Selector::Name(name), _) => out.extend(value.member(name)?),
        (Selector::Wildcard, Json::Array(items)) => out.extend(items),
        (Selector::Wildcard, Json::Object(members)) => out.extend(members.iter().map(|(_, v)| v)),
        (Selector::Index(i), Json::Array(items)) => {
            let at = if *i < 0 { *i + items.len() as i64 } else { *i };
            out.extend(usize::try_from(at).ok().and_then(|at| items.get(at)));
        }
        (Selector::Slice { start, end, step }, Json::Array(items)) => {
            let len = items.len() as i64;
            let from_front = |i: i64| if i < 0 { i + len } else { i };
            if *step > 0 {
                let mut i = start.map_or(0, from_front).clamp(0, len);
                let end = end.map_or(len, from_front).clamp(0, len);
                while i < end {
                    out.push(&items[i as usize]);
                    i += step;
                }
            } else if *step < 0 {
                let mut i = start.map_or(len - 1, from_front).clamp(-1, len - 1);
                let end = end.map_or(-1, from_front).clamp(-1, len - 1);
                while i > end {
                    out.push(&items[i as usize]);
                    i += step;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Applies one segment to `value`: to `value` alone, or for `..` to everything inside it too.
fn apply<'a>(value: &'a Json, segment: &Segment, out: &mut Vec<&'a Json>) -> Result<(), String> {
    for s in &segment.selectors {
        select(value, s, out)?;
    }
    if segment.descendant {
        match value {
            Json::Array(items) => items.iter().try_for_each(|v| apply(v, segment, out))?,
            Json::Object(members) => members
                .iter()
                .try_for_each(|(_, v)| apply(v, segment, out))?,
            _ => {}
        }
    }
    Ok(())
}

/// The nodes that `segments` select, starting at `root`.
fn evaluate<'a>(root: &'a Json, segments: &[Segment]) -> Result<Vec<&'a Json>, String> {
    let mut nodes = vec![root];
    for segment in segments {
        let mut next = Vec::new();
        for node in nodes {
            apply(node, segment, &mut next)?;
        }
        nodes = next;
    }
    Ok(nodes)
}

/// The values that a reference gives for one record. `null` and a missing key give none.
fn values(record: &Json, reference: &JsonPath) -> Result<Vec<Value>, String> {
    let nodes = evaluate(record, &reference.segments)?;
    if nodes.len() > MAX_VALUES {
        return Err(format!(
            "reference {:?} gives more than {MAX_VALUES} values",
            reference.text
        ));
    }
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        out.push(match node {
            Json::Null => continue,
            Json::Bool(b) => Value::typed(b.to_string(), XSD_BOOLEAN),
            Json::Number(n) => number(n)?,
            Json::String(s) => Value::plain(s.clone()),
            Json::Array(_) => {
                return Err(format!(
                    "reference {0:?} gives an array, not a value; {0}[*] reads its items",
                    reference.text
                ))
            }
            Json::Object(_) => {
                return Err(format!(
                    "reference {:?} gives an object, not a value",
                    reference.text
                ))
            }
        });
    }
    Ok(out)
}

/// A number as RDF: an integer without fraction and exponent is an `xsd:integer`, everything
/// else an `xsd:double`. The text of the file stays the value for templates and other datatypes.
fn number(text: &str) -> Result<Value, String> {
    if !text.contains(['.', 'e', 'E']) {
        let text = if text == "-0" { "0" } else { text };
        return Ok(Value::typed(text.to_owned(), XSD_INTEGER));
    }
    match text.parse::<f64>() {
        Ok(f) if f.is_finite() => Ok(Value {
            text: text.to_owned(),
            typed: Some((XSD_DOUBLE, canonical_double(f))),
        }),
        _ => Err(format!("the number {text} is too large for xsd:double")),
    }
}

/// The canonical lexical form of an `xsd:double`: one digit before the point, one or more after.
pub(super) fn canonical_double(f: f64) -> String {
    let s = format!("{f:E}");
    match s.split_once('E') {
        Some((mantissa, exponent)) if !mantissa.contains('.') => format!("{mantissa}.0E{exponent}"),
        _ => s,
    }
}

// ---------------------------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------------------------

/// An open array or object on the path to the records.
enum Open {
    Array { next: i64 },
    Object { found: bool },
}

/// The values of one JSON document that the streamable steps of the iterator lead to.
struct Walk<R: Read> {
    parser: ReaderJsonParser<R>,
    steps: Vec<Selector>,
    open: Vec<Open>,
    started: bool,
}

/// An event that starts a value, without its borrow of the parser.
enum Start {
    Array,
    Object,
    Scalar(Json),
}

impl<R: Read> Walk<R> {
    fn new(reader: R, steps: Vec<Selector>) -> Self {
        Walk {
            parser: ReaderJsonParser::new(reader),
            steps,
            open: Vec::new(),
            started: false,
        }
    }

    /// `Ok(None)`: the array or object ends, or the document does.
    fn start(&mut self) -> Result<Option<Start>, String> {
        Ok(Some(
            match self.parser.parse_next().map_err(|e| e.to_string())? {
                JsonEvent::StartArray => Start::Array,
                JsonEvent::StartObject => Start::Object,
                JsonEvent::Null => Start::Scalar(Json::Null),
                JsonEvent::Boolean(b) => Start::Scalar(Json::Bool(b)),
                JsonEvent::Number(n) => Start::Scalar(Json::Number(n.into_owned())),
                JsonEvent::String(s) => Start::Scalar(Json::String(s.into_owned())),
                JsonEvent::EndArray | JsonEvent::EndObject | JsonEvent::Eof => return Ok(None),
                JsonEvent::ObjectKey(k) => return Err(format!("unexpected key {k:?} in JSON")),
            },
        ))
    }

    fn key(&mut self) -> Result<Option<String>, String> {
        match self.parser.parse_next().map_err(|e| e.to_string())? {
            JsonEvent::ObjectKey(k) => Ok(Some(k.into_owned())),
            _ => Ok(None),
        }
    }

    fn value(&mut self) -> Result<Start, String> {
        self.start()?
            .ok_or_else(|| "unexpected end of JSON input".to_owned())
    }

    /// Reads the rest of a value into memory.
    fn read(&mut self, start: Start, depth: usize) -> Result<Json, String> {
        if depth > MAX_DEPTH {
            return Err(format!(
                "a record is nested more than {MAX_DEPTH} levels deep"
            ));
        }
        Ok(match start {
            Start::Scalar(v) => v,
            Start::Array => {
                let mut items = Vec::new();
                while let Some(s) = self.start()? {
                    items.push(self.read(s, depth + 1)?);
                }
                Json::Array(items)
            }
            Start::Object => {
                let mut members = Vec::new();
                while let Some(k) = self.key()? {
                    let s = self.value()?;
                    members.push((k, self.read(s, depth + 1)?));
                }
                Json::Object(members)
            }
        })
    }

    /// Reads past the rest of a value, however deep it is.
    fn skip(&mut self, start: &Start) -> Result<(), String> {
        let mut depth = usize::from(!matches!(start, Start::Scalar(_)));
        while depth > 0 {
            match self.parser.parse_next().map_err(|e| e.to_string())? {
                JsonEvent::StartArray | JsonEvent::StartObject => depth += 1,
                JsonEvent::EndArray | JsonEvent::EndObject => depth -= 1,
                JsonEvent::Eof => return Err("unexpected end of JSON input".to_owned()),
                _ => {}
            }
        }
        Ok(())
    }

    /// The next value that the steps lead to.
    fn next_value(&mut self) -> Result<Option<Json>, String> {
        loop {
            let depth = self.open.len();
            let (start, matches) = match self.open.last_mut() {
                None if self.started => {
                    // Everything after the document has to be white space.
                    self.start()?;
                    return Ok(None);
                }
                None => {
                    self.started = true;
                    (self.value()?, true)
                }
                Some(Open::Array { next }) => {
                    let i = *next;
                    *next += 1;
                    let hit = match &self.steps[depth - 1] {
                        Selector::Index(at) => *at == i,
                        step => *step == Selector::Wildcard,
                    };
                    match self.start()? {
                        Some(s) => (s, hit),
                        None => {
                            self.open.pop();
                            continue;
                        }
                    }
                }
                Some(Open::Object { .. }) => {
                    let Some(key) = self.key()? else {
                        self.open.pop();
                        continue;
                    };
                    let hit = match &self.steps[depth - 1] {
                        Selector::Name(name) => *name == key,
                        step => *step == Selector::Wildcard,
                    };
                    if let (true, Selector::Name(_), Some(Open::Object { found })) =
                        (hit, &self.steps[depth - 1], self.open.last_mut())
                    {
                        if std::mem::replace(found, true) {
                            return Err(format!("the key {key:?} occurs twice in one JSON object"));
                        }
                    }
                    (self.value()?, hit)
                }
            };
            if matches && depth == self.steps.len() {
                return self.read(start, 0).map(Some);
            }
            match start {
                Start::Array if matches => self.open.push(Open::Array { next: 0 }),
                Start::Object if matches => self.open.push(Open::Object { found: false }),
                other => self.skip(&other)?,
            }
        }
    }
}

/// A JSON file with its iterator, collecting the references that a mapping uses.
pub(super) struct JsonSource {
    path: String,
    /// One JSON document per line (`.jsonl`, `.ndjson`).
    lines: bool,
    iterator: JsonPath,
    references: Vec<JsonPath>,
}

impl JsonSource {
    pub(super) fn new(path: &str, iterator: Option<&str>) -> Result<JsonSource, String> {
        let iterator = JsonPath::parse(iterator.unwrap_or("$"))?;
        Ok(JsonSource {
            path: path.to_owned(),
            lines: is_json_lines(path),
            iterator,
            references: Vec::new(),
        })
    }

    /// The position of a reference in the records of [`JsonSource::rows`].
    pub(super) fn resolve(&mut self, reference: &str) -> Result<usize, String> {
        let path = JsonPath::parse(reference)?;
        if let Some(i) = self.references.iter().position(|r| *r == path) {
            return Ok(i);
        }
        self.references.push(path);
        Ok(self.references.len() - 1)
    }

    pub(super) fn width(&self) -> usize {
        self.references.len()
    }

    pub(super) fn rows(self) -> Result<RowIter, String> {
        let reader =
            crate::open_reader(&self.path).map_err(|e| format!("opening {}: {e}", self.path))?;
        Ok(Box::new(self.rows_from(reader)))
    }

    fn rows_from<R: Read + Send + 'static>(self, reader: R) -> JsonRows<R> {
        let split = self
            .iterator
            .segments
            .iter()
            .take_while(|s| s.streamable().is_some())
            .count();
        let steps: Vec<Selector> = self.iterator.segments[..split]
            .iter()
            .filter_map(|s| s.streamable().cloned())
            .collect();
        let input = if self.lines {
            Input::Lines {
                reader: BufReader::new(reader),
                line: 0,
            }
        } else {
            Input::Document(Walk::new(reader, steps.clone()))
        };
        JsonRows {
            input,
            steps,
            split,
            hits: vec![false; self.references.len()],
            source: self,
            ready: VecDeque::new(),
            records: 0,
            done: false,
        }
    }
}

/// Does the name say one JSON document per line?
pub(super) fn is_json_lines(path: &str) -> bool {
    has_extension(path, &["jsonl", "ndjson"])
}

/// Does the name say JSON of any kind?
pub(super) fn is_json(path: &str) -> bool {
    is_json_lines(path) || has_extension(path, &["json", "geojson"])
}

fn has_extension(path: &str, extensions: &[&str]) -> bool {
    let (stem, _) = sparq_codec::split_extension(path);
    stem.rsplit_once('.')
        .is_some_and(|(_, e)| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

enum Input<R: Read> {
    Document(Walk<R>),
    Lines { reader: BufReader<R>, line: u64 },
}

struct JsonRows<R: Read> {
    input: Input<R>,
    steps: Vec<Selector>,
    /// How many segments of the iterator are in `steps`.
    split: usize,
    source: JsonSource,
    ready: VecDeque<Record>,
    records: u64,
    /// Which references have given a value so far.
    hits: Vec<bool>,
    done: bool,
}

impl<R: Read> JsonRows<R> {
    /// Turns a value that the steps lead to into records.
    fn push(&mut self, value: &Json) -> Result<(), String> {
        for node in evaluate(value, &self.source.iterator.segments[self.split..])? {
            let row = self
                .source
                .references
                .iter()
                .zip(&mut self.hits)
                .map(|(r, hit)| {
                    let v = values(node, r)?;
                    *hit |= !v.is_empty();
                    Ok(v)
                })
                .collect::<Result<Vec<_>, String>>()?;
            self.ready.push_back(Record::Values(row));
        }
        Ok(())
    }

    /// Reads on until a record is ready. `Ok(false)`: the file has ended.
    fn fill(&mut self) -> Result<bool, String> {
        while self.ready.is_empty() {
            let value = match &mut self.input {
                Input::Document(walk) => walk.next_value()?,
                Input::Lines { reader, line } => {
                    let mut text = String::new();
                    if reader.read_line(&mut text).map_err(|e| e.to_string())? == 0 {
                        return Ok(false);
                    }
                    *line += 1;
                    if text.trim().is_empty() {
                        continue;
                    }
                    let at = *line;
                    let mut walk = Walk::new(text.as_bytes(), self.steps.clone());
                    while let Some(v) = walk.next_value().map_err(|e| format!("line {at}: {e}"))? {
                        self.push(&v)?;
                    }
                    continue;
                }
            };
            match value {
                Some(v) => self.push(&v)?,
                None => return Ok(false),
            }
        }
        Ok(true)
    }

    /// What probably went wrong, although the file could be read.
    fn warnings(&self) -> Vec<String> {
        let JsonSource {
            path,
            iterator,
            references,
            ..
        } = &self.source;
        if self.records == 0 {
            return vec![format!(
                "the iterator {:?} matched nothing in {path}",
                iterator.text
            )];
        }
        let unused = references.iter().zip(&self.hits).filter(|(_, hit)| !**hit);
        unused
            .map(|(r, _)| {
                format!(
                    "the reference {:?} gave no value in any record of {path}",
                    r.text
                )
            })
            .collect()
    }
}

impl<R: Read> Iterator for JsonRows<R> {
    type Item = Result<Record, String>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.fill() {
            Ok(true) => {
                self.records += 1;
                self.ready.pop_front().map(Ok)
            }
            Ok(false) => {
                self.done = true;
                for w in self.warnings() {
                    eprintln!("warning: {w}");
                }
                None
            }
            Err(e) => {
                self.done = true;
                Some(Err(format!("{}: {e}", self.source.path)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The records of `document` that `iterator` picks, as the texts that `reference` gives.
    fn read(document: &str, iterator: &str, reference: &str) -> Result<Vec<Vec<String>>, String> {
        let mut source = JsonSource::new("t.json", Some(iterator))?;
        source.resolve(reference)?;
        let rows = source.rows_from(std::io::Cursor::new(document.as_bytes().to_vec()));
        rows.map(|row| match row? {
            Record::Values(columns) => Ok(columns[0].iter().map(|v| v.text.clone()).collect()),
            Record::Text(_) => Err("not a JSON record".to_owned()),
        })
        .collect()
    }

    /// All values that `path` gives for a whole document, by reading it as one record.
    fn all(document: &str, path: &str) -> Vec<String> {
        read(document, "$", path).unwrap().remove(0)
    }

    const STORE: &str = r#"{
        "books": [
            {"title": "A", "price": 8.95, "tags": ["x", "y"], "in print": true},
            {"title": "B", "price": 12, "tags": [], "in print": null},
            {"title": "C", "tags": ["z"]}
        ],
        "owner": {"title": "O", "a.b": "dot", "it's": "quote"}
    }"#;

    #[test]
    fn selectors() {
        for (path, expected) in [
            ("$.books[*].title", &["A", "B", "C"] as &[&str]),
            ("$['books'][0]['title']", &["A"]),
            ("$.books[-1].title", &["C"]),
            ("$.books[7].title", &[]),
            ("$.books[-7].title", &[]),
            ("$.books[0:2].title", &["A", "B"]),
            ("$.books[1:].title", &["B", "C"]),
            ("$.books[:-1].title", &["A", "B"]),
            ("$.books[::2].title", &["A", "C"]),
            ("$.books[::-1].title", &["C", "B", "A"]),
            ("$.books[2:0:-1].title", &["C", "B"]),
            ("$.books[-1:-3:-1].title", &["C", "B"]),
            ("$.books[:1:-1].title", &["C"]),
            ("$.books[9:0:-1].title", &["C", "B"]),
            ("$.books[1:-9:-1].title", &["B", "A"]),
            ("$.books[0::-1].title", &["A"]),
            ("$.books[-9::-1].title", &[]),
            ("$.books[ 0 , 1 : 2 ].title", &["A", "B"]),
            ("$.books[-9:9].title", &["A", "B", "C"]),
            ("$.books[::0].title", &[]),
            ("$.books[2,0].title", &["C", "A"]),
            (
                "$.books[*]['title','price']",
                &["A", "8.95", "B", "12", "C"],
            ),
            ("$..title", &["A", "B", "C", "O"]),
            ("$..tags[*]", &["x", "y", "z"]),
            ("$.books..tags[0]", &["x", "z"]),
            ("$.books[*].tags..*", &["x", "y", "z"]),
            ("$.owner.*", &["O", "dot", "quote"]),
            ("$.owner['a.b']", &["dot"]),
            (r"$.owner['it\'s']", &["quote"]),
            (r#"$.owner["it's"]"#, &["quote"]),
            (r"$['\u006fwner'].title", &["O"]),
            ("$.books[0]['in print']", &["true"]),
            ("$.books[1]['in print']", &[]),
            ("$.nothing.at.all", &[]),
            ("$.owner[0]", &[]),
            ("$.books.title", &[]),
            // Forms of older mappings.
            ("owner.title", &["O"]),
            ("books[0].title", &["A"]),
            ("$.books.[*].title", &["A", "B", "C"]),
            ("$.['owner'].title", &["O"]),
            ("['owner'].title", &["O"]),
        ] {
            assert_eq!(all(STORE, path), expected, "{path}");
        }
    }

    #[test]
    fn escapes_in_quoted_names() {
        for (path, name) in [
            (r"$['\b\f\n\r\t']", "\u{8}\u{c}\n\r\t"),
            (r"$['\/\\']", r"/\"),
            (r"$['\ud83d\ude00\u00e9']", "\u{1f600}é"),
        ] {
            let path = JsonPath::parse(path).unwrap();
            assert_eq!(path.segments[0].selectors, [Selector::Name(name.into())]);
        }
        let exact = JsonPath::parse("$[9007199254740991]").unwrap();
        assert_eq!(
            exact.segments[0].selectors,
            [Selector::Index((1 << 53) - 1)]
        );
        assert!(JsonPath::parse("$[9007199254740992]").is_err());
    }

    #[test]
    fn a_reference_gives_a_limited_number_of_values() {
        let list = |n: usize| format!("[{}0]", "0,".repeat(n - 1));
        assert_eq!(all(&list(MAX_VALUES), "$[*]").len(), MAX_VALUES);
        let err = read(&list(MAX_VALUES + 1), "$", "$[*]").unwrap_err();
        assert!(err.contains("more than"), "{err}");
    }

    #[test]
    fn iterators_and_references_agree() {
        // What an iterator gives record by record is what a reference gives for the whole file,
        // whether the reader can follow the steps or has to keep the value.
        for path in [
            "$.books[*].title",
            "$.books[1].title",
            "$.books[-1].title",
            "$.books[0:2].title",
            "$..title",
            "$.owner.*",
            "$.books[*].tags[*]",
            "$.books[*].tags[-1]",
            "$.*.title",
            "$.books[0,2].tags[0]",
            "$.missing[*]",
        ] {
            let by_record: Vec<String> = read(STORE, path, "$").unwrap().concat();
            assert_eq!(by_record, all(STORE, path), "{path}");
        }
    }

    #[test]
    fn reads_records_one_by_one() {
        // The file is broken after the second record: a reader that kept the array would fail
        // before it gave the first one.
        let mut source = JsonSource::new("t.json", Some("$.a[*]")).unwrap();
        source.resolve("$.v").unwrap();
        let mut rows = source.rows_from(std::io::Cursor::new(
            br#"{"skip":{"a":[[]]},"a":[{"v":1},{"v":2},}"#.to_vec(),
        ));
        assert!(rows.next().unwrap().is_ok());
        assert!(rows.next().unwrap().is_ok());
        assert!(rows.next().unwrap().is_err());
        assert!(rows.next().is_none());
        // The same for one item: it is given although the file breaks off behind it.
        let mut source = JsonSource::new("t.json", Some("$.a[1]")).unwrap();
        source.resolve("$.v").unwrap();
        let mut rows =
            source.rows_from(std::io::Cursor::new(br#"{"a":[{"v":1},{"v":2},}"#.to_vec()));
        assert!(rows.next().unwrap().is_ok());
    }

    #[test]
    fn invalid_paths_say_where() {
        for (path, message) in [
            ("", "expected a name"),
            ("$.", "expected a name"),
            ("$.a b", "expected '.' or '['"),
            ("$x.[", "expected a quoted name"),
            ("$.a[", "expected a quoted name"),
            ("$.a[0", "expected ',' or ']'"),
            ("$.a[]", "expected a quoted name"),
            ("$.a[01]", "invalid number"),
            ("$.a[-0]", "invalid number"),
            ("$.a[-]", "expected a number after '-'"),
            ("$.a[99999999999999999999]", "invalid number"),
            ("$.a['b]", "does not end"),
            (r"$.a['\x']", "invalid escape"),
            (r"$.a['\u12']", "invalid \\u escape"),
            (r"$.a['\ud83d\u0041']", "invalid \\u escape"),
            (r"$.a['\ud83d']['\ude00']", "invalid \\u escape"),
            (r"$.a['\ud800']", "invalid \\u escape"),
            ("$.a[?(@.b == 1)]", "filters are not supported"),
            ("$.a[?@.b]", "filters are not supported"),
            ("$...a", "expected a name"),
            ("$..", "expected a name"),
        ] {
            let err = JsonPath::parse(path).unwrap_err();
            assert!(err.contains(message), "{path}: {err}");
        }
    }

    #[test]
    fn natural_datatypes() {
        let typed = |text: &str| {
            let v = number(text).unwrap();
            assert_eq!(v.text, if text == "-0" { "0" } else { text });
            v.typed.unwrap()
        };
        for (text, datatype, canonical) in [
            ("7", XSD_INTEGER, "7"),
            ("-0", XSD_INTEGER, "0"),
            (
                "123456789012345678901234567890",
                XSD_INTEGER,
                "123456789012345678901234567890",
            ),
            ("1.0", XSD_DOUBLE, "1.0E0"),
            ("30.5", XSD_DOUBLE, "3.05E1"),
            ("-0.001", XSD_DOUBLE, "-1.0E-3"),
            ("1e3", XSD_DOUBLE, "1.0E3"),
            ("1.25E+10", XSD_DOUBLE, "1.25E10"),
            ("0.0", XSD_DOUBLE, "0.0E0"),
        ] {
            assert_eq!(typed(text), (datatype, canonical.to_owned()), "{text}");
        }
        assert!(number("1e999").unwrap_err().contains("too large"));
    }

    #[test]
    fn structures_are_not_values() {
        let err = read(STORE, "$.books[*]", "$.tags").unwrap_err();
        assert!(
            err.contains("\"$.tags\" gives an array") && err.contains("$.tags[*]"),
            "{err}"
        );
        let err = read(STORE, "$", "$.owner").unwrap_err();
        assert!(err.contains("gives an object"), "{err}");
    }

    #[test]
    fn equal_keys_are_an_error_only_where_they_matter() {
        let doc = r#"{"a":[{"k":1,"k":2,"v":3}],"b":1,"b":2}"#;
        assert_eq!(read(doc, "$.a[*]", "$.v").unwrap(), [["3"]]);
        assert!(read(doc, "$.a[*]", "$.k")
            .unwrap_err()
            .contains("occurs twice"));
        assert!(read(doc, "$.b", "$").unwrap_err().contains("occurs twice"));
        assert!(read(doc, "$", "$.b").unwrap_err().contains("occurs twice"));
    }

    #[test]
    fn deep_documents() {
        let nested = |n: usize| format!("{{\"skip\":{}{},\"v\":1}}", "[".repeat(n), "]".repeat(n));
        // Skipped values may be deep, values in a record only up to the limit.
        assert_eq!(read(&nested(50_000), "$.v", "$").unwrap(), [["1"]]);
        assert_eq!(all(&nested(MAX_DEPTH), "$.v"), ["1"]);
        assert!(read(&nested(MAX_DEPTH + 1), "$", "$.v")
            .unwrap_err()
            .contains("levels deep"));
    }

    #[test]
    fn broken_documents() {
        for doc in [
            "",
            "{",
            "[1",
            "[1,]",
            "{\"a\" 1}",
            "[1] 2",
            "[1]]",
            "nul",
            "\"a",
            "[\"\\x\"]",
        ] {
            let err = read(doc, "$[*]", "$").unwrap_err();
            assert!(err.starts_with("t.json: "), "{doc}: {err}");
        }
    }

    #[test]
    fn one_document_per_line() {
        let source = JsonSource::new("t.ndjson.gz", None).unwrap();
        assert!(source.lines);
        let rows = |text: &str| {
            let mut source = JsonSource::new("t.jsonl", None)?;
            source.resolve("$.v")?;
            source
                .rows_from(std::io::Cursor::new(text.as_bytes().to_vec()))
                .try_fold(0, |n, r| r.map(|_| n + 1))
        };
        assert_eq!(rows("{\"v\":1}\n\n{\"v\":2}\r\n{\"v\":3}"), Ok(3));
        assert!(rows("{\"v\":1}\n{\"v\":\n2}\n")
            .unwrap_err()
            .contains("line 2: "));
        assert!(rows("{\"v\":1} {\"v\":2}\n")
            .unwrap_err()
            .contains("line 1: "));
    }

    #[test]
    fn warnings_name_what_matched_nothing() {
        let warnings = |doc: &str, iterator: &str| {
            let mut source = JsonSource::new("t.json", Some(iterator)).unwrap();
            source.resolve("$.a").unwrap();
            source.resolve("$.b").unwrap();
            let mut rows = source.rows_from(std::io::Cursor::new(doc.as_bytes().to_vec()));
            while rows.next().is_some() {}
            rows.warnings()
        };
        assert!(warnings(r#"[{"a":1},{"b":2}]"#, "$[*]").is_empty());
        let w = warnings(r#"[{"a":1},{"b":null}]"#, "$[*]");
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("\"$.b\" gave no value"), "{w:?}");
        assert!(warnings("[]", "$[*]")[0].contains("matched nothing"));
    }
}
