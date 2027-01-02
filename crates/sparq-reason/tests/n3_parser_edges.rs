//! N3 / Turtle parser edge + error paths — the lowest-covered module in sparq-reason.
//!
//! 🤖 SPARQ agent — sq-qcnn test-quality slice.
//!
//! Drives the public parser API (`parse`, `parse_with_base`, `parse_turtle_with_base`) over the
//! genuinely-dark branches: quantifiers, `@keywords`, the `is…of` / `has` / `<-` predicate
//! sugars, IRI + pname + string + number lexing edge cases, triple-quoted strings, language-tag
//! validation, relative-IRI (RFC 3986) resolution, collections / bnode property lists, and the
//! STRICT-Turtle rejections of N3-only constructs. Each success path asserts the EXACT parsed
//! Term shape; each error path asserts `is_err()` (the parser must REPORT, never panic).

use sparq_reason::n3::parser::{parse, parse_turtle_with_base, parse_with_base};
use sparq_reason::n3::serialize::serialize_facts;
use sparq_reason::n3::Term;

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

fn iri(s: &str) -> Term {
    Term::Iri(s.into())
}

// ---------- @forAll / @forSome quantifiers ----------

#[test]
fn for_all_quantifier_makes_a_universal_variable() {
    // @forAll <x> declares x as a UNIVERSAL — it becomes a Var in the facts.
    let p = parse("@forAll <http://ex/x> . <http://ex/x> <http://ex/p> <http://ex/o> .")
        .expect("forAll");
    assert!(
        matches!(&p.facts[0][0], Term::Var(_)),
        "the @forAll-quantified subject is a variable; got {:?}",
        p.facts[0][0]
    );
}

#[test]
fn for_some_quantifier_makes_an_existential_blank() {
    // @forSome <y> declares y as an EXISTENTIAL — a blank node in the facts.
    let p = parse("@forSome <http://ex/y> . <http://ex/y> <http://ex/p> <http://ex/o> .")
        .expect("forSome");
    assert!(
        matches!(&p.facts[0][0], Term::Blank(_)),
        "the @forSome-quantified subject is a blank; got {:?}",
        p.facts[0][0]
    );
}

#[test]
fn strict_turtle_rejects_quantifiers() {
    assert!(
        parse_turtle_with_base(
            "@forAll <http://ex/x> . <http://ex/x> <http://ex/p> <http://ex/o> .",
            ""
        )
        .is_err(),
        "quantifiers are not Turtle"
    );
}

// ---------- @prefix / @base / PREFIX / BASE dot discipline ----------

#[test]
fn sparql_style_prefix_and_base_without_dot() {
    // SPARQL-style PREFIX / BASE (no trailing dot) are accepted in N3.
    let p = parse("PREFIX ex: <http://ex/>\nBASE <http://base/>\n<rel> ex:p ex:o .")
        .expect("SPARQL-style directives");
    assert_eq!(
        p.facts[0][0],
        iri("http://base/rel"),
        "BASE resolves the relative subject"
    );
    assert_eq!(
        p.facts[0][1],
        iri("http://ex/p"),
        "PREFIX expands the predicate"
    );
}

#[test]
fn strict_turtle_rejects_at_prefix_without_final_dot() {
    // In strict Turtle, `@prefix` MUST end with a dot.
    assert!(
        parse_turtle_with_base("@prefix ex: <http://ex/> <http://ex/s> ex:p ex:o .", "").is_err(),
        "@prefix needs a final dot in Turtle"
    );
}

// ---------- is…of / has / <- predicate sugar ----------

#[test]
fn is_of_inverse_swaps_subject_and_object() {
    // `B is P of A` asserts (A P B).
    let p = parse("<http://ex/b> is <http://ex/p> of <http://ex/a> .").expect("is..of");
    assert_eq!(
        p.facts[0],
        [iri("http://ex/a"), iri("http://ex/p"), iri("http://ex/b")],
        "`B is P of A` ⊢ (A P B)"
    );
}

#[test]
fn is_predicate_without_of_is_an_error() {
    // `is P` must be followed by `of`.
    assert!(
        parse("<http://ex/b> is <http://ex/p> <http://ex/a> .").is_err(),
        "`is P` without `of` is a parse error"
    );
}

#[test]
fn has_keyword_is_explicit_forward_predicate() {
    // `S has P O` is plain (S P O).
    let p = parse("<http://ex/s> has <http://ex/p> <http://ex/o> .").expect("has");
    assert_eq!(
        p.facts[0],
        [iri("http://ex/s"), iri("http://ex/p"), iri("http://ex/o")],
        "`S has P O` ⊢ (S P O)"
    );
}

