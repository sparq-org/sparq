//! Functions of a stored term's text or kind, read from the dictionary without building the
//! term.
//!
//! Unsupported operands, including arguments of the wrong type, go back to the general
//! evaluator. Only that evaluator decides which error the expression gives.
use super::compiled::{captured_literal, stored_operand};
use super::*;
use spargebra::algebra::Function as F;
use std::borrow::Cow;

/// A string literal: its value and the dictionary's language slot, which carries any base
/// direction the way `str_lit` does.
struct Text<'a> {
    value: Cow<'a, str>,
    lang: Option<&'a str>,
}

impl<'a> Text<'a> {
    fn simple(value: impl Into<Cow<'a, str>>) -> Self {
        Text {
            value: value.into(),
            lang: None,
        }
    }

    /// The value of a literal without a language tag.
    fn untagged(self) -> Option<Cow<'a, str>> {
        self.lang.is_none().then_some(self.value)
    }

    /// The part of the value between two byte offsets.
    fn slice(self, range: std::ops::Range<usize>) -> Self {
        let value = match self.value {
            Cow::Borrowed(value) => Cow::Borrowed(&value[range]),
            Cow::Owned(mut value) => {
                value.truncate(range.end);
                value.drain(..range.start);
                Cow::Owned(computed_strings::compact(value))
            }
        };
        Text { value, ..self }
    }
}

// All new strings come from these five constructors or Text::slice on owned text. The two whose
// result can be long decline then: only the general evaluator counts such a string.

/// A stored IRI's two pieces as one text.
#[inline]
fn joined(prefix: &str, suffix: &str) -> Option<String> {
    let bytes = prefix.len() + suffix.len();
    if !computed_strings::transient(bytes) {
        return None;
    }
    let mut text = String::with_capacity(bytes);
    text.push_str(prefix);
    text.push_str(suffix);
    Some(text)
}

/// The text of an integer that its ID holds.
fn integer_text(id: Id) -> String {
    (id - dict::INLINE_BASE).to_string()
}

fn change_case(value: &str, f: &F) -> Option<String> {
    // A case mapping at most triples a character's UTF-8 length.
    if !computed_strings::transient(value.len().saturating_mul(3)) {
        return None;
    }
    #[cfg(test)]
    CASE_CHANGES.set(CASE_CHANGES.get() + 1);
    Some(match f {
        F::LCase => value.to_lowercase(),
        _ => value.to_uppercase(),
    })
}

fn to_value(text: Text) -> Value {
    lit_with_lang(text.value.into_owned(), text.lang)
}

fn to_term(f: &F, value: Cow<str>) -> Term {
    match f {
        F::Datatype => Term::NamedNode(oxrdf::NamedNode::new_unchecked(value)),
        _ => Term::Literal(Literal::new_simple_literal(value)),
    }
}

/// These functions look through calls in their arguments for text. After a failed walk,
/// the evaluator can skip further attempts until it leaves the chain.
pub(super) fn walks(f: &F) -> bool {
    matches!(
        f,
        F::LCase
            | F::UCase
            | F::SubStr
            | F::StrBefore
            | F::StrAfter
            | F::Contains
            | F::StrStarts
            | F::StrEnds
            | F::LangMatches
            | F::Regex
            | F::StrLen
    )
}

/// An expression whose value is a string literal.
fn text<'a>(graph: &'a Graph, row: &[Id], e: &'a CompiledExpr) -> Option<Text<'a>> {
    read(graph, row, e, false)
}

/// An expression whose value is a string literal without a language tag.
fn plain_text<'a>(graph: &'a Graph, row: &[Id], e: &'a CompiledExpr) -> Option<Cow<'a, str>> {
    read(graph, row, e, true)?.untagged()
}

/// A stored or constant text. A long one counts as rows. Once the query must stop, the general
/// evaluator takes over and fails.
#[inline]
fn counted(value: &str) -> Option<&str> {
    (!budget::stop_after_text(value.len())).then_some(value)
}

