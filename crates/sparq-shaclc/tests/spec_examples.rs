//! Runs `site/specs/shacl-compact-extended.typ`: every example, and the printed
//! grammar. The comment at the head of that file lists the block tags.

mod common;

use common::{descriptions, dump, fixture_names, is_isomorphic, read_fixture};
use oxrdf::{Literal, NamedNode, Term, Triple};
use sparq_shaclc::{parse, write, Profile, DEFAULT_BASE, MAX_NESTING};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};

const SPEC: &str = include_str!("../../../site/specs/shacl-compact-extended.typ");
const GRAMMAR: &str = include_str!("../grammar/shaclc12ext.shuttle");
const PROFILES: [Profile; 2] = [Profile::Strict, Profile::Extended];

/// The fenced blocks of the specification: (tag, text), in order.
fn blocks() -> Vec<(&'static str, &'static str)> {
    SPEC.split("\n```")
        .skip(1)
        .step_by(2)
        .map(|block| block.split_once('\n').expect("tagged block"))
        .collect()
}

fn turtle(text: &str) -> Vec<Triple> {
    oxttl::TurtleParser::new()
        .for_slice(text.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap_or_else(|e| panic!("{e}\n{text}"))
}

/// Every compact example: its text with the prologue, and the profiles that accept it.
fn examples() -> Vec<(String, &'static [Profile])> {
    let blocks = blocks();
    let prologue = blocks
        .iter()
        .find(|(tag, _)| *tag == "shaclc")
        .expect("prologue")
        .1;
    blocks
        .iter()
        .filter_map(|(tag, text)| {
            let accepted_by: &[Profile] = match *tag {
                "shaclc" => &PROFILES,
                "shaclc-extended" => &PROFILES[1..],
                "shaclc-invalid" => &[],
                _ => return None,
            };
            let prologue = if text.starts_with("BASE") {
                ""
            } else {
                prologue
            };
            Some((format!("{prologue}\n{text}"), accepted_by))
        })
        .collect()
}

#[test]
fn every_example_states_the_triples_shown_beside_it() {
    let blocks = blocks();
    let turtle_prologue = blocks
        .iter()
        .find(|(tag, _)| *tag == "turtle")
        .expect("prologue")
        .1;
    let prefixes = turtle_prologue.split("<> a").next().expect("prefixes");
    let mut results = blocks.iter().enumerate().filter_map(|(i, (tag, text))| {
        let source = blocks[i.checked_sub(1)?].0;
        (*tag == "turtle" && matches!(source, "shaclc" | "shaclc-extended")).then(|| {
            // a complete document names its own ontology
            if text.starts_with("@base") {
                turtle(text)
            } else if text.contains("owl:Ontology") {
                turtle(&format!("{prefixes}{text}"))
            } else {
                turtle(&format!("{turtle_prologue}\n{text}"))
            }
        })
    });
    let examples = examples();
    assert!(examples.len() >= 14, "found {} examples", examples.len());
    for (doc, accepted_by) in &examples {
        let expected = (!accepted_by.is_empty()).then(|| results.next().expect("a result"));
        for profile in PROFILES {
            let got = parse(doc, DEFAULT_BASE, profile);
            if !accepted_by.contains(&profile) {
                assert!(got.is_err(), "{profile:?} accepted\n{doc}");
                continue;
            }
            let (got, outcome) = got.unwrap_or_else(|e| panic!("{profile:?}: {e}\n{doc}"));
            let expected = expected.as_ref().expect("accepted");
            assert!(
                is_isomorphic(&got, expected),
                "{profile:?}\n{doc}\n--- got ---\n{}\n--- expected ---\n{}",
                dump(&got),
                dump(expected)
            );
            let text = write(&got, None, &outcome.prefixes, profile)
                .unwrap_or_else(|e| panic!("{profile:?}: {e}\n{doc}"));
            let (again, _) = parse(&text, DEFAULT_BASE, profile).expect("written document");
            assert!(is_isomorphic(&again, &got), "{profile:?}\n{text}");
        }
    }
    assert!(results.next().is_none(), "a result without an example");
}

/// SCE-DOC-3 is a condition on the decoded value, beyond the printed EBNF.
#[test]
fn escapes_must_denote_scalars_and_respect_the_iri_character_class() {
    for profile in PROFILES {
        for value in [r"'\uD800'", r"'\UFFFFFFFF'", r"<u:\uD800>"] {
            let doc = format!("shape <u:S> {{ hasValue={value} . }}");
            let err = parse(&doc, DEFAULT_BASE, profile).expect_err(value);
            assert_eq!(err.code, Some("INVALID_CODEPOINT"), "{profile:?} {value}");
        }
        for c in ('\0'..=' ').chain("<>\"{}|^`\\".chars()) {
            let base = format!("http://example.org/{c}x");
            assert!(parse(&format!("BASE <{base}>"), DEFAULT_BASE, profile).is_err());
            let err = parse("", &base, profile).expect_err("initial base");
            assert_eq!(err.code, Some("INVALID_CODEPOINT"));
            assert_eq!((err.line, err.column), (0, 0));
            for escape in [
                format!(r"\u{:04X}", c as u32),
                format!(r"\U{:08X}", c as u32),
            ] {
                let doc = format!("shape <u:{escape}> {{}}");
                let err = parse(&doc, DEFAULT_BASE, profile).expect_err(&doc);
                assert_eq!(err.code, Some("INVALID_CODEPOINT"), "{profile:?} {doc}");
            }
        }
        let doc = r"shape <u:\u003D> { hasValue='\u0020\U0000003E' . }";
        let (graph, _) = parse(doc, DEFAULT_BASE, profile).expect("allowed escapes");
        assert!(graph.contains(&turtle("<u:=> <http://www.w3.org/ns/shacl#hasValue> ' >' .")[0]));
    }
}

/// SCE-DOC-4, and SCE-WRITE-1 for the writer.
#[test]
fn language_tags_must_be_well_formed() {
    // the last `@` of the document starts the ill-formed tag
    let refused = |doc: &str, tag: &str| {
        let at = doc.rfind('@').expect("a tag");
        let line_start = doc[..at].rfind('\n').map_or(0, |n| n + 1);
        let position = (doc[..at].matches('\n').count() + 1, at - line_start + 1);
        for profile in PROFILES {
            let err = parse(doc, DEFAULT_BASE, profile).expect_err(doc);
            assert_eq!(err.code, Some("INVALID_LANGUAGE_TAG"), "{err}\n{doc}");
            assert_eq!((err.line, err.column), position, "{profile:?} {err}\n{doc}");
            assert!(err.message.contains(&format!("'{tag}'")), "{err}\n{doc}");
        }
    };
    for tag in ["e", "en-b", "abcdefghi", "en-abcdefghi", "x", "en-a-b"] {
        refused(&format!("shape <u:S> {{\n  hasValue='x'@{tag} .\n}}"), tag);
        refused(&format!("shape <u:S> {{\n  hasValue='x'@{tag}--rtl .\n}}"), tag);
    }
    // well-formed tags, and what only looks like a tag or a string
    for before in [
        "'@e' # '@e",
        "\"\"\"a\"@e'''\"\"\" # x",
        r"'\'@e\\' # x",
        "<u:'x'@e#> # x",
        r"p:a\'\#\'\@e",
        "'x'@en #'\r'x'@en-GB-oed 'x'@i-klingon 'x'@x-y",
        "'x' # @e",
    ] {
        refused(
            &format!("PREFIX p: <u:>\nshape <u:S> {{ in=[ {before}\n'é' @e ] . }}"),
            "e",
        );
    }
    refused("PREFIX e: <u:> shape <u:S> { <u:p> hasValue='x' @e:T hasValue='x'@e . }", "e");
    refused("shape <u:S> { <u:p> hasValue='x' @<u:T> hasValue='x'@e . }", "e");
    refused("shape <u:S> { #\rhasValue='x'@e . }", "e");
    refused("shape <u:S> { <u:p> hasValue=<<( <u:a> <u:b> 'x'@e )>> . }", "e");

    let doc = "shape <u:S> { hasValue='x'@en . }";
    let (graph, _) = parse(doc, DEFAULT_BASE, Profile::Strict).expect("a well-formed tag");
    for tag in ["en", "e"] {
        let mut graph = graph.clone();
        for t in &mut graph {
            if matches!(t.object, Term::Literal(_)) {
                t.object = Literal::new_language_tagged_literal_unchecked("x", tag).into();
            }
        }
        for profile in PROFILES {
            match write(&graph, None, &[], profile) {
                Ok(_) => assert_eq!(tag, "en"),
                Err(e) => {
                    assert_eq!((tag, e.residual.len()), ("e", 1), "{e}");
                    assert!(e.message.contains("language tag"), "{e}");
                }
            }
        }
    }
}

/// SCE-MAP-1.
#[test]
fn resolution_removes_dot_segments_from_the_path_only() {
    let base = "http://example.org/dir/file";
    for (reference, resolved) in [
        ("http://example.org/a/../b", "http://example.org/b"),
        (r"../a/\u002E/b", "http://example.org/a/b"),
        ("http://example.org/a/.?q=x", "http://example.org/a/?q=x"),
        ("http://example.org/a/..#b", "http://example.org/#b"),
        ("u:p?q=/../x#/./b", "u:p?q=/../x#/./b"),
        ("u:.", "u:"),
        ("u:..", "u:"),
    ] {
        let doc = format!("BASE <{reference}>");
        for profile in PROFILES {
            let (_, result) = parse(&doc, base, profile).expect(&doc);
            assert_eq!(result.base, resolved, "{profile:?} {doc}");
        }
    }
}

/// SCE-PARSE-4 and SCE-MAP-4. IMPORTS states a triple even when its object
/// cannot be retrieved. It contributes no triples from the named document.
#[test]
fn imports_only_states_the_resolved_reference() {
    let source =
        "BASE <http://example.org/a/doc#shapes> IMPORTS <../b> IMPORTS <urn:example:missing>";
    let expected = turtle(
        "@prefix owl: <http://www.w3.org/2002/07/owl#> .
         <http://example.org/a/doc> a owl:Ontology ;
             owl:imports <http://example.org/b>, <urn:example:missing> .",
    );
    for profile in PROFILES {
        let (graph, _) = parse(source, DEFAULT_BASE, profile).expect(source);
        assert!(
            is_isomorphic(&graph, &expected),
            "{profile:?}\n{}",
            dump(&graph)
        );
    }
}

/// SCE-PARSE-1, SCE-PARSE-3 and SCE-WRITE-4. The body adds one open bracket
/// to the document, but the IRI subject adds nothing to the triple's depth.
#[test]
fn nesting_of_documents_and_depth_of_triples_have_distinct_bounds() {
    assert_eq!(MAX_NESTING, 64);
    let term = |n| format!("{}1{}", "<<( <u:s> <u:p> ".repeat(n), " )>>".repeat(n));
    let shape = |n| format!("shape <u:S> {{ hasValue={} . }}", term(n));
    for profile in PROFILES {
        let (graph, _) = parse(&shape(63), DEFAULT_BASE, profile).expect("64 open brackets");
        let printed = write(&graph, None, &[], profile).expect("depth 63");
        let (again, _) = parse(&printed, DEFAULT_BASE, profile).expect("written document");
        assert!(is_isomorphic(&graph, &again));

        // A parser may accept deeper input. The writer need not accept its graph.
        let (graph, _) = parse(&shape(64), DEFAULT_BASE, profile).expect("65 open brackets");
        let err = write(&graph, None, &[], profile).expect_err("depth 64");
        let value = graph
            .iter()
            .find(|t| t.object.is_triple())
            .expect("triple term");
        assert_eq!(err.residual, std::slice::from_ref(value));
        check_remainder(&graph, &err.residual, profile);
        let err = parse(&shape(1024), DEFAULT_BASE, profile).expect_err("excessive nesting");
        assert_eq!(err.code, Some("MAXDEPTH"));
    }

    // One blank node and one list, however many cells, leave room for 61 triple terms.
    let doc = format!(
        "<u:s> <u:p> [ <u:q> ( {}{} ) ] .",
        "2 ".repeat(70),
        term(61)
    );
    let (graph, _) = parse(&doc, DEFAULT_BASE, Profile::Extended).expect("nested list");
    let text = write(&graph, None, &[], Profile::Extended).expect("depth 63");
    let (again, _) = parse(&text, DEFAULT_BASE, Profile::Extended).expect("written list");
    assert_eq!(again.len(), graph.len());
    assert_eq!(descriptions(&again), descriptions(&graph));
}

/// SCE-WRITE-3. Exercise the remaining graph with a fresh call to the writer.
fn check_remainder(graph: &[Triple], residual: &[Triple], profile: Profile) {
    assert!(!residual.is_empty() && residual.iter().all(|t| graph.contains(t)));
    let mut rest = graph.to_vec();
    rest.retain(|t| !residual.contains(t));
    let doc = write(&rest, None, &[], profile).expect("writable remainder");
    let (again, _) = parse(&doc, "urn:other:base", profile).expect("written remainder");
    assert!(is_isomorphic(&rest, &again), "{profile:?}\n{doc}");
}

#[test]
fn the_document_iri_must_be_fragment_free_and_survive_resolution() {
    let shape = "<u:S> a <http://www.w3.org/ns/shacl#NodeShape> .";
    let ontology = "a <http://www.w3.org/2002/07/owl#Ontology> .";
    for profile in PROFILES {
        for graph in [
            Vec::new(),
            turtle(shape),
            turtle(&format!("<u:doc#shapes> {ontology} {shape}")),
        ] {
            let err = write(&graph, None, &[], profile).expect_err("no document IRI");
            assert!(err.missing_ontology);
            assert_eq!(err.residual, graph);
        }

        // A fragment-free ontology is present but its IRI would change. Removing
        // that triple leaves no document IRI, so the remainder cannot be written.
        let graph = turtle(&format!("<http://example.org/a/../b> {ontology} {shape}"));
        let err = write(&graph, None, &[], profile).expect_err("dot segment in document IRI");
        assert!(!err.missing_ontology);
        assert_eq!(err.residual, graph[..1]);
    }
}

/// SCE-WRITE-3. The implementation counts a triple it cannot safely copy.
#[test]
fn the_residual_counts_triples_too_deep_to_copy() {
    let p = NamedNode::new_unchecked("u:p");
    let mut object = Term::from(p.clone());
    for _ in 0..1000 {
        object = Triple::new(p.clone(), p.clone(), object).into();
    }
    let mut graph = turtle("<u:doc> a <http://www.w3.org/2002/07/owl#Ontology> .");
    graph.push(Triple::new(p.clone(), p, object));
    for profile in PROFILES {
        let err = write(&graph, None, &[], profile).expect_err("deep triple term");
        assert!(err.residual.is_empty());
        assert!(
            err.message.contains(": 1 triple(s) cannot be written"),
            "{err}"
        );
        assert!(write(&graph[..1], None, &[], profile).is_ok());
    }
}

/// SCE-MAP-2 can produce a dot segment without resolving it as an IRIREF.
#[test]
fn a_prefixed_name_can_introduce_a_dot_segment() {
    let source = r"PREFIX p: <http://example.org/a/> shape <u:S> { hasValue=p:\.\.\/b . }";
    let expected =
        turtle("<u:S> <http://www.w3.org/ns/shacl#hasValue> <http://example.org/a/../b> .");
    for profile in PROFILES {
        let (graph, outcome) = parse(source, DEFAULT_BASE, profile).expect(source);
        assert!(graph.contains(&expected[0]));
        let err = write(&graph, None, &outcome.prefixes, profile).expect_err("dot segment");
        assert_eq!(err.residual, expected);
        check_remainder(&graph, &err.residual, profile);
    }
}

#[test]
fn the_writer_refuses_what_the_specification_says_it_refuses() {
    let blocks = blocks();
    let prologue = blocks
        .iter()
        .find(|(tag, _)| *tag == "turtle")
        .expect("prologue")
        .1;
    let ontology = turtle(prologue);
    let mut seen = BTreeSet::new();
    for (i, (tag, text)) in blocks.iter().enumerate() {
        let refused_by: &[Profile] = match *tag {
            "turtle-refused" => &PROFILES,
            "turtle-extended" => &PROFILES[..1],
            _ => continue,
        };
        seen.insert(tag);
        let graph = turtle(&format!("{prologue}\n{text}"));
        for profile in PROFILES {
            match write(&graph, None, &[], profile) {
                Ok(doc) => {
                    assert!(!refused_by.contains(&profile), "{profile:?} wrote\n{text}");
                    let (again, _) = parse(&doc, DEFAULT_BASE, profile).expect("written document");
                    assert!(is_isomorphic(&again, &graph), "{profile:?}\n{doc}");
                }
                Err(e) => {
                    assert!(refused_by.contains(&profile), "{profile:?}: {e}\n{text}");
                    check_remainder(&graph, &e.residual, profile);
                    if *tag == "turtle-refused" {
                        let (next, residual) = blocks.get(i + 1).expect("missing residual");
                        assert_eq!(*next, "residual", "{text}");
                        let expected: Vec<Triple> = turtle(&format!("{prologue}\n{residual}"))
                            .into_iter()
                            .filter(|t| !ontology.contains(t))
                            .collect();
                        assert_eq!(e.residual, expected, "{profile:?}\n{text}");
                    }
                }
            }
        }
    }
    assert_eq!(seen.len(), 2);
}

/// The printed grammar gives the verdict of the parsers on every document at hand.
#[test]
fn the_printed_grammar_accepts_what_the_parsers_accept() {
    let printed: String = blocks()
        .iter()
        .filter(|(tag, _)| *tag == "ebnf")
        .flat_map(|(_, text)| [*text, "\n"])
        .collect();
    let strict: String = printed
        .lines()
        .filter(|line| !line.contains("/* extended */"))
        .flat_map(|line| [line, "\n"])
        .collect();
    let grammars = [Ebnf::parse(&strict), Ebnf::parse(&printed)];

    let mut docs: Vec<String> = examples().into_iter().map(|(doc, _)| doc).collect();
    for sub in ["valid", "rdf12", "extended", "negative"] {
        docs.extend(
            fixture_names(sub)
                .iter()
                .map(|name| read_fixture(sub, name, "shaclc")),
        );
    }
    // what the fixtures leave out: every keyword at both levels, and the edges of
    // the character classes
    let keywords = keywords(GRAMMAR);
    for k in &keywords {
        docs.push(format!("shape <x> {{ {k}=1 . }}"));
        docs.push(format!("shape <x> {{ <p> {k}=1 . }}"));
        docs.push(format!("shape <x> {{ <p> {k} . }}"));
    }
    for c in "\0\u{1} !\"#$%&'()*+,-./09:;<=>?@AZ[\\]^_`az{|}~\u{7f}\u{a0}\u{b7}\u{bf}\u{c0}\u{d6}\u{d7}\u{d8}\u{f6}\u{f7}\u{f8}\u{2ff}\u{300}\u{36f}\u{370}\u{37d}\u{37e}\u{37f}\u{1fff}\u{2000}\u{200b}\u{200c}\u{200d}\u{200e}\u{203e}\u{203f}\u{2040}\u{2041}\u{206f}\u{2070}\u{218f}\u{2190}\u{2bff}\u{2c00}\u{2fef}\u{2ff0}\u{3000}\u{3001}\u{d7ff}\u{e000}\u{f8ff}\u{f900}\u{fdcf}\u{fdd0}\u{fdef}\u{fdf0}\u{fffd}\u{fffe}\u{ffff}\u{10000}\u{effff}\u{f0000}".chars() {
        for doc in [
            format!("PREFIX p: <u:> shape p:{c} {{}}"),
            format!("PREFIX p: <u:> shape p:x{c} {{}}"),
            format!("PREFIX p: <u:> shape p:x{c}y {{}}"),
            format!("PREFIX p: <u:> shape p:\\{c} {{}}"),
            format!("PREFIX {c}: <u:>"),
            format!("PREFIX x{c}: <u:>"),
            format!("PREFIX x{c}y: <u:>"),
            format!("BASE <u:{c}>"),
            format!("shape <x> {{ <p> in=['{c}' \"{c}\"] . }}"),
            format!("shape <x> {{ <p> in='''{c}a''' . }}"),
            format!("shape <x> {{ <p> in=\"\"\"{c}a\"\"\" . }}"),
            format!("shape <x> {{ <p> in='\\{c}' . }}"),
            format!("shape <x> {{ <p> in='a'@en-{c}a . }}"),
            format!("shape <x>{c}{{}}"),
            format!("shape <x> {{ <p>{c} <C> . }}"),
            format!("shape <x> {{ <p> {c}<C> . }}"),
            format!("shape <x> {{ <p> <C>{c}<D> . }}"),
            format!("shape <x> {{ <p> in=1{c}2 . }}"),
            format!("shape <x> {{ <p> in={c}1.e{c}2 . }}"),
            format!("# {c} shape"),
        ] {
            docs.push(doc);
        }
    }
    docs.extend(
        [
            "",
            "BASE",
            "PREFIX : <u:> shape : {}",
            "shapeClass <x> -> <C> {}",
            "shape <x> -> {}",
            "shape <x> { . }",
            "shape <x> { closed=true }",
            "shape <x> { closed=true closed=true . }",
            "shape <x> { closed=true <p> . }",
            "shape <x> { <p> closed=true . <p> . }",
            "shape <x> { <p> [1..] . }",
            "shape <x> { <p> [..1] . }",
            "shape <x> { <p> [*..1] . }",
            "shape <x> { <p> [-1..+2] [0..1] . }",
            "shape <x> { <p> !!<C> . }",
            "shape <x> { !!in=1 . }",
            "shape <x> { <p>|<q>/^<r>?|(<s>)+ <C>|!@<S>|{ in=1 . }|in=[] . }",
            "shape <x> { ^^<p> . }",
            "shape <x> { <p>?? . }",
            "shape <x> { () . }",
            "shape <x> { <p> <C>| . }",
            "shape <x> { in=[[]] . }",
            "shape <x> { in=() . }",
            "shape <x> { in=@<S> . }",
            "shape <x> { in=<<( <a> <b> <<( <c> <d> 1 )>> )>> . }",
            "shape <x> { in=<<( 1 <b> 1 )>> . }",
            "shape <x> { in=<<( <a> <b> )>> . }",
            "shape <x> { in=<< <a> <b> <c> >> . }",
            "shape <x> { in='a'@ar--rtl . }",
            "shape <x> { in='a'@ar--RTL . }",
            "shape <x> { in='a'@ar-- . }",
            "shape <x> { in='a'^^<d> . }",
            "shape <x> { in=1^^<d> . }",
            "shape <x> { in='a'@en^^<d> . }",
            "shape <x> ; <p> 1 {}",
            "shape <x> -> <C> ; <p> 1, 2 ; <q> [ <r> () ] {}",
            "shape <x> ; {}",
            "shape <x> ; <p> 1 ; {}",
            "shapeClass <x> ; <p> (1 (2) [ <q> 3 ]) {}",
            "shape <x> ; <p> [] {}",
            "shape <x> { <p> % <q> 1 % . }",
            "shape <x> { <p> % <q> 1 ; <r> 2, 3 % . }",
            "shape <x> { <p> %% . }",
            "shape <x> { <p> % <q> 1 % <C> . }",
            "shape <x> { in=1 % <q> 1 % . }",
            "<a> <b> <c> .",
            "<a> <b> <c>, <d> ; <e> 1 .",
            "<a> <b> <c>",
            "<a> <b> <c> ; .",
            "[ <b> <c> ] <d> <e> .",
            "<a> <b> <c> . shape <x> {}",
            "<a> a <c> .",
            "a a a .",
            "shape a {}",
            "shape <x> { a a . }",
            "shape <x> { <p> @a . }",
            "shape <x> { in='x'^^a . }",
            "PREFIX a <u:>",
            "Shape <x> {}",
            "shape <x> { <p> TRUE . }",
            "shape <x> { in=True . }",
            "shape <x> { in=true . }",
            r"shape <x> { in='\u00e9\U0001F600' . }",
            r"shape <x> { in='\u00e' . }",
            r"shape <x> { in='\U0001F60' . }",
            r"shape <x> { in='\u00eg' . }",
            r"shape <u:\u00e9\U0001F600> {}",
            r"shape <u:\u00e> {}",
            r"shape <u:\t> {}",
            "PREFIX p: <u:> shape p:a%4fb {}",
            "PREFIX p: <u:> shape p:a%4 {}",
            "PREFIX p: <u:> shape p:a%4gb {}",
            "PREFIX p: <u:> shape <x> { <p> @p: . }",
            "PREFIX p: <u:> shape <x> { <p> @p:a . }",
            "PREFIX p: <u:> shape <x> { <p> @ p:a . }",
            "shape <x> { ^ ^<p> . }",
            "shape <x> { ^(^<p>) . }",
            "shape\u{c}<x> {}",
            "shape\t<x>\r\n{}",
        ]
        .map(String::from),
    );

    let mut verdicts = [[0; 2]; 2];
    for doc in &docs {
        for (i, profile) in PROFILES.into_iter().enumerate() {
            let parsed = parse(doc, DEFAULT_BASE, profile);
            // these codes stand for SCE-DOC-2 to SCE-DOC-4, not for the grammar
            let grammatical = match &parsed {
                Ok(_) => true,
                Err(e) => matches!(
                    e.code,
                    Some("UNDECLARED_PREFIX" | "INVALID_CODEPOINT" | "INVALID_LANGUAGE_TAG")
                ),
            };
            // after such an error the parser has not read the rest
            if grammatical && parsed.is_err() {
                continue;
            }
            verdicts[i][usize::from(grammatical)] += 1;
            assert_eq!(
                grammars[i].accepts(doc, "shaclcDoc"),
                grammatical,
                "{profile:?}: grammar against parser\n{doc:?}\n{parsed:?}"
            );
        }
    }
    assert!(verdicts.iter().flatten().all(|&n| n > 200), "{verdicts:?}");

    assert_eq!(self::keywords(&printed), keywords);
}

#[test]
fn the_printed_datatype_list_is_the_one_the_parsers_use() {
    let printed = blocks()
        .iter()
        .find(|(tag, _)| *tag == "datatypes")
        .expect("list")
        .1;
    let names = |text: &str| -> BTreeSet<String> {
        text.split_whitespace()
            .filter(|w| w.starts_with("xsd:") || w.starts_with("rdf:"))
            .map(|w| w.trim_end_matches(';').to_string())
            .collect()
    };
    let used = GRAMMAR
        .split("@oracle xsdDatatype(iri) =")
        .nth(1)
        .and_then(|rest| rest.split_once(';'))
        .expect("registry")
        .0;
    assert_eq!(names(printed), names(used));
    for name in names(printed) {
        let doc = format!("shape <u:x> {{ <u:p> {name} . }}");
        let (got, _) = parse(&doc, DEFAULT_BASE, Profile::Strict).expect("parse");
        assert!(
            got.iter()
                .any(|t| t.predicate.as_str().ends_with("#datatype")),
            "{name}"
        );
    }
}

/// The quoted words of a grammar's productions, comments left out.
fn keywords(grammar: &str) -> BTreeSet<String> {
    let code: String = grammar
        .split("/*")
        .map(|part| part.split_once("*/").map_or(part, |(_, code)| code))
        .collect();
    code.lines()
        .flat_map(|line| {
            line.split("//")
                .next()
                .unwrap_or("")
                .split('\'')
                .skip(1)
                .step_by(2)
        })
        .filter(|w| w.len() > 1 || *w == "a")
        .filter(|w| w.chars().all(|c| c.is_ascii_alphabetic()))
        .map(String::from)
        .collect()
}

// ---- a recogniser for the EBNF notation of XML 1.0, section 6 ----------------

enum Expr {
    Choice(Vec<Expr>),
    Sequence(Vec<Expr>),
    Repeat(Box<Expr>, char),
    Name(String),
    Text(String),
    Class(bool, Vec<(char, char)>),
}

struct Ebnf {
    rules: HashMap<String, Expr>,
    /// The quoted strings and terminals that productions use.
    tokens: Vec<Expr>,
}

type Memo<'g> = RefCell<HashMap<(&'g str, usize), BTreeSet<usize>>>;

