//! The classes that JavaScript uses.

use std::cell::{Cell, RefCell, RefMut};
use std::fmt::Display;
use std::future::Future;
use std::io;
use std::pin::Pin;

use js_sys::{Array, Date, Promise, Reflect, Uint8Array};
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::Epoch;
use sparq_e2ee_sync as sync;
use sparq_e2ee_sync::{AsyncTransport, ConnectionLimits, Error, Invitation, Settings, Store};
use sparq_engine::QueryBudget;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, JsFuture};
use zeroize::Zeroizing;

use crate::json;

type Result<T> = std::result::Result<T, JsValue>;

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = r#"
/** Named records, for one client at a time. */
export interface RecordStore {
  names(): string[];
  read(name: string): Uint8Array;
  /** Create or replace a record. It may reach the disk later, but in this order. */
  write(name: string, bytes: Uint8Array, durable: boolean): void;
  /** Delete a record if there is one, in the same order as what is written. */
  remove(name: string): void;
  /** Resolves once all durable writes so far are on disk. If one fails, all later ones must. */
  persisted(): Promise<void>;
}

/** A connection to a broker that carries whole frames. */
export interface Transport {
  send(frame: Uint8Array): Promise<void>;
  /** The next frame, or `undefined` if none came for a while. Rejects once the connection is gone. */
  next(): Promise<Uint8Array | undefined>;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "RecordStore")]
    pub type RecordStore;

    #[wasm_bindgen(method, structural, catch)]
    fn names(this: &RecordStore) -> Result<Array>;

    #[wasm_bindgen(method, structural, catch)]
    fn read(this: &RecordStore, name: &str) -> Result<Uint8Array>;

    #[wasm_bindgen(method, structural, catch)]
    fn write(this: &RecordStore, name: &str, bytes: Uint8Array, durable: bool) -> Result<()>;

    #[wasm_bindgen(method, structural, catch)]
    fn remove(this: &RecordStore, name: &str) -> Result<()>;

    #[wasm_bindgen(method, structural, catch)]
    fn persisted(this: &RecordStore) -> Result<Promise>;

    #[wasm_bindgen(typescript_type = "Transport")]
    pub type Transport;

    #[wasm_bindgen(method, structural, catch)]
    fn send(this: &Transport, frame: Uint8Array) -> Result<Promise>;

    #[wasm_bindgen(method, structural, catch)]
    fn next(this: &Transport) -> Result<Promise>;
}

fn exception(code: &str, message: impl Display) -> JsValue {
    let error = js_sys::Error::new(&message.to_string());
    let _ = Reflect::set(&error, &"code".into(), &code.into());
    error.into()
}

fn throw(error: Error) -> JsValue {
    exception(json::code(&error), error)
}

fn invalid(why: &str) -> JsValue {
    exception("invalid", why)
}

fn busy() -> JsValue {
    invalid("this object is in use")
}

/// What a store or a transport of the page threw.
fn thrown(error: JsValue) -> io::Error {
    let message = match error.dyn_ref::<js_sys::Error>() {
        Some(error) => String::from(error.message()),
        None => format!("{error:?}"),
    };
    io::Error::other(message)
}

struct PageStore(RecordStore);

impl Store for PageStore {
    fn names(&self) -> io::Result<Vec<String>> {
        let names = self.0.names().map_err(thrown)?;
        let text = |name: JsValue| name.as_string().ok_or(io::ErrorKind::InvalidData.into());
        names.iter().map(text).collect()
    }

    fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        let bytes = self.0.read(name).map_err(thrown)?;
        Ok(bytes.to_vec())
    }

    fn write(&mut self, name: &str, bytes: &[u8], durable: bool) -> io::Result<()> {
        let written = self.0.write(name, bytes.into(), durable);
        written.map_err(thrown)
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        self.0.remove(name).map_err(thrown)
    }

    fn persisted(&self) -> Pin<Box<dyn Future<Output = io::Result<()>>>> {
        let written = self.0.persisted();
        Box::pin(async {
            let written = JsFuture::from(written.map_err(thrown)?).await;
            written.map(drop).map_err(thrown)
        })
    }
}

struct PageTransport(Transport);

/// Every future here runs to its end, as a promise does, so no frame is lost.
impl AsyncTransport for PageTransport {
    async fn send_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        let sent = self.0.send(frame.into()).map_err(thrown)?;
        JsFuture::from(sent).await.map(drop).map_err(thrown)
    }

    async fn next_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        let next = JsFuture::from(self.0.next().map_err(thrown)?);
        let frame = next.await.map_err(thrown)?;
        if frame.is_undefined() {
            return Ok(None);
        }
        let frame = frame.dyn_into::<Uint8Array>().map_err(thrown)?;
        Ok(Some(frame.to_vec()))
    }
}

