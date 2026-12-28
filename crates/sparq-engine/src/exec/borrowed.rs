//! Functions of a stored term's text or kind, read from the dictionary without building the
//! term.
//!
//! Every entry point answers `None` for an operand it does not cover, an argument of the wrong
//! type included. The evaluator then takes its general path, which also decides which error
//! the expression gives.
use super::compiled::stored_operand;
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
                Cow::Owned(value)
            }
        };
        Text { value, ..self }
    }
}

// All new strings come from these five constructors or Text::slice on owned text.

/// A stored IRI's two pieces as one text.
fn joined(prefix: &str, suffix: &str) -> String {
    [prefix, suffix].concat()
}

/// The text of an integer that its ID holds.
fn integer_text(id: Id) -> String {
    (id - dict::INLINE_BASE).to_string()
}

fn change_case(value: &str, f: &F) -> String {
    match f {
        F::LCase => value.to_lowercase(),
        _ => value.to_uppercase(),
    }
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

/// How deep calls may nest. The general path tries again at each level it takes, so without a
/// bound a long chain over a term of the wrong type would be walked once per level.
const NESTED: usize = 4;

/// An expression whose value is a string literal.
fn text<'a>(graph: &'a Graph, row: &[Id], e: &'a CompiledExpr) -> Option<Text<'a>> {
    nested_text(graph, row, e, NESTED)
}

fn nested_text<'a>(
    graph: &'a Graph,
    row: &[Id],
    e: &'a CompiledExpr,
    depth: usize,
) -> Option<Text<'a>> {
    #[cfg(test)]
    READS.set(READS.get() + 1);
    match e {
        CompiledExpr::Literal(l, _) if l.datatype() == xsd::STRING => Some(Text::simple(l.value())),
        CompiledExpr::Var(_) => match graph.dict().term_parts(stored_operand(row, e)?) {
            dict::TermParts::Lit {
                value,
                lang: Some(lang),
                ..
            } => Some(Text {
                value: value.into(),
                lang: Some(lang),
            }),
            dict::TermParts::Lit {
                value,
                datatype,
                lang: None,
            } if datatype == xsd::STRING.as_str() => Some(Text::simple(value)),
            _ => None,
        },
        CompiledExpr::FunctionCall(f, args) => {
            text_call(graph, row, f, args, depth.checked_sub(1)?)
        }
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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
    depth: usize,
) -> Option<Text<'a>> {
    let [arg, rest @ ..] = args else { return None };
    match f {
        F::Str => {
            if let Some(id) = inline(row, arg) {
                return Some(Text::simple(integer_text(id)));
            }
            match graph.dict().term_parts(stored_operand(row, arg)?) {
                dict::TermParts::Iri { prefix, suffix } => {
                    Some(Text::simple(joined(prefix, suffix)))
                }
                dict::TermParts::Lit { value, .. } => Some(Text::simple(value)),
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
            let Text { value, lang } = nested_text(graph, row, arg, depth)?;
            Some(Text {
                value: change_case(&value, f).into(),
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
            let text = nested_text(graph, row, arg, depth)?;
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
            let part = nested_text(graph, row, rest.first()?, depth)?;
            let whole = nested_text(graph, row, arg, depth)?;
            if !compatible(&whole, &part) {
                return None;
            }
            let Some(at) = whole.value.find(&*part.value) else {
                return Some(Text::simple(""));
            };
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
fn inline(row: &[Id], e: &CompiledExpr) -> Option<Id> {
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

/// The value of a function call over stored terms.
pub(super) fn call(graph: &Graph, row: &[Id], f: &F, args: &[CompiledExpr]) -> Option<Value> {
    if !enabled() {
        return None;
    }
    let [arg, rest @ ..] = args else { return None };
    Some(Value::Bool(match f {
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
            regex_cache::get(pattern, flags)?.is_match(&whole.value)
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
            } => sparq_core::numeric_literal_valid(value, datatype),
            _ => false,
        },
        F::StrLen => {
            return Some(Value::Num(Num::Int(
                text(graph, row, arg)?.value.chars().count() as i64,
            )))
        }
        F::Datatype => {
            let iri = datatype(graph, row, args)?;
            return Some(Value::Term(to_term(f, iri.into())));
        }
        _ => return text_call(graph, row, f, args, NESTED).map(to_value),
    }))
}

/// Whether two operands of `=` are equal, or `None` if that takes the general comparison.
pub(super) fn equal(graph: &Graph, row: &[Id], a: &CompiledExpr, c: &CompiledExpr) -> Option<bool> {
    use CompiledExpr::{FunctionCall, NamedNode};

    if !enabled() {
        return None;
    }
    match (a, c) {
        (NamedNode(iri), FunctionCall(F::Datatype, args))
        | (FunctionCall(F::Datatype, args), NamedNode(iri)) => {
            Some(datatype(graph, row, args)? == iri.as_str())
        }
        (NamedNode(iri), expr) | (expr, NamedNode(iri)) => {
            // Compare both pieces without allocating a joined IRI.
            let id = stored_operand(row, expr)?;
            let dict::TermParts::Iri { prefix, suffix } = graph.dict().term_parts(id) else {
                return None;
            };
            Some(iri.as_str().strip_prefix(prefix) == Some(suffix))
        }
        _ => strings(graph, row, a, c).map(|(left, right)| left == right),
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
    let string = text(graph, row, a).and_then(Text::untagged);
    for item in list {
        let found = match (&string, item) {
            (
                Some(string),
                CompiledExpr::Literal(..) | CompiledExpr::Var(_) | CompiledExpr::FunctionCall(..),
            ) => *string == text(graph, row, item)?.untagged()?,
            _ => equal(graph, row, a, item)?,
        };
        if found {
            return Some(true);
        }
    }
    Some(false)
}

/// Plain strings have the same lexical comparison in equality and ordering.
/// Other literal families need the typed evaluator, including language tags.
pub(super) fn strings<'a>(
    graph: &'a Graph,
    row: &[Id],
    a: &'a CompiledExpr,
    c: &'a CompiledExpr,
) -> Option<(Cow<'a, str>, Cow<'a, str>)> {
    if !enabled() {
        return None;
    }
    let read = |e| text(graph, row, e)?.untagged();
    // A call may do work that is lost if the other operand turns out not to be a string.
    if let CompiledExpr::FunctionCall(..) = a {
        let c = read(c)?;
        return Some((read(a)?, c));
    }
    Some((read(a)?, read(c)?))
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
    let value = text(graph, row, e)?.untagged()?;
    let id = graph.dict().lookup_lit(&value, xsd::STRING.as_str(), None);
    if id != NO_ID {
        return Some(Ok(id));
    }
    let term = to_term(f, value);
    Some(local.ids.get(&term).copied().ok_or(term))
}
