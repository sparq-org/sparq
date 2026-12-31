//! Names, IRIs, strings and numbers are written as in Turtle, so a Turtle parser says what
//! each of them means.

mod common;

use common::{keywords, EDGES};
use oxrdf::{NamedNode, Term, Triple};
use sparq_shaclc::{parse, write, Profile};

const PROFILES: [Profile; 2] = [Profile::Strict, Profile::Extended];
const BASE: &str = "http://example.org/a/b";
const HAS_VALUE: &str = "http://www.w3.org/ns/shacl#hasValue";

/// What `token` means in Turtle, if it is one term and no blank node label, which shapes
/// don't have.
fn in_turtle(token: &str) -> Option<Term> {
    let doc = format!("PREFIX ex: <http://example.org/ns#>\n<s> <{HAS_VALUE}> {token}\n.");
    let triples: Vec<Triple> = oxttl::TurtleParser::new()
        .with_base_iri(BASE)
        .expect("base")
        .for_slice(doc.as_bytes())
        .collect::<Result<_, _>>()
        .ok()?;
    let [triple] = <[Triple; 1]>::try_from(triples).ok()?;
    (!triple.object.is_blank_node()).then_some(triple.object)
}

/// What `token` means as a value in a shape, if it is one term.
fn in_a_shape(token: &str, profile: Profile) -> Option<Term> {
    let doc = format!("PREFIX ex: <http://example.org/ns#>\nshape <s> {{ hasValue={token}\n. }}");
    let (mut triples, _) = parse(&doc, BASE, profile).ok()?;
    // The ontology, the shape and the value.
    (triples.len() == 3).then_some(())?;
    triples.retain(|t| t.predicate.as_str() == HAS_VALUE);
    Some(triples.pop()?.object)
}

/// Tokens with one to three random changes, most of them near the edge of what is allowed.
#[test]
fn a_token_means_what_it_means_in_turtle() {
    let kinds: [(&[&str], &str); 5] = [
        (
            &["1", "-20", "+0.5", ".5", "1.e3", "-1.5E-10", ".0e+7"],
            "0123456789+-.eEa",
        ),
        (
            &[r"'a'", r#""b""#, r"'''c'd'''", r#""""e""f""""#, r"'\n\t\\'"],
            "\\\\\\'\"ntbrfuU\n\ré\u{ffff}😀",
        ),
        (
            &[
                r"'\u00e9'",
                r"'''\uAbCd'''",
                r"'\U0001F600'",
                r"<\u00e9>",
                r"<x\U0001F600>",
            ],
            "0123456789abcdefABCDEFgG`@:/\\",
        ),
        (
            &[
                "'a'@en",
                "'a'@en-GB",
                "'a'@ar--rtl",
                "'a'^^ex:b",
                "'a'^^<c>",
            ],
            "abzAZ019-@:^<>'",
        ),
        (
            &[
                "ex:",
                "ex:a",
                "ex:a.b",
                "ex:%4f",
                r"ex:\~a",
                "ex::a",
                "ex:é😀",
            ],
            "aZ0:.-_%4fF\\~!$&'()*+,=/?#@·é\u{37e}\u{2040}😀",
        ),
    ];
    let mut random = Random(1);
    let mut read = 0;
    let mut refused = 0;
    for (tokens, characters) in kinds {
        let characters: Vec<char> = characters.chars().collect();
        for _ in 0..4000 {
            let mut token: Vec<char> = tokens[random.below(tokens.len())].chars().collect();
            for _ in 0..=random.below(3) {
                let place = random.below(token.len() + 1);
                let removed = random.below(2).min(token.len() - place);
                let added =
                    (random.below(4) > 0).then(|| characters[random.below(characters.len())]);
                token.splice(place..place + removed, added);
            }
            let token: String = token.into_iter().collect();
            let expected = in_turtle(&token);
            for profile in PROFILES {
                let got = in_a_shape(&token, profile);
                if expected.is_none() && differs_on_purpose(&token, got.as_ref()) {
                    continue;
                }
                assert_eq!(got, expected, "{token:?} ({profile:?})");
            }
            *(if expected.is_some() {
                &mut read
            } else {
                &mut refused
            }) += 1;
        }
    }
    assert!(
        read > 5000 && refused > 5000,
        "{read} read, {refused} refused"
    );
}

/// The Turtle parser refuses IRIs that only RFC 3987 excludes, and the extended syntax takes
/// `a` for `rdf:type` here too.
fn differs_on_purpose(token: &str, got: Option<&Term>) -> bool {
    token.trim() == "a"
        || token.contains('<')
        || matches!(got, Some(Term::NamedNode(n)) if NamedNode::new(n.as_str()).is_err())
}

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
        (self.0 >> 33) as usize % end
    }
}

