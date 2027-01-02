// Temporary lane-D contract. Lane A replaces this file with term.nr.
// Research grade; not externally audited. No credential encoding is defined here.
use crate::expr_core::Scalar;

pub struct TermCell {
    pub bound: bool,
    pub kind: u8,
    pub enc: Field,
    pub key_class: u8,
    pub key: Field,
    pub dt: Field,
    pub lang: Field,
    pub credential: u32,
}

// There is deliberately no implementation for a bare TermCell. The implementation
// supplied by the term module must open enc, validate the datatype/lexical form,
// recompute key_class/key, validate UTF-8 and padding, and derive ALL Scalar
// fields from that opening. IEEE bits come from the lexical opening, retaining
// signed zero even if a comparison key normalizes it. Blank
// node identity includes the separate credential field. This trait is a compile-time seam,
// never a witness-supplied `key_checked` flag.
pub trait CheckedOpening<let L: u32> {
    fn open(self) -> Scalar<L>;
}

// Contract fields/constants agree with lane A at 3abc203961e075e092d0a0dba0d2f0c11370214a.
// Replace these imports and the public mirror with A's private cell at integration.
pub global CLASS_NONE: u8 = 0;
pub global CLASS_DECIMAL: u8 = 1;
pub global CLASS_DOUBLE: u8 = 2;
pub global CLASS_DATE_TIME: u8 = 3;
pub global CLASS_LOCAL_DATE_TIME: u8 = 4;
pub global CLASS_BOOLEAN: u8 = 5;
pub global CLASS_STRING: u8 = 6;
pub global CLASS_STRING_PREFIX: u8 = 7;
pub global CLASS_DATE: u8 = 8;
pub global CLASS_UNREPRESENTABLE: u8 = 127;
pub global DT_INTEGER: Field = 0x0a7208b76d85ea2290a33b1932ddeca10e8acaa3191915e26db178f0bdafd2fa;
pub global DT_DECIMAL: Field = 0x1c84b6b9f9826b96b83e5ca9ab437970720413d23db6f52cf393c88981520a14;
pub global DT_DOUBLE: Field = 0x1e5a392e58db9a4d3aaead8b0744b68b53f21edcc5293ca067c9220fe3a06a13;
pub global DT_FLOAT: Field = 0x1d69a2854fbaa3966f764069594c0ce5315ce523b566e72cf12bd6fc1e8554ae;
pub global DT_DATETIME: Field = 0x2b8b41b4eef8c53c46d958b1c936f2ab2a07cad42cf188d80bea026a9021d099;
pub global DT_BOOLEAN: Field = 0x032641e10feb6a65ebe1791f64db183511a9701e7f8cbb027ad0b282bbae19e8;
pub global DT_STRING: Field = 0x20bd98b85f0a5afe4c816b2dd66017170c61876fa819f53ad74c1ba905961400;
pub global DT_DATE: Field = 0x2b913f1d3cce00d157d3a2f242e06b78ba4690f3169768c2840d99d79e5521d0;
pub global DT_NONPOSITIVEINTEGER: Field =
    0x20e4426505c45a6c3bc45e90c7b82558b333c6340eeafbc4c13d4375875b3cac;
pub global DT_NEGATIVEINTEGER: Field =
    0x235d0da2e08119f7b497007c6795cb49cace0627fbeff11667c614e3b267b9ba;
pub global DT_LONG: Field = 0x1426a6c54ab80ea2bcefe5d99be1314f2c9bf16be0c36f7cac1b78ce4eceef4a;
pub global DT_INT: Field = 0x2d2a3f74288d70d666e33ec27c24f43592914e0f3d6555ece5d9733fb81ef3dd;
pub global DT_SHORT: Field = 0x27da187a883e40bbe595538de26e05d5ddf526a58eb750e4ee5c2d429b9db364;
pub global DT_BYTE: Field = 0x14e3920b464d072c15081b34d016b8d23a36c503dc230fc52dc8b68511d5e6a6;
pub global DT_NONNEGATIVEINTEGER: Field =
    0x1233b193aaff724d2ef2558a340af79c2ac12ecdbf03f9f309699f8a5f8686a2;
