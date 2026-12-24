//! The replica cache behind pattern-scoped masking (issue #3054), and the write
//! generations that keep it current.
//!
//! Masking a graph copies the part of it a scope leaves visible, so the copy is worth
//! sharing: sessions with the same scope on the same graph read the same replica. Two
//! caches of the same shape hold what [`crate::PodStore::scoped_dataset`] builds: replicas
//! keyed by (graph, scope), and assembled datasets keyed by their members.
//!
//! **Keys are whole values, not fingerprints.** A key holds the graph name and the
//! normalized scope and is compared by equality; its hash only picks a bucket. Two scopes
//! whose hashes collide therefore never share a replica.
//!
//! **Staleness.** Every entry records the write generation it was built at and is served
//! only while that is still the generation of what it copies. [`VersionedGraph`] is the
//! only way to reach the store's dataset mutably, and every mutable borrow of it advances
//! the generation of every graph; a commit that knows which graphs it writes advances only
//! those. Nothing has to remember to invalidate.
//!
//! **Bound.** Each shard holds entries up to [`SHARD_CAP`] triples and evicts the least
//! recently used beyond that. One entry larger than the cap may occupy a shard alone, so a
//! large graph is still cached.

use oxrdf::Term;
use rustc_hash::{FxBuildHasher, FxHashMap};
use sparq_core::Graph;
use std::hash::{BuildHasher, Hash};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

/// The store's dataset with a write generation per named graph.
///
/// Reads go through `Deref`. Every mutable borrow through `DerefMut` counts as a write to
/// every graph; [`VersionedGraph::write_only`] is the narrower borrow for a caller that
/// knows which graphs it changes.
pub(crate) struct VersionedGraph {
    graph: Graph,
    clock: u64,
    /// The generation of every graph not in `written`.
    floor: u64,
    written: FxHashMap<Term, u64>,
}

/// Graphs tracked individually before a write falls back to advancing all of them.
const MAX_WRITTEN: usize = 4096;

impl VersionedGraph {
    /// A mutable borrow that changes only the graphs `names` (the caller's promise).
    pub(crate) fn write_only(&mut self, names: impl IntoIterator<Item = Term>) -> &mut Graph {
        self.clock += 1;
        for name in names {
            self.written.insert(name, self.clock);
        }
        if self.written.len() > MAX_WRITTEN {
            self.floor = self.clock;
            self.written.clear();
        }
        &mut self.graph
    }

    /// The generation of the last write that may have changed `name`.
    pub(crate) fn generation(&self, name: &Term) -> u64 {
        self.written.get(name).copied().unwrap_or(self.floor)
    }

    /// The generation of the last write to any graph.
    pub(crate) fn dataset_generation(&self) -> u64 {
        self.clock
    }
}

impl From<Graph> for VersionedGraph {
    fn from(graph: Graph) -> Self {
        VersionedGraph {
            graph,
            clock: 0,
            floor: 0,
            written: FxHashMap::default(),
        }
    }
}

impl Deref for VersionedGraph {
    type Target = Graph;
    fn deref(&self) -> &Graph {
        &self.graph
    }
}

impl DerefMut for VersionedGraph {
    fn deref_mut(&mut self) -> &mut Graph {
        self.clock += 1;
        self.floor = self.clock;
        self.written.clear();
        &mut self.graph
    }
}

/// Independent lock stripes, as in the session cache.
const SHARDS: usize = 16;
/// Triples one shard holds before it evicts.
pub(crate) const SHARD_CAP: usize = 1 << 18;

struct Slot<V> {
    generation: u64,
    /// Filled outside the shard lock: threads asking for the same missing entry wait for
    /// one build, and nobody else waits for it.
    value: Arc<OnceLock<V>>,
    weight: usize,
    used: AtomicU64,
}

/// A bounded, sharded, `&self`-usable cache whose entries are valid for one generation.
pub(crate) struct GenerationCache<K, V> {
    shards: Vec<RwLock<FxHashMap<K, Slot<V>>>>,
    tick: AtomicU64,
    cap: usize,
}

impl<K: Eq + Hash + Clone, V: Clone> GenerationCache<K, V> {
    pub(crate) fn new(cap: usize) -> Self {
        GenerationCache {
            shards: (0..SHARDS).map(|_| RwLock::default()).collect(),
            tick: AtomicU64::new(0),
            cap,
        }
    }

