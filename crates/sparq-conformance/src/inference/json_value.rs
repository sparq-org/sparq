//! Values of `rdf:JSON` literals (RDF 1.2 Concepts, "The rdf:JSON Datatype").

use super::entail::XsdVal;

/// The value of an `rdf:JSON` literal. `None`: the text is no I-JSON (RFC 8259 with the
/// restrictions of RFC 7493).
///
/// A number is an `xsd:double`, infinite if it is too large, and a string is an RDF string, so
/// these are also values of XSD types. Every other value is given as a text that is the same
/// for equal values: no white space, no escapes that can be avoided, members sorted by name.
pub(super) fn json_value(text: &str) -> Option<XsdVal> {
    let mut json = Json(text);
    json.white_space();
    let value = match json.0.as_bytes().first()? {
        b'"' => XsdVal::Str(json.string()?),
        b'-' | b'0'..=b'9' => XsdVal::F64(json.number()?.to_bits()),
        _ => XsdVal::Json(json.value()?),
    };
    json.white_space();
    json.0.is_empty().then_some(value)
}

/// The text that is still to be read.
struct Json<'a>(&'a str);

impl Json<'_> {
    fn white_space(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\t', '\n', '\r']);
    }

    fn take(&mut self, token: &str) -> bool {
        let rest = self.0.strip_prefix(token);
        self.0 = rest.unwrap_or(self.0);
        rest.is_some()
    }

    /// One value, as the text that equal values share.
    fn value(&mut self) -> Option<String> {
        match self.0.as_bytes().first()? {
            b'"' => Some(format!("{:?}", self.string()?)),
            b'-' | b'0'..=b'9' => Some(format!("{:x}", self.number()?.to_bits())),
            b'[' => Some(format!("[{}]", self.members(']', Self::value)?.join(","))),
            b'{' => {
                let mut members = self.members('}', |json| {
                    let name = json.string()?;
                    json.white_space();
                    if !json.take(":") {
                        return None;
                    }
                    json.white_space();
                    Some((name, json.value()?))
                })?;
                members.sort_unstable();
                // RFC 7493, section 2.3: a name may not be repeated.
                if members.windows(2).any(|pair| pair[0].0 == pair[1].0) {
                    return None;
                }
                let members: Vec<_> =
                    members.into_iter().map(|(name, value)| format!("{name:?}:{value}")).collect();
                Some(format!("{{{}}}", members.join(",")))
            }
            _ => ["true", "false", "null"].into_iter().find(|word| self.take(word)).map(str::to_owned),
        }
    }

    /// What stands between a bracket and the bracket `close`, separated by commas.
    fn members<T>(
        &mut self,
        close: char,
        mut member: impl FnMut(&mut Self) -> Option<T>,
    ) -> Option<Vec<T>> {
        let close = close.encode_utf8(&mut [0; 4]).to_owned();
        self.0 = &self.0[1..];
        self.white_space();
        let mut members = Vec::new();
        if self.take(&close) {
            return Some(members);
        }
        loop {
            self.white_space();
            members.push(member(self)?);
            self.white_space();
            if self.take(&close) {
                return Some(members);
            }
            if !self.take(",") {
                return None;
            }
        }
    }

    fn number(&mut self) -> Option<f64> {
        let end = self
            .0
            .find(|c: char| !matches!(c, '0'..='9' | '-' | '+' | '.' | 'e' | 'E'))
            .unwrap_or(self.0.len());
        let (number, rest) = self.0.split_at(end);
        self.0 = rest;
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        let (mantissa, exponent) = match number.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => (mantissa, Some(exponent)),
            None => (number, None),
        };
        let mantissa = mantissa.strip_prefix('-').unwrap_or(mantissa);
        let (integer, fraction) = match mantissa.split_once('.') {
            Some((integer, fraction)) => (integer, Some(fraction)),
            None => (mantissa, None),
        };
        let well_formed = digits(integer)
            && (integer == "0" || !integer.starts_with('0'))
            && fraction.is_none_or(digits)
            && exponent.is_none_or(|text| digits(text.strip_prefix(['+', '-']).unwrap_or(text)));
        // The nearest double, with ties to even.
        well_formed.then(|| number.parse().ok()).flatten()
    }

    fn string(&mut self) -> Option<String> {
        if !self.take("\"") {
            return None;
        }
        let mut out = String::new();
        loop {
            let mut chars = self.0.chars();
            let c = chars.next()?;
            self.0 = chars.as_str();
            let c = match c {
                '"' => return Some(out),
                '\\' => {
                    let escape = chars.next()?;
                    self.0 = chars.as_str();
                    match escape {
                        '"' | '\\' | '/' => escape,
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'u' => self.code_point()?,
                        _ => return None,
                    }
                }
                '\0'..='\u{1f}' => return None,
                _ => c,
            };
            // RFC 7493, section 2.1: no code point that is reserved as a noncharacter.
            if matches!(c, '\u{fdd0}'..='\u{fdef}') || u32::from(c) & 0xfffe == 0xfffe {
                return None;
            }
            out.push(c);
        }
    }

    /// The character of one `\u` escape, or of two for a character beyond U+FFFF.
    fn code_point(&mut self) -> Option<char> {
        let first = self.hex4()?;
        if !(0xd800..0xdc00).contains(&first) {
            return char::from_u32(first);
        }
        if !self.take("\\u") {
            return None;
        }
        let second = self.hex4()?.checked_sub(0xdc00).filter(|low| *low < 0x400)?;
        char::from_u32(0x10000 + ((first - 0xd800) << 10) + second)
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.0.get(..4)?;
        self.0 = &self.0[4..];
        let hex = digits.bytes().all(|b| b.is_ascii_hexdigit());
        hex.then(|| u32::from_str_radix(digits, 16).ok()).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_values() {
        for (a, b) in [
            (r#"{ "a" : 0, "b":[1 , "x"] }"#, "{\"b\":[1.0,\"\\u0078\"],\r\n\t\"a\":0e5}"),
            (r#"["\uD83D\uDE00\/"]"#, r#"["😀/"]"#),
            ("[true, false, null, {}, []]", " [true,false,null,{},[]] "),
            (r#""\b\f\n\r\t\"\\""#, r#""\u0008\u000C\u000a\u000d\u0009\u0022\u005c""#),
            // Beyond the largest double, and ties to even.
            ("[1E400, -1E400]", "[1E401, -1e+999]"),
            ("9007199254740992.5", "9007199254740991.5"),
            ("9007199254740993", "9007199254740992"),
            ("1e-400", "0"),
        ] {
            assert_eq!(json_value(a).unwrap(), json_value(b).unwrap(), "{a} {b}");
        }
    }

    #[test]
    fn different_values() {
        for (a, b) in [
            ("[0]", "[-0]"),
            ("0", "-0"),
            ("[1, 2]", "[2, 1]"),
            ("[[1], 2]", "[[1, 2]]"),
            ("[1]", r#"["1"]"#),
            ("[true]", r#"["true"]"#),
            (r#"["a\",\"b"]"#, r#"["a","b"]"#),
            (r#"{"a":{"b":1}}"#, r#"{"a":{},"b":1}"#),
            (r#"{"a":1,"A":2}"#, r#"{"A":1,"a":2}"#),
            ("{}", "[]"),
            ("[]", "[null]"),
            ("9007199254740990.5", "9007199254740991.5"),
        ] {
            assert_ne!(json_value(a).unwrap(), json_value(b).unwrap(), "{a} {b}");
        }
    }

    #[test]
    fn top_level_scalars_are_xsd_values() {
        assert_eq!(json_value(r#" "a\n" "#), Some(XsdVal::Str("a\n".into())));
        assert_eq!(json_value(" -1.5e1\n"), Some(XsdVal::F64((-15f64).to_bits())));
        assert_eq!(json_value("1E400"), Some(XsdVal::F64(f64::INFINITY.to_bits())));
        assert_eq!(json_value("true"), Some(XsdVal::Json("true".into())));
    }

    #[test]
    fn not_i_json() {
        for text in [
            "", " ", "[", "]", "[1", "[1,]", "[,1]", "[1 2]", "{", "{1:2}", r#"{"a"}"#, r#"{"a":}"#,
            r#"{"a":1,}"#, r#"{"a" 1}"#, "tr", "True", "nullx", "NaN", "Infinity", "[1]]", "1 2",
            "01", "-", "+1", ".5", "1.", "1.e1", "1e", "1e+", "1e1.5", "1-2", "1e1e1", "--1", "- 1",
            r#"""#, r#""a"#, r#""\x""#, r#""\u12""#, r#""\u+123""#, r#""\u12g4""#, "\"\t\"", "\"\u{1f}\"", "'a'",
            "\u{a0}1", "\u{feff}1", "// a\n1",
            // Surrogates that are no pair, noncharacters, a repeated name.
            r#""\uD83D""#, r#""\uDE00""#, r#""\uD83D\uD83D""#, r#""\uD83Dx""#, r#""\uD83D\u0041""#,
            r#""\uD83D\uE000""#,
            r#""\uFFFE""#, "\"\u{ffff}\"", "\"\u{fdd0}\"", "\"\u{1fffe}\"", r#""\uDBFF\uDFFF""#,
            r#"{"a":1,"b":2,"\u0061":1}"#,
        ] {
            assert_eq!(json_value(text), None, "{text:?}");
        }
    }
}
