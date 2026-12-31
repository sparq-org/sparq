//! Small documents for each format. The comparison with N3.js, on its own test suite and on random
//! documents, is in `packages/n3-compat`.

use super::*;
use terms::{Kind, Terms};

const LINES: u32 = 1 << 0;
const N3: u32 = 1 << 1;
const COMMENTS: u32 = 1 << 3;
const GRAPHS: u32 = 1 << 4;
const QUADS: u32 = 1 << 5;
const EMPTY_PREFIX: u32 = 1 << 6;
const EMPTY_IS_TRUE: u32 = 1 << 7;
const QUANTIFIERS: u32 = 1 << 8;
const SCOPED: u32 = 1 << 9;
const TRIG: u32 = GRAPHS;
const N_QUADS: u32 = LINES | QUADS;

fn start(flags: u32) -> Reader {
    let mut reader = Reader::new();
    reader.start(flags, 100, "http://b/a/c?q", "b_", "", "MESSAGE");
    reader
}

fn feed(reader: &mut Reader, text: &[u8], finished: bool) {
    reader.lexer.room(text.len()).copy_from_slice(text);
    reader.feed(text.len() as u32, finished);
}

fn show(terms: &Terms, id: u32) -> String {
    let text = String::from_utf8_lossy(terms.text(id))
        .replace('\n', "\\n")
        .replace("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "rdf:")
        .replace("http://www.w3.org/2001/XMLSchema#", "xsd:");
    match terms.kind(id) {
        Kind::DefaultGraph => "-".into(),
        Kind::Iri => format!("<{text}>"),
        Kind::Blank => format!("_:{text}"),
        Kind::Literal => text,
        Kind::Variable => format!("?{text}"),
        Kind::Fresh => format!("[{text}]"),
        Kind::FreshVariable => format!("?[{text}]"),
        Kind::Scoped => format!("_:[{}", text.replacen('.', "].", 1)),
        Kind::Start => text,
        Kind::Joined => {
            let (number, rest) = text.split_once('.').unwrap_or_default();
            let start = (0..id)
                .filter(|&id| terms.kind(id) == Kind::Start)
                .map(|id| show(terms, id))
                .find_map(|start| Some(start.strip_prefix(number)?.strip_prefix('.')?.to_owned()));
            format!("<{}{rest}>", start.unwrap_or_default())
        }
        Kind::Triple => {
            let [s, p, o, _] = terms.triple(id).map(|id| show(terms, id));
            format!("<<( {s} {p} {o} )>>")
        }
    }
}

/// The quads and events that the reader has, a line for each.
fn take(reader: &mut Reader) -> Vec<String> {
    let mut lines = Vec::new();
    let grammar = &mut reader.grammar;
    let mut events = grammar.events.chunks_exact(5).peekable();
    let mut quads = grammar.quads.chunks_exact(4);
    for at in 0.. {
        while let Some(event) = events.next_if(|event| event[0] == at) {
            let text = &grammar.event_text[event[3] as usize..event[4] as usize];
            let text = String::from_utf8_lossy(text);
            lines.push(match event[1] {
                kind if kind == Event::Prefix as u32 => {
                    format!("prefix {text}: {}", show(&grammar.terms, event[2]))
                }
                kind if kind == Event::Version as u32 => format!("version {text}"),
                kind if kind == Event::Directive as u32 => format!("directive {}", event[2]),
                kind if kind == Event::Comment as u32 => format!("comment{text}"),
                kind if kind == Event::End as u32 => "end".into(),
                kind if kind == Event::Error as u32 && event[2] != 0 => {
                    format!("error {text} {}", show(&grammar.terms, event[2]))
                }
                kind if kind == Event::Error as u32 => format!("error {text}"),
                kind if kind == Event::Unexpected as u32 => format!("unexpected {text}"),
                // The prefixes at the end are in the other events too.
                _ => continue,
            });
        }
        let Some(quad) = quads.next() else { break };
        let [s, p, o, g] = [0, 1, 2, 3].map(|at| show(&grammar.terms, quad[at]));
        lines.push(match g.as_str() {
            "-" => format!("{s} {p} {o}"),
            _ => format!("{s} {p} {o} {g}"),
        });
    }
    reader.take();
    lines
}

/// Prefixes, base IRIs, lists, nodes and literals.
const TURTLE: &[(u32, &str, &str)] = &[
    (
        0,
        r#"@prefix : <#> . PREFIX x: <../x/>
:a a x:b.c ; <p> "a\n\u00e9"@EN , 'b'^^x:t, 1, -1.5, 1e3, true .
BASE <http://other/> <> <?q> '''long "text"
''' ."#,
        r#"
            prefix : <http://b/a/c?q#>
            prefix x: <http://b/x/>
            <http://b/a/c?q#a> <rdf:type> <http://b/x/b.c>
            <http://b/a/c?q#a> <http://b/a/p> "a\né"@en
            <http://b/a/c?q#a> <http://b/a/p> "b"^^http://b/x/t
            <http://b/a/c?q#a> <http://b/a/p> "1"^^xsd:integer
            <http://b/a/c?q#a> <http://b/a/p> "-1.5"^^xsd:decimal
            <http://b/a/c?q#a> <http://b/a/p> "1e3"^^xsd:double
            <http://b/a/c?q#a> <http://b/a/p> "true"^^xsd:boolean
            <http://other/> <http://other/?q> "long "text"\n"
            end
        "#,
    ),
    (
        0,
        "( 1 [ <p> () ] ) <q> [ <r> <s> ] . [] <t> _:n . [ <u> <v> ] .",
        r#"
            [0] <rdf:first> "1"^^xsd:integer
            [0] <rdf:rest> [1]
            [1] <rdf:first> [2]
            [2] <http://b/a/p> <rdf:nil>
            [1] <rdf:rest> <rdf:nil>
            [3] <http://b/a/r> <http://b/a/s>
            [0] <http://b/a/q> [3]
            [4] <http://b/a/t> _:b_n
            [5] <http://b/a/u> <http://b/a/v>
            end
        "#,
    ),
    (
        0,
        r#"<é> <p> "日本語", "😀"@en, <😀> . <a> <b> ( () ( [] "x"@en "y"^^<t> ) true ) , ( <c> ) ."#,
        r#"
            <http://b/a/é> <http://b/a/p> "日本語"
            <http://b/a/é> <http://b/a/p> "😀"@en
            <http://b/a/é> <http://b/a/p> <http://b/a/😀>
            [0] <rdf:first> <rdf:nil>
            [0] <rdf:rest> [1]
            [2] <rdf:first> [3]
            [2] <rdf:rest> [4]
            [4] <rdf:first> "x"@en
            [4] <rdf:rest> [5]
            [5] <rdf:first> "y"^^http://b/a/t
            [1] <rdf:first> [2]
            [5] <rdf:rest> <rdf:nil>
            [1] <rdf:rest> [6]
            [6] <rdf:first> "true"^^xsd:boolean
            [6] <rdf:rest> <rdf:nil>
            <http://b/a/a> <http://b/a/b> [0]
            [7] <rdf:first> <http://b/a/c>
            [7] <rdf:rest> <rdf:nil>
            <http://b/a/a> <http://b/a/b> [7]
            end
        "#,
    ),
    (
        0,
        r#"@prefix p: <x> . p:a p:b p:c\~d, p:%20 . @prefix p: <y> . p:a.b p: p:1 ."#,
        "
            prefix p: <http://b/a/x>
            <http://b/a/xa> <http://b/a/xb> <http://b/a/xc~d>
            <http://b/a/xa> <http://b/a/xb> <http://b/a/x%20>
            prefix p: <http://b/a/y>
            <http://b/a/ya.b> <http://b/a/y> <http://b/a/y1>
            end
        ",
    ),
    (
        0,
        r#"<a> <b> <c>, <d> ; <e> <f> ; ; . <g> <b> "x"@en-US, "y"^^<t> ."#,
        r#"
            <http://b/a/a> <http://b/a/b> <http://b/a/c>
            <http://b/a/a> <http://b/a/b> <http://b/a/d>
            <http://b/a/a> <http://b/a/e> <http://b/a/f>
            <http://b/a/g> <http://b/a/b> "x"@en-us
            <http://b/a/g> <http://b/a/b> "y"^^http://b/a/t
            end
        "#,
    ),
];

/// N-Quads and TriG.
const GRAPH_FORMATS: &[(u32, &str, &str)] = &[
    (
        N_QUADS,
        r#"<a:b> <a:c> "x" <a:g> .
# note
_:a <a:b> <<( _:c <a:d> "y"@en--ltr )>> .
"#,
        r#"
            <a:b> <a:c> "x" <a:g>
            _:b_a <a:b> <<( _:b_c <a:d> "y"@en--ltr )>>
            end
        "#,
    ),
    (
        TRIG,
        r#"@version "1.2" . GRAPH [] { <a> <b> [] } @base <x/> . { [ <a> <b> ] <c> ( ) } GRAPH <g> {}"#,
        "
            version 1.2
            <http://b/a/a> <http://b/a/b> [1] [0]
            [2] <http://b/a/x/a> <http://b/a/x/b>
            [2] <http://b/a/x/c> <rdf:nil>
            end
        ",
    ),
    (
        LINES | COMMENTS,
        "# one
<a:b> <a:c> <a:d> . # two
#three",
        "
            comment one
            <a:b> <a:c> <a:d>
            comment two
            commentthree
            end
        ",
    ),
    (
        TRIG | COMMENTS,
        "#c
<g> { <a> <b> <c>, <d> } GRAPH _:h { <a> <b> <c> . } [] { <e> <f> <g> } <i> <j> <k> .",
        "
            commentc
            <http://b/a/a> <http://b/a/b> <http://b/a/c> <http://b/a/g>
            <http://b/a/a> <http://b/a/b> <http://b/a/d> <http://b/a/g>
            <http://b/a/a> <http://b/a/b> <http://b/a/c> _:b_h
            <http://b/a/e> <http://b/a/f> <http://b/a/g> [0]
            <http://b/a/i> <http://b/a/j> <http://b/a/k>
            end
        ",
    ),
];

/// Triple terms, reifiers, annotations, directions, versions and other directives.
const RDF_1_2: &[(u32, &str, &str)] = &[
    (
        0,
        r#"VERSION "1.2"
<a> <b> <c> ~ <r> {| <p> <q> ; <s> <t> |} , <d> {| <u> 1 |} ."#,
        r#"
            version 1.2
            <http://b/a/a> <http://b/a/b> <http://b/a/c>
            <http://b/a/r> <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            <http://b/a/r> <http://b/a/p> <http://b/a/q>
            <http://b/a/r> <http://b/a/s> <http://b/a/t>
            <http://b/a/a> <http://b/a/b> <http://b/a/d>
            [0] <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/d> )>>
            [0] <http://b/a/u> "1"^^xsd:integer
            end
        "#,
    ),
    (
        0,
        "<< <a> <b> <c> >> <x> << _:d <e> 'f'@ar--rtl ~ _:r >> .",
        r#"
            [0] <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            _:b_r <rdf:reifies> <<( _:b_d <http://b/a/e> "f"@ar--rtl )>>
            [0] <http://b/a/x> _:b_r
            end
        "#,
    ),
    (0, "[] ~ <r> <p> 1 . ", "error Expected entity but got ~"),
    (
        0,
        r#"<a> <b> <c> ~ ~ <r> ~ _:s {| <p> <q> |} {| <s> <t> |} ; <u> "x"@en ~ {| <v> 1 |} , "y"^^<t> {| <w> <x> |} ."#,
        r#"
            <http://b/a/a> <http://b/a/b> <http://b/a/c>
            [0] <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            <http://b/a/r> <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            _:b_s <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            _:b_s <http://b/a/p> <http://b/a/q>
            [1] <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            [1] <http://b/a/s> <http://b/a/t>
            <http://b/a/a> <http://b/a/u> "x"@en
            [2] <rdf:reifies> <<( <http://b/a/a> <http://b/a/u> "x"@en )>>
            [2] <http://b/a/v> "1"^^xsd:integer
            <http://b/a/a> <http://b/a/u> "y"^^http://b/a/t
            [3] <rdf:reifies> <<( <http://b/a/a> <http://b/a/u> "y"^^http://b/a/t )>>
            [3] <http://b/a/w> <http://b/a/x>
            end
        "#,
    ),
    (
        TRIG,
        "<g> { << <a> <b> <c> ~ >> <d> <e> . } << [] <b> [] >> <c> <d> . << <a> <b> <c> ~ <r> >> .",
        "
            [0] <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>> <http://b/a/g>
            [0] <http://b/a/d> <http://b/a/e> <http://b/a/g>
            [3] <rdf:reifies> <<( [1] <http://b/a/b> [2] )>>
            [3] <http://b/a/c> <http://b/a/d>
            <http://b/a/r> <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            end
        ",
    ),
    (
        N_QUADS,
        r#"<a:b> <a:c> <a:d> _:g .
<a:b> <a:c> "x"^^<a:t> .
"#,
        r#"
            <a:b> <a:c> <a:d> _:b_g
            <a:b> <a:c> "x"^^a:t
            end
        "#,
    ),
    (
        0,
        "MESSAGE <a> <b> <<( <c> <d> <<( <e> <f> 1 )>> )>> .",
        r#"
            directive 0
            <http://b/a/a> <http://b/a/b> <<( <http://b/a/c> <http://b/a/d> <<( <http://b/a/e> <http://b/a/f> "1"^^xsd:integer )>> )>>
            end
        "#,
    ),
];

/// Formulas, paths, quantifiers and the short forms of predicates.
const NOTATION3: &[(u32, &str, &str)] = &[
    (
        N3,
        "{ ?x <p> _:b } => { ?x <q> _:b } . <a> = <b> . { <c> <d> <e> } <= {} .",
        "
            ?x <http://b/a/p> _:[0].b [0]
            ?x <http://b/a/q> _:[1].b [1]
            [0] <http://www.w3.org/2000/10/swap/log#implies> [1]
            <http://b/a/a> <http://www.w3.org/2002/07/owl#sameAs> <http://b/a/b>
            <http://b/a/c> <http://b/a/d> <http://b/a/e> [2]
            [3] <http://www.w3.org/2000/10/swap/log#implies> [2]
            end
        ",
    ),
    (
        N3,
        "<a>!<b>^<c> <d> <e>!<f> . <g> has <h> <i> ; is <j> of <k> ; <- <l> <m> . [ id <n> <o> <p> ] .",
        "
            <http://b/a/a> <http://b/a/b> [0]
            [1] <http://b/a/c> [0]
            <http://b/a/e> <http://b/a/f> [2]
            [1] <http://b/a/d> [2]
            <http://b/a/g> <http://b/a/h> <http://b/a/i>
            <http://b/a/k> <http://b/a/j> <http://b/a/g>
            <http://b/a/m> <http://b/a/l> <http://b/a/g>
            <http://b/a/n> <http://b/a/o> <http://b/a/p>
            end
        ",
    ),
    (
        N3,
        "@forAll <x> . @forSome <y> . { @forSome <z> . <z> <p> <x> } <q> <y> .",
        "
            [3] <http://b/a/p> ?[0] [2]
            [2] <http://b/a/q> [1]
            end
        ",
    ),
    (
        N3 | QUANTIFIERS,
        "{ @forAll <x> . <x> <p> <x> } <q> 1 .",
        r#"
            [0] <http://www.w3.org/2000/10/swap/reify#forAll> [1] <urn:n3:quantifiers>
            [1] <rdf:first> <http://b/a/x> <urn:n3:quantifiers>
            [1] <rdf:rest> <rdf:nil> <urn:n3:quantifiers>
            <http://b/a/x> <http://b/a/p> <http://b/a/x> [0]
            [0] <http://b/a/q> "1"^^xsd:integer
            end
        "#,
    ),
    (
        N3 | EMPTY_IS_TRUE | EMPTY_PREFIX,
        "{} <q> :a .",
        r#"
            "true"^^xsd:boolean <http://b/a/q> <http://b/a/c?q#a>
            end
        "#,
    ),
    (
        N3 | SCOPED,
        "_:a <p> { _:a <p> _:b } .",
        "
            _:[0].a <http://b/a/p> _:[0].b [0]
            _:b_a <http://b/a/p> [0]
            end
        ",
    ),
    (
        N3,
        r#""a" "b" "c" . 1 2 3 . "a"@en <p> ("b"^^<t> "c"@en "d") . "x"!<p> <q> <r> ."#,
        r#"
            "a" "b" "c"
            "1"^^xsd:integer "2"^^xsd:integer "3"^^xsd:integer
            [0] <rdf:first> "b"^^http://b/a/t
            [0] <rdf:rest> [1]
            [1] <rdf:first> "c"@en
            [1] <rdf:rest> [2]
            [2] <rdf:first> "d"
            [2] <rdf:rest> <rdf:nil>
            "a"@en <http://b/a/p> [0]
            "x" <http://b/a/p> [3]
            [3] <http://b/a/q> <http://b/a/r>
            end
        "#,
    ),
    (
        N3,
        r#"( { <a> <b> <c> } (1) ) <p> (<a>!<b> [] "c"^<d>) . <a> (1) {} . <a> [ <b> <c> ] { } ."#,
        r#"
            [0] <rdf:first> [1]
            <http://b/a/a> <http://b/a/b> <http://b/a/c> [1]
            [0] <rdf:rest> [2]
            [3] <rdf:first> "1"^^xsd:integer
            [3] <rdf:rest> <rdf:nil>
            [2] <rdf:first> [3]
            [2] <rdf:rest> <rdf:nil>
            <http://b/a/a> <http://b/a/b> [5]
            [4] <rdf:first> [5]
            [4] <rdf:rest> [6]
            [6] <rdf:first> [7]
            [6] <rdf:rest> [8]
            [9] <http://b/a/d> "c"
            [8] <rdf:first> [9]
            [8] <rdf:rest> <rdf:nil>
            [0] <http://b/a/p> [4]
            [10] <rdf:first> "1"^^xsd:integer
            [10] <rdf:rest> <rdf:nil>
            <http://b/a/a> [10] [11]
            [12] <http://b/a/b> <http://b/a/c>
            <http://b/a/a> [12] [13]
            end
        "#,
    ),
    (
        N3,
        "@prefix p: <1#> . { @prefix p: <2#> . @prefix q: <3#> . @base <x/> . p:a q:b <c> } <p> { p:a p:b <c> } . p:a p:b <c> .",
        "
            prefix p: <http://b/a/1#>
            prefix p: <http://b/a/2#>
            prefix q: <http://b/a/3#>
            <http://b/a/2#a> <http://b/a/3#b> <http://b/a/x/c> [0]
            <http://b/a/1#a> <http://b/a/1#b> <http://b/a/c> [1]
            [0] <http://b/a/p> [1]
            <http://b/a/1#a> <http://b/a/1#b> <http://b/a/c>
            end
        ",
    ),
    (
        N3,
        r#"<<( <a> <b> <c> )>> <p> ( <<( <d> <e> 1 )>> << <a> <b> "c"@en >> ) . << ?a <b> <c> >> <= <d> ."#,
        r#"
            [0] <rdf:first> <<( <http://b/a/d> <http://b/a/e> "1"^^xsd:integer )>>
            [0] <rdf:rest> [1]
            [2] <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> "c"@en )>>
            [1] <rdf:first> [2]
            [1] <rdf:rest> <rdf:nil>
            <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>> <http://b/a/p> [0]
            [3] <rdf:reifies> <<( ?a <http://b/a/b> <http://b/a/c> )>>
            <http://b/a/d> <http://www.w3.org/2000/10/swap/log#implies> [3]
            end
        "#,
    ),
    (
        N3,
        "{ <a> <b> <c> . } . <d> <e> <f> . [] . [ is <b> of <c> ; has <d> <e> ] => () .",
        "
            <http://b/a/a> <http://b/a/b> <http://b/a/c> [0]
            <http://b/a/d> <http://b/a/e> <http://b/a/f>
            <http://b/a/c> <http://b/a/b> [2]
            [2] <http://b/a/d> <http://b/a/e>
            [2] <http://www.w3.org/2000/10/swap/log#implies> <rdf:nil>
            end
        ",
    ),
    (
        N3,
        "[ id <n> <o> <p> ; <q> <r> ] <s> <t> . @forAll <u> . @forSome <v>, <w> . <u> <v> <w> . { <u> ^<v>!<w> _:b } = {} .",
        "
            <http://b/a/n> <http://b/a/o> <http://b/a/p>
            <http://b/a/n> <http://b/a/q> <http://b/a/r>
            <http://b/a/n> <http://b/a/s> <http://b/a/t>
            ?[1] [2] [3]
            [5] [2] ?[1] [4]
            [5] [3] [6] [4]
            error Expected entity but got }
        ",
    ),
];

/// What is read before an error, and its message.
const ERRORS: &[(u32, &str, &str)] = &[
    (0, "<a> <b> .", "error Expected entity but got ."),
    (
        0,
        r#"<a> <b> "x" <c> ."#,
        r#"error Expected punctuation to follow  "x""#,
    ),
    (
        0,
        "<a> <b> <c>",
        "error Expected punctuation to follow  <http://b/a/c>",
    ),
    (0, r#""x" <b> <c> ."#, "error Unexpected literal"),
    (0, r#"<a> "x" <c> ."#, "error Unexpected literal"),
    (0, "<a> x:b <c> .", r#"error Undefined prefix "x:""#),
    (
        0,
        "<a> <b> <c> . }",
        "
            <http://b/a/a> <http://b/a/b> <http://b/a/c>
            error Unexpected graph closing
        ",
    ),
    (0, "<a> <b> <c d> .", "unexpected <c"),
    (0, r#"<a> <b> "x ."#, r#"unexpected "x"#),
    (
        0,
        "<a> <b> ( <c> .",
        "
            [0] <rdf:first> <http://b/a/c>
            error Expected entity but got .
        ",
    ),
    (0, "<a> <b> [ <c> ] .", "error Expected entity but got ]"),
    (0, "<g> { <a> <b> <c> }", "error Expected entity but got {"),
    (0, "{ <a> <b> <c> } <d> <e> .", "error Unexpected graph"),
    (0, "<a>!<b> <c> <d> .", "unexpected !<b>"),
    (
        0,
        r#"VERSION "7""#,
        r#"
            version 7
            error Detected unsupported version: "7"
        "#,
    ),
    (
        0,
        "@prefix <a> <b> .",
        "error Expected prefix to follow @prefix",
    ),
    (
        0,
        r#"@prefix x: "y" ."#,
        r#"error Expected IRI to follow prefix "x:""#,
    ),
    (
        0,
        r#"@base "y" ."#,
        "error Expected valid IRI to follow base declaration",
    ),
    (
        0,
        "@prefix x: <a> <b>",
        "
            prefix x: <http://b/a/a>
            error Expected declaration to end with a dot
        ",
    ),
    (
        0,
        "<<( [] <b> <c> )>> <d> <e> .",
        "error Disallowed triple term as subject",
    ),
    (
        0,
        "<a> <b> <<( <c> <d> ( 1 ) )>> .",
        r#"
            [0] <rdf:first> "1"^^xsd:integer
            [0] <rdf:rest> <rdf:nil>
            <http://b/a/a> <http://b/a/b> <<( <http://b/a/c> <http://b/a/d> [0] )>>
            end
        "#,
    ),
    (0, r#"<a> <b> "x"@en--up ."#, "unexpected --up"),
    (
        0,
        "<a> <b> <c> {| |} .",
        "
            <http://b/a/a> <http://b/a/b> <http://b/a/c>
            [0] <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            error Annotation block can not be empty
        ",
    ),
    (
        LINES,
        "<a:b> <a:c> <a:d> <a:e> .",
        "error Expected punctuation to follow  <a:d>",
    ),
    (
        TRIG,
        "<g> { <a> <b> <c> ",
        "error Expected punctuation to follow  <http://b/a/c>",
    ),
    (TRIG, "<g> { <g> { } }", "error Unexpected graph closing"),
    (
        TRIG,
        "[ <a> <b> ] { }",
        "
            [0] <http://b/a/a> <http://b/a/b>
            error Expected entity but got {
        ",
    ),
    (
        TRIG,
        "{ <a> <b> <c> } . {} GRAPH <x> <y>",
        "
            <http://b/a/a> <http://b/a/b> <http://b/a/c>
            error Expected entity but got .
        ",
    ),
    (0, "<a> <b> ( { } ) .", "error Unexpected graph"),
    (
        0,
        "<a> [] <c> .",
        "error Disallowed blank node as predicate",
    ),
    (
        0,
        "<a> _:b <c> .",
        "error Disallowed blank node as predicate",
    ),
    (
        0,
        r#"<a> <b> "x"^^<http://www.w3.org/1999/02/22-rdf-syntax-ns#langString> ."#,
        "error Detected illegal (directional) languaged-tagged string with explicit datatype",
    ),
    (
        0,
        r#"<a> <b> "x"@en-abcdefghi ."#,
        "error Detected language tag with subtag longer than 8 characters",
    ),
    (0, r#"<a> <b> "x"^^p:t ."#, r#"error Undefined prefix "p:""#),
    (
        0,
        "<< <a> <b> ( 1 ) >> <c> <d> .",
        "error Unexpected list in reified triple",
    ),
    (
        0,
        "<< <a> <b> <c> <d> >> <e> <f> .",
        "error Expected >> but got IRI",
    ),
    (
        0,
        "<< <a> <b> [ <c> <d> ] >> <e> <f> .",
        "error Unexpected compound blank node expression in reified triple",
    ),
    (0, "<a> ; <b> <c> .", "error Expected predicate but got ;"),
    (0, "[ id <a> ] <b> <c> .", "unexpected id"),
    (
        N3,
        "[ id 1 ] <b> <c> .",
        "error Expected entity but got literal",
    ),
    (N3, "@forAll ?x .", "error Unexpected var"),
    (
        N3,
        "( 1 2",
        r#"
            [0] <rdf:first> "1"^^xsd:integer
            [0] <rdf:rest> [1]
            [1] <rdf:first> "2"^^xsd:integer
            error Expected entity but got eof
        "#,
    ),
    (N3, "} .", "error Unexpected graph closing"),
    (
        N3,
        "<a> <b> <c> ]",
        "error Expected punctuation to follow  <http://b/a/c>",
    ),
    (
        N3,
        "@forSome <a> <b> .",
        "error Expected punctuation to follow ",
    ),
    (N3, "@foo <a> .", "error Expected entity but got @foo"),
    (
        N3,
        r#"<a>!"b" <c> <d> ."#,
        "error Expected entity but got literal",
    ),
    (N3, "<a> => .", "error Expected entity but got ."),
    (
        N3,
        "<a> <b> <c>, .",
        "
            <http://b/a/a> <http://b/a/b> <http://b/a/c>
            error Expected entity but got .
        ",
    ),
    (LINES, r#"_:a "b" <c:d> ."#, "error Unexpected literal"),
    (LINES, "_:a <b:c> ( ) .", "unexpected ("),
    (LINES, "_:a <b:c> 1 .", "unexpected 1"),
    (
        N_QUADS,
        r#"<a:b> <c:d> <e:f> "g" ."#,
        "error Expected entity but got literal",
    ),
    (
        N_QUADS,
        "<a:b> <c:d> <e:f> <g:h> <i:j> .",
        "
            <a:b> <c:d> <e:f> <g:h>
            error Expected dot to follow quad
        ",
    ),
    (
        LINES,
        "<<( _:a <b:c> <d:e> )>> <b:c> <d:e> .",
        "error Disallowed triple term as subject",
    ),
    (
        0,
        "<a> <b> <c> {| <d> |} .",
        "
            <http://b/a/a> <http://b/a/b> <http://b/a/c>
            [0] <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            error Expected entity but got |}
        ",
    ),
    (
        0,
        r#"<a> <b> <c> ~ "x" ."#,
        "
            <http://b/a/a> <http://b/a/b> <http://b/a/c>
            [0] <rdf:reifies> <<( <http://b/a/a> <http://b/a/b> <http://b/a/c> )>>
            error Expected punctuation to follow  <http://b/a/c>
        ",
    ),
    (
        0,
        "@prefix p: <a> . p:x p:y undefined:z .",
        r#"
            prefix p: <http://b/a/a>
            error Undefined prefix "undefined:"
        "#,
    ),
    (
        0,
        "VERSION <a>",
        "error Expected literal to follow version declaration",
    ),
    (
        0,
        r#"@version "1.2" <a>"#,
        "
            version 1.2
            error Expected declaration to end with a dot
        ",
    ),
    (
        0,
        "PREFIX p: q:",
        r#"error Expected IRI to follow prefix "p:""#,
    ),
    (TRIG, r#"GRAPH "x" { }"#, "error Invalid graph label"),
    (
        N3,
        "{ <a> <b> <c> ",
        "error Expected punctuation to follow  <http://b/a/c>",
    ),
    (N3, r#"@forAll "x" ."#, "error Unexpected literal"),
    (N3, "<a> is <b> <c> .", "error Expected of but got IRI"),
    (LINES, "<a> <b> <c> .", "error Invalid IRI"),
    (0, "<a> <b> ?x .", "unexpected ?x"),
];

fn documents() -> impl Iterator<Item = &'static (u32, &'static str, &'static str)> {
    [TURTLE, GRAPH_FORMATS, RDF_1_2, NOTATION3, ERRORS]
        .into_iter()
        .flatten()
}

/// The lines without their indentation in this file.
fn expected(lines: &str) -> Vec<&str> {
    lines
        .lines()
        .map(str::trim_start)
        .filter(|l| !l.is_empty())
        .collect()
}

#[test]
fn documents_in_one_piece() {
    for (flags, text, lines) in documents() {
        let mut reader = start(*flags);
        feed(&mut reader, text.as_bytes(), true);
        assert_eq!(reader.run(1 << 20, false), DONE, "{text}");
        assert_eq!(take(&mut reader), expected(lines), "{text}");
    }
}

/// The input comes byte by byte, results go out one by one, and there is a new table of terms each
/// time.
#[test]
fn documents_in_small_pieces() {
    for (flags, text, lines) in documents() {
        let mut reader = start(*flags);
        let mut found = Vec::new();
        for (at, byte) in text.bytes().enumerate() {
            feed(&mut reader, &[byte], at + 1 == text.len());
            loop {
                let status = reader.run(1, at % 2 == 0);
                found.extend(take(&mut reader));
                if at % 3 == 0 {
                    let old = reader.recycle();
                    assert_eq!(old[0], terms::DEFAULT_GRAPH);
                }
                if status != MORE {
                    break;
                }
            }
        }
        assert_eq!(found, expected(lines), "{text}");
    }
}

/// The tokens of one reader give the same quads in another one.
#[test]
fn documents_from_the_tokens_of_another_lexer() {
    for (flags, text, lines) in documents() {
        let lines = expected(lines);
        // The lexer reads some tokens that only the grammar refuses, and no quads.
        if lines.last().is_some_and(|l| l.starts_with("unexpected")) {
            continue;
        }
        let mut lexer = start(*flags);
        feed(&mut lexer, text.as_bytes(), true);
        let mut reader = start(*flags);
        let mut open = true;
        while open {
            assert_ne!(lexer.lex(1), WAIT, "{text}");
            let [ty, .., triple, value_end, prefix_end, _, _] = lexer.tokens[..] else {
                panic!("{text}")
            };
            let units: Vec<u16> = String::from_utf8_lossy(&lexer.text)
                .encode_utf16()
                .collect();
            let part =
                |from: u32, to: u32| String::from_utf16_lossy(&units[from as usize..to as usize]);
            // A comment goes to its callback and not to the grammar.
            if ty == Type::Comment as u32 {
                continue;
            }
            let (value, prefix) = (part(0, value_end), part(value_end, prefix_end));
            open = reader.read(ty as u8, &value, &prefix, triple != 0);
        }
        let lines: Vec<_> = lines
            .into_iter()
            .filter(|l| !l.starts_with("comment"))
            .collect();
        assert_eq!(take(&mut reader), lines, "{text}");
    }
}

#[test]
fn places_of_tokens() {
    let mut reader = start(0);
    let text = "<a> é:b \"\"\"😀\n\"\"\"@en .\n<c>";
    feed(&mut reader, text.as_bytes(), true);
    assert_eq!(reader.lex(100), DONE);
    let types = token_types();
    let types: Vec<_> = types.split(' ').collect();
    let mut found = Vec::new();
    for row in reader.tokens.chunks_exact(10) {
        // Type, line, start, end, last line
        found.push((types[row[0] as usize], row[1], row[2], row[3], row[4]));
    }
    // Columns are in UTF-16 code units, where the smiley takes two.
    assert_eq!(
        found,
        [
            ("IRI", 1, 0, 3, 0),
            ("prefixed", 1, 4, 7, 0),
            ("literal", 1, 8, 3, 2),
            ("langcode", 2, 3, 6, 0),
            (".", 2, 7, 8, 0),
            ("IRI", 3, 0, 3, 0),
            ("eof", 3, 3, 3, 0),
        ]
    );
}

#[test]
fn the_context_of_an_error() {
    let mut reader = start(0);
    feed(&mut reader, b"<a> <b> <c>\n<d> .", true);
    assert_eq!(reader.run(100, false), DONE);
    assert_eq!(
        take(&mut reader),
        ["error Expected punctuation to follow  <http://b/a/c>"]
    );
    reader.context();
    let lines: Vec<_> = reader.tokens.chunks_exact(10).map(|row| row[1]).collect();
    assert_eq!((lines, &reader.text[..]), (vec![2, 1], &b"dc"[..]));
    assert_eq!(reader.line(), 2);
}

#[test]
fn text_without_a_token() {
    for (text, rest) in [
        ("<a> \\ <b>", "\\"),
        // Half of a surrogate pair is not a character.
        (r"<a> '\ud83d\ude00'", r"'\ud83d\ude00'"),
    ] {
        let mut reader = start(0);
        feed(&mut reader, text.as_bytes(), true);
        assert_eq!(reader.lex(100), FAIL);
        assert!(String::from_utf8_lossy(&reader.text).ends_with(rest));
    }
}

/// The examples of RFC 3986, section 5.4.
#[test]
fn relative_iris() {
    for (reference, resolved) in [
        ("g:h", "g:h"),
        ("g", "http://a/b/c/g"),
        ("./g", "http://a/b/c/g"),
        ("g/", "http://a/b/c/g/"),
        ("/g", "http://a/g"),
        ("//g", "http://g"),
        ("?y", "http://a/b/c/d;p?y"),
        ("g?y", "http://a/b/c/g?y"),
        ("#s", "http://a/b/c/d;p?q#s"),
        ("g#s", "http://a/b/c/g#s"),
        (";x", "http://a/b/c/;x"),
        ("", "http://a/b/c/d;p?q"),
        (".", "http://a/b/c/"),
        ("..", "http://a/b/"),
        ("../g", "http://a/b/g"),
        ("../../g", "http://a/g"),
        ("../../../g", "http://a/g"),
        ("/./g", "http://a/g"),
        ("/../g", "http://a/g"),
        ("g.", "http://a/b/c/g."),
        ("..g", "http://a/b/c/..g"),
        ("./../g", "http://a/b/g"),
        ("g/./h", "http://a/b/c/g/h"),
        ("g;x=1/../y", "http://a/b/c/y"),
        ("g?y/./x", "http://a/b/c/g?y/./x"),
        ("g#s/../x", "http://a/b/c/g#s/../x"),
    ] {
        let mut reader = start(0);
        let text = format!("BASE <http://a/b/c/d;p?q> <{reference}> a <> .");
        feed(&mut reader, text.as_bytes(), true);
        reader.run(100, false);
        let lines = take(&mut reader);
        assert!(lines[0].starts_with(&format!("<{resolved}> ")), "{lines:?}");
    }
}

/// A long base IRI is in the table once, and not in every IRI.
#[test]
fn long_base_iris() {
    let base = format!("http://base/{}/", "a".repeat(1000));
    let mut text = format!("@base <{base}> .\n");
    for i in 0..100 {
        text += &format!("<s{i}> <#p> <../o{i}> .\n");
    }
    let mut reader = start(0);
    feed(&mut reader, text.as_bytes(), true);
    assert_eq!(reader.run(1000, false), DONE);
    assert!(reader.grammar.terms.text.len() < 10_000);
    let lines = take(&mut reader);
    assert_eq!(
        lines[99],
        format!("<{base}s99> <{base}#p> <http://base/o99>")
    );
    assert_eq!(reader.base(), base);
}

#[test]
fn escape_sequences() {
    for (literal, value) in [
        (r#""\t\b\n\r\f\"\'\\""#, "\t\u{8}\n\r\u{c}\"'\\"),
        (r#""\u00e9\U0001F600""#, "é😀"),
        (r#""""a\"""""#, "a\""),
    ] {
        let mut reader = start(0);
        feed(&mut reader, literal.as_bytes(), true);
        reader.lex(1);
        assert_eq!(String::from_utf8_lossy(&reader.text), value, "{literal}");
    }
}

#[test]
fn options_of_a_document() {
    for (depth, version, text, last) in [
        (
            1,
            "",
            "<a> <b> <<( <c> <d> <<( <e> <f> <g> )>> )>> .",
            "error Triple terms nested deeper than 1 level",
        ),
        (
            2,
            "",
            "<a> <b> <<( <c> <d> <<( <e> <f> <g> )>> )>> .",
            "end",
        ),
        (
            0,
            "",
            "<< <a> <b> <c> >> <d> <e> .",
            "error Triple terms nested deeper than 0 levels",
        ),
        (0, "1.1", "", "end"),
        (
            0,
            "3",
            "<a> <b> <c> .",
            "error Detected unsupported version as media type parameter: \"3\"",
        ),
    ] {
        let mut reader = Reader::default();
        reader.start(0, depth, "", "", version, "");
        feed(&mut reader, text.as_bytes(), true);
        assert_eq!(reader.run(100, false), DONE);
        let lines = take(&mut reader);
        assert_eq!(lines.last().map(String::as_str), Some(last), "{text}");
    }
}