/// The random tokens rarely change one character of these parts and nothing else.
#[test]
fn each_character_of_a_direction_and_of_an_escape_counts() {
    let cases = [
        ("'a'@en--ltr", 8, "xLTR-"),
        ("'a'@en--rtl", 8, "xLTR-"),
        ("ex:%0aZ", 4, "/:@G`g"),
        ("ex:%Af", 4, "/:@G`g"),
        (r"'\u0aAf'", 3, "/:@G`g"),
        (r"<\U0000Fa09>", 3, "/:@G`g"),
    ];
    for (token, start, wrong) in cases {
        let end = token.trim_end_matches(['\'', '>', 'Z']).len();
        for profile in PROFILES {
            assert!(in_a_shape(token, profile).is_some(), "{token}");
            for place in start..end {
                for c in wrong.chars() {
                    let mut token = token.to_owned();
                    token.replace_range(place..=place, c.encode_utf8(&mut [0; 4]));
                    assert_eq!(in_a_shape(&token, profile), None, "{token}");
                }
            }
        }
    }
}

/// Also when a word of the syntax begins with the same letter, or is the prefix.
#[test]
fn a_prefix_can_be_any_word() {
    let mut labels: Vec<String> = ('A'..='Z').chain('a'..='z').map(String::from).collect();
    labels.extend(labels.clone().iter().map(|letter| format!("{letter}x-1.b")));
    labels.extend(keywords(include_str!("../grammar/shaclc12ext.shuttle")));
    for label in labels {
        let doc = format!(
            "PREFIX {label}: <http://example.org/{label}#>\nPREFIX é: <http://example.org/é#>\n\
             shape {label}:a {{ in=[{label}: {label}:b.c é:] . {label}: @{label}: . é: @{label}:b . }}"
        );
        for profile in PROFILES {
            let (graph, _) = parse(&doc, BASE, profile).unwrap_or_else(|e| panic!("{e}\n{doc}"));
            let is_stated = |predicate: &str, local: &str| {
                let object = NamedNode::new_unchecked(format!("http://example.org/{local}"));
                graph.iter().any(|t| {
                    t.predicate.as_str().ends_with(predicate) && t.object == object.clone().into()
                })
            };
            for (predicate, local) in [
                ("#first", format!("{label}#")),
                ("#first", format!("{label}#b.c")),
                ("#first", "é#".to_owned()),
                ("#path", format!("{label}#")),
                ("#path", "é#".to_owned()),
                ("#node", format!("{label}#")),
                ("#node", format!("{label}#b")),
            ] {
                assert!(is_stated(predicate, &local), "{predicate} {local}\n{doc}");
            }
        }
    }
}

/// An escape in an IRI is read wherever an IRI can be.
#[test]
fn escapes_are_read_in_every_place_of_an_iri() {
    let e = r"\u00e9\U0001F600";
    let doc = format!(
        "BASE <http://example.org/{e}> IMPORTS <#{e}> PREFIX p: <http://example.org/{e}/>\n\
         shape <a{e}> -> <b{e}> {{ <c{e}> @<d{e}> <e{e}> in=[<f{e}> 1^^<g{e}>] . p:h @p:i . }}"
    )
    .replace("1^^", "'1'^^");
    for profile in PROFILES {
        let escaped = parse(&doc, BASE, profile).unwrap_or_else(|e| panic!("{e}\n{doc}"));
        let plain = parse(&doc.replace(e, "é😀"), BASE, profile).expect("without escapes");
        assert_eq!(escaped, plain);
    }
}

/// The writer shortens an IRI exactly when Turtle has a name for it, and the name is right.
#[test]
fn an_iri_is_shortened_when_a_name_can_hold_its_characters() {
    let prefixes = [("ex".to_owned(), "http://example.org/ns#".to_owned())];
    for c in EDGES.chars() {
        for local in [
            format!("{c}"),
            format!("a{c}b"),
            format!("a{c}"),
            format!("{c}b"),
        ] {
            let iri = format!("http://example.org/ns#{local}");
            if in_turtle(&format!("<{iri}>")).is_none() {
                continue;
            }
            let escaped = format!("ex:{}", local.replace(c, &format!("\\{c}")));
            let name = [format!("ex:{local}"), escaped]
                .into_iter()
                .find(|name| in_turtle(name) == Some(NamedNode::new_unchecked(&iri).into()));
            let shape = NamedNode::new_unchecked("http://example.org/s");
            let graph = [
                Triple::new(
                    NamedNode::new_unchecked(BASE),
                    oxrdf::vocab::rdf::TYPE,
                    NamedNode::new_unchecked("http://www.w3.org/2002/07/owl#Ontology"),
                ),
                Triple::new(
                    shape.clone(),
                    oxrdf::vocab::rdf::TYPE,
                    NamedNode::new_unchecked("http://www.w3.org/ns/shacl#NodeShape"),
                ),
                Triple::new(
                    shape,
                    NamedNode::new_unchecked(HAS_VALUE),
                    NamedNode::new_unchecked(&iri),
                ),
            ];
            for profile in PROFILES {
                let doc = write(&graph, None, &prefixes, profile).expect("printable");
                let expected = name.clone().unwrap_or_else(|| format!("<{iri}>"));
                assert!(
                    doc.contains(&format!("hasValue={expected} ")),
                    "{expected}\n{doc}"
                );
                let (back, _) = parse(&doc, BASE, profile).expect("a written document");
                assert!(graph.iter().all(|t| back.contains(t)), "{doc}");
            }
        }
    }
}
