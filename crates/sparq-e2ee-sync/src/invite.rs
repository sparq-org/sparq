//! What the admin of a branch keeps, and what members get from it, also as bytes.

use std::collections::{BTreeMap, BTreeSet};

use sparq_e2ee_ng::broker_protocol::AdmissionGrant;
use sparq_e2ee_ng::capability::{base_grant, Capability, PublicGrant, Validity};
use sparq_e2ee_ng::cbor::{read_struct_map, Limits, Reader, Writer};
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::{BranchId, CommitId, Epoch, ReadSecretDigest, RepoId, Secret32, TopicId};
use sparq_e2ee_ng::keyschedule::read_secret_digest;
use sparq_e2ee_ng::repo::{BranchTrust, EpochAuthority, MAX_PUBLISHERS};
use sparq_e2ee_ng::sign::{PublicVerifyingKey, SecretSigningKey, PUBLIC_KEY_LEN};
use sparq_e2ee_ng::Error as Wrong;
use zeroize::Zeroizing;

use crate::{Access, Branch, Client, Error, Store};

const VERSION: u64 = 1;
/// More than the encoding of any field that is not measured.
const FIELD: usize = 64;

fn schema(why: &'static str) -> Error {
    Error::Protocol(Wrong::Schema(why))
}

fn missing<T>(field: Option<T>) -> Result<T, Wrong> {
    field.ok_or(Wrong::Schema("a field is missing"))
}

fn check_version(version: Option<u64>) -> Result<(), Wrong> {
    match version {
        Some(VERSION) => Ok(()),
        _ => Err(Wrong::Schema("version")),
    }
}

fn limits(bytes: &[u8]) -> Limits {
    Limits {
        max_str_len: bytes.len(),
        max_array_len: bytes.len(),
        ..Limits::default()
    }
}

/// Everything a member needs to open a branch: what [`Client::open`] takes.
///
/// [`Self::encode`] is a secret. Whoever has it can read, and write if the member can.
/// Hand it over on a channel that keeps it secret and that shows whom it comes from:
/// a member trusts the admin key in it.
#[derive(Debug)]
pub struct Invitation {
    /// The branch.
    pub branch: Branch,
    /// What the member may do, for each epoch it has access to.
    pub access: Vec<Access>,
}

impl Invitation {
    /// Put the invitations of one member together, such as an old one and one to a
    /// later epoch. Of a [`Client`] that is open, use [`Client::import`].
    pub fn join(invitations: impl IntoIterator<Item = Invitation>) -> Result<Self, Error> {
        let mut all = invitations.into_iter();
        let mut joined = all.next().ok_or(schema("no invitation"))?;
        for other in all {
            if other.branch.trust != joined.branch.trust {
                return Err(schema("invitations to different branches"));
            }
            let first = &mut joined.branch.first;
            if first.is_some() && other.branch.first.is_some() && *first != other.branch.first {
                return Err(schema("invitations that contradict each other"));
            }
            *first = first.take().or(other.branch.first);
            joined.access.extend(other.access);
        }
        Ok(joined)
    }

