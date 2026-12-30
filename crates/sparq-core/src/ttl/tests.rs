//! Compares the parser with `oxttl`. Where it reads a document at all, `oxttl` has to accept the
//! document and to read the same triples from it. The two forms that only this parser reads are
//! first written in another way for `oxttl`.

use crate::dict::{Dict, Id};
use crate::nt::GraphKey;
use oxrdf::{GraphName, NamedOrBlankNode, Term};
use std::collections::HashMap;

/// The triples that this parser reads from `text`, unless it declines.
fn fast(text: &[u8], base: Option<&str>) -> Option<Vec<[Term; 3]>> {
    let (mut dict, mut rows) = (Dict::new(), Vec::new());
    super::parse(text, base, &mut dict, &mut rows)?;
    Some(terms(&dict, &rows))
}

/// The `rows` of a graph with their terms.
fn terms(dict: &Dict, rows: &[[Id; 3]]) -> Vec<[Term; 3]> {
    // Triple terms are found through their parts.
    for id in 1..=dict.len() as Id {
        let term = dict.term(id);
        assert!(
            term.is_triple() || dict.lookup(&term) == id,
            "a query for {term} does not find it"
        );
    }
    rows.iter().map(|row| row.map(|id| dict.term(id))).collect()
}

/// The triples that `oxttl` reads from it, and which the loader stored before.
fn reference(text: &[u8], base: Option<&str>) -> Result<Vec<[Term; 3]>, String> {
    let (mut dict, mut rows) = (Dict::new(), Vec::new());
    crate::parse_turtle_with_oxttl(text, base, &mut dict, &mut rows)?;
    Ok(rows.iter().map(|row| row.map(|id| dict.term(id))).collect())
}

/// The graphs of a TriG document with their names, the default graph first.
type Graphs = Vec<(Option<Term>, Vec<[Term; 3]>)>;

/// The graphs that this parser reads from `text`, unless it declines.
fn fast_trig(text: &[u8], base: Option<&str>) -> Option<Graphs> {
    let (mut dict, mut rows) = (Dict::new(), Vec::new());
    let folded = super::parse_trig_folded(text, base, &mut dict, &mut rows);
    let graphs = super::parse_trig(text, base);
    assert_eq!(folded.is_some(), graphs.is_some());
    let graphs: Graphs = graphs?
        .iter()
        .map(|(name, dict, rows)| (name.as_ref().map(GraphKey::to_term), terms(dict, rows)))
        .collect();
    let all: Vec<_> = graphs.iter().flat_map(|graph| graph.1.clone()).collect();
    assert_eq!(canonical(&terms(&dict, &rows)), canonical(&all));
    Some(graphs)
}

/// The graphs that `oxttl` reads from it.
fn reference_trig(text: &[u8], base: Option<&str>) -> Result<Graphs, String> {
    let mut parser = oxttl::TriGParser::new();
    if let Some(base) = base {
        parser = parser.with_base_iri(base).map_err(|e| e.to_string())?;
    }
    let mut graphs = vec![(None, Vec::new())];
    for quad in parser.for_slice(text) {
        let quad = quad.map_err(|e| e.to_string())?;
        let name = match quad.graph_name {
            GraphName::DefaultGraph => None,
            GraphName::NamedNode(node) => Some(Term::NamedNode(node)),
            GraphName::BlankNode(node) => Some(Term::BlankNode(node)),
        };
        let slot = graphs.iter().position(|graph| graph.0 == name);
        let slot = slot.unwrap_or_else(|| {
            graphs.push((name, Vec::new()));
            graphs.len() - 1
        });
        let row = [quad.subject.into(), quad.predicate.into(), quad.object];
        graphs[slot].1.push(row);
    }
    Ok(graphs)
}