/// A connection to a broker.
#[wasm_bindgen]
pub struct Connection(Cell<Option<sync::Connection<PageTransport>>>);

#[wasm_bindgen]
impl Connection {
    /// Negotiate with the broker at the other end.
    pub async fn open(transport: Transport) -> Result<Connection> {
        let link = PageTransport(transport);
        let opened = sync::Connection::open_async(link, ConnectionLimits::default()).await;
        opened
            .map(|c| Connection(Cell::new(Some(c))))
            .map_err(throw)
    }

    /// Wait for one frame, or as long as the transport does. Whether there is something new.
    pub async fn wait(&self) -> Result<bool> {
        let mut connection = self.0.take().ok_or_else(busy)?;
        let news = connection.wait_async().await;
        self.0.set(Some(connection));
        news.map_err(throw)
    }
}

/// A replica of one encrypted branch.
#[wasm_bindgen]
pub struct Client(RefCell<sync::Client<PageStore>>);

impl Client {
    fn lend(&self) -> Result<RefMut<'_, sync::Client<PageStore>>> {
        self.0.try_borrow_mut().map_err(|_| busy())
    }
}

#[wasm_bindgen]
impl Client {
    #[wasm_bindgen(constructor)]
    pub fn new(store: RecordStore, invitations: Vec<Uint8Array>, prune: bool) -> Result<Client> {
        let decoded: Result<Vec<_>> = invitations.iter().map(decode).collect();
        let Invitation { branch, access } = Invitation::join(decoded?).map_err(throw)?;
        let settings = Settings {
            prune,
            ..Settings::default()
        };
        let client = sync::Client::open(PageStore(store), branch, &access, settings);
        Ok(Client(RefCell::new(client.map_err(throw)?)))
    }

    pub fn import(&self, invitation: Uint8Array) -> Result<()> {
        let mut client = self.lend()?;
        for access in &decode(&invitation)?.access {
            client.import(access).map_err(throw)?;
        }
        Ok(())
    }

    pub fn query(&self, sparql: &str, max_rows: Option<u32>) -> Result<String> {
        json::answer(&*self.lend()?, sparql, &budget(max_rows)).map_err(throw)
    }

    pub fn update(&self, sparql: &str, max_rows: Option<u32>) -> Result<Option<String>> {
        let commit = self.lend()?.update(sparql, &budget(max_rows));
        Ok(commit.map_err(throw)?.map(|id| json::hex(&id.0)))
    }

    /// Resolves once every edit so far is on disk.
    #[wasm_bindgen(unchecked_return_type = "Promise<void>")]
    pub fn persisted(&self) -> Result<Promise> {
        let written = self.lend()?.persisted();
        Ok(future_to_promise(async {
            written.await.map_err(throw)?;
            Ok(JsValue::UNDEFINED)
        }))
    }

    pub async fn sync(&self, connection: &Connection) -> Result<String> {
        let mut link = connection.0.take().ok_or_else(busy)?;
        let now = (Date::now() / 1000.0) as u64;
        let report = sync::Client::sync_async(&self.0, &mut link, now).await;
        connection.0.set(Some(link));
        report.map(|r| json::report(&r)).map_err(throw)
    }

    #[wasm_bindgen(getter)]
    pub fn unpublished(&self) -> Result<Vec<String>> {
        let ids = self.lend()?.unpublished();
        Ok(ids.iter().map(|id| json::hex(&id.0)).collect())
    }

    #[wasm_bindgen(js_name = lostWrites)]
    pub fn lost_writes(&self) -> Result<String> {
        let lost = self.lend()?.lost_writes().map_err(throw)?;
        Ok(json::lost_writes(&lost))
    }

    pub fn snapshots(&self) -> Result<String> {
        Ok(json::snapshots(&*self.lend()?))
    }

    #[wasm_bindgen(js_name = reissueLost)]
    pub fn reissue_lost(&self) -> Result<Vec<String>> {
        let ids = self.lend()?.reissue_lost().map_err(throw)?;
        Ok(ids.iter().map(|id| json::hex(&id.0)).collect())
    }

    #[wasm_bindgen(js_name = discardLost)]
    pub fn discard_lost(&self) -> Result<()> {
        self.lend()?.discard_lost().map_err(throw)
    }

