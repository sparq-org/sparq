//! Compares the reader with `oxrdfxml`. Where it reads a document at all, `oxrdfxml` has to accept
//! the document and to read the same triples from it.

use super::Parser;
#[cfg(feature = "parallel")]
use super::{parse_parts, MAX_START};
use crate::dict::{Dict, Id};
use oxrdf::{NamedOrBlankNode, Term};
use std::collections::HashMap;

/// How a document was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    /// All of it by this reader.
    Here,
    /// Some elements by `oxrdfxml`.
    InPart,
    Declined,
}

/// The triples that this reader reads from `text`, unless it declines.
fn fast(text: &[u8], base: Option<&str>, hand_over: bool) -> Option<Vec<[Term; 3]>> {
    let (mut dict, mut rows) = (Dict::new(), Vec::new());
    let mut parser = Parser::new(text, base, &mut dict, &mut rows)?;
    if !hand_over {
        parser.handed_over = 0;
    }
    parser.document()?;
    for id in 1..=dict.len() as Id {
        let term = dict.term(id);
        assert!(
            term.is_triple() || dict.lookup(&term) == id,
            "a query for {term} does not find it"
        );
    }
    Some(terms(&dict, &rows))
}

/// The triples that it reads with several numbers of parts, where it can divide the document.
#[cfg(feature = "parallel")]
fn divided(text: &[u8], base: Option<&str>) -> Vec<Vec<[Term; 3]>> {
    let partials = [2, 5, text.len() / 20]
        .into_iter()
        .filter_map(|parts| parse_parts(text, base, parts.max(1)));
    let rows = partials.map(|partials| {
        let rows = partials.iter().flat_map(|(dict, rows)| terms(dict, rows));
        rows.collect()
    });
    rows.collect()
}

#[cfg(not(feature = "parallel"))]
fn divided(_: &[u8], _: Option<&str>) -> Vec<Vec<[Term; 3]>> {
    Vec::new()
}

fn terms(dict: &Dict, rows: &[[Id; 3]]) -> Vec<[Term; 3]> {
    rows.iter().map(|row| row.map(|id| dict.term(id))).collect()
}

/// The triples that `oxrdfxml` reads from it.
fn reference(text: &[u8], base: Option<&str>) -> Result<Vec<[Term; 3]>, String> {
    crate::rdfxml_triples(text, base)?
        .map(|triple| triple.map(|t| [t.subject.into(), t.predicate.into(), t.object]))
        .collect()
}

