#![allow(clippy::ignored_unit_patterns)]

use crate::algebra::*;
use crate::iri_resolution::has_scheme;
use crate::query::*;
use crate::term::*;
use crate::update::*;
use oxilangtag::LanguageTag;
use oxiri::{Iri, IriParseError};
use oxrdf::vocab::{rdf, xsd};
use peg::parser;
use peg::str::LineCol;
#[cfg(not(target_os = "zkvm"))]
use rand::random;
use std::borrow::Borrow;
#[cfg(feature = "standard-unicode-escaping")]
use std::borrow::Cow;
use std::char;
#[cfg(target_os = "zkvm")]
use std::collections::BTreeMap as HashMap;
#[cfg(target_os = "zkvm")]
#[path = "deterministic_collections.rs"]
mod deterministic_collections;
#[cfg(target_os = "zkvm")]
use deterministic_collections::HashSet;
#[cfg(not(target_os = "zkvm"))]
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::mem::take;
#[cfg(feature = "standard-unicode-escaping")]
use std::str::Chars;
use std::str::FromStr;

/// A SPARQL parser
///
/// ```
/// use spargebra::SparqlParser;
///
/// let query_str = "SELECT ?s ?p ?o WHERE { ?s ?p ?o . }";
/// let query = SparqlParser::new().parse_query(query_str)?;
/// assert_eq!(query.to_string(), query_str);
/// # Ok::<_, spargebra::SparqlSyntaxError>(())
/// ```
#[must_use]
#[derive(Clone, Default)]
pub struct SparqlParser {
    base_iri: Option<Iri<String>>,
    prefixes: HashMap<String, String>,
    custom_aggregate_functions: HashSet<NamedNode>,
    preserve_path_sequences: bool,
}

impl SparqlParser {
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Retain property path sequences in query algebra for callers that lower
    /// the sequence themselves. By default, top-level sequences expand into graph patterns.
    pub fn with_preserved_path_sequences(mut self) -> Self {
        self.preserve_path_sequences = true;
        self
    }

    /// Provides an IRI that could be used to resolve the operation relative IRIs.
    ///
    /// ```
    /// use spargebra::SparqlParser;
    ///
    /// let query = SparqlParser::new().with_base_iri("http://example.com/")?.parse_query("SELECT * WHERE { <s> <p> <o> }")?;
    /// assert_eq!(query.to_string(), "BASE <http://example.com/>\nSELECT * WHERE { <http://example.com/s> <http://example.com/p> <http://example.com/o> . }");
    /// # Result::<_, Box<dyn std::error::Error>>::Ok(())
    /// ```
    #[inline]
    pub fn with_base_iri(mut self, base_iri: impl Into<String>) -> Result<Self, IriParseError> {
        self.base_iri = Some(Iri::parse(base_iri.into())?);
        Ok(self)
    }

    /// Set a default IRI prefix used during parsing.
    ///
    /// ```
    /// use spargebra::SparqlParser;
    ///
    /// let query = SparqlParser::new()
    ///     .with_prefix("ex", "http://example.com/")?
    ///     .parse_query("SELECT * WHERE { ex:s ex:p ex:o }")?;
    /// assert_eq!(
    ///     query.to_string(),
    ///     "SELECT * WHERE { <http://example.com/s> <http://example.com/p> <http://example.com/o> . }"
    /// );
    /// # Result::<_, Box<dyn std::error::Error>>::Ok(())
    /// ```
    #[inline]
    pub fn with_prefix(
        mut self,
        prefix_name: impl Into<String>,
        prefix_iri: impl Into<String>,
    ) -> Result<Self, IriParseError> {
        self.prefixes.insert(
            prefix_name.into(),
            Iri::parse(prefix_iri.into())?.into_inner(),
        );
        Ok(self)
    }

    /// Adds a new function to be parsed as a custom aggregate function and not as a regular custom function.
    ///
    /// ```
    /// use oxrdf::NamedNode;
    /// use spargebra::SparqlParser;
    ///
    /// SparqlParser::new()
    ///     .with_custom_aggregate_function(NamedNode::new("http://example.com/concat")?)
    ///     .parse_query(
    ///         "PREFIX ex: <http://example.com/> SELECT (ex:concat(?o) AS ?concat) WHERE { ex:s ex:p ex:o }",
    ///     )?;
    /// # Result::<_, Box<dyn std::error::Error>>::Ok(())
    /// ```
    #[inline]
    pub fn with_custom_aggregate_function(mut self, name: impl Into<NamedNode>) -> Self {
        self.custom_aggregate_functions.insert(name.into());
        self
    }

    /// Parse the given query string using the already set options.
    ///
    /// ```
    /// use spargebra::SparqlParser;
    ///
    /// let query_str = "SELECT ?s ?p ?o WHERE { ?s ?p ?o . }";
    /// let query = SparqlParser::new().parse_query(query_str)?;
    /// assert_eq!(query.to_string(), query_str);
    /// # Ok::<_, spargebra::SparqlSyntaxError>(())
    /// ```
    pub fn parse_query(self, query: &str) -> Result<Query, SparqlSyntaxError> {
        self.parse_query_with_versions(query).map(|(query, _)| query)
    }

    /// Parses query algebra and retains all VERSION announcements.
    /// The legacy AST and `parse_query` API remain unchanged. Execution engines
    /// must validate supported labels and resolve their own semantic options.
    #[cfg_attr(not(feature = "standard-unicode-escaping"), expect(clippy::needless_borrow))]
    pub fn parse_query_with_versions(self, query: &str) -> Result<(Query, Vec<String>), SparqlSyntaxError> {
        let mut state = ParserState::new(
            self.base_iri,
            self.prefixes,
            self.custom_aggregate_functions,
            query.len(),
        );
        state.preserve_path_sequences = self.preserve_path_sequences;
        #[cfg(feature = "standard-unicode-escaping")]
        let query = unescape_unicode_codepoints(query);
        #[cfg(feature = "sparq-deterministic-paths")]
        {
            state.path_middle_prefix = unused_blank_prefix(&query, "sparqpath");
        }
        #[cfg(feature = "sparq-deterministic-blank-nodes")]
        let _anonymous_prefix = AnonymousPrefixGuard::install(&query);
        match parser::QueryUnit(&query, &mut state) {
            Ok(query) => Ok((query, state.versions)),
            // [OPUS-4.8] Prefer the clear depth-limit error over the raw PEG
            // "unexpected token" when the cap was the actual cause (bead sq-v5dg).
            Err(_) if state.hit_recursion_limit => Err(SparqlSyntaxErrorKind::TooDeeplyNested.into()),
            Err(_) if state.hit_expansion_limit => Err(SparqlSyntaxErrorKind::ExpandsTooFar.into()),
            Err(e) => Err(SparqlSyntaxErrorKind::Syntax(e).into()),
        }
    }

    /// Parse the given update string using the already set options.
    ///
    /// ```
    /// use spargebra::SparqlParser;
    ///
    /// let update_str = "CLEAR ALL ;";
    /// let update = SparqlParser::new().parse_update(update_str)?;
    /// assert_eq!(update.to_string().trim(), update_str);
    /// # Ok::<_, spargebra::SparqlSyntaxError>(())
    /// ```
    pub fn parse_update(self, update: &str) -> Result<Update, SparqlSyntaxError> {
        self.parse_update_with_versions(update).map(|(update, _)| update)
    }

    /// Parses update algebra and retains every VERSION announcement.
    /// Execution support is checked by the caller; the legacy AST is unchanged.
    #[cfg_attr(not(feature = "standard-unicode-escaping"), expect(clippy::needless_borrow))]
    pub fn parse_update_with_versions(self, update: &str) -> Result<(Update, Vec<String>), SparqlSyntaxError> {
        let mut state = ParserState::new(
            self.base_iri,
            self.prefixes,
            self.custom_aggregate_functions,
            update.len(),
        );
        #[cfg(feature = "standard-unicode-escaping")]
        let update = unescape_unicode_codepoints(update);
        #[cfg(feature = "sparq-deterministic-paths")]
        {
            state.path_middle_prefix = unused_blank_prefix(&update, "sparqpath");
        }
        #[cfg(feature = "sparq-deterministic-blank-nodes")]
        let _anonymous_prefix = AnonymousPrefixGuard::install(&update);
        let operations = match parser::UpdateInit(&update, &mut state) {
            Ok(operations) => operations,
            // [OPUS-4.8] See parse_query: prefer the depth-limit error (sq-v5dg).
            Err(_) if state.hit_recursion_limit => {
                return Err(SparqlSyntaxErrorKind::TooDeeplyNested.into())
            }
            Err(_) if state.hit_expansion_limit => {
                return Err(SparqlSyntaxErrorKind::ExpandsTooFar.into())
            }
            Err(e) => return Err(SparqlSyntaxErrorKind::Syntax(e).into()),
        };
        check_if_insert_data_are_sharing_blank_nodes(&operations)?;
        if state.operation_bases.iter().all(|base| *base == state.base_iri) {
            state.operation_bases.clear();
        } else {
            state
                .finish_operation_bases()
                .map_err(|_| SparqlSyntaxErrorKind::ExpandsTooFar)?;
        }
        Ok((Update {
            operations,
            operation_bases: state.operation_bases,
            base_iri: state.base_iri,
        }, state.versions))
    }
}

/// Error returned during SPARQL parsing.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct SparqlSyntaxError {
    #[from]
    kind: SparqlSyntaxErrorKind,
}

impl SparqlSyntaxError {
    pub(crate) fn from_bad_base_iri(e: IriParseError) -> Self {
        SparqlSyntaxErrorKind::InvalidBaseIri(e).into()
    }
}

#[derive(Debug, thiserror::Error)]
enum SparqlSyntaxErrorKind {
    #[error("Invalid SPARQL base IRI provided: {0}")]
    InvalidBaseIri(#[from] IriParseError),
    #[error(transparent)]
    Syntax(#[from] peg::error::ParseError<LineCol>),
    #[error("The blank node {0} cannot be shared by multiple blocks")]
    SharedBlankNode(BlankNode),
    // [OPUS-4.8] Returned when the parser hits `MAX_RECURSION_DEPTH` levels of
    // syntactic nesting, instead of recursing until the native stack overflows and
    // aborts the process (bead sq-v5dg / threat-model B2). Reported in preference
    // to the raw PEG error because PEG only surfaces the failure at the furthest
    // input position, which masks the depth-guard failure for a uniformly nested
    // input.
    #[error("The SPARQL query is too deeply nested (more than {MAX_RECURSION_DEPTH} levels of nested group patterns, expressions, paths, collections or triple terms, or {MAX_TREE_DEPTH} levels of operators)")]
    TooDeeplyNested,
    /// The request's prefixes, base IRI and repeated terms expand out of proportion to its size,
    /// or it has too many readings to try (SPARQ-PATCHES.md §17).
    #[error("The SPARQL request takes too much text or work for its size")]
    ExpandsTooFar,
}

#[cfg(feature = "standard-unicode-escaping")]
pub(super) fn unescape_unicode_codepoints(input: &str) -> Cow<'_, str> {
    if needs_unescape_unicode_codepoints(input) {
        UnescapeUnicodeCharIterator::new(input).collect()
    } else {
        input.into()
    }
}

#[cfg(feature = "standard-unicode-escaping")]
fn needs_unescape_unicode_codepoints(input: &str) -> bool {
    let bytes = input.as_bytes();
    for i in 1..bytes.len() {
        if (bytes[i] == b'u' || bytes[i] == b'U') && bytes[i - 1] == b'\\' {
            return true;
        }
    }
    false
}

#[cfg(feature = "standard-unicode-escaping")]
struct UnescapeUnicodeCharIterator<'a> {
    iter: Chars<'a>,
    buffer: String,
}

#[cfg(feature = "standard-unicode-escaping")]
impl<'a> UnescapeUnicodeCharIterator<'a> {
    fn new(string: &'a str) -> Self {
        Self {
            iter: string.chars(),
            buffer: String::with_capacity(9),
        }
    }
}

#[cfg(feature = "standard-unicode-escaping")]
impl Iterator for UnescapeUnicodeCharIterator<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        let c = if self.buffer.is_empty() {
            self.iter.next()?
        } else {
            self.buffer.remove(0)
        };
        match c {
            '\\' => match self.iter.next() {
                Some('u') => {
                    self.buffer.push('u');
                    for _ in 0..4 {
                        if let Some(c) = self.iter.next() {
                            self.buffer.push(c);
                        } else {
                            return Some('\\');
                        }
                    }
                    if let Some(c) = u32::from_str_radix(&self.buffer[1..], 16)
                        .ok()
                        .and_then(char::from_u32)
                    {
                        self.buffer.clear();
                        Some(c)
                    } else {
                        Some('\\')
                    }
                }
                Some('U') => {
                    self.buffer.push('U');
                    for _ in 0..8 {
                        if let Some(c) = self.iter.next() {
                            self.buffer.push(c);
                        } else {
                            return Some('\\');
                        }
                    }
                    if let Some(c) = u32::from_str_radix(&self.buffer[1..], 16)
                        .ok()
                        .and_then(char::from_u32)
                    {
                        self.buffer.clear();
                        Some(c)
                    } else {
                        Some('\\')
                    }
                }
                Some(c) => {
                    self.buffer.push(c);
                    Some('\\')
                }
                None => Some('\\'),
            },
            _ => Some(c),
        }
    }
}

struct ReifiedTerm {
    term: TermPattern,
    reifiers: Vec<TermPattern>,
}

#[derive(Default)]
struct FocusedTriplePattern<F> {
    focus: F,
    patterns: Vec<TriplePattern>,
}

impl<F> FocusedTriplePattern<F> {
    fn new(focus: impl Into<F>) -> Self {
        Self {
            focus: focus.into(),
            patterns: Vec::new(),
        }
    }
}

impl<F> From<FocusedTriplePattern<F>> for FocusedTriplePattern<Vec<F>> {
    fn from(input: FocusedTriplePattern<F>) -> Self {
        Self {
            focus: vec![input.focus],
            patterns: input.patterns,
        }
    }
}

#[derive(Clone, Debug)]
enum VariableOrPropertyPath {
    Variable(Variable),
    PropertyPath(PropertyPathExpression),
}

impl From<Variable> for VariableOrPropertyPath {
    fn from(var: Variable) -> Self {
        Self::Variable(var)
    }
}

impl From<NamedNodePattern> for VariableOrPropertyPath {
    fn from(pattern: NamedNodePattern) -> Self {
        match pattern {
            NamedNodePattern::NamedNode(node) => PropertyPathExpression::from(node).into(),
            NamedNodePattern::Variable(v) => v.into(),
        }
    }
}

impl From<PropertyPathExpression> for VariableOrPropertyPath {
    fn from(path: PropertyPathExpression) -> Self {
        Self::PropertyPath(path)
    }
}

/// Adds the triple of one `subject predicate object`, whose subject and predicate the text writes
/// once for several objects, within the expansion limit (SPARQ-PATCHES.md §17).
fn add_object(
    subject: &TermPattern,
    predicate: &NamedNodePattern,
    object: ReifiedTerm,
    patterns: &mut Vec<TriplePattern>,
    state: &mut ParserState,
) -> Result<(), &'static str> {
    state.charge_copies(subject, name_length(predicate), &object)?;
    add_to_triple_patterns(subject.clone(), predicate.clone(), object, patterns)
}

/// [`add_object`] for a predicate that can be a property path.
fn add_object_path(
    subject: &TermPattern,
    predicate: &VariableOrPropertyPath,
    object: ReifiedTerm,
    patterns: &mut Vec<TripleOrPathPattern>,
    state: &mut ParserState,
) -> Result<(), &'static str> {
    let predicate_length = match predicate {
        VariableOrPropertyPath::Variable(p) => p.as_str().len(),
        VariableOrPropertyPath::PropertyPath(p) => path_length(p),
    };
    state.charge_copies(subject, predicate_length, &object)?;
    add_to_triple_or_path_patterns(subject.clone(), predicate.clone(), object, patterns, state)
}

/// Bytes of text a copy of `name` holds.
fn name_length(name: &NamedNodePattern) -> usize {
    match name {
        NamedNodePattern::NamedNode(n) => n.as_str().len(),
        NamedNodePattern::Variable(n) => n.as_str().len(),
    }
}

/// Bytes of text a copy of `term` holds.
fn term_length(term: &TermPattern) -> usize {
    match term {
        TermPattern::NamedNode(t) => t.as_str().len(),
        TermPattern::BlankNode(t) => t.as_str().len(),
        TermPattern::Literal(t) => {
            t.value().len() + t.language().map_or_else(|| t.datatype().as_str().len(), str::len)
        }
        #[cfg(feature = "sparql-12")]
        TermPattern::Triple(t) => {
            term_length(&t.subject) + name_length(&t.predicate) + term_length(&t.object)
        }
        TermPattern::Variable(t) => t.as_str().len(),
    }
}

/// Bytes a copy of `path` holds: its IRIs, and its nodes, since a path of short steps still costs
/// an allocation per step.
fn path_length(path: &PropertyPathExpression) -> usize {
    const NODE: usize = 32;
    NODE + match path {
        PropertyPathExpression::NamedNode(p) => p.as_str().len(),
        PropertyPathExpression::Reverse(p)
        | PropertyPathExpression::ZeroOrMore(p)
        | PropertyPathExpression::OneOrMore(p)
        | PropertyPathExpression::ZeroOrOne(p) => path_length(p),
        PropertyPathExpression::Sequence(a, b) | PropertyPathExpression::Alternative(a, b) => {
            path_length(a) + path_length(b)
        }
        PropertyPathExpression::NegatedPropertySet(p) => {
            p.iter().map(|iri| NODE + iri.as_str().len()).sum()
        }
    }
}

/// Levels of `path`, counting each operator and step as one.
fn path_depth(path: &PropertyPathExpression) -> usize {
    #[cfg(test)]
    print_visit();
    1 + match path {
        PropertyPathExpression::NamedNode(_) | PropertyPathExpression::NegatedPropertySet(_) => 0,
        PropertyPathExpression::Reverse(p)
        | PropertyPathExpression::ZeroOrMore(p)
        | PropertyPathExpression::OneOrMore(p)
        | PropertyPathExpression::ZeroOrOne(p) => path_depth(p),
        PropertyPathExpression::Sequence(a, b) | PropertyPathExpression::Alternative(a, b) => {
            path_depth(a).max(path_depth(b))
        }
    }
}

/// Levels of `expression`, through the patterns of any `EXISTS` in it.
fn expression_depth(expression: &Expression) -> usize {
    expression_depth_with_groups(expression, &|_, _| {})
}

fn expression_depth_with_groups(
    expression: &Expression,
    group: &impl Fn(&GraphPattern, usize),
) -> usize {
    let expression_depth = |expr: &Expression| expression_depth_with_groups(expr, group);
    #[cfg(test)]
    print_visit();
    let deepest = |all: &[Expression]| all.iter().map(expression_depth).max().unwrap_or(0);
    1 + match expression {
        Expression::NamedNode(_)
        | Expression::Literal(_)
        | Expression::Variable(_)
        | Expression::Bound(_) => 0,
        Expression::UnaryPlus(e) | Expression::UnaryMinus(e) | Expression::Not(e) => {
            expression_depth(e)
        }
        Expression::Or(a, b)
        | Expression::And(a, b)
        | Expression::Equal(a, b)
        | Expression::SameTerm(a, b)
        | Expression::Greater(a, b)
        | Expression::GreaterOrEqual(a, b)
        | Expression::Less(a, b)
        | Expression::LessOrEqual(a, b)
        | Expression::Add(a, b)
        | Expression::Subtract(a, b)
        | Expression::Multiply(a, b)
        | Expression::Divide(a, b) => expression_depth(a).max(expression_depth(b)),
        Expression::In(a, list) => expression_depth(a).max(deepest(list)),
        Expression::Coalesce(list) | Expression::FunctionCall(_, list) => deepest(list),
        Expression::If(a, b, c) => {
            expression_depth(a).max(expression_depth(b)).max(expression_depth(c))
        }
        Expression::Exists(pattern) => pattern_depth_with_groups(pattern, group),
    }
}

/// Levels of `pattern`, through the expressions and paths in it.
fn pattern_depth(pattern: &GraphPattern) -> usize {
    pattern_depth_with_groups(pattern, &|_, _| {})
}