/// Random labels are long, and no document here has such a label itself.
fn is_anonymous(label: &str) -> bool {
    label.len() > 20 && label.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The triples in an order and with names of anonymous nodes that do not depend on the parser. Such
/// a node is named after the triples that it is the subject of. No node can be reached from itself
/// this way: a node only leads to those inside its brackets and a reifier only to its triple.
fn canonical(rows: &[[Term; 3]]) -> Vec<String> {
    fn name(term: &Term, rows: &HashMap<&str, Vec<&[Term; 3]>>) -> String {
        match term {
            Term::BlankNode(node) if is_anonymous(node.as_str()) => {
                let own = rows.get(node.as_str()).into_iter().flatten();
                let mut own: Vec<_> = own
                    .map(|[_, p, o]| format!("{p} {}", name(o, rows)))
                    .collect();
                own.sort();
                format!("[{}]", own.join("; "))
            }
            Term::Triple(triple) => {
                let subject = match &triple.subject {
                    NamedOrBlankNode::NamedNode(node) => node.to_string(),
                    NamedOrBlankNode::BlankNode(node) => name(&Term::BlankNode(node.clone()), rows),
                };
                format!(
                    "<<{subject} {} {}>>",
                    triple.predicate,
                    name(&triple.object, rows)
                )
            }
            _ => term.to_string(),
        }
    }
    let mut by_subject = HashMap::<&str, Vec<&[Term; 3]>>::new();
    for row in rows {
        if let Term::BlankNode(node) = &row[0] {
            by_subject.entry(node.as_str()).or_default().push(row);
        }
    }
    let mut lines: Vec<_> = rows
        .iter()
        .map(|[s, p, o]| format!("{} {p} {}", name(s, &by_subject), name(o, &by_subject)))
        .collect();
    lines.sort();
    lines
}

/// `text` with labels for the reifiers `~ []`, and with short strings in place of the long ones in
/// triple terms and reified triples. `oxttl` refuses these two forms.
fn for_oxttl(text: &[u8]) -> Vec<u8> {
    let end_of = |from: usize, is_end: &dyn Fn(&[u8]) -> bool| {
        let end = (from..text.len()).find(|&at| is_end(&text[at..]));
        end.unwrap_or(text.len())
    };
    let end_of_comment = |from| end_of(from, &|rest| matches!(rest[0], b'\n' | b'\r'));
    let skip_space = |mut at: usize| loop {
        match text.get(at) {
            Some(b' ' | b'\t' | b'\n' | b'\r') => at += 1,
            Some(b'#') => at = end_of_comment(at),
            _ => return at,
        }
    };
    let (mut out, mut at, mut depth, mut labels) = (Vec::new(), 0, 0, 0);
    while at < text.len() {
        let (rest, start) = (&text[at..], at);
        match rest[0] {
            b'#' => at = end_of_comment(at),
            b'\\' => at += 2,
            b'<' if rest.starts_with(b"<<") => (at, depth) = (at + 2, depth + 1),
            b'<' => at = end_of(at, &|rest| rest[0] == b'>') + 1,
            b'>' if rest.starts_with(b">>") => (at, depth) = (at + 2, depth - 1),
            b'~' => {
                at += 1;
                let open = skip_space(at);
                let close = skip_space(open + 1);
                if text.get(open) == Some(&b'[') && text.get(close) == Some(&b']') {
                    // As long as a random label.
                    out.extend(format!("~ _:{labels:032} ").bytes());
                    labels += 1;
                    at = close + 1;
                    continue;
                }
            }
            quote @ (b'"' | b'\'') => {
                let long = rest.starts_with(&[quote; 3]);
                let quotes = if long { 3 } else { 1 };
                let mut value = Vec::new();
                at += quotes;
                while at < text.len() && !text[at..].starts_with(&[quote; 3][..quotes]) {
                    match text[at] {
                        b'\\' if at + 1 < text.len() => {
                            value.extend(&text[at..at + 2]);
                            at += 1;
                        }
                        b'\n' => value.extend(b"\\n"),
                        b'\r' => value.extend(b"\\r"),
                        byte if byte == quote => value.extend([b'\\', quote]),
                        byte => value.push(byte),
                    }
                    at += 1;
                }
                at += quotes;
                if long && depth > 0 {
                    out.push(quote);
                    out.extend(value);
                    out.push(quote);
                    continue;
                }
            }
            _ => at += 1,
        }
        at = at.min(text.len());
        out.extend(&text[start..at]);
    }
    out
}

/// Whether the parser reads `text`. If it does, `oxttl` must agree.
#[track_caller]
fn reads(text: &[u8], base: Option<&str>) -> bool {
    let Some(rows) = fast(text, base) else {
        return false;
    };
    let shown = String::from_utf8_lossy(text);
    match reference(text, base).or_else(|_| reference(&for_oxttl(text), base)) {
        Ok(expected) => assert_eq!(canonical(&rows), canonical(&expected), "{shown}"),
        Err(error) => panic!("read a document that oxttl refuses with {error}: {shown}"),
    }
    true
}

/// [`reads`] for a TriG document.
#[track_caller]
fn reads_trig(text: &[u8], base: Option<&str>) -> bool {
    let Some(graphs) = fast_trig(text, base) else {
        return false;
    };
    let shown = String::from_utf8_lossy(text);
    let canonical_graphs = |graphs: Graphs| -> Vec<_> {
        let name = |name: Option<Term>| match name {
            Some(Term::BlankNode(node)) if is_anonymous(node.as_str()) => "[]".to_owned(),
            name => name.map_or_else(String::new, |name| name.to_string()),
        };
        let graphs = graphs.into_iter();
        graphs
            .map(|graph| (name(graph.0), canonical(&graph.1)))
            .collect()
    };
    match reference_trig(text, base).or_else(|_| reference_trig(&for_oxttl(text), base)) {
        Ok(expected) => assert_eq!(
            canonical_graphs(graphs),
            canonical_graphs(expected),
            "{shown}"
        ),
        Err(error) => panic!("read a document that oxttl refuses with {error}: {shown}"),
    }
    true
}

const PREFIXES: &str =
    "@prefix : <http://a/> .\nPREFIX x: <http://x/y#>\n@prefix é.1-: <http://é/> .\n";

/// `statement` after the prefixes.
#[track_caller]
fn reads_statement(statement: &str) -> bool {
    reads(format!("{PREFIXES}{statement}").as_bytes(), None)
}

#[test]
fn ordinary_documents_are_read_here() {
    for statement in [
        "",
        " \t\r\n# only a comment",
        "<http://a> <http://b> <http://c>.",
        "<urn:a><urn:b><urn:c>.<urn:d><urn:e><urn:f>.",
        ":s :p :o . # note\r:s2 x:p é.1-:ö.# note",
        ":s a x:C; :p :o, :o2 ;; :q 1 ; .",
        ":s x:b:c :o ; :a.b <urn:\\u00e9\\U0001F600> .",
        "@prefix a: <urn:a> . :s a:b :o ; a a:, a: .",
        ":s :p 1, -0, +1, 007, 1.0, .5, -.5, 1.0e0, 1E0, 1.e0, -3.14, 6.022e23, 1e-5, 2.",
        ":s :p true, false,true .",
        ":s :p true.",
        ":s :p \"\", '', \"a\", 'b\"', \"\\t\\b\\n\\r\\f\\\"\\'\\\\\", \"\\u00e9\\U0001F600\", \"é\u{1F600}\" .",
        ":s :p \"\"\"a\n\"b\" \"\"c\\\\\"\"\", '''it's\r\n''', \"\"\"\"\"\", ''''a''' .",
        ":s :p \"5\"^^x:t, '5'^^<urn:t>, \"5\"^^ x:t, \"5\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
        ":s :p \"a\"^^<http://www.w3.org/2001/XMLSchema#string>, \"a\"@en, \"a\"@EN-us, \"a\"@de-Latn-CH-1901 .",
        ":s :p \"a\"@en--ltr, \"a\"@en-US--rtl, \"a\"@i-klingon, \"a\"@x-private .",
        "_:a :p _:b.c, _:0, _:_, _:b-, _:é·x .",
        "[] :p [ ] , [ :q 1 ; :r [ :s 2 ] ] . [ :p :o ] . [ :p :o ; ] :q :r .",
        ":s :p (), ( ), (1 2 3), ( :a [ :b ( \"c\" ) ] ) . (1) :p :o . () a :L .",
        ":s :p : , :a.b, :a..b, :a:b, x:, x:0-9, :%20a%2F, :a\\~b\\.\\-, :\\#a\\/b, :é\u{300}名 .",
        ":s :p :a.",
        "@base <http://b/c/> . <> <#p> <../d>, <//e/f>, <?q>, <http://g/h/../i> . BASE <j/> <k> a <l> .",
        "base<http://b/>prefix p:<q/>p:a p:b p:c .",
        "VERSION \"1.2\" @version '' . version \t'\\n' @version\"1\". :s :p :o .",
        "@prefix : <http://new/>. :s :p :o .",
        "<< :s :p :o >> :q :r . << :s a 1 ~ :r >> . :s :p << _:a :p << :b :c \"d\"@en >> ~ >> .",
        ":s :p <<( :a :b :c )>>, <<( [] a <<( :a :b true )>> )>> .",
        ":s :p :o ~ :r, :o ~, :o ~ _:r {| :q 1 ; :r 2 |}, :o {| :q :o {| a :C |} |} {| :r :o |} .",
        ":s :p :o ~ :a ~ :b {| :q 1 |} ~ {| :r 2 |} ; :q 1 .",
    ] {
        assert!(reads_statement(statement), "{statement}");
    }
    for text in ["", "#", "\n", "@prefix a: <urn:a> .", "BASE <http://a/>"] {
        assert!(reads(text.as_bytes(), None), "{text}");
    }
    assert!(reads(
        b"<a> <#b> <../c>, <http://d/./e> .",
        Some("http://base/x/y")
    ));
}

/// `oxttl` refuses all of these.
#[test]
fn wrong_documents_are_left_to_oxttl() {
    for statement in [
        ":s :p",
        ":s :p :o",
        ":s :p :o ; :q",
        ":s .",
        "[] .",
        "() .",
        ":s :p :o : .",
        ":s :p :o .. ",
        ":s :p , .",
        "1 :p :o .",
        "true :p :o .",
        "\"s\" :p :o .",
        ":s _:p :o .",
        ":s [] :o .",
        ":s \"p\" :o .",
        ":s :p [ :q 1 .",
        ":s :p ( 1 2 .",
        ":s :p [ ; :q 1 ] .",
        ":s :p a .",
        ":s :p True .",
        ":s :p unknown:o .",
        ":s :p \"5\"^^unknown:o .",
        ":s :p \"5\"^^\"a\" .",
        ":s :p \"5\"^x:t .",
        ":s :p \"5\"^^<http://www.w3.org/1999/02/22-rdf-syntax-ns#langString> .",
        "PREFIX r: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> :s :p \"5\"^^r:dirLangString .",
        ":s :p \"a .",
        ":s :p \"\"\"a\"\" .",
        ":s :p \"\"\"a\"\"\"\" .",
        ":s :p \"a\nb\" .",
        ":s :p 'a\rb' .",
        ":s :p \"\\q\" .",
        ":s :p \"\\u12\" .",
        ":s :p \"\\u+123\" .",
        ":s :p \"\\uD800\" .",
        ":s :p \"\\U00110000\" .",
        ":s :p \"\\'\\",
        ":s :p \"a\"@ .",
        ":s :p \"a\"@1 .",
        ":s :p \"a\"@en- .",
        ":s :p \"a\"@abcdefghi .",
        ":s :p \"a\"@en--up .",
        ":s :p \"a\"@en--LTR .",
        ":s :p \"a\"@en--ltr-x .",
        ":s :p + .",
        ":s :p .e5 .",
        ":s :p 1e .",
        ":s :p 1.e .",
        ":s :p 1.2.3 .",
        ":s :p :%4 .",
        ":s :p :%4g .",
        ":s :p :\\q .",
        ":s :p :.a .",
        ":s :p :-a .",
        ":s :p :\u{A0} .",
        ":s :p :a\u{D7} .",
        ":s :p :a\\%\u{FFFE} .",
        ":s :p :\u{FFF0} .",
        ":s :p :\\%zz .",
        ":s :p <http://a b> .",
        ":s :p <http://a\\u0020b> .",
        ":s :p <http://a\\tb> .",
        ":s :p <http://a .",
        ":s :p <relative> .",
        ":s :p <http://[a> .",
        "@base <relative> .",
        "@base x: .",
        "@prefix a <urn:a> .",
        "@prefix a.: <urn:a> .",
        "@prefix 1: <urn:a> .",
        "@prefix a: <urn:a>",
        "@prefix a: x:b .",
        "@prefixa: <urn:a> .",
        "@prefix-a: <urn:a> .",
        "@based <urn:a> .",
        "@PREFIX a: <urn:a> .",
        "@ prefix a: <urn:a> .",
        "@version 1.2 .",
        "VERSION 1.2",
        "VERSION \"\"\"1.2\"\"\"",
        "VERSION :a",
        "@version \"1.2\"",
        "@versions \"1.2\" .",
        "prefix a: <urn:a> .",
        "@prefix h: <http://> . :s :p h:a:b .",
        "@prefix h: <http://> . :s :p \"\"^^h:a:b .",
        "_: :p :o .",
        "_:- :p :o .",
        "_:a. :p :o .",
        "_:a\u{D7} :p :o .",
        ":s a.b :o .",
        ":s a.5 .",
        ":s a.b:c :o .",
        ":s :p true.x:o :q :r .",
        ":s :p false..",
        ":s :p :o } .",
        ":s :p :o {} .",
        ":s :p :o {| |} .",
        ":s :p :o {| :q :r ] .",
        ":s :p :o ~ a .",
        "<< (1) :p :o >> :q :r .",
        "<< [ :p 1 ] :p :o >> :q :r .",
        "<< :s :p (1) >> :q :r .",
        "<< :s :p [ :p 1 ] >> :q :r .",
        "<< :s :p :o > > :q :r .",
        "<< :s :p >> :q :r .",
        "<<( :s :p :o )>> :q :r .",
        "<< <<( :s :p :o )>> :p :o >> :q :r .",
        ":s :p <<( << :s :p :o >> :p :o )>> .",
        ":s :p <<( :s :p << :s :p :o >> )>> .",
        ":s :p <<( :s :p :o ~ )>> .",
        ":s :p <<( :s :p :o ) >> .",
        ":s :p << ( :s :p :o )>> .",
        ":s :p :o . \u{FEFF}",
    ] {
        assert!(!reads_statement(statement), "{statement}");
        let text = format!("{PREFIXES}{statement}");
        assert!(reference(text.as_bytes(), None).is_err(), "{statement}");
    }
    assert!(fast(b"", Some("relative")).is_none());
    let invalid = [
        b"<urn:s> <urn:p> \"\xFF\" .".as_slice(),
        b"<urn:\xC3> <urn:p> 1 .",
        b"_:\xC3 <urn:p> 1 .",
    ];
    assert!(invalid
        .iter()
        .all(|text| !reads(text, None) && reference(text, None).is_err()));
}

#[test]
fn graphs_are_read_here() {
    for (statement, graphs) in [
        ("", 1),
        ("{ }", 1),
        ("{ :s :p :o } { :s :p :o2 . }", 1),
        (":s :p :o . { :s2 :p :o . :s3 :p :o } [ :p :o ] . [] :p :o . () :p :o .", 1),
        (":g { :s :p :o }", 2),
        ("GRAPH :g { :s :p :o } graph<urn:g>{:s :p :o} Graph\t_:g{:s :p :o.}GRAPH#{\n:g{:s2 a :o}", 4),
        ("<urn:g>{:s :p :o}_:g{_:g :p _:s}:a.b {:s :p :o}:{:s :p :o}:\\#a{:s :p :o}", 6),
        ("[] { :s :p :o } [ ]{:s :p :o} GRAPH [] { :s :p :o }", 4),
        // The first triple decides the place of a graph, and one without triples is not there.
        (":g { } GRAPH :h { :s :p :o } :g { :s :p :o } :h { } :i { }", 3),
        (":g { :s :p :o } :h { :s :p :o } :g { :s2 :p :o } { :s3 :p :o }", 3),
        (
            ":g { :s :p 1, 1.0, true, \"a\"@en, [ :q :r ; ], ( 1 ), :o ~, :o ~ :r {| :q 1 |} ; }",
            2,
        ),
        (":g { [ :p :o ] } :g { [ :p :o ] . } :g { [ :p :o ] :q :r } { [] :p :o ; ; }", 2),
        (":g { << :s :p :o >> . } :g { << :s :p :o ~ >> :q :r } :g { ( 1 ) :p :o }", 2),
        (":g { :s :p :o ~ } { :s :p :o, :o ~ :r ~}", 2),
        (":g { :s :p 1. } @prefix : <urn:b> . :g { :s :p 1.}", 3),
        ("prefix graph: <urn:g> graph:a { graph:b graph:c graph:d } graph:a a graph:e .", 2),
        ("@prefix g: <urn:g> . g:a a g:b . g: { } G: a g:c .", 1),
    ] {
        let statement = statement.replace("\\t", "\t").replace("\\n", "\n");
        let text = format!("{PREFIXES}PREFIX G: <urn:G> {statement}");
        assert!(reads_trig(text.as_bytes(), None), "{statement}");
        let read = fast_trig(text.as_bytes(), None).unwrap();
        assert_eq!(read.len(), graphs, "{statement}");
        assert!(read[0].0.is_none() && read[1..].iter().all(|graph| !graph.1.is_empty()));
    }
    let relative = b"<g> { <#s> <p> <../o> } GRAPH <g> { <> <p> <o> BASE <http://b/> }";
    assert!(!reads_trig(relative, Some("http://base/x/y")));
    let relative = b"<g> { <#s> <p> <../o> } BASE <http://b/> GRAPH <g> { <> <p> <o> }";
    assert!(reads_trig(relative, Some("http://base/x/y")));
    assert_eq!(
        fast_trig(relative, Some("http://base/x/y")).unwrap().len(),
        3
    );
}

/// `oxttl` refuses all of these but the last.
#[test]
fn wrong_graphs_are_left_to_oxttl() {
    for statement in [
        "{",
        "}",
        "{ :s :p :o",
        "{ :s :p :o ",
        "{ :s :p :o . . }",
        "{ . }",
        "{ :s }",
        "{ :s :p }",
        "{ [] }",
        "{ :s :p :o } .",
        "{ :s :p :o ] }",
        "{ :g { :s :p :o } }",
        "{ GRAPH :g { :s :p :o } }",
        "{ graph :p :o }",
        "{ PREFIX a: <urn:a> }",
        "{ @prefix a: <urn:a> . }",
        "{ :s :p :o @base <urn:a> . }",
        "{| :s :p :o |}",
        ":g {| :s :p :o |}",
        ":g { :s :p :o |}",
        ":g :s :p :o .",
        ":g . { :s :p :o }",
        "unknown:g { :s :p :o }",
        "<relative> { :s :p :o }",
        "\"g\" { :s :p :o }",
        "a { :s :p :o }",
        "() { :s :p :o }",
        "[ :p :o ] { :s :p :o }",
        "<< :s :p :o >> { :s :p :o }",
        "GRAPH { :s :p :o }",
        "GRAPH :g",
        "GRAPH :g :s :p :o .",
        "GRAPH :g :s :p :o }",
        "GRAPH [ :p :o ] { :s :p :o }",
        "GRAPH ( 1 ) { :s :p :o }",
        "GRAPH GRAPH :g { :s :p :o }",
        "GRAPHS :g { :s :p :o }",
        "@graph :g { :s :p :o }",
        "[ :p :o ] }",
        "[ :p :o } .",
        ":s :p :o }",
        ":s :p :o ; }",
        ":s :p :o ~ }",
        ":s :p ( 1 } ) .",
        "{ << :s :p :o >> }",
    ] {
        let text = format!("{PREFIXES}{statement}");
        assert!(!reads_trig(text.as_bytes(), None), "{statement}");
        assert!(
            reference_trig(text.as_bytes(), None).is_err(),
            "{statement}"
        );
        assert!(!reads_statement(statement), "{statement}");
    }
    // A graph is not Turtle.
    for statement in ["{ :s :p :o }", ":g { :s :p :o }", "GRAPH :g { }", "[] { }"] {
        assert!(!reads_statement(statement), "{statement}");
    }
    let rare = format!("{PREFIXES}GRAPH[]{{ :s :p :o }}");
    assert!(!reads_trig(rare.as_bytes(), None));
    assert!(reference_trig(rare.as_bytes(), None).is_ok());
}

/// Documents that both the grammar and `oxttl` accept, but which are too rare to be read here, or
/// where only one of them accepts.
#[test]
fn rare_documents_are_left_to_oxttl() {
    for (statement, accepted) in [
        (":s :p \"a\" @en .", true),
        (":s :p \"a\"# note\n^^x:t .", true),
        ("version\"1.2\"", true),
        // Its label ends before the first of two dots.
        ("_:a..b :p :o .", false),
        // The second block gets the reifier of the first one, or of a triple inside of it.
        (":s :p :o ~ :r {| :q 1 |} {| :q 2 |} .", true),
        (":s :p :o ~ :r {| :q 1 ~ :a ~ :b |} {| :q 2 |} .", true),
        // It loses the end of the name.
        (":s :p :a\\~b.", false),
    ] {
        assert!(!reads_statement(statement), "{statement}");
        let text = format!("{PREFIXES}{statement}");
        assert_eq!(
            reference(text.as_bytes(), None).is_ok(),
            accepted,
            "{statement}"
        );
    }
    // A byte that is not UTF-8 does no harm in a comment.
    assert!(!reads(b"#\xFF\n<urn:s> <urn:p> <urn:o> .", None));
    assert!(reference(b"#\xFF\n<urn:s> <urn:p> <urn:o> .", None).is_ok());
}

/// The grammar allows them, but `oxttl` refuses them.
#[test]
fn two_forms_are_only_read_here() {
    for (statement, other) in [
        (":s :p :o ~ [] .", ":s :p :o ~ ."),
        (":s :p :o ~[\t\r\n]~ [ ], 1 .", ":s :p :o ~ ~ , 1 ."),
        (
            ":s :p :o ~ [ ] {| :q 1 |} ; :q 2 .",
            ":s :p :o {| :q 1 |} ; :q 2 .",
        ),
        ("<< :s :p :o ~ [] >> :q :r .", "<< :s :p :o >> :q :r ."),
        (
            ":s :p <<( :a :b \"\"\"c\n\"d\"\\t\"\"\"@en )>> .",
            ":s :p <<( :a :b \"c\\n\\\"d\\\"\\t\"@en )>> .",
        ),
        (
            "<< :s :p '''o''' >> :q <<( :a :b ''''''^^x:t )>> .",
            "<< :s :p 'o' >> :q <<( :a :b ''^^x:t )>> .",
        ),
    ] {
        assert!(reads_statement(statement), "{statement}");
        let [text, other] = [statement, other].map(|text| format!("{PREFIXES}{text}"));
        assert!(reference(text.as_bytes(), None).is_err(), "{statement}");
        assert_eq!(
            canonical(&fast(text.as_bytes(), None).unwrap()),
            canonical(&reference(other.as_bytes(), None).unwrap()),
            "{statement}"
        );
        let block = format!("{PREFIXES}:g {{ {} }}", statement.trim_end_matches(" ."));
        assert!(reads_trig(block.as_bytes(), None), "{block}");
    }
    for statement in [
        ":s :p :o ~ [ :q 1 ] .",
        "<< :s :p :o ~ [ :q 1 ] >> :q :r .",
        ":s :p :o ~ [ .",
        ":s :p :o ~ [] [] .",
        ":s :p :o ~ () .",
        ":s :p <<( :a :b \"\"\"c\"\" )>> .",
        ":s :p <<( \"\"\"a\"\"\" :b :c )>> .",
    ] {
        assert!(!reads_statement(statement), "{statement}");
    }
}

/// Every level uses stack, and `oxttl` needs none for them.
#[test]
fn nesting_is_limited() {
    for (open, inside, close) in [
        ("[ :p ", "1", "]"),
        ("( ", "1", ")"),
        ("<< :s :p ", "1", ">>"),
        ("<<( :s :p ", "1", ")>>"),
        (":o {| :p ", ":o", "|}"),
    ] {
        let document = |depth| {
            format!(
                ":s :p {}{inside}{} .",
                open.repeat(depth),
                close.repeat(depth)
            )
        };
        assert!(reads_statement(&document(super::MAX_NESTING)), "{open}");
        assert!(
            !reads_statement(&document(super::MAX_NESTING + 1)),
            "{open}"
        );
        assert!(!reads_statement(&document(100_000)), "{open}");
    }
}

/// The dictionary splits an IRI at its last slash or number sign. A name must be found however it
/// was written.
#[test]
fn names_and_iris_give_the_same_terms() {
    let prefixes = [
        "http://a/",
        "http://a",
        "http://a/b#",
        "http://a/b",
        "urn:x:",
        "urn:",
        "http://",
        "http:",
        "http://a//",
        "file:///",
        "http://a?q=/",
        "http://a/b#c/",
        "http://a:8",
        "http://a#",
        "http://a@",
    ];
    for prefix in prefixes {
        for local in [
            "",
            "b",
            "b.c",
            "b:c",
            ":",
            "%2F",
            "\\/b",
            "b\\/c\\#d",
            "b\\?c",
            "\\@b",
            "b\\%2F",
            "é",
        ] {
            let iri = format!("{prefix}{}", local.replace('\\', ""));
            let text = format!("PREFIX p: <{prefix}> p:{local} <urn:p> <{iri}> .");
            let (mut dict, mut rows) = (Dict::new(), Vec::new());
            let read = super::parse(text.as_bytes(), None, &mut dict, &mut rows).is_some();
            assert_eq!(read, reference(text.as_bytes(), None).is_ok(), "{text}");
            if read {
                assert_eq!(rows[0][0], rows[0][2], "{text}");
                assert_eq!(
                    dict.term(rows[0][0]),
                    Term::NamedNode(oxrdf::NamedNode::new(iri).unwrap())
                );
            }
        }
    }
}

/// Anonymous nodes of two chunks must not become one when their dictionaries are merged.
#[test]
fn anonymous_nodes_have_random_labels() {
    let text = "<urn:s> <urn:p> [], [], ( 1 ) .";
    let mut labels = std::collections::HashSet::new();
    for _ in 0..20 {
        for row in fast(text.as_bytes(), None).unwrap() {
            labels.extend(
                row.into_iter()
                    .filter(|term| term.is_blank_node())
                    .map(|term| term.to_string()),
            );
        }
    }
    assert_eq!(labels.len(), 60);
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }

    fn pick<'a>(&mut self, options: &[&'a str]) -> &'a str {
        options[self.below(options.len())]
    }
}

