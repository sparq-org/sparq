//! sq-ashy — DIRECT in-memory HDT encoder: serialise a sparq [`Graph`]
//! to the standard HDT v1.0 layout (FourSectionDictionary with Plain Front Coding +
//! BitmapTriples, SPO order) WITHOUT a temporary N-Triples round-trip.
//!
//! ## What this replaces (and why it is the inverse of `decode.rs`)
//!
//! The previous [`crate::save`] path (still available as the differential oracle in
//! the tests) rendered the whole graph to N-Triples TEXT on disk, then re-parsed it
//! through `hdt::Hdt::read_nt` — which re-interned every term and re-sorted the
//! triples sparq already held. That is a full text decode + re-encode of data sparq
//! already has in compact id form.
//!
//! This encoder works from sparq's in-memory dictionary + triple ids and writes the
//! sections in the order that [`hdt::Hdt::write`] uses:
//!
//!   1. `ControlInfo::global()`           — the `$HDT` global preamble + CRC16.
//!   2. `Header` (ntriples body)          — VoID statistics, length-framed.
//!   3. `FourSectDict`                    — `dictionaryFour` control info + four PFC
//!      sections (`DictSectPFC::compress_iter` does the front-coding; its `write` emits
//!      the 3-vbyte preamble, CRC8 over the metadata, the Log64 offset `Sequence`,
//!      the packed bytes, and the CRC32-C over them — every quirk `decode.rs`
//!      already reads back).
//!   4. [`BitmapTriples`] (SPO)           — `triplesBitmap` control info + `bitmap_y`,
//!      `bitmap_z`, `sequence_y`, `sequence_z`, exactly as the decoder consumes them.
//!
//! The upstream `TriplesBitmap` is not used for step 4: building one also builds the
//! wavelet matrix and the object index that only queries need. The Java fixtures in
//! `tests/write_roundtrip.rs` cover two differences from the upstream Rust writer:
//! empty dictionary sections have a final offset and the predicate bitmap reports
//! its exact bit length. A fixed control property order keeps the output deterministic.
//!
//! ## Dictionary partitioning
//!
//! HDT splits terms into four PFC sections by the POSITIONS a term appears in:
//!
//!   * `shared`     — terms used as BOTH subject and object (subjects ∩ objects),
//!   * `subjects`   — terms used only as subjects (subjects ∖ objects),
//!   * `objects`    — terms used only as objects (objects ∖ subjects),
//!   * `predicates` — every distinct predicate term (its own numbering).
//!
//! Each section is sorted by the bytes of its terms. The section a term lands in, plus its
//! 1-based rank there, gives its HDT id — the numbering that `decode.rs::map_so` inverts on
//! read.
//!
//! ## Term rendering (the inverse of `crate::intern_hdt_term`)
//!
//! HDT stores dictionary terms WITHOUT the N-Triples wrapping `crate::intern_hdt_term`
//! strips: IRIs bare (no angle brackets), blank nodes as `_:label`, and literals as
//! `"lexical"` / `"lexical"@lang` / `"lexical"^^<datatype>` with the lexical form
//! RAW (NOT N-Triples-escaped). [`push_hdt_term`] produces exactly that from a
//! sparq [`Dict`] id, so a term written here re-interns to the identical sparq id.

use crate::Error;
use hdt::containers::rdf::{Id as HId, Literal as HLiteral, Term as HTerm, Triple as HTriple};
use hdt::containers::vbyte::encode_vbyte;
use hdt::containers::{ControlInfo, ControlType, Sequence};
use hdt::dict_sect_pfc::DictSectPFC;
use hdt::four_sect_dict::FourSectDict;
use hdt::header::Header;
use sparq_core::dict::{is_inline, Dict, Id, TermParts, INLINE_BASE};
use sparq_core::Graph;
use std::collections::BTreeSet;
use std::io::Write;

/// The PFC block size HDT writers use (hdt-cpp / hdt-java / the `hdt` crate's own
/// `read_nt`): one whole string per block start, the rest front-coded against it.
const BLOCK_SIZE: usize = 16;

/// xsd:string — the datatype sparq stores for a plain literal; HDT writes plain
/// literals WITHOUT a datatype suffix, so this one is elided when rendering.
const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

