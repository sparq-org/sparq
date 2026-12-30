// AUTHORED-BY Claude Opus 4.8
//! The **embedded** [`SparqClient`] — the SPARQ query engine consumed IN-PROCESS as a library.
//!
//! [`EmbeddedSparqClient`] implements the authoritative-RDF seam by calling the `sparq-engine`
//! query/update entry points DIRECTLY against an in-process [`Graph`] (`sparq-core`), rather than
//! over SPARQ's HTTP service (the `HttpSparqClient` path — opt-in `http-sparq` feature; a code
//! span, since that module is compiled out of the default build). It is the FIRST-CLASS
//! `SparqClient` impl alongside the opt-in HTTP client and the
//! [`InMemorySparqClient`](crate::store::InMemorySparqClient) test double, selected at boot by
//! `PSS_SPARQ_BACKEND=embedded` (see `main.rs`). Behind the `embedded-sparq` build feature, ON BY
//! DEFAULT since sq-gg0qq.3 (this crate lives in the sparq workspace, so the in-process engine
//! binding is the default backend); `--no-default-features` builds the engine-free profile. See
//! `research/lws-design-records.md` §3 (RSS `decisions/0001-embed-sparq-in-process.md`).
//!
//! ## Why this is a net simplification over the HTTP path
//! - **Shared query builders.** Queries and updates use the injection-safe builders in
//!   [`super::sparql`]. Read plans use balanced constant-graph branches for short walks
//!   and the VALUES plan for longer walks, using the same builder as the HTTP plan.
//! - **Named-graph isolation is REAL here (fixes the HTTP path's DEVIATION-1).** The engine's
//!   `query`/`update_in_place` fully support `GRAPH <g> { … }` over a single [`Graph`] that holds the
//!   default graph PLUS named graphs (graph IRI == resource IRI, the WAC-design model). The live
//!   HTTP `sparq-server` today folds named graphs into one default graph; embedding sidesteps that.
//! - **No marker/follow-up-ASK atomicity dance.** The HTTP impl needs per-operation create/delete
//!   markers + follow-up ASKs because a SPARQL UPDATE over HTTP cannot return rows, so the outcome
//!   (`NotFound`/`NotEmpty`/`Deleted`/created-or-not) must be probed afterwards — racing a concurrent
//!   mutation unless a nonce nothing else touches is used. IN-PROCESS, the whole op runs as ONE
//!   indivisible actor job on the [`Graph`]'s owning thread, so `create_child`/`delete_meta_if_empty`
//!   decide and return their outcome DIRECTLY (check-then-act with no interleaving) — the simpler,
//!   correct semantics.
//!
//! ## The sync↔tokio bridge: a dedicated-OS-thread actor owning the `Graph`
//! The [`SparqClient`] trait is `#[async_trait]` and the server is tokio, but the engine is a
//! BLOCKING, CPU-bound library (no async I/O — it computes against in-RAM indexes). Running an engine
//! call directly on a tokio worker would block the reactor. So the [`Graph`] is **owned outright by
//! one dedicated OS thread** — the private `GraphActor` (a code span, since it is an implementation
//! detail rather than public API) — and every engine call is a job sent to it over a tokio mpsc
//! channel; the caller awaits a `oneshot` reply. This mirrors the in-tree off-reactor precedent
//! (`redis_replay`'s dedicated-thread pattern + the verifier's `net.rs`, both compiled out of the
//! default build so named as code spans here).
//!
//! This REPLACES the first slice's `tokio::task::spawn_blocking` over an `Arc<Mutex<Graph>>`
//! (sq-gg0qq.3). The actor is the production shape because:
//! - **No lock on the `Graph`.** The `Graph` is not shared, so there is no `Mutex` to acquire per
//!   call, no `Arc` clone per call, and no poisoned-lock class of error. (Stated precisely: this
//!   moves the synchronisation, it does not delete it — the mpsc channel has its own internal
//!   synchronisation. What goes away is a lock held ACROSS the whole engine call, and the work a
//!   blocked waiter did to acquire it.)
//! - **No blocking-pool hop.** A job runs on the actor thread directly instead of being handed to a
//!   tokio blocking-pool thread (a fresh thread per burst, and a different thread each call).
//! - **One serialisation point.** Every mutation passes through a single thread in FIFO channel
//!   order, capturing and committing every write exactly once.
//!
//! These are STRUCTURAL properties of the design, not a measured speed-up: this change has not been
//! benchmarked, and the degree of serialisation is unchanged (the `Mutex` already admitted exactly
//! one engine call at a time, so no read parallelism is lost OR gained).
//!
//! Behavioural equivalence with the lock-based slice is preserved deliberately: jobs are serialised
//! (one at a time, in order), a whole job is indivisible (the check-then-act ops above still see no
//! interleaving), and a panicking job **poisons** the actor — it stops serving, and every subsequent
//! call fails closed with a [`SparqError::Backend`], exactly as a poisoned `Mutex` did. FIFO order is
//! the one strict improvement: `Mutex` wakeups were arbitrary, so a caller could be starved.
//!
//! Dropping the last [`EmbeddedSparqClient`] clone drains queued jobs and joins the actor thread.
//! Its graph explicitly unlocks the directory before drop returns, even if a child between fork
//! and exec still holds inherited descriptors. [`EmbeddedSparqClient::open`] attempts the open
//! once and immediately refuses a directory held by another live holder.
//!
//! ## Persistence
//! Constructed over a FRESH in-memory graph ([`EmbeddedSparqClient::in_memory`]), or over a
//! directory-backed graph loaded with [`Graph::open`] ([`EmbeddedSparqClient::open`]); the optional
//! on-disk snapshot is taken with [`EmbeddedSparqClient::save`] — itself an actor job, so a snapshot
//! is consistent by construction (it cannot interleave with a write). Writes capture their effects
//! on a disposable fork of the graphs they name and apply them to the authoritative graph, through
//! one journal group when it is directory-backed. Already-queued jobs share one sync; their
//! replies, including reads, are withheld until it succeeds. Save and compaction jobs form queue
//! barriers.
//! An indeterminate commit stops the actor;
//! callers must restart to recover before serving any further operations.

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use sparq_core::Graph;
use tokio::sync::{mpsc, oneshot};

use super::sparq::{DeleteOutcome, ReadPlan, ResourceMeta, SparqClient, SparqError};
use super::sparql;
use super::timestamp;

mod references;
#[cfg(feature = "log-shipping")]
mod replica_index;
#[cfg(feature = "log-shipping")]
pub use replica_index::ReplicaAccess;
mod snapshot;
pub(super) use snapshot::Snapshots;

/// The OS-thread name the [`Graph`]-owning actor runs under. Named so a `ps`/profiler/crash dump
/// attributes engine CPU to the data path, and so the tests can assert that engine work really does
/// run on the dedicated thread (not a tokio worker or blocking-pool thread).
const ACTOR_THREAD_NAME: &str = "sparq-embedded-graph";

/// The fail-closed error after a panic, indeterminate commit, or actor thread failure.
/// Reopen the graph before serving any further operations.
const ACTOR_STOPPED: &str = "fatal: embedded graph actor stopped; restart to recover";

type ReplyFn = Box<dyn FnOnce(Option<SparqError>) + Send + 'static>;

trait DeferredCall: Send {
    fn run(&mut self, graph: &mut ActorGraph);
    fn reply(self: Box<Self>, error: Option<SparqError>);
}

struct Call<F, T> {
    operation: Option<F>,
    result: Option<Result<T, SparqError>>,
    sender: oneshot::Sender<Result<T, SparqError>>,
}

impl<F, T> DeferredCall for Call<F, T>
where
    F: FnOnce(&mut ActorGraph) -> Result<T, SparqError> + Send + 'static,
    T: Send + 'static,
{
    fn run(&mut self, graph: &mut ActorGraph) {
        self.result = Some(self.operation.take().expect("job runs once")(graph));
    }

    fn reply(self: Box<Self>, error: Option<SparqError>) {
        let Self { result, sender, .. } = *self;
        let _ = sender.send(match error {
            Some(error) => Err(error),
            None => result.expect("job finishes before replying"),
        });
    }
}

enum Run {
    Call(Box<dyn DeferredCall>),
    Closure(Box<dyn FnOnce(&mut ActorGraph) -> ReplyFn + Send + 'static>),
}

impl Run {
    fn closure(f: impl FnOnce(&mut ActorGraph) -> ReplyFn + Send + 'static) -> Self {
        Self::Closure(Box::new(f))
    }

    fn execute(self, graph: &mut ActorGraph) -> Reply {
        match self {
            Self::Call(mut call) => {
                call.run(graph);
                Reply::Call(call)
            }
            Self::Closure(f) => Reply::Closure(f(graph)),
        }
    }
}

/// Reuse the job's allocation for its result until the group's durability barrier.
enum Reply {
    Call(Box<dyn DeferredCall>),
    Closure(ReplyFn),
}

impl Reply {
    fn send(self, error: Option<SparqError>) {
        match self {
            Self::Call(call) => call.reply(error),
            Self::Closure(f) => f(error),
        }
    }
}

struct Job {
    run: Run,
    barrier: bool,
}

/// Bound work between acknowledgments without waiting for more arrivals.
const MAX_GROUP_JOBS: usize = 16;

/// The authoritative graph and the actor's fail-closed commit state.
struct ActorGraph {
    graph: Graph,
    // Only names are indexed. Read the metadata from the authoritative graphs.
    version_members: std::collections::BTreeSet<String>,
    // Imports may repeat a name. Commits can remove slots but never add a duplicate.
    repeated: std::collections::HashSet<oxrdf::Term>,
    blob_references: references::BlobReferences,
    stopped: bool,
    stop_reason: Option<String>,
    #[cfg(test)]
    apply_failure: Option<sparq_engine::ApplyError>,
    #[cfg(test)]
    read_plan_query: Option<String>,
}

impl ActorGraph {
    /// Whether a record in any named graph names `key` as its bytes.
    fn blob_referenced(&mut self, key: &str) -> Result<bool, SparqError> {
        self.blob_references
            .graphs(&self.graph, key)
            .map(|mut graphs| graphs.next().is_some())
            .map_err(|e| engine_err("blob_referenced", e.to_string()))
    }

    // A saved dataset can have several slots for one name. A drop removes only
    // the first, so derive membership from the committed graph after each change.
    fn refresh_version_member(&mut self, member: &str) {
        if !member.starts_with(super::history::VERSIONS) {
            return;
        }
        let name = oxrdf::NamedNode::new_unchecked(member).into();
        if self.named_graph_index(&name).is_some() {
            self.version_members.insert(member.to_owned());
        } else {
            self.version_members.remove(member);
        }
    }
}

impl std::ops::Deref for ActorGraph {
    type Target = Graph;

    fn deref(&self) -> &Graph {
        &self.graph
    }
}

impl std::ops::DerefMut for ActorGraph {
    fn deref_mut(&mut self) -> &mut Graph {
        &mut self.graph
    }
}

/// The dedicated OS thread that OWNS the [`Graph`] and serves engine ops over an mpsc channel.
///
/// Owning (not sharing) the `Graph` is the point: no `Mutex` is held across an engine call and no
/// `Arc` is cloned per call, and because the thread runs jobs strictly one at a time in channel
/// order, a whole job is indivisible — the check-then-act ops keep exactly the atomicity the held
/// lock gave them.
struct GraphActor {
    /// The job queue. Unbounded is safe here without backpressure risk: every caller `await`s its own
    /// reply, so a task can have at most ONE job outstanding — the queue is bounded in practice by
    /// the number of in-flight requests, which the server's own concurrency limits already cap.
    tx: mpsc::UnboundedSender<Job>,
    thread: Option<std::thread::JoinHandle<()>>,
    lifecycle: Arc<super::Lifecycle>,
}

impl GraphActor {
    /// Move `graph` onto a fresh dedicated OS thread and start serving jobs.
    ///
    /// Dropping the last [`EmbeddedSparqClient`] clone drains queued jobs and joins the thread,
    /// dropping the graph and releasing its directory locks before returning, including when a
    /// child retains inherited descriptors. A spawn failure is a backend error.
    /// `lifecycle` is told when the actor stops serving.
    fn spawn(graph: Graph, lifecycle: Arc<super::Lifecycle>) -> Result<Self, SparqError> {
        let (tx, rx) = mpsc::unbounded_channel::<Job>();
        let actor_lifecycle = lifecycle.clone();
        let thread = std::thread::Builder::new()
            .name(ACTOR_THREAD_NAME.to_string())
            // As on the other threads that evaluate requests: nested requests use much stack.
            .stack_size(8 << 20)
            .spawn(move || actor_loop(graph, rx, &actor_lifecycle))
            .map_err(|e| {
                SparqError::Backend(format!(
                    "fatal: embedded graph actor thread spawn failed: {}",
                    e
                ))
            })?;
        Ok(Self {
            tx,
            thread: Some(thread),
            lifecycle,
        })
    }

