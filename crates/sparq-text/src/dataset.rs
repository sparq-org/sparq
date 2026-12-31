//! [`DatasetIndex`]: the text indexes of all graphs of a dataset.

use crate::index::{text_value, TextIndex};
use crate::tokenize::Analyzer;
use oxrdf::Term;
use rustc_hash::FxHashMap;
use sparq_core::dict::Id;
use sparq_core::Graph;
use std::hash::{BuildHasher, RandomState};
use std::ops::Range;
use std::sync::Arc;

/// A [`TextIndex`] for the default graph of a dataset and one for each of its named graphs, all
/// with positions. With it the `text:` predicates also search in `GRAPH` and in what `FROM`
/// selects.
///
/// ```
/// use sparq_core::Graph;
/// use sparq_text::DatasetIndex;
///
/// let data = r#"<http://ex/a> <http://ex/p> "A quick fox" <http://ex/g> ."#;
/// let graph = Graph::load_dataset(data, "nquads")?;
/// let index = DatasetIndex::build(&graph);
/// assert!(index.default_graph().is_empty());
/// let name = oxrdf::NamedNode::new_unchecked("http://ex/g").into();
/// assert_eq!(index.named_graph(&name).unwrap().search("fox").len(), 1);
/// # Ok::<(), String>(())
/// ```
///
/// If two graphs have the same name, only the first one is searched, as with `GRAPH <name>`.
///
/// A clone shares the indexes. After changes to the graphs [`update`](Self::update) brings one up
/// to date and leaves the others as they are.
#[derive(Debug, Clone)]
pub struct DatasetIndex {
    analyzer: Analyzer,
    hasher: RandomState,
    default: Arc<Indexed>,
    named: FxHashMap<Term, Arc<Indexed>>,
}

#[derive(Debug, Clone)]
struct Indexed {
    index: TextIndex,
    /// The hash of all documents, see [`hash`].
    documents: u64,
}

impl DatasetIndex {
    /// Indexes all graphs of the dataset.
    ///
    /// # Panics
    /// When the graph is a store's and it cannot open one of its named graphs. To get that as an
    /// error, call [`Graph::open_all_named`] first.
    pub fn build(graph: &Graph) -> Self {
        Self::build_with_analyzer(graph, Analyzer::default())
    }

    /// [`build`](Self::build) with another analyzer.
    ///
    /// # Panics
    /// Like [`build`](Self::build).
    pub fn build_with_analyzer(graph: &Graph, analyzer: Analyzer) -> Self {
        let mut all = Self {
            analyzer,
            hasher: RandomState::new(),
            default: Arc::new(Indexed {
                index: TextIndex::with_positions_analyzer(analyzer),
                documents: 0,
            }),
            named: FxHashMap::default(),
        };
        all.update(graph);
        all
    }

    /// Brings the indexes up to date with `graph`, which may be another version of the dataset or
    /// another dataset. Afterwards they equal those of [`build`](Self::build).
    ///
    /// Where a graph only got new terms, only these are indexed. All texts are read once, to see
    /// whether that is so.
    ///
    /// # Panics
    /// Like [`build`](Self::build).
    pub fn update(&mut self, graph: &Graph) {
        let known = std::mem::take(&mut self.named);
        let mut graphs: FxHashMap<&Term, &Graph> = FxHashMap::default();
        for (name, graph) in graph.named() {
            graphs.entry(name).or_insert(graph);
        }
        let update = |(name, graph): (&Term, &Graph)| {
            let known = known.get(name).cloned();
            (name.clone(), self.updated(known, graph))
        };
        #[cfg(feature = "parallel")]
        let named = {
            use rayon::prelude::*;
            graphs.into_par_iter().map(update).collect()
        };
        #[cfg(not(feature = "parallel"))]
        let named = graphs.into_iter().map(update).collect();
        self.default = self.updated(Some(Arc::clone(&self.default)), graph);
        self.named = named;
    }

    /// The index of `graph`, made from an older one where that is possible.
    fn updated(&self, known: Option<Arc<Indexed>>, graph: &Graph) -> Arc<Indexed> {
        let terms = graph.dict().len();
        if let Some(mut known) = known {
            let before = known.index.indexed_dict_len();
            // Where most terms are new, a new index is made in less time.
            let few_new = before <= terms && terms - before < before;
            if few_new && self.hash(graph, 0..before) == known.documents {
                if before < terms {
                    let indexed = Arc::make_mut(&mut known);
                    indexed.index.reconcile(graph);
                    let new = self.hash(graph, before..terms);
                    indexed.documents = indexed.documents.wrapping_add(new);
                }
                return known;
            }
        }
        Arc::new(Indexed {
            index: TextIndex::build_with_positions_analyzer(graph, self.analyzer),
            documents: self.hash(graph, 0..terms),
        })
    }

    /// The sum of the hashes of the documents among these terms, counted from 0. If it is the
    /// same for two graphs, they have the same documents under the same ids there.
    fn hash(&self, graph: &Graph, terms: Range<usize>) -> u64 {
        let document = |term: usize| {
            let id = (term + 1) as Id;
            text_value(&graph.dict().term_parts(id)).map(|text| self.hasher.hash_one((id, text)))
        };
        #[cfg(feature = "parallel")]
        {
            use rayon::prelude::*;
            let terms = terms.into_par_iter().with_min_len(4096);
            let hashes = terms.filter_map(document);
            hashes.reduce(|| 0, u64::wrapping_add)
        }
        #[cfg(not(feature = "parallel"))]
        terms.filter_map(document).fold(0, u64::wrapping_add)
    }

    /// The index of the default graph.
    pub fn default_graph(&self) -> &TextIndex {
        &self.default.index
    }

    /// The index of a named graph, `None` if there was none with this name.
    pub fn named_graph(&self, name: &Term) -> Option<&TextIndex> {
        self.named.get(name).map(|indexed| &indexed.index)
    }

    /// The number of named graphs.
    #[cfg(feature = "engine")]
    pub(crate) fn graphs(&self) -> usize {
        self.named.len()
    }

    /// An estimate of the memory that the indexes take, see [`TextIndex::heap_bytes`].
    pub fn heap_bytes(&self) -> usize {
        let all = self.named.values().chain([&self.default]);
        all.map(|indexed| indexed.index.heap_bytes()).sum()
    }
}
