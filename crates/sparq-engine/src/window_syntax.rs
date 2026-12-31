//! Window functions written in the query, with the `OVER` syntax of SQL. SPARQL has no such
//! syntax, so only [`query_over`] and [`query_over_with_budget`] read it.
//!
//! ```text
//! SELECT ?emp ?sales (RANK() OVER (PARTITION BY ?dept ORDER BY DESC(?sales)) AS ?rank)
//!        (SUM(?sales) OVER w AS ?total)
//! WHERE { ?emp :dept ?dept ; :sales ?sales }
//! WINDOW w AS (ORDER BY ?sales ROWS UNBOUNDED PRECEDING)
//! ORDER BY ?rank
//! ```
//!
//! * Functions: `ROW_NUMBER()`, `RANK()`, `DENSE_RANK()`, `NTILE(n)`,
//!   `LAG(expression[, n[, default]])`, `LEAD(…)`, `COUNT(*)`, and `COUNT`, `SUM`, `AVG`, `MIN`
//!   and `MAX` of an expression.
//! * `PARTITION BY` and `ORDER BY` take variables and expressions, with or without commas.
//!   `DESC(?x)` and `?x DESC` mean the same. The order is that of the query's own `ORDER BY`.
//! * An aggregate reads the rows of its frame: `ROWS` or `RANGE`, then `BETWEEN … AND …` or
//!   one bound, which ends at the current row. Without a frame it reads the rows up to the
//!   current one and those that tie with it, so the whole partition if there is no `ORDER BY`.
//! * A window sees the solutions after `GROUP BY` and `HAVING`, and before `DISTINCT` and
//!   `LIMIT`. It can stand anywhere in an expression of `SELECT`, `ORDER BY` or `BIND`, also in
//!   a subquery. To filter by a window, put it in a subquery. A window can't stand inside
//!   another one, but it can read the variable of an earlier one.
//!
//! Every window becomes a call of the function [`OVER`] before the ordinary parser reads the
//! query. In the parsed query each call then gets a group of its own, which
//! `exec::over` evaluates.

use std::ops::{Range, RangeInclusive};

use oxrdf::Variable;
use spargebra::algebra::{
    AggregateExpression, Expression, Function, GraphPattern, OrderExpression,
};
use spargebra::term::{NamedNode, NamedNodePattern};
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;

use crate::algebra_walk::{all_expr, all_pattern, children_mut, Visitor};
use crate::window::{validate_frame, FrameBound, FrameUnit, WindowFrame};
use crate::{PreparedQuery, QueryBudget, QueryResult};

/// Names the call that stands for a window, and the group that computes it.
pub(crate) const OVER: &str = "urn:sparq:over";

/// Each window makes the pattern two levels deeper, and many walks over it are recursive.
const MAX_WINDOWS: usize = 50;

/// `exec::over` evaluates a chain of windows, as in one `SELECT`, without recursion. Each chain
/// needs stack beyond what the parser allows for.
const MAX_CHAINS: usize = 20;

/// [`crate::query`] with [window functions](self) in the query. A query without `OVER` runs
/// unchanged.
pub fn query_over(graph: &Graph, sparql: &str) -> Result<QueryResult, String> {
    query_over_with_budget(graph, sparql, &QueryBudget::unlimited())
}

