//! Every deletion starts with a durable claim on an unreferenced, immutable key.
//! An append directory is part of its parent's claim. A restart loses only the
//! timer, so it waits a full delay again even after a clock change.

use super::{
    append_dir, map_sparq, BlobError, BlobStore, ServerError, ServerResult, SparqClient, SparqError,
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Deleted,
    Kept,
    #[cfg(not(target_arch = "wasm32"))]
    Queued,
}

struct Claim {
    key: String,
    appends: bool,
    /// Preserve the orphan sweep's listing-time compare-and-delete witness.
    generation: Option<u64>,
}

/// The actor replies only after committing the marker. In particular neither
/// upload age nor time spent waiting for the actor counts towards the delay.
pub(super) async fn claim<S: SparqClient + ?Sized, B: BlobStore + ?Sized>(
    sparq: &S,
    blob: &B,
    key: &str,
    generation: Option<u64>,
) -> ServerResult<Outcome> {
    #[cfg(not(target_arch = "wasm32"))]
    if sparq
        .lifecycle()
        .reclaims
        .get()
        .is_some_and(|q| q.contains(key))
    {
        return Ok(Outcome::Queued);
    }
    let (claimed, appends) = sparq
        .begin_reclaim_with_appends(key)
        .await
        .map_err(map_sparq)?;
    if !claimed {
        return Ok(Outcome::Kept);
    }
    submit(
        sparq,
        blob,
        Claim {
            key: key.into(),
            appends,
            generation,
        },
    )
    .await
}

