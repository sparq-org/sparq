//! sq-oy1f.29 — integration tests for the native document-level Framing
//! Algorithm (`sparq_jsonld::frame`), the bead's acceptance lane
//! (`cargo test -p sparq-jsonld --test frame`). Each test targets one of the
//! divergence classes the bead names: value patterns over `@value` alternative
//! arrays, `@explicit`/`@default` fill, named-graph `@graph` framing shapes,
//! `@list`/`@set` re-emit, blank-node `@embed` handling, and the framing error
//! codes (`invalid frame`, `invalid @embed value`).

use sparq_jsonld::frame::{compact_framed, frame, frame_match, FrameOptions};
use sparq_jsonld::{Json, JsonLdError, JsonLdErrorCode, JsonLdOptions, NoopLoader, ProcessingMode};

fn parse(s: &str) -> Json {
    Json::parse(s).expect("valid JSON fixture")
}

fn run(input: &str, frame_doc: &str) -> Json {
    run_opts(input, frame_doc, &JsonLdOptions::default(), &FrameOptions::default())
        .expect("frame ok")
}

fn run_opts(
    input: &str,
    frame_doc: &str,
    options: &JsonLdOptions,
    fopts: &FrameOptions,
) -> Result<Json, JsonLdError> {
    frame(&parse(input), &parse(frame_doc), options, fopts, &NoopLoader)
}

fn text(j: &Json) -> String {
    let mut s = String::new();
    j.write(&mut s);
    s
}

/// Type matching selects the one matching node and embeds its referenced child once
/// (`@embed: @once` default).
#[test]
fn type_match_embeds_referenced_node() {
    let out = run(
        r#"{"@context": {"ex": "http://ex/"},
            "@graph": [
              {"@id": "ex:a", "@type": "ex:T", "ex:child": {"@id": "ex:b"}},
              {"@id": "ex:b", "ex:name": "leaf"}
            ]}"#,
        r#"{"@context": {"ex": "http://ex/"}, "@type": "ex:T"}"#,
    );
    assert_eq!(out.get("@id").and_then(Json::as_str), Some("ex:a"));
    let child = out.get("ex:child").expect("embedded child");
    assert_eq!(child.get("ex:name"), Some(&Json::Str("leaf".to_string())));
}

/// A value pattern over `@value` alternatives selects only nodes carrying a matching
/// value; the `@language` alternative compares case-insensitively.
#[test]
fn value_pattern_alternatives() {
    let input = r#"{"@context": {"ex": "http://ex/"},
        "@graph": [
          {"@id": "ex:a", "ex:p": {"@value": "hit", "@language": "EN"}},
          {"@id": "ex:b", "ex:p": {"@value": "miss", "@language": "en"}}
        ]}"#;
    let out = run(
        input,
        r#"{"@context": {"ex": "http://ex/"},
            "ex:p": {"@value": ["hit", "other"], "@language": ["en"]}}"#,
    );
    // Only ex:a matches; its value is retained (language lowercased by expansion).
    assert_eq!(out.get("@id").and_then(Json::as_str), Some("ex:a"));
    let p = out.get("ex:p").expect("value kept");
    assert_eq!(p.get("@value"), Some(&Json::Str("hit".to_string())));
    assert_eq!(p.get("@language"), Some(&Json::Str("en".to_string())));
}