#[test]
fn strict_turtle_rejects_is_of_and_has() {
    assert!(
        parse_turtle_with_base("<http://ex/b> is <http://ex/p> of <http://ex/a> .", "").is_err(),
        "is..of is not Turtle"
    );
    assert!(
        parse_turtle_with_base("<http://ex/s> has <http://ex/p> <http://ex/o> .", "").is_err(),
        "has is not Turtle"
    );
}

// ---------- IRI + pname lexing edge cases ----------

#[test]
fn iri_unicode_escape_is_decoded() {
    // A inside an IRIREF decodes to 'A'.
    let p = parse("<http://ex/\\u0041> <http://ex/p> <http://ex/o> .").expect("iri escape");
    assert_eq!(p.facts[0][0], iri("http://ex/A"), "\\u0041 -> A in the IRI");
}

#[test]
fn iri_with_bad_unicode_escape_is_an_error() {
    assert!(
        parse("<http://ex/\\uXYZW> <http://ex/p> <http://ex/o> .").is_err(),
        "non-hex \\u escape in an IRI is an error"
    );
}

#[test]
fn unterminated_iri_is_an_error() {
    assert!(
        parse("<http://ex/unclosed").is_err(),
        "an unterminated IRI is reported"
    );
}

#[test]
fn prefixed_name_with_escaped_local_punctuation() {
    // PN_LOCAL_ESC: a backslash-escaped reserved punctuation char (here `!`) is part of the
    // local name literally. (`:` is NOT in the escape set — it is a literal pname char.)
    let p = parse("@prefix ex: <http://ex/> . ex:a\\!b <http://ex/p> <http://ex/o> .")
        .expect("escaped pname");
    assert_eq!(
        p.facts[0][0],
        iri("http://ex/a!b"),
        "escaped '!' joins the local name"
    );
    // An ILLEGAL escape (a letter is not a reserved punctuation char) is a parse error.
    assert!(
        parse("@prefix ex: <http://ex/> . ex:a\\zb <http://ex/p> <http://ex/o> .").is_err(),
        "an illegal pname escape is reported"
    );
}

#[test]
fn strict_turtle_rejects_local_name_starting_with_hyphen() {
    assert!(
        parse_turtle_with_base(
            "@prefix ex: <http://ex/> . ex:-x <http://ex/p> <http://ex/o> .",
            ""
        )
        .is_err(),
        "a Turtle local name cannot start with '-'"
    );
}

// ---------- string-literal lexing ----------

#[test]
fn triple_quoted_string_preserves_newlines() {
    let p = parse("<http://ex/s> <http://ex/p> \"\"\"line1\nline2\"\"\" .").expect("triple-quoted");
    assert_eq!(
        p.facts[0][2],
        Term::Lit("line1\nline2".into(), format!("{}string", XSD), None),
        "triple-quoted literal keeps the embedded newline"
    );
}

#[test]
fn string_escapes_are_decoded() {
    let p = parse("<http://ex/s> <http://ex/p> \"a\\tb\\nc\" .").expect("escapes");
    assert_eq!(
        p.facts[0][2],
        Term::Lit("a\tb\nc".into(), format!("{}string", XSD), None),
        "\\t and \\n decode to tab + newline"
    );
}

#[test]
fn unterminated_string_literal_is_an_error() {
    assert!(
        parse("<http://ex/s> <http://ex/p> \"unterminated .").is_err(),
        "unterminated literal"
    );
}

// ---------- language tags ----------

#[test]
fn language_tag_is_lowercased_and_carries_lang_string() {
    let rdf_lang = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
    let p = parse("<http://ex/s> <http://ex/p> \"txt\"@EN-US .").expect("lang tag");
    assert_eq!(
        p.facts[0][2],
        Term::Lit("txt".into(), rdf_lang.into(), Some("en-us".into())),
        "language tag is lowercased and typed rdf:langString"
    );
}

#[test]
fn a_language_tag_may_end_with_a_base_direction() {
    let datatype = "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString";
    for parse in [parse_with_base, parse_turtle_with_base] {
        let p = parse("<http://ex/s> <http://ex/p> \"txt\"@AR-eg--rtl .", "").expect("direction");
        let expected = Term::Lit("txt".into(), datatype.into(), Some("ar-eg--rtl".into()));
        assert_eq!(p.facts[0][2], expected);
        for tag in ["ar--", "ar--up", "ar--RTL", "ar--rtl--ltr", "--rtl"] {
            assert!(parse(&format!("<http://ex/s> <http://ex/p> \"txt\"@{tag} ."), "").is_err(), "{tag}");
        }
    }
}

