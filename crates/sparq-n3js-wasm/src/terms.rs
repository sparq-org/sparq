//! The table of terms: each term once, as the string that N3.js identifies it by.

pub(crate) const DEFAULT_GRAPH: u32 = 0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Kind {
    DefaultGraph,
    Iri,
    Blank,
    Literal,
    Variable,
    Triple,
    /// A blank node without a label, which gets its name in JavaScript. Its text is a number.
    Fresh,
    /// A variable that is named after such a blank node.
    FreshVariable,
    /// A blank node with a label in a formula: the number of the formula, a dot, and the label.
    Scoped,
    /// Not a term, but the start of long IRIs: a number, a dot, and the text.
    Start,
    /// An IRI with such a start: the number, a dot, and the rest.
    Joined,
}

pub(crate) struct Terms {
    /// The text of all terms, one after the other.
    pub(crate) text: Vec<u8>,
    pub(crate) kinds: Vec<Kind>,
    /// Where each term's text ends, in bytes and in UTF-16 code units.
    ends: Vec<u32>,
    pub(crate) ends16: Vec<u32>,
    /// The four terms of each triple term, in the order of the table.
    pub(crate) triples: Vec<u32>,
    hashes: Vec<u32>,
    /// Open addressing over term numbers; 0 is free, because the default graph is never looked up.
    slots: Vec<u32>,
}

const K: u64 = 0x9e37_79b9_7f4a_7c15;

fn mix(hash: u64, word: u64) -> u64 {
    let product = (hash ^ word).wrapping_mul(K);
    product ^ product >> 29
}

/// A hash of the text, and whether it is ASCII.
fn hash(kind: Kind, text: &[u8]) -> (u32, bool) {
    let mut hash = mix(kind as u64, text.len() as u64);
    let mut all = 0;
    let mut chunks = text.chunks_exact(8);
    for chunk in &mut chunks {
        let word = u64::from_le_bytes(chunk.try_into().unwrap_or_default());
        all |= word;
        hash = mix(hash, word);
    }
    let mut last = [0; 8];
    let rest = chunks.remainder();
    last[..rest.len()].copy_from_slice(rest);
    let word = u64::from_le_bytes(last);
    all |= word;
    hash = mix(hash, word);
    ((hash >> 32) as u32, all & 0x8080_8080_8080_8080 == 0)
}

impl Terms {
    pub(crate) fn new() -> Self {
        let mut terms = Terms {
            text: Vec::new(),
            kinds: Vec::new(),
            ends: Vec::new(),
            ends16: Vec::new(),
            triples: Vec::new(),
            hashes: Vec::new(),
            slots: Vec::new(),
        };
        terms.clear();
        terms
    }

    /// Forgets all terms but the default graph, and keeps the memory.
    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.kinds.clear();
        self.ends.clear();
        self.ends16.clear();
        self.triples.clear();
        self.hashes.clear();
        if self.slots.is_empty() {
            self.slots.resize(256, 0);
        } else {
            self.slots.fill(0);
        }
        self.push(Kind::DefaultGraph, 0, 0);
    }

    pub(crate) fn text(&self, term: u32) -> &[u8] {
        let at = term as usize;
        let start = if at == 0 { 0 } else { self.ends[at - 1] };
        &self.text[start as usize..self.ends[at] as usize]
    }

    pub(crate) fn kind(&self, term: u32) -> Kind {
        self.kinds[term as usize]
    }

    fn push(&mut self, kind: Kind, hash: u32, length16: usize) -> u32 {
        let id = self.kinds.len() as u32;
        self.kinds.push(kind);
        self.ends.push(self.text.len() as u32);
        let before = self.ends16.last().copied().unwrap_or(0);
        self.ends16.push(before + length16 as u32);
        self.hashes.push(hash);
        id
    }

    /// The number of the term, which is new if the table does not have it.
    pub(crate) fn intern(&mut self, kind: Kind, text: &[u8]) -> u32 {
        let (hash, ascii) = hash(kind, text);
        let slot = match self.find(hash, |terms, id| {
            terms.kind(id) == kind && terms.text(id) == text
        }) {
            Ok(id) => return id,
            Err(slot) => slot,
        };
        self.text.extend_from_slice(text);
        let length16 = if ascii {
            text.len()
        } else {
            crate::chars::utf16_length(text)
        };
        let id = self.push(kind, hash, length16);
        self.occupy(slot, id);
        id
    }

    pub(crate) fn intern_triple(&mut self, parts: [u32; 4]) -> u32 {
        let mut hash = Kind::Triple as u64;
        for part in parts {
            hash = mix(hash, u64::from(part));
        }
        let hash = (hash >> 32) as u32;
        let slot = match self.find(hash, |terms, id| {
            terms.kind(id) == Kind::Triple && terms.triple(id) == parts
        }) {
            Ok(id) => return id,
            Err(slot) => slot,
        };
        // The text of a triple term is empty, so its place among them goes with its hash.
        let id = self.push(Kind::Triple, hash, 0);
        self.triples.extend_from_slice(&parts);
        self.triples.push(id);
        self.occupy(slot, id);
        id
    }

    pub(crate) fn triple(&self, term: u32) -> [u32; 4] {
        let (mut low, mut high) = (0, self.triples.len() / 5);
        while low < high {
            let middle = (low + high) / 2;
            if self.triples[middle * 5 + 4] < term {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let at = low * 5;
        [
            self.triples[at],
            self.triples[at + 1],
            self.triples[at + 2],
            self.triples[at + 3],
        ]
    }

    fn find(&self, hash: u32, same: impl Fn(&Self, u32) -> bool) -> Result<u32, usize> {
        let mask = self.slots.len() - 1;
        let mut slot = hash as usize & mask;
        loop {
            let id = self.slots[slot];
            if id == 0 {
                return Err(slot);
            }
            if self.hashes[id as usize] == hash && same(self, id) {
                return Ok(id);
            }
            slot = (slot + 1) & mask;
        }
    }

    fn occupy(&mut self, slot: usize, id: u32) {
        self.slots[slot] = id;
        if self.kinds.len() * 2 > self.slots.len() {
            let size = self.slots.len() * 4;
            self.slots.clear();
            self.slots.resize(size, 0);
            for id in 1..self.hashes.len() {
                let mut slot = self.hashes[id] as usize & (size - 1);
                while self.slots[slot] != 0 {
                    slot = (slot + 1) & (size - 1);
                }
                self.slots[slot] = id as u32;
            }
        }
    }
}
