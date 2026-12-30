//! Interleave real LWS requests at the boundaries between index and blob calls.
use super::*;
use crate::{
    lws::{
        resources,
        test_store::{body_json, call, request},
        Agent, LwsConfig, LwsState, LWS_JSON,
    },
    store::{
        BackendCounters, CompositeStore, CountingBlobStore, CountingSparqClient, InMemoryBlobStore,
        InMemorySparqClient, InMemoryStoreLimits, SparqClient,
    },
};
use std::sync::Arc;
use tokio::time::timeout;

const BASE: &str = "https://pod.example";
const DIR: &str = "https://pod.example/tree/";
const NESTED: &str = "https://pod.example/tree/nested/";
const FILE: &str = "https://pod.example/tree/nested/note";
const TRASH: &str = "/.lws/trash/";

type TestStore<S> = CompositeStore<CountingSparqClient<S>, CountingBlobStore<InMemoryBlobStore>>;

async fn fixture<S: SparqClient + 'static>(
    index: S,
) -> (LwsState<TestStore<S>>, Arc<BackendCounters>) {
    let counters = BackendCounters::new();
    let blobs = InMemoryBlobStore::with_limits(InMemoryStoreLimits::new(1 << 20, 14));
    let store = CompositeStore::new(
        CountingSparqClient::new(index, counters.clone()),
        CountingBlobStore::new(blobs, counters.clone()),
    )
    .with_history(history::HistoryConfig {
        versions: true,
        trash: true,
        trash_retention: std::time::Duration::ZERO,
        ..Default::default()
    })
    .unwrap();
    let mut cfg = LwsConfig::new(BASE);
    cfg.open = true;
    let state = LwsState::new(store, cfg).await.unwrap();
    for (parent, uri) in [(state.cfg.storage().as_str(), DIR), (DIR, NESTED)] {
        state
            .store
            .create_in_container(parent, uri, Bytes::new(), LWS_JSON)
            .await
            .unwrap();
    }
    state
        .store
        .create_in_container(NESTED, FILE, Bytes::from_static(b"one"), "text/plain")
        .await
        .unwrap();
    state
        .store
        .write(FILE, Bytes::from_static(b"two"), "text/plain")
        .await
        .unwrap();
    for uri in [DIR, NESTED, FILE] {
        state
            .put_resource_meta(uri, &Default::default())
            .await
            .unwrap();
    }
    (state, counters)
}

async fn trash<S: Store + 'static>(state: &LwsState<S>) -> TrashEntry {
    let delete = request(Method::DELETE, "/tree/", &[("depth", "infinity")], "");
    let r = resources::handle(state, &delete, &Agent::anonymous()).await;
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    state.store.trash_entries().await.unwrap().remove(0)
}

fn path(entry: &TrashEntry) -> String {
    format!(
        "{TRASH}{}",
        entry.member.strip_prefix(history::TRASH).unwrap()
    )
}

async fn remove<S: Store + 'static>(state: &LwsState<S>, entry: &TrashEntry, restore: bool) {
    let member = path(entry);
    if restore {
        let body = json!({"restore": format!("{BASE}{member}")}).to_string();
        let r = call(state, "POST", TRASH, None, &body).await;
        assert_eq!(r.status(), StatusCode::CREATED);
    } else {
        let r = call(state, "DELETE", &member, None, "").await;
        assert_eq!(r.status(), StatusCode::NO_CONTENT);
    }
}

