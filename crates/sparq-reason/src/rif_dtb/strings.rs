//! The string functions of XPath and XQuery Functions and Operators (F&O) that need more
//! than a call: positions, percent-encoding, regular expressions, language ranges.

use super::value::{NAME_MORE, NAME_START};
use super::{defined, Miss, Step};
use sparq_substrate::numeric::Num;
use std::fmt::Write;

/// `fn:substring`: the characters `p` with `round(start) <= p < round(start) + round(length)`,
/// counted from 1.
pub(super) fn substring(s: &str, start: Num, length: Option<Num>) -> &str {
    // Whole numbers of any size compare exactly; a float is compared as the float it is.
    let first = start.round();
    let after = |p: i128| at_least(p, first);
    let before = |p: i128| length.is_none_or(|n| less_than_sum(p, first, n.round()));
    let mut from = None;
    let mut to = s.len();
    for (p, (at, _)) in (1i128..).zip(s.char_indices()) {
        let inside = after(p) && before(p);
        if inside && from.is_none() {
            from = Some(at);
        }
        if !inside && from.is_some() {
            to = at;
            break;
        }
    }
    from.map_or("", |from| &s[from..to])
}

fn at_least(p: i128, n: Num) -> bool {
    match n.to_dec() {
        Some(d) => p >= d.mant,
        None => p as f64 >= n.f64(),
    }
}

fn less_than_sum(p: i128, a: Num, b: Num) -> bool {
    match (a.to_dec(), b.to_dec()) {
        (Some(a), Some(b)) => p < a.mant.saturating_add(b.mant),
        _ => (p as f64) < a.f64() + b.f64(),
    }
}

/// Percent-encode the characters `keep` refuses.
pub(super) fn percent(s: &str, keep: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if keep(c) {
            out.push(c);
        } else {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// What `fn:encode-for-uri` keeps: the unreserved characters of RFC 3986.
pub(super) fn unreserved(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~')
}

/// What `fn:iri-to-uri` keeps: printable ASCII that may stand in an IRI.
pub(super) fn in_uri(c: char) -> bool {
    c.is_ascii_graphic() && !matches!(c, '<' | '>' | '"' | '{' | '}' | '|' | '\\' | '^' | '`')
}

/// What `fn:escape-html-uri` keeps: printable ASCII.
pub(super) fn printable(c: char) -> bool {
    matches!(c, ' '..='~')
}

/// RFC 4647's extended filtering: whether a tag is in a language range.
pub(super) fn in_language_range(tag: &str, range: &str) -> bool {
    let mut parts = tag.split('-');
    let mut wanted = range.split('-');
    let same = |a: &str, b: &str| b == "*" || a.eq_ignore_ascii_case(b);
    if !parts.next().zip(wanted.next()).is_some_and(|(a, b)| same(a, b)) {
        return false;
    }
    'range: for w in wanted {
        if w == "*" {
            continue;
        }
        for p in parts.by_ref() {
            if p.eq_ignore_ascii_case(w) {
                continue 'range;
            }
            // A singleton starts an extension, which a range has to name.
            if p.len() == 1 {
                return false;
            }
        }
        return false;
    }
    true
}

/// A translated pattern.
#[derive(Debug, PartialEq)]
pub(super) struct Pattern {
    /// The pattern in the syntax of the `regex` crate.
    pub(super) source: String,
    /// It has a `^` that also matches after a newline. The two dialects disagree about a
    /// newline that ends the text.
    pub(super) line_start: bool,
}

/// Translate a regular expression of XPath 2.0 (XML Schema's, with `^`, `$` and reluctant
/// quantifiers) with its flags. A pattern or a flag XPath does not have is undefined. Block
/// names, back-references and the combinations where the versions of XPath differ are
/// [`Miss::Unrepresentable`].
pub(super) fn translate(pattern: &str, flags: &str) -> Step<Pattern> {
    let has = |f| flags.contains(f);
    defined(flags.chars().all(|c| "smix".contains(c)).then_some(()))?;
    let stripped: String;
    let pattern = if has('x') {
        stripped = pattern.chars().filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\r')).collect();
        // Later versions keep the whitespace inside brackets.
        if stripped.len() != pattern.len() && pattern.contains('[') {
            return Err(Miss::Unrepresentable);
        }
        &stripped
    } else {
        pattern
    };
    let mut t = Translator {
        rest: pattern,
        out: String::with_capacity(pattern.len() + 8),
        depth: 0,
        lines: has('m'),
        dots: has('s'),
        fold: has('i'),
        line_start: false,
    };
    if t.fold {
        t.out.push_str("(?i)");
    }
    t.alternatives()?;
    defined(t.rest.is_empty().then_some(()))?;
    Ok(Pattern { source: t.out, line_start: t.line_start })
}

struct Translator<'a> {
    rest: &'a str,
    out: String,
    depth: usize,
    lines: bool,
    dots: bool,
    fold: bool,
    line_start: bool,
}

