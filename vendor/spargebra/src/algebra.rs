//! [SPARQL 1.1 Query Algebra](https://www.w3.org/TR/sparql11-query/#sparqlQuery) representation.

use crate::term::*;
use oxrdf::LiteralRef;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::ptr;

#[cfg(test)]
mod print_tests;

// Count visits on the real formatting path. Tests reset the counter after parsing.
#[cfg(test)]
pub(super) fn print_visit() {
    print_tests::VISITS.with(|n| n.set(n.get() + 1));
}

// Invert parser::not_empty_fold. Above LONGEST_LEFT_CHAIN, only flatten a
// tree built by pairing adjacent operands in rounds. Otherwise preserve any
// longer left spine by keeping its first part in parentheses or braces.
fn chain<'a, T>(
    mut root: &'a T,
    unpaired: &RefCell<BTreeSet<*const T>>,
    split: impl Fn(&T) -> Option<(&T, &T)> + Copy,
) -> Vec<&'a T> {
    use crate::parser::LONGEST_LEFT_CHAIN;

    fn paired<'a, T>(
        node: &'a T,
        split: impl Fn(&T) -> Option<(&T, &T)> + Copy,
        operands: &mut Vec<&'a T>,
        unpaired: &mut BTreeSet<*const T>,
    ) -> Option<usize> {
        #[cfg(test)]
        print_visit();
        if let Some((a, b)) = split(node) {
            // A failed attempt can leave the entire right operand to be
            // printed separately. Remember failures along the descent.
            // Successful trees are flattened here or have bounded size.
            let key = ptr::from_ref(node);
            if unpaired.contains(&key) {
                return None;
            }
            let result = paired(a, split, operands, unpaired).and_then(|left| {
                let right = paired(b, split, operands, unpaired)?;
                (left.is_power_of_two() && right <= left).then_some(left + right)
            });
            if result.is_none() {
                unpaired.insert(key);
            }
            result
        } else {
            operands.push(node);
            Some(1)
        }
    }

    let mut operands = Vec::new();
    if paired(root, split, &mut operands, &mut unpaired.borrow_mut())
        .is_some_and(|n| n > LONGEST_LEFT_CHAIN)
    {
        return operands;
    }
    operands.clear();
    while operands.len() + 1 < LONGEST_LEFT_CHAIN {
        #[cfg(test)]
        print_visit();
        let Some((left, right)) = split(root) else {
            break;
        };
        operands.push(right);
        root = left;
    }
    operands.push(root);
    operands.reverse();
    operands
}

/// A [property path expression](https://www.w3.org/TR/sparql11-query/#defn_PropertyPathExpr).
#[derive(Eq, PartialEq, Debug, Clone, Hash)]
pub enum PropertyPathExpression {
    NamedNode(NamedNode),
    Reverse(Box<Self>),
    Sequence(Box<Self>, Box<Self>),
    Alternative(Box<Self>, Box<Self>),
    ZeroOrMore(Box<Self>),
    OneOrMore(Box<Self>),
    ZeroOrOne(Box<Self>),
    NegatedPropertySet(Vec<NamedNode>),
}

impl PropertyPathExpression {
    // PathAlternative, PathSequence, PathEltOrInverse, PathElt, PathPrimary
    // in increasing precedence. Only deep patterns need the minimal spelling.
    fn fmt_compact(
        &self,
        f: &mut fmt::Formatter<'_>,
        minimum: u8,
        cache: &PrintCache,
    ) -> fmt::Result {
        #[cfg(test)]
        print_visit();
        let level = match self {
            Self::Alternative(..) => 1,
            Self::Sequence(..) => 2,
            Self::Reverse(_) => 3,
            Self::ZeroOrMore(_) | Self::OneOrMore(_) | Self::ZeroOrOne(_) => 4,
            Self::NamedNode(_) | Self::NegatedPropertySet(_) => return fmt::Display::fmt(self, f),
        };
        if level < minimum {
            f.write_str("(")?;
        }
        match self {
            Self::Alternative(..) | Self::Sequence(..) => {
                let steps = chain(self, &cache.paths, |p| match (level, p) {
                    (1, Self::Alternative(a, b)) | (2, Self::Sequence(a, b)) => Some((a, b)),
                    _ => None,
                });
                for (i, step) in steps.into_iter().enumerate() {
                    if i > 0 {
                        f.write_str(if level == 1 { " | " } else { " / " })?;
                    }
                    step.fmt_compact(f, level + 1, cache)?;
                }
            }
            Self::Reverse(p) => {
                f.write_str("^")?;
                p.fmt_compact(f, 4, cache)?;
            }
            Self::ZeroOrMore(p) | Self::OneOrMore(p) | Self::ZeroOrOne(p) => {
                p.fmt_compact(f, 5, cache)?;
                f.write_str(match self {
                    Self::ZeroOrMore(_) => "*",
                    Self::OneOrMore(_) => "+",
                    _ => "?",
                })?;
            }
            _ => (),
        }
        if level < minimum {
            f.write_str(")")?;
        }
        Ok(())
    }

    /// Formats using the [SPARQL S-Expression syntax](https://jena.apache.org/documentation/notes/sse.html).
    pub(crate) fn fmt_sse(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::NamedNode(p) => write!(f, "{p}"),
            Self::Reverse(p) => {
                f.write_str("(reverse ")?;
                p.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Alternative(a, b) => {
                f.write_str("(alt ")?;
                a.fmt_sse(f)?;
                f.write_str(" ")?;
                b.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Sequence(a, b) => {
                f.write_str("(seq ")?;
                a.fmt_sse(f)?;
                f.write_str(" ")?;
                b.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::ZeroOrMore(p) => {
                f.write_str("(path* ")?;
                p.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::OneOrMore(p) => {
                f.write_str("(path+ ")?;
                p.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::ZeroOrOne(p) => {
                f.write_str("(path? ")?;
                p.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::NegatedPropertySet(p) => {
                f.write_str("(notoneof")?;
                for p in p {
                    write!(f, " {p}")?;
                }
                f.write_str(")")
            }
        }
    }
}

impl fmt::Display for PropertyPathExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(test)]
        print_visit();
        match self {
            Self::NamedNode(p) => p.fmt(f),
            Self::Reverse(p) => write!(f, "^({p})"),
            Self::Sequence(a, b) => write!(f, "({a} / {b})"),
            Self::Alternative(a, b) => write!(f, "({a} | {b})"),
            Self::ZeroOrMore(p) => write!(f, "({p})*"),
            Self::OneOrMore(p) => write!(f, "({p})+"),
            Self::ZeroOrOne(p) => write!(f, "({p})?"),
            Self::NegatedPropertySet(p) => {
                f.write_str("!(")?;
                for (i, c) in p.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" | ")?;
                    }
                    write!(f, "{c}")?;
                }
                f.write_str(")")
            }
        }
    }
}

impl From<NamedNode> for PropertyPathExpression {
    fn from(p: NamedNode) -> Self {
        Self::NamedNode(p)
    }
}

/// An [expression](https://www.w3.org/TR/sparql11-query/#expressions).
#[derive(Eq, PartialEq, Debug, Clone, Hash)]
pub enum Expression {
    NamedNode(NamedNode),
    Literal(Literal),
    Variable(Variable),
    /// [Logical-or](https://www.w3.org/TR/sparql11-query/#func-logical-or).
    Or(Box<Self>, Box<Self>),
    /// [Logical-and](https://www.w3.org/TR/sparql11-query/#func-logical-and).
    And(Box<Self>, Box<Self>),
    /// [RDFterm-equal](https://www.w3.org/TR/sparql11-query/#func-RDFterm-equal) and all the XSD equalities.
    Equal(Box<Self>, Box<Self>),
    /// [sameTerm](https://www.w3.org/TR/sparql11-query/#func-sameTerm).
    SameTerm(Box<Self>, Box<Self>),
    /// [op:numeric-greater-than](https://www.w3.org/TR/xpath-functions-31/#func-numeric-greater-than) and other XSD greater than operators.
    Greater(Box<Self>, Box<Self>),
    GreaterOrEqual(Box<Self>, Box<Self>),
    /// [op:numeric-less-than](https://www.w3.org/TR/xpath-functions-31/#func-numeric-less-than) and other XSD greater than operators.
    Less(Box<Self>, Box<Self>),
    LessOrEqual(Box<Self>, Box<Self>),
    /// [IN](https://www.w3.org/TR/sparql11-query/#func-in)
    In(Box<Self>, Vec<Self>),
    /// [op:numeric-add](https://www.w3.org/TR/xpath-functions-31/#func-numeric-add) and other XSD additions.
    Add(Box<Self>, Box<Self>),
    /// [op:numeric-subtract](https://www.w3.org/TR/xpath-functions-31/#func-numeric-subtract) and other XSD subtractions.
    Subtract(Box<Self>, Box<Self>),
    /// [op:numeric-multiply](https://www.w3.org/TR/xpath-functions-31/#func-numeric-multiply) and other XSD multiplications.
    Multiply(Box<Self>, Box<Self>),
    /// [op:numeric-divide](https://www.w3.org/TR/xpath-functions-31/#func-numeric-divide) and other XSD divides.
    Divide(Box<Self>, Box<Self>),
    /// [op:numeric-unary-plus](https://www.w3.org/TR/xpath-functions-31/#func-numeric-unary-plus) and other XSD unary plus.
    UnaryPlus(Box<Self>),
    /// [op:numeric-unary-minus](https://www.w3.org/TR/xpath-functions-31/#func-numeric-unary-minus) and other XSD unary minus.
    UnaryMinus(Box<Self>),
    /// [fn:not](https://www.w3.org/TR/xpath-functions-31/#func-not).
    Not(Box<Self>),
    /// [EXISTS](https://www.w3.org/TR/sparql11-query/#func-filter-exists).
    Exists(Box<GraphPattern>),
    /// [BOUND](https://www.w3.org/TR/sparql11-query/#func-bound).
    Bound(Variable),
    /// [IF](https://www.w3.org/TR/sparql11-query/#func-if).
    If(Box<Self>, Box<Self>, Box<Self>),
    /// [COALESCE](https://www.w3.org/TR/sparql11-query/#func-coalesce).
    Coalesce(Vec<Self>),
    /// A regular function call.
    FunctionCall(Function, Vec<Self>),
}