#[test]
fn digit_leading_language_tag_is_an_error() {
    assert!(
        parse("<http://ex/s> <http://ex/p> \"txt\"@1bad .").is_err(),
        "a language tag must start with a letter"
    );
}

// ---------- number lexing ----------

#[test]
fn signed_integer_decimal_and_double_literals() {
    let p = parse("<http://ex/s> <http://ex/p> -42, +3.5, 1.0e10 .").expect("numbers");
    let objs: Vec<&Term> = p.facts.iter().map(|t| &t[2]).collect();
    assert!(
        objs.contains(&&Term::Lit("-42".into(), format!("{}integer", XSD), None)),
        "signed int"
    );
    assert!(
        objs.contains(&&Term::Lit("+3.5".into(), format!("{}decimal", XSD), None)),
        "signed dec"
    );
    assert!(
        objs.contains(&&Term::Lit("1.0e10".into(), format!("{}double", XSD), None)),
        "double"
    );
}

// ---------- collections + bnode property lists ----------

#[test]
fn empty_collection_is_the_empty_list_term() {
    let p = parse("<http://ex/s> <http://ex/p> ( ) .").expect("empty collection");
    assert_eq!(
        p.facts[0][2],
        Term::List(vec![]),
        "() is the empty List term"
    );
}

#[test]
fn nonempty_collection_is_a_list_term() {
    let p =
        parse("<http://ex/s> <http://ex/p> ( <http://ex/a> <http://ex/b> ) .").expect("collection");
    assert_eq!(
        p.facts[0][2],
        Term::List(vec![iri("http://ex/a"), iri("http://ex/b")]),
        "( a b ) is a first-class List term"
    );
}

#[test]
fn unterminated_collection_is_an_error() {
    assert!(
        parse("<http://ex/s> <http://ex/p> ( <http://ex/a>").is_err(),
        "an unterminated collection is reported"
    );
}

#[test]
fn bnode_property_list_creates_a_blank_subject() {
    // `[ :q :o ]` as object: emits (s p _:b) plus (_:b q o).
    let p = parse("<http://ex/s> <http://ex/p> [ <http://ex/q> <http://ex/o> ] .")
        .expect("bnode propertylist");
    assert_eq!(
        p.facts.len(),
        2,
        "the outer triple + the bnode's own triple"
    );
    // One fact has a Blank object (the bnode), one has the Blank as subject of (q o).
    assert!(
        p.facts
            .iter()
            .any(|t| matches!(t[2], Term::Blank(_)) && t[1] == iri("http://ex/p")),
        "outer (s p _:b) with a blank object"
    );
    assert!(
        p.facts
            .iter()
            .any(|t| matches!(t[0], Term::Blank(_)) && t[1] == iri("http://ex/q")),
        "inner (_:b q o)"
    );
}

// ---------- relative-IRI (RFC 3986) resolution ----------

#[test]
fn relative_iri_resolution_handles_fragment_dotdot_and_dot() {
    // Resolve `#frag`, `../x`, and `./x` against a base with a path.
    let p = parse_with_base(
        "<#frag> <http://ex/p> <http://ex/o> .",
        "http://base/dir/file",
    )
    .expect("fragment");
    assert_eq!(
        p.facts[0][0],
        iri("http://base/dir/file#frag"),
        "fragment appends to base"
    );

    let p2 = parse_with_base(
        "<../x> <http://ex/p> <http://ex/o> .",
        "http://base/dir1/file",
    )
    .expect("dotdot");
    assert_eq!(
        p2.facts[0][0],
        iri("http://base/x"),
        "../ pops one path segment"
    );

    let p3 = parse_with_base(
        "<./x> <http://ex/p> <http://ex/o> .",
        "http://base/dir/file",
    )
    .expect("dot");
    assert_eq!(
        p3.facts[0][0],
        iri("http://base/dir/x"),
        "./ stays in the current directory"
    );
}

// ---------- rules + sameAs sugar ----------

#[test]
fn forward_backward_rules_and_sameas_sugar() {
    let p = parse(
        "{ ?x <http://ex/p> ?y } => { ?x <http://ex/q> ?y } .\n\
         { <http://ex/a> <http://ex/r> <http://ex/b> } <= true .\n\
         <http://ex/a> = <http://ex/b> .",
    )
    .expect("rules + sameAs");
    assert_eq!(p.rules.len(), 1, "one forward rule");
    assert_eq!(p.backward_rules.len(), 1, "one backward rule");
    assert!(
        p.backward_rules[0].premise.is_empty(),
        "`<= true` is an empty premise"
    );
    let owl_same = "http://www.w3.org/2002/07/owl#sameAs";
    assert!(
        p.facts.iter().any(|t| t[1] == iri(owl_same)),
        "`=` desugars to owl:sameAs"
    );
}