/// `@explicit` prunes properties absent from the frame; `@default` fills a missing
/// property; `@omitDefault` suppresses the fill.
#[test]
fn explicit_and_default_fill() {
    let input = r#"{"@context": {"ex": "http://ex/"},
        "@id": "ex:a", "@type": "ex:T", "ex:keep": "k", "ex:drop": "d"}"#;
    let out = run(
        input,
        r#"{"@context": {"ex": "http://ex/"},
            "@type": "ex:T",
            "@explicit": true,
            "ex:keep": {},
            "ex:missing": {"@default": "filled"},
            "ex:gone": {"@omitDefault": true}}"#,
    );
    assert_eq!(out.get("ex:keep"), Some(&Json::Str("k".to_string())));
    assert!(out.get("ex:drop").is_none(), "@explicit prunes: {}", text(&out));
    assert_eq!(out.get("ex:missing"), Some(&Json::Str("filled".to_string())));
    assert!(out.get("ex:gone").is_none(), "@omitDefault suppresses the fill");
    // An unmatched frame property without @default fills as JSON null.
    let out2 = run(
        input,
        r#"{"@context": {"ex": "http://ex/"}, "@type": "ex:T", "ex:missing": {}}"#,
    );
    assert_eq!(out2.get("ex:missing"), Some(&Json::Raw("null".to_string())));
    // It is no value, so a map container has no entry for it.
    for container in ["@index", "@id", "@type", "@language"] {
        for missing in ["{}", r#"{"@default":"@null"}"#] {
            let frame = format!(
                r#"{{"@context":{{"q":{{"@id":"http://ex/q","@container":"{container}"}}}},"@type":"http://ex/T","http://ex/q":{missing}}}"#
            );
            let out = run(input, &frame);
            let filled = out.get("q").or(out.get("http://ex/q")).map(text);
            assert_eq!(filled.as_deref(), Some("null"), "{frame}: {}", text(&out));
        }
    }
}

/// Named-graph framing: a matched subject that names a graph embeds the graph's
/// content under `@graph`; a graph-level subject already embedded inside a sibling is
/// not re-emitted (the 1.1 embedded-flag rule).
#[test]
fn named_graph_framing() {
    let out = run(
        r#"{"@id": "ex:cred",
            "ex:proof": {"@graph": {
              "@type": "ex:Proof",
              "ex:signer": [{"@id": "ex:S", "ex:name": "inner"}]
            }}}"#,
        r#"{"ex:proof": {"@graph": {}}}"#,
    );
    let proof = out.get("ex:proof").expect("graph node kept");
    let graph = proof.get("@graph").expect("graph content embedded");
    // Exactly ONE graph node (the Proof) — the signer is embedded inside it, not
    // re-emitted as a graph-level reference.
    let node = match graph {
        Json::Arr(items) => {
            assert_eq!(items.len(), 1, "one graph node: {}", text(graph));
            &items[0]
        }
        obj => obj,
    };
    let signer = node.get("ex:signer").expect("signer embedded");
    assert_eq!(signer.get("ex:name"), Some(&Json::Str("inner".to_string())));
}

/// `@list` re-emit: list values re-emit entry-wise (duplicates retained), and node
/// entries are re-framed (embedded) inside the list.
#[test]
fn list_reemit_keeps_duplicates_and_embeds_nodes() {
    let out = run(
        r#"{"@context": {"ex": "http://ex/", "ex:l": {"@container": "@list"}},
            "@graph": [
              {"@id": "ex:a", "@type": "ex:T", "ex:l": [1, 2, 2, {"@id": "ex:b"}]},
              {"@id": "ex:b", "ex:name": "in-list"}
            ]}"#,
        r#"{"@context": {"ex": "http://ex/", "ex:l": {"@container": "@list"}}, "@type": "ex:T"}"#,
    );
    let l = out.get("ex:l").expect("list kept");
    let Json::Arr(items) = l else {
        panic!("list array: {}", text(&out))
    };
    assert_eq!(items.len(), 4, "duplicates retained: {}", text(l));
    assert_eq!(items[1], items[2], "the duplicate 2s survive");
    let node = items[3].get("ex:name");
    assert_eq!(node, Some(&Json::Str("in-list".to_string())), "node entry embedded");
}

/// Blank-node `@embed`: a single-use blank node loses its `@id`
/// (`pruneBlankNodeIdentifiers`, 1.1 default) while a shared blank node keeps it.
#[test]
fn bnode_embed_pruning() {
    let out = run(
        r#"{"@context": {"ex": "http://ex/"},
            "@id": "ex:a", "@type": "ex:T",
            "ex:single": {"ex:name": "once"},
            "ex:shared": [{"@id": "_:s", "ex:name": "twice"}],
            "ex:also": [{"@id": "_:s"}]}"#,
        r#"{"@context": {"ex": "http://ex/"}, "@type": "ex:T"}"#,
    );
    let single = out.get("ex:single").expect("single-use bnode kept");
    assert!(single.get("@id").is_none(), "single-use bnode @id pruned: {}", text(&out));
    // The shared bnode keeps a label so the two references stay linked.
    let shared_text = text(&out);
    assert!(shared_text.contains("_:"), "shared bnode label kept: {shared_text}");
}

