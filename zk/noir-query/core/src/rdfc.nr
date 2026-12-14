//! Bounded inverse of canonical N-Quads serialization for the default graph.
//! Lexical openings are parse hints. The cursor checks each token against the
//! signed stream before the same bytes enter the ordinary term constructor.
use std::collections::bounded_vec::BoundedVec;
use crate::term::{TermCell, padding};
use crate::ops_core_profile::ResourceOpening;
use crate::suite_entry::{BoundedTermOpening, open_bounded_cell};

pub struct Quad {
    pub subject: ResourceOpening<64>,
    pub predicate: ResourceOpening<64>,
    pub object: BoundedTermOpening<65, 53, 16>,
}

struct Cursor { pos: u32 }
impl Cursor {
    fn take<let D: u32>(&mut self, bytes: [u8; D], expected: u8) {
        assert(bytes[self.pos] == expected, "RDFC token");
        self.pos += 1;
    }

    fn fixed<let D: u32, let K: u32>(&mut self, bytes: [u8; D], token: [u8; K]) {
        for i in 0..K { self.take(bytes, token[i]); }
    }

    fn finish(self, length: u32) {
        assert(self.pos == length, "RDFC complete input");
    }

    fn resource<let D: u32, let L: u32>(&mut self, bytes: [u8; D], text: [u8; L], len: u32, blank: bool) {
        if blank { self.fixed(bytes, "_:".as_bytes()); } else { self.take(bytes, 60); }
        let mut valid = len > 0;
        let mut colon = false;
        for i in 0..L {
            let b = text[i];
            if i < len {
                self.take(bytes, b);
                colon = colon | (b == 58);
                let label = if i < 4 { b == "c14n".as_bytes()[i] } else { crate::term_key::digit(b) };
                let iri = (b > 32) & (b != 60) & (b != 62) & (b != 34) & (b != 92)
                    & (b != 123) & (b != 125) & (b != 124) & (b != 94) & (b != 96);
                valid = valid & if blank { label } else { iri };
            }
        }
        assert(valid & if blank { (len > 4) & ((len == 5) | (text[4] != 48)) } else { colon }, "RDFC resource");
        if !blank { self.take(bytes, 62); }
    }

    fn literal<let D: u32>(&mut self, bytes: [u8; D], raw: BoundedTermOpening<65,53,16>, dt: Field) {
        self.take(bytes, 34);
        for i in 0..65 {
            if i < raw.lexical_len {
                let b = raw.lexical[i];
                let escaped = if b == 8 { 98 } else if b == 9 { 116 } else if b == 10 { 110 }
                    else if b == 12 { 102 } else if b == 13 { 114 } else { b };
                if (escaped != b) | (b == 34) | (b == 92) {
                    self.take(bytes, 92);
                    self.take(bytes, escaped);
                } else if (b < 32) | (b == 127) {
                    self.fixed(bytes, "\\u00".as_bytes());
                    self.take(bytes, hex(b >> 4));
                    self.take(bytes, hex(b & 15));
                } else {
                    self.take(bytes, b);
                }
            }
        }
        self.take(bytes, 34);
        if raw.language_len > 0 {
            self.take(bytes, 64);
            for i in 0..16 {
                if i < raw.language_len {
                    let b = raw.language[i];
                    assert(((b >= 97) & (b <= 122)) | ((i > 0) & ((b == 45) | crate::term_key::digit(b))), "RDFC language");
                    self.take(bytes, b);
                }
            }
        } else if dt != crate::suite_constants::DT_STRING {
            self.fixed(bytes, "^^".as_bytes());
            self.resource(bytes, raw.datatype, raw.datatype_len, false);
        }
    }
}

fn hex(n: u8) -> u8 { if n < 10 { 48 + n } else { 55 + n } }

// Compare consecutive lines at the same byte offset. LF cannot occur
// inside a token, and the previous line's LF settles a prefix comparison.
fn ordered<let D: u32>(bytes: [u8; D], length: u32) {
    let mut start = 0;
    let mut distance = 0;
    let mut equal = true;
    let mut valid = true;
    for i in 0..D {
        let b = bytes[i];
        let prev = bytes[i - distance];
        if equal & (i < length) { valid = valid & (prev <= b); }
        equal = equal & (prev == b);
        if b == 10 {
            valid = valid & ((start == 0) | !equal);
            distance = i + 1 - start;
            start = i + 1;
            equal = true;
        }
    }
    assert(valid, "RDFC line order");
}

