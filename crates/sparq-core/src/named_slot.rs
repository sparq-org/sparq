//! Named graphs that a store opens on first use.
//!
//! Opening a directory-backed store reads its manifest and builds the name index, but leaves
//! each named-graph slot closed. A slot is opened the first time anything reads or writes that
//! graph: its declared layout is checked, interrupted swaps are recovered, its logs are
//! replayed, and it joins the store's shared durable state. Opening the store therefore does no
//! per-slot file work (the manifest and the name index are still read whole).
//!
//! A slot that cannot be opened stays closed: a read or write of it fails, a later access tries
//! again, and the rest of the store goes on serving reads and writes.
//!
//! A slot opens under its own lock, so opening one must never wait for the Rayon pool, whose
//! workers may be waiting for that lock.
//! A compaction and a vacuum, which need every slot, open several at a time on that pool: they
//! have the store to themselves, and a slot opened through `&mut` takes no lock.

use super::*;

/// One named graph of a dataset ([`Graph::named`]), read as a [`Graph`] through `Deref`.
///
/// A store's named graph is opened from its slot directory on first access. Dereferencing a
/// slot that cannot be opened (damaged, or unreadable for now) panics. Use
/// [`try_graph`](Self::try_graph) or [`Graph::try_named_graph`] to receive that failure as an
/// error instead, and [`Graph::open_all_named`] to find it out for every slot at once.
pub struct NamedGraph(Slot);

// The graph is behind a pointer: a store lists every named graph it holds, and one that nothing
// reads must not take the space of an open graph. Removing a named graph moves all that come
// after it in the list, but not their contents: see `a_named_graph_is_small_to_move`. A graph in
// memory may be shared with the forks of its dataset.
enum Slot {
    Open(std::sync::Arc<Graph>),
    #[cfg(feature = "mmap")]
    Deferred(DeferredSlot),
}

/// A store slot not yet opened through `&mut`.
#[cfg(feature = "mmap")]
struct DeferredSlot {
    graph: std::sync::OnceLock<std::sync::Arc<Graph>>,
    pending: Box<PendingSlot>,
}

