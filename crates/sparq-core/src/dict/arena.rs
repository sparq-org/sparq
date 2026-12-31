//! Packed in-memory term records: a fixed-size slot per term, with strings that do not
//! fit the slot in shared text chunks, so a term costs no allocation of its own.

use super::StoredRef;
use crate::Id;
use hashbrown::HashTable;

/// Bytes of a slot after its table index. The last one is the tag.
const PAYLOAD: usize = 12;
const TAG: usize = PAYLOAD - 1;
/// The longest string held inside the slot.
pub(super) const INLINE_MAX_LEN: usize = TAG;

// The tag is the term kind above `LEN_BITS`, and below it the length of an inline string
// or `CHUNKED` for one held in the text chunks.
const LEN_BITS: u32 = 5;
const CHUNKED: u8 = (1 << LEN_BITS) - 1;
const IRI: u8 = 0;
const LIT: u8 = 1;
const LANG_LIT: u8 = 2;
const BLANK: u8 = 3;
const TRIPLE: u8 = 4;

const _: () = assert!(INLINE_MAX_LEN < CHUNKED as usize);

// A new shared chunk is as large as the text stored so far, from MIN_CHUNK up to CHUNK. Equal
// chunks matter: the allocator reuses those of dropped partial dictionaries for the merged
// one. Only an arena beyond MANY of them takes larger ones, up to MAX_CHUNK, to keep the
// table of shared chunks in cache.
const MIN_CHUNK: usize = 256;
const CHUNK: usize = 32 << 10;
const MANY: usize = 1024;
const MAX_CHUNK: usize = 8 << 20;
/// A longer string gets a chunk of its exact size. It then leaves no shared chunk partly
/// unused, and the allocator gives back more memory after a load.
const MAX_SHARED_LEN: usize = CHUNK / 64;

/// One term. `index` is the prefix id of an IRI, the datatype id of a plain literal, the
/// `langs` index of a language-tagged one, or the subject id of a triple term.
///
/// The payload is the inline string, or the `u32` length, `u32` chunk and `u24` offset of a
/// chunked one, or the predicate and object ids of a triple term.
#[derive(Clone, Copy)]
pub(super) struct Slot {
    index: u32,
    payload: [u8; PAYLOAD],
}

impl Slot {
    fn word(&self, i: usize) -> u32 {
        let p = &self.payload[i * 4..];
        u32::from_le_bytes([p[0], p[1], p[2], p[3]])
    }

    fn set_word(&mut self, i: usize, v: u32) {
        self.payload[i * 4..][..4].copy_from_slice(&v.to_le_bytes());
    }

    fn kind(&self) -> u8 {
        self.payload[TAG] >> LEN_BITS
    }

    fn is_chunked(&self) -> bool {
        self.payload[TAG] & CHUNKED == CHUNKED
    }
}

/// How [`TermArena::concat`] renumbers the terms of one part.
pub(super) struct Renumber<'a> {
    pub(super) prefixes: &'a [u32],
    pub(super) datatypes: &'a [u32],
}

#[derive(Default, Clone)]
pub(super) struct TermArena {
    slots: Vec<Slot>,
    chunks: Vec<Vec<u8>>,
    /// The shared chunk that takes the next string, if it has room.
    open: usize,
    /// Bytes in shared chunks.
    shared: usize,
    langs: Langs,
}

impl TermArena {
    pub(super) fn with_capacity(n: usize) -> Self {
        TermArena {
            slots: Vec::with_capacity(n),
            ..Default::default()
        }
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.slots.len()
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.slots.capacity()
    }

    pub(super) fn reserve(&mut self, extra: usize) {
        self.slots.reserve(extra);
    }

    pub(super) fn reserve_exact(&mut self, extra: usize) {
        self.slots.reserve_exact(extra);
    }

