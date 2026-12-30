//! The items of an `IN` list, and an index that finds a stored value in a long
//! list of constants. A long `?v = :a || ?v = :b` becomes such a list.

use super::*;
use std::sync::OnceLock;

#[cfg(test)]
thread_local! {
    /// Values decided by an index.
    pub(super) static INDEXED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// From this many items, rows and comparisons on, building the index costs less
/// than comparing every row with every item.
const ITEMS: usize = 3;
const ROWS: usize = 64;
const COMPARISONS: usize = 1024;

#[derive(Clone, Debug)]
pub(super) struct ConstantList {
    items: Vec<CompiledExpr>,
    /// Built for the first row, if at all.
    index: Option<OnceLock<Option<Index>>>,
}

impl std::ops::Deref for ConstantList {
    type Target = [CompiledExpr];

    fn deref(&self) -> &Self::Target {
        &self.items
    }
}

#[cfg(feature = "id-filter-fastpath")]
impl std::ops::DerefMut for ConstantList {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.items
    }
}

/// How many items a list for `rows` rows needs to get an index.
fn least_items(rows: usize) -> Option<usize> {
    // Both capacity limits observe each comparison.
    let indexed =
        cfg!(not(target_arch = "wasm32")) && rows >= ROWS && !budget::evaluation_capacity_active();
    indexed.then(|| ITEMS.max(COMPARISONS.div_ceil(rows)))
}

impl ConstantList {
    /// The items to compare with a value in each of `rows` rows.
    pub(super) fn new(items: Vec<CompiledExpr>, rows: usize) -> Self {
        let long = least_items(rows).is_some_and(|least| items.len() >= least);
        Self {
            items,
            index: long.then(OnceLock::new),
        }
    }

    /// Whether [`Self::find`] can have an answer.
    #[cfg(feature = "scalar-program")]
    pub(super) fn is_indexed(&self) -> bool {
        self.index.is_some()
    }

    /// The value of `needle IN list`, or `None` if the items must be compared
    /// one by one.
    pub(super) fn find(&self, graph: &Graph, local: &LocalVocab, id: Id) -> Option<Value> {
        if cfg!(target_arch = "wasm32") {
            return None;
        }
        let index = self
            .index
            .as_ref()?
            .get_or_init(|| Index::new(graph, &self.items))
            .as_ref()?;
        let found = index.find(graph, local, id)?;
        #[cfg(test)]
        INDEXED.set(INDEXED.get() + 1);
        Some(found)
    }
}

/// Compiles a long `||`, where many comparisons of one variable with constants
/// become one list: `?v = 1 || ?v = 2` is `?v IN (1, 2)`. In a long `&&`,
/// `?v != 1 && ?v != 2` is `?v NOT IN (1, 2)`. `None` if `e` is short.
pub(super) fn compile_chain(
    e: &Expression,
    b: &Bindings,
    local: &LocalVocab,
) -> Option<CompiledExpr> {
    let any = matches!(e, Expression::Or(..));
    let least = least_items(b.rows.len())?;
    parts(e, any).nth(least - 1)?;
    let mut lists: FxHashMap<&Variable, Vec<&Expression>> = FxHashMap::default();
    // Each list takes the place of its first comparison, so a row that a later one
    // decides skips what stands between them.
    if parts(e, any).all(can_skip_expression) {
        for (v, constant) in parts(e, any).filter_map(|e| compared(e, any)) {
            lists.entry(v).or_default().push(constant);
        }
    }
    let mut lists: FxHashMap<_, _> = lists
        .into_iter()
        .filter(|(_, items)| items.len() >= least)
        .map(|(v, items)| (v, Some(items)))
        .collect();
    let mut compiled = Vec::new();
    for e in parts(e, any) {
        let list = match compared(e, any) {
            Some((v, _)) => lists.get_mut(v).map(|items| (v, items.take())),
            None => None,
        };
        compiled.push(match list {
            None => compile_expr(e, b, local),
            Some((_, None)) => continue,
            Some((v, Some(items))) => {
                let v = compile_expr(&Expression::Variable(v.clone()), b, local);
                let items = items.into_iter().map(|e| compile_expr(e, b, local));
                let list = ConstantList::new(items.collect(), b.rows.len());
                let found = CompiledExpr::In(Box::new(v), Box::new(list));
                match any {
                    true => found,
                    false => CompiledExpr::Not(Box::new(found)),
                }
            }
        });
    }
    let join = if any {
        CompiledExpr::Or
    } else {
        CompiledExpr::And
    };
    // Evaluation uses the stack for each level, so join neighbours first.
    while compiled.len() > 1 {
        let mut rest = compiled.into_iter();
        compiled = Vec::new();
        while let Some(a) = rest.next() {
            compiled.push(match rest.next() {
                Some(b) => join(Box::new(a), Box::new(b)),
                None => a,
            });
        }
    }
    compiled.pop()
}

