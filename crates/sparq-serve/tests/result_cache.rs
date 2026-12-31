//! Correctness tests for the response-bytes result cache (feature `result-cache`,
//! research/concurrent-serving.md §6.3). sq-jluc.
//!
//! These exercise the REAL cache path — `lease`/`get`/`fulfill` against the real
//! `PodEpochs` invalidation type — not a mock that bypasses the logic. The
//! load-bearing invariants the bead names are each a named test:
//!   - hit/miss correctness,
//!   - the **visibility-scope isolation** invariant (a different access scope MUST
//!     miss — `scope_isolation_a_different_scope_misses`),
//!   - per-pod epoch-bump invalidation + the unbounded-footprint global-generation
//!     invalidation,
//!   - single-flight dedup (one execution, N waiters),
//!   - byte-budget LRU eviction + oversize admission rejection.
//!
//! Perf is canonical-pending (this work-box is non-canonical); these are pure
//! correctness assertions, which is the gate that CAN be satisfied here.
#![cfg(feature = "result-cache")]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use sparq_serve::{
    Bytes, CacheConfig, LeadGuard, LeaseOutcome, PodEpochs, PodId, ReadFootprint, ResultCache, ScopeKey,
    WaitOutcome,
};

/// A throwaway `PodEpochs` for a test. The crate exposes `bump` only crate-private
/// (the ring is the one mutation site), so tests drive invalidation through the
/// real ring. But for the pure-cache tests we want to vary epochs without standing
/// up a whole ring — so we publish through a `GenerationRing` to get a real,
/// correctly-bumped epoch vector. Helper below.
use sparq_serve::GenerationRing;

/// Publishes `touched` (one bump per pod) onto a fresh ring repeatedly to build a
/// real `PodEpochs` with the requested epoch for each pod. Returns the live epochs.
fn epochs_with(bumps: &[(&str, u64)]) -> PodEpochs {
    let ring = GenerationRing::new(());
    let mut total = 0u64;
    // Determine the max epoch we need to reach, publishing the right pods each step.
    let max = bumps.iter().map(|(_, n)| *n).max().unwrap_or(0);
    for step in 1..=max {
        let touched: Vec<PodId> = bumps
            .iter()
            .filter(|(_, n)| *n >= step)
            .map(|(p, _)| PodId::from(*p))
            .collect();
        ring.publish((), touched);
        total += 1;
    }
    let _ = total;
    ring.current().epochs().clone()
}

fn b(s: &str) -> Bytes {
    Arc::from(s.as_bytes())
}

const FMT: &str = "application/sparql-results+json";

/// The leader executes and fulfills; a subsequent identical request is a hit.
#[test]
fn hit_after_fulfill() {
    let cache = ResultCache::new();
    let epochs = PodEpochs::default();
    let q = "SELECT * WHERE { ?s ?p ?o }";
    let scope = ScopeKey::unrestricted();
    let footprint = ReadFootprint::Pods(vec![PodId::from("g1")]);

    // First call: cold miss → Lead.
    let bytes = match cache.lease(q, scope, FMT, footprint.clone(), &epochs, 0) {
        LeaseOutcome::Lead(guard) => guard.fulfill(b("ROWS"), &epochs, 0),
        other => panic!("expected Lead on cold miss, got {}", outcome_name(&other)),
    };
    assert_eq!(&*bytes, b"ROWS");

    // Second identical call: fresh Hit, no execution.
    match cache.lease(q, scope, FMT, footprint, &epochs, 0) {
        LeaseOutcome::Hit(hit) => assert_eq!(&*hit, b"ROWS"),
        other => panic!("expected Hit on repeat, got {}", outcome_name(&other)),
    }

    let stats = cache.stats();
    assert_eq!(stats.inserts, 1);
    assert_eq!(stats.hits, 1);
}