pub global DT_UNSIGNEDLONG: Field =
    0x14caf20016b20bafe266909204f879042e3f00e78c12e0e43f2fecd3d883a544;
pub global DT_UNSIGNEDINT: Field =
    0x27c4e02a2fe79c1285caa087e535e68de17b248633888b9eeb98c1d214ab3eaf;
pub global DT_UNSIGNEDSHORT: Field =
    0x2bde6c508aa67fc6323860931eb36a8f1a569ec77bd89b839c94d27438429ca6;
pub global DT_UNSIGNEDBYTE: Field =
    0x0bbd090cd528cd9095b7d23b0c3a70b568c389e5d8459788ec819024c040cafa;
pub global DT_POSITIVEINTEGER: Field =
    0x02b0b0cea3b1390254029161fc49193254f5705d4a1b6b115269718e204c108b;
pub global DT_LANGSTRING: Field =
    0x0eb6478ded5db6ac415603573fafac6836b76d48c2315d3b206ee24b3c31ffd5;
pub global LANG_EMPTY: Field = 0x1a3838163a3bfceec91def0fb1c526eed692b8c508b6c0198aa96104499158ea;
pub global KIND_DEFAULT_GRAPH: u8 = 0;
pub global KIND_IRI: u8 = 1;
pub global KIND_BLANK_NODE: u8 = 2;
pub global KIND_LITERAL: u8 = 3;

impl TermCell {
    pub fn bound(self) -> bool {
        self.bound
    }
    pub fn kind(self) -> u8 {
        self.kind
    }
    pub fn enc(self) -> Field {
        self.enc
    }
    pub fn key_class(self) -> u8 {
        self.key_class
    }
    pub fn key(self) -> Field {
        self.key
    }
    pub fn datatype(self) -> Field {
        self.dt
    }
    pub fn language(self) -> Field {
        self.lang
    }
    pub fn credential(self) -> u32 {
        self.credential
    }
    pub fn assert_padding(self) {
        assert(
            !self.bound
                & (self.kind == 0)
                & (self.enc == 0)
                & (self.key_class == 0)
                & (self.key == 0)
                & (self.dt == 0)
                & (self.lang == 0)
                & (self.credential == 0),
            "non-zero padding",
        );
    }
}

// The adapter must call lane A's open_lexical and, for literals, recompute_key.
// A also supplies open_key_checked(BoundedTermOpening<L,D,G>, credential,
// expected_dt), binding raw bytes and checking their key in one construction.
// That sealed result plus its original constrained bytes is an equivalent path.
// All bytes here are returned by that constrained adapter, never independent
// arguments to a function which reads a term's characters.
use std::collections::bounded_vec::BoundedVec;
pub struct LexicalOpening<let L: u32, let D: u32, let G: u32> {
    pub cell: TermCell,
    pub lexical: BoundedVec<u8, L>,
    pub datatype: BoundedVec<u8, D>,
    pub language: BoundedVec<u8, G>,
}
pub trait CheckedLexicalOpening<let L: u32, let D: u32, let G: u32> {
    fn open_lexical(self) -> LexicalOpening<L, D, G>;
}
pub fn check_bytes<let L: u32>(bytes: BoundedVec<u8, L>) {
    assert(bytes.len() <= L, "opening capacity");
    for i in 0..L {
        if i >= bytes.len() {
            assert(bytes.get_unchecked(i) == 0, "opening padding");
        }
    }
}
pub fn read<T, let L: u32, let D: u32, let G: u32>(value: T) -> LexicalOpening<L, D, G>
where
    T: CheckedLexicalOpening<L, D, G>,
{
    let out = value.open_lexical();
    check_bytes(out.lexical);
    check_bytes(out.datatype);
    check_bytes(out.language);
    utf8(out.lexical);
    utf8(out.datatype);
    utf8(out.language);
    if !out.cell.bound() {
        out.cell.assert_padding();
        assert(
            (out.lexical.len() == 0) & (out.datatype.len() == 0) & (out.language.len() == 0),
            "unbound opening bytes",
        );
    }
    assert(out.cell.kind() <= KIND_LITERAL, "term kind");
    assert((out.cell.kind() == KIND_BLANK_NODE) | (out.cell.credential() == 0), "credential scope");
    out
}
// Key includes its class byte: one class byte followed by thirty payload bytes.
pub fn key_payload(cell: TermCell) -> Field {
    cell.key().assert_max_bit_size::<248>();
    let bytes = cell.key().to_be_bytes::<31>();
    assert(bytes[0] == cell.key_class(), "key class byte");
    cell.key()
        - cell.key_class() as Field
            * 0x1000000000000000000000000000000000000000000000000000000000000
}