impl Expression {
    /// Formats using the [SPARQL S-Expression syntax](https://jena.apache.org/documentation/notes/sse.html).
    pub(crate) fn fmt_sse(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::NamedNode(node) => write!(f, "{node}"),
            Self::Literal(l) => write!(f, "{l}"),
            Self::Variable(var) => write!(f, "{var}"),
            Self::Or(a, b) => fmt_sse_binary_expression(f, "||", a, b),
            Self::And(a, b) => fmt_sse_binary_expression(f, "&&", a, b),
            Self::Equal(a, b) => fmt_sse_binary_expression(f, "=", a, b),
            Self::SameTerm(a, b) => fmt_sse_binary_expression(f, "sameTerm", a, b),
            Self::Greater(a, b) => fmt_sse_binary_expression(f, ">", a, b),
            Self::GreaterOrEqual(a, b) => fmt_sse_binary_expression(f, ">=", a, b),
            Self::Less(a, b) => fmt_sse_binary_expression(f, "<", a, b),
            Self::LessOrEqual(a, b) => fmt_sse_binary_expression(f, "<=", a, b),
            Self::In(a, b) => {
                f.write_str("(in ")?;
                a.fmt_sse(f)?;
                for p in b {
                    f.write_str(" ")?;
                    p.fmt_sse(f)?;
                }
                f.write_str(")")
            }
            Self::Add(a, b) => fmt_sse_binary_expression(f, "+", a, b),
            Self::Subtract(a, b) => fmt_sse_binary_expression(f, "-", a, b),
            Self::Multiply(a, b) => fmt_sse_binary_expression(f, "*", a, b),
            Self::Divide(a, b) => fmt_sse_binary_expression(f, "/", a, b),
            Self::UnaryPlus(e) => fmt_sse_unary_expression(f, "+", e),
            Self::UnaryMinus(e) => fmt_sse_unary_expression(f, "-", e),
            Self::Not(e) => fmt_sse_unary_expression(f, "!", e),
            Self::FunctionCall(function, parameters) => {
                f.write_str("( ")?;
                function.fmt_sse(f)?;
                for p in parameters {
                    f.write_str(" ")?;
                    p.fmt_sse(f)?;
                }
                f.write_str(")")
            }
            Self::Exists(p) => {
                f.write_str("(exists ")?;
                p.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Bound(v) => {
                write!(f, "(bound {v})")
            }
            Self::If(a, b, c) => {
                f.write_str("(if ")?;
                a.fmt_sse(f)?;
                f.write_str(" ")?;
                b.fmt_sse(f)?;
                f.write_str(" ")?;
                c.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Coalesce(parameters) => {
                f.write_str("(coalesce")?;
                for p in parameters {
                    f.write_str(" ")?;
                    p.fmt_sse(f)?;
                }
                f.write_str(")")
            }
        }
    }

    fn walk<'a>(&'a self, callback: &mut impl FnMut(&'a Self)) {
        #[cfg(test)]
        print_visit();
        callback(self);
        match self {
            Self::Variable(_)
            | Self::Bound(_)
            | Self::NamedNode(_)
            | Self::Literal(_)
            | Self::Exists(_) => (),
            Self::UnaryPlus(i) | Self::UnaryMinus(i) | Self::Not(i) => i.walk(callback),
            Self::Or(l, r)
            | Self::And(l, r)
            | Self::Equal(l, r)
            | Self::SameTerm(l, r)
            | Self::Greater(l, r)
            | Self::GreaterOrEqual(l, r)
            | Self::Less(l, r)
            | Self::LessOrEqual(l, r)
            | Self::Add(l, r)
            | Self::Subtract(l, r)
            | Self::Multiply(l, r)
            | Self::Divide(l, r) => {
                l.walk(callback);
                r.walk(callback);
            }
            Self::If(c, l, r) => {
                c.walk(callback);
                l.walk(callback);
                r.walk(callback);
            }
            Self::Coalesce(l) | Self::FunctionCall(_, l) => {
                for e in l {
                    e.walk(callback);
                }
            }
            Self::In(l, r) => {
                l.walk(callback);
                for e in r {
                    e.walk(callback);
                }
            }
        }
    }

    fn lookup_used_variable<'a>(&'a self, callback: &mut impl FnMut(&'a Variable)) {
        self.walk(&mut |e| {
            if let Self::Variable(v) | Self::Bound(v) = e {
                callback(v)
            } else if let Self::Exists(p) = e {
                p.lookup_used_variables(callback)
            }
        })
    }
}

// Aggregate calls are replaced with fresh variables by the parser. Expand
// those variables at their uses, only within the SELECT that binds them.
type AggregateMap<'a> = BTreeMap<&'a Variable, (usize, &'a AggregateExpression)>;

// One cache per formatting operation. The algebra is an immutable tree for
// its entire lifetime. Addresses identify nodes without hashing their contents
// and are never dereferenced. Each pattern belongs to just one SELECT scope.
#[derive(Default)]
struct PrintCache {
    blocks: RefCell<BTreeMap<*const GraphPattern, Option<Block>>>,
    orders: RefCell<BTreeMap<(*const GraphPattern, bool), CallOrder>>,
    unions: RefCell<BTreeSet<*const GraphPattern>>,
    logical: RefCell<BTreeSet<*const Expression>>,
    paths: RefCell<BTreeSet<*const PropertyPathExpression>>,
    group_depths: RefCell<BTreeMap<*const GraphPattern, usize>>,
}

impl PrintCache {
    fn context(&self, pattern: &GraphPattern) -> FormatContext<'_> {
        // Only the fallback for a bare Group restarts with the depth of
        // its own WHERE. Save those depths on the initial traversal.
        let known = self
            .group_depths
            .borrow()
            .get(&ptr::from_ref(pattern))
            .copied();
        let depth = known.unwrap_or_else(|| {
            crate::parser::pattern_depth_with_groups(pattern, &|inner, depth| {
                self.group_depths
                    .borrow_mut()
                    .insert(ptr::from_ref(inner), depth);
            })
        });
        FormatContext::new(self, depth)
    }

    fn triples_block(&self, pattern: &GraphPattern) -> bool {
        use GraphPattern as G;
        #[cfg(test)]
        print_visit();
        match pattern {
            G::Bgp { patterns } => !patterns.is_empty(),
            G::Path { .. } => true,
            // A run of non-triples (e.g. GRAPH or VALUES) needs no cache.
            G::Join { right, .. }
                if matches!(
                    right.as_ref(),
                    G::Bgp { .. } | G::Path { .. } | G::Join { .. }
                ) =>
            {
                Self::block(pattern, &mut self.blocks.borrow_mut()).is_some_and(|b| {
                    if b.len <= crate::parser::LONGEST_LEFT_CHAIN {
                        b.left_fold
                    } else {
                        b.paired
                    }
                })
            }
            _ => false,
        }
    }

    fn block(
        pattern: &GraphPattern,
        cache: &mut BTreeMap<*const GraphPattern, Option<Block>>,
    ) -> Option<Block> {
        use GraphPattern as G;
        #[cfg(test)]
        print_visit();
        match pattern {
            G::Bgp { patterns } if !patterns.is_empty() => Some(Block::leaf(BlockItem::Bgp)),
            G::Path { .. } => Some(Block::leaf(BlockItem::Path)),
            G::Join { left, right } => {
                let key = ptr::from_ref(pattern);
                if let Some(block) = cache.get(&key) {
                    return *block;
                }
                let block =
                    Self::block(right, cache).and_then(|r| Self::block(left, cache)?.join(r));
                cache.insert(key, block);
                block
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct FormatContext<'a> {
    cache: &'a PrintCache,
    calls: Option<&'a AggregateMap<'a>>,
    end: usize,
    tree_depth: usize,
}

impl<'a> FormatContext<'a> {
    fn new(cache: &'a PrintCache, tree_depth: usize) -> Self {
        Self {
            cache,
            calls: None,
            end: 0,
            tree_depth,
        }
    }

    // A legal flat expression, path or UNION can exceed the parser's
    // delimiter budget when every operator gets its own parentheses.
    fn compact(self) -> bool {
        self.tree_depth >= crate::parser::MAX_RECURSION_DEPTH
    }

    fn position(self, var: &Variable) -> Option<usize> {
        #[cfg(test)]
        print_visit();
        let &(index, _) = self.calls?.get(var)?;
        (index < self.end).then_some(index)
    }

    // An EXISTS inside an argument can refer to a previously read call.
    // Shrinking the range also terminates on cyclic, caller-built bindings.
    fn get(self, var: &Variable) -> Option<Sparql<'a, AggregateExpression>> {
        #[cfg(test)]
        print_visit();
        let &(index, call) = self.calls?.get(var)?;
        (index < self.end).then_some(Sparql(call, Self { end: index, ..self }))
    }
}

struct Sparql<'a, T>(&'a T, FormatContext<'a>);

impl fmt::Display for Expression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Sparql(self, FormatContext::new(&PrintCache::default(), 0)).fmt(f)
    }
}

impl<'a> fmt::Display for Sparql<'a, Expression> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Expression as E;
        #[cfg(test)]
        print_visit();

        let expr = |e: &'a Expression| Self(e, self.1);
        let wrap = !self.1.compact() && self.precedence() <= Precedence::Relational;
        if wrap {
            f.write_str("(")?;
        }
        match self.0 {
            E::NamedNode(node) => node.fmt(f),
            E::Literal(l) => sparql_term(l).fmt(f),
            E::Variable(var) => match self.1.get(var) {
                Some(aggregate) => aggregate.fmt(f),
                None => var.fmt(f),
            },
            E::Or(a, b) => self.binary(f, a, " || ", b),
            E::And(a, b) => self.binary(f, a, " && ", b),
            E::Equal(a, b) => self.binary(f, a, " = ", b),
            E::SameTerm(a, b) => write!(f, "sameTerm({}, {})", expr(a), expr(b)),
            E::Greater(a, b) => self.binary(f, a, " > ", b),
            E::GreaterOrEqual(a, b) => self.binary(f, a, " >= ", b),
            E::Less(a, b) => self.binary(f, a, " < ", b),
            E::LessOrEqual(a, b) => self.binary(f, a, " <= ", b),
            E::In(a, b) => {
                expr(a).operand(f, expr(a).precedence() <= Precedence::Relational)?;
                f.write_str(" IN ")?;
                write_arg_list(b.iter().map(expr), f)
            }
            E::Add(a, b) => self.binary(f, a, " + ", b),
            E::Subtract(a, b) => self.binary(f, a, " - ", b),
            E::Multiply(a, b) => self.binary(f, a, " * ", b),
            E::Divide(a, b) => self.binary(f, a, " / ", b),
            E::UnaryPlus(e) | E::UnaryMinus(e) | E::Not(e) => {
                if let E::Not(_) = self.0 {
                    if let E::Exists(p) = e.as_ref() {
                        return write!(f, "NOT EXISTS {}", SparqlGroup(p, self.1));
                    }
                    if self.1.compact() {
                        match e.as_ref() {
                            E::Equal(a, b) => return self.binary(f, a, " != ", b),
                            E::In(a, b) => {
                                expr(a)
                                    .operand(f, expr(a).precedence() <= Precedence::Relational)?;
                                f.write_str(" NOT IN ")?;
                                return write_arg_list(b.iter().map(expr), f);
                            }
                            _ => (),
                        }
                    }
                    f.write_str("!")?;
                } else if matches!(self.0, E::UnaryPlus(_)) {
                    f.write_str("+")?;
                } else {
                    f.write_str("-")?;
                }
                // A sign takes a primary expression. Only SPARQL 1.2 allows
                // another unary expression directly after '!'.
                let nested = matches!(e.as_ref(), E::UnaryPlus(_) | E::UnaryMinus(_) | E::Not(_))
                    && !(cfg!(feature = "sparql-12") && matches!(self.0, E::Not(_)));
                expr(e).operand(f, nested || expr(e).precedence() < Precedence::Unary)
            }
            E::FunctionCall(function, parameters) => {
                write!(f, "{function}")?;
                write_arg_list(parameters.iter().map(expr), f)
            }
            E::Bound(v) => write!(f, "BOUND({v})"),
            E::Exists(p) => write!(f, "EXISTS {}", SparqlGroup(p, self.1)),
            E::If(a, b, c) => write!(f, "IF({}, {}, {})", expr(a), expr(b), expr(c)),
            E::Coalesce(parameters) => {
                f.write_str("COALESCE")?;
                write_arg_list(parameters.iter().map(expr), f)
            }
        }?;
        if wrap {
            f.write_str(")")?;
        }
        Ok(())
    }
}