    /// A copy with room for `extra` more terms. It goes on filling the last shared chunk, so
    /// that copies of copies don't end up with a small chunk each.
    pub(super) fn copy_with_room(&self, extra: usize) -> Self {
        let mut copy = self.clone();
        copy.slots.reserve_exact(extra);
        let size = copy.chunk_size();
        if let Some(open) = copy.chunks.get_mut(copy.open) {
            open.reserve_exact(size.saturating_sub(open.len()));
        }
        copy
    }

    /// The size of the next shared chunk.
    fn chunk_size(&self) -> usize {
        let most = (self.shared / MANY).clamp(CHUNK, MAX_CHUNK);
        self.shared.clamp(MIN_CHUNK, most)
    }

    pub(super) fn shrink_to_fit(&mut self) {
        self.slots.shrink_to_fit();
        self.shrink_text();
    }

    fn shrink_text(&mut self) {
        if let Some(open) = self.chunks.get_mut(self.open) {
            open.shrink_to_fit();
        }
        self.chunks.shrink_to_fit();
    }

    /// Appends a term and copies its string.
    #[inline]
    pub(super) fn push(&mut self, term: &StoredRef) {
        let (kind, index, text) = match *term {
            StoredRef::Iri { prefix, suffix } => (IRI, prefix, suffix),
            StoredRef::Lit {
                value,
                datatype,
                lang: None,
            } => (LIT, datatype, value),
            StoredRef::Lit {
                value,
                datatype,
                lang: Some(lang),
            } => (LANG_LIT, self.langs.intern(datatype, lang), value),
            StoredRef::Blank(label) => (BLANK, 0, label),
            StoredRef::Triple([s, p, o]) => {
                let mut slot = Slot {
                    index: s,
                    payload: [0; PAYLOAD],
                };
                slot.set_word(0, p);
                slot.set_word(1, o);
                slot.payload[TAG] = TRIPLE << LEN_BITS;
                self.slots.push(slot);
                return;
            }
        };
        let mut slot = Slot {
            index,
            payload: [0; PAYLOAD],
        };
        if text.len() <= INLINE_MAX_LEN {
            slot.payload[..text.len()].copy_from_slice(text.as_bytes());
            slot.payload[TAG] = kind << LEN_BITS | text.len() as u8;
        } else {
            let (chunk, offset) = self.push_text(text);
            slot.set_word(
                0,
                u32::try_from(text.len()).expect("a term string is limited to 4 GiB"),
            );
            slot.set_word(1, chunk);
            // The offset takes three bytes. The tag replaces its zero top byte.
            slot.set_word(2, offset);
            slot.payload[TAG] = kind << LEN_BITS | CHUNKED;
        }
        self.slots.push(slot);
    }

    #[inline]
    fn push_text(&mut self, text: &str) -> (u32, u32) {
        let id = if text.len() > MAX_SHARED_LEN {
            self.chunks.push(Vec::with_capacity(text.len()));
            self.chunks.len() - 1
        } else {
            let room = self
                .chunks
                .get(self.open)
                .map_or(0, |c| c.capacity().min(MAX_CHUNK).saturating_sub(c.len()));
            if room < text.len() {
                let size = self.chunk_size().max(text.len());
                self.open = self.chunks.len();
                self.chunks.push(Vec::with_capacity(size));
            }
            self.shared += text.len();
            self.open
        };
        let chunk = &mut self.chunks[id];
        let offset = chunk.len();
        // A chunk with room left is at most MAX_CHUNK long, so the offset fits three bytes.
        assert!(offset <= MAX_CHUNK);
        chunk.extend_from_slice(text.as_bytes());
        (
            u32::try_from(id).expect("too many dictionary text chunks"),
            offset as u32,
        )
    }

    /// The slot of the `i`-th term, for [`read`](Self::read).
    #[inline]
    pub(super) fn slot(&self, i: usize) -> Option<&Slot> {
        self.slots.get(i)
    }