// RDF lexical strings contain Unicode scalar values. Lengths remain explicit,
// including embedded U+0000; malformed UTF-8 is outside the RDF method input.
// `check_bytes` has established zero padding. A padding byte, like any other
// byte below 128, is only accepted between two characters.
fn utf8<let L: u32>(bytes: BoundedVec<u8, L>) {
    let mut state = UTF8_BETWEEN;
    for i in 0..L {
        state = UTF8_NEXT[state as u32 * UTF8_CLASSES + UTF8_CLASS[bytes.get_unchecked(i) as u32] as u32];
    }
    assert(state == UTF8_BETWEEN, "opening UTF-8");
}

// States: between two characters, one or two bytes missing, a first
// continuation byte of a restricted range, three bytes missing, malformed.
global UTF8_BETWEEN: u8 = 0;
global UTF8_ONE: u8 = 1;
global UTF8_TWO: u8 = 2;
global UTF8_AFTER_E0: u8 = 3;
global UTF8_AFTER_ED: u8 = 4;
global UTF8_AFTER_F0: u8 = 5;
global UTF8_THREE: u8 = 6;
global UTF8_AFTER_F4: u8 = 7;
global UTF8_DEAD: u8 = 8;
global UTF8_STATES: u32 = 9;
// Classes 1 to 3 split the continuation bytes at 0x90 and 0xa0.
global UTF8_CLASSES: u32 = 12;
global UTF8_CLASS: [u8; 256] = utf8_classes();
global UTF8_NEXT: [u8; UTF8_STATES * UTF8_CLASSES] = utf8_transitions();

fn utf8_classes() -> [u8; 256] {
    let mut out = [11; 256];
    // The first byte of each range and its class.
    let ranges: [(u32, u8); 14] = [
        (0, 0), (0x80, 1), (0x90, 2), (0xa0, 3), (0xc0, 11), (0xc2, 4), (0xe0, 5),
        (0xe1, 6), (0xed, 7), (0xee, 6), (0xf0, 8), (0xf1, 9), (0xf4, 10), (0xf5, 11),
    ];
    for range in ranges {
        for i in range.0..256 { out[i] = range.1; }
    }
    out
}

fn utf8_transitions() -> [u8; UTF8_STATES * UTF8_CLASSES] {
    let mut out = [UTF8_DEAD; UTF8_STATES * UTF8_CLASSES];
    out[0] = UTF8_BETWEEN;
    let first = [UTF8_ONE, UTF8_AFTER_E0, UTF8_TWO, UTF8_AFTER_ED, UTF8_AFTER_F0, UTF8_THREE, UTF8_AFTER_F4];
    for i in 0..7 { out[4 + i] = first[i]; }
    // The state, the continuation classes it accepts and the state after them.
    let edges: [(u8, u32, u32, u8); 7] = [
        (UTF8_ONE, 1, 4, UTF8_BETWEEN), (UTF8_TWO, 1, 4, UTF8_ONE), (UTF8_THREE, 1, 4, UTF8_TWO),
        (UTF8_AFTER_E0, 3, 4, UTF8_ONE), (UTF8_AFTER_ED, 1, 3, UTF8_ONE),
        (UTF8_AFTER_F0, 2, 4, UTF8_TWO), (UTF8_AFTER_F4, 1, 2, UTF8_TWO),
    ];
    for edge in edges {
        for class in edge.1..edge.2 { out[edge.0 as u32 * UTF8_CLASSES + class] = edge.3; }
    }
    out
}