/// A JSON literal is data, also where it looks like framed output.
#[test]
fn json_literals_stay_as_they_are() {
    for literal in [
        r#"{"@preserve":[1]}"#,
        r#"[1,null]"#,
        "null",
        r#"["@null"]"#,
        r#"{"a":{"@id":"_:b","n":null},"c":[{"@id":"_:b"}]}"#,
    ] {
        for term in [r#"{"@id":"http://ex/q","@type":"@json"}"#, r#""http://ex/q""#] {
            for embed in ["@once", "@last"] {
                let out = run(
                    &format!(
                        r#"{{"@id":"http://ex/a","http://ex/q":{{"@value":{literal},"@type":"@json"}},"http://ex/p":{{"@id":"_:b","http://ex/r":1}}}}"#
                    ),
                    &format!(r#"{{"@context":{{"q":{term}}},"@embed":"{embed}","@id":"http://ex/a"}}"#),
                );
                let q = out.get("q").expect("q");
                let value = if term.contains("@json") { q } else { q.get("@value").expect("@value") };
                assert_eq!(text(value), text(&parse(literal)));
            }
        }
    }
}

/// A default is written like any other value: under a term that reads it as itself.
#[test]
fn a_default_reads_back_from_json_and_list_terms() {
    let list = r#"{"@id":"http://ex/q","@container":"@list"}"#;
    let json = r#"{"@id":"http://ex/q","@type":"@json"}"#;
    let literal = r#"{"@value":[1],"@type":"@json"}"#;
    for (term, default, key, compacted, arrays) in [
        (json, literal, "q", "[1]", "[1]"),
        (json, r#"{"@value":"x"}"#, "http://ex/q", r#""x""#, r#"["x"]"#),
        (list, r#"{"@list":[1]}"#, "q", "[1]", "[1]"),
        (list, "1", "http://ex/q", "1", "[1]"),
        (r#""http://ex/q""#, r#""@null""#, "q", "null", "[]"),
        (r#"{"@id":"http://ex/q","@type":"@none"}"#, r#""@null""#, "q", "null", "[]"),
        (list, r#"["@null",{"@list":["a"]}]"#, "q", r#"["a"]"#, r#"["a"]"#),
        (r#""http://ex/q""#, "[1,2]", "q", "[1,2]", "[1,2]"),
    ] {
        for (compact_arrays, expected) in [(true, compacted), (false, arrays)] {
            let mut options = JsonLdOptions::default();
            options.compact_arrays = compact_arrays;
            let out = run_opts(
                r#"{"@id":"http://ex/a","@type":"http://ex/T"}"#,
                &format!(
                    r#"{{"@context":{{"q":{term}}},"@type":"http://ex/T","http://ex/q":{{"@default":{default}}}}}"#
                ),
                &options,
                &FrameOptions::default(),
            )
            .expect("frame ok");
            let node = match out.get("@graph") {
                Some(Json::Arr(nodes)) => &nodes[0],
                _ => &out,
            };
            let value = node.get(key).unwrap_or_else(|| panic!("{key} in {}", text(&out)));
            assert_eq!(text(value), expected, "{default} under {term}: {}", text(&out));
        }
    }
}

/// `@embed: @never` emits a node reference; `@embed: @always` re-embeds at every
/// reference.
#[test]
fn embed_never_and_always() {
    let input = r#"{"@context": {"ex": "http://ex/"},
        "@graph": [
          {"@id": "ex:a", "@type": "ex:T", "ex:p": {"@id": "ex:c"}, "ex:q": {"@id": "ex:c"}},
          {"@id": "ex:c", "ex:name": "child"}
        ]}"#;
    let never = run(
        input,
        r#"{"@context": {"ex": "http://ex/"}, "@type": "ex:T", "@embed": "@never"}"#,
    );
    let p = never.get("ex:p").expect("reference kept");
    assert!(p.get("ex:name").is_none(), "@never emits a bare reference: {}", text(&never));

    let always = run(
        input,
        r#"{"@context": {"ex": "http://ex/"}, "@type": "ex:T", "@embed": "@always"}"#,
    );
    for prop in ["ex:p", "ex:q"] {
        let v = always.get(prop).expect("property kept");
        assert_eq!(
            v.get("ex:name"),
            Some(&Json::Str("child".to_string())),
            "@always re-embeds under {prop}: {}",
            text(&always)
        );
    }
}

/// `@embed: @last` (JSON-LD 1.0): the LAST reference keeps the embed; earlier ones
/// demote to node references.
#[test]
fn embed_last_keeps_only_last() {
    let mut opts = JsonLdOptions::default();
    opts.processing_mode = ProcessingMode::JsonLd10;
    let out = run_opts(
        r#"{"@context": {"ex": "http://ex/"},
            "@graph": [
              {"@id": "ex:a", "@type": "ex:T", "ex:e1": {"@id": "ex:c"}, "ex:e2": {"@id": "ex:c"}},
              {"@id": "ex:c", "ex:name": "embedded"}
            ]}"#,
        r#"{"@context": {"ex": "http://ex/"}, "@type": "ex:T", "@embed": "@last"}"#,
        &opts,
        &FrameOptions::default(),
    )
    .expect("frame ok");
    let node = graph_single(&out);
    let e1 = node.get("ex:e1").expect("e1 kept");
    let e2 = node.get("ex:e2").expect("e2 kept");
    assert!(e1.get("ex:name").is_none(), "earlier embed demoted: {}", text(&out));
    assert_eq!(
        e2.get("ex:name"),
        Some(&Json::Str("embedded".to_string())),
        "last embed kept: {}",
        text(&out)
    );
}

/// The framing error codes: a blank-node `@id`/`@type` pattern raises
/// `invalid frame`; an out-of-range `@embed` raises `invalid @embed value`.
#[test]
fn framing_error_codes() {
    let input = r#"{"@id": "ex:a", "ex:p": "v"}"#;
    let e = run_opts(
        input,
        r#"{"@id": ["_:b0"]}"#,
        &JsonLdOptions::default(),
        &FrameOptions::default(),
    )
    .unwrap_err();
    assert_eq!(e.code(), JsonLdErrorCode::InvalidFrame);
    assert_eq!(e.code().as_str(), "invalid frame");

    let e = run_opts(
        input,
        r#"{"@embed": "@sometimes"}"#,
        &JsonLdOptions::default(),
        &FrameOptions::default(),
    )
    .unwrap_err();
    assert_eq!(e.code(), JsonLdErrorCode::InvalidEmbedValue);
    assert_eq!(e.code().as_str(), "invalid @embed value");
}

/// `omitGraph: false` (the JSON-LD 1.0 default) wraps a single match in a `@graph`
/// envelope; the 1.1 default returns it bare.
#[test]
fn omit_graph_shaping() {
    let input = r#"{"@id": "http://ex/a", "http://ex/p": "v"}"#;
    let bare = run(input, "{}");
    assert!(bare.get("@graph").is_none(), "1.1 default omits @graph: {}", text(&bare));
    assert_eq!(bare.get("@id").and_then(Json::as_str), Some("http://ex/a"));

    let mut opts10 = JsonLdOptions::default();
    opts10.processing_mode = ProcessingMode::JsonLd10;
    let enveloped = run_opts(input, "{}", &opts10, &FrameOptions::default()).expect("frame ok");
    let g = enveloped.get("@graph").expect("1.0 default keeps @graph");
    assert!(matches!(g, Json::Arr(items) if items.len() == 1));
}

/// `@requireAll` demands every frame property; without it any one suffices.
#[test]
fn require_all_matching() {
    let input = r#"{"@context": {"ex": "http://ex/"},
        "@graph": [
          {"@id": "ex:both", "ex:p": "1", "ex:q": "2"},
          {"@id": "ex:only-p", "ex:p": "1"}
        ]}"#;
    let strict = run(
        input,
        r#"{"@context": {"ex": "http://ex/"}, "@requireAll": true,
            "ex:p": {}, "ex:q": {}, "@explicit": true}"#,
    );
    assert_eq!(
        strict.get("@id").and_then(Json::as_str),
        Some("ex:both"),
        "only the node with BOTH properties matches: {}",
        text(&strict)
    );
}

/// `@reverse` framing attaches referrers under the reverse property.
#[test]
fn reverse_framing() {
    let out = run(
        r#"{"@context": {"ex": "http://ex/"},
            "@graph": [
              {"@id": "ex:child", "@type": "ex:C"},
              {"@id": "ex:parent", "ex:has": {"@id": "ex:child"}, "ex:name": "p"}
            ]}"#,
        r#"{"@context": {"ex": "http://ex/"}, "@type": "ex:C",
            "@reverse": {"ex:has": {}}}"#,
    );
    let rev = out.get("@reverse").expect("@reverse attached");
    let referrer = rev.get("ex:has").expect("reverse property");
    let referrer = match referrer {
        Json::Arr(items) => &items[0],
        obj => obj,
    };
    assert_eq!(referrer.get("ex:name"), Some(&Json::Str("p".to_string())));
}

/// The single node of a `@graph` envelope (or the object itself when bare).
fn graph_single(out: &Json) -> &Json {
    match out.get("@graph") {
        Some(Json::Arr(items)) if items.len() == 1 => &items[0],
        Some(other) => other,
        None => out,
    }
}

#[test]
fn legacy_property_iri_can_become_a_compact_iri_in_the_frame() {
    let input = r#"{
        "@context": {
            "rel:creator": {"@type": "@id"},
            "ex": "https://example.com/"
        },
        "@id": "ex:asset",
        "@type": "ex:Asset",
        "rel:creator": {"ex:name": "John Doe"}
    }"#;
    let frame_doc = r#"{
        "@context": {
            "rel": "https://example.com/relations/",
            "rel:creator": {"@type": "@id"},
            "ex": "https://example.com/"
        },
        "@id": "ex:asset",
        "@type": "ex:Asset",
        "rel:creator": {}
    }"#;
    // Repeat across modes so a cached context cannot hide the mode distinction.
    for mode in [
        ProcessingMode::JsonLd10,
        ProcessingMode::JsonLd11,
        ProcessingMode::JsonLd10,
    ] {
        let mut options = JsonLdOptions::default();
        options.processing_mode = mode;
        let result = run_opts(input, frame_doc, &options, &FrameOptions::default());
        if mode == ProcessingMode::JsonLd11 {
            assert_eq!(
                result.unwrap_err().code(),
                JsonLdErrorCode::IriConfusedWithPrefix
            );
        } else {
            let output = result.expect("legacy property conflict frames successfully");
            let node = graph_single(&output);
            assert_eq!(node.get("@id").and_then(Json::as_str), Some("ex:asset"));
            assert_eq!(node.get("@type").and_then(Json::as_str), Some("ex:Asset"));
            let creator = node.get("rel:creator").expect("embedded creator");
            assert!(creator
                .get("@id")
                .and_then(Json::as_str)
                .unwrap()
                .starts_with("_:"));
            assert_eq!(
                creator.get("ex:name").and_then(Json::as_str),
                Some("John Doe")
            );
        }
    }
}