    /// The record of a slot of this arena. Apart from [`slot`](Self::slot) so that the record
    /// is written straight to its destination: this is the hot path of decoding results.
    #[inline]
    pub(super) fn read<'a>(&'a self, slot: &'a Slot) -> StoredRef<'a> {
        let tag = slot.payload[TAG];
        if tag == TRIPLE << LEN_BITS {
            return StoredRef::Triple([slot.index, slot.word(0), slot.word(1)]);
        }
        let bytes = if tag & CHUNKED == CHUNKED {
            let offset = (slot.word(2) & 0xff_ffff) as usize;
            &self.chunks[slot.word(1) as usize][offset..][..slot.word(0) as usize]
        } else {
            &slot.payload[..(tag & CHUNKED) as usize]
        };
        // SAFETY: the slot is one of this arena, as every caller takes it from `slot` or
        // `slots` of the arena it reads. `push` copied exactly these bytes from a `&str`, and
        // text never changes afterwards. `concat` moves whole chunks and gives each slot the
        // new index of its chunk. Bytes from a file never get here unchecked: the loaders
        // decode them to `&str` first.
        let text = unsafe { std::str::from_utf8_unchecked(bytes) };
        match tag >> LEN_BITS {
            IRI => StoredRef::Iri {
                prefix: slot.index,
                suffix: text,
            },
            LIT => StoredRef::Lit {
                value: text,
                datatype: slot.index,
                lang: None,
            },
            BLANK => StoredRef::Blank(text),
            _ => {
                let (datatype, lang) = &self.langs.entries[slot.index as usize];
                StoredRef::Lit {
                    value: text,
                    datatype: *datatype,
                    lang: Some(lang),
                }
            }
        }
    }

    /// Joins `parts` in order without copying their text. `renumber` gives the new prefix and
    /// datatype ids of each part, and `component` the new id of a triple term's component.
    pub(super) fn concat(
        parts: Vec<TermArena>,
        renumber: &[Renumber],
        component: impl Fn(Id) -> Id + Sync,
    ) -> TermArena {
        assert_eq!(parts.len(), renumber.len());
        let total = parts.iter().map(TermArena::len).sum();
        let mut merged = TermArena::with_capacity(total);
        let mut jobs = Vec::with_capacity(parts.len());
        for (mut part, ids) in parts.into_iter().zip(renumber) {
            part.shrink_text();
            let langs: Vec<u32> = part
                .langs
                .entries
                .iter()
                .map(|(datatype, lang)| {
                    merged.langs.intern(ids.datatypes[*datatype as usize], lang)
                })
                .collect();
            let first_chunk =
                u32::try_from(merged.chunks.len()).expect("too many dictionary text chunks");
            merged.chunks.append(&mut part.chunks);
            merged.shared += part.shared;
            jobs.push((part.slots, ids, langs, first_chunk));
        }
        let move_slot = |slot: &Slot, ids: &Renumber, langs: &[u32], first_chunk: u32| {
            let mut slot = *slot;
            if slot.is_chunked() {
                slot.set_word(
                    1,
                    slot.word(1)
                        .checked_add(first_chunk)
                        .expect("too many dictionary text chunks"),
                );
            }
            match slot.kind() {
                IRI => slot.index = ids.prefixes[slot.index as usize],
                LIT => slot.index = ids.datatypes[slot.index as usize],
                LANG_LIT => slot.index = langs[slot.index as usize],
                BLANK => {}
                _ => {
                    slot.index = component(slot.index);
                    slot.set_word(0, component(slot.word(0)));
                    slot.set_word(1, component(slot.word(1)));
                }
            }
            slot
        };
        #[cfg(feature = "parallel")]
        {
            use rayon::prelude::*;
            let mut spare: &mut [std::mem::MaybeUninit<Slot>] =
                &mut merged.slots.spare_capacity_mut()[..total];
            let mut out = Vec::with_capacity(jobs.len());
            for (slots, ..) in &jobs {
                let (head, tail) = spare.split_at_mut(slots.len());
                out.push(head);
                spare = tail;
            }
            jobs.into_par_iter()
                .zip(out)
                .for_each(|((slots, ids, langs, first_chunk), out)| {
                    for (to, slot) in out.iter_mut().zip(&slots) {
                        to.write(move_slot(slot, ids, &langs, first_chunk));
                    }
                });
            // SAFETY: the capacity is at least `total`. The slices partition the first `total`
            // slots, and each part filled its own: the assertion on `renumber` above means that
            // there is a job for every part.
            unsafe { merged.slots.set_len(total) };
        }
        #[cfg(not(feature = "parallel"))]
        for (slots, ids, langs, first_chunk) in jobs {
            merged.slots.extend(
                slots
                    .iter()
                    .map(|slot| move_slot(slot, ids, &langs, first_chunk)),
            );
        }
        merged
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.slots.capacity() * size_of::<Slot>()
            + self.chunks.capacity() * size_of::<Vec<u8>>()
            + self.chunks.iter().map(Vec::capacity).sum::<usize>()
            + self.langs.heap_bytes()
    }
}

