//! Contexts given by URL: a document gets the same result, and meets the same limits, whether
//! or not an earlier one already used the context.

use std::cell::RefCell;
use std::collections::BTreeMap;

use sparq_jsonld::to_rdf::{to_rdf_with_limits, ToRdfLimits};
use sparq_jsonld::{
    expand, ActiveContext, DocumentLoader, Json, JsonLdError, JsonLdErrorCode as E, JsonLdOptions,
    ProcessingMode, RemoteDocument, TermDefinition,
};

/// The documents by URL.
#[derive(Default)]
struct Web(RefCell<BTreeMap<String, RemoteDocument>>);

impl Web {
    fn put(&self, url: &str, text: &str) {
        self.0.borrow_mut().insert(url.into(), RemoteDocument::new(text, url));
    }

    fn change(&self, url: &str, change: impl FnOnce(&mut RemoteDocument)) {
        change(self.0.borrow_mut().get_mut(url).unwrap());
    }
}

impl DocumentLoader for Web {
    fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
        self.0.borrow().get(url).cloned().ok_or_else(|| JsonLdError::new(E::LoadingDocumentFailed))
    }
}

/// Adds white space that no text had before, always equally long. So the text is read anew.
fn unread(text: &str) -> String {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let space: String = (0..24).map(|bit| if next >> bit & 1 == 0 { ' ' } else { '\n' }).collect();
    format!("{space}{text}")
}

fn text(json: &Json) -> String {
    let mut text = String::new();
    json.write(&mut text);
    text
}

fn process(web: &Web, url: &str, base: Option<&str>) -> Result<ActiveContext, JsonLdError> {
    ActiveContext::new(base).process(&Json::Str(url.into()), None, web, &JsonLdOptions::default())
}

fn definition(context: &ActiveContext) -> &TermDefinition {
    context.term_definition("p").unwrap()
}