// ---------- names, numbers and keywords ----------

#[test]
fn the_usual_prefixes_need_no_declaration() {
    for (prefix, namespace) in [
        ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
        ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
        ("owl", "http://www.w3.org/2002/07/owl#"),
        ("xsd", XSD),
        ("log", "http://www.w3.org/2000/10/swap/log#"),
        ("math", "http://www.w3.org/2000/10/swap/math#"),
        ("string", "http://www.w3.org/2000/10/swap/string#"),
        ("list", "http://www.w3.org/2000/10/swap/list#"),
        ("time", "http://www.w3.org/2000/10/swap/time#"),
    ] {
        let src = format!("<http://ex/s> <http://ex/p> {prefix}:x .");
        let p = parse(&src).unwrap_or_else(|e| panic!("{src}: {e}"));
        assert_eq!(p.facts[0][2], iri(&format!("{namespace}x")));
        assert!(parse_turtle_with_base(&src, "").is_err(), "{src} is not Turtle");
        // A declaration wins.
        let p = parse(&format!("@prefix {prefix}: <http://own/> . {src}")).unwrap();
        assert_eq!(p.facts[0][2], iri("http://own/x"));
    }
}

#[test]
fn a_document_that_names_its_keywords_may_drop_the_colon_elsewhere() {
    let p = parse("@prefix : <http://ex/> . @keywords a, is, of . x a y . x p z .").unwrap();
    let ex = |s: &str| iri(&format!("http://ex/{s}"));
    assert_eq!(
        p.facts,
        [[ex("x"), iri(RDF_TYPE), ex("y")], [ex("x"), ex("p"), ex("z")]]
    );
    for src in ["x a y .", "@keywords a, of . x p of .", "@keywords a . x p ."] {
        let src = format!("@prefix : <http://ex/> . {src}");
        assert!(parse(&src).is_err(), "{src}");
    }
}

#[test]
fn the_explicit_keyword_forms_are_n3_only() {
    let boolean = |s: &str| Term::Lit(s.into(), format!("{XSD}boolean"), None);
    // They are keywords whatever `@keywords` lists.
    for keywords in ["", "@keywords of ."] {
        let src = format!("@prefix : <http://ex/> . {keywords} :s :p @true , @false ; @a :C .");
        let p = parse(&src).unwrap_or_else(|e| panic!("{src}: {e}"));
        let objects: Vec<_> = p.facts.iter().map(|t| t[2].clone()).collect();
        assert_eq!(objects, [boolean("true"), boolean("false"), iri("http://ex/C")]);
        assert_eq!(p.facts[2][1], iri(RDF_TYPE));
    }
    for src in [":s :p @true .", ":s :p @false .", ":s @a :C ."] {
        let src = format!("@prefix : <http://ex/> . {src}");
        assert!(parse_turtle_with_base(&src, "").is_err(), "{src}");
    }
}

#[test]
fn names_outside_ascii_are_read_whole() {
    let read = |o: &str| {
        let src = format!("{{ <http://ex/s> <http://ex/p> {o} . <http://ex/s> <http://ex/q> 1 }} => {{ :a :b :c }} .");
        let p = parse(&src).unwrap_or_else(|e| panic!("{src}: {e}"));
        p.rules[0].premise[0][2].clone()
    };
    for name in ["é", "naïve", "日本", "x𝒳y"] {
        assert_eq!(read(&format!("?{name}")), Term::Var(name.into()));
    }
    for label in ["é", "b.é", "b._c", "b.-c", "b.1", "日.本"] {
        let p = parse(&format!("<http://ex/s> <http://ex/p> _:{label} .")).unwrap();
        assert_eq!(p.facts[0][2], Term::Blank(label.into()));
    }
}

