//! JSON-LD document forms for CONSTRUCT / DESCRIBE results and Graph Store reads, chosen by the
//! `profile` parameter of an `Accept: application/ld+json` range (#2911).
//!
//! | profile (`http://www.w3.org/ns/json-ld#…`) | document |
//! |---|---|
//! | none, or none of the four | the default flattened document, unchanged |
//! | `expanded`, `flattened` | that form |
//! | `compacted` | compacted against the request's `Link` context, else the common prefixes |
//! | `framed` | framed by the request's `Link` frame, which is required |
//!
//! The context and frame come from `Link: <iri>; rel="http://www.w3.org/ns/json-ld#context"` and
//! `…#frame`. The server never fetches them: an IRI resolves only through [`JsonLdDocuments`],
//! which the operator fills at startup and which is empty by default. Pure (no async).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use oxrdf::Triple;
use sparq_engine::serialize::{
    default_prefixes, stop_jsonld_when, write_jsonld, write_jsonld_document, DocumentLoader, JsonLdDocument,
    JsonLdError, JsonLdErrorCode, JsonLdForm, JsonLdOptions, JsonLdValue, NamedGraph,
    RemoteDocument,
};

const NS: &str = "http://www.w3.org/ns/json-ld#";

/// The stack of the thread that applies a context or frame.
const STACK_BYTES: usize = 16 << 20;

/// The contexts and frames a request may name, by IRI. Empty by default.
#[derive(Clone, Default)]
pub struct JsonLdDocuments(Arc<BTreeMap<String, String>>);

impl std::fmt::Debug for JsonLdDocuments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

impl JsonLdDocuments {
    /// Adds the JSON document `text` under `iri`.
    ///
    /// # Errors
    /// Rejects invalid IRIs or JSON before insertion. A duplicate IRI returns an error
    /// after replacing the previous document.
    pub fn add(&mut self, iri: &str, text: String) -> Result<(), String> {
        oxrdf::NamedNode::new(iri).map_err(|e| format!("'{iri}' is not an absolute IRI: {e}"))?;
        JsonLdValue::parse(&text).map_err(|e| format!("{iri}: {e}"))?;
        if Arc::make_mut(&mut self.0)
            .insert(iri.to_string(), text)
            .is_some()
        {
            return Err(format!("{iri} is given twice"));
        }
        Ok(())
    }
}

