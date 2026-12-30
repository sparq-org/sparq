//! What this side knows of the uploads on a topic, in the order in which it saw them.

use sparq_e2ee_ng::broker_protocol::{Bundle, OpaqueBlock, PublishEvent};
use sparq_e2ee_ng::cbor::{
    enc_array, enc_bytes, enc_map, enc_text, enc_uint, read_struct_map, Limits, Reader,
};
use sparq_e2ee_ng::ids::{BlockId, CommitId, TopicId};
use sparq_e2ee_ng::sign::PUBLIC_KEY_LEN;
use sparq_e2ee_ng::{Error, Result};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) type Digest = [u8; 32];

/// One bundle on the pod. Its blocks and then its announcement have the positions from
/// `start` on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Resource {
    name: String,
    start: u64,
    blocks: Vec<(BlockId, Digest)>,
    event: Option<PublishEvent>,
    /// Made over this connection.
    own: bool,
}

impl Resource {
    fn end(&self) -> u64 {
        self.start + self.blocks.len() as u64 + u64::from(self.event.is_some())
    }
}

/// The bundles of one topic. A pod keeps no order that can be relied on, so the positions
/// are those of this side.
#[derive(Debug, Default)]
pub(super) struct Log {
    resources: Vec<Resource>,
    /// Names that were read, also of files that are no bundle.
    read: BTreeSet<String>,
    /// Names that the pod listed and that were not read yet.
    unread: BTreeSet<String>,
    /// Which files have a block. Two that differ can claim the same identifier.
    blocks: BTreeMap<BlockId, Vec<Digest>>,
    digests: BTreeMap<Digest, usize>,
    announced: BTreeMap<CommitId, BTreeMap<[u8; PUBLIC_KEY_LEN], u64>>,
}

/// A part of a log.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Page {
    pub(super) events: Vec<PublishEvent>,
    pub(super) blocks: Vec<BlockId>,
    /// Where the next one starts.
    pub(super) end: u64,
}

impl Log {
    /// How many positions there are.
    pub(super) fn end(&self) -> u64 {
        self.resources.last().map_or(0, Resource::end)
    }

    /// How many files are known.
    pub(super) fn files(&self) -> usize {
        self.read.len() + self.unread.len()
    }

    /// The pod lists exactly these names. Returns whether files that were read are gone.
    /// All positions have changed then.
    #[must_use]
    pub(super) fn listed(&mut self, names: Vec<String>) -> bool {
        let names: BTreeSet<String> = names.into_iter().collect();
        let gone = self.keep(|name| names.contains(name));
        self.unread = names.difference(&self.read).cloned().collect();
        gone
    }

    /// These files are not what they were. Returns whether that changes all positions.
    #[must_use]
    pub(super) fn changed(&mut self, files: &BTreeSet<String>) -> bool {
        self.keep(|name| !files.contains(name))
    }

    /// Forget all but some files. Returns whether there were others.
    fn keep(&mut self, stays: impl Fn(&str) -> bool) -> bool {
        let gone = self.resources.iter().any(|r| !stays(&r.name));
        if gone {
            let old = std::mem::take(self);
            for r in old.resources {
                if stays(&r.name) {
                    self.insert(r.name, r.blocks, r.event, r.own);
                }
            }
        }
        gone
    }

    /// Up to `most` files to read next.
    pub(super) fn next_unread(&self, most: usize) -> Vec<String> {
        self.unread.iter().take(most).cloned().collect()
    }

    pub(super) fn has_unread(&self) -> bool {
        !self.unread.is_empty()
    }

    /// This file is gone or no bundle.
    pub(super) fn skip(&mut self, name: String) {
        self.unread.remove(&name);
        self.read.insert(name);
    }

    /// Take in what is in a file. Returns its index if anything in it is new.
    pub(super) fn add(&mut self, name: String, bundle: &Bundle, own: bool) -> Option<usize> {
        let blocks = bundle.blocks.iter().map(|b| (b.id(), b.commit_id().0));
        self.insert(name, blocks.collect(), bundle.announcement.clone(), own)
    }

    fn insert(
        &mut self,
        name: String,
        mut blocks: Vec<(BlockId, Digest)>,
        event: Option<PublishEvent>,
        own: bool,
    ) -> Option<usize> {
        self.unread.remove(&name);
        if !self.read.insert(name.clone()) {
            return None;
        }
        let index = self.resources.len();
        blocks.retain(|(id, digest)| {
            let new = !self.digests.contains_key(digest);
            if new {
                self.digests.insert(*digest, index);
                self.blocks.entry(*id).or_default().push(*digest);
            }
            new
        });
        let start = self.end();
        let event = event.filter(|event| {
            let by = self.announced.entry(event.commit).or_default();
            let new = !by.contains_key(&event.publisher);
            if new {
                by.insert(event.publisher, start + blocks.len() as u64);
            }
            new
        });
        if blocks.is_empty() && event.is_none() {
            return None;
        }
        self.resources.push(Resource {
            name,
            start,
            blocks,
            event,
            own,
        });
        Some(index)
    }