/// xsd:integer — the datatype of sparq's INLINE-integer ids (ids `>= INLINE_BASE`
/// encode the integer value directly rather than storing a term, so `term_parts`
/// does not resolve them; [`push_hdt_term`] decodes them as `xsd:integer` literals,
/// matching `Dict::term`'s canonical reconstruction).
const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";

/// The class that hdt-cpp and hdt-java give the dataset in the header.
const HDT_DATASET: &str = "http://purl.org/HDT/hdt#Dataset";

/// Appends the HDT dictionary string of a sparq dictionary term to `out` — the exact
/// inverse of [`crate::intern_hdt_term`], so the round trip is the identity on sparq ids.
///
/// Returns `Err` for an RDF 1.2 triple term (`<< s p o >>`): standard HDT's term
/// model has no triple-term representation, so such a graph cannot be written to a
/// spec-conformant `.hdt` (this matches the read side, which never produces one). The
/// sections end every string with a zero byte, so a term with one is an `Err` too.
fn push_hdt_term(out: &mut String, dict: &Dict, id: Id) -> Result<(), Error> {
    let start = out.len();
    // Inline-integer ids encode the value directly and are NOT in the record store, so
    // `term_parts` cannot resolve them. They decode to the canonical `xsd:integer`
    // literal (the same term `Dict::term` reconstructs), whose HDT string the reader's
    // `intern_hdt_term` re-interns to the identical inline id.
    if is_inline(id) {
        let value = id - INLINE_BASE;
        out.extend(["\"", &value.to_string(), "\"^^<", XSD_INTEGER, ">"]);
        return Ok(());
    }
    match dict.term_parts(id) {
        // HDT stores IRIs bare (no angle brackets).
        TermParts::Iri { prefix, suffix } => out.extend([prefix, suffix]),
        TermParts::Blank(label) => out.extend(["_:", label]),
        // The lexical form is stored RAW (the reader does NOT unescape), so it goes
        // verbatim between the quotes — never N-Triples-escaped.
        TermParts::Lit {
            value,
            datatype,
            lang,
        } => match lang {
            // The stored slot may carry an RDF 1.2 `tag--dir` base direction; the reader
            // lowercases the tag and re-interns to the same slot, so emit it verbatim.
            Some(slot) => out.extend(["\"", value, "\"@", slot]),
            // A plain literal has no suffix.
            None if datatype == XSD_STRING => out.extend(["\"", value, "\""]),
            None => out.extend(["\"", value, "\"^^<", datatype, ">"]),
        },
        TermParts::Triple(_) => {
            return Err(Error::Term(
                "cannot write an RDF 1.2 triple term to HDT: the standard HDT dictionary has no \
                 quoted-triple representation"
                    .to_owned(),
            ))
        }
    }
    if out[start..].contains('\0') {
        return Err(Error::Term(format!(
            "cannot write a term with the character U+0000 to HDT, which ends every \
             term with it: {:?}",
            &out[start..]
        )));
    }
    Ok(())
}

/// The positions of the triples in which a term comes up, as bits.
const SUBJECT: u8 = 1;
const PREDICATE: u8 = 2;
const OBJECT: u8 = 4;

/// Direct slots for dense dictionary IDs, followed by sorted IDs without direct slots.
/// These are just scratch indices. HDT numbers still come from sorted section text.
struct Slots {
    direct: usize,
    indirect: Vec<Id>,
}

impl Slots {
    fn new(graph: &Graph, triples: impl ExactSizeIterator<Item = [Id; 3]>) -> Self {
        // A clear or deletion can leave a large dictionary. At most three IDs per
        // triple can be live, so above that bound compact all referenced IDs.
        // An empty scan then needs no slots, even if the dictionary was retained.
        let terms = graph.dict().len();
        let direct = if terms > triples.len().saturating_mul(3) || triples.len() == 0 {
            0
        } else {
            terms + 1
        };
        let mut indirect: Vec<Id> = triples
            .flatten()
            .filter(|&id| direct == 0 || is_inline(id))
            .collect();
        indirect.sort_unstable();
        indirect.dedup();
        Self { direct, indirect }
    }

    fn len(&self) -> usize {
        self.direct + self.indirect.len()
    }

    #[inline]
    fn of(&self, id: Id) -> usize {
        if self.direct == 0 || is_inline(id) {
            self.direct + self.indirect.partition_point(|&other| other < id)
        } else {
            id as usize
        }
    }

