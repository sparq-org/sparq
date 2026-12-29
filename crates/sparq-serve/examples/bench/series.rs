//! Keep graph construction and all answer checks outside the clock.

use sparq_core::{Graph, GraphSnapshot};
use sparq_serve::{GenerationRing, PodId, RingConfig};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Snapshot = Arc<GraphSnapshot>;
type Ring = GenerationRing<Snapshot>;

const RETAIN: usize = 4;
const HISTORY: usize = 16;
const PUBLISHES: usize = 20_000;
const REBUILDS: usize = 256;

fn snapshots() -> Vec<Snapshot> {
    let mut nt = String::new();
    (0..8)
        .map(|i| {
            nt.push_str(&format!("<urn:s{i}> <urn:p> <urn:o> .\n"));
            Arc::new(Graph::load_str(&nt, "ntriples").unwrap().snapshot())
        })
        .collect()
}

fn publish(ring: &Ring, snapshots: &[Snapshot], pods: &[PodId], next: usize) {
    // Full cycles must end on a different snapshot from the initial seed.
    let slot = (next - 1) % snapshots.len();
    ring.publish(snapshots[slot].clone(), [pods[slot].clone()]);
}

// Replay the same history into a fresh ring, including eviction at capacity.
fn rebuild(snapshots: &[Snapshot], pods: &[PodId]) -> Ring {
    let config = RingConfig {
        retain: RETAIN,
        ..RingConfig::default()
    };
    let ring = Ring::with_config(snapshots[0].clone(), config);
    for next in 1..=HISTORY {
        publish(&ring, snapshots, pods, next);
    }
    ring
}

fn check(ring: &Ring, pods: &[PodId], last: usize) {
    let current = ring.current();
    assert_eq!(current.number(), last as u64, "current generation");
    assert_eq!(current.snapshot().len(), 8, "current snapshot");
    assert_eq!(current.epochs().len(), 8);
    for pod in pods {
        assert_eq!(current.epochs().epoch(pod), (last / 8) as u64, "pod epoch");
    }
    let first = last - RETAIN;
    assert_eq!(ring.oldest_retained(), first as u64);
    assert!(ring.at((first - 1) as u64).is_none());
    for n in first..=last {
        let generation = ring.at(n as u64).expect("missing retained generation");
        assert_eq!(generation.number(), n as u64);
        assert_eq!(
            generation.snapshot().len(),
            (n - 1) % 8 + 1,
            "retained snapshot"
        );
    }
}

fn median_ns(operations: usize, mut batch: impl FnMut() -> Duration) -> f64 {
    batch();
    let mut samples: [_; 5] = std::array::from_fn(|_| batch());
    samples.sort_unstable();
    samples[2].as_secs_f64() * 1e9 / operations as f64
}

fn publish_series(snapshots: &[Snapshot], pods: &[PodId]) -> f64 {
    median_ns(PUBLISHES, || {
        let ring = rebuild(snapshots, pods);
        let start = Instant::now();
        for n in HISTORY + 1..=HISTORY + PUBLISHES {
            publish(&ring, snapshots, pods, n);
        }
        let elapsed = start.elapsed();
        check(&ring, pods, HISTORY + PUBLISHES);
        elapsed
    })
}

fn rebuild_series(snapshots: &[Snapshot], pods: &[PodId]) -> f64 {
    median_ns(REBUILDS, || {
        let mut rings = Vec::with_capacity(REBUILDS);
        let start = Instant::now();
        for _ in 0..REBUILDS {
            rings.push(rebuild(snapshots, pods));
        }
        let elapsed = start.elapsed();
        assert_eq!(rings.len(), REBUILDS);
        for ring in &rings {
            check(ring, pods, HISTORY);
        }
        elapsed
    })
}

pub(super) fn run(pods: &[PodId]) {
    let snapshots = snapshots();
    let publish_ns = publish_series(&snapshots, pods);
    let rebuild_ns = rebuild_series(&snapshots, pods);
    println!("serve_publish_ns\tns/publish\t{publish_ns}");
    println!("serve_ring_rebuild_ns\tns/rebuild\t{rebuild_ns}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pods() -> Vec<PodId> {
        (0..8).map(|i| PodId::from(format!("pod{i}"))).collect()
    }

    #[test]
    fn full_cycles_advance_each_pod_and_evict_old_generations() {
        run(&pods());
    }

    #[test]
    #[should_panic(expected = "current generation")]
    fn dropped_publish() {
        let snapshots = snapshots();
        let pods = pods();
        let ring = rebuild(&snapshots, &pods);
        for next in 17..24 {
            publish(&ring, &snapshots, &pods, next);
        }
        check(&ring, &pods, 24);
    }

    #[test]
    #[should_panic(expected = "current snapshot")]
    fn stale_published_snapshot() {
        let mut snapshots = snapshots();
        snapshots.swap(0, 7);
        publish_series(&snapshots, &pods());
    }

    #[test]
    #[should_panic(expected = "retained snapshot")]
    fn wrong_count_in_rebuilt_history() {
        let mut history = snapshots();
        history.swap(5, 6);
        rebuild_series(&history, &pods());
    }
}
