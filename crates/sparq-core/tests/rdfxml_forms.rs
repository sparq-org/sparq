//! RDF/XML that the W3C tests don't cover, read by every loader: documents that end too early,
//! text in several parts, line breaks, XML literals, inherited and empty `xml:lang` and `its:dir`,
//! and attributes in places where the grammar doesn't allow them.
#![cfg(feature = "rdfxml")]

use oxrdf::dataset::CanonicalizationAlgorithm;
use oxrdf::{Dataset, GraphName};
use sparq_core::Graph;

const BASE: &str = "http://b/dir/doc";

/// `<e:C rdf:about="e:s">` around some properties, and their triples. `STRING`, `INT`, `XML` and
/// `RDF:` stand for the usual IRIs.
const PROPERTIES: &[(&str, &str)] = &[
    // One text, whatever divides it.
    ("<e:p>a<!-- b -->c</e:p>", r#"<e:s> <e:p> "ac" ."#),
    ("<e:p> <!-- b -->c</e:p>", r#"<e:s> <e:p> " c" ."#),
    ("<e:p>a<?b?>\n</e:p>", r#"<e:s> <e:p> "a\n" ."#),
    ("<e:p>a<![CDATA[<b> &amp; ]]>c</e:p>", r#"<e:s> <e:p> "a<b> &amp; c" ."#),
    ("<e:p>\n <!-- a --><e:D rdf:about='e:o'/>\n <?b?></e:p>", "<e:s> <e:p> <e:o> . <e:o> <RDF:type> <e:D> ."),
    // Every line break is a line feed, unless it is escaped.
    ("<e:p>a\r\nb\rc&#13;</e:p>", r#"<e:s> <e:p> "a\nb\nc\r" ."#),
    ("<e:p><![CDATA[a\r\nb]]></e:p>", r#"<e:s> <e:p> "a\nb" ."#),
    // And a space in an attribute.
    ("<e:p e:q='a\r\nb\n\tc&#10;'/>", r#"<e:s> <e:p> _:o . _:o <e:q> "a b  c\n" ."#),
    // `rdf:type` alone makes a node, too.
    ("<e:p rdf:type='e:D'/>", "<e:s> <e:p> _:o . _:o <RDF:type> <e:D> ."),
    // XML literals.
    ("<e:p rdf:parseType='Literal'/>", r#"<e:s> <e:p> ""^^<XML> ."#),
    ("<e:p rdf:parseType='Literal'>it's &lt; \"1\"&#13;\r\n</e:p>", r#"<e:s> <e:p> "it's &lt; \"1\"&#xD;\n"^^<XML> ."#),
    ("<e:p rdf:parseType='Literal'>a<!-- b --><?c d?></e:p>", r#"<e:s> <e:p> "a<!-- b --><?c d?>"^^<XML> ."#),
    // Any other value means the same as `Literal`.
    ("<e:p rdf:parseType='literal'>a</e:p>", r#"<e:s> <e:p> "a"^^<XML> ."#),
    // Elements have the namespaces that they use, those before the attributes, and no entity stays.
    (
        "<e:p rdf:parseType='Literal'><a c='&lt;' e:b='\"&#9;&n;'/><its:a xmlns:g='g:'/></e:p>",
        "<e:s> <e:p> \"<a xmlns:e=\\\"e:\\\" c=\\\"&lt;\\\" e:b=\\\"&quot;&#x9;n:\\\"></a>\
         <its:a xmlns:its=\\\"http://www.w3.org/2005/11/its\\\"></its:a>\"^^<XML> .",
    ),
    // Each namespace once, until another one takes its place.
    (
        "<e:p rdf:parseType='Literal'><e:a><e:b xmlns:e='e:' e:c=''/><e:b xmlns:e='f:'><e:c/></e:b><e:b/></e:a></e:p>",
        "<e:s> <e:p> \"<e:a xmlns:e=\\\"e:\\\"><e:b e:c=\\\"\\\"></e:b><e:b xmlns:e=\\\"f:\\\"><e:c></e:c></e:b>\
         <e:b></e:b></e:a>\"^^<XML> .",
    ),
    (
        "<e:p rdf:parseType='Literal'><a xmlns='a:'><b xmlns=''><c/></b><b/></a><a xmlns=''/></e:p>",
        "<e:s> <e:p> \"<a xmlns=\\\"a:\\\"><b xmlns=\\\"\\\"><c></c></b><b></b></a><a></a>\"^^<XML> .",
    ),
    // Attributes are in the order of their namespaces, not of their prefixes.
    (
        "<e:p rdf:parseType='Literal'><a xmlns:y='a:' xmlns:x='b:' xml:lang='' x:a='' y:b='' y:a='' b='' a=''/></e:p>",
        "<e:s> <e:p> \"<a xmlns:x=\\\"b:\\\" xmlns:y=\\\"a:\\\" a=\\\"\\\" b=\\\"\\\" y:a=\\\"\\\" y:b=\\\"\\\" \
         x:a=\\\"\\\" xml:lang=\\\"\\\"></a>\"^^<XML> .",
    ),
    // Language and direction go on to all elements inside, until an empty value ends them.
    ("<e:p xml:lang='en' its:dir='ltr'>a</e:p>", r#"<e:s> <e:p> "a"@en--ltr ."#),
    (
        "<e:p xml:lang='ar' its:dir='rtl' rdf:parseType='Resource'><e:q>a</e:q><e:q e:r='b'/>\
         <e:q its:dir=''>c</e:q><e:q xml:lang=''>d</e:q><e:q its:dir='' e:r='e'/><e:q xml:lang='' e:r='f'/></e:p>",
        r#"<e:s> <e:p> _:o . _:o <e:q> "a"@ar--rtl . _:o <e:q> _:b . _:b <e:r> "b"@ar--rtl .
           _:o <e:q> "c"@ar . _:o <e:q> "d" . _:o <e:q> _:e . _:e <e:r> "e"@ar . _:o <e:q> _:f . _:f <e:r> "f" ."#,
    ),
    // A relative `xml:base` continues the one around it.
    (
        "<e:p xml:base='sub/' rdf:parseType='Resource'><e:q rdf:resource='x'/><e:q xml:base='../y/z' rdf:resource='x'/>\
         <e:q xml:base='http://c' rdf:resource='x'/></e:p>",
        "<e:s> <e:p> _:o . _:o <e:q> <http://b/dir/sub/x> . _:o <e:q> <http://b/dir/y/x> . _:o <e:q> <http://c/x> .",
    ),
    // The first version of RDF/XML had no prefix here, and the specification still requires them.
    ("<e:p resource='e:o'/>", "<e:s> <e:p> <e:o> ."),
    ("<e:p parseType='Resource'><e:q type='e:D'/></e:p>", "<e:s> <e:p> _:o . _:o <e:q> _:q . _:q <RDF:type> <e:D> ."),
    // White space doesn't count next to an attribute with the object.
    ("<e:p rdf:resource='e:o'> \n</e:p>", "<e:s> <e:p> <e:o> ."),
    // Entities: single quotes, the first definition counts, comments don't, and `%n;` is not `&n;`.
    ("<e:p>&n;&single;</e:p>", r#"<e:s> <e:p> "n:a\nb" ."#),
    ("<e:p e:q='&single;'/>", r#"<e:s> <e:p> _:o . _:o <e:q> "a b" ."#),
];

/// Properties that make a document wrong. Most of them hold something that used to be lost.
const WRONG_PROPERTIES: &[&str] = &[
    "<e:p>a<e:D/></e:p>",
    "<e:p><e:D/>a</e:p>",
    "<e:p rdf:resource='e:o'>a</e:p>",
    "<e:p rdf:about='e:o'/>",
    "<e:p rdf:bagID='a'/>",
    "<e:p rdf:Description='a'/>",
    "<e:p rdf:parseType='Resource' e:q='a'/>",
    "<e:p rdf:parseType='Literal' rdf:type='e:D'/>",
    "<e:p rdf:parseType='Literal' rdf:resource='e:o'/>",
    "<e:p rdf:parseType='Collection' rdf:nodeID='a'/>",
    "<e:p rdf:parseType='Literal' rdf:datatype='e:d'>a</e:p>",
    "<e:p rdf:parseType='Literal'><f:a/></e:p>",
    "<e:p rdf:parseType='Literal'><a f:b=''/></e:p>",
    "<e:p rdf:parseType='Literal'><a xmlns:f='e:' e:b='' f:b=''/></e:p>",
    "<e:p rdf:datatype='e:d' rdf:resource='e:o'/>",
    "<e:p rdf:datatype='e:d'><e:D/></e:p>",
    "<e:p rdf:resource='e:o' resource='e:o'/>",
    "<e:p foo='a'/>",
    "<e:p xml:lang='a b'>a</e:p>",
    "<e:p its:dir='up'>a</e:p>",
    "<e:p><e:D rdf:resource='e:o'/></e:p>",
    "<e:p><e:D rdf:datatype='e:d'/></e:p>",
    "<e:p><e:D rdf:parseType='Resource'/></e:p>",
    "<e:p><e:D rdf:annotation='e:a'/></e:p>",
    "<e:p>&unknown;</e:p>",
];

const DOCTYPE: &str = "<!DOCTYPE rdf:RDF [\n<!-- <!ENTITY n 'comment'> <!ENTITY z> -->\n\
    <!ENTITY n \"n:\"><!ENTITY n \"no\">\n<!ENTITY % single 'no'> <!ENTITY single 'a\r\nb'>\n]>\n";

const NAMESPACES: &str = "xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#' xmlns:e='e:' \
    xmlns:its='http://www.w3.org/2005/11/its' rdf:version='1.2'";

fn document(body: &str) -> String {
    format!("<rdf:RDF {NAMESPACES}>{body}</rdf:RDF>")
}

fn about_s(properties: &str) -> String {
    let document = document(&format!(
        "<rdf:Description rdf:about='e:s'>{properties}</rdf:Description>"
    ));
    if properties.contains("&n;") || properties.contains("&single;") {
        DOCTYPE.to_owned() + &document
    } else {
        document
    }
}

fn dataset(lines: &str) -> Dataset {
    oxttl::NTriplesParser::new()
        .for_slice(lines.as_bytes())
        .map(|t| {
            t.unwrap_or_else(|e| panic!("{lines}: {e}"))
                .in_graph(GraphName::DefaultGraph)
        })
        .collect()
}

fn triples(graph: &Graph) -> Dataset {
    let scan = graph.store().scan(&[None, None, None]);
    let line = |row| {
        let [s, p, o] = scan.to_spo(row).map(|id| graph.dict().term(id));
        format!("{s} {p} {o} .\n")
    };
    dataset(&scan.rows.iter().map(line).collect::<String>())
}

type Load = fn(&str) -> Result<Dataset, String>;

/// Every way into sparq for an RDF/XML document.
const LOADERS: &[(&str, Load)] = &[
    ("load_str_with_base", |d| {
        Graph::load_str_with_base(d, "rdfxml", BASE).map(|g| triples(&g))
    }),
    ("load_str", |d| {
        Graph::load_str(&with_base(d), "rdfxml").map(|g| triples(&g))
    }),
    ("load_str_compressed", |d| {
        Graph::load_str_compressed(&with_base(d), "rdfxml").map(|g| triples(&g))
    }),
    ("load_reader", |d| {
        Graph::load_reader(with_base(d).as_bytes(), "rdfxml").map(|g| triples(&g))
    }),
    ("load_dataset", |d| {
        Graph::load_dataset_with_base(d, "rdfxml", BASE).map(|g| triples(&g))
    }),
    ("oxrdfxml", |d| {
        oxrdfxml::RdfXmlParser::new()
            .with_base_iri(BASE)
            .unwrap()
            .for_reader(d.as_bytes())
            .map(|t| {
                t.map(|t| t.in_graph(GraphName::DefaultGraph))
                    .map_err(|e| e.to_string())
            })
            .collect()
    }),
    #[cfg(feature = "mmap")]
    ("build_external", |d| {
        static BUILDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("sparq-rdfxml-forms-{}-{n}", std::process::id()));
        let result = Graph::build_external(with_base(d).as_bytes(), "rdfxml", &dir, 64)
            .map(|()| triples(&Graph::open(&dir).unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
        result
    }),
];

/// The loaders without a base need it in the document.
fn with_base(document: &str) -> String {
    document.replacen("xmlns:rdf=", &format!("xml:base='{BASE}' xmlns:rdf="), 1)
}

#[test]
fn every_loader_reads_the_forms() {
    let mut faults = Vec::new();
    for (properties, expected) in PROPERTIES {
        let lines = expected
            .replace(" . ", " .\n")
            .replace(
                "<XML>",
                "<http://www.w3.org/1999/02/22-rdf-syntax-ns#XMLLiteral>",
            )
            .replace("<RDF:", "<http://www.w3.org/1999/02/22-rdf-syntax-ns#");
        let mut expected = dataset(&lines);
        expected.canonicalize(CanonicalizationAlgorithm::Unstable);
        for (loader, load) in LOADERS {
            match load(&about_s(properties)) {
                Ok(mut actual) => {
                    actual.canonicalize(CanonicalizationAlgorithm::Unstable);
                    if actual != expected {
                        faults.push(format!(
                            "{loader} reads {properties:?} as\n{actual}instead of\n{expected}"
                        ));
                    }
                }
                Err(e) => faults.push(format!("{loader} refuses {properties:?}: {e}")),
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

fn assert_refused(documents: impl IntoIterator<Item = String>) {
    let mut faults = Vec::new();
    for document in documents {
        for (loader, load) in LOADERS {
            if let Ok(triples) = load(&document) {
                faults.push(format!("{loader} reads {document:?} as\n{triples}"));
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

#[test]
fn every_loader_refuses_wrong_properties() {
    assert_refused(
        WRONG_PROPERTIES
            .iter()
            .map(|properties| about_s(properties)),
    );
}

#[test]
fn every_loader_refuses_wrong_documents() {
    let node = format!("<e:C {NAMESPACES}/>");
    assert!(LOADERS.iter().all(|(_, load)| load(&node).is_ok()));
    assert_refused([
        String::new(),
        DOCTYPE.to_owned(),
        "<!-- a -->".to_owned(),
        format!("{node}{node}"),
        format!("{node}a"),
        format!("<rdf:RDF {NAMESPACES}/>{node}"),
        document("a"),
        format!("<rdf:RDF {NAMESPACES} rdf:about='e:s'/>"),
        format!("<rdf:RDF {NAMESPACES} e:p='a'/>"),
        format!("<rdf:RDF {NAMESPACES} rdf:type='e:C'/>"),
    ]);
}

/// A file that is cut off must not load as a smaller graph.
#[test]
fn every_loader_refuses_a_document_that_is_cut_off() {
    let document = document(
        "<e:C rdf:about='e:s'><e:p>a</e:p><e:p rdf:parseType='Literal'>b <c>d</c></e:p>\
         <e:p rdf:parseType='Collection'><e:D/></e:p><e:p rdf:parseType='Resource'><e:q/></e:p></e:C><e:C/>",
    );
    assert!(LOADERS.iter().all(|(_, load)| load(&document).is_ok()));
    assert_refused((0..document.len()).map(|end| document[..end].to_owned()));
}