/// [`query_over`] under a cooperative [`QueryBudget`].
pub fn query_over_with_budget(
    graph: &Graph,
    sparql: &str,
    budget: &QueryBudget,
) -> Result<QueryResult, String> {
    let source = Source::new(sparql);
    if !source.tokens.iter().any(|token| token.is("OVER")) {
        return crate::query_with_budget(graph, sparql, budget);
    }
    let rewritten = source.rewrite()?;
    let (mut query, versions) = crate::parse_versioned_query(SparqlParser::new(), &rewritten)
        .map_err(|error| error.to_string())?;
    let (Query::Select { pattern, .. }
    | Query::Construct { pattern, .. }
    | Query::Describe { pattern, .. }
    | Query::Ask { pattern, .. }) = &mut query;
    Lift {
        names: source.fresh_name(),
        windows: 0,
        chains: 0,
        star: None,
    }
    .pattern(pattern)?;
    let prepared = PreparedQuery::from_query_with_versions(query, versions)?.optimize();
    crate::query_prepared_with_budget(graph, &prepared, budget)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverFunction {
    RowNumber,
    Rank,
    DenseRank,
    Ntile(u64),
    Lag(u64),
    Lead(u64),
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

impl OverFunction {
    /// `number` is the second argument of `LAG` and `LEAD`, and the argument of `NTILE`.
    fn named(name: &str, number: u64) -> Option<Self> {
        Some(match name {
            "ROW_NUMBER" => Self::RowNumber,
            "RANK" => Self::Rank,
            "DENSE_RANK" => Self::DenseRank,
            "NTILE" if number > 0 => Self::Ntile(number),
            "LAG" => Self::Lag(number),
            "LEAD" => Self::Lead(number),
            "COUNT" => Self::Count,
            "SUM" => Self::Sum,
            "AVG" => Self::Avg,
            "MIN" => Self::Min,
            "MAX" => Self::Max,
            _ => return None,
        })
    }

    pub(crate) fn is_aggregate(self) -> bool {
        matches!(
            self,
            Self::Count | Self::Sum | Self::Avg | Self::Min | Self::Max
        )
    }

    /// How many expressions it reads. `COUNT(*)` reads none, and `LAG` may have a default.
    fn values(self) -> RangeInclusive<usize> {
        match self {
            Self::RowNumber | Self::Rank | Self::DenseRank | Self::Ntile(_) => 0..=0,
            Self::Lag(_) | Self::Lead(_) => 1..=2,
            Self::Count => 0..=1,
            Self::Sum | Self::Avg | Self::Min | Self::Max => 1..=1,
        }
    }
}

/// What a window computes. The arguments of its call are this as a string, `values` expressions
/// that the function reads, `partition` keys, and one key for each entry of `descending`.
#[derive(Debug, PartialEq)]
pub(crate) struct Over {
    pub(crate) function: OverFunction,
    pub(crate) values: usize,
    pub(crate) partition: usize,
    pub(crate) descending: Vec<bool>,
    pub(crate) frame: WindowFrame,
}

impl Over {
    /// Reads the string that [`Source::call`] writes.
    fn read(text: &str) -> Option<Self> {
        let mut words = text.splitn(6, ' ');
        let mut word = || words.next();
        let (name, number) = (word()?, word()?.parse().ok()?);
        Some(Self {
            function: OverFunction::named(name, number)?,
            values: word()?.parse().ok()?,
            partition: word()?.parse().ok()?,
            descending: word()?
                .strip_prefix('.')?
                .chars()
                .map(|c| c == '-')
                .collect(),
            frame: parse_frame(word()?).ok()?,
        })
    }

    /// The window that the call `expression` stands for, and its other arguments.
    pub(crate) fn of(expression: &Expression) -> Option<(Self, &[Expression])> {
        let Expression::FunctionCall(Function::Custom(name), args) = expression else {
            return None;
        };
        let (Expression::Literal(text), args) = args.split_first()? else {
            return None;
        };
        let over = Self::read(text.value()).filter(|_| name.as_str() == OVER)?;
        let keys = args
            .len()
            .checked_sub(over.values)?
            .checked_sub(over.partition)?;
        let fits = keys == over.descending.len() && over.function.values().contains(&over.values);
        fits.then_some((over, args))
    }
}

// ---- The text of the query ------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A keyword, a prefixed name or a number.
    Word,
    Variable,
    Iri,
    Other,
}

#[derive(Debug)]
struct Token<'a> {
    kind: Kind,
    at: usize,
    text: &'a str,
}

