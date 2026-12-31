//! RML mappings over JSON and CSV files, through the built `sparq-cli tabular --mapping`.
//! Many cases follow one of the RML-Core test cases (named `RMLTC…`), with data of their own.

#![cfg(feature = "tabular")]

use std::path::{Path, PathBuf};
use std::process::Command;

const PREFIXES: &str = "@prefix rml: <http://w3id.org/rml/> .\n@prefix rr: <http://www.w3.org/ns/r2rml#> .\n\
    @prefix v1: <http://semweb.mmlab.be/ns/rml#> .\n@prefix ql: <http://semweb.mmlab.be/ns/ql#> .\n\
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n@prefix ex: <http://e/> .\n@base <http://map/> .\n";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

struct Run {
    code: Option<i32>,
    /// The sorted statements, with `http://e/` as `e:` and XSD as `xsd:`. `None`: no output file.
    out: Option<Vec<String>>,
    err: String,
}

/// Imports `files` with `mapping` in a directory of its own.
fn import(tag: &str, files: &[(&str, &str)], mapping: &str) -> Run {
    let names: Vec<&str> = files.iter().map(|(n, _)| *n).collect();
    import_as(tag, files, mapping, &names)
}

/// [`import`] with other arguments than the names of the files.
fn import_as(tag: &str, files: &[(&str, &str)], mapping: &str, args: &[&str]) -> Run {
    let dir: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tabular-rml-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    for (name, content) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    std::fs::write(dir.join("map.ttl"), format!("{PREFIXES}{mapping}")).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .current_dir(&dir)
        .arg("tabular")
        .args(args)
        .args(["--mapping", "map.ttl", "--out", "out.nq"])
        .output()
        .expect("spawning sparq-cli");
    let out = std::fs::read_to_string(dir.join("out.nq"))
        .ok()
        .map(|text| {
            let mut lines: Vec<String> = text
                .lines()
                .map(|l| l.replace("<http://e/", "<e:").replace(XSD, "xsd:"))
                .collect();
            lines.sort();
            lines.dedup();
            lines
        });
    Run {
        code: run.status.code(),
        out,
        err: String::from_utf8(run.stderr).unwrap(),
    }
}

#[track_caller]
fn check(tag: &str, files: &[(&str, &str)], mapping: &str, expected: &[&str]) {
    let run = import(tag, files, mapping);
    assert_eq!(run.code, Some(0), "{tag}: {}", run.err);
    assert_eq!(run.out.unwrap(), expected, "{tag}: {}", run.err);
    assert!(!run.err.contains("warning"), "{tag}: {}", run.err);
}

#[track_caller]
fn check_error(tag: &str, files: &[(&str, &str)], mapping: &str, message: &str) {
    let run = import(tag, files, mapping);
    assert_eq!(run.code, Some(1), "{tag}: {}", run.err);
    assert!(run.err.contains(message), "{tag}: {}", run.err);
    assert_eq!(run.out, None, "{tag}: a failed import leaves no output");
}

/// A logical source over `people.json`, and what follows it in the triples map.
fn people(iterator: &str, rest: &str) -> String {
    format!(
        "<P> a rml:TriplesMap ; rml:logicalSource [ rml:source [ a rml:RelativePathSource ; rml:root rml:MappingDirectory ; \
         rml:path \"people.json\" ] ; rml:referenceFormulation rml:JSONPath ; rml:iterator \"{iterator}\" ] ; {rest} ."
    )
}

const PEOPLE: (&str, &str) = (
    "people.json",
    r#"{"people": [
        {"id": 1, "name": "Ann Lee", "height": 1.70, "member": true, "mails": ["a@x", "b@x"], "boss": 2, "lang": "en", "first name": "Ann"},
        {"id": 2, "name": "Bo", "height": null, "member": false, "mails": [], "lang": "nl-BE", "first name": "Bo"}
    ]}"#,
);
const SUBJECT: &str = "rml:subjectMap [ rml:template \"http://e/{$.id}\" ]";

fn object(map: &str) -> String {
    people(
        "$.people[*]",
        &format!(
            "{SUBJECT} ; rml:predicateObjectMap [ rml:predicate ex:p ; rml:objectMap [ {map} ] ]"
        ),
    )
}