/// Writes random documents, most of which are valid.
struct Writer {
    random: Random,
    text: String,
    trig: bool,
}

impl Writer {
    fn token(&mut self, token: &str) {
        self.text.push_str(token);
        let space = self.random.pick(&[
            " ",
            " ",
            " ",
            " ",
            " ",
            "",
            "\n",
            "\t",
            "\r\n",
            "\r",
            " # note .\n",
            "# \"\r",
        ]);
        self.text.push_str(space);
    }

    fn any(&mut self, options: &[&str]) {
        let token = self.random.pick(options);
        self.token(token);
    }

    fn iri(&mut self) {
        if self.random.below(40) == 0 {
            return self.any(&[
                "<rel>",
                "<#rel>",
                "<>",
                "<//h/i>",
                ":\u{FFFD}",
                ":-",
                "x:a b",
                ":a\\~b.",
            ]);
        }
        self.any(&[
            ":a",
            ":b",
            "x:c",
            "x:",
            ":",
            "<urn:a>",
            "<http://a/b>",
            "<http://a/../c#d>",
            ":a.b",
            ":a..b",
            ":1",
            ":a:b",
            ":a%2Fb",
            ":a\\/b",
            ":a\\~",
            ":\\#",
            ":é",
            ":a\u{B7}",
            "é.1-:c",
            "<http://é/\\u00e9>",
            ":_-",
            "x:a-1",
            "prefix:a",
            "base:b",
            "a:a",
            "true:b",
            ":a\\.",
        ]);
    }

