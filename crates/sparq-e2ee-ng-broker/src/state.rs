//! What the broker stores, and the only code that changes it.
//!
//! Every change is a [`Mutation`]. A live broker and the replay of a journal
//! apply the same mutations, so a restarted broker holds the same state.

use std::collections::BTreeMap;

use sparq_e2ee_ng::broker_protocol::{EpochAdvance, OpaqueBlock, PublishEvent};
use sparq_e2ee_ng::cbor::{enc_bytes, enc_map, enc_uint, read_struct_map, Limits, Reader};
use sparq_e2ee_ng::ids::{BlockId, CommitId, Epoch, LogId, TopicId};
use sparq_e2ee_ng::sign::PUBLIC_KEY_LEN;
use sparq_e2ee_ng::{Error, Result};

/// One durable change. Times are unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mutation {
    /// Create a topic if it does not exist.
    Topic {
        topic: TopicId,
        epoch: Epoch,
        admin: [u8; PUBLIC_KEY_LEN],
        at: u64,
    },
    Pin {
        topic: TopicId,
        pinned: bool,
    },
    Block {
        topic: TopicId,
        block: OpaqueBlock,
        at: u64,
    },
    /// Restart the retention clock of a block that was uploaded again.
    Touch {
        topic: TopicId,
        id: BlockId,
        at: u64,
    },
    Announce(PublishEvent),
    Retire(EpochAdvance),
    /// Drop unpinned blocks last uploaded at or before `cutoff`, then empty
    /// topics that are as old, were never pinned and are not retired.
    Collect {
        cutoff: u64,
    },
}

impl Mutation {
    /// `{1: kind, 2: topic, 3: value, 4: value, 5: value}`, absent where unused.
    pub(crate) fn encode(&self) -> Vec<u8> {
        enc_map(match self {
            Mutation::Topic {
                topic,
                epoch,
                admin,
                at,
            } => vec![
                (1, enc_uint(1)),
                (2, enc_bytes(topic.as_bytes())),
                (3, enc_uint(epoch.0)),
                (4, enc_bytes(admin)),
                (5, enc_uint(*at)),
            ],
            Mutation::Pin { topic, pinned } => vec![
                (1, enc_uint(2)),
                (2, enc_bytes(topic.as_bytes())),
                (3, enc_uint((*pinned).into())),
            ],
            Mutation::Block { topic, block, at } => vec![
                (1, enc_uint(3)),
                (2, enc_bytes(topic.as_bytes())),
                (3, enc_uint(*at)),
                (4, enc_bytes(block.bytes())),
            ],
            Mutation::Touch { topic, id, at } => vec![
                (1, enc_uint(4)),
                (2, enc_bytes(topic.as_bytes())),
                (3, enc_uint(*at)),
                (4, enc_bytes(id.as_bytes())),
            ],
            Mutation::Announce(p) => vec![(1, enc_uint(5)), (4, enc_bytes(&p.encode()))],
            Mutation::Retire(a) => vec![(1, enc_uint(6)), (4, enc_bytes(&a.encode()))],
            Mutation::Collect { cutoff } => vec![(1, enc_uint(7)), (3, enc_uint(*cutoff))],
        })
    }

    /// Decode [`Self::encode`] output.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        let limits = Limits {
            max_str_len: bytes.len(),
            ..Limits::default()
        };
        let (mut kind, mut topic, mut number, mut blob, mut time) = (None, None, None, None, None);
        let mut r = Reader::new(bytes, limits);
        read_struct_map(&mut r, |r, key| {
            match key {
                1 => kind = Some(r.uint()?),
                2 => topic = Some(TopicId(r.bytes_fixed()?)),
                3 => number = Some(r.uint()?),
                4 => blob = Some(r.bytes()?.to_vec()),
                5 => time = Some(r.uint()?),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        r.finish()?;
        let missing = Error::Schema("journal entry misses a field");
        let topic = topic.ok_or(missing.clone());
        let number = number.ok_or(missing.clone());
        let blob = blob.ok_or(missing.clone());
        let id = |b: &[u8]| <[u8; 32]>::try_from(b).map_err(|_| missing.clone());
        Ok(match kind {
            Some(1) => Mutation::Topic {
                topic: topic?,
                epoch: Epoch(number?),
                admin: id(&blob?)?,
                at: time.ok_or(missing.clone())?,
            },
            Some(2) => Mutation::Pin {
                topic: topic?,
                pinned: number? != 0,
            },
            Some(3) => Mutation::Block {
                topic: topic?,
                block: OpaqueBlock::from_bytes(&blob?, limits)?,
                at: number?,
            },
            Some(4) => Mutation::Touch {
                topic: topic?,
                id: BlockId(id(&blob?)?),
                at: number?,
            },
            Some(5) => Mutation::Announce(PublishEvent::decode(&blob?, limits)?),
            Some(6) => Mutation::Retire(EpochAdvance::decode(&blob?, limits)?),
            Some(7) => Mutation::Collect { cutoff: number? },
            _ => return Err(Error::Schema("unknown journal entry")),
        })
    }
}

#[derive(Debug)]
pub(crate) struct Block {
    pub(crate) block: OpaqueBlock,
    /// Its commit id, kept because hashing a large block for each small request
    /// that asks about it would be costly.
    pub(crate) commit: CommitId,
    stored_at: u64,
    seq: u64,
    /// The announcement whose root this block is.
    pub(crate) announced: Option<(u64, PublishEvent)>,
}

/// One line of a topic's log, in arrival order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    Uploaded(BlockId),
    /// The commit whose root is this block was announced.
    Announced(BlockId),
}

