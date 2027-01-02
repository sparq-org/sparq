//! `=` and `<` compare `xsd:hexBinary` and `xsd:base64Binary` by their bytes, not by their text.

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::query;

const XSD: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> PREFIX : <http://ex/> ";

fn values(graph: &Graph, text: &str) -> Vec<String> {
    let result = query(graph, &format!("{XSD}{text}")).unwrap();
    let cell = |c: &Option<Term>| match c {
        Some(Term::Literal(l)) => l.value().to_owned(),
        Some(other) => other.to_string(),
        None => "-".to_owned(),
    };
    result.rows.iter().map(|row| row.iter().map(cell).collect::<Vec<_>>().join(" ")).collect()
}

fn graph(triples: &str) -> Graph {
    let prefixes = "@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . ";
    Graph::load_str(&format!("{prefixes}{triples}"), "turtle").unwrap()
}

/// `true`, `false`, or `-` for an error, for each operator. The operands are constants, then
/// stored values.
fn compare(a: &str, b: &str) -> [String; 6] {
    ["=", "!=", "<", "<=", ">", ">="].map(|op| {
        let constants = values(&graph(""), &format!("SELECT (({a} {op} {b}) AS ?x) {{}}"));
        let stored = graph(&format!(":s :a {a} ; :b {b} ."));
        let bound = values(&stored, &format!("SELECT ((?a {op} ?b) AS ?x) {{ :s :a ?a ; :b ?b }}"));
        assert_eq!(constants, bound, "{a} {op} {b}");
        bound[0].clone()
    })
}

const EQUAL: [&str; 6] = ["true", "false", "false", "true", "false", "true"];
const LESS: [&str; 6] = ["false", "true", "true", "true", "false", "false"];
const ERROR: [&str; 6] = ["-"; 6];

#[test]
fn the_bytes_decide() {
    let hex = |s: &str| format!("\"{s}\"^^xsd:hexBinary");
    let base64 = |s: &str| format!("\"{s}\"^^xsd:base64Binary");
    for (a, b, expected) in [
        (hex("FF"), hex("ff"), EQUAL),
        (hex("0aBc"), hex("0AbC"), EQUAL),
        (hex(""), hex("00"), LESS),
        (hex("aa"), hex("FF"), LESS),
        (hex("0a"), hex("0A00"), LESS),
        (hex("9f"), hex("A0"), LESS),
        (base64("/w=="), base64("/ w = ="), EQUAL),
        (base64(""), base64("AA=="), LESS),
        // aa, ff
        (base64("qg=="), base64("/w=="), LESS),
        // ff, ff 00
        (base64("/w=="), base64("/wA="), LESS),
        // ff 0f, ff f0 00
        (base64("/w8="), base64("//AA"), LESS),
        // Text: digits before letters before `+` and `/`. Bytes: letters first.
        (base64("Zm9v"), base64("0m9v"), LESS),
        (base64("9999"), base64("++++"), LESS),
    ] {
        assert_eq!(compare(&a, &b), expected, "{a} {b}");
        let reverse = compare(&b, &a);
        assert_eq!(reverse[..2], expected[..2], "{b} {a}");
        assert_eq!([&reverse[4], &reverse[2]], [expected[2], expected[4]], "{b} {a}");
    }
}

#[test]
fn other_operands_are_errors() {
    let hex = "\"FF\"^^xsd:hexBinary";
    for other in [
        // Ill-formed.
        "\"F\"^^xsd:hexBinary",
        "\"fg\"^^xsd:hexBinary",
        "\" ff\"^^xsd:hexBinary",
        "\"/w==\"^^xsd:base64Binary",
        "\"FF\"",
        "255",
    ] {
        assert_eq!(compare(hex, other), ERROR, "{other}");
        assert_eq!(compare(other, hex), ERROR, "{other}");
    }
    let base64 = "\"/w==\"^^xsd:base64Binary";
    // Too short, a wrong character, padding in the middle, bits after the last byte, spaces.
    for wrong in ["/w=", "/w", "/", "/w-=", "/w=A", "/x==", "/w9=", "====", " /w==", "/w== ", "/  w=="] {
        let wrong = format!("\"{wrong}\"^^xsd:base64Binary");
        assert_eq!(compare(base64, &wrong), ERROR, "{wrong}");
    }
    // Not a value, so not known to differ from text with a language either.
    assert_eq!(compare("\"F\"^^xsd:hexBinary", "\"F\"@en"), ERROR);
    // Other datatypes still compare their text.
    assert_eq!(compare("\"a\"^^xsd:token", "\"b\"^^xsd:token"), LESS);
    // The same literal is equal to itself, whatever its datatype means by it.
    assert_eq!(values(&graph(""), "SELECT ((\"F\"^^xsd:hexBinary = \"F\"^^xsd:hexBinary) AS ?x) {}"), ["true"]);
}

#[test]
fn joins_and_lists_find_other_spellings() {
    let g = graph(
        ":a :sum \"c0FFee\"^^xsd:hexBinary . :b :sum \"beef\"^^xsd:hexBinary .
         :x :digest \"C0ffEE\"^^xsd:hexBinary . :y :digest \"BEE0\"^^xsd:hexBinary .
         :p :blob \"/ w==\"^^xsd:base64Binary . :q :copy \"/w==\"^^xsd:base64Binary .",
    );
    let pairs = values(&g, "SELECT ?f ?g { ?f :sum ?s . ?g :digest ?d FILTER(?s = ?d) }");
    assert_eq!(pairs, ["<http://ex/a> <http://ex/x>"]);
    let pairs = values(&g, "SELECT ?f ?g { ?f :blob ?s . ?g :copy ?d FILTER(?s = ?d) }");
    assert_eq!(pairs, ["<http://ex/p> <http://ex/q>"]);
    let found = values(&g, "SELECT ?f { ?f :sum ?s FILTER(?s = \"BEEF\"^^xsd:hexBinary) }");
    assert_eq!(found, ["<http://ex/b>"]);
    let found = values(&g, "SELECT ?f { ?f :sum ?s FILTER(?s IN (1, \"BEEF\"^^xsd:hexBinary)) }");
    assert_eq!(found, ["<http://ex/b>"]);
}