/// `get` (non-leasing probe) returns the cached bytes, or None on a cold key.
#[test]
fn get_probe_hit_and_miss() {
    let cache = ResultCache::new();
    let epochs = PodEpochs::default();
    let scope = ScopeKey::unrestricted();
    assert!(cache.get("ASK { ?s ?p ?o }", scope, FMT, &epochs, 0).is_none());

    if let LeaseOutcome::Lead(g) = cache.lease(
        "ASK { ?s ?p ?o }",
        scope,
        FMT,
        ReadFootprint::Pods(vec![]),
        &epochs,
        0,
    ) {
        g.fulfill(b("true"), &epochs, 0);
    } else {
        panic!("expected Lead");
    }
    assert_eq!(
        &*cache
            .get("ASK { ?s ?p ?o }", scope, FMT, &epochs, 0)
            .expect("hit"),
        b"true"
    );
}

/// THE load-bearing access-control invariant (§6.3, the Hasura lesson): bytes
/// cached for one visibility scope are NEVER served to a different scope. A request
/// under a different accessible-graph set MUST miss.
#[test]
fn scope_isolation_a_different_scope_misses() {
    let cache = ResultCache::new();
    let epochs = PodEpochs::default();
    let q = "SELECT * WHERE { GRAPH ?g { ?s ?p ?o } }";

    // Scope A can see {private/, public/}; scope B can see only {public/}.
    let scope_a = ScopeKey::of_graphs(["urn:pod:alice/private", "urn:pod:public"]);
    let scope_b = ScopeKey::of_graphs(["urn:pod:public"]);
    assert_ne!(scope_a, scope_b, "distinct accessible sets ⇒ distinct scope keys");

    // Cache a (potentially private-revealing) answer under scope A.
    if let LeaseOutcome::Lead(g) = cache.lease(
        q,
        scope_a,
        FMT,
        ReadFootprint::Unbounded,
        &epochs,
        0,
    ) {
        g.fulfill(b("ALICE_PRIVATE_ROWS"), &epochs, 0);
    } else {
        panic!("expected Lead under scope A");
    }

    // Scope A sees it (hit) — sanity.
    assert!(
        matches!(
            cache.lease(q, scope_a, FMT, ReadFootprint::Unbounded, &epochs, 0),
            LeaseOutcome::Hit(_)
        ),
        "scope A must hit its own cached bytes"
    );

    // Scope B (a DIFFERENT access scope, same query) MUST NOT see A's bytes — it
    // misses and gets to lead its own execution. The cache cannot leak across the
    // access-control boundary.
    match cache.lease(q, scope_b, FMT, ReadFootprint::Unbounded, &epochs, 0) {
        LeaseOutcome::Lead(_) => { /* correct: B leads its own, sees nothing of A */ }
        LeaseOutcome::Hit(bytes) => panic!(
            "ACCESS-CONTROL LEAK: scope B received scope A's cached bytes: {:?}",
            String::from_utf8_lossy(&bytes)
        ),
        LeaseOutcome::Wait(_) => panic!("unexpected concurrent lease"),
    }

    // Direct probe confirms the same: B never reads A's body.
    assert!(
        cache.get(q, scope_b, FMT, &epochs, 0).is_none(),
        "scope B probe must miss"
    );
}

/// The public-scope collapse: many requests under the SAME accessible set share one
/// key (the high-tenancy key-fragmentation mitigation). Two `of_graphs` calls with
/// the same set (any order) produce the same scope.
#[test]
fn same_scope_collapses_regardless_of_order() {
    let s1 = ScopeKey::of_graphs(["a", "b", "c"]);
    let s2 = ScopeKey::of_graphs(["c", "a", "b"]);
    assert_eq!(s1, s2, "scope key is order-independent over the graph set");
    // The empty (fail-closed) scope is its own stable key.
    assert_eq!(ScopeKey::empty(), ScopeKey::of_graphs(Vec::<&str>::new()));
    // Unrestricted is distinct from a restricted scope that lists no graphs.
    assert_ne!(ScopeKey::unrestricted(), ScopeKey::empty());
}

