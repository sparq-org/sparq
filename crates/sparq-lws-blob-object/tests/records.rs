#![cfg(not(target_arch = "wasm32"))]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{stream::BoxStream, TryStreamExt};
use object_store::{
    local::LocalFileSystem, memory::InMemory, path::Path, CopyOptions, GetOptions, GetResult,
    ListResult, MultipartUpload, ObjectMeta, ObjectStore, ObjectStoreExt, PutMode,
    PutMultipartOptions, PutOptions, PutPayload, PutResult,
};
use sparq_lws_blob_object::{Error, ObjectBlobStore, Record, Records, Version, Written};

/// What happens to one write.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    /// The store does as it is told.
    Normal,
    /// Stored, but the answer is lost.
    NoAnswer,
    /// No answer, and stored only when [`Scripted::arrive`] is called.
    Late,
    /// Nothing is stored, and there is no answer.
    Dropped,
    /// Nothing is stored because of another request for this name (409).
    Conflict,
    /// Stored whatever the condition says.
    Careless,
    /// Refused as if another write had come first, although none has.
    Refused,
    /// The version is left out of the answer, and out of later reads.
    Nameless,
}

type Put = (Path, PutPayload, PutOptions);

#[derive(Debug, Default)]
struct Scripted {
    inner: InMemory,
    script: Mutex<VecDeque<Step>>,
    late: Mutex<Vec<Put>>,
    puts: Mutex<usize>,
    nameless: Mutex<bool>,
    /// Answer this read from another object: the store returns what is no longer there.
    stale_read: Mutex<Option<usize>>,
}

impl std::fmt::Display for Scripted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("scripted store")
    }
}

fn no_answer() -> object_store::Error {
    object_store::Error::Generic {
        store: "secret provider",
        source: "secret timeout".into(),
    }
}

impl Scripted {
    fn next(&self, steps: &[Step]) {
        self.script.lock().unwrap().extend(steps);
    }

    /// Deliver what was held back, and say whether the store took it.
    async fn arrive(&self) -> bool {
        let (path, body, options) = self.late.lock().unwrap().remove(0);
        self.inner.put_opts(&path, body, options).await.is_ok()
    }

    fn puts(&self) -> usize {
        std::mem::take(&mut *self.puts.lock().unwrap())
    }
}

#[async_trait]
impl ObjectStore for Scripted {
    async fn put_opts(
        &self,
        path: &Path,
        body: PutPayload,
        mut options: PutOptions,
    ) -> object_store::Result<PutResult> {
        *self.puts.lock().unwrap() += 1;
        let step = self.script.lock().unwrap().pop_front();
        match step.unwrap_or(Step::Normal) {
            Step::Normal => self.inner.put_opts(path, body, options).await,
            Step::NoAnswer => {
                let _ = self.inner.put_opts(path, body, options).await;
                Err(no_answer())
            }
            Step::Late => {
                let put = (path.clone(), body, options);
                self.late.lock().unwrap().push(put);
                Err(no_answer())
            }
            Step::Dropped => Err(no_answer()),
            Step::Conflict => Err(object_store::Error::AlreadyExists {
                path: path.to_string(),
                source: "409".into(),
            }),
            Step::Careless => {
                options.mode = PutMode::Overwrite;
                self.inner.put_opts(path, body, options).await
            }
            Step::Refused => Err(object_store::Error::Precondition {
                path: path.to_string(),
                source: "412".into(),
            }),
            Step::Nameless => {
                *self.nameless.lock().unwrap() = true;
                self.inner.put_opts(path, body, options).await?;
                Ok(PutResult {
                    e_tag: None,
                    version: None,
                    extensions: Default::default(),
                })
            }
        }
    }
    async fn put_multipart_opts(
        &self,
        _: &Path,
        _: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        unreachable!()
    }
    async fn get_opts(&self, path: &Path, options: GetOptions) -> object_store::Result<GetResult> {
        let stale = {
            let mut stale = self.stale_read.lock().unwrap();
            let now = *stale == Some(0);
            *stale = stale.and_then(|reads| reads.checked_sub(1));
            now
        };
        let old = Path::from("old");
        let path = if stale { &old } else { path };
        let mut found = self.inner.get_opts(path, options).await?;
        if *self.nameless.lock().unwrap() {
            found.meta.e_tag = None;
        }
        Ok(found)
    }
    fn delete_stream(
        &self,
        paths: BoxStream<'static, object_store::Result<Path>>,
    ) -> BoxStream<'static, object_store::Result<Path>> {
        self.inner.delete_stream(paths)
    }
    fn list(&self, under: Option<&Path>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        self.inner.list(under)
    }
    async fn list_with_delimiter(&self, _: Option<&Path>) -> object_store::Result<ListResult> {
        unreachable!()
    }
    async fn copy_opts(&self, _: &Path, _: &Path, _: CopyOptions) -> object_store::Result<()> {
        unreachable!()
    }
}

