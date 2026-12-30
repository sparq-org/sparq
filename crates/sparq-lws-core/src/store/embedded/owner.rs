//! One shipping writer per object store. Two writers would delete bytes that only the other one
//! names, and changes confirmed by one would be missing at the other.
//!
//! Each start of a writer creates the record `owner/<number>`, one above the highest there is.
//! The highest one owns the store. A writer looks before it deletes bytes and every few
//! seconds, and ends once there is a higher one. So the newer of two writers goes on.
//!
//! The data directory remembers its last claim. When the store has a claim made by somebody else
//! since, that directory is out of date, and a start is refused. Otherwise a supervisor that
//! restarts the older writer would take the store back.
//!
//! Between a look and what follows there is a gap, so this limits the damage of two writers and
//! does not exclude it. The operator still has to stop the old one first.

use super::EmbeddedSparqClient;
use sparq_lws_blob_object::{ObjectBlobStore, Records, Written};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// The records below this name, and the file beside `index/` with the last claim made there.
const OWNER: &str = "owner";
/// One look is enough for the deletions that follow within this time.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
const CREATE_ATTEMPTS: usize = 3;
const CLAIMED: &str = "another writer has claimed this object store";

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// `<number> <random id>`. The id tells two claims with one number apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Claim {
    number: u64,
    id: String,
}

impl Claim {
    fn parse(text: &str) -> io::Result<Self> {
        let parsed = text.trim_end().split_once(' ').and_then(|(number, id)| {
            Some(Self {
                number: number.parse().ok()?,
                id: id.to_owned(),
            })
        });
        parsed.ok_or_else(|| invalid("malformed claim on an object store"))
    }

    fn new(number: u64) -> io::Result<Self> {
        let mut id = [0; 16];
        getrandom::getrandom(&mut id).map_err(io::Error::other)?;
        Ok(Self {
            number,
            id: format!("{:032x}", u128::from_be_bytes(id)),
        })
    }

    fn name(number: u64) -> String {
        format!("{OWNER}/{number:020}")
    }

    fn text(&self) -> String {
        format!("{} {}\n", self.number, self.id)
    }

    /// The last claim made from the data directory `data`.
    fn load(data: &Path) -> io::Result<Option<Self>> {
        match fs::read_to_string(data.join(OWNER)) {
            Ok(text) => Self::parse(&text).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn store(&self, data: &Path) -> io::Result<()> {
        let next = data.join("owner.next");
        let mut file = File::create(&next)?;
        file.write_all(self.text().as_bytes())?;
        file.sync_all()?;
        fs::rename(next, data.join(OWNER))?;
        File::open(data)?.sync_all()
    }
}

fn unreadable(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("the owner of the object store: {error}"))
}

async fn numbers(records: &Records) -> io::Result<Vec<u64>> {
    let names = records.list(OWNER).await.map_err(unreadable)?;
    Ok(names.iter().filter_map(|name| name.parse().ok()).collect())
}

/// The claim that owns the store.
async fn latest(records: &Records) -> io::Result<Option<Claim>> {
    loop {
        let Some(number) = numbers(records).await?.into_iter().max() else {
            return Ok(None);
        };
        let record = records.read(&Claim::name(number)).await;
        // Without a record, a higher claim has just replaced this one.
        let Some(record) = record.map_err(unreadable)? else {
            continue;
        };
        let claim = std::str::from_utf8(&record.body).map_err(unreadable)?;
        let claim = Claim::parse(claim)?;
        if claim.number != number {
            return Err(invalid("a claim on the object store has a wrong name"));
        }
        return Ok(Some(claim));
    }
}

/// The last claim of `data` and the highest one, unless somebody else has made that since.
async fn current(data: &Path, records: &Records) -> io::Result<(Option<Claim>, Option<Claim>)> {
    let (own, latest) = (Claim::load(data)?, latest(records).await?);
    if let (Some(own), Some(latest)) = (&own, &latest) {
        if latest.number > own.number || (latest.number == own.number && latest.id != own.id) {
            return Err(invalid(format!(
                "another data directory has become the writer of this object store since {data} \
                 was the last one, so this directory is out of date. If it has to go on all the \
                 same, stop the other writer and remove {file}",
                data = data.display(),
                file = data.join(OWNER).display(),
            )));
        }
    }
    Ok((own, latest))
}

/// The claim `number`, if nobody has claimed the object store after it.
pub(super) async fn unclaimed_since(blobs: &ObjectBlobStore, number: u64) -> io::Result<Claim> {
    match latest(&blobs.records()).await? {
        Some(claim) if claim.number == number => Ok(claim),
        _ => Err(invalid(
            "another writer has claimed the object store since the handover",
        )),
    }
}

/// The claim of this process.
#[derive(Debug)]
pub(in crate::store) struct Owner {
    records: Records,
    number: u64,
    looked: Mutex<Option<Instant>>,
    lost: watch::Sender<bool>,
}

impl Owner {
    async fn create(records: Records, claim: &Claim) -> io::Result<Self> {
        let name = Claim::name(claim.number);
        let mut attempts = 1;
        loop {
            match records.create(&name, claim.text().into()).await {
                Ok(Written::Done(_)) => break,
                Ok(Written::Lost(_)) => {
                    return Err(invalid("another writer claims this object store right now"))
                }
                // The same claim can be sent again, whatever has become of the first one.
                Err(_) if attempts < CREATE_ATTEMPTS => attempts += 1,
                Err(error) => return Err(unreadable(error)),
            }
        }
        let numbers = numbers(&records).await?;
        // This claim may have been held up for so long that its number was used and cleared.
        if numbers.iter().any(|number| *number > claim.number) {
            return Err(invalid(CLAIMED));
        }
        for number in numbers.into_iter().filter(|n| *n < claim.number) {
            // A leftover does no harm.
            let _ = records.delete(&Claim::name(number)).await;
        }
        Ok(Self {
            records,
            number: claim.number,
            looked: Mutex::new(None),
            lost: watch::Sender::new(false),
        })
    }