    /// The error for a caller the actor can no longer answer. A panicking job drops its reply
    /// sender before the actor records its stop, so that caller records it too.
    fn stopped(&self) -> SparqError {
        self.lifecycle.stop();
        SparqError::Backend(ACTOR_STOPPED.into())
    }

    /// Send one engine closure to the actor and await its result off the reactor.
    ///
    /// Both failure modes — the send (actor gone) and the reply (actor died mid-job, dropping the
    /// reply sender during unwinding) — map to the SAME fail-closed [`SparqError::Backend`], so a
    /// caller can never mistake a dead actor for a successful op.
    async fn call<T, F>(&self, f: F) -> Result<T, SparqError>
    where
        F: FnOnce(&mut ActorGraph) -> Result<T, SparqError> + Send + 'static,
        T: Send + 'static,
    {
        self.call_inner(f, false).await
    }

    async fn call_barrier<T, F>(&self, f: F) -> Result<T, SparqError>
    where
        F: FnOnce(&mut ActorGraph) -> Result<T, SparqError> + Send + 'static,
        T: Send + 'static,
    {
        self.call_inner(f, true).await
    }

    async fn call_inner<T, F>(&self, f: F, barrier: bool) -> Result<T, SparqError>
    where
        F: FnOnce(&mut ActorGraph) -> Result<T, SparqError> + Send + 'static,
        T: Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let job = Job {
            run: Run::Call(Box::new(Call {
                operation: Some(f),
                result: None,
                sender: reply_tx,
            })),
            barrier,
        };
        self.tx.send(job).map_err(|_| self.stopped())?;
        reply_rx.await.map_err(|_| self.stopped())?
    }
}

