//! Pause or fail one actual object read in an otherwise normal server.
use super::*;
use std::{collections::HashMap, sync::Mutex};
use tokio::sync::oneshot;

enum Fault {
    Fail,
    Block(oneshot::Sender<()>, oneshot::Receiver<()>),
}

#[derive(Clone, Default)]
pub(super) struct Faults(Arc<Mutex<HashMap<String, Fault>>>);

impl Faults {
    fn next(&self, key: String, fault: Fault) {
        assert!(self.0.lock().unwrap().insert(key, fault).is_none());
    }

    pub fn block(&self, key: String) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (hit, waiting) = oneshot::channel();
        let (resume, blocked) = oneshot::channel();
        self.next(key, Fault::Block(hit, blocked));
        (waiting, resume)
    }

    pub fn fail(&self, key: &str) {
        self.next(key.to_owned(), Fault::Fail);
    }

    pub fn consumed(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }

    pub fn wrap(&self, store: NativeBlobs) -> impl BlobStore {
        Instrumented(store, self.clone())
    }
}

struct Instrumented(NativeBlobs, Faults);

#[async_trait::async_trait]
impl BlobStore for Instrumented {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        let fault = self.1 .0.lock().unwrap().remove(key);
        match fault {
            Some(Fault::Fail) => {
                return Err(BlobError::Backend("injected object read error".into()))
            }
            Some(Fault::Block(hit, blocked)) => {
                let _ = hit.send(());
                let _ = blocked.await;
            }
            None => {}
        }
        self.0.get(key).await
    }
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.0.put(key, body).await
    }
    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        self.0.exists(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.0.delete(key).await
    }
    async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
        self.0.list().await
    }
    async fn delete_if_unchanged(&self, key: &str, generation: u64) -> Result<bool, BlobError> {
        self.0.delete_if_unchanged(key, generation).await
    }
}
