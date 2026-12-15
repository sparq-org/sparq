//! Worker for scripts/bench/lws-history-put.py. Build the same source on both revisions.

#[cfg(all(feature = "embedded-sparq", not(target_arch = "wasm32")))]
#[tokio::main(flavor = "current_thread")]
async fn main() {
    use bytes::Bytes;
    use sparq_lws_core::store::{
        history::HistoryConfig, CompositeStore, EmbeddedSparqClient, InMemoryBlobStore, Store,
    };
    use std::io::{self, BufRead};
    use std::time::Instant;

    let resources: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let retained: usize = std::env::args().nth(2).unwrap().parse().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let index = EmbeddedSparqClient::open_or_create(&dir.path().join("index")).unwrap();
    let store = CompositeStore::new(index, InMemoryBlobStore::new())
        .with_history(HistoryConfig {
            versions: true,
            // Each timed PUT has room to retain the old state without reclaiming blobs.
            versions_max: retained + 1,
            ..Default::default()
        })
        .unwrap();
    let resource = |i| format!("https://pod.example/item-{i}");
    for i in 0..resources {
        for state in 0..=retained {
            store
                .write(&resource(i), Bytes::from(state.to_string()), "text/plain")
                .await
                .unwrap();
        }
    }
    assert_eq!(
        store.versions(None).await.unwrap().len(),
        resources * retained
    );
    println!("ready");
    for line in io::stdin().lock().lines() {
        let i = line.unwrap().parse::<usize>().unwrap();
        assert!(i < resources);
        let iri = resource(i);
        let start = Instant::now();
        store
            .write(&iri, Bytes::from_static(b"next"), "text/plain")
            .await
            .unwrap();
        let ns = start.elapsed().as_nanos();
        let versions = store.versions(Some(&iri)).await.unwrap();
        assert_eq!(versions.len(), retained + 1);
        for (state, entry) in versions.iter().enumerate() {
            assert_eq!(entry.original, iri);
            assert_eq!(entry.order, state as u64 + 1);
            assert_eq!(
                store.read_at(&entry.member, &entry.meta).await.unwrap(),
                state.to_string()
            );
        }
        assert_eq!(store.read(&iri).await.unwrap().body, "next");
        println!("{ns}");
    }
}

#[cfg(any(not(feature = "embedded-sparq"), target_arch = "wasm32"))]
fn main() {
    panic!("history_put requires a native build with embedded-sparq");
}