impl Drop for GraphActor {
    fn drop(&mut self) {
        let _ = self.tx.send(Job {
            run: Run::closure(|graph| {
                graph.stopped = true;
                Box::new(|_| {})
            }),
            barrier: true,
        });
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A builder of owner-only storage directories: mode `0700` on Unix, the platform's default
/// elsewhere. A directory that already exists keeps the mode its operator gave it.
pub fn owner_only_dirs() -> std::fs::DirBuilder {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

/// Directories this save created, removed when empty unless the snapshot uses them.
#[derive(Default)]
struct SaveDirectories(Vec<std::path::PathBuf>);

impl SaveDirectories {
    fn create(&mut self, path: &Path) -> std::io::Result<()> {
        if path.is_dir() {
            return Ok(());
        }
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            self.create(parent)?;
        }
        match owner_only_dirs().create(path) {
            Ok(()) => self.0.push(path.to_path_buf()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }
}

impl Drop for SaveDirectories {
    fn drop(&mut self) {
        for path in self.0.iter().rev() {
            let _ = std::fs::remove_dir(path);
        }
    }
}

#[cfg(all(test, feature = "log-shipping"))]
thread_local! {
    static VERSION_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Read only names. Lazy slots, including unrelated resources, stay closed.
fn version_names(graph: &Graph) -> std::collections::BTreeSet<String> {
    #[cfg(all(test, feature = "log-shipping"))]
    VERSION_SCANS.with(|n| n.set(n.get() + 1));
    graph
        .named()
        .iter()
        .filter_map(|(name, _)| match name {
            oxrdf::Term::NamedNode(n) if n.as_str().starts_with(super::history::VERSIONS) => {
                Some(n.as_str().to_owned())
            }
            _ => None,
        })
        .collect()
}

/// The actor thread's body: run jobs one at a time until the channel closes.
///
/// A panicking job POISONS the actor — it is caught (so the panic never unwinds out of the thread
/// and is never silently swallowed either), then the loop breaks and closes the receiver. Queued
/// jobs are dropped, including sends already in flight, so all waiting and later callers receive
/// the fail-closed [`ACTOR_STOPPED`] error.
/// This deliberately reproduces the previous slice's `Mutex` poisoning: a panic mid-update may have
/// left the `Graph` half-mutated, so the fail-closed posture is to serve nothing further rather than
/// hand out reads of a torn index. An indeterminate commit stops the actor the same way.
/// The stop is recorded in `lifecycle` before any caller hears of it, so readiness fails with
/// them ([`GraphActor::stopped`] covers the caller of the panicking job). So is a graph frozen
/// by a failed directory swap: the actor goes on, but refuses every job ([`refuse_frozen`]).
fn actor_loop(graph: Graph, mut rx: mpsc::UnboundedReceiver<Job>, lifecycle: &super::Lifecycle) {
    let mut graph = ActorGraph {
        version_members: version_names(&graph),
        repeated: graph
            .named()
            .iter()
            .enumerate()
            .filter(|(i, (name, _))| graph.named_graph_index(name) != Some(*i))
            .map(|(_, (name, _))| name.clone())
            .collect(),
        graph,
        blob_references: Default::default(),
        stopped: false,
        stop_reason: None,
        #[cfg(test)]
        apply_failure: None,
        #[cfg(test)]
        read_plan_query: None,
    };
    if graph.is_frozen() {
        lifecycle.stop();
    }
    let mut pending = None;
    while let Some(first) = pending.take().or_else(|| rx.blocking_recv()) {
        let barrier = first.barrier;
        let mut jobs = Vec::new();
        if !barrier {
            while jobs.len() + 1 < MAX_GROUP_JOBS {
                match rx.try_recv() {
                    Ok(job) if job.barrier => {
                        pending = Some(job);
                        break;
                    }
                    Ok(job) => jobs.push(job),
                    Err(_) => break,
                }
            }
        }
        // A lone job uses the immediate journal writer: an implicit group of one.
        let grouped = !barrier && !jobs.is_empty() && !lifecycle.is_replica();
        let mut first_reply = None;
        let mut replies = Vec::new();
        // A panic discards every withheld result and stops the actor. Never commit
        // or serve the potentially partial in-memory state after unwinding.
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            if grouped {
                graph
                    .begin_group()
                    .map_err(|e| engine_err("begin_group", e))?;
            }
            for job in std::iter::once(first).chain(jobs) {
                let reply = job.run.execute(&mut graph);
                if first_reply.is_none() {
                    first_reply = Some(reply);
                } else {
                    replies.push(reply);
                }
                if graph.stopped && !barrier {
                    return Err(SparqError::Backend(
                        graph
                            .stop_reason
                            .take()
                            .unwrap_or_else(|| ACTOR_STOPPED.into()),
                    ));
                }
            }
            if grouped {
                graph
                    .commit_group()
                    .map_err(|e| engine_err("commit_group", e))?;
            }
            Ok::<_, SparqError>(())
        }));
        let error = match result {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(_) => Some(ACTOR_STOPPED.to_owned()),
        };
        if error.is_some() {
            graph.poison_txn();
        }
        if error.is_some() || graph.stopped || graph.is_frozen() {
            lifecycle.stop();
        }
        for reply in first_reply.into_iter().chain(replies) {
            reply.send(error.as_ref().map(|e| SparqError::Backend(e.clone())));
        }
        if error.is_some() || graph.stopped {
            break;
        }
    }
    rx.close();
    // Receive until all sends admitted before close have finished pushing. Dropping the
    // receiver alone can miss an in-flight send and leave its reply sender alive forever.
    while let Some(job) = rx.blocking_recv() {
        drop(job);
    }
}

/// A live [`SparqClient`] backed by an IN-PROCESS SPARQ [`Graph`] + the `sparq-engine` query/update
/// entry points. Cheap to clone (the inner `Arc` is shared); construct once and share.
#[derive(Clone)]
pub struct EmbeddedSparqClient {
    /// The dedicated OS thread owning the authoritative RDF index (the default graph + one named
    /// graph per resource IRI). Shared by `Arc` across clones — a clone is the same logical backend,
    /// talking to the same actor, so there is exactly ONE `Graph` and ONE serialisation point per
    /// construction.
    actor: Arc<GraphActor>,
    #[cfg(feature = "log-shipping")]
    feed: Option<sparq_core::shipping::ShipReader>,
    lifecycle: Arc<super::Lifecycle>,
    /// The count of ENGINE ROUND-TRIPS this client has dispatched — one increment per
    /// [`Self::dispatch`], i.e. one per engine job sent to the actor. This is the embedded analogue
    /// of the HTTP client's network round-trips and the deterministic observability the beyond-50k
    /// round-trip work targets: each [`SparqClient`] method costs EXACTLY one dispatch (one job, so a
    /// check-then-act op like `create_child`/`delete_meta_if_empty` — many engine ops inside ONE
    /// indivisible job — is still ONE round-trip). Shared by `Arc` across clones (a clone is the same
    /// logical backend). Exposed via [`Self::engine_round_trips`] for benchmarks/tests; not on the hot
    /// path beyond one relaxed atomic increment.
    round_trips: Arc<AtomicU64>,
}

impl EmbeddedSparqClient {
    /// Build a client over a FRESH, empty in-memory [`Graph`].
    ///
    /// The empty graph is an empty N-Triples parse — the cheapest way to mint a zero-triple `Graph`
    /// without depending on a private constructor. A parse of the empty string cannot fail, but we
    /// surface a [`SparqError::Backend`] rather than panicking if the engine ever changes that.
    pub fn in_memory() -> Result<Self, SparqError> {
        let graph = Graph::load_str("", "ntriples")
            .map_err(|e| SparqError::Backend(format!("fatal: empty graph init failed: {e}")))?;
        Self::over(graph)
    }

    /// Build a client over a DIRECTORY-BACKED [`Graph`] loaded from `dir` (a previously-`save`d
    /// snapshot). The on-disk path the persistence option selects.
    ///
    /// Attempts the open once. A live holder is refused immediately; a dropped graph explicitly
    /// releases its locks even when a child still holds inherited descriptors.
    pub fn open(dir: &Path) -> Result<Self, SparqError> {
        let graph = Graph::open(dir).map_err(|e| {
            SparqError::Backend(format!("fatal: graph open({}) failed: {e}", dir.display()))
        })?;
        Self::over(graph)
    }

    /// Open a directory-backed graph, atomically seeding an empty graph when absent.
    ///
    /// The core owns locking, interrupted-swap recovery and snapshot publication. The lock lives
    /// until the last client clone drops and joins the actor. An already-held directory returns
    /// [`std::io::ErrorKind::WouldBlock`], preserving the error kind for boot-time retry policies.
    pub fn open_or_create(dir: &Path) -> std::io::Result<Self> {
        let graph = Graph::open_or_create(dir, &Graph::new())?;
        Self::over(graph).map_err(std::io::Error::other)
    }

    /// Compact the backing directory on the graph actor, after previously queued writes.
    ///
    /// Returns a backend error on compaction failure or a stopped actor. The core retains the
    /// transaction journal on a refused compaction; dropping this client never removes that data.
    /// This maintenance job does not increment [`Self::engine_round_trips`].
    /// Compaction on a replica preserves both its role and the applied position.
    pub async fn compact(&self) -> Result<(), SparqError> {
        self.actor
            .call_barrier(|graph| {
                refuse_frozen(graph)?;
                graph.compact().map_err(|e| engine_err("compact", e))
            })
            .await
    }

    /// Fold the log of one named graph into its base on the graph actor, after previously queued
    /// writes ([`Graph::compact_named_slot`]). `slot` is the number of the graph's directory,
    /// `named/<slot>` in the backing directory.
    ///
    /// The other graphs are left alone, so requests wait only as long as this graph takes.
    /// Returns whether the graph was folded: `false` when no graph has this slot, or its log is
    /// empty. This maintenance job does not increment [`Self::engine_round_trips`].
    /// A fold on a replica preserves both its role and the applied position.
    ///
    /// # Errors
    ///
    /// Returns a backend error when the fold fails or the actor has stopped. Unless the store is
    /// then frozen ([`super::Lifecycle::has_stopped`]) it goes on as before, and the fold can be
    /// tried again.
    pub async fn compact_graph(&self, slot: u32) -> Result<bool, SparqError> {
        self.actor
            .call_barrier(move |graph| {
                refuse_frozen(graph)?;
                graph
                    .compact_named_slot(slot)
                    .map_err(|e| engine_err("compact_graph", e))
            })
            .await
    }

    /// Give an existing graph to a new actor. For example, use a fork of a
    /// snapshot to check its wrapped keys before restoring it. Use
    /// [Self::open_data_dir] for a live native store so retained pins are loaded.
    pub fn over(graph: Graph) -> Result<Self, SparqError> {
        Self::with_lifecycle(graph, super::Lifecycle::default())
    }

    fn with_lifecycle(graph: Graph, lifecycle: super::Lifecycle) -> Result<Self, SparqError> {
        #[cfg(feature = "log-shipping")]
        let lifecycle = super::Lifecycle {
            role: super::replica::Role::of(&graph),
            ..lifecycle
        };
        let lifecycle = Arc::new(lifecycle);
        Ok(Self {
            #[cfg(feature = "log-shipping")]
            feed: graph.ship_reader(),
            actor: Arc::new(GraphActor::spawn(graph, lifecycle.clone())?),
            lifecycle,
            round_trips: Arc::new(AtomicU64::new(0)),
        })
    }

    /// The number of engine round-trips (`Self::dispatch` calls) this client — and every clone
    /// sharing its `Arc` — has issued. The deterministic round-trip metric the beyond-50k benchmarks
    /// pin: each [`SparqClient`] read/write method is exactly ONE round-trip, so a combined
    /// [`SparqClient::read_plan`] (one dispatch) vs the trait-default fan-out (`1 + N` `get_meta`
    /// dispatches) is directly observable here.
    pub fn engine_round_trips(&self) -> u64 {
        self.round_trips.load(Ordering::Relaxed)
    }

    /// Dispatch a BLOCKING engine closure to the actor thread, counting it as ONE engine round-trip.
    ///
    /// The single choke point every [`SparqClient`] engine call routes through: it increments the
    /// [`Self::round_trips`] counter (one relaxed atomic add) BEFORE handing the closure to
    /// [`GraphActor::call`], so the round-trip count is the number of engine jobs — the embedded
    /// analogue of the HTTP client's request count. A query that fails to BUILD (a rejected untrusted
    /// IRI) returns before ever reaching here, so a fail-closed rejection is correctly NOT counted as
    /// a round-trip.
    /// The children `q` selects, or `None` once their IRIs pass `max_bytes`.
    async fn children(
        &self,
        q: String,
        max_bytes: usize,
    ) -> Result<Option<Vec<String>>, SparqError> {
        self.dispatch(move |graph| graph_children(graph, &q, max_bytes))
            .await
    }

    async fn dispatch<T, F>(&self, f: F) -> Result<T, SparqError>
    where
        F: FnOnce(&mut ActorGraph) -> Result<T, SparqError> + Send + 'static,
        T: Send + 'static,
    {
        self.round_trips.fetch_add(1, Ordering::Relaxed);
        self.actor
            .call(move |graph| {
                refuse_frozen(graph)?;
                f(graph)
            })
            .await
    }

    /// Save a snapshot elsewhere, or compact the graph in its backing directory.
    ///
    /// Runs on the actor thread, so the snapshot cannot interleave with a write. It is not counted
    /// as an engine round-trip (it is an operator/persistence action, not a data-path query), keeping
    /// [`Self::engine_round_trips`] the same metric the counter tests pin.
    ///
    /// Into the directory the graph is open from (by file identity, whatever the spelling) the
    /// snapshot is a compaction: that directory already holds the graph's state, and a plain
    /// save there is refused (it would truncate files the graph still maps). Compaction reopens
    /// the graph over the new base, so later writes keep their journals and survive a reopen.
    ///
    /// # Errors
    ///
    /// Returns a backend error if the graph is frozen, path resolution or snapshot/compaction
    /// I/O fails, compaction is unavailable (including a missing outside lock or poisoned
    /// transaction journal), or the actor has stopped.
    pub async fn save(&self, dir: &Path) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        let dir = dir.to_path_buf();
        self.actor
            .call_barrier(move |graph| {
                refuse_frozen(graph)?;
                // Resolve through any newly created components, retaining only directories
                // used by a successful snapshot to a separate destination.
                let mut created = SaveDirectories::default();
                created.create(&dir).map_err(|e| {
                    SparqError::Backend(format!("fatal: save directory creation failed: {e}"))
                })?;
                let dir = dir.canonicalize().map_err(|e| {
                    SparqError::Backend(format!("fatal: save directory resolution failed: {e}"))
                })?;
                let saved = if graph.is_backed_by(&dir) {
                    drop(created);
                    graph.compact()
                } else {
                    let saved = graph.save(&dir).map_err(|e| e.to_string());
                    if saved.is_ok() {
                        created.0.clear();
                    }
                    saved
                };
                saved.map_err(|e| {
                    SparqError::Backend(format!("fatal: graph save({}) failed: {e}", dir.display()))
                })
            })
            .await
    }
}

/// Every key a record in `graph` names as its bytes.
fn graph_blob_keys(graph: &Graph) -> Result<std::collections::HashSet<String>, SparqError> {
    let q = sparql::select_referenced_blob_keys();
    let result =
        sparq_engine::query(graph, &q).map_err(|e| engine_err("referenced_blob_keys", e))?;
    let bk_col = var_col(&result, "bk").ok_or_else(|| {
        SparqError::Backend("fatal: referenced-blob-keys result missing ?bk column".into())
    })?;
    let mut keys = std::collections::HashSet::with_capacity(result.rows.len());
    for row in &result.rows {
        // A missing `bk` binding is a malformed result — FATAL, never silently dropped: a
        // shortened referenced set would make the reconciler treat a still-referenced blob as
        // an orphan and DELETE live bytes. Fail-closed (the reconciler aborts the sweep).
        let bk = term_value(row.get(bk_col).and_then(|c| c.as_ref())).ok_or_else(|| {
            SparqError::Backend("fatal: referenced-blob-keys row missing the 'bk' binding".into())
        })?;
        keys.insert(bk);
    }
    Ok(keys)
}

/// Whether a record still names the bytes under `key`, asked in the actor job that publishes a
/// hold on them: a snapshot between that job and the holder's own check then never names bytes
/// already reclaimed. `dir` selects the hold directory, whose etag is the held resource. That
/// resource answers in one lookup, and only once it moved on are all records asked.
fn hold_names_live_bytes(graph: &mut ActorGraph, dir: &str, key: &str) -> Result<bool, SparqError> {
    let held = graph_meta(graph, dir)?.etag;
    match graph_meta(graph, &sparql::select_meta(&held)?) {
        Ok(now) if now.blob_key == key => return Ok(true),
        Ok(_) | Err(SparqError::NotFound) => {}
        Err(e) => return Err(e),
    }
    graph.blob_referenced(key)
}

/// Every key whose bytes are being reclaimed.
fn graph_reclaiming(graph: &Graph) -> Result<Vec<String>, SparqError> {
    let result = sparq_engine::query(graph, &sparql::select_reclaiming())
        .map_err(|e| engine_err("reclaiming", e))?;
    let col = var_col(&result, "k")
        .ok_or_else(|| SparqError::Backend("fatal: reclaiming result missing ?k column".into()))?;
    Ok(result
        .rows
        .iter()
        .filter_map(|row| term_value(row.get(col).and_then(|c| c.as_ref())))
        .collect())
}

/// The children `query` selects, or `None` once their IRIs pass `max_bytes`.
fn graph_children(
    graph: &Graph,
    query: &str,
    max_bytes: usize,
) -> Result<Option<Vec<String>>, SparqError> {
    let result = sparq_engine::query(graph, query).map_err(|e| engine_err("list_children", e))?;
    let child_col = var_col(&result, "child").ok_or_else(|| {
        SparqError::Backend("fatal: select-children result missing ?child column".into())
    })?;
    let mut children = Vec::with_capacity(result.rows.len());
    let mut bytes = 0usize;
    for row in &result.rows {
        // A `SELECT ?child` row MUST carry a bound `child`. A missing/unbound value is a
        // malformed result, NOT an empty list — surface it as a fatal error (the same
        // fail-closed posture as the HTTP impl), because `list_children` feeds the
        // empty-container DELETE check (a silently-shortened list could wrongly allow a
        // non-empty container's delete).
        let child = term_value(row.get(child_col).and_then(|c| c.as_ref())).ok_or_else(|| {
            SparqError::Backend("fatal: select-children row missing the 'child' binding".into())
        })?;
        bytes = bytes.saturating_add(child.len());
        if bytes > max_bytes {
            return Ok(None);
        }
        children.push(child);
    }
    Ok(Some(children))
}

/// A graph a failed directory swap froze ([`Graph::is_frozen`]) is reported as failed, never
/// served: what it still reads may be empty or older than its directory. The store has to be
/// re-opened.
fn refuse_frozen(graph: &Graph) -> Result<(), SparqError> {
    if !graph.is_frozen() {
        return Ok(());
    }
    let why = graph.check_writable().err().unwrap_or_default();
    Err(SparqError::Backend(format!(
        "fatal: the embedded graph is frozen and must be re-opened from its directory: {why}"
    )))
}

/// Map an engine error string (the `Result<_, String>` the `sparq-engine` entry points return) into
/// the opaque trait [`SparqError::Backend`]. The engine error is a query/update execution failure on
/// a TRUSTED, builder-constructed query — never untrusted input — so it is a fatal backend condition.
fn engine_err(context: &str, e: String) -> SparqError {
    SparqError::Backend(format!("fatal: embedded engine {context}: {e}"))
}

/// [`Graph::fork_scoped`], failing the operation when one of the graphs cannot be opened from
/// its directory: a panic would stop the actor for every other resource too.
fn fork_scoped(graph: &ActorGraph, names: &[oxrdf::Term], op: &str) -> Result<Graph, SparqError> {
    let failure = |e: std::io::Error| engine_err(op, e.to_string());
    for name in names {
        if graph.repeated.contains(name) {
            for (_, slot) in graph.named().iter().filter(|(other, _)| other == name) {
                slot.try_graph().map_err(failure)?;
            }
        } else {
            graph.try_named_graph(name).map_err(failure)?;
        }
    }
    Ok(graph.fork_scoped(names))
}

#[cfg(test)]
thread_local! {
    static NAMED_GRAPH_FORKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Commits applied to a directory-backed index.
    static COMMITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Evaluate a whole request on a fork of the graphs it names, then apply its captured effects
/// to the graph itself (through the journal when directory-backed), so a failed request changes
/// nothing. Never publish the fork: it carries neither WAL nor transaction journal.
fn commit(graph: &mut ActorGraph, sparql: &str, op: &str) -> Result<(), SparqError> {
    commit_in(graph, sparql, op, None)
}

/// [`commit`], evaluating a request that needs a full fork on a fork of `scope` instead: the
/// named graphs the caller has shown are the only ones that can change its outcome.
fn commit_in(
    graph: &mut ActorGraph,
    sparql: &str,
    op: &str,
    scope: Option<Vec<oxrdf::Term>>,
) -> Result<(), SparqError> {
    if graph.stopped {
        return Err(SparqError::Backend(ACTOR_STOPPED.into()));
    }
    let budget = sparq_engine::QueryBudget::unlimited();
    let update = sparq_engine::parse_update_rec2013(sparql).map_err(|e| engine_err(op, e))?;
    let effects = match sparq_engine::where_update_effects(&graph.graph, &update, None, &budget)
        .map_err(|e| engine_err(op, e))?
    {
        Some(effects) => effects,
        None => {
            let mut working = match sparq_engine::update_graph_scope(&update).or(scope) {
                Some(names) => fork_scoped(graph, &names, op)?,
                None => graph
                    .graph
                    .try_fork()
                    .map_err(|e| engine_err(op, e.to_string()))?,
            };
            #[cfg(test)]
            NAMED_GRAPH_FORKS.with(|count| count.set(count.get() + working.named().len()));
            sparq_engine::update_in_place_algebra_capturing(
                &mut working,
                &update,
                None,
                None,
                &budget,
            )
            .map_err(|e| engine_err(op, e))?
        }
    };
    let changed = graph.blob_references.before(&graph.graph, &effects);
    #[cfg(test)]
    COMMITS.with(|count| count.set(count.get() + 1));
    #[cfg(test)]
    let result = match graph.apply_failure.take() {
        Some(error) => Err(error),
        None => sparq_engine::apply_effects_checked(&mut graph.graph, &effects),
    };
    #[cfg(not(test))]
    let result = sparq_engine::apply_effects_checked(&mut graph.graph, &effects);
    graph
        .blob_references
        .after(&graph.graph, changed.filter(|_| result.is_ok()));
    result.map_err(|error| {
        if error.applied {
            graph.stopped = true;
            let reason = format!(
                "indeterminate commit: {}; restart to recover",
                error.message
            );
            graph.stop_reason = Some(reason.clone());
            engine_err(op, reason)
        } else {
            engine_err(op, error.message)
        }
    })
}

#[path = "history_embedded.rs"]
mod history_ops;

#[cfg(test)]
#[path = "embedded_journal_tests.rs"]
mod journal_tests;

#[cfg(test)]
#[path = "embedded_read_plan_tests.rs"]
mod read_plan_tests;

/// Extract the lexical string of a SELECT cell ([`oxrdf::Term`]): a literal's value, or an IRI's
/// string. The data-path SELECTs bind either plain literals (the metadata fields) or IRIs (a
/// `?child`); both are returned as their value string, matching the HTTP impl's
/// SPARQL-results-JSON `value` field. A missing/unexpected term yields `None` (the caller maps that
/// to a malformed-result error or a fail-closed `NotFound`).
fn term_value(term: Option<&oxrdf::Term>) -> Option<String> {
    match term? {
        oxrdf::Term::Literal(l) => Some(l.value().to_string()),
        oxrdf::Term::NamedNode(n) => Some(n.as_str().to_string()),
        oxrdf::Term::BlankNode(b) => Some(b.as_str().to_string()),
        // RDF-1.2 quoted triples never appear in a metadata/containment binding; treat as absent.
        _ => None,
    }
}

/// Find the column index of a SELECT variable by name in the result header. The builders bind known
/// variable names (`ct`/`bk`/`etag`/`child`/`bk`), so a missing column is a malformed result.
fn var_col(result: &sparq_engine::QueryResult, name: &str) -> Option<usize> {
    result.vars.iter().position(|v| v.as_str() == name)
}

/// Run a `select_meta` query and decode its row.
fn graph_meta(graph: &Graph, query: &str) -> Result<ResourceMeta, SparqError> {
    let result = sparq_engine::query(graph, query).map_err(|e| engine_err("select_meta", e))?;
    meta_from_result(&result)
}

/// Decode a `select_meta` result into a [`ResourceMeta`]; no row ⇒ [`SparqError::NotFound`].
fn meta_from_result(result: &sparq_engine::QueryResult) -> Result<ResourceMeta, SparqError> {
    // No row ⇒ the resource is not indexed (fail-closed: never invent metadata).
    let row = result.rows.first().ok_or(SparqError::NotFound)?;
    let ct_col = var_col(result, "ct")
        .ok_or_else(|| SparqError::Backend("fatal: meta result missing ?ct column".into()))?;
    let bk_col = var_col(result, "bk")
        .ok_or_else(|| SparqError::Backend("fatal: meta result missing ?bk column".into()))?;
    let et_col = var_col(result, "etag")
        .ok_or_else(|| SparqError::Backend("fatal: meta result missing ?etag column".into()))?;
    let content_type = term_value(row.get(ct_col).and_then(|c| c.as_ref()))
        .ok_or_else(|| SparqError::Backend("fatal: meta row missing contentType".into()))?;
    let blob_key = term_value(row.get(bk_col).and_then(|c| c.as_ref()))
        .ok_or_else(|| SparqError::Backend("fatal: meta row missing blobKey".into()))?;
    let etag = term_value(row.get(et_col).and_then(|c| c.as_ref()))
        .ok_or_else(|| SparqError::Backend("fatal: meta row missing etag".into()))?;
    // `?mod` (`pss:modified`) is OPTIONAL — the column may be absent or unbound. Absent /
    // unbound / unparseable ⇒ `None` (fail OPEN — never a spurious 304).
    let last_modified = var_col(result, "mod")
        .and_then(|col| term_value(row.get(col).and_then(|c| c.as_ref())))
        .and_then(|s| timestamp::from_xsd_datetime(&s));
    Ok(ResourceMeta {
        content_type,
        blob_key,
        etag,
        last_modified,
        append_seq: var_col(result, "appendSeq")
            .and_then(|col| term_value(row.get(col).and_then(|c| c.as_ref())))
            .map(|s| s.parse())
            .transpose()
            .map_err(|_| SparqError::Backend("invalid append sequence".into()))?
            .unwrap_or(0),
    })
}

fn meta_update(member: &str, meta: &ResourceMeta) -> Result<String, SparqError> {
    sparql::update_put_meta_with_append_seq(
        member,
        &meta.content_type,
        &meta.blob_key,
        &meta.etag,
        meta.last_modified
            .and_then(timestamp::to_xsd_datetime)
            .as_deref(),
        meta.append_seq,
    )
    .map_err(Into::into)
}

impl EmbeddedSparqClient {
    async fn put_meta_unchecked(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError> {
        // The SAME `update_put_meta` builder — a single `;`-joined update (3 targeted deletes + one
        // insert). Capture the whole request before committing: the whole request commits
        // all-or-nothing, so a re-write never leaves a half-deleted record (the safe public default
        // for a direct library consumer, per the sparq-engine docs).
        let u = meta_update(iri, &meta)?;
        self.dispatch(move |graph| commit(graph, &u, "put_meta"))
            .await
    }

    // A maintenance replacement also checks the entire previous snapshot and
    // records its predecessor for in-flight appends, in the same actor job.
    async fn replace_meta_checked(
        &self,
        iri: &str,
        meta: ResourceMeta,
        expected: Option<&ResourceMeta>,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        let q = sparql::select_meta(iri)?;
        let mut update = meta_update(iri, &meta)?;
        if let Some(old) = expected {
            update.push_str("; ");
            update.push_str(&sparql::insert_fold_predecessor(iri, &old.blob_key)?);
        }
        let expected = expected.cloned();
        self.dispatch(move |graph| {
            let result =
                sparq_engine::query(graph, &q).map_err(|e| engine_err("select_meta", e))?;
            let previous = match meta_from_result(&result) {
                Ok(m) => Some(m),
                Err(SparqError::NotFound) => None,
                Err(e) => return Err(e),
            };
            if expected.is_some() && previous != expected {
                return Ok(None);
            }
            commit(graph, &update, "put_meta")?;
            Ok(previous)
        })
        .await
    }

    async fn commit_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
        return_previous: bool,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        super::limits::refuse_marker_operands(&[Some(container), Some(child)])?;
        // IN-PROCESS atomicity simplification: inside ONE actor job, verify the container exists, then
        // commit the child record + the containment edge atomically. No create-marker/follow-up-ASK
        // is needed (the HTTP path needs them only because an UPDATE over HTTP cannot report whether
        // its container-EXISTS guard matched). The builder's guarded `DELETE/INSERT … WHERE` is still
        // used VERBATIM, so the committed triples are identical to the HTTP path.
        let exists_q = sparql::ask_exists(container)?;
        // A hold may only be published on bytes a record still names (see `hold_names_live_bytes`).
        let hold = (super::is_hold_record(container) && !meta.blob_key.is_empty())
            .then(|| sparql::select_meta(container).map(|dir| (dir, meta.blob_key.clone())))
            .transpose()?;
        let previous_q = return_previous
            .then(|| sparql::select_meta(child))
            .transpose()?;
        let nonce = next_nonce();
        let create_u = sparql::update_create_child_meta(container, child, &meta, &nonce, None)?;
        self.dispatch(move |graph| {
            // Container must exist (else 404). Checked inside the same job as the insert, so no
            // concurrent delete can race between this check and the insert.
            if !sparq_engine::ask(graph, &exists_q)
                .map_err(|e| engine_err("create_child/exists", e))?
            {
                return Err(SparqError::NotFound);
            }
            if let Some((dir, key)) = hold {
                if !hold_names_live_bytes(graph, &dir, &key)? {
                    return Err(SparqError::NotFound);
                }
            }
            let previous = if let Some(q) = previous_q {
                let result = sparq_engine::query(graph, &q)
                    .map_err(|e| engine_err("create_child/previous", e))?;
                match meta_from_result(&result) {
                    Ok(meta) => Some(meta),
                    Err(SparqError::NotFound) => None,
                    Err(e) => return Err(e),
                }
            } else {
                None
            };
            commit(graph, &create_u, "create_child/insert")?;
            Ok(previous)
        })
        .await
    }
}

#[async_trait]
impl SparqClient for EmbeddedSparqClient {
    /// Snapshot of every record IRI and the blob key it names, including retained bodies.
    #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
    async fn blob_records(&self) -> Result<Vec<(String, String)>, SparqError> {
        self.dispatch(|graph| {
            let result = sparq_engine::query(graph, &sparql::select_blob_records())
                .map_err(|e| engine_err("blob_records", e))?;
            let value =
                |cell: Option<&Option<oxrdf::Term>>| term_value(cell.and_then(Option::as_ref));
            result
                .rows
                .iter()
                .map(|row| value(row.first()).zip(value(row.get(1))))
                .collect::<Option<_>>()
                .ok_or_else(|| SparqError::Backend("invalid blob record".into()))
        })
        .await
    }

    fn lifecycle(&self) -> Arc<super::Lifecycle> {
        self.lifecycle.clone()
    }

    /// The graph is this process's: held in its memory, or opened from a directory it holds
    /// locked for as long as the graph lives ([`Graph::open`]).
    fn exclusive(&self) -> Result<(), SparqError> {
        Ok(())
    }

    async fn begin_epoch(&self, _lease: &super::LifecycleGuard) -> Result<u64, SparqError> {
        self.lifecycle.require_writer()?;
        Ok(0)
    }

    async fn get_meta(&self, iri: &str) -> Result<ResourceMeta, SparqError> {
        // SAME query as the HTTP/in-mem paths — the injection-safe `select_meta` builder VERBATIM.
        let q = sparql::select_meta(iri)?;
        self.dispatch(move |graph| graph_meta(graph, &q)).await
    }

    async fn put_meta(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        self.put_meta_unchecked(iri, meta).await
    }

    async fn reset_marker(
        &self,
        iri: &str,
        value: i64,
        lease: &super::LifecycleGuard,
    ) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        if !lease.belongs_to(&self.lifecycle) {
            return Err(SparqError::Backend(
                "marker reset requires this backend's lifecycle lease".into(),
            ));
        }
        self.put_meta_unchecked(iri, super::sparq::marker_meta(&value.to_string()))
            .await
    }

    async fn replace_meta(
        &self,
        iri: &str,
        meta: ResourceMeta,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        self.replace_meta_checked(iri, meta, None).await
    }

    async fn replace_meta_retaining(
        &self,
        iri: &str,
        meta: ResourceMeta,
        member: &str,
        fields: super::history::VersionFields,
    ) -> Result<Vec<String>, SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(iri), Some(member)])?;
        let (iri, member) = (iri.to_string(), member.to_string());
        self.dispatch(move |g| history_ops::replace(g, &iri, meta, &member, fields))
            .await
    }
    async fn move_to_trash(
        &self,
        iri: &str,
        parent: Option<&str>,
        member: &str,
        fields: super::history::TrashFields,
    ) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        let rules = fields.rules.as_deref();
        super::limits::refuse_marker_operands(&[Some(iri), parent, Some(member), rules])?;
        let (iri, parent, member) = (
            iri.to_string(),
            parent.map(str::to_string),
            member.to_string(),
        );
        self.dispatch(move |g| {
            history_ops::move_to_trash(g, &iri, parent.as_deref(), &member, fields)
        })
        .await
    }
    async fn change_subtree(
        &self,
        tree: &super::history::Subtree,
        op: super::history::SubtreeOp,
    ) -> Result<Vec<String>, SparqError> {
        self.lifecycle.require_writer()?;
        let tree = tree.clone();
        self.dispatch(move |g| history_ops::change_subtree(g, &tree, op))
            .await
    }
    async fn restore_from_trash(
        &self,
        member: &str,
        target: &str,
        parent: &str,
    ) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(member), Some(target), Some(parent)])?;
        let (member, target, parent) = (member.to_string(), target.to_string(), parent.to_string());
        self.dispatch(move |g| history_ops::restore(g, &member, &target, &parent))
            .await
    }
    async fn versions(
        &self,
        original: Option<&str>,
    ) -> Result<Vec<super::history::VersionEntry>, SparqError> {
        let original = original.map(str::to_string);
        self.dispatch(move |g| history_ops::versions(g, original.as_deref()))
            .await
    }
    async fn trash_entries(&self) -> Result<Vec<super::history::TrashEntry>, SparqError> {
        self.dispatch(move |g| history_ops::trash(g)).await
    }

    async fn version_entry(
        &self,
        member: &str,
    ) -> Result<Option<super::history::VersionEntry>, SparqError> {
        let member = member.to_string();
        self.dispatch(move |g| history_ops::version_entry(g, &member))
            .await
    }
    async fn trash_entry(
        &self,
        member: &str,
    ) -> Result<Option<super::history::TrashEntry>, SparqError> {
        let member = member.to_string();
        self.dispatch(move |g| history_ops::trash_entry(g, &member))
            .await
    }
    async fn expired_history(
        &self,
        versions_before: std::time::SystemTime,
        trash_before: std::time::SystemTime,
        limit: usize,
    ) -> Result<Vec<super::history::ExpiredEntry>, SparqError> {
        self.dispatch(move |g| history_ops::expired(g, versions_before, trash_before, limit))
            .await
    }
    fn raises_markers(&self) -> bool {
        true
    }

    async fn fold_appends(
        &self,
        iri: &str,
        expected: &ResourceMeta,
        blob_key: &str,
    ) -> Result<bool, SparqError> {
        let meta = ResourceMeta {
            blob_key: blob_key.to_owned(),
            append_seq: 0,
            ..expected.clone()
        };
        Ok(self
            .replace_meta_checked(iri, meta, Some(expected))
            .await?
            .is_some())
    }

    async fn fold_successor(
        &self,
        iri: &str,
        previous_key: &str,
    ) -> Result<Option<String>, SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        let query = sparql::select_fold_successor(iri, previous_key)?;
        self.dispatch(move |graph| {
            let result =
                sparq_engine::query(graph, &query).map_err(|e| engine_err("fold/successor", e))?;
            match result.rows.as_slice() {
                [] => Ok(None),
                [row] => term_value(row.first().and_then(Option::as_ref))
                    .map(Some)
                    .ok_or_else(|| SparqError::Backend("missing fold successor key".into())),
                _ => Err(SparqError::Backend("multiple fold successors".into())),
            }
        })
        .await
    }

    async fn publish_append(&self, iri: &str, key: &str, blob_key: &str) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        let q = sparql::select_meta(iri)?;
        let dir = super::append_dir(key);
        let directory_q = sparql::select_meta(&dir)?;
        let iri = iri.to_string();
        let key = key.to_string();
        let blob_key = blob_key.to_string();
        self.dispatch(move |graph| {
            let result =
                sparq_engine::query(graph, &q).map_err(|e| engine_err("append/read", e))?;
            let mut meta = meta_from_result(&result)?;
            if meta.blob_key != key {
                return Err(SparqError::NotFound);
            }
            let directory = sparq_engine::query(graph, &directory_q)
                .map_err(|e| engine_err("append/directory", e))?;
            match meta_from_result(&directory) {
                Ok(directory) => meta.append_seq = meta.append_seq.max(directory.append_seq),
                Err(SparqError::NotFound) => {}
                Err(e) => return Err(e),
            }
            super::sparq::advance_append(&mut meta)?;
            let nonce = meta.etag.trim_matches('"').to_owned();
            let modified = meta
                .last_modified
                .and_then(timestamp::to_xsd_datetime)
                .ok_or_else(|| SparqError::Backend("invalid append timestamp".into()))?;
            let u = sparql::update_publish_append(&iri, &key, &blob_key, &nonce, &modified, None)?;
            let receipt = format!("urn:x-sparq-lws:append-results/{nonce}");
            let cleanup = sparql::update_delete_resource(&receipt)?;
            // The insert's own graph is the one it names by variable, and it only adds to that.
            let scope = [&iri, &dir, &receipt]
                .map(|name| oxrdf::NamedNode::new_unchecked(name).into())
                .into();
            let update = format!("{u}; {cleanup}");
            commit_in(graph, &update, "publish_append", Some(scope))
        })
        .await
    }

    async fn raise_marker(&self, iri: &str, value: i64) -> Result<i64, SparqError> {
        self.lifecycle.require_writer()?;
        // Read and written in ONE actor job, so no other index operation lands in between.
        let q = sparql::select_meta(iri)?;
        let iri = iri.to_string();
        self.dispatch(move |graph| {
            let result =
                sparq_engine::query(graph, &q).map_err(|e| engine_err("select_meta", e))?;
            let stored = match meta_from_result(&result) {
                Ok(m) => super::sparq::marker_time(&m),
                Err(SparqError::NotFound) => None,
                Err(e) => return Err(e),
            };
            let raised = stored.map_or(value, |t| t.max(value));
            if stored != Some(raised) {
                let meta = super::sparq::marker_meta(&raised.to_string());
                let u = sparql::update_put_meta_with_append_seq(
                    &iri,
                    &meta.content_type,
                    &meta.blob_key,
                    &meta.etag,
                    None,
                    meta.append_seq,
                )?;
                commit(graph, &u, "raise_marker")?;
            }
            Ok(raised)
        })
        .await
    }

    async fn exists(&self, iri: &str) -> Result<bool, SparqError> {
        let q = sparql::ask_exists(iri)?;
        self.dispatch(move |graph| {
            sparq_engine::ask(graph, &q).map_err(|e| engine_err("ask_exists", e))
        })
        .await
    }

    async fn begin_reclaim_with_appends(&self, blob_key: &str) -> Result<(bool, bool), SparqError> {
        self.lifecycle.require_writer()?;
        let key = blob_key.to_owned();
        // The job has just found no reference, and nothing commits in between.
        let update = sparql::update_mark_reclaiming(blob_key);
        let appends = sparql::ask_exists(&super::append_dir(blob_key))?;
        self.dispatch(move |graph| {
            if graph.blob_referenced(&key)? {
                return Ok((false, false));
            }
            commit(graph, &update, "begin_reclaim")?;
            let has_appends =
                sparq_engine::ask(graph, &appends).map_err(|e| engine_err("reclaim/appends", e))?;
            Ok((true, has_appends))
        })
        .await
    }

    async fn begin_reclaim(&self, blob_key: &str) -> Result<bool, SparqError> {
        self.lifecycle.require_writer()?;
        // Asked and named in ONE actor job: nothing commits in between.
        let key = blob_key.to_owned();
        let u = sparql::update_mark_reclaiming(blob_key);
        self.dispatch(move |graph| {
            if graph.blob_referenced(&key)? {
                return Ok(false);
            }
            commit(graph, &u, "begin_reclaim")?;
            Ok(true)
        })
        .await
    }

    async fn end_reclaim(&self, blob_key: &str) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        let u = sparql::update_end_reclaim(blob_key);
        self.dispatch(move |graph| commit(graph, &u, "end_reclaim"))
            .await
    }

    async fn reclaiming(&self) -> Result<Vec<String>, SparqError> {
        self.dispatch(|graph| graph_reclaiming(graph)).await
    }

    async fn delete_meta(&self, iri: &str) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        // DROP SILENT the resource's whole named graph (idempotent on an absent graph) — the SAME
        // `update_delete_resource` builder. Atomic single-op.
        let u = sparql::update_delete_resource(iri)?;
        let iri = iri.to_owned();
        self.dispatch(move |graph| {
            commit(graph, &u, "delete_meta")?;
            graph.refresh_version_member(&iri);
            Ok(())
        })
        .await
    }

    async fn delete_resource(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<Option<String>, SparqError> {
        self.lifecycle.require_writer()?;
        self.delete_resource_retiring(iri, parent)
            .await
            .map(|r| r.live_key)
    }

    async fn delete_resource_retiring(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<super::history::RetiredResource, SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(iri), parent])?;
        let q = sparql::select_meta(iri)?;
        let mut u = sparql::update_delete_resource_with_parent(iri, parent)?;
        let iri = iri.to_string();
        self.dispatch(move |graph| {
            let versions = history_ops::versions(graph, Some(&iri))?;
            for v in &versions {
                u.push_str("; ");
                u.push_str(&sparql::update_delete_resource(&v.member)?);
            }

            let result = sparq_engine::query(graph, &q)
                .map_err(|e| engine_err("delete_resource/read", e))?;
            let key = match meta_from_result(&result) {
                Ok(meta) => Some(meta.blob_key),
                Err(SparqError::NotFound) => None,
                Err(e) => return Err(e),
            };
            commit(graph, &u, "delete_resource")?;
            graph.refresh_version_member(&iri);
            Ok(super::history::RetiredResource {
                live_key: key,
                version_keys: history_ops::retire(graph, versions),
            })
        })
        .await
    }

    async fn delete_with_rules(
        &self,
        iri: &str,
        parent: Option<&str>,
        rules: &str,
    ) -> Result<(DeleteOutcome, Vec<String>), SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(iri), parent, Some(rules)])?;
        let (iri, parent, rules) = (
            iri.to_string(),
            parent.map(str::to_string),
            rules.to_string(),
        );
        self.dispatch(move |g| history_ops::delete_with_rules(g, &iri, parent.as_deref(), &rules))
            .await
    }

    async fn delete_meta_if_empty(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<DeleteOutcome, SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(iri), parent])?;
        // IN-PROCESS atomicity simplification (the documented difference from the HTTP impl): the
        // whole op is ONE indivisible actor job, so the existence + empty checks and the delete decide
        // their outcome DIRECTLY with no interleaving — NO marker/follow-up-ASK dance is needed. The
        // HTTP path needs the markers because a SPARQL UPDATE over HTTP cannot return rows AND a
        // concurrent op could mutate state between the update and a separate probe; here the actor
        // thread runs one job at a time and OWNS the graph, so check-then-act IS atomic.
        let exists_q = sparql::ask_exists(iri)?;
        let children_q = sparql::select_children(iri)?;
        // Build the conditional-delete update with a nonce the builder requires, even though we do not
        // consult the marker afterwards — the marker INSERT is harmless (it lands in the scratch
        // graph; pruned by the reconciler) and keeps the SAME query string as the HTTP path. The
        // builder's WHERE guard (exists AND empty) still protects the delete; our pre-checks under the
        // lock decide the returned `DeleteOutcome` directly.
        let nonce = next_nonce();
        let delete_u = sparql::update_delete_container_if_empty(iri, parent, &nonce)?;
        self.dispatch(move |graph| {
            // 1. Exists? (absent ⇒ NotFound, nothing deleted.)
            if !sparq_engine::ask(graph, &exists_q)
                .map_err(|e| engine_err("delete_if_empty/exists", e))?
            {
                return Ok(DeleteOutcome::NotFound);
            }
            // 2. Empty? (any `ldp:contains` member ⇒ NotEmpty, nothing deleted.)
            let children = sparq_engine::query(graph, &children_q)
                .map_err(|e| engine_err("delete_if_empty/children", e))?;
            if !children.rows.is_empty() {
                return Ok(DeleteOutcome::NotEmpty);
            }
            // 3. Exists + empty ⇒ run the guarded atomic delete (container graph + parent edge +
            //    marker). The builder's own WHERE guard re-confirms exists+empty against the same
            //    graph (belt-and-braces; it can only AGREE with our check, since nothing else can run
            //    between the two inside one actor job), then deletes atomically.
            commit(graph, &delete_u, "delete_if_empty/delete")?;
            Ok(DeleteOutcome::Deleted)
        })
        .await
    }

    async fn create_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        self.commit_child(container, child, meta, false)
            .await
            .map(|_| ())
    }

    async fn replace_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        self.lifecycle.require_writer()?;
        self.commit_child(container, child, meta, true).await
    }

    async fn create_child_if_absent(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<bool, SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(container), Some(child)])?;
        let parent_q = sparql::ask_exists(container)?;
        let child_q = sparql::ask_exists(child)?;
        let update =
            sparql::update_create_child_meta(container, child, &meta, &next_nonce(), None)?;
        self.dispatch(move |graph| {
            if !sparq_engine::ask(graph, &parent_q)
                .map_err(|e| engine_err("create_child_if_absent/parent", e))?
            {
                return Err(SparqError::NotFound);
            }
            if sparq_engine::ask(graph, &child_q)
                .map_err(|e| engine_err("create_child_if_absent/child", e))?
            {
                return Ok(false);
            }
            commit(graph, &update, "create_child_if_absent")?;
            Ok(true)
        })
        .await
    }

    async fn remove_child(&self, container: &str, child: &str) -> Result<(), SparqError> {
        self.lifecycle.require_writer()?;
        super::limits::refuse_marker_operands(&[Some(container), Some(child)])?;
        let u = sparql::update_remove_child(container, child)?;
        self.dispatch(move |graph| commit(graph, &u, "remove_child"))
            .await
    }

    async fn list_children(&self, container: &str) -> Result<Vec<String>, SparqError> {
        let children = self.children(sparql::select_children(container)?, usize::MAX);
        Ok(children.await?.unwrap_or_default())
    }

    async fn list_children_within(
        &self,
        container: &str,
        max_bytes: usize,
    ) -> Result<Option<Vec<String>>, SparqError> {
        // Read from the container's own graph's index rather than through a query: the engine
        // evaluates `GRAPH` whole before a LIMIT applies. The index counts the members exactly
        // before any is read, so a listing with more than can fit is refused unread, and one
        // that fits is read whole (nothing is left out).
        let rows = super::sparq::max_rows(container, max_bytes);
        let name = oxrdf::NamedNode::new(container)
            .map_err(|e| SparqError::Backend(format!("container IRI: {e}")))?;
        self.dispatch(move |graph| {
            let container = graph
                .try_named_graph(&oxrdf::Term::NamedNode(name))
                .map_err(|e| engine_err("list_children", e.to_string()))?;
            let Some(g) = container else {
                return Ok(Some(Vec::new()));
            };
            let id = |iri: &str| {
                let id = g
                    .dict()
                    .lookup(&oxrdf::Term::NamedNode(oxrdf::NamedNode::new_unchecked(
                        iri,
                    )));
                (id != sparq_core::dict::NO_ID).then_some(id)
            };
            let (Some(s), Some(p)) = (id(&sparql::s_record()), id(sparql::LDP_CONTAINS)) else {
                return Ok(Some(Vec::new()));
            };
            let pattern = [Some(s), Some(p), None];
            if g.store().estimate(&pattern) > rows {
                return Ok(None);
            }
            let scan = g.store().scan(&pattern);
            let mut children = Vec::with_capacity(scan.rows.len());
            let mut bytes = 0usize;
            for row in scan.rows.iter() {
                let [_, _, o] = scan.to_spo(row);
                // A member is an IRI; anything else is a malformed index (see `children`).
                let oxrdf::Term::NamedNode(child) = g.dict().term(o) else {
                    return Err(SparqError::Backend(
                        "fatal: a containment member is not an IRI".into(),
                    ));
                };
                bytes = bytes.saturating_add(child.as_str().len());
                if bytes > max_bytes {
                    return Ok(None);
                }
                children.push(child.into_string());
            }
            Ok(Some(children))
        })
        .await
    }

    async fn referenced_blob_keys(&self) -> Result<std::collections::HashSet<String>, SparqError> {
        self.dispatch(|graph| graph_blob_keys(graph)).await
    }

    /// Read the target and ACL candidates in one indivisible actor job. Short walks
    /// use balanced constant GRAPH branches; longer walks use VALUES. Every IRI is
    /// validated before dispatch; any build, execution or row error fails the whole plan.
    /// All records come from the same graph state, with the caller's candidate order and
    /// duplicate roles retained when assembling the result.
    async fn read_plan(
        &self,
        target: &str,
        acl_candidates: &[String],
    ) -> Result<ReadPlan, SparqError> {
        let q = sparql::select_read_plan(target, acl_candidates)?;
        let target = target.to_string();
        let candidates: Vec<String> = acl_candidates.to_vec();
        self.dispatch(move |graph| {
            #[cfg(test)]
            {
                graph.read_plan_query = Some(q.clone());
            }
            let result =
                sparq_engine::query(graph, &q).map_err(|e| engine_err("select_read_plan", e))?;
            // Resolve the result columns once (a row missing a REQUIRED binding is a malformed
            // result — fatal, never silently dropped: dropping a present own-ACL row could wrongly
            // inherit an ancestor's grants, an authz-affecting change).
            let g_col = var_col(&result, "g").ok_or_else(|| {
                SparqError::Backend("fatal: read-plan result missing ?g column".into())
            })?;
            let ct_col = var_col(&result, "ct").ok_or_else(|| {
                SparqError::Backend("fatal: read-plan result missing ?ct column".into())
            })?;
            let bk_col = var_col(&result, "bk").ok_or_else(|| {
                SparqError::Backend("fatal: read-plan result missing ?bk column".into())
            })?;
            let et_col = var_col(&result, "etag").ok_or_else(|| {
                SparqError::Backend("fatal: read-plan result missing ?etag column".into())
            })?;
            let mod_col = var_col(&result, "mod"); // OPTIONAL — may be absent from the header.

            // Key each row by its graph IRI. First row per graph wins (the record is single-valued
            // per graph — `update_put_meta`/`update_create_child` keep it so — mirroring
            // `select_meta`'s `LIMIT 1` determinism and the HTTP client's `entry().or_insert`).
            let mut by_graph: std::collections::HashMap<String, ResourceMeta> =
                std::collections::HashMap::with_capacity(result.rows.len());
            for row in &result.rows {
                let graph_iri =
                    term_value(row.get(g_col).and_then(|c| c.as_ref())).ok_or_else(|| {
                        SparqError::Backend("fatal: read-plan row missing the ?g binding".into())
                    })?;
                let content_type = term_value(row.get(ct_col).and_then(|c| c.as_ref()))
                    .ok_or_else(|| {
                        SparqError::Backend("fatal: read-plan row missing contentType".into())
                    })?;
                let blob_key =
                    term_value(row.get(bk_col).and_then(|c| c.as_ref())).ok_or_else(|| {
                        SparqError::Backend("fatal: read-plan row missing blobKey".into())
                    })?;
                let etag =
                    term_value(row.get(et_col).and_then(|c| c.as_ref())).ok_or_else(|| {
                        SparqError::Backend("fatal: read-plan row missing etag".into())
                    })?;
                // `?mod` (`pss:modified`) is OPTIONAL — an absent column, an unbound cell, or an
                // unparseable value all ⇒ `None` (fail OPEN — never a spurious 304), exactly as
                // `get_meta` treats it.
                let last_modified = mod_col
                    .and_then(|col| term_value(row.get(col).and_then(|c| c.as_ref())))
                    .and_then(|s| timestamp::from_xsd_datetime(&s));
                by_graph.entry(graph_iri).or_insert(ResourceMeta {
                    content_type,
                    blob_key,
                    etag,
                    last_modified,
                    append_seq: var_col(&result, "appendSeq")
                        .and_then(|col| term_value(row.get(col).and_then(|c| c.as_ref())))
                        .map(|s| s.parse())
                        .transpose()
                        .map_err(|_| SparqError::Backend("invalid append sequence".into()))?
                        .unwrap_or(0),
                });
            }

            // Assemble the plan in the caller's roles: the RAW target's metadata, and one entry per
            // candidate in the caller's (nearest-first) order — `Some(etag)` iff indexed. Absence
            // here is authoritative (the row came from the engine, not a cache), so a missing entry
            // is a genuinely-absent ACL, keeping the "nearest present wins" WAC walk exact.
            Ok(ReadPlan {
                target: by_graph.get(&target).cloned(),
                acls: candidates
                    .iter()
                    .map(|c| (c.clone(), by_graph.get(c).map(|m| m.etag.clone())))
                    .collect(),
            })
        })
        .await
    }
}