// Both the arithmetic operators and the logical connectives associate to
// the left. Comparisons may not be chained. Keep the established parentheses
// on logical/relational expressions unless nesting depth is at a premium.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Precedence {
    Or,
    And,
    Relational,
    Additive,
    Multiplicative,
    Unary,
}

impl Sparql<'_, Expression> {
    fn precedence(&self) -> Precedence {
        use Expression as E;
        use Precedence as P;
        #[cfg(test)]
        print_visit();

        match self.0 {
            E::Or(..) => P::Or,
            E::And(..) => P::And,
            E::Equal(..)
            | E::Greater(..)
            | E::GreaterOrEqual(..)
            | E::Less(..)
            | E::LessOrEqual(..)
            | E::In(..) => P::Relational,
            E::Not(e) if self.1.compact() && matches!(e.as_ref(), E::Equal(..) | E::In(..)) => {
                P::Relational
            }
            E::Add(..) | E::Subtract(..) => P::Additive,
            E::Multiply(..) | E::Divide(..) => P::Multiplicative,
            _ => P::Unary,
        }
    }

    fn binary(
        &self,
        f: &mut fmt::Formatter<'_>,
        left: &Expression,
        op: &str,
        right: &Expression,
    ) -> fmt::Result {
        let level = self.precedence();
        if self.1.compact() && level <= Precedence::And {
            let operands = chain(self.0, &self.1.cache.logical, |e| match (level, e) {
                (Precedence::And, Expression::And(a, b))
                | (Precedence::Or, Expression::Or(a, b)) => Some((a, b)),
                _ => None,
            });
            for (i, operand) in operands.into_iter().enumerate() {
                if i > 0 {
                    f.write_str(op)?;
                }
                let operand = Sparql(operand, self.1);
                operand.operand(f, operand.precedence() <= level)?;
            }
            return Ok(());
        }
        let lhs = Sparql(left, self.1);
        let rhs = Sparql(right, self.1);
        lhs.operand(
            f,
            lhs.precedence() < level
                || (level == Precedence::Relational && lhs.precedence() == level),
        )?;
        f.write_str(op)?;
        rhs.operand(f, rhs.precedence() <= level)
    }

    fn operand(&self, f: &mut fmt::Formatter<'_>, parentheses: bool) -> fmt::Result {
        if parentheses && (self.1.compact() || self.precedence() > Precedence::Relational) {
            write!(f, "({self})")
        } else {
            fmt::Display::fmt(self, f)
        }
    }

    fn constraint(&self, f: &mut fmt::Formatter<'_>, keyword: &str) -> fmt::Result {
        use Expression as E;

        if self.1.compact()
            && (matches!(
                self.0,
                E::Bound(_)
                    | E::If(..)
                    | E::Coalesce(_)
                    | E::FunctionCall(..)
                    | E::Exists(_)
                    | E::SameTerm(..)
            ) || matches!(self.0, E::Not(e) if matches!(e.as_ref(), E::Exists(_))))
        {
            write!(f, "{keyword} {self}")
        } else {
            write!(f, "{keyword}({self})")
        }
    }
}

impl From<NamedNode> for Expression {
    fn from(p: NamedNode) -> Self {
        Self::NamedNode(p)
    }
}

impl From<Literal> for Expression {
    fn from(p: Literal) -> Self {
        Self::Literal(p)
    }
}

impl From<Variable> for Expression {
    fn from(v: Variable) -> Self {
        Self::Variable(v)
    }
}

impl From<NamedNodePattern> for Expression {
    fn from(p: NamedNodePattern) -> Self {
        match p {
            NamedNodePattern::NamedNode(p) => p.into(),
            NamedNodePattern::Variable(p) => p.into(),
        }
    }
}

fn write_arg_list(
    params: impl IntoIterator<Item = impl fmt::Display>,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    f.write_str("(")?;
    let mut cont = false;
    for p in params {
        if cont {
            f.write_str(", ")?;
        }
        p.fmt(f)?;
        cont = true;
    }
    f.write_str(")")
}

/// A function name.
#[derive(Eq, PartialEq, Debug, Clone, Hash)]
pub enum Function {
    Str,
    Lang,
    LangMatches,
    Datatype,
    Iri,
    BNode,
    Rand,
    Abs,
    Ceil,
    Floor,
    Round,
    Concat,
    SubStr,
    StrLen,
    Replace,
    UCase,
    LCase,
    EncodeForUri,
    Contains,
    StrStarts,
    StrEnds,
    StrBefore,
    StrAfter,
    Year,
    Month,
    Day,
    Hours,
    Minutes,
    Seconds,
    Timezone,
    Tz,
    Now,
    Uuid,
    StrUuid,
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    StrLang,
    StrDt,
    IsIri,
    IsBlank,
    IsLiteral,
    IsNumeric,
    Regex,
    #[cfg(feature = "sparql-12")]
    Triple,
    #[cfg(feature = "sparql-12")]
    Subject,
    #[cfg(feature = "sparql-12")]
    Predicate,
    #[cfg(feature = "sparql-12")]
    Object,
    #[cfg(feature = "sparql-12")]
    IsTriple,
    #[cfg(feature = "sparql-12")]
    LangDir,
    #[cfg(feature = "sparql-12")]
    HasLang,
    #[cfg(feature = "sparql-12")]
    HasLangDir,
    #[cfg(feature = "sparql-12")]
    StrLangDir,
    #[cfg(feature = "sep-0002-algebra")]
    Adjust,
    Custom(NamedNode),
}

impl Function {
    /// Formats using the [SPARQL S-Expression syntax](https://jena.apache.org/documentation/notes/sse.html).
    pub(crate) fn fmt_sse(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::Str => f.write_str("str"),
            Self::Lang => f.write_str("lang"),
            Self::LangMatches => f.write_str("langmatches"),
            Self::Datatype => f.write_str("datatype"),
            Self::Iri => f.write_str("iri"),
            Self::BNode => f.write_str("bnode"),
            Self::Rand => f.write_str("rand"),
            Self::Abs => f.write_str("abs"),
            Self::Ceil => f.write_str("ceil"),
            Self::Floor => f.write_str("floor"),
            Self::Round => f.write_str("round"),
            Self::Concat => f.write_str("concat"),
            Self::SubStr => f.write_str("substr"),
            Self::StrLen => f.write_str("strlen"),
            Self::Replace => f.write_str("replace"),
            Self::UCase => f.write_str("ucase"),
            Self::LCase => f.write_str("lcase"),
            Self::EncodeForUri => f.write_str("encode_for_uri"),
            Self::Contains => f.write_str("contains"),
            Self::StrStarts => f.write_str("strstarts"),
            Self::StrEnds => f.write_str("strends"),
            Self::StrBefore => f.write_str("strbefore"),
            Self::StrAfter => f.write_str("strafter"),
            Self::Year => f.write_str("year"),
            Self::Month => f.write_str("month"),
            Self::Day => f.write_str("day"),
            Self::Hours => f.write_str("hours"),
            Self::Minutes => f.write_str("minutes"),
            Self::Seconds => f.write_str("seconds"),
            Self::Timezone => f.write_str("timezone"),
            Self::Tz => f.write_str("tz"),
            Self::Now => f.write_str("now"),
            Self::Uuid => f.write_str("uuid"),
            Self::StrUuid => f.write_str("struuid"),
            Self::Md5 => f.write_str("md5"),
            Self::Sha1 => f.write_str("sha1"),
            Self::Sha256 => f.write_str("sha256"),
            Self::Sha384 => f.write_str("sha384"),
            Self::Sha512 => f.write_str("sha512"),
            Self::StrLang => f.write_str("strlang"),
            Self::StrDt => f.write_str("strdt"),
            Self::IsIri => f.write_str("isiri"),
            Self::IsBlank => f.write_str("isblank"),
            Self::IsLiteral => f.write_str("isliteral"),
            Self::IsNumeric => f.write_str("isnumeric"),
            Self::Regex => f.write_str("regex"),
            #[cfg(feature = "sparql-12")]
            Self::Triple => f.write_str("triple"),
            #[cfg(feature = "sparql-12")]
            Self::Subject => f.write_str("subject"),
            #[cfg(feature = "sparql-12")]
            Self::Predicate => f.write_str("predicate"),
            #[cfg(feature = "sparql-12")]
            Self::Object => f.write_str("object"),
            #[cfg(feature = "sparql-12")]
            Self::IsTriple => f.write_str("istriple"),
            #[cfg(feature = "sparql-12")]
            Function::LangDir => f.write_str("langdir"),
            #[cfg(feature = "sparql-12")]
            Function::HasLang => f.write_str("haslang"),
            #[cfg(feature = "sparql-12")]
            Function::HasLangDir => f.write_str("haslangdir"),
            #[cfg(feature = "sparql-12")]
            Function::StrLangDir => f.write_str("strlangdir"),
            #[cfg(feature = "sep-0002-algebra")]
            Self::Adjust => f.write_str("adjust"),
            Self::Custom(iri) => write!(f, "{iri}"),
        }
    }
}

impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Str => f.write_str("STR"),
            Self::Lang => f.write_str("LANG"),
            Self::LangMatches => f.write_str("LANGMATCHES"),
            Self::Datatype => f.write_str("DATATYPE"),
            Self::Iri => f.write_str("IRI"),
            Self::BNode => f.write_str("BNODE"),
            Self::Rand => f.write_str("RAND"),
            Self::Abs => f.write_str("ABS"),
            Self::Ceil => f.write_str("CEIL"),
            Self::Floor => f.write_str("FLOOR"),
            Self::Round => f.write_str("ROUND"),
            Self::Concat => f.write_str("CONCAT"),
            Self::SubStr => f.write_str("SUBSTR"),
            Self::StrLen => f.write_str("STRLEN"),
            Self::Replace => f.write_str("REPLACE"),
            Self::UCase => f.write_str("UCASE"),
            Self::LCase => f.write_str("LCASE"),
            Self::EncodeForUri => f.write_str("ENCODE_FOR_URI"),
            Self::Contains => f.write_str("CONTAINS"),
            Self::StrStarts => f.write_str("STRSTARTS"),
            Self::StrEnds => f.write_str("STRENDS"),
            Self::StrBefore => f.write_str("STRBEFORE"),
            Self::StrAfter => f.write_str("STRAFTER"),
            Self::Year => f.write_str("YEAR"),
            Self::Month => f.write_str("MONTH"),
            Self::Day => f.write_str("DAY"),
            Self::Hours => f.write_str("HOURS"),
            Self::Minutes => f.write_str("MINUTES"),
            Self::Seconds => f.write_str("SECONDS"),
            Self::Timezone => f.write_str("TIMEZONE"),
            Self::Tz => f.write_str("TZ"),
            Self::Now => f.write_str("NOW"),
            Self::Uuid => f.write_str("UUID"),
            Self::StrUuid => f.write_str("STRUUID"),
            Self::Md5 => f.write_str("MD5"),
            Self::Sha1 => f.write_str("SHA1"),
            Self::Sha256 => f.write_str("SHA256"),
            Self::Sha384 => f.write_str("SHA384"),
            Self::Sha512 => f.write_str("SHA512"),
            Self::StrLang => f.write_str("STRLANG"),
            Self::StrDt => f.write_str("STRDT"),
            Self::IsIri => f.write_str("isIRI"),
            Self::IsBlank => f.write_str("isBLANK"),
            Self::IsLiteral => f.write_str("isLITERAL"),
            Self::IsNumeric => f.write_str("isNUMERIC"),
            Self::Regex => f.write_str("REGEX"),
            #[cfg(feature = "sparql-12")]
            Self::Triple => f.write_str("TRIPLE"),
            #[cfg(feature = "sparql-12")]
            Self::Subject => f.write_str("SUBJECT"),
            #[cfg(feature = "sparql-12")]
            Self::Predicate => f.write_str("PREDICATE"),
            #[cfg(feature = "sparql-12")]
            Self::Object => f.write_str("OBJECT"),
            #[cfg(feature = "sparql-12")]
            Self::IsTriple => f.write_str("isTRIPLE"),
            #[cfg(feature = "sparql-12")]
            Function::LangDir => f.write_str("LANGDIR"),
            #[cfg(feature = "sparql-12")]
            Function::HasLang => f.write_str("hasLANG"),
            #[cfg(feature = "sparql-12")]
            Function::HasLangDir => f.write_str("hasLANGDIR"),
            #[cfg(feature = "sparql-12")]
            Function::StrLangDir => f.write_str("STRLANGDIR"),
            #[cfg(feature = "sep-0002-algebra")]
            Self::Adjust => f.write_str("ADJUST"),
            Self::Custom(iri) => iri.fmt(f),
        }
    }
}

/// A SPARQL query [graph pattern](https://www.w3.org/TR/sparql11-query/#sparqlQuery).
#[derive(Eq, PartialEq, Debug, Clone, Hash)]
pub enum GraphPattern {
    /// A [basic graph pattern](https://www.w3.org/TR/sparql11-query/#defn_BasicGraphPattern).
    Bgp { patterns: Vec<TriplePattern> },
    /// A [property path pattern](https://www.w3.org/TR/sparql11-query/#defn_evalPP_predicate).
    Path {
        subject: TermPattern,
        path: PropertyPathExpression,
        object: TermPattern,
    },
    /// [Join](https://www.w3.org/TR/sparql11-query/#defn_algJoin).
    Join { left: Box<Self>, right: Box<Self> },
    /// [LeftJoin](https://www.w3.org/TR/sparql11-query/#defn_algLeftJoin).
    LeftJoin {
        left: Box<Self>,
        right: Box<Self>,
        expression: Option<Expression>,
    },
    /// Lateral join i.e. evaluate right for all result row of left
    #[cfg(feature = "sep-0006")]
    Lateral { left: Box<Self>, right: Box<Self> },
    /// [Filter](https://www.w3.org/TR/sparql11-query/#defn_algFilter).
    Filter { expr: Expression, inner: Box<Self> },
    /// [Union](https://www.w3.org/TR/sparql11-query/#defn_algUnion).
    Union { left: Box<Self>, right: Box<Self> },
    Graph {
        name: NamedNodePattern,
        inner: Box<Self>,
    },
    /// [Extend](https://www.w3.org/TR/sparql11-query/#defn_extend).
    Extend {
        inner: Box<Self>,
        variable: Variable,
        expression: Expression,
    },
    /// [Minus](https://www.w3.org/TR/sparql11-query/#defn_algMinus).
    Minus { left: Box<Self>, right: Box<Self> },
    /// A table used to provide inline values
    Values {
        variables: Vec<Variable>,
        bindings: Vec<Vec<Option<GroundTerm>>>,
    },
    /// [OrderBy](https://www.w3.org/TR/sparql11-query/#defn_algOrdered).
    OrderBy {
        inner: Box<Self>,
        expression: Vec<OrderExpression>,
    },
    /// [Project](https://www.w3.org/TR/sparql11-query/#defn_algProjection).
    Project {
        inner: Box<Self>,
        variables: Vec<Variable>,
    },
    /// [Distinct](https://www.w3.org/TR/sparql11-query/#defn_algDistinct).
    Distinct { inner: Box<Self> },
    /// [Reduced](https://www.w3.org/TR/sparql11-query/#defn_algReduced).
    Reduced { inner: Box<Self> },
    /// [Slice](https://www.w3.org/TR/sparql11-query/#defn_algSlice).
    Slice {
        inner: Box<Self>,
        start: usize,
        length: Option<usize>,
    },
    /// [Group](https://www.w3.org/TR/sparql11-query/#aggregateAlgebra).
    Group {
        inner: Box<Self>,
        variables: Vec<Variable>,
        aggregates: Vec<(Variable, AggregateExpression)>,
    },
    /// [Service](https://www.w3.org/TR/sparql11-federated-query/#defn_evalService).
    Service {
        name: NamedNodePattern,
        inner: Box<Self>,
        silent: bool,
    },
}

impl fmt::Display for GraphPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Sparql(self, PrintCache::default().context(self)).fmt(f)
    }
}

// A SubSelect may occupy the whole GroupGraphPattern. Preserve existing
// braces for ordinary queries. Reuse one pair for update WHERE and when
// doubling each subselect's braces could exceed the parser's depth limit.
pub(crate) struct SparqlGroup<'a>(&'a GraphPattern, FormatContext<'a>);

impl<'a> SparqlGroup<'a> {
    pub(crate) fn write_update(
        pattern: &'a GraphPattern,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        SparqlGroup(pattern, PrintCache::default().context(pattern)).write(f, true)
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, reuse_braces: bool) -> fmt::Result {
        use GraphPattern as G;

        let pattern = Sparql(self.0, self.1);
        match self.0 {
            G::Slice { .. }
            | G::Distinct { .. }
            | G::Reduced { .. }
            | G::Project { .. }
            | G::OrderBy { .. }
                if reuse_braces =>
            {
                fmt::Display::fmt(&pattern, f)
            }
            G::Group { .. } => fmt::Display::fmt(&pattern, f),
            _ => {
                f.write_str("{ ")?;
                fmt::Display::fmt(&pattern, f)?;
                f.write_str(" }")
            }
        }
    }
}

impl fmt::Display for SparqlGroup<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(
            f,
            self.1.tree_depth > crate::parser::MAX_RECURSION_DEPTH / 2,
        )
    }
}

impl<'a> Sparql<'a, GraphPattern> {
    // A FILTER applies to its enclosing group. Keep a nested filter (including
    // the parser's Join(empty, Filter) from §6) in its own group.
    fn before_operator(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if nested_filter(self.0) {
            write!(f, "{{ {self} }}")
        } else {
            fmt::Display::fmt(self, f)
        }
    }

    // Reverse GroupGraphPatternSub. A triples block may itself be a Join of
    // paths and BGPs. Keep a block intact, including after a BIND or VALUES.
    fn items(
        &self,
        filter: Option<&'a Expression>,
        need_order: bool,
    ) -> (Vec<GroupItem<'a>>, CallOrder) {
        use GraphPattern as G;
        use GroupItem as I;

        let mut p = self.0;
        let mut items = Vec::new();
        let mut separators = 0;
        let mut next_block = false;
        loop {
            #[cfg(test)]
            print_visit();
            let (item, prefix) = match p {
                _ if self.1.cache.triples_block(p) => (I::Triples(p), None),
                _ if (!items.is_empty() || filter.is_some()) && nested_filter(p) => {
                    (I::First(p), None)
                }
                G::Join { left, right } => {
                    let item = if self.1.cache.triples_block(right) {
                        I::Triples(right)
                    } else {
                        I::Join(right)
                    };
                    (item, Some(left))
                }
                G::Extend {
                    inner,
                    variable,
                    expression,
                } => (I::Bind(variable, expression), Some(inner)),
                G::LeftJoin {
                    left,
                    right,
                    expression,
                } => (I::Optional(right, expression.as_ref()), Some(left)),
                G::Minus { left, right } => (I::Minus(right), Some(left)),
                #[cfg(feature = "sep-0006")]
                G::Lateral { left, right } => (I::Lateral(right), Some(left)),
                _ => (I::First(p), None),
            };
            let block = matches!(item, I::Triples(_));
            separators += usize::from(block && next_block);
            next_block = block;
            items.push(item);
            let Some(left) = prefix else { break };
            p = left;
        }

        // The parser hoists all FILTERs and conjoins them in source order.
        // Put them back between adjacent blocks when possible: braces there
        // would split a shared blank node label across different groups.
        let filters = match filter {
            Some(expr) if separators > 1 || self.1.end > 0 => {
                chain(expr, &self.1.cache.logical, |e| match e {
                    Expression::And(a, b) => Some((a, b)),
                    _ => None,
                })
            }
            Some(expr) => vec![expr],
            None => Vec::new(),
        };

        // Aggregate bindings are ordered by first occurrence in the text.
        // Merge the two ordered lists, emitting a FILTER introducing a call
        // before an item that needs the call to have been seen.
        let mut order = CallOrder::default();
        if filters.is_empty() && !need_order {
            items.reverse();
            return (items, order);
        }
        // Each FILTER that separates two blocks keeps their shared labels in one
        // basic graph pattern. If there are too few, use them only where needed.
        let mut open = if separators > filters.len() {
            label_gaps(&items)
        } else {
            vec![true; items.len()]
        };
        let mut ordered = Vec::with_capacity(items.len() + filters.len());
        let mut conditions = filters
            .into_iter()
            .map(I::Filter)
            .map(|c| (c.calls(self.1), c))
            .peekable();
        for item in items.into_iter().rev() {
            let gap = open.pop().unwrap_or(true);
            let calls = item.calls(self.1);
            while let Some((prior, condition)) = conditions.next_if(|(prior, _)| {
                prior.required < calls.required
                    || (gap
                        && matches!(item, I::Triples(_))
                        && matches!(ordered.last(), Some(I::Triples(_))))
            }) {
                order.append(prior);
                ordered.push(condition);
            }
            // Braces around a block would cut off a label that a later block shares.
            if !gap
                && open.last() == Some(&true)
                && matches!(item, I::Triples(_))
                && matches!(ordered.last(), Some(I::Triples(_)))
            {
                ordered.push(I::Break);
            }
            order.append(calls);
            ordered.push(item);
        }
        for (prior, condition) in conditions {
            order.append(prior);
            ordered.push(condition);
        }
        (ordered, order)
    }