fn resource_cell(raw: ResourceOpening<64>, scope: u32) -> TermCell {
    crate::term::open_nonliteral_term::<64,0,0,0>(raw.kind,
        BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len),
        BoundedVec::new(), BoundedVec::new(), [0;31], scope)
}

pub(crate) fn document<let D: u32, let N: u32>(bytes: [u8; D], length: u32,
    raw: [Quad; N], count: u32, scope: u32) -> [[TermCell; 4]; N] {
    crate::term_bytes::check_bytes(BoundedVec::from_parts_unchecked(bytes, length));
    ordered(bytes, length);
    let mut cursor = Cursor { pos: 0 };
    let mut rows = [[padding();4];N];
    for i in 0..N {
        let q = raw[i];
        if i < count {
            let s = resource_cell(q.subject, scope);
            let p = resource_cell(q.predicate, scope);
            let o = open_bounded_cell(q.object, scope);
            assert((p.kind() == 1) & o.bound() & (o.kind() != 0), "RDFC triple positions");
            cursor.resource(bytes, q.subject.lexical, q.subject.lexical_len, s.kind() == 2);
            cursor.take(bytes, 32);
            cursor.resource(bytes, q.predicate.lexical, q.predicate.lexical_len, false);
            cursor.take(bytes, 32);
            if o.kind() == 3 {
                cursor.literal(bytes, q.object, o.datatype());
            } else {
                cursor.resource(bytes, q.object.lexical, q.object.lexical_len, o.kind() == 2);
            }
            cursor.fixed(bytes, " .\n".as_bytes());
            rows[i] = [s,p,o,padding()];
        } else {
            assert((q.subject.kind == 0) & (q.subject.lexical_len == 0) & (q.subject.lexical == [0;64])
                & (q.predicate.kind == 0) & (q.predicate.lexical_len == 0) & (q.predicate.lexical == [0;64])
                & !q.object.bound, "RDFC quad padding");
            open_bounded_cell(q.object, scope).assert_padding();
        }
    }
    cursor.finish(length);
    rows
}

/// A single assertion proof node, with optional creation time. Match all
/// configuration bytes, including the exact method used by the trust leaf.
pub(crate) fn configuration<let C: u32>(bytes: [u8; C], length: u32,
    created: BoundedTermOpening<32,41,1>, method: ResourceOpening<128>) -> TermCell {
    crate::term_bytes::check_bytes(BoundedVec::from_parts_unchecked(bytes, length));
    let mut cursor = Cursor { pos: 0 };
    let time = open_bounded_cell(created, 0);
    if created.bound {
        check_created(time, created);
        cursor.fixed(bytes, "_:c14n0 <http://purl.org/dc/terms/created> \"".as_bytes());
        for i in 0..32 {
            if i < created.lexical_len { cursor.take(bytes, created.lexical[i]); }
        }
        cursor.fixed(bytes, "\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n".as_bytes());
    }
    cursor.fixed(bytes, "_:c14n0 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#DataIntegrityProof> .\n".as_bytes());
    cursor.fixed(bytes, "_:c14n0 <https://w3id.org/security#cryptosuite> \"ecdsa-rdfc-2019\"^^<https://w3id.org/security#cryptosuiteString> .\n".as_bytes());
    cursor.fixed(bytes, "_:c14n0 <https://w3id.org/security#proofPurpose> <https://w3id.org/security#assertionMethod> .\n".as_bytes());
    cursor.fixed(bytes, "_:c14n0 <https://w3id.org/security#verificationMethod> ".as_bytes());
    cursor.resource(bytes, method.lexical, method.lexical_len, false);
    cursor.fixed(bytes, " .\n".as_bytes());
    cursor.finish(length);
    method_cell(method)
}

fn method_cell(method: ResourceOpening<128>) -> TermCell {
    assert(method.kind == 1, "RDFC method IRI");
    crate::term::open_term(1, BoundedVec::from_parts_unchecked(method.lexical, method.lexical_len),
        BoundedVec::<u8,0>::new(), BoundedVec::<u8,0>::new(), [0;31], 0)
}