/// A process-unique nonce for the marker triples the conditional-delete / create builders require.
/// IN-PROCESS we do not consult the marker (the held lock makes the outcome directly observable), so
/// only uniqueness matters — a monotonic counter combined with the boot-time nanos. Mirrors the HTTP
/// impl's `next_nonce` so the SAME builder is fed an equivalently-unique value.
fn next_nonce() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("op-{nanos:x}-{n:x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A runtime so the async `SparqClient` API can be driven from a sync unit test without the
    /// `#[tokio::test]` macro for every case. The multi-thread builder is used so the concurrency
    /// tests below can drive genuinely-parallel callers at the actor; the engine work itself never
    /// needs a runtime worker (or a blocking-pool thread) — it runs on the actor's own OS thread.
    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(f)
    }

    fn client() -> EmbeddedSparqClient {
        EmbeddedSparqClient::in_memory().expect("empty in-memory graph")
    }

    #[cfg(feature = "log-shipping")]
    #[test]
    fn only_the_replica_role_refuses_local_index_changes() {
        use crate::store::{replica::Role, Lifecycle};
        for (role, writable) in [
            (Role::Ordinary, true),
            (Role::Writer, true),
            (Role::Replica, false),
        ] {
            let lifecycle = Lifecycle {
                role,
                ..Lifecycle::default()
            };
            assert_eq!(lifecycle.require_writer().is_ok(), writable);
        }
    }

    #[test]
    fn plain_resource_store_requires_a_decoder_only_for_envelopes() {
        use crate::store::{CompositeStore, InMemoryBlobStore};
        let store = CompositeStore::new(client(), InMemoryBlobStore::new());
        for pool in ["", "$pool$"] {
            let key = |prefix: &str| format!("{pool}{prefix}-0123456789abcdef0123456789abcdef");
            assert!(store.check_decoder(&key("b1")).is_ok());
            assert!(store.check_decoder(&key("e1")).is_err());
        }
    }

    /// A graph a failed directory swap froze is reported as failed by every data-path call and
    /// by `save`, never served (what it still reads may be empty or older than its directory).
    #[test]
    fn a_frozen_graph_is_reported_not_served() {
        block_on(async {
            let c = client();
            c.put_meta("http://pod/alice/doc", meta("text/turtle", "b", "\"e\""))
                .await
                .unwrap();
            c.actor
                .call(|g| {
                    g.freeze_for_test("injected swap failure");
                    Ok(())
                })
                .await
                .unwrap();
            let read = c.get_meta("http://pod/alice/doc").await;
            let Err(SparqError::Backend(msg)) = read else {
                panic!("a frozen graph was served: {read:?}");
            };
            assert!(
                msg.contains("frozen") && msg.contains("injected swap failure"),
                "{msg}"
            );
            let dir = std::env::temp_dir().join(format!("sparq-lws-frozen-{}", std::process::id()));
            assert!(c.save(&dir).await.is_err(), "a frozen graph was saved");
            assert!(!dir.exists(), "a refused save wrote {}", dir.display());
        });
    }

    fn meta(ct: &str, bk: &str, etag: &str) -> ResourceMeta {
        ResourceMeta {
            content_type: ct.into(),
            blob_key: bk.into(),
            etag: etag.into(),
            last_modified: None,
            append_seq: 0,
        }
    }

    /// Identify the thread a closure is running on: its `ThreadId` (unique for a live thread) plus
    /// its name. Used to prove WHERE engine work executes.
    fn thread_ident() -> (std::thread::ThreadId, Option<String>) {
        let t = std::thread::current();
        (t.id(), t.name().map(|n| n.to_string()))
    }

    /// **The actor invariant this task exists for (sq-gg0qq.13).** Every engine op runs on ONE
    /// dedicated, named OS thread that OWNS the `Graph` — never on the calling reactor thread, and
    /// never on a rotating `spawn_blocking` pool thread (the retired first-slice behaviour, where
    /// consecutive calls land wherever the blocking pool puts them).
    #[test]
    fn every_engine_op_runs_on_the_one_dedicated_actor_thread() {
        block_on(async {
            let c = client();
            let caller = std::thread::current().id();

            let first = c.dispatch(|_g| Ok(thread_ident())).await.unwrap();
            // Interleave a REAL data-path op, so the identity claim covers actual engine work and
            // not just back-to-back probes.
            c.put_meta("http://pod/alice/doc", meta("text/turtle", "b", "\"e\""))
                .await
                .unwrap();
            let second = c.dispatch(|_g| Ok(thread_ident())).await.unwrap();
            // A CLONE is the same logical backend, so it must reach the SAME actor.
            let via_clone = c.clone().dispatch(|_g| Ok(thread_ident())).await.unwrap();

            assert_eq!(
                first.1.as_deref(),
                Some(ACTOR_THREAD_NAME),
                "engine work runs on the named actor thread, got {:?}",
                first.1
            );
            assert_eq!(
                first.0, second.0,
                "every op runs on the SAME owning thread — one graph, one serialisation point"
            );
            assert_eq!(first.0, via_clone.0, "a clone shares the actor thread");
            assert_ne!(
                first.0, caller,
                "the blocking engine never runs on the calling reactor thread"
            );

            // A SECOND client owns a SEPARATE graph, so it must get its own actor thread (the actor
            // is per-graph, not a process-wide singleton).
            let other = client();
            let other_ident = other.dispatch(|_g| Ok(thread_ident())).await.unwrap();
            assert_ne!(
                first.0, other_ident.0,
                "distinct clients own distinct graphs on distinct actor threads"
            );
        });
    }

    /// Genuinely-parallel callers are SERIALISED by the actor: every concurrent write lands exactly
    /// once (no lost update, no duplicate containment edge), and the round-trip metric still counts
    /// exactly one dispatch per `SparqClient` call.
    #[test]
    fn concurrent_callers_are_serialised_and_every_write_lands() {
        block_on(async {
            const N: usize = 16;
            let c = client();
            let container = "http://pod/alice/c/";
            c.put_meta(container, meta("text/turtle", "cbk", "\"ce\""))
                .await
                .unwrap();

            let mut tasks = Vec::with_capacity(N);
            for i in 0..N {
                let c = c.clone();
                tasks.push(tokio::spawn(async move {
                    let child = format!("http://pod/alice/c/n{}", i);
                    let bk = format!("bk{}", i);
                    c.create_child(container, &child, meta("text/turtle", &bk, "\"e\""))
                        .await
                }));
            }
            for t in tasks {
                t.await.expect("task joined").expect("create_child");
            }

            let mut children = c.list_children(container).await.unwrap();
            children.sort();
            let expected: Vec<String> = {
                let mut e: Vec<String> = (0..N)
                    .map(|i| format!("http://pod/alice/c/n{}", i))
                    .collect();
                e.sort();
                e
            };
            assert_eq!(
                children, expected,
                "every concurrent create landed exactly once, no duplicates"
            );
            assert_eq!(
                c.engine_round_trips(),
                (N + 2) as u64,
                "one dispatch per call: 1 put_meta + {} create_child + 1 list_children",
                N
            );
        });
    }

    /// Review finding: the index read a container's whole listing before charging it. A listing
    /// read within a budget is counted before it is read, and refused unread when it cannot fit.
    #[test]
    fn a_listing_read_within_a_budget_stops_at_it() {
        block_on(async {
            let c = client();
            let container = "http://pod/alice/c/";
            c.put_meta(container, meta("text/turtle", "cbk", "\"ce\""))
                .await
                .unwrap();
            for i in 0..10 {
                let child = format!("{container}n{i}");
                c.create_child(
                    container,
                    &child,
                    meta("text/turtle", &format!("bk{i}"), "\"e\""),
                )
                .await
                .unwrap();
            }
            let all: usize = c
                .list_children(container)
                .await
                .unwrap()
                .iter()
                .map(String::len)
                .sum();
            assert_eq!(
                c.list_children_within(container, all)
                    .await
                    .unwrap()
                    .map(|v| v.len()),
                Some(10)
            );
            assert_eq!(
                c.list_children_within(container, all - 1).await.unwrap(),
                None
            );
            assert_eq!(c.list_children_within(container, 0).await.unwrap(), None);
            let mut read = c
                .list_children_within(container, all)
                .await
                .unwrap()
                .unwrap();
            let mut listed = c.list_children(container).await.unwrap();
            read.sort();
            listed.sort();
            assert_eq!(read, listed);
            // Review finding: members shorter than their container (not below it) fit more of
            // them in the bytes than the rows asked for, and the rest was silently left out. A
            // listing with more members than can be below it is refused, never cut short.
            let other = "http://pod/alice/d/";
            c.put_meta(other, meta("text/turtle", "dbk", "\"de\""))
                .await
                .unwrap();
            for (i, child) in ["urn:a", "urn:b", "urn:c", "urn:d", "http://pod/alice/d/x"]
                .iter()
                .enumerate()
            {
                c.create_child(other, child, meta("text/plain", &format!("d{i}"), "\"e\""))
                    .await
                    .unwrap();
            }
            let budget = 3 * (other.len() + 1);
            assert_eq!(super::super::sparq::max_rows(other, budget), 3);
            assert_eq!(c.list_children_within(other, budget).await.unwrap(), None);
            let memory = super::super::sparq::InMemorySparqClient::new();
            memory
                .put_meta(other, meta("text/turtle", "dbk", "\"de\""))
                .await
                .unwrap();
            for (i, child) in ["urn:a", "urn:b", "urn:c", "urn:d", "http://pod/alice/d/x"]
                .iter()
                .enumerate()
            {
                memory
                    .create_child(other, child, meta("text/plain", &format!("d{i}"), "\"e\""))
                    .await
                    .unwrap();
            }
            assert_eq!(
                memory.list_children_within(other, budget).await.unwrap(),
                None
            );
        });
    }

    /// A panicking engine op POISONS the actor — the `Mutex`-poisoning parity the previous slice had.
    /// The panicking call itself fails closed, and so does every LATER call (a panic mid-update may
    /// have left the index torn, so serving nothing further is the fail-closed posture).
    ///
    /// NB the panic message the default hook prints while this test runs is EXPECTED output.
    #[test]
    fn a_panicking_engine_op_poisons_the_actor_and_later_calls_fail_closed() {
        block_on(async {
            let c = client();
            let iri = "http://pod/alice/doc";
            c.put_meta(iri, meta("text/turtle", "b", "\"e\""))
                .await
                .unwrap();
            assert!(c.exists(iri).await.unwrap(), "healthy before the panic");

            let err = c
                .dispatch(|_g| -> Result<(), SparqError> { panic!("deliberate engine-op panic") })
                .await
                .unwrap_err();
            assert!(
                matches!(err, SparqError::Backend(_)),
                "the panicking op itself fails closed (never a hang, never a bogus Ok): {err:?}"
            );

            // Poisoned: no later op is served, on this handle or a clone. Repeated so a single
            // one-shot error cannot pass for a permanently-closed backend.
            for _ in 0..3 {
                let err = c.exists(iri).await.unwrap_err();
                assert!(
                    matches!(err, SparqError::Backend(_)),
                    "poisoned actor fails closed: {err:?}"
                );
            }
            assert!(
                matches!(c.clone().get_meta(iri).await, Err(SparqError::Backend(_))),
                "a clone shares the poisoned actor"
            );
        });
    }

    /// `save` runs as an actor job (so a snapshot cannot interleave with a write) and is
    /// DELIBERATELY not counted as an engine round-trip — it is a persistence action, not a
    /// data-path query, and the counter tests pin that metric. The snapshot is real: reopening it
    /// yields the same records.
    #[test]
    fn save_snapshots_via_the_actor_without_counting_a_round_trip() {
        block_on(async {
            let c = client();
            let iri = "http://pod/alice/doc";
            c.put_meta(iri, meta("text/turtle", "blob-1", "\"e1\""))
                .await
                .unwrap();
            let before = c.engine_round_trips();

            // The store and its lock file (`store.lock`, beside it) share one scratch root.
            let root = std::env::temp_dir().join(format!("sparq-lws-embedded-{}", next_nonce()));
            let dir = root.join("store");
            c.save(&dir).await.expect("snapshot written");
            assert_eq!(
                c.engine_round_trips(),
                before,
                "save is not an engine round-trip"
            );

            let reopened = EmbeddedSparqClient::open(&dir).expect("snapshot reopened");
            assert_eq!(
                reopened.get_meta(iri).await.unwrap(),
                meta("text/turtle", "blob-1", "\"e1\""),
                "the snapshot round-trips the record"
            );
            drop(reopened);
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// A directory is opened by one client at a time, whichever process: a second open (or a
    /// save into it from another graph) fails while the first client's graph lives, and the lock
    /// goes with the graph, on its actor's thread, not with the last handle to it.
    #[test]
    fn a_directory_is_opened_by_one_client_at_a_time() {
        block_on(async {
            // The store and its lock file (`store.lock`, beside it) share one scratch root.
            let root = std::env::temp_dir().join(format!("sparq-lws-embedded-{}", next_nonce()));
            let dir = root.join("store");
            client().save(&dir).await.expect("snapshot written");
            let first = EmbeddedSparqClient::open(&dir).expect("opened");
            assert!(first.exclusive().is_ok());
            assert!(EmbeddedSparqClient::open(&dir).is_err(), "opened twice");
            assert!(client().save(&dir).await.is_err(), "written while open");
            // Its own directory it may save into: a compaction, under any spelling of it.
            first
                .save(&dir)
                .await
                .expect("saved over its own directory");
            first
                .save(&dir.join("..").join(dir.file_name().unwrap()))
                .await
                .expect("saved over its own directory, spelled differently");
            drop(first);
            let reopened =
                EmbeddedSparqClient::open(&dir).expect("lock released before drop returns");
            drop(reopened);
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// The notification marker is as durable as the embedded index is: a snapshot keeps the
    /// value raised before it, and a raise after it is not in the snapshot.
    #[test]
    fn a_marker_is_as_durable_as_the_last_snapshot() {
        block_on(async {
            let c = client();
            let iri = "http://pod/.lws/subscriptions/#high-water";
            assert_eq!(c.raise_marker(iri, 10).await.unwrap(), 10);
            let dir = std::env::temp_dir().join(format!("sparq-lws-embedded-{}", next_nonce()));
            c.save(&dir).await.expect("snapshot written");
            assert_eq!(c.raise_marker(iri, 20).await.unwrap(), 20);
            let reopened = EmbeddedSparqClient::open(&dir).expect("snapshot reopened");
            let stored = reopened.get_meta(iri).await.unwrap();
            assert!(super::super::sparq::is_marker(&stored));
            assert_eq!(
                stored.etag, "10",
                "the snapshot holds the mark as it was saved"
            );
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn put_then_get_meta_round_trips() {
        block_on(async {
            let c = client();
            let iri = "http://pod/alice/doc";
            assert!(!c.exists(iri).await.unwrap(), "absent before write");
            assert!(matches!(c.get_meta(iri).await, Err(SparqError::NotFound)));
            c.put_meta(iri, meta("text/turtle", "blob-1", "\"e1\""))
                .await
                .unwrap();
            assert!(c.exists(iri).await.unwrap(), "present after write");
            let got = c.get_meta(iri).await.unwrap();
            assert_eq!(got, meta("text/turtle", "blob-1", "\"e1\""));
        });
    }

    #[test]
    fn put_meta_replaces_not_accumulates() {
        block_on(async {
            let c = client();
            let iri = "http://pod/alice/doc";
            c.put_meta(iri, meta("text/turtle", "blob-1", "\"e1\""))
                .await
                .unwrap();
            c.put_meta(iri, meta("application/ld+json", "blob-2", "\"e2\""))
                .await
                .unwrap();
            // A second put must REPLACE the single-valued record (no duplicate ct/bk/etag), so
            // get_meta is deterministic and returns the latest.
            let got = c.get_meta(iri).await.unwrap();
            assert_eq!(got, meta("application/ld+json", "blob-2", "\"e2\""));
        });
    }

    #[test]
    fn delete_meta_is_idempotent() {
        block_on(async {
            let c = client();
            let iri = "http://pod/alice/doc";
            c.put_meta(iri, meta("text/turtle", "b", "\"e\""))
                .await
                .unwrap();
            c.delete_meta(iri).await.unwrap();
            assert!(!c.exists(iri).await.unwrap());
            // Deleting an absent IRI is Ok (idempotent at the index layer).
            c.delete_meta(iri).await.unwrap();
        });
    }

    #[test]
    fn create_child_records_membership_and_guards_missing_container() {
        block_on(async {
            let c = client();
            let container = "http://pod/alice/c/";
            let child = "http://pod/alice/c/note";
            // A create into a non-indexed container is NotFound.
            assert!(matches!(
                c.create_child(container, child, meta("text/turtle", "bk", "\"e\""))
                    .await,
                Err(SparqError::NotFound)
            ));
            // Index the container, then create — the edge + the child's metadata both land.
            c.put_meta(container, meta("text/turtle", "cbk", "\"ce\""))
                .await
                .unwrap();
            c.create_child(container, child, meta("text/turtle", "bk", "\"e\""))
                .await
                .unwrap();
            assert_eq!(
                c.list_children(container).await.unwrap(),
                vec![child.to_string()]
            );
            assert!(c.exists(child).await.unwrap());
            assert_eq!(
                c.get_meta(child).await.unwrap(),
                meta("text/turtle", "bk", "\"e\"")
            );
        });
    }

    #[test]
    fn delete_meta_if_empty_outcomes() {
        block_on(async {
            let c = client();
            let container = "http://pod/alice/c/";
            let child = "http://pod/alice/c/note";
            // Absent ⇒ NotFound.
            assert_eq!(
                c.delete_meta_if_empty(container, None).await.unwrap(),
                DeleteOutcome::NotFound
            );
            // Indexed + a member ⇒ NotEmpty, nothing deleted.
            c.put_meta(container, meta("text/turtle", "cbk", "\"ce\""))
                .await
                .unwrap();
            c.create_child(container, child, meta("text/turtle", "bk", "\"e\""))
                .await
                .unwrap();
            assert_eq!(
                c.delete_meta_if_empty(container, None).await.unwrap(),
                DeleteOutcome::NotEmpty
            );
            assert!(
                c.exists(container).await.unwrap(),
                "a non-empty container is never deleted"
            );
            // Remove the child (its membership edge + its record — the non-container delete path), so
            // the container becomes empty, then the empty container deletes.
            c.remove_child(container, child).await.unwrap();
            c.delete_meta(child).await.unwrap();
            assert_eq!(
                c.delete_meta_if_empty(container, None).await.unwrap(),
                DeleteOutcome::Deleted
            );
            assert!(!c.exists(container).await.unwrap());
        });
    }

    #[test]
    fn referenced_blob_keys_collects_all_pointers() {
        block_on(async {
            let c = client();
            c.put_meta("http://pod/a", meta("text/turtle", "k1", "\"e\""))
                .await
                .unwrap();
            c.put_meta("http://pod/b", meta("text/turtle", "k2", "\"e\""))
                .await
                .unwrap();
            let keys = c.referenced_blob_keys().await.unwrap();
            assert!(keys.contains("k1") && keys.contains("k2"), "got {keys:?}");
            assert_eq!(keys.len(), 2);
        });
    }

    /// The embedded client names a reclaim only on bytes no record names, a hold's included,
    /// lists what it names, and withdraws it.
    #[test]
    fn a_reclaim_is_named_only_on_unnamed_bytes() {
        block_on(async {
            let c = client();
            c.put_meta("urn:x-sparq-lws:held/a/b", meta("x", "k1", "\"h\""))
                .await
                .unwrap();
            assert!(!c.begin_reclaim("k1").await.unwrap());
            assert!(c.begin_reclaim("k2").await.unwrap());
            assert_eq!(c.reclaiming().await.unwrap(), ["k2"]);
            c.end_reclaim("k2").await.unwrap();
            assert!(c.reclaiming().await.unwrap().is_empty());
        });
    }

    /// The combined `read_plan` override is a SINGLE engine round-trip AND returns exactly the same
    /// `ReadPlan` as the trait-default `1 + N` `get_meta` loop — a round-trip reduction, not a
    /// behaviour change. This is the semantic-equivalence + round-trip-count proof for the WAC read
    /// path (the ACL candidate set the override resolves MUST match the loop's, or an authz decision
    /// could differ).
    #[test]
    fn read_plan_is_one_round_trip_and_matches_the_default_loop() {
        block_on(async {
            let c = client();
            // A doc at depth k = 3 with only the ROOT ACL present among its candidates (the
            // `read_path_counters.rs` / `embedded_read_counters.rs` fixture shape).
            let target = "https://pod.example/alice/c/doc";
            let root_acl = "https://pod.example/.acl";
            c.put_meta(target, meta("text/turtle", "doc-blob", "\"d1\""))
                .await
                .unwrap();
            c.put_meta(root_acl, meta("text/turtle", "acl-blob", "\"a1\""))
                .await
                .unwrap();
            let candidates: Vec<String> = [
                "https://pod.example/alice/c/doc.acl",
                "https://pod.example/alice/c/.acl",
                "https://pod.example/alice/.acl",
                "https://pod.example/.acl",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();

            // (1) The OVERRIDE: exactly ONE engine round-trip for the whole plan.
            let before = c.engine_round_trips();
            let plan = c.read_plan(target, &candidates).await.unwrap();
            let combined_cost = c.engine_round_trips() - before;
            assert_eq!(
                combined_cost, 1,
                "combined read_plan is ONE engine round-trip (was 1 + N via the default loop)"
            );

            // (2) The plan is CORRECT: target present; only the root ACL present among candidates.
            assert_eq!(
                plan.target,
                Some(meta("text/turtle", "doc-blob", "\"d1\"")),
                "target metadata returned exactly"
            );
            let present: Vec<&String> = plan
                .acls
                .iter()
                .filter(|(_, etag)| etag.is_some())
                .map(|(iri, _)| iri)
                .collect();
            assert_eq!(present, vec![root_acl], "only the root ACL is present");
            // Every candidate is represented, in the caller's nearest-first order.
            assert_eq!(
                plan.acls.iter().map(|(i, _)| i.clone()).collect::<Vec<_>>(),
                candidates,
                "one entry per candidate, order preserved"
            );

            // (3) BASELINE on the SAME client + SAME metric: the sequential `get_meta` probes the
            // default loop performs cost `1 + N` round-trips — the cost the override collapses to 1.
            let before_loop = c.engine_round_trips();
            let loop_target = match c.get_meta(target).await {
                Ok(m) => Some(m),
                Err(SparqError::NotFound) => None,
                Err(e) => panic!("unexpected error: {e}"),
            };
            let mut loop_acls = Vec::with_capacity(candidates.len());
            for cand in &candidates {
                let etag = match c.get_meta(cand).await {
                    Ok(m) => Some(m.etag),
                    Err(SparqError::NotFound) => None,
                    Err(e) => panic!("unexpected error: {e}"),
                };
                loop_acls.push((cand.clone(), etag));
            }
            let loop_cost = c.engine_round_trips() - before_loop;
            assert_eq!(
                loop_cost,
                1 + candidates.len() as u64,
                "the sequential loop costs 1 + N round-trips (N={})",
                candidates.len()
            );
            // The override's plan is byte-for-byte the loop's plan — same metas, same ACL set.
            assert_eq!(
                plan,
                ReadPlan {
                    target: loop_target,
                    acls: loop_acls,
                },
                "combined read_plan is semantically identical to the 1 + N loop"
            );
        });
    }

    /// A `.acl` target (the "two roles" case): the RAW target IS a candidate's IRI. The combined
    /// query evaluates its record once, and the plan still resolves both roles correctly in
    /// ONE round-trip.
    #[test]
    fn read_plan_handles_acl_target_that_is_its_own_candidate() {
        block_on(async {
            let c = client();
            let acl = "https://pod.example/alice/c/.acl";
            c.put_meta(acl, meta("text/turtle", "acl-blob", "\"a1\""))
                .await
                .unwrap();
            // The target IS the acl; its first candidate is the SAME IRI (a GET of `.acl` serves
            // `.acl`'s bytes, and its own ACL chain starts at itself).
            let candidates = vec![acl.to_string(), "https://pod.example/.acl".to_string()];
            let before = c.engine_round_trips();
            let plan = c.read_plan(acl, &candidates).await.unwrap();
            assert_eq!(c.engine_round_trips() - before, 1, "one round-trip");
            assert_eq!(
                plan.target,
                Some(meta("text/turtle", "acl-blob", "\"a1\"")),
                "the .acl target's own bytes-metadata is returned"
            );
            assert_eq!(
                plan.acls,
                vec![
                    (acl.to_string(), Some("\"a1\"".to_string())),
                    ("https://pod.example/.acl".to_string(), None),
                ],
                "the self-candidate resolves present; the absent ancestor resolves None"
            );
        });
    }

    /// An IRIREF-invalid candidate REJECTS the whole build fail-closed BEFORE any dispatch — no
    /// engine round-trip is spent on a malformed (potentially injection-vector) IRI.
    #[test]
    fn read_plan_rejects_invalid_iri_without_dispatching() {
        block_on(async {
            let c = client();
            let before = c.engine_round_trips();
            let err = c
                .read_plan(
                    "https://pod.example/ok",
                    &["https://pod.example/> DROP GRAPH <urn:x".to_string()],
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err, SparqError::Backend(_)),
                "fail-closed: {err:?}"
            );
            assert_eq!(
                c.engine_round_trips(),
                before,
                "a rejected build never reaches the engine — no round-trip counted"
            );
        });
    }
}