#[test]
fn a_number_ends_before_what_can_not_continue_it() {
    let object = |o: &str| parse(&format!("<http://ex/s> <http://ex/p> {o}")).map(|p| p.facts);
    let number = |lex: &str, dt: &str| Term::Lit(lex.into(), format!("{XSD}{dt}"), None);
    for (src, lex, dt) in [
        ("1e5. <http://ex/s> <http://ex/q> 2 .", "1e5", "double"),
        ("1.5. <http://ex/s> <http://ex/q> 2 .", "1.5", "decimal"),
        ("1. <http://ex/s> <http://ex/q> 2 .", "1", "integer"),
        ("1. 2 <http://ex/q> 3 .", "1", "integer"),
        ("-1.5E+3 . <http://ex/s> <http://ex/q> 2 .", "-1.5E+3", "double"),
    ] {
        let facts = object(src).unwrap_or_else(|e| panic!("{src}: {e}"));
        assert_eq!(facts.len(), 2, "{src}");
        assert_eq!(facts[0][2], number(lex, dt), "{src}");
    }
    // An exponent needs a digit before it.
    for src in ["+e5 .", "-e5 .", ".e5 ."] {
        assert!(object(src).is_err(), "{src}");
    }
}

#[test]
fn an_absolute_iri_is_kept_as_written() {
    for absolute in ["http://ex/a/../b", "urn:x:y", "mailto:a@b", "x+y-z.1:p"] {
        let p = parse_with_base(&format!("<s> <p> <{absolute}> ."), "http://base/d/").unwrap();
        assert_eq!(p.facts[0][0], iri("http://base/d/s"));
        assert_eq!(p.facts[0][2], iri(absolute));
    }
}

#[test]
fn a_blank_in_a_premise_list_is_the_rules_variable() {
    let p = parse(
        "@prefix : <http://ex/> . { :a :p ( _:b ( _:b ) ) . _:b :q :c } => { :r :is ( _:b _:new ) } .",
    )
    .unwrap();
    let rule = &p.rules[0];
    let var = rule.premise[1][0].clone();
    assert!(matches!(var, Term::Var(_)), "{var:?}");
    assert_eq!(
        rule.premise[0][2],
        Term::List(vec![var.clone(), Term::List(vec![var.clone()])])
    );
    // A blank that only the conclusion mentions stays one.
    assert_eq!(
        rule.conclusion[0][2],
        Term::List(vec![var, Term::Blank("new".into())])
    );
}

// ---------- generic malformed input ----------

#[test]
fn assorted_malformed_documents_report_errors() {
    for bad in [
        "<http://ex/s> <http://ex/p>", // missing object + terminator
        "{ ?x <http://ex/p> ?y => .",  // unbalanced formula brace
        "@prefix ex <http://ex/> . ex:s ex:p ex:o .", // missing ':' after prefix name
        "<http://ex/s> <http://ex/p> \"v\"^^ .", // missing datatype after ^^
    ] {
        assert!(parse(bad).is_err(), "expected a parse error for: {:?}", bad);
    }
}

#[test]
fn type_keyword_a_expands_to_rdf_type() {
    let p = parse("<http://ex/s> a <http://ex/T> .").expect("a keyword");
    assert_eq!(p.facts[0][1], iri(RDF_TYPE), "`a` is rdf:type");
}

// ---------- multibyte pname bytes (sq-t8z0r fuzz regression, GH #1903) ----------
//
// 🤖 SPARQ agent. The randomized fuzz lane (parse_rif_n3) found the
// byte-wise lexer splitting a UTF-8 character in half: continuation bytes 0x85 /
// 0xA0 read as U+0085 NEL / U+00A0 NBSP through `(byte as char).is_whitespace()`,
// stopping a pname scan MID-character, and the subsequent
// `str::from_utf8(..).unwrap()` panicked (parser.rs read_pname_prefix). In valid
// UTF-8 those byte values only ever occur as continuation bytes, so the fix makes
// byte-level whitespace strictly ASCII. These inputs must parse (or Err) — never panic.

#[test]
fn pname_prefix_with_multibyte_char_containing_0xa0_continuation_byte_does_not_panic() {
    // U+0460 'Ѡ' encodes as D1 A0 — the A0 continuation byte used to read as NBSP
    // whitespace and split the prefix scan mid-character (the fuzz crash).
    let p = parse("@prefix p\u{0460}x: <http://example.org/> . p\u{0460}x:s p\u{0460}x:p p\u{0460}x:o .")
        .expect("a pname prefix containing U+0460 is legal PN_CHARS");
    assert_eq!(p.facts.len(), 1);
    assert_eq!(p.facts[0][0], iri("http://example.org/s"));
}

#[test]
fn pname_with_char_containing_0x85_continuation_byte_does_not_panic() {
    // U+0085 NEL encodes as C2 85 — the 85 continuation byte used to split the scan.
    // Whether this parses or errors is secondary; it must not panic.
    let _ = parse("@prefix p\u{0085}: <http://example.org/> . p\u{0085}:s p\u{0085}:p p\u{0085}:o .");
    // And in subject position via a prefixed-name token.
    let _ = parse("@prefix e: <http://example.org/> . e:a\u{0460}b e:p e:o .");
}