/// (sq-bif) The `from_raw`/`as_u64` round-trip a consumer that maintains its
/// OWN stable scope id relies on (the documented `from_raw` contract: equal scopes ⇒ equal
/// value), AND that the cache enforces scope isolation when keyed on those raw scopes — the
/// access-control boundary must hold no matter how the scope key was derived. A regression
/// that, say, salted `from_raw` would silently let one consumer-derived scope read another's
/// bytes; this asserts it does not.
#[test]
fn from_raw_round_trips_and_isolates() {
    // Round-trip: a derived scope id survives as_u64 -> from_raw unchanged.
    let derived = ScopeKey::of_graphs(["urn:pod:alice/private"]);
    assert_eq!(
        ScopeKey::from_raw(derived.as_u64()),
        derived,
        "from_raw(as_u64(s)) must equal s"
    );
    // Two consumer-supplied raw scope ids: equal raw ⇒ same key (hit), distinct raw ⇒
    // different key (miss). The cache cannot cross the access-control boundary.
    let cache = ResultCache::new();
    let epochs = PodEpochs::default();
    let q = "SELECT * WHERE { GRAPH ?g { ?s ?p ?o } }";
    let scope_x = ScopeKey::from_raw(0xA11CE);
    let scope_y = ScopeKey::from_raw(0xB0B);
    assert_ne!(scope_x, scope_y, "distinct raw scope ids ⇒ distinct keys");

    if let LeaseOutcome::Lead(g) =
        cache.lease(q, scope_x, FMT, ReadFootprint::Unbounded, &epochs, 0)
    {
        g.fulfill(b("X_ROWS"), &epochs, 0);
    } else {
        panic!("expected Lead under scope_x");
    }
    // The SAME raw scope id hits its own bytes (round-trip is faithful through the cache).
    assert_eq!(
        &*cache
            .get(q, ScopeKey::from_raw(0xA11CE), FMT, &epochs, 0)
            .expect("same raw scope id must hit"),
        b"X_ROWS"
    );
    // A DIFFERENT raw scope id must NOT see scope_x's bytes (fail-closed isolation).
    assert!(
        cache.get(q, scope_y, FMT, &epochs, 0).is_none(),
        "a different consumer-derived scope must miss — no cross-scope leak"
    );
    match cache.lease(q, scope_y, FMT, ReadFootprint::Unbounded, &epochs, 0) {
        LeaseOutcome::Lead(_) => { /* correct: scope_y leads its own, sees nothing of X */ }
        LeaseOutcome::Hit(bytes) => panic!(
            "ACCESS-CONTROL LEAK: scope_y received scope_x's bytes: {:?}",
            String::from_utf8_lossy(&bytes)
        ),
        LeaseOutcome::Wait(_) => panic!("unexpected concurrent lease"),
    }
}

/// Per-pod epoch-bump invalidation: a write to a graph the query touched bumps that
/// pod's epoch, so the recorded entry goes stale and a re-read misses; a write to an
/// UNRELATED pod leaves the entry fresh (no churn — the whole point of per-pod
/// epochs).
#[test]
fn epoch_bump_invalidates_touched_pod_only() {
    let cache = ResultCache::new();
    let q = "SELECT * WHERE { GRAPH <urn:g1> { ?s ?p ?o } }";
    let scope = ScopeKey::unrestricted();
    let footprint = ReadFootprint::Pods(vec![PodId::from("urn:g1")]);

    // Cache under epoch state where g1=0, g2=0.
    let e0 = epochs_with(&[]);
    if let LeaseOutcome::Lead(g) = cache.lease(q, scope, FMT, footprint.clone(), &e0, 0) {
        g.fulfill(b("G1_ROWS"), &e0, 0);
    } else {
        panic!("expected Lead");
    }

    // A write to an UNRELATED pod (g2) — g1 still 0 — entry stays fresh.
    let e_g2 = epochs_with(&[("urn:g2", 1)]);
    assert!(
        cache.get(q, scope, FMT, &e_g2, 1).is_some(),
        "an unrelated-pod write must NOT invalidate (per-pod epochs)"
    );

    // A write to g1 (the touched pod) bumps g1's epoch → entry is stale → miss.
    let e_g1 = epochs_with(&[("urn:g1", 1)]);
    assert!(
        cache.get(q, scope, FMT, &e_g1, 1).is_none(),
        "a write to the touched pod MUST invalidate"
    );
    assert_eq!(cache.stats().stale, 1, "the stale entry was counted + evicted");
}