#[derive(Debug)]
pub(crate) struct Topic {
    pub(crate) epoch: Epoch,
    pub(crate) admin: [u8; PUBLIC_KEY_LEN],
    pub(crate) pinned: bool,
    /// A topic that was ever pinned is never forgotten, so that nobody else can
    /// become its admin after its blocks have expired.
    ever_pinned: bool,
    pub(crate) retired: Option<EpochAdvance>,
    /// Drawn anew whenever the topic is built in memory, so that a cursor from
    /// before a restart, or from a journal since rolled back, is never mistaken
    /// for a current one.
    pub(crate) log_id: LogId,
    pub(crate) log: BTreeMap<u64, Entry>,
    /// The root blocks of the announcements in `log`, to find the next one
    /// without passing over uploads.
    pub(crate) announced: BTreeMap<u64, BlockId>,
    /// Sequence number of the latest entry ever made; `0` before the first.
    pub(crate) last_seq: u64,
    pub(crate) blocks: BTreeMap<BlockId, Block>,
    /// Every block by the digest of its bytes, which for a commit's root block is the
    /// commit id.
    pub(crate) digests: BTreeMap<CommitId, BlockId>,
    pub(crate) bytes: u64,
    touched_at: u64,
}

impl Topic {
    fn append(&mut self, e: Entry) -> u64 {
        self.last_seq += 1;
        self.log.insert(self.last_seq, e);
        self.last_seq
    }

    /// The stored announcement of a commit and its position.
    pub(crate) fn announcement(&self, commit: &CommitId) -> Option<&(u64, PublishEvent)> {
        self.blocks
            .get(self.digests.get(commit)?)?
            .announced
            .as_ref()
    }

    fn remove(&mut self, id: &BlockId) -> u64 {
        let Some(b) = self.blocks.remove(id) else {
            return 0;
        };
        self.log.remove(&b.seq);
        self.digests.remove(&b.commit);
        if let Some((seq, _)) = b.announced {
            self.log.remove(&seq);
            self.announced.remove(&seq);
        }
        let n = b.block.bytes().len() as u64;
        self.bytes -= n;
        n
    }

    fn is_collectable(&self, cutoff: u64) -> bool {
        !self.ever_pinned
            && self.retired.is_none()
            && self.blocks.is_empty()
            && self.touched_at <= cutoff
    }

    fn expired(&self, cutoff: u64) -> impl Iterator<Item = &BlockId> {
        self.blocks
            .iter()
            .filter(move |(_, b)| !self.pinned && b.stored_at <= cutoff)
            .map(|(id, _)| id)
    }
}

#[derive(Debug, Default)]
pub(crate) struct State {
    pub(crate) topics: BTreeMap<TopicId, Topic>,
    pub(crate) bytes: u64,
}

impl State {
    fn topic(&mut self, id: &TopicId) -> Result<&mut Topic> {
        self.topics
            .get_mut(id)
            .ok_or(Error::Schema("change to an unknown topic"))
    }