    fn sequence(&self, f: &mut fmt::Formatter<'_>, filter: Option<&'a Expression>) -> fmt::Result {
        let mut previous_block = false;
        for (i, item) in self.items(filter, false).0.into_iter().enumerate() {
            if i != 0 {
                f.write_str(" ")?;
            }
            item.write(f, self.1, previous_block)?;
            previous_block = matches!(item, GroupItem::Triples(_));
        }
        Ok(())
    }

    // An enclosing FILTER can need this sequence's aggregate order before
    // we print it. Compute the order once, even through nested OPTIONAL,
    // MINUS, GRAPH or EXISTS. A nested filter can cause the same node
    // to be visited both with and without its enclosing condition.
    fn sequence_order(&self, filter: Option<&'a Expression>) -> CallOrder {
        let key = (ptr::from_ref(self.0), filter.is_some());
        let orders = &self.1.cache.orders;
        if let Some(order) = orders.borrow().get(&key) {
            return *order;
        }
        let order = self.items(filter, true).1;
        orders.borrow_mut().insert(key, order);
        order
    }

    fn calls(&self) -> CallOrder {
        use GraphPattern as G;
        #[cfg(test)]
        print_visit();

        match self.0 {
            G::Filter { inner, expr } => Sparql(inner.as_ref(), self.1).sequence_order(Some(expr)),
            G::Graph { inner, .. } | G::Service { inner, .. } => {
                Sparql(inner.as_ref(), self.1).calls()
            }
            G::Union { left, right } => {
                let mut order = Sparql(left.as_ref(), self.1).calls();
                order.append(Sparql(right.as_ref(), self.1).calls());
                order
            }
            G::Join { .. } | G::Extend { .. } | G::Minus { .. } | G::LeftJoin { .. } => {
                self.sequence_order(None)
            }
            #[cfg(feature = "sep-0006")]
            G::Lateral { .. } => self.sequence_order(None),
            // Subselects own their aggregates.
            _ => CallOrder::default(),
        }
    }
}

// Range of aggregate binding positions in a piece of syntax. If A and B
// are calls 0 and 1, printing A+B needs no earlier calls, whereas B alone
// needs A to have appeared first.
#[derive(Clone, Copy, Default)]
struct CallOrder {
    required: usize,
    end: usize,
}

impl CallOrder {
    fn append(&mut self, other: Self) {
        if other.required > self.end {
            self.required = other.required;
        }
        self.end = self.end.max(other.end);
    }
}

