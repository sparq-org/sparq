//! Raw ABI openings. Keep this witness type private at a query entry point.
use crate::suite_constants::{DATATYPE_CAPACITY, LANGUAGE_CAPACITY, KEY_BYTES};
use std::collections::bounded_vec::BoundedVec;
use crate::term::{TermCell, open_private_term, padding};

pub struct TermOpening<let L: u32> {
    pub bound: bool,
    pub kind: u8,
    pub lexical: [u8; L],
    pub lexical_len: u32,
    pub datatype: [u8; DATATYPE_CAPACITY],
    pub datatype_len: u32,
    pub language: [u8; LANGUAGE_CAPACITY],
    pub language_len: u32,
    pub key: [u8; KEY_BYTES],
}

/// Raw opening with independently chosen lexical, datatype and language bounds.
/// Lengths remain witnesses; bytes beyond each length must be canonical zero.
pub struct BoundedTermOpening<let L: u32, let D: u32, let G: u32> {
    pub bound: bool,
    pub kind: u8,
    pub lexical: [u8; L],
    pub lexical_len: u32,
    pub datatype: [u8; D],
    pub datatype_len: u32,
    pub language: [u8; G],
    pub language_len: u32,
    pub key: [u8; KEY_BYTES],
}

pub fn open_cell<let L: u32>(raw: TermOpening<L>, credential: u32) -> TermCell {
    open_bounded_cell(BoundedTermOpening {
        bound: raw.bound, kind: raw.kind, lexical: raw.lexical, lexical_len: raw.lexical_len,
        datatype: raw.datatype, datatype_len: raw.datatype_len,
        language: raw.language, language_len: raw.language_len, key: raw.key,
    }, credential)
}

/// Construct every cell component through the existing typed term relation.
pub fn open_bounded_cell<let L: u32, let D: u32, let G: u32>(
    raw: BoundedTermOpening<L, D, G>, credential: u32,
) -> TermCell {
    if raw.bound { open_present::<L, D, G>(raw, credential) } else {
        // The opening of kind zero has no characters, metadata or key.
        assert((raw.kind == 0) & (raw.lexical_len == 0) & (raw.datatype_len == 0) & (raw.language_len == 0), "non-zero padding");
        padding()
    }
}

// An unbound opening passes every check here, as the default graph does. So the
// checks need not depend on the binding, which would add a product to each. They
// hold for every witness: the bytes of an unbound opening have to be zero.
#[no_predicates]
fn open_present<let L: u32, let D: u32, let G: u32>(raw: BoundedTermOpening<L, D, G>, credential: u32) -> TermCell {
    open_private_term(raw.kind, BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len),
        BoundedVec::from_parts_unchecked(raw.datatype, raw.datatype_len),
        BoundedVec::from_parts_unchecked(raw.language, raw.language_len), raw.key, credential)
}

pub fn open_quads<let N: u32, let L: u32>(raw: [[TermOpening<L>; 4]; N], credential: u32) -> [[TermCell; 4]; N] {
    let mut quads = [[padding(); 4]; N];
    for i in 0..N { for j in 0..4 { quads[i][j] = open_cell(raw[i][j], credential); } }
    quads
}

pub fn open_bounded_quads<let N: u32, let L: u32, let D: u32, let G: u32>(
    raw: [[BoundedTermOpening<L, D, G>; 4]; N], credential: u32,
) -> [[TermCell; 4]; N] {
    let mut quads = [[padding(); 4]; N];
    for i in 0..N { for j in 0..4 { quads[i][j] = open_bounded_cell(raw[i][j], credential); } }
    quads
}