    fn is_lost(&self) -> bool {
        *self.lost.borrow()
    }

    /// Fail unless this process still owns the store.
    pub(in crate::store) async fn require(&self) -> io::Result<()> {
        let recent = |looked: Instant| looked.elapsed() < LOOK_AGAIN;
        if !self.is_lost() && self.looked.lock().expect("owner").is_some_and(recent) {
            return Ok(());
        }
        let now = Instant::now();
        let highest = numbers(&self.records).await?.into_iter().max();
        if highest.is_some_and(|number| number > self.number) {
            self.lost.send_replace(true);
        }
        if self.is_lost() {
            return Err(invalid(CLAIMED));
        }
        *self.looked.lock().expect("owner") = Some(now);
        Ok(())
    }
}

impl EmbeddedSparqClient {
    /// Refuse the data directory `data` if somebody else has claimed the object store `blobs`
    /// since its last claim. For commands on a stopped writer, and before opening one.
    pub async fn check_owner(data: &Path, blobs: &ObjectBlobStore) -> io::Result<()> {
        current(data, &blobs.records()).await.map(drop)
    }

    /// Become the owner of the object store `blobs`, for a writer over the open data directory
    /// `data`. Call it before anything is written to that store or deleted from it. The writer
    /// that owned it ends soon after.
    ///
    /// Fails when somebody else has claimed the store since the last claim of this directory.
    pub async fn claim_store(&self, data: &Path, blobs: &ObjectBlobStore) -> io::Result<()> {
        let records = blobs.records();
        let (own, latest) = current(data, &records).await?;
        let number = |claim: &Option<Claim>| claim.as_ref().map_or(0, |claim| claim.number);
        let claim = Claim::new(number(&own).max(number(&latest)) + 1)?;
        // First here: after a crash in between, the claim is recognised as this directory's.
        claim.store(data)?;
        let owner = Owner::create(records, &claim).await?;
        let set = self.lifecycle.owner.set(owner);
        set.map_err(|_| invalid("this writer has claimed an object store already"))
    }

    /// The number of this writer's claim on its object store.
    pub fn store_claim(&self) -> Option<u64> {
        self.lifecycle.owner.get().map(|owner| owner.number)
    }

    /// Return once somebody else has claimed the object store, looking every `interval`. Every
    /// later operation of this index then fails. Never returns without a claim of its own. A
    /// store that does not answer changes nothing.
    pub async fn superseded(&self, interval: Duration) {
        let Some(owner) = self.lifecycle.owner.get() else {
            return std::future::pending().await;
        };
        let mut lost = owner.lost.subscribe();
        while !*lost.borrow_and_update() {
            tokio::select! {
                _ = lost.changed() => {}
                () = tokio::time::sleep(interval) => {
                    let _ = owner.require().await;
                }
            }
        }
        // Behind what was accepted before. An error means that the index has stopped already.
        let end = self.actor.call_barrier(|graph| {
            graph.stopped = true;
            Ok(())
        });
        let _ = end.await;
    }

    /// Whether [`Self::superseded`] has seen another claim.
    pub fn is_superseded(&self) -> bool {
        self.lifecycle.owner.get().is_some_and(Owner::is_lost)
    }
}

#[cfg(test)]
#[path = "owner_tests.rs"]
mod tests;