    /// Apply one change. An error leaves the state as it was and means that the
    /// change does not follow from it, as in a damaged journal.
    pub(crate) fn apply(&mut self, m: Mutation) -> Result<()> {
        match m {
            Mutation::Topic {
                topic,
                epoch,
                admin,
                at,
            } => {
                self.topics.entry(topic).or_insert_with(|| Topic {
                    epoch,
                    admin,
                    pinned: false,
                    ever_pinned: false,
                    retired: None,
                    log_id: LogId::random(),
                    log: BTreeMap::new(),
                    announced: BTreeMap::new(),
                    last_seq: 0,
                    blocks: BTreeMap::new(),
                    digests: BTreeMap::new(),
                    bytes: 0,
                    touched_at: at,
                });
            }
            Mutation::Pin { topic, pinned } => {
                let t = self.topic(&topic)?;
                t.pinned = pinned;
                t.ever_pinned |= pinned;
            }
            Mutation::Block { topic, block, at } => {
                let n = block.bytes().len() as u64;
                let t = self.topic(&topic)?;
                if t.blocks.contains_key(&block.id()) {
                    return Err(Error::Schema("block stored twice"));
                }
                let id = block.id();
                let seq = t.append(Entry::Uploaded(id));
                t.touched_at = t.touched_at.max(at);
                t.bytes += n;
                let b = Block {
                    commit: block.commit_id(),
                    block,
                    stored_at: at,
                    seq,
                    announced: None,
                };
                t.digests.insert(b.commit, id);
                t.blocks.insert(id, b);
                self.bytes += n;
            }
            Mutation::Touch { topic, id, at } => {
                let t = self.topic(&topic)?;
                let b = t
                    .blocks
                    .get_mut(&id)
                    .ok_or(Error::Schema("unknown block"))?;
                b.stored_at = b.stored_at.max(at);
                t.touched_at = t.touched_at.max(at);
            }
            Mutation::Announce(p) => {
                let t = self.topic(&p.topic)?;
                match t.blocks.get(&p.root_block) {
                    Some(b) if b.announced.is_none() && b.commit == p.commit => {}
                    _ => return Err(Error::Schema("announcement without its root block")),
                }
                let seq = t.append(Entry::Announced(p.root_block));
                t.announced.insert(seq, p.root_block);
                if let Some(b) = t.blocks.get_mut(&p.root_block) {
                    b.announced = Some((seq, p));
                }
            }
            Mutation::Retire(a) => {
                let t = self.topic(&a.old_topic)?;
                t.retired = Some(a);
            }
            Mutation::Collect { cutoff } => {
                for t in self.topics.values_mut() {
                    let ids: Vec<BlockId> = t.expired(cutoff).copied().collect();
                    self.bytes -= ids.iter().map(|id| t.remove(id)).sum::<u64>();
                }
                self.topics.retain(|_, t| !t.is_collectable(cutoff));
            }
        }
        Ok(())
    }

    /// Size of the largest stored block.
    pub(crate) fn largest_block(&self) -> u64 {
        let blocks = self.topics.values().flat_map(|t| t.blocks.values());
        blocks
            .map(|b| b.block.bytes().len() as u64)
            .max()
            .unwrap_or(0)
    }

    /// Blocks and bytes a collection up to `cutoff` would drop, and whether it
    /// would change anything.
    pub(crate) fn collectable(&self, cutoff: u64) -> (u64, u64, bool) {
        let (mut blocks, mut bytes, mut any) = (0, 0, false);
        for t in self.topics.values() {
            any |= t.is_collectable(cutoff);
            for id in t.expired(cutoff) {
                any = true;
                blocks += 1;
                bytes += t.blocks[id].block.bytes().len() as u64;
            }
        }
        (blocks, bytes, any)
    }

    /// Mutations that rebuild this state from nothing.
    pub(crate) fn dump(&self) -> impl Iterator<Item = Mutation> + '_ {
        self.topics.iter().flat_map(|(id, t)| {
            let head = Mutation::Topic {
                topic: *id,
                epoch: t.epoch,
                admin: t.admin,
                at: t.touched_at,
            };
            // `ever_pinned` is not recorded by itself: pin, then unpin.
            let pins = [(t.ever_pinned, true), (t.ever_pinned && !t.pinned, false)];
            let pins = pins.into_iter().filter(|(emit, _)| *emit);
            let pins = pins.map(|(_, pinned)| Mutation::Pin { topic: *id, pinned });
            let log = t.log.values().filter_map(|e| match e {
                Entry::Uploaded(b) => t.blocks.get(b).map(|b| Mutation::Block {
                    topic: *id,
                    block: b.block.clone(),
                    at: b.stored_at,
                }),
                Entry::Announced(b) => {
                    let (_, p) = t.blocks.get(b)?.announced.as_ref()?;
                    Some(Mutation::Announce(p.clone()))
                }
            });
            std::iter::once(head)
                .chain(pins)
                .chain(log)
                .chain(t.retired.iter().cloned().map(Mutation::Retire))
        })
    }
}
