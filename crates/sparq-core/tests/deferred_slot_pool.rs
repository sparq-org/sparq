//! Opening a named graph's slot must never wait for the Rayon pool: the reader holds the slot's
//! lock, and the pool's workers may all be waiting for that lock.
//!
//! These tests configure the process-wide pool, so they live in a test binary of their own.
#![cfg(all(feature = "mmap", feature = "parallel"))]

use oxrdf::{NamedNode, Term};
use rayon::prelude::*;
use sparq_core::Graph;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex, MutexGuard, Once};
use std::time::Duration;

const WORKERS: usize = 2;
const PATIENCE: Duration = Duration::from_secs(60);

/// The global pool, with [`WORKERS`] threads, used by one test at a time.
fn pool() -> MutexGuard<'static, ()> {
    static SIZED: Once = Once::new();
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    SIZED.call_once(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(WORKERS)
            .build_global()
            .unwrap();
    });
    turn
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("sparq-slot-pool-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// `graphs` named graphs of `triples` triples each, with numbers and dates to cache.
fn dataset(graphs: usize, triples: usize) -> Graph {
    let mut nq = String::new();
    for g in 0..graphs {
        for t in 0..triples {
            nq += &format!(
                "<http://e/s{t}> <http://e/p> \"{t}.5\"^^<http://www.w3.org/2001/XMLSchema#decimal> <http://e/g{g}> .\n\
                 <http://e/s{t}> <http://e/d> \"20{:02}-01-01\"^^<http://www.w3.org/2001/XMLSchema#date> <http://e/g{g}> .\n",
                t % 100
            );
        }
    }
    Graph::load_dataset(&nq, "nquads").unwrap()
}

/// Runs `f` on a thread outside the pool, failing instead of hanging when it does not finish.
fn finishes<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || done.send(f()));
    result
        .recv_timeout(PATIENCE)
        .unwrap_or_else(|e| panic!("{what}: {e}"))
}

/// Keeps every worker of the pool busy until dropped.
struct Occupied(#[allow(dead_code)] Vec<mpsc::Sender<()>>);
impl Occupied {
    fn all_workers() -> Self {
        let (started, starts) = mpsc::channel();
        let releases = (0..WORKERS)
            .map(|_| {
                let (release, released) = mpsc::channel::<()>();
                let started = started.clone();
                rayon::spawn(move || {
                    started.send(()).unwrap();
                    released.recv().ok();
                });
                release
            })
            .collect();
        for _ in 0..WORKERS {
            starts.recv_timeout(PATIENCE).expect("a worker of the pool");
        }
        Self(releases)
    }
}

fn len(graph: &Graph) -> usize {
    graph.named().iter().map(|(_, g)| g.len()).sum()
}

fn remove(dir: &Path, slot: usize, files: &[&str]) {
    for file in files {
        std::fs::remove_file(dir.join("named").join(slot.to_string()).join(file)).unwrap();
    }
}

/// Every kind of slot opens while no worker of the pool can run anything for it.
#[test]
fn a_slot_of_any_kind_opens_while_the_pool_is_busy() {
    let _turn = pool();
    let tmp = TempDir::new("kinds");
    let term = |s: &str| Term::from(NamedNode::new(format!("http://e/{s}")).unwrap());

    // Full bases, two of them without their caches, and a write-ahead log to replay in one.
    let full = tmp.0.join("full");
    dataset(4, 500).save(&full).unwrap();
    remove(&full, 0, &["numerics-v3.bin"]);
    remove(&full, 1, &["temporals-v4.bin"]);
    Graph::open(&full)
        .unwrap()
        .apply_delta_to_named(2, &[[term("s"), term("p"), term("new")]], &[])
        .unwrap();
    // Packed bases, one of them with a log.
    let packed = tmp.0.join("packed");
    dataset(4, 40).save(&packed).unwrap();
    let mut graph = Graph::open(&packed).unwrap();
    graph.compact().unwrap();
    graph
        .apply_delta_to_named(2, &[[term("s"), term("p"), term("new")]], &[])
        .unwrap();
    drop(graph);
    assert!(
        !packed.join("named/0/dict-meta.bin").exists(),
        "small named graphs are packed"
    );
    // Named graphs held by their logs alone.
    let logged = tmp.0.join("logged");
    let mut graph = Graph::open_or_create(&logged, &Graph::new()).unwrap();
    for i in 0..4 {
        let at = graph.ensure_named(&term(&format!("g{i}"))).unwrap();
        let rows: Vec<_> = (0..200)
            .map(|o| [term("s"), term("p"), term(&format!("o{o}"))])
            .collect();
        graph.apply_delta_to_named(at, &rows, &[]).unwrap();
    }
    drop(graph);

    for (dir, expected) in [(full, 4001), (packed, 321), (logged, 800)] {
        for writable in [false, true] {
            let what = format!("{} (writable: {writable})", dir.display());
            let graph = if writable {
                Graph::open(&dir)
            } else {
                Graph::open_read_only(&dir)
            }
            .unwrap();
            let busy = Occupied::all_workers();
            let (found, graph) = finishes(&what, move || (len(&graph), graph));
            drop(busy);
            drop(graph);
            assert_eq!(found, expected, "{what}");
        }
    }
}

/// A reader outside the pool and a parallel read over the same unopened slots: the outside
/// reader must not queue work behind workers that wait for the slot it is opening.
#[test]
fn readers_inside_and_outside_the_pool_open_packed_slots_together() {
    let _turn = pool();
    let tmp = TempDir::new("race");
    let dir = tmp.0.join("packed");
    dataset(8, 50).save(&dir).unwrap();
    Graph::open(&dir).unwrap().compact().unwrap();
    assert!(!dir.join("named/0/dict-meta.bin").exists());
    finishes("reading packed slots from both sides", move || {
        for _ in 0..100 {
            let graph = Graph::open_read_only(&dir).unwrap();
            std::thread::scope(|scope| {
                scope.spawn(|| assert_eq!(len(&graph), 8 * 100));
                scope.spawn(|| {
                    let read: usize = (0..64)
                        .into_par_iter()
                        .map(|i| graph.named()[i % 8].1.len())
                        .sum();
                    assert_eq!(read, 64 * 100);
                });
            });
        }
    });
}
