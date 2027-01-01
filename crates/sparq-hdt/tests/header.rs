//! The header of an archive: read from archives of other tools, and written by `save`.

use hdt::containers::ControlInfo;
use sparq_core::Graph;
use std::collections::BTreeSet;
use std::io::Cursor;

/// The first two parts of an archive, all that the header needs.
fn archive_with_header(body: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    ControlInfo::global().write(&mut bytes).unwrap();
    ControlInfo::header(body.len()).write(&mut bytes).unwrap();
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

fn terms(graph: &Graph) -> BTreeSet<[String; 3]> {
    graph
        .iter_ids()
        .map(|triple| triple.map(|id| graph.dict().term(id).to_string()))
        .collect()
}

fn read(body: &str) -> Graph {
    sparq_hdt::header_reader(Cursor::new(archive_with_header(body))).unwrap()
}

#[test]
fn every_kind_of_term_in_a_header_is_read_as_written() {
    let body = r#"<http://example.org/data> <http://purl.org/dc/terms/title> "The \"best\" data" .
<http://example.org/data> <http://purl.org/dc/terms/description> "First line\nsecond line\twith a tab"@en .
<http://example.org/data> <http://purl.org/dc/terms/source> "C:\\data\\people.nt" .
<http://example.org/data> <http://rdfs.org/ns/void#triples> "3"^^<http://www.w3.org/2001/XMLSchema#integer> .
<http://example.org/data> <http://purl.org/HDT/hdt#formatInformation> _:format .
_:format <http://purl.org/HDT/hdt#triplesOrder> "SPO" .
"#;
    let expected = Graph::load_str(body, "ntriples").unwrap();
    assert_eq!(expected.len(), 6);
    assert_eq!(terms(&read(body)), terms(&expected));
}

#[test]
fn a_line_that_is_not_n_triples_does_not_hide_the_others() {
    let header = read(
        "<file:///my data.nt> <http://rdfs.org/ns/void#triples> \"3\" .\n\
         _:triples <http://purl.org/HDT/hdt#triplesOrder> \"SPO\" .\n\
         # a comment\n\
         not a triple\n\
         _:format <http://purl.org/HDT/hdt#triples> _:triples .",
    );
    let expected = Graph::load_str(
        "_:triples <http://purl.org/HDT/hdt#triplesOrder> \"SPO\" .\n\
         _:format <http://purl.org/HDT/hdt#triples> _:triples .",
        "ntriples",
    )
    .unwrap();
    assert_eq!(terms(&header), terms(&expected));
}

#[test]
fn a_header_that_can_not_be_read_is_an_error() {
    let body = "_:a <http://example.org/p> _:b .\n";
    let message = |bytes: Vec<u8>| match sparq_hdt::header_reader(Cursor::new(bytes)) {
        Ok(_) => panic!("the header was accepted"),
        // The reason stands in the error itself or in what caused it.
        Err(error) => std::iter::successors(Some(&error as &dyn std::error::Error), |e| e.source())
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join(": "),
    };
    let with_info = |info: ControlInfo| {
        let mut bytes = Vec::new();
        ControlInfo::global().write(&mut bytes).unwrap();
        info.write(&mut bytes).unwrap();
        bytes.extend_from_slice(body.as_bytes());
        message(bytes)
    };

    let mut short = archive_with_header(body);
    short.pop();
    let error = message(short);
    assert!(error.contains("declared 33 bytes, got 32"), "{error}");

    let mut info = ControlInfo::header(body.len());
    info.format = "turtle".to_owned();
    let error = with_info(info);
    assert!(error.contains("invalid header format turtle"), "{error}");

    let mut info = ControlInfo::header(body.len());
    info.properties.clear();
    let error = with_info(info);
    assert!(error.contains("missing header length"), "{error}");

    let mut info = ControlInfo::header(body.len());
    info.properties.insert("length".to_owned(), "-1".to_owned());
    let error = with_info(info);
    assert!(error.contains("invalid header length '-1'"), "{error}");
}

/// What a catalogue asks for: which dataset is this, how large is it, how is it stored.
#[cfg(feature = "write")]
#[test]
fn save_describes_the_dataset_as_other_tools_do() {
    // Subjects a, b, c. Objects b, c, d, "x", "y". Shared b, c. Predicates p, q.
    let graph = Graph::load_str(
        "PREFIX : <http://example.org/>\n\
         :a :p :b , :c , \"x\" , \"y\" . :b :p :d ; :q :c . :c :q :d .",
        "turtle",
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("small.hdt");
    sparq_hdt::save(&graph, &path).unwrap();
    let header = sparq_hdt::header(&path).unwrap();

    let expected = Graph::load_str(
        "PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n\
         PREFIX dcterms: <http://purl.org/dc/terms/>\n\
         PREFIX void: <http://rdfs.org/ns/void#>\n\
         PREFIX hdt: <http://purl.org/HDT/hdt#>\n\
         <http://purl.org/HDT/sparq#dataset> a hdt:Dataset , void:Dataset ;\n\
             void:triples \"7\" ; void:properties \"2\" ;\n\
             void:distinctSubjects \"3\" ; void:distinctObjects \"5\" ;\n\
             hdt:formatInformation _:format .\n\
         _:format hdt:dictionary _:dictionary ; hdt:triples _:triples .\n\
         _:dictionary dcterms:format hdt:dictionaryFour ;\n\
             hdt:dictionarynumSharedSubjectObject \"2\" ;\n\
             hdt:dictionarymapping \"1\" ; hdt:dictionaryblockSize \"16\" .\n\
         _:triples dcterms:format hdt:triplesBitmap ;\n\
             hdt:triplesnumTriples \"7\" ; hdt:triplesOrder \"SPO\" .",
        "turtle",
    )
    .unwrap();
    assert_eq!(terms(&header), terms(&expected));
}