impl Token<'_> {
    fn is(&self, keyword: &str) -> bool {
        self.kind == Kind::Word && self.text.eq_ignore_ascii_case(keyword)
    }

    fn end(&self) -> usize {
        self.at + self.text.len()
    }
}

/// Splits a query into tokens, without comments. It never fails: the parser reports mistakes.
fn tokenize(source: &str) -> Vec<Token<'_>> {
    fn run(rest: &str, from: usize, part: impl Fn(char) -> bool) -> usize {
        rest[from..]
            .find(|c| !part(c))
            .map_or(rest.len(), |end| from + end)
    }
    let word = |c: char| c.is_alphanumeric() || "_:.%@".contains(c);
    let mut tokens = Vec::new();
    let mut at = 0;
    while let Some(first) = source[at..].chars().next() {
        let rest = &source[at..];
        let (kind, len) = match first {
            '#' => {
                at += rest.find(['\n', '\r']).unwrap_or(rest.len());
                continue;
            }
            '"' | '\'' => (Kind::Other, string_length(rest)),
            '<' => match rest.find(|c: char| c <= ' ' || ">\"{}|^`\\".contains(c)) {
                Some(end) if rest[end..].starts_with('>') => (Kind::Iri, end + 1),
                _ => (Kind::Other, 1),
            },
            '?' | '$' => match run(rest, 1, |c| c.is_alphanumeric() || c == '_') {
                1 => (Kind::Other, 1),
                end => (Kind::Variable, end),
            },
            c if word(c) => {
                // A prefixed name may also hold `-` and escaped characters.
                let mut end = run(rest, 0, word);
                while rest[..end].contains(':') && rest[end..].starts_with(['-', '\\']) {
                    let escaped = rest[end + 1..]
                        .chars()
                        .next()
                        .filter(|_| rest[end..].starts_with('\\'));
                    end = run(rest, end + 1 + escaped.map_or(0, char::len_utf8), word);
                }
                (Kind::Word, end)
            }
            c => (Kind::Other, c.len_utf8()),
        };
        if !first.is_whitespace() {
            tokens.push(Token {
                kind,
                at,
                text: &rest[..len],
            });
        }
        at += len;
    }
    tokens
}

/// The length of the string literal that `rest` starts with.
fn string_length(rest: &str) -> usize {
    let quote = &rest[..1];
    let long = quote.repeat(3);
    let quote = if rest.starts_with(&long) {
        long.as_str()
    } else {
        quote
    };
    let mut at = quote.len();
    while at < rest.len() && !rest[at..].starts_with(quote) {
        at += usize::from(rest[at..].starts_with('\\'));
        at += rest[at..].chars().next().map_or(0, char::len_utf8);
    }
    (at + quote.len()).min(rest.len())
}

/// Token positions of a window: the keys of `PARTITION BY` and of `ORDER BY`, and its frame.
struct Spec {
    partition: Vec<Range<usize>>,
    order: Vec<(Range<usize>, bool)>,
    frame: String,
}

struct Source<'a> {
    text: &'a str,
    tokens: Vec<Token<'a>>,
    /// The closing bracket of every opening bracket.
    closing: Vec<Option<usize>>,
    /// The innermost `{` that each token stands in.
    group: Vec<Option<usize>>,
    /// The `WINDOW` clauses, and what they name in which group.
    clauses: Vec<Range<usize>>,
    named: Vec<(Option<usize>, &'a str, Range<usize>)>,
}