// ---------- where one token ends and the next one starts ----------

const PREFIXES: &str = "@prefix : <http://ex/> . @prefix a.b: <http://ex/ab/> . @prefix base: <http://ex/base/> . \
                        @prefix Prefix: <http://ex/prefix/> . @prefix true.z: <http://ex/tz/> . \
                        @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . ";

/// `src` and `spaced` read as the same statements, as N3 and, with `turtle`, as Turtle too.
fn same(turtle: bool, src: &str, spaced: &str) {
    let base = "http://ex/doc";
    let read = |s: &str| {
        let s = format!("{PREFIXES}{s}");
        let n3 = parse_with_base(&s, base).unwrap_or_else(|e| panic!("{s}: {e}"));
        let ttl = turtle.then(|| {
            parse_turtle_with_base(&s, base)
                .unwrap_or_else(|e| panic!("{s}: {e}"))
                .facts
        });
        (
            n3.facts,
            format!("{:?}{:?}", n3.rules, n3.backward_rules),
            ttl,
        )
    };
    let got = read(src);
    assert_eq!(got, read(spaced), "{src} against {spaced}");
    assert!(
        !got.0.is_empty() || got.1.len() > "[][]".len(),
        "{src} states something"
    );
}

fn refused(src: &str) {
    let got = parse_with_base(&format!("{PREFIXES}{src}"), "http://ex/doc");
    assert!(
        got.is_err(),
        "{src} was read as {:?}",
        got.map(|p| p.facts).unwrap()
    );
}

#[test]
fn a_string_keeps_its_datatype_and_language_across_white_space() {
    same(
        true,
        ":s :p \"1\" ^^ xsd:integer .",
        ":s :p \"1\"^^xsd:integer .",
    );
    same(
        true,
        ":s :p '1' # c\n^^<x> , '''x''' \n @en .",
        ":s :p '1'^^<x> , '''x'''@en .",
    );
    let p = parse(&format!("{PREFIXES}:s :p \"1\" ^^ xsd:integer .")).unwrap();
    assert_eq!(
        p.facts[0][2],
        Term::Lit("1".into(), format!("{XSD}integer"), None)
    );
}

#[test]
fn a_literal_takes_one_datatype_or_language() {
    refused(":s :p \"1\"@en^^xsd:integer .");
    refused(":s :p \"1\"^^xsd:integer^^xsd:string .");
    refused(":s :p 1^^xsd:string .");
    refused("{?x@de_:b :p :o} => {:s :p :o}.");
    // The cast on a variable is old N3; its datatype is not used.
    same(
        false,
        "{?x^^xsd:integer :p ?y@de} => {?x a :C}.",
        "{?x :p ?y} => {?x a :C}.",
    );
    same(
        false,
        "{?x@a :C} => {?x @is :p of :s}.",
        "{?x a :C} => {:s :p ?x}.",
    );
}

#[test]
fn a_name_ends_where_another_token_starts() {
    same(true, ":s :p\"o\".", ":s :p \"o\" .");
    same(true, ":s :p'o';:q<o>.", ":s :p 'o' ; :q <o> .");
    same(
        true,
        ":s<p>(:a\"b\":c'd'<e>:f+1).",
        ":s <p> ( :a \"b\" :c 'd' <e> :f +1 ) .",
    );
    same(
        false,
        "{?x:p?y}=>{?x:q?y}.",
        "{ ?x :p ?y } => { ?x :q ?y } .",
    );
    same(
        false,
        ":a=:b. <<:s :p :o>>:q@true.",
        ":a = :b . << :s :p :o >> :q @true .",
    );
}

#[test]
fn dots_are_part_of_a_name_only_between_its_characters() {
    same(true, ":s :p :.:x :y :z.", ":s :p : . :x :y :z .");
    same(
        true,
        ":s :p :a.b..c .:x :y _:b..c.",
        ":s :p <http://ex/a.b..c> . :x :y _:b..c .",
    );
    same(true, ":s :p a.b:.", ":s :p <http://ex/ab/> .");
    same(
        true,
        ":s :p :a:.b , :a:-b .",
        ":s :p <http://ex/a:.b> , <http://ex/a:-b> .",
    );
    let p = parse(&format!("{PREFIXES}:s :p _:b..c .")).unwrap();
    assert_eq!(p.facts[0][2], Term::Blank("b..c".into()));
    refused(":s :p :a.. ");
    refused(":s :p _:-b .");
    // Nor can a local name start with `-`, but a number can.
    refused(":s :p :-b .");
    same(
        true,
        ":s :p (:-2 a.b:-.5e1) .",
        ":s :p ( : -2 a.b: -.5e1 ) .",
    );
    refused(":s :p _:.b .");
}

