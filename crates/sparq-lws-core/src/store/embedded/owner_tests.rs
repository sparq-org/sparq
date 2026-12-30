use super::*;
use crate::store::{blob_object::ObjectBlobAdapter, BlobStore, CompositeStore, SparqClient, Store};
use tempfile::TempDir;

struct Site {
    bucket: TempDir,
}

impl Site {
    fn new() -> Self {
        let bucket = tempfile::tempdir().unwrap();
        Self { bucket }
    }

    fn objects(&self) -> ObjectBlobStore {
        let url = url::Url::from_directory_path(self.bucket.path()).unwrap();
        ObjectBlobStore::from_url(url.as_str(), std::iter::empty::<(&str, &str)>()).unwrap()
    }

    async fn numbers(&self) -> Vec<u64> {
        numbers(&self.objects().records()).await.unwrap()
    }

    /// Start a writer over `data`, as the server does.
    async fn start(&self, data: &TempDir) -> io::Result<EmbeddedSparqClient> {
        let data = data.path();
        fs::write(data.join("format.json"), "{}")?;
        EmbeddedSparqClient::check_owner(data, &self.objects()).await?;
        let index = EmbeddedSparqClient::open_shipping_writer(data, Default::default())?;
        index.claim_store(data, &self.objects()).await?;
        Ok(index)
    }

    async fn refused(&self, data: &TempDir) {
        let error = self.start(data).await.err().expect("refused");
        assert!(error.to_string().contains("out of date"), "{error}");
    }
}

fn dir() -> TempDir {
    tempfile::tempdir().unwrap()
}

fn owner(index: &EmbeddedSparqClient) -> &Owner {
    index.lifecycle.owner.get().unwrap()
}

/// Let the time pass after which a look is no longer enough.
fn later(index: &EmbeddedSparqClient) {
    *owner(index).looked.lock().unwrap() = None;
}

#[tokio::test]
async fn the_newer_writer_goes_on_and_the_older_one_cannot_come_back() {
    let (site, a, b) = (Site::new(), dir(), dir());
    drop(site.start(&a).await.unwrap());
    let on_a = site.start(&a).await.unwrap();
    assert_eq!(on_a.store_claim(), Some(2));
    // Only the last claim stays, so starts leave nothing behind.
    assert_eq!(site.numbers().await, [2]);
    owner(&on_a).require().await.unwrap();
    let short = Duration::from_millis(5);
    let wait = tokio::time::timeout(short * 10, on_a.superseded(short));
    assert!(wait.await.is_err());
    assert!(!on_a.is_superseded());

    // A second writer without a claim of its own, such as a restored snapshot.
    let on_b = site.start(&b).await.unwrap();
    assert_eq!(on_b.store_claim(), Some(3));
    // For a moment the last look counts.
    owner(&on_a).require().await.unwrap();
    later(&on_a);
    assert!(owner(&on_a).require().await.is_err());
    assert!(on_a.is_superseded());
    on_a.superseded(Duration::from_secs(3600)).await;
    assert!(on_a.list_children("https://pod.example/").await.is_err());
    owner(&on_b).require().await.unwrap();
    on_b.list_children("https://pod.example/").await.unwrap();
    assert!(on_b.claim_store(b.path(), &site.objects()).await.is_err());

    drop(on_a);
    site.refused(&a).await;
    assert_eq!(on_b.store_claim(), Some(3));
    // Removing the file is the operator's word that this directory has to go on.
    fs::remove_file(a.path().join(OWNER)).unwrap();
    let on_a = site.start(&a).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), on_b.superseded(short))
        .await
        .unwrap();
    drop(on_b);
    site.refused(&b).await;
    owner(&on_a).require().await.unwrap();
}

#[tokio::test]
async fn of_a_directory_and_its_copy_the_first_to_start_goes_on() {
    let (site, a, b) = (Site::new(), dir(), dir());
    drop(site.start(&a).await.unwrap());
    fs::copy(a.path().join(OWNER), b.path().join(OWNER)).unwrap();
    let on_b = site.start(&b).await.unwrap();
    site.refused(&a).await;
    owner(&on_b).require().await.unwrap();
    assert_eq!(site.numbers().await, [2]);
}

#[tokio::test]
async fn a_start_that_was_cut_off_is_no_other_writer() {
    let (site, a) = (Site::new(), dir());
    drop(site.start(&a).await.unwrap());
    // Remembered here, and never stored.
    let claim = Claim::new(2).unwrap();
    claim.store(a.path()).unwrap();
    assert_eq!(site.start(&a).await.unwrap().store_claim(), Some(3));
    // Stored as well, but the process ended before it knew.
    let claim = Claim::new(4).unwrap();
    claim.store(a.path()).unwrap();
    let owner = Owner::create(site.objects().records(), &claim).await;
    owner.unwrap();
    assert_eq!(site.start(&a).await.unwrap().store_claim(), Some(5));
    // Two directories claimed the same number, and the other one was first.
    let other = Claim::new(6).unwrap();
    Owner::create(site.objects().records(), &other)
        .await
        .unwrap();
    let claim = Claim::new(6).unwrap();
    claim.store(a.path()).unwrap();
    let late = Owner::create(site.objects().records(), &claim).await;
    assert!(late.unwrap_err().to_string().contains("right now"));
    site.refused(&a).await;
    // A claim that was held up until its number was cleared away does not count.
    let late = Owner::create(site.objects().records(), &Claim::new(3).unwrap()).await;
    assert_eq!(late.unwrap_err().to_string(), CLAIMED);
    assert_eq!(
        latest(&site.objects().records()).await.unwrap(),
        Some(other)
    );
}

#[tokio::test]
async fn a_damaged_claim_is_reported() {
    let (site, a) = (Site::new(), dir());
    drop(site.start(&a).await.unwrap());
    fs::write(a.path().join(OWNER), "x").unwrap();
    assert!(site.start(&a).await.is_err());
    fs::remove_file(a.path().join(OWNER)).unwrap();
    let records = site.objects().records();
    for text in ["x", "8 id"] {
        records.create(&Claim::name(7), text.into()).await.unwrap();
        assert!(site.start(&a).await.is_err(), "{text}");
        records.delete(&Claim::name(7)).await.unwrap();
    }
    // Other names are not claims.
    records.create("owner/x", "x".into()).await.unwrap();
    site.start(&a).await.unwrap();
}

#[tokio::test]
async fn the_older_writer_deletes_no_bytes() {
    let (site, a, b) = (Site::new(), dir(), dir());
    let index = site.start(&a).await.unwrap();
    let blobs = ObjectBlobAdapter(site.objects());
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let doc = "https://pod.example/doc";
    let first = store.write(doc, "1".into(), "text/plain").await.unwrap();
    let second = store.write(doc, "2".into(), "text/plain").await.unwrap();
    assert!(!blobs.exists(&first.blob_key).await.unwrap());

    let _on_b = site.start(&b).await.unwrap();
    later(&index);
    // The change itself is stored, and its error is the one of the clean-up at most.
    let _ = store.write(doc, "3".into(), "text/plain").await;
    assert!(blobs.exists(&second.blob_key).await.unwrap());
    assert!(index.is_superseded());
}