/// The printer also needs the depths below standalone Group nodes.
pub(super) fn pattern_depth_with_groups(
    pattern: &GraphPattern,
    group: &impl Fn(&GraphPattern, usize),
) -> usize {
    let pattern_depth = |p: &GraphPattern| pattern_depth_with_groups(p, group);
    let expression_depth = |expr: &Expression| expression_depth_with_groups(expr, group);
    #[cfg(test)]
    print_visit();
    1 + match pattern {
        GraphPattern::Bgp { .. } | GraphPattern::Values { .. } => 0,
        GraphPattern::Path { path, .. } => path_depth(path),
        GraphPattern::Join { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right } => pattern_depth(left).max(pattern_depth(right)),
        #[cfg(feature = "sep-0006")]
        GraphPattern::Lateral { left, right } => pattern_depth(left).max(pattern_depth(right)),
        GraphPattern::LeftJoin { left, right, expression } => pattern_depth(left)
            .max(pattern_depth(right))
            .max(expression.as_ref().map_or(0, expression_depth)),
        GraphPattern::Filter { expr, inner } => expression_depth(expr).max(pattern_depth(inner)),
        GraphPattern::Extend { inner, expression, .. } => {
            expression_depth(expression).max(pattern_depth(inner))
        }
        GraphPattern::OrderBy { inner, expression } => expression
            .iter()
            .map(|e| match e {
                OrderExpression::Asc(e) | OrderExpression::Desc(e) => expression_depth(e),
            })
            .fold(pattern_depth(inner), usize::max),
        GraphPattern::Group { inner, aggregates, .. } => {
            let depth = pattern_depth(inner);
            group(inner, depth);
            aggregates
                .iter()
                .map(|(_, aggregate)| match aggregate {
                    AggregateExpression::CountSolutions { .. } => 0,
                    AggregateExpression::FunctionCall { expr, .. } => expression_depth(expr),
                })
                .fold(depth, usize::max)
        }
        GraphPattern::Graph { inner, .. }
        | GraphPattern::Project { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. }
        | GraphPattern::Service { inner, .. } => pattern_depth(inner),
    }
}

#[cfg_attr(feature = "sparql-12", expect(clippy::unnecessary_wraps))]
fn add_to_triple_patterns(
    subject: TermPattern,
    predicate: NamedNodePattern,
    object: ReifiedTerm,
    patterns: &mut Vec<TriplePattern>,
) -> Result<(), &'static str> {
    let triple = TriplePattern::new(subject, predicate, object.term);
    #[cfg(feature = "sparql-12")]
    for reifier in object.reifiers {
        patterns.push(TriplePattern {
            subject: reifier.clone(),
            predicate: rdf::REIFIES.into_owned().into(),
            object: triple.clone().into(),
        });
    }
    #[cfg(not(feature = "sparql-12"))]
    if !object.reifiers.is_empty() {
        return Err("Triple terms are only available in SPARQL 1.2");
    }
    patterns.push(triple);
    Ok(())
}

fn add_to_triple_or_path_patterns(
    subject: TermPattern,
    predicate: impl Into<VariableOrPropertyPath>,
    object: ReifiedTerm,
    patterns: &mut Vec<TripleOrPathPattern>,
    state: &ParserState,
) -> Result<(), &'static str> {
    match predicate.into() {
        VariableOrPropertyPath::Variable(p) => {
            add_triple_to_triple_or_path_patterns(subject, p, object, patterns)?;
        }
        VariableOrPropertyPath::PropertyPath(p) => match p {
            PropertyPathExpression::NamedNode(p) => {
                add_triple_to_triple_or_path_patterns(subject, p, object, patterns)?;
            }
            PropertyPathExpression::Reverse(p) => add_to_triple_or_path_patterns(
                object.term,
                *p,
                ReifiedTerm {
                    term: subject,
                    reifiers: object.reifiers,
                },
                patterns,
                state,
            )?,
            PropertyPathExpression::Sequence(a, b) if !state.preserve_path_sequences => {
                if !object.reifiers.is_empty() {
                    return Err("Reifiers are not allowed on property paths");
                }
                let middle = property_path_middle(state);
                add_to_triple_or_path_patterns(
                    subject,
                    *a,
                    ReifiedTerm {
                        term: middle.clone().into(),
                        reifiers: Vec::new(),
                    },
                    patterns,
                    state,
                )?;
                add_to_triple_or_path_patterns(
                    middle.into(),
                    *b,
                    ReifiedTerm {
                        term: object.term,
                        reifiers: Vec::new(),
                    },
                    patterns,
                    state,
                )?;
            }
            path => {
                if !object.reifiers.is_empty() {
                    return Err("Reifiers are not allowed on property paths");
                }
                patterns.push(TripleOrPathPattern::Path {
                    subject,
                    path,
                    object: object.term,
                })
            }
        },
    }
    Ok(())
}

#[cfg_attr(feature = "sparql-12", expect(clippy::unnecessary_wraps))]
fn add_triple_to_triple_or_path_patterns(
    subject: TermPattern,
    predicate: impl Into<NamedNodePattern>,
    object: ReifiedTerm,
    patterns: &mut Vec<TripleOrPathPattern>,
) -> Result<(), &'static str> {
    let triple = TriplePattern::new(subject, predicate, object.term);
    #[cfg(feature = "sparql-12")]
    for reifier in object.reifiers {
        patterns.push(
            TriplePattern {
                subject: reifier.clone(),
                predicate: rdf::REIFIES.into_owned().into(),
                object: triple.clone().into(),
            }
            .into(),
        );
    }
    #[cfg(not(feature = "sparql-12"))]
    if !object.reifiers.is_empty() {
        return Err("Triple terms are only available in SPARQL 1.2");
    }
    patterns.push(triple.into());
    Ok(())
}

fn build_bgp(patterns: Vec<TripleOrPathPattern>) -> GraphPattern {
    let mut bgp = Vec::new();
    let mut elements = Vec::with_capacity(patterns.len());
    for pattern in patterns {
        match pattern {
            TripleOrPathPattern::Triple(t) => bgp.push(t),
            TripleOrPathPattern::Path {
                subject,
                path,
                object,
            } => {
                if !bgp.is_empty() {
                    elements.push(GraphPattern::Bgp {
                        patterns: take(&mut bgp),
                    });
                }
                elements.push(GraphPattern::Path {
                    subject,
                    path,
                    object,
                })
            }
        }
    }
    if !bgp.is_empty() {
        elements.push(GraphPattern::Bgp { patterns: bgp });
    }
    not_empty_fold(elements, new_join).unwrap_or_default()
}

#[derive(Debug)]
enum TripleOrPathPattern {
    Triple(TriplePattern),
    Path {
        subject: TermPattern,
        path: PropertyPathExpression,
        object: TermPattern,
    },
}

impl From<TriplePattern> for TripleOrPathPattern {
    fn from(tp: TriplePattern) -> Self {
        Self::Triple(tp)
    }
}

#[derive(Debug, Default)]
struct FocusedTripleOrPathPattern<F> {
    focus: F,
    patterns: Vec<TripleOrPathPattern>,
}

impl<F> FocusedTripleOrPathPattern<F> {
    fn new(focus: impl Into<F>) -> Self {
        Self {
            focus: focus.into(),
            patterns: Vec::new(),
        }
    }
}

impl<F> From<FocusedTripleOrPathPattern<F>> for FocusedTripleOrPathPattern<Vec<F>> {
    fn from(input: FocusedTripleOrPathPattern<F>) -> Self {
        Self {
            focus: vec![input.focus],
            patterns: input.patterns,
        }
    }
}

impl<F, T: From<F>> From<FocusedTriplePattern<F>> for FocusedTripleOrPathPattern<T> {
    fn from(input: FocusedTriplePattern<F>) -> Self {
        Self {
            focus: input.focus.into(),
            patterns: input.patterns.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Eq, PartialEq, Debug, Clone, Hash)]
enum PartialGraphPattern {
    Optional(GraphPattern, Option<Expression>),
    #[cfg(feature = "sep-0006")]
    Lateral(GraphPattern),
    Minus(GraphPattern),
    Bind(Expression, Variable),
    Filter(Expression),
    Other(GraphPattern),
}

fn new_join(l: GraphPattern, r: GraphPattern) -> GraphPattern {
    // Avoid to output empty BGPs
    if let GraphPattern::Bgp { patterns: pl } = &l {
        if pl.is_empty() {
            return r;
        }
    }
    if let GraphPattern::Bgp { patterns: pr } = &r {
        if pr.is_empty() {
            return l;
        }
    }

    match (l, r) {
        (GraphPattern::Bgp { patterns: mut pl }, GraphPattern::Bgp { patterns: pr }) => {
            pl.extend(pr);
            GraphPattern::Bgp { patterns: pl }
        }
        (GraphPattern::Bgp { patterns }, other) | (other, GraphPattern::Bgp { patterns })
            if patterns.is_empty() =>
        {
            other
        }
        (l, r) => GraphPattern::Join {
            left: Box::new(l),
            right: Box::new(r),
        },
    }
}

/// Combines `items` with an associative operator: to the left, as the grammar reads, or as a
/// balanced tree when there are many, so that a long chain is not a deep tree
/// (SPARQ-PATCHES.md §17).
fn not_empty_fold<T>(
    mut items: Vec<T>,
    combine: impl Fn(T, T) -> T,
) -> Result<T, &'static str> {
    if items.len() > LONGEST_LEFT_CHAIN {
        while items.len() > 1 {
            let mut pairs = Vec::with_capacity(items.len().div_ceil(2));
            let mut rest = items.into_iter();
            while let Some(left) = rest.next() {
                pairs.push(match rest.next() {
                    Some(right) => combine(left, right),
                    None => left,
                });
            }
            items = pairs;
        }
    }
    items.into_iter().reduce(combine).ok_or("The iterator should not be empty")
}

/// A group's pattern while its elements are read. Joins wait until an operator needs their result,
/// so that the shape of a long run can depend on its length.
struct GroupPattern {
    /// The pattern up to the last operator.
    left: GraphPattern,
    /// What is joined to it since.
    joined: Vec<GraphPattern>,
    /// Levels that the operators and joins of this group have put above its first pattern.
    depth: usize,
}

impl GroupPattern {
    fn new(first: GraphPattern) -> Self {
        Self { left: first, joined: Vec::new(), depth: 0 }
    }

    fn join(&mut self, pattern: GraphPattern) {
        if self.joined.is_empty() && adds_no_join(&self.left, &pattern) {
            self.left = new_join(take(&mut self.left), pattern);
        } else if !is_empty_bgp(&pattern) {
            self.joined.push(pattern);
        }
    }

    /// Joins to the left, as the grammar reads, or as a balanced tree if that chain would be too
    /// deep. A SERVICE is evaluated with the bindings of what is joined to its left, so a chain
    /// with one keeps its shape.
    fn finish_joins(&mut self, state: &mut ParserState) -> Result<(), &'static str> {
        if self.joined.is_empty() {
            return Ok(());
        }
        let joins = self.joined.len();
        let mut patterns = Vec::with_capacity(joins + 1);
        patterns.push(take(&mut self.left));
        patterns.append(&mut self.joined);
        let balance = joins > LONGEST_LEFT_CHAIN
            && patterns.iter().map(pattern_depth).reduce(|left, right| 1 + left.max(right))
                > Some(LONGEST_LEFT_JOIN)
            && !patterns.iter().any(|p| matches!(p, GraphPattern::Service { .. }));
        self.depth += if balance { joins.ilog2() as usize + 1 } else { joins };
        state.check_depth(self.depth)?;
        self.left = if balance {
            not_empty_fold(patterns, new_join)?
        } else {
            patterns.into_iter().reduce(new_join).unwrap_or_default()
        };
        Ok(())
    }

    /// Makes the pattern so far the operand of an operator.
    fn wrap(
        &mut self,
        state: &mut ParserState,
        operator: impl FnOnce(GraphPattern) -> Result<GraphPattern, &'static str>,
    ) -> Result<(), &'static str> {
        self.finish_joins(state)?;
        self.depth += 1;
        state.check_depth(self.depth)?;
        self.left = operator(take(&mut self.left))?;
        Ok(())
    }

    fn into_pattern(mut self, state: &mut ParserState) -> Result<GraphPattern, &'static str> {
        self.finish_joins(state)?;
        Ok(self.left)
    }
}

/// Whether [`new_join`] would give one of the two, or a single BGP.
fn adds_no_join(l: &GraphPattern, r: &GraphPattern) -> bool {
    is_empty_bgp(l)
        || is_empty_bgp(r)
        || matches!((l, r), (GraphPattern::Bgp { .. }, GraphPattern::Bgp { .. }))
}

fn is_empty_bgp(pattern: &GraphPattern) -> bool {
    matches!(pattern, GraphPattern::Bgp { patterns } if patterns.is_empty())
}

#[derive(Default)]
enum SelectionOption {
    Distinct,
    Reduced,
    #[default]
    Default,
}

enum SelectionMember {
    Variable(Variable),
    Expression(Expression, Variable),
}

#[derive(Default)]
enum SelectionVariables {
    Explicit(Vec<SelectionMember>),
    #[default]
    Star,
}

#[derive(Default)]
struct Selection {
    pub option: SelectionOption,
    pub variables: SelectionVariables,
}

#[expect(clippy::too_many_arguments)]
fn build_select(
    select: Selection,
    r#where: GraphPattern,
    mut group: Option<Vec<(Expression, Option<Variable>)>>,
    having: Option<Expression>,
    order_by: Option<Vec<OrderExpression>>,
    offset_limit: Option<(usize, Option<usize>)>,
    values: Option<GraphPattern>,
    state: &mut ParserState,
) -> Result<GraphPattern, &'static str> {
    let mut p = r#where;
    let mut with_aggregate = false;

    // Each GROUP BY and SELECT expression adds a level.
    let group_expressions = group.iter().flatten().filter(|condition| !matches!(condition, (Expression::Variable(_), None))).count();
    let select_expressions = match &select.variables {
        SelectionVariables::Explicit(members) => {
            members.iter().filter(|m| matches!(m, SelectionMember::Expression(..))).count()
        }
        SelectionVariables::Star => 0,
    };
    state.check_depth(group_expressions + select_expressions)?;

    // GROUP BY
    let aggregates = state.aggregates.pop().unwrap_or_default().into_list();
    if group.is_none() && !aggregates.is_empty() {
        group = Some(vec![]);
    }

    if let Some(conditions) = group {
        // Apply the BIND scope rule in source order. An earlier bare key
        // reserves its name, but a later read of a fresh alias is legal.
        let mut visible = HashSet::new();
        if conditions.iter().any(|(_, alias)| alias.is_some()) {
            p.on_in_scope_variable(|v| {
                visible.insert(v.clone());
            });
        }
        let mut clauses = Vec::with_capacity(conditions.len());
        for (expression, alias) in conditions {
            if let (Expression::Variable(v), None) = (&expression, &alias) {
                visible.insert(v.clone());
                clauses.push(v.clone());
                continue;
            }
            let key = alias.unwrap_or_else(variable);
            if !visible.insert(key.clone()) {
                return Err("GROUP BY is overriding an existing variable");
            }
            clauses.push(key.clone());
            p = GraphPattern::Extend {
                inner: Box::new(p),
                variable: key,
                expression,
            };
        }
        p = GraphPattern::Group {
            inner: Box::new(p),
            variables: clauses,
            aggregates,
        };
        with_aggregate = true;
    }

    // HAVING
    if let Some(expr) = having {
        p = GraphPattern::Filter {
            expr,
            inner: Box::new(p),
        };
    }

    // VALUES
    if let Some(data) = values {
        p = new_join(p, data);
    }

    // SELECT
    let mut pv = Vec::new();
    let with_project = match select.variables {
        SelectionVariables::Explicit(sel_items) => {
            let mut visible = projection_scope(&p);
            for sel_item in sel_items {
                let v = match sel_item {
                    SelectionMember::Variable(v) => {
                        if with_aggregate && !visible.contains(&v) {
                            // We validate projection variables if there is an aggregate
                            return Err("The SELECT contains a variable that is unbound");
                        }
                        v
                    }
                    SelectionMember::Expression(expression, variable) => {
                        if visible.contains(&variable) {
                            // We disallow to override an existing variable with an expression
                            return Err(
                                "The SELECT overrides an existing variable using an expression",
                            );
                        }
                        if with_aggregate && !are_variables_bound(&expression, &visible) {
                            // We validate projection variables if there is an aggregate
                            return Err(
                                "The SELECT contains an expression with a variable that is unbound",
                            );
                        }
                        p = GraphPattern::Extend {
                            inner: Box::new(p),
                            variable: variable.clone(),
                            expression,
                        };
                        // SPARQL 1.2 11.4 third condition: "the variable is introduced
                        // by an earlier SELECT expression in the same SELECT clause" —
                        // later select expressions may use this alias (and the override
                        // check above keeps rebinding it an error).
                        visible.insert(variable.clone());
                        variable
                    }
                };
                pv.push(v)
            }
            if has_duplicates(&pv) {
                return Err("Duplicated variable name in SELECT");
            }
            true
        }
        SelectionVariables::Star => {
            if with_aggregate {
                return Err("SELECT * is not authorized with GROUP BY");
            }
            // TODO: is it really useful to do a projection?
            let mut in_scope = Vec::new();
            p.on_in_scope_variable(|v| in_scope.push(v));
            in_scope.sort_unstable();
            in_scope.dedup();
            // Each level of nested `SELECT *` lists them all again.
            let copied = in_scope.iter().map(|v| v.as_str().len() + size_of::<Variable>());
            state.charge(copied.sum())?;
            pv.extend(in_scope.into_iter().cloned());
            true
        }
    };

    let mut m = p;

    // ORDER BY
    if let Some(expression) = order_by {
        m = GraphPattern::OrderBy {
            inner: Box::new(m),
            expression,
        };
    }

    // PROJECT
    if with_project {
        m = GraphPattern::Project {
            inner: Box::new(m),
            variables: pv,
        };
    }
    match select.option {
        SelectionOption::Distinct => m = GraphPattern::Distinct { inner: Box::new(m) },
        SelectionOption::Reduced => m = GraphPattern::Reduced { inner: Box::new(m) },
        SelectionOption::Default => (),
    }

    // OFFSET LIMIT
    if let Some((start, length)) = offset_limit {
        m = GraphPattern::Slice {
            inner: Box::new(m),
            start,
            length,
        }
    }
    state.check_depth(pattern_depth(&m))?;
    Ok(m)
}

fn has_duplicates(variables: &[Variable]) -> bool {
    let mut sorted = variables.iter().collect::<Vec<_>>();
    sorted.sort_unstable();
    !sorted.is_sorted_by(|a, b| a < b)
}

pub(super) fn projection_scope(pattern: &GraphPattern) -> HashSet<Variable> {
    let mut visible = HashSet::new();
    pattern.on_in_scope_variable(|v| {
        visible.insert(v.clone());
    });
    visible
}

pub(super) fn are_variables_bound(expression: &Expression, variables: &HashSet<Variable>) -> bool {
    #[cfg(test)]
    print_visit();
    match expression {
        Expression::NamedNode(_)
        | Expression::Literal(_)
        | Expression::Bound(_)
        | Expression::Coalesce(_)
        | Expression::Exists(_) => true,
        Expression::Variable(var) => variables.contains(var),
        Expression::UnaryPlus(e) | Expression::UnaryMinus(e) | Expression::Not(e) => {
            are_variables_bound(e, variables)
        }
        Expression::Or(a, b)
        | Expression::And(a, b)
        | Expression::Equal(a, b)
        | Expression::SameTerm(a, b)
        | Expression::Greater(a, b)
        | Expression::GreaterOrEqual(a, b)
        | Expression::Less(a, b)
        | Expression::LessOrEqual(a, b)
        | Expression::Add(a, b)
        | Expression::Subtract(a, b)
        | Expression::Multiply(a, b)
        | Expression::Divide(a, b) => {
            are_variables_bound(a, variables) && are_variables_bound(b, variables)
        }
        Expression::In(a, b) => {
            are_variables_bound(a, variables) && b.iter().all(|b| are_variables_bound(b, variables))
        }
        Expression::FunctionCall(_, parameters) => {
            parameters.iter().all(|p| are_variables_bound(p, variables))
        }
        Expression::If(a, b, c) => {
            are_variables_bound(a, variables)
                && are_variables_bound(b, variables)
                && are_variables_bound(c, variables)
        }
    }
}