fn sample() -> Quad {
    let mut q: Quad = std::mem::zeroed();
    q.subject.kind = 1;
    q.subject.lexical_len = 5;
    for i in 0..5 { q.subject.lexical[i] = "urn:s".as_bytes()[i]; }
    q.predicate = q.subject;
    q.object.kind = 1;
    q.object.bound = true;
    q.object.lexical_len = 5;
    for i in 0..5 { q.object.lexical[i] = q.subject.lexical[i]; }
    q
}

#[test]
fn canonical_tokens() {
    let bytes = "<urn:s> <urn:s> <urn:s> .\n".as_bytes();
    let rows = document(bytes,bytes.len(),[sample()],1,1);
    assert(crate::term::same_term(rows[0][2],crate::envelope::iri_bytes("urn:s".as_bytes())));
    let mut cursor = Cursor {pos:0};
    let mut literal: BoundedTermOpening<65,53,16> = std::mem::zeroed();
    literal.lexical_len = 5;
    literal.lexical[0] = 10;
    literal.lexical[1] = 34;
    literal.lexical[2] = 92;
    literal.lexical[3] = 11;
    literal.lexical[4] = 127;
    let escaped = "\"\\n\\\"\\\\\\u000B\\u007F\"".as_bytes();
    cursor.literal(escaped,literal,crate::suite_constants::DT_STRING);
    cursor.finish(escaped.len());
}

#[test(should_fail_with="RDFC token")]
fn altered_term() {
    let bytes = "<urn:s> <urn:s> <urn:x> .\n".as_bytes();
    let _rows = document(bytes,bytes.len(),[sample()],1,1);
}

#[test(should_fail_with="RDFC token")]
fn added_line() {
    let line = "<urn:s> <urn:s> <urn:s> .\n".as_bytes();
    let mut bytes = [0; 52];
    for i in 0..line.len() { bytes[i] = line[i]; }
    let _rows = document(bytes,line.len(),[sample(),sample()],2,1);
}

#[test(should_fail_with="RDFC complete input")]
fn omitted_line() {
    let bytes = "<urn:s> <urn:s> <urn:s> .\n<urn:t> <urn:s> <urn:s> .\n".as_bytes();
    let _rows = document(bytes,bytes.len(),[sample()],1,1);
}

#[test(should_fail_with="RDFC line order")]
fn reordered_lines() { ordered("b\na\n".as_bytes(),4); }

#[test(should_fail_with="RDFC line order")]
fn duplicate_lines() { ordered("a\na\n".as_bytes(),4); }

#[test(should_fail_with="RDFC resource")]
fn iri_boundary() {
    let mut cursor = Cursor {pos:0};
    cursor.resource("<urn:x> <urn:y>".as_bytes(),"urn:x> <urn:y".as_bytes(),13,false);
}

#[test(should_fail_with="RDFC resource")]
fn blank_label() {
    let mut cursor = Cursor {pos:0};
    cursor.resource("_:c14n01".as_bytes(),"c14n01".as_bytes(),6,true);
}

#[test(should_fail_with="RDFC language")]
fn tag_delimiter() {
    let mut cursor = Cursor {pos:0};
    let mut raw: BoundedTermOpening<65,53,16> = std::mem::zeroed();
    raw.language_len = 2;
    raw.language[0] = 97;
    raw.language[1] = 32;
    cursor.literal("\"\"@a ".as_bytes(),raw,0);
}

#[test(should_fail_with="RDFC triple positions")]
fn predicate_kind() {
    let mut q = sample();
    q.predicate.kind = 2;
    let bytes = "<urn:s> <urn:s> <urn:s> .\n".as_bytes();
    let _rows = document(bytes,bytes.len(),[q],1,1);
}

#[test(should_fail_with="RDFC quad padding")]
fn extra_row() {
    let mut q: Quad = std::mem::zeroed();
    q.subject = sample().subject;
    let _rows = document([0],0,[q],0,1);
}

#[test(should_fail_with="RDFC created")]
fn invalid_created() {
    let mut created = crate::ops_core_profile::empty::<32>();
    created.bound = true;
    created.kind = 1;
    check_created(open_bounded_cell(created,0), created);
}

fn check_created(time: TermCell, created: BoundedTermOpening<32,41,1>) {
    assert(crate::suite_metadata::open_time(time, BoundedVec::from_parts_unchecked(
        created.lexical, created.lexical_len)).known(), "RDFC created");
}

#[test(should_fail_with="RDFC method IRI")]
fn missing_method() { let _method = method_cell(std::mem::zeroed()); }