/// The distinct (datatype id, language tag) pairs of the language-tagged literals.
#[derive(Default, Clone)]
struct Langs {
    entries: Vec<(u32, Box<str>)>,
    ids: HashTable<u32>,
}

impl Langs {
    fn intern(&mut self, datatype: u32, lang: &str) -> u32 {
        let hash = |datatype: u32, lang: &str| {
            use std::hash::Hasher;
            let mut h = rustc_hash::FxHasher::default();
            h.write_u32(datatype);
            h.write(lang.as_bytes());
            h.finish()
        };
        let Langs { entries, ids } = self;
        let id = entries.len() as u32;
        *ids.entry(
            hash(datatype, lang),
            |&i| entries[i as usize].0 == datatype && *entries[i as usize].1 == *lang,
            |&i| hash(entries[i as usize].0, &entries[i as usize].1),
        )
        .or_insert_with(|| {
            entries.push((datatype, lang.into()));
            id
        })
        .get()
    }

    fn heap_bytes(&self) -> usize {
        self.entries.capacity() * size_of::<(u32, Box<str>)>()
            + self
                .entries
                .iter()
                .map(|(_, lang)| lang.len())
                .sum::<usize>()
            + self.ids.allocation_size()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A string of `n` bytes that starts with a multi-byte character when there is room.
    fn text(n: usize) -> String {
        if n < 3 {
            "x".repeat(n)
        } else {
            format!("猫{}", "x".repeat(n - 3))
        }
    }

    /// Every kind of string term at every length around the inline limit and chunk sizes.
    fn terms() -> Vec<String> {
        (0..=40)
            .chain([MIN_CHUNK, 3 * MIN_CHUNK, MAX_SHARED_LEN, 1])
            .chain([MAX_SHARED_LEN + 1, CHUNK, CHUNK + 1, 50])
            .map(text)
            .collect()
    }

    fn tag(texts: &[String], i: usize) -> &'static str {
        ["en", "", "ar--rtl"][(texts.len() + i) % 3]
    }

    fn fill(arena: &mut TermArena, texts: &[String]) {
        for (i, t) in texts.iter().enumerate() {
            arena.push(&StoredRef::Iri {
                prefix: i as u32,
                suffix: t,
            });
            arena.push(&StoredRef::Lit {
                value: t,
                datatype: 1,
                lang: None,
            });
            arena.push(&StoredRef::Lit {
                value: t,
                datatype: 2,
                lang: Some(tag(texts, i)),
            });
            arena.push(&StoredRef::Blank(t));
            arena.push(&StoredRef::Triple([i as Id, Id::MAX, 1 << 31]));
        }
    }

    fn check(arena: &TermArena, from: usize, texts: &[String], map: impl Fn(u32) -> u32) {
        for (i, t) in texts.iter().enumerate() {
            let get = |k| arena.read(arena.slot(from + 5 * i + k).unwrap());
            assert!(
                matches!(get(0), StoredRef::Iri { prefix, suffix } if prefix == map(i as u32) && suffix == t)
            );
            assert!(
                matches!(get(1), StoredRef::Lit { value, datatype, lang: None } if value == t && datatype == map(1))
            );
            let tag = tag(texts, i);
            assert!(
                matches!(get(2), StoredRef::Lit { value, datatype, lang: Some(l) }
                if value == t && datatype == map(2) && l == tag)
            );
            assert!(matches!(get(3), StoredRef::Blank(l) if l == t));
            assert!(
                matches!(get(4), StoredRef::Triple(ids) if ids == [map(i as u32), map(Id::MAX), map(1 << 31)])
            );
        }
    }