fn is_terminal(name: &str) -> bool {
    !name.contains(|c: char| c.is_ascii_lowercase())
}

impl Ebnf {
    fn parse(text: &str) -> Self {
        let mut rules = HashMap::new();
        let parts: Vec<&str> = text.split("::=").collect();
        for pair in parts.windows(2) {
            let name = pair[0].split_whitespace().last().expect("name");
            let mut body = pair[1];
            if !std::ptr::eq(pair[1], parts[parts.len() - 1]) {
                body = body
                    .trim_end()
                    .rsplit_once(char::is_whitespace)
                    .expect("next name")
                    .0;
            }
            let mut chars: Vec<char> = body.replace("/* extended */", "").chars().collect();
            chars.reverse();
            let rule = Self::choice(&mut chars);
            assert!(chars.is_empty(), "{name}: unread {chars:?}");
            assert!(
                rules.insert(name.to_string(), rule).is_none(),
                "{name} twice"
            );
        }
        let mut tokens = vec![Expr::Name("WS".into()), Expr::Name("COMMENT".into())];
        for (name, rule) in &rules {
            Self::check(rule, &rules);
            if !is_terminal(name) {
                Self::collect_tokens(rule, &mut tokens);
            }
        }
        Self { rules, tokens }
    }

    fn check(e: &Expr, rules: &HashMap<String, Expr>) {
        match e {
            Expr::Choice(es) | Expr::Sequence(es) => es.iter().for_each(|e| Self::check(e, rules)),
            Expr::Repeat(e, _) => Self::check(e, rules),
            Expr::Name(n) => assert!(rules.contains_key(n), "{n} is not defined"),
            Expr::Text(_) | Expr::Class(..) => {}
        }
    }

