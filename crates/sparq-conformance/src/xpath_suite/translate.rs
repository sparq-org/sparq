//! XPath expressions as SPARQL expressions.
//!
//! Only what both languages have: literals, operators, casts and the functions of
//! SPARQL 1.1 §17.4 that are defined by an XPath function. Anything else is an
//! `Err` that names what is missing.

use std::ops::Range;

/// How `xs:date("2008-01-31")` is written in SPARQL.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Constructors {
    /// As a cast where SPARQL has one: `xsd:date("2008-01-31")`.
    Casts,
    /// As a literal: `"2008-01-31"^^xsd:date`.
    Literals,
}

/// Datatypes with a cast function: SPARQL 1.1 §17.5, `xsd:date` and those of SEP-0002.
const CASTS: [&str; 12] = [
    "string",
    "boolean",
    "dateTime",
    "date",
    "integer",
    "decimal",
    "float",
    "double",
    "time",
    "duration",
    "dayTimeDuration",
    "yearMonthDuration",
];

/// Datatypes that are only written as literals.
const LITERALS: [&str; 20] = [
    "int",
    "long",
    "short",
    "byte",
    "unsignedInt",
    "unsignedLong",
    "unsignedShort",
    "unsignedByte",
    "positiveInteger",
    "negativeInteger",
    "nonNegativeInteger",
    "nonPositiveInteger",
    "gYear",
    "gYearMonth",
    "gMonth",
    "gMonthDay",
    "gDay",
    "hexBinary",
    "base64Binary",
    "dateTimeStamp",
];

/// XPath function, SPARQL function, and the numbers of arguments that both take.
const FUNCTIONS: [(&str, &str, usize, usize); 34] = [
    ("abs", "ABS", 1, 1),
    ("ceiling", "CEIL", 1, 1),
    ("floor", "FLOOR", 1, 1),
    ("round", "ROUND", 1, 1),
    ("string-length", "STRLEN", 1, 1),
    ("substring", "SUBSTR", 2, 3),
    ("upper-case", "UCASE", 1, 1),
    ("lower-case", "LCASE", 1, 1),
    ("starts-with", "STRSTARTS", 2, 2),
    ("ends-with", "STRENDS", 2, 2),
    ("contains", "CONTAINS", 2, 2),
    ("substring-before", "STRBEFORE", 2, 2),
    ("substring-after", "STRAFTER", 2, 2),
    ("encode-for-uri", "ENCODE_FOR_URI", 1, 1),
    ("matches", "REGEX", 2, 3),
    ("replace", "REPLACE", 3, 4),
    ("year-from-dateTime", "YEAR", 1, 1),
    ("month-from-dateTime", "MONTH", 1, 1),
    ("day-from-dateTime", "DAY", 1, 1),
    ("hours-from-dateTime", "HOURS", 1, 1),
    ("minutes-from-dateTime", "MINUTES", 1, 1),
    ("seconds-from-dateTime", "SECONDS", 1, 1),
    ("timezone-from-dateTime", "TIMEZONE", 1, 1),
    ("year-from-date", "YEAR", 1, 1),
    ("month-from-date", "MONTH", 1, 1),
    ("day-from-date", "DAY", 1, 1),
    ("timezone-from-date", "TIMEZONE", 1, 1),
    ("hours-from-time", "HOURS", 1, 1),
    ("minutes-from-time", "MINUTES", 1, 1),
    ("seconds-from-time", "SECONDS", 1, 1),
    ("timezone-from-time", "TIMEZONE", 1, 1),
    ("adjust-dateTime-to-timezone", "ADJUST", 2, 2),
    ("adjust-date-to-timezone", "ADJUST", 2, 2),
    ("adjust-time-to-timezone", "ADJUST", 2, 2),
];

const AGGREGATES: [(&str, &str); 5] = [
    ("sum", "SUM"),
    ("avg", "AVG"),
    ("min", "MIN"),
    ("max", "MAX"),
    ("count", "COUNT"),
];