/// `plain` stops as soon as the result is known to keep a language tag.
/// STRBEFORE and STRAFTER must first check whether the substring matches.
fn read<'a>(graph: &'a Graph, row: &[Id], e: &'a CompiledExpr, plain: bool) -> Option<Text<'a>> {
    #[cfg(test)]
    READS.set(READS.get() + 1);
    match e {
        CompiledExpr::Literal(l, _) if l.datatype() == xsd::STRING => {
            Some(Text::simple(counted(l.value())?))
        }
        CompiledExpr::Captured(term) => captured_literal(term)
            .filter(|l| l.datatype() == xsd::STRING)
            .and_then(|l| Some(Text::simple(counted(l.value())?))),
        CompiledExpr::Var(_) => match graph.dict().term_parts(stored_operand(row, e)?) {
            dict::TermParts::Lit {
                value,
                lang: Some(lang),
                ..
            } if !plain => Some(Text {
                value: counted(value)?.into(),
                lang: Some(lang),
            }),
            dict::TermParts::Lit {
                value,
                datatype,
                lang: None,
            } if datatype == xsd::STRING.as_str() => Some(Text::simple(counted(value)?)),
            _ => None,
        },
        CompiledExpr::FunctionCall(f, args) => text_call(graph, row, f, args, plain),
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static MATERIALIZED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CASE_CHANGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Leave operand validation to the evaluator under either capacity limit.
#[inline]
pub(super) fn enabled() -> bool {
    #[cfg(test)]
    if DISABLED.get() {
        return false;
    }
    !budget::evaluation_capacity_active()
}

/// Whether two arguments may be compared: the second has no tag, or the tag of the first.
fn compatible(whole: &Text, part: &Text) -> bool {
    part.lang.is_none() || part.lang == whole.lang
}

fn text_call<'a>(
    graph: &'a Graph,
    row: &[Id],
    f: &F,
    args: &'a [CompiledExpr],
    plain: bool,
) -> Option<Text<'a>> {
    let [arg, rest @ ..] = args else { return None };
    match f {
        F::Str => {
            if let Some(id) = inline(row, arg) {
                return Some(Text::simple(integer_text(id)));
            }
            match graph.dict().term_parts(stored_operand(row, arg)?) {
                dict::TermParts::Iri { prefix, suffix } => {
                    Some(Text::simple(joined(prefix, suffix)?))
                }
                dict::TermParts::Lit { value, .. } => Some(Text::simple(counted(value)?)),
                _ => None,
            }
        }
        F::Lang => match kind(graph, row, arg)? {
            Kind::InlineInteger => Some(Text::simple("")),
            Kind::Literal { lang, .. } => {
                Some(Text::simple(lang.map_or("", |l| dict::split_lang_dir(l).0)))
            }
            _ => None,
        },
        F::LCase | F::UCase => {
            let Text { value, lang } = read(graph, row, arg, plain)?;
            Some(Text {
                value: change_case(&value, f)?.into(),
                lang,
            })
        }
        F::SubStr => {
            let position = |e: &CompiledExpr| match e {
                CompiledExpr::Literal(l, _) if l.datatype() == xsd::INTEGER => {
                    l.value().parse::<i64>().ok()
                }
                _ => None,
            };
            let start = i128::from(position(rest.first()?)?);
            let end = match rest.get(1) {
                Some(len) => start + i128::from(position(len)?),
                None => i128::MAX,
            };
            let text = read(graph, row, arg, plain)?;
            // Where character `n` starts, counting from one.
            let offset = |n: i128| {
                let before = usize::try_from((n - 1).max(0)).unwrap_or(usize::MAX);
                text.value
                    .char_indices()
                    .nth(before)
                    .map_or(text.value.len(), |(i, _)| i)
            };
            let from = offset(start);
            let to = offset(end).max(from);
            Some(text.slice(from..to))
        }
        F::StrBefore | F::StrAfter => {
            let part = text(graph, row, rest.first()?)?;
            // Without a match the result has no tag, whatever this text has.
            let whole = text(graph, row, arg)?;
            if !compatible(&whole, &part) {
                return None;
            }
            let Some(at) = whole.value.find(&*part.value) else {
                return Some(Text::simple(""));
            };
            if plain && whole.lang.is_some() {
                return None;
            }
            let range = if matches!(f, F::StrBefore) {
                0..at
            } else {
                at + part.value.len()..whole.value.len()
            };
            Some(whole.slice(range))
        }
        _ => None,
    }
}

/// The ID of a variable's integer, if the ID itself holds it.
pub(super) fn inline(row: &[Id], e: &CompiledExpr) -> Option<Id> {
    match e {
        CompiledExpr::Var(Some(c)) if dict::is_inline(row[*c]) => Some(row[*c]),
        _ => None,
    }
}

