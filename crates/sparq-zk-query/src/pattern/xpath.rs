//! XSD 1.1 Part 2, Appendix G, with the changes in XPath F&O 3.1 §5.6.
//! Only the Unicode category tables come from regex-syntax.
//! No part of the pattern is parsed as a Rust regular expression.
use super::{capacity, Error};
use regex_syntax::{
    ast,
    hir::{
        translate::Translator, Class, ClassUnicode, ClassUnicodeRange as Range, Hir, HirKind, Look,
        Repetition,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

// Bound both recursive descents (groups and class subtraction), including
// the subsequent traversal of nested repetitions by the Thompson compiler.
const MAX_DEPTH: usize = 64;
// Character ranges that the classes of one pattern may hold, with their case
// variants. This bounds the work before the Thompson compiler's own limit.
const MAX_RANGES: usize = 1 << 20;

enum Problem {
    Malformed,
    Limit,
}
use Problem::{Limit, Malformed};
type Parsed<T> = Result<T, Problem>;

enum Ast {
    Set(ClassUnicode),
    Anchor(Look),
    Sequence(Vec<Ast>),
    Choice(Vec<Ast>),
    Repeat(Box<Ast>, u32, Option<u32>, bool),
}

impl Ast {
    fn hir(self) -> Hir {
        match self {
            Self::Set(set) => Hir::class(Class::Unicode(set)),
            Self::Anchor(look) => Hir::look(look),
            Self::Sequence(v) => Hir::concat(v.into_iter().map(Self::hir).collect()),
            Self::Choice(v) => Hir::alternation(v.into_iter().map(Self::hir).collect()),
            Self::Repeat(sub, min, max, greedy) => Hir::repetition(Repetition {
                min,
                max,
                greedy,
                sub: Box::new(sub.hir()),
            }),
        }
    }
}

enum Item {
    Single(char),
    Set(ClassUnicode),
}

struct Parser<'a> {
    rest: &'a str,
    insensitive: bool,
    multiline: bool,
    dot_all: bool,
    // Numbered by opening parenthesis, starting at one.
    closed: Vec<bool>,
    // Check the entire grammar before refusing a well-formed construct.
    refusal: Option<Error>,
    remaining: usize,
}

pub(super) fn parse(pattern: &str, flags: &str) -> Result<Option<Hir>, Error> {
    if !flags
        .chars()
        .all(|c| matches!(c, 's' | 'm' | 'i' | 'x' | 'q'))
    {
        return Ok(None);
    }
    let quoted = flags.contains('q');
    let stripped;
    let rest = if !quoted && flags.contains('x') {
        stripped = strip_space(pattern);
        &stripped[..]
    } else {
        pattern
    };
    let mut parser = Parser {
        rest,
        insensitive: flags.contains('i'),
        multiline: flags.contains('m'),
        dot_all: flags.contains('s'),
        closed: vec![false],
        refusal: None,
        remaining: MAX_RANGES,
    };
    let tree = if quoted {
        parser.rest = "";
        let literal: Parsed<_> = pattern.chars().map(|c| parser.literal(c)).collect();
        literal.map(Ast::Sequence)
    } else {
        parser.expression(0)
    };
    match tree {
        Err(Limit) => Err(capacity()),
        Err(Malformed) => Ok(None),
        Ok(_) if !parser.rest.is_empty() => Ok(None),
        Ok(tree) => match parser.refusal {
            Some(error) => Err(error),
            None => Ok(Some(tree.hir())),
        },
    }
}

// Whitespace is removed before tokenization, even between a backslash
// and its escape letter. An escaped bracket does not change the depth.
fn strip_space(pattern: &str) -> String {
    let mut depth = 0usize;
    let mut escaped = false;
    let mut out = String::new();
    for c in pattern.chars() {
        if depth == 0 && matches!(c, ' ' | '\n' | '\t' | '\r') {
            continue;
        }
        out.push(c);
        if escaped {
            escaped = false;
        } else {
            match c {
                '\\' => escaped = true,
                '[' => depth += 1,
                ']' => depth = depth.saturating_sub(1),
                _ => (),
            }
        }
    }
    out
}

impl Parser<'_> {
    fn take(&mut self, token: &str) -> bool {
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn next(&mut self) -> Parsed<char> {
        let mut chars = self.rest.chars();
        let c = chars.next().ok_or(Malformed)?;
        self.rest = chars.as_str();
        Ok(c)
    }

    // Charge a class for its size when it is built.
    fn spend(&mut self, set: ClassUnicode) -> Parsed<ClassUnicode> {
        let size = set.ranges().len() + 1;
        self.remaining = self.remaining.checked_sub(size).ok_or(Limit)?;
        Ok(set)
    }

    fn expression(&mut self, depth: usize) -> Parsed<Ast> {
        if depth > MAX_DEPTH {
            return Err(Limit);
        }
        let mut branches = Vec::new();
        loop {
            let mut pieces = Vec::new();
            while !self.rest.is_empty() && !self.rest.starts_with(['|', ')']) {
                let atom = self.atom(depth)?;
                let bounds = if self.take("*") {
                    (0, None)
                } else if self.take("+") {
                    (1, None)
                } else if self.take("?") {
                    (0, Some(1))
                } else if self.take("{") {
                    self.quantity()?
                } else {
                    pieces.push(atom);
                    continue;
                };
                pieces.push(Ast::Repeat(
                    Box::new(atom),
                    bounds.0,
                    bounds.1,
                    !self.take("?"),
                ));
            }
            branches.push(Ast::Sequence(pieces));
            if !self.take("|") {
                return Ok(Ast::Choice(branches));
            }
        }
    }

    fn quantity(&mut self) -> Parsed<(u32, Option<u32>)> {
        let (quantity, rest) = self.rest.split_once('}').ok_or(Malformed)?;
        self.rest = rest;
        let (min, max) = quantity.split_once(',').unwrap_or((quantity, quantity));
        if min.is_empty() || !min.bytes().chain(max.bytes()).all(|b| b.is_ascii_digit()) {
            return Err(Malformed);
        }
        // A reversed range is malformed even if a count does not fit
        // in the Thompson compiler's u32. Compare the decimal strings first.
        if !max.is_empty() {
            let lo = min.trim_start_matches('0');
            let hi = max.trim_start_matches('0');
            if (lo.len(), lo) > (hi.len(), hi) {
                return Err(Malformed);
            }
        }
        let mut count = |s: &str| {
            s.parse().unwrap_or_else(|_| {
                self.refusal = Some(capacity());
                0
            })
        };
        Ok((count(min), (!max.is_empty()).then(|| count(max))))
    }

    fn atom(&mut self, depth: usize) -> Parsed<Ast> {
        Ok(match self.next()? {
            '(' => {
                let capture = (!self.take("?:")).then(|| {
                    self.closed.push(false);
                    self.closed.len() - 1
                });
                let inner = self.expression(depth + 1)?;
                if !self.take(")") {
                    return Err(Malformed);
                }
                if let Some(n) = capture {
                    self.closed[n] = true;
                }
                inner
            }
            '[' => Ast::Set(self.group(depth + 1)?),
            '\\' => match self.escape(false)? {
                Item::Single(c) => self.literal(c)?,
                Item::Set(set) => Ast::Set(set),
            },
            '.' => {
                let mut excluded = ClassUnicode::empty();
                if !self.dot_all {
                    excluded = ranges(&[('\n', '\n'), ('\r', '\r')]);
                }
                excluded.negate();
                Ast::Set(excluded)
            }
            '^' => Ast::Anchor(if self.multiline {
                Look::StartLF
            } else {
                Look::Start
            }),
            '$' => Ast::Anchor(if self.multiline {
                Look::EndLF
            } else {
                Look::End
            }),
            '?' | '*' | '+' | '{' | '}' | ']' => return Err(Malformed),
            c => self.literal(c)?,
        })
    }

    fn literal(&mut self, c: char) -> Parsed<Ast> {
        Ok(Ast::Set(self.characters(vec![Range::new(c, c)])?))
    }

    // §5.6.2 adds the case variants of each character once. The relation is
    // not transitive, so the variants of a variant do not follow.
    fn characters(&mut self, mut ranges: Vec<Range>) -> Parsed<ClassUnicode> {
        if self.insensitive {
            let table = case_variants();
            for i in 0..ranges.len() {
                let range = ranges[i];
                let first = table.partition_point(|&(c, _)| c < range.start());
                let variants = table[first..]
                    .iter()
                    .take_while(|&&(c, _)| c <= range.end())
                    .map(|&(_, c)| Range::new(c, c));
                ranges.extend(variants);
                if ranges.len() > self.remaining {
                    return Err(Limit);
                }
            }
        }
        self.remaining = self.remaining.checked_sub(ranges.len()).ok_or(Limit)?;
        Ok(ClassUnicode::new(ranges))
    }

    fn item(&mut self) -> Parsed<Item> {
        match self.next()? {
            '\\' => self.escape(true),
            '[' | ']' | '-' => Err(Malformed),
            c => Ok(Item::Single(c)),
        }
    }

    // The rules for a hyphen in Appendix G apply to a part that starts with
    // a single character, so a hyphen after a range or an escape is literal.
    // Keep category escapes out of the case expansion. Negate the whole
    // union before applying the (itself possibly negated) subtraction.
    fn group(&mut self, depth: usize) -> Parsed<ClassUnicode> {
        if depth > MAX_DEPTH {
            return Err(Limit);
        }
        let negative = self.take("^");
        let mut singles = Vec::new();
        let mut set = ClassUnicode::empty();
        let mut first = true;
        while !self.rest.starts_with(']') && !self.rest.starts_with("-[") {
            if self.take("-") {
                // A hyphen cannot start a range.
                if self.rest.starts_with('-')
                    && !self.rest.starts_with("-[")
                    && !self.rest.starts_with("-]")
                    && !self.rest.starts_with("--[")
                {
                    return Err(Malformed);
                }
                singles.push(Range::new('-', '-'));
            } else {
                match self.item()? {
                    Item::Set(other) => set.union(&other),
                    Item::Single(lo) => {
                        // A final literal hyphen may precede a subtraction.
                        let hi = if !self.rest.starts_with("-[")
                            && !self.rest.starts_with("-]")
                            && !self.rest.starts_with("--[")
                            && self.take("-")
                        {
                            let Item::Single(hi) = self.item()? else {
                                return Err(Malformed);
                            };
                            if hi < lo {
                                return Err(Malformed);
                            }
                            hi
                        } else {
                            lo
                        };
                        singles.push(Range::new(lo, hi));
                    }
                }
            }
            first = false;
        }
        if first {
            return Err(Malformed);
        }
        set.union(&self.characters(singles)?);
        if negative {
            set.negate();
        }
        if self.take("-[") {
            set.difference(&self.group(depth + 1)?);
        }
        if !self.take("]") {
            return Err(Malformed);
        }
        Ok(set)
    }

    fn escape(&mut self, in_group: bool) -> Parsed<Item> {
        let c = self.next()?;
        let mut set = match c {
            'n' => return Ok(Item::Single('\n')),
            'r' => return Ok(Item::Single('\r')),
            't' => return Ok(Item::Single('\t')),
            '\\' | '|' | '.' | '?' | '*' | '+' | '(' | ')' | '{' | '}' | '-' | '[' | ']' | '^'
            | '$' => return Ok(Item::Single(c)),
            's' | 'S' => ranges(&[('\t', '\n'), ('\r', '\r'), (' ', ' ')]),
            'd' | 'D' => category("Nd"),
            'w' | 'W' => {
                let mut set = category("P");
                set.union(&category("Z"));
                set.union(&category("C"));
                set.negate();
                set
            }
            'i' | 'I' | 'c' | 'C' => name_char(matches!(c, 'c' | 'C')),
            'p' | 'P' if self.take("{") => self.property()?,
            '1'..='9' if !in_group => {
                let mut n = (c as u8 - b'0') as usize;
                // Extend the reference only while that opening parenthesis
                // precedes it. Following digits are ordinary atoms.
                while let Some(b'0'..=b'9') = self.rest.as_bytes().first() {
                    let next = n * 10 + (self.rest.as_bytes()[0] - b'0') as usize;
                    if next >= self.closed.len() {
                        break;
                    }
                    self.next()?;
                    n = next;
                }
                if self.closed.get(n) != Some(&true) {
                    return Err(Malformed);
                }
                self.refusal = Some(Error::Unsupported(
                    "regular expression back-reference".into(),
                ));
                ClassUnicode::empty()
            }
            _ => return Err(Malformed),
        };
        if c.is_ascii_uppercase() {
            set.negate();
        }
        Ok(Item::Set(self.spend(set)?))
    }

    fn property(&mut self) -> Parsed<ClassUnicode> {
        let (name, rest) = self.rest.split_once('}').ok_or(Malformed)?;
        self.rest = rest;
        match name.as_bytes() {
            [b'L' | b'M' | b'N' | b'P' | b'Z' | b'S' | b'C']
            | [b'L', b'u' | b'l' | b't' | b'm' | b'o']
            | [b'M', b'n' | b'c' | b'e']
            | [b'N', b'd' | b'l' | b'o']
            | [b'P', b'c' | b'd' | b's' | b'e' | b'i' | b'f' | b'o']
            | [b'Z', b's' | b'l' | b'p']
            | [b'S', b'm' | b'c' | b'k' | b'o']
            | [b'C', b'c' | b'f' | b'o' | b'n'] => Ok(category(name)),
            [b'I', b's', block @ ..]
                if !block.is_empty()
                    && block
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || *b == b'-') =>
            {
                self.refusal = Some(Error::Unsupported(
                    "regular expression Unicode block".into(),
                ));
                Ok(ClassUnicode::empty())
            }
            _ => Err(Malformed),
        }
    }
}