    #[wasm_bindgen(js_name = beginEpoch)]
    pub fn begin_epoch(&self, keys: &BranchKeys, snapshot: bool) -> Result<String> {
        let policy = if snapshot {
            HistoryPolicy::HistoryRekeyed
        } else {
            HistoryPolicy::ForwardOnly
        };
        let commit = keys.0.begin(&mut *self.lend()?, policy);
        commit.map(|id| json::hex(&id.0)).map_err(throw)
    }
}

fn budget(max_rows: Option<u32>) -> QueryBudget {
    let mut budget = QueryBudget::unlimited();
    budget.max_rows = max_rows.map(|rows| rows as usize);
    budget
}

fn decode(invitation: &Uint8Array) -> Result<Invitation> {
    let bytes = Zeroizing::new(invitation.to_vec());
    Invitation::decode(&bytes).map_err(throw)
}

/// Access begins at once: a client whose clock is slow should not have to wait.
fn until(date: &Date) -> Result<Validity> {
    let seconds = date.get_time() / 1000.0;
    if !seconds.is_finite() {
        return Err(invalid("not a valid date"));
    }
    Ok(Validity {
        not_before: 0,
        not_after: seconds as u64,
    })
}

/// All keys of a branch, for its admin. Nothing else can restore them, so keep what `encode`
/// returns where you keep other secrets, and change the keys in one place only.
///
/// `writer`, `reader` and `admin` return an invitation. It is a secret: hand it over on a
/// channel that keeps it secret and shows whom it comes from.
#[wasm_bindgen]
pub struct BranchKeys(sync::BranchKeys);

#[wasm_bindgen]
impl BranchKeys {
    /// Keys for a new branch that its admin and `writers` can write to. The names are for
    /// the admin only. After `until`, clients do not sync until they are invited again.
    #[wasm_bindgen(constructor)]
    pub fn new(writers: Vec<String>, until: &Date) -> Result<BranchKeys> {
        let keys = sync::BranchKeys::generate(writers, self::until(until)?);
        keys.map(BranchKeys).map_err(throw)
    }

    /// Read what `encode` returned.
    pub fn decode(bytes: Uint8Array) -> Result<BranchKeys> {
        let bytes = Zeroizing::new(bytes.to_vec());
        sync::BranchKeys::decode(&bytes)
            .map(BranchKeys)
            .map_err(throw)
    }

    /// The keys as bytes. They are a secret.
    pub fn encode(&self) -> Uint8Array {
        self.0.encode().as_slice().into()
    }

    /// These keys and those of another epoch, with `writers` in place of the present ones.
    /// Keep them, let the admin's replica begin the epoch, and invite the members that stay.
    #[wasm_bindgen(js_name = nextEpoch)]
    pub fn next_epoch(&self, writers: Vec<String>, until: &Date) -> Result<BranchKeys> {
        let next = self.0.next_epoch(writers, self::until(until)?);
        next.map(BranchKeys).map_err(throw)
    }

    /// The same keys with another end of access. Then invite the members again.
    pub fn renew(&self, until: &Date) -> Result<BranchKeys> {
        let renewed = self.0.renew(self::until(until)?);
        renewed.map(BranchKeys).map_err(throw)
    }

    /// The latest epoch. The first one is 0.
    #[wasm_bindgen(getter)]
    pub fn epoch(&self) -> f64 {
        self.0.epoch().0 as f64
    }

    /// The names of the writers of the latest epoch, without the admin.
    #[wasm_bindgen(getter)]
    pub fn writers(&self) -> Vec<String> {
        self.0.writers().map(str::to_owned).collect()
    }

    /// An invitation for the admin's own replica.
    pub fn admin(&self) -> Result<Uint8Array> {
        encode(self.0.admin())
    }

    /// An invitation for a writer of the latest epoch.
    pub fn writer(&self, name: &str) -> Result<Uint8Array> {
        encode(self.0.writer(name))
    }

    /// An invitation to read everything since epoch `since`, which is the first one if you
    /// leave it out.
    pub fn reader(&self, since: Option<u32>) -> Result<Uint8Array> {
        encode(self.0.reader(Epoch(since.unwrap_or(0).into())))
    }
}

fn encode(invitation: std::result::Result<Invitation, Error>) -> Result<Uint8Array> {
    let bytes = invitation.map_err(throw)?.encode();
    Ok(bytes.as_slice().into())
}
