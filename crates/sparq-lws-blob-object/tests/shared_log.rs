//! The shared log over a store that loses answers and lets writes arrive late.
#![cfg(not(target_arch = "wasm32"))]

use std::cell::RefCell;
use std::collections::HashMap;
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
    PutResult,
};
use sparq_lws_blob_object::{Error, Lease, ObjectBlobStore, Place, SharedLog, Step, Stream};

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
    late: Mutex<Vec<Put>>,
}

impl std::fmt::Display for Unreliable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unreliable store")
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

    async fn objects(&self) -> Vec<String> {
        let root = Path::from("tenant/blobs/writer/log");
        let list = self.inner.list(Some(&root));
        let names = list.map_ok(|meta| {
            let parts = meta.location.prefix_match(&root).unwrap();
            let numbers = parts.map(|part| part.as_ref().parse::<u64>().unwrap());
            numbers.map(|n| n.to_string()).collect::<Vec<_>>().join("/")
        });
        let mut names: Vec<_> = names.try_collect().await.unwrap();
        names.sort();
        names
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
        _: &Path,
        _: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        unreachable!()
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
/// Images that were stored, by their names.
type Images = RefCell<HashMap<String, Vec<u64>>>;

/// The log goes on here. A real index knows this from its position alone too.
fn after(index: &[u64]) -> Place {
    let epoch = index.last().map_or(0, |value| epoch_of(*value));
    place(epoch, 1 + index.len() as u64)
}

fn empty_image() -> Images {
    RefCell::new(HashMap::from([("empty".to_owned(), Vec::new())]))
}

/// The process may stop after each entry, as in a journal that was not yet synced.
async fn extend(disk: &Disk, new: &[u64]) {
    for value in new {
        disk.borrow_mut().as_mut().unwrap().push(*value);
        tokio::task::yield_now().await;
    }
}

/// Bring the index on `disk` to the end of the log. `None` if somebody else is ahead.
async fn take_over(
    log: &SharedLog,
    lease: &Lease,
    disk: &Disk,
    images: &Images,
) -> Result<Option<Stream>, Error> {
    let mut takeover = log.take_over(lease, disk.borrow().as_deref().map(after));
    loop {
        match takeover.next().await? {
            Step::Load(image) => {
                let index = images.borrow()[&image.id].clone();
                assert_eq!(after(&index), image.from);
                *disk.borrow_mut() = Some(index);
            }
            Step::Apply(entries) => extend(disk, &values(&entries)).await,
            Step::Begin(mut stream) => {
                let first = [stream.next().epoch * 1000];
                let started = write(&mut stream, disk, &first).await?;
                return Ok(started.then_some(stream));
            }
            Step::Lost => return Ok(None),
        }
    }
}

/// Commit in the log first and on the disk second.
async fn write(stream: &mut Stream, disk: &Disk, new: &[u64]) -> Result<bool, Error> {
    let stored = stream.append(segment(stream.next(), new)).await?;
    if stored {
        extend(disk, new).await;
    }
    Ok(stored)
}

async fn publish(
    stream: &mut Stream,
    disk: &Disk,
    images: &Images,
    id: &str,
) -> Result<bool, Error> {
    let index = disk.borrow().clone().unwrap();
    let from = after(&index);
    images.borrow_mut().insert(id.to_owned(), index);
    stream.publish(id, from).await
}

/// The first writer, from an empty image.
async fn first_writer(log: &SharedLog, disk: &Disk, images: &Images) -> (Lease, Stream) {
    assert!(log.begin("empty", START).await.unwrap());
    next_writer(log, disk, images).await
}

async fn next_writer(log: &SharedLog, disk: &Disk, images: &Images) -> (Lease, Stream) {
    loop {
        let seen = log.lease().await.unwrap();
        let id = format!("p{}", seen.as_ref().map_or(1, |lease| lease.epoch + 1));
        // Only a late claim of a process that is gone can be faster.
        let claimed = log.claim(seen.as_ref(), &id, "http://a").await;
        if let Some(lease) = claimed.unwrap() {
            let stream = take_over(log, &lease, disk, images).await;
            return (lease, stream.unwrap().expect("nobody else is there"));
        }
    }
}

#[tokio::test]
async fn a_new_writer_goes_on_where_the_last_one_ended() {
    let store = Unreliable::new(1, 0);
    let (log, images) = (store.log(), empty_image());
    let (one, two) = (Disk::default(), Disk::default());
    let (_, mut first) = first_writer(&log, &one, &images).await;
    assert_eq!(first.next(), place(1, 2));
    assert!(write(&mut first, &one, &[1001, 1002]).await.unwrap());
    assert!(write(&mut first, &one, &[1003]).await.unwrap());
    assert!(first.is_current().await.unwrap());

    let (_, mut second) = next_writer(&log, &two, &images).await;
    let all = [1000, 1001, 1002, 1003, 2000];
    assert_eq!(*two.borrow().as_ref().unwrap(), all);
    assert_eq!(second.next(), place(2, 6));

    // The first one was only slow. It cannot commit, publish or answer any more.
    assert!(!write(&mut first, &one, &[1004]).await.unwrap());
    assert!(!first.is_current().await.unwrap());
    assert!(publish(&mut second, &two, &images, "two").await.unwrap());
    assert!(!publish(&mut first, &one, &images, "one").await.unwrap());

    // It goes on from its own index as the third.
    let (_, third) = next_writer(&log, &one, &images).await;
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
    let (log, images) = (store.log(), empty_image());
    let (one, two) = (Disk::default(), Disk::default());
    let (_, mut first) = first_writer(&log, &one, &images).await;
    assert!(write(&mut first, &one, &[1001]).await.unwrap());
    let (_, mut second) = next_writer(&log, &two, &images).await;
    assert!(write(&mut second, &two, &[2001]).await.unwrap());
    assert!(publish(&mut second, &two, &images, "two").await.unwrap());
    assert!(write(&mut second, &two, &[2002]).await.unwrap());

    // An image can neither go back nor contain more than the log.
    for wrong in [START, place(2, 8), place(3, 1)] {
        let refused = second.publish("wrong", wrong).await;
        assert_eq!(refused, Err(Error::Configuration));
    }
    let past = place(2, 6);
    assert_eq!(second.forget_before(past).await, Err(Error::Configuration));
    let from = second.image().from;
    // The writer that was replaced may delete at the same time.
    let both = join(second.forget_before(from), second.forget_before(from)).await;
    assert_eq!(both.0.unwrap() + both.1.unwrap(), 4);
    assert_eq!(store.objects().await, ["0/1", "1/3", "2/5"]);
    assert_eq!(second.forget_before(from).await, Ok(0));

    // The slot of the paused writer's last entry is free again. What it then sends is not part
    // of the log any more, and its next slot has the seal.
    let old = segment(place(1, 2), &[1001]);
    let path = Path::from(format!("tenant/blobs/writer/log/{:020}/{:020}", 1, 2));
    store.inner.put(&path, old.into()).await.unwrap();
    assert!(!write(&mut first, &one, &[1002]).await.unwrap());

    // An index from before the deletion has to be replaced by the image.
    *one.borrow_mut() = Some(vec![1000]);
    let (_, _third) = next_writer(&log, &one, &images).await;
    let all = [1000, 1001, 2000, 2001, 2002, 3000];
    assert_eq!(*one.borrow().as_ref().unwrap(), all);
}

#[tokio::test]
async fn an_index_that_ends_inside_a_group_gets_the_rest_of_it() {
    let store = Unreliable::new(1, 0);
    let (log, images) = (store.log(), empty_image());
    let (one, two) = (Disk::default(), Disk::default());
    let (_, mut first) = first_writer(&log, &one, &images).await;
    assert!(write(&mut first, &one, &[1001]).await.unwrap());
    let group = [1002, 1003, 1004, 1005];
    assert!(write(&mut first, &one, &group).await.unwrap());

    // Every beginning of the log, whether a group ends there or not.
    let mut all = one.borrow().clone().unwrap();
    for len in 1..=6 {
        *two.borrow_mut() = Some(all[..len].to_vec());
        let (_, stream) = next_writer(&log, &two, &images).await;
        let epoch = stream.next().epoch;
        all.push(epoch * 1000);
        assert_eq!(*two.borrow().as_ref().unwrap(), all, "from {len}");
    }

    // An image from the end of the index, and one from after it.
    let (_, mut last) = next_writer(&log, &two, &images).await;
    assert!(write(&mut last, &two, &[8001, 8002]).await.unwrap());
    assert!(publish(&mut last, &two, &images, "last").await.unwrap());
    last.forget_before(last.image().from).await.unwrap();
    let all = two.borrow().clone().unwrap();
    for (len, epoch) in [(all.len(), 9), (all.len() - 1, 10), (3, 11)] {
        *one.borrow_mut() = Some(all[..len].to_vec());
        next_writer(&log, &one, &images).await;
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
        let (log, images, disk) = (store.log(), empty_image(), Disk::default());
        let (_, mut writer) = first_writer(&log, &disk, &images).await;
        assert!(write(&mut writer, &disk, &[1001, 1002]).await.unwrap());
        if deleted {
            let path = Path::from(format!("tenant/blobs/writer/log/{:020}/{:020}", 1, 2));
            store.inner.delete(&path).await.unwrap();
        } else {
            extend(&disk, &[1003]).await;
        }
        let seen = log.lease().await.unwrap();
        let lease = log.claim(seen.as_ref(), "b", "http://b").await.unwrap();
        let next = take_over(&log, &lease.unwrap(), &disk, &images).await;
        assert_eq!(next.err(), Some(Error::Damaged), "deleted {deleted}");
        // Nothing was written, so the log is as it was.
        assert_eq!(store.objects().await.len(), 3 - usize::from(deleted));
    }
}

#[tokio::test]
async fn one_of_two_candidates_wins() {
    let store = Unreliable::new(1, 0);
    let (log, images) = (store.log(), empty_image());
    assert!(log.begin("empty", START).await.unwrap());
    assert!(!log.begin("other", START).await.unwrap());
    assert_eq!(log.lease().await, Ok(None));
    let mut lease = log.claim(None, "a", "http://a").await.unwrap().unwrap();
    assert_eq!(log.claim(None, "b", "http://b").await, Ok(None));
    let seen = log.lease().await.unwrap().unwrap();
    assert_eq!((seen.epoch, seen.address.as_str()), (1, "http://a"));
    assert!(log.renew(&mut lease).await.unwrap());
    // The holder was alive in between.
    assert_eq!(log.claim(Some(&seen), "b", "http://b").await, Ok(None));
    let seen = log.lease().await.unwrap().unwrap();
    assert_eq!(seen, lease);
    assert_eq!(seen.renewal, 1);
    let next = log.claim(Some(&seen), "b", "http://b").await.unwrap();
    assert_eq!(next.as_ref().unwrap().epoch, 2);
    assert!(!log.renew(&mut lease).await.unwrap());

    // The lower epoch finds the seal of the higher one, wherever it is by then.
    let (one, two) = (Disk::default(), Disk::default());
    let ahead = take_over(&log, &next.unwrap(), &two, &images).await;
    assert!(ahead.unwrap().is_some());
    let behind = take_over(&log, &lease, &one, &images).await;
    assert!(behind.unwrap().is_none());
}

#[tokio::test]
async fn an_unclear_append_can_only_be_repeated() {
    let store = Unreliable::new(5, 0);
    let (log, images, disk) = (store.log(), empty_image(), Disk::default());
    let (_, mut writer) = first_writer(&log, &disk, &images).await;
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
        let (log, images, disk) = (store.log(), empty_image(), Disk::default());
        first_writer(&log, &disk, &images).await;
        let path = Path::from(format!("tenant/blobs/writer/log/{:020}/{:020}", 1, 2));
        store.inner.put(&path, body.into()).await.unwrap();
        let lease = log.lease().await.unwrap();
        let lease = log.claim(lease.as_ref(), "b", "http://b").await;
        let next = take_over(&log, &lease.unwrap().unwrap(), &disk, &images).await;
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
    let two_words = store.log().claim(None, "a b", "http://a").await;
    assert_eq!(two_words, Err(Error::Configuration));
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
async fn live(
    dice: &Dice,
    log: &SharedLog,
    disk: &Disk,
    images: &Images,
    observer: &Observer,
) -> Result<(), Error> {
    let seen = log.lease().await?;
    let id = dice.roll(u64::MAX).to_string();
    let Some(mut lease) = log.claim(seen.as_ref(), &id, "http://a").await? else {
        return Ok(());
    };
    let Some(mut stream) = take_over(log, &lease, disk, images).await? else {
        return Ok(());
    };
    *observer.writers.borrow_mut() += 1;
    for count in 1..=6 {
        match dice.roll(6) {
            0 => {
                let id = format!("{id}-{count}");
                if !publish(&mut stream, disk, images, &id).await? {
                    break;
                }
                stream.forget_before(stream.image().from).await?;
            }
            1 => {
                let before = observer.confirmed.borrow().clone();
                if stream.is_current().await? {
                    let index = disk.borrow().clone().unwrap();
                    let answered = before.iter().all(|value| index.contains(value));
                    assert!(answered, "{before:?} is not in {index:?}");
                }
            }
            2 => drop(log.renew(&mut lease).await?),
            _ => {
                let first = lease.epoch * 1000 + 3 * count;
                let new = &[first, first + 1, first + 2][..1 + dice.roll(3) as usize];
                let mut stored = write(&mut stream, disk, new).await;
                if stored == Err(Error::Backend) {
                    stored = write(&mut stream, disk, new).await;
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
async fn overlap(
    dice: &Dice,
    log: &SharedLog,
    disks: &[Disk],
    images: &Images,
    observer: &Observer,
) {
    while log.begin("empty", START).await == Err(Error::Backend) {}
    let processes = disks.iter().map(|disk| async {
        for _ in 0..4 {
            let life = live(dice, log, disk, images, observer);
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
async fn check_history(log: &SharedLog, disks: &[Disk], images: &Images, observer: &Observer) {
    let last = Disk::default();
    next_writer(log, &last, images).await;
    let history = last.take().unwrap();
    let mut once = history.clone();
    once.sort_unstable();
    once.dedup();
    assert_eq!(once.len(), history.len(), "{history:?}");
    for value in observer.confirmed.borrow().iter() {
        assert!(history.contains(value), "{value} is not in {history:?}");
    }
    let images = images.borrow();
    let indexes = disks.iter().filter_map(Disk::take);
    for index in indexes.chain(images.values().cloned()) {
        assert!(history.starts_with(&index), "{index:?} and {history:?}");
    }
}

#[tokio::test]
async fn nothing_confirmed_is_lost_whatever_happens() {
    let observer = Observer::default();
    for seed in 1..=2000 {
        observer.confirmed.borrow_mut().clear();
        let store = Unreliable::new(seed, 6);
        let (log, images, disks) = (store.log(), empty_image(), <[Disk; 3]>::default());
        // The seed of a failure is in the captured output.
        println!("seed {seed}");
        overlap(&store.dice, &log, &disks, &images, &observer).await;
        store.trouble.store(0, Relaxed);
        check_history(&log, &disks, &images, &observer).await;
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
        let (images, disks) = (empty_image(), <[Disk; 3]>::default());
        let observer = Observer::default();
        overlap(&dice, &log, &disks, &images, &observer).await;
        check_history(&log, &disks, &images, &observer).await;
        assert!(observer.writers.take() > 1);
    }
}