/// What a type test asks of a term. `None` is not a stored term.
enum Kind<'a> {
    Iri,
    Blank,
    Literal {
        value: &'a str,
        datatype: &'a str,
        lang: Option<&'a str>,
    },
    InlineInteger,
}

fn kind<'a>(graph: &'a Graph, row: &[Id], e: &CompiledExpr) -> Option<Kind<'a>> {
    if inline(row, e).is_some() {
        return Some(Kind::InlineInteger);
    }
    Some(match graph.dict().term_parts(stored_operand(row, e)?) {
        dict::TermParts::Iri { .. } => Kind::Iri,
        dict::TermParts::Blank(_) => Kind::Blank,
        dict::TermParts::Lit {
            value,
            datatype,
            lang,
        } => Kind::Literal {
            value,
            datatype,
            lang,
        },
        dict::TermParts::Triple(_) => return None,
    })
}

/// The datatype IRI of a literal.
fn datatype<'a>(graph: &'a Graph, row: &[Id], args: &[CompiledExpr]) -> Option<&'a str> {
    match kind(graph, row, args.first()?)? {
        Kind::InlineInteger => Some(xsd::INTEGER.as_str()),
        // The slot decides, as it does when the dictionary builds the term.
        Kind::Literal {
            lang: Some(slot), ..
        } => Some(match dict::split_lang_dir(slot).1 {
            Some(_) => oxrdf::vocab::rdf::DIR_LANG_STRING.as_str(),
            None => oxrdf::vocab::rdf::LANG_STRING.as_str(),
        }),
        Kind::Literal { datatype, .. } => Some(datatype),
        _ => None,
    }
}

/// The text of a constant, whatever its datatype.
#[cfg(feature = "regex")]
fn constant(e: &CompiledExpr) -> Option<&str> {
    match e {
        CompiledExpr::Literal(l, _) => Some(l.value()),
        _ => None,
    }
}

/// Sorting and grouping can keep the text of a call without turning it into a term.
pub(super) enum Computed<'a> {
    Text(Cow<'a, str>, Option<&'a str>),
    Iri(&'a str),
    Value(Value),
}

impl From<Computed<'_>> for Value {
    #[inline]
    fn from(result: Computed<'_>) -> Value {
        #[cfg(test)]
        if matches!(result, Computed::Text(..) | Computed::Iri(_)) {
            MATERIALIZED.set(MATERIALIZED.get() + 1);
        }
        match result {
            Computed::Text(value, lang) => to_value(Text { value, lang }),
            Computed::Iri(iri) => Value::Term(to_term(&F::Datatype, iri.into())),
            Computed::Value(v) => v,
        }
    }
}

impl Computed<'_> {
    /// The vector already accounts for the value itself. Dictionary slices cost no extra space.
    pub(super) fn heap_bytes(&self) -> usize {
        match self {
            Self::Text(Cow::Owned(s), _) => s.capacity(),
            Self::Value(Value::Term(t)) => local_term_bytes(t) - size_of::<Term>(),
            _ => 0,
        }
    }

    /// What the bound on computed strings counts while an operator keeps this value.
    #[inline]
    pub(super) fn counted_bytes(&self) -> usize {
        match self {
            Self::Text(Cow::Owned(s), _) => computed_strings::counted(s.len()),
            Self::Value(v) => computed_strings::counted_value(v),
            _ => 0,
        }
    }
}