    fn label(&mut self) {
        self.any(&["_:a", "_:b.c", "_:1", "_:é", "_:a-", "_:b0", "[]", "[ ]"]);
    }

    fn literal(&mut self) {
        self.any(&[
            "1",
            "-1",
            "+1.5",
            ".5",
            "1e5",
            "1.e5",
            "-1.5E-3",
            "true",
            "false",
            "\"a\"",
            "'b'",
            "\"\"",
            "''",
            "\"a\\n\"",
            "\"\"\"a\n\"b\"\"\"",
            "'''c'''",
            "\"a\"@en",
            "'a'@EN-gb",
            "\"a\"@ar--rtl",
            "\"1\"^^x:t",
            "\"1\"^^<urn:t>",
            "\"\\u00e9é\"",
            "\"a\"@zh-Hant-TW",
            "\"1\"^^:a.b",
            "\"it's # . ;\"",
            "\"\\\\\"",
            "00",
            "1.0",
        ]);
    }

    fn verb(&mut self) {
        if self.random.below(4) == 0 {
            self.token("a");
        } else {
            self.iri();
        }
    }

    /// `inner` terms may stand in a triple term, and `reified` triples in others.
    fn term(&mut self, depth: usize, inner: bool, reified: bool) {
        match self.random.below(if depth == 0 { 6 } else { 11 }) {
            0..=2 => self.iri(),
            3 => self.label(),
            4 | 5 => self.literal(),
            6 | 7 if !inner => {
                self.token("[");
                self.predicates(depth - 1);
                self.token("]");
            }
            8 if !inner => {
                self.token("(");
                for _ in 0..self.random.below(4) {
                    self.term(depth - 1, false, true);
                }
                self.token(")");
            }
            9 if reified => self.reified(depth - 1),
            _ => {
                self.token("<<(");
                self.triple(depth - 1, false);
                self.token(")>>");
            }
        }
    }

