//! Hand-written JSON, so the bundle carries no serde: a string escaper for the report and a
//! small strict parser for the options object.

use sparq_reason_dl::owl2dl::{Budget, DatatypeMap};
use std::fmt::Write as _;

/// Appends `s` to `out` as a JSON string literal: `"` and `\` are escaped, and every
/// control character below U+0020 is written as `\u00XX`. Everything else (including
/// non-ASCII) is copied as UTF-8, which JSON allows.
pub(crate) fn push_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Appends a JSON array of strings.
pub(crate) fn push_str_array<'a>(out: &mut String, items: impl IntoIterator<Item = &'a str>) {
    out.push('[');
    for (i, s) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_str(out, s);
    }
    out.push(']');
}

/// A parsed JSON value. Numbers keep their lexical form; the caller decides what it accepts.
#[derive(Debug, PartialEq)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Number(String),
    Str(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

/// The deepest nesting the parser accepts (the options object needs two levels).
const MAX_DEPTH: usize = 32;

/// Parses one JSON document (RFC 8259), rejecting trailing content.
pub(crate) fn parse(text: &str) -> Result<Value, String> {
    let mut p = Parser {
        s: text.as_bytes(),
        i: 0,
    };
    let v = p.value(0)?;
    p.ws();
    if p.i != p.s.len() {
        return Err(p.err("trailing content after the JSON value"));
    }
    Ok(v)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn err(&self, what: &str) -> String {
        format!("invalid options JSON at byte {}: {what}", self.i)
    }

    fn ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.s.get(self.i) {
            self.i += 1;
        }
    }

    fn eat(&mut self, b: u8) -> bool {
        if self.s.get(self.i) == Some(&b) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn keyword(&mut self, word: &str, v: Value) -> Result<Value, String> {
        if self.s[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Ok(v)
        } else {
            Err(self.err("unexpected token"))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        self.ws();
        if depth >= MAX_DEPTH && matches!(self.s.get(self.i), Some(b'[' | b'{')) {
            return Err(self.err("nested too deeply"));
        }
        match self.s.get(self.i) {
            None => Err(self.err("unexpected end of input")),
            Some(b'n') => self.keyword("null", Value::Null),
            Some(b't') => self.keyword("true", Value::Bool(true)),
            Some(b'f') => self.keyword("false", Value::Bool(false)),
            Some(b'"') => self.string().map(Value::Str),
            Some(b'[') => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.eat(b']') {
                    return Ok(Value::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.ws();
                    if self.eat(b']') {
                        return Ok(Value::Array(items));
                    }
                    if !self.eat(b',') {
                        return Err(self.err("expected ',' or ']'"));
                    }
                }
            }
            Some(b'{') => {
                self.i += 1;
                let mut members = Vec::new();
                self.ws();
                if self.eat(b'}') {
                    return Ok(Value::Object(members));
                }
                loop {
                    self.ws();
                    if self.s.get(self.i) != Some(&b'"') {
                        return Err(self.err("expected a member name"));
                    }
                    let key = self.string()?;
                    self.ws();
                    if !self.eat(b':') {
                        return Err(self.err("expected ':'"));
                    }
                    members.push((key, self.value(depth + 1)?));
                    self.ws();
                    if self.eat(b'}') {
                        return Ok(Value::Object(members));
                    }
                    if !self.eat(b',') {
                        return Err(self.err("expected ',' or '}'"));
                    }
                }
            }
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.err("unexpected character")),
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.i;
        while let Some(b'0'..=b'9') = self.s.get(self.i) {
            self.i += 1;
        }
        self.i - start
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.i;
        self.eat(b'-');
        if self.eat(b'0') {
            if let Some(b'0'..=b'9') = self.s.get(self.i) {
                return Err(self.err("leading zero in a number"));
            }
        } else if self.digits() == 0 {
            return Err(self.err("expected a digit"));
        }
        if self.eat(b'.') && self.digits() == 0 {
            return Err(self.err("expected a fraction digit"));
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if self.digits() == 0 {
                return Err(self.err("expected an exponent digit"));
            }
        }
        // The lexeme is ASCII by construction.
        let lexeme = String::from_utf8_lossy(&self.s[start..self.i]).into_owned();
        Ok(Value::Number(lexeme))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let hex = self
            .s
            .get(self.i..self.i + 4)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .filter(|_| self.s[self.i..self.i + 4].iter().all(u8::is_ascii_hexdigit))
            .ok_or_else(|| self.err("expected four hex digits"))?;
        self.i += 4;
        Ok(hex)
    }

    fn string(&mut self) -> Result<String, String> {
        // Caller has checked the opening quote.
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            match self.s.get(self.i) {
                None => return Err(self.err("unterminated string")),
                Some(b'"') => {
                    self.i += 1;
                    break;
                }
                Some(b'\\') => {
                    self.i += 1;
                    let esc = *self
                        .s
                        .get(self.i)
                        .ok_or_else(|| self.err("unterminated escape"))?;
                    self.i += 1;
                    let c = match esc {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&hi) {
                                if !(self.eat(b'\\') && self.eat(b'u')) {
                                    return Err(self.err("unpaired surrogate"));
                                }
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return Err(self.err("unpaired surrogate"));
                                }
                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                            } else {
                                hi
                            };
                            char::from_u32(code).ok_or_else(|| self.err("unpaired surrogate"))?
                        }
                        _ => return Err(self.err("invalid escape")),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
                Some(&b) if b < 0x20 => return Err(self.err("unescaped control character")),
                Some(&b) => {
                    out.push(b);
                    self.i += 1;
                }
            }
        }
        // The input is a `&str` and escapes add whole characters, so this is valid UTF-8.
        String::from_utf8(out).map_err(|_| self.err("invalid UTF-8"))
    }
}

