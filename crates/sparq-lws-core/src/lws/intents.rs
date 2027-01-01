//! Durable intents: what a multi-step change would have to put back, stored before its first
//! store step and cleared once its outcome is settled. A change that a process stop cuts short
//! (mid-change, or mid-rollback) is put back when the server next starts, before it serves
//! anything.
//!
//! A [`Journal`](super::Journal) stages what each resource it will change holds now, and before
//! its first step stores that as an intent: for each resource, the state to put it back to.
//! Putting a resource back to the state it was staged in is idempotent, so the intent may name
//! steps that never ran. The intent is cleared once the change is kept, or once it is put back;
//! until it is cleared, the change's locks are held (and, after a failure, its resources are set
//! aside), so no later write to those resources can happen while it stands. That is what makes
//! replaying it at start safe: nothing newer than it can be overwritten.
//!
//! Intents are stored as members of a container whose IRI is outside the storage (a `urn:`), so
//! no request can name them, and no listing shows them.

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::time::{Duration, UNIX_EPOCH};

use super::{Kept, LwsState, Undo};
use crate::error::ServerError;
use crate::store::Store;

const JSON: &str = "application/json";

/// How many times a start asks the store what it needs to sweep before it fails.
const TRIES: u32 = 3;

/// `ask` until it succeeds, at most [`TRIES`] times, waiting longer before each try: the last
/// failure if none does.
async fn retried<T, F, A>(mut ask: A) -> Result<T, ServerError>
where
    A: FnMut() -> F,
    F: std::future::Future<Output = Result<T, ServerError>>,
{
    let mut wait = Duration::from_millis(50);
    for _ in 1..TRIES {
        match ask().await {
            Ok(v) => return Ok(v),
            Err(_) => {
                tokio::time::sleep(wait).await;
                wait *= 4;
            }
        }
    }
    ask().await
}

/// What the IRI of every intents container starts with.
pub(crate) const PREFIX: &str = "urn:x-sparq-lws:intents:";

/// The container the intents of the storage `storage` are kept in.
pub(crate) fn container(storage: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(storage.as_bytes());
    let id: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
    format!("{PREFIX}{id}/")
}

/// A record as it is to be put back, with the validators the store keeps: the bytes the store
/// holds for it (`blob`, see [`Store::hold`]), with, for a metadata record, those bytes too; or,
/// as an intent stored before the store held bytes reads, the bytes alone.
#[derive(Serialize, Deserialize)]
struct Prior {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blob: Option<String>,
    content_type: String,
    etag: String,
    modified: Option<(u64, u32)>,
    #[serde(default)]
    append_seq: u64,
}

impl Prior {
    fn of(kept: &Kept) -> Self {
        let (blob, meta) = match kept {
            Kept::Held { meta, .. } => (Some(meta.blob_key.clone()), meta),
            Kept::Copied { meta, .. } => (None, meta),
        };
        Self {
            body: kept.body().map(|b| super::jose::b64url(b)),
            blob,
            content_type: meta.content_type.clone(),
            etag: meta.etag.clone(),
            append_seq: meta.append_seq,
            modified: meta.last_modified.and_then(|t| {
                let d = t.duration_since(UNIX_EPOCH).ok()?;
                Some((d.as_secs(), d.subsec_nanos()))
            }),
        }
    }

    fn into_kept(self) -> Option<Kept> {
        let body = match &self.body {
            Some(b) => Some(Bytes::from(super::jose::b64url_decode(b)?)),
            None => None,
        };
        let mut meta = crate::store::ResourceMeta {
            content_type: self.content_type,
            blob_key: String::new(),
            etag: self.etag,
            append_seq: self.append_seq,
            last_modified: self.modified.map(|(s, n)| UNIX_EPOCH + Duration::new(s, n)),
        };
        Some(match self.blob {
            Some(blob) => {
                meta.blob_key = blob;
                Kept::Held { meta, peek: body }
            }
            None => Kept::Copied { body: body?, meta },
        })
    }
}

/// One resource of an intent: the [`Undo`] that puts it back, as stored.
#[derive(Serialize, Deserialize)]
#[serde(tag = "put")]
enum Step {
    /// A key (a resource, or a resource's metadata) put back in place, or removed.
    Restore { key: String, prior: Option<Prior> },
    /// A member removed from its container, recreated in it unless it is there.
    Recreate {
        iri: String,
        parent: Option<String>,
        prior: Prior,
    },
    /// A member that may have been created, removed from its container.
    Remove { iri: String, parent: String },
}

impl Step {
    fn of(undo: &Undo) -> Option<Self> {
        Some(match undo {
            Undo::Restore { key, prior } => Step::Restore {
                key: key.clone(),
                prior: prior.as_ref().map(Prior::of),
            },
            Undo::Recreate { iri, parent, kept } => Step::Recreate {
                iri: iri.clone(),
                parent: parent.clone(),
                prior: Prior::of(kept),
            },
            Undo::Remove { iri, parent } => Step::Remove {
                iri: iri.clone(),
                parent: parent.clone(),
            },
            Undo::Fence { .. }
            | Undo::Locked { .. }
            | Undo::Forget { .. }
            | Undo::Resolve { .. } => return None,
        })
    }

    fn into_undo(self) -> Option<Undo> {
        Some(match self {
            Step::Restore { key, prior } => Undo::Restore {
                key,
                prior: match prior {
                    Some(p) => Some(p.into_kept()?),
                    None => None,
                },
            },
            Step::Recreate { iri, parent, prior } => Undo::Recreate {
                iri,
                parent,
                kept: prior.into_kept()?,
            },
            Step::Remove { iri, parent } => Undo::Remove { iri, parent },
        })
    }
}

/// An intent as stored: its steps in the order they are applied.
#[derive(Serialize, Deserialize)]
struct Stored {
    steps: Vec<Step>,
    /// Containers whose modification time is still to be moved on for a change that was kept
    /// (see [`super::Journal::commit`]): the intent is cleared once it is.
    #[serde(default)]
    touch: Vec<String>,
}

/// Store the intent to apply `undo` (in this order) as `record`, a new member of the intents
/// container, or replace it when `existing`.
pub(crate) async fn store<S: Store>(
    state: &LwsState<S>,
    record: &str,
    existing: bool,
    undo: &[&Undo],
    touch: &[String],
) -> Result<(), ServerError> {
    let stored = Stored {
        steps: undo.iter().filter_map(|u| Step::of(u)).collect(),
        touch: touch.to_vec(),
    };
    let body = Bytes::from(
        serde_json::to_vec(&stored).map_err(|e| ServerError::Storage(format!("intent: {e}")))?,
    );
    if existing {
        state.store.write(record, body, JSON).await.map(drop)
    } else {
        let container = container(&state.cfg.storage());
        state
            .store
            .create_in_container(&container, record, body, JSON)
            .await
            .map(drop)
    }
}

/// A new intent's IRI, in the container of `storage`.
pub(crate) fn mint(storage: &str) -> String {
    format!("{}{}", container(storage), super::jose::random_id())
}

/// Whether the intent `record` says its change was kept: it is gone (cleared), or names only
/// containers to touch. An intent that cannot be read is an error, to try again.
pub(crate) async fn kept<S: Store>(store: &S, record: &str) -> Result<bool, ServerError> {
    match store.read(record).await {
        Ok(r) => {
            let stored: Stored = serde_json::from_slice(&r.body)
                .map_err(|e| ServerError::Storage(format!("intent {record}: {e}")))?;
            Ok(stored.steps.is_empty())
        }
        Err(ServerError::NotFound) => Ok(true),
        Err(e) => Err(e),
    }
}