/// The per-thread caches never change a result: random frames that share contexts, bases,
/// modes and a loader whose documents change give what new threads, with empty caches, give.
#[test]
fn warm_caches_give_the_results_of_a_cold_run() {
    use sparq_jsonld::{DocumentLoader, RemoteDocument};

    /// Every load of the same IRI at another `version` defines another term IRI.
    struct Changing(usize);
    impl DocumentLoader for Changing {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            let body = format!(r#"{{"@context":{{"p":"http://ex/p{}"}}}}"#, self.0 % 3);
            Ok(RemoteDocument::new(body, url))
        }
    }

    let input = r#"[
        {"@id":"http://ex/a","@type":["http://ex/T","http://ex/d/T"],"http://ex/p0":"0","http://ex/p1":"1",
         "http://ex/k":[{"@id":"http://ex/b"},{"@id":"http://ex/d/c"}]},
        {"@id":"http://ex/b","@type":"http://ex/T","http://ex/p2":[1,2],"http://ex/k":{"@id":"http://ex/a"}},
        {"@id":"http://ex/d/c","@type":"http://ex/U","http://ex/d/p":{"@value":"x","@language":"en"}}]"#;
    let many: String = (0..30).map(|i| format!(r#","z{i}":"ex:z{i}""#)).collect();
    let contexts = [
        r#"{"ex":"http://ex/","p":"ex:p0","k":{"@id":"ex:k","@type":"@id"}}"#.to_string(),
        r##"{"@vocab":"#v","p":{"@id":"http://ex/p1","@container":"@set"}}"##.to_string(),
        r#"{"@vocab":"","ex":"http://ex/"}"#.to_string(),
        r#"[{"@base":"d/"},{"@vocab":"http://ex/","k":{"@type":"@id"}}]"#.to_string(),
        r#"{"@version":1.1,"@vocab":"http://ex/","k":{"@context":{"@vocab":"http://ex/d/"}}}"#.to_string(),
        r#""http://ex/context""#.to_string(),
        r#"{"@import":"http://ex/context","k":"http://ex/k"}"#.to_string(),
        r#"{"p":"q:p","q":"p:q"}"#.to_string(),
        format!(r#"{{"k":{{"@id":"ex:k","@type":"@id"}},"ex":"http://ex/"{many}}}"#),
    ];
    let patterns = [
        r#""@type":"http://ex/T""#,
        r#""k":{}"#,
        r#""k":{"@embed":"@never"},"p":{}"#,
        r#""@explicit":true,"p":{"@default":"none"}"#,
        r#""@id":["http://ex/a","c"]"#,
        r#""k":{"@context":{"p":"http://ex/p2"},"p":{}}"#,
    ];
    let mut seed = 0x9e37_79b9_u64;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % n
    };
    let (mut framed, mut failed) = (0, 0);
    for version in 0..400 {
        let context = &contexts[pick(contexts.len())];
        let doc = format!("{{\"@context\":{context},{}}}", patterns[pick(patterns.len())]);
        let mut options = JsonLdOptions::default();
        options.base = [None, Some("http://ex/"), Some("http://ex/d/x")][pick(3)].map(str::to_string);
        if pick(5) == 0 {
            options.processing_mode = ProcessingMode::JsonLd10;
        }
        options.compact_to_relative = pick(4) != 0;
        let (input, doc, loader) = (parse(input), parse(&doc), Changing(version));
        let fopts = FrameOptions::default();
        let warm = frame(&input, &doc, &options, &fopts, &loader);
        // Matching and compaction each on a new thread, so nothing carries over between them.
        let cold = std::thread::scope(|s| {
            s.spawn(|| frame_match(&input, &doc, &options, &fopts, &loader)).join().unwrap()
        })
        .and_then(|matched| {
            let context = doc.get("@context").unwrap();
            std::thread::scope(|s| {
                s.spawn(|| compact_framed(&matched, context, &options, &fopts, &loader)).join().unwrap()
            })
        });
        let shown = |r: &Result<Json, JsonLdError>| r.as_ref().map(text).map_err(|e| e.to_string());
        assert_eq!(shown(&warm), shown(&cold), "{} {options:?}", text(&doc));
        match cold {
            Ok(_) => framed += 1,
            Err(_) => failed += 1,
        }
    }
    assert!(framed > 200 && failed > 20, "{framed} {failed}");
}

/// JSON-LD 1.1 Framing 4.1, the last step for `@reverse`: whatever refers to the node is there, as
/// a reference if it is already embedded, encloses this node, or `@embed` says so.
#[test]
fn a_reverse_property_lists_every_referrer() {
    let context = r#""@context":{"ex":"http://ex/"}"#;
    let reverse = |input: &str, frame_doc: &str, id: &str| {
        let out = run(&format!("{{{context},\"@graph\":{input}}}"), &format!("{{{context},{frame_doc}}}"));
        let nodes = out.get("@graph").map_or_else(|| vec![out.clone()], |g| match g {
            Json::Arr(nodes) => nodes.clone(),
            node => vec![node.clone()],
        });
        let node = nodes.iter().find(|n| n.get("@id").and_then(Json::as_str) == Some(id)).expect("the node");
        node.get("@reverse").map(text)
    };
    // The node refers to itself.
    assert_eq!(
        reverse(r#"[{"@id":"ex:a","ex:p":{"@id":"ex:a"}}]"#, r#""@reverse":{"ex:p":{}}"#, "ex:a").as_deref(),
        Some(r#"{"ex:p":{"@id":"ex:a"}}"#)
    );
    // The node embeds the one that refers to it.
    assert_eq!(
        reverse(
            r#"[{"@id":"ex:a","ex:q":{"@id":"ex:b"}},{"@id":"ex:b","ex:p":{"@id":"ex:a"}}]"#,
            r#""@id":"ex:a","@reverse":{"ex:p":{}}"#,
            "ex:a"
        )
        .as_deref(),
        Some(r#"{"ex:p":{"@id":"ex:b"}}"#)
    );
    let two = r#"[{"@id":"ex:a"},{"@id":"ex:b","ex:p":{"@id":"ex:a"},"ex:n":1}]"#;
    assert_eq!(
        reverse(two, r#""@id":"ex:a","@reverse":{"ex:p":{"@embed":"@never"}}"#, "ex:a").as_deref(),
        Some(r#"{"ex:p":{"@id":"ex:b"}}"#)
    );
    // Something refers to the node, but does not match the frame.
    assert_eq!(
        reverse(two, r#""@id":"ex:a","@reverse":{"ex:p":{"ex:n":[]}}"#, "ex:a").as_deref(),
        Some(r#"{"ex:p":[]}"#)
    );
    assert_eq!(reverse(two, r#""@id":"ex:a","@reverse":{"ex:q":{}}"#, "ex:a"), None);
}

/// The flags of a frame may be strings, as in the W3C frames g005 and g008. Another string
/// leaves the option as it is.
#[test]
fn flags_may_be_strings() {
    let input = r#"{"@context":{"ex":"http://ex/"},"@id":"ex:a","ex:p":1}"#;
    let shown = |flag: &str, explicit: bool| {
        let frame_doc = format!(r#"{{"@context":{{"ex":"http://ex/"}},"@explicit":{flag}}}"#);
        let mut options = JsonLdOptions::default();
        options.explicit = explicit;
        run_opts(input, &frame_doc, &options, &FrameOptions::default()).expect("frame ok").get("ex:p").is_some()
    };
    for (flag, by_default, with_option) in [
        (r#""true""#, false, false),
        (r#""false""#, true, true),
        (r#""no""#, true, false),
        ("true", false, false),
        ("false", true, true),
        (r#"{"@value":"false"}"#, true, true),
    ] {
        assert_eq!(shown(flag, false), by_default, "{flag}");
        assert_eq!(shown(flag, true), with_option, "{flag}");
    }
}

/// A frame is one map, perhaps in an array. No map at all matches everything, like `{}`.
#[test]
fn a_frame_is_one_map() {
    let input = r#"{"@id":"http://ex/a","http://ex/p":1}"#;
    assert_eq!(run(input, "[]"), run(input, "{}"));
    assert_eq!(run(input, r#"[{"http://ex/p":{}}]"#).get("@id").and_then(Json::as_str), Some("http://ex/a"));
    let two = run_opts(input, "[{},{}]", &JsonLdOptions::default(), &FrameOptions::default());
    assert_eq!(two.map_err(|e| e.code()), Err(JsonLdErrorCode::InvalidFrame));
}

#[test]
fn an_empty_default_adds_no_node() {
    let input = r#"{"@id":"http://ex/a","http://ex/q":1}"#;
    for container in ["@set", "@language", "@index", "@id", "@type"] {
        let frame = format!(
            r#"{{"@context":{{"p":{{"@id":"http://ex/p","@container":"{container}"}}}},"http://ex/q":{{}},"p":[{{"@default":[]}}]}}"#
        );
        let framed = run(input, &frame);
        let p = framed.get("p").or_else(|| framed.get("http://ex/p"));
        assert_eq!(p, Some(&Json::Arr(vec![])), "{container}: {}", text(&framed));
    }
    let framed = run(input, r#"{"http://ex/q":{},"http://ex/p":{"@default":[]}}"#);
    assert_eq!(framed.get("http://ex/p"), Some(&Json::Arr(vec![])));
}

/// Expansion gives every entry of an id map an `@id`, also a value or a list.
#[test]
fn a_value_in_an_id_map_is_no_node() {
    for value in [r#""x""#, r#"{"@list":[1,2]}"#] {
        let input = format!(
            r#"{{"@context":{{"e":{{"@id":"http://ex/p","@container":"@id"}}}},"@id":"http://ex/a","e":{{"http://ex/k":{value}}}}}"#
        );
        let expected = format!(r#"{{"@id":"http://ex/a","http://ex/p":{value}}}"#);
        assert_eq!(run(&input, r#"{"@id":"http://ex/a"}"#), parse(&expected));
    }
}

#[test]
fn a_wildcard_type_may_stand_in_an_array() {
    let input = r#"[{"@id":"http://ex/a","@type":"http://ex/T","http://ex/p":1},{"@id":"http://ex/b","http://ex/p":1}]"#;
    let ids = |frame: &str| {
        let framed = run(input, frame);
        let nodes = match framed.get("@graph") {
            Some(Json::Arr(nodes)) => nodes.as_slice(),
            _ => std::slice::from_ref(&framed),
        };
        nodes.iter().filter_map(|n| n.get("@id")?.as_str()?.chars().last()).collect::<String>()
    };
    assert_eq!(ids(r#"{"@type":{}}"#), "a");
    assert_eq!(ids(r#"{"@type":[{}]}"#), "a");
    assert_eq!(ids(r#"{"@type":["http://ex/T",{}]}"#), "a");
    assert_eq!(ids(r#"{"@type":[]}"#), "b");
    assert_eq!(ids("{}"), "ab");
}

/// A frame in an array, and a node in an array of it, can name a context as well.
#[test]
fn a_frame_that_loads_a_context_is_read_again() {
    use sparq_jsonld::{DocumentLoader, RemoteDocument};
    struct Vocabulary(&'static str);
    impl DocumentLoader for Vocabulary {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            Ok(RemoteDocument::new(format!(r#"{{"@context":{{"@vocab":"{}"}}}}"#, self.0), url))
        }
    }
    let input = parse(r#"{"@id":"http://ex/a","http://ex/two/p":{"@id":"http://ex/b","http://ex/two/q":2}}"#);
    for frame_doc in [r#"[{"@context":"http://ex/context","p":{}}]"#, r#"{"http://ex/two/p":[{"@context":"http://ex/context","q":{}}]}"#] {
        let read = |vocabulary| {
            let result = frame(&input, &parse(frame_doc), &JsonLdOptions::default(), &FrameOptions::default(), &Vocabulary(vocabulary));
            result.map(|framed| text(&framed)).map_err(|e| e.code())
        };
        let first = read("http://ex/two/");
        assert_ne!(first, read("http://ex/none/"), "{frame_doc}");
        assert_eq!(first, read("http://ex/two/"), "{frame_doc}");
    }
}

#[test]
fn a_value_pattern_needs_a_value() {
    let input = r#"[{"@id":"http://ex/a","http://ex/q":1},
        {"@id":"http://ex/b","http://ex/p":{"@value":null,"@type":"@json"}},{"@id":"http://ex/c","http://ex/p":1}]"#;
    let ids = |pattern: &str| {
        let framed = text(&run(input, &format!(r#"{{"http://ex/p":{pattern}}}"#)));
        ["a", "b", "c"].into_iter().filter(|id| framed.contains(&format!("http://ex/{id}\""))).collect::<String>()
    };
    assert_eq!(ids(r#"{"@value":[]}"#), "bc");
    assert_eq!(ids(r#"{"@value":null,"@type":"@json"}"#), "b");
    assert_eq!(ids(r#"{"@value":1}"#), "c");
    assert_eq!(ids("[]"), "a");
}