#[test]
fn a_keyword_needs_no_white_space_after_it() {
    same(true, ":s a[:p(true)].", ":s a [ :p ( true ) ] .");
    same(
        true,
        ":s a<C>,:D;:p true,false.",
        ":s a <C> , :D ; :p true , false .",
    );
    same(
        false,
        ":s is<p>of[:q true];has(:r):o.",
        ":s is <p> of [ :q true ] ; has ( :r ) :o .",
    );
    same(false, ":s @a[id<x>:p :o].", ":s @a [ id <x> :p :o ] .");
}

#[test]
fn a_prefix_may_start_like_a_keyword() {
    same(
        true,
        "base:s Prefix:p true.z:o .",
        "<http://ex/base/s> <http://ex/prefix/p> <http://ex/tz/o> .",
    );
    same(
        true,
        "Prefix:s a a.b:o .",
        "<http://ex/prefix/s> a <http://ex/ab/o> .",
    );
    same(
        true,
        ":s a.b:p true.:x :y :z .",
        ":s <http://ex/ab/p> true . :x :y :z .",
    );
    same(
        true,
        "BASE<http://n/>PREFIX :<m/> :s :p <o> .",
        "<http://n/m/s> <http://n/m/p> <http://n/o> .",
    );
}

#[test]
fn an_iri_is_told_from_an_arrow() {
    same(true, ":s <=p> <-o> .", ":s <http://ex/=p> <http://ex/-o> .");
    same(
        false,
        "{:a :b ?x}<={?x:p<o>}.",
        "{ :a :b ?x } <= { ?x :p <o> } .",
    );
    same(
        false,
        "{?x<-:p(1)}=>{?x a :C}.",
        "{ ( 1 ) :p ?x } => { ?x a :C } .",
    );
    same(false, r":s <=\u0041> :o .", ":s <http://ex/=A> :o .");
}

#[test]
fn a_formula_takes_both_spellings_of_a_directive() {
    same(
        false,
        "{PREFIX p: <http://p/> BASE <http://b/> p:s p:p <o>} => {:a :b :c}.",
        "{@prefix p: <http://p/> . @base <http://b/> . p:s p:p <o>} => {:a :b :c}.",
    );
}

#[test]
fn a_number_keeps_its_dot() {
    // `.5` is a longer token than the dot that ends a statement or a directive. N3 lets
    // that dot go missing, and a SPARQL-style directive has none.
    let half = Term::Lit(".5".into(), format!("{XSD}decimal"), None);
    for (src, position) in [
        ("PREFIX p: <http://p/> .5 p:p 1 .", 0),
        ("BASE <http://b/> .5 <p> 1 .", 0),
        ("@forAll <v> .5 <p> 1 .", 0),
        ("<a> <b> <c> .5 <p> 1 .", 0),
        ("<a> <b> 'c' .5 <p> 1 .", 0),
        ("<s> .5 1 .", 1),
        ("<s> <p> 1 ; .5 2 .", 1),
    ] {
        let p = parse(src).unwrap_or_else(|e| panic!("{src}: {e}"));
        assert_eq!(p.facts.last().unwrap()[position], half, "{src}");
    }
}

// ---------- line ends, unclosed brackets, escapes ----------

#[test]
fn a_comment_ends_at_either_line_break() {
    for end in ["\n", "\r", "\r\n"] {
        same(true, &format!("# one{end}:s :p :o .# two{end}:s :p :q ."), ":s :p :o . :s :p :q .");
    }
}

#[test]
fn a_property_list_has_to_be_closed() {
    for src in ["[ :p :o .", ":s :p [ :q :o .", ":s :p [ :q :o . :x :y :z .", "[ id :s :p :o ."] {
        refused(src);
        assert!(parse_turtle_with_base(&format!("{PREFIXES}{src}"), "").is_err(), "{src}");
    }
}

#[test]
fn a_short_string_ends_on_its_line() {
    for line in ["\n", "\r"] {
        for quote in ["\"", "'"] {
            let src = format!(":s :p {quote}a{line}b{quote} .");
            refused(&src);
            assert!(parse_turtle_with_base(&format!("{PREFIXES}{src}"), "").is_err(), "{src}");
            same(
                true,
                &format!(":s :p {0}a{line}b{0} .", quote.repeat(3)),
                &format!(":s :p {quote}a{}b{quote} .", if line == "\n" { "\\n" } else { "\\r" }),
            );
        }
    }
}