impl<'a> Source<'a> {
    fn new(text: &'a str) -> Self {
        let tokens = tokenize(text);
        let mut closing = vec![None; tokens.len()];
        let mut group = Vec::with_capacity(tokens.len());
        let mut open: Vec<usize> = Vec::new();
        for (i, token) in tokens.iter().enumerate() {
            if token.kind == Kind::Other && [")", "}", "]"].contains(&token.text) {
                if let Some(start) = open.pop() {
                    closing[start] = Some(i);
                }
            }
            group.push(
                open.iter()
                    .rfind(|&&start| tokens[start].text == "{")
                    .copied(),
            );
            if token.kind == Kind::Other && ["(", "{", "["].contains(&token.text) {
                open.push(i);
            }
        }
        let mut source = Self {
            text,
            tokens,
            closing,
            group,
            clauses: Vec::new(),
            named: Vec::new(),
        };
        for start in 0..source.tokens.len() {
            if !source.word(start, "WINDOW") {
                continue;
            }
            // WINDOW name AS (…), name AS (…)
            let mut at = start;
            while let (Some(name), true, Some(end)) = (
                source.tokens.get(at + 1),
                source.word(at + 2, "AS"),
                source.bracket(at + 3),
            ) {
                source
                    .named
                    .push((source.group[start], name.text, at + 4..end));
                at = end + 1;
                if !source.other(at, ",") {
                    break;
                }
            }
            if at > start {
                source.clauses.push(start..at);
            }
        }
        source
    }

    /// A start for variable names that the query doesn't use.
    fn fresh_name(&self) -> String {
        let mut name = String::from("over");
        while self.text.contains(&name) {
            name.push('_');
        }
        name
    }

    fn word(&self, at: usize, keyword: &str) -> bool {
        self.tokens.get(at).is_some_and(|token| token.is(keyword))
    }

    fn other(&self, at: usize, text: &str) -> bool {
        self.tokens
            .get(at)
            .is_some_and(|token| token.kind == Kind::Other && token.text == text)
    }

    /// The `)` that belongs to a `(` at this position.
    fn bracket(&self, at: usize) -> Option<usize> {
        self.other(at, "(").then(|| self.closing[at])?
    }

    /// The position after the token or the bracket at `at`.
    fn after(&self, at: usize) -> usize {
        self.closing[at].unwrap_or(at) + 1
    }

    fn rewrite(&self) -> Result<String, String> {
        let mut out = String::with_capacity(self.text.len());
        self.write(0..self.tokens.len(), &mut out)?;
        Ok(out)
    }

    /// The line breaks of a part of the text. Error messages name lines.
    fn lines(&self, text: Range<usize>) -> String {
        "\n".repeat(self.text[text].matches('\n').count())
    }

    /// Copies tokens, with a call for every window.
    fn write(&self, range: Range<usize>, out: &mut String) -> Result<(), String> {
        let mut at = range.start;
        while at < range.end {
            let token = &self.tokens[at];
            let last = at.checked_sub(1).map_or(0, |last| self.tokens[last].end());
            if last < token.at && (at > range.start || at == 0) {
                out.push_str(&(self.lines(last..token.at) + " "));
            }
            if let Some(clause) = self.clauses.iter().find(|clause| clause.start == at) {
                at = clause.end;
                out.push_str(&self.lines(token.at..self.tokens[at - 1].end()));
                continue;
            }
            if let Some(end) = self.window(at) {
                self.call(at, end, out)?;
                at = end;
                continue;
            }
            // `SELECT * (… AS ?x)` is no SPARQL. `Lift` puts the variables in place of `*`.
            let select = at.checked_sub(1).is_some_and(|last| {
                self.word(last, "SELECT")
                    || last > 0
                        && self.word(last - 1, "SELECT")
                        && ["DISTINCT", "REDUCED"]
                            .iter()
                            .any(|word| self.word(last, word))
            });
            if select && self.other(at, "*") && self.other(at + 1, "(") {
                out.push_str(&format!("(<{OVER}>() AS ?{}star)", self.fresh_name()));
            } else {
                out.push_str(token.text);
            }
            at += 1;
        }
        Ok(())
    }

    /// The end of the window whose function name is at `at`.
    fn window(&self, at: usize) -> Option<usize> {
        let over = self
            .bracket(at + 1)
            .filter(|_| self.tokens[at].kind == Kind::Word)?
            + 1;
        if !self.word(over, "OVER") {
            return None;
        }
        let name = self
            .tokens
            .get(over + 1)
            .filter(|token| token.kind == Kind::Word);
        self.bracket(over + 1)
            .map(|end| end + 1)
            .or(name.map(|_| over + 2))
    }