enum GroupItem<'a> {
    First(&'a GraphPattern),
    Break,
    Triples(&'a GraphPattern),
    Join(&'a GraphPattern),
    Bind(&'a Variable, &'a Expression),
    Filter(&'a Expression),
    Optional(&'a GraphPattern, Option<&'a Expression>),
    Minus(&'a GraphPattern),
    #[cfg(feature = "sep-0006")]
    Lateral(&'a GraphPattern),
}

impl GroupItem<'_> {
    fn calls(&self, bindings: FormatContext<'_>) -> CallOrder {
        #[cfg(test)]
        print_visit();
        if bindings.end == 0 {
            return CallOrder::default();
        }
        match *self {
            Self::First(p) | Self::Join(p) | Self::Minus(p) => Sparql(p, bindings).calls(),
            #[cfg(feature = "sep-0006")]
            Self::Lateral(p) => Sparql(p, bindings).calls(),
            Self::Bind(_, expr) | Self::Filter(expr) => {
                let mut order = CallOrder::default();
                expr.walk(&mut |e| match e {
                    Expression::Variable(v) => {
                        if let Some(index) = bindings.position(v) {
                            order.append(CallOrder {
                                required: index,
                                end: index + 1,
                            });
                        }
                    }
                    Expression::Exists(p) => order.append(Sparql(p.as_ref(), bindings).calls()),
                    _ => (),
                });
                order
            }
            Self::Optional(p, condition) => Sparql(p, bindings).sequence_order(condition),
            Self::Triples(_) | Self::Break => CallOrder::default(),
        }
    }

    fn write(
        &self,
        f: &mut fmt::Formatter<'_>,
        bindings: FormatContext<'_>,
        after_triples: bool,
    ) -> fmt::Result {
        use GraphPattern as G;

        let pattern = |p| Sparql(p, bindings);
        let group = |p| SparqlGroup(p, bindings);
        match *self {
            Self::First(p) => pattern(p).before_operator(f),
            Self::Filter(expr) => Sparql(expr, bindings).constraint(f, "FILTER"),
            // An empty group ends the pattern and leaves no trace in the algebra.
            Self::Break => f.write_str("{ }"),
            Self::Triples(p) if after_triples => write!(f, "{}", group(p)),
            Self::Triples(p) => write_triples(p, bindings, f),
            Self::Join(right) => match right {
                // Otherwise the right operand could modify the left one.
                G::Join { .. }
                | G::LeftJoin { .. }
                | G::Minus { .. }
                | G::Extend { .. }
                | G::Filter { .. } => write!(f, "{}", group(right)),
                #[cfg(feature = "sep-0006")]
                G::Lateral { .. } => write!(f, "{}", group(right)),
                _ => fmt::Display::fmt(&pattern(right), f),
            },
            Self::Bind(variable, expr) => {
                write!(f, "BIND({} AS {variable})", Sparql(expr, bindings))
            }
            Self::Optional(right, Some(expr)) => {
                f.write_str("OPTIONAL { ")?;
                pattern(right).sequence(f, Some(expr))?;
                f.write_str(" }")
            }
            Self::Optional(right @ G::Filter { .. }, None) => {
                // A top-level FILTER would become the OPTIONAL condition.
                write!(f, "OPTIONAL {{ {} }}", group(right))
            }
            Self::Optional(right, None) => write!(f, "OPTIONAL {}", group(right)),
            Self::Minus(right) => write!(f, "MINUS {}", group(right)),
            #[cfg(feature = "sep-0006")]
            Self::Lateral(right) => write!(f, "LATERAL {}", group(right)),
        }
    }
}

// `items` is in reverse order. True at the item before which a label is still open.
fn label_gaps(items: &[GroupItem<'_>]) -> Vec<bool> {
    fn term<'a>(t: &'a TermPattern, f: &mut impl FnMut(&'a BlankNode)) {
        match t {
            TermPattern::BlankNode(b) => f(b),
            #[cfg(feature = "sparql-12")]
            TermPattern::Triple(t) => {
                term(&t.subject, f);
                term(&t.object, f);
            }
            _ => (),
        }
    }
    fn labels<'a>(p: &'a GraphPattern, f: &mut impl FnMut(&'a BlankNode)) {
        match p {
            GraphPattern::Bgp { patterns } => {
                for t in patterns {
                    term(&t.subject, f);
                    term(&t.object, f);
                }
            }
            GraphPattern::Path {
                subject, object, ..
            } => {
                term(subject, f);
                term(object, f);
            }
            GraphPattern::Join { left, right } => {
                labels(left, f);
                labels(right, f);
            }
            _ => (),
        }
    }
    let mut first = HashMap::new();
    let mut gaps = vec![false; items.len()];
    // The number of labels open before each item, as differences.
    let mut delta = vec![0_isize; items.len() + 1];
    for (i, item) in items.iter().enumerate() {
        if let GroupItem::Triples(p) = item {
            // Reverse order: the first index seen is the last block in the text.
            labels(p, &mut |b| {
                let at = first.entry(b).or_insert((i, i));
                at.1 = i;
            });
        }
    }
    for (last, start) in first.into_values() {
        delta[last] += 1;
        delta[start] -= 1;
    }
    let mut open = 0;
    for (gap, d) in gaps.iter_mut().zip(delta) {
        open += d;
        *gap = open > 0;
    }
    gaps
}

fn nested_filter(p: &GraphPattern) -> bool {
    use GraphPattern as G;

    matches!(p, G::Filter { .. })
        || matches!(p, G::Join { left, right }
            if matches!(left.as_ref(), G::Bgp { patterns } if patterns.is_empty())
                && matches!(right.as_ref(), G::Filter { .. }))
}

// Invert build_bgp. A prefix can fail to be a block on its own but still
// participate in a longer paired tree. Retain both shapes and the boundary
// terms: adjacent BGPs would coalesce when reparsed.
#[derive(Clone, Copy)]
struct Block {
    len: usize,
    left_fold: bool,
    paired: bool,
    first: BlockItem,
    last: BlockItem,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum BlockItem {
    Bgp,
    Path,
}

impl Block {
    fn leaf(item: BlockItem) -> Self {
        Self {
            len: 1,
            left_fold: true,
            paired: true,
            first: item,
            last: item,
        }
    }

    fn join(self, right: Self) -> Option<Self> {
        if self.last == BlockItem::Bgp && right.first == BlockItem::Bgp {
            return None;
        }
        Some(Self {
            len: self.len + right.len,
            left_fold: self.left_fold && right.len == 1,
            paired: self.paired
                && right.paired
                && self.len.is_power_of_two()
                && right.len <= self.len,
            first: self.first,
            last: right.last,
        })
    }
}

fn write_triples(
    p: &GraphPattern,
    bindings: FormatContext<'_>,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    #[cfg(test)]
    print_visit();
    if let GraphPattern::Join { left, right } = p {
        write_triples(left, bindings, f)?;
        f.write_str(" ")?;
        write_triples(right, bindings, f)
    } else {
        write!(f, "{}", Sparql(p, bindings))
    }
}

impl<'a> fmt::Display for Sparql<'a, GraphPattern> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use GraphPattern as G;
        #[cfg(test)]
        print_visit();

        let pattern = |p: &'a GraphPattern| Self(p, self.1);
        let group = |p: &'a GraphPattern| SparqlGroup(p, self.1);
        match self.0 {
            G::Bgp { patterns } => {
                for pattern in patterns {
                    write!(f, "{pattern} .")?
                }
                Ok(())
            }
            G::Path {
                subject,
                path,
                object,
            } => {
                write!(f, "{subject} ")?;
                if self.1.compact() {
                    path.fmt_compact(f, 1, self.1.cache)?;
                } else {
                    path.fmt(f)?;
                }
                write!(f, " {object} .")
            }
            G::Join { .. } | G::Extend { .. } | G::LeftJoin { .. } | G::Minus { .. } => {
                self.sequence(f, None)
            }
            #[cfg(feature = "sep-0006")]
            G::Lateral { .. } => self.sequence(f, None),
            G::Filter { expr, inner } => pattern(inner).sequence(f, Some(expr)),
            G::Union { left, right } if !self.1.compact() => {
                write!(f, "{} UNION {}", group(left), group(right))
            }
            G::Union { .. } => {
                let arms = chain(self.0, &self.1.cache.unions, |p| match p {
                    G::Union { left, right } => Some((left, right)),
                    _ => None,
                });
                for (i, arm) in arms.into_iter().enumerate() {
                    if i > 0 {
                        f.write_str(" UNION ")?;
                    }
                    group(arm).fmt(f)?;
                }
                Ok(())
            }
            G::Graph { name, inner } => {
                f.write_str("GRAPH ")?;
                name.fmt(f)?;
                f.write_str(" ")?;
                group(inner).fmt(f)
            }
            G::Service {
                name,
                inner,
                silent,
            } => {
                if *silent {
                    write!(f, "SERVICE SILENT {name} {}", group(inner))
                } else {
                    write!(f, "SERVICE {name} {}", group(inner))
                }
            }
            G::Values {
                variables,
                bindings,
            } => {
                f.write_str("VALUES ( ")?;
                for var in variables {
                    write!(f, "{var} ")?;
                }
                f.write_str(") { ")?;
                for row in bindings {
                    f.write_str("( ")?;
                    for val in row {
                        match val {
                            Some(val) => write!(f, "{val} "),
                            None => f.write_str("UNDEF "),
                        }?;
                    }
                    f.write_str(") ")?;
                }
                f.write_str(" }")
            }
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                if variables.is_empty() && aggregates.is_empty() {
                    // A global group with no output columns has one empty row.
                    return f.write_str("{SELECT * WHERE { }}");
                }
                f.write_str("{SELECT")?;
                let context = FormatContext::new(self.1.cache, 0);
                for (a, v) in aggregates {
                    write!(f, " ({} AS {a})", Sparql(v, context))?;
                }
                let mut listed = BTreeSet::new();
                for b in variables {
                    // A key may repeat, a column may not.
                    if listed.insert(b) {
                        write!(f, " {b}")?;
                    }
                }
                let body = Sparql(inner.as_ref(), self.1.cache.context(inner));
                write!(f, " WHERE {{ {body} }}")?;
                if !variables.is_empty() {
                    f.write_str(" GROUP BY")?;
                    for v in variables {
                        write!(f, " {v}")?;
                    }
                }
                f.write_str("}")
            }
            p => {
                f.write_str("{ ")?;
                SparqlGraphRootPattern::Select(p, None).write(f, self.1)?;
                f.write_str(" }")
            }
        }
    }
}

impl Default for GraphPattern {
    fn default() -> Self {
        Self::Bgp {
            patterns: Vec::new(),
        }
    }
}

impl GraphPattern {
    /// Formats using the [SPARQL S-Expression syntax](https://jena.apache.org/documentation/notes/sse.html).
    pub(crate) fn fmt_sse(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::Bgp { patterns } => {
                f.write_str("(bgp")?;
                for pattern in patterns {
                    f.write_str(" ")?;
                    pattern.fmt_sse(f)?;
                }
                f.write_str(")")
            }
            Self::Path {
                subject,
                path,
                object,
            } => {
                f.write_str("(path ")?;
                subject.fmt_sse(f)?;
                f.write_str(" ")?;
                path.fmt_sse(f)?;
                f.write_str(" ")?;
                object.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Join { left, right } => {
                f.write_str("(join ")?;
                left.fmt_sse(f)?;
                f.write_str(" ")?;
                right.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::LeftJoin {
                left,
                right,
                expression,
            } => {
                f.write_str("(leftjoin ")?;
                left.fmt_sse(f)?;
                f.write_str(" ")?;
                right.fmt_sse(f)?;
                if let Some(expr) = expression {
                    f.write_str(" ")?;
                    expr.fmt_sse(f)?;
                }
                f.write_str(")")
            }
            #[cfg(feature = "sep-0006")]
            Self::Lateral { left, right } => {
                f.write_str("(lateral ")?;
                left.fmt_sse(f)?;
                f.write_str(" ")?;
                right.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Filter { expr, inner } => {
                f.write_str("(filter ")?;
                expr.fmt_sse(f)?;
                f.write_str(" ")?;
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Union { left, right } => {
                f.write_str("(union ")?;
                left.fmt_sse(f)?;
                f.write_str(" ")?;
                right.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Graph { name, inner } => {
                f.write_str("(graph ")?;
                name.fmt_sse(f)?;
                f.write_str(" ")?;
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Extend {
                inner,
                variable,
                expression,
            } => {
                write!(f, "(extend (({variable} ")?;
                expression.fmt_sse(f)?;
                f.write_str(")) ")?;
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Minus { left, right } => {
                f.write_str("(minus ")?;
                left.fmt_sse(f)?;
                f.write_str(" ")?;
                right.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Service {
                name,
                inner,
                silent,
            } => {
                f.write_str("(service ")?;
                if *silent {
                    f.write_str("silent ")?;
                }
                name.fmt_sse(f)?;
                f.write_str(" ")?;
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Group {
                inner,
                variables,
                aggregates,
            } => {
                f.write_str("(group (")?;
                for (i, v) in variables.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_str(") (")?;
                for (i, (v, a)) in aggregates.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    f.write_str("(")?;
                    a.fmt_sse(f)?;
                    write!(f, " {v})")?;
                }
                f.write_str(") ")?;
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Values {
                variables,
                bindings,
            } => {
                f.write_str("(table (vars")?;
                for var in variables {
                    write!(f, " {var}")?;
                }
                f.write_str(")")?;
                for row in bindings {
                    f.write_str(" (row")?;
                    for (value, var) in row.iter().zip(variables) {
                        if let Some(value) = value {
                            write!(f, " ({var} {value})")?;
                        }
                    }
                    f.write_str(")")?;
                }
                f.write_str(")")
            }
            Self::OrderBy { inner, expression } => {
                f.write_str("(order (")?;
                for (i, c) in expression.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    c.fmt_sse(f)?;
                }
                f.write_str(") ")?;
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Project { inner, variables } => {
                f.write_str("(project (")?;
                for (i, v) in variables.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_str(") ")?;
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Distinct { inner } => {
                f.write_str("(distinct ")?;
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Reduced { inner } => {
                f.write_str("(reduced ")?;
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Slice {
                inner,
                start,
                length,
            } => {
                if let Some(length) = length {
                    write!(f, "(slice {start} {length} ")?;
                } else {
                    write!(f, "(slice {start} _ ")?;
                }
                inner.fmt_sse(f)?;
                f.write_str(")")
            }
        }
    }

    /// Calls `callback` on each [in-scope variable](https://www.w3.org/TR/sparql11-query/#variableScope) occurrence.
    pub fn on_in_scope_variable<'a>(&'a self, mut callback: impl FnMut(&'a Variable)) {
        self.lookup_in_scope_variables(&mut callback)
    }

    fn lookup_in_scope_variables<'a>(&'a self, callback: &mut impl FnMut(&'a Variable)) {
        #[cfg(test)]
        print_visit();
        match self {
            Self::Bgp { patterns } => {
                for pattern in patterns {
                    lookup_triple_pattern_variables(pattern, callback)
                }
            }
            Self::Path {
                subject, object, ..
            } => {
                if let TermPattern::Variable(s) = subject {
                    callback(s);
                }
                #[cfg(feature = "sparql-12")]
                if let TermPattern::Triple(s) = subject {
                    lookup_triple_pattern_variables(s, callback)
                }
                if let TermPattern::Variable(o) = object {
                    callback(o);
                }
                #[cfg(feature = "sparql-12")]
                if let TermPattern::Triple(o) = object {
                    lookup_triple_pattern_variables(o, callback)
                }
            }
            Self::Join { left, right }
            | Self::LeftJoin { left, right, .. }
            | Self::Union { left, right } => {
                left.lookup_in_scope_variables(callback);
                right.lookup_in_scope_variables(callback);
            }
            #[cfg(feature = "sep-0006")]
            Self::Lateral { left, right } => {
                left.lookup_in_scope_variables(callback);
                right.lookup_in_scope_variables(callback);
            }
            Self::Graph { name, inner } => {
                if let NamedNodePattern::Variable(g) = &name {
                    callback(g);
                }
                inner.lookup_in_scope_variables(callback);
            }
            Self::Extend {
                inner, variable, ..
            } => {
                callback(variable);
                inner.lookup_in_scope_variables(callback);
            }
            Self::Minus { left, .. } => left.lookup_in_scope_variables(callback),
            Self::Group {
                variables,
                aggregates,
                ..
            } => {
                for v in variables {
                    callback(v);
                }
                for (v, _) in aggregates {
                    callback(v);
                }
            }
            Self::Values { variables, .. } | Self::Project { variables, .. } => {
                for v in variables {
                    callback(v);
                }
            }
            Self::Service { inner, .. }
            | Self::Filter { inner, .. }
            | Self::OrderBy { inner, .. }
            | Self::Distinct { inner }
            | Self::Reduced { inner }
            | Self::Slice { inner, .. } => inner.lookup_in_scope_variables(callback),
        }
    }

    fn lookup_used_variables<'a>(&'a self, callback: &mut impl FnMut(&'a Variable)) {
        #[cfg(test)]
        print_visit();
        match self {
            Self::Bgp { patterns } => {
                for pattern in patterns {
                    lookup_triple_pattern_variables(pattern, callback)
                }
            }
            Self::Path {
                subject, object, ..
            } => {
                if let TermPattern::Variable(s) = subject {
                    callback(s);
                }
                #[cfg(feature = "sparql-12")]
                if let TermPattern::Triple(s) = subject {
                    lookup_triple_pattern_variables(s, callback)
                }
                if let TermPattern::Variable(o) = object {
                    callback(o);
                }
                #[cfg(feature = "sparql-12")]
                if let TermPattern::Triple(o) = object {
                    lookup_triple_pattern_variables(o, callback)
                }
            }
            Self::Join { left, right }
            | Self::Minus { left, right }
            | Self::Union { left, right } => {
                left.lookup_used_variables(callback);
                right.lookup_used_variables(callback);
            }
            Self::LeftJoin {
                left,
                right,
                expression,
            } => {
                left.lookup_used_variables(callback);
                right.lookup_used_variables(callback);
                if let Some(expr) = expression {
                    expr.lookup_used_variable(callback);
                }
            }
            #[cfg(feature = "sep-0006")]
            Self::Lateral { left, right } => {
                left.lookup_used_variables(callback);
                right.lookup_used_variables(callback);
            }
            Self::Graph { name, inner } => {
                if let NamedNodePattern::Variable(g) = &name {
                    callback(g);
                }
                inner.lookup_used_variables(callback);
            }
            Self::Extend {
                inner,
                variable,
                expression,
            } => {
                callback(variable);
                expression.lookup_used_variable(callback);
                inner.lookup_used_variables(callback);
            }
            Self::Group {
                inner,
                variables,
                aggregates,
            } => {
                inner.lookup_used_variables(callback);
                for v in variables {
                    callback(v);
                }
                for (v, expr) in aggregates {
                    callback(v);
                    expr.lookup_used_variables(callback);
                }
            }
            Self::Values { variables, .. } | Self::Project { variables, .. } => {
                for v in variables {
                    callback(v);
                }
            }
            Self::Filter { inner, expr } => {
                expr.lookup_used_variable(callback);
                inner.lookup_used_variables(callback);
            }
            Self::Service { inner, name, .. } => {
                if let NamedNodePattern::Variable(s) = &name {
                    callback(s);
                }
                inner.lookup_used_variables(callback);
            }
            Self::OrderBy { inner, expression } => {
                for e in expression {
                    e.lookup_used_variables(callback);
                }
                inner.lookup_used_variables(callback);
            }
            Self::Distinct { inner } | Self::Reduced { inner } | Self::Slice { inner, .. } => {
                inner.lookup_used_variables(callback)
            }
        }
    }
}

fn lookup_triple_pattern_variables<'a>(
    pattern: &'a TriplePattern,
    callback: &mut impl FnMut(&'a Variable),
) {
    if let TermPattern::Variable(s) = &pattern.subject {
        callback(s);
    }
    #[cfg(feature = "sparql-12")]
    if let TermPattern::Triple(s) = &pattern.subject {
        lookup_triple_pattern_variables(s, callback)
    }
    if let NamedNodePattern::Variable(p) = &pattern.predicate {
        callback(p);
    }
    if let TermPattern::Variable(o) = &pattern.object {
        callback(o);
    }
    #[cfg(feature = "sparql-12")]
    if let TermPattern::Triple(o) = &pattern.object {
        lookup_triple_pattern_variables(o, callback)
    }
}

// Query::Ask and Query::Construct use build_select's implicit SELECT *.
// DESCRIBE can also have an explicit projection. An update WHERE, in
// contrast, is a GroupGraphPattern with no implicit modifiers at all.
pub(crate) enum SparqlGraphRootPattern<'a> {
    Select(&'a GraphPattern, Option<&'a QueryDataset>),
    Describe(&'a GraphPattern, Option<&'a QueryDataset>),
    Where(&'a GraphPattern, Option<&'a QueryDataset>),
}

struct GroupClause<'a> {
    inner: &'a GraphPattern,
    variables: &'a [Variable],
    aggregates: &'a [(Variable, AggregateExpression)],
    having: Option<&'a Expression>,
    values: Option<&'a GraphPattern>,
}

impl<'a> GroupClause<'a> {
    // VALUES is joined *after* HAVING but before the projection expressions.
    // Only take these nodes when a Group really follows. An ordinary FILTER
    // or inline VALUES in the WHERE can keep its original spelling.
    fn from_pattern(mut pattern: &'a GraphPattern) -> Option<Self> {
        let mut values = None;
        if let GraphPattern::Join { left, right } = pattern {
            if matches!(right.as_ref(), GraphPattern::Values { .. }) {
                values = Some(right.as_ref());
                pattern = left;
            }
        }
        let mut having = None;
        if let GraphPattern::Filter { inner, expr } = pattern {
            having = Some(expr);
            pattern = inner;
        }
        if let GraphPattern::Group {
            inner,
            variables,
            aggregates,
        } = pattern
        {
            Some(Self {
                inner,
                variables,
                aggregates,
                having,
                values,
            })
        } else {
            None
        }
    }

    // Rewriters can hide the last aggregate or project a variable which
    // is not a group key. In either case keep the Group as a subselect:
    // omitting the last call would turn a global group into ordinary rows.
    fn can_inline(
        &self,
        scope: &GraphPattern,
        columns: &[Variable],
        expressions: &[Option<&Expression>],
        order: &[OrderExpression],
    ) -> bool {
        let mut visible = crate::parser::projection_scope(scope);
        for (column, expr) in columns.iter().zip(expressions) {
            if let Some(expr) = expr {
                if !crate::parser::are_variables_bound(expr, &visible)
                    || !visible.insert(column.clone())
                {
                    return false;
                }
            } else if !visible.contains(column) {
                return false;
            }
        }
        if !self.variables.is_empty() {
            return true;
        }
        let names: BTreeSet<_> = self.aggregates.iter().map(|(v, _)| v).collect();
        let mut used = columns.iter().any(|v| names.contains(v));
        for expr in expressions.iter().filter_map(|e| *e).chain(self.having) {
            expr.lookup_used_variable(&mut |v| used |= names.contains(v));
        }
        for condition in order {
            condition.lookup_used_variables(&mut |v| used |= names.contains(v));
        }
        if !used {
            self.inner
                .lookup_used_variables(&mut |v| used |= names.contains(v));
        }
        used
    }
}

// Only consecutive Extends in reverse column order can have come from
// this list. Taking an earlier column out of order would reorder BINDs.
fn take_extensions<'a>(
    child: &mut &'a GraphPattern,
    columns: &[Variable],
    mut accepts: impl FnMut(&'a Variable, &'a Expression) -> bool,
) -> Vec<Option<&'a Expression>> {
    let mut expressions = vec![None; columns.len()];
    if !matches!(child, GraphPattern::Extend { .. }) {
        return expressions;
    }
    // An alias must be new where it is introduced. Repeated columns read it later.
    let mut first = HashMap::with_capacity(columns.len());
    for (i, column) in columns.iter().enumerate() {
        first.entry(column).or_insert(i);
    }
    let mut end = columns.len();
    while let GraphPattern::Extend {
        inner,
        variable,
        expression,
    } = *child
    {
        let Some(index) = first.get(variable).copied().filter(|&i| i < end) else {
            break;
        };
        if !accepts(variable, expression) {
            break;
        }
        expressions[index] = Some(expression);
        end = index;
        *child = inner;
    }
    expressions
}

fn projection_expressions<'a>(
    child: &mut &'a GraphPattern,
    columns: &[Variable],
    select: bool,
) -> Vec<Option<&'a Expression>> {
    let mut base = *child;
    while let GraphPattern::Extend { inner, .. } = base {
        base = inner;
    }
    let grouped = GroupClause::from_pattern(base).is_some();
    let mut used = BTreeSet::new();
    take_extensions(child, columns, |variable, expression| {
        if !select {
            // DESCRIBE IRIs are lowered to constant extensions. Keep them
            // as BINDs where possible to retain the names.
            return grouped && matches!(expression, Expression::NamedNode(_));
        }
        // Preserve the existing BIND spelling for reused aliases. Grouped
        // projections must keep them above the Group.
        if !grouped {
            if used.contains(variable) {
                return false;
            }
            expression.lookup_used_variable(&mut |v| {
                used.insert(v);
            });
        }
        true
    })
}

// Called only at the outer ASK or CONSTRUCT. Both scope and used-variable
// walks stop at Project, so an outer SELECT never scans a subquery body.
// An implicit projection may be elided only if reparsing the star recreates
// it. Rewriters can put a narrower subselect directly under ASK or CONSTRUCT.
fn is_star(variables: &[Variable], inner: &GraphPattern) -> bool {
    let mut scope = Vec::new();
    inner.on_in_scope_variable(|v| scope.push(v));
    scope.sort_unstable();
    scope.dedup();
    variables.iter().eq(scope)
}

impl fmt::Display for SparqlGraphRootPattern<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Select(p, _) | Self::Describe(p, _) | Self::Where(p, _)) = self;
        self.write(f, PrintCache::default().context(p))
    }
}

impl SparqlGraphRootPattern<'_> {
    fn write(&self, f: &mut fmt::Formatter<'_>, context: FormatContext<'_>) -> fmt::Result {
        use GraphPattern as G;
        #[cfg(test)]
        print_visit();

        let (pattern, dataset) = match *self {
            Self::Select(p, d) | Self::Describe(p, d) | Self::Where(p, d) => (p, d),
        };
        let mut child = pattern;
        let select = matches!(self, Self::Select(..));

        // Invert parser::build_select once, in order. No slot can consume
        // another node further down the tree. Remaining modifiers print as
        // a braced subselect through GraphPattern::fmt.
        let mut slice = None;
        if let G::Slice {
            inner,
            start,
            length,
        } = child
        {
            slice = Some((*start, *length));
            child = inner;
        }
        if select {
            f.write_str("SELECT")?;
            match child {
                G::Distinct { inner } => {
                    f.write_str(" DISTINCT")?;
                    child = inner;
                }
                G::Reduced { inner } => {
                    f.write_str(" REDUCED")?;
                    child = inner;
                }
                _ => (),
            }
        } else if matches!(self, Self::Describe(..)) {
            f.write_str("DESCRIBE")?;
        }
        let explicit = !matches!(self, Self::Where(..));
        let mut columns = &[][..];
        if let G::Project { inner, variables } = child {
            if explicit {
                columns = variables;
                child = inner;
            } else if is_star(variables, inner) {
                child = inner;
            } else {
                // This Project belongs to a subquery. Its ORDER BY no
                // longer orders the solutions once they leave the subquery.
                child = pattern;
                slice = None;
            }
        }
        let mut order = &[][..];
        if let G::OrderBy { inner, expression } = child {
            order = expression;
            child = inner;
        }

        let mut expressions = Vec::new();
        let mut group = None;
        let mut calls = BTreeMap::new();
        if explicit && !columns.is_empty() {
            expressions = projection_expressions(&mut child, columns, select);
            group = GroupClause::from_pattern(child).filter(|g| {
                (select || g.aggregates.is_empty())
                    && g.can_inline(child, columns, &expressions, order)
            });
            if let Some(g) = &group {
                calls.extend(
                    g.aggregates
                        .iter()
                        .enumerate()
                        .map(|(i, (v, a))| (v, (i, a))),
                );
                child = g.inner;
            }
        }
        let bindings = FormatContext {
            calls: Some(&calls),
            end: calls.len(),
            ..context
        };
        if explicit && columns.is_empty() {
            f.write_str(" *")?;
        }
        for (variable, expression) in columns.iter().zip(expressions) {
            if let Some(expr) = expression {
                if select {
                    write!(f, " ({} AS {variable})", Sparql(expr, bindings))?;
                } else {
                    write!(f, " {expr}")?;
                }
            } else if let Some(agg) = bindings.get(variable) {
                // A caller-built Project can name the aggregate directly.
                write!(f, " ({agg} AS {variable})")?;
            } else {
                write!(f, " {variable}")?;
            }
        }
        if let Some(dataset) = dataset {
            if select {
                f.write_str(" ")?;
            }
            write!(f, "{dataset}")?;
        }
        let keys = group.as_ref().map_or(&[][..], |g| g.variables);
        let expressions = take_extensions(&mut child, keys, |_, _| true);
        write!(f, " WHERE {}", SparqlGroup(child, bindings))?;
        if !keys.is_empty() {
            f.write_str(" GROUP BY")?;
            for (key, expression) in keys.iter().zip(expressions) {
                if let Some(expr) = expression {
                    write!(f, " ({} AS {key})", Sparql(expr, bindings))?;
                } else if let Some(agg) = bindings.get(key) {
                    write!(f, " {agg}")?;
                } else {
                    write!(f, " {key}")?;
                }
            }
        }
        if let Some(expr) = group.as_ref().and_then(|g| g.having) {
            write!(f, " HAVING ({})", Sparql(expr, bindings))?;
        }
        if !order.is_empty() {
            f.write_str(" ORDER BY")?;
            for c in order {
                write!(f, " {}", Sparql(c, bindings))?;
            }
        }
        if let Some((start, length)) = slice {
            if start > 0 || length.is_none() {
                write!(f, " OFFSET {start}")?;
            }
            if let Some(length) = length {
                write!(f, " LIMIT {length}")?;
            }
        }
        if let Some(values) = group.and_then(|g| g.values) {
            write!(f, " {values}")?;
        }
        Ok(())
    }
}

/// A set function used in aggregates (c.f. [`GraphPattern::Group`]).
#[derive(Eq, PartialEq, Debug, Clone, Hash)]
pub enum AggregateExpression {
    /// [Count](https://www.w3.org/TR/sparql11-query/#defn_aggCount) with *.
    CountSolutions { distinct: bool },
    FunctionCall {
        name: AggregateFunction,
        expr: Expression,
        distinct: bool,
    },
}

impl AggregateExpression {
    /// Formats using the [SPARQL S-Expression syntax](https://jena.apache.org/documentation/notes/sse.html).
    pub(crate) fn fmt_sse(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::CountSolutions { distinct } => {
                f.write_str("(count")?;
                if *distinct {
                    f.write_str(" distinct")?;
                }
                f.write_str(")")
            }
            Self::FunctionCall {
                name:
                    AggregateFunction::GroupConcat {
                        separator: Some(separator),
                    },
                expr,
                distinct,
            } => {
                f.write_str("(group_concat ")?;
                if *distinct {
                    f.write_str("distinct ")?;
                }
                expr.fmt_sse(f)?;
                write!(f, " {})", LiteralRef::new_simple_literal(separator))
            }
            Self::FunctionCall {
                name,
                expr,
                distinct,
            } => {
                f.write_str("(")?;
                name.fmt_sse(f)?;
                f.write_str(" ")?;
                if *distinct {
                    f.write_str("distinct ")?;
                }
                expr.fmt_sse(f)?;
                f.write_str(")")
            }
        }
    }

    fn lookup_used_variables<'a>(&'a self, callback: &mut impl FnMut(&'a Variable)) {
        if let Self::FunctionCall { expr, .. } = self {
            expr.lookup_used_variable(callback);
        }
    }
}

impl fmt::Display for AggregateExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Sparql(self, FormatContext::new(&PrintCache::default(), 0)).fmt(f)
    }
}

impl fmt::Display for Sparql<'_, AggregateExpression> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(test)]
        print_visit();
        match self.0 {
            AggregateExpression::CountSolutions { distinct } => f.write_str(if *distinct {
                "COUNT(DISTINCT *)"
            } else {
                "COUNT(*)"
            }),
            AggregateExpression::FunctionCall {
                name,
                expr,
                distinct,
            } => {
                write!(f, "{name}(")?;
                if *distinct {
                    f.write_str("DISTINCT ")?;
                }
                Sparql(expr, self.1).fmt(f)?;
                if let AggregateFunction::GroupConcat {
                    separator: Some(separator),
                } = name
                {
                    write!(
                        f,
                        "; SEPARATOR = {}",
                        sparql_term(LiteralRef::new_simple_literal(separator))
                    )?;
                }
                f.write_str(")")
            }
        }
    }
}