/// Unbounded-footprint entries pin the global generation: ANY write (generation
/// advance) invalidates them — the conservative, answer-safe path for queries whose
/// read footprint cannot be statically enumerated.
#[test]
fn unbounded_footprint_invalidated_by_any_write() {
    let cache = ResultCache::new();
    let q = "SELECT * WHERE { ?s ?p ?o }"; // no GRAPH restriction → unbounded
    let scope = ScopeKey::unrestricted();
    let epochs = PodEpochs::default();

    if let LeaseOutcome::Lead(g) = cache.lease(
        q,
        scope,
        FMT,
        ReadFootprint::Unbounded,
        &epochs,
        7, // cached at generation 7
    ) {
        g.fulfill(b("ALL"), &epochs, 7);
    } else {
        panic!("expected Lead");
    }
    // Same generation → still fresh.
    assert!(cache.get(q, scope, FMT, &epochs, 7).is_some());
    // Any later generation → invalidated.
    assert!(
        cache.get(q, scope, FMT, &epochs, 8).is_none(),
        "unbounded entry must invalidate on any generation advance"
    );
}

/// Single-flight / lease dedup: under a stampede of N identical concurrent
/// requests, exactly ONE executes and the rest receive its bytes (§5 verdict 1).
#[test]
fn single_flight_one_execution_n_waiters() {
    let cache = ResultCache::new();
    let q = "SELECT * WHERE { ?s ?p ?o }";
    let scope = ScopeKey::unrestricted();
    let n = 16usize;
    let executions = Arc::new(AtomicU64::new(0));
    let barrier = Arc::new(Barrier::new(n));

    let handles: Vec<_> = (0..n)
        .map(|_| {
            let cache = Arc::clone(&cache);
            let executions = Arc::clone(&executions);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                let epochs = PodEpochs::default();
                barrier.wait(); // maximize the stampede overlap
                let footprint = ReadFootprint::Pods(vec![PodId::from("g")]);
                match cache.lease(q, scope, FMT, footprint.clone(), &epochs, 0) {
                    LeaseOutcome::Hit(bytes) => bytes,
                    LeaseOutcome::Lead(guard) => {
                        // Simulate the one real execution.
                        executions.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(std::time::Duration::from_millis(5));
                        guard.fulfill(b("THE_ANSWER"), &epochs, 0)
                    }
                    LeaseOutcome::Wait(waiter) => match waiter.wait(footprint) {
                        WaitOutcome::Bytes(bytes) => bytes,
                        WaitOutcome::Promoted(guard) => {
                            executions.fetch_add(1, Ordering::SeqCst);
                            guard.fulfill(b("THE_ANSWER"), &epochs, 0)
                        }
                    },
                }
            })
        })
        .collect();

    let results: Vec<Bytes> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    // Every caller got the same answer...
    for r in &results {
        assert_eq!(&**r, b"THE_ANSWER");
    }
    // ...but it was executed exactly once (the leader; no one was promoted because
    // the leader never abandoned).
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "single-flight must collapse the stampede to one execution"
    );
}

/// An abandoned lease (leader drops without fulfilling) promotes a waiter to leader
/// rather than wedging the waiters forever.
#[test]
fn abandoned_lease_promotes_a_waiter() {
    let cache = ResultCache::new();
    let q = "SELECT 1";
    let scope = ScopeKey::unrestricted();
    let epochs = PodEpochs::default();
    let footprint = ReadFootprint::Pods(vec![]);

    // Leader takes the lease then ABANDONS it (drops the guard unfulfilled).
    let waiter = match cache.lease(q, scope, FMT, footprint.clone(), &epochs, 0) {
        LeaseOutcome::Lead(lead) => {
            // Open a concurrent waiter on the SAME key before abandoning.
            let w = match cache.lease(q, scope, FMT, footprint.clone(), &epochs, 0) {
                LeaseOutcome::Wait(w) => w,
                other => panic!("expected Wait, got {}", outcome_name(&other)),
            };
            drop(lead); // abandon
            w
        }
        other => panic!("expected Lead, got {}", outcome_name(&other)),
    };

    // The waiter is promoted (no bytes were published) and can now fulfill.
    match waiter.wait(footprint) {
        WaitOutcome::Promoted(guard) => {
            let bytes = guard.fulfill(b("RECOVERED"), &epochs, 0);
            assert_eq!(&*bytes, b"RECOVERED");
        }
        WaitOutcome::Bytes(_) => panic!("waiter should have been promoted after abandon"),
    }
    assert_eq!(&*cache.get(q, scope, FMT, &epochs, 0).expect("now cached"), b"RECOVERED");
}