unconstrained fn utf8_walk<let L: u32>(bytes: [u8; L], len: u32) -> bool {
    let mut state = UTF8_BETWEEN;
    for i in 0..L {
        let byte = if i < len { bytes[i] } else { 0 };
        state = UTF8_NEXT[state as u32 * UTF8_CLASSES + UTF8_CLASS[byte as u32] as u32];
    }
    state == UTF8_BETWEEN
}
// Decode each character and check its shortest form and its scalar value.
unconstrained fn utf8_decoded<let L: u32>(bytes: [u8; L], len: u32) -> bool {
    let mut valid = true;
    let mut i = 0;
    while valid & (i < len) {
        let b = bytes[i] as u32;
        let size = if b < 0x80 { 1 } else if (b & 0xe0) == 0xc0 { 2 } else if (b & 0xf0) == 0xe0 { 3 }
            else if (b & 0xf8) == 0xf0 { 4 } else { 0 };
        if (size == 0) | (i + size > len) { valid = false; } else {
            let mut point = if size == 1 { b } else if size == 2 { b & 0x1f } else if size == 3 { b & 0x0f } else { b & 0x07 };
            for j in 1..size {
                let c = bytes[i + j] as u32;
                valid = valid & ((c & 0xc0) == 0x80);
                point = point * 64 + (c & 0x3f);
            }
            let least = if size == 1 { 0 } else if size == 2 { 0x80 } else if size == 3 { 0x800 } else { 0x10000 };
            valid = valid & (point >= least) & (point < 0x110000) & ((point < 0xd800) | (point > 0xdfff));
            i += size;
        }
    }
    valid
}
unconstrained fn utf8_agreement() {
    // Both ends of every range that a rule can separate.
    let edges: [u8; 24] = [0, 0x41, 0x7f, 0x80, 0x8f, 0x90, 0x9f, 0xa0, 0xbf, 0xc0, 0xc1, 0xc2, 0xdf, 0xe0,
        0xe1, 0xec, 0xed, 0xee, 0xef, 0xf0, 0xf1, 0xf3, 0xf4, 0xf5];
    for a in 0..256 { for b in 0..256 {
        let text = [a as u8, b as u8];
        for len in 0..3 { assert(utf8_walk(text, len) == utf8_decoded(text, len)); }
    } }
    for a in edges { for b in edges { for c in edges {
        assert(utf8_walk([a, b, c], 3) == utf8_decoded([a, b, c], 3));
        for d in edges {
            assert(utf8_walk([a, b, c, d], 4) == utf8_decoded([a, b, c, d], 4));
        }
    } } }
}
#[test]
fn utf8_walk_agrees_with_decoding() {
    // Safety: a test over native computations.
    unsafe { utf8_agreement() }
}
#[test]
fn utf8_accepts_embedded_zero_and_every_length() {
    utf8(BoundedVec::<u8, 11>::from_array([0x61, 0, 0xc3, 0xa9, 0xe2, 0x82, 0xac, 0xf0, 0x9f, 0x98, 0x80]));
    utf8(BoundedVec::<u8, 4>::new());
}
#[test(should_fail_with = "opening UTF-8")]
fn utf8_refuses_a_cut_character_at_capacity() { utf8(BoundedVec::<u8, 3>::from_array([0x61, 0xe2, 0x82])); }
#[test(should_fail_with = "opening UTF-8")]
fn utf8_refuses_a_cut_character_before_padding() {
    utf8(BoundedVec::<u8, 4>::from_parts([0x61, 0xe2, 0x82, 0], 3));
}

// Function inputs retain the caller's error and capacity channels alongside the
// statically checked opening. A computed refusal must survive metadata access.
pub fn read_input<T, let L: u32, let D: u32, let G: u32>(
    input: (crate::expr_core::Lane<T>, bool),
) -> (LexicalOpening<L, D, G>, bool, bool)
where
    T: CheckedLexicalOpening<L, D, G>,
{
    let (a, e) = input;
    (read(a.value), e, a.capacity)
}