    fn triple(&mut self, depth: usize, reified: bool) {
        match self.random.below(4) {
            0 => self.label(),
            1 if reified && depth > 0 => self.reified(depth - 1),
            _ => self.iri(),
        }
        self.verb();
        self.term(depth, true, reified);
    }

    fn reified(&mut self, depth: usize) {
        self.token("<<");
        self.triple(depth, true);
        if self.random.below(3) == 0 {
            self.reifier();
        }
        self.token(">>");
    }

    fn reifier(&mut self) {
        self.token("~");
        match self.random.below(3) {
            0 => self.iri(),
            1 => self.any(&["_:r", "_:r2", "[]", "[ ]"]),
            _ => {}
        }
    }

    fn predicates(&mut self, depth: usize) {
        loop {
            self.verb();
            loop {
                self.term(depth, false, true);
                while self.random.below(8) == 0 {
                    if self.random.below(2) == 0 {
                        self.reifier();
                    } else if depth > 0 {
                        self.token("{|");
                        self.predicates(depth - 1);
                        self.token("|}");
                    }
                }
                if self.random.below(4) > 0 {
                    break;
                }
                self.token(",");
            }
            if self.random.below(3) > 0 {
                break;
            }
            self.any(&[";", ";", ";;"]);
        }
        if self.random.below(6) == 0 {
            self.token(";");
        }
    }