// Keep the public, general table constructors unchanged. RDF-role specialization
// belongs only to complete credential openings, which enforce those same roles.
fn bounded<let L: u32>(raw: TermOpening<L>) -> BoundedTermOpening<L, DATATYPE_CAPACITY, LANGUAGE_CAPACITY> {
    BoundedTermOpening { bound: raw.bound, kind: raw.kind,
        lexical: raw.lexical, lexical_len: raw.lexical_len,
        datatype: raw.datatype, datatype_len: raw.datatype_len,
        language: raw.language, language_len: raw.language_len, key: raw.key }
}
fn open_nonliteral_cell<let L: u32, let D: u32, let G: u32, let P: u32>(
    raw: BoundedTermOpening<L, D, G>, credential: u32,
) -> TermCell {
    if raw.bound {
        let kind = if P == 1 { assert(raw.kind == 1, "predicate kind"); 1 } else { raw.kind };
        crate::term::open_nonliteral_term::<L, D, G, P>(kind,
            BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len),
            BoundedVec::from_parts_unchecked(raw.datatype, raw.datatype_len),
            BoundedVec::from_parts_unchecked(raw.language, raw.language_len), raw.key, credential)
    } else {
        assert((raw.kind == 0) & (raw.lexical_len == 0) & (raw.datatype_len == 0) & (raw.language_len == 0), "non-zero padding");
        assert_raw_padding(raw);
        padding()
    }
}
// Verification methods and predicates both admit only an IRI or padding.
// The generic literal arm would hash a datatype that must be empty here.
pub(crate) fn open_bounded_method<let L: u32, let D: u32, let G: u32>(
    raw: BoundedTermOpening<L, D, G>,
) -> TermCell {
    assert(!raw.bound | (raw.kind == 1), "verification method must be an IRI");
    open_nonliteral_cell::<L, D, G, 1>(raw, 0)
}
pub(crate) fn open_credential_quads<let N: u32, let L: u32>(raw: [[TermOpening<L>; 4]; N], credential: u32) -> [[TermCell; 4]; N] {
    let mut quads = [[padding(); 4]; N];
    for i in 0..N {
        let row = raw[i];
        let quad = [
            open_nonliteral_cell::<L, DATATYPE_CAPACITY, LANGUAGE_CAPACITY, 0>(bounded(row[0]), credential),
            open_nonliteral_cell::<L, DATATYPE_CAPACITY, LANGUAGE_CAPACITY, 1>(bounded(row[1]), credential),
            open_cell(row[2], credential),
            open_nonliteral_cell::<L, DATATYPE_CAPACITY, LANGUAGE_CAPACITY, 3>(bounded(row[3]), credential),
        ];
        quads[i] = quad;
    }
    quads
}
pub(crate) fn open_credential_bounded_quads<let N: u32, let L: u32, let D: u32, let G: u32>(
    raw: [[BoundedTermOpening<L, D, G>; 4]; N], credential: u32,
) -> [[TermCell; 4]; N] {
    let mut quads = [[padding(); 4]; N];
    for i in 0..N {
        let row = raw[i];
        let quad = [
            open_nonliteral_cell::<L, D, G, 0>(row[0], credential),
            open_nonliteral_cell::<L, D, G, 1>(row[1], credential),
            open_bounded_cell(row[2], credential),
            open_nonliteral_cell::<L, D, G, 3>(row[3], credential),
        ];
        quads[i] = quad;
    }
    quads
}