    fn collect_tokens(e: &Expr, out: &mut Vec<Expr>) {
        match e {
            Expr::Choice(es) | Expr::Sequence(es) => {
                es.iter().for_each(|e| Self::collect_tokens(e, out));
            }
            Expr::Repeat(e, _) => Self::collect_tokens(e, out),
            Expr::Name(n) if is_terminal(n) => out.push(Expr::Name(n.clone())),
            Expr::Text(t) => out.push(Expr::Text(t.clone())),
            Expr::Name(_) | Expr::Class(..) => {}
        }
    }

    /// The parsers below read from the end of a reversed character list.
    fn choice(s: &mut Vec<char>) -> Expr {
        let mut options = vec![Self::sequence(s)];
        while s.last() == Some(&'|') {
            s.pop();
            options.push(Self::sequence(s));
        }
        Expr::Choice(options)
    }

    fn sequence(s: &mut Vec<char>) -> Expr {
        let mut items = Vec::new();
        loop {
            while s.last().is_some_and(|c| c.is_whitespace()) {
                s.pop();
            }
            let mut item = match s.last() {
                None | Some('|' | ')') => return Expr::Sequence(items),
                Some('(') => {
                    s.pop();
                    let e = Self::choice(s);
                    assert_eq!(s.pop(), Some(')'));
                    e
                }
                Some(&quote @ ('\'' | '"')) => {
                    s.pop();
                    let end = s.iter().rposition(|&c| c == quote).expect("closing quote");
                    let text = s.split_off(end).into_iter().skip(1).rev().collect();
                    Expr::Text(text)
                }
                Some('[') => {
                    s.pop();
                    Self::class(s)
                }
                Some(_) => {
                    let name_char = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
                    let end = s.iter().rposition(|c| !name_char(c)).map_or(0, |i| i + 1);
                    let name: String = s.split_off(end).into_iter().rev().collect();
                    assert!(!name.is_empty(), "unexpected {:?}", s.last());
                    Expr::Name(name)
                }
            };
            while let Some(&c @ ('?' | '*' | '+')) = s.last() {
                s.pop();
                item = Expr::Repeat(Box::new(item), c);
            }
            items.push(item);
        }
    }