    fn statement(&mut self) {
        match self.random.below(12) {
            0 => self.any(&[
                "@prefix x: <http://new/> .",
                "PREFIX x:<urn:n:>",
                "prefix é.1-: <http://é/#>",
                "@base <http://b/c/> .",
                "BASE <d/>",
                "base <http://b/#>",
                "@prefix : <rel/> .",
                "@prefix a:<http://>.",
                "PREFIX true: <urn:>",
                "@prefix prefix: <urn:a/> .",
                "@base <http://b/c/>.",
                "PREFIX base: <http:>",
                "VERSION '1.2'",
                "@version \"1.2\" .",
            ]),
            1..=4 if self.trig => self.graph(),
            _ => {
                self.triples();
                self.token(".");
            }
        }
    }

    fn graph(&mut self) {
        if self.random.below(3) == 0 {
            self.any(&["GRAPH ", "graph\n", "Graph#\n"]);
            self.graph_name();
        } else if self.random.below(4) > 0 {
            self.graph_name();
        }
        self.token("{");
        for _ in 0..self.random.below(4) {
            self.triples();
            self.token(".");
        }
        if self.random.below(2) == 0 {
            self.triples();
        }
        self.token("}");
    }

    fn graph_name(&mut self) {
        match self.random.below(4) {
            0 => self.iri(),
            1 => self.label(),
            _ => self.any(&[":g", "<urn:g>", "_:g"]),
        }
    }