    /// At most `most` entries from `start` on.
    pub(super) fn page(&self, start: u64, most: u64) -> Page {
        let end = self.end().min(start.saturating_add(most));
        let mut page = Page {
            end,
            ..Page::default()
        };
        for resource in self.since(start).take_while(|r| r.start < end) {
            let within = |at: usize| (start..end).contains(&(resource.start + at as u64));
            for (at, (id, _)) in resource.blocks.iter().enumerate() {
                if within(at) {
                    page.blocks.push(*id);
                }
            }
            if within(resource.blocks.len()) {
                page.events.extend(resource.event.clone());
            }
        }
        page
    }

    /// The announcements from `start` on that others made, and their positions.
    pub(super) fn news(&self, start: u64) -> impl Iterator<Item = (u64, &PublishEvent)> {
        let others = self.since(start).filter(|r| !r.own);
        others.filter_map(|r| Some((r.end() - 1, r.event.as_ref()?)))
    }

    fn since(&self, start: u64) -> impl Iterator<Item = &Resource> {
        let first = self.resources.partition_point(|r| r.end() <= start);
        self.resources[first..].iter()
    }

    /// Where this publisher announced a commit.
    pub(super) fn announced(&self, id: &CommitId, publisher: &[u8; PUBLIC_KEY_LEN]) -> Option<u64> {
        self.announced.get(id)?.get(publisher).copied()
    }

    /// The digest of a block. If different blocks claim this identifier, each has its turn,
    /// as only the reader can tell which of them it needs.
    pub(super) fn digest_of(&mut self, id: &BlockId) -> Option<Digest> {
        let digests = self.blocks.get_mut(id)?;
        digests.rotate_left(1);
        digests.last().copied()
    }

    pub(super) fn has_block(&self, id: &BlockId) -> bool {
        self.blocks.contains_key(id)
    }

    /// The index of the file with a block.
    pub(super) fn file_of(&self, digest: &Digest) -> Option<usize> {
        self.digests.get(digest).copied()
    }

    pub(super) fn name(&self, file: usize) -> Option<String> {
        self.resources.get(file).map(|r| r.name.clone())
    }

    /// What there is to know without reading the files again.
    pub(super) fn save(&self) -> Vec<u8> {
        let resources: Vec<Vec<u8>> = self.resources.iter().map(save_resource).collect();
        enc_array(&resources)
    }

    pub(super) fn restore(r: &mut Reader<'_>) -> Result<Self> {
        let mut log = Log::default();
        for _ in 0..r.array_header()? {
            let (mut name, mut blocks, mut event) = (None, None, None);
            read_struct_map(r, |r, key| {
                match key {
                    1 => name = Some(r.text()?.to_owned()),
                    2 => blocks = Some(restore_blocks(r.bytes()?)?),
                    3 => event = Some(PublishEvent::decode(r.bytes()?, Limits::default())?),
                    _ => return Ok(false),
                }
                Ok(true)
            })?;
            let missing = Error::Schema("index misses a field");
            let (Some(name), Some(blocks)) = (name, blocks) else {
                return Err(missing);
            };
            log.insert(name, blocks, event, false);
        }
        Ok(log)
    }
}

fn save_resource(resource: &Resource) -> Vec<u8> {
    let ids = resource.blocks.iter();
    let ids: Vec<u8> = ids
        .flat_map(|(id, digest)| [id.0, *digest])
        .flatten()
        .collect();
    let mut fields = vec![(1, enc_text(&resource.name)), (2, enc_bytes(&ids))];
    if let Some(event) = &resource.event {
        fields.push((3, enc_bytes(&event.encode())));
    }
    enc_map(fields)
}

fn restore_blocks(bytes: &[u8]) -> Result<Vec<(BlockId, Digest)>> {
    let (words, rest) = bytes.as_chunks::<32>();
    let (pairs, odd) = words.as_chunks::<2>();
    if !rest.is_empty() || !odd.is_empty() {
        return Err(Error::Malformed("index entry"));
    }
    Ok(pairs
        .iter()
        .map(|[id, digest]| (BlockId(*id), *digest))
        .collect())
}

const INDEX_VERSION: u64 = 1;