/// The parts of `a || b || c`, or of `a && b && c`, in their order.
fn parts(e: &Expression, any: bool) -> impl Iterator<Item = &Expression> {
    let mut rest = vec![e];
    std::iter::from_fn(move || loop {
        match rest.pop()? {
            Expression::Or(a, b) if any => rest.extend([&**b, &**a]),
            Expression::And(a, b) if !any => rest.extend([&**b, &**a]),
            e => return Some(e),
        }
    })
}

/// The variable and the constant of `?v = c`, or of `?v != c` for a `&&`, if an
/// [`Index`] can have the constant.
fn compared(e: &Expression, any: bool) -> Option<(&Variable, &Expression)> {
    let e = match e {
        Expression::Not(e) if !any => e,
        e if any => e,
        _ => return None,
    };
    let Expression::Equal(a, b) = e else {
        return None;
    };
    let (v, constant) = match (&**a, &**b) {
        (Expression::Variable(v), c) | (c, Expression::Variable(v)) => (v, c),
        _ => return None,
    };
    let exact = match constant {
        Expression::NamedNode(_) => true,
        Expression::Literal(l) => literal_kind(l).is_some(),
        _ => false,
    };
    exact.then_some((v, constant))
}

/// Whether a constant is a string or an integer, with its value.
fn literal_kind(l: &Literal) -> Option<Option<i64>> {
    match l.datatype() {
        xsd::STRING => Some(None),
        xsd::INTEGER => Some(Some(l.value().parse().ok()?)),
        _ => None,
    }
}

/// Constants that are equal only to the same term, and integers.
#[derive(Clone, Debug, Default)]
struct Index {
    ids: FxHashSet<Id>,
    /// Constants that the dictionary does not have.
    others: FxHashSet<Term>,
    strings: bool,
    integers: bool,
}

/// What decides whether a value can be equal to a constant that is another term.
enum Kind {
    /// An IRI or a blank node: never.
    Node,
    String,
    Integer,
    Other,
}

impl Index {
    fn new(graph: &Graph, items: &[CompiledExpr]) -> Option<Self> {
        let mut index = Self::default();
        for item in items {
            let term = match item {
                CompiledExpr::NamedNode(n) => Term::NamedNode(n.clone()),
                CompiledExpr::Literal(l, _) => {
                    if let Some(value) = literal_kind(l)? {
                        index.integers = true;
                        // This id has the value of every other spelling, such as `007`.
                        // A value that has no such id gets one that no stored term has.
                        let id = Id::try_from(value).ok();
                        index
                            .ids
                            .extend(id.and_then(|v| dict::INLINE_BASE.checked_add(v)));
                    } else {
                        index.strings = true;
                    }
                    Term::Literal(l.clone())
                }
                _ => return None,
            };
            match graph.id_of(&term) {
                Some(id) => index.ids.insert(id),
                None => index.others.insert(term),
            };
        }
        Some(index)
    }

    fn find(&self, graph: &Graph, local: &LocalVocab, id: Id) -> Option<Value> {
        if id == NO_ID {
            return Some(Value::Error);
        }
        let (found, kind) = if is_local(id) {
            // The dictionary does not have this term.
            let term = local.term(id);
            let kind = match term {
                Term::NamedNode(_) | Term::BlankNode(_) => Kind::Node,
                Term::Literal(l) if l.datatype() == xsd::STRING => Kind::String,
                _ => Kind::Other,
            };
            (self.others.contains(term), kind)
        } else {
            let kind = || match graph.dict().term_parts(id) {
                dict::TermParts::Iri { .. } | dict::TermParts::Blank(_) => Kind::Node,
                dict::TermParts::Lit { datatype, .. } if datatype == xsd::STRING.as_str() => {
                    Kind::String
                }
                _ => Kind::Other,
            };
            match self.ids.contains(&id) {
                true => (true, Kind::Other),
                false if dict::is_inline(id) => (false, Kind::Integer),
                false => (false, kind()),
            }
        };
        let decided = found
            || match kind {
                Kind::Node => true,
                Kind::String => !self.integers,
                Kind::Integer => !self.strings,
                Kind::Other => !self.strings && !self.integers,
            };
        decided.then_some(Value::Bool(found))
    }
}