pub(super) async fn recover<S: SparqClient, B: BlobStore>(sparq: &S, blob: &B) -> ServerResult<()> {
    sparq.lifecycle().require_writer().map_err(map_sparq)?;
    let mut failure = None;
    for key in sparq.reclaiming().await.map_err(map_sparq)? {
        sparq.lifecycle().check_stop()?;
        // The index has a marker even if the process stopped before enqueueing.
        if let Err(error) = submit(
            sparq,
            blob,
            Claim {
                key,
                appends: true,
                generation: None,
            },
        )
        .await
        {
            // Reclaims are independent. A transient failure leaves the marker
            // in place and must never strand the rest of this startup pass.
            eprintln!("storage: pending blob reclaim failed: {error}");
            failure.get_or_insert(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

async fn submit<S: SparqClient + ?Sized, B: BlobStore + ?Sized>(
    sparq: &S,
    blob: &B,
    claim: Claim,
) -> ServerResult<Outcome> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(queue) = sparq.lifecycle().reclaims.get() {
        queue.push(claim);
        return Ok(Outcome::Queued);
    }
    // No timer or task on the default, synchronous path.
    finish(sparq, blob, &claim).await
}

async fn finish<S: SparqClient + ?Sized, B: BlobStore + ?Sized>(
    sparq: &S,
    blob: &B,
    claim: &Claim,
) -> ServerResult<Outcome> {
    let lifecycle = sparq.lifecycle();
    // The newer of two writers may still name these bytes.
    #[cfg(all(feature = "log-shipping", not(target_arch = "wasm32")))]
    if let Some(owner) = lifecycle.owner.get() {
        let owned = owner.require().await;
        owned.map_err(|e| ServerError::Storage(e.to_string()))?;
    }
    let key = &claim.key;
    let removed = if lifecycle.pinned(key) {
        // The live edges may go even if the snapshot keeps these bytes.
        false
    } else if let Some(generation) = claim.generation {
        let deleted = blob
            .delete_if_unchanged(key, generation)
            .await
            .map_err(storage)?;
        // A previous attempt may have deleted the base before an insert
        // failed. Never clean up a replacement's directory on a CAS miss.
        if !deleted && claim.appends && blob.exists(key).await.map_err(storage)? {
            sparq.end_reclaim(key).await.map_err(map_sparq)?;
            return Ok(Outcome::Kept);
        }
        deleted
    } else {
        delete(blob, key).await?;
        true
    };
    if claim.appends {
        reclaim_append_records(sparq, blob, key).await?;
    }
    sparq.end_reclaim(key).await.map_err(map_sparq)?;
    Ok(if removed {
        Outcome::Deleted
    } else {
        Outcome::Kept
    })
}

fn storage(e: BlobError) -> ServerError {
    ServerError::Storage(e.to_string())
}

async fn delete<B: BlobStore + ?Sized>(blob: &B, key: &str) -> ServerResult<()> {
    match blob.delete(key).await {
        Ok(()) | Err(BlobError::NotFound) => Ok(()),
        Err(e) => Err(storage(e)),
    }
}

async fn reclaim_append_records<S: SparqClient + ?Sized, B: BlobStore + ?Sized>(
    sparq: &S,
    blob: &B,
    key: &str,
) -> ServerResult<()> {
    let dir = append_dir(key);
    let lifecycle = sparq.lifecycle();
    for name in sparq.list_children(&dir).await.map_err(map_sparq)? {
        let record = match sparq.get_meta(&name).await {
            Ok(record) => record,
            Err(SparqError::NotFound) => continue,
            Err(e) => return Err(map_sparq(e)),
        };
        // Remove bytes first here: the parent is already unreferenced and its
        // reclaim marker makes the directory unreachable to a put-back. The
        // record outlives its bytes, so cleanup cut short at any await is found
        // again. A snapshot leaves out the inserts of a parent so marked.
        if !lifecycle.pinned(&record.blob_key) {
            delete(blob, &record.blob_key).await?;
        }
        sparq
            .delete_resource(&name, Some(&dir))
            .await
            .map_err(map_sparq)?;
    }
    sparq
        .delete_meta_if_empty(&dir, None)
        .await
        .map_err(map_sparq)?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) use delayed::Queue;

#[cfg(not(target_arch = "wasm32"))]
mod delayed {
    use super::*;
    use crate::{drain::Drain, store::CompositeStore};
    use std::{
        collections::HashSet,
        sync::{Arc, Mutex},
        time::Duration,
    };
    use tokio::{sync::mpsc, time::Instant};

    // One entry per committed key. Repeated sweeps neither grow the queue nor
    // restart its clock. The marker remains authoritative across cancellation.
    #[derive(Debug)]
    pub(in crate::store) struct Queue {
        delay: Duration,
        pending: Mutex<HashSet<String>>,
        send: mpsc::UnboundedSender<(Instant, Claim)>,
    }

    impl Queue {
        pub(super) fn contains(&self, key: &str) -> bool {
            self.pending.lock().expect("reclaims").contains(key)
        }

        /// The keys whose deletion is claimed but not yet carried out.
        #[cfg(feature = "crypt")]
        pub(in crate::store) fn waiting(&self) -> HashSet<String> {
            self.pending.lock().expect("reclaims").clone()
        }

        pub(super) fn push(&self, claim: Claim) {
            if self
                .pending
                .lock()
                .expect("reclaims")
                .insert(claim.key.clone())
            {
                // A closed receiver means drain has begun. Leave the durable
                // marker for the next start, just as on process loss.
                let _ = self.send.send((Instant::now() + self.delay, claim));
            }
        }
    }

    impl<S: SparqClient + 'static, B: BlobStore + 'static> CompositeStore<S, B> {
        /// Configure one delayed worker for this backend before calling
        /// [`Store::finish_reclaims`](crate::store::Store::finish_reclaims) and serving.
        /// The default (zero) finishes each claim inline without a task.
        pub fn delay_reclaims(&self, delay: Duration, drain: Drain) -> ServerResult<()> {
            self.lifecycle.require_writer().map_err(super::map_sparq)?;
            if delay.is_zero() {
                return Ok(());
            }
            if Instant::now().checked_add(delay).is_none() {
                return Err(ServerError::Storage("invalid reclaim delay".into()));
            }
            let (send, mut recv) = mpsc::unbounded_channel();
            self.lifecycle
                .reclaims
                .set(Queue {
                    delay,
                    pending: Mutex::default(),
                    send,
                })
                .map_err(|_| ServerError::Storage("reclaim worker already running".into()))?;
            // Never keep the index (or its directory lock) alive while idle.
            let index = Arc::downgrade(&self.sparq);
            let blobs = Arc::downgrade(&self.blob);
            tokio::spawn(async move {
                let run = async {
                    while let Some((due, claim)) = recv.recv().await {
                        tokio::time::sleep_until(due).await;
                        let Some(_guard) = crate::drain::background_after_pause(&drain).await
                        else {
                            break;
                        };
                        let (Some(sparq), Some(blob)) = (index.upgrade(), blobs.upgrade()) else {
                            break;
                        };
                        let lifecycle = sparq.lifecycle();
                        let queue = lifecycle.reclaims.get().expect("running worker");
                        // A failed delete must not block later keys. Retry with a
                        // fresh delay, retaining the original generation witness.
                        let result = tokio::time::timeout(
                            crate::store::STORE_CALL_TIMEOUT,
                            finish(&*sparq, &*blob, &claim),
                        )
                        .await;
                        queue.pending.lock().expect("reclaims").remove(&claim.key);
                        if !matches!(result, Ok(Ok(_))) {
                            queue.push(claim);
                        }
                    }
                };
                tokio::select! {
                    biased;
                    () = drain.draining() => {}
                    () = run => {}
                }
            });
            Ok(())
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "reclaim_tests.rs"]
mod tests;