/// An aggregate function name.
#[derive(Eq, PartialEq, Debug, Clone, Hash)]
pub enum AggregateFunction {
    /// [Count](https://www.w3.org/TR/sparql11-query/#defn_aggCount) with *.
    Count,
    /// [Sum](https://www.w3.org/TR/sparql11-query/#defn_aggSum).
    Sum,
    /// [Avg](https://www.w3.org/TR/sparql11-query/#defn_aggAvg).
    Avg,
    /// [Min](https://www.w3.org/TR/sparql11-query/#defn_aggMin).
    Min,
    /// [Max](https://www.w3.org/TR/sparql11-query/#defn_aggMax).
    Max,
    /// [GroupConcat](https://www.w3.org/TR/sparql11-query/#defn_aggGroupConcat).
    GroupConcat {
        separator: Option<String>,
    },
    /// [Sample](https://www.w3.org/TR/sparql11-query/#defn_aggSample).
    Sample,
    Custom(NamedNode),
}

impl AggregateFunction {
    /// Formats using the [SPARQL S-Expression syntax](https://jena.apache.org/documentation/notes/sse.html).
    pub(crate) fn fmt_sse(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::Count => f.write_str("count"),
            Self::Sum => f.write_str("sum"),
            Self::Avg => f.write_str("avg"),
            Self::Min => f.write_str("min"),
            Self::Max => f.write_str("max"),
            Self::GroupConcat { .. } => f.write_str("group_concat"),
            Self::Sample => f.write_str("sample"),
            Self::Custom(iri) => write!(f, "{iri}"),
        }
    }
}

