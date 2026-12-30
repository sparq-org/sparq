//! The items of an `IN` list, and an index that finds a stored value in a long
//! list of constants.

use super::*;
use std::sync::OnceLock;

#[cfg(test)]
thread_local! {
    /// Values decided by an index.
    pub(super) static INDEXED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// From this many items and rows on, building the index costs less than
/// comparing every row with every item.
const LONG: usize = 16;
const ROWS: usize = 64;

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

impl ConstantList {
    /// The items to compare with a value in each of `rows` rows.
    pub(super) fn new(items: Vec<CompiledExpr>, rows: usize) -> Self {
        // Both capacity limits observe each comparison.
        let long = cfg!(not(target_arch = "wasm32"))
            && items.len() >= LONG
            && rows >= ROWS
            && !budget::evaluation_capacity_active();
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
                    if l.datatype() == xsd::STRING {
                        index.strings = true;
                    } else if l.datatype() == xsd::INTEGER {
                        let value: i64 = l.value().parse().ok()?;
                        index.integers = true;
                        // This id has the value of every other spelling, such as `007`.
                        // A value that has no such id gets one that no stored term has.
                        let id = Id::try_from(value).ok();
                        index
                            .ids
                            .extend(id.and_then(|v| dict::INLINE_BASE.checked_add(v)));
                    } else {
                        return None;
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