    fn id(&self, slot: usize) -> Id {
        match slot.checked_sub(self.direct) {
            Some(index) => self.indirect[index],
            None => slot as Id,
        }
    }
}

/// Builds the dictionary and the triples in the ids of its sections, sorted.
fn build_dict_and_triples(graph: &Graph) -> Result<(FourSectDict, Vec<[u32; 3]>), Error> {
    let scan = graph.store().scan(&[None, None, None]);
    let triples = || scan.rows.iter().map(|row| scan.to_spo(row));

    let slots = Slots::new(graph, triples());
    let mut positions = vec![0u8; slots.len()];
    for [s, p, o] in triples() {
        positions[slots.of(s)] |= SUBJECT;
        positions[slots.of(p)] |= PREDICATE;
        positions[slots.of(o)] |= OBJECT;
    }

    // The text of every term, one after the other, and where each of them ends.
    let mut text = String::new();
    let mut terms: Vec<(usize, usize)> = Vec::new();
    for (slot, &positions) in positions.iter().enumerate() {
        if positions != 0 {
            push_hdt_term(&mut text, graph.dict(), slots.id(slot))?;
            terms.push((slot, text.len()));
        }
    }

    // One section: the terms that `belongs` picks by their positions, sorted. It writes the
    // HDT id of each into `ids`, counting on from `before`. Two sparq ids with the same HDT
    // string (an IRI `_:b` and a blank node `b`) are one term in HDT.
    let section = |belongs: &dyn Fn(u8) -> bool, before: usize, ids: &mut [u32]| {
        let mut start = 0;
        let mut sorted: Vec<(&str, usize)> = Vec::new();
        for &(slot, end) in &terms {
            if belongs(positions[slot]) {
                sorted.push((&text[start..end], slot));
            }
            start = end;
        }
        // The dictionary often has runs of sorted terms, which this kind of sort uses.
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        let mut count = 0;
        for (i, &(term, slot)) in sorted.iter().enumerate() {
            if i == 0 || sorted[i - 1].0 != term {
                count += 1;
            }
            ids[slot] = (before + count) as u32;
        }
        sorted.dedup_by_key(|&mut (term, _)| term);
        let terms = sorted.iter().map(|&(term, _)| term);
        let mut section = DictSectPFC::compress_iter(terms, count, BLOCK_SIZE);
        if count == 0 {
            // The list of blocks ends with the end of the last one. hdt-cpp looks for that in an
            // empty section too, and the `hdt` crate leaves it out there.
            section.sequence = Sequence::new(&[0]);
        }
        section
    };
    let mut nodes = vec![0u32; slots.len()];
    let mut predicate_ids = vec![0u32; slots.len()];
    let is = |positions: u8, position: u8| positions & position != 0;
    let shared = section(&|p| is(p, SUBJECT) && is(p, OBJECT), 0, &mut nodes);
    let before = shared.num_strings;
    let subjects = section(&|p| is(p, SUBJECT) && !is(p, OBJECT), before, &mut nodes);
    let objects = section(&|p| is(p, OBJECT) && !is(p, SUBJECT), before, &mut nodes);
    let predicates = section(&|p| is(p, PREDICATE), 0, &mut predicate_ids);

    let mut encoded: Vec<[u32; 3]> = triples()
        .map(|[s, p, o]| {
            [
                nodes[slots.of(s)],
                predicate_ids[slots.of(p)],
                nodes[slots.of(o)],
            ]
        })
        .collect();
    encoded.sort_unstable();
    encoded.dedup();
    let dict = FourSectDict {
        shared,
        subjects,
        predicates,
        objects,
    };
    Ok((dict, encoded))
}

