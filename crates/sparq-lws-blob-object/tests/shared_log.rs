//! The shared log over a store that loses answers and lets writes arrive late.
#![cfg(not(target_arch = "wasm32"))]

use std::cell::RefCell;
use std::future::Future;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{
    future::{join, join_all},
    stream::BoxStream,
    StreamExt, TryStreamExt,
};
use object_store::{
    memory::InMemory, path::Path, CopyOptions, GetOptions, GetResult, ListResult, MultipartUpload,
    ObjectMeta, ObjectStore, ObjectStoreExt, PutMode, PutMultipartOptions, PutOptions, PutPayload,
    PutResult, UploadPart,
};
use sparq_lws_blob_object::{
    Error, Follower, Image, Images, Lease, Next, ObjectBlobStore, Place, SharedLog, Step, Stream,
};

type Put = (Path, PutPayload, PutOptions);

/// Random numbers that are the same in each run of a test.
#[derive(Debug)]
struct Dice(Mutex<u64>);

impl Dice {
    fn new(seed: u64) -> Self {
        Self(Mutex::new(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1))
    }

    fn roll(&self, sides: u64) -> u64 {
        let mut state = self.0.lock().unwrap();
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        (*state >> 16) % sides
    }
}

/// Every request waits a little, so that processes overlap. One write in `trouble` gets no
/// answer: it is stored, or lost, or arrives later, perhaps twice.
#[derive(Debug)]
struct Unreliable {
    inner: Arc<InMemory>,
    dice: Dice,
    trouble: AtomicU32,
    /// Nothing can be written at all.
    down: AtomicBool,
    /// Uploads that were given up.
    aborted: Arc<AtomicU32>,
    late: Mutex<Vec<Put>>,
}

impl std::fmt::Display for Unreliable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unreliable store")
    }
}

#[derive(Debug)]
struct Uploading {
    inner: Box<dyn MultipartUpload>,
    aborted: Arc<AtomicU32>,
}

#[async_trait]
impl MultipartUpload for Uploading {
    fn put_part(&mut self, part: PutPayload) -> UploadPart {
        self.inner.put_part(part)
    }
    async fn complete(&mut self) -> object_store::Result<PutResult> {
        self.inner.complete().await
    }
    async fn abort(&mut self) -> object_store::Result<()> {
        self.aborted.fetch_add(1, Relaxed);
        self.inner.abort().await
    }
}

fn no_answer() -> object_store::Error {
    object_store::Error::Generic {
        store: "unreliable",
        source: "timeout".into(),
    }
}

impl Unreliable {
    fn new(seed: u64, trouble: u32) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::default(),
            dice: Dice::new(seed),
            trouble: AtomicU32::new(trouble),
            down: AtomicBool::new(false),
            aborted: Arc::default(),
            late: Mutex::default(),
        })
    }

    fn log(self: &Arc<Self>) -> SharedLog {
        let blobs = ObjectBlobStore::new(self.clone(), "tenant/blobs").unwrap();
        blobs.shared_log()
    }

    async fn wait(&self) {
        for _ in 0..self.dice.roll(4) {
            tokio::task::yield_now().await;
        }
        let late = self.late.lock().unwrap().len() as u64;
        if late > 0 && self.dice.roll(3) == 0 {
            let which = self.dice.roll(late) as usize;
            let (path, body, options) = match self.dice.roll(2) {
                0 => self.late.lock().unwrap()[which].clone(),
                _ => self.late.lock().unwrap().remove(which),
            };
            let _ = self.inner.put_opts(&path, body, options).await;
        }
    }

    async fn names(&self, under: &str) -> Vec<String> {
        let root = Path::from("tenant/blobs/writer").join(under);
        let list = self.inner.list(Some(&root));
        let names = list.map_ok(|meta| {
            let parts = meta.location.prefix_match(&root).unwrap();
            let parts: Vec<_> = parts.map(|part| part.as_ref().to_owned()).collect();
            parts.join("/")
        });
        let mut names: Vec<_> = names.try_collect().await.unwrap();
        names.sort();
        names
    }

    /// The objects of the log, without the zeros in their names.
    async fn objects(&self) -> Vec<String> {
        let short = |name: String| {
            let numbers = name.split('/').map(|part| part.parse::<u64>().unwrap());
            numbers.map(|n| n.to_string()).collect::<Vec<_>>().join("/")
        };
        let names = self.names("log").await;
        names.into_iter().map(short).collect()
    }
}

