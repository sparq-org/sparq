//! The generated N3 parser against the hand-written one (#3041), on random documents, and
//! the pins of the generated file. `sparq-conformance` compares them on the N3 suites.
#![cfg(feature = "n3-shuttle")]

use sha2::{Digest, Sha256};
use sparq_reason::n3::generated::{self, provenance};
use sparq_reason::n3::parser::{self, Parsed};

const BASE: &str = "http://base/d";

/// Everything a document says, as text.
fn read(parsed: Result<Parsed, String>) -> Result<String, String> {
    parsed.map(|p| {
        let rules = |rs: &[sparq_reason::n3::Rule]| {
            let sides = rs.iter().map(|r| (&r.premise, &r.conclusion));
            format!("{:?}", sides.collect::<Vec<_>>())
        };
        format!(
            "{:?}\nforward {}\nbackward {}\nbase {}",
            p.facts,
            rules(&p.rules),
            rules(&p.backward_rules),
            p.base
        )
    })
}

/// How both parsers read `src`: the hand-written one first.
fn both(src: &str) -> [Result<String, String>; 2] {
    [
        read(parser::parse_with_base(src, BASE)),
        read(generated::parse_with_base(src, BASE)),
    ]
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
    fn of<'a>(&mut self, choices: &[&'a str]) -> &'a str {
        choices[self.below(choices.len())]
    }
}

/// Writes random documents of the grammar, token by token. The spellings are chosen to
/// run into each other when nothing separates them.
struct Writer {
    rng: Rng,
    tokens: Vec<&'static str>,
}

const PREFIXES: &str = "@prefix p: <http://p/> . @prefix a: <http://a/> . \
    @prefix is: <http://is/> . @prefix id: <http://id/> . @prefix a.b: <http://ab/> . \
    @prefix base: <http://base/> . @prefix Prefix: <http://pre/> . \
    @prefix true.z: <http://tz/> .\n";