    fn class(s: &mut Vec<char>) -> Expr {
        let negated = s.last() == Some(&'^');
        if negated {
            s.pop();
        }
        fn one(s: &mut Vec<char>) -> char {
            let c = s.pop().expect("class member");
            if c != '#' || s.last() != Some(&'x') {
                return c;
            }
            s.pop();
            let mut code = 0;
            while let Some(d) = s.last().and_then(|c| c.to_digit(16)) {
                code = code * 16 + d;
                s.pop();
            }
            char::from_u32(code).expect("code point")
        }
        let mut ranges = Vec::new();
        while s.last() != Some(&']') {
            let from = one(s);
            let is_range = s.last() == Some(&'-') && s.get(s.len().wrapping_sub(2)) != Some(&']');
            ranges.push(if is_range {
                s.pop();
                (from, one(s))
            } else {
                (from, from)
            });
        }
        s.pop();
        Expr::Class(negated, ranges)
    }

    /// The positions at which a match of `e` that begins at `at` can end. `step`
    /// matches a leaf of the grammar's current level: characters or tokens.
    fn ends<'g>(
        &'g self,
        e: &'g Expr,
        at: usize,
        memo: &Memo<'g>,
        step: &dyn Fn(&Expr, usize) -> Option<Option<usize>>,
    ) -> BTreeSet<usize> {
        if let Some(end) = step(e, at) {
            return end.into_iter().collect();
        }
        match e {
            Expr::Choice(es) => es
                .iter()
                .flat_map(|e| self.ends(e, at, memo, step))
                .collect(),
            Expr::Sequence(es) => es.iter().fold(BTreeSet::from([at]), |starts, e| {
                starts
                    .into_iter()
                    .flat_map(|at| self.ends(e, at, memo, step))
                    .collect()
            }),
            Expr::Repeat(e, kind) => {
                let mut all = BTreeSet::new();
                if *kind != '+' {
                    all.insert(at);
                }
                let mut starts = BTreeSet::from([at]);
                while !starts.is_empty() {
                    let next: BTreeSet<usize> = starts
                        .iter()
                        .flat_map(|&at| self.ends(e, at, memo, step))
                        .collect();
                    starts = next.difference(&all).copied().collect();
                    all.extend(next);
                    if *kind == '?' {
                        break;
                    }
                }
                all
            }
            Expr::Name(name) => {
                if let Some(known) = memo.borrow().get(&(name.as_str(), at)) {
                    return known.clone();
                }
                let ends = self.ends(&self.rules[name], at, memo, step);
                memo.borrow_mut().insert((name, at), ends.clone());
                ends
            }
            Expr::Text(_) | Expr::Class(..) => unreachable!("a leaf"),
        }
    }

    /// The longest token at `at`: which of `self.tokens` match it, and where it ends.
    fn token(&self, chars: &[char], at: usize) -> Option<(BTreeSet<usize>, usize)> {
        let step = |e: &Expr, at: usize| match e {
            Expr::Text(text) => {
                let end = at + text.chars().count();
                let found = chars
                    .get(at..end)
                    .is_some_and(|s| s.iter().copied().eq(text.chars()));
                Some(found.then_some(end))
            }
            Expr::Class(negated, ranges) => Some(chars.get(at).and_then(|c| {
                let listed = ranges.iter().any(|(a, b)| (a..=b).contains(&c));
                (listed != *negated).then_some(at + 1)
            })),
            _ => None,
        };
        let memo = Memo::default();
        let mut best = (BTreeSet::new(), at);
        for (i, token) in self.tokens.iter().enumerate() {
            let Some(end) = self.ends(token, at, &memo, &step).last().copied() else {
                continue;
            };
            if end > best.1 {
                best = (BTreeSet::new(), end);
            }
            if end == best.1 && end > at {
                best.0.insert(i);
            }
        }
        (best.1 > at).then_some(best)
    }

    fn accepts(&self, text: &str, start: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let mut tokens = Vec::new();
        let mut at = 0;
        while at < chars.len() {
            let Some((kinds, end)) = self.token(&chars, at) else {
                return false;
            };
            at = end;
            // the first two are WS and COMMENT
            if !kinds.contains(&0) && !kinds.contains(&1) {
                tokens.push(kinds);
            }
        }
        let same = |a: &Expr, b: &Expr| match (a, b) {
            (Expr::Text(a), Expr::Text(b)) | (Expr::Name(a), Expr::Name(b)) => a == b,
            _ => false,
        };
        let step = |e: &Expr, at: usize| {
            let leaf = matches!(e, Expr::Text(_)) || matches!(e, Expr::Name(n) if is_terminal(n));
            leaf.then(|| {
                let kinds = tokens.get(at)?;
                kinds
                    .iter()
                    .any(|&i| same(&self.tokens[i], e))
                    .then_some(at + 1)
            })
        };
        let start = Expr::Name(start.into());
        self.ends(&start, 0, &Memo::default(), &step)
            .contains(&tokens.len())
    }
}