impl DocumentLoader for JsonLdDocuments {
    fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
        match self.0.get(url) {
            Some(text) => Ok(RemoteDocument::new(text.clone(), url)),
            None => Err(JsonLdError::with_detail(
                JsonLdErrorCode::LoadingDocumentFailed,
                format!("{url} is not one of this server's JSON-LD documents"),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Expanded,
    Flattened,
    Compacted,
    Framed,
}

/// The form an `Accept` header asks for, given that negotiation chose `application/ld+json`:
/// the first known profile of the range that won, which is the first JSON-LD range of the
/// highest weight.
fn requested_form(accept: &str) -> Option<Form> {
    let mut best = None;
    for range in sparq_core::accept::media_ranges(accept) {
        let q = range.q;
        if range.essence == "application/ld+json" && best.as_ref().is_none_or(|&(b, _)| q > b) {
            let form = range.param("profile").and_then(|profiles| {
                profiles.split_ascii_whitespace().find_map(|profile| {
                    Some(match profile.strip_prefix(NS)? {
                        "expanded" => Form::Expanded,
                        "flattened" => Form::Flattened,
                        "compacted" => Form::Compacted,
                        "framed" => Form::Framed,
                        _ => return None,
                    })
                })
            });
            best = Some((q, form));
        }
    }
    best?.1
}

/// Splits `text` at its first `separator` outside a quoted string.
fn split_unquoted(text: &str, separator: char) -> (&str, Option<&str>) {
    let (mut quoted, mut escaped) = (false, false);
    for (i, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            _ if c == separator && !quoted => return (&text[..i], Some(&text[i + 1..])),
            _ => {}
        }
    }
    (text, None)
}

/// The targets of the links with relation `rel` in the given `Link` header values (RFC 8288).
/// A link with an `anchor` is about another resource than the request, so it is left out.
fn link_targets<'a>(headers: &'a [Cow<'a, str>], rel: &str) -> Vec<&'a str> {
    let mut targets = Vec::new();
    for mut header in headers.iter().map(|header| &**header) {
        while let Some((target, link)) = header
            .split_once('<')
            .and_then(|(_, link)| link.split_once('>'))
        {
            let (params, rest) = split_unquoted(link, ',');
            let (mut params, mut relation, mut anchored) = (Some(params), None, false);
            while let Some((param, next)) = params.map(|p| split_unquoted(p, ';')) {
                params = next;
                if let Some((name, value)) = param.split_once('=') {
                    let name = name.trim();
                    anchored |= name.eq_ignore_ascii_case("anchor");
                    if name.eq_ignore_ascii_case("rel") {
                        // The first `rel` counts; later ones are ignored. A backslash only
                        // escapes here, since no relation contains one.
                        relation.get_or_insert_with(|| {
                            let value = value.trim().trim_matches('"').replace('\\', "");
                            value
                                .split_whitespace()
                                .any(|r| r.eq_ignore_ascii_case(rel))
                        });
                    }
                }
            }
            if relation == Some(true) && !anchored {
                targets.push(target.trim());
            }
            header = rest.unwrap_or_default();
        }
    }
    targets
}

/// A JSON-LD document form asked for by a request, with its context or frame.
#[derive(Clone, Debug)]
pub struct JsonLdOutput {
    document: Document,
    documents: JsonLdDocuments,
}

#[derive(Clone, Debug)]
enum Document {
    Expanded,
    Flattened,
    /// Against the context the request names, if any.
    Compacted(Option<JsonLdValue>),
    Framed(JsonLdValue),
}

impl JsonLdOutput {
    /// The form that `accept` and the request's `Link` headers ask for, given that negotiation
    /// chose `application/ld+json`. `None` selects the default document.
    ///
    /// # Errors
    /// Rejects ambiguous links and missing, unknown or invalid frame documents.
    /// A compacted profile's context link is resolved during checking or writing.
    ///
    /// Call [`check`](Self::check) before running the query.
    pub fn negotiate(
        accept: Option<&str>,
        links: &[Cow<'_, str>],
        documents: &JsonLdDocuments,
    ) -> Result<Option<Self>, JsonLdError> {
        let Some(form) = requested_form(accept.unwrap_or_default()) else {
            return Ok(None);
        };
        let link = |name: &str| {
            let targets = link_targets(links, &format!("{NS}{name}"));
            match targets[..] {
                [] => Ok(None),
                [target] => Ok(Some(target)),
                _ => Err(JsonLdError::with_detail(
                    JsonLdErrorCode::MultipleContextLinkHeaders,
                    format!("more than one {name} link"),
                )),
            }
        };
        let document = match form {
            Form::Expanded => Document::Expanded,
            Form::Flattened => Document::Flattened,
            // Kept as a reference, so the document names its context instead of copying it.
            Form::Compacted => {
                let context = link("context")?;
                Document::Compacted(context.map(|iri| JsonLdValue::Str(iri.to_string())))
            }
            Form::Framed => {
                let Some(iri) = link("frame")? else {
                    return Err(JsonLdError::with_detail(
                        JsonLdErrorCode::InvalidFrame,
                        format!("the framed profile needs a Link with rel=\"{NS}frame\""),
                    ));
                };
                let text = documents.load_document(iri)?.document;
                let frame = JsonLdValue::parse(&text).ok().filter(JsonLdValue::is_obj);
                Document::Framed(frame.ok_or_else(|| {
                    JsonLdError::with_detail(
                        JsonLdErrorCode::InvalidFrame,
                        format!("{iri} is not a JSON object"),
                    )
                })?)
            }
        };
        Ok(Some(JsonLdOutput {
            document,
            documents: documents.clone(),
        }))
    }

    /// Whether the request named a context or frame.
    pub fn has_template(&self) -> bool {
        matches!(
            self.document,
            Document::Compacted(Some(_)) | Document::Framed(_)
        )
    }

    /// Whether the context or frame is one the processor accepts, so a bad one is a client
    /// error before the query runs. The outer error is as in [`write`](Self::write).
    pub fn check(&self) -> std::io::Result<Result<(), JsonLdError>> {
        Ok(self.write(&[], || false)?.map(drop))
    }

    /// The response `Content-Type`, naming the profile.
    pub fn content_type(&self) -> &'static str {
        macro_rules! with_profile {
            ($name:literal) => {
                concat!(
                    "application/ld+json; charset=utf-8; profile=\"http://www.w3.org/ns/json-ld#",
                    $name,
                    "\""
                )
            };
        }
        match self.document {
            Document::Expanded => with_profile!("expanded"),
            Document::Flattened => with_profile!("flattened"),
            Document::Compacted(_) => with_profile!("compacted"),
            Document::Framed(_) => with_profile!("framed"),
        }
    }

    /// The whole document for `triples`. The outer error is the host's: it has no thread to spare.
    ///
    /// Applying a context or frame fails soon after `stopped` returns true.
    pub fn write(
        &self,
        triples: &[Triple],
        stopped: impl Fn() -> bool + Send + 'static,
    ) -> std::io::Result<Result<String, JsonLdError>> {
        let view: [NamedGraph<'_>; 1] = [(None, triples)];
        let plain = |form| Ok(Ok(write_jsonld(&view, form, &default_prefixes())));
        let document = match &self.document {
            Document::Expanded => return plain(JsonLdForm::Expanded),
            Document::Flattened => return plain(JsonLdForm::Flattened),
            Document::Compacted(None) => return plain(JsonLdForm::Compacted),
            Document::Compacted(Some(context)) => JsonLdDocument::Compacted(context),
            Document::Framed(frame) => JsonLdDocument::Framed(frame),
        };
        // The processor recurses up to its nesting limit, which an unoptimised build does not
        // fit in the stack of a blocking worker.
        on_own_stack(STACK_BYTES, || {
            stop_jsonld_when(stopped, || {
                write_jsonld_document(&view, document, &JsonLdOptions::default(), &self.documents)
            })
        })
    }
}

/// Runs `work` on a new thread with a stack of `bytes`. A thread that does not start is an
/// error and never a panic, because release builds abort the process on a panic.
fn on_own_stack<T: Send>(bytes: usize, work: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .stack_size(bytes)
            .spawn_scoped(scope, work)?;
        Ok(worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_winning_range_names_the_form() {
        let profile = |name: &str| format!("application/ld+json;profile=\"{NS}{name}\"");
        for (accept, form) in [
            ("application/ld+json".to_string(), None),
            (profile("expanded"), Some(Form::Expanded)),
            (profile("flattened"), Some(Form::Flattened)),
            (profile("compacted"), Some(Form::Compacted)),
            (profile("framed"), Some(Form::Framed)),
            (profile("context"), None),
            (profile("Expanded"), None),
            (
                format!("application/ld+json; Profile=\"http://ex/p  {NS}compacted {NS}expanded\""),
                Some(Form::Compacted),
            ),
            (
                format!("{};q=0.5, {}", profile("expanded"), profile("framed")),
                Some(Form::Framed),
            ),
            (
                format!("{}, application/ld+json", profile("expanded")),
                Some(Form::Expanded),
            ),
            (
                format!("application/ld+json, {}", profile("expanded")),
                None,
            ),
            (
                format!("{}, text/turtle;q=0.1", profile("expanded")),
                Some(Form::Expanded),
            ),
        ] {
            assert_eq!(requested_form(&accept), form, "{accept}");
        }
    }

    /// Only a named context or frame can be wrong, so only those are checked before the query.
    #[test]
    fn a_named_context_or_frame_is_a_template() {
        let mut documents = JsonLdDocuments::default();
        documents.add("http://ex/f", "{}".into()).unwrap();
        let output = |form: &str, link: &str| {
            let accept = format!("application/ld+json;profile=\"{NS}{form}\"");
            let links = [format!("<http://ex/f>; rel=\"{NS}{link}\"").into()];
            JsonLdOutput::negotiate(Some(&accept), &links, &documents)
        };
        for (form, link, template) in [
            ("expanded", "context", false),
            ("flattened", "context", false),
            ("compacted", "frame", false),
            ("compacted", "context", true),
            ("framed", "frame", true),
        ] {
            let output = output(form, link).unwrap().unwrap();
            assert_eq!(output.has_template(), template, "{form} with a {link}");
            assert!(output.content_type().ends_with(&format!("#{form}\"")));
        }
        let error = output("framed", "context").unwrap_err();
        assert_eq!(error.code(), JsonLdErrorCode::InvalidFrame);
    }

    /// The check finds what the processor refuses, without any data.
    #[test]
    fn a_frame_is_checked_before_there_is_an_answer() {
        let accept = format!("application/ld+json;profile=\"{NS}framed\"");
        let links = [format!("<http://ex/f>; rel=\"{NS}frame\"").into()];
        let check = |frame: &str| {
            let mut documents = JsonLdDocuments::default();
            documents.add("http://ex/f", frame.into()).unwrap();
            let output = JsonLdOutput::negotiate(Some(&accept), &links, &documents);
            output.unwrap().unwrap().check().unwrap()
        };
        assert!(check(r#"{"@embed": "@never"}"#).is_ok());
        let error = check(r#"{"@embed": "@sometimes"}"#).unwrap_err();
        assert_eq!(error.code(), JsonLdErrorCode::InvalidEmbedValue);
    }

    #[test]
    fn a_thread_that_does_not_start_is_an_error() {
        assert_eq!(on_own_stack(STACK_BYTES, || 1).unwrap(), 1);
        // No host has this much address space.
        assert!(on_own_stack(1 << (usize::BITS - 2), || 1).is_err());
    }

    #[test]
    fn links_are_matched_by_relation() {
        let context = format!("{NS}context");
        let header = format!(
            "<http://ex/a,b>; title=\"x, \\\"<y>; rel=z\"; rel=\"next {context}\", </style>;rel=style"
        );
        let first = [header.into()];
        assert_eq!(link_targets(&first, &context), ["http://ex/a,b"]);
        assert_eq!(link_targets(&first, "style"), ["/style"]);
        // Relations ignore case, and a quoted string may escape any character.
        let [header] = first;
        let escaped = context.to_uppercase().replace('/', "\\/");
        let more = format!("<c>;REL={context}, <d>; rel=\"{escaped}\"").into();
        assert_eq!(
            link_targets(&[header, more], &context),
            ["http://ex/a,b", "c", "d"]
        );
        // Outside a quoted string a backslash escapes nothing.
        assert_eq!(link_targets(&[r"<a>;x=\, <b>;rel=style".into()], "style"), ["b"]);
        for none in [
            "",
            "<",
            "<x",
            "<x>",
            "<x>;rel",
            "x;rel=style",
            "<x>; rel=next; rel=style",
            "<x>; rel=style; anchor=\"http://ex/other\"",
            "<x>; Anchor=\"#a\"; rel=style",
            "<x>; anchor=\"#a\"; anchor=\"#b\"; rel=style",
        ] {
            assert!(link_targets(&[none.into()], "style").is_empty(), "{none}");
        }
    }

    #[test]
    fn documents_need_an_absolute_iri_and_json() {
        let mut documents = JsonLdDocuments::default();
        assert!(documents.add("ctx", "{}".into()).is_err());
        assert!(documents.add("http://ex/c", "{".into()).is_err());
        documents.add("http://ex/c", "{}".into()).unwrap();
        assert!(documents.add("http://ex/c", "{}".into()).is_err());
        // Without the texts, which can be long.
        assert_eq!(format!("{documents:?}"), "{\"http://ex/c\"}");
        assert!(documents.load_document("http://ex/c").is_ok());
        let error = documents.load_document("http://ex/d").unwrap_err();
        assert_eq!(error.code(), JsonLdErrorCode::LoadingDocumentFailed);
    }
}