#[test]
fn documents_share_a_context_as_long_as_its_text_stays() {
    let (web, url) = (Web::default(), "http://share.example/context");
    web.put(url, r#"{"@context":{"p":"http://ex/p"}}"#);
    let first = process(&web, url, Some("http://one.example/")).unwrap();
    let second = process(&web, url, Some("http://two.example/")).unwrap();
    assert!(std::ptr::eq(definition(&first), definition(&second)));
    assert_eq!(first.base_iri(), Some("http://one.example/"));
    assert_eq!(second.base_iri(), Some("http://two.example/"));

    // One that applies after another context adds to it.
    let both = Json::parse(&format!(r#"[{{"q":"http://ex/q"}},"{url}"]"#)).unwrap();
    let both = ActiveContext::new(None).process(&both, None, &web, &JsonLdOptions::default()).unwrap();
    assert!(both.has_term("p") && both.has_term("q"));

    // The new text is as long as the old one.
    web.put(url, r#"{"@context":{"p":"http://ex/q"}}"#);
    let changed = process(&web, url, None).unwrap();
    assert_eq!(definition(&changed).iri(), Some("http://ex/q"));
    assert_eq!(changed.base_iri(), None);

    web.change(url, |doc| doc.content_type = Some("text/plain".into()));
    assert_eq!(process(&web, url, None).unwrap_err().code(), E::LoadingRemoteContextFailed);
    // The loader decides, for each document.
    assert_eq!(process(&Web::default(), url, None).unwrap_err().code(), E::LoadingRemoteContextFailed);
}

/// A context by its URL, and one that imports it.
fn references(url: &str) -> [Json; 2] {
    [Json::Str(url.into()), Json::parse(&format!(r#"{{"@import":"{url}"}}"#)).unwrap()]
}

#[test]
fn a_document_that_cannot_be_read_is_no_loaded_context() {
    let (web, url) = (Web::default(), "http://unreadable.example/context");
    for (text, media, expected) in [
        (r#"{"@context":{"p":"http://ex/p"}"#, None, E::LoadingRemoteContextFailed),
        (r#"{"@context":{"p":"http://ex/p"}}"#, Some("text/plain"), E::LoadingRemoteContextFailed),
        (r#"{"p":"http://ex/p"}"#, None, E::InvalidRemoteContext),
        (r#"[{"@context":{"p":"http://ex/p"}}]"#, None, E::InvalidRemoteContext),
    ] {
        web.put(url, text);
        web.change(url, |doc| doc.content_type = media.map(Into::into));
        for context in references(url) {
            let error = ActiveContext::new(None)
                .process(&context, None, &web, &JsonLdOptions::default())
                .unwrap_err();
            assert_eq!(error.code(), expected, "{text} as {media:?}");
        }
    }
}

#[test]
fn a_byte_order_mark_is_skipped_in_what_a_loader_returns() {
    let (web, url) = (Web::default(), "http://marked.example/context");
    web.put(url, "\u{feff}{\"@context\":{\"p\":\"http://ex/p\"}}");
    for context in references(url) {
        let context = ActiveContext::new(None)
            .process(&context, None, &web, &JsonLdOptions::default())
            .unwrap();
        assert_eq!(definition(&context).iri(), Some("http://ex/p"));
    }
    let document = "http://marked.example/document";
    web.put(document, "\u{feff}{\"http://ex/p\":1}");
    let expanded = expand(&Json::Str(document.into()), &JsonLdOptions::default(), &web).unwrap();
    assert_eq!(text(&expanded), r#"[{"http://ex/p":[{"@value":1}]}]"#);
}

#[test]
fn a_context_from_another_final_url_loads_its_scoped_contexts_there() {
    let (web, url) = (Web::default(), "http://moved.example/context");
    web.put(url, r#"{"@context":{"p":{"@id":"http://ex/p","@context":"scoped"}}}"#);
    for place in ["http://moved.example/a/", "http://moved.example/b/"] {
        web.change(url, |doc| doc.document_url = format!("{place}context"));
        web.put(&format!("{place}scoped"), &format!(r#"{{"@context":{{"q":"{place}q"}}}}"#));
        let doc = Json::parse(&format!(r#"{{"@context":"{url}","p":{{"q":1}}}}"#)).unwrap();
        let expanded = expand(&doc, &JsonLdOptions::default(), &web).unwrap();
        assert!(text(&expanded).contains(&format!("{place}q")));
    }
}

#[test]
fn a_property_scoped_context_may_still_override_protected_terms() {
    let (web, url) = (Web::default(), "http://protected.example/context");
    web.put(url, r#"{"@context":[{"@protected":true,"p":"http://ex/1"},{"p":"http://ex/2"}]}"#);
    let expanded = |context: &str| {
        let doc = format!(r#"{{"@context":{{"s":{{"@id":"http://ex/s","@context":{context}}}}},"s":{{"p":1}}}}"#);
        expand(&Json::parse(&doc).unwrap(), &JsonLdOptions::default(), &web)
    };
    for context in [format!("[null,\"{url}\"]"), format!("\"{url}\"")] {
        assert_eq!(process(&web, url, None).unwrap_err().code(), E::ProtectedTermRedefinition);
        assert!(text(&expanded(&context).unwrap()).contains("http://ex/2"));
    }
}

/// A small generator, so that a failure repeats.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    /// A context definition, or something that is none.
    fn context(&mut self, depth: usize) -> String {
        let mut members = Vec::new();
        for _ in 0..self.below(4) {
            members.push(match self.below(12) {
                0 => format!(r#""@vocab":{}"#, self.pick(&["\"http://v/\"", "\"v#\"", "\"\"", "null", "\"p:v\"", "\"_:v\""])),
                1 => format!(r#""@base":{}"#, self.pick(&["\"http://b/\"", "\"b/\"", "null"])),
                2 => format!(r#""@propagate":{}"#, self.pick(&["true", "false"])),
                3 => format!(r#""@language":{}"#, self.pick(&["\"en\"", "null"])),
                4 => r#""@protected":true"#.to_string(),
                5 => r#""@version":1.1"#.to_string(),
                6 if self.below(3) == 0 => r#""@import":"import""#.to_string(),
                _ if depth > 0 && self.below(3) == 0 => {
                    let context = self.contexts(depth - 1);
                    format!(r#""{}":{{"@id":"http://ex/s","@context":{context}}}"#, self.pick(&["p", "q", "T"]))
                }
                _ => {
                    let term = self.pick(&["p", "q", "T"]);
                    format!(r#""{term}":{}"#, self.pick(&[
                        "\"http://ex/p\"", "\"p:x\"", "\"q\"", "null", "{\"@type\":\"@id\"}",
                        "{\"@id\":\"http://ex/i\",\"@type\":\"@vocab\"}", "{\"@reverse\":\"http://ex/r\"}",
                    ]))
                }
            });
        }
        format!("{{{}}}", members.join(","))
    }

    fn contexts(&mut self, depth: usize) -> String {
        match self.below(8) {
            0 => "null".to_string(),
            1 => "\"other\"".to_string(),
            2 | 3 => {
                let items: Vec<_> = (0..self.below(4)).map(|_| self.contexts(0)).collect();
                format!("[{}]", items.join(","))
            }
            _ => self.context(depth),
        }
    }
}

/// The same JSON, except that no context by URL applies first, so that none is reused: a term
/// that nothing uses comes before it.
fn never_first(json: &Json) -> Json {
    let unused = || Json::parse(r#"{"unused":"http://ex/unused"}"#).unwrap();
    let contexts = |items: Vec<Json>| {
        let mut contexts = vec![unused()];
        for item in items {
            let resets = item == Json::Raw("null".into());
            contexts.push(item);
            contexts.extend(resets.then(unused));
        }
        Json::Arr(contexts)
    };
    match json {
        Json::Arr(items) => Json::Arr(items.iter().map(never_first).collect()),
        Json::Obj(members) => {
            let members = members.iter().map(|(name, value)| {
                let value = match never_first(value) {
                    Json::Arr(items) if name == "@context" => contexts(items),
                    // In an array, `@propagate` would mean nothing.
                    value if name == "@context" && !value.is_obj() => contexts(vec![value]),
                    value => value,
                };
                (name.clone(), value)
            });
            Json::Obj(members.collect())
        }
        other => other.clone(),
    }
}

#[test]
fn random_documents_expand_as_without_reuse() {
    const SITE: &str = "http://random.example/";
    let docs = [
        r#"{"@context":"CTX","@id":"i","@type":"T","p":{"@id":"j","q":"k","p":"l"},"q":["x",{"@type":"T","p":"m"}]}"#,
        r#"{"@context":["CTX",{"q":"http://ex/q2"}],"@id":"i","p":"q","q":{"p":"p"}}"#,
        r#"{"@context":[{"p":"http://ex/p0"},"CTX"],"p":"q","q":{"@context":"CTX","p":"p"}}"#,
        r#"{"@context":["CTX",null,"CTX"],"@id":"i","p":"q","q":{"@context":null,"@id":"n","http://ex/z":{"@context":"CTX","p":"p"}}}"#,
        r#"{"@context":[{"@base":"http://own/"},"CTX"],"@id":"i","p":{"@id":"j"},"q":1}"#,
    ];
    let random = &mut Random(0x5eed);
    let (web, mut succeeded, mut failed) = (Web::default(), 0, 0);
    web.put(&format!("{SITE}import"), r#"{"@context":{"q":"http://ex/imported"}}"#);
    for case in 0..400 {
        let context = format!(r#"{{"@context":{}}}"#, random.contexts(2));
        let url = format!("{SITE}{}", case % 5);
        web.put(&url, &context);
        web.put(&format!("{SITE}other"), &format!(r#"{{"@context":{}}}"#, random.contexts(0).replace("other", "import")));
        let runs: Vec<_> = (0..12)
            .map(|_| {
                let doc = docs[random.below(docs.len())].replace("CTX", &url);
                let mut options = JsonLdOptions::default();
                options.base = [None, Some("http://a.example/x/"), Some("http://b.example/")][random.below(3)].map(String::from);
                if random.below(4) == 0 {
                    options.processing_mode = ProcessingMode::JsonLd10;
                }
                (Json::parse(&doc).unwrap(), options)
            })
            .collect();
        let outcome = |doc: &Json, options: &JsonLdOptions, web: &Web| match expand(doc, options, web) {
            Ok(expanded) => text(&expanded),
            Err(error) => error.code().to_string(),
        };
        // Each may use what any before it left.
        let actual: Vec<_> = runs.iter().map(|(doc, options)| outcome(doc, options, &web)).collect();
        let plain = Web(web.0.clone());
        for (url, document) in plain.0.borrow_mut().iter_mut() {
            // What is imported has to stay an object.
            if !url.ends_with("import") {
                document.document = text(&never_first(&Json::parse(&document.document).unwrap()));
            }
        }
        for ((doc, options), actual) in runs.iter().zip(actual) {
            let expected = outcome(&never_first(doc), options, &plain);
            assert_eq!(actual, expected, "{context}\n{}\n{options:?}", text(doc));
            if actual.starts_with('[') {
                succeeded += 1;
            } else {
                failed += 1;
            }
        }
    }
    assert!(succeeded > 1000 && failed > 500, "{succeeded} succeeded, {failed} failed");
}

/// The outcome under `limits`, which has to be the same for contexts that nothing has read, that
/// an expansion has read and that a conversion with the default limits has read.
fn limited(web: &Web, doc: &Json, base: &str, limits: ToRdfLimits) -> Result<usize, String> {
    let mut options = JsonLdOptions::default();
    options.base = Some(base.into());
    let anew = || {
        let web = Web(web.0.clone());
        for document in web.0.borrow_mut().values_mut() {
            document.document = unread(&document.document);
        }
        web
    };
    let convert = |web: &Web, limits| to_rdf_with_limits(doc, &options, web, limits).map(|dataset| dataset.len());
    let outcome = |web: &Web| convert(web, limits).map_err(|error| error.to_string());
    let (first, expanded, converted) = (outcome(&anew()), anew(), anew());
    expand(doc, &JsonLdOptions::default(), &expanded).unwrap();
    assert_eq!(first, outcome(&expanded), "after an expansion, {limits:?}");
    convert(&converted, ToRdfLimits::default()).unwrap();
    assert_eq!(first, outcome(&converted), "after a conversion, {limits:?}");
    first
}

/// The lowest limit up to `max` that lets the document pass.
fn lowest(web: &Web, doc: &Json, base: &str, max: usize, limits: impl Fn(usize) -> ToRdfLimits) -> usize {
    let (mut fails, mut passes) = (0, max);
    while passes - fails > 1 {
        let limit = (fails + passes) / 2;
        *if limited(web, doc, base, limits(limit)).is_ok() { &mut passes } else { &mut fails } = limit;
    }
    limited(web, doc, base, limits(passes)).unwrap();
    passes
}

#[test]
fn a_context_counts_the_same_when_it_is_known() {
    let (web, url) = (Web::default(), "http://limits.example/context");
    let terms: Vec<_> = (0..200).map(|i| format!(r#""t{i}":"p:{i}""#)).collect();
    let context = format!(
        r#"{{"@vocab":"http://v/","p":"http://ex/{}/",{},"s":{{"@id":"p:s","@context":{{"q":"p:q"}}}}}}"#,
        "x".repeat(600),
        terms.join(",")
    );
    web.put(url, &format!(r#"{{"@context":{context}}}"#));
    let doc = format!(r#"[{{"@context":"{url}","t1":1,"s":{{"q":1}}}},{{"@context":"{url}","t2":[1,2]}}]"#);
    let (doc, default) = (Json::parse(&doc).unwrap(), ToRdfLimits::default());
    for base in ["http://base.example/", &format!("http://base.example/{}", "x".repeat(5_000))] {
        let work = lowest(&web, &doc, base, 1 << 20, |max_context_work| ToRdfLimits { max_context_work, ..default });
        assert!(work > 200 * 4, "{work}");
        let depth = lowest(&web, &doc, base, 20, |max_depth| ToRdfLimits { max_depth, ..default });
        assert_eq!(depth, 4);
        let bytes = lowest(&web, &doc, base, 1 << 20, |max_bytes| ToRdfLimits { max_bytes, ..default });
        assert!(bytes > context.len(), "{bytes}");
    }
}

#[test]
fn a_known_context_takes_as_much_memory() {
    let (web, url) = (Web::default(), "http://memory.example/context");
    let terms: Vec<_> = (0..2_000).map(|i| format!(r#""t{i}":"http://ex/{i}""#)).collect();
    web.put(url, &format!(r#"{{"@context":{{{}}}}}"#, terms.join(",")));
    let doc = Json::parse(&format!(r#"{{"@context":"{url}","t1":1}}"#)).unwrap();
    for (max_memory, fits) in [(1 << 20, false), (2 << 20, true)] {
        let limits = ToRdfLimits { max_memory, ..Default::default() };
        assert_eq!(limited(&web, &doc, "", limits).is_ok(), fits);
    }
}

#[test]
fn a_known_context_still_nests_within_the_recursion_limit() {
    let (web, url) = (Web::default(), |links: usize| format!("http://deep.example/{links}"));
    // Each term depends on the next one. That nearly fills the limit, and a few links do the rest.
    let terms: Vec<_> = (100..226).map(|i| format!(r#""t{i}":"t{}""#, i + 1)).collect();
    let context = format!(r#"{{{},"t226":"http://ex/p"}}"#, terms.join(","));
    // Fewer links than contexts are kept.
    for links in 1..15 {
        web.put(&url(links), &format!(r#"{{"@context":"{}"}}"#, url(links - 1)));
    }
    let outcome = |links| {
        let doc = Json::parse(&format!(r#"{{"@context":"{}","t100":1}}"#, url(links))).unwrap();
        expand(&doc, &JsonLdOptions::default(), &web).map_err(|e| e.to_string())
    };
    let (mut passed, mut failed) = (0, 0);
    for links in 0..15 {
        web.put(&url(0), &unread(&format!(r#"{{"@context":{context}}}"#)));
        let first = outcome(links);
        // The result kept for a document that names the context itself may not fit behind links.
        outcome(0).unwrap();
        assert_eq!(first, outcome(links), "{links}");
        *if first.is_ok() { &mut passed } else { &mut failed } += 1;
    }
    assert!(passed > 3 && failed > 3, "{passed} passed, {failed} failed");
}

#[test]
fn threads_can_share_a_context() {
    let url = "http://threads.example/context";
    let doc = Json::parse(&format!(r#"{{"@context":"{url}","p":1}}"#)).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for i in 0..200 {
                    let web = Web::default();
                    web.put(url, &format!(r#"{{"@context":{{"p":"http://ex/{}"}}}}"#, i / 10 % 7));
                    let expanded = text(&expand(&doc, &JsonLdOptions::default(), &web).unwrap());
                    assert!(expanded.contains(&format!("http://ex/{}\"", i / 10 % 7)), "{expanded}");
                }
            });
        }
    });
}