    /// The triples of a subject.
    fn triples(&mut self) {
        match self.random.below(11) {
            0 => {
                self.token("[");
                self.predicates(2);
                self.token("]");
                if self.random.below(2) == 0 {
                    self.predicates(2);
                }
            }
            1 => {
                self.reified(1);
                if self.random.below(2) == 0 {
                    self.predicates(2);
                }
            }
            kind => {
                match kind {
                    2 => {
                        self.token("(");
                        self.term(1, false, true);
                        self.token(")");
                    }
                    3 | 4 => self.label(),
                    _ => self.iri(),
                }
                self.predicates(2);
            }
        }
    }
}

/// Changes a few places of `text`, so that most errors are near something valid.
fn damage(random: &mut Random, text: &mut Vec<u8>) {
    const PIECES: &str =
        " \n\r\t.,;:_-+0159eEaPx~@#%\\/\"'<>()[]{}|^u\u{D7}\u{B7}é\u{FEFF}\u{FFFF}";
    let pieces: Vec<char> = PIECES.chars().collect();
    for _ in 0..1 + random.below(2) {
        let at = random.below(text.len() + 1);
        let mut end = at;
        if random.below(2) == 0 {
            end = text.len().min(at + 1 + random.below(3));
        }
        let mut piece = String::new();
        for _ in 0..random.below(3) {
            piece.push(pieces[random.below(pieces.len())]);
        }
        if random.below(8) == 0 {
            // Or a part of the document itself.
            let from = random.below(text.len() + 1);
            let copy = text[from..text.len().min(from + random.below(12))].to_vec();
            text.splice(at..end, copy);
        } else {
            text.splice(at..end, piece.into_bytes());
        }
    }
}