/// Stands before and after each literal of an expression, so that [`Query::written`] finds
/// them. XML has no such character.
const MARK: char = '\u{1}';

/// One SPARQL expression.
#[derive(Clone)]
pub(super) struct One {
    /// With [`MARK`]s.
    text: String,
    /// The value of a string literal of the XPath expression.
    string: Option<String>,
    /// Only a term, so that nothing is computed.
    term: bool,
}

/// An XPath value: one item, or a sequence.
#[derive(Clone)]
pub(super) enum Expr {
    One(One),
    Many(Vec<One>),
}

/// An expression, or an aggregate over some.
pub(super) struct Query {
    /// With [`MARK`]s. Only one if there is no aggregate.
    expressions: Vec<String>,
    aggregate: Option<&'static str>,
    /// The expression is only a term, which SPARQL returns whether it is valid or not.
    pub term: bool,
}

/// A query in SPARQL, and its data.
#[derive(PartialEq)]
pub(super) struct Written {
    /// In Turtle.
    pub data: String,
    /// Its answer is the value, in `?r`.
    pub value: String,
    /// Two queries that have an answer if the value is true, and if it is false. None for an
    /// aggregate.
    pub filters: Option<[String; 2]>,
}

impl Query {
    /// The query with the literals at these places as objects of its data, and the others in
    /// its text. The engine reads stored terms in other ways than those of a query, and
    /// again in another way if it compares one with the other.
    pub fn written(&self, stored: Range<usize>) -> Written {
        let mut literals: Vec<&str> = Vec::new();
        let mut place = 0..;
        let expressions: Vec<String> = self
            .expressions
            .iter()
            .map(|e| {
                let parts = e.split(MARK).enumerate().map(|(i, part)| {
                    // Every second part is a literal.
                    if i % 2 == 0 || !place.next().is_some_and(|n| stored.contains(&n)) {
                        return part.to_owned();
                    }
                    let known = literals.iter().position(|l| *l == part);
                    let n = known.unwrap_or_else(|| {
                        literals.push(part);
                        literals.len() - 1
                    });
                    format!("?l{n}")
                });
                parts.collect()
            })
            .collect();
        let data = literals.iter().enumerate();
        let data = data.map(|(n, literal)| format!("<urn:s> <urn:p{n}> {literal} .\n")).collect();
        let pattern: String =
            (0..literals.len()).map(|n| format!("?s <urn:p{n}> ?l{n} . ")).collect();
        let Some(aggregate) = self.aggregate else {
            let e = &expressions[0];
            return Written {
                data,
                value: format!("SELECT ({e} AS ?r) {{ {pattern}}}"),
                filters: Some([
                    format!("SELECT (true AS ?r) {{ {pattern}FILTER({e}) }}"),
                    format!("SELECT (true AS ?r) {{ {pattern}FILTER(!{e}) }}"),
                ]),
            };
        };
        let rows: Vec<String> =
            expressions.iter().map(|e| format!("{{ {pattern}BIND({e} AS ?x) }}")).collect();
        let body = if rows.is_empty() { "FILTER(false)".into() } else { rows.join(" UNION ") };
        Written {
            data,
            value: format!("SELECT ({aggregate}(?x) AS ?r) {{ {body} }}"),
            filters: None,
        }
    }
}

/// External variables and their values.
pub(super) type Variables = Vec<(String, Expr)>;

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Integer(String),
    Decimal(String),
    Double(String),
    Text(String),
    Variable(String),
    Name(String),
    Symbol(&'static str),
}

const SYMBOLS: [&str; 18] = [
    "<<", ">>", "<=", ">=", "!=", "||", "-", "+", "*", "(", ")", ",", "=", "<", ">", "?", "!", "|",
];

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// The length of the longest prefix of `s` whose characters satisfy `f`.
fn span(s: &str, f: impl Fn(char) -> bool) -> usize {
    s.find(|c| !f(c)).unwrap_or(s.len())
}

