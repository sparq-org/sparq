#![cfg(feature = "html")]

use sparq_jsonld::{
    expand, DocumentLoader, Json, JsonLdError, JsonLdErrorCode as E, JsonLdOptions, RemoteDocument,
};

struct Html<'a> {
    text: &'a str,
    media: &'a str,
}
impl DocumentLoader for Html<'_> {
    fn load_document(&self, _: &str) -> Result<RemoteDocument, JsonLdError> {
        let mut doc = RemoteDocument::new(self.text, "https://final.example/dir/doc");
        doc.content_type = Some(self.media.into());
        doc.context_url = Some("https://must-not-load.example/".into());
        Ok(doc)
    }
}
fn extract(text: &str, fragment: &str, all: bool) -> Result<Json, JsonLdError> {
    let mut options = JsonLdOptions::default();
    options.extract_all_scripts = all;
    expand(
        &Json::Str(format!("https://request.example/doc{fragment}")),
        &options,
        &Html {
            text,
            media: "Text/HTML; charset=utf-8",
        },
    )
}
/// The values of `https://ex/p` in all scripts of a page, in document order.
fn values(text: &str) -> Vec<String> {
    let Json::Arr(nodes) = extract(text, "", true).unwrap() else {
        panic!("array")
    };
    let value = |node: &Json| match node.get("https://ex/p") {
        Some(Json::Arr(values)) => values[0]
            .get("@value")
            .and_then(Json::as_str)
            .map(Into::into),
        _ => None,
    };
    nodes.iter().map(|node| value(node).unwrap()).collect()
}
fn xhtml(text: &str, fragment: &str) -> Result<Json, JsonLdError> {
    let document = Json::Str(format!("https://request.example/doc{fragment}"));
    let media = "application/xhtml+xml";
    expand(&document, &JsonLdOptions::default(), &Html { text, media })
}
fn node(value: &str) -> Json {
    Json::parse(&format!(r#"[{{"https://ex/p":[{{"@value":{value}}}]}}]"#)).unwrap()
}

#[test]
fn comments_and_raw_text_do_not_create_scripts() {
    let text = r#"<!-- <script type="application/ld+json">invalid</script> -->
      <textarea><script type="application/ld+json">also invalid</script></textarea>
      <style><script type="application/ld+json">invalid</script></style>
      <SCRIPT TYPE='application/ld+json'>{"https://ex/p":"&quot; <!-- -->"}</SCRIPT>"#;
    assert_eq!(
        extract(text, "", false).unwrap(),
        node(r#""&quot; <!-- -->""#)
    );
}

#[test]
fn first_all_and_fragment_have_distinct_selection_rules() {
    let text = r#"<script id="one" type="application/ld+json">{"https://ex/p":1}</script>
      <script id="é two" type="application/ld+json">[{"https://ex/p":2},{"https://ex/p":3}]</script>"#;
    assert_eq!(extract(text, "", false).unwrap(), node("1"));
    let Json::Arr(nodes) = extract(text, "", true).unwrap() else {
        panic!("array")
    };
    assert_eq!(nodes.len(), 3);
    let selected = extract(text, "#%C3%A9%20two", true).unwrap();
    let Json::Arr(nodes) = selected else {
        panic!("array")
    };
    assert_eq!(nodes.len(), 2);
    assert_eq!(
        extract("<script type='text/plain'>bad</script>", "", true).unwrap(),
        Json::Arr(vec![])
    );
}

#[test]
fn missing_invalid_and_duplicate_fragment_targets_fail() {
    for (text, fragment) in [
        ("<html></html>", ""),
        ("<html></html>", "#missing"),
        ("<div id='x'>{}</div>", "#x"),
        ("<script id='x' type='text/plain'>{}</script>", "#x"),
        (
            "<div id='x'></div><script id='x' type='application/ld+json'>{}</script>",
            "#x",
        ),
    ] {
        assert_eq!(
            extract(text, fragment, false).unwrap_err().code(),
            E::LoadingDocumentFailed
        );
    }
}

#[test]
fn invalid_json_and_legacy_comment_wrappers_are_invalid_scripts() {
    for source in [
        "{",
        "<!-- {} -->",
        "<!-- {}",
        "{} -->",
        r#"{"https://ex/p":"</script>"}"#,
    ] {
        let text = format!("<script type='application/ld+json'>{source}</script>");
        assert_eq!(
            extract(&text, "", false).unwrap_err().code(),
            E::InvalidScriptElement
        );
    }
    let text = "<script type='application/ld+json'>{}</script><script type='application/ld+json'>bad</script>";
    assert!(extract(text, "", false).is_ok());
    assert_eq!(
        extract(text, "", true).unwrap_err().code(),
        E::InvalidScriptElement
    );
}

#[test]
fn first_base_resolves_against_final_url_or_explicit_fallback() {
    let text = r#"<BASE HREF='../base/'><base href='https://ignored.example/'>
      <script type='application/ld+json'>{"@id":"child","https://ex/p":"v"}</script>"#;
    let output = extract(text, "", false).unwrap();
    let Json::Arr(nodes) = output else {
        panic!("array")
    };
    assert_eq!(
        nodes[0].get("@id").and_then(Json::as_str),
        Some("https://final.example/base/child")
    );
    let mut options = JsonLdOptions::default();
    options.base = Some("https://override.example/dir/doc".into());
    let output = expand(
        &Json::Str("https://request.example/doc".into()),
        &options,
        &Html {
            text,
            media: "text/html",
        },
    )
    .unwrap();
    let Json::Arr(nodes) = output else {
        panic!("array")
    };
    assert_eq!(
        nodes[0].get("@id").and_then(Json::as_str),
        Some("https://override.example/base/child")
    );
}

#[test]
fn white_space_around_a_base_is_not_part_of_it() {
    let text = "<base href='\n https://base.example/ '>
      <script type='application/ld+json'>{\"@id\":\"child\",\"https://ex/p\":1}</script>";
    let output = extract(text, "", false).unwrap();
    let expected = r#"[{"@id":"https://base.example/child","https://ex/p":[{"@value":1}]}]"#;
    assert_eq!(output, Json::parse(expected).unwrap());
}

#[test]
fn a_context_comes_from_the_script_with_its_profile() {
    let data =
        r#"<script type="application/ld+json">{"@context":{"p":"https://ex/data"},"p":1}</script>"#;
    let script = |media: &str, iri: &str| {
        format!(r#"<script type='{media}'>{{"@context":{{"p":"{iri}"}}}}</script>"#)
    };
    let context = "http://www.w3.org/ns/json-ld#context";
    let plain = script(
        &format!("application/ld+json;profile={context}"),
        "https://ex/context",
    );
    let quoted = script(
        &format!(r#"Application/LD+JSON; charset=utf-8; Profile="http://ex/other {context}""#),
        "https://ex/context",
    );
    let other = script(
        "application/ld+json;profile=http://www.w3.org/ns/json-ld#frame",
        "https://ex/frame",
    );
    let second = script(
        &format!("application/ld+json;profile={context}"),
        "https://ex/second",
    );
    for (text, expected) in [
        (format!("{data}{plain}{second}"), "https://ex/context"),
        (
            format!("{data}{other}{quoted}{second}"),
            "https://ex/context",
        ),
        // Without such a script it is the first one, as for a document.
        (format!("{data}{other}"), "https://ex/data"),
    ] {
        for (media, text) in [
            ("text/html", text.clone()),
            ("application/xhtml+xml", format!("<html>{text}</html>")),
        ] {
            let loader = Html { text: &text, media };
            for reference in [
                r#""https://page.example/""#,
                r#"{"@import":"https://page.example/"}"#,
            ] {
                let input = Json::parse(&format!(r#"{{"@context":{reference},"p":"v"}}"#)).unwrap();
                let output = expand(&input, &JsonLdOptions::default(), &loader).unwrap();
                let expected = format!(r#"[{{"{expected}":[{{"@value":"v"}}]}}]"#);
                assert_eq!(output, Json::parse(&expected).unwrap(), "{media}: {text}");
            }
        }
    }
    // A document is the first script, whatever profile it has.
    let text =
        format!(r#"<script type="application/ld+json">{{"https://ex/p":1}}</script>{plain}"#);
    assert_eq!(extract(&text, "", false).unwrap(), node("1"));
}

#[test]
fn xhtml_uses_xml_cdata_entities_and_namespaces() {
    let text = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><script type="application/ld+json"><![CDATA[{"https://ex/p":"<value>"}]]></script></head></html>"#;
    let output = xhtml(text, "").unwrap();
    assert_eq!(output, node(r#""<value>""#));
    let text =
        r#"<html><script type="application/ld+json">{"https://ex/p":"&amp;"}</script></html>"#;
    let output = xhtml(text, "").unwrap();
    assert_eq!(output, node(r#""&""#));
}

#[test]
fn template_contents_do_not_supply_document_scripts_ids_or_base() {
    let text = r#"<template><base href='https://ignored.example/'><script id='hidden' type='application/ld+json'>bad</script></template>
      <script type='application/ld+json'>{"@id":"child","https://ex/p":"v"}</script>"#;
    let output = extract(text, "", false).unwrap();
    let Json::Arr(nodes) = output else {
        panic!("array")
    };
    assert_eq!(
        nodes[0].get("@id").and_then(Json::as_str),
        Some("https://final.example/dir/child")
    );
    assert_eq!(
        extract(text, "#hidden", true).unwrap_err().code(),
        E::LoadingDocumentFailed
    );
}

#[test]
fn foreign_script_elements_are_not_html_script_elements() {
    let text = r#"<svg><script type='application/ld+json'>bad</script></svg>
      <script type='application/ld+json'>{"https://ex/p":"v"}</script>"#;
    assert_eq!(extract(text, "", false).unwrap(), node(r#""v""#));
}

#[test]
fn xhtml_fragment_lookup_keeps_foreign_elements_in_document_order() {
    let text = r#"<html xmlns="http://www.w3.org/1999/xhtml"><svg xmlns="http://www.w3.org/2000/svg"><g id="x"/></svg><script id="x" type="application/ld+json">{"https://ex/p":"v"}</script></html>"#;
    let error = xhtml(text, "#x").unwrap_err();
    assert_eq!(error.code(), E::LoadingDocumentFailed);
}

#[test]
fn scripts_and_ids_are_in_the_order_of_the_parsed_page() {
    let script = |attributes: &str, value: &str| {
        format!(
            r#"<script type="application/ld+json"{attributes}>{{"https://ex/p":"{value}"}}</script>"#
        )
    };
    let (a, b, c) = (script("", "a"), script("", "b"), script("", "c"));
    for (text, expected) in [
        // What may not stand in a table is moved in front of it.
        (
            format!("<table>{a}<p>{b}</p><td>{c}</table>"),
            vec!["b", "a", "c"],
        ),
        // Wrongly nested elements are moved, not copied.
        (format!("<b><p>{a}</b>{b}</p>{c}"), vec!["a", "b", "c"]),
        (format!("<a><div>{a}<a>{b}</div>{c}"), vec!["a", "b", "c"]),
        // The end of an outer element also ends those of SVG inside it.
        (format!("<font><svg><g></font>{a}"), vec!["a"]),
        // Only one kind of annotation in MathML holds HTML.
        (
            format!("<math><annotation-xml encoding='text/html'>{a}</annotation-xml></math>{b}"),
            vec!["a", "b"],
        ),
        (
            format!("<math><annotation-xml encoding='text/xml'>{a}</annotation-xml></math>{b}"),
            vec!["b"],
        ),
        // A frameset takes the place of the body.
        (
            format!("<head>{a}</head><p>{b}</p><frameset></frameset>"),
            vec!["a"],
        ),
    ] {
        assert_eq!(values(&text), expected, "{text}");
    }
    let named = script(" id='x'", "a");
    // An id counts where its element ends up, and a second `html` tag adds what the first one lacks.
    for text in [
        format!("<table>{named}<p id='x'></table>"),
        format!("{named}<html id='x'>"),
        format!("<html lang='en'>{named}<html id='x'>"),
    ] {
        let error = extract(&text, "#x", false).unwrap_err();
        assert_eq!(error.code(), E::LoadingDocumentFailed, "{text}");
    }
    let text = format!("<html id='y'>{named}<html id='x'>");
    assert_eq!(extract(&text, "#x", false).unwrap(), node(r#""a""#));
}

#[test]
fn xhtml_has_the_same_rules_for_bases_fragments_and_nested_elements() {
    let text = r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:x="urn:x"><head>
        <link href="https://ignored.example/link/"/><x:base href="https://ignored.example/x/"/>
        <base target="_top"/><base href="../base/"/><base href="https://ignored.example/"/>
        <x:script type="application/ld+json">not HTML</x:script>
        <script type="application/ld+json">{"@id":"a","https://ex/p":1}</script> no JSON
        <script id="b" type="application/ld+json"><i>{"@id":"b",</i>"https://ex/p":2}</script>
        </head></html>"#;
    for (fragment, name, value) in [("", "a", 1), ("#b", "b", 2)] {
        let expected = format!(
            r#"[{{"@id":"https://final.example/base/{name}","https://ex/p":[{{"@value":{value}}}]}}]"#
        );
        assert_eq!(
            xhtml(text, fragment).unwrap(),
            Json::parse(&expected).unwrap()
        );
    }
    let error = xhtml(text, "#c").unwrap_err();
    assert_eq!(error.code(), E::LoadingDocumentFailed);
}