/// Looks for one of the synthetic variables that earlier aggregate expressions of the
/// same query level were replaced with (see `ParserState::new_aggregation`). Finding one
/// inside an aggregate argument means aggregate calls were nested, which is forbidden.
///
/// `Expression::Exists` is not visited: a nested query level (sub-SELECT) manages its own
/// aggregate scope, and aggregates are not allowed in an EXISTS pattern outside of one.
/// `Expression::Bound` only takes a plain variable, which cannot be a synthetic one.
fn mentions_aggregate_variable(
    expression: &Expression,
    aggregates: &HashSet<Variable>,
) -> bool {
    match expression {
        Expression::NamedNode(_)
        | Expression::Literal(_)
        | Expression::Bound(_)
        | Expression::Exists(_) => false,
        Expression::Variable(var) => aggregates.contains(var),
        Expression::UnaryPlus(e) | Expression::UnaryMinus(e) | Expression::Not(e) => {
            mentions_aggregate_variable(e, aggregates)
        }
        Expression::Or(a, b)
        | Expression::And(a, b)
        | Expression::Equal(a, b)
        | Expression::SameTerm(a, b)
        | Expression::Greater(a, b)
        | Expression::GreaterOrEqual(a, b)
        | Expression::Less(a, b)
        | Expression::LessOrEqual(a, b)
        | Expression::Add(a, b)
        | Expression::Subtract(a, b)
        | Expression::Multiply(a, b)
        | Expression::Divide(a, b) => {
            mentions_aggregate_variable(a, aggregates) || mentions_aggregate_variable(b, aggregates)
        }
        Expression::In(a, b) => {
            mentions_aggregate_variable(a, aggregates)
                || b.iter().any(|b| mentions_aggregate_variable(b, aggregates))
        }
        Expression::Coalesce(parameters) | Expression::FunctionCall(_, parameters) => parameters
            .iter()
            .any(|p| mentions_aggregate_variable(p, aggregates)),
        Expression::If(a, b, c) => {
            mentions_aggregate_variable(a, aggregates)
                || mentions_aggregate_variable(b, aggregates)
                || mentions_aggregate_variable(c, aggregates)
        }
    }
}

/// Adds every variable that `pattern` defines with "AS" or "VALUES", also where it is not in scope.
#[cfg(feature = "sep-0006")]
fn add_defined_variables<'a>(pattern: &'a GraphPattern, set: &mut HashSet<&'a Variable>) {
    match pattern {
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } => {}
        GraphPattern::Join { left, right }
        | GraphPattern::LeftJoin { left, right, .. }
        | GraphPattern::Lateral { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right } => {
            add_defined_variables(left, set);
            add_defined_variables(right, set);
        }
        GraphPattern::Values { variables, .. } => set.extend(variables),
        GraphPattern::Extend { inner, variable, .. } => {
            set.insert(variable);
            add_defined_variables(inner, set);
        }
        GraphPattern::Group { inner, aggregates, .. } => {
            set.extend(aggregates.iter().map(|(v, _)| v));
            add_defined_variables(inner, set);
        }
        GraphPattern::Graph { inner, .. }
        | GraphPattern::Service { inner, .. }
        | GraphPattern::Filter { inner, .. }
        | GraphPattern::OrderBy { inner, .. }
        | GraphPattern::Project { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. } => add_defined_variables(inner, set),
    }
}

/// Whether `pattern` defines one of `variables` and keeps it in scope.
#[cfg(feature = "sep-0006")]
fn defines_any(pattern: &GraphPattern, variables: &HashSet<&Variable>) -> bool {
    let inner_defines = |inner: &GraphPattern, visible: &[Variable]| {
        let mut kept = HashSet::new();
        kept.extend(visible.iter().filter(|v| variables.contains(v)));
        !kept.is_empty() && defines_any(inner, &kept)
    };
    match pattern {
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } => false,
        GraphPattern::Join { left, right }
        | GraphPattern::LeftJoin { left, right, .. }
        | GraphPattern::Lateral { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right } => {
            defines_any(left, variables) || defines_any(right, variables)
        }
        GraphPattern::Extend { inner, variable, .. } => {
            variables.contains(variable) || defines_any(inner, variables)
        }
        GraphPattern::Group { variables: visible, aggregates, inner } => {
            aggregates.iter().any(|(v, _)| variables.contains(v)) || inner_defines(inner, visible)
        }
        GraphPattern::Values { variables: defined, .. } => {
            defined.iter().any(|v| variables.contains(v))
        }
        GraphPattern::Project { variables: visible, inner } => inner_defines(inner, visible),
        GraphPattern::Graph { inner, .. }
        | GraphPattern::Service { inner, .. }
        | GraphPattern::Filter { inner, .. }
        | GraphPattern::OrderBy { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. } => defines_any(inner, variables),
    }
}

/// The insert that `ADD`, `COPY` and `MOVE` are rewritten to. Its variable names let
/// [`GraphUpdateOperation::is_graph_copy`] tell it from an insert that the request wrote.
fn copy_graph(from: impl Into<GraphName>, to: impl Into<GraphNamePattern>) -> GraphUpdateOperation {
    let [s, p, o] = GRAPH_COPY_VARIABLES.map(Variable::new_unchecked);
    let bgp = GraphPattern::Bgp {
        patterns: vec![TriplePattern::new(s.clone(), p.clone(), o.clone())],
    };
    GraphUpdateOperation::DeleteInsert {
        delete: Vec::new(),
        insert: vec![QuadPattern::new(s, p, o, to)],
        using: None,
        pattern: Box::new(match from.into() {
            GraphName::NamedNode(from) => GraphPattern::Graph {
                name: from.into(),
                inner: Box::new(bgp),
            },
            GraphName::DefaultGraph => bgp,
        }),
    }
}

fn check_if_insert_data_are_sharing_blank_nodes(
    update: &[GraphUpdateOperation],
) -> Result<(), SparqlSyntaxError> {
    #[cfg(feature = "sparql-12")]
    fn add_triple_blank_nodes<'a>(triple: &'a Triple, bnodes: &mut HashSet<&'a BlankNode>) {
        if let NamedOrBlankNode::BlankNode(bnode) = &triple.subject {
            bnodes.insert(bnode);
        }
        if let Term::BlankNode(bnode) = &triple.object {
            bnodes.insert(bnode);
        } else if let Term::Triple(triple) = &triple.object {
            add_triple_blank_nodes(triple, bnodes);
        }
    }

    if update
        .iter()
        .filter(|op| matches!(op, GraphUpdateOperation::InsertData { .. }))
        .count()
        < 2
    {
        // Fast path, no need to validate
        return Ok(());
    }

    let mut existing_blank_nodes = HashSet::new();
    for operation in update {
        if let GraphUpdateOperation::InsertData { data } = operation {
            let mut new_blank_nodes = HashSet::new();
            for quad in data {
                if let NamedOrBlankNode::BlankNode(bnode) = &quad.subject {
                    new_blank_nodes.insert(bnode);
                }
                if let Term::BlankNode(bnode) = &quad.object {
                    new_blank_nodes.insert(bnode);
                }
                #[cfg(feature = "sparql-12")]
                if let Term::Triple(triple) = &quad.object {
                    add_triple_blank_nodes(triple, &mut new_blank_nodes);
                }
            }
            if let Some(error) = existing_blank_nodes.intersection(&new_blank_nodes).next() {
                return Err(SparqlSyntaxErrorKind::SharedBlankNode((**error).clone()).into());
            }
            existing_blank_nodes.extend(new_blank_nodes);
        }
    }
    Ok(())
}

enum Either<L, R> {
    Left(L),
    Right(R),
}

// [OPUS-4.8] Maximum syntactic nesting depth accepted by the parser before it
// returns a clean "query too deeply nested" syntax error instead of recursing
// until the native call stack overflows and aborts the process. spargebra is a
// `peg` recursive-descent parser, so each level of `{ }` / `( )` / `[ ]`
// nesting (group graph patterns, sub-SELECTs, bracketed/unary expressions,
// property paths, RDF collections, blank-node property lists) maps onto one or
// more native stack frames. Without a cap, an attacker-controlled query string
// of thousands of nested delimiters overflows the stack — a DoS reachable from
// the unauthenticated server (sparq threat model B2 / T-PARSE-DoS, bead
// sq-v5dg).
//
// The cap is chosen to be (a) far deeper than any realistic legitimate query —
// every W3C SPARQL 1.0/1.1/1.2 conformance query nests well under 16 levels —
// and (b) safe on the *smallest* stack the parser realistically runs on. The
// server parses on tokio worker / blocking-pool threads whose default stack is
// 2 MiB (NOT the larger main-thread `ulimit -s`). Empirically, on a 2 MiB
// stack the unmodified parser overflows at roughly:
//   - debug build:   ~180 nested levels (group / expr)
//   - release build: ~900 nested levels (group / expr)
// (measured against this exact `peg` grammar). 128 leaves comfortable headroom
// under the debug-build 2 MiB worst case (~30%) for these two (not for nested calls
// or EXISTS, SPARQ-PATCHES.md §17) while being ~8x deeper than the deepest conformance query, so it overflows nothing yet rejects no legitimate
// query. Several recursion axes can stack additively (e.g. groups containing
// filters containing bracketed expressions), so the single shared counter below
// bounds *total* nesting, which is the quantity that actually consumes stack.
pub(super) const MAX_RECURSION_DEPTH: usize = 128;

/// The most levels a parsed pattern, expression or path may have (SPARQ-PATCHES.md §17).
///
/// `MAX_RECURSION_DEPTH` bounds brackets, but a flat `1+1+1+…` or a run of OPTIONALs is also a
/// tree as deep as it is long, and everything that walks or drops the tree recurses.
#[cfg(not(target_arch = "wasm32"))]
const MAX_TREE_DEPTH: usize = 512;
/// Half the native bound, for a linker-default stack half the size of a native thread's.
#[cfg(target_arch = "wasm32")]
const MAX_TREE_DEPTH: usize = 256;
/// The longest chain of an associative operator (`||`, `&&`, `UNION`, `|`, a join) that is built
/// to the left. A longer one is built as a balanced tree, so its length is not limited.
pub(super) const LONGEST_LEFT_CHAIN: usize = 64;
/// The same for joins, by the depth of the chain. It leaves levels for the operators around it.
const LONGEST_LEFT_JOIN: usize = MAX_TREE_DEPTH / 2;

/// Text that prefixes, the base IRI and repeated terms may add per byte of the request, and
/// whatever its size.
const EXPANSION_PER_BYTE: usize = 64;
const EXPANSION_FLOOR: usize = 16 << 20;
/// Nested delimiters that may be entered per byte of the request, and whatever its size. Every
/// alternative tried counts, so this stops a request that would be read exponentially often.
const NESTED_PER_BYTE: usize = 32;
const NESTED_FLOOR: usize = 1 << 16;
/// Bytes that alternatives may read again per byte of the request, and whatever its size. The
/// grammar is written to read each construct once, so only its short prefixes should count.
const REREAD_PER_BYTE: usize = 8;
const REREAD_FLOOR: usize = 1 << 16;

#[cfg(test)]
mod blank_node_scope_tests {
    use super::SparqlParser;

    fn check(pattern: &str, valid: bool) {
        let query = format!("SELECT * WHERE {{ {pattern} }}");
        let update = format!("INSERT {{ ?r <urn:x> ?c }} WHERE {{ {pattern} }}");
        assert_eq!(SparqlParser::new().parse_query(&query).is_ok(), valid, "{query:.256}");
        assert_eq!(SparqlParser::new().parse_update(&update).is_ok(), valid, "{update:.256}");
    }

    #[test]
    fn only_filters_keep_the_current_basic_graph_pattern() {
        for separator in [
            "",
            "FILTER (BOUND(?r))",
            "FILTER EXISTS { ?r <urn:c> ?d }",
            "FILTER NOT EXISTS { _:q <urn:c> ?d } . FILTER(true)",
            "FILTER (EXISTS { _:q <urn:c> ?d FILTER EXISTS { _:v ?r ?d } _:q ?r ?d })",
        ] {
            check(&format!("_:p <urn:a> ?r . {separator} _:p <urn:b> ?c"), true);
        }
        for separator in [
            "BIND(1 AS ?k)",
            "BIND(EXISTS { ?r ?p ?o } AS ?k)",
            "VALUES ?k { 1 }",
            "VALUES (?k) { (1) } FILTER (true)",
            "{ }",
            "{ SELECT * WHERE { ?a ?b ?c } }",
            "OPTIONAL { ?r ?a ?b }",
            "MINUS { ?r ?a ?b }",
            "GRAPH ?g { ?r ?a ?b }",
            "SERVICE <urn:s> { ?r ?a ?b }",
        ] {
            check(&format!("_:p <urn:a> ?r . {separator} _:p <urn:b> ?c"), false);
            check(&format!("_:p <urn:a> ?r . {separator} _:q <urn:b> ?c"), true);
        }
    }

    #[test]
    fn nested_scopes_cannot_share_a_label_in_either_direction() {
        for pattern in [
            "_:p <urn:a> ?r FILTER EXISTS { _:p <urn:c> ?d }",
            "FILTER NOT EXISTS { ?r <urn:c> _:p } _:p <urn:b> ?c",
            "FILTER (EXISTS { _:p ?a ?b } || EXISTS { _:p ?c ?d })",
            "{ _:p ?a ?b } UNION { _:p ?c ?d }",
            "{ SELECT * WHERE { _:p ?a ?b } } _:p ?c ?d",
            "_:p ?a ?b BIND(EXISTS { _:p ?c ?d } AS ?k)",
        ] {
            check(pattern, false);
        }
    }

    #[test]
    fn update_where_clauses_share_the_request_but_templates_are_separate() {
        let first = "INSERT { _:p <urn:a> ?r } WHERE { _:p <urn:b> ?r }";
        let second = "INSERT { _:p <urn:a> ?r } WHERE { _:q <urn:b> ?r }";
        SparqlParser::new().parse_update(&format!("{first}; {second}")).unwrap();
        SparqlParser::new().parse_update(&format!("{first}; {first}")).unwrap_err();
        SparqlParser::new().parse_query("CONSTRUCT { _:p ?a ?b } WHERE { _:p ?a ?b }").unwrap();
    }

    #[test]
    fn many_filters_restore_the_outer_scope() {
        let mut pattern = String::from("_:p <urn:a> ?r . ");
        pattern.push_str(&"FILTER EXISTS { ?r <urn:c> ?d } ".repeat(2048));
        pattern.push_str("_:p <urn:b> ?c");
        check(&pattern, true);
    }
}

#[cfg(test)]
mod arithmetic_tests {
    use super::SparqlParser;

    #[test]
    fn signed_primaries_are_single_numeric_tokens() {
        let parse =
            |expr: &str| SparqlParser::new().parse_query(&format!("ASK {{ FILTER ({expr}) }}"));
        for sign in ["+", "-"] {
            for (number, ty) in [("1", "integer"), ("1.00", "decimal"), ("1e0", "double")] {
                let signed = format!("{sign}{number}");
                let typed = format!(r#""{signed}"^^<http://www.w3.org/2001/XMLSchema#{ty}>"#);
                assert_eq!(parse(&signed).unwrap(), parse(&typed).unwrap());
                for gap in [" ", "# split\n"] {
                    // Only a primary can follow the first unary operator.
                    parse(&format!("1 - - {sign}{gap}{number}")).unwrap_err();
                }
            }
        }
    }

    #[test]
    fn arithmetic_chains_match_the_left_grouped_tree() {
        let parse = |expr: &str| {
            SparqlParser::new()
                .parse_query(&format!("ASK {{ FILTER ({expr}) }}"))
                .unwrap()
        };
        for (chain, left, right) in [
            ("5 - 2 - 1", "(5 - 2) - 1", "5 - (2 - 1)"),
            ("5-2+1", "(5 - 2) + 1", "5 - (2 + 1)"),
            ("8 / 2 / 2", "(8 / 2) / 2", "8 / (2 / 2)"),
            ("8/2*2", "(8 / 2) * 2", "8 / (2 * 2)"),
            ("8 + 2 * 3 - 1", "(8 + (2 * 3)) - 1", "8 + ((2 * 3) - 1)"),
        ] {
            assert_eq!(parse(chain), parse(left), "{chain}");
            assert_ne!(parse(chain), parse(right), "{chain}");
        }
    }
}

#[cfg(test)]
#[expect(clippy::panic)]
mod path_sequence_tests {
    use super::*;

    const QUERY: &str = "CONSTRUCT { ?s <urn:edge> ?o } WHERE { ?s <urn:p>/^<urn:q> ?o }";

    fn without_projection(mut pattern: &GraphPattern) -> &GraphPattern {
        while let GraphPattern::Project { inner, .. } = pattern {
            pattern = inner;
        }
        pattern
    }

    #[test]
    fn positive_numeric_objects_are_not_path_modifiers() {
        let parse = |pattern: &str| {
            SparqlParser::new()
                .with_preserved_path_sequences()
                .parse_query(&format!("ASK {{ <urn:a> {pattern} }}"))
                .unwrap()
        };
        for (number, datatype) in [
            ("+1", "integer"),
            ("+1.00", "decimal"),
            ("+.5", "decimal"),
            ("+1e0", "double"),
            ("+.5e1", "double"),
        ] {
            let typed = format!(r#""{number}"^^<http://www.w3.org/2001/XMLSchema#{datatype}>"#);
            for verb in [
                "<urn:p> ",
                "<urn:p>",
                "<urn:q> ?o ; <urn:p> ",
                "<urn:p> ?o, ",
                "<urn:q>/<urn:p> ",
                "<urn:q>|<urn:p> ",
                "(<urn:q>|<urn:p>) ",
                "<urn:p>+ ",
            ] {
                let pattern = format!("{verb}{number}");
                assert_eq!(
                    parse(&pattern),
                    parse(&format!("{verb}{typed}")),
                    "{pattern}"
                );
            }
        }

        for suffix in ["+ 1", "+ ?o", "+ <urn:o>", " + # comment\n1"] {
            let query = parse(&format!("<urn:p>{suffix}"));
            let Query::Ask { pattern, .. } = &query else {
                unreachable!()
            };
            assert!(
                matches!(
                    without_projection(pattern),
                    GraphPattern::Path {
                        path: PropertyPathExpression::OneOrMore(_),
                        ..
                    }
                ),
                "{suffix}"
            );
        }
        assert_eq!(parse("<urn:p>?1"), parse("<urn:p> $1"));
        assert_eq!(parse("<urn:p>?.5"), parse("<urn:p>? .5"));
        assert_eq!(parse("<urn:p>*1"), parse("<urn:p>* 1"));
    }

    fn construct_body(query: &Query) -> &GraphPattern {
        let Query::Construct { pattern, .. } = query else {
            panic!("expected a CONSTRUCT query: {query:?}");
        };
        without_projection(pattern)
    }

    #[test]
    fn preserved_sequence_round_trips_as_path() {
        let parser = SparqlParser::new().with_preserved_path_sequences();
        let parsed = parser.clone().parse_query(QUERY).unwrap();
        assert!(matches!(construct_body(&parsed), GraphPattern::Path {
            path: PropertyPathExpression::Sequence(..), ..
        }));
        let reparsed = parser.parse_query(&parsed.to_string()).unwrap();
        assert_eq!(construct_body(&reparsed), construct_body(&parsed));
    }

    const EXPANDED_BODY: &str =
        "{ _:sparqpath0 <urn:r> ?s . ?s <urn:p>/^<urn:q>/<urn:p> ?o }";

    fn assert_three_distinct_blank_labels(body: &GraphPattern) {
        let GraphPattern::Bgp { patterns } = body else {
            panic!("expected four triples: {body:?}");
        };
        assert_eq!(patterns.len(), 4);
        let blanks: std::collections::BTreeSet<_> = patterns
            .iter()
            .flat_map(|p| [&p.subject, &p.object])
            .filter_map(|term| match term {
                TermPattern::BlankNode(node) => Some(node.as_str()),
                _ => None,
            })
            .collect();
        assert!(blanks.contains("sparqpath0"));
        assert_eq!(blanks.len(), 3);
    }

    #[test]
    fn expanded_sequences_round_trip_in_construct() {
        let query = format!("CONSTRUCT {{ ?s <urn:edge> ?o }} WHERE {EXPANDED_BODY}");
        let parsed = SparqlParser::new().parse_query(&query).unwrap();
        assert_three_distinct_blank_labels(construct_body(&parsed));
        let rendered = parsed.to_string();
        let reparsed = SparqlParser::new().parse_query(&rendered).unwrap();
        assert_three_distinct_blank_labels(construct_body(&reparsed));
        assert_eq!(
            construct_body(&reparsed).to_string(),
            construct_body(&parsed).to_string(),
        );
    }

    #[test]
    fn expanded_sequences_round_trip_in_update() {
        fn body(update: &Update) -> &GraphPattern {
            let [GraphUpdateOperation::DeleteInsert { pattern, .. }] = update.operations.as_slice() else {
                panic!("expected a single INSERT operation: {update:?}");
            };
            without_projection(pattern)
        }
        let update = format!("INSERT {{ ?s <urn:edge> ?o }} WHERE {EXPANDED_BODY}");
        let parsed = SparqlParser::new().parse_update(&update).unwrap();
        assert_three_distinct_blank_labels(body(&parsed));
        let rendered = parsed.to_string();
        let reparsed = SparqlParser::new().parse_update(&rendered).unwrap();
        assert_three_distinct_blank_labels(body(&reparsed));
        assert_eq!(body(&reparsed).to_string(), body(&parsed).to_string());
    }
}

/// The distinct aggregates of one query level, each with the variable that replaced it.
#[derive(Default)]
struct Aggregates {
    calls: HashSet<Aggregate>,
    variables: HashSet<Variable>,
}

/// Compared by `call` alone.
struct Aggregate {
    call: AggregateExpression,
    variable: Variable,
    position: usize,
}

impl Aggregates {
    /// The variable of an equal aggregate read before, or a new one.
    fn variable_for(&mut self, call: AggregateExpression) -> Variable {
        if let Some(known) = self.calls.get(&call) {
            return known.variable.clone();
        }
        let variable = variable();
        self.variables.insert(variable.clone());
        let position = self.calls.len();
        self.calls.insert(Aggregate { call, variable: variable.clone(), position });
        variable
    }