    /// The value for `key` built at `generation`, building it if there is none. `weigh`
    /// gives a built value's size in triples.
    pub(crate) fn get_or_build(
        &self,
        key: &K,
        generation: u64,
        weigh: impl FnOnce(&V) -> usize,
        build: impl FnOnce() -> V,
    ) -> V {
        // The map hashes with the same function, so take the stripe from the high bits.
        let hash = FxBuildHasher.hash_one(key);
        let shard = &self.shards[(hash >> 59) as usize % SHARDS];
        let used = self.tick.fetch_add(1, Ordering::Relaxed);
        let hit = {
            let map = shard.read().expect("scope-cache shard poisoned");
            map.get(key)
                .filter(|s| s.generation == generation)
                .map(|s| {
                    s.used.store(used, Ordering::Relaxed);
                    Arc::clone(&s.value)
                })
        };
        let value = hit.unwrap_or_else(|| {
            let mut map = shard.write().expect("scope-cache shard poisoned");
            match map.get(key) {
                Some(s) if s.generation == generation => Arc::clone(&s.value),
                _ => {
                    let value = Arc::new(OnceLock::new());
                    let slot = Slot {
                        generation,
                        value: Arc::clone(&value),
                        weight: 0,
                        used: AtomicU64::new(used),
                    };
                    map.insert(key.clone(), slot);
                    value
                }
            }
        });
        let mut built = false;
        let v = value
            .get_or_init(|| {
                built = true;
                build()
            })
            .clone();
        if built {
            let mut map = shard.write().expect("scope-cache shard poisoned");
            if let Some(s) = map.get_mut(key).filter(|s| Arc::ptr_eq(&s.value, &value)) {
                // An empty replica still costs an entry.
                s.weight = weigh(&v).max(64);
            }
            self.evict(&mut map);
        }
        v
    }

    fn evict(&self, map: &mut FxHashMap<K, Slot<V>>) {
        let mut total: usize = map.values().map(|s| s.weight).sum();
        while total > self.cap && map.len() > 1 {
            let oldest = map
                .iter()
                .min_by_key(|(_, s)| s.used.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
                .expect("the shard is not empty");
            total -= map.remove(&oldest).map_or(0, |s| s.weight);
        }
    }

    #[cfg(test)]
    pub(crate) fn weight(&self) -> usize {
        let of = |s: &RwLock<FxHashMap<K, Slot<V>>>| {
            s.read()
                .expect("poisoned")
                .values()
                .map(|s| s.weight)
                .sum::<usize>()
        };
        self.shards.iter().map(of).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn iri(s: &str) -> Term {
        Term::NamedNode(oxrdf::NamedNode::new(s).unwrap())
    }

    #[test]
    fn an_entry_is_served_only_at_the_generation_it_was_built_at() {
        let cache: GenerationCache<u32, usize> = GenerationCache::new(1000);
        let builds = Cell::new(0);
        let get = |generation| {
            cache.get_or_build(
                &7,
                generation,
                |_| 1,
                || {
                    builds.set(builds.get() + 1);
                    builds.get()
                },
            )
        };
        assert_eq!((get(1), get(1)), (1, 1));
        assert_eq!((get(2), get(2)), (2, 2));
        assert_eq!(builds.get(), 2);
    }

    #[test]
    fn a_shard_evicts_the_least_recently_used_beyond_its_cap() {
        let cache: GenerationCache<u32, u32> = GenerationCache::new(100);
        let builds = Cell::new(0);
        let get = |k: u32| {
            cache.get_or_build(
                &k,
                0,
                |_| 100,
                || {
                    builds.set(builds.get() + 1);
                    k
                },
            )
        };
        for k in 0..500 {
            assert_eq!(get(k), k);
        }
        assert!(cache.weight() <= 100 * SHARDS, "{}", cache.weight());
        // The most recent entry survived; an early one did not.
        let before = builds.get();
        get(499);
        assert_eq!(builds.get(), before);
        get(0);
        assert_eq!(builds.get(), before + 1);
    }

    #[test]
    fn an_entry_above_the_cap_is_cached_alone() {
        let cache: GenerationCache<u32, u32> = GenerationCache::new(10);
        let builds = Cell::new(0);
        for _ in 0..3 {
            cache.get_or_build(
                &1,
                0,
                |_| 10_000,
                || {
                    builds.set(builds.get() + 1);
                    1
                },
            );
        }
        assert_eq!(builds.get(), 1);
    }

    #[test]
    fn concurrent_misses_build_once() {
        let cache: GenerationCache<u32, u64> = GenerationCache::new(1000);
        let builds = AtomicU64::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    cache.get_or_build(
                        &1,
                        0,
                        |_| 1,
                        || {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                            builds.fetch_add(1, Ordering::Relaxed)
                        },
                    )
                });
            }
        });
        assert_eq!(builds.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_borrow_advances_every_graph_and_a_declared_write_only_its_own() {
        let (a, b) = (iri("http://ex/a"), iri("http://ex/b"));
        let mut g = VersionedGraph::from(Graph::new());
        let at = |g: &VersionedGraph| (g.generation(&a), g.generation(&b), g.dataset_generation());
        let start = at(&g);
        g.write_only([a.clone()]);
        let one = at(&g);
        assert!(one.0 > start.0 && one.1 == start.1 && one.2 > start.2);
        let _: &mut Graph = &mut g;
        let all = at(&g);
        assert!(all.0 > one.0 && all.1 > one.1 && all.2 > one.2);
        // Past the tracking limit a declared write advances everything rather than forget one.
        g.write_only((0..=MAX_WRITTEN).map(|i| iri(&format!("http://ex/{i}"))));
        assert!(g.generation(&a) > all.0 && g.written.is_empty());
    }
}