    fn call(&self, start: usize, end: usize, out: &mut String) -> Result<(), String> {
        let name = self.tokens[start].text.to_ascii_uppercase();
        let over = self.after(start + 1);
        let mut args = self.pieces(start + 2..over - 1);
        let mut number = 1;
        let allowed = match name.as_str() {
            "ROW_NUMBER" | "RANK" | "DENSE_RANK" => 0..=0,
            "LAG" | "LEAD" => 1..=3,
            _ => 1..=1,
        };
        let function = OverFunction::named(&name, 1).ok_or_else(|| {
            format!("OVER: {name} is no window function (ROW_NUMBER, RANK, DENSE_RANK, NTILE, LAG, LEAD, COUNT, SUM, AVG, MIN, MAX)")
        })?;
        if !allowed.contains(&args.len()) {
            return Err(match allowed.end() {
                0 => format!("OVER: {name} takes empty args, '()'"),
                1 => format!("OVER: {name} takes one argument"),
                _ => format!("OVER: {name} takes an expression, a number of rows and a default"),
            });
        }
        if args.iter().any(|arg| self.word(arg.start, "DISTINCT")) {
            return Err(format!("OVER: {name} over a window does not take DISTINCT"));
        }
        let count = match function {
            OverFunction::Ntile(_) => Some(0),
            OverFunction::Lag(_) | OverFunction::Lead(_) => (args.len() > 1).then_some(1),
            _ => None,
        };
        if let Some(position) = count {
            let arg = args.remove(position);
            let token = (arg.len() == 1).then_some(self.tokens[arg.start].text);
            number = token
                .and_then(|text| text.parse().ok())
                .filter(|&n| n > 0 || position > 0)
                .ok_or_else(|| {
                    format!(
                        "OVER: {name} takes a whole number, not `{}`",
                        self.plain(arg)
                    )
                })?;
        }
        if function == OverFunction::Count && args[0].len() == 1 && self.other(args[0].start, "*") {
            args.clear();
        }

        let spec = if self.other(over + 1, "(") {
            over + 2..end - 1
        } else {
            let wanted = (self.group[start], self.tokens[over + 1].text);
            let named = self
                .named
                .iter()
                .find(|(group, name, _)| (*group, *name) == wanted);
            named
                .ok_or_else(|| format!("OVER: the window {} is not defined", wanted.1))?
                .2
                .clone()
        };
        if (start + 2..over - 1)
            .chain(spec.clone())
            .any(|at| self.window(at).is_some())
        {
            return Err("OVER: a window inside another one is not allowed. Give it a name first, `(… AS ?x)`, and use ?x".into());
        }
        let Spec {
            partition,
            order,
            frame,
        } = self.spec(spec)?;
        if !frame.is_empty() && !function.is_aggregate() {
            return Err(format!("OVER: only an aggregate has a frame, not {name}"));
        }
        // The rows before the current one, and those that tie with it.
        let frame = if frame.is_empty() {
            "RANGE UNBOUNDED PRECEDING"
        } else {
            &frame
        };
        parse_frame(frame)?;

        let mut call = format!(
            "<{OVER}>(\"{name} {number} {} {} .",
            args.len(),
            partition.len()
        );
        call.extend(
            order
                .iter()
                .map(|(_, descending)| if *descending { '-' } else { '+' }),
        );
        call.push_str(&format!(" {frame}\""));
        for arg in args
            .into_iter()
            .chain(partition)
            .chain(order.into_iter().map(|(key, _)| key))
        {
            call.push_str(", ");
            self.write(arg, &mut call)?;
        }
        call.push(')');
        out.push_str(&call);
        let lines = self.lines(self.tokens[start].at..self.tokens[end - 1].end());
        out.push_str(&lines[call.matches('\n').count().min(lines.len())..]);
        Ok(())
    }