#[test]
fn values_keep_their_json_type() {
    // RMLTC0002a, RMLTC0005a, RMLTC0013a. `null` and a missing key give no triple.
    let pom = |p: &str| {
        format!("rml:predicateObjectMap [ rml:predicate ex:{p} ; rml:objectMap [ rml:reference \"$.{p}\" ] ]")
    };
    let poms: Vec<String> = ["name", "height", "member", "boss"].map(pom).to_vec();
    check(
        "types",
        &[PEOPLE],
        &people(
            "$.people[*]",
            &format!(
                "{} ; {}",
                SUBJECT.replace(" ]", " ; rml:class ex:P ]"),
                poms.join(" ; ")
            ),
        ),
        &[
            "<e:1> <e:boss> \"2\"^^<xsd:integer> .",
            "<e:1> <e:height> \"1.7E0\"^^<xsd:double> .",
            "<e:1> <e:member> \"true\"^^<xsd:boolean> .",
            "<e:1> <e:name> \"Ann Lee\" .",
            "<e:1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <e:P> .",
            "<e:2> <e:member> \"false\"^^<xsd:boolean> .",
            "<e:2> <e:name> \"Bo\" .",
            "<e:2> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <e:P> .",
        ],
    );
}

#[test]
fn an_explicit_datatype_uses_the_text_of_the_file() {
    // RMLTC0022a. The natural type of the height is xsd:double, which would lose the zero.
    check(
        "datatype",
        &[PEOPLE],
        &object("rml:reference \"$.height\" ; rml:datatype xsd:decimal"),
        &["<e:1> <e:p> \"1.70\"^^<xsd:decimal> ."],
    );
    check(
        "datatype-string",
        &[PEOPLE],
        &object("rml:reference \"$.id\" ; rml:datatype xsd:string"),
        &["<e:1> <e:p> \"1\" .", "<e:2> <e:p> \"2\" ."],
    );
    // RMLTC0003c: a template makes plain strings.
    check(
        "template-literal",
        &[PEOPLE],
        &object("rml:template \"{$.name} ({$.id})\" ; rml:termType rml:Literal"),
        &["<e:1> <e:p> \"Ann Lee (1)\" .", "<e:2> <e:p> \"Bo (2)\" ."],
    );
}