/// Encode the logs of some topics.
pub(super) fn save<'a>(logs: impl Iterator<Item = (&'a TopicId, &'a Log)>) -> Vec<u8> {
    let logs: Vec<Vec<u8>> = logs
        .map(|(topic, log)| enc_map(vec![(1, enc_bytes(&topic.0)), (2, log.save())]))
        .collect();
    enc_map(vec![(1, enc_uint(INDEX_VERSION)), (2, enc_array(&logs))])
}

/// Decode [`save`] output.
pub(super) fn restore(bytes: &[u8]) -> Result<BTreeMap<TopicId, Log>> {
    let limits = Limits {
        max_str_len: bytes.len(),
        max_array_len: bytes.len(),
        ..Limits::default()
    };
    let mut r = Reader::new(bytes, limits);
    let (mut version, mut logs) = (None, BTreeMap::new());
    read_struct_map(&mut r, |r, key| {
        match key {
            1 => version = Some(r.uint()?),
            2 => {
                for _ in 0..r.array_header()? {
                    let (mut topic, mut log) = (None, None);
                    read_struct_map(r, |r, key| {
                        match key {
                            1 => topic = Some(TopicId(r.bytes_fixed()?)),
                            2 => log = Some(Log::restore(r)?),
                            _ => return Ok(false),
                        }
                        Ok(true)
                    })?;
                    let topic = topic.ok_or(Error::Schema("index misses a topic"))?;
                    logs.insert(topic, log.unwrap_or_default());
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    r.finish()?;
    if version != Some(INDEX_VERSION) {
        return Err(Error::Schema("index version"));
    }
    Ok(logs)
}

/// The blocks of files that were read last, since a client asks for them next.
#[derive(Debug, Default)]
pub(super) struct Cache {
    files: BTreeMap<(TopicId, usize), Vec<OpaqueBlock>>,
    order: VecDeque<(TopicId, usize)>,
    bytes: usize,
}

const CACHE_BYTES: usize = 32 << 20;

impl Cache {
    /// Keep the blocks of a file, whatever their size.
    pub(super) fn insert(&mut self, key: (TopicId, usize), blocks: Vec<OpaqueBlock>) {
        self.bytes += size(&blocks);
        if let Some(old) = self.files.insert(key, blocks) {
            self.bytes -= size(&old);
            self.order.retain(|k| *k != key);
        }
        self.order.push_back(key);
        while self.bytes > CACHE_BYTES && self.order.len() > 1 {
            let oldest = self.order.pop_front().and_then(|k| self.files.remove(&k));
            self.bytes -= oldest.as_deref().map_or(0, size);
        }
    }

    /// The files of this topic have other indices now.
    pub(super) fn forget(&mut self, topic: &TopicId) {
        self.order.retain(|(of, _)| of != topic);
        self.files.retain(|(of, _), _| of != topic);
        self.bytes = self.files.values().map(|blocks| size(blocks)).sum();
    }

    pub(super) fn get(&self, key: &(TopicId, usize)) -> Option<&[OpaqueBlock]> {
        self.files.get(key).map(Vec::as_slice)
    }
}

fn size(blocks: &[OpaqueBlock]) -> usize {
    blocks.iter().map(|b| b.bytes().len()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_e2ee_ng::envelope::BlockEnvelope;
    use sparq_e2ee_ng::ids::ObjectId;

    #[test]
    fn the_blocks_that_are_kept_have_a_largest_size() {
        let block = |n| {
            let envelope = BlockEnvelope {
                block_id: BlockId([n; 32]),
                object_id: ObjectId([0; 32]),
                chunk_index: 0,
                chunk_count: 1,
                suite: sparq_e2ee_ng::suite::SUITE_V0.to_owned(),
                nonce: [0; 24],
                ciphertext: vec![0; (4 << 20) + 16],
                pad_class: 4 << 20,
                key_commitment: [0; 32],
            };
            OpaqueBlock::from_envelope(&envelope).unwrap()
        };
        let topic = TopicId([0; 32]);
        let mut cache = Cache::default();
        for file in 0..10 {
            cache.insert((topic, file), vec![block(file as u8)]);
            // The same again takes no more room.
            cache.insert((topic, file), vec![block(file as u8)]);
        }
        let kept = |cache: &Cache| {
            (0..11)
                .filter(|f| cache.get(&(topic, *f)).is_some())
                .collect()
        };
        let files: Vec<usize> = kept(&cache);
        assert_eq!(files, (3..10).collect::<Vec<_>>());
        assert!(cache.bytes <= CACHE_BYTES);
        cache.insert((topic, 10), (0..10).map(block).collect());
        let files: Vec<usize> = kept(&cache);
        assert_eq!(files, [10]);
        cache.forget(&topic);
        assert_eq!(
            (cache.bytes, cache.order.len(), cache.files.len()),
            (0, 0, 0)
        );
    }
}