/// Takes the lease, or fails the test.
fn lead(outcome: LeaseOutcome) -> LeadGuard {
    match outcome {
        LeaseOutcome::Lead(guard) => guard,
        other => panic!("expected Lead, got {}", outcome_name(&other)),
    }
}

/// A request that sees a write must not get the answer of an execution that started
/// before the write, also while that execution still runs.
#[test]
fn a_request_after_a_write_does_not_wait_for_an_older_execution() {
    let q = "SELECT * WHERE { ?s ?p ?o }";
    let scope = ScopeKey::unrestricted();
    let bounded = ReadFootprint::Pods(vec![PodId::from("g")]);
    let (before, after) = (epochs_with(&[("g", 1)]), epochs_with(&[("g", 2)]));
    let elsewhere = epochs_with(&[("g", 1), ("h", 1)]);
    for footprint in [bounded.clone(), ReadFootprint::Unbounded] {
        let cache = ResultCache::new();
        let old = lead(cache.lease(q, scope, FMT, footprint.clone(), &before, 1));
        let new = lead(cache.lease(q, scope, FMT, footprint.clone(), &after, 2));
        // The older execution ends first, and the newer one stays the one to wait for.
        old.fulfill(b("OLD"), &before, 1);
        assert!(cache.get(q, scope, FMT, &after, 2).is_none());
        let waiter = match cache.lease(q, scope, FMT, footprint.clone(), &after, 2) {
            LeaseOutcome::Wait(waiter) => waiter,
            other => panic!("expected Wait, got {}", outcome_name(&other)),
        };
        new.fulfill(b("NEW"), &after, 2);
        match waiter.wait(footprint) {
            WaitOutcome::Bytes(bytes) => assert_eq!(&*bytes, b"NEW"),
            WaitOutcome::Promoted(_) => panic!("the leader did not abandon"),
        }
        assert_eq!(cache.get(q, scope, FMT, &after, 2).as_deref(), Some(&b"NEW"[..]));
    }
    // Ending last, the older execution does not replace the newer answer.
    let cache = ResultCache::new();
    let old = lead(cache.lease(q, scope, FMT, bounded.clone(), &before, 1));
    let new = lead(cache.lease(q, scope, FMT, bounded.clone(), &after, 2));
    new.fulfill(b("NEW"), &after, 2);
    old.fulfill(b("OLD"), &before, 1);
    assert_eq!(cache.get(q, scope, FMT, &after, 2).as_deref(), Some(&b"NEW"[..]));
    // A write to a pod that the query does not read changes nothing for it.
    let cache = ResultCache::new();
    let _leader = lead(cache.lease(q, scope, FMT, bounded.clone(), &before, 1));
    let outcome = cache.lease(q, scope, FMT, bounded, &elsewhere, 2);
    assert_eq!(outcome_name(&outcome), "Wait");
}

/// A flush drops the bodies, and also what is still executing.
#[test]
fn clear_forgets_bodies_and_running_executions() {
    let cache = ResultCache::new();
    let scope = ScopeKey::unrestricted();
    let epochs = PodEpochs::default();
    let request = |q| cache.lease(q, scope, FMT, ReadFootprint::Unbounded, &epochs, 0);
    lead(request("ASK {}")).fulfill(b("BODY"), &epochs, 0);
    let running = lead(request("ASK { ?s ?p ?o }"));
    assert_eq!((cache.len(), cache.bytes_used(), cache.is_empty()), (1, 4, false));
    cache.clear();
    assert_eq!((cache.len(), cache.bytes_used(), cache.is_empty()), (0, 0, true));
    assert_eq!(outcome_name(&request("ASK {}")), "Lead");
    assert_eq!(&*running.fulfill(b("LATE"), &epochs, 0), b"LATE");
    assert!(cache.is_empty());
}