#[async_trait]
impl ObjectStore for Unreliable {
    async fn put_opts(
        &self,
        path: &Path,
        body: PutPayload,
        options: PutOptions,
    ) -> object_store::Result<PutResult> {
        assert_ne!(options.mode, PutMode::Overwrite);
        self.wait().await;
        if self.down.load(Relaxed) {
            return Err(no_answer());
        }
        let trouble = self.trouble.load(Relaxed);
        if trouble == 0 || self.dice.roll(trouble.into()) > 0 {
            return self.inner.put_opts(path, body, options).await;
        }
        match self.dice.roll(3) {
            0 => drop(self.inner.put_opts(path, body, options).await),
            1 => {}
            _ => self
                .late
                .lock()
                .unwrap()
                .push((path.clone(), body, options)),
        }
        Err(no_answer())
    }
    async fn put_multipart_opts(
        &self,
        path: &Path,
        options: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.wait().await;
        if self.down.load(Relaxed) {
            return Err(no_answer());
        }
        let inner = self.inner.put_multipart_opts(path, options).await?;
        let aborted = self.aborted.clone();
        Ok(Box::new(Uploading { inner, aborted }))
    }
    async fn get_opts(&self, path: &Path, options: GetOptions) -> object_store::Result<GetResult> {
        self.wait().await;
        self.inner.get_opts(path, options).await
    }
    fn delete_stream(
        &self,
        paths: BoxStream<'static, object_store::Result<Path>>,
    ) -> BoxStream<'static, object_store::Result<Path>> {
        // Some stores report an object that is not there.
        let store = self.inner.clone();
        let deleted = paths.and_then(move |path| {
            let store = store.clone();
            async move {
                tokio::task::yield_now().await;
                store.head(&path).await?;
                store.delete(&path).await?;
                Ok(path)
            }
        });
        deleted.boxed()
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

/// A segment of the log whose frames are plain numbers.
fn segment(place: Place, values: &[u64]) -> Bytes {
    let mut body = b"SPQSHIP1".to_vec();
    body.extend(place.epoch.to_le_bytes());
    body.extend(place.seq.to_le_bytes());
    body.extend([0; 8]);
    for (seq, value) in (place.seq..).zip(values) {
        body.extend(seq.to_le_bytes());
        body.extend(8u32.to_le_bytes());
        body.extend(value.to_le_bytes());
        body.extend([0; 8]);
    }
    body.into()
}

fn values(entries: &Bytes) -> Vec<u64> {
    let value = |entry: &[u8]| u64::from_le_bytes(entry[12..20].try_into().unwrap());
    entries.chunks_exact(28).map(value).collect()
}

fn place(epoch: u64, seq: u64) -> Place {
    Place { epoch, seq }
}

const START: Place = Place { epoch: 0, seq: 1 };

/// The epoch of the writer that wrote this value. Each writer begins with an entry of its own.
fn epoch_of(value: u64) -> u64 {
    value / 1000
}

/// An index on a disk: all values, in order.
type Disk = RefCell<Option<Vec<u64>>>;
/// The log goes on here. A real index knows this from its position alone too.
fn after(index: &[u64]) -> Place {
    let epoch = index.last().map_or(0, |value| epoch_of(*value));
    place(epoch, 1 + index.len() as u64)
}

async fn store_image(log: &SharedLog, id: &str, index: &[u64]) -> Result<(), Error> {
    let bytes: Vec<u8> = index.iter().flat_map(|value| value.to_le_bytes()).collect();
    let mut upload = log.upload_image(id, bytes.len() as u64).await?;
    for piece in bytes.chunks(20) {
        upload.write(Bytes::copy_from_slice(piece)).await?;
    }
    upload.finish().await
}

/// Read an image in two requests, as after an interruption.
async fn load_image(log: &SharedLog, id: &str) -> Result<Vec<u64>, Error> {
    let length = log.image_length(id).await?;
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < length {
        let mut pieces = log.read_image(id, bytes.len() as u64).await?;
        while let Some(piece) = pieces.next().await {
            let half = length.div_ceil(2) as usize;
            let piece = piece?;
            bytes.extend_from_slice(&piece[..piece.len().min(half)]);
            if piece.len() > half {
                break;
            }
        }
    }
    let number = |bytes: &[u8]| u64::from_le_bytes(bytes.try_into().unwrap());
    Ok(bytes.chunks_exact(8).map(number).collect())
}

/// Set up the log with an empty image.
async fn begin(log: &SharedLog) -> Result<bool, Error> {
    store_image(log, "0-empty", &[]).await?;
    log.begin("0-empty", START).await
}

/// The process may stop after each entry, as in a journal that was not yet synced.
async fn extend(disk: &Disk, new: &[u64]) {
    for value in new {
        disk.borrow_mut().as_mut().unwrap().push(*value);
        tokio::task::yield_now().await;
    }
}

/// The part of the log of one process, and its images.
struct Writer {
    log: SharedLog,
    stream: Stream,
    images: Box<Images>,
}

impl std::ops::Deref for Writer {
    type Target = Stream;
    fn deref(&self) -> &Stream {
        &self.stream
    }
}

impl std::ops::DerefMut for Writer {
    fn deref_mut(&mut self) -> &mut Stream {
        &mut self.stream
    }
}

impl Writer {
    async fn is_current(&self) -> Result<bool, Error> {
        self.log.is_current(self.next().epoch).await
    }