/// Ordered pairs of distinct characters whose `fn:lower-case` or
/// `fn:upper-case` results are equal, from the standard library's mappings as
/// for `UCASE` and `LCASE`.
pub(super) fn case_variants() -> &'static [(char, char)] {
    static PAIRS: OnceLock<Vec<(char, char)>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = BTreeSet::new();
        for map in [
            |c: char| c.to_lowercase().collect::<Vec<_>>(),
            |c: char| c.to_uppercase().collect(),
        ] {
            let mut classes = BTreeMap::<Vec<char>, BTreeSet<char>>::new();
            for c in '\0'..=char::MAX {
                let image = map(c);
                if image != [c] {
                    // Characters that map to themselves join when another one
                    // maps to them.
                    let fixed = image.iter().copied().filter(|&k| image == map(k));
                    let members: Vec<_> = fixed.chain([c]).collect();
                    classes.entry(image).or_default().extend(members);
                }
            }
            for class in classes.values() {
                for &a in class {
                    pairs.extend(class.iter().filter(|&&b| a != b).map(|&b| (a, b)));
                }
            }
        }
        pairs.into_iter().collect()
    })
}

// Ask for the general category explicitly, without accepting aliases,
// scripts or other Unicode properties from a surface syntax.
fn category(name: &str) -> ClassUnicode {
    let node = ast::Ast::class_unicode(ast::ClassUnicode {
        span: ast::Span::splat(ast::Position::new(0, 1, 1)),
        negated: false,
        kind: ast::ClassUnicodeKind::NamedValue {
            op: ast::ClassUnicodeOpKind::Equal,
            name: "gc".into(),
            value: name.into(),
        },
    });
    let hir = Translator::new()
        .translate("", &node)
        .expect("XSD category");
    match hir.into_kind() {
        HirKind::Class(Class::Unicode(set)) => set,
        // The HIR constructor turns singleton classes (Zl, Zp) into literals.
        HirKind::Literal(lit) => {
            let s = std::str::from_utf8(&lit.0).expect("Unicode category");
            ClassUnicode::new(s.chars().map(|c| Range::new(c, c)))
        }
        _ => unreachable!("nonempty Unicode category"),
    }
}