#[test]
fn a_unicode_escape_has_digits_only() {
    for escape in ["\\u+123", "\\U+0000123", "\\u12 3", "\\u-001"] {
        refused(&format!(":s :p \"{escape}\" ."));
        refused(&format!(":s :p <{escape}> ."));
    }
}

#[test]
fn a_variable_and_a_blank_node_need_their_marks() {
    refused("{ ? :p :o } => { :s :p :o } .");
    refused("_a:b :p :o .");
    refused("_ :p :o .");
}

// ---------- the parser's own blank nodes ----------

/// The labels of the blank nodes in `facts`, in the order of the text.
fn labels(src: &str) -> Vec<String> {
    let p = parse(&format!("{PREFIXES}{src}")).unwrap_or_else(|e| panic!("{src}: {e}"));
    let blanks = p.facts.into_iter().flatten().filter_map(|t| match t {
        Term::Blank(label) => Some(label),
        _ => None,
    });
    blanks.collect()
}

#[test]
fn a_generated_blank_node_is_never_one_the_document_names() {
    // Before and after the written label, and past several of them.
    assert_eq!(labels("_:_b1 :p 1 . [] :p 2 ."), ["_b1", "_b2"]);
    assert_eq!(labels("[] :p 2 . _:_b1 :p 1 ."), ["_b2", "_b1"]);
    assert_eq!(
        labels("[] :p 1 . _:_b2 :p _:_b3 . [] :p 2 . [ :p _:_b1.x ] :p 3 ."),
        ["_b1", "_b2", "_b3", "_b4", "_b5", "_b1.x", "_b5"]
    );
    assert_eq!(
        labels(":a!:b :p 1 . _:__path1 :p 2 . :a^:b :p 3 ."),
        ["__path2", "__path2", "__path1", "__path3", "__path3"]
    );
    assert_eq!(labels("@forSome :x . :x :p 1 . _:__ex_x :p 2 ."), ["__ex_x.2", "__ex_x"]);
    assert_eq!(
        labels("@forSome :x . _:__ex_x.2 :p _:__ex_x . :x :p 1 ."),
        ["__ex_x.2", "__ex_x", "__ex_x.3"]
    );
    // Without such labels the names are the short ones.
    assert_eq!(labels("[] :p 1 . [] :p 2 . _:b1 :p _:x_b3 ."), ["_b1", "_b2", "b1", "x_b3"]);
}

#[test]
fn for_some_declares_a_node_of_its_own() {
    // Two IRIs with the same local name.
    assert_eq!(
        labels("@forSome <http://a/x> , <http://b/x> . <http://a/x> :p <http://b/x> , <http://a/x> ."),
        ["__ex_x", "__ex_x.2", "__ex_x", "__ex_x"]
    );
    // Declared twice in one scope, it stays the same.
    assert_eq!(
        labels("@forSome :x . :x :p 1 . @forSome :x . :x :p 2 ."),
        ["__ex_x", "__ex_x"]
    );
    // In two formulas these are two nodes, so a rule does not carry one to the other.
    let src = "{ @forSome :x . :x :p :o } => { @forSome :x . :x :q :o } .";
    let p = parse(&format!("{PREFIXES}{src}")).unwrap();
    assert!(matches!(&p.rules[0].premise[0][0], Term::Var(_)));
    assert!(matches!(&p.rules[0].conclusion[0][0], Term::Blank(_)), "{:?}", p.rules[0].conclusion);
}

#[test]
fn for_some_gives_a_label_that_can_be_written() {
    for iri in ["http://ex/a?b=c", "http://ex/a%20b", "http://ex/x.", "http://ex/", "http://ex/é"] {
        let p = parse(&format!("@forSome <{iri}> . <{iri}> <http://ex/p> 1 .")).unwrap();
        let text = serialize_facts(p.facts.iter()).unwrap_or_else(|e| panic!("{iri}: {e}"));
        assert_eq!(parse(&text).unwrap().facts, p.facts, "{iri}");
    }
}

#[test]
fn only_the_boolean_true_is_an_empty_formula() {
    let rules = |src: &str| parse(&format!("{PREFIXES}{src}")).unwrap().rules.len();
    for yes in ["true", "{}", "\"true\"^^xsd:boolean"] {
        assert_eq!(rules(&format!("{yes} => {{ :s :p :o }} .")), 1, "{yes}");
    }
    for no in ["\"true\"", "\"true\"@en", "\"true\"^^xsd:string"] {
        assert_eq!(rules(&format!("{no} => {{ :s :p :o }} .")), 0, "{no}");
    }
}