/// Remove the intent `record`; absent is fine. Its membership goes in the same step. `within`
/// bounds the wait for an unsettled removal's fence, as for [`super::records::delete_record`].
pub(crate) async fn clear<S: Store>(
    store: &S,
    record: &str,
    within: Option<std::time::Duration>,
) -> Result<(), ServerError> {
    let container = record.rfind('/').map_or(record, |i| &record[..=i]);
    super::records::delete_record(store, record, container, within).await
}

/// Settle every intent a process stop left, when the server starts and before it serves
/// anything: a change cut short is put back, and a kept change's container is touched. Every
/// intent is read first: one that cannot be read is an error, and then nothing has been changed
/// or started (the server does not start over a change it cannot put back). Only then is each
/// settled; what cannot be put back after a few tries is set aside: hidden (its resources answer
/// `503`), and returned, for the caller to put back in the background
/// ([`LwsState::settle_hidden`]) once nothing else in its start can fail.
pub(crate) async fn recover<S: Store + 'static>(
    state: &LwsState<S>,
) -> Result<super::Hidden, String> {
    let container = container(&state.cfg.storage());
    let store = &state.store;
    if !store
        .exists(&container)
        .await
        .map_err(|e| format!("intents: {e}"))?
    {
        store
            .write(&container, Bytes::new(), JSON)
            .await
            .map_err(|e| format!("intents: {e}"))?;
    }
    let records = store
        .list_children(&container)
        .await
        .map_err(|e| format!("intents: {e}"))?;
    let mut read = Vec::new();
    for record in records {
        let record = record.as_str().to_string();
        let unreadable =
            |why: String| format!("the change recorded at {record} cannot be put back: {why}");
        let body = match store.read(&record).await {
            Ok(r) => r.body,
            // Listed, but gone since: cleared already.
            Err(ServerError::NotFound) => continue,
            Err(e) => return Err(unreadable(e.to_string())),
        };
        let stored: Stored =
            serde_json::from_slice(&body).map_err(|e| unreadable(e.to_string()))?;
        let undo = stored
            .steps
            .into_iter()
            .map(Step::into_undo)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| unreadable("a body is not base64, or is missing".into()))?;
        read.push((record, undo, stored.touch));
    }
    // Every hold a change took, whether or not its intent names the bytes (a change that
    // staged one resource twice holds its own bytes from between, which nothing puts back): all
    // of them go once the change is put back.
    let left_held = retried(|| store.holds())
        .await
        .map_err(|e| format!("the holds a stop left cannot be listed: {e}"))?;
    // Changes cut short are put back first: one may restore a container's metadata from
    // before a kept change's touch, which must then come after it.
    let mut set_aside = Vec::new();
    let mut touches = Vec::new();
    for (record, undo, touch) in read {
        if undo.is_empty() {
            touches.push((record, touch));
            continue;
        }
        let iris = super::iris_of(&undo);
        let mut held = super::holds_of(&undo);
        for (_, meta) in left_held.iter().filter(|(holder, _)| *holder == record) {
            if !held.iter().any(|(_, m)| m.blob_key == meta.blob_key) {
                held.push((record.clone(), meta.clone()));
            }
        }
        let holds = super::Holding {
            holder: record.clone(),
            held,
        };
        let forget = Undo::Forget {
            record: record.clone(),
            iris,
        };
        let left = match super::settle_at_start(store, undo).await {
            None => super::settle_at_start(store, vec![forget]).await,
            Some(mut left) => {
                left.0.push(forget);
                Some(left)
            }
        };
        // What is set aside keeps every hold its intent names, released once it is settled.
        match left {
            Some(mut left) => {
                left.2 = holds;
                set_aside.push(left);
            }
            None => holds.release(state).await,
        }
    }
    // This storage's holds no change still needs: each holder is an intent's IRI, so a hold
    // whose intent is gone, or says its change was kept, is nobody's (a change kept, or put
    // back, before its holds were released; a journal cut short before its intent was stored).
    // Another storage's holds over the same backends are its own start's to sweep. Each is
    // withdrawn alone: its bytes, once no record names them, are the reconciler's to collect.
    // This sweep is the only one that finds holds a stop left (the maintenance sweeper only
    // retries releases it is given), so the start fails unless the holds can be listed and
    // each holder's intent looked up. A release that fails is tried again by the sweeper,
    // unless its wait list is full: then the start fails too, so that no hold is dropped.
    let held = retried(|| store.holds())
        .await
        .map_err(|e| format!("the holds a stop left cannot be listed: {e}"))?;
    for (holder, meta) in held.iter().filter(|(h, _)| h.starts_with(&container)) {
        let kept = touches.iter().any(|(record, _)| record == holder);
        let unowned = kept
            || !retried(|| store.exists(holder))
                .await
                .map_err(|e| format!("the change holding {holder} cannot be looked up: {e}"))?;
        if unowned && retried(|| store.release(meta, holder)).await.is_err() {
            state.release_later(holder, meta);
        }
    }
    if state.dropped_releases() > 0 {
        return Err(format!(
            "more than {} holds a stop left cannot be released",
            super::UNRELEASED_LIMIT
        ));
    }
    // Reclaims a stop cut short, finished (best effort too: their bytes are named by no record).
    if let Err(e) = store.finish_reclaims().await {
        eprintln!("lws: the reclaims a stop left could not be finished: {e}");
    }
    // Kept changes: their containers are touched and the intents go once they are. While a
    // change is still being put back in the background it could restore a container's metadata
    // after a touch now, so then the touches wait, owed: the containers' listings have no date
    // until the set-aside changes are settled, then they are touched ([`LwsState::set_aside`]).
    for (record, containers) in touches {
        for c in containers {
            state.owe_touch(&c, record.clone());
            if set_aside.is_empty() {
                super::resources::touch_container(state, &c).await;
            } else {
                state.touching(&c);
                state.touched(&c, false);
            }
        }
    }
    Ok(state.hide_all(set_aside))
}

#[cfg(test)]
mod tests {
    use super::super::test_store::{request, snapshot, state, FlakyStore};
    use super::super::{meta_key, resources, Agent, LwsConfig, LwsState};
    use super::*;
    use axum::http::{Method, StatusCode};
    use std::sync::atomic::Ordering;

    /// The server started again over the same store, as after a process stop.
    async fn restart(store: &FlakyStore) -> LwsState<FlakyStore> {
        super::super::test_store::wait_for_stop(store, "restart").await;
        let mut cfg = LwsConfig::new("http://localhost:3000");
        cfg.open = true;
        cfg.allow_insecure_fetch = true;
        cfg.page_size = 100;
        LwsState::new(store.clone(), cfg).await.expect("starts")
    }

    async fn call(
        st: &LwsState<FlakyStore>,
        method: Method,
        path: &str,
        h: &[(&str, &str)],
        body: &str,
    ) -> StatusCode {
        resources::handle(st, &request(method, path, h, body), &Agent::anonymous())
            .await
            .status()
    }

    async fn intents_left(st: &LwsState<FlakyStore>) -> usize {
        st.store
            .list_children(&container(&st.cfg.storage()))
            .await
            .unwrap()
            .len()
    }