fn ranges(pairs: &[(char, char)]) -> ClassUnicode {
    ClassUnicode::new(pairs.iter().map(|&(a, b)| Range::new(a, b)))
}

// XML 1.0 (Fifth Edition), productions [4] and [4a], including colon.
fn name_char(continuation: bool) -> ClassUnicode {
    let mut set = ranges(&[
        (':', ':'),
        ('A', 'Z'),
        ('_', '_'),
        ('a', 'z'),
        ('\u{c0}', '\u{d6}'),
        ('\u{d8}', '\u{f6}'),
        ('\u{f8}', '\u{2ff}'),
        ('\u{370}', '\u{37d}'),
        ('\u{37f}', '\u{1fff}'),
        ('\u{200c}', '\u{200d}'),
        ('\u{2070}', '\u{218f}'),
        ('\u{2c00}', '\u{2fef}'),
        ('\u{3001}', '\u{d7ff}'),
        ('\u{f900}', '\u{fdcf}'),
        ('\u{fdf0}', '\u{fffd}'),
        ('\u{10000}', '\u{effff}'),
    ]);
    if continuation {
        set.union(&ranges(&[
            ('-', '.'),
            ('0', '9'),
            ('\u{b7}', '\u{b7}'),
            ('\u{300}', '\u{36f}'),
            ('\u{203f}', '\u{2040}'),
        ]));
    }
    set
}