    /// The aggregates in the order they were read.
    fn into_list(self) -> Vec<(Variable, AggregateExpression)> {
        let mut calls = self.calls.into_iter().collect::<Vec<_>>();
        calls.sort_unstable_by_key(|a| a.position);
        calls.into_iter().map(|a| (a.variable, a.call)).collect()
    }
}

impl PartialEq for Aggregate {
    fn eq(&self, other: &Self) -> bool {
        self.call == other.call
    }
}

impl Eq for Aggregate {}

impl Hash for Aggregate {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.call.hash(state);
    }
}

impl Borrow<AggregateExpression> for Aggregate {
    fn borrow(&self) -> &AggregateExpression {
        &self.call
    }
}

pub struct ParserState {
    versions: Vec<String>,
    operation_count: usize,
    operation_bases: Vec<Option<Iri<String>>>,
    base_iri: Option<Iri<String>>,
    prefixes: HashMap<String, String>,
    custom_aggregate_functions: HashSet<NamedNode>,
    /// First basic graph pattern for each label, across the whole request.
    blank_node_scopes: HashMap<String, usize>,
    /// Byte offset of the current pattern. Templates and data blocks have no scope here.
    bgp_start: Option<usize>,
    /// The aggregates of each query level being parsed.
    aggregates: Vec<Aggregates>,
    preserve_path_sequences: bool,
    #[cfg(feature = "sparq-deterministic-paths")]
    path_middle_prefix: String,
    // [OPUS-4.8] Current syntactic nesting depth (see `MAX_RECURSION_DEPTH`).
    // Incremented by `enter_recursion` when a recursive production commits to a
    // nested delimiter and decremented by `leave_recursion` on the way out, also
    // when the production fails.
    recursion_depth: usize,
    // [OPUS-4.8] Set once the depth cap is hit during parsing. PEG only surfaces
    // the failure recorded at the furthest input position, which for a uniformly
    // nested input is not the depth-guard failure, so the raw PEG error reads as a
    // generic "unexpected token". This flag lets `parse_query`/`parse_update`
    // replace that with a clear "too deeply nested" message — without it the DoS is
    // still fixed (the parse returns Err, not an overflow), only the wording is
    // worse.
    hit_recursion_limit: bool,
    /// Nested delimiters that may still be entered, over all alternatives tried (§17).
    nested_left: usize,
    /// Where the last whitespace, or the empty place for it, was read.
    position: usize,
    /// Bytes that may still be read again (§17).
    reread_left: usize,
    /// Bytes that prefixes, the base IRI and repeated terms may still add to the text (§17).
    expansion_left: usize,
    /// Set once any of those runs out, to report the cause as `hit_recursion_limit` does.
    hit_expansion_limit: bool,
}

impl ParserState {
    pub(crate) fn new(
        base_iri: Option<Iri<String>>,
        prefixes: HashMap<String, String>,
        custom_aggregate_functions: HashSet<NamedNode>,
        text_length: usize,
    ) -> Self {
        Self {
            versions: Vec::new(),
            operation_count: 0,
            operation_bases: Vec::new(),
            base_iri,
            prefixes,
            custom_aggregate_functions,
            blank_node_scopes: HashMap::new(),
            bgp_start: None,
            aggregates: Vec::new(),
            preserve_path_sequences: false,
            #[cfg(feature = "sparq-deterministic-paths")]
            path_middle_prefix: String::new(),
            recursion_depth: 0,        // [OPUS-4.8]
            hit_recursion_limit: false, // [OPUS-4.8]
            nested_left: text_length.saturating_mul(NESTED_PER_BYTE).saturating_add(NESTED_FLOOR),
            position: 0,
            reread_left: text_length.saturating_mul(REREAD_PER_BYTE).saturating_add(REREAD_FLOOR),
            expansion_left: text_length
                .saturating_mul(EXPANSION_PER_BYTE)
                .saturating_add(EXPANSION_FLOOR),
            hit_expansion_limit: false,
        }
    }

    /// Fails the parse if a tree of `depth` levels would be too deep to walk recursively.
    fn check_depth(&mut self, depth: usize) -> Result<(), &'static str> {
        if depth > MAX_TREE_DEPTH {
            self.hit_recursion_limit = true;
            return Err("The SPARQL query is too deeply nested (operator-depth limit reached)");
        }
        Ok(())
    }

    /// Notes that the parser is at `position`, and counts the bytes it went back to get there.
    /// Called wherever whitespace may stand, so that every token is seen. Fails for good once the
    /// limit is reached, which ends the parse whatever alternatives are left.
    fn at(&mut self, position: usize) -> Result<(), &'static str> {
        let back = self.position.saturating_sub(position);
        self.position = position;
        if back > self.reread_left {
            self.hit_expansion_limit = true;
        }
        if self.hit_expansion_limit {
            return Err("The SPARQL request is too ambiguous to parse");
        }
        self.reread_left -= back;
        Ok(())
    }

    /// Counts `bytes` of text that the parsed request holds and its source does not.
    fn charge(&mut self, bytes: usize) -> Result<(), &'static str> {
        let Some(left) = self.expansion_left.checked_sub(bytes) else {
            self.expansion_left = 0;
            self.hit_expansion_limit = true;
            return Err("The SPARQL request expands to too much text");
        };
        self.expansion_left = left;
        Ok(())
    }

    /// Counts the copies that adding one object makes: the subject and predicate, and the whole
    /// triple again for each of its reifiers.
    fn charge_copies(
        &mut self,
        subject: &TermPattern,
        predicate_length: usize,
        object: &ReifiedTerm,
    ) -> Result<(), &'static str> {
        let copied = term_length(subject) + predicate_length;
        self.charge(copied)?;
        if !object.reifiers.is_empty() {
            let triple = copied + term_length(&object.term);
            self.charge(triple.saturating_mul(object.reifiers.len()))?;
        }
        Ok(())
    }

    /// The IRI that `name` stands for, counted as one more copy of it.
    fn prefix(&mut self, name: &str) -> Result<Option<&String>, &'static str> {
        let length = self.prefixes.get(name).map_or(0, String::len);
        self.charge(length)?;
        Ok(self.prefixes.get(name))
    }

    // [OPUS-4.8] Enter one level of syntactic nesting. Returns a syntax-error
    // message (surfaced by PEG as a normal parse failure, NOT a panic/abort) when
    // the configured depth cap is reached, so a pathologically nested query is
    // rejected cleanly instead of overflowing the call stack. Call this from a
    // recursive production *after* it has committed to a nested delimiter, and
    // pair every successful `enter_recursion` with a `leave_recursion`.
    fn enter_recursion(&mut self) -> Result<(), &'static str> {
        if self.recursion_depth >= MAX_RECURSION_DEPTH {
            self.hit_recursion_limit = true;
            return Err("The SPARQL query is too deeply nested (recursion-depth limit reached)");
        }
        let Some(left) = self.nested_left.checked_sub(1) else {
            self.hit_expansion_limit = true;
            return Err("The SPARQL request is too ambiguous to parse");
        };
        self.nested_left = left;
        self.recursion_depth += 1;
        Ok(())
    }

    /// Leaves a level that [`Self::enter_recursion`] entered, whether or not its content parsed.
    fn leave_recursion<T>(&mut self, content: Option<T>) -> Result<T, &'static str> {
        self.recursion_depth -= 1;
        content.ok_or("nested content")
    }

    // Only copy a base once a later declaration makes the shared base insufficient.
    fn finish_operation_bases(&mut self) -> Result<(), &'static str> {
        let count = self.operation_count - self.operation_bases.len();
        if count != 0 {
            let len = self.base_iri.as_ref().map_or(0, |iri| iri.as_str().len());
            self.charge(count.saturating_mul(len))?;
            self.operation_bases
                .resize(self.operation_count, self.base_iri.clone());
        }
        Ok(())
    }

    /// The length of the base IRI if `reference` is resolved against it, else zero.
    fn base_length(&self, reference: &str) -> usize {
        match &self.base_iri {
            Some(base) if !has_scheme(reference) => base.as_str().len(),
            _ => 0,
        }
    }

    fn parse_iri(&self, iri: String) -> Option<Iri<String>> {
        if let Some(base_iri) = &self.base_iri {
            crate::resolve_iri_reference(base_iri, &iri)
        } else {
            Iri::parse(iri).ok()
        }
    }

    fn new_aggregation(&mut self, agg: AggregateExpression) -> Result<Variable, &'static str> {
        let aggregates = self.aggregates.last_mut().ok_or("Unexpected aggregate")?;
        // Aggregate functions cannot be nested: each aggregate that has already been
        // parsed at this query level was replaced with a fresh synthetic variable, so
        // finding one of those variables inside this aggregate's argument means the
        // query nested an aggregate call inside another one (e.g. COUNT(COUNT(*))).
        // See SPARQL 1.2 18.3.4.1 (aggregate arguments are sequences over the group,
        // with no derivation producing an aggregate inside another's argument) and the
        // W3C negative syntax test sparql12/syntax#nested-aggregate-functions.
        if let AggregateExpression::FunctionCall { expr, .. } = &agg {
            if mentions_aggregate_variable(expr, &aggregates.variables) {
                return Err("Aggregate functions cannot be nested");
            }
        }
        Ok(aggregates.variable_for(agg))
    }
}

fn unescape_iriref(mut input: &str) -> Result<String, &'static str> {
    let mut output = String::with_capacity(input.len());
    while let Some((before, after)) = input.split_once('\\') {
        output.push_str(before);
        let mut after = after.chars();
        let (escape, after) = match after.next() {
            Some('u') => read_hex_char::<4>(after.as_str())?,
            Some('U') => read_hex_char::<8>(after.as_str())?,
            Some(_) => {
                return Err(
                    "IRIs are only allowed to contain escape sequences \\uXXXX and \\UXXXXXXXX",
                );
            }
            None => return Err("IRIs are not allowed to end with a '\'"),
        };
        output.push(escape);
        input = after;
    }
    output.push_str(input);
    Ok(output)
}

fn unescape_string(mut input: &str) -> Result<String, &'static str> {
    let mut output = String::with_capacity(input.len());
    while let Some((before, after)) = input.split_once('\\') {
        output.push_str(before);
        let mut after = after.chars();
        let (escape, after) = match after.next() {
            Some('t') => ('\u{0009}', after.as_str()),
            Some('b') => ('\u{0008}', after.as_str()),
            Some('n') => ('\u{000A}', after.as_str()),
            Some('r') => ('\u{000D}', after.as_str()),
            Some('f') => ('\u{000C}', after.as_str()),
            Some('"') => ('\u{0022}', after.as_str()),
            Some('\'') => ('\u{0027}', after.as_str()),
            Some('\\') => ('\u{005C}', after.as_str()),
            Some('u') => read_hex_char::<4>(after.as_str())?,
            Some('U') => read_hex_char::<8>(after.as_str())?,
            Some(_) => return Err("The character that can be escaped in strings are tbnrf\"'\\"),
            None => return Err("strings are not allowed to end with a '\'"),
        };
        output.push(escape);
        input = after;
    }
    output.push_str(input);
    Ok(output)
}

fn read_hex_char<const SIZE: usize>(input: &str) -> Result<(char, &str), &'static str> {
    if let Some(escape) = input.get(..SIZE) {
        if let Some(char) = u32::from_str_radix(escape, 16)
            .ok()
            .and_then(char::from_u32)
        {
            Ok((char, &input[SIZE..]))
        } else {
            Err("\\u escape sequence should be followed by hexadecimal digits")
        }
    } else {
        Err("\\u escape sequence should be followed by hexadecimal digits")
    }
}

#[cfg(not(feature = "sparq-deterministic-paths"))]
fn property_path_middle(_: &ParserState) -> BlankNode {
    BlankNode::default()
}

// Keep path intermediates existential (and out of SELECT *) while
// distinguishing them from source blank nodes. The leading # cannot occur in
// BLANK_NODE_LABEL, so query text cannot forge this reserved internal namespace.
// This opt-in namespace is also recognized by the exact-evaluator admission rule.
#[cfg(feature = "sparq-deterministic-paths")]
fn property_path_middle(state: &ParserState) -> BlankNode {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .unwrap_or(usize::MAX);
    assert_ne!(id, usize::MAX, "synthetic path namespace exhausted");
    BlankNode::new_unchecked(format!("{PATH_MIDDLE_MARKER}{}{id}", state.path_middle_prefix))
}

#[cfg(any(feature = "sparq-deterministic-blank-nodes", feature = "sparq-deterministic-paths"))]
fn unused_blank_prefix(text: &str, base: &str) -> String {
    let extensions = text
        .match_indices(base)
        .map(|(i, _)| 1 + text[i + base.len()..].bytes().take_while(|&c| c == b'x').count())
        .max()
        .unwrap_or(0);
    format!("{base}{}", "x".repeat(extensions))
}

// Anonymous query/list/template nodes have no externally meaningful
// label. The opt-in deterministic labels cannot collide with a source blank label.
#[cfg(not(feature = "sparq-deterministic-blank-nodes"))]
fn anonymous_blank_node() -> BlankNode {
    BlankNode::default()
}

#[cfg(feature = "sparq-deterministic-blank-nodes")]
std::thread_local! {
    static ANONYMOUS_PREFIX: std::cell::RefCell<String> = std::cell::RefCell::new(String::from("sparqanon"));
}

/// Installs the anonymous-node label prefix for one parse and restores the
/// enclosing parse's prefix on drop.
#[cfg(feature = "sparq-deterministic-blank-nodes")]
struct AnonymousPrefixGuard(Option<String>);

#[cfg(feature = "sparq-deterministic-blank-nodes")]
impl AnonymousPrefixGuard {
    /// Every user-written blank label is spelled out in the (unescaped) parser
    /// input, so a prefix that does not occur anywhere in it cannot begin one.
    /// The generated labels stay valid `BLANK_NODE_LABEL`s, so algebra
    /// serialization round-trips.
    fn install(text: &str) -> Self {
        let prefix = unused_blank_prefix(text, "sparqanon");
        Self(Some(ANONYMOUS_PREFIX.with(|p| p.replace(prefix))))
    }
}

#[cfg(feature = "sparq-deterministic-blank-nodes")]
impl Drop for AnonymousPrefixGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.0.take() {
            ANONYMOUS_PREFIX.with(|p| *p.borrow_mut() = previous);
        }
    }
}

#[cfg(feature = "sparq-deterministic-blank-nodes")]
fn anonymous_blank_node() -> BlankNode {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .unwrap_or(usize::MAX);
    assert_ne!(id, usize::MAX, "synthetic anonymous-node namespace exhausted");
    ANONYMOUS_PREFIX.with(|p| BlankNode::new_unchecked(format!("{}{id}", p.borrow())))
}

#[cfg(not(target_os = "zkvm"))]
fn variable() -> Variable {
    Variable::new_unchecked(format!("{:x}", random::<u128>()))
}

// zkvm guests have no ambient entropy. Internal aggregate/projection
// variables use a monotonic namespace forbidden by SPARQL VARNAME syntax, so
// neither user variables nor different synthetic variables can collide. This
// function does not generate RDF blank nodes or query-visible random values.
#[cfg(target_os = "zkvm")]
fn variable() -> Variable {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .expect("synthetic variable namespace exhausted");
    Variable::new_unchecked(format!("#sparq-zkvm-var#{id}"))
}

