//! Named graphs that a store opens on first use.
//!
//! Opening a directory-backed store reads its manifest and builds the name index, but leaves
//! each named-graph slot closed. A slot is opened the first time anything reads or writes that
//! graph: its declared layout is checked, interrupted swaps are recovered, its logs are
//! replayed, and it joins the store's shared durable state. Open cost therefore does not grow
//! with the number of named graphs.

use super::*;

/// One named graph of a dataset ([`Graph::named`]), read as a [`Graph`] through `Deref`.
///
/// A store's named graph is opened from its slot directory on first access. Dereferencing a
/// slot that cannot be opened (a damaged or unreadable slot) panics, and the store refuses
/// later durable writes until it is reopened. Use [`try_graph`](Self::try_graph) to receive
/// that failure as an error instead.
pub struct NamedGraph {
    graph: std::sync::OnceLock<Graph>,
    /// How to open this slot, while it has not been opened through `&mut`.
    #[cfg(feature = "mmap")]
    pending: Option<Box<PendingSlot>>,
}

/// Everything a deferred slot open needs from its store.
#[cfg(feature = "mmap")]
pub(crate) struct PendingSlot {
    pub(crate) dir: std::path::PathBuf,
    pub(crate) lock: Option<std::sync::Arc<dir_lock::DirLock>>,
    pub(crate) writable: bool,
    /// The store's durable tree, joined on open. `None` for a read-only store.
    pub(crate) tree: Option<std::sync::Arc<TreeState>>,
    /// Why the store refuses writes, when it was frozen before this slot opened.
    pub(crate) frozen: Option<String>,
    /// Serialises concurrent first opens through `&self`.
    opening: std::sync::Mutex<()>,
}

/// Counts per-slot directory work: a declared slot checked or opened, on this thread.
#[cfg(all(test, feature = "mmap"))]
pub(crate) mod slot_visits {
    use std::cell::Cell;
    thread_local! {
        static VISITS: Cell<usize> = const { Cell::new(0) };
    }
    pub(crate) fn record() {
        VISITS.with(|n| n.set(n.get() + 1));
    }
    pub(crate) fn get() -> usize {
        VISITS.with(Cell::get)
    }
}

impl NamedGraph {
    /// A named graph that is already open.
    pub(crate) fn new(graph: Graph) -> Self {
        Self {
            graph: std::sync::OnceLock::from(graph),
            #[cfg(feature = "mmap")]
            pending: None,
        }
    }

    /// A store slot that opens on first access.
    #[cfg(feature = "mmap")]
    pub(crate) fn deferred(
        dir: std::path::PathBuf,
        lock: Option<std::sync::Arc<dir_lock::DirLock>>,
        writable: bool,
    ) -> Self {
        Self {
            graph: std::sync::OnceLock::new(),
            pending: Some(Box::new(PendingSlot {
                dir,
                lock,
                writable,
                tree: None,
                frozen: None,
                opening: std::sync::Mutex::new(()),
            })),
        }
    }

    /// The graph, opening its slot first when needed.
    ///
    /// # Errors
    /// The slot's open error. The store then refuses durable writes until it is reopened.
    pub fn try_graph(&self) -> std::io::Result<&Graph> {
        if let Some(graph) = self.graph.get() {
            return Ok(graph);
        }
        #[cfg(feature = "mmap")]
        if let Some(pending) = &self.pending {
            let _opening = pending.opening.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(graph) = self.graph.get() {
                return Ok(graph);
            }
            let graph = pending.open()?;
            return Ok(self.graph.get_or_init(|| graph));
        }
        unreachable!("a named graph is either open or has a slot to open")
    }

    /// [`try_graph`](Self::try_graph) for writing.
    ///
    /// # Errors
    /// As [`try_graph`](Self::try_graph).
    pub(crate) fn try_graph_mut(&mut self) -> std::io::Result<&mut Graph> {
        #[cfg(feature = "mmap")]
        if self.graph.get().is_none() {
            let pending = self
                .pending
                .as_ref()
                .expect("a named graph is either open or has a slot to open");
            let graph = pending.open()?;
            let _ = self.graph.set(graph);
        }
        #[cfg(feature = "mmap")]
        {
            self.pending = None;
        }
        Ok(self
            .graph
            .get_mut()
            .expect("a named graph is either open or has a slot to open"))
    }

    /// The graph, opening its slot first when needed.
    pub(crate) fn try_into_graph(mut self) -> std::io::Result<Graph> {
        self.try_graph_mut()?;
        Ok(self.graph.into_inner().expect("the graph was opened above"))
    }

    /// The graph when its slot is already open, without opening it.
    pub(crate) fn opened(&self) -> Option<&Graph> {
        self.graph.get()
    }

    /// Whether this graph has been opened (always true for a graph not read from a store).
    pub fn is_open(&self) -> bool {
        self.graph.get().is_some()
    }

    /// The unopened slot, if any.
    #[cfg(feature = "mmap")]
    pub(crate) fn pending(&self) -> Option<&PendingSlot> {
        match self.graph.get() {
            Some(_) => None,
            None => self.pending.as_deref(),
        }
    }

    /// [`pending`](Self::pending) for updating the store state it joins on open.
    #[cfg(feature = "mmap")]
    pub(crate) fn pending_mut(&mut self) -> Option<&mut PendingSlot> {
        match self.graph.get() {
            Some(_) => None,
            None => self.pending.as_deref_mut(),
        }
    }

    /// [`Graph::is_directory_backed`], answered without opening the slot: a slot of a
    /// writable store is written through to disk once it opens.
    pub fn is_directory_backed(&self) -> bool {
        #[cfg(feature = "mmap")]
        if let Some(slot) = self.pending() {
            return slot.writable && slot.frozen.is_none();
        }
        self.deref_graph().is_directory_backed()
    }

    fn deref_graph(&self) -> &Graph {
        match self.try_graph() {
            Ok(graph) => graph,
            Err(e) => panic!("{}", self.open_failure(&e)),
        }
    }

    fn open_failure(&self, e: &std::io::Error) -> String {
        #[cfg(feature = "mmap")]
        if let Some(pending) = &self.pending {
            return format!(
                "the named graph in {} could not be opened: {e}; the store refuses durable \
                 writes until it is reopened",
                pending.dir.display()
            );
        }
        format!("a named graph could not be opened: {e}")
    }
}

#[cfg(feature = "mmap")]
impl PendingSlot {
    fn open(&self) -> std::io::Result<Graph> {
        let opened = Graph::open_deferred_slot(self);
        if opened.is_err() {
            if let Some(tree) = &self.tree {
                tree.poison();
            }
        }
        opened
    }
}

impl std::ops::Deref for NamedGraph {
    type Target = Graph;

    fn deref(&self) -> &Graph {
        self.deref_graph()
    }
}

impl std::ops::DerefMut for NamedGraph {
    fn deref_mut(&mut self) -> &mut Graph {
        if let Err(e) = self.try_graph_mut() {
            panic!("{}", self.open_failure(&e));
        }
        self.graph.get_mut().expect("the graph was opened above")
    }
}

impl From<Graph> for NamedGraph {
    fn from(graph: Graph) -> Self {
        Self::new(graph)
    }
}

impl std::fmt::Debug for NamedGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.graph.get() {
            Some(graph) => f.debug_tuple("NamedGraph").field(&graph.len()).finish(),
            None => f.write_str("NamedGraph(unopened)"),
        }
    }
}