    #[test]
    fn a_copy_goes_on_filling_the_last_chunk() {
        let texts: Vec<String> = (0..2 * CHUNK / 100).map(|i| format!("{i:0100}")).collect();
        let mut arena = TermArena::default();
        for (i, text) in texts.iter().enumerate() {
            let mut copy = arena.copy_with_room(1);
            copy.push(&StoredRef::Blank(text));
            assert_eq!(copy.capacity(), i + 1);
            copy.shrink_to_fit();
            arena = copy;
        }
        for (i, text) in texts.iter().enumerate() {
            assert!(matches!(arena.read(arena.slot(i).unwrap()), StoredRef::Blank(l) if l == text));
        }
        let mut at_once = TermArena::default();
        texts.iter().for_each(|text| at_once.push(&StoredRef::Blank(text)));
        assert!(arena.chunks.len() <= at_once.chunks.len());
    }

    #[test]
    fn records_of_every_kind_and_length_read_back() {
        let texts = terms();
        let mut arena = TermArena::default();
        fill(&mut arena, &texts);
        check(&arena, 0, &texts, |id| id);
        assert!(arena.slot(arena.len()).is_none());
        assert_eq!(arena.langs.entries.len(), 3);
        let copy = arena.clone();
        arena.shrink_to_fit();
        check(&arena, 0, &texts, |id| id);
        check(&copy, 0, &texts, |id| id);
    }