parser! {
    //See https://www.w3.org/TR/turtle/#sec-grammar
    grammar parser(state: &mut ParserState) for str {
        pub rule QueryUnit() -> Query = Query()

        // [OPUS-4.8] Empty-matching depth guard (bead sq-v5dg). Placed in a
        // recursive production *after* it commits to a nested delimiter, it
        // increments the shared nesting counter and fails the parse with a clean
        // "too deeply nested" syntax error once the cap is hit — bounding native
        // call-stack growth so a pathologically nested query string can no longer
        // overflow the stack and abort the process. Consumes no input. The
        // rest of the production is optional, so that its action always runs, calls
        // `state.leave_recursion` and fails there if the rest did not parse. A guard
        // that was not given back would count un-nested terms as nested.
        rule RecursionGuard() = {? state.enter_recursion() }

        rule Query() -> Query = _ Prologue() _ q:(SelectQuery() / ConstructQuery() / DescribeQuery() / AskQuery()) _ {
            q
        }

        pub rule UpdateInit() -> Vec<GraphUpdateOperation> = Update()

        rule Prologue() = (BaseDecl() _ / PrefixDecl() _ / VersionDecl() _)* {}

        rule BaseDecl() = i("BASE") _ i:IRIREF() {?
            if state.base_iri.as_ref() != Some(&i) {
                state.finish_operation_bases()?;
                state.base_iri = Some(i);
            }
            Ok(())
        }

        rule PrefixDecl() = i("PREFIX") _ ns:PNAME_NS() _ i:IRIREF() {
            state.prefixes.insert(ns.into(), i.into_inner());
        }

        rule VersionDecl() = i("VERSION") _ version:VersionSpecifier() {?
            if cfg!(feature = "sparql-12") {
                // Retain every label; semantic compatibility belongs
                // to the consumer, not the syntax grammar. UPDATE discards these.
                state.versions.push(version);
                Ok(())
            } else {
                Err("The VERSION declaration is only supported in SPARQL 1.2")
            }
        }

        rule VersionSpecifier() -> String = STRING_LITERAL1() / STRING_LITERAL2()

        rule SelectQuery() -> Query = s:SelectClause() _ d:DatasetClauses() _ w:WhereClause() _ g:GroupClause()? _ h:HavingClause()? _ o:OrderClause()? _ l:LimitOffsetClauses()? _ v:ValuesClause() {?
            Ok(Query::Select {
                dataset: d,
                pattern: build_select(s, w, g, h, o, l, v, state)?,
                base_iri: state.base_iri.clone()
            })
        }

        rule SubSelect() -> GraphPattern = s:SelectClause() _ w:WhereClause() _ g:GroupClause()? _ h:HavingClause()? _ o:OrderClause()? _ l:LimitOffsetClauses()? _ v:ValuesClause() {?
            build_select(s, w, g, h, o, l, v, state)
        }

        rule SelectClause() -> Selection = i("SELECT") _ Selection_init() o:SelectClause_option() _ v:SelectClause_variables() {
            Selection {
                option: o,
                variables: v
            }
        }
        rule Selection_init() = {
            state.aggregates.push(Aggregates::default())
        }
        rule SelectClause_option() -> SelectionOption =
            i("DISTINCT") { SelectionOption::Distinct } /
            i("REDUCED") { SelectionOption::Reduced } /
            { SelectionOption::Default }
        rule SelectClause_variables() -> SelectionVariables =
            "*" { SelectionVariables::Star } /
            p:SelectClause_member()+ { SelectionVariables::Explicit(p) }
        rule SelectClause_member() -> SelectionMember =
            v:Var() _ { SelectionMember::Variable(v) } /
            "(" _ e:Expression() _ i("AS") _ v:Var() _ ")" _ { SelectionMember::Expression(e, v) }

        rule ConstructQuery() -> Query =
            i("CONSTRUCT") _ c:ConstructTemplate() _ d:DatasetClauses() _ w:WhereClause() _ g:GroupClause()? _ h:HavingClause()? _ o:OrderClause()? _ l:LimitOffsetClauses()? _ v:ValuesClause() {?
                Ok(Query::Construct {
                    template: c,
                    dataset: d,
                    pattern: build_select(Selection::default(), w, g, h, o, l, v, state)?,
                    base_iri: state.base_iri.clone()
                })
            } /
            i("CONSTRUCT") _ d:DatasetClauses() _ i("WHERE") _ "{" _ c:ConstructQuery_optional_triple_template() _ "}" _ g:GroupClause()? _ h:HavingClause()? _ o:OrderClause()? _ l:LimitOffsetClauses()? _ v:ValuesClause() {?
                Ok(Query::Construct {
                    template: c.clone(),
                    dataset: d,
                    pattern: build_select(
                        Selection::default(),
                        GraphPattern::Bgp { patterns: c },
                        g, h, o, l, v, state
                    )?,
                    base_iri: state.base_iri.clone()
                })
            }
        rule ConstructQuery_optional_triple_template() -> Vec<TriplePattern> =
            parent:StartGroup() triples:TriplesTemplate()? {
                state.bgp_start = parent;
                triples.unwrap_or_default()
            }

        rule DescribeQuery() -> Query =
            i("DESCRIBE") _ "*" _ d:DatasetClauses() _ w:WhereClause()? _ g:GroupClause()? _ h:HavingClause()? _ o:OrderClause()? _ l:LimitOffsetClauses()? _ v:ValuesClause() {?
                Ok(Query::Describe {
                    dataset: d,
                    pattern: build_select(Selection::default(), w.unwrap_or_default(), g, h, o, l, v, state)?,
                    base_iri: state.base_iri.clone()
                })
            } /
            i("DESCRIBE") _ p:DescribeQuery_item()+ _ d:DatasetClauses() _ w:WhereClause()? _ g:GroupClause()? _ h:HavingClause()? _ o:OrderClause()? _ l:LimitOffsetClauses()? _ v:ValuesClause() {?
                Ok(Query::Describe {
                    dataset: d,
                    pattern: build_select(Selection {
                        option: SelectionOption::Default,
                        variables: SelectionVariables::Explicit(p.into_iter().map(|var_or_iri| match var_or_iri {
                            NamedNodePattern::NamedNode(n) => SelectionMember::Expression(n.into(), variable()),
                            NamedNodePattern::Variable(v) => SelectionMember::Variable(v)
                        }).collect())
                    }, w.unwrap_or_default(), g, h, o, l, v, state)?,
                    base_iri: state.base_iri.clone()
                })
            }
        rule DescribeQuery_item() -> NamedNodePattern = i:VarOrIri() _ { i }

        rule AskQuery() -> Query = i("ASK") _ d:DatasetClauses() _ w:WhereClause() _ g:GroupClause()? _ h:HavingClause()? _ o:OrderClause()? _ l:LimitOffsetClauses()? _ v:ValuesClause() {?
            Ok(Query::Ask {
                dataset: d,
                pattern: build_select(Selection::default(), w, g, h, o, l, v, state)?,
                base_iri: state.base_iri.clone()
            })
        }

        rule DatasetClause() -> (Option<NamedNode>, Option<NamedNode>) = i("FROM") _ d:(DefaultGraphClause() / NamedGraphClause()) { d }
        rule DatasetClauses() -> Option<QueryDataset> = d:DatasetClause() ** (_) {
            if d.is_empty() {
                return None;
            }
            let mut default = Vec::new();
            let mut named = Vec::new();
            for (d, n) in d {
                if let Some(d) = d {
                    default.push(d);
                }
                if let Some(n) = n {
                    named.push(n);
                }
            }
            Some(QueryDataset {
                default, named: Some(named)
            })
        }

        rule DefaultGraphClause() -> (Option<NamedNode>, Option<NamedNode>) = s:SourceSelector() {
            (Some(s), None)
        }

        rule NamedGraphClause() -> (Option<NamedNode>, Option<NamedNode>) = i("NAMED") _ s:SourceSelector() {
            (None, Some(s))
        }

        rule SourceSelector() -> NamedNode = iri()

        rule WhereClause() -> GraphPattern = i("WHERE")? _ p:GroupGraphPattern() {
            p
        }

        rule GroupClause() -> Vec<(Expression, Option<Variable>)> = i("GROUP") _ i("BY") _ c:GroupCondition_item()+ { c }
        rule GroupCondition_item() -> (Expression, Option<Variable>) = c:GroupCondition() _ { c }

        rule GroupCondition() -> (Expression, Option<Variable>) =
            e:BuiltInCall() { (e, None) } /
            e:FunctionCall() { (e, None) } /
            "(" _ e:Expression() _ v:GroupCondition_as()? ")" { (e, v) } /
            e:Var() { (e.into(), None) }
        rule GroupCondition_as() -> Variable = i("AS") _ v:Var() _ { v }

        rule HavingClause() -> Expression = i("HAVING") _ e:HavingCondition()+ {?
            not_empty_fold(e, |a, b| Expression::And(Box::new(a), Box::new(b)))
        }

        rule HavingCondition() -> Expression = c:Constraint() _ { c }

        rule OrderClause() -> Vec<OrderExpression> = i("ORDER") _ i("BY") _ c:OrderClause_item()+ { c }
        rule OrderClause_item() -> OrderExpression = c:OrderCondition() _ { c }

        rule OrderCondition() -> OrderExpression =
            i("ASC") _ e: BrackettedExpression() { OrderExpression::Asc(e) } /
            i("DESC") _ e: BrackettedExpression() { OrderExpression::Desc(e) } /
            e: Constraint() { OrderExpression::Asc(e) } /
            v: Var() { OrderExpression::Asc(Expression::from(v)) }

        rule LimitOffsetClauses() -> (usize, Option<usize>) =
            l:LimitClause() _ o:OffsetClause()? { (o.unwrap_or(0), Some(l)) } /
            o:OffsetClause() _ l:LimitClause()? { (o, l) }

        rule LimitClause() -> usize = i("LIMIT") _ l:$(INTEGER()) {?
            usize::from_str(l).map_err(|_| "The query limit should be a non negative integer")
        }

        rule OffsetClause() -> usize = i("OFFSET") _ o:$(INTEGER()) {?
            usize::from_str(o).map_err(|_| "The query offset should be a non negative integer")
        }

        rule ValuesClause() -> Option<GraphPattern> =
            i("VALUES") _ p:DataBlock() { Some(p) } /
            { None }

        rule Update() -> Vec<GraphUpdateOperation> = _ Prologue() _ u:Update_element()* { u.into_iter().flatten().collect() }
        rule Update_element() -> Vec<GraphUpdateOperation> = u:Update_item() (Update_separator() / ![_]) { u }
        // VERSION stays an error here: the engine reads labels from the first prologue only.
        rule Update_separator() = ";" _ (BaseDecl() _ / PrefixDecl() _)* {}
        rule Update_item() -> Vec<GraphUpdateOperation> = u:Update1() _ {
            state.operation_count += u.len();
            u
        }

        rule Update1() -> Vec<GraphUpdateOperation> = Load() / Clear() / Drop() / Add() / Move() / Copy() / Create() / InsertData() / DeleteData() / DeleteWhere() / Modify()

        rule Load() -> Vec<GraphUpdateOperation> = i("LOAD") _ silent:Silent() _ source:iri() _ destination:Load_to()? {
            vec![GraphUpdateOperation::Load { silent, source, destination: destination.map_or(GraphName::DefaultGraph, GraphName::NamedNode) }]
        }
        rule Load_to() -> NamedNode = i("INTO") _ g: GraphRef() { g }

        rule Clear() -> Vec<GraphUpdateOperation> = i("CLEAR") _ silent:Silent() _ graph:GraphRefAll() {
            vec![GraphUpdateOperation::Clear { silent, graph }]
        }

        rule Drop() -> Vec<GraphUpdateOperation> = i("DROP") _ silent:Silent() _ graph:GraphRefAll() {
            vec![GraphUpdateOperation::Drop { silent, graph }]
        }

        rule Create() -> Vec<GraphUpdateOperation> = i("CREATE") _ silent:Silent() _ graph:GraphRef() {
            vec![GraphUpdateOperation::Create { silent, graph }]
        }

        rule Add() -> Vec<GraphUpdateOperation> = i("ADD") _ silent:Silent() _ from:GraphOrDefault() _ i("TO") _ to:GraphOrDefault() {
            // Rewriting defined by https://www.w3.org/TR/sparql11-update/#add
            if from == to {
                Vec::new() // identity case
            } else {
                vec![copy_graph(from, to)]
            }
        }

        rule Move() -> Vec<GraphUpdateOperation> = i("MOVE") _ silent:Silent() _ from:GraphOrDefault() _ i("TO") _ to:GraphOrDefault() {
            // Rewriting defined by https://www.w3.org/TR/sparql11-update/#move
            if from == to {
                Vec::new() // identity case
            } else {
                vec![GraphUpdateOperation::Drop { silent: true, graph: to.clone().into() }, copy_graph(from.clone(), to), GraphUpdateOperation::Drop { silent, graph: from.into() }]
            }
        }

        rule Copy() -> Vec<GraphUpdateOperation> = i("COPY") _ silent:Silent() _ from:GraphOrDefault() _ i("TO") _ to:GraphOrDefault() {
            // Rewriting defined by https://www.w3.org/TR/sparql11-update/#copy
            if from == to {
                Vec::new() // identity case
            } else {
                vec![GraphUpdateOperation::Drop { silent: true, graph: to.clone().into() }, copy_graph(from, to)]
            }
        }

        rule InsertData() -> Vec<GraphUpdateOperation> = i("INSERT") _ i("DATA") _ data:QuadData() {
            vec![GraphUpdateOperation::InsertData { data }]
        }

        rule DeleteData() -> Vec<GraphUpdateOperation> = i("DELETE") _ i("DATA") _ data:GroundQuadData() {
            vec![GraphUpdateOperation::DeleteData { data }]
        }

        rule DeleteWhere() -> Vec<GraphUpdateOperation> = i("DELETE") _ i("WHERE") _ d:QuadPattern() {?
            let patterns = d.iter().map(|q| {
                let bgp = GraphPattern::Bgp { patterns: vec![TriplePattern::new(q.subject.clone(), q.predicate.clone(), q.object.clone())] };
                match &q.graph_name {
                    GraphNamePattern::NamedNode(graph_name) => GraphPattern::Graph { name: graph_name.clone().into(), inner: Box::new(bgp) },
                    GraphNamePattern::DefaultGraph => bgp,
                    GraphNamePattern::Variable(graph_name) => GraphPattern::Graph { name: graph_name.clone().into(), inner: Box::new(bgp) },
                }
            }).collect::<Vec<_>>();
            let pattern = if patterns.is_empty() { GraphPattern::default() } else { not_empty_fold(patterns, new_join)? };
            let delete = d.into_iter().map(GroundQuadPattern::try_from).collect::<Result<Vec<_>,_>>().map_err(|()| "Blank nodes are not allowed in DELETE WHERE")?;
            Ok(vec![GraphUpdateOperation::DeleteInsert {
                delete,
                insert: Vec::new(),
                using: None,
                pattern: Box::new(pattern)
            }])
        }

        rule Modify() -> Vec<GraphUpdateOperation> = with:Modify_with()? _ c:Modify_clauses() _ u:(UsingClause() ** (_)) _ i("WHERE") _ pattern:GroupGraphPattern() {?
            let (delete, insert) = c;
            let mut delete = delete.unwrap_or_default();
            let mut insert = insert.unwrap_or_default();
            #[expect(clippy::shadow_same)]
            let mut pattern = pattern;

            let mut using = if u.is_empty() {
                None
            } else {
                let mut default = Vec::new();
                let mut named = Vec::new();
                for (d, n) in u {
                    if let Some(d) = d {
                        default.push(d)
                    }
                    if let Some(n) = n {
                        named.push(n)
                    }
                }
                Some(QueryDataset { default, named: Some(named) })
            };

            if let Some(with) = with {
                state.charge(with.as_str().len().saturating_mul(delete.len() + insert.len()))?;
                // We inject WITH everywhere
                delete = delete.into_iter().map(|q| if q.graph_name == GraphNamePattern::DefaultGraph {
                    GroundQuadPattern {
                        subject: q.subject,
                        predicate: q.predicate,
                        object: q.object,
                        graph_name: with.clone().into()
                    }
                } else {
                    q
                }).collect();
                insert = insert.into_iter().map(|q| if q.graph_name == GraphNamePattern::DefaultGraph {
                    QuadPattern {
                        subject: q.subject,
                        predicate: q.predicate,
                        object: q.object,
                        graph_name: with.clone().into()
                    }
                } else {
                    q
                }).collect();
                if using.is_none() {
                    using = Some(QueryDataset { default: vec![with], named: None });
                }
            }

            Ok(vec![GraphUpdateOperation::DeleteInsert {
                delete,
                insert,
                using,
                pattern: Box::new(pattern)
            }])
        }
        rule Modify_with() -> NamedNode = i("WITH") _ i:iri() _ { i }
        rule Modify_clauses() -> (Option<Vec<GroundQuadPattern>>, Option<Vec<QuadPattern>>) = d:DeleteClause() _ i:InsertClause()? {
            (Some(d), i)
        } / i:InsertClause() {
            (None, Some(i))
        }

        rule DeleteClause() -> Vec<GroundQuadPattern> = i("DELETE") _ q:QuadPattern() {?
            q.into_iter().map(GroundQuadPattern::try_from).collect::<Result<Vec<_>,_>>().map_err(|()| "Blank nodes are not allowed in DELETE WHERE")
        }

        rule InsertClause() -> Vec<QuadPattern> = i("INSERT") _ q:QuadPattern() { q }

        rule UsingClause() -> (Option<NamedNode>, Option<NamedNode>) = i("USING") _ d:(UsingClause_default() / UsingClause_named()) { d }
        rule UsingClause_default() -> (Option<NamedNode>, Option<NamedNode>) = i:iri() {
            (Some(i), None)
        }
        rule UsingClause_named() -> (Option<NamedNode>, Option<NamedNode>) = i("NAMED") _ i:iri() {
            (None, Some(i))
        }

        rule GraphOrDefault() -> GraphName = i("DEFAULT") {
            GraphName::DefaultGraph
        } / (i("GRAPH") _)? g:iri() {
            GraphName::NamedNode(g)
        }

        rule GraphRef() -> NamedNode = i("GRAPH") _ g:iri() { g }

        rule GraphRefAll() -> GraphTarget  = i: GraphRef() { i.into() }
            / i("DEFAULT") { GraphTarget::DefaultGraph }
            / i("NAMED") { GraphTarget::NamedGraphs }
            / i("ALL") { GraphTarget::AllGraphs }

        rule QuadPattern() -> Vec<QuadPattern> = "{" _ q:Quads() _ "}" { q }

        rule QuadData() -> Vec<Quad> = "{" _ q:Quads() _ "}" {?
            q.into_iter().map(Quad::try_from).collect::<Result<Vec<_>, ()>>().map_err(|()| "Variables are not allowed in INSERT DATA")
        }
        rule GroundQuadData() -> Vec<GroundQuad> = "{" _ q:Quads() _ "}" {?
            q.into_iter().map(|q| GroundQuad::try_from(Quad::try_from(q)?)).collect::<Result<Vec<_>, ()>>().map_err(|()| "Variables and blank nodes are not allowed in DELETE DATA")
        }

        rule Quads() -> Vec<QuadPattern> = q:(Quads_TriplesTemplate() / Quads_QuadsNotTriples()) ** (_) {
            q.into_iter().flatten().collect()
        }
        rule Quads_TriplesTemplate() -> Vec<QuadPattern> = t:TriplesTemplate() {
            t.into_iter().map(|t| QuadPattern::new(t.subject, t.predicate, t.object, GraphNamePattern::DefaultGraph)).collect()
        } //TODO: return iter?
        rule Quads_QuadsNotTriples() -> Vec<QuadPattern> = q:QuadsNotTriples() _ "."? { q }

        rule QuadsNotTriples() -> Vec<QuadPattern> = i("GRAPH") _ g:VarOrIri() _ "{" _ t:TriplesTemplate()? _ "}" {?
            let t = t.unwrap_or_default();
            state.charge(name_length(&g).saturating_mul(t.len()))?;
            Ok(t.into_iter().map(|t| QuadPattern::new(t.subject, t.predicate, t.object, g.clone())).collect())
        }

        rule TriplesTemplate() -> Vec<TriplePattern> = ts:TriplesTemplate_inner() ++ (".") ("." _)? {
            ts.into_iter().flatten().collect()
        }
        rule TriplesTemplate_inner() -> Vec<TriplePattern> = _ t:TriplesSameSubject() _ { t }

        // [OPUS-4.8] The single chokepoint for *all* group-graph-pattern nesting
        // ({ }, nested groups, OPTIONAL/GRAPH/MINUS/UNION/LATERAL/SERVICE bodies,
        // sub-SELECT WHERE, EXISTS/NOT EXISTS) — guarded so deep group nesting
        // cannot overflow the stack (bead sq-v5dg). The opening "{" and the depth
        // guard are matched exactly once; the SubSelect-vs-Sub choice (each with
        // its own trailing "}") is nested *after* the single guard, so trying both
        // alternatives can never double-charge depth. SubSelect is tried first
        // because GroupGraphPatternSub also matches the empty string (so it must
        // not pre-empt a sub-SELECT body).
        rule GroupGraphPattern() -> GraphPattern =
            "{" RecursionGuard() parent:StartGroup() p:(_ p:GroupGraphPattern_body() { p })? {?
                state.bgp_start = parent;
                let p = state.leave_recursion(p)?;
                state.check_depth(pattern_depth(&p))?;
                Ok(p)
            }
        rule GroupGraphPattern_body() -> GraphPattern =
            p:SubSelect() _ "}" { p } /
            p:GroupGraphPatternSub() _ "}" { p }
        rule StartGroup() -> Option<usize> = start:position!() {
            state.bgp_start.replace(start)
        }

        rule GroupGraphPatternSub() -> GraphPattern = a:TriplesBlock()? _ b:GroupGraphPatternSub_item()* {?
            let mut filters = Vec::new();
            let mut group = GroupPattern::new(a.map_or_else(GraphPattern::default, build_bgp));
            for e in b.into_iter().flatten() {
                match e {
                    PartialGraphPattern::Optional(p, f) => {
                        group.wrap(state, |g| {
                            Ok(GraphPattern::LeftJoin { left: Box::new(g), right: Box::new(p), expression: f })
                        })?;
                    }
                    #[cfg(feature = "sep-0006")]
                    PartialGraphPattern::Lateral(p) => group.wrap(state, |g| {
                        let mut defined = HashSet::new();
                        add_defined_variables(&p, &mut defined);
                        let mut in_both = HashSet::new();
                        g.on_in_scope_variable(|v| {
                            if defined.contains(v) {
                                in_both.insert(v);
                            }
                        });
                        if !in_both.is_empty() && defines_any(&p, &in_both) {
                            return Err("An existing variable is overridden in the right side of LATERAL");
                        }
                        Ok(GraphPattern::Lateral { left: Box::new(g), right: Box::new(p) })
                    })?,
                    PartialGraphPattern::Minus(p) => group.wrap(state, |g| {
                        Ok(GraphPattern::Minus { left: Box::new(g), right: Box::new(p) })
                    })?,
                    PartialGraphPattern::Bind(expression, variable) => group.wrap(state, |g| {
                        let mut contains = false;
                        g.on_in_scope_variable(|v| {
                            if *v == variable {
                                contains = true;
                            }
                        });
                        if contains {
                            return Err("BIND is overriding an existing variable")
                        }
                        Ok(GraphPattern::Extend { inner: Box::new(g), variable, expression })
                    })?,
                    PartialGraphPattern::Filter(expr) => filters.push(expr),
                    PartialGraphPattern::Other(e) => group.join(e),
                }
            }
            let g = group.into_pattern(state)?;

            Ok(if !filters.is_empty() {
                let expr = not_empty_fold(filters, |a, b| Expression::And(Box::new(a), Box::new(b)))?;
                GraphPattern::Filter { expr, inner: Box::new(g) }
            } else if matches!(g, GraphPattern::Filter { .. }) {
                // This group has no FILTER clause of its own, so a bare Filter here
                // bubbled up from a nested group ({ { P FILTER(F) } }) through the
                // eager Join(Z, A) = A simplification in new_join. Keep the spec's
                // pre-simplification translation Join(Z, Filter(F, A)) so that the
                // OPTIONAL translation (18.3.2.6) does not read this group as the
                // Filter(F, A) form and hoist F into the LeftJoin expression: per
                // 18.3.2, applying the simplification step after all translation is
                // the preferred reading (cf. dawg-optional-filter-005-not-simplified,
                // the only 005 variant in the W3C manifest).
                GraphPattern::Join {
                    left: Box::new(GraphPattern::default()),
                    right: Box::new(g),
                }
            } else {
                g
            })
        }
        rule GroupGraphPatternSub_item() -> Vec<PartialGraphPattern> = a:GraphPatternNotTriples() _ ("." _)? b:TriplesBlock()? _ {
            let mut result = vec![a];
            if let Some(v) = b {
                result.push(PartialGraphPattern::Other(build_bgp(v)));
            }
            result
        }

        rule TriplesBlock() -> Vec<TripleOrPathPattern> = hs:TriplesBlock_inner() ++ (".") ("." _)? {
            hs.into_iter().flatten().collect()
        }
        rule TriplesBlock_inner() -> Vec<TripleOrPathPattern> = _ h:TriplesSameSubjectPath() _ { h }

        rule ReifiedTripleBlock() -> Vec<TriplePattern> = s:ReifiedTriple() _ po:PropertyList() {?
            let mut patterns = po.patterns;
            patterns.extend(s.patterns);
            for (p, os) in po.focus {
                for o in os {
                    add_object(&s.focus, &p, o, &mut patterns, state)?;
                }
            }
            Ok(patterns)
        }

        rule ReifiedTripleBlockPath() -> Vec<TripleOrPathPattern> = s:ReifiedTriple() _ po:PropertyListPath() {?
            let mut patterns = po.patterns;
            patterns.extend(s.patterns.into_iter().map(Into::into));
            for (p, os) in po.focus {
                for o in os {
                    add_object_path(&s.focus, &p, o, &mut patterns, state)?;
                }
            }
            Ok(patterns)
        }

        rule GraphPatternNotTriples() -> PartialGraphPattern =
            p:(GroupOrUnionGraphPattern() / OptionalGraphPattern() / LateralGraphPattern() / MinusGraphPattern() /
               GraphGraphPattern() / ServiceGraphPattern() / Filter() / Bind() / InlineData()) end:position!() {
                // FILTER keeps the surrounding pattern, even when it contains EXISTS.
                if !matches!(p, PartialGraphPattern::Filter(_)) {
                    state.bgp_start = Some(end);
                }
                p
            }

        rule OptionalGraphPattern() -> PartialGraphPattern = i("OPTIONAL") _ p:GroupGraphPattern() {
            if let GraphPattern::Filter { expr, inner } =  p {
               PartialGraphPattern::Optional(*inner, Some(expr))
            } else {
               PartialGraphPattern::Optional(p, None)
            }
        }

        rule LateralGraphPattern() -> PartialGraphPattern = i("LATERAL") _ p:GroupGraphPattern() {?
                #[cfg(feature = "sep-0006")]{Ok(PartialGraphPattern::Lateral(p))}
                #[cfg(not(feature = "sep-0006"))]{Err("The LATERAL modifier is not supported")}
        }

        rule GraphGraphPattern() -> PartialGraphPattern = i("GRAPH") _ name:VarOrIri() _ p:GroupGraphPattern() {
            PartialGraphPattern::Other(GraphPattern::Graph { name, inner: Box::new(p) })
        }

        rule ServiceGraphPattern() -> PartialGraphPattern =
            i("SERVICE") _ silent:Silent() _ name:VarOrIri() _ p:GroupGraphPattern() { PartialGraphPattern::Other(GraphPattern::Service { name, inner: Box::new(p), silent }) }
        // As Distinct is.
        rule Silent() -> bool = i("SILENT") !RestOfPrefix() { true } / { false }

        rule Bind() -> PartialGraphPattern = i("BIND") _ "(" _ e:Expression() _ i("AS") _ v:Var() _ ")" {
            PartialGraphPattern::Bind(e, v)
        }

        rule InlineData() -> PartialGraphPattern = i("VALUES") _ p:DataBlock() { PartialGraphPattern::Other(p) }

        rule DataBlock() -> GraphPattern = l:(InlineDataOneVar() / InlineDataFull()) {
            GraphPattern::Values { variables: l.0, bindings: l.1 }
        }

        rule InlineDataOneVar() -> (Vec<Variable>, Vec<Vec<Option<GroundTerm>>>) = var:Var() _ "{" _ d:InlineDataOneVar_value()* "}" {
            (vec![var], d)
        }
        rule InlineDataOneVar_value() -> Vec<Option<GroundTerm>> = t:DataBlockValue() _ { vec![t] }

        rule InlineDataFull() -> (Vec<Variable>, Vec<Vec<Option<GroundTerm>>>) = "(" _ vars:InlineDataFull_var()* _ ")" _ "{" _ vals:InlineDataFull_values()* "}" {?
            if has_duplicates(&vars) {
                Err("Repeated variables are not allowed in VALUES clauses.")
            } else if vals.iter().any(|vs| vs.len() != vars.len()) {
                Err("The VALUES clause rows should have exactly the same number of values as there are variables. To set a value to undefined use UNDEF.")
            } else {
                Ok((vars, vals))
            }
        }
        rule InlineDataFull_var() -> Variable = v:Var() _ { v }
        rule InlineDataFull_values() -> Vec<Option<GroundTerm>> = "(" _ v:InlineDataFull_value()* _ ")" _ { v }
        rule InlineDataFull_value() -> Option<GroundTerm> = v:DataBlockValue() _ { v }

        rule DataBlockValue() -> Option<GroundTerm> =
            t:TripleTermData() {?
                #[cfg(feature = "sparql-12")]{Ok(Some(t.into()))}
                #[cfg(not(feature = "sparql-12"))]{Err("Triple terms are only available in SPARQL 1.2")}
            } /
            i:iri() { Some(i.into()) } /
            l:RDFLiteral() { Some(l.into()) } /
            l:NumericLiteral() { Some(l.into()) } /
            l:BooleanLiteral() { Some(l.into()) } /
            i("UNDEF") { None }

        rule Reifier() -> TermPattern = "~" _ v:VarOrReifierId()? { v.unwrap_or_else(|| anonymous_blank_node().into()) }

        rule VarOrReifierId() -> TermPattern =
            v:Var() { v.into() } /
            i:iri() { i.into() } /
            b:BlankNode() { b.into() }

        rule MinusGraphPattern() -> PartialGraphPattern = i("MINUS") _ p: GroupGraphPattern() {
            PartialGraphPattern::Minus(p)
        }

        rule GroupOrUnionGraphPattern() -> PartialGraphPattern = p:GroupOrUnionGraphPattern_item() **<1,> (i("UNION") _) {?
            not_empty_fold(p, |a, b| {
                GraphPattern::Union { left: Box::new(a), right: Box::new(b) }
            }).map(PartialGraphPattern::Other)
        }
        rule GroupOrUnionGraphPattern_item() -> GraphPattern = p:GroupGraphPattern() _ { p }

        rule Filter() -> PartialGraphPattern = i("FILTER") _ c:Constraint() {
            PartialGraphPattern::Filter(c)
        }

        rule Constraint() -> Expression = BrackettedExpression() / FunctionCall() / BuiltInCall()

        rule FunctionCall() -> Expression = f:NotCustomAggregate() _ a:ArgList() {
            Expression::FunctionCall(Function::Custom(f), a)
        }

        rule ArgList() -> Vec<Expression> =
            "(" _ e:ArgList_item() **<1,> ("," _) _ ")" { e } /
            NIL() { Vec::new() }
        rule ArgList_item() -> Expression = e:Argument() _ { e }

        rule ExpressionList() -> Vec<Expression> =
            "(" _ e:ExpressionList_item() **<1,> ("," _) ")" { e } /
            NIL() { Vec::new() }
        rule ExpressionList_item() -> Expression = e:Argument() _ { e }

        rule ConstructTemplate() -> Vec<TriplePattern> = "{" _ t:ConstructTriples() _ "}" { t }

        rule ConstructTriples() -> Vec<TriplePattern> = p:ConstructTriples_item() ** ("." _) "."? {
            p.into_iter().flatten().collect()
        }
        rule ConstructTriples_item() -> Vec<TriplePattern> = t:TriplesSameSubject() _ { t }

        rule TriplesSameSubject() -> Vec<TriplePattern> =
            ReifiedTripleBlock() /
            s:VarOrTerm() _ po:PropertyListNotEmpty() {?
                let mut patterns = po.patterns;
                for (p, os) in po.focus {
                    for o in os {
                        add_object(&s, &p, o, &mut patterns, state)?
                    }
                }
                Ok(patterns)
            } /
            s:TriplesNode() _ po:PropertyList() {?
                let mut patterns = s.patterns;
                patterns.extend(po.patterns);
                for (p, os) in po.focus {
                    for o in os {
                        add_object(&s.focus, &p, o, &mut patterns, state)?
                    }
                }
                Ok(patterns)
            }

        rule PropertyList() -> FocusedTriplePattern<Vec<(NamedNodePattern,Vec<ReifiedTerm>)>> =
            PropertyListNotEmpty() /
            { FocusedTriplePattern::default() }

        rule PropertyListNotEmpty() -> FocusedTriplePattern<Vec<(NamedNodePattern,Vec<ReifiedTerm>)>> = hp:Verb() _ ho:ObjectList() _ l:PropertyListNotEmpty_item()* {
            l.into_iter().flatten().fold(FocusedTriplePattern {
                focus: vec![(hp, ho.focus)],
                patterns: ho.patterns
            }, |mut a, b| {
                a.focus.push(b.focus);
                a.patterns.extend(b.patterns);
                a
            })
        }
        rule PropertyListNotEmpty_item() -> Option<FocusedTriplePattern<(NamedNodePattern,Vec<ReifiedTerm>)>> = ";" _ c:PropertyListNotEmpty_item_content()? {
            c
        }
        rule PropertyListNotEmpty_item_content() -> FocusedTriplePattern<(NamedNodePattern,Vec<ReifiedTerm>)> = p:Verb() _ o:ObjectList() _ {
            FocusedTriplePattern {
                focus: (p, o.focus),
                patterns: o.patterns
            }
        }

        rule Verb() -> NamedNodePattern = VarOrIri() / "a" { rdf::TYPE.into_owned().into() }

        rule ObjectList() -> FocusedTriplePattern<Vec<ReifiedTerm >> = o:ObjectList_item() **<1,> ("," _) {
            o.into_iter().fold(FocusedTriplePattern::<Vec<ReifiedTerm >>::default(), |mut a, b| {
                a.focus.push(b.focus);
                a.patterns.extend(b.patterns);
                a
            })
        }
        rule ObjectList_item() -> FocusedTriplePattern<ReifiedTerm> = o:Object() _ { o }

        rule Object() -> FocusedTriplePattern<ReifiedTerm> = g:GraphNode() _ a:Annotation() {
            let mut patterns = g.patterns;
            patterns.extend(a.patterns);
            FocusedTriplePattern {
                focus: ReifiedTerm {
                    term: g.focus,
                    reifiers: a.focus
                },
                patterns
            }
        }

        rule TriplesSameSubjectPath() -> Vec<TripleOrPathPattern> =
            ReifiedTripleBlockPath() /
            s:VarOrTerm() _ po:PropertyListPathNotEmpty() {?
                let mut patterns = po.patterns;
                for (p, os) in po.focus {
                    for o in os {
                        add_object_path(&s, &p, o, &mut patterns, state)?;
                    }
                }
                Ok(patterns)
            } /
            s:TriplesNodePath() _ po:PropertyListPath() {?
                let mut patterns = s.patterns;
                patterns.extend(po.patterns);
                for (p, os) in po.focus {
                    for o in os {
                        add_object_path(&s.focus, &p, o, &mut patterns, state)?;
                    }
                }
                Ok(patterns)
            }

        rule PropertyListPath() -> FocusedTripleOrPathPattern<Vec<(VariableOrPropertyPath,Vec<ReifiedTerm>)>> =
            PropertyListPathNotEmpty() /
            { FocusedTripleOrPathPattern::default() }

        rule PropertyListPathNotEmpty() -> FocusedTripleOrPathPattern<Vec<(VariableOrPropertyPath,Vec<ReifiedTerm>)>> = hp:(VerbPath() / VerbSimple()) _ ho:ObjectListPath() _ t:PropertyListPathNotEmpty_item()* {
                t.into_iter().flatten().fold(FocusedTripleOrPathPattern {
                    focus: vec![(hp, ho.focus)],
                    patterns: ho.patterns
                }, |mut a, b| {
                    a.focus.push(b.focus);
                    a.patterns.extend(b.patterns);
                    a
                })
        }
        rule PropertyListPathNotEmpty_item() -> Option<FocusedTripleOrPathPattern<(VariableOrPropertyPath,Vec<ReifiedTerm>)>> = ";" _ c:PropertyListPathNotEmpty_item_content()? {
            c
        }
        rule PropertyListPathNotEmpty_item_content() -> FocusedTripleOrPathPattern<(VariableOrPropertyPath,Vec<ReifiedTerm>)> = p:(VerbPath() / VerbSimple()) _ o:ObjectListPath() _ {
            FocusedTripleOrPathPattern {
                focus: (p, o.focus),
                patterns: o.patterns
            }
        }

        rule VerbPath() -> VariableOrPropertyPath = p:Path() {
            p.into()
        }

        rule VerbSimple() -> VariableOrPropertyPath = v:Var() {
            v.into()
        }

        rule ObjectListPath() -> FocusedTripleOrPathPattern<Vec<ReifiedTerm>> = o:ObjectListPath_item() **<1,> ("," _) {
            o.into_iter().fold(FocusedTripleOrPathPattern::<Vec<ReifiedTerm>>::default(), |mut a, b| {
                a.focus.push(b.focus);
                a.patterns.extend(b.patterns);
                a
            })
        }
        rule ObjectListPath_item() -> FocusedTripleOrPathPattern<ReifiedTerm> = o:ObjectPath() _ { o }

        rule ObjectPath() -> FocusedTripleOrPathPattern<ReifiedTerm> = g:GraphNodePath() _ a:AnnotationPath() {
            let mut patterns = g.patterns;
            patterns.extend(a.patterns);
            FocusedTripleOrPathPattern {
                focus: ReifiedTerm {
                    term: g.focus,
                    reifiers: a.focus
                },
                patterns
            }
        }

        rule Path() -> PropertyPathExpression = PathAlternative()

        rule PathAlternative() -> PropertyPathExpression = p:PathAlternative_item() **<1,> ("|" _) {?
            not_empty_fold(p, |a, b| {
                PropertyPathExpression::Alternative(Box::new(a), Box::new(b))
            })
        }
        rule PathAlternative_item() -> PropertyPathExpression = p:PathSequence() _ { p }

        rule PathSequence() -> PropertyPathExpression = p:PathSequence_item() **<1,> ("/" _) {?
            state.check_depth(p.len())?;
            not_empty_fold(p, |a, b| {
                PropertyPathExpression::Sequence(Box::new(a), Box::new(b))
            })
        }
        rule PathSequence_item() -> PropertyPathExpression = p:PathEltOrInverse() _ { p }

        rule PathElt() -> PropertyPathExpression = p:PathPrimary() _ o:PathElt_op()? {
            match o {
                Some('?') => PropertyPathExpression::ZeroOrOne(Box::new(p)),
                Some('*') => PropertyPathExpression::ZeroOrMore(Box::new(p)),
                Some('+') => PropertyPathExpression::OneOrMore(Box::new(p)),
                Some(_) => unreachable!(),
                None => p
            }
        }
        rule PathElt_op() -> char =
            "*" { '*' } /
            // Longest match: a digit or .digit starts a positive numeric object.
            "+" !("."? ['0'..='9']) { '+' } /
            "?" !(['0'..='9'] / PN_CHARS_U()) { '?' } // We mandate that this is not a variable

        rule PathEltOrInverse() -> PropertyPathExpression =
            "^" _ p:PathElt() { PropertyPathExpression::Reverse(Box::new(p)) } /
            PathElt()

        rule PathPrimary() -> PropertyPathExpression =
            v:iri() { v.into() } /
            "a" { rdf::TYPE.into_owned().into() } /
            "!" _ p:PathNegatedPropertySet() { p } /
            // [OPUS-4.8] Parenthesised property paths nest recursively
            // (Path -> … -> PathPrimary -> "(" Path ")"); guarded after "(" so
            // deep path nesting cannot overflow the stack (bead sq-v5dg).
            "(" RecursionGuard() p:(_ p:Path() _ ")" { p })? {?
                let p = state.leave_recursion(p)?;
                state.check_depth(path_depth(&p))?;
                Ok(p)
            }

        rule PathNegatedPropertySet() -> PropertyPathExpression =
            "(" _ p:PathNegatedPropertySet_item() **<1,> ("|" _) ")" {
                let mut direct = Vec::new();
                let mut inverse = Vec::new();
                for e in p {
                    match e {
                        Either::Left(a) => direct.push(a),
                        Either::Right(b) => inverse.push(b)
                    }
                }
                if inverse.is_empty() {
                    PropertyPathExpression::NegatedPropertySet(direct)
                } else if direct.is_empty() {
                   PropertyPathExpression::Reverse(Box::new(PropertyPathExpression::NegatedPropertySet(inverse)))
                } else {
                    PropertyPathExpression::Alternative(
                        Box::new(PropertyPathExpression::NegatedPropertySet(direct)),
                        Box::new(PropertyPathExpression::Reverse(Box::new(PropertyPathExpression::NegatedPropertySet(inverse))))
                    )
                }
            } /
            p:PathOneInPropertySet() {
                match p {
                    Either::Left(a) => PropertyPathExpression::NegatedPropertySet(vec![a]),
                    Either::Right(b) => PropertyPathExpression::Reverse(Box::new(PropertyPathExpression::NegatedPropertySet(vec![b]))),
                }
            }
        rule PathNegatedPropertySet_item() -> Either<NamedNode,NamedNode> = p:PathOneInPropertySet() _ { p }

        rule PathOneInPropertySet() -> Either<NamedNode,NamedNode> =
            "^" _ v:iri() { Either::Right(v) } /
            "^" _ "a" { Either::Right(rdf::TYPE.into()) } /
            v:iri() { Either::Left(v) } /
            "a" { Either::Left(rdf::TYPE.into()) }

        rule TriplesNode() -> FocusedTriplePattern<TermPattern> = Collection() / BlankNodePropertyList()

        // [OPUS-4.8] Nested blank-node property lists ([ p [ p [ … ] ] ]) recurse
        // via PropertyListNotEmpty -> ObjectList -> GraphNode -> TriplesNode ->
        // BlankNodePropertyList; guarded after "[" (bead sq-v5dg).
        rule BlankNodePropertyList() -> FocusedTriplePattern<TermPattern> = "[" RecursionGuard() po:(_ po:PropertyListNotEmpty() _ "]" { po })? {?
            let po = state.leave_recursion(po)?;
            let mut patterns = po.patterns;
            let mut bnode = TermPattern::from(anonymous_blank_node());
            for (p, os) in po.focus {
                for o in os {
                    add_object(&bnode, &p, o, &mut patterns, state)?;
                }
            }
            Ok(FocusedTriplePattern {
                focus: bnode,
                patterns
            })
        }

        rule TriplesNodePath() -> FocusedTripleOrPathPattern<TermPattern> = CollectionPath() / BlankNodePropertyListPath()

        // [OPUS-4.8] Path-variant of nested blank-node property lists; guarded
        // after "[" (bead sq-v5dg).
        rule BlankNodePropertyListPath() -> FocusedTripleOrPathPattern<TermPattern> = "[" RecursionGuard() po:(_ po:PropertyListPathNotEmpty() _ "]" { po })? {?
            let po = state.leave_recursion(po)?;
            let mut patterns = po.patterns;
            let mut bnode = TermPattern::from(anonymous_blank_node());
            for (p, os) in po.focus {
                for o in os {
                    add_object_path(&bnode, &p, o, &mut patterns, state)?;
                }
            }
            Ok(FocusedTripleOrPathPattern {
                focus: bnode,
                patterns
            })
        }

        // [OPUS-4.8] Nested RDF collections ( ( ( … ) ) ) recurse via
        // Collection_item -> GraphNode -> TriplesNode -> Collection; guarded
        // after "(" (bead sq-v5dg).
        rule Collection() -> FocusedTriplePattern<TermPattern> = "(" RecursionGuard() o:(_ o:Collection_item()+ ")" { o })? {?
            let o = state.leave_recursion(o)?;
            let mut patterns: Vec<TriplePattern> = Vec::new();
            let mut current_list_node = TermPattern::from(rdf::NIL.into_owned());
            for objWithPatterns in o.into_iter().rev() {
                let new_blank_node = TermPattern::from(anonymous_blank_node());
                patterns.push(TriplePattern::new(new_blank_node.clone(), rdf::FIRST.into_owned(), objWithPatterns.focus.clone()));
                patterns.push(TriplePattern::new(new_blank_node.clone(), rdf::REST.into_owned(), current_list_node));
                current_list_node = new_blank_node;
                patterns.extend(objWithPatterns.patterns);
            }
            Ok(FocusedTriplePattern {
                focus: current_list_node,
                patterns
            })
        }
        rule Collection_item() -> FocusedTriplePattern<TermPattern> = o:GraphNode() _ { o }

        // [OPUS-4.8] Path-variant of nested RDF collections; guarded after "("
        // (bead sq-v5dg).
        rule CollectionPath() -> FocusedTripleOrPathPattern<TermPattern> = "(" RecursionGuard() o:(_ o:CollectionPath_item()+ _ ")" { o })? {?
            let o = state.leave_recursion(o)?;
            let mut patterns: Vec<TripleOrPathPattern> = Vec::new();
            let mut current_list_node = TermPattern::from(rdf::NIL.into_owned());
            for objWithPatterns in o.into_iter().rev() {
                let new_blank_node = TermPattern::from(anonymous_blank_node());
                patterns.push(TriplePattern::new(new_blank_node.clone(), rdf::FIRST.into_owned(), objWithPatterns.focus.clone()).into());
                patterns.push(TriplePattern::new(new_blank_node.clone(), rdf::REST.into_owned(), current_list_node).into());
                current_list_node = new_blank_node;
                patterns.extend(objWithPatterns.patterns);
            }
            Ok(FocusedTripleOrPathPattern {
                focus: current_list_node,
                patterns
            })
        }
        rule CollectionPath_item() -> FocusedTripleOrPathPattern<TermPattern> = p:GraphNodePath() _ { p }

        rule VarOrTerm() -> TermPattern =
            v:Var() { v.into() } /
            t:TripleTerm() {?
                #[cfg(feature = "sparql-12")]{Ok(t.into())}
                #[cfg(not(feature = "sparql-12"))]{Err("Triple terms are only available in SPARQL 1.2")}
            } /
            i:iri() { i.into() } /
            l:RDFLiteral() { l.into() } /
            l:NumericLiteral() { l.into() } /
            l:BooleanLiteral() { l.into() } /
            b:BlankNode() { b.into() } /
            NIL() { rdf::NIL.into_owned().into() }

        rule AnnotationPath() -> FocusedTripleOrPathPattern<Vec<TermPattern>> = a:AnnotationPath_e()* {
            let mut output: FocusedTripleOrPathPattern<Vec<TermPattern>> = FocusedTripleOrPathPattern::new(Vec::new());
            for a in a {
                output.focus.push(a.focus);
                output.patterns.extend(a.patterns);
            }
            output
        }
        rule AnnotationPath_e() -> FocusedTripleOrPathPattern<TermPattern> =
            r:Reifier() _ a:ReifierBlockPath() _ {?
                let mut output: FocusedTripleOrPathPattern<TermPattern> = FocusedTripleOrPathPattern::new(r);
                if let Some(annotations) = a {
                    for (p, os) in annotations.focus {
                        for o in os {
                            add_object_path(&output.focus, &p, o, &mut output.patterns, state)?;
                        }
                    }
                    output.patterns.extend(annotations.patterns);
                }
                Ok(output)
            } /
            a:AnnotationBlockPath() _ {?
                let mut output: FocusedTripleOrPathPattern<TermPattern> = FocusedTripleOrPathPattern::new(anonymous_blank_node());
                for (p, os) in a.focus {
                    for o in os {
                        add_object_path(&output.focus, &p, o, &mut output.patterns, state)?;
                    }
                }
                output.patterns.extend(a.patterns);
                Ok(output)
            }

        // A block that starts here must parse. If it were optional, one that does not would be read
        // again as an annotation of its own.
        rule ReifierBlockPath() -> Option<FocusedTripleOrPathPattern<Vec<(VariableOrPropertyPath,Vec<ReifiedTerm>)>>> =
            a:AnnotationBlockPath() { Some(a) } / !"{|" { None }

        // Nests through PropertyListPathNotEmpty -> ObjectListPath -> ObjectPath -> AnnotationPath.
        rule AnnotationBlockPath() -> FocusedTripleOrPathPattern<Vec<(VariableOrPropertyPath,Vec<ReifiedTerm>)>> = "{|" RecursionGuard() a:(_ a:PropertyListPathNotEmpty() _ "|}" { a })? {?
            state.leave_recursion(a)
        }

        rule Annotation() -> FocusedTriplePattern<Vec<TermPattern>> = a:Annotation_e()* {
            let mut output: FocusedTriplePattern<Vec<TermPattern>> = FocusedTriplePattern::new(Vec::new());
            for a in a {
                output.focus.push(a.focus);
                output.patterns.extend(a.patterns);
            }
            output
        }
        rule Annotation_e() -> FocusedTriplePattern<TermPattern> =
            r:Reifier() _ a:ReifierBlock() _ {?
                let mut output: FocusedTriplePattern<TermPattern> = FocusedTriplePattern::new(r);
                if let Some(annotations) = a {
                    for (p, os) in annotations.focus {
                        for o in os {
                            add_object(&output.focus, &p, o, &mut output.patterns, state)?;
                        }
                    }
                    output.patterns.extend(annotations.patterns);
                }
                Ok(output)
            } /
            a:AnnotationBlock() _ {?
                let mut output: FocusedTriplePattern<TermPattern> = FocusedTriplePattern::new(anonymous_blank_node());
                for (p, os) in a.focus {
                    for o in os {
                        add_object(&output.focus, &p, o, &mut output.patterns, state)?;
                    }
                }
                output.patterns.extend(a.patterns);
                Ok(output)
            }

        // As ReifierBlockPath.
        rule ReifierBlock() -> Option<FocusedTriplePattern<Vec<(NamedNodePattern,Vec<ReifiedTerm>)>>> =
            a:AnnotationBlock() { Some(a) } / !"{|" { None }

        // Nests through PropertyListNotEmpty -> ObjectList -> Object -> Annotation.
        rule AnnotationBlock() -> FocusedTriplePattern<Vec<(NamedNodePattern,Vec<ReifiedTerm>)>> = "{|" RecursionGuard() a:(_ a:PropertyListNotEmpty() _ "|}" { a })? {?
            state.leave_recursion(a)
        }

        rule GraphNode() -> FocusedTriplePattern<TermPattern> =
            ReifiedTriple() /
            t:VarOrTerm() { FocusedTriplePattern::new(t) } /
            TriplesNode()

        rule GraphNodePath() -> FocusedTripleOrPathPattern<TermPattern> =
            t:ReifiedTriple() { t.into() } /
            t:VarOrTerm() { FocusedTripleOrPathPattern::new(t) } /
            TriplesNodePath()

        // [OPUS-4.8] RDF 1.2 reified triples nest via their subject/object
        // (<< << … >> p o >>); guarded after "<<" (bead sq-v5dg). "<<(" starts a triple term.
        rule ReifiedTriple() -> FocusedTriplePattern<TermPattern> = "<<" !"(" RecursionGuard() t:(_ s:ReifiedTripleSubject() _ p:Verb() _ o:ReifiedTripleObject() _ r:Reifier()? _ ">>" { (s, p, o, r) })? {?
            let (s, p, o, r) = state.leave_recursion(t)?;
            #[cfg(feature = "sparql-12")]
            {
                let r = r.unwrap_or_else(|| anonymous_blank_node().into());
                let mut output = FocusedTriplePattern::new(r.clone());
                output.patterns.push(TriplePattern {
                        subject: r,
                        predicate: rdf::REIFIES.into_owned().into(),
                        object: TriplePattern {
                            subject: s.focus,
                            predicate: p,
                            object: o.focus
                        }.into()
                    });
                output.patterns.extend(s.patterns);
                output.patterns.extend(o.patterns);
                Ok(output)
            }
            #[cfg(not(feature = "sparql-12"))]
            {
                Err("Reified triples are only available in SPARQL 1.2")
            }
        }

        rule ReifiedTripleSubject() -> FocusedTriplePattern<TermPattern> = ReifiedTripleObject()

        rule ReifiedTripleObject() -> FocusedTriplePattern<TermPattern> =
            v:Var() { FocusedTriplePattern::new(v) } /
            t:TripleTerm() {?
                #[cfg(feature = "sparql-12")]{Ok(FocusedTriplePattern::new(t))}
                #[cfg(not(feature = "sparql-12"))]{Err("Triples terms are only available in SPARQL 1.2")}
            } /
            ReifiedTriple() /
            i:iri() { FocusedTriplePattern::new(i) } /
            l:RDFLiteral() { FocusedTriplePattern::new(l) } /
            l:NumericLiteral() { FocusedTriplePattern::new(l) } /
            l:BooleanLiteral() { FocusedTriplePattern::new(l) } /
            b:BlankNode() { FocusedTriplePattern::new(b) }

        // [OPUS-4.8] RDF 1.2 triple terms nest via their subject/object
        // (<<( <<( … )>> p o )>>); guarded after "<<(" (bead sq-v5dg).
        rule TripleTerm() -> TriplePattern = "<<(" RecursionGuard() t:(_ s:TripleTermSubject() _ p:Verb() _ o:TripleTermObject() _ ")>>" { TriplePattern { subject: s, predicate: p, object: o } })? {?
            state.leave_recursion(t)
        }

        rule TripleTermSubject() -> TermPattern = TripleTermObject()

        rule TripleTermObject() -> TermPattern =
            v:Var() { v.into() } /
            t:TripleTerm() {?
                #[cfg(feature = "sparql-12")]{Ok(t.into())}
                #[cfg(not(feature = "sparql-12"))]{Err("Triples terms are only available in SPARQL 1.2")}
            } /
            i:iri() { i.into() } /
            l:RDFLiteral() { l.into() } /
            l:NumericLiteral() { l.into() } /
            l:BooleanLiteral() { l.into() } /
            b:BlankNode() { b.into() }

        // [OPUS-4.8] Ground (data) triple terms nest via their subject/object;
        // guarded after "<<(" (bead sq-v5dg).
        rule TripleTermData() -> GroundTriple = "<<(" RecursionGuard() t:(_ s:TripleTermDataSubject() _ p:TripleTermData_p() _ o:TripleTermDataObject() _ ")>>" { (s, p, o) })? {?
            let (s, p, o) = state.leave_recursion(t)?;
            Ok(GroundTriple {
                subject: if let GroundTerm::NamedNode(s) = s { s } else { return Err("Literals or triple terms are not allowed in subject position of nested patterns") },
                predicate: p,
                object: o
            })
        }
        rule TripleTermData_p() -> NamedNode = i: iri() { i } / "a" { rdf::TYPE.into() }

        rule TripleTermDataSubject() -> GroundTerm = TripleTermDataObject()

        rule TripleTermDataObject() -> GroundTerm =
            t:TripleTermData() {?
                #[cfg(feature = "sparql-12")]{Ok(t.into())}
                #[cfg(not(feature = "sparql-12"))]{Err("Triples terms are only available in SPARQL 1.2")}
            } /
            i:iri() { i.into() } /
            l:RDFLiteral() { l.into() } /
            l:NumericLiteral() { l.into() } /
            l:BooleanLiteral() { l.into() }

        rule VarOrIri() -> NamedNodePattern =
            v:Var() { v.into() } /
            i:iri() { i.into() }

        rule Var() -> Variable = name:(VAR1() / VAR2()) { Variable::new_unchecked(name) }

        rule Expression() -> Expression = e:ConditionalOrExpression() {e}

        rule ConditionalOrExpression() -> Expression = e:ConditionalOrExpression_item() **<1,> ("||" _) {?
            not_empty_fold(e, |a, b| Expression::Or(Box::new(a), Box::new(b)))
        }
        rule ConditionalOrExpression_item() -> Expression = e:ConditionalAndExpression() _ { e }

        rule ConditionalAndExpression() -> Expression = e:ConditionalAndExpression_item() **<1,> ("&&" _) {?
            not_empty_fold(e, |a, b| Expression::And(Box::new(a), Box::new(b)))
        }
        rule ConditionalAndExpression_item() -> Expression = e:ValueLogical() _ { e }

        rule ValueLogical() -> Expression = RelationalExpression()

        rule RelationalExpression() -> Expression = a:NumericExpression() _ o: RelationalExpression_inner()? { match o {
            Some(("=", Some(b), None)) => Expression::Equal(Box::new(a), Box::new(b)),
            Some(("!=", Some(b), None)) => Expression::Not(Box::new(Expression::Equal(Box::new(a), Box::new(b)))),
            Some((">", Some(b), None)) => Expression::Greater(Box::new(a), Box::new(b)),
            Some((">=", Some(b), None)) => Expression::GreaterOrEqual(Box::new(a), Box::new(b)),
            Some(("<", Some(b), None)) => Expression::Less(Box::new(a), Box::new(b)),
            Some(("<=", Some(b), None)) => Expression::LessOrEqual(Box::new(a), Box::new(b)),
            Some(("IN", None, Some(l))) => Expression::In(Box::new(a), l),
            Some(("NOT IN", None, Some(l))) => Expression::Not(Box::new(Expression::In(Box::new(a), l))),
            Some(_) => unreachable!(),
            None => a
        } }
        rule RelationalExpression_inner() -> (&'input str, Option<Expression>, Option<Vec<Expression>>) =
            s: $("="  / "!=" / ">=" / ">") _ e:NumericExpression() { (s, Some(e), None) } /
            // "When tokenizing the input and choosing grammar rules, the longest match
            // is chosen" (19.7 note 3): a '<' that starts a valid IRIREF token (e.g. in
            // `FILTER (?x<?a&&?b>?y)`, the sparql10/syntax-sparql3 syn-bad-26 case) is
            // that token, so it cannot be read as the less-than operator.
            s: $(!IRIREF_TOKEN() ("<=" / "<")) _ e:NumericExpression() { (s, Some(e), None) } /
            i("IN") _ l:ExpressionList() { ("IN", None, Some(l)) } /
            i("NOT") _ i("IN") _ l:ExpressionList() { ("NOT IN", None, Some(l)) }

        /// The IRIREF terminal exactly as tokenized ([172]): '<' then any characters
        /// other than `<>"{}|^\`\\` and #x00-#x20, then '>'. Used only as a negative
        /// lookahead to apply the longest-match tokenization rule to '<' / '<='.
        rule IRIREF_TOKEN() = "<" IRIREF_TOKEN_char()* ">"
        rule IRIREF_TOKEN_char() = !['<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\' | '\u{00}'..='\u{20}'] [_]

        rule NumericExpression() -> Expression = AdditiveExpression()

        // SPARQL [116] and [117] associate to the left within each precedence level.
        rule AdditiveExpression() -> Expression =
            first:MultiplicativeExpression() rest:(op:['+' | '-'] _ rhs:MultiplicativeExpression() { (op, rhs) })* {?
                state.check_depth(rest.len())?;
                Ok(rest.into_iter().fold(first, |lhs, (op, rhs)| {
                    if op == '+' {
                        Expression::Add(Box::new(lhs), Box::new(rhs))
                    } else {
                        Expression::Subtract(Box::new(lhs), Box::new(rhs))
                    }
                }))
            }

        rule MultiplicativeExpression() -> Expression =
            first:UnaryExpression() _ rest:(op:['*' | '/'] _ rhs:UnaryExpression() _ { (op, rhs) })* {?
                state.check_depth(rest.len())?;
                Ok(rest.into_iter().fold(first, |lhs, (op, rhs)| {
                    if op == '*' {
                        Expression::Multiply(Box::new(lhs), Box::new(rhs))
                    } else {
                        Expression::Divide(Box::new(lhs), Box::new(rhs))
                    }
                }))
            }

        // [OPUS-4.8] The "!" alternative recurses directly into UnaryExpression
        // (`!!!…`), a stack-growth cycle independent of BrackettedExpression;
        // guarded after the leading "!" so a chain of negations cannot overflow
        // the stack (bead sq-v5dg).
        // At operand start the longest token includes an adjacent numeric sign.
        // Infix signs have already been consumed by AdditiveExpression.
        rule UnaryExpression() -> Expression = "!" RecursionGuard() e:(_ e:NotOperand() { e })? {?
            Ok(Expression::Not(Box::new(state.leave_recursion(e)?)))
        } / n:(NumericLiteralPositive() / NumericLiteralNegative()) { n.into() }
          / s: $("+" / "-")? _ e:PrimaryExpression() { match s {
            Some("+") => Expression::UnaryPlus(Box::new(e)),
            Some("-") => Expression::UnaryMinus(Box::new(e)),
            Some(_) => unreachable!(),
            None => e,
        } }

        // Told apart before the operand is read, so that it is read once.
        rule NotOperand() -> Expression =
            IsSparql12() e:UnaryExpression() { e } /
            !IsSparql12() e:PrimaryExpression() { e }
        rule IsSparql12() = {?
            if cfg!(feature = "sparql-12") {
                Ok(())
            } else {
                Err("Double negation (!!) is only available in SPARQL 1.2")
            }
        }

        rule PrimaryExpression() -> Expression =
            BrackettedExpression() /
            ExprTripleTerm() /
            iriOrFunction() /
            v:Var() { v.into() } /
            l:RDFLiteral() { l.into() } /
            l:NumericLiteral() { l.into() } /
            l:BooleanLiteral() { l.into() } /
            BuiltInCall()

        // [OPUS-4.8] Triple terms in expressions nest via ExprTripleTermObject
        // -> ExprTripleTerm; guarded after "<<(" (bead sq-v5dg).
        rule ExprTripleTerm() -> Expression = "<<(" RecursionGuard() t:(_ s:ExprTripleTermSubject() _ p:Verb() _ o:ExprTripleTermObject() _ ")>>" { (s, p, o) })? {?
            let (s, p, o) = state.leave_recursion(t)?;
            #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::Triple, vec![s, p.into(), o]))}
            #[cfg(not(feature = "sparql-12"))]{Err("Triple terms are only available in SPARQL 1.2")}
        }

        // [138] ExprTripleTermSubject ::= iri | Var
        // (an RDF 1.2 triple term subject can only be an IRI or a blank node, so literals
        // and nested triple terms are excluded from the subject position by the grammar)
        rule ExprTripleTermSubject() -> Expression =
            i:iri() { i.into() } /
            v:Var() { v.into() }

        rule ExprTripleTermObject() -> Expression =
            ExprTripleTerm() /
            i:iri() { i.into() } /
            l:RDFLiteral() { l.into() } /
            l:NumericLiteral() { l.into() } /
            l:BooleanLiteral() { l.into() } /
            v:Var() { v.into() }

        // [OPUS-4.8] Chokepoint for parenthesised-expression nesting ( ( ( … ) ) )
        // — the recursive cycle Expression -> … -> PrimaryExpression ->
        // BrackettedExpression -> Expression. Guarded after "(" so deep bracket
        // nesting cannot overflow the stack (bead sq-v5dg).
        rule BrackettedExpression() -> Expression = "(" RecursionGuard() e:(_ e:Expression() _ ")" { e })? {?
            let e = state.leave_recursion(e)?;
            state.check_depth(expression_depth(&e))?;
            Ok(e)
        }

        // An argument of a function, aggregate, IN or COALESCE. Counted like a bracket.
        rule Argument() -> Expression = RecursionGuard() e:Expression()? {?
            let e = state.leave_recursion(e)?;
            state.check_depth(expression_depth(&e))?;
            Ok(e)
        }

        rule BuiltInCall() -> Expression =
            a:Aggregate() {? state.new_aggregation(a).map(Into::into) } /
            i("STR") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Str, vec![e]) } /
            i("LANG") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Lang, vec![e]) } /
            i("LANGMATCHES") _ "(" _ a:Argument() _ "," _ b:Argument() _ ")" { Expression::FunctionCall(Function::LangMatches, vec![a, b]) } /
            i("LANGDIR") _ "(" _ e:Argument() _ ")" {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::LangDir, vec![e]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The LANGDIR function is only available in SPARQL 1.2")}
            } /
            i("DATATYPE") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Datatype, vec![e]) } /
            i("BOUND") _ "(" _ v:Var() _ ")" { Expression::Bound(v) } /
            (i("IRI") / i("URI")) _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Iri, vec![e]) } /
            i("BNODE") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::BNode, vec![e]) } /
            i("BNODE") NIL() { Expression::FunctionCall(Function::BNode, vec![]) }  /
            i("RAND") _ NIL() { Expression::FunctionCall(Function::Rand, vec![]) } /
            i("ABS") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Abs, vec![e]) } /
            i("CEIL") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Ceil, vec![e]) } /
            i("FLOOR") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Floor, vec![e]) } /
            i("ROUND") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Round, vec![e]) } /
            i("CONCAT") e:ExpressionList() { Expression::FunctionCall(Function::Concat, e) } /
            SubstringExpression() /
            i("STRLEN") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::StrLen, vec![e]) } /
            StrReplaceExpression() /
            i("UCASE") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::UCase, vec![e]) } /
            i("LCASE") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::LCase, vec![e]) } /
            i("ENCODE_FOR_URI") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::EncodeForUri, vec![e]) } /
            i("CONTAINS") _ "(" _ a:Argument() _ "," _ b:Argument() _ ")" { Expression::FunctionCall(Function::Contains, vec![a, b]) } /
            i("STRSTARTS") _ "(" _ a:Argument() _ "," _ b:Argument() _ ")" { Expression::FunctionCall(Function::StrStarts, vec![a, b]) } /
            i("STRENDS") _ "(" _ a:Argument() _ "," _ b:Argument() _ ")" { Expression::FunctionCall(Function::StrEnds, vec![a, b]) } /
            i("STRBEFORE") _ "(" _ a:Argument() _ "," _ b:Argument() _ ")" { Expression::FunctionCall(Function::StrBefore, vec![a, b]) } /
            i("STRAFTER") _ "(" _ a:Argument() _ "," _ b:Argument() _ ")" { Expression::FunctionCall(Function::StrAfter, vec![a, b]) } /
            i("YEAR") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Year, vec![e]) } /
            i("MONTH") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Month, vec![e]) } /
            i("DAY") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Day, vec![e]) } /
            i("HOURS") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Hours, vec![e]) } /
            i("MINUTES") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Minutes, vec![e]) } /
            i("SECONDS") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Seconds, vec![e]) } /
            i("TIMEZONE") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Timezone, vec![e]) } /
            i("TZ") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Tz, vec![e]) } /
            i("NOW") _ NIL() { Expression::FunctionCall(Function::Now, vec![]) } /
            i("UUID") _ NIL() { Expression::FunctionCall(Function::Uuid, vec![]) }/
            i("STRUUID") _ NIL() { Expression::FunctionCall(Function::StrUuid, vec![]) } /
            i("MD5") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Md5, vec![e]) } /
            i("SHA1") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Sha1, vec![e]) } /
            i("SHA256") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Sha256, vec![e]) } /
            i("SHA384") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Sha384, vec![e]) } /
            i("SHA512") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::Sha512, vec![e]) } /
            i("COALESCE") e:ExpressionList() { Expression::Coalesce(e) } /
            i("IF") _ "(" _ a:Argument() _ "," _ b:Argument() _ "," _ c:Argument() _ ")" { Expression::If(Box::new(a), Box::new(b), Box::new(c)) } /
            i("STRLANG") _ "(" _ a:Argument() _ "," _ b:Argument() _ ")" { Expression::FunctionCall(Function::StrLang, vec![a, b]) }  /
            i("STRLANGDIR") _ "(" _ a:Argument() _ "," _ b:Argument() _ "," _ c:Argument() _ ")" {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::StrLangDir, vec![a, b, c]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The STRLANGDIR function is only available in SPARQL 1.2")}
            } /
            i("STRDT") _ "(" _ a:Argument() _ "," _ b:Argument() _ ")" { Expression::FunctionCall(Function::StrDt, vec![a, b]) } /
            i("sameTerm") _ "(" _ a:Argument() _ "," _ b:Argument() _ ")" { Expression::SameTerm(Box::new(a), Box::new(b)) } /
            (i("isIRI") / i("isURI")) _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::IsIri, vec![e]) } /
            i("isBLANK") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::IsBlank, vec![e]) } /
            i("isLITERAL") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::IsLiteral, vec![e]) } /
            i("isNUMERIC") _ "(" _ e:Argument() _ ")" { Expression::FunctionCall(Function::IsNumeric, vec![e]) } /
            i("hasLang") _ "(" _ e:Argument() _ ")" {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::HasLang, vec![e]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The hasLang function is only available in SPARQL 1.2")}
            } /
            i("hasLangDir") _ "(" _ e:Argument() _ ")" {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::HasLangDir, vec![e]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The hasLangDir function is only available in SPARQL 1.2")}
            } /
            RegexExpression() /
            ExistsFunc() /
            NotExistsFunc() /
            i("TRIPLE") _ "(" _ s:Argument() _ "," _ p:Argument() "," _ o:Argument() ")" {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::Triple, vec![s, p, o]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The TRIPLE function is only available in SPARQL 1.2")}
            } /
            i("SUBJECT") _ "(" _ e:Argument() _ ")" {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::Subject, vec![e]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The SUBJECT function is only available in SPARQL 1.2")}
            } /
            i("PREDICATE") _ "(" _ e:Argument() _ ")" {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::Predicate, vec![e]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The PREDICATE function is only available in SPARQL 1.2")}
            } /
            i("OBJECT") _ "(" _ e:Argument() _ ")" {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::Object, vec![e]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The OBJECT function is only available in SPARQL 1.2")}
            } /
            i("isTriple") _ "(" _ e:Argument() _ ")" {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::IsTriple, vec![e]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The isTriple function is only available in SPARQL 1.2")}
            } /
            // [OPUS-4.8] (sq-v411r, SPARQ-PATCH) Zero-argument `MULTIPLICITY()` extension builtin
            // (the SPARQL 1.2 algebra `multiplicity` device): like `NOW()`/`RAND()` it takes an
            // empty arg list. To keep the shared `Function` enum byte-compatible with downstream
            // crates that exhaustively match it (sparopt/spareval), it is represented as a
            // `Function::Custom` with a reserved `urn:sparq:fn:multiplicity` IRI rather than a new
            // enum variant; the sparq engine recognises that IRI. NOT a W3C-standard callable
            // builtin — see `SPARQ-PATCHES.md`.
            i("MULTIPLICITY") _ NIL() {?
                #[cfg(feature = "sparql-12")]{Ok(Expression::FunctionCall(Function::Custom(NamedNode::new_unchecked("urn:sparq:fn:multiplicity")), vec![]))}
                #[cfg(not(feature = "sparql-12"))]{Err("The MULTIPLICITY function is only available in SPARQL 1.2")}
            } /
            i("ADJUST") _ "("  _ a:Argument() _ "," _ b:Argument() _ ")" {?
                #[cfg(feature = "sep-0002")]{Ok(Expression::FunctionCall(Function::Adjust, vec![a, b]))}
                #[cfg(not(feature = "sep-0002"))]{Err("The ADJUST function is only available in SPARQL-dev SEP 0002")}
            }

        rule RegexExpression() -> Expression =
            i("REGEX") _ "(" _ a:Argument() _ "," _ b:Argument() _ c:LastArgument()? ")" { Expression::FunctionCall(Function::Regex, [a, b].into_iter().chain(c).collect()) }

        // Read as optional. Trying the longer call first and then the shorter one from its start
        // would parse nested calls a number of times exponential in their depth.
        rule LastArgument() -> Expression = "," _ e:Argument() _ { e }


        rule SubstringExpression() -> Expression =
            i("SUBSTR") _ "(" _ a:Argument() _ "," _ b:Argument() _ c:LastArgument()? ")" { Expression::FunctionCall(Function::SubStr, [a, b].into_iter().chain(c).collect()) }


        rule StrReplaceExpression() -> Expression =
            i("REPLACE") _ "(" _ a:Argument() _ "," _ b:Argument() _ "," _ c:Argument() _ d:LastArgument()? ")" { Expression::FunctionCall(Function::Replace, [a, b, c].into_iter().chain(d).collect()) }

        rule ExistsFunc() -> Expression = i("EXISTS") _ p:GroupGraphPattern() { Expression::Exists(Box::new(p)) }

        rule NotExistsFunc() -> Expression = i("NOT") _ i("EXISTS") _ p:GroupGraphPattern() { Expression::Not(Box::new(Expression::Exists(Box::new(p)))) }

        rule Aggregate() -> AggregateExpression =
            i("COUNT") _ "(" _ distinct:Distinct() _ "*" _ ")" { AggregateExpression::CountSolutions { distinct } } /
            i("COUNT") _ "(" _ distinct:Distinct() _ expr:Argument() _ ")" { AggregateExpression::FunctionCall { name: AggregateFunction::Count, expr, distinct } } /
            i("SUM") _ "(" _ distinct:Distinct() _ expr:Argument() _ ")" { AggregateExpression::FunctionCall { name: AggregateFunction::Sum, expr, distinct } } /
            i("MIN") _ "(" _ distinct:Distinct() _ expr:Argument() _ ")" { AggregateExpression::FunctionCall { name: AggregateFunction::Min, expr, distinct } } /
            i("MAX") _ "(" _ distinct:Distinct() _ expr:Argument() _ ")" { AggregateExpression::FunctionCall { name: AggregateFunction::Max, expr, distinct } } /
            i("AVG") _ "(" _ distinct:Distinct() _ expr:Argument() _ ")" { AggregateExpression::FunctionCall { name: AggregateFunction::Avg, expr, distinct } } /
            i("SAMPLE") _ "(" _ distinct:Distinct() _ expr:Argument() _ ")" { AggregateExpression::FunctionCall { name: AggregateFunction::Sample, expr, distinct } } /
            i("GROUP_CONCAT") _ "(" _ distinct:Distinct() _ expr:Argument() _ separator:Separator()? ")" { AggregateExpression::FunctionCall { name: AggregateFunction::GroupConcat { separator }, expr, distinct } } /
            name:CustomAggregate() _ "(" _ distinct:Distinct() _ expr:Argument() _ ")" { AggregateExpression::FunctionCall { name: AggregateFunction::Custom(name), expr, distinct } }
        // Whether the keyword is there is decided before the argument is read, so that it is read
        // once. In `distinct:f(...)` it is the start of a name.
        rule Distinct() -> bool = i("DISTINCT") !RestOfPrefix() { true } / { false }
        rule RestOfPrefix() = (PN_CHARS() / ".")* ":"
        // Read as optional, as LastArgument is.
        rule Separator() -> String = ";" _ i("SEPARATOR") _ "=" _ s:String() _ { s }

        // Whether a name is an aggregate is known before the arguments are read, so that they are
        // read once.
        rule CustomAggregate() -> NamedNode = name:iri() {?
            if state.custom_aggregate_functions.contains(&name) {
                Ok(name)
            } else {
                Err("This custom function is a regular function and not an aggregate function")
            }
        }
        // Not matching a bare aggregate name either sends `<agg>(DISTINCT ?x)` to Aggregate.
        rule NotCustomAggregate() -> NamedNode = name:iri() {?
            if state.custom_aggregate_functions.contains(&name) {
                Err("This custom function is an aggregate function and not a regular function")
            } else {
                Ok(name)
            }
        }

        rule iriOrFunction() -> Expression = i:NotCustomAggregate() _ a:ArgList()? {
            match a {
                Some(a) => Expression::FunctionCall(Function::Custom(i), a),
                None => i.into(),
            }
        }

        rule RDFLiteral() -> Literal =
            value:String() suffix:RDFLiteral_suffix()? {?
                let (language, direction) = match suffix {
                    None => return Ok(Literal::new_simple_literal(value)),
                    Some(Either::Left(datatype)) => return Ok(Literal::new_typed_literal(value, datatype)),
                    Some(Either::Right(tag)) => tag,
                };
                #[cfg(feature = "sparql-12")]
                if let Some(is_ltr) = direction {
                    return Ok(Literal::new_directional_language_tagged_literal_unchecked(value, language.into_inner(), if is_ltr { oxrdf::BaseDirection::Ltr } else { oxrdf::BaseDirection::Rtl }))
                }
                #[cfg(not(feature = "sparql-12"))]
                if direction.is_some() {
                    return Err("Literal base directions are only supported in SPARQL 1.2")
                }
                Ok(Literal::new_language_tagged_literal_unchecked(value, language.into_inner()))
            }
        rule RDFLiteral_suffix() -> Either<NamedNode, (LanguageTag<String>, Option<bool>)> =
            _ "^^" _ datatype:iri() { Either::Left(datatype) } /
            _ tag:LANGDIR() { Either::Right(tag) }

        rule NumericLiteral() -> Literal  = NumericLiteralUnsigned() / NumericLiteralPositive() / NumericLiteralNegative()

        rule NumericLiteralUnsigned() -> Literal =
            d:$(DOUBLE()) { Literal::new_typed_literal(d, xsd::DOUBLE) } /
            d:$(DECIMAL()) { Literal::new_typed_literal(d, xsd::DECIMAL) } /
            i:$(INTEGER()) { Literal::new_typed_literal(i, xsd::INTEGER) }

        rule NumericLiteralPositive() -> Literal =
            d:$(DOUBLE_POSITIVE()) { Literal::new_typed_literal(d, xsd::DOUBLE) } /
            d:$(DECIMAL_POSITIVE()) { Literal::new_typed_literal(d, xsd::DECIMAL) } /
            i:$(INTEGER_POSITIVE()) { Literal::new_typed_literal(i, xsd::INTEGER) }


        rule NumericLiteralNegative() -> Literal =
            d:$(DOUBLE_NEGATIVE()) { Literal::new_typed_literal(d, xsd::DOUBLE) } /
            d:$(DECIMAL_NEGATIVE()) { Literal::new_typed_literal(d, xsd::DECIMAL) } /
            i:$(INTEGER_NEGATIVE()) { Literal::new_typed_literal(i, xsd::INTEGER) }

        // "Keywords are matched in a case-insensitive manner with the exception of the
        // keyword 'a'" (19.7 note 1) — that includes the boolean keywords, which always
        // denote the literals "true"/"false"^^xsd:boolean (the canonical lexical forms;
        // see the sparql10/expr-builtin#case-insensitive-booleans test).
        rule BooleanLiteral() -> Literal =
            i("true") { Literal::new_typed_literal("true", xsd::BOOLEAN) } /
            i("false") { Literal::new_typed_literal("false", xsd::BOOLEAN) }

        rule String() -> String = STRING_LITERAL_LONG1() / STRING_LITERAL_LONG2() / STRING_LITERAL1() / STRING_LITERAL2()

        rule iri() -> NamedNode = i:(IRIREF() / PrefixedName()) {
            NamedNode::from(i)
        }

        rule PrefixedName() -> Iri<String> = PNAME_LN() /
            ns:PNAME_NS() {? if let Some(iri) = state.prefix(ns)?.cloned() {
                Iri::parse(iri).map_err(|_| "prefix IRI parsing failed")
            } else {
                Err("Prefix not found")
            } }

        rule BlankNode() -> BlankNode = id:BLANK_NODE_LABEL() {?
            if let Some(start) = state.bgp_start {
                if *state.blank_node_scopes.entry(id.to_owned()).or_insert(start) != start {
                    return Err("Already used blank node id");
                }
            }
            Ok(BlankNode::new_unchecked(id))
        } / ANON() { anonymous_blank_node() }

        rule IRIREF() -> Iri<String> = "<" i:$((!['>'] [_])*) ">" {?
            let raw = unescape_iriref(i)?;
            // A relative reference reads the whole base, even if dot segments or a path of its
            // own leave little of it in the result.
            let read = i.len().max(state.base_length(&raw));
            state.charge(read - i.len())?;
            let iri = state.parse_iri(raw).ok_or("IRI parsing failed")?;
            state.charge(iri.as_str().len().saturating_sub(read))?;
            Ok(iri)
        }

        rule PNAME_NS() -> &'input str = ns:$(PN_PREFIX()?) ":" {
            ns
        }

        rule PNAME_LN() -> Iri<String> = ns:PNAME_NS() local:$(PN_LOCAL()) {?
            if let Some(base) = state.prefix(ns)? {
                let mut iri = String::with_capacity(base.len() + local.len());
                iri.push_str(base);
                for chunk in local.split('\\') { // We remove \
                    iri.push_str(chunk);
                }
                Iri::parse(iri).map_err(|_| "IRI parsing failed")
            } else {
                Err("Prefix not found")
            }
        }

        rule BLANK_NODE_LABEL() -> &'input str = "_:" b:$((['0'..='9'] / PN_CHARS_U()) PN_CHARS()* ("."+ PN_CHARS()+)*) {
            b
        }

        rule VAR1() -> &'input str = "?" v:$(VARNAME()) { v }

        rule VAR2() -> &'input str = "$" v:$(VARNAME()) { v }

        rule LANGDIR() -> (LanguageTag<String>, Option<bool>) = "@" l:$(['a' ..= 'z' | 'A' ..= 'Z']+ ("-" ['a' ..= 'z' | 'A' ..= 'Z' | '0' ..= '9']+)*) d:$("--" ['a' ..= 'z' | 'A' ..= 'Z']+)? {?
            Ok((
                LanguageTag::parse(l.to_ascii_lowercase()).map_err(|_| "language tag parsing failed")?,
                d.map(|d| match d {
                    "--ltr" => Ok(true),
                    "--rtl" => Ok(false),
                    _ => Err("the only base directions allowed are 'rtl' and 'ltr'")
                }).transpose()?
            ))
        }

        rule INTEGER() = ['0'..='9']+

        rule DECIMAL() = ['0'..='9']* "." ['0'..='9']+

        rule DOUBLE() = (['0'..='9']+ "." ['0'..='9']* / "." ['0'..='9']+ / ['0'..='9']+) EXPONENT()

        rule INTEGER_POSITIVE() = "+" INTEGER()

        rule DECIMAL_POSITIVE() = "+" DECIMAL()

        rule DOUBLE_POSITIVE() = "+" DOUBLE()

        rule INTEGER_NEGATIVE() = "-" INTEGER()

        rule DECIMAL_NEGATIVE() = "-" DECIMAL()

        rule DOUBLE_NEGATIVE() = "-" DOUBLE()

        rule EXPONENT() = ['e' | 'E'] ['+' | '-']? ['0'..='9']+

        rule STRING_LITERAL1() -> String = "'" l:$((STRING_LITERAL1_simple_char() / ECHAR() / UCHAR())*) "'" {?
             unescape_string(l)
        }
        rule STRING_LITERAL1_simple_char() = !['\u{27}' | '\u{5C}' | '\u{0A}' | '\u{0D}'] [_]


        rule STRING_LITERAL2() -> String = "\"" l:$((STRING_LITERAL2_simple_char() / ECHAR() / UCHAR())*) "\"" {?
             unescape_string(l)
        }
        rule STRING_LITERAL2_simple_char() = !['\u{22}' | '\u{5C}' | '\u{0A}' | '\u{0D}'] [_]

        rule STRING_LITERAL_LONG1() -> String = "'''" l:$(STRING_LITERAL_LONG1_inner()*) "'''" {?
             unescape_string(l)
        }
        rule STRING_LITERAL_LONG1_inner() = ("''" / "'")? (STRING_LITERAL_LONG1_simple_char() / ECHAR() / UCHAR())
        rule STRING_LITERAL_LONG1_simple_char() = !['\'' | '\\'] [_]

        rule STRING_LITERAL_LONG2() -> String = "\"\"\"" l:$(STRING_LITERAL_LONG2_inner()*) "\"\"\"" {?
             unescape_string(l)
        }
        rule STRING_LITERAL_LONG2_inner() = ("\"\"" / "\"")? (STRING_LITERAL_LONG2_simple_char() / ECHAR() / UCHAR())
        rule STRING_LITERAL_LONG2_simple_char() = !['"' | '\\'] [_]

        rule UCHAR() = "\\u" HEX() HEX() HEX() HEX() / "\\U" HEX() HEX() HEX() HEX() HEX() HEX() HEX() HEX()

        rule ECHAR() = "\\" ['t' | 'b' | 'n' | 'r' | 'f' | '"' |'\'' | '\\']

        rule NIL() = "(" WS()* ")"

        rule WS() = quiet! { ['\u{20}' | '\u{09}' | '\u{0D}' | '\u{0A}'] }

        rule ANON() = "[" WS()* "]"

        rule PN_CHARS_BASE() = ['A' ..= 'Z' | 'a' ..= 'z' | '\u{00C0}'..='\u{00D6}' | '\u{00D8}'..='\u{00F6}' | '\u{00F8}'..='\u{02FF}' | '\u{0370}'..='\u{037D}' | '\u{037F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}']

        rule PN_CHARS_U() = ['_'] / PN_CHARS_BASE()

        rule VARNAME() = (['0'..='9'] / PN_CHARS_U()) (['0' ..= '9' | '\u{00B7}' | '\u{0300}'..='\u{036F}' | '\u{203F}'..='\u{2040}'] / PN_CHARS_U())*

        rule PN_CHARS() = ['-' | '0' ..= '9' | '\u{00B7}' | '\u{0300}'..='\u{036F}' | '\u{203F}'..='\u{2040}'] / PN_CHARS_U()

        rule PN_PREFIX() = PN_CHARS_BASE() PN_CHARS()* ("."+ PN_CHARS()+)*

        rule PN_LOCAL() = (PN_CHARS_U() / [':' | '0'..='9'] / PLX()) (PN_CHARS() / [':'] / PLX())* (['.']+ (PN_CHARS() / [':'] / PLX())+)?

        rule PLX() = PERCENT() / PN_LOCAL_ESC()

        rule PERCENT() = ['%'] HEX() HEX()

        rule HEX() = ['0' ..= '9' | 'A' ..= 'F' | 'a' ..= 'f']

        rule PN_LOCAL_ESC() = ['\\'] ['_' | '~' | '.' | '-' | '!' | '$' | '&' | '\'' | '(' | ')' | '*' | '+' | ',' | ';' | '=' | '/' | '?' | '#' | '@' | '%']

        //space
        rule _() = quiet! { ([' ' | '\t' | '\n' | '\r'] / comment())* } p:position!() {? state.at(p) }

        //comment
        rule comment() = quiet! { ['#'] (!['\r' | '\n'] [_])* }

        rule i(literal: &'static str) = input: $([_]*<{literal.len()}>) {?
            if input.eq_ignore_ascii_case(literal) {
                Ok(())
            } else {
                Err(literal)
            }
        }
    }
}