    async fn publish(&mut self, disk: &Disk, name: &str) -> Result<bool, Error> {
        let index = disk.borrow().clone().unwrap();
        let id = format!("{}-{name}", self.next().epoch);
        store_image(&self.log, &id, &index).await?;
        self.images.publish(&id, after(&index)).await
    }
}

/// Put `image` in the place of the index.
async fn load(log: &SharedLog, image: &Image, disk: &Disk) -> Result<(), Error> {
    let index = load_image(log, &image.id).await;
    if index == Err(Error::NotFound) {
        // Only an image that is not the newest one any more is deleted.
        assert_ne!(log.image().await?.as_ref(), Some(image));
        return Err(Error::Backend);
    }
    let index = index?;
    assert_eq!(after(&index), image.from);
    *disk.borrow_mut() = Some(index);
    Ok(())
}

/// Bring the index on `disk` to the end of the log. `None` if somebody else is ahead.
async fn take_over(log: &SharedLog, lease: &Lease, disk: &Disk) -> Result<Option<Writer>, Error> {
    let at = disk.borrow().as_deref().map(after);
    end_log(log, log.follow(at), lease, disk).await
}

async fn end_log(
    log: &SharedLog,
    follower: Follower,
    lease: &Lease,
    disk: &Disk,
) -> Result<Option<Writer>, Error> {
    let mut takeover = follower.take_over(lease);
    loop {
        match takeover.next().await? {
            Step::Load(image) => load(log, &image, disk).await?,
            Step::Apply(entries) => extend(disk, &values(&entries)).await,
            Step::Begin(stream, images) => {
                let log = log.clone();
                let mut writer = Writer {
                    log,
                    stream,
                    images,
                };
                let first = [writer.next().epoch * 1000];
                let started = write(&mut writer, disk, &first).await?;
                return Ok(started.then_some(writer));
            }
            Step::Lost => return Ok(None),
        }
    }
}

/// Bring the index on `disk` to everything that is committed.
async fn catch_up(log: &SharedLog, follower: &mut Follower, disk: &Disk) -> Result<(), Error> {
    while let Some(next) = follower.next().await? {
        match next {
            Next::Load(image) => load(log, &image, disk).await?,
            Next::Apply(entries) => extend(disk, &values(&entries)).await,
        }
    }
    Ok(())
}

/// Commit in the log first and on the disk second.
async fn write(stream: &mut Stream, disk: &Disk, new: &[u64]) -> Result<bool, Error> {
    let stored = stream.append(segment(stream.next(), new)).await?;
    if stored {
        extend(disk, new).await;
    }
    Ok(stored)
}

/// The first writer, from an empty image.
async fn first_writer(log: &SharedLog, disk: &Disk) -> (Lease, Writer) {
    assert!(begin(log).await.unwrap());
    next_writer(log, disk).await
}

async fn next_writer(log: &SharedLog, disk: &Disk) -> (Lease, Writer) {
    loop {
        let seen = log.lease().await.unwrap();
        let id = format!("p{}", seen.as_ref().map_or(1, |lease| lease.epoch + 1));
        // Only a late claim of a process that is gone can be faster.
        let claimed = log.claim(seen.as_ref(), &id, "http://a").await;
        if let Some(lease) = claimed.unwrap() {
            let writer = take_over(log, &lease, disk).await;
            return (lease, writer.unwrap().expect("nobody else is there"));
        }
    }
}

#[tokio::test]
async fn a_new_writer_goes_on_where_the_last_one_ended() {
    let store = Unreliable::new(1, 0);
    let log = store.log();
    let (one, two) = (Disk::default(), Disk::default());
    let (_, mut first) = first_writer(&log, &one).await;
    assert_eq!(first.next(), place(1, 2));
    assert!(write(&mut first, &one, &[1001, 1002]).await.unwrap());
    assert!(write(&mut first, &one, &[1003]).await.unwrap());
    assert!(first.is_current().await.unwrap());

    let (_, mut second) = next_writer(&log, &two).await;
    let all = [1000, 1001, 1002, 1003, 2000];
    assert_eq!(*two.borrow().as_ref().unwrap(), all);
    assert_eq!(second.next(), place(2, 6));

    // The first one was only slow. It cannot commit, publish or answer any more.
    assert!(!write(&mut first, &one, &[1004]).await.unwrap());
    assert!(!first.is_current().await.unwrap());
    assert!(second.publish(&two, "two").await.unwrap());
    assert!(!first.publish(&one, "one").await.unwrap());

    // It goes on from its own index as the third.
    let (_, third) = next_writer(&log, &one).await;
    assert_eq!(
        *one.borrow().as_ref().unwrap(),
        [&all[..], &[3000]].concat()
    );
    assert_eq!(third.next(), place(3, 7));
    let names = ["0/1", "1/1", "1/2", "1/4", "1/5", "2/5", "2/6", "3/6"];
    assert_eq!(store.objects().await, names);
}

#[tokio::test]
async fn old_objects_are_deleted_but_never_a_seal() {
    let store = Unreliable::new(1, 0);
    let log = store.log();
    let (one, two) = (Disk::default(), Disk::default());
    let (_, mut first) = first_writer(&log, &one).await;
    assert!(write(&mut first, &one, &[1001]).await.unwrap());
    let (_, mut second) = next_writer(&log, &two).await;
    assert_eq!(second.images.entries_after(), 3);
    assert!(write(&mut second, &two, &[2001]).await.unwrap());
    // An image that was never published, one of a writer after this one, and a foreign object.
    for id in ["1-unused", "3-later"] {
        store_image(&log, id, &[7]).await.unwrap();
    }
    let path = Path::from("tenant/blobs/writer/images/foreign");
    store.inner.put(&path, "x".into()).await.unwrap();

    assert!(second.publish(&two, "a").await.unwrap());
    assert_eq!(second.images.entries_after(), 0);
    // Somebody may still load the image before it, and then needs the log from there on.
    assert_eq!(second.images.delete_old().await, Ok(1));
    assert_eq!(store.objects().await.len(), 6);
    let images = ["0-empty", "2-a", "3-later", "foreign"];
    assert_eq!(store.names("images").await, images);
    assert!(write(&mut second, &two, &[2002]).await.unwrap());
    assert_eq!(second.images.entries_after(), 1);

    // An image can neither go back nor contain more than the log, and it tells its writer.
    let wrong = [
        ("2-a", place(2, 6)),
        ("2-b", START),
        ("2-b", place(2, 7)),
        ("2-b", place(3, 1)),
        ("1-b", place(2, 6)),
        ("b", place(2, 6)),
    ];
    for (id, from) in wrong {
        let refused = second.images.publish(id, from).await;
        assert_eq!(refused, Err(Error::Configuration), "{id} {from:?}");
    }
    assert!(second.publish(&two, "b").await.unwrap());
    // Several may delete at the same time.
    let both = join(second.images.delete_old(), second.images.delete_old()).await;
    assert_eq!(both.0.unwrap() + both.1.unwrap(), 5);
    assert_eq!(store.objects().await, ["0/1", "1/3", "2/5"]);
    let images = ["2-a", "2-b", "3-later", "foreign"];
    assert_eq!(store.names("images").await, images);
    assert_eq!(second.images.delete_old().await, Ok(0));

    // The slot of the paused writer's last entry is free again. What it then sends is not part
    // of the log any more, and its next slot has the seal.
    let old = segment(place(1, 2), &[1001]);
    let path = Path::from(format!("tenant/blobs/writer/log/{:020}/{:020}", 1, 2));
    store.inner.put(&path, old.into()).await.unwrap();
    assert!(!write(&mut first, &one, &[1002]).await.unwrap());

    // An index from before the deletion has to be replaced by the image.
    *one.borrow_mut() = Some(vec![1000]);
    let (_, _third) = next_writer(&log, &one).await;
    let all = [1000, 1001, 2000, 2001, 2002, 3000];
    assert_eq!(*one.borrow().as_ref().unwrap(), all);
}

#[tokio::test]
async fn a_follower_gets_every_entry_and_can_become_the_writer() {
    let store = Unreliable::new(1, 0);
    let log = store.log();
    let (one, two) = (Disk::default(), Disk::default());
    let mut follower = log.follow(None);
    // Nothing was set up yet.
    assert_eq!(follower.next().await.err(), Some(Error::NotFound));
    let (_, mut first) = first_writer(&log, &one).await;
    for round in 0..3 {
        assert!(write(&mut first, &one, &[1001 + round]).await.unwrap());
        catch_up(&log, &mut follower, &two).await.unwrap();
        assert_eq!(two, one);
        assert!(follower.next().await.unwrap().is_none());
    }

    // It fell behind, and the log that it needs is gone.
    for (round, name) in ["a", "b"].into_iter().enumerate() {
        assert!(write(&mut first, &one, &[1010 + round as u64])
            .await
            .unwrap());
        assert!(first.publish(&one, name).await.unwrap());
        first.images.delete_old().await.unwrap();
    }
    assert!(write(&mut first, &one, &[1020]).await.unwrap());
    catch_up(&log, &mut follower, &two).await.unwrap();
    assert_eq!(two, one);

    // It follows into the stream of the next writer, and then ends that one itself.
    let (_, mut second) = next_writer(&log, &one).await;
    catch_up(&log, &mut follower, &two).await.unwrap();
    assert_eq!(two, one);
    assert!(write(&mut second, &one, &[2001]).await.unwrap());
    let seen = log.lease().await.unwrap();
    let lease = log.claim(seen.as_ref(), "c", "http://c").await.unwrap();
    let third = end_log(&log, follower, &lease.unwrap(), &two).await;
    assert!(third.unwrap().is_some());
    extend(&one, &[3000]).await;
    assert_eq!(two, one);
    assert!(!write(&mut second, &one, &[2002]).await.unwrap());

    // A process that starts again inside a group gets the rest of it.
    let (_, mut fourth) = next_writer(&log, &two).await;
    assert!(write(&mut fourth, &two, &[4001, 4002, 4003]).await.unwrap());
    let all = two.borrow().clone().unwrap();
    for len in 1..=all.len() {
        *one.borrow_mut() = Some(all[..len].to_vec());
        let mut follower = log.follow(one.borrow().as_deref().map(after));
        catch_up(&log, &mut follower, &one).await.unwrap();
        assert_eq!(one, two, "from {len}");
    }
}

#[tokio::test]
async fn an_upload_is_seen_when_it_is_complete() {
    let store = Unreliable::new(1, 0);
    let log = store.log();
    let missing = log.read_image("1-a", 0).await.err();
    assert_eq!(missing, Some(Error::NotFound));
    let mut upload = log.upload_image("1-a", 1 << 40).await.unwrap();
    // More than one part.
    let piece = Bytes::from(vec![7; 1 << 20]);
    for _ in 0..240 {
        upload.write(piece.clone()).await.unwrap();
    }
    assert!(store.names("images").await.is_empty());
    upload.finish().await.unwrap();
    assert_eq!(log.image_length("1-a").await, Ok(240 << 20));
    let rest = log.read_image("1-a", (240 << 20) - 3).await.unwrap();
    let rest: Vec<Bytes> = rest.try_collect().await.unwrap();
    assert_eq!(rest.concat(), [7; 3]);

    let mut upload = log.upload_image("1-b", 1).await.unwrap();
    upload.write(piece).await.unwrap();
    assert_eq!(store.aborted.load(Relaxed), 0);
    drop(upload);
    tokio::task::yield_now().await;
    assert_eq!(store.aborted.load(Relaxed), 1);
    assert_eq!(store.names("images").await, ["1-a"]);
    for id in ["a", "x-a", "1-A", "1-a/b", "1-.."] {
        let refused = log.upload_image(id, 1).await.err();
        assert_eq!(refused, Some(Error::InvalidKey), "{id}");
    }
}

#[tokio::test]
async fn an_index_that_ends_inside_a_group_gets_the_rest_of_it() {
    let store = Unreliable::new(1, 0);
    let log = store.log();
    let (one, two) = (Disk::default(), Disk::default());
    let (_, mut first) = first_writer(&log, &one).await;
    assert!(write(&mut first, &one, &[1001]).await.unwrap());
    let group = [1002, 1003, 1004, 1005];
    assert!(write(&mut first, &one, &group).await.unwrap());

    // Every beginning of the log, whether a group ends there or not.
    let mut all = one.borrow().clone().unwrap();
    for len in 1..=6 {
        *two.borrow_mut() = Some(all[..len].to_vec());
        let (_, stream) = next_writer(&log, &two).await;
        let epoch = stream.next().epoch;
        all.push(epoch * 1000);
        assert_eq!(*two.borrow().as_ref().unwrap(), all, "from {len}");
    }

    // An image from the end of the index, and one from after it.
    let (_, mut last) = next_writer(&log, &two).await;
    assert!(last.publish(&two, "before").await.unwrap());
    assert!(write(&mut last, &two, &[8001, 8002]).await.unwrap());
    assert!(last.publish(&two, "last").await.unwrap());
    last.images.delete_old().await.unwrap();
    let all = two.borrow().clone().unwrap();
    for (len, epoch) in [(all.len(), 9), (all.len() - 1, 10), (3, 11)] {
        *one.borrow_mut() = Some(all[..len].to_vec());
        next_writer(&log, &one).await;
        let index = one.borrow().clone().unwrap();
        assert!(index.starts_with(&all), "{index:?} from {len}");
        assert_eq!(index.last(), Some(&(epoch * 1000)));
    }
}

#[tokio::test]
async fn an_index_with_more_than_the_log_is_reported() {
    // An object that somebody deleted, and an entry that was never stored.
    for deleted in [false, true] {
        let store = Unreliable::new(1, 0);
        let (log, disk) = (store.log(), Disk::default());
        let (_, mut writer) = first_writer(&log, &disk).await;
        assert!(write(&mut writer, &disk, &[1001, 1002]).await.unwrap());
        if deleted {
            let path = Path::from(format!("tenant/blobs/writer/log/{:020}/{:020}", 1, 2));
            store.inner.delete(&path).await.unwrap();
        } else {
            extend(&disk, &[1003]).await;
        }
        let seen = log.lease().await.unwrap();
        let lease = log.claim(seen.as_ref(), "b", "http://b").await.unwrap();
        let next = take_over(&log, &lease.unwrap(), &disk).await;
        assert_eq!(next.err(), Some(Error::Damaged), "deleted {deleted}");
        // Nothing was written, so the log is as it was.
        assert_eq!(store.objects().await.len(), 3 - usize::from(deleted));
    }
}

#[tokio::test]
async fn one_of_two_candidates_wins() {
    let store = Unreliable::new(1, 0);
    let log = store.log();
    assert!(begin(&log).await.unwrap());
    assert!(!log.begin("0-other", START).await.unwrap());
    assert_eq!(log.lease().await, Ok(None));
    let mut lease = log.claim(None, "a", "http://a").await.unwrap().unwrap();
    assert_eq!(log.claim(None, "b", "http://b").await, Ok(None));
    let seen = log.lease().await.unwrap().unwrap();
    assert_eq!((seen.epoch, seen.address.as_deref()), (1, Some("http://a")));
    assert!(log.renew(&mut lease).await.unwrap());
    // The holder was alive in between.
    assert_eq!(log.claim(Some(&seen), "b", "http://b").await, Ok(None));
    let seen = log.lease().await.unwrap().unwrap();
    assert_eq!(seen, lease);
    assert_eq!(seen.renewal, 1);
    // A renewal that nobody waited for does not take the lease away.
    let mut same = seen.clone();
    assert!(log.renew(&mut same).await.unwrap());
    assert!(log.renew(&mut lease).await.unwrap());
    assert_eq!(lease.renewal, 2);
    assert!(log.renew(&mut same).await.unwrap());
    // It gives the lease back.
    assert!(log.release(&mut lease).await.unwrap());
    assert_eq!(lease.renewal, 4);
    assert_eq!(log.claim(Some(&seen), "b", "http://b").await, Ok(None));
    let seen = log.lease().await.unwrap().unwrap();
    assert_eq!((seen.epoch, seen.address.as_ref()), (1, None));
    let next = log.claim(Some(&seen), "b", "http://b").await.unwrap();
    assert_eq!(next.as_ref().unwrap().epoch, 2);
    assert!(!log.renew(&mut lease).await.unwrap());
    assert!(!log.release(&mut lease).await.unwrap());

    // The lower epoch finds the seal of the higher one, wherever it is by then.
    let (one, two) = (Disk::default(), Disk::default());
    let ahead = take_over(&log, &next.unwrap(), &two).await;
    assert!(ahead.unwrap().is_some());
    let behind = take_over(&log, &lease, &one).await;
    assert!(behind.unwrap().is_none());
}

#[tokio::test]
async fn an_unclear_append_can_only_be_repeated() {
    let store = Unreliable::new(5, 0);
    let (log, disk) = (store.log(), Disk::default());
    let (_, mut writer) = first_writer(&log, &disk).await;
    let entry = segment(writer.next(), &[1001]);
    store.down.store(true, Relaxed);
    assert_eq!(writer.append(entry.clone()).await, Err(Error::Backend));
    let other = segment(writer.next(), &[1002]);
    assert_eq!(writer.append(other).await, Err(Error::AlreadyExists));
    store.down.store(false, Relaxed);
    assert_eq!(writer.append(entry).await, Ok(true));
    store.down.store(true, Relaxed);
    let mut lease = log.lease().await.unwrap().unwrap();
    assert_eq!(log.renew(&mut lease).await, Err(Error::Backend));
    store.down.store(false, Relaxed);
    assert_eq!(log.renew(&mut lease).await, Ok(true));
    // One object cannot be too long to look back in.
    let long = segment(writer.next(), &[1002; 1025]);
    assert_eq!(writer.append(long).await, Err(Error::Configuration));
    // It goes only into the slot that is next.
    let gap = segment(place(1, 5), &[1005]);
    assert_eq!(writer.append(gap).await, Err(Error::Damaged));
    // Nobody else puts entries there.
    let path = Path::from(format!("tenant/blobs/writer/log/{:020}/{:020}", 1, 3));
    let foreign = segment(place(1, 3), &[7]);
    store.inner.put(&path, foreign.into()).await.unwrap();
    let entry = segment(writer.next(), &[1002]);
    assert_eq!(writer.append(entry).await, Err(Error::Damaged));
}

#[tokio::test]
async fn a_damaged_object_is_reported() {
    let good = segment(place(1, 2), &[1001, 1002]);
    let cut = good.slice(..good.len() - 1);
    let elsewhere = segment(place(1, 3), &[1001]);
    let empty = segment(place(1, 2), &[]);
    let mut gap = good.to_vec();
    gap[60] = 9;
    let seal = |magic: &[u8], numbers: [u64; 3]| {
        let numbers = numbers.iter().flat_map(|number| number.to_le_bytes());
        Bytes::from_iter(magic.iter().copied().chain(numbers))
    };
    let backwards = seal(b"SPQSEAL1", [1, 2, 1]);
    let unknown = seal(b"SPQSEAL2", [1, 2, 2]);
    let other_slot = seal(b"SPQSEAL1", [1, 3, 2]);
    let other_stream = seal(b"SPQSEAL1", [0, 2, 2]);
    let bad = [
        cut,
        elsewhere,
        empty,
        gap.into(),
        backwards,
        unknown,
        other_slot,
        other_stream,
    ];
    for body in bad {
        let store = Unreliable::new(1, 0);
        let (log, disk) = (store.log(), Disk::default());
        first_writer(&log, &disk).await;
        let path = Path::from(format!("tenant/blobs/writer/log/{:020}/{:020}", 1, 2));
        store.inner.put(&path, body.into()).await.unwrap();
        let lease = log.lease().await.unwrap();
        let lease = log.claim(lease.as_ref(), "b", "http://b").await;
        let next = take_over(&log, &lease.unwrap().unwrap(), &disk).await;
        assert_eq!(next.err(), Some(Error::Damaged));
    }
    let store = Unreliable::new(1, 0);
    let path = Path::from("tenant/blobs/writer/lease");
    for body in [
        "",
        "1 0 a http://a",
        "x 0 a http://a\n",
        "1 0 a http://a b\n",
    ] {
        store.inner.put(&path, body.into()).await.unwrap();
        assert_eq!(store.log().lease().await, Err(Error::Damaged), "{body}");
    }
    for (holder, address) in [("a b", "http://a"), ("a", ""), ("a", "-")] {
        let refused = store.log().claim(None, holder, address).await;
        assert_eq!(refused, Err(Error::Configuration));
    }
}

/// Stops polling after some steps: a crash at any request.
async fn crash_after<F: Future>(polls: u64, future: F) -> Option<F::Output> {
    let mut future = pin!(future);
    let mut left = polls;
    std::future::poll_fn(move |context| {
        if left == 0 {
            return std::task::Poll::Ready(None);
        }
        left -= 1;
        Pin::new(&mut future).as_mut().poll(context).map(Some)
    })
    .await
}

/// What the clients of all writers know.
#[derive(Default)]
struct Observer {
    confirmed: RefCell<Vec<u64>>,
    writers: RefCell<u64>,
    refused: RefCell<u64>,
}

/// One life of a server process.
async fn live(dice: &Dice, log: &SharedLog, disk: &Disk, observer: &Observer) -> Result<(), Error> {
    let mut follower = log.follow(disk.borrow().as_deref().map(after));
    for _ in 0..dice.roll(4) {
        let before = observer.confirmed.borrow().clone();
        catch_up(log, &mut follower, disk).await?;
        let index = disk.borrow().clone().unwrap();
        let has_all = before.iter().all(|value| index.contains(value));
        assert!(has_all, "{before:?} is not in {index:?}");
    }
    let seen = log.lease().await?;
    let id = dice.roll(u64::MAX).to_string();
    let Some(mut lease) = log.claim(seen.as_ref(), &id, "http://a").await? else {
        return Ok(());
    };
    let Some(mut writer) = end_log(log, follower, &lease, disk).await? else {
        return Ok(());
    };
    *observer.writers.borrow_mut() += 1;
    for count in 1..=6 {
        match dice.roll(6) {
            0 => {
                if !writer.publish(disk, &format!("{id}-{count}")).await? {
                    break;
                }
                writer.images.delete_old().await?;
            }
            1 => {
                let before = observer.confirmed.borrow().clone();
                if writer.is_current().await? {
                    let index = disk.borrow().clone().unwrap();
                    let answered = before.iter().all(|value| index.contains(value));
                    assert!(answered, "{before:?} is not in {index:?}");
                }
            }
            2 => drop(log.renew(&mut lease).await?),
            _ => {
                let first = lease.epoch * 1000 + 3 * count;
                let new = &[first, first + 1, first + 2][..1 + dice.roll(3) as usize];
                let mut stored = write(&mut writer, disk, new).await;
                if stored == Err(Error::Backend) {
                    stored = write(&mut writer, disk, new).await;
                }
                if !stored? {
                    *observer.refused.borrow_mut() += 1;
                    break;
                }
                observer.confirmed.borrow_mut().extend(new);
            }
        }
    }
    Ok(())
}

/// Several processes that live and die at the same time.
async fn overlap(dice: &Dice, log: &SharedLog, disks: &[Disk], observer: &Observer) {
    while begin(log).await == Err(Error::Backend) {}
    let processes = disks.iter().map(|disk| async {
        for _ in 0..4 {
            let life = live(dice, log, disk, observer);
            match crash_after(40 + dice.roll(400), life).await {
                None | Some(Ok(()) | Err(Error::Backend)) => {}
                Some(Err(error)) => panic!("{error}"),
            }
            if dice.roll(4) == 0 {
                disk.borrow_mut().take();
            }
        }
    });
    join_all(processes).await;
}

/// A last writer has everything that was confirmed, once, and no index has anything else.
async fn check_history(log: &SharedLog, disks: &[Disk], observer: &Observer) {
    let last = Disk::default();
    next_writer(log, &last).await;
    let history = last.take().unwrap();
    let mut once = history.clone();
    once.sort_unstable();
    once.dedup();
    assert_eq!(once.len(), history.len(), "{history:?}");
    for value in observer.confirmed.borrow().iter() {
        assert!(history.contains(value), "{value} is not in {history:?}");
    }
    for index in disks.iter().filter_map(Disk::take) {
        assert!(history.starts_with(&index), "{index:?} and {history:?}");
    }
}

#[tokio::test]
async fn nothing_confirmed_is_lost_whatever_happens() {
    let observer = Observer::default();
    for seed in 1..=2000 {
        observer.confirmed.borrow_mut().clear();
        let store = Unreliable::new(seed, 6);
        let (log, disks) = (store.log(), <[Disk; 3]>::default());
        // The seed of a failure is in the captured output.
        println!("seed {seed}");
        overlap(&store.dice, &log, &disks, &observer).await;
        store.trouble.store(0, Relaxed);
        check_history(&log, &disks, &observer).await;
    }
    // The test means nothing if these things do not happen.
    let (writers, refused) = (observer.writers.take(), observer.refused.take());
    assert!(writers > 8000 && refused > 800, "{writers} {refused}");
}

/// Like the server's `minio_` tests, this needs a dedicated bucket.
#[cfg(feature = "aws")]
#[tokio::test]
#[ignore = "needs LWS_BLOB_TEST_URL, _ENDPOINT, _ACCESS_KEY and _SECRET_KEY"]
async fn minio_keeps_everything_that_was_confirmed() {
    let var = |name: &str| {
        let name = format!("LWS_BLOB_TEST_{name}");
        std::env::var(&name).unwrap_or_else(|_| panic!("set {name}"))
    };
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos() as u64;
    println!("seed {now}");
    let dice = Dice::new(now);
    for round in 0..5 {
        let store = ObjectBlobStore::from_url(
            &format!("{}/log-{now}-{round}", var("URL")),
            [
                ("aws_endpoint", var("ENDPOINT")),
                ("aws_access_key_id", var("ACCESS_KEY")),
                ("aws_secret_access_key", var("SECRET_KEY")),
                ("aws_region", "us-east-1".into()),
                ("aws_allow_http", "true".into()),
            ],
        );
        let log = store.unwrap().shared_log();
        let disks = <[Disk; 3]>::default();
        let observer = Observer::default();
        overlap(&dice, &log, &disks, &observer).await;
        check_history(&log, &disks, &observer).await;
        assert!(observer.writers.take() > 1);
    }
}