/// What a backslash and the characters after it stand for.
enum Escape {
    Char(char),
    /// The inside of a bracket expression, and whether it is what the escape excludes.
    Class(String, bool),
    /// A Unicode category.
    Category(String, bool),
}

/// Groups nested deeper than this are refused.
const DEEPEST: usize = 100;

const CATEGORIES: &[&str] = &[
    "L", "Lu", "Ll", "Lt", "Lm", "Lo", "M", "Mn", "Mc", "Me", "N", "Nd", "Nl", "No", "P", "Pc", "Pd", "Ps", "Pe",
    "Pi", "Pf", "Po", "Z", "Zs", "Zl", "Zp", "S", "Sm", "Sc", "Sk", "So", "C", "Cc", "Cf", "Co", "Cn",
];

fn literal(out: &mut String, c: char) {
    if c.is_ascii_alphanumeric() {
        out.push(c);
    } else {
        let _ = write!(out, "\\u{{{:X}}}", u32::from(c));
    }
}

fn ranges(of: &[&[(char, char)]]) -> String {
    let mut out = String::new();
    for (a, b) in of.iter().copied().flatten() {
        literal(&mut out, *a);
        out.push('-');
        literal(&mut out, *b);
    }
    out
}

impl<'a> Translator<'a> {
    fn peek(&self) -> Option<char> {
        self.rest.chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    fn eat(&mut self, s: &str) -> bool {
        match self.rest.strip_prefix(s) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn alternatives(&mut self) -> Step<()> {
        while let Some(c) = self.peek() {
            match c {
                ')' => break,
                '|' => {
                    self.next();
                    self.out.push('|');
                }
                _ => self.piece()?,
            }
        }
        Ok(())
    }

    /// An atom with its quantifier.
    fn piece(&mut self) -> Step<()> {
        let from = self.out.len();
        match defined(self.next())? {
            '(' => {
                // `(?` belongs to other dialects.
                defined((self.peek() != Some('?')).then_some(()))?;
                self.depth += 1;
                if self.depth > DEEPEST {
                    return Err(Miss::Unrepresentable);
                }
                self.out.push('(');
                self.alternatives()?;
                defined(self.eat(")").then_some(()))?;
                self.out.push(')');
                self.depth -= 1;
            }
            '.' => self.out.push_str(if self.dots { "(?s:.)" } else { "[^\\n]" }),
            anchor @ ('^' | '$') => {
                self.line_start |= anchor == '^' && self.lines;
                self.out.push_str(if self.lines { "(?m:" } else { "(?:" });
                self.out.push(anchor);
                self.out.push(')');
            }
            '[' => self.bracket()?,
            '\\' => match self.escape()? {
                Escape::Char(c) => literal(&mut self.out, c),
                Escape::Class(inside, negated) => {
                    let not = if negated { "^" } else { "" };
                    let _ = write!(self.out, "(?-i:[{not}{inside}])");
                }
                Escape::Category(name, negated) => {
                    let p = if negated { 'P' } else { 'p' };
                    let _ = write!(self.out, "(?-i:\\{p}{{{name}}})");
                }
            },
            '?' | '*' | '+' | '{' | '}' | ']' => return Err(Miss::Undefined),
            c => literal(&mut self.out, c),
        }
        self.quantifier(from)
    }

    fn quantifier(&mut self, from: usize) -> Step<()> {
        let quantifier = match self.peek() {
            Some(c @ ('?' | '*' | '+')) => {
                self.next();
                c.to_string()
            }
            Some('{') => {
                let (inside, rest) = defined(self.rest[1..].split_once('}'))?;
                self.rest = rest;
                let number = |s: &str| -> Step<u32> {
                    defined((!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then_some(()))?;
                    s.parse().map_err(|_| Miss::Unrepresentable)
                };
                match inside.split_once(',') {
                    None => format!("{{{}}}", number(inside)?),
                    Some((min, "")) => format!("{{{},}}", number(min)?),
                    Some((min, max)) => {
                        let (min, max) = (number(min)?, number(max)?);
                        defined((min <= max).then_some(()))?;
                        format!("{{{min},{max}}}")
                    }
                }
            }
            _ => return Ok(()),
        };
        // One atom for the other dialect, whatever it was written as.
        self.out.insert_str(from, "(?:");
        self.out.push(')');
        self.out.push_str(&quantifier);
        if self.eat("?") {
            self.out.push('?');
        }
        let again = matches!(self.peek(), Some('?' | '*' | '+' | '{'));
        defined((!again).then_some(()))
    }

    fn escape(&mut self) -> Step<Escape> {
        let c = defined(self.next())?;
        let word = || "\\p{P}\\p{Z}\\p{C}".to_string();
        let space = || "\\x20\\t\\n\\r".to_string();
        Ok(match c {
            'n' => Escape::Char('\n'),
            'r' => Escape::Char('\r'),
            't' => Escape::Char('\t'),
            '\\' | '|' | '.' | '-' | '^' | '?' | '*' | '+' | '{' | '}' | '(' | ')' | '[' | ']' | '$' => Escape::Char(c),
            's' => Escape::Class(space(), false),
            'S' => Escape::Class(space(), true),
            'd' => Escape::Category("Nd".into(), false),
            'D' => Escape::Category("Nd".into(), true),
            'w' => Escape::Class(word(), true),
            'W' => Escape::Class(word(), false),
            'i' => Escape::Class(ranges(&[NAME_START]), false),
            'I' => Escape::Class(ranges(&[NAME_START]), true),
            'c' => Escape::Class(ranges(&[NAME_START, NAME_MORE]), false),
            'C' => Escape::Class(ranges(&[NAME_START, NAME_MORE]), true),
            'p' | 'P' => {
                let (name, rest) = defined(self.rest.strip_prefix('{').and_then(|r| r.split_once('}')))?;
                self.rest = rest;
                if name.starts_with("Is") {
                    return Err(Miss::Unrepresentable);
                }
                defined(CATEGORIES.contains(&name).then_some(()))?;
                Escape::Category(name.into(), c == 'P')
            }
            '1'..='9' => return Err(Miss::Unrepresentable),
            _ => return Err(Miss::Undefined),
        })
    }

    /// A character class expression, after its `[`.
    fn bracket(&mut self) -> Step<()> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return Err(Miss::Unrepresentable);
        }
        let negated = self.eat("^");
        let mut inside = String::new();
        let mut wide = false;
        let mut first = true;
        let minus = loop {
            let c = defined(self.next())?;
            let start = match c {
                ']' if !first => break None,
                '-' if !first && self.peek() == Some('[') => {
                    self.next();
                    let mut inner = Translator { rest: self.rest, out: String::new(), ..*self };
                    inner.bracket()?;
                    self.rest = inner.rest;
                    defined(self.eat("]").then_some(()))?;
                    break Some(inner.out);
                }
                // A hyphen is itself at either end and nowhere else.
                '-' if first || matches!(self.peek(), Some(']')) || self.rest.starts_with("-[") => '-',
                '-' | '[' | ']' => return Err(Miss::Undefined),
                '\\' => match self.escape()? {
                    Escape::Char(c) => c,
                    Escape::Class(class, not) => {
                        let not = if not { "^" } else { "" };
                        let _ = write!(inside, "[{not}{class}]");
                        (first, wide) = (false, true);
                        continue;
                    }
                    Escape::Category(name, not) => {
                        let p = if not { 'P' } else { 'p' };
                        let _ = write!(inside, "\\{p}{{{name}}}");
                        (first, wide) = (false, true);
                        continue;
                    }
                },
                c => c,
            };
            first = false;
            literal(&mut inside, start);
            // `a-z`, but not the hyphen before `]` or before a subtraction.
            let range = self.rest.strip_prefix('-').filter(|r| !r.starts_with([']', '[']) && !r.starts_with("-["));
            if let Some(rest) = range {
                self.rest = rest;
                let end = match defined(self.next())? {
                    '\\' => match self.escape()? {
                        Escape::Char(c) => c,
                        _ => return Err(Miss::Undefined),
                    },
                    '-' => return Err(Miss::Undefined),
                    c => c,
                };
                defined((start <= end).then_some(()))?;
                inside.push('-');
                literal(&mut inside, end);
            }
        };
        self.depth -= 1;
        // What ignoring case does to an excluded or a named set differs between versions.
        if self.fold && (negated || wide || minus.is_some()) {
            return Err(Miss::Unrepresentable);
        }
        let not = if negated { "^" } else { "" };
        match minus {
            None => {
                let _ = write!(self.out, "[{not}{inside}]");
            }
            Some(minus) => {
                let _ = write!(self.out, "[[{not}{inside}]--{minus}]");
            }
        }
        Ok(())
    }
}

/// A part of a replacement string: text, or the group it repeats.
#[derive(Debug, PartialEq)]
pub(super) enum Part {
    Text(String),
    Group(usize),
}

/// Read a replacement string of `fn:replace` for a pattern with `groups` groups.
pub(super) fn replacement(s: &str, groups: usize) -> Step<Vec<Part>> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '\\' => {
                let c = defined(rest.chars().next().filter(|c| matches!(c, '\\' | '$')))?;
                rest = &rest[1..];
                text.push(c);
            }
            '$' => {
                let digit = |s: &str| s.bytes().next().filter(u8::is_ascii_digit).map(|b| usize::from(b - b'0'));
                let mut group = defined(digit(rest))?;
                rest = &rest[1..];
                // Further digits belong to the number as long as there is such a group.
                while let Some(d) = digit(rest).filter(|d| group * 10 + d <= groups) {
                    group = group * 10 + d;
                    rest = &rest[1..];
                }
                if !text.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut text)));
                }
                // A group the pattern does not have is empty.
                if group <= groups {
                    parts.push(Part::Group(group));
                }
            }
            c => text.push(c),
        }
    }
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    Ok(parts)
}