/// Random labels are long, and no document here has such a label itself.
fn is_anonymous(label: &str) -> bool {
    label.len() > 20 && label.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The triples in an order and with names of anonymous nodes that do not depend on the parser. Such
/// a node is named after the triples that it is the subject of, which only lead to nodes further
/// inside.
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
                let object = name(&triple.object, rows);
                format!("<<{subject} {} {object}>>", triple.predicate)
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

/// Reads `text`. If that works, `oxrdfxml` must agree.
#[track_caller]
fn read(text: &str, base: Option<&str>) -> Read {
    read_and_divide(text, base).0
}

/// [`read`], and whether the document can be divided.
#[track_caller]
fn read_and_divide(text: &str, base: Option<&str>) -> (Read, bool) {
    let (alone, together) = (
        fast(text.as_bytes(), base, false),
        fast(text.as_bytes(), base, true),
    );
    let divided = divided(text.as_bytes(), base);
    let expected = reference(text.as_bytes(), base);
    for rows in alone.iter().chain(&together).chain(&divided) {
        match &expected {
            Ok(expected) => assert_eq!(canonical(rows), canonical(expected), "{text}\n{text:?}"),
            Err(error) => {
                panic!("read a document that oxrdfxml refuses with {error}: {text}\n{text:?}")
            }
        }
    }
    assert!(
        together.is_some() || divided.is_empty(),
        "read only in parts: {text}"
    );
    let read = match (alone, together) {
        (Some(_), None) => panic!("read only without oxrdfxml: {text}"),
        (Some(_), _) => Read::Here,
        (_, Some(_)) => Read::InPart,
        _ => Read::Declined,
    };
    (read, !divided.is_empty())
}

const ROOT: &str = "rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" \
    xmlns=\"http://a/b/\" xmlns:x='http://x/y#' xmlns:h=\"http://host\" xml:base=\"http://b/c/d#e\"";

/// Reads `content` inside of a root element with a few namespaces.
#[track_caller]
fn read_content(content: &str) -> Read {
    read(&format!("<{ROOT}>{content}</rdf:RDF>"), None)
}

// ---- Single documents ----

#[test]
fn ordinary_documents_are_read_here() {
    for content in [
        "",
        " \t\r\n<!-- a - b --><?a b?>",
        "<C/><x:C /><rdf:Description\n/><rdf:Bag></rdf:Bag ><rdf:type/><rdf:_1/>",
        "<C rdf:about=\"\"/><C rdf:about='#'/><C rdf:about='#f'/><C rdf:about='e'/>",
        "<C rdf:about='http://a/b.c'/><C rdf:about='http://a/./b'/><C rdf:about='http://a/b/..'/>",
        "<C rdf:about='urn:a'/><C rdf:about='http://a'/><C rdf:about='http://a?b=c&amp;d#e'/>",
        "<C rdf:about='http://a/%20é'/><C rdf:about='&#x23;a'/>",
        "<C rdf:ID='a'/><C rdf:ID='b' rdf:type='t' x:p='v' rdf:value='a\nb'/>",
        "<C rdf:nodeID='a'/><C rdf:nodeID='a'/>",
        "<C about='a'/><C ID='c'/><C type='t'><p resource='b'/><p parseType='Resource'/></C>",
        "<C><p/><p></p><p>a</p><p> a </p><p> </p><p>&lt;&#65;&#x42;&amp;</p><p>a\r\nb</p></C>",
        "<C><p>a<!-- b -->c<![CDATA[<&d>]]>e</p></C>",
        "<C><p xml:lang='en'>a</p><p xml:lang='EN-us' x:q='b'/><p xml:lang=''>a</p></C>",
        "<C xml:lang='de'><p>a</p><p rdf:datatype='http://a/b#d'>1</p><p rdf:datatype='d'/></C>",
        "<C xml:lang='de'><p><C><p>b</p></C></p></C><C><p>c</p></C>",
        "<C><p rdf:datatype='http://www.w3.org/2001/XMLSchema#integer'>12</p></C>",
        "<C><p rdf:datatype='http://www.w3.org/2001/XMLSchema#string'>a</p></C>",
        "<C><rdf:li>a</rdf:li><rdf:li rdf:resource='b'/><rdf:_5/></C><C><rdf:li/></C>",
        "<C><rdf:li rdf:parseType='Resource'><rdf:li/><rdf:li/></rdf:li><rdf:li/></C>",
        "<C><p rdf:resource='a'/><p rdf:resource='#a'></p><p rdf:nodeID='a'> <!-- --> </p></C>",
        "<C><p x:q='v'/><p rdf:type='t'/><p rdf:nodeID='a' x:q='v' rdf:type='t'/></C>",
        "<C><p rdf:ID='a'>a</p><p rdf:ID='b'><C/></p><p rdf:ID='c' rdf:resource='r'/></C>",
        "<C><p rdf:ID='d' rdf:parseType='Resource'/><p rdf:ID='e' x:q='v'/></C>",
        "<C><p rdf:parseType='Collection'/><p rdf:parseType='Collection'> </p></C>",
        "<C><p rdf:parseType='Collection'><C/> <C rdf:about='a'/></p></C>",
        "<C><p rdf:parseType='Resource'><p rdf:parseType='Resource'><p>a</p> <p/></p></p></C>",
        "<C><p> <C/> <!-- a --></p></C>",
        "<C xmlns='http://c/'><p/></C><C/><C xmlns:x='http://c/'><x:p/></C><x:C/>",
        "<h:.c/><h:80/><x:é><x:ö>a</x:ö></x:é>",
        "<C xml:base='http://c/'><p rdf:resource='#a'/><p xml:base='d/' rdf:resource='e'/></C>",
        "<C xml:base='http://c/'><p xml:base='d/' /><p rdf:resource='e'/></C><C rdf:about='e'/>",
        "<C xml:space='preserve' xml:id='a' rdf:version='1.2'/>",
        "<C version='1.2'><p>&gt;&quot;&apos;</p></C>",
    ] {
        assert_eq!(read_content(content), Read::Here, "{content}");
    }
    let namespaces = &ROOT["rdf:RDF".len()..];
    let e = "<!DOCTYPE rdf:RDF [<!ENTITY e 'http://e/'> <!ENTITY e 'no'>]>\n";
    for text in [
        format!("\u{feff}<{ROOT}/>"),
        format!("\u{feff}<?xml version='1.0'?><{ROOT}/>"),
        format!("<?xml version=\"1.0\" encoding=\"utf-8\" standalone='no'?><{ROOT}></rdf:RDF >"),
        format!("<{ROOT}></rdf:RDF><!-- a -->\n<?a?><?1?>"),
        format!("<?xml-stylesheet href='a'?><!-- a --><{ROOT}/>"),
        format!("<?xml version='1.0'?>\n<?xml-stylesheet href='a'?>\n<{ROOT}/>"),
        format!("{e}<{ROOT} xmlns:y='&e;y#'><y:C rdf:about='&e;c' x:p='&e;'/></rdf:RDF>"),
        format!("{e}<{ROOT}><C><p>a &e;d</p></C></rdf:RDF>"),
        format!("<!DOCTYPE rdf:RDF>\n<C{namespaces}><p/></C>"),
        format!("<C{namespaces} rdf:about='a'/>"),
    ] {
        assert_eq!(read(&text, None), Read::Here, "{text}");
    }
    // The base of the document comes from outside.
    let root = ROOT.split(" xml:base").next().unwrap();
    let text =
        format!("<{root}><C rdf:about='a'/><C rdf:ID='a'/><C rdf:about='http://a/b'/></rdf:RDF>");
    assert_eq!(read(&text, Some("http://o/p?q#r")), Read::Here);
    assert_eq!(read(&text, None), Read::Declined);
}

/// `oxrdfxml` reads these elements, and this reader the others of the same document.
#[test]
fn rare_forms_are_handed_over() {
    for element in [
        "<C><p rdf:parseType='Literal'>a<b c='d'>&lt;</b><x:e/><!-- f --></p></C>",
        "<C><p rdf:parseType='other'/></C>",
        "<C rdf:about='é'><p rdf:annotation='a'>b</p><p rdf:annotationNodeID='a'>b</p></C>",
        "<C rdf:nodeID='é'/>",
        "<C x:p='a'x:q='b'/>",
        "<![CDATA[ ]]>",
        "<C xmlnsa='http://c/'/>",
        "<C xmla='b'/>",
        "<x:/>",
        "<x:b:c/>",
        "<C><p rdf:datatype='http://www.w3.org/1999/02/22-rdf-syntax-ns#langString'>a</p></C>",
        "<C><p rdf:datatype='http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString'>a</p></C>",
        // Parts of names that together mean something.
        "<C xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#l'><r:i/></C>",
        "<C xmlns:its='http://www.w3.org/2005/11/its' its:dir='rtl' xml:lang='ar'><p>a</p></C>",
        "<C><p><![CDATA[\r]]></p></C>",
        "<C x:q='>'><p rdf:parseType='Literal'>/></p></C>",
        "<C x:q=\"/'>\"><p rdf:parseType='Literal'><![CDATA[</C>]]><?a </C>?><!-- </C> --></p></C>",
    ] {
        assert_eq!(read_content(element), Read::InPart, "{element}");
        let among = format!("<C rdf:ID='a'/> {element}<C rdf:about='b'><p>\n</p></C>{element}<C/>");
        assert_eq!(read_content(&among), Read::InPart, "{among}");
    }
    // What the failed attempt leaves behind doesn't matter to the elements after it.
    let literal = "<p rdf:parseType='Literal'/>";
    let scopes = format!(
        "<C xmlns='http://c/' xmlns:x='http://d/' xml:base='http://c/' xml:lang='de'>{literal}</C>\
        <x:C rdf:about='e'><p>a</p></x:C>"
    );
    assert_eq!(read_content(&scopes), Read::InPart);
    // `oxrdfxml` has to see every `rdf:ID`.
    for id in ["rdf:ID='a'", "ID = 'a'", "\nID\t=\"a\"", "x:q='b'ID='a'"] {
        let element = format!("<C {id}>{literal}</C>");
        assert_eq!(read_content(&element), Read::Declined, "{element}");
    }
}

/// `oxrdfxml` reads these too, but an element can't be handed over without what is around it.
#[test]
fn rare_forms_between_elements_are_declined() {
    for content in ["<?xml version='1.0'?>", "<??>", "&#32;"] {
        let content = format!("<C/>{content}<C/>");
        assert_eq!(read_content(&content), Read::Declined, "{content}");
        let text = format!("<{ROOT}>{content}</rdf:RDF>");
        assert!(reference(text.as_bytes(), None).is_ok(), "{content}");
    }
}

/// Elements that nest deeply are left to `oxrdfxml`, which needs no stack for them.
#[test]
fn nesting_is_limited() {
    for (start, end) in [
        ("<C><p>", "</p></C>"),
        ("<C><p rdf:parseType='Collection'><C/>", "</p></C>"),
        ("<p rdf:parseType='Resource'>", "</p>"),
    ] {
        let nested = |depth: usize| {
            let (start, end) = (start.repeat(depth), end.repeat(depth));
            if start.starts_with("<C>") {
                format!("{start}<C><p/></C>{end}")
            } else {
                format!("<C>{start}<p/>{end}</C>")
            }
        };
        let most = super::MAX_NESTING - 1;
        assert_eq!(read_content(&nested(most)), Read::Here, "{start}");
        assert_eq!(read_content(&nested(most + 1)), Read::InPart, "{start}");
        let deep = format!("<{ROOT}>{}</rdf:RDF>", nested(20_000));
        assert!(fast(deep.as_bytes(), None, true).is_none(), "{start}");
    }
}

/// `oxrdfxml` refuses all of these.
#[test]
fn wrong_documents_are_declined() {
    for content in [
        "a",
        "<C>",
        "</C>",
        "<C></x:C>",
        "<C></CC>",
        "<C>a</C>",
        "<u:C/>",
        "<C u:p='a'/>",
        "<C x:p='a' x:p='b'/>",
        "<C x:p=a/>",
        "<C x:p/>",
        "<C x:p='&u;'/>",
        "<C x:p='&'/>",
        "<C><p>&u;</p></C>",
        "<C><p>&#0;</p></C>",
        "<C><p>&#xD800;</p></C>",
        "<C><p>&#+5;</p></C>",
        "<rdf:RDF/>",
        "<rdf:li/>",
        "<rdf:about/>",
        "<C><rdf:Description/></C>",
        "<C><rdf:resource/></C>",
        "<C rdf:li='a'/>",
        "<C rdf:bagID='a'/>",
        "<C rdf:ID='a'/><C rdf:ID='a'/>",
        "<C rdf:ID='a'><p rdf:ID='a'/></C>",
        "<C rdf:ID='1'/>",
        "<C rdf:nodeID='a:b'/>",
        "<C rdf:ID='a' rdf:about='b'/>",
        "<C rdf:nodeID='a' rdf:about='b'/>",
        "<C rdf:nodeID='a' rdf:ID='b'/>",
        "<C rdf:about='http://a b'/>",
        "<C rdf:about='http://a/%zz'/>",
        "<C rdf:about='http://a/&lt;b>'/>",
        "<C rdf:resource='a'/>",
        "<C rdf:datatype='a'/>",
        "<C rdf:parseType='Resource'/>",
        "<C><p rdf:about='a'/></C>",
        "<C><p rdf:resource='a' rdf:nodeID='b'/></C>",
        "<C><p rdf:resource='a' rdf:datatype='b'/></C>",
        "<C><p rdf:resource='a' rdf:parseType='Resource'/></C>",
        "<C><p x:q='a' rdf:parseType='Resource'/></C>",
        "<C><p rdf:type='a' rdf:parseType='Collection'/></C>",
        "<C><p rdf:datatype='a' rdf:parseType='Collection'/></C>",
        "<C><p rdf:resource='a'>b</p></C>",
        "<C><p rdf:resource='a'><C/></p></C>",
        "<C><p>a<C/></p></C>",
        "<C><p><C/>a</p></C>",
        "<C><p><C/><C/></p></C>",
        "<C><p rdf:datatype='a'><C/></p></C>",
        "<C><p rdf:parseType='Resource'>a</p></C>",
        "<C><p rdf:parseType='Collection'>a</p></C>",
        "<C xmlns=''/>",
        "<C xmlns:y='http://www.w3.org/XML/1998/namespace' y:lang='de'/>",
        "<C xml:lang='e_n'/>",
        "<C xml:base='http://a b'/>",
        "<C xmlns:h='http://h:80'><h:p/></C>",
        "<C><p><!-- a </p></C>",
        "<C><p><![CDATA[a</p></C>",
        "</rdf:RDF>a<rdf:RDF>",
    ] {
        let text = format!("<{ROOT}>{content}</rdf:RDF>");
        assert!(reference(text.as_bytes(), None).is_err(), "{content}");
        assert_eq!(read(&text, None), Read::Declined, "{content}");
    }
    for text in [
        String::new(),
        "<!-- a -->".to_owned(),
        format!("<{ROOT}>"),
        format!("<{ROOT}></rdf:RDF"),
        format!("<{ROOT} rdf:about='a'></rdf:RDF>"),
        format!("a<{ROOT}/>"),
        format!("<?xml version='1.0' encoding='latin1'?><{ROOT}/>"),
        format!("<?xml version='?>' encoding='utf-8'?><{ROOT}/>"),
    ] {
        assert!(reference(text.as_bytes(), None).is_err(), "{text}");
        assert_eq!(read(&text, None), Read::Declined, "{text}");
    }
    let start = format!("<{ROOT}><C><p>");
    let not_utf8 = [start.as_bytes(), b"\xff</p></C></rdf:RDF>"].concat();
    assert!(fast(&not_utf8, None, true).is_none());
}

/// Whether this reader takes a document with `count` times the same element without help.
fn is_read(start: &str, element: &str, count: usize) -> bool {
    let text = format!("{start}{}</rdf:RDF>", element.repeat(count));
    fast(text.as_bytes(), None, false).is_some()
}

/// An element that takes a long text from elsewhere in the document can stand there a few times.
/// Documents with many of them are left to `oxrdfxml`, whose own checks refuse them.
#[test]
fn text_from_elsewhere_is_counted() {
    // Both have some 50 kB of it.
    let few = 20;
    let many = 800;
    let long = "n".repeat(50_000);
    let language = "x".to_owned() + &"-abcdefgh".repeat(5_500);
    let namespace = format!("<{ROOT} xmlns:n='http://n/{long}'>");
    let base = ROOT.replace("http://b/c/d#e", &format!("http://b/{long}/"));
    let entity = format!("<!DOCTYPE a [<!ENTITY l 'http://l/{long}'>]><{ROOT}>");
    for (start, element) in [
        // Another namespace, so that the names have to be looked up again.
        (&namespace, "<C xmlns:m='http://m/'><n:p/></C>"),
        (&namespace, "<C xmlns:m='http://m/' n:p='a'/>"),
        (
            &format!("<{ROOT} xml:lang='{language}'>"),
            "<C><p>a</p></C>",
        ),
        (&format!("<{ROOT} xml:lang='{language}'>"), "<C x:p='a'/>"),
        (&format!("<{base}>"), "<C rdf:about='a'/>"),
        (&format!("<{base}>"), "<C rdf:about='#a'/>"),
        (&format!("<{base}>"), "<C xml:base='a/'/>"),
        (&format!("<{base}>"), "<C rdf:type='a'/>"),
        (&format!("<{base}>"), "<C><p rdf:resource='a'/></C>"),
        (&format!("<{base}>"), "<C><p rdf:datatype='a'/></C>"),
        (&entity, "<C rdf:about='&l;'/>"),
        (&entity, "<C x:p='&l;'/>"),
        (&entity, "<C><p>&l;</p></C>"),
        (&entity, "<C xmlns:l='&l;'/>"),
        (&entity, "<C xml:base='&l;'/>"),
    ] {
        assert!(is_read(start, element, few), "{element}");
        assert!(!is_read(start, element, many), "{element}");
    }
    // `oxrdfxml` gets the root element with each element that it reads.
    let handed_over = |count: usize| {
        let prefix = "n".repeat(10_000);
        let elements = "<C><p rdf:parseType='Literal'>a</p></C>".repeat(count);
        let text = format!("<{ROOT} xmlns:{prefix}='http://n/'>{elements}</rdf:RDF>");
        fast(text.as_bytes(), None, true).is_some()
    };
    assert!(handed_over(5));
    assert!(!handed_over(50));
}

/// Attributes and namespaces are searched one by one.
#[test]
fn many_names_are_left_to_oxrdfxml() {
    let attributes = |count: usize| {
        let attributes = (0..count).map(|i| format!(" x:p{i}='v'"));
        read_content(&format!("<C{}/>", attributes.collect::<String>()))
    };
    assert_eq!(attributes(super::MAX_NAMES), Read::Here);
    assert_eq!(attributes(super::MAX_NAMES + 1), Read::InPart);
    let namespaces = |count: usize| {
        let namespaces = (0..count).map(|i| format!(" xmlns:n{i}='http://n/{i}#'"));
        let namespaces: String = namespaces.collect();
        read_content(&format!("<C{namespaces}><n1:p xmlns:m='http://m/'/></C>"))
    };
    // Four are in the root element and one is `m`.
    assert_eq!(namespaces(super::MAX_NAMES - 5), Read::Here);
    assert_eq!(namespaces(super::MAX_NAMES - 4), Read::InPart);
}

/// Each time that namespaces change, the names are looked up again. That must not take longer for
/// all the names that the document had before.
#[test]
fn different_names_are_not_all_kept() {
    let names: String = (0..2 * super::MAX_KNOWN)
        .map(|i| format!("<C rdf:about='http://a/{i}/a' x:q{i}='a'><p{i}/></C>"))
        .collect();
    let text = format!("<{ROOT}>{names}</rdf:RDF>");
    let (mut dict, mut rows) = (Dict::new(), Vec::new());
    let mut parser = Parser::new(text.as_bytes(), None, &mut dict, &mut rows).unwrap();
    parser.document().unwrap();
    assert_eq!(parser.elements.len(), super::MAX_KNOWN);
    assert_eq!(parser.attributes.len(), super::MAX_KNOWN);
    assert_eq!(parser.known.len(), super::MAX_KNOWN);
    assert_eq!(rows.len(), 3 * 2 * super::MAX_KNOWN);
}

#[cfg(feature = "parallel")]
mod parts {
    use super::*;

    /// How many parts of a document with this content have triples, unless it isn't divided.
    #[track_caller]
    fn parts(content: &str, parts: usize) -> Option<usize> {
        let text = format!("<{ROOT}>{content}</rdf:RDF>");
        let read = parse_parts(text.as_bytes(), None, parts)?;
        let rows = read.iter().flat_map(|(dict, rows)| terms(dict, rows));
        let expected = reference(text.as_bytes(), None).unwrap();
        assert_eq!(canonical(&rows.collect::<Vec<_>>()), canonical(&expected));
        Some(read.iter().filter(|(_, rows)| !rows.is_empty()).count())
    }

    fn elements(between: &str) -> String {
        let elements = (0..40).map(|i| {
            format!("{between}<C rdf:about='{i}'>\n    <p>\n    <C rdf:nodeID='a'/></p></C>")
        });
        elements.collect()
    }

    #[test]
    fn a_document_is_divided_between_elements() {
        for between in ["\n  ", "\r\n\t", "\n", "", " ", "\n  <!-- a -->\n  "] {
            assert_eq!(parts(&elements(between), 4), Some(4), "{between:?}");
        }
        for content in ["", "<C/>", "\n<C/>\n"] {
            assert_eq!(parts(content, 4), None, "{content:?}");
        }
        // All that a part needs from the start of the document.
        let scope = elements("\n").replace("<C/>", "<C rdf:about='b' x:p='&e;'>");
        let text = format!(
            "<!DOCTYPE a [<!ENTITY e 'f'>]><{ROOT} xml:lang='de'>{scope}\
            <C><p rdf:parseType='Literal'>&e;</p></C></rdf:RDF>"
        );
        assert_eq!(
            read_and_divide(&text, Some("http://o/")),
            (Read::InPart, true)
        );
    }

    /// Where a part seems to start is not always between two elements of the root element. Then the
    /// part before it goes on.
    #[test]
    fn wrong_places_are_repaired() {
        let inside = "\n<C>\n<p>\n<C>\n<p>\n<C/>\n</p>\n</C>\n</p>\n</C>".repeat(20);
        let comments = "\n<C/>\n<!--\n<C/>\n<x:C/>\n<C/>\n-->".repeat(30);
        for count in [2, 3, 5, 8, 13, 20] {
            assert!(parts(&inside, count).is_some(), "{count}");
            assert!(parts(&comments, count).is_some(), "{count}");
        }
        // Elements and comments that are longer than some parts.
        let element = "<C>".to_owned() + &"\n<p>a</p>".repeat(40) + "</C>";
        let nodes = "\n<C/>".repeat(40);
        let collection = format!("<C><p rdf:parseType='Collection'>{nodes}</p></C>");
        let comment = format!("<!--{nodes} -->");
        for long in [element, collection, comment] {
            let content = format!("\n<C/>\n<C/>{long}\n<C/>{long}\n<C/>{long}");
            for count in [2, 3, 5, 8, 13, 20, 30] {
                assert!(parts(&content, count).is_some(), "{count}");
            }
        }
        // A part that comes to the end of the document may not see what follows.
        let element = "\n<C/>\n<C/>\n<C>".to_owned() + &"\n<p>a</p>".repeat(50) + "</C>";
        for count in 0..30 {
            let after = "\n<p>a</p>".repeat(count);
            let text = format!("<{ROOT}>{element}</rdf:RDF>{after}");
            for count in 2..30 {
                let read = parse_parts(text.as_bytes(), None, count);
                assert!(read.is_none() || after.is_empty(), "{count}: {text}");
            }
        }
        // The document ends before the last parts start.
        let comment = format!("<!--{} -->", elements("\n"));
        let text = format!("<{ROOT}>{}</rdf:RDF>{comment}", elements("\n"));
        assert_eq!(read_and_divide(&text, None), (Read::Here, true));
        // It goes on after its end, where no part before looks.
        let text = format!("<{ROOT}>{}</rdf:RDF>{comment}<C/>", elements("\n"));
        assert_eq!(read_and_divide(&text, None), (Read::Declined, false));
        let text = format!("<{ROOT}>{}</rdf:RDF>{}", elements("\n"), elements("\n"));
        assert_eq!(read_and_divide(&text, None), (Read::Declined, false));
    }

    #[test]
    fn an_id_counts_once_in_all_parts() {
        let ids = |last: &str| {
            let ids = (0..20).map(|i| format!("\n<C rdf:ID='a{i}'/>"));
            ids.collect::<String>() + &format!("\n<C rdf:ID='{last}'/>")
        };
        assert_eq!(parts(&ids("b"), 4), Some(4));
        let text = format!("<{ROOT}>{}</rdf:RDF>", ids("a0"));
        assert_eq!(read_and_divide(&text, None), (Read::Declined, false));
    }

    /// Together, the parts may take no more text from elsewhere than the whole document.
    #[test]
    fn parts_share_the_limits() {
        let divided = |attribute: &str, count: usize| {
            let start = ROOT.split(" xml:base").next().unwrap();
            let elements = "\n<C rdf:about='http://a/b/c' rdf:type='a'/>".repeat(count);
            let text = format!("<{start} {attribute}>{elements}</rdf:RDF>");
            parse_parts(text.as_bytes(), Some("http://o/"), 10).is_some()
        };
        let long = "n".repeat(MAX_START / 3);
        let longer = "n".repeat(MAX_START / 2);
        let base = format!("xml:base='http://b/{long}/'");
        assert!(divided(&base, 100));
        assert!(!divided(&base, 1_000));
        assert!(divided(&format!("xmlns:n='http://n/{long}'"), 1_000));
        // Each part has a copy of the start, and of what it stands for.
        assert!(!divided(&format!("xml:base='http://b/{longer}/'"), 100));
        assert!(!divided(&format!("xmlns:n='http://n/{longer}'"), 100));
    }

    /// The loaders divide a large document, and the triples are the same.
    #[test]
    fn large_documents_load_in_parts() {
        let elements: String = (0..30_000)
            .map(|i| format!("\n  <C rdf:about='{i}'><p>a{i}</p><p><C/></p></C>"))
            .collect();
        let good = format!("<{ROOT}>{elements}\n</rdf:RDF>");
        let (dict, rows) = crate::parse_rdfxml(good.as_bytes(), None).unwrap();
        assert_eq!(rows.len(), 4 * 30_000);
        let expected = reference(good.as_bytes(), None).unwrap();
        assert_eq!(canonical(&terms(&dict, &rows)), canonical(&expected));
        let (mut dict, mut rows) = (Dict::new(), Vec::new());
        super::super::parse(good.as_bytes(), None, &mut dict, &mut rows).unwrap();
        assert_eq!(rows.len(), 4 * 30_000);

        let bad = format!("<{ROOT}>{elements}\n<C>a</C></rdf:RDF>");
        let error = crate::parse_rdfxml(bad.as_bytes(), None).err();
        assert!(error.is_some());
        assert_eq!(error, reference(bad.as_bytes(), None).err());
    }
}

// ---- Random documents ----

/// SplitMix64.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    fn percent(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

const SPACE: &[&str] = &[
    "",
    "",
    "",
    " ",
    "\n  ",
    "\r\n",
    "\t",
    "<!-- <a> & -->",
    "<?a <b>?>",
    "<?xml-a?>",
];
const CLASSES: &[&str] = &[
    "rdf:Description",
    "rdf:Description",
    "C",
    "x:C",
    "rdf:Bag",
    "h:c",
    "h:.c",
];
const OTHER_CLASSES: &[&str] = &[
    "rdf:li", "rdf:RDF", "rdf:ID", "u:C", "é", "x:é", "xml:a", "a:b:c", "xmlfoo",
];
const PROPERTIES: &[&str] = &[
    "p",
    "x:p",
    "rdf:value",
    "rdf:li",
    "rdf:_1",
    "rdf:type",
    "h:-p",
    "x:p.q-r_9",
    "x:é",
];
const OTHER_PROPERTIES: &[&str] = &[
    "rdf:Description",
    "rdf:about",
    "u:p",
    "é",
    "h:é",
    "x:\u{ffff}",
    "x:p\u{85}",
    "rdf:version",
    "rdf:annotation",
];
const IRIS: &[&str] = &[
    "http://a/b/c",
    "http://a/b#c",
    "http://a/b/",
    "http://a",
    "#f",
    "#",
    "",
    "e",
    "e/f?g#h",
    "../e",
    "/e",
    "//e/f",
    "http://a/./b/../c",
    "http://a/b/.",
    "http://a/b/..",
    "http://a/b/.c",
    "urn:a:b",
    "mailto:a@b",
    "&e;c",
    "http://a/?b=c&amp;d",
    "http://a/b%20c",
    "http://a/é",
    "?q",
    "http://a/b/c:d",
    "HTTP://A/b",
    "http://a//c",
    "http:/a/b",
    "http:a",
    "&#x23;f",
    "a/./b",
    "http://a/b#c/d",
];
const OTHER_IRIS: &[&str] = &[
    "http://a b",
    "http://a/<b>",
    "%",
    "http://a/%zz",
    ":",
    "&u;",
    "a&b",
    "http://[a",
    "a\nb",
    "\u{ffff}",
];
const VALUES: &[&str] = &[
    "",
    "v",
    " v ",
    "a b",
    "&lt;&gt;&amp;&quot;&apos;",
    "é\u{1f600}",
    "&#65;&#x42;&#xe9;",
    "&e;",
    "&e;&f;x",
    "]]>",
    "a\n\tb",
    "a\r\nb\rc",
    "&#10;&#13;&#9;",
    "12",
    "1.5",
    ">",
];
const OTHER_VALUES: &[&str] = &[
    "&",
    "&;",
    "&u;",
    "&#;",
    "&#0;",
    "&#x;",
    "&#xd800;",
    "&#X41;",
    "&#+5;",
    "&#99999999999;",
    "&amp",
    "\u{0}",
];
const LANGUAGES: &[&str] = &["en", "en-US", "de", "", "x-a", "zh-Hans-CN"];
const OTHER_LANGUAGES: &[&str] = &["e_n", "toolonglanguage", "&e;", "en--ltr", " en", "é"];
const NAMES: &[&str] = &["a", "b", "c", "a.b", "_", "a-1"];
const OTHER_NAMES: &[&str] = &["1", "a:b", "é", "", "a b", "&e;", ".a"];
const NAMESPACES: &[&str] = &[
    "xmlns:x='http://x/other/'",
    "xmlns=\"http://new/\"",
    "xmlns:h=\"http://h#\"",
    "xmlns:x=\"&e;\"",
    "xmlns:h='urn:h:'",
    "xmlns:n='http://n/'",
    "xmlns:x='http://x/%20#'",
];
const OTHER_NAMESPACES: &[&str] = &[
    "xmlns=''",
    "xmlns:x=''",
    "xmlns:x='http://x y/'",
    "xmlns:h='http://h:80'",
    "xmlns:x='relative#'",
    "xmlns:xml='http://x/'",
    "xmlns:x='http://www.w3.org/1999/02/22-rdf-syntax-ns#'",
    "xmlns:x='http://www.w3.org/1999/02/22-rdf-syntax-ns#a'",
    "xmlns:x='http://www.w3.org/2005/11/its'",
    "xmlns:x='http://www.w3.org/XML/1998/namespace'",
    "xmlns:x='http://x/%'",
    "xmlns:x='http://x/%2'",
    "xmlns:='http://x/'",
    "xmlns:x='http://x/&#x23;'",
    "xmlns:rdf='http://no/'",
];
/// What a change puts into a document.
const PIECES: &[&str] = &[
    "<",
    ">",
    "/",
    "/>",
    "</",
    "\"",
    "'",
    "=",
    " ",
    "&",
    "&amp;",
    "&e;",
    ";",
    "<!--",
    "-->",
    "<!-->",
    "<!--->",
    "--",
    "<![CDATA[",
    "]]>",
    "<?",
    "?>",
    "<?xml version='1.0'?>",
    "<?xml-a?>",
    "<??>",
    "<!DOCTYPE a>",
    "\r",
    "\n",
    ":",
    "#",
    "x",
    "é",
    "\u{0}",
    "\u{feff}",
    "x:p",
    "rdf:",
    "rdf",
    " rdf:about=''",
    " rdf:ID='a'",
    " rdf:nodeID='a'",
    " rdf:resource='r'",
    " rdf:datatype='d'",
    " rdf:parseType='Resource'",
    " rdf:parseType='Literal'",
    " rdf:parseType='Collection'",
    " rdf:type='t'",
    " x:p='v'",
    " xml:lang='en'",
    " xml:base='b'",
    " xml:space='preserve'",
    " xmlns:x='http://z/'",
    " xmlnsx='a'",
    " about='a'",
    " version='1.2'",
    "<C/>",
    "<x:p/>",
    "<C>",
    "</C>",
    "text",
    "<rdf:li/>",
    "<C rdf:ID='a'/>",
];

struct Writer {
    random: Random,
    text: String,
    /// Whether the document may also have what is wrong or rare.
    odd: bool,
}

impl Writer {
    fn document(mut random: Random) -> String {
        let odd = random.percent(30);
        let mut w = Writer {
            random,
            text: String::new(),
            odd,
        };
        w.one_of(
            &[
                "",
                "\u{feff}",
                "<?xml-stylesheet a?>",
                "<?xml version=\"1.0\"?>\n",
                "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>",
            ],
            &[
                "\u{feff}\u{feff}",
                " \u{feff}",
                " ",
                "<?xml version='1.0' encoding='latin1'?>",
                "<?xml?>",
                "<?xml encoding='utf-8'?>",
                "<?xml a='b'?>",
            ],
        );
        w.one_of(SPACE, &["x"]);
        if w.random.percent(70) {
            w.one_of(
                &[
                    "<!DOCTYPE rdf:RDF [<!ENTITY e \"http://e/f#\"><!ENTITY f 'f' >\n<!ENTITY e 'no'>]>",
                    "<!DOCTYPE rdf:RDF [\n  <!ENTITY e 'http://e/'>\r\n<!ENTITY f ''>\n] >",
                    "<!DOCTYPE a>",
                ],
                &[
                    "<!DOCTYPE rdf:RDF [<!ENTITY e 'a&#38;b'><!ENTITY f '&e;'>]>",
                    "<!DOCTYPE rdf:RDF [<!ENTITY lt 'a'><!ENTITY % e 'a'>]>",
                    "<!DOCTYPE rdf:RDF [<!-- <!ENTITY e 'a'> --><!ENTITY e 'b\n'>]>",
                    "<!DOCTYPE rdf:RDF SYSTEM 'a' [<!ENTITY e 'b'>]>",
                    "<!DOCTYPE a><!DOCTYPE b>",
                    "<!doctype a>",
                ],
            );
        }
        w.one_of(SPACE, &["x"]);
        let depth = w.random.below(4);
        if w.random.percent(85) {
            w.text.push('<');
            w.text.push_str(ROOT);
            w.attributes(&[(8, 3), (8, 4)]);
            w.one_of(
                &[">"],
                &[
                    "",
                    "/>",
                    " rdf:about='a'>",
                    " x:p='v'>",
                    " rdf:version='1.2'>",
                    " rdf:version='2'>",
                ],
            );
            // Mostly, the same is between all of them.
            let space = w.random.pick(SPACE);
            for _ in 0..w.random.below(9) {
                w.one_of(&[space], SPACE);
                w.node(depth);
            }
            w.space();
            w.one_of(
                &["</rdf:RDF>", "</rdf:RDF >"],
                &["", "</rdf:RD>", "</rdf:RDF", "x</rdf:RDF>"],
            );
        } else {
            let start = w.text.len();
            w.node(depth);
            // The namespaces go into its start tag.
            let name = w.text[start..].find([' ', '>', '/', '\n']).unwrap_or(0);
            w.text.insert_str(start + name, &ROOT["rdf:RDF".len()..]);
        }
        w.one_of(SPACE, &["x", "<C/>", "<!DOCTYPE a>", "<![CDATA[ ]]>"]);
        w.text
    }

    fn one_of(&mut self, items: &[&str], others: &[&str]) {
        let text = self.rarely(items, others);
        self.text.push_str(text);
    }

    /// One of the first items, or rarely one of the others.
    fn rarely<'a>(&mut self, items: &[&'a str], others: &[&'a str]) -> &'a str {
        if self.odd && self.random.percent(3) {
            self.random.pick(others)
        } else {
            self.random.pick(items)
        }
    }

    fn space(&mut self) {
        self.one_of(SPACE, &["x", "&#32;", "<![CDATA[ ]]>"]);
    }

    fn attribute(&mut self, name: &str, value: &str) {
        self.one_of(&[" ", " ", "\n", " \t", "\r\n"], &[""]);
        self.text.push_str(name);
        self.one_of(&["=", "=", " = "], &["", "=="]);
        let quote = self.random.pick(&["\"", "'"]);
        self.text.push_str(quote);
        self.text.push_str(value);
        self.text.push_str(quote);
    }

    /// Adds attributes of some kinds, each with its probability in percent.
    fn attributes(&mut self, kinds: &[(usize, usize)]) {
        for &(percent, kind) in kinds {
            if !self.random.percent(percent) || percent < 3 && !self.odd {
                continue;
            }
            let (name, value) = match kind {
                0 => ("rdf:about", self.rarely(IRIS, OTHER_IRIS)),
                1 => ("rdf:nodeID", self.rarely(NAMES, OTHER_NAMES)),
                2 => ("rdf:ID", self.rarely(NAMES, OTHER_NAMES)),
                3 => ("xml:lang", self.rarely(LANGUAGES, OTHER_LANGUAGES)),
                4 => ("xml:base", self.rarely(IRIS, OTHER_IRIS)),
                5 => ("rdf:type", self.rarely(IRIS, OTHER_IRIS)),
                6 => ("rdf:resource", self.rarely(IRIS, OTHER_IRIS)),
                7 => ("rdf:datatype", self.rarely(IRIS, OTHER_IRIS)),
                8 => (
                    self.rarely(
                        &["x:p", "x:q", "rdf:value", "h:p"],
                        &["p", "rdf:li", "u:p", "x:é", "rdf:bagID"],
                    ),
                    self.rarely(VALUES, OTHER_VALUES),
                ),
                9 => {
                    let namespace = self.rarely(NAMESPACES, OTHER_NAMESPACES);
                    self.text.push(' ');
                    self.text.push_str(namespace);
                    continue;
                }
                10 => (
                    self.random.pick(&[
                        "about",
                        "resource",
                        "ID",
                        "type",
                        "version",
                        "nodeID",
                        "a",
                        "xml:space",
                        "xml:id",
                        "xmla",
                    ]),
                    self.random.pick(&["a", "1.1", "1.2", "&u;"]),
                ),
                _ => (
                    self.random.pick(&[
                        "rdf:annotation",
                        "rdf:annotationNodeID",
                        "rdf:version",
                        "xml:lang",
                        "rdf:about",
                    ]),
                    self.random.pick(&["a", "1.1", "1.2", "&u;"]),
                ),
            };
            self.attribute(name, value);
        }
    }

    fn node(&mut self, depth: usize) {
        let name = self.rarely(CLASSES, OTHER_CLASSES);
        self.text.push('<');
        self.text.push_str(name);
        let subject = self.random.below(12);
        if subject < 3 {
            self.attributes(&[(100, subject)]);
        }
        self.attributes(&[
            (5, 9),
            (20, 8),
            (10, 8),
            (8, 3),
            (8, 4),
            (10, 5),
            (1, 0),
            (1, 1),
            (1, 2),
            (1, 6),
            (1, 7),
            (1, 10),
            (1, 11),
        ]);
        let count = if depth == 0 { 0 } else { self.random.below(4) };
        self.end(name, |w| {
            for _ in 0..count {
                w.space();
                w.property(depth - 1);
            }
            w.space();
        });
    }

    /// The end of a start tag, the content and the end tag.
    fn end(&mut self, name: &str, content: impl FnOnce(&mut Self)) {
        self.one_of(&["", "", " ", "\n"], &["\u{b}", "/"]);
        if self.random.percent(20) {
            self.text.push_str("/>");
            return;
        }
        self.text.push('>');
        content(self);
        self.text.push_str("</");
        self.text.push_str(name);
        self.one_of(&[">", ">", " >"], &["", "x>", " x>"]);
    }

    fn property(&mut self, depth: usize) {
        let name = self.rarely(PROPERTIES, OTHER_PROPERTIES);
        self.text.push('<');
        self.text.push_str(name);
        self.attributes(&[(5, 9), (8, 3), (8, 4), (8, 2), (1, 0), (1, 10), (1, 11)]);
        match self.random.below(10) {
            0 | 1 => {
                self.attributes(&[(100, 6), (5, 8), (5, 5), (2, 7), (2, 1)]);
                self.end(name, Self::space);
            }
            2 => {
                self.attributes(&[(100, 1), (10, 8), (10, 5)]);
                self.end(name, Self::space);
            }
            3 => {
                self.attributes(&[(80, 8), (50, 5), (2, 7)]);
                self.end(name, Self::space);
            }
            4 => {
                self.text.push_str(" rdf:parseType=\"Resource\"");
                self.attributes(&[(2, 6), (2, 7), (2, 8), (2, 5)]);
                self.end(name, |w| {
                    for _ in 0..w.random.below(3) {
                        w.space();
                        w.property(depth.saturating_sub(1));
                    }
                    w.space();
                });
            }
            5 => {
                self.text.push_str(" rdf:parseType=\"Collection\"");
                self.attributes(&[(2, 6), (2, 7), (2, 8), (2, 5)]);
                self.end(name, |w| {
                    for _ in 0..w.random.below(4) {
                        w.space();
                        w.node(depth.saturating_sub(1));
                    }
                    w.space();
                });
            }
            6 | 7 => {
                self.attributes(&[(2, 7)]);
                self.end(name, |w| {
                    w.space();
                    w.node(depth.saturating_sub(1));
                    w.space();
                    if w.odd && w.random.percent(3) {
                        w.node(0);
                    }
                });
            }
            _ => {
                self.attributes(&[(30, 7)]);
                if self.random.percent(10) {
                    let forms = &[
                        "rdf:parseType=\"Literal\"",
                        "rdf:annotation='a'",
                        "rdf:annotationNodeID='a'",
                    ];
                    self.text.push(' ');
                    self.text.push_str(self.random.pick(forms));
                }
                self.end(name, |w| {
                    for _ in 0..w.random.below(4) {
                        if w.random.percent(20) {
                            w.one_of(
                                &["<![CDATA[a<&b]]>", "<![CDATA[]]>", "<!-- c -->"],
                                &["<![CDATA[\r\n]]>", "<![CDATA["],
                            );
                        }
                        let value = w.rarely(VALUES, OTHER_VALUES);
                        w.text.push_str(value);
                    }
                });
            }
        }
    }
}

/// Changes a part of `text`.
fn change(text: &mut String, random: &mut Random) {
    let mut place = |text: &str| {
        let mut at = random.below(text.len() + 1);
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let (a, b) = (place(text), place(text));
    let (start, end) = (a.min(b), a.max(b));
    let short = (start..=(start + 12).min(end))
        .rev()
        .find(|&end| text.is_char_boundary(end));
    let short = start..short.unwrap_or(start);
    match random.below(5) {
        0 => text.replace_range(short, ""),
        1 => text.replace_range(short, random.pick(PIECES)),
        2 => {
            let copy = text[short.clone()].to_owned();
            let at = place_of(text, random);
            text.insert_str(at, &copy);
        }
        _ => {
            let at = place_of(text, random);
            text.insert_str(at, random.pick(PIECES));
        }
    }
}

/// A random place, mostly next to a character of the syntax.
fn place_of(text: &str, random: &mut Random) -> usize {
    let places: Vec<usize> = text
        .char_indices()
        .filter(|(_, c)| matches!(c, '<' | '>' | '/' | '"' | '\'' | '=' | ' ' | ':' | '&'))
        .map(|(at, _)| at + random.below(2))
        .collect();
    if places.is_empty() {
        0
    } else {
        places[random.below(places.len())]
    }
}

#[test]
fn random_documents_read_the_same() {
    let setting = |name, default: u64| match std::env::var(name) {
        Ok(value) => value
            .parse()
            .unwrap_or_else(|_| panic!("{name} is not a number: {value}")),
        Err(_) => default,
    };
    let count = setting("SPARQ_RANDOM_DOCUMENTS", 4_000);
    let seed = setting("SPARQ_RANDOM_SEED", 0);
    let mut reads = HashMap::<(bool, String), u64>::new();
    let mut divided = 0;
    for seed in seed..seed + count {
        let mut random = Random(seed.wrapping_mul(0x5851_f42d_4c95_7f2d));
        let changes = random.below(4).saturating_sub(1);
        let base = random.percent(50).then_some("http://outer/base?q#f");
        let mut text = Writer::document(Random(random.0 ^ 1));
        for _ in 0..changes {
            change(&mut text, &mut random);
        }
        let result = std::panic::catch_unwind(|| read_and_divide(&text, base));
        let (result, parts) = result.unwrap_or_else(|_| panic!("seed {seed}"));
        divided += u64::from(parts);
        *reads
            .entry((changes > 0, format!("{result:?}")))
            .or_default() += 1;
    }
    let share = |changed, read: &str| {
        reads.get(&(changed, read.to_owned())).copied().unwrap_or(0) * 100 / count
    };
    let enough = [
        share(false, "Here") >= 20,
        share(true, "Here") >= 1,
        share(false, "InPart") >= 1,
        divided * 100 / count >= 10 || cfg!(not(feature = "parallel")),
    ];
    assert!(
        enough == [true; 4] || count < 1_000,
        "too few of the documents are read here: {reads:?}, {divided} in parts"
    );
}