/// Construct the caller's result in each arm. Ordinary filters can return a boolean directly
/// while sorts and grouped folds keep the borrowed text of a string call.
pub(super) fn call<'a, T: From<Computed<'a>>>(
    graph: &'a Graph,
    row: &[Id],
    f: &F,
    args: &'a [CompiledExpr],
) -> Option<T> {
    if !enabled() {
        return None;
    }
    let [arg, rest @ ..] = args else { return None };
    let result = match f {
        F::Contains | F::StrStarts | F::StrEnds => {
            let part = text(graph, row, rest.first()?)?;
            let whole = text(graph, row, arg)?;
            if !compatible(&whole, &part) {
                return None;
            }
            let (whole, part) = (&*whole.value, &*part.value);
            match f {
                F::Contains => whole.contains(part),
                F::StrStarts => whole.starts_with(part),
                _ => whole.ends_with(part),
            }
        }
        F::LangMatches => {
            let range = text(graph, row, rest.first()?)?.value;
            let tag = text(graph, row, arg)?.value;
            let (tag, range) = (tag.as_bytes(), range.as_bytes());
            if range == b"*" {
                !tag.is_empty()
            } else {
                tag.get(..range.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(range))
                    && tag.get(range.len()).is_none_or(|&next| next == b'-')
            }
        }
        #[cfg(feature = "regex")]
        F::Regex => {
            let pattern = constant(rest.first()?)?;
            let flags = rest.get(1).map_or(Some(""), constant)?;
            let whole = text(graph, row, arg)?;
            regex_cache::get(pattern, flags, true)?.is_match(&whole.value)
        }
        F::IsIri => matches!(kind(graph, row, arg)?, Kind::Iri),
        F::IsBlank => matches!(kind(graph, row, arg)?, Kind::Blank),
        F::IsLiteral => matches!(
            kind(graph, row, arg)?,
            Kind::Literal { .. } | Kind::InlineInteger
        ),
        F::IsNumeric => match kind(graph, row, arg)? {
            Kind::InlineInteger => true,
            Kind::Literal {
                value,
                datatype,
                lang: None,
            } => sparq_core::numeric_literal_valid(counted(value)?, datatype),
            _ => false,
        },
        F::StrLen => {
            let n = text(graph, row, arg)?.value.chars().count() as i64;
            return Some(Computed::Value(Value::Num(Num::Int(n))).into());
        }
        F::Datatype => return Some(Computed::Iri(datatype(graph, row, args)?).into()),
        _ => {
            let Text { value, lang } = text_call(graph, row, f, args, false)?;
            return Some(Computed::Text(value, lang).into());
        }
    };
    Some(Computed::Value(Value::Bool(result)).into())
}

/// A comparison may have already tried the left call. Only that case suppresses a retry.
#[derive(PartialEq, Eq)]
pub(super) enum Declined {
    LeftRead,
    /// The string check already saw a stored term that cannot be a number.
    NonLiteral,
    Other,
}

// Keep the borrowed slice and the reason for a miss in the calling comparison.
#[inline(always)]
fn plain_string<'a>(
    graph: &'a Graph,
    row: &[Id],
    e: &'a CompiledExpr,
) -> Result<&'a str, Declined> {
    let constant = match e {
        CompiledExpr::Literal(l, _) => Some(l),
        CompiledExpr::Captured(term) => captured_literal(term),
        _ => None,
    };
    if let Some(l) = constant {
        return (l.datatype() == xsd::STRING)
            .then(|| l.value())
            .ok_or(Declined::Other);
    }
    match graph
        .dict()
        .term_parts(stored_operand(row, e).ok_or(Declined::Other)?)
    {
        dict::TermParts::Lit {
            value,
            datatype,
            lang: None,
        } if datatype == xsd::STRING.as_str() => counted(value).ok_or(Declined::Other),
        dict::TermParts::Lit { .. } => Err(Declined::Other),
        _ => Err(Declined::NonLiteral),
    }
}

/// Both operands of a comparison, if each is a stored or constant plain string.
#[inline]
pub(super) fn plain_strings<'a>(
    graph: &'a Graph,
    row: &[Id],
    a: &'a CompiledExpr,
    c: &'a CompiledExpr,
) -> Result<(&'a str, &'a str), Declined> {
    Ok((plain_string(graph, row, a)?, plain_string(graph, row, c)?))
}

/// Whether two operands are equal, if one is an IRI or a blank node. Such a term equals only
/// itself, and the dictionary has it once.
#[inline]
pub(super) fn same_node(
    graph: &Graph,
    row: &[Id],
    a: &CompiledExpr,
    c: &CompiledExpr,
) -> Option<bool> {
    use dict::TermParts::{Blank, Iri};

    if !enabled() {
        return None;
    }
    if let (CompiledExpr::NamedNode(iri), expr) | (expr, CompiledExpr::NamedNode(iri)) = (a, c) {
        // Compare both pieces without allocating a joined IRI.
        return Some(match graph.dict().term_parts(stored_operand(row, expr)?) {
            Iri { prefix, suffix } => iri.as_str().strip_prefix(prefix) == Some(suffix),
            _ => false,
        });
    }
    let (x, y) = (stored_operand(row, a)?, stored_operand(row, c)?);
    let node = |id| matches!(graph.dict().term_parts(id), Iri { .. } | Blank(_));
    (node(x) || node(y)).then_some(x == y)
}