/// A promoted waiter can finish its own request, but cannot reclaim a detached slot.
#[test]
fn promotion_after_clear_or_replacement_cannot_publish() {
    for clear in [true, false] {
        let cache = ResultCache::new();
        let epochs = PodEpochs::default();
        let scope = ScopeKey::unrestricted();
        let q = "ASK {}";
        let request =
            |generation| cache.lease(q, scope, FMT, ReadFootprint::Unbounded, &epochs, generation);
        let old = lead(request(0));
        let LeaseOutcome::Wait(waiter) = request(0) else {
            panic!("expected a waiter");
        };
        drop(old);
        if clear {
            cache.clear();
        } else {
            lead(request(1)).fulfill(b("NEW"), &epochs, 1);
        }
        let WaitOutcome::Promoted(promoted) = waiter.wait(ReadFootprint::Unbounded) else {
            panic!("expected a successor");
        };
        promoted.fulfill(b("OLD"), &epochs, 0);
        if clear {
            assert!(cache.is_empty());
        } else {
            assert_eq!(cache.get(q, scope, FMT, &epochs, 1), Some(b("NEW")));
        }
    }
}

#[test]
fn abandoning_the_last_waiter_releases_the_slot() {
    let cache = ResultCache::new();
    let epochs = PodEpochs::default();
    let request = || {
        cache.lease(
            "ASK {}",
            ScopeKey::unrestricted(),
            FMT,
            ReadFootprint::Unbounded,
            &epochs,
            0,
        )
    };
    let leader = lead(request());
    let waiter = request();
    drop(leader);
    assert!(matches!(request(), LeaseOutcome::Wait(_)));
    drop(waiter);
    assert!(matches!(request(), LeaseOutcome::Lead(_)));
}

/// When a leader gives up, one of its waiters executes and the others wait for that one,
/// as do requests that arrive later.
#[test]
fn an_abandoned_lease_has_one_new_leader() {
    let cache = ResultCache::new();
    let scope = ScopeKey::unrestricted();
    let epochs = PodEpochs::default();
    let footprint = ReadFootprint::Unbounded;
    let request = || cache.lease("ASK {}", scope, FMT, footprint.clone(), &epochs, 0);
    let leader = lead(request());
    let waiters: Vec<_> = (0..8)
        .map(|_| match request() {
            LeaseOutcome::Wait(waiter) => waiter,
            other => panic!("expected Wait, got {}", outcome_name(&other)),
        })
        .collect();
    let executions = AtomicU64::new(0);
    thread::scope(|s| {
        for waiter in waiters {
            let (footprint, epochs) = (footprint.clone(), &epochs);
            let (request, executions) = (&request, &executions);
            s.spawn(move || {
                let bytes = match waiter.wait(footprint) {
                    WaitOutcome::Bytes(bytes) => bytes,
                    WaitOutcome::Promoted(guard) => {
                        executions.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(outcome_name(&request()), "Wait");
                        thread::sleep(std::time::Duration::from_millis(20));
                        guard.fulfill(b("SECOND"), epochs, 0)
                    }
                };
                assert_eq!(&*bytes, b"SECOND");
            });
        }
        drop(leader);
    });
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    assert_eq!(outcome_name(&request()), "Hit");
}