/// Reads a non-negative integer budget limit (`null` keeps the default).
fn limit(name: &str, v: &Value) -> Result<Option<u64>, String> {
    match v {
        Value::Null => Ok(None),
        Value::Number(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => n
            .parse::<u64>()
            .map(Some)
            .map_err(|_| format!("options.budget.{name} is too large")),
        _ => Err(format!(
            "options.budget.{name} must be a non-negative integer"
        )),
    }
}

pub(crate) struct Options {
    pub budget: Budget,
    pub direct: bool,
    pub datatype_map: DatatypeMap,
    pub justifications: bool,
    pub max_justification_checks: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            budget: Budget::default(),
            direct: false,
            datatype_map: DatatypeMap::Owl2,
            justifications: false,
            max_justification_checks: 256,
        }
    }
}

/// Parses reasoning and presentation options, rejecting unknown keys and invalid values.
pub(crate) fn parse_options(input: Option<&str>) -> Result<Options, String> {
    let mut options = Options::default();
    let Some(text) = input else {
        return Ok(options);
    };
    let members = match parse(text)? {
        Value::Null => return Ok(options),
        Value::Object(m) => m,
        _ => return Err("options must be a JSON object".into()),
    };
    for (i, (key, v)) in members.iter().enumerate() {
        if members[..i].iter().any(|(k, _)| k == key) {
            return Err(format!("duplicate option {key:?}"));
        }
        match (key.as_str(), v) {
            ("budget", Value::Null) => {}
            ("budget", Value::Object(limits)) => {
                for (i, (name, v)) in limits.iter().enumerate() {
                    if limits[..i].iter().any(|(k, _)| k == name) {
                        return Err(format!("duplicate option budget.{name}"));
                    }
                    match name.as_str() {
                        "maxSteps" => {
                            if let Some(n) = limit(name, v)? {
                                options.budget.max_steps = n;
                            }
                        }
                        "maxNodes" => {
                            if let Some(n) = limit(name, v)? {
                                options.budget.max_nodes = u32::try_from(n)
                                    .map_err(|_| "options.budget.maxNodes is too large")? as usize;
                            }
                        }
                        "maxJustificationChecks" => {
                            if let Some(n) = limit(name, v)? {
                                options.max_justification_checks = u32::try_from(n)
                                    .map_err(|_| "options.budget.maxJustificationChecks is too large")? as usize;
                            }
                        }
                        other => {
                            return Err(format!(
                                "unknown option budget.{other} (expected maxSteps, maxNodes or maxJustificationChecks)"
                            ))
                        }
                    }
                }
            }
            ("budget", _) => return Err("options.budget must be an object".into()),
            ("inferred", Value::Str(mode)) if mode == "all" => options.direct = false,
            ("inferred", Value::Str(mode)) if mode == "direct" => options.direct = true,
            ("inferred", _) => return Err("options.inferred must be all or direct".into()),
            ("datatypeMap", Value::Str(map)) if map == "owl2" => options.datatype_map = DatatypeMap::Owl2,
            ("datatypeMap", Value::Str(map)) if map == "extended" => options.datatype_map = DatatypeMap::Extended,
            ("datatypeMap", _) => return Err("options.datatypeMap must be owl2 or extended".into()),
            ("justifications", Value::Bool(enabled)) => options.justifications = *enabled,
            ("justifications", _) => return Err("options.justifications must be a boolean".into()),
            (other, _) => return Err(format!("unknown option {other:?} (expected budget, inferred, datatypeMap or justifications)")),
        }
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esc(s: &str) -> String {
        let mut out = String::new();
        push_str(&mut out, s);
        out
    }

    #[test]
    fn escapes_quotes_backslashes_and_control_characters() {
        assert_eq!(esc(""), r#""""#);
        assert_eq!(esc(r#"a"b"#), r#""a\"b""#);
        assert_eq!(esc(r"a\b"), r#""a\\b""#);
        assert_eq!(esc("\n\r\t"), r#""\u000a\u000d\u0009""#);
        assert_eq!(esc("\u{0}\u{1f}"), r#""\u0000\u001f""#);
        // Not control characters: copied verbatim.
        assert_eq!(esc(" \u{7f}é𝄞/"), "\" \u{7f}é𝄞/\"");
    }

    #[test]
    fn escaped_strings_parse_back_to_the_original() {
        let hostile = "\"\\\n\u{0}\u{1}\u{1f} <x> \"lit\"@en é 𝄞 \u{2028}";
        assert_eq!(parse(&esc(hostile)).unwrap(), Value::Str(hostile.into()));
        assert_eq!(
            parse(r#""\b\f\n\r\t""#).unwrap(),
            Value::Str("\u{8}\u{c}\n\r\t".into())
        );
        let mut out = String::new();
        push_str_array(&mut out, ["a", "b\"c"]);
        assert_eq!(
            parse(&out).unwrap(),
            Value::Array(vec![Value::Str("a".into()), Value::Str("b\"c".into())])
        );
    }

    #[test]
    fn parser_reads_json_and_rejects_malformed_input() {
        assert_eq!(
            parse(r#" { "a" : [1, -2.5e+3, true, false, null, "\u00e9\ud834\udd1e\/"] } "#)
                .unwrap(),
            Value::Object(vec![(
                "a".into(),
                Value::Array(vec![
                    Value::Number("1".into()),
                    Value::Number("-2.5e+3".into()),
                    Value::Bool(true),
                    Value::Bool(false),
                    Value::Null,
                    Value::Str("é𝄞/".into()),
                ])
            )])
        );
        for bad in [
            "",
            "{",
            "{\"a\" 1}",
            "{\"a\":1,}",
            "[1 2]",
            "01",
            "1.",
            "1e",
            "1e+-3",
            "-",
            "\"\\x\"",
            "\"\\ud834\"",
            r#""\ud834uDD1E""#,
            r#""\ud834\DD1E""#,
            r#""\ud834\u0041""#,
            "\"\\udd1e\"",
            "\"a\nb\"",
            "\"abc",
            "nul",
            "{} {}",
            "{a:1}",
        ] {
            assert!(parse(bad).is_err(), "accepted {bad:?}");
        }
        let deep = format!("{}{}", "[".repeat(100), "]".repeat(100));
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn budget_options() {
        let d = Budget::default();
        assert_eq!(parse_options(None).unwrap().budget, d);
        assert_eq!(parse_options(Some("null")).unwrap().budget, d);
        assert_eq!(parse_options(Some("{}")).unwrap().budget, d);
        assert_eq!(parse_options(Some(r#"{"budget":null}"#)).unwrap().budget, d);
        let b = parse_options(Some(r#"{"budget":{"maxSteps":10,"maxNodes":7}}"#))
            .unwrap()
            .budget;
        assert_eq!((b.max_steps, b.max_nodes), (10, 7));
        let b = parse_options(Some(r#"{"budget":{"maxSteps":5,"maxNodes":null}}"#))
            .unwrap()
            .budget;
        assert_eq!((b.max_steps, b.max_nodes), (5, d.max_nodes));
        for bad in [
            "[]",
            "1",
            r#"{"budgte":{}}"#,
            r#"{"budget":{"maxStep":1}}"#,
            r#"{"budget":{"maxSteps":-1}}"#,
            r#"{"budget":{"maxSteps":1.5}}"#,
            r#"{"budget":{"maxSteps":1e3}}"#,
            r#"{"budget":{"maxSteps":"10"}}"#,
            r#"{"budget":{"maxSteps":99999999999999999999999}}"#,
            r#"{"budget":3}"#,
        ] {
            assert!(parse_options(Some(bad)).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn nesting_counts_empty_containers_too() {
        for (open, close) in [("[", "]"), (r#"{"k":"#, "}")] {
            for (leaf, limit) in [("[]", 31), ("{}", 31), ("0", 32)] {
                let nested = |n| format!("{}{leaf}{}", open.repeat(n), close.repeat(n));
                assert!(parse(&nested(limit)).is_ok());
                assert!(parse(&nested(limit + 1)).is_err());
            }
        }
    }
}