    /// The invitation as bytes. They are erased when this value is dropped.
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        let access: Vec<_> = self
            .access
            .iter()
            .map(|a| {
                let admission = a.admission.as_ref().map(AdmissionGrant::encode);
                (a.capability.encode_secret(), admission)
            })
            .collect();
        let first = self.branch.first.as_ref();
        let mut capacity = 8 * FIELD + first.map_or(0, |f| f.publishers.len() * FIELD);
        for (capability, admission) in &access {
            capacity += capability.len() + admission.as_ref().map_or(0, Vec::len) + FIELD;
        }
        let mut w = Writer::with_capacity(capacity);
        let trust = &self.branch.trust;
        w.map_header(5 + usize::from(first.is_some()));
        w.uint(1).uint(VERSION);
        w.uint(2).bytes(trust.repo.as_bytes());
        w.uint(3).bytes(trust.branch.as_bytes());
        w.uint(4).bytes(&trust.admin.to_bytes());
        w.uint(5).array_header(access.len());
        for (capability, admission) in &access {
            w.map_header(1 + usize::from(admission.is_some()));
            w.uint(1).bytes(capability);
            if let Some(admission) = admission {
                w.uint(2).bytes(admission);
            }
        }
        if let Some(first) = first {
            w.uint(6).map_header(3);
            w.uint(1).bytes(first.topic.as_bytes());
            w.uint(2).bytes(&first.read_secret_digest.0);
            w.uint(3).array_header(first.publishers.len());
            for key in &first.publishers {
                w.bytes(key);
            }
        }
        finish(w, capacity)
    }

    /// Read what [`Self::encode`] wrote. That the admin whom it names signed the access
    /// is checked, but not who that is.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (mut version, mut repo, mut branch, mut admin) = (None, None, None, None);
        let (mut access, mut first) = (Vec::new(), None);
        let mut r = Reader::new(bytes, limits(bytes));
        read_struct_map(&mut r, |r, key| {
            match key {
                1 => version = Some(r.uint()?),
                2 => repo = Some(RepoId(r.bytes_fixed()?)),
                3 => branch = Some(BranchId(r.bytes_fixed()?)),
                4 => admin = Some(PublicVerifyingKey::from_bytes(&r.bytes_fixed()?)?),
                5 => {
                    let admin = missing(admin)?;
                    for _ in 0..r.array_header()? {
                        access.push(read_access(r, &admin)?);
                    }
                }
                6 => first = Some(read_first(r)?),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        r.finish()?;
        check_version(version)?;
        Ok(Invitation {
            branch: Branch {
                trust: BranchTrust {
                    repo: missing(repo)?,
                    branch: missing(branch)?,
                    admin: missing(admin)?,
                },
                first,
            },
            access,
        })
    }
}

/// Nothing that was written may have been moved.
fn finish(w: Writer, capacity: usize) -> Zeroizing<Vec<u8>> {
    let bytes = Zeroizing::new(w.into_bytes());
    debug_assert!(bytes.len() <= capacity, "secrets were moved");
    bytes
}

fn read_access(r: &mut Reader<'_>, admin: &PublicVerifyingKey) -> Result<Access, Wrong> {
    let (mut capability, mut admission) = (None, None);
    read_struct_map(r, |r, key| {
        let limits = Limits::default();
        match key {
            1 => capability = Some(Capability::decode_secret(r.bytes()?, admin, limits)?),
            2 => admission = Some(AdmissionGrant::decode(r.bytes()?, limits)?),
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(Access {
        capability: missing(capability)?,
        admission,
    })
}

fn read_first(r: &mut Reader<'_>) -> Result<EpochAuthority, Wrong> {
    let (mut topic, mut digest, mut publishers) = (None, None, BTreeSet::new());
    read_struct_map(r, |r, key| {
        match key {
            1 => topic = Some(TopicId(r.bytes_fixed()?)),
            2 => digest = Some(ReadSecretDigest(r.bytes_fixed()?)),
            3 => {
                for _ in 0..r.array_header()? {
                    publishers.insert(r.bytes_fixed()?);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(EpochAuthority {
        epoch: Epoch::ZERO,
        topic: missing(topic)?,
        publishers,
        read_secret_digest: missing(digest)?,
    })
}

/// All keys of a branch, for its admin.
///
/// The admin makes them up, invites the members, and keeps [`Self::encode`] where it
/// keeps other secrets: a [`Store`] has no keys, and nobody else can restore them.
/// Change them in one place only, or two epochs compete.
#[derive(Debug, Clone)]
pub struct BranchKeys {
    trust: BranchTrust,
    admin: Secret32,
    /// From epoch 0 on, and never empty.
    epochs: Vec<EpochKeys>,
}

#[derive(Debug, Clone)]
struct EpochKeys {
    topic: TopicId,
    k_read: Secret32,
    validity: Validity,
    /// What the admin's own client signs with. The admin key only signs grants and
    /// transitions.
    own: Secret32,
    writers: BTreeMap<String, Secret32>,
}

fn key(seed: &Secret32) -> SecretSigningKey {
    SecretSigningKey::from_seed(*seed.expose())
}

impl EpochKeys {
    fn new<N: Into<String>>(
        writers: impl IntoIterator<Item = N>,
        validity: Validity,
    ) -> Result<Self, Error> {
        let fresh = |name: N| (name.into(), Secret32::random());
        let writers: BTreeMap<_, _> = writers.into_iter().map(fresh).collect();
        if writers.len() >= MAX_PUBLISHERS {
            return Err(schema("too many writers"));
        }
        Ok(EpochKeys {
            topic: TopicId::random(),
            k_read: Secret32::random(),
            validity: check(validity)?,
            own: Secret32::random(),
            writers,
        })
    }

    fn publishers(&self) -> impl Iterator<Item = [u8; PUBLIC_KEY_LEN]> + '_ {
        let all = std::iter::once(&self.own).chain(self.writers.values());
        all.map(|seed| key(seed).public().to_bytes())
    }
}

fn check(validity: Validity) -> Result<Validity, Error> {
    if validity.not_before > validity.not_after {
        return Err(schema("validity window is inverted"));
    }
    Ok(validity)
}

impl BranchKeys {
    /// Keys for a new branch. The admin can write, and so can each of `writers`. Their
    /// names are for the admin's use, and are in nothing that leaves this value but in
    /// [`Self::encode`].
    ///
    /// The writers of an epoch are fixed: another one needs [`Self::next_epoch`]. After
    /// `validity` clients do not sync any more, unless they are invited again after
    /// [`Self::renew`]. What they have stays readable.
    pub fn generate<N: Into<String>>(
        writers: impl IntoIterator<Item = N>,
        validity: Validity,
    ) -> Result<Self, Error> {
        let admin = Secret32::random();
        Ok(BranchKeys {
            trust: BranchTrust {
                repo: RepoId::random(),
                branch: BranchId::random(),
                admin: key(&admin).public(),
            },
            admin,
            epochs: vec![EpochKeys::new(writers, validity)?],
        })
    }

    /// These keys and those of another epoch, with `writers` in place of the present ones.
    /// Whoever gets no invitation from the result is removed once the epoch
    /// [began](Self::begin).
    pub fn next_epoch<N: Into<String>>(
        &self,
        writers: impl IntoIterator<Item = N>,
        validity: Validity,
    ) -> Result<Self, Error> {
        let mut next = self.clone();
        next.epochs.push(EpochKeys::new(writers, validity)?);
        Ok(next)
    }

    /// The same keys, with another time during which access is valid. Then invite the
    /// members again: earlier invitations keep their time.
    pub fn renew(&self, validity: Validity) -> Result<Self, Error> {
        let mut renewed = self.clone();
        for keys in &mut renewed.epochs {
            keys.validity = check(validity)?;
        }
        Ok(renewed)
    }

    /// Let the admin's client begin the latest epoch, which it does not know yet.
    ///
    /// 1. Sync the client: edits that it did not get will not count.
    /// 2. Keep [`Self::encode`] of these keys. The client does not open without them.
    /// 3. Call this, and sync again.
    /// 4. Invite the members that stay.
    ///
    /// With [`HistoryPolicy::HistoryRekeyed`] a member that has access to this epoch only
    /// starts from a snapshot of the dataset. Without it, such a member cannot start.
    /// See [`Client::begin_epoch`] for what can go wrong.
    pub fn begin<S: Store>(
        &self,
        client: &mut Client<S>,
        policy: HistoryPolicy,
    ) -> Result<CommitId, Error> {
        let latest = self.latest();
        let access = self.access(self.epoch(), Some(&latest.own))?;
        client.begin_epoch(&access, latest.publishers().collect(), policy)
    }

    /// The latest epoch.
    pub fn epoch(&self) -> Epoch {
        Epoch(self.epochs.len() as u64 - 1)
    }

    /// The names of the writers of the latest epoch, without the admin.
    pub fn writers(&self) -> impl Iterator<Item = &str> {
        self.latest().writers.keys().map(String::as_str)
    }

    /// For the admin's own client.
    pub fn admin(&self) -> Result<Invitation, Error> {
        let mut invitation = self.invite(Epoch::ZERO, |keys| Some(&keys.own))?;
        let access = Access::admin(&key(&self.admin), self.grant(Epoch::ZERO))?;
        invitation.access.push(access);
        Ok(invitation)
    }

    /// For a writer of the latest epoch. It has access to this one and to those before it, as
    /// far back as the name was among the writers all the time.
    pub fn writer(&self, name: &str) -> Result<Invitation, Error> {
        let seed = |keys: &'_ EpochKeys| keys.writers.contains_key(name);
        let since = self.epochs.iter().rposition(|keys| !seed(keys));
        let since = Epoch(since.map_or(0, |last_without| last_without as u64 + 1));
        if since > self.epoch() {
            return Err(schema("no such writer in the latest epoch"));
        }
        self.invite(since, |keys| keys.writers.get(name))
    }

    /// For a member that can only read, everything since `since`.
    pub fn reader(&self, since: Epoch) -> Result<Invitation, Error> {
        if since > self.epoch() {
            return Err(schema("no such epoch"));
        }
        self.invite(since, |_| None)
    }

    fn latest(&self) -> &EpochKeys {
        self.epochs.last().expect("there is always one")
    }

    fn keys_of(&self, epoch: Epoch) -> &EpochKeys {
        &self.epochs[epoch.0 as usize]
    }

    fn grant(&self, epoch: Epoch) -> PublicGrant {
        let (BranchTrust { repo, branch, .. }, keys) = (self.trust, self.keys_of(epoch));
        base_grant(repo, branch, epoch, keys.topic, keys.validity, vec![])
    }

    fn access(&self, epoch: Epoch, writer: Option<&Secret32>) -> Result<Access, Error> {
        let k_read = self.keys_of(epoch).k_read.clone();
        let (admin, writer) = (key(&self.admin), writer.map(key));
        let access = Access::issue(&admin, self.grant(epoch), k_read, writer.as_ref())?;
        Ok(access)
    }

    fn invite<'a>(
        &'a self,
        since: Epoch,
        writer: impl Fn(&'a EpochKeys) -> Option<&'a Secret32>,
    ) -> Result<Invitation, Error> {
        let first = (since == Epoch::ZERO).then(|| {
            let (BranchTrust { repo, branch, .. }, keys) = (&self.trust, &self.epochs[0]);
            EpochAuthority {
                epoch: Epoch::ZERO,
                topic: keys.topic,
                publishers: keys.publishers().collect(),
                read_secret_digest: read_secret_digest(&keys.k_read, repo, branch, Epoch::ZERO),
            }
        });
        let access = (since.0..=self.epoch().0)
            .map(|e| self.access(Epoch(e), writer(self.keys_of(Epoch(e)))))
            .collect::<Result<_, _>>()?;
        let trust = self.trust;
        Ok(Invitation {
            branch: Branch { trust, first },
            access,
        })
    }

    /// The keys as bytes, the names of the writers among them. They are erased when
    /// this value is dropped.
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        let names = |keys: &EpochKeys| -> usize {
            let sizes = keys.writers.keys().map(|name| name.len() + FIELD);
            sizes.sum()
        };
        let epochs = self.epochs.iter().map(|keys| 6 * FIELD + names(keys));
        let capacity = 5 * FIELD + epochs.sum::<usize>();
        let mut w = Writer::with_capacity(capacity);
        w.map_header(5);
        w.uint(1).uint(VERSION);
        w.uint(2).bytes(self.trust.repo.as_bytes());
        w.uint(3).bytes(self.trust.branch.as_bytes());
        w.uint(4).bytes(self.admin.expose());
        w.uint(5).array_header(self.epochs.len());
        for keys in &self.epochs {
            w.map_header(6);
            w.uint(1).bytes(keys.topic.as_bytes());
            w.uint(2).bytes(keys.k_read.expose());
            w.uint(3).uint(keys.validity.not_before);
            w.uint(4).uint(keys.validity.not_after);
            w.uint(5).bytes(keys.own.expose());
            w.uint(6).array_header(2 * keys.writers.len());
            for (name, seed) in &keys.writers {
                w.text(name).bytes(seed.expose());
            }
        }
        finish(w, capacity)
    }

    /// Read what [`Self::encode`] wrote.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (mut version, mut repo, mut branch, mut admin) = (None, None, None, None);
        let mut epochs = Vec::new();
        let mut r = Reader::new(bytes, limits(bytes));
        read_struct_map(&mut r, |r, key| {
            match key {
                1 => version = Some(r.uint()?),
                2 => repo = Some(RepoId(r.bytes_fixed()?)),
                3 => branch = Some(BranchId(r.bytes_fixed()?)),
                4 => admin = Some(Secret32(r.bytes_fixed()?)),
                5 => {
                    for _ in 0..r.array_header()? {
                        epochs.push(read_epoch(r)?);
                    }
                }
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        r.finish()?;
        check_version(version)?;
        if epochs.is_empty() {
            return Err(schema("no epoch"));
        }
        let admin = missing(admin)?;
        Ok(BranchKeys {
            trust: BranchTrust {
                repo: missing(repo)?,
                branch: missing(branch)?,
                admin: key(&admin).public(),
            },
            admin,
            epochs,
        })
    }
}

fn read_epoch(r: &mut Reader<'_>) -> Result<EpochKeys, Wrong> {
    let (mut topic, mut k_read, mut own) = (None, None, None);
    let (mut not_before, mut not_after) = (None, None);
    let mut writers = BTreeMap::new();
    read_struct_map(r, |r, key| {
        match key {
            1 => topic = Some(TopicId(r.bytes_fixed()?)),
            2 => k_read = Some(Secret32(r.bytes_fixed()?)),
            3 => not_before = Some(r.uint()?),
            4 => not_after = Some(r.uint()?),
            5 => own = Some(Secret32(r.bytes_fixed()?)),
            6 => {
                for _ in 0..r.array_header()? / 2 {
                    let name = r.text()?.to_owned();
                    writers.insert(name, Secret32(r.bytes_fixed()?));
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(EpochKeys {
        topic: missing(topic)?,
        k_read: missing(k_read)?,
        validity: Validity {
            not_before: missing(not_before)?,
            not_after: missing(not_after)?,
        },
        own: missing(own)?,
        writers,
    })
}