fn scripted() -> (Arc<Scripted>, Records) {
    let raw = Arc::new(Scripted::default());
    let records = ObjectBlobStore::new(raw.clone(), "tenant/blobs")
        .unwrap()
        .records();
    (raw, records)
}

fn text(body: &str) -> Bytes {
    Bytes::from(body.to_owned())
}

fn done(written: Result<Written, Error>) -> Version {
    match written {
        Ok(Written::Done(version)) => version,
        other => panic!("not written: {other:?}"),
    }
}

async fn holds(records: &Records, name: &str, body: &str) -> Record {
    let record = records.read(name).await.unwrap().unwrap();
    assert_eq!(record.body, body);
    record
}

#[tokio::test]
async fn a_record_changes_only_from_the_version_that_was_named() {
    let (raw, records) = scripted();
    assert_eq!(records.read("lease").await, Ok(None));
    let first = done(records.create("lease", text("one")).await);
    let record = holds(&records, "lease", "one").await;
    assert_eq!(record.version, first);
    assert_eq!(
        records.create("lease", text("two")).await,
        Ok(Written::Lost(record))
    );
    let second = done(records.replace("lease", text("two"), &first).await);
    let record = holds(&records, "lease", "two").await;
    assert_eq!(record.version, second);
    assert_eq!(
        records.replace("lease", text("three"), &first).await,
        Ok(Written::Lost(record))
    );
    let path = Path::from("tenant/blobs/writer/lease");
    assert_eq!(raw.get(&path).await.unwrap().bytes().await.unwrap(), "two");

    records.delete("lease").await.unwrap();
    records.delete("lease").await.unwrap();
    assert_eq!(records.read("lease").await, Ok(None));
    assert_eq!(
        records.replace("lease", text("four"), &second).await,
        Err(Error::NotFound)
    );
    assert_eq!(records.read("lease").await, Ok(None));
}

#[tokio::test]
async fn a_create_without_an_answer_is_settled_by_reading() {
    let (raw, records) = scripted();
    raw.next(&[Step::NoAnswer]);
    let version = done(records.create("log/1/0", text("mine")).await);
    assert_eq!(holds(&records, "log/1/0", "mine").await.version, version);

    // Another one was first, and this answer is lost too.
    raw.next(&[Step::NoAnswer]);
    let seal = holds(&records, "log/1/0", "mine").await;
    assert_eq!(
        records.create("log/1/0", text("late")).await,
        Ok(Written::Lost(seal))
    );

    // Nothing is there: nobody knows, and the same call can be made again.
    raw.next(&[Step::Late]);
    let entry = || records.create("log/1/1", text("entry"));
    assert_eq!(entry().await, Err(Error::Backend));
    done(entry().await);
    assert!(!raw.arrive().await, "the second copy must be refused");
    holds(&records, "log/1/1", "entry").await;
    // It may also arrive between the two calls.
    raw.next(&[Step::Late]);
    let entry = || records.create("log/1/2", text("entry"));
    assert_eq!(entry().await, Err(Error::Backend));
    assert!(raw.arrive().await);
    done(entry().await);
}

#[tokio::test]
async fn a_conflict_without_a_record_is_tried_again_but_not_for_ever() {
    let (raw, records) = scripted();
    raw.next(&[Step::Conflict, Step::Conflict]);
    done(records.create("log/1/0", text("entry")).await);
    assert_eq!(raw.puts(), 3);
    raw.next(&[Step::Conflict; 5]);
    let refused = records.create("log/1/1", text("entry")).await;
    assert_eq!(refused, Err(Error::Backend));
    assert_eq!(raw.puts(), 5);
    assert_eq!(records.read("log/1/1").await, Ok(None));
    // Without an answer there is one attempt only: its write can still arrive.
    raw.next(&[Step::Dropped]);
    let refused = records.create("log/1/1", text("entry")).await;
    assert_eq!(refused, Err(Error::Backend));
    assert_eq!(raw.puts(), 1);
}