/// Builds a minimal-but-valid HDT header (the "H"): VoID/HDT statistics as an
/// N-Triples body, length-framed. Mirrors the fields the `hdt` crate's `build_header`
/// emits, but WITHOUT the file-path dependency (`build_header` canonicalises a path
/// for the base IRI; a direct in-memory encoder has no source file), so the base is a
/// stable opaque IRI. The decoder only needs `format == "ntriples"` + the byte length;
/// the body triples are informational metadata.
fn build_header(dict: &FourSectDict, num_triples: usize) -> Header {
    use hdt::vocab::*;

    // A stable, file-independent base IRI for the dataset description.
    let base = HId::Named("http://purl.org/HDT/sparq#dataset".to_owned());
    let mut body = BTreeSet::<HTriple>::new();

    // One closure, three object shapes (literal / IRI / id), so `body` is borrowed once.
    let mut add = |s: &HId, p: &str, o: HTerm| {
        body.insert(HTriple::new(s.clone(), p.to_owned(), o));
    };
    let lit = |o: String| HTerm::Literal(HLiteral::new(o));
    let iri = |o: &str| HTerm::Id(HId::Named(o.to_owned()));

    let d_s = dict.subjects.num_strings + dict.shared.num_strings;
    let d_o = dict.objects.num_strings + dict.shared.num_strings;

    add(&base, RDF_TYPE, iri(HDT_DATASET));
    add(&base, RDF_TYPE, iri(VOID_DATASET));
    add(&base, VOID_TRIPLES, lit(num_triples.to_string()));
    add(
        &base,
        VOID_PROPERTIES,
        lit(dict.predicates.num_strings.to_string()),
    );
    add(&base, VOID_DISTINCT_SUBJECTS, lit(d_s.to_string()));
    add(&base, VOID_DISTINCT_OBJECTS, lit(d_o.to_string()));

    let format_id = HId::Blank("format".to_owned());
    let dict_id = HId::Blank("dictionary".to_owned());
    let triples_id = HId::Blank("triples".to_owned());
    add(&base, HDT_FORMAT_INFORMATION, HTerm::Id(format_id.clone()));
    add(&format_id, HDT_DICTIONARY, HTerm::Id(dict_id.clone()));
    add(&format_id, HDT_TRIPLES, HTerm::Id(triples_id.clone()));
    add(&dict_id, DC_TERMS_FORMAT, iri(HDT_DICTIONARY_TYPE_FOUR));
    add(
        &dict_id,
        HDT_DICT_SHARED_SO,
        lit(dict.shared.num_strings.to_string()),
    );
    add(&dict_id, HDT_DICT_MAPPING, lit("1".to_owned()));
    add(&dict_id, HDT_DICT_BLOCK_SIZE, lit(BLOCK_SIZE.to_string()));
    add(&triples_id, DC_TERMS_FORMAT, iri(HDT_TYPE_BITMAP));
    add(&triples_id, HDT_NUM_TRIPLES, lit(num_triples.to_string()));
    add(&triples_id, HDT_TRIPLES_ORDER, lit("SPO".to_owned()));

    // `length` must equal the byte length of the rendered body (the reader reads
    // exactly that many bytes): render once to measure, then store it.
    let mut buf = Vec::<u8>::new();
    for triple in &body {
        // `writeln!` to a Vec is infallible.
        let _ = writeln!(buf, "{triple}");
    }
    Header {
        format: "ntriples".to_owned(),
        length: buf.len(),
        body,
    }
}

/// The bits of a bitmap section, the lowest bit of each word first.
#[derive(Default)]
struct Bits {
    words: Vec<u64>,
    len: usize,
}

impl Bits {
    fn push(&mut self, bit: bool) {
        if self.len.is_multiple_of(64) {
            self.words.push(0);
        }
        if bit {
            self.words[self.len / 64] |= 1 << (self.len % 64);
        }
        self.len += 1;
    }

    /// The section that `decode::read_bitmap_words` reads: type, length and data, with a
    /// checksum after the length and one after the data.
    fn write<W: Write>(&self, w: &mut W) -> std::io::Result<()> {
        let mut head = vec![1u8];
        head.extend(encode_vbyte(self.len));
        head.push(crc::Crc::<u8>::new(&crc::CRC_8_SMBUS).checksum(&head));
        w.write_all(&head)?;
        let mut data: Vec<u8> = self
            .words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        data.truncate(self.len.div_ceil(8));
        w.write_all(&data)?;
        let checksum = crc::Crc::<u32>::new(&crc::CRC_32_ISCSI).checksum(&data);
        w.write_all(&checksum.to_le_bytes())
    }
}

/// The triples as HDT stores them: for each subject its predicates, and for each of those
/// pairs its objects. A set bit marks the last predicate of a subject and the last object of
/// a pair.
struct BitmapTriples {
    last_predicate: Bits,
    last_object: Bits,
    predicates: Vec<u32>,
    objects: Vec<u32>,
}