/// Everything a deferred slot open needs from its store. There is one per named graph, so what
/// the store's slots have in common is shared.
#[cfg(feature = "mmap")]
pub(crate) struct PendingSlot {
    /// The directory that holds the store's slot directories.
    pub(crate) named_dir: std::sync::Arc<std::path::Path>,
    pub(crate) slot: u32,
    pub(crate) lock: Option<std::sync::Arc<dir_lock::DirLock>>,
    pub(crate) writable: bool,
    /// The store's durable tree, joined on open. `None` for a read-only store.
    pub(crate) tree: Option<std::sync::Arc<TreeState>>,
    /// Why the store refuses writes, when it was frozen before this slot opened.
    pub(crate) frozen: Option<std::sync::Arc<str>>,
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

// The named graphs that this thread has looked into, once for each time.
#[cfg(test)]
thread_local! {
    pub(crate) static LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl NamedGraph {
    /// A named graph that is already open.
    #[inline]
    pub(crate) fn new(graph: Graph) -> Self {
        Self(Slot::Open(std::sync::Arc::new(graph)))
    }

    /// A store slot that opens on first access.
    #[cfg(feature = "mmap")]
    pub(crate) fn deferred(
        named_dir: std::sync::Arc<std::path::Path>,
        slot: u32,
        lock: Option<std::sync::Arc<dir_lock::DirLock>>,
        writable: bool,
    ) -> Self {
        Self(Slot::Deferred(DeferredSlot {
            graph: std::sync::OnceLock::new(),
            pending: Box::new(PendingSlot {
                named_dir,
                slot,
                lock,
                writable,
                tree: None,
                frozen: None,
                opening: std::sync::Mutex::new(()),
            }),
        }))
    }

    /// The graph, opening its slot first when needed.
    ///
    /// # Errors
    /// The slot could not be opened. It stays closed and a later call tries again; the store's
    /// other graphs are unaffected.
    #[inline]
    pub fn try_graph(&self) -> std::io::Result<&Graph> {
        #[cfg(test)]
        LOOKS.set(LOOKS.get() + 1);
        match &self.0 {
            Slot::Open(graph) => Ok(graph),
            #[cfg(feature = "mmap")]
            Slot::Deferred(slot) => match slot.graph.get() {
                Some(graph) => Ok(graph),
                None => slot.open(),
            },
        }
    }

    pub(crate) fn try_graph_mut(&mut self) -> std::io::Result<&mut Graph> {
        #[cfg(feature = "mmap")]
        if let Slot::Deferred(slot) = &mut self.0 {
            let graph = match slot.graph.take() {
                Some(graph) => graph,
                None => std::sync::Arc::new(slot.pending.open()?),
            };
            self.0 = Slot::Open(graph);
        }
        match &mut self.0 {
            Slot::Open(graph) => {
                if std::sync::Arc::get_mut(graph).is_none() {
                    *graph = std::sync::Arc::new(graph.try_fork()?);
                }
                Ok(std::sync::Arc::get_mut(graph).expect("the graph was just forked"))
            }
            #[cfg(feature = "mmap")]
            Slot::Deferred(_) => unreachable!("opened above"),
        }
    }

    /// The graph, opening its slot first when needed.
    pub(crate) fn try_into_graph(mut self) -> std::io::Result<Graph> {
        self.try_graph_mut()?;
        match self.0 {
            Slot::Open(graph) => {
                Ok(std::sync::Arc::into_inner(graph).expect("the only owner after a write access"))
            }
            #[cfg(feature = "mmap")]
            Slot::Deferred(_) => unreachable!("opened above"),
        }
    }

    /// The graph when its slot is already open, without opening it.
    #[inline]
    pub(crate) fn opened(&self) -> Option<&Graph> {
        #[cfg(test)]
        LOOKS.set(LOOKS.get() + 1);
        match &self.0 {
            Slot::Open(graph) => Some(graph),
            #[cfg(feature = "mmap")]
            Slot::Deferred(slot) => slot.graph.get().map(std::sync::Arc::as_ref),
        }
    }

    /// Whether this graph has been opened (always true for a graph not read from a store).
    #[inline]
    pub fn is_open(&self) -> bool {
        self.opened().is_some()
    }

    #[cfg(feature = "mmap")]
    pub(crate) fn pending(&self) -> Option<&PendingSlot> {
        match &self.0 {
            Slot::Deferred(slot) if slot.graph.get().is_none() => Some(&slot.pending),
            _ => None,
        }
    }

    #[cfg(feature = "mmap")]
    pub(crate) fn pending_mut(&mut self) -> Option<&mut PendingSlot> {
        match &mut self.0 {
            Slot::Deferred(slot) if slot.graph.get().is_none() => Some(&mut slot.pending),
            _ => None,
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

    /// Whether this is an open graph that [`share`](Self::share) may give to a fork: nothing in
    /// it belongs to a store.
    pub(crate) fn is_in_memory(&self) -> bool {
        matches!(&self.0, Slot::Open(graph) if graph.is_in_memory())
    }

    /// The same graph for a fork of its dataset. Whoever writes to it first takes a fork.
    pub(crate) fn share(&self) -> NamedGraph {
        match &self.0 {
            Slot::Open(graph) => Self(Slot::Open(std::sync::Arc::clone(graph))),
            #[cfg(feature = "mmap")]
            Slot::Deferred(_) => unreachable!("only graphs in memory are shared"),
        }
    }

    /// Whether both are one graph that a fork shares.
    pub(crate) fn is_shared_with(&self, other: &NamedGraph) -> bool {
        matches!((&self.0, &other.0), (Slot::Open(a), Slot::Open(b)) if std::sync::Arc::ptr_eq(a, b))
    }

    #[inline]
    fn deref_graph(&self) -> &Graph {
        match self.try_graph() {
            Ok(graph) => graph,
            Err(e) => open_failed(&e),
        }
    }
}

#[cold]
pub(crate) fn open_failed(e: &std::io::Error) -> ! {
    panic!("{e}")
}

#[cfg(feature = "mmap")]
impl DeferredSlot {
    /// Opens the slot, or waits for the thread that is opening it.
    #[cold]
    fn open(&self) -> std::io::Result<&Graph> {
        let _opening = self
            .pending
            .opening
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(graph) = self.graph.get() {
            return Ok(graph);
        }
        let graph = std::sync::Arc::new(self.pending.open()?);
        Ok(self.graph.get_or_init(|| graph))
    }
}

#[cfg(feature = "mmap")]
impl PendingSlot {
    /// The slot's own directory.
    pub(crate) fn dir(&self) -> std::path::PathBuf {
        self.named_dir.join(self.slot.to_string())
    }

    fn open(&self) -> std::io::Result<Graph> {
        Graph::open_deferred_slot(self).map_err(|e| {
            let dir = self.dir();
            let dir = dir.display();
            std::io::Error::new(
                e.kind(),
                format!("the named graph in {dir} could not be opened: {e}"),
            )
        })
    }
}

impl std::ops::Deref for NamedGraph {
    type Target = Graph;

    #[inline]
    fn deref(&self) -> &Graph {
        self.deref_graph()
    }
}

impl std::ops::DerefMut for NamedGraph {
    fn deref_mut(&mut self) -> &mut Graph {
        match self.try_graph_mut() {
            Ok(graph) => graph,
            Err(e) => open_failed(&e),
        }
    }
}

impl From<Graph> for NamedGraph {
    fn from(graph: Graph) -> Self {
        Self::new(graph)
    }
}

impl std::fmt::Debug for NamedGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.opened() {
            Some(graph) => f.debug_tuple("NamedGraph").field(&graph.len()).finish(),
            None => f.write_str("NamedGraph(unopened)"),
        }
    }
}
