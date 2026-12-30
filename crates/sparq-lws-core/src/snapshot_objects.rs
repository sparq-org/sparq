//! Offline restore and replica installation check the same immutable inventory.

use super::invalid;
use futures_util::{stream, StreamExt, TryStreamExt};
use sparq_lws_core::store::BlobStore;
use std::{collections::HashSet, io};

pub(super) async fn verify<B: BlobStore>(blobs: &B, keys: HashSet<String>) -> io::Result<()> {
    // No detached jobs. Dropping the stream on the first failure also
    // drops the other in-flight requests before releasing the index lock.
    stream::iter(keys)
        .map(|key| async move {
            if !blobs.exists(&key).await.map_err(io::Error::other)? {
                return Err(invalid("snapshot references a missing blob"));
            }
            Ok(())
        })
        .buffer_unordered(64)
        .try_collect::<()>()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use sparq_lws_core::store::{BlobEntry, BlobError};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    #[derive(Default)]
    struct CountingStore {
        first: Option<Result<bool, BlobError>>,
        calls: AtomicUsize,
        active: AtomicUsize,
        peak: AtomicUsize,
    }

    struct Active<'a>(&'a AtomicUsize);
    impl Drop for Active<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl BlobStore for CountingStore {
        async fn exists(&self, _: &str) -> Result<bool, BlobError> {
            let n = self.calls.fetch_add(1, SeqCst);
            let live = self.active.fetch_add(1, SeqCst) + 1;
            let _active = Active(&self.active);
            self.peak.fetch_max(live, SeqCst);
            tokio::task::yield_now().await;
            if let Some(answer) = &self.first {
                // Other probes never finish. Waiting for the whole window
                // would hang instead of reporting the first error.
                if n != 0 {
                    std::future::pending::<()>().await;
                }
                return answer.clone();
            }
            Ok(true)
        }
        async fn put(&self, _: &str, _: Bytes) -> Result<(), BlobError> {
            unreachable!()
        }
        async fn get(&self, _: &str) -> Result<Bytes, BlobError> {
            unreachable!()
        }
        async fn delete(&self, _: &str) -> Result<(), BlobError> {
            unreachable!()
        }
        async fn delete_if_unchanged(&self, _: &str, _: u64) -> Result<bool, BlobError> {
            unreachable!()
        }
        async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
            unreachable!()
        }
    }

    fn keys() -> HashSet<String> {
        (0..257).map(|i| format!("object-{i}")).collect()
    }

    #[tokio::test]
    async fn snapshot_inventory_checks_at_most_64_objects_in_parallel() {
        let blobs = CountingStore::default();
        verify(&blobs, keys()).await.unwrap();
        assert_eq!(blobs.calls.load(SeqCst), 257);
        assert_eq!(blobs.peak.load(SeqCst), 64);
        assert_eq!(blobs.active.load(SeqCst), 0);
    }

    #[tokio::test]
    async fn snapshot_inventory_stops_and_cancels_on_missing_or_failed_probes() {
        for (answer, expected) in [
            (Ok(false), "missing blob"),
            (Err(BlobError::Backend("unreadable".into())), "unreadable"),
        ] {
            let blobs = CountingStore {
                first: Some(answer),
                ..CountingStore::default()
            };
            let err =
                tokio::time::timeout(std::time::Duration::from_secs(3), verify(&blobs, keys()))
                    .await
                    .expect("waited for unrelated requests after failure")
                    .unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
            assert!(blobs.calls.load(SeqCst) <= 64);
            assert!(blobs.peak.load(SeqCst) > 1);
            assert_eq!(blobs.active.load(SeqCst), 0);
        }
    }
}