    #[test]
    fn a_term_costs_its_slot_plus_only_the_text_that_does_not_fit() {
        assert_eq!(size_of::<Slot>(), 16);
        for (len, stored) in [
            (0, 0),
            (INLINE_MAX_LEN, 0),
            (INLINE_MAX_LEN + 1, INLINE_MAX_LEN + 1),
            (100, 100),
        ] {
            let mut arena = TermArena::with_capacity(8);
            let empty = arena.heap_bytes();
            for _ in 0..8 {
                arena.push(&StoredRef::Blank(&text(len)));
            }
            arena.shrink_to_fit();
            // A chunk wastes less than the string that did not fit its tail.
            let waste = arena.chunks.capacity() * (size_of::<Vec<u8>>() + stored);
            let text = arena.heap_bytes() - empty;
            assert!(
                (8 * stored..=8 * stored + waste).contains(&text),
                "length {len}: {text}"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "tens of megabytes of text")]
    fn growing_never_copies_stored_text_and_bounds_the_chunk_table() {
        let mut arena = TermArena::default();
        let term = text(MAX_SHARED_LEN);
        arena.push(&StoredRef::Blank(&term));
        let first = arena.chunks[0].as_ptr();
        for _ in 1..64 * MANY {
            arena.push(&StoredRef::Blank(&term));
        }
        assert!(arena.chunks.iter().all(|c| c.capacity() <= CHUNK));
        for _ in 0..64 * MANY {
            arena.push(&StoredRef::Blank(&term));
        }
        assert!(arena.chunks.len() < 2 * MANY);
        assert!(std::ptr::eq(first, arena.chunks[0].as_ptr()));
    }

    #[test]
    fn a_long_string_gets_its_own_chunk_and_leaves_the_shared_one_open() {
        let mut arena = TermArena::default();
        let long = "x".repeat(MAX_CHUNK + 1);
        for t in ["before the long one", &long, "after the long one"] {
            arena.push(&StoredRef::Blank(t));
        }
        assert_eq!(arena.chunks.len(), 2);
        arena.shrink_to_fit();
        assert!(arena.chunks.iter().all(|c| c.capacity() == c.len()));
        for (i, text) in ["before the long one", &long, "after the long one"]
            .into_iter()
            .enumerate()
        {
            assert!(matches!(arena.read(&arena.slots[i]), StoredRef::Blank(t) if t == text));
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "tens of megabytes of text")]
    fn mixed_string_lengths_leave_little_of_the_chunks_unused() {
        let lengths = [
            400,
            MAX_SHARED_LEN,
            MAX_SHARED_LEN + 1,
            1 << 10,
            4 << 10,
            17 << 10,
            33 << 10,
        ];
        for long in lengths.map(text) {
            let mut arena = TermArena::default();
            let mut stored = 0;
            for i in 0..1000 {
                let short = format!("a suffix that does not fit the slot {i}");
                stored += short.len() + long.len();
                arena.push(&StoredRef::Blank(&short));
                arena.push(&StoredRef::Blank(&long));
            }
            arena.shrink_to_fit();
            let used = arena.heap_bytes() - arena.slots.capacity() * size_of::<Slot>();
            assert!(
                used <= stored + stored / 15,
                "{} byte strings: {used} bytes for {stored}",
                long.len()
            );
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    #[cfg_attr(miri, ignore = "megabytes of text")]
    fn strings_at_the_end_of_the_largest_chunk_read_back() {
        let mut arena = TermArena {
            shared: MANY * MAX_CHUNK,
            ..Default::default()
        };
        let label = |i: usize| format!("{i:0MAX_SHARED_LEN$}");
        let n = MAX_CHUNK / MAX_SHARED_LEN;
        for i in 0..n {
            arena.push(&StoredRef::Blank(&label(i)));
        }
        assert_eq!(arena.chunks.len(), 1);
        assert_eq!(arena.chunks[0].len(), MAX_CHUNK);
        for i in [0, 1, n / 8, n / 4, n / 2, n - 1] {
            assert!(matches!(arena.read(&arena.slots[i]), StoredRef::Blank(l) if l == label(i)));
        }
    }

    #[test]
    fn one_language_tag_keeps_apart_the_datatypes_it_is_used_with() {
        let mut arena = TermArena::default();
        // Enough pairs that some share the hash bits the table compares first.
        let n = 2000;
        for datatype in (0..n).chain(0..n) {
            arena.push(&StoredRef::Lit {
                value: "a",
                datatype,
                lang: Some("en"),
            });
        }
        assert_eq!(arena.langs.entries.len(), n as usize);
        for (slot, id) in arena.slots.iter().zip((0..n).chain(0..n)) {
            assert!(matches!(arena.read(slot), StoredRef::Lit { datatype, .. } if datatype == id));
        }
    }

    #[test]
    fn concat_renumbers_every_part_and_moves_its_text() {
        let texts = terms();
        let short: Vec<String> = (0..20).map(|n| "y".repeat(30 - n)).collect();
        assert_ne!(
            tag(&texts, 0),
            tag(&short, 0),
            "the parts must number tags apart"
        );
        let mut parts = vec![
            TermArena::default(),
            TermArena::default(),
            TermArena::default(),
        ];
        fill(&mut parts[0], &texts);
        fill(&mut parts[2], &short);
        let moved = parts[2].chunks[0].as_ptr();
        let shared = parts[0].shared + parts[2].shared;
        let ids: Vec<Vec<u32>> = [100, 0, 100]
            .iter()
            .map(|add| (0..texts.len() as u32).map(|i| i + add).collect())
            .collect();
        let renumber: Vec<_> = ids
            .iter()
            .map(|m| Renumber {
                prefixes: m,
                datatypes: m,
            })
            .collect();
        let merged = TermArena::concat(parts, &renumber, |id| id.wrapping_add(100));
        assert_eq!(merged.len(), 5 * (texts.len() + short.len()));
        check(&merged, 0, &texts, |id| id.wrapping_add(100));
        check(&merged, 5 * texts.len(), &short, |id| id.wrapping_add(100));
        assert_eq!(merged.langs.entries.len(), 3);
        assert!(merged.chunks.iter().any(|c| c.as_ptr() == moved));
        assert_eq!(merged.shared, shared, "the next chunk is sized by it");
    }
}