/// A subject, predicate or graph name held as its framed term digest
/// (`TERM_DOMAIN` sponge over the typed byte frame) instead of its bytes.
pub struct ResourceDigest {
    pub bound: bool,
    pub kind: u8,
    pub framed: Field,
}
/// An object held as its framed term digest and signed key. The key class and the
/// datatype and language identifiers are claims that a value consumer opens.
pub struct ObjectDigest {
    pub bound: bool,
    pub kind: u8,
    pub framed: Field,
    pub key: Field,
    pub key_class: u8,
    pub dt: Field,
    pub lang: Field,
}
/// Quad opening whose terms all enter by digest.
pub struct DigestQuadOpening {
    pub subject: ResourceDigest,
    pub predicate: ResourceDigest,
    pub object: ObjectDigest,
    pub graph: ResourceDigest,
}
fn open_resource_cell<let P: u32>(raw: ResourceDigest, credential: u32) -> TermCell {
    if raw.bound {
        let kind = if P == 1 { assert(raw.kind == 1, "predicate kind"); 1 } else { raw.kind };
        crate::term::open_resource_digest::<P>(kind, raw.framed, credential)
    } else {
        assert((raw.kind == 0) & (raw.framed == 0), "non-zero padding");
        padding()
    }
}
pub(crate) fn open_object_cell(raw: ObjectDigest, credential: u32) -> TermCell {
    if raw.bound {
        crate::term::open_object_digest(raw, credential)
    } else {
        assert((raw.kind == 0) & (raw.framed == 0) & (raw.key == 0) & (raw.key_class == 0)
            & (raw.dt == 0) & (raw.lang == 0), "non-zero padding");
        padding()
    }
}
/// The optional verification method of a proof configuration.
pub(crate) fn open_method_cell(raw: ResourceDigest) -> TermCell {
    assert(!raw.bound | (raw.kind == 1), "verification method must be an IRI");
    open_resource_cell::<1>(raw, 0)
}
pub(crate) fn open_credential_digest_quads<let N: u32>(
    raw: [DigestQuadOpening; N], credential: u32,
) -> [[TermCell; 4]; N] {
    let mut quads = [[padding(); 4]; N];
    for i in 0..N {
        let row = raw[i];
        let quad = [open_resource_cell::<0>(row.subject, credential), open_resource_cell::<1>(row.predicate, credential),
            open_object_cell(row.object, credential), open_resource_cell::<3>(row.graph, credential)];
        quads[i] = quad;
    }
    quads
}

/// Merge K long-bound rows into S short-bound rows in tree order. Long indices
/// strictly increase below N; short rows fill the other indices in their order.
/// That makes the placement a bijection onto the N leaves, so the root is unchanged.
pub(crate) fn merge_mixed_rows<let N: u32, let S: u32, let K: u32>(
    short: [[TermCell; 4]; S], long: [[TermCell; 4]; K], long_index: [u32; K],
) -> [[TermCell; 4]; N] {
    std::static_assert(S + K == N, "mixed row capacity");
    for k in 0..K {
        assert(long_index[k] < N, "long row index");
        if k > 0 { assert(long_index[k - 1] < long_index[k], "long rows out of order"); }
    }
    // Pad both ends so every static candidate index stays in range.
    let mut window = [[padding(); 4]; N + K];
    for s in 0..S { window[K + s] = short[s]; }
    let mut rows = [[padding(); 4]; N];
    for i in 0..N {
        let mut before: u32 = 0;
        for k in 0..K { before += (long_index[k] < i) as u32; }
        let mut is_long = false;
        let mut row = [padding(); 4];
        for k in 0..K { if long_index[k] == i { is_long = true; row = long[k]; } }
        // A short row at tree index i is short row i - before.
        for d in 0..K + 1 { if (!is_long) & (before == d) { row = window[i + K - d]; } }
        rows[i] = row;
    }
    rows
}

/// An absent term has the zero opening.
pub(crate) fn is_absent<let L: u32, let D: u32, let G: u32>(raw: BoundedTermOpening<L, D, G>) -> bool {
    // Each summand has an integer type, so the sum is zero only if each of them is.
    let total = raw.bound as Field + raw.kind as Field + raw.lexical_len as Field + raw.datatype_len as Field
        + raw.language_len as Field + byte_total(raw);
    // Its condition multiplies the sum once, not each of its bytes.
    std::as_witness(total);
    total == 0
}
fn assert_raw_padding<let L: u32, let D: u32, let G: u32>(raw: BoundedTermOpening<L,D,G>) {
    assert(byte_total(raw) == 0, "non-zero padding");
}
/// Byte ranges make this sum nonnegative and smaller than the field modulus.
fn byte_total<let L: u32, let D: u32, let G: u32>(raw: BoundedTermOpening<L,D,G>) -> Field {
    crate::term_bytes::byte_sum(raw.lexical) + crate::term_bytes::byte_sum(raw.datatype)
        + crate::term_bytes::byte_sum(raw.language) + crate::term_bytes::byte_sum(raw.key)
}