/// Byte-budget LRU: with a tiny budget, inserting past it evicts the
/// least-recently-used entry; a recently-touched entry survives.
#[test]
fn lru_eviction_under_byte_budget() {
    // Budget holds ~2 of these 100-byte bodies.
    let cache = ResultCache::with_config(CacheConfig {
        max_bytes: 250,
        max_entry_bytes: 200,
        rename_variables: false,
    });
    let epochs = PodEpochs::default();
    let scope = ScopeKey::unrestricted();
    let body = b(&"x".repeat(100));

    let insert = |q: &str| {
        if let LeaseOutcome::Lead(g) =
            cache.lease(q, scope, FMT, ReadFootprint::Pods(vec![]), &epochs, 0)
        {
            g.fulfill(body.clone(), &epochs, 0);
        }
    };

    insert("Q1");
    insert("Q2");
    // Touch Q1 so it is more-recently-used than Q2.
    assert!(cache.get("Q1", scope, FMT, &epochs, 0).is_some());
    // Insert Q3 → over budget (300 > 250) → evict the LRU, which is now Q2.
    insert("Q3");

    assert!(cache.get("Q1", scope, FMT, &epochs, 0).is_some(), "Q1 (recently used) survives");
    assert!(cache.get("Q3", scope, FMT, &epochs, 0).is_some(), "Q3 (just inserted) present");
    assert!(cache.get("Q2", scope, FMT, &epochs, 0).is_none(), "Q2 (LRU) was evicted");
    assert!(cache.stats().evictions >= 1);
    assert!(cache.bytes_used() <= 250, "never exceeds the byte budget");
}

/// The byte budget and the counters follow every way a body comes and goes.
#[test]
fn bytes_and_counters_are_exact() {
    let cache = ResultCache::with_config(CacheConfig {
        max_bytes: 100,
        max_entry_bytes: 60,
        rename_variables: false,
    });
    let scope = ScopeKey::unrestricted();
    let epochs = PodEpochs::default();
    let put = |q: &str, len: usize, generation| {
        let footprint = ReadFootprint::Unbounded;
        let guard = lead(cache.lease(q, scope, FMT, footprint, &epochs, generation));
        guard.fulfill(b(&"x".repeat(len)), &epochs, generation);
    };
    let has = |q: &str, generation| cache.get(q, scope, FMT, &epochs, generation).is_some();

    // The largest body and the full budget are allowed, one byte more is not.
    put("Q1", 60, 0);
    put("Q2", 40, 0);
    assert_eq!((cache.len(), cache.bytes_used()), (2, 100));
    put("Q3", 61, 0);
    put("Q3", 500, 0);
    assert_eq!((cache.len(), cache.bytes_used()), (2, 100));
    assert!(has("Q1", 0));
    // One byte over the budget: the least recently used body goes, and only that one.
    put("Q4", 1, 0);
    assert_eq!((cache.len(), cache.bytes_used()), (2, 61));
    assert!(has("Q1", 0) && !has("Q2", 0) && has("Q4", 0));
    // A stale body gives its bytes back, also when nothing replaces it.
    assert!(!has("Q1", 1));
    assert_eq!((cache.len(), cache.bytes_used()), (1, 1));
    // An answer can replace a body of the same key.
    let guard = lead(cache.lease("Q4", scope, FMT, ReadFootprint::Unbounded, &epochs, 1));
    guard.fulfill(b("four"), &epochs, 1);
    assert_eq!((cache.len(), cache.bytes_used()), (1, 4));

    let stats = cache.stats();
    assert_eq!(stats.hits, 3);
    // Five leases of keys without a body, and Q2 after it was evicted.
    assert_eq!(stats.misses, 6);
    assert_eq!(stats.stale, 2);
    assert_eq!(stats.inserts, 4);
    assert_eq!(stats.evictions, 1);
    assert_eq!(stats.admission_rejects, 2);
}

/// A body that no budget can hold is refused, and nothing is evicted for it.
#[test]
fn a_body_over_the_whole_budget_is_not_admitted() {
    let cache = ResultCache::with_config(CacheConfig {
        max_bytes: 10,
        max_entry_bytes: 60,
        rename_variables: false,
    });
    let scope = ScopeKey::unrestricted();
    let epochs = PodEpochs::default();
    for (q, len, held) in [("Q1", 10, 10), ("Q2", 11, 10), ("Q3", 9, 9), ("Q4", 2, 2)] {
        let guard = lead(cache.lease(q, scope, FMT, ReadFootprint::Unbounded, &epochs, 0));
        guard.fulfill(b(&"x".repeat(len)), &epochs, 0);
        assert_eq!(cache.bytes_used(), held, "after {q}");
    }
    assert_eq!(cache.stats().admission_rejects, 1);
}