impl fmt::Display for AggregateFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Count => f.write_str("COUNT"),
            Self::Sum => f.write_str("SUM"),
            Self::Avg => f.write_str("AVG"),
            Self::Min => f.write_str("MIN"),
            Self::Max => f.write_str("MAX"),
            Self::GroupConcat { .. } => f.write_str("GROUP_CONCAT"),
            Self::Sample => f.write_str("SAMPLE"),
            Self::Custom(iri) => iri.fmt(f),
        }
    }
}

/// An ordering comparator used by [`GraphPattern::OrderBy`].
#[derive(Eq, PartialEq, Debug, Clone, Hash)]
pub enum OrderExpression {
    /// Ascending order
    Asc(Expression),
    /// Descending order
    Desc(Expression),
}

impl OrderExpression {
    /// Formats using the [SPARQL S-Expression syntax](https://jena.apache.org/documentation/notes/sse.html).
    pub(crate) fn fmt_sse(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::Asc(e) => {
                f.write_str("(asc ")?;
                e.fmt_sse(f)?;
                f.write_str(")")
            }
            Self::Desc(e) => {
                f.write_str("(desc ")?;
                e.fmt_sse(f)?;
                f.write_str(")")
            }
        }
    }

    fn lookup_used_variables<'a>(&'a self, callback: &mut impl FnMut(&'a Variable)) {
        let (Self::Asc(e) | Self::Desc(e)) = self;
        e.lookup_used_variable(callback);
    }
}

impl fmt::Display for OrderExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Sparql(self, FormatContext::new(&PrintCache::default(), 0)).fmt(f)
    }
}

impl fmt::Display for Sparql<'_, OrderExpression> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(test)]
        print_visit();
        match self.0 {
            OrderExpression::Asc(e) => write!(f, "ASC({})", Sparql(e, self.1)),
            OrderExpression::Desc(e) => write!(f, "DESC({})", Sparql(e, self.1)),
        }
    }
}

/// A SPARQL query [dataset specification](https://www.w3.org/TR/sparql11-query/#specifyingDataset).
#[derive(Eq, PartialEq, Debug, Clone, Hash)]
pub struct QueryDataset {
    pub default: Vec<NamedNode>,
    pub named: Option<Vec<NamedNode>>,
}

impl QueryDataset {
    /// Formats using the [SPARQL S-Expression syntax](https://jena.apache.org/documentation/notes/sse.html).
    pub(crate) fn fmt_sse(&self, f: &mut impl fmt::Write) -> fmt::Result {
        f.write_str("(")?;
        for (i, graph_name) in self.default.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{graph_name}")?;
        }
        if let Some(named) = &self.named {
            for (i, graph_name) in named.iter().enumerate() {
                if !self.default.is_empty() || i > 0 {
                    f.write_str(" ")?;
                }
                write!(f, "(named {graph_name})")?;
            }
        }
        f.write_str(")")
    }
}

impl fmt::Display for QueryDataset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for g in &self.default {
            write!(f, " FROM {g}")?;
        }
        if let Some(named) = &self.named {
            for g in named {
                write!(f, " FROM NAMED {g}")?;
            }
        }
        Ok(())
    }
}

/// A target RDF graph for update operations.
///
/// Could be a specific graph, all named graphs or the complete dataset.
#[derive(Eq, PartialEq, Debug, Clone, Hash)]
pub enum GraphTarget {
    NamedNode(NamedNode),
    DefaultGraph,
    NamedGraphs,
    AllGraphs,
}

impl GraphTarget {
    /// Formats using the [SPARQL S-Expression syntax](https://jena.apache.org/documentation/notes/sse.html).
    pub(crate) fn fmt_sse(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::NamedNode(node) => write!(f, "{node}"),
            Self::DefaultGraph => f.write_str("default"),
            Self::NamedGraphs => f.write_str("named"),
            Self::AllGraphs => f.write_str("all"),
        }
    }
}

impl fmt::Display for GraphTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NamedNode(node) => write!(f, "GRAPH {node}"),
            Self::DefaultGraph => f.write_str("DEFAULT"),
            Self::NamedGraphs => f.write_str("NAMED"),
            Self::AllGraphs => f.write_str("ALL"),
        }
    }
}

impl From<NamedNode> for GraphTarget {
    fn from(node: NamedNode) -> Self {
        Self::NamedNode(node)
    }
}

impl From<GraphName> for GraphTarget {
    fn from(graph_name: GraphName) -> Self {
        match graph_name {
            GraphName::NamedNode(node) => Self::NamedNode(node),
            GraphName::DefaultGraph => Self::DefaultGraph,
        }
    }
}

#[inline]
fn fmt_sse_unary_expression(f: &mut impl fmt::Write, name: &str, e: &Expression) -> fmt::Result {
    write!(f, "({name} ")?;
    e.fmt_sse(f)?;
    f.write_str(")")
}

#[inline]
fn fmt_sse_binary_expression(
    f: &mut impl fmt::Write,
    name: &str,
    a: &Expression,
    b: &Expression,
) -> fmt::Result {
    write!(f, "({name} ")?;
    a.fmt_sse(f)?;
    f.write_str(" ")?;
    b.fmt_sse(f)?;
    f.write_str(")")
}