#[tokio::test]
async fn a_replacement_without_an_answer_is_settled_by_reading() {
    let (raw, records) = scripted();
    let first = done(records.create("lease", text("1")).await);
    raw.next(&[Step::NoAnswer]);
    let second = done(records.replace("lease", text("2"), &first).await);
    assert_eq!(holds(&records, "lease", "2").await.version, second);
    // The library sends a request again after some errors. The second one is then refused,
    // although the first one was stored.
    raw.next(&[Step::Refused]);
    let again = records.replace("lease", text("2"), &first).await;
    assert_eq!(again, Ok(Written::Done(second.clone())));

    // Still the old version: nobody knows.
    raw.next(&[Step::Dropped, Step::Refused, Step::Late]);
    for body in ["3", "4", "5"] {
        let unclear = records.replace("lease", text(body), &second).await;
        assert_eq!(unclear, Err(Error::Backend), "{body}");
        holds(&records, "lease", "2").await;
    }
    // The late write arrives only if nothing else came in between.
    let third = done(records.replace("lease", text("6"), &second).await);
    assert!(!raw.arrive().await);
    raw.next(&[Step::Late]);
    let unclear = records.replace("lease", text("7"), &third).await;
    assert_eq!(unclear, Err(Error::Backend));
    assert!(raw.arrive().await);
    let now = holds(&records, "lease", "7").await;
    assert_eq!(
        records.replace("lease", text("8"), &third).await,
        Ok(Written::Lost(now))
    );
}

#[tokio::test]
async fn a_store_that_checks_conditions_passes_and_keeps_nothing() {
    let (raw, records) = scripted();
    records.check_conditions("7f3a").await.unwrap();
    assert_eq!(raw.puts(), 6);
    // Lost answers and conflicts are no reason to refuse it.
    for write in 0..6 {
        for step in [Step::NoAnswer, Step::Conflict] {
            // The library repeats a refused replacement itself.
            if step == Step::Conflict && write > 2 {
                continue;
            }
            let mut script = vec![Step::Normal; write];
            script.push(step);
            raw.next(&script);
            let checked = records.check_conditions(&format!("a{write}")).await;
            assert_eq!(checked, Ok(()), "{step:?} at write {write}");
            raw.script.lock().unwrap().clear();
        }
    }
    let left: Vec<_> = raw.list(None).try_collect().await.unwrap();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_store_that_ignores_a_condition_is_refused() {
    // The first create has no rival yet, and neither has the first replacement.
    for write in [1, 2, 4, 5] {
        let (raw, records) = scripted();
        let mut script = vec![Step::Normal; write];
        script.push(Step::Careless);
        raw.next(&script);
        assert_eq!(
            records.check_conditions("7f3a").await,
            Err(Error::Unconditional),
            "write {write}"
        );
        let left: Vec<_> = raw.list(None).try_collect().await.unwrap();
        assert!(left.is_empty(), "{left:?}");
    }
    let (raw, records) = scripted();
    raw.next(&[Step::Nameless]);
    assert_eq!(
        records.check_conditions("7f3a").await,
        Err(Error::Unconditional)
    );
    // Reads have to see the last write.
    for read in 0..6 {
        let (raw, records) = scripted();
        let old = Path::from("old");
        raw.inner.put(&old, text("old").into()).await.unwrap();
        *raw.stale_read.lock().unwrap() = Some(read);
        assert_eq!(
            records.check_conditions("7f3a").await,
            Err(Error::Unconditional),
            "read {read}"
        );
        assert_eq!(*raw.stale_read.lock().unwrap(), None);
    }
    // A store that is away says nothing about conditions.
    let (raw, records) = scripted();
    raw.next(&[Step::Dropped, Step::Dropped]);
    let away = records.check_conditions("7f3a").await;
    assert_eq!(away, Err(Error::Backend));
}

#[tokio::test]
async fn a_local_directory_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(LocalFileSystem::new_with_prefix(dir.path()).unwrap());
    let store = ObjectBlobStore::new(raw.clone(), "blobs").unwrap();
    let records = store.records();
    assert_eq!(
        records.check_conditions("7f3a").await,
        Err(Error::Unconditional)
    );
    let version = done(records.create("lease", text("1")).await);
    let refused = records.replace("lease", text("2"), &version).await;
    assert_eq!(refused, Err(Error::Unconditional));
}