    /// The parts between the commas. No tokens are no parts.
    fn pieces(&self, range: Range<usize>) -> Vec<Range<usize>> {
        let mut pieces = Vec::new();
        let (mut start, mut at) = (range.start, range.start);
        while at < range.end {
            if self.other(at, ",") {
                pieces.push(start..at);
                start = at + 1;
            }
            at = self.after(at);
        }
        if !range.is_empty() {
            pieces.push(start..range.end);
        }
        pieces
    }

    /// The tokens as one line.
    fn plain(&self, range: Range<usize>) -> String {
        self.tokens[range]
            .iter()
            .map(|token| token.text)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn spec(&self, range: Range<usize>) -> Result<Spec, String> {
        let mut at = range.start;
        // Reads the keys after `keyword BY`, up to one of the words in `stop`.
        let mut clause = |keyword: &str, stop: &[&str]| -> Result<Vec<_>, String> {
            if at >= range.end || !self.word(at, keyword) {
                return Ok(Vec::new());
            }
            let start = at + 2;
            if !self.word(at + 1, "BY") || start >= range.end {
                return Err(format!("OVER: {keyword} needs BY and at least one key"));
            }
            at = start;
            while at < range.end && !stop.iter().any(|word| self.word(at, word)) {
                at = self.after(at);
            }
            self.keys(start..at, keyword)
        };
        let partition = clause("PARTITION", &["ORDER", "ROWS", "RANGE"])?;
        let order = clause("ORDER", &["ROWS", "RANGE"])?;
        let frame = self.plain(at..range.end);
        if !frame.is_empty() && !self.word(at, "ROWS") && !self.word(at, "RANGE") {
            return Err(format!(
                "OVER: expected PARTITION BY, ORDER BY, ROWS or RANGE, found `{frame}`"
            ));
        }
        if !frame.is_empty() && order.is_empty() {
            return Err("OVER: a frame (ROWS or RANGE) needs ORDER BY".into());
        }
        Ok(Spec {
            partition: partition.into_iter().map(|(key, _)| key).collect(),
            order,
            frame,
        })
    }

    /// The keys of `PARTITION BY` or `ORDER BY`. Between commas there is either a list as in
    /// SPARQL, `?a DESC(?b)`, or one key as in SQL, `?a + ?b DESC`.
    fn keys(&self, range: Range<usize>, clause: &str) -> Result<Vec<(Range<usize>, bool)>, String> {
        let direction = |at: usize| match clause {
            "ORDER" if self.word(at, "DESC") => Some(true),
            "ORDER" if self.word(at, "ASC") => Some(false),
            _ => None,
        };
        let mut keys = Vec::new();
        for piece in self.pieces(range) {
            let mut list = Vec::new();
            let mut at = piece.start;
            while at < piece.end {
                let before = direction(at).filter(|_| self.other(at + 1, "("));
                let start = at + usize::from(before.is_some());
                at = match self.tokens[start].kind {
                    Kind::Variable => start + 1,
                    Kind::Word | Kind::Iri if self.other(start + 1, "(") => self.after(start + 1),
                    _ if self.other(start, "(") => self.after(start),
                    _ => break,
                };
                let behind = direction(at).filter(|_| {
                    before.is_none()
                        && at < piece.end
                        && (at + 1 == piece.end || !self.other(at + 1, "("))
                });
                list.push((start..at, before.or(behind).unwrap_or(false)));
                at += usize::from(behind.is_some());
            }
            if at < piece.end || piece.is_empty() {
                let last = direction(piece.end.saturating_sub(1)).filter(|_| !piece.is_empty());
                let key = piece.start..piece.end - usize::from(last.is_some());
                if key.is_empty() {
                    return Err(format!("OVER: an empty key in {clause} BY"));
                }
                list = vec![(key, last.unwrap_or(false))];
            }
            keys.extend(list);
        }
        Ok(keys)
    }
}

fn parse_frame(text: &str) -> Result<WindowFrame, String> {
    let bound = |words: &[&str]| match words {
        ["UNBOUNDED", "PRECEDING"] => Some(FrameBound::UnboundedPreceding),
        ["UNBOUNDED", "FOLLOWING"] => Some(FrameBound::UnboundedFollowing),
        ["CURRENT", "ROW"] => Some(FrameBound::CurrentRow),
        [n, "PRECEDING"] => n.parse().ok().map(FrameBound::Preceding),
        [n, "FOLLOWING"] => n.parse().ok().map(FrameBound::Following),
        _ => None,
    };
    let upper = text.to_ascii_uppercase();
    let words: Vec<&str> = upper.split(' ').collect();
    let unit = if words[0] == "ROWS" {
        FrameUnit::Rows
    } else {
        FrameUnit::Range
    };
    let (start, end) = match &words[1..] {
        ["BETWEEN", bounds @ ..] => {
            let and = bounds
                .iter()
                .position(|word| *word == "AND")
                .unwrap_or(bounds.len());
            (
                bound(&bounds[..and]),
                bound(bounds.get(and + 1..).unwrap_or(&[])),
            )
        }
        start => (bound(start), Some(FrameBound::CurrentRow)),
    };
    let (Some(start), Some(end)) = (start, end) else {
        return Err(format!("OVER: `{text}` is no frame (a bound is UNBOUNDED PRECEDING, n PRECEDING, CURRENT ROW, n FOLLOWING or UNBOUNDED FOLLOWING)"));
    };
    let frame = WindowFrame { unit, start, end };
    validate_frame(&frame)?;
    Ok(frame)
}

// ---- The parsed query -----------------------------------------------------------

/// Gives every window call a group of its own below the expression that uses it.
struct Lift {
    names: String,
    windows: usize,
    chains: usize,
    /// The variables of a `SELECT *` that also has expressions, until its projection is reached.
    star: Option<Vec<Variable>>,
}

/// Stops at a window call.
struct NoWindow;

impl Visitor for NoWindow {
    fn expression(&mut self, expression: &Expression) -> bool {
        !is_call(expression)
    }
}

fn is_call(expression: &Expression) -> bool {
    matches!(expression, Expression::FunctionCall(Function::Custom(name), _) if name.as_str() == OVER)
}

fn refuse(free_of_windows: bool) -> Result<(), String> {
    if free_of_windows {
        return Ok(());
    }
    Err("OVER is allowed in SELECT, ORDER BY and BIND, also in a subquery, but not in FILTER, HAVING, an aggregate, EXISTS, LATERAL or SERVICE".into())
}

fn is_grouped(pattern: &GraphPattern) -> bool {
    match pattern {
        GraphPattern::Group { .. } => true,
        // HAVING, and VALUES after the query.
        GraphPattern::Filter { inner, .. } | GraphPattern::Join { left: inner, .. } => {
            is_grouped(inner)
        }
        _ => false,
    }
}

/// Whether only `BIND`s are between this place and the next window below.
fn continues_chain(mut below: &GraphPattern) -> bool {
    while let GraphPattern::Extend { inner, .. } = below {
        below = inner;
    }
    matches!(below, GraphPattern::Service { name, .. } if is_window(name))
}

/// Whether this endpoint stands for a window, whose rows come from the pattern inside.
pub(crate) fn is_window(name: &NamedNodePattern) -> bool {
    matches!(name, NamedNodePattern::NamedNode(name) if name.as_str() == OVER)
}

impl Lift {
    fn pattern(&mut self, pattern: &mut GraphPattern) -> Result<(), String> {
        use GraphPattern as G;
        match pattern {
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } => Ok(()),
            G::Join { left, right } | G::Union { left, right } | G::Minus { left, right } => {
                self.pattern(left)?;
                self.pattern(right)
            }
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                refuse(
                    expression
                        .as_ref()
                        .is_none_or(|e| all_expr(e, &mut NoWindow)),
                )?;
                self.pattern(left)?;
                self.pattern(right)
            }
            G::Lateral { left, right } => {
                refuse(all_pattern(right, &mut NoWindow))?;
                self.pattern(left)
            }
            G::Service { inner, .. } => refuse(all_pattern(inner, &mut NoWindow)),
            G::Filter { expr, inner } => {
                refuse(all_expr(expr, &mut NoWindow))?;
                self.pattern(inner)
            }
            G::Group {
                inner, aggregates, ..
            } => {
                refuse(aggregates.iter().all(|(_, aggregate)| match aggregate {
                    AggregateExpression::CountSolutions { .. } => true,
                    AggregateExpression::FunctionCall { expr, .. } => all_expr(expr, &mut NoWindow),
                }))?;
                self.pattern(inner)?;
                // COUNT(DISTINCT *) compares whole solutions.
                let whole = |a: &(_, _)| {
                    matches!(a.1, AggregateExpression::CountSolutions { distinct: true })
                };
                if aggregates.iter().any(whole) {
                    let variables = self.visible(inner);
                    **inner = G::Project {
                        inner: Box::new(take(inner)),
                        variables,
                    };
                }
                Ok(())
            }
            G::Graph { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::Slice { inner, .. } => self.pattern(inner),
            G::Extend {
                inner,
                variable,
                expression,
            } => {
                self.pattern(inner)?;
                if variable.as_str().strip_prefix(&self.names) == Some("star") {
                    if is_grouped(inner) {
                        return Err("SELECT * is not allowed with GROUP BY".into());
                    }
                    self.star = Some(self.visible(inner));
                    *pattern = take(inner);
                    return Ok(());
                }
                self.expression(expression, inner)
            }
            G::OrderBy { inner, expression } => {
                self.pattern(inner)?;
                expression.iter_mut().try_for_each(|key| {
                    let (OrderExpression::Asc(key) | OrderExpression::Desc(key)) = key;
                    self.expression(key, inner)
                })
            }
            G::Project { inner, variables } => {
                self.pattern(inner)?;
                if let Some(all) = self.star.take() {
                    // `*` comes first.
                    drop(variables.splice(..1, all));
                }
                Ok(())
            }
        }
    }