impl Writer {
    fn put(&mut self, choices: &[&'static str]) {
        let token = self.rng.of(choices);
        self.tokens.push(token);
    }

    fn iri(&mut self) {
        self.put(&[
            "<a>",
            "<http://e/x>",
            "<#f>",
            "<../q?z>",
            "<=x>",
            "<-y>",
            "<>",
            "<http://e/x\\u0041>",
            ":a",
            ":b",
            ":",
            "p:",
            "p:c",
            "p:1",
            "p:a.b",
            "p:x:y",
            "p:%41",
            "p:q\\.",
            "p:é",
            "p:a-",
            "a:b",
            "id:x",
            "is:x",
            "a.b:c",
            "a.b:is",
            "base:x",
            "Prefix:y",
            "true.z:w",
            "rdf:nil",
            "log:implies",
        ]);
    }

    fn literal(&mut self) {
        self.put(&[
            "\"s\"",
            "'t'",
            "\"\"",
            "''",
            "\"é\"",
            "\"e\\n\\u0041\\\"\"",
            "\"\"\"l\"o\n\"\"\"",
            "'''m'n'''",
        ]);
        match self.rng.below(5) {
            0 => self.put(&["@en", "@en-GB", "@DE-1a", "@ar--rtl", "@is--ltr", "@a", "@is", "@true", "@prefix"]),
            1 => {
                self.put(&["^^"]);
                self.iri();
            }
            _ => {}
        }
    }

    fn path(&mut self, depth: usize) {
        self.item(depth);
        while self.rng.below(7) == 0 {
            self.put(&["!", "^"]);
            self.item(depth.saturating_sub(1));
        }
    }

    fn item(&mut self, depth: usize) {
        match self.rng.below(if depth == 0 { 11 } else { 17 }) {
            0..=4 => self.iri(),
            5 => self.literal(),
            6 => match self.rng.below(12) {
                0 => {
                    self.put(&["?x", "?1"]);
                    self.put(&["^^"]);
                    self.iri();
                }
                1 => self.put(&["?x@de"]),
                _ => self.put(&["?x", "?y1", "?1", "?é"]),
            },
            7 => self.put(&["_:b", "_:c.d", "_:", "_:0", "_:e-", "_:_b1", "_:__path1", "_:__ex_a"]),
            8 => self.put(&[
                "1", "-2", "+3", "007", "1.5", "+.5", "-.5", ".5", "1e3", "1.e3", "2.5E-1", "-.5e1",
            ]),
            9 => self.put(&["true", "false", "@true", "@false"]),
            10 => {
                self.put(&["["]);
                self.put(&["]"]);
            }
            11 | 12 => {
                self.put(&["("]);
                for _ in 0..self.rng.below(4) {
                    self.path(depth - 1);
                }
                self.put(&[")"]);
            }
            13 => {
                self.put(&["["]);
                let named = self.rng.below(4) == 0;
                if named {
                    self.put(&["id"]);
                    self.iri();
                }
                if !named || self.rng.below(4) > 0 {
                    self.verbs(depth - 1);
                }
                self.put(&["]"]);
            }
            14 => {
                let bracketed = self.rng.below(2) == 0;
                self.put(&[if bracketed { "<<(" } else { "<<" }]);
                for _ in 0..3 {
                    self.path(depth - 1);
                }
                self.put(&[if bracketed { ")>>" } else { ">>" }]);
            }
            _ => {
                self.put(&["{"]);
                let n = self.rng.below(4);
                for i in 0..n {
                    let dot = self.statement(depth - 1);
                    if dot && (i + 1 < n || self.rng.below(2) == 0) {
                        self.put(&["."]);
                    }
                }
                self.put(&["}"]);
            }
        }
    }

    fn verbs(&mut self, depth: usize) {
        self.verb(depth);
        while self.rng.below(3) == 0 {
            self.put(&[";"]);
            if self.rng.below(5) > 0 {
                self.verb(depth);
            }
        }
    }

    fn verb(&mut self, depth: usize) {
        match self.rng.below(12) {
            0 => self.put(&["a", "@a"]),
            1 => self.put(&["="]),
            2 => self.put(&["=>", "<="]),
            3 => {
                self.put(&["<-"]);
                self.path(depth);
            }
            4 => {
                self.put(&["is", "@is"]);
                self.path(depth);
                self.put(&["of", "@of"]);
            }
            5 => {
                self.put(&["has", "@has"]);
                self.path(depth);
            }
            _ => self.path(depth),
        }
        self.path(depth);
        while self.rng.below(4) == 0 {
            self.put(&[","]);
            self.path(depth);
        }
    }

    /// Write a statement or directive. Does a dot follow it?
    fn statement(&mut self, depth: usize) -> bool {
        match self.rng.below(20) {
            0 => {
                self.put(&["@prefix"]);
                self.put(&[":", "p:", "id:", "a.b:"]);
                self.put(&["<http://n/>", "<#>", "<m/>"]);
            }
            1 => {
                self.put(&["@base"]);
                self.put(&["<http://n/d>", "<k/>"]);
            }
            2 => {
                self.put(&["PREFIX", "prefix"]);
                self.put(&["p:"]);
                self.put(&["<http://m/>"]);
                return false;
            }
            3 => {
                self.put(&["BASE"]);
                self.put(&["<http://z/y>"]);
                return false;
            }
            4 => {
                self.put(&["@forAll", "@forSome"]);
                self.iri();
                while self.rng.below(3) == 0 {
                    self.put(&[","]);
                    self.iri();
                }
            }
            5 => self.path(depth),
            _ => {
                self.path(depth);
                self.verbs(depth);
            }
        }
        true
    }
}

/// A random document whose tokens have white space or a comment between them, with a
/// probability of `apart` percent. Two words are always kept apart.
fn document(rng: &mut Rng, depth: usize, apart: usize) -> String {
    let mut w = Writer {
        rng: Rng(rng.below(1 << 50) as u64 | 1),
        tokens: Vec::new(),
    };
    for _ in 0..1 + w.rng.below(3) {
        if w.statement(depth) {
            w.put(&["."]);
        }
    }
    let mut src = String::from(PREFIXES);
    for token in std::mem::take(&mut w.tokens) {
        src.push_str(token);
        let word = token.starts_with('@') || token.chars().all(char::is_alphanumeric);
        if word || w.rng.below(100) < apart {
            src.push_str(w.rng.of(&[" ", " ", "\n", "\t", " # c\n", " # c\r"]));
        }
    }
    src
}

/// Replace, drop or repeat one character after the prefixes.
fn damage(rng: &mut Rng, src: &str) -> String {
    let (head, body) = src.split_at(PREFIXES.len());
    let mut body: Vec<char> = body.chars().collect();
    let at = rng.below(body.len());
    match rng.below(3) {
        0 => {
            body.remove(at);
        }
        1 => {
            let c = body[rng.below(body.len())];
            body.insert(at, c);
        }
        _ => {
            let any: Vec<char> = " .;,<>\"'@^!a1_:=()[]{}?#\\%-é".chars().collect();
            body[at] = any[rng.below(any.len())];
        }
    }
    head.chars().chain(body).collect()
}

#[test]
fn documents_with_white_space_read_the_same() {
    let mut rng = Rng(0x3041);
    let mut read = 0;
    for _ in 0..4_000 {
        let src = document(&mut rng, 3, 100);
        match both(&src) {
            [Ok(hand), Ok(generated)] => {
                assert_eq!(hand, generated, "{src}");
                read += 1;
            }
            // A property list named by a term that is no IRI.
            [Err(_), Err(_)] => {}
            [hand, generated] => {
                panic!(
                    "{src}\nhand-written {:?}\ngenerated {:?}",
                    hand.err(),
                    generated.err()
                )
            }
        }
    }
    assert!(read > 3_500, "{read} documents were read");
}

/// Without white space, or with a damaged character, the hand-written parser forgives some
/// faults, such as a missing dot. It may never read a document differently.
#[test]
fn no_document_has_two_readings() {
    let mut rng = Rng(0x1_3041);
    let mut read = [0; 2];
    for i in 0..16_000 {
        let damaged = i % 2 == 1;
        let apart = rng.of(&["0", "40", "100"]).parse().unwrap();
        let mut src = document(&mut rng, 1 + i % 3 / 2, apart);
        if damaged {
            src = damage(&mut rng, &src);
        }
        if let [Ok(hand), Ok(generated)] = both(&src) {
            assert_eq!(hand, generated, "{src}");
            read[usize::from(damaged)] += 1;
        }
    }
    assert!(
        read[0] > 4_000 && read[1] > 1_500,
        "{read:?} documents were read"
    );
}

/// The base direction of RDF 1.2 has two values, in lower case.
#[test]
fn both_parsers_read_the_same_directions() {
    for tag in ["ar--rtl", "AR-eg--rtl", "en--ltr", "a--ltr", "prefix--rtl"] {
        let [hand, generated] = both(&format!("<s> <p> \"x\"@{tag} ."));
        assert_eq!(hand.unwrap(), generated.unwrap(), "{tag}");
    }
    for tag in ["en--", "en--x", "en--LTR", "en--ltrs", "en--ltr-a", "en--ltr--rtl", "en---ltr", "--ltr"] {
        for parsed in both(&format!("<s> <p> \"x\"@{tag} .")) {
            parsed.expect_err(tag);
        }
    }
}

#[test]
fn both_parsers_stop_at_the_same_nesting() {
    let around: [(&str, &str); 5] = [
        ("(", ")"),
        ("[ <p> ", " ]"),
        ("<< <s> <p> ", " >>"),
        ("{ <s> <p> ", " }"),
        ("{ <s> <p> 1 ; <q> 2, ", " . }"),
    ];
    // Both parsers must fit an ordinary thread.
    let check = move || {
        for (open, close) in around {
            let nested = |n: usize| format!("<s> <p> {}<o>{} .", open.repeat(n), close.repeat(n));
            let [hand, generated] = both(&nested(64));
            assert_eq!(hand.unwrap(), generated.unwrap(), "{open}");
            for n in [65, 100_000] {
                for parsed in both(&nested(n)) {
                    let e = parsed.expect_err(open);
                    assert!(e.contains("nest"), "{open} {n}: {e}");
                }
            }
        }
    };
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(check)
        .unwrap()
        .join()
        .unwrap();
}

/// What the generated parser leaves out: `@keywords` decides at run time which bare words
/// are names, and a final dot may only be missing in a formula.
#[test]
fn only_the_hand_written_parser_reads_these() {
    for src in [
        "@keywords a. s p o .",
        "<s> <p> <o>",
        "<s> <p> <o> <t> <p> <o> .",
        "<s> <p> <a\\u005Cb> .",
    ] {
        let [hand, generated] = both(src);
        assert!(hand.is_ok(), "{src}: {hand:?}");
        assert!(generated.is_err(), "{src}: {generated:?}");
    }
}

#[test]
fn the_generated_file_matches_the_grammar() {
    let grammar = include_bytes!("../grammar/n3.shuttle");
    let hash: String = Sha256::digest(grammar)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        hash,
        provenance::GRAMMAR_SHA256,
        "run scripts/regen-shuttle-parsers.sh after a change of the grammar"
    );
    assert_eq!(provenance::RDF_SHUTTLE_COMMIT.len(), 40);
    let raw = include_str!("../src/n3/generated/raw.rs");
    let header = "//! GENERATED by @rdf-shuttle/gen-rs from n3.shuttle — DO NOT EDIT.";
    assert!(raw.starts_with(header));
}