#[tokio::test]
async fn records_have_plain_names_and_are_no_blobs() {
    let (raw, records) = scripted();
    let store = ObjectBlobStore::new(raw.clone(), "tenant/blobs").unwrap();
    for name in [
        "", "/", "a/", "/a", "a//b", "..", "a/../b", "A", "a b", "a_b", "ä",
    ] {
        assert_eq!(records.read(name).await, Err(Error::InvalidKey), "{name}");
        let created = records.create(name, text("x")).await;
        assert_eq!(created, Err(Error::InvalidKey));
        assert_eq!(records.delete(name).await, Err(Error::InvalidKey));
        assert!(records.check_conditions(name).await.is_err());
    }
    let blob = "b1-0123456789abcdef0123456789abcdef";
    let version = done(records.create(blob, text("no blob")).await);
    done(records.create(&format!("log/{blob}"), text("x")).await);
    let blobs: Vec<_> = store.list().try_collect().await.unwrap();
    assert!(blobs.is_empty(), "{blobs:?}");

    done(records.create("log/7/1", text("deeper")).await);
    done(records.create("log-other", text("beside")).await);
    let foreign = Path::from("tenant/blobs/writer/log/Not ours");
    raw.put(&foreign, text("x").into()).await.unwrap();
    assert_eq!(records.list("log").await.unwrap(), [blob]);
    assert_eq!(records.list("log/7").await.unwrap(), ["1"]);
    assert!(records.list("none").await.unwrap().is_empty());
    assert_eq!(records.list("../blobs").await, Err(Error::InvalidKey));
    let shown = format!("{records:?} {version:?}");
    assert_eq!(shown, "Records { .. } Version { .. }");
}

/// Like the server's `minio_` tests, this needs a dedicated bucket.
#[cfg(feature = "aws")]
#[tokio::test]
#[ignore = "needs LWS_BLOB_TEST_URL, _ENDPOINT, _ACCESS_KEY and _SECRET_KEY"]
async fn minio_checks_the_conditions_of_records() {
    let var = |name: &str| {
        let name = format!("LWS_BLOB_TEST_{name}");
        std::env::var(&name).unwrap_or_else(|_| panic!("set {name}"))
    };
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let store = ObjectBlobStore::from_url(
        &format!("{}/records-{id}", var("URL")),
        [
            ("aws_endpoint", var("ENDPOINT")),
            ("aws_access_key_id", var("ACCESS_KEY")),
            ("aws_secret_access_key", var("SECRET_KEY")),
            ("aws_region", "us-east-1".into()),
            ("aws_allow_http", "true".into()),
        ],
    )
    .unwrap();
    let records = store.records();
    for i in 0..10 {
        let probe = format!("{id}-{i}");
        assert_eq!(records.check_conditions(&probe).await, Ok(()));
    }

    // Many writers, and exactly one of them wins each round.
    let mut before = None;
    for round in 0..10 {
        let race = (0..8).map(|writer| {
            let body = text(&format!("round {round} writer {writer}"));
            let (records, before) = (&records, before.as_ref());
            async move {
                match before {
                    None => records.create("lease", body).await,
                    Some(version) => records.replace("lease", body, version).await,
                }
            }
        });
        let ended = futures_util::future::join_all(race).await;
        let now = records.read("lease").await.unwrap().unwrap();
        let mut winners = Vec::new();
        for (writer, written) in ended.into_iter().enumerate() {
            match written.unwrap() {
                Written::Done(version) => winners.push((writer, version)),
                Written::Lost(record) => assert_eq!(record, now),
            }
        }
        assert_eq!(winners.len(), 1, "round {round}");
        assert_eq!(winners[0].1, now.version);
        let winner = format!("round {round} writer {}", winners[0].0);
        assert_eq!(now.body, winner);
        before = Some(now.version);
    }
    records.delete("lease").await.unwrap();
    assert_eq!(records.read("lease").await, Ok(None));
}