fn tokens(source: &str) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut s = source.trim_start();
    while let Some(c) = s.chars().next() {
        let next = s[c.len_utf8()..].chars().next();
        let len = if s.starts_with("(:") {
            s.find(":)").ok_or("an open comment")? + 2
        } else if c.is_ascii_digit() || (c == '.' && next.is_some_and(|n| n.is_ascii_digit())) {
            let (token, len) = number(s);
            out.push(token);
            len
        } else if c == '"' || c == '\'' {
            let (text, len) = string(s, c).ok_or("an open string")?;
            out.push(Token::Text(text));
            len
        } else if c == '$' && next.is_some_and(char::is_alphabetic) {
            let len = 1 + span(&s[1..], |c| is_name(c) && c != '.');
            out.push(Token::Variable(s[1..len].to_owned()));
            len
        } else if c.is_ascii_alphabetic() {
            let mut len = span(s, is_name);
            let rest = &s[len..];
            if rest.starts_with(':') && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
                len += 1 + span(&rest[1..], is_name);
            }
            out.push(Token::Name(s[..len].to_owned()));
            len
        } else if let Some(symbol) = SYMBOLS.iter().find(|t| s.starts_with(**t)) {
            out.push(Token::Symbol(symbol));
            symbol.len()
        } else {
            return Err(format!("the character {c}"));
        };
        s = s[len..].trim_start();
    }
    Ok(out)
}

fn number(s: &str) -> (Token, usize) {
    let digits = |from: usize| from + span(&s[from..], |c| c.is_ascii_digit());
    let mut len = digits(0);
    let decimal = s[len..].starts_with('.');
    if decimal {
        len = digits(len + 1);
    }
    if s[len..].starts_with(['e', 'E']) {
        let sign = len + 1 + usize::from(s[len + 1..].starts_with(['+', '-']));
        let end = digits(sign);
        if end > sign {
            return (Token::Double(s[..end].to_owned()), end);
        }
    }
    let text = s[..len].to_owned();
    let token = if decimal { Token::Decimal(text) } else { Token::Integer(text) };
    (token, len)
}

/// The string that `s` begins with; the quote is doubled where it is part of it.
fn string(s: &str, quote: char) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut chars = s.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c != quote {
            out.push(c);
        } else if chars.next_if(|(_, c)| *c == quote).is_some() {
            out.push(quote);
        } else {
            return Some((out, at + 1));
        }
    }
    None
}

/// A SPARQL string literal.
fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn computed(text: String) -> Expr {
    Expr::One(One { text, string: None, term: false })
}

fn term(literal: &str, string: Option<String>) -> Expr {
    Expr::One(One { text: format!("{MARK}{literal}{MARK}"), string, term: true })
}

fn one(e: Expr) -> Result<String, String> {
    match e {
        Expr::One(e) => Ok(e.text),
        Expr::Many(_) => Err("a sequence".into()),
    }
}

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    variables: &'a Variables,
    constructors: Constructors,
    /// XQuery resolves `&amp;` in a string, XPath doesn't.
    entities: bool,
}