async fn folder_listing<S: SparqClient + 'static>(index: S, suffix: &str) {
    let (state, counters) = fixture(index).await;
    for restore in [true, false] {
        let entry = trash(&state).await;
        let folder = format!("{}{suffix}", path(&entry));
        let read = || call(&state, "GET", &folder, None, "");
        let before = body_json(read().await).await;
        assert_eq!(before["totalItems"], 1);
        let key = format!("{}{suffix}", entry.member);
        let (entered, resume) = counters.pause_next("index.list_children", &key);
        let change = async {
            timeout(HISTORY_SWEEP_TIMEOUT, entered)
                .await
                .unwrap()
                .unwrap();
            remove(&state, &entry, restore).await;
            resume.send(()).unwrap();
        };
        let (r, ()) = tokio::join!(read(), change);
        match r.status() {
            StatusCode::OK => assert_eq!(body_json(r).await, before),
            status => assert_eq!(status, StatusCode::NOT_FOUND),
        }
        assert_eq!(read().await.status(), StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn folder_listing_memory() {
    for suffix in ["", "nested/"] {
        folder_listing(InMemorySparqClient::new(), suffix).await;
    }
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn folder_listing_embedded() {
    for suffix in ["", "nested/"] {
        folder_listing(
            crate::store::EmbeddedSparqClient::in_memory().unwrap(),
            suffix,
        )
        .await;
    }
}

async fn version_listing<S: SparqClient + 'static>(index: S) {
    let (state, counters) = fixture(index).await;
    let old = state.store.versions(Some(FILE)).await.unwrap().remove(0);
    let live = state.store.meta(FILE).await.unwrap().unwrap();
    let both = vec![
        (
            format!(
                "{BASE}/.lws/versions/{}",
                old.member.strip_prefix(history::VERSIONS).unwrap()
            ),
            old.meta.etag,
        ),
        (FILE.to_string(), live.etag),
    ];
    let path = format!("/.lws/versions/?resource={FILE}");
    let read = || async {
        let r = call(&state, "GET", &path, None, "").await;
        assert_eq!(r.status(), StatusCode::OK);
        let listing = body_json(r).await;
        let items = listing["items"].as_array().unwrap();
        assert_eq!(listing["totalItems"], items.len());
        items
            .iter()
            .map(|i| {
                (
                    i["id"].as_str().unwrap().to_owned(),
                    i["etag"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(read().await, both);
    let mut entry = None;
    for restore in [false, true] {
        // Open mode does no metadata lookup for authorization. The GET reaches
        // this call after reading retained versions and before reading live state.
        let (entered, resume) = counters.pause_next("index.get_meta", FILE);
        let change = async {
            timeout(HISTORY_SWEEP_TIMEOUT, entered)
                .await
                .unwrap()
                .unwrap();
            let mut write = std::pin::pin!(async {
                if restore {
                    remove(&state, entry.as_ref().unwrap(), true).await;
                } else {
                    entry = Some(trash(&state).await);
                }
            });
            // Run the writer until it queues behind the GET, or completes if
            // the GET left the resource unlocked.
            let locked = state.locks.try_lock(FILE).is_none();
            tokio::select! {
                () = &mut write => resume.send(()).unwrap(),
                () = async {
                    while state.locks.try_read(FILE).is_some() {
                        tokio::task::yield_now().await;
                    }
                }, if locked => {
                    resume.send(()).unwrap();
                    write.await;
                }
            }
        };
        let (during, ()) = tokio::join!(read(), change);
        let empty = Vec::new();
        let (before, after) = if restore {
            (&empty, &both)
        } else {
            (&both, &empty)
        };
        assert_eq!(&during, before);
        assert_eq!(&read().await, after);
    }
}

#[tokio::test]
async fn version_listing_memory() {
    version_listing(InMemorySparqClient::new()).await;
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn version_listing_embedded() {
    version_listing(crate::store::EmbeddedSparqClient::in_memory().unwrap()).await;
}

#[derive(Clone, Copy)]
enum Purge {
    Complete,
    Disconnect,
    SweepTimeout,
}

async fn purge_admission<S: SparqClient + Clone + 'static>(
    index: S,
    mode: Purge,
) -> Vec<StatusCode> {
    let (mut state, counters) = fixture(index.clone()).await;
    let entry = trash(&state).await;
    let before = index.referenced_blob_keys().await.unwrap();
    let file = format!("{}nested/note", entry.member);
    let first = index.get_meta(&file).await.unwrap().blob_key;
    let sweep = || {
        state
            .store
            .sweep_history(crate::clock::now(), HISTORY_SWEEP_BATCH)
    };
    if matches!(mode, Purge::Complete) {
        remove(&state, &entry, false).await;
    } else {
        let (entered, _resume) = counters.pause_next("blob.delete", &first);
        match mode {
            Purge::Disconnect => {
                tokio::select! {
                    () = remove(&state, &entry, false) => panic!("DELETE missed the first blob"),
                    result = timeout(HISTORY_SWEEP_TIMEOUT, entered) => result.unwrap().unwrap(),
                }
            }
            Purge::SweepTimeout => {
                let mut pass = std::pin::pin!(timeout(HISTORY_SWEEP_TIMEOUT, sweep()));
                tokio::select! {
                    result = &mut pass => panic!("sweep missed the first blob: {result:?}"),
                    result = entered => result.unwrap(),
                }
                tokio::time::pause();
                tokio::time::advance(HISTORY_SWEEP_TIMEOUT).await;
                assert!(pass.await.is_err());
                tokio::time::resume();
            }
            Purge::Complete => unreachable!(),
        }
        assert!(state.store.trash_entries().await.unwrap().is_empty());
        let remaining = index.referenced_blob_keys().await.unwrap();
        let retired = before
            .difference(&remaining)
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(
            retired.len(),
            7,
            "three resources, their metadata and a version"
        );
        let pending = index.reclaiming().await.unwrap();
        assert_eq!(
            pending
                .into_iter()
                .collect::<std::collections::HashSet<_>>(),
            retired
        );
        if matches!(mode, Purge::SweepTimeout) {
            assert_eq!(sweep().await.unwrap(), 0, "the trash entry is already gone");
            assert!(index.reclaiming().await.unwrap().is_empty());
        }
    }
    let store = (*state.store).clone();
    let cfg = state.cfg.clone();
    drop(state);
    store.lifecycle().wait_for_release("subtree purge").await;
    state = LwsState::new(store, cfg).await.unwrap();
    assert!(index.reclaiming().await.unwrap().is_empty());
    let mut admitted = Vec::new();
    for _ in 0..3 {
        let create = request(Method::POST, "/", &[("content-type", "text/plain")], "new");
        let r = resources::handle(&state, &create, &Agent::anonymous()).await;
        admitted.push(r.status());
    }
    admitted
}

async fn interrupted_purge<S: SparqClient + Clone + 'static>(new: impl Fn() -> S) {
    let control = purge_admission(new(), Purge::Complete).await;
    assert_eq!(control, [StatusCode::CREATED; 3]);
    for mode in [Purge::Disconnect, Purge::SweepTimeout] {
        assert_eq!(purge_admission(new(), mode).await, control);
    }
}

#[tokio::test]
async fn interrupted_purge_memory() {
    interrupted_purge(InMemorySparqClient::new).await;
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn interrupted_purge_embedded() {
    interrupted_purge(|| crate::store::EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn slow_reclaim<S: SparqClient + Clone + 'static>(index: S) {
    let (state, counters) = fixture(index.clone()).await;
    let entry = trash(&state).await;
    // Stop at the purge commit, leaving every blob awaiting deletion.
    let tree = history::Subtree::retained(&state.store, entry)
        .await
        .unwrap();
    index
        .change_subtree(&tree, history::SubtreeOp::Purge)
        .await
        .unwrap();
    let mut pending = index.reclaiming().await.unwrap();
    pending.sort_unstable();
    let slow = &pending[0];
    let sweep = |limit| state.store.sweep_history(crate::clock::now(), limit);
    for attempt in 0..3 {
        let other = format!("{BASE}/other");
        state
            .store
            .write(&other, Bytes::from_static(b"other"), "text/plain")
            .await
            .unwrap();
        let member = state
            .store
            .trash_resource(
                &other,
                None,
                history::TrashFields {
                    original: other.clone(),
                    trashed_at: std::time::UNIX_EPOCH,
                    deleted_by: None,
                    deleter_could_read: false,
                    rules: None,
                },
            )
            .await
            .unwrap();
        let (entered, _resume) = counters.pause_next("blob.delete", slow);
        let mut pass = std::pin::pin!(timeout(HISTORY_SWEEP_TIMEOUT, sweep(HISTORY_SWEEP_BATCH)));
        tokio::select! {
            result = &mut pass => panic!("missed pending key: {result:?}"),
            result = entered => result.unwrap(),
        }
        assert!(state.store.trash_entry(&member).await.unwrap().is_none());
        // Leave this delete blocked past the retry budget, within the worker deadline.
        tokio::time::pause();
        tokio::time::advance(HISTORY_SWEEP_TIMEOUT / 2).await;
        let result = pass.await;
        tokio::time::resume();
        assert_eq!(result.expect("worker deadline").unwrap(), 1);
        let remaining = index.reclaiming().await.unwrap();
        if attempt == 0 {
            // The first key used up the entire cleanup budget.
            assert_eq!(remaining.len(), pending.len());
            // With room for only one retry, start after the stalled key.
            let (entered, _resume) = counters.pause_next("blob.delete", slow);
            tokio::select! {
                _ = entered => panic!("retried the slow key ahead of its neighbours"),
                result = sweep(1) => assert_eq!(result.unwrap(), 0),
            }
            let remaining = index.reclaiming().await.unwrap();
            assert_eq!(remaining.len(), pending.len() - 1);
            assert!(remaining.contains(slow));
            assert!(!remaining.contains(&pending[1]));
        } else {
            assert_eq!(remaining, std::slice::from_ref(slow));
        }
    }
    assert_eq!(sweep(HISTORY_SWEEP_BATCH).await.unwrap(), 0);
    assert!(index.reclaiming().await.unwrap().is_empty());
}

#[tokio::test]
async fn slow_reclaim_memory() {
    slow_reclaim(InMemorySparqClient::new()).await;
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn slow_reclaim_embedded() {
    slow_reclaim(crate::store::EmbeddedSparqClient::in_memory().unwrap()).await;
}