#[test]
fn random_documents_are_read_as_oxttl_reads_them() {
    random_documents(false);
}

#[test]
fn random_graphs_are_read_as_oxttl_reads_them() {
    random_documents(true);
}

fn random_documents(trig: bool) {
    let reads = if trig { reads_trig } else { reads };
    let is_valid = |text: &[u8], base| {
        if trig {
            reference_trig(&for_oxttl(text), base).is_ok()
        } else {
            reference(&for_oxttl(text), base).is_ok()
        }
    };
    let runs = std::env::var("TTL_FUZZ_RUNS").map_or(20_000, |runs| runs.parse().unwrap());
    let runs = if cfg!(miri) { 20 } else { runs };
    let seed = std::env::var("TTL_FUZZ_SEED").map_or(1, |seed| seed.parse().unwrap());
    let mut writer = Writer {
        random: Random(seed),
        text: String::new(),
        trig,
    };
    let (mut read, mut valid, mut damaged_read, mut damaged_valid) = (0, 0, 0, 0);
    for _ in 0..runs {
        writer.text.clear();
        writer.text.push_str(PREFIXES);
        writer.text.push_str(
            "PREFIX prefix: <urn:x> PREFIX base: <urn:x> PREFIX a: <urn:x> PREFIX true: <urn:x>\n",
        );
        for _ in 0..1 + writer.random.below(4) {
            writer.statement();
        }
        let base = (writer.random.below(4) > 0).then_some("http://base/a/b?c#d");
        let mut text = writer.text.clone().into_bytes();
        read += usize::from(reads(&text, base));
        valid += usize::from(is_valid(&text, base));
        damage(&mut writer.random, &mut text);
        damaged_read += usize::from(reads(&text, base));
        damaged_valid += usize::from(is_valid(&text, base));
    }
    println!(
        "{read} of {valid} valid documents, and {damaged_read} of {damaged_valid} after damage"
    );
    // Some are left to `oxttl`, but not many.
    assert!(read * 10 > valid * 9 && damaged_read * 10 >= damaged_valid * 9);
    assert!(
        cfg!(miri)
            || valid > runs * 2 / 5 && damaged_valid > runs / 12 && damaged_valid < valid / 2
    );
}