impl Parser<'_> {
    fn next(&mut self) -> Option<Token> {
        self.at += 1;
        self.tokens.get(self.at - 1).cloned()
    }

    /// Takes the next token if it is one of these symbols.
    fn symbol(&mut self, symbols: &[&'static str]) -> Option<&'static str> {
        match self.tokens.get(self.at) {
            Some(Token::Symbol(s)) if symbols.contains(s) => {
                self.at += 1;
                Some(s)
            }
            _ => None,
        }
    }

    /// Takes the next token if it is one of these names.
    fn name(&mut self, names: &[&'static str]) -> Option<&'static str> {
        let Some(Token::Name(n)) = self.tokens.get(self.at) else {
            return None;
        };
        let found = names.iter().find(|name| *name == n)?;
        self.at += 1;
        Some(found)
    }

    fn expect(&mut self, symbol: &'static str) -> Result<(), String> {
        self.symbol(&[symbol]).map(|_| ()).ok_or_else(|| format!("no {symbol}"))
    }

    fn expect_name(&mut self, name: &'static str) -> Result<(), String> {
        self.name(&[name]).map(|_| ()).ok_or_else(|| format!("no {name}"))
    }

    fn sequence(&mut self) -> Result<Expr, String> {
        let first = self.or()?;
        if self.symbol(&[","]).is_none() {
            return Ok(first);
        }
        let mut items = Vec::new();
        let mut next = first;
        loop {
            match next {
                Expr::One(e) => items.push(e),
                Expr::Many(more) => items.extend(more),
            }
            next = self.or()?;
            if self.symbol(&[","]).is_none() {
                match next {
                    Expr::One(e) => items.push(e),
                    Expr::Many(more) => items.extend(more),
                }
                return Ok(Expr::Many(items));
            }
        }
    }

    /// Operands joined by the operators that `operator` takes, from left to right.
    fn joined(
        &mut self,
        operand: fn(&mut Self) -> Result<Expr, String>,
        operator: fn(&mut Self) -> Result<Option<&'static str>, String>,
    ) -> Result<Expr, String> {
        let mut left = operand(self)?;
        while let Some(op) = operator(self)? {
            let right = operand(self)?;
            left = computed(format!("({} {op} {})", one(left)?, one(right)?));
        }
        Ok(left)
    }

    fn or(&mut self) -> Result<Expr, String> {
        let after = self.tokens.get(self.at + 1);
        if after == Some(&Token::Symbol("(")) && self.name(&["if"]).is_some() {
            self.expect("(")?;
            let condition = one(self.sequence()?)?;
            self.expect(")")?;
            self.expect_name("then")?;
            let then = one(self.or()?)?;
            self.expect_name("else")?;
            let otherwise = one(self.or()?)?;
            return Ok(computed(format!("IF({condition}, {then}, {otherwise})")));
        }
        self.joined(Self::and, |p| Ok(p.name(&["or"]).map(|_| "||")))
    }

    fn and(&mut self) -> Result<Expr, String> {
        self.joined(Self::comparison, |p| Ok(p.name(&["and"]).map(|_| "&&")))
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let left = self.concatenation()?;
        let op = match self.name(&["eq", "ne", "lt", "le", "gt", "ge"]) {
            Some("eq") => "=",
            Some("ne") => "!=",
            Some("lt") => "<",
            Some("le") => "<=",
            Some("gt") => ">",
            Some(_) => ">=",
            None => match self.symbol(&["=", "!=", "<", "<=", ">", ">="]) {
                Some(op) => op,
                None => return Ok(left),
            },
        };
        let right = self.concatenation()?;
        Ok(computed(format!("({} {op} {})", one(left)?, one(right)?)))
    }

    fn concatenation(&mut self) -> Result<Expr, String> {
        let first = self.sum()?;
        if self.symbol(&["||"]).is_none() {
            return Ok(first);
        }
        let mut items = vec![first, self.sum()?];
        while self.symbol(&["||"]).is_some() {
            items.push(self.sum()?);
        }
        concat(items)
    }

    fn sum(&mut self) -> Result<Expr, String> {
        self.joined(Self::product, |p| Ok(p.symbol(&["+", "-"])))
    }

    fn product(&mut self) -> Result<Expr, String> {
        self.joined(Self::cast, |p| match p.name(&["div", "idiv", "mod"]) {
            Some("div") => Ok(Some("/")),
            Some(op) => Err(format!("the operator {op}")),
            None => Ok(p.symbol(&["*"])),
        })
    }

    fn cast(&mut self) -> Result<Expr, String> {
        let mut e = self.unary()?;
        while let Some(op) = self.name(&["cast", "castable"]) {
            self.expect_name("as")?;
            let target = match self.next() {
                Some(Token::Name(n)) => n,
                _ => return Err("no datatype".into()),
            };
            self.symbol(&["?"]);
            let cast = cast_to(&target, one(e)?)?;
            e = computed(if op == "cast" {
                cast
            } else {
                format!("COALESCE(isLiteral({cast}), false)")
            });
        }
        match self.name(&["instance", "treat", "union", "intersect", "except", "to", "is"]) {
            Some(op) => Err(format!("the operator {op}")),
            None => Ok(e),
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        match self.symbol(&["-", "+"]) {
            Some(op) => {
                let e = self.unary()?;
                Ok(computed(format!("({op}{})", one(e)?)))
            }
            None => self.primary(),
        }
    }

    fn primary(&mut self) -> Result<Expr, String> {
        match self.next().ok_or("nothing")? {
            Token::Integer(n) => Ok(term(&n, None)),
            Token::Decimal(n) => Ok(term(&format!("{}^^xsd:decimal", quoted(&n)), None)),
            Token::Double(n) => Ok(term(&format!("{}^^xsd:double", quoted(&n)), None)),
            Token::Text(s) => {
                let s = if self.entities && s.contains('&') {
                    quick_xml::escape::unescape(&s)
                        .map_err(|_| "a wrong entity")?
                        .into_owned()
                } else {
                    s
                };
                Ok(term(&quoted(&s), Some(s)))
            }
            Token::Variable(name) => self
                .variables
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, e)| e.clone())
                .ok_or_else(|| "an unknown variable".into()),
            Token::Symbol("(") => {
                if self.symbol(&[")"]).is_some() {
                    return Ok(Expr::Many(Vec::new()));
                }
                let e = self.sequence()?;
                self.expect(")")?;
                Ok(e)
            }
            Token::Name(name) if self.symbol(&["("]).is_some() => {
                let arguments = self.arguments()?;
                self.call(&name, arguments)
            }
            Token::Name(name) => Err(format!("the name {name}")),
            Token::Symbol(s) => Err(format!("the symbol {s}")),
        }
    }

    /// The arguments of a call, after its opening parenthesis.
    fn arguments(&mut self) -> Result<Vec<Expr>, String> {
        let mut out = Vec::new();
        if self.symbol(&[")"]).is_some() {
            return Ok(out);
        }
        loop {
            out.push(self.or()?);
            if self.symbol(&[","]).is_none() {
                self.expect(")")?;
                return Ok(out);
            }
        }
    }

    fn call(&self, name: &str, mut arguments: Vec<Expr>) -> Result<Expr, String> {
        if let Some(datatype) = name.strip_prefix("xs:") {
            let argument = arguments.pop().filter(|_| arguments.is_empty());
            return self.construct(datatype, argument.ok_or("the number of arguments")?);
        }
        let name = name.strip_prefix("fn:").unwrap_or(name);
        let count = arguments.len();
        if name == "concat" && count > 1 {
            return concat(arguments);
        }
        if name == "codepoints-to-string" && count == 1 {
            return characters(arguments.remove(0));
        }
        let texts = arguments.into_iter().map(one).collect::<Result<Vec<_>, _>>()?;
        Ok(computed(match (name, texts.as_slice()) {
            ("true", []) => "true".into(),
            ("false", []) => "false".into(),
            ("not", [e]) => format!("(!{e})"),
            ("boolean", [e]) => format!("({e} || false)"),
            ("string", [e]) => format!("xsd:string({e})"),
            ("number", [e]) => format!("COALESCE(xsd:double({e}), \"NaN\"^^xsd:double)"),
            _ => {
                let found = FUNCTIONS
                    .iter()
                    .find(|(xpath, _, min, max)| *xpath == name && (*min..=*max).contains(&count));
                let (_, sparql, ..) =
                    found.ok_or_else(|| format!("the function {name}#{count}"))?;
                format!("{sparql}({})", texts.join(", "))
            }
        }))
    }

    /// `xs:datatype(argument)`.
    fn construct(&self, datatype: &str, argument: Expr) -> Result<Expr, String> {
        let cast = CASTS.contains(&datatype);
        if let Expr::One(One { string: Some(s), .. }) = &argument {
            if LITERALS.contains(&datatype) || cast && self.constructors == Constructors::Literals {
                return Ok(term(&format!("{}^^xsd:{datatype}", quoted(s)), None));
            }
        }
        cast_to(&format!("xs:{datatype}"), one(argument)?).map(computed)
    }
}

fn cast_to(datatype: &str, e: String) -> Result<String, String> {
    match datatype.strip_prefix("xs:") {
        Some(local) if CASTS.contains(&local) => Ok(format!("xsd:{local}({e})")),
        _ => Err(format!("a cast to {datatype}")),
    }
}

/// `fn:concat` takes any atomic value, `CONCAT` only strings.
fn concat(items: Vec<Expr>) -> Result<Expr, String> {
    let texts = items
        .into_iter()
        .map(|e| match e {
            Expr::One(One { text, string: Some(_), .. }) => Ok(text),
            e => Ok(format!("xsd:string({})", one(e)?)),
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(computed(format!("CONCAT({})", texts.join(", "))))
}

/// `fn:codepoints-to-string` of integers that are written out: the string itself.
fn characters(codes: Expr) -> Result<Expr, String> {
    let codes = match codes {
        Expr::One(e) => vec![e],
        Expr::Many(items) => items,
    };
    let character = |e: &One| e.text.trim_matches(MARK).parse().ok().and_then(char::from_u32);
    let text: Option<String> = codes.iter().map(character).collect();
    let text = text.filter(|t| !t.contains('\0')).ok_or("computed characters")?;
    Ok(term(&quoted(&text), Some(text)))
}

/// Reads an XPath expression.
pub(super) fn expression(
    xpath: &str,
    variables: &Variables,
    entities: bool,
    constructors: Constructors,
) -> Result<Expr, String> {
    parse(tokens(xpath)?, variables, entities, constructors)
}

fn parse(
    tokens: Vec<Token>,
    variables: &Variables,
    entities: bool,
    constructors: Constructors,
) -> Result<Expr, String> {
    let mut parser = Parser { tokens, at: 0, variables, constructors, entities };
    let e = parser.sequence()?;
    match parser.next() {
        Some(_) => Err("more than one expression".into()),
        None => Ok(e),
    }
}

/// The SPARQL query for an XPath expression, or what SPARQL doesn't have.
pub(super) fn query(
    xpath: &str,
    variables: &Variables,
    entities: bool,
    constructors: Constructors,
) -> Result<Query, String> {
    let mut tokens = tokens(xpath)?;
    if let Some(function) = aggregate(&tokens) {
        let argument = tokens.split_off(1);
        let items = match parse(argument, variables, entities, constructors)? {
            Expr::One(e) => vec![e],
            Expr::Many(items) => items,
        };
        let expressions = items.into_iter().map(|e| e.text).collect();
        return Ok(Query { expressions, aggregate: Some(function), term: false });
    }
    match parse(tokens, variables, entities, constructors)? {
        Expr::One(e) => Ok(Query { expressions: vec![e.text], aggregate: None, term: e.term }),
        Expr::Many(_) => Err("a sequence".into()),
    }
}

/// The aggregate if the whole expression is one call of it, with one argument.
fn aggregate(tokens: &[Token]) -> Option<&'static str> {
    let Some(Token::Name(name)) = tokens.first() else {
        return None;
    };
    let name = name.strip_prefix("fn:").unwrap_or(name);
    let (_, sparql) = AGGREGATES.iter().find(|(xpath, _)| *xpath == name)?;
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate().skip(1) {
        match token {
            Token::Symbol("(") => depth += 1,
            Token::Symbol(")") => depth = depth.checked_sub(1)?,
            Token::Symbol(",") if depth == 1 => return None,
            _ => {}
        }
        if depth == 0 {
            return (at + 1 == tokens.len()).then_some(sparql);
        }
    }
    None
}