    /// The variables in scope that the query itself names.
    fn visible(&self, pattern: &GraphPattern) -> Vec<Variable> {
        let mut all = Vec::new();
        pattern.on_in_scope_variable(|v| all.push(v.clone()));
        all.retain(|v| !v.as_str().starts_with(&self.names));
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Replaces the window calls in `expression` by variables that `below` then binds.
    fn expression(
        &mut self,
        expression: &mut Expression,
        below: &mut GraphPattern,
    ) -> Result<(), String> {
        if let Expression::Exists(pattern) = expression {
            return refuse(all_pattern(pattern, &mut NoWindow));
        }
        for part in children_mut(expression) {
            self.expression(part, below)?;
        }
        if is_call(expression) {
            let variable = Variable::new_unchecked(format!("{}{}", self.names, self.windows));
            self.windows += 1;
            self.chains += usize::from(!continues_chain(below));
            if self.windows > MAX_WINDOWS || self.chains > MAX_CHAINS {
                return Err(format!(
                    "OVER: a query can have {MAX_WINDOWS} windows, in {MAX_CHAINS} places (a SELECT or a BIND)"
                ));
            }
            let call = std::mem::replace(expression, Expression::Variable(variable.clone()));
            *below = GraphPattern::Service {
                name: NamedNodePattern::NamedNode(NamedNode::new_unchecked(OVER)),
                inner: Box::new(GraphPattern::Extend {
                    inner: Box::new(take(below)),
                    variable,
                    expression: call,
                }),
                silent: false,
            };
        }
        Ok(())
    }
}

fn take(pattern: &mut GraphPattern) -> GraphPattern {
    std::mem::replace(
        pattern,
        GraphPattern::Bgp {
            patterns: Vec::new(),
        },
    )
}