    /// A turtle resource `/d` stating type A, and the snapshot of it.
    async fn typed_doc() -> (LwsState<FlakyStore>, FlakyStore, String, Vec<String>) {
        let (st, store) = state(100).await;
        let h = [("content-type", "text/turtle"), ("slug", "d")];
        assert_eq!(
            call(&st, Method::POST, "/", &h, "<> a <urn:A> .").await,
            StatusCode::CREATED
        );
        let d = st.cfg.absolute("/d");
        let before = snapshot(&st, &store, std::slice::from_ref(&d), &[]).await;
        (st, store, d, before)
    }

    /// A forward removal that answers unsettled cannot delete a later PUT after rollback.
    #[tokio::test]
    async fn an_unsettled_delete_cannot_remove_a_later_put() {
        let (st, store, d, _) = typed_doc().await;
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        *store.unsettle_next_delete_of.lock().unwrap() = Some((d.clone(), gate.clone()));
        assert_eq!(
            call(&st, Method::DELETE, "/d", &[], "").await,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            call(
                &st,
                Method::PUT,
                "/d",
                &[("content-type", "text/turtle")],
                "<> a <urn:Later> ."
            )
            .await,
            StatusCode::NO_CONTENT
        );
        gate.add_permits(1);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            st.store.exists(&d).await.unwrap(),
            "late delete removed the PUT"
        );
        assert!(st
            .store
            .list_children(&st.cfg.storage())
            .await
            .unwrap()
            .iter().any(|child| child.as_str() == d));
    }

    /// An unsettled intent create cannot reappear after rollback or commit clears it.
    #[tokio::test]
    async fn an_unsettled_intent_cannot_replay_a_stale_plan() {
        for commit in [false, true] {
            let (st, store, d, _) = typed_doc().await;
            let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
            *store.unsettle_next_intent.lock().unwrap() = Some(gate.clone());
            let mut journal = st.journal();
            assert!(matches!(
                journal
                    .write(&d, Bytes::from_static(b"<> a <urn:B> ."), "text/turtle")
                    .await,
                Err(ServerError::Unsettled { .. })
            ));
            if commit {
                assert!(journal.commit(None).await.is_ok());
            } else {
                assert!(journal.rollback().await.is_none());
            }
            let later = Bytes::from_static(b"<> a <urn:Later> .");
            st.store
                .write(&d, later.clone(), "text/turtle")
                .await
                .unwrap();
            gate.add_permits(1);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(intents_left(&st).await, 0, "stale intent arrived");
            drop(st);
            let restarted = restart(&store).await;
            assert_eq!(
                restarted.store.read(&d).await.unwrap().body,
                later,
                "restart replayed a stale plan (commit={commit})"
            );
        }
    }

    /// Commit settles an unsettled Forget before reading whether its intent was kept.
    #[tokio::test]
    async fn commit_waits_for_a_slow_forget_fence() {
        let (st, store, d, _) = typed_doc().await;
        let mut journal = st.journal();
        let new = Bytes::from_static(b"<> a <urn:B> .");
        journal.write(&d, new.clone(), "text/turtle").await.unwrap();
        let record = journal.intent.clone().unwrap();
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        *store.unsettle_next_delete_of.lock().unwrap() = Some((record.clone(), gate.clone()));
        let wait = super::super::records::LOCK_WAIT;
        store.slow_fence_ms.store(
            (wait + Duration::from_millis(500)).as_millis() as u64,
            Ordering::SeqCst,
        );
        store.fail_reads_after_fence.store(true, Ordering::SeqCst);
        // The first fence exceeds the request's wait. Commit's next fence succeeds, after
        // the Forget lands. Reading the intent before that fence would undo the write.
        let result = async {
            while store.fences_tried.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            store.slow_fence_ms.store(500, Ordering::SeqCst);
            tokio::time::sleep(wait + Duration::from_millis(100)).await;
            gate.add_permits(1);
        };
        let (committed, ()) = tokio::join!(journal.commit(None), result);
        assert!(committed.is_ok(), "commit was not confirmed");
        assert_eq!(st.store.read(&d).await.unwrap().body, new);
        store.fail_exists.store(false, Ordering::SeqCst);
        store.fail_list.store(false, Ordering::SeqCst);
        assert!(!st.store.exists(&record).await.unwrap());
        assert!(store.fences_tried.load(Ordering::SeqCst) > 0);
    }

    /// Clearing an owed intent in the create path has the request's fence budget.
    #[tokio::test]
    async fn touching_a_container_does_not_wait_on_an_owed_intents_stalled_fence() {
        let (st, store, _, _) = typed_doc().await;
        let root = st.cfg.storage();
        store_intent(&st, std::slice::from_ref(&root)).await;
        let record = st
            .store
            .list_children(&container(&root))
            .await
            .unwrap()
            .pop()
            .unwrap()
            .as_str()
            .to_owned();
        st.owe_touch(&root, record.clone());
        *store.unsettle_next_delete_of.lock().unwrap() = Some((
            record.clone(),
            std::sync::Arc::new(tokio::sync::Semaphore::new(0)),
        ));
        store.hang_fence.store(true, Ordering::SeqCst);
        tokio::time::timeout(
            super::super::records::LOCK_WAIT * 2,
            resources::touch_container(&st, &root),
        )
        .await
        .expect("touch waited on a stalled fence");
        assert!(st.store.exists(&record).await.unwrap());
    }

    /// Owed intents beyond the request's budget are cleared without another touch or start.
    #[tokio::test(start_paused = true)]
    async fn owed_intents_are_all_cleared_after_the_request_budget() {
        let (st, store, _, _) = typed_doc().await;
        let root = st.cfg.storage();
        let mut records = Vec::new();
        for _ in 0..20 {
            let record = mint(&root);
            super::store(&st, &record, false, &[], std::slice::from_ref(&root))
                .await
                .unwrap();
            st.owe_touch(&root, record.clone());
            records.push(record);
        }
        store.slow_delete_ms.store(300, Ordering::SeqCst);
        let began = tokio::time::Instant::now();
        resources::touch_container(&st, &root).await;
        assert!(began.elapsed() <= super::super::records::LOCK_WAIT);
        assert!(
            intents_left(&st).await > 0,
            "the request drained the whole batch"
        );
        assert!(
            st.take_owed_touches(&root).is_empty(),
            "clearing must not re-owe a touch"
        );
        tokio::time::timeout(Duration::from_secs(7), async {
            while intents_left(&st).await != 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("remaining intents were left until restart");
        for record in records {
            assert!(!st.store.exists(&record).await.unwrap());
        }
    }

    /// A change whose process stops part way (its journal is dropped mid-change, never put
    /// back nor kept) is put back when the server starts again, validators included, and its
    /// intent goes.
    #[tokio::test]
    async fn a_change_cut_short_is_put_back_at_start() {
        let (st, store, d, before) = typed_doc().await;
        let mut journal = st.journal();
        journal.stage(&meta_key(&d)).await.unwrap();
        journal.stage(&d).await.unwrap();
        let mut meta = st.resource_meta(&d).await.unwrap();
        meta.pending = true;
        journal.write_meta(&d, &meta).await.unwrap();
        journal
            .write(&d, Bytes::from_static(b"<> a <urn:B> ."), "text/turtle")
            .await
            .unwrap();
        journal.abandon();
        assert_eq!(intents_left(&st).await, 1);
        assert_ne!(
            snapshot(&st, &store, std::slice::from_ref(&d), &[]).await,
            before
        );
        drop(st);
        let st = restart(&store).await;
        assert_eq!(
            snapshot(&st, &store, std::slice::from_ref(&d), &[]).await,
            before
        );
        assert_eq!(intents_left(&st).await, 0);
    }

    #[tokio::test]
    async fn a_stored_insert_is_put_back_after_restart() {
        let (st, store, d, _) = typed_doc().await;
        st.store
            .append(&d, Bytes::from_static(b"<urn:s> <urn:p> \"insert\" .\n"))
            .await
            .unwrap();
        let before = st.store.read(&d).await.unwrap();
        let mut journal = st.journal();
        journal.stage(&d).await.unwrap();
        journal
            .write(&d, Bytes::from_static(b"replacement"), "text/turtle")
            .await
            .unwrap();
        journal.abandon();
        drop(st);
        let restarted = restart(&store).await;
        let after = restarted.store.read(&d).await.unwrap();
        assert_eq!(after.body, before.body);
        assert_eq!(after.meta, before.meta);
        assert_eq!(intents_left(&restarted).await, 0);
    }

    /// The same for a recursive delete cut short: the members it removed are back, in their
    /// containers.
    #[tokio::test]
    async fn a_delete_cut_short_is_put_back_at_start() {
        let (st, store) = state(100).await;
        let container = "<https://www.w3.org/ns/lws#Container>; rel=\"type\"";
        let h = [("slug", "c"), ("link", container)];
        assert_eq!(
            call(&st, Method::POST, "/", &h, "").await,
            StatusCode::CREATED
        );
        let h = [("slug", "m"), ("content-type", "text/plain")];
        assert_eq!(
            call(&st, Method::POST, "/c/", &h, "m").await,
            StatusCode::CREATED
        );
        let (root, c, m) = (
            st.cfg.storage(),
            st.cfg.absolute("/c/"),
            st.cfg.absolute("/c/m"),
        );
        let all = [m.clone(), c.clone()];
        let listings = [root.clone(), c.clone()];
        let before = snapshot(&st, &store, &all, &listings).await;
        let mut journal = st.journal();
        for (node, parent) in [(&m, &c), (&c, &root)] {
            journal.stage_member(node, Some(parent)).await.unwrap();
            journal.stage(&meta_key(node)).await.unwrap();
        }
        journal.remove_member(&m, Some(&c)).await.unwrap();
        journal.delete_meta(&m).await.unwrap();
        journal.abandon();
        assert_ne!(snapshot(&st, &store, &all, &listings).await, before);
        drop(st);
        let st = restart(&store).await;
        assert_eq!(snapshot(&st, &store, &all, &listings).await, before);
        assert_eq!(intents_left(&st).await, 0);
        // Put back by reference to the bytes it held, which nothing holds now.
        assert!(st.store.holds().await.unwrap().is_empty());
    }

    /// A journal cut short before its intent was stored changed nothing, but left its holds: the
    /// next start releases them, and nothing else changes.
    #[tokio::test]
    async fn holds_a_stop_left_are_released_at_start() {
        let (st, store, d, before) = typed_doc().await;
        let mut journal = st.journal();
        journal.stage(&d).await.unwrap();
        journal.stage(&meta_key(&d)).await.unwrap();
        journal.abandon();
        assert!(!st.store.holds().await.unwrap().is_empty());
        drop(st);
        let st = restart(&store).await;
        assert!(st.store.holds().await.unwrap().is_empty());
        let after = snapshot(&st, &store, std::slice::from_ref(&d), &[]).await;
        assert_eq!(after, before);
    }

    /// Review finding: a start left the holds of a change whose intent says it was kept, and
    /// then cleared that intent, so nothing would ever release them. They go at start, or wait
    /// for the maintenance sweeper when that release fails.
    #[tokio::test]
    async fn a_kept_changes_holds_are_released_at_start() {
        for failing in [false, true] {
            let (st, store, d, _) = typed_doc().await;
            let mut journal = st.journal();
            journal.stage(&d).await.unwrap();
            journal.abandon();
            let held = st.store.holds().await.unwrap();
            assert_eq!(held.len(), 1);
            // Its intent stored as kept, naming only a container to touch.
            let root = st.cfg.storage();
            super::store(&st, &held[0].0, false, &[], std::slice::from_ref(&root))
                .await
                .unwrap();
            store.fail_release.store(failing, Ordering::SeqCst);
            drop(st);
            let st = restart(&store).await;
            store.fail_release.store(false, Ordering::SeqCst);
            if failing {
                assert!(st.has_unreleased(), "neither released nor queued");
                st.release_unreleased().await;
            }
            assert!(st.store.holds().await.unwrap().is_empty());
            until(&st, "no touch owed", |st| !st.owes_touch(&root)).await;
            assert_eq!(intents_left(&st).await, 0);
        }
    }

    /// A journal cut short, leaving its hold: the store's holds then.
    async fn a_left_hold() -> (FlakyStore, String, String) {
        let (st, store, d, _) = typed_doc().await;
        let mut journal = st.journal();
        journal.stage(&d).await.unwrap();
        journal.abandon();
        let held = st.store.holds().await.unwrap();
        assert_eq!(held.len(), 1);
        (store, held[0].0.clone(), d)
    }

    async fn start(store: &FlakyStore) -> Result<LwsState<FlakyStore>, String> {
        super::super::test_store::wait_for_stop(store, "start").await;
        let mut cfg = LwsConfig::new("http://localhost:3000");
        cfg.open = true;
        LwsState::new(store.clone(), cfg).await
    }

    /// Review finding: a start whose listing of the holds a stop left failed carried on, and
    /// nothing would list them again. A listing that fails for a moment is asked again; one
    /// that keeps failing fails the start, and the next start sweeps them.
    #[tokio::test]
    async fn a_start_that_cannot_list_the_holds_left_fails() {
        let (store, _, _) = a_left_hold().await;
        store
            .failing_holds
            .store(TRIES as usize - 1, Ordering::SeqCst);
        let st = start(&store).await.expect("asked again");
        assert!(st.store.holds().await.unwrap().is_empty());

        let (store, _, _) = a_left_hold().await;
        store.failing_holds.store(TRIES as usize, Ordering::SeqCst);
        let refused = start(&store).await.err().expect("refused");
        assert!(refused.contains("cannot be listed"), "{refused}");
        assert_eq!(store.holds().await.unwrap().len(), 1);
        drop(st);
        let st = restart(&store).await;
        assert!(st.store.holds().await.unwrap().is_empty());
    }

    /// As for the listing: a start that cannot tell whether a hold's change still stands
    /// fails, rather than leave the hold to nobody.
    #[tokio::test]
    async fn a_start_that_cannot_look_up_a_holder_fails() {
        let (store, holder, _) = a_left_hold().await;
        *store.fail_exists_of.lock().unwrap() = Some(holder);
        let refused = start(&store).await.err().expect("refused");
        assert!(refused.contains("cannot be looked up"), "{refused}");
        assert_eq!(store.holds().await.unwrap().len(), 1);
        *store.fail_exists_of.lock().unwrap() = None;
        let st = restart(&store).await;
        assert!(st.store.holds().await.unwrap().is_empty());
    }

    /// A release that fails at start waits for the sweeper; a stop before it runs leaves the
    /// hold, and the next start releases it. A start over nothing left changes nothing.
    #[tokio::test]
    async fn a_hold_whose_release_failed_at_start_is_released_by_a_later_start() {
        let (store, _, _) = a_left_hold().await;
        store.fail_release.store(true, Ordering::SeqCst);
        let st = restart(&store).await;
        assert!(st.has_unreleased(), "neither released nor queued");
        drop(st);
        store.fail_release.store(false, Ordering::SeqCst);
        let st = restart(&store).await;
        assert!(!st.has_unreleased());
        assert!(st.store.holds().await.unwrap().is_empty());
        assert_eq!(intents_left(&st).await, 0);
        drop(st);
        let st = restart(&store).await;
        assert!(st.store.holds().await.unwrap().is_empty());
        assert_eq!(intents_left(&st).await, 0);
    }

    /// Review finding: a failed release past the wait list's limit was dropped unseen. It is
    /// counted while serving, and fails a start, whose sweep is the only one to find it again.
    #[tokio::test]
    async fn a_release_past_the_wait_list_is_counted_and_fails_a_start() {
        let (store, _, d) = a_left_hold().await;
        let st = restart(&store).await;
        let meta = st.store.meta(&d).await.unwrap().expect("stored");
        for _ in 0..super::super::UNRELEASED_LIMIT {
            st.release_later("urn:x", &meta);
        }
        assert_eq!(st.dropped_releases(), 0);
        st.release_later("urn:x", &meta);
        assert_eq!(st.dropped_releases(), 1);
        // A start's sweep with the list full: a hold left again, whose release fails.
        drop(st);
        let st = restart(&store).await;
        for _ in 0..super::super::UNRELEASED_LIMIT {
            st.release_later("urn:x", &meta);
        }
        let mut journal = st.journal();
        journal.stage(&d).await.unwrap();
        journal.abandon();
        store.fail_release.store(true, Ordering::SeqCst);
        let refused = recover(&st).await.err().expect("refused");
        assert!(refused.contains("cannot be released"), "{refused}");
    }

    /// A start sweeps only its own storage's holds: another storage over the same backends
    /// keeps its own, live or left, for its own start.
    #[tokio::test]
    async fn a_start_leaves_another_storages_holds() {
        let (st, store, d, _) = typed_doc().await;
        let mut journal = st.journal();
        journal.stage(&d).await.unwrap();
        journal.abandon();
        let mut cfg = LwsConfig::new("http://localhost:3001");
        cfg.open = true;
        drop(st);
        super::super::test_store::wait_for_stop(
            &store,
            "a_start_leaves_another_storages_holds",
        )
        .await;
        let other = LwsState::new(store.clone(), cfg).await.expect("starts");
        assert_eq!(
            other.store.holds().await.unwrap().len(),
            1,
            "swept another's"
        );
        drop(other);
        let st = restart(&store).await;
        assert!(st.store.holds().await.unwrap().is_empty());
    }

    /// An intent stored before the store held bytes names the bytes themselves; it is still put
    /// back at start, by a copy.
    #[tokio::test]
    async fn an_intent_naming_bytes_is_put_back_at_start() {
        let (st, store, d, before) = typed_doc().await;
        let old = st.store.read(&d).await.unwrap();
        let record = mint(&st.cfg.storage());
        let undo = Undo::Restore {
            key: d.clone(),
            prior: Some(Kept::Copied {
                body: old.body.clone(),
                meta: old.meta.clone(),
            }),
        };
        super::store(&st, &record, false, &[&undo], &[])
            .await
            .unwrap();
        let stored = st.store.read(&record).await.unwrap().body;
        let stored: serde_json::Value = serde_json::from_slice(&stored).unwrap();
        assert!(stored["steps"][0]["prior"]["body"].is_string(), "{stored}");
        assert!(
            stored["steps"][0]["prior"].get("blob").is_none(),
            "{stored}"
        );
        st.store
            .write(&d, Bytes::from_static(b"<> a <urn:b> ."), "text/turtle")
            .await
            .unwrap();
        drop(st);
        let st = restart(&store).await;
        let after = snapshot(&st, &store, std::slice::from_ref(&d), &[]).await;
        assert_eq!(after, before);
        assert_eq!(intents_left(&st).await, 0);
    }

    /// Review finding: a change that staged one resource twice holds its own bytes from between
    /// (its intent names none of them), and a start that set the change aside released only the
    /// holds its intent names, leaving that one until the next start. Every hold of the change
    /// goes once it is put back.
    #[tokio::test]
    async fn a_change_set_aside_at_start_releases_every_hold_it_took() {
        let (st, store, d, before) = typed_doc().await;
        let mut journal = st.journal();
        journal.stage(&meta_key(&d)).await.unwrap();
        let mut meta = st.resource_meta(&d).await.unwrap();
        meta.pending = true;
        journal.write_meta(&d, &meta).await.unwrap();
        // Staged again: the bytes written just now are held too.
        journal.stage(&meta_key(&d)).await.unwrap();
        meta.pending = false;
        journal.write_meta(&d, &meta).await.unwrap();
        journal.abandon();
        assert_eq!(st.store.holds().await.unwrap().len(), 2);
        // Putting it back fails at start: it is set aside, and put back in the background.
        *store.fail_restore_of.lock().unwrap() = Some(meta_key(&d));
        drop(st);
        let st = restart(&store).await;
        *store.fail_restore_of.lock().unwrap() = None;
        until(&st, "put back", |st| st.visible(&d)).await;
        for _ in 0..200 {
            if st.store.holds().await.unwrap().is_empty() && !st.has_unreleased() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(st.store.holds().await.unwrap().is_empty(), "a hold was left");
        assert_eq!(snapshot(&st, &store, std::slice::from_ref(&d), &[]).await, before);
    }

    /// A change whose rollback kept failing (set aside, put back in the background) when the
    /// process stopped is put back at the next start.
    #[tokio::test]
    async fn a_rollback_cut_short_is_finished_at_start() {
        let (st, store, d, before) = typed_doc().await;
        *store.fail_write_of.lock().unwrap() = Some(d.clone());
        *store.fail_restore_of.lock().unwrap() = Some(d.clone());
        let h = [("content-type", "text/turtle")];
        let status = call(&st, Method::PUT, "/d", &h, "<> a <urn:B> .").await;
        assert!(status.is_server_error(), "{status}");
        assert_eq!(
            call(&st, Method::GET, "/d", &[], "").await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(intents_left(&st).await, 1);
        // The process stops; the store is well again by the next start.
        *store.fail_write_of.lock().unwrap() = None;
        *store.fail_restore_of.lock().unwrap() = None;
        drop(st);
        let st = restart(&store).await;
        assert_eq!(
            snapshot(&st, &store, std::slice::from_ref(&d), &[]).await,
            before
        );
        assert_eq!(intents_left(&st).await, 0);
    }

    /// A change whose intent cannot be recorded as kept once it is done is put back instead
    /// (a start could replay the intent over it) and the request fails; when the intent cannot
    /// be cleared either, its resource stays set aside until it is.
    #[tokio::test]
    async fn a_change_whose_intent_stays_is_put_back() {
        let (st, store, d, before) = typed_doc().await;
        let under = Some(container(&st.cfg.storage()));
        let h = [("content-type", "text/turtle")];
        // The intent cannot be rewritten as kept: the change is put back, and it is cleared.
        // Only the rewrite fails: the first write of an intent is a create.
        *store.fail_write_under.lock().unwrap() = under.clone();
        let status = call(&st, Method::PUT, "/d", &h, "<> a <urn:B> .").await;
        assert!(status.is_server_error(), "{status}");
        assert_eq!(
            snapshot(&st, &store, std::slice::from_ref(&d), &[]).await,
            before
        );
        assert_eq!(intents_left(&st).await, 0);
        // Nor cleared: set aside until it is.
        store.fail_delete.store(true, Ordering::SeqCst);
        let status = call(&st, Method::PUT, "/d", &h, "<> a <urn:B> .").await;
        assert!(status.is_server_error(), "{status}");
        assert_eq!(
            call(&st, Method::GET, "/d", &[], "").await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        *store.fail_write_under.lock().unwrap() = None;
        store.fail_delete.store(false, Ordering::SeqCst);
        let mut waited = 0;
        while call(&st, Method::GET, "/d", &[], "").await == StatusCode::SERVICE_UNAVAILABLE {
            assert!(waited < 100, "still set aside");
            tokio::time::sleep(Duration::from_millis(100)).await;
            waited += 1;
        }
        assert_eq!(
            snapshot(&st, &store, std::slice::from_ref(&d), &[]).await,
            before
        );
        assert_eq!(intents_left(&st).await, 0);
    }

    /// Review finding: a kept change cleared its intent before its container was touched, so a
    /// stop in between left the container's date from before the change, with nothing to move it
    /// on. The intent now names the container until the touch lands, and a start touches it.
    #[tokio::test]
    async fn a_kept_change_whose_touch_was_cut_short_is_touched_at_start() {
        let (st, store) = state(100).await;
        let container_link = "<https://www.w3.org/ns/lws#Container>; rel=\"type\"";
        let h = [("slug", "c"), ("link", container_link)];
        assert_eq!(
            call(&st, Method::POST, "/", &h, "").await,
            StatusCode::CREATED
        );
        let h = [("slug", "m"), ("content-type", "text/plain")];
        assert_eq!(
            call(&st, Method::POST, "/c/", &h, "m").await,
            StatusCode::CREATED
        );
        let (c, m) = (st.cfg.absolute("/c/"), st.cfg.absolute("/c/m"));
        let dated = st.resource_meta(&c).await.unwrap().version;
        let mut journal = st.journal();
        journal.stage_member(&m, Some(&c)).await.unwrap();
        journal.stage(&meta_key(&m)).await.unwrap();
        journal.remove_member(&m, Some(&c)).await.unwrap();
        journal.delete_meta(&m).await.unwrap();
        // Kept, and the process stops before the touch.
        assert!(journal.commit(Some(&c)).await.is_ok());
        assert_eq!(intents_left(&st).await, 1);
        drop(st);
        let st = restart(&store).await;
        assert_ne!(st.resource_meta(&c).await.unwrap().version, dated);
        assert!(!st.store.exists(&m).await.unwrap(), "the delete is kept");
        assert_eq!(intents_left(&st).await, 0);
    }

    /// A container `/c/` holding `/c/m`.
    async fn a_member() -> (LwsState<FlakyStore>, FlakyStore, String, String) {
        let (st, store) = state(100).await;
        let container_link = "<https://www.w3.org/ns/lws#Container>; rel=\"type\"";
        let h = [("slug", "c"), ("link", container_link)];
        assert_eq!(
            call(&st, Method::POST, "/", &h, "").await,
            StatusCode::CREATED
        );
        let h = [("slug", "m"), ("content-type", "text/plain")];
        assert_eq!(
            call(&st, Method::POST, "/c/", &h, "m").await,
            StatusCode::CREATED
        );
        let (c, m) = (st.cfg.absolute("/c/"), st.cfg.absolute("/c/m"));
        (st, store, c, m)
    }

    /// A journal that has removed the member `m` of `c` (its intent stored), not yet kept.
    async fn removing<'a>(
        st: &'a LwsState<FlakyStore>,
        c: &str,
        m: &str,
    ) -> super::super::Journal<'a, FlakyStore> {
        let mut journal = st.journal();
        journal.stage_member(m, Some(c)).await.unwrap();
        journal.stage(&meta_key(m)).await.unwrap();
        journal.remove_member(m, Some(c)).await.unwrap();
        journal.delete_meta(m).await.unwrap();
        journal
    }

    /// Review finding: when the store recorded a change as kept but the reply was lost, the
    /// change was put back from an intent that no longer held the plan to finish that, should
    /// the process stop. The intent is read back first: it says kept, so the change is kept.
    #[tokio::test]
    async fn a_kept_change_whose_reply_was_lost_stays_kept() {
        let (st, store, c, m) = a_member().await;
        let journal = removing(&st, &c, &m).await;
        let record = journal.intent.clone().unwrap();
        let dated = st.resource_meta(&c).await.unwrap().version;
        *store.fail_after_write_of.lock().unwrap() = Some(record);
        assert!(journal.commit(Some(&c)).await.is_ok());
        *store.fail_after_write_of.lock().unwrap() = None;
        assert!(!st.store.exists(&m).await.unwrap(), "the delete is kept");
        // A stop before the touch: the next start touches the container.
        drop(st);
        let st = restart(&store).await;
        assert_ne!(st.resource_meta(&c).await.unwrap().version, dated);
        assert!(!st.store.exists(&m).await.unwrap());
        assert_eq!(intents_left(&st).await, 0);
    }

    /// And when the intent cannot be read back either, the outcome is not known: the request
    /// fails with the change left to settle from the intent later, kept or put back, by a start
    /// or in the background, but never put back blindly.
    #[tokio::test]
    async fn a_change_whose_outcome_is_unknown_is_settled_from_its_intent() {
        // The store kept it (the reply was lost); the process stops; the start keeps it.
        let (st, store, c, m) = a_member().await;
        let journal = removing(&st, &c, &m).await;
        let record = journal.intent.clone().unwrap();
        *store.fail_after_write_of.lock().unwrap() = Some(record.clone());
        *store.fail_read_of.lock().unwrap() = Some(record.clone());
        let (_, left) = journal.commit(Some(&c)).await.expect_err("unknown");
        assert!(matches!(
            left.as_ref().map(|l| &l.0[..]),
            Some([Undo::Resolve { .. }])
        ));
        *store.fail_after_write_of.lock().unwrap() = None;
        *store.fail_read_of.lock().unwrap() = None;
        drop(left);
        drop(st);
        let st = restart(&store).await;
        assert!(!st.store.exists(&m).await.unwrap(), "the delete is kept");
        assert_eq!(intents_left(&st).await, 0);

        // The store did not keep it; settled in the background, it is put back.
        let (st, store, c, m) = a_member().await;
        let journal = removing(&st, &c, &m).await;
        let record = journal.intent.clone().unwrap();
        *store.fail_write_under.lock().unwrap() = Some(container(&st.cfg.storage()));
        *store.fail_read_of.lock().unwrap() = Some(record);
        let (_, left) = journal.commit(Some(&c)).await.expect_err("unknown");
        st.set_aside(left.expect("to settle"), ());
        *store.fail_write_under.lock().unwrap() = None;
        *store.fail_read_of.lock().unwrap() = None;
        let mut waited = 0;
        while call(&st, Method::GET, "/c/m", &[], "").await != StatusCode::OK {
            assert!(waited < 100, "still set aside");
            tokio::time::sleep(Duration::from_millis(100)).await;
            waited += 1;
        }
        assert_eq!(intents_left(&st).await, 0);
    }

    /// Review finding: a start touched a container for a kept change, and cleared that intent,
    /// before putting back an earlier change cut short that restores the container's metadata
    /// from before the touch, so its date went backwards. Changes are put back first.
    #[tokio::test]
    async fn a_start_touches_after_putting_back() {
        let (st, store) = state(100).await;
        let container_link = "<https://www.w3.org/ns/lws#Container>; rel=\"type\"";
        let h = [("slug", "c"), ("link", container_link)];
        assert_eq!(
            call(&st, Method::POST, "/", &h, "").await,
            StatusCode::CREATED
        );
        let c = st.cfg.absolute("/c/");
        let dated = st.resource_meta(&c).await.unwrap().version;
        // Listed first: a kept change still owing its touch of `/c/`.
        store_intent(&st, std::slice::from_ref(&c)).await;
        // Then a change cut short that would put `/c/`'s metadata back as it is now.
        let mut journal = st.journal();
        journal.stage(&meta_key(&c)).await.unwrap();
        let mut meta = st.resource_meta(&c).await.unwrap();
        meta.pending = true;
        journal.write_meta(&c, &meta).await.unwrap();
        journal.abandon();
        drop(st);
        let st = restart(&store).await;
        assert_ne!(st.resource_meta(&c).await.unwrap().version, dated);
        assert_eq!(intents_left(&st).await, 0);
    }

    /// Wait until `done` holds of `st`, or fail.
    async fn until(
        st: &LwsState<FlakyStore>,
        what: &str,
        done: impl Fn(&LwsState<FlakyStore>) -> bool,
    ) {
        let mut waited = 0;
        while !done(st) {
            assert!(waited < 100, "{what}");
            tokio::time::sleep(Duration::from_millis(100)).await;
            waited += 1;
        }
    }

    /// Review finding: touches that waited at start on a change set aside were never made once
    /// it was settled, so the container's listing stayed without a date and the intent stayed.
    #[tokio::test]
    async fn a_touch_that_waited_at_start_is_made_once_settled() {
        let (st, store, d, before) = typed_doc().await;
        let root = st.cfg.storage();
        let dated = st.resource_meta(&root).await.unwrap().version;
        store_intent(&st, std::slice::from_ref(&root)).await;
        // A change cut short that cannot be put back yet.
        let mut journal = st.journal();
        journal.stage(&meta_key(&d)).await.unwrap();
        journal.stage(&d).await.unwrap();
        journal
            .write(&d, Bytes::from_static(b"<> a <urn:B> ."), "text/turtle")
            .await
            .unwrap();
        journal.abandon();
        *store.fail_restore_of.lock().unwrap() = Some(d.clone());
        drop(st);
        let st = restart(&store).await;
        assert!(st.is_untouched(&root), "the touch waits");
        // The change set aside still needs what it held: the start's sweep leaves it.
        assert!(
            !st.store.holds().await.unwrap().is_empty(),
            "its holds went"
        );
        assert_eq!(st.resource_meta(&root).await.unwrap().version, dated);
        *store.fail_restore_of.lock().unwrap() = None;
        until(&st, "no touch owed", |st| {
            !st.is_untouched(&root) && !st.owes_touch(&root)
        })
        .await;
        assert_ne!(st.resource_meta(&root).await.unwrap().version, dated);
        assert_eq!(
            snapshot(&st, &store, std::slice::from_ref(&d), &[]).await,
            before
        );
        assert_eq!(intents_left(&st).await, 0);
    }

    /// Two tasks see that a touch is owed, and one of them takes the intents. The other touched
    /// the container too: when that touch failed, and was recorded as over after the first had
    /// landed, the listing stayed without a date and nothing was left to give it one.
    #[tokio::test]
    async fn a_task_that_finds_no_intent_left_does_not_touch() {
        let (st, _store, c, _m) = a_member().await;
        let record = mint(&st.cfg.storage());
        store(&st, &record, false, &[], std::slice::from_ref(&c))
            .await
            .unwrap();
        st.owe_touch(&c, record);
        // What the storage lists is set aside, so no touch of `/c/` can land yet.
        let root = vec![st.cfg.storage()];
        st.locks.hide(&root, Default::default());
        // The first task takes the intents. The second, which saw them, finds none.
        st.touching(&c);
        let taken = st.take_owed_touches(&c);
        st.touch_for_intents(&c).await;
        assert!(st.is_untouched(&c), "the first is still to make its touch");
        st.touched(&c, true);
        assert!(!st.is_untouched(&c));
        st.touch_for_intents(&c).await;
        assert!(!st.is_untouched(&c), "the first gave the listing its date");
        // With intents to clear, a touch that cannot land leaves them, and the listing undated.
        st.owe_touch(&c, taken[0].clone());
        st.touch_for_intents(&c).await;
        assert!(st.is_untouched(&c) && st.owes_touch(&c));
        st.locks.show(&root);
        st.touch_owed().await;
        assert!(!st.is_untouched(&c) && !st.owes_touch(&c));
        assert_eq!(intents_left(&st).await, 0);
    }

    /// Review finding: a change settled in the background as kept was never followed by its
    /// container's touch. It is now, and the intent goes.
    #[tokio::test]
    async fn a_kept_change_settled_in_the_background_dates_its_container() {
        let (st, store, c, m) = a_member().await;
        let dated = st.resource_meta(&c).await.unwrap().version;
        let journal = removing(&st, &c, &m).await;
        let record = journal.intent.clone().unwrap();
        *store.fail_after_write_of.lock().unwrap() = Some(record.clone());
        *store.fail_read_of.lock().unwrap() = Some(record);
        let (_, left) = journal.commit(Some(&c)).await.expect_err("unknown");
        assert!(st.is_untouched(&c));
        st.set_aside(left.expect("to settle"), ());
        *store.fail_after_write_of.lock().unwrap() = None;
        *store.fail_read_of.lock().unwrap() = None;
        until(&st, "no touch owed", |st| {
            !st.is_untouched(&c) && !st.owes_touch(&c)
        })
        .await;
        assert_ne!(st.resource_meta(&c).await.unwrap().version, dated);
        assert!(!st.store.exists(&m).await.unwrap(), "the delete is kept");
        assert_eq!(intents_left(&st).await, 0);
    }

    /// Review finding: at start, each change set aside was hidden and put back in turn, so one
    /// put back early could touch a container owed a touch before a later one, still to be
    /// hidden, restored that container's metadata from before the touch: its date went back,
    /// with no touch owed. Every change is now hidden before any is put back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn every_change_set_aside_at_start_is_hidden_before_any_is_put_back() {
        // The interleaving it guards against depends on scheduling: try it a few times.
        for _ in 0..5 {
            let (st, _store) = state(100).await;
            let container_link = "<https://www.w3.org/ns/lws#Container>; rel=\"type\"";
            let h = [("slug", "c"), ("link", container_link)];
            assert_eq!(
                call(&st, Method::POST, "/", &h, "").await,
                StatusCode::CREATED
            );
            let c = st.cfg.absolute("/c/");
            let dated = st.resource_meta(&c).await.unwrap().version;
            // A change to `/c/`'s metadata, whose undo puts back the metadata as it is now.
            let mut journal = st.journal();
            journal.stage(&meta_key(&c)).await.unwrap();
            let mut meta = st.resource_meta(&c).await.unwrap();
            meta.pending = true;
            journal.write_meta(&c, &meta).await.unwrap();
            clear(&st.store, journal.intent.as_ref().unwrap(), None)
                .await
                .unwrap();
            let restores = super::super::Unsettled::new(std::mem::take(&mut journal.undo));
            journal.abandon();
            // A kept change owing `/c/` a touch, as a start leaves it.
            let record = mint(&st.cfg.storage());
            store(&st, &record, false, &[], std::slice::from_ref(&c))
                .await
                .unwrap();
            st.owe_touch(&c, record);
            st.touching(&c);
            st.touched(&c, false);
            // Many changes quick to put back, each touching what is owed once it is, and last the
            // one restoring `/c/`: a start that set each aside in turn would touch `/c/` first.
            let quick = |i: usize| {
                super::super::Unsettled::new(vec![Undo::Forget {
                    record: format!("{}q{i}", container(&st.cfg.storage())),
                    iris: vec![st.cfg.absolute(&format!("/q{i}"))],
                }])
            };
            let mut all: Vec<_> = (0..5000).map(quick).collect();
            all.push(restores);
            st.set_aside_all(all);
            until(&st, "settled and touched", |st| {
                st.visible(&c) && !st.is_untouched(&c) && !st.owes_touch(&c)
            })
            .await;
            let now = st.resource_meta(&c).await.unwrap();
            assert!(!now.pending, "put back");
            assert_ne!(now.version, dated, "touched after it was put back");
        }
    }

    #[tokio::test]
    async fn recovery_retires_a_touch_for_a_removed_subtree() {
        let (st, store) = state(100).await;
        let gone = st.cfg.absolute("/gone/");
        store_intent(&st, std::slice::from_ref(&gone)).await;
        drop(st);
        let st = restart(&store).await;
        assert!(!st.store.exists(&meta_key(&gone)).await.unwrap());
        assert!(!st.owes_touch(&gone));
        assert_eq!(intents_left(&st).await, 0);
    }

    /// Store an intent naming only `touch`, as a kept change leaves it.
    async fn store_intent(st: &LwsState<FlakyStore>, touch: &[String]) {
        let record = mint(&st.cfg.storage());
        store(st, &record, false, &[], touch).await.unwrap();
    }

    /// A start over a store whose index other processes may write changes nothing: no root, no
    /// recovery, and the start fails.
    #[tokio::test]
    async fn a_start_over_a_shared_index_changes_nothing() {
        let store = FlakyStore::new();
        store.shared.store(true, Ordering::SeqCst);
        let mut cfg = LwsConfig::new("http://localhost:3000");
        cfg.open = true;
        let refused = LwsState::new(store.clone(), cfg.clone())
            .await
            .err()
            .expect("refused");
        assert!(refused.contains("cannot be served"), "{refused}");
        assert!(!store.exists(&cfg.storage()).await.unwrap(), "the root was written");
        store.shared.store(false, Ordering::SeqCst);
        LwsState::new(store, cfg).await.expect("starts");
    }

    /// The HTTP SPARQL backend (a remote index other processes may write) is refused before the
    /// start touches the store: the endpoint gets no request at all, so no recovery, hold or
    /// intent path has run.
    #[cfg(all(feature = "http-sparq", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn a_start_over_the_http_backend_sends_it_nothing() {
        use crate::store::{CompositeStore, HttpSparqClient, InMemoryBlobStore};
        let endpoint = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        endpoint.set_nonblocking(true).unwrap();
        let url = format!("http://{}/sparql", endpoint.local_addr().unwrap());
        let store = CompositeStore::new(HttpSparqClient::new(url), InMemoryBlobStore::new());
        let mut cfg = LwsConfig::new("http://localhost:3000");
        cfg.open = true;
        let refused = LwsState::new(store, cfg).await.err().expect("refused");
        assert!(refused.contains("cannot be served"), "{refused}");
        assert_eq!(
            endpoint.accept().err().map(|e| e.kind()),
            Some(std::io::ErrorKind::WouldBlock),
            "the endpoint was contacted"
        );
    }

    /// Review finding: recovery set aside what it could not yet put back, in tasks that outlived
    /// a start that then failed on a later intent, and could put an old state back over writes
    /// made after a later start. Every intent is read before anything is settled or started.
    #[tokio::test]
    async fn a_start_that_fails_leaves_nothing_running() {
        let (st, store, d, _) = typed_doc().await;
        // A change cut short (its process stopped), which cannot be put back yet, and an
        // intent that cannot be read.
        let mut journal = st.journal();
        journal.stage(&meta_key(&d)).await.unwrap();
        journal.stage(&d).await.unwrap();
        journal
            .write(&d, Bytes::from_static(b"<> a <urn:B> ."), "text/turtle")
            .await
            .unwrap();
        journal.abandon();
        *store.fail_restore_of.lock().unwrap() = Some(d.clone());
        let h = [("content-type", "text/turtle")];
        let bad = mint(&st.cfg.storage());
        st.store
            .create_in_container(
                &container(&st.cfg.storage()),
                &bad,
                Bytes::from_static(b"not json"),
                JSON,
            )
            .await
            .unwrap();
        drop(st);
        super::super::test_store::wait_for_stop(
            &store,
            "a_start_that_fails_leaves_nothing_running",
        )
        .await;
        let mut cfg = LwsConfig::new("http://localhost:3000");
        cfg.open = true;
        let Err(why) = LwsState::new(store.clone(), cfg).await else {
            panic!("the malformed intent did not stop the start");
        };
        assert!(why.contains("intent") && why.contains("expected"), "{why}");
        // The unreadable intent is repaired; the store is well; the next start puts `/d` back,
        // and a write after it stands, however long a task of the failed start might wait.
        clear(&store, &bad, None).await.unwrap();
        *store.fail_restore_of.lock().unwrap() = None;
        let st = restart(&store).await;
        let status = call(&st, Method::PUT, "/d", &h, "<> a <urn:C> .").await;
        assert!(status.is_success(), "{status}");
        let after = snapshot(&st, &store, std::slice::from_ref(&d), &[]).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(
            snapshot(&st, &store, std::slice::from_ref(&d), &[]).await,
            after
        );
    }

    /// A change kept leaves no intent, and a start over a clean store has none to put back.
    #[tokio::test]
    async fn a_kept_change_leaves_no_intent() {
        let (st, store, d, before) = typed_doc().await;
        let h = [("content-type", "text/turtle")];
        assert!(call(&st, Method::PUT, "/d", &h, "<> a <urn:B> .")
            .await
            .is_success());
        assert_eq!(intents_left(&st).await, 0);
        let after = snapshot(&st, &store, std::slice::from_ref(&d), &[]).await;
        assert_ne!(after, before);
        drop(st);
        let st = restart(&store).await;
        assert_eq!(
            snapshot(&st, &store, std::slice::from_ref(&d), &[]).await,
            after
        );
    }

    /// An intent that cannot be read stops the start: the server does not serve over a change
    /// it cannot put back.
    #[tokio::test]
    async fn an_unreadable_intent_stops_the_start() {
        let (st, store) = state(100).await;
        let record = mint(&st.cfg.storage());
        st.store
            .create_in_container(
                &container(&st.cfg.storage()),
                &record,
                Bytes::from_static(b"not json"),
                JSON,
            )
            .await
            .unwrap();
        let mut cfg = LwsConfig::new("http://localhost:3000");
        cfg.open = true;
        drop(st);
        super::super::test_store::wait_for_stop(
            &store,
            "an_unreadable_intent_stops_the_start",
        )
        .await;
        let err = LwsState::new(store.clone(), cfg)
            .await
            .err()
            .expect("refused");
        assert!(err.contains(&record), "{err}");
    }
}