#[test]
fn the_first_version_of_rml() {
    check(
        "v1",
        &[("data.json", r#"[{"id": 7, "name": "Ann", "tags": ["x", "y"], "home town": "Gent"}]"#)],
        "<P> v1:logicalSource [ v1:source \"data.json\" ; v1:referenceFormulation ql:JSONPath ; v1:iterator \"$.[*]\" ] ;
           rr:subjectMap [ rr:template \"http://e/{id}\" ] ;
           rr:predicateObjectMap [ rr:predicate ex:name ; rr:objectMap [ v1:reference \"name\" ; rr:language \"en\" ] ] ;
           rr:predicateObjectMap [ rr:predicate ex:town ; rr:objectMap [ v1:reference \"['home town']\" ] ] ;
           rr:predicateObjectMap [ rr:predicate ex:tag ; rr:objectMap [ v1:reference \"tags[*]\" ] ] .",
        &[
            "<e:7> <e:name> \"Ann\"@en .",
            "<e:7> <e:tag> \"x\" .",
            "<e:7> <e:tag> \"y\" .",
            "<e:7> <e:town> \"Gent\" .",
        ],
    );
}

#[test]
fn lists_give_one_term_per_value() {
    // RMLTC0025a and RMLTC0025c: every combination of subject, object and template values.
    check(
        "list",
        &[PEOPLE],
        &object("rml:reference \"$.mails[*]\""),
        &["<e:1> <e:p> \"a@x\" .", "<e:1> <e:p> \"b@x\" ."],
    );
    check(
        "list-product",
        &[("people.json", r#"[{"a": [1, 2], "b": ["x", "y"], "c": []}, {"a": [], "b": ["z"], "c": [3]}]"#)],
        &people(
            "$[*]",
            "rml:subjectMap [ rml:template \"http://e/{$.a[*]}\" ] ;
             rml:predicateObjectMap [ rml:predicate ex:p ; rml:objectMap [ rml:template \"{$.b[*]}{$.a[*]}\" ; rml:termType rml:Literal ] ] ;
             rml:predicateObjectMap [ rml:predicate ex:q ; rml:objectMap [ rml:template \"{$.b[*]}{$.c[*]}\" ; rml:termType rml:Literal ] ]",
        ),
        &[
            "<e:1> <e:p> \"x1\" .",
            "<e:1> <e:p> \"x2\" .",
            "<e:1> <e:p> \"y1\" .",
            "<e:1> <e:p> \"y2\" .",
            "<e:2> <e:p> \"x1\" .",
            "<e:2> <e:p> \"x2\" .",
            "<e:2> <e:p> \"y1\" .",
            "<e:2> <e:p> \"y2\" .",
        ],
    );
    // RMLTC0025b: the list itself is not a value.
    check_error(
        "list-itself",
        &[PEOPLE],
        &object("rml:reference \"$.mails\""),
        "gives an array",
    );
}

const CITIES: (&str, &str) = (
    "cities.csv",
    "code,name\n1,Gent\n2,Bonn\n2,Bonn-Beuel\n,Nowhere\n",
);
const CITIES_MAP: &str =
    "<C> rml:logicalSource [ rml:source \"cities.csv\" ; rml:referenceFormulation rml:CSV ] ;
    rml:subjectMap [ rml:template \"http://e/city/{name}\" ] .\n";

fn join(condition: &str) -> String {
    CITIES_MAP.to_owned() + &object(&format!("rml:parentTriplesMap <C> ; {condition}"))
}

#[test]
fn a_json_file_joins_a_csv_file() {
    // RMLTC0009a. `boss` is a number in one file and text in the other.
    check(
        "join",
        &[PEOPLE, CITIES],
        &join("rml:joinCondition [ rml:child \"$.boss\" ; rml:parent \"code\" ]"),
        &[
            "<e:1> <e:p> <e:city/Bonn-Beuel> .",
            "<e:1> <e:p> <e:city/Bonn> .",
        ],
    );
    // RMLTC0030a, RMLTC0030b: expressions on both sides.
    check(
        "join-maps",
        &[PEOPLE, CITIES],
        &join(
            "rml:joinCondition [ rml:childMap [ rml:template \"no {$.id}\" ] ; rml:parentMap [ rml:template \"no {code}\" ] ] ;
             rml:joinCondition [ rml:childMap [ rml:constant \"Gent\" ] ; rml:parent \"name\" ]",
        ),
        &["<e:1> <e:p> <e:city/Gent> ."],
    );
}

#[test]
fn a_list_joins_with_each_of_its_values() {
    let files = [
        (
            "people.json",
            r#"[{"id": 1, "in": [1, 2, 2]}, {"id": 2, "in": []}, {"id": 3}]"#,
        ),
        CITIES,
    ];
    let mapping = join("rml:joinCondition [ rml:child \"$.in[*]\" ; rml:parent \"code\" ]")
        .replace("$.people[*]", "$[*]");
    let expected = [
        "<e:1> <e:p> <e:city/Bonn-Beuel> .",
        "<e:1> <e:p> <e:city/Bonn> .",
        "<e:1> <e:p> <e:city/Gent> .",
    ];
    check("join-list", &files, &mapping, &expected);
}

#[test]
fn a_parent_over_the_same_source_needs_no_condition() {
    // RMLTC0008b: the subject map of the parent applies to the same record.
    let parent = people(
        "$.people[*]",
        "rml:subjectMap [ rml:template \"http://e/name/{$.name}\" ]",
    )
    .replace("<P>", "<N>");
    check(
        "same-source",
        &[PEOPLE],
        &format!("{parent}\n{}", object("rml:parentTriplesMap <N>")),
        &[
            "<e:1> <e:p> <e:name/Ann%20Lee> .",
            "<e:2> <e:p> <e:name/Bo> .",
        ],
    );
    // Another iterator is another source, also in the same file.
    check_error(
        "other-iterator",
        &[PEOPLE],
        &format!(
            "{}\n{}",
            parent.replace("$.people[*]", "$.people[0]"),
            object("rml:parentTriplesMap <N>")
        ),
        "its parent reads another source",
    );
    check_error(
        "other-file",
        &[PEOPLE, CITIES],
        &join(""),
        "has no rr:joinCondition",
    );
}

#[test]
fn graphs_from_records() {
    // RMLTC0008a and RMLTC0028b.
    check(
        "graphs",
        &[PEOPLE],
        &people(
            "$.people[*]",
            "rml:subjectMap [ rml:template \"http://e/{$.id}\" ; rml:graphMap [ rml:template \"http://e/g/{$.boss}\" ] ; rml:graph rml:defaultGraph ] ;
             rml:predicateObjectMap [ rml:predicate ex:p ; rml:object true ]",
        ),
        &[
            "<e:1> <e:p> \"true\"^^<xsd:boolean> .",
            "<e:1> <e:p> \"true\"^^<xsd:boolean> <e:g/2> .",
            "<e:2> <e:p> \"true\"^^<xsd:boolean> .",
        ],
    );
}

#[test]
fn languages_and_datatypes_from_records() {
    // RMLTC0015a, RMLTC0022b to RMLTC0022e.
    check(
        "language-map",
        &[PEOPLE],
        &object("rml:reference \"$.name\" ; rml:languageMap [ rml:reference \"$.lang\" ]"),
        &["<e:1> <e:p> \"Ann Lee\"@en .", "<e:2> <e:p> \"Bo\"@nl-BE ."],
    );
    let data = (
        "people.json",
        r#"[{"id": 1, "v": "1", "t": "integer"}, {"id": 2, "v": "x", "t": "string"}, {"id": 3, "v": "y"}]"#,
    );
    let map = object("rml:reference \"$.v\" ; rml:datatypeMap [ rml:template \"http://www.w3.org/2001/XMLSchema#{$.t}\" ]");
    check(
        "datatype-map",
        &[data],
        &map.replace("$.people[*]", "$[*]"),
        &["<e:1> <e:p> \"1\"^^<xsd:integer> .", "<e:2> <e:p> \"x\" ."],
    );
    let language = |l: &str| {
        object(&format!(
            "rml:reference \"$.name\" ; rml:languageMap [ rml:constant \"{l}\" ]"
        ))
    };
    check_error(
        "language-invalid",
        &[PEOPLE],
        &language("a b"),
        "invalid language tag",
    );
    check_error(
        "language-constant",
        &[PEOPLE],
        &object("rml:reference \"$.name\" ; rml:language \"e n\""),
        "invalid language tag",
    );
}

#[test]
fn constants_are_written_as_in_the_mapping() {
    // With the base direction of RDF 1.2, which a language tag from a map can't have.
    for (tag, constant) in [
        ("rtl", "\"x\"@ar--rtl"),
        ("ltr", "\"x\"@en-gb--ltr"),
        ("language", "\"x\"@en-gb"),
        ("datatype", "\"x\"^^<http://e/d>"),
        ("string", "\"x\""),
    ] {
        let subject = "rml:subject ex:s ; rml:predicateObjectMap [ rml:predicate ex:p ;";
        let expected = format!("<e:s> <e:p> {} .", constant.replace("http://e/", "e:"));
        for (form, object) in [
            ("map", format!("rml:objectMap [ rml:constant {constant} ]")),
            ("shortcut", format!("rml:object {constant}")),
        ] {
            let mapping = people("$.people[*]", &format!("{subject} {object} ]"));
            check(
                &format!("constant-{tag}-{form}"),
                &[PEOPLE],
                &mapping,
                &[&expected],
            );
        }
    }
    check_error(
        "language-direction",
        &[PEOPLE],
        &object("rml:reference \"$.name\" ; rml:language \"ar--rtl\""),
        "invalid language tag",
    );
}

#[test]
fn iri_and_uri_term_types() {
    // RMLTC0027a, RMLTC0027b, RMLTC0027c.
    let data = [("people.json", r#"[{"id": "é/1 x", "ok": "http://e/é"}]"#)];
    let map = |t: &str, value: &str| {
        people("$[*]", &format!("rml:subjectMap [ {value} ; rml:termType rml:{t} ] ; rml:predicateObjectMap [ rml:predicate ex:p ; rml:object 1 ]"))
    };
    let template = "rml:template \"http://e/{$.id}\"";
    let one = "\"1\"^^<xsd:integer>";
    check(
        "iri",
        &data,
        &map("IRI", template),
        &[&format!("<e:é%2F1%20x> <e:p> {one} .")],
    );
    check(
        "uri",
        &data,
        &map("URI", template),
        &[&format!("<e:%C3%A9%2F1%20x> <e:p> {one} .")],
    );
    check_error(
        "unsafe-iri",
        &data,
        &map("UnsafeIRI", template),
        "forbidden character ' '",
    );
    let reference = "rml:reference \"$.ok\"";
    check(
        "unsafe-iri-valid",
        &data,
        &map("UnsafeIRI", reference),
        &[&format!("<e:é> <e:p> {one} .")],
    );
    check_error(
        "unsafe-uri",
        &data,
        &map("UnsafeURI", reference),
        "characters outside ASCII",
    );
}

#[test]
fn keys_with_special_characters() {
    // RMLTC0010a to RMLTC0010c: braces inside a reference are escaped.
    check(
        "special-keys",
        &[(
            "people.json",
            r#"[{"home town": "A", "{x}": "B", "a.b": "C", "it's": "D"}]"#,
        )],
        &people(
            "$[*]",
            r#"rml:subjectMap [ rml:template "http://e/{$['home town']}" ] ;
               rml:predicateObjectMap [ rml:predicate ex:p ; rml:objectMap [
                 rml:template "\\{{$['\\{x\\}']}\\} {$['a.b']} {$.['it\\\\'s']}" ; rml:termType rml:Literal ] ]"#,
        ),
        &["<e:A> <e:p> \"{B} C D\" ."],
    );
}

#[test]
fn relative_iris_use_the_base_of_their_map() {
    // RMLTC0026b.
    let map = |name: &str, base: &str| {
        people("$.people[0]", &format!("{base} rml:subjectMap [ rml:template \"{{$.id}}\" ] ; rml:predicateObjectMap [ rml:predicate ex:p ; rml:object ex:o ]"))
            .replace("<P>", name)
    };
    let mapping = format!(
        "{}\n{}",
        map("<A>", "rml:baseIRI ex:a/ ;").replace("ex:a/", "<http://e/a/>"),
        map("<B>", "")
    );
    let run = import_as(
        "base",
        &[PEOPLE],
        &mapping,
        &["people.json", "--base", "http://e/b/"],
    );
    assert_eq!(
        run.out.unwrap(),
        ["<e:a/1> <e:p> <e:o> .", "<e:b/1> <e:p> <e:o> ."],
        "{}",
        run.err
    );
    let run = import("no-base", &[PEOPLE], &mapping);
    assert!(run.err.contains("not absolute"), "{}", run.err);
}

#[test]
fn json_lines_and_row_provenance() {
    let files = [("log.jsonl", "{\"v\": 1}\n\n{\"v\": 2}\n")];
    let mapping = "<L> rml:logicalSource [ rml:source \"log.jsonl\" ; rml:referenceFormulation rml:JSONPath ] ;
        rml:subjectMap [ rml:template \"http://e/{$.v}\" ] .";
    let args = ["log.jsonl", "--base", "http://e/", "--row-provenance"];
    let run = import_as("lines", &files, mapping, &args);
    let prov = "<http://www.w3.org/ns/prov#wasDerivedFrom>";
    let expected = [
        format!("<e:1> {prov} <e:log/row/1> ."),
        format!("<e:2> {prov} <e:log/row/2> ."),
    ];
    assert_eq!(run.out.unwrap(), expected, "{}", run.err);
}

#[test]
fn a_file_name_tells_the_format() {
    for name in ["a.json", "a.geojson", "a.jsonl", "a.NDJSON"] {
        let tag = format!("format-{name}");
        let mapping = format!(
            "<A> rml:logicalSource [ rml:source \"{name}\" ] ; \
             rml:subjectMap [ rml:template \"http://e/{{id}}\" ; rml:class ex:C ] ."
        );
        let type_of_1 = "<e:1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <e:C> .";
        check(&tag, &[(name, "{\"id\":1}\n")], &mapping, &[type_of_1]);
        // Without a mapping it is not read as CSV.
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tabular-rml-{tag}"));
        let run = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
            .current_dir(path)
            .args(["tabular", name, "--out", "direct.nq"])
            .output()
            .unwrap();
        let err = String::from_utf8(run.stderr).unwrap();
        assert!(err.contains("a JSON file needs an RML mapping"), "{err}");
        assert_eq!(run.status.code(), Some(1));
    }
}

#[test]
fn csv_files_with_declared_nulls() {
    let map = |null: &str| {
        format!(
            "<C> rml:logicalSource [ rml:source [ rml:path \"c.csv\" ; rml:encoding rml:UTF-8 ; rml:compression rml:none {null} ] ] ;
             rml:subjectMap [ rml:template \"http://e/{{id}}\" ] ;
             rml:predicateObjectMap [ rml:predicate ex:p ; rml:objectMap [ rml:reference \"v\" ] ] ."
        )
    };
    let files = [("c.csv", "id,v\n1,x\n2,NULL\n3,\n4,-\n")];
    check(
        "nulls",
        &files,
        &map("; rml:null \"NULL\", \"-\""),
        &["<e:1> <e:p> \"x\" ."],
    );
    check(
        "no-nulls",
        &files,
        &map(""),
        &[
            "<e:1> <e:p> \"x\" .",
            "<e:2> <e:p> \"NULL\" .",
            "<e:4> <e:p> \"-\" .",
        ],
    );
}

#[test]
fn only_given_files_are_read() {
    let map = object("rml:reference \"$.name\"");
    let names = ["<e:1> <e:p> \"Ann Lee\" .", "<e:2> <e:p> \"Bo\" ."];
    let other = ("x/people.json", "{\"people\": []}");
    // The same file name in another directory, or a file under another name.
    let moved = [("x/people.json", PEOPLE.1)];
    assert_eq!(import("moved", &moved, &map).out.unwrap(), names);
    let run = import_as(
        "bound",
        &[("p.json", PEOPLE.1)],
        &map,
        &["people.json=p.json"],
    );
    assert_eq!(run.out.unwrap(), names);
    // The same path wins over the same name.
    assert_eq!(
        import_as(
            "both",
            &[PEOPLE, other],
            &map,
            &["x/people.json", "./people.json"]
        )
        .out
        .unwrap(),
        names
    );
    // The file exists, but it was not given.
    let run = import_as("not-given", &[PEOPLE, CITIES], &map, &["cities.csv"]);
    assert_eq!(run.code, Some(1));
    assert!(
        run.err
            .contains("the mapping reads \"people.json\": give that file"),
        "{}",
        run.err
    );
    let run = import(
        "two",
        &[("x/people.json", PEOPLE.1), ("y/people.json", PEOPLE.1)],
        &map,
    );
    assert!(run.err.contains("matches several files"), "{}", run.err);
}

#[test]
fn mistakes_that_would_import_nothing_are_reported() {
    let warned = |tag: &str, mapping: &str| {
        let run = import(tag, &[PEOPLE], mapping);
        assert_eq!(run.code, Some(0), "{}", run.err);
        run.err
    };
    let err = warned("wrong-reference", &object("rml:reference \"$.nam\""));
    assert!(
        err.contains("\"$.nam\" gave no value in any record of people.json"),
        "{err}"
    );
    let err = warned(
        "wrong-iterator",
        &object("rml:reference \"$.name\"").replace("$.people[*]", "$.person[*]"),
    );
    assert!(
        err.contains("\"$.person[*]\" matched nothing in people.json"),
        "{err}"
    );
    // A mapping without a triples map used to pass as an import of nothing.
    check_error(
        "no-map",
        &[PEOPLE],
        "<P> a rml:TriplesMap .",
        "no triples map",
    );
    check_error(
        "no-source",
        &[PEOPLE],
        &format!("<P> {SUBJECT} ."),
        "no rr:logicalTable or rml:logicalSource",
    );
}

#[test]
fn unsupported_and_wrong_mappings_are_errors() {
    let ok = object("rml:reference \"$.name\"");
    let with = |from: &str, to: &str| {
        assert!(ok.contains(from), "{from}");
        ok.replace(from, to)
    };
    for (tag, mapping, message) in [
        (
            "xpath",
            with("rml:JSONPath", "rml:XPath"),
            "unsupported rml:referenceFormulation XPath",
        ),
        (
            "formulation",
            with("rml:JSONPath", "ex:Other"),
            "unsupported rml:referenceFormulation http://e/Other",
        ),
        (
            "target",
            with("rml:reference", "rml:logicalTarget ex:t ; rml:reference"),
            "unsupported RML construct rml:logicalTarget",
        ),
        (
            "star",
            with(
                "rml:reference",
                "<http://w3id.org/rml/star/x> 1 ; rml:reference",
            ),
            "unsupported RML construct",
        ),
        (
            "zip",
            with("rml:path", "rml:compression rml:zip ; rml:path"),
            "unsupported rml:compression rml:zip",
        ),
        (
            "utf16",
            with("rml:path", "rml:encoding rml:UTF-16 ; rml:path"),
            "unsupported rml:encoding rml:UTF-16",
        ),
        (
            "no-path",
            with("rml:path \"people.json\"", ""),
            "resource with an rml:path",
        ),
        (
            "iterator",
            with("$.people[*]", "$.people[?(@.id)]"),
            "filters are not supported",
        ),
        (
            "reference",
            with("$.name", "$.name["),
            "invalid JSONPath \"$.name[\"",
        ),
        (
            "two-values",
            with("rml:reference", "rml:constant 1 ; rml:reference"),
            "exactly one of",
        ),
        (
            "two-types",
            with(
                "rml:reference",
                "rml:language \"en\" ; rml:datatypeMap [ rml:constant xsd:int ] ; rml:reference",
            ),
            "more than one datatype or language",
        ),
        // RMLTC0004b, RMLTC0012d, RMLTC0024a.
        (
            "literal-subject",
            with("rml:template", "rml:termType rml:Literal ; rml:template"),
            "only valid in object position",
        ),
        (
            "two-subjects",
            with(
                "rml:predicateObjectMap",
                "rml:subjectMap [ rml:constant ex:s ] ; rml:predicateObjectMap",
            ),
            "more than one rr:subjectMap",
        ),
        (
            "constant-type",
            with(
                "rml:template \"http://e/{$.id}\"",
                "rml:constant ex:s ; rml:termType rml:BlankNode",
            ),
            "not of the rr:termType rr:BlankNode",
        ),
        // RMLTC0023a to RMLTC0023e.
        ("open-brace", with("{$.id}", "{$.id"), "unclosed"),
        ("close-brace", with("{$.id}", "$.id}"), "unbalanced"),
        (
            "csv-iterator",
            with("rml:JSONPath", "rml:CSV"),
            "must not have an rml:iterator",
        ),
    ] {
        check_error(tag, &[PEOPLE], &mapping, message);
    }
}

#[test]
fn a_loaded_import_answers_queries() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("tabular-rml-query");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("people.json"), PEOPLE.1).unwrap();
    std::fs::write(
        dir.join("map.ttl"),
        format!("{PREFIXES}{}", object("rml:reference \"$.height\"")),
    )
    .unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .current_dir(&dir)
        .args([
            "tabular",
            "people.json",
            "--mapping",
            "map.ttl",
            "--format",
            "csv",
            "--query",
        ])
        .arg("SELECT ?s { ?s <http://e/p> ?h FILTER(?h > 1.6) }")
        .output()
        .unwrap();
    assert!(run.status.success());
    assert_eq!(
        String::from_utf8(run.stdout)
            .unwrap()
            .trim_end()
            .replace('\r', ""),
        "s\nhttp://e/1"
    );
}

/// The parser of the mapping labels blank nodes at random, which must not reach the output.
#[test]
fn statements_come_in_the_order_of_the_mapping() {
    let keys = ["h", "c", "a", "f", "b", "g", "e", "d"];
    let maps: String = keys
        .iter()
        .map(|k| format!(";\n  rml:predicateObjectMap [ rml:predicate ex:{k} ; rml:objectMap [ rml:constant \"{k}\" ] ]"))
        .collect();
    let run = import(
        "order",
        &[("people.json", r#"{"id":1}"#)],
        &people("$", &format!("{SUBJECT} {maps}")),
    );
    assert_eq!(run.code, Some(0), "{}", run.err);
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("tabular-rml-order/out.nq");
    let text = std::fs::read_to_string(path).unwrap();
    let order: Vec<&str> = text.lines().filter_map(|l| l.split('"').nth(1)).collect();
    assert_eq!(order, keys);
}