impl BitmapTriples {
    /// `triples` are sorted, without duplicates, and use every subject from 1 on.
    fn new(triples: &[[u32; 3]]) -> Self {
        let mut section = Self {
            last_predicate: Bits::default(),
            last_object: Bits::default(),
            predicates: Vec::new(),
            objects: Vec::with_capacity(triples.len()),
        };
        for (i, &[s, p, o]) in triples.iter().enumerate() {
            let before = i.checked_sub(1).map(|i| triples[i]);
            if before.is_none_or(|[subject, predicate, _]| (subject, predicate) != (s, p)) {
                section.predicates.push(p);
                if let Some([subject, ..]) = before {
                    section.last_predicate.push(subject != s);
                    section.last_object.push(true);
                }
            } else {
                section.last_object.push(false);
            }
            section.objects.push(o);
        }
        if !triples.is_empty() {
            section.last_predicate.push(true);
            section.last_object.push(true);
        }
        section
    }

    fn write<W: Write>(&self, w: &mut W) -> Result<(), Error> {
        // As `ControlInfo::write`, but with the properties always in the same order.
        let mut info = b"$HDT".to_vec();
        info.push(ControlType::Triples as u8);
        info.extend(b"<http://purl.org/HDT/hdt#triplesBitmap>\0");
        // Order 1 is SPO.
        info.extend(format!("numTriples={};order=1;\0", self.objects.len()).bytes());
        let checksum = crc::Crc::<u16>::new(&crc::CRC_16_ARC).checksum(&info);
        info.extend(checksum.to_le_bytes());
        w.write_all(&info)?;
        self.last_predicate.write(w)?;
        self.last_object.write(w)?;
        for ids in [&self.predicates, &self.objects] {
            Sequence::new_from_u32(ids)
                .write(w)
                .map_err(|e| Error::Io(std::io::Error::other(e)))?;
        }
        Ok(())
    }
}

/// The sections of an HDT archive, ready to be written.
pub(crate) struct Archive {
    header: Header,
    dict: FourSectDict,
    triples: BitmapTriples,
}

impl Archive {
    /// Encodes the sections DIRECTLY from sparq's in-memory dictionary + triples — no
    /// temporary N-Triples file and no text parse.
    ///
    /// HDT carries a SINGLE default graph, so only the default graph's triples are
    /// encoded; any named graphs are ignored (HDT has no place for them).
    ///
    /// Every term that HDT can't hold is refused here, before anything is written.
    pub(crate) fn encode(graph: &Graph) -> Result<Self, Error> {
        let (dict, triples) = build_dict_and_triples(graph)?;
        Ok(Self {
            header: build_header(&dict, triples.len()),
            dict,
            triples: BitmapTriples::new(&triples),
        })
    }

    /// Writes the archive to `w`, bare (uncompressed), in the section order of
    /// [`hdt::Hdt::write`].
    pub(crate) fn write<W: Write>(&self, w: &mut W) -> Result<(), Error> {
        // The errors of the upstream writers are `#[from]` variants of `hdt::hdt::Error`,
        // which `crate::Error` converts.
        ControlInfo::global()
            .write(w)
            .map_err(hdt::hdt::Error::from)?;
        self.header.write(w).map_err(hdt::hdt::Error::from)?;
        self.dict.write(w).map_err(hdt::hdt::Error::from)?;
        self.triples.write(w)?;
        w.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_dictionary_does_not_size_sparse_output() {
        fn graph(unused: usize) -> Graph {
            let mut dict = Dict::new();
            for i in 0..unused {
                dict.intern_iri(&format!("urn:unused:{i}"));
            }
            let s = dict.intern_iri("urn:s");
            let p = dict.intern_iri("urn:p");
            let o = dict.intern_iri("urn:o");
            Graph::from_parts(dict, vec![[s, p, o], [o, p, INLINE_BASE + 7], [s, s, o]])
        }

        fn bytes(graph: &Graph) -> Vec<u8> {
            let mut out = Vec::new();
            Archive::encode(graph).unwrap().write(&mut out).unwrap();
            out
        }

        let mut sparse = graph(4096);
        let mut dense = graph(0);
        for expected in [4, 0] {
            let scan = sparse.store().scan(&[None, None, None]);
            let slots = Slots::new(&sparse, scan.rows.iter().copied());
            assert_eq!(slots.len(), expected);
            assert_eq!(bytes(&sparse), bytes(&dense));
            drop(scan);
            sparse.clear_default_durable().unwrap();
            dense.clear_default_durable().unwrap();
        }
    }
}