/// The renaming form is a choice of the caller, off by default.
#[test]
fn renamed_variables_share_an_entry_only_when_asked() {
    assert!(!CacheConfig::default().rename_variables);
    let scope = ScopeKey::unrestricted();
    let epochs = PodEpochs::default();
    for rename_variables in [false, true] {
        let cache = ResultCache::with_config(CacheConfig { rename_variables, ..CacheConfig::default() });
        let guard = lead(cache.lease("ASK { ?a ?b ?c }", scope, FMT, ReadFootprint::Unbounded, &epochs, 0));
        guard.fulfill(b("true"), &epochs, 0);
        let other = cache.get("ASK { ?x ?y ?z }", scope, FMT, &epochs, 0);
        assert_eq!(other.is_some(), rename_variables);
    }
}

#[test]
fn default_bounds() {
    let config = CacheConfig::default();
    assert_eq!((config.max_bytes, config.max_entry_bytes), (67_108_864, 262_144));
}

/// Admission: a body larger than `max_entry_bytes` is never cached (oversize /
/// streaming results, §6.3) — but the bytes are still returned to the caller.
#[test]
fn oversize_body_is_not_admitted() {
    let cache = ResultCache::with_config(CacheConfig {
        max_bytes: 1_000_000,
        max_entry_bytes: 64,
        rename_variables: false,
    });
    let epochs = PodEpochs::default();
    let scope = ScopeKey::unrestricted();
    let big = b(&"y".repeat(1000)); // > 64

    let returned = match cache.lease(
        "BIG",
        scope,
        FMT,
        ReadFootprint::Pods(vec![]),
        &epochs,
        0,
    ) {
        LeaseOutcome::Lead(g) => g.fulfill(big.clone(), &epochs, 0),
        other => panic!("expected Lead, got {}", outcome_name(&other)),
    };
    // Caller still got the bytes...
    assert_eq!(returned.len(), 1000);
    // ...but nothing was retained.
    assert!(cache.is_empty(), "oversize body must not be admitted");
    assert_eq!(cache.stats().admission_rejects, 1);
    assert!(cache.get("BIG", scope, FMT, &epochs, 0).is_none());
}

/// The result format is part of the key: the same query in two media is two bodies.
#[test]
fn format_is_part_of_the_key() {
    let cache = ResultCache::new();
    let epochs = PodEpochs::default();
    let scope = ScopeKey::unrestricted();
    let q = "SELECT * WHERE { ?s ?p ?o }";

    if let LeaseOutcome::Lead(g) =
        cache.lease(q, scope, FMT, ReadFootprint::Pods(vec![]), &epochs, 0)
    {
        g.fulfill(b("JSON"), &epochs, 0);
    }
    // A different format misses (it would be a different serialization).
    assert!(cache.get(q, scope, "text/csv", &epochs, 0).is_none());
    assert!(cache.get(q, scope, FMT, &epochs, 0).is_some());
}

/// Canonicalization: whitespace-only differences hit the same entry (label-safe
/// default).
#[test]
fn whitespace_variants_hit_same_entry() {
    let cache = ResultCache::new();
    let epochs = PodEpochs::default();
    let scope = ScopeKey::unrestricted();

    if let LeaseOutcome::Lead(g) = cache.lease(
        "SELECT ?x WHERE { ?x ?p ?o }",
        scope,
        FMT,
        ReadFootprint::Pods(vec![]),
        &epochs,
        0,
    ) {
        g.fulfill(b("R"), &epochs, 0);
    }
    // Reindented / re-spaced form of the SAME query hits.
    assert!(
        cache
            .get("SELECT   ?x\nWHERE {\t?x ?p ?o }", scope, FMT, &epochs, 0)
            .is_some(),
        "whitespace-normalized query must hit the same entry"
    );
}

fn outcome_name(o: &LeaseOutcome) -> &'static str {
    match o {
        LeaseOutcome::Hit(_) => "Hit",
        LeaseOutcome::Lead(_) => "Lead",
        LeaseOutcome::Wait(_) => "Wait",
    }
}