/// Whether two operands of `=` are equal.
pub(super) fn equal(
    graph: &Graph,
    row: &[Id],
    a: &CompiledExpr,
    c: &CompiledExpr,
) -> Result<bool, Declined> {
    use CompiledExpr::{FunctionCall, NamedNode};

    if !enabled() {
        return Err(Declined::Other);
    }
    match (a, c) {
        (NamedNode(iri), FunctionCall(F::Datatype, args))
        | (FunctionCall(F::Datatype, args), NamedNode(iri)) => {
            Ok(datatype(graph, row, args).ok_or(Declined::NonLiteral)? == iri.as_str())
        }
        (NamedNode(_), _) | (_, NamedNode(_)) => {
            same_node(graph, row, a, c).ok_or(Declined::NonLiteral)
        }
        _ => match plain_strings(graph, row, a, c) {
            Ok((left, right)) => Ok(left == right),
            Err(Declined::Other) => strings(graph, row, a, c).map(|(left, right)| left == right),
            Err(reason) => same_node(graph, row, a, c).ok_or(reason),
        },
    }
}

/// Whether `a` equals one of `list`, or `None` if any comparison on the way has no quick answer.
pub(super) fn any_equal(
    graph: &Graph,
    row: &[Id],
    a: &CompiledExpr,
    list: &[CompiledExpr],
) -> Option<bool> {
    // Even an empty list evaluates its operand, which can fail the query.
    if !enabled() || list.is_empty() {
        return None;
    }
    // Computed once, however long the list is.
    let string = plain_text(graph, row, a);
    if string.is_none() && matches!(a, CompiledExpr::FunctionCall(f, _) if walks(f)) {
        return None;
    }
    for item in list {
        let found = match (&string, item) {
            (
                Some(string),
                CompiledExpr::Literal(..)
                | CompiledExpr::Captured(_)
                | CompiledExpr::Var(_)
                | CompiledExpr::FunctionCall(..),
            ) => *string == plain_text(graph, row, item)?,
            _ => equal(graph, row, a, item).ok()?,
        };
        if found {
            return Some(true);
        }
    }
    Some(false)
}

/// Plain strings have the same lexical comparison in equality and ordering.
/// Other literal families need the typed evaluator, including language tags.
/// `plain_strings` has covered the operands without a call.
pub(super) fn strings<'a>(
    graph: &'a Graph,
    row: &[Id],
    a: &'a CompiledExpr,
    c: &'a CompiledExpr,
) -> Result<(Cow<'a, str>, Cow<'a, str>), Declined> {
    let call = |e: &CompiledExpr| matches!(e, CompiledExpr::FunctionCall(..));
    if !enabled() || !(call(a) || call(c)) {
        return Err(Declined::Other);
    }
    let read = |e| plain_text(graph, row, e);
    // Check the right operand first when a left call might otherwise do wasted work.
    if let CompiledExpr::FunctionCall(..) = a {
        let right = read(c).ok_or(Declined::Other)?;
        return Ok((read(a).ok_or(Declined::LeftRead)?, right));
    }
    Ok((
        read(a).ok_or(Declined::LeftRead)?,
        read(c).ok_or(Declined::Other)?,
    ))
}

/// The id of an expression's value, or the new term that the query's vocabulary has to take in.
pub(super) fn resolve(
    graph: &Graph,
    local: &LocalVocab,
    row: &[Id],
    e: &CompiledExpr,
) -> Option<Result<Id, Term>> {
    if !enabled() {
        return None;
    }
    if let CompiledExpr::Var(Some(c)) = e {
        // A local term may also have an ID in the active graph.
        kind(graph, row, e)?;
        return Some(Ok(row[*c]));
    }
    let CompiledExpr::FunctionCall(f, _) = e else {
        return None;
    };
    let value = text(graph, row, e)?;
    if value.lang.is_some() {
        return Some(value_to_id_readonly(graph, local, &to_value(value)));
    }
    let value = value.value;
    let id = graph.dict().lookup_lit(&value, xsd::STRING.as_str(), None);
    if id != NO_ID {
        return Some(Ok(id));
    }
    let term = to_term(f, value);
    Some(local.ids.get(&term).copied().ok_or(term))
}
