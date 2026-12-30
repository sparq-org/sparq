//! Contexts given by URL, kept from one document to the next.
//!
//! Many documents are small and name a large context, such as the one of schema.org.
//! Parsing and processing it takes far longer than converting the document. The loader is
//! still asked for every document, because it decides which URLs are allowed and what they
//! hold now. As long as it returns the same text, the earlier work is reused.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::iri::{is_absolute_iri, is_blank_node};
use super::process::{process_inner, Env};
use super::{budget, ActiveContext};
use crate::error::JsonLdError;
use crate::json::Json;
use crate::loader::RemoteDocument;
use crate::options::ProcessingMode;
use crate::to_rdf::limits;

static KEPT: Mutex<Kept> = Mutex::new(Kept(Vec::new()));

/// The contexts that this process keeps, the most recently used last.
struct Kept(Vec<Arc<RemoteContext>>);

/// How many contexts are kept, and how many bytes of text they may have together. The parsed
/// and the processed form of a context each take several times its text.
const MAX_KEPT: usize = 16;
const MAX_TEXT: usize = 2 << 20;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Kept {
    /// The context that may come from `doc`. Its text is still to be compared.
    fn candidate(&mut self, url: &str, import: bool, doc: &RemoteDocument) -> Option<Arc<RemoteContext>> {
        let i = self.0.iter().position(|context| context.source.resembles(url, import, doc))?;
        self.0[i..].rotate_left(1);
        self.0.last().cloned()
    }

    /// Keeps the context in place of an earlier one for the same URL.
    fn insert(&mut self, context: Arc<RemoteContext>) {
        let size = context.source.text.len();
        if size > MAX_TEXT {
            return;
        }
        self.0.retain(|kept| !kept.source.names(&context.source.url, context.source.import));
        let mut total: usize = self.0.iter().map(|kept| kept.source.text.len()).sum();
        while self.0.len() == MAX_KEPT || total + size > MAX_TEXT {
            total -= self.0.remove(0).source.text.len();
        }
        self.0.push(context);
    }
}

/// What a loader returned for a context, and how it was read.
#[derive(Debug)]
pub(crate) struct Source {
    pub(crate) url: String,
    pub(crate) import: bool,
    pub(crate) document_url: String,
    pub(crate) content_type: Option<String>,
    pub(crate) text: String,
}

impl Source {
    /// Whether `doc` may be the same source: all but its text is, and that is as long.
    fn resembles(&self, url: &str, import: bool, doc: &RemoteDocument) -> bool {
        self.text.len() == doc.document.len()
            && self.names(url, import)
            && self.document_url == doc.document_url
            && self.content_type == doc.content_type
    }

    fn names(&self, url: &str, import: bool) -> bool {
        self.url == url && self.import == import
    }
}

/// The `@context` of a remote document.
#[derive(Debug)]
pub(crate) struct RemoteContext {
    source: Source,
    pub(crate) context: Json,
    /// The final URL of the document.
    pub(crate) document_url: Arc<str>,
    /// About how many bytes the parsed context takes.
    pub(crate) held: usize,
    /// How deeply the document nests.
    nesting: usize,
    /// Whether the context gives the same result for every document that applies it first.
    reusable: bool,
    first: Mutex<Option<First>>,
}

/// The context applied to an active context without a base IRI, definitions or defaults.
#[derive(Clone, Debug)]
struct First {
    mode: ProcessingMode,
    /// The recursion depth at which it was processed, and the work that took.
    depth: usize,
    work: usize,
    /// Whether a conversion did that, which counts long IRIs as work too.
    metered: bool,
    result: ActiveContext,
}

impl RemoteContext {
    /// The kept context that `doc`, the loader's answer for `url`, was read as before.
    pub(crate) fn find(url: &str, import: bool, doc: &RemoteDocument) -> Result<Option<Arc<Self>>, JsonLdError> {
        // Comparing long texts would hold up other threads.
        let candidate = lock(&KEPT).candidate(url, import, doc);
        let Some(candidate) = candidate.filter(|context| context.source.text == doc.document) else {
            return Ok(None);
        };
        limits::check_nesting(candidate.nesting)?;
        Ok(Some(candidate))
    }

    /// Keeps the context for the next document that names it.
    pub(crate) fn keep(source: Source, document_url: String, nesting: usize, context: Json) -> Arc<Self> {
        let context = Arc::new(Self {
            reusable: independent(&context),
            held: context.held(),
            document_url: document_url.into(),
            source,
            context,
            nesting,
            first: Mutex::default(),
        });
        lock(&KEPT).insert(Arc::clone(&context));
        context
    }

    /// Applies the context, as [`process_inner`] does with [`Self::context`]. `env` has its URL
    /// among the remote contexts.
    pub(super) fn process(
        &self,
        active: &ActiveContext,
        override_protected: bool,
        propagate: bool,
        env: &mut Env,
    ) -> Result<ActiveContext, JsonLdError> {
        // (An initial context has no previous one, so `propagate` holds for it.)
        if !self.reusable || !active.is_initial() || override_protected {
            return process_inner(active, &self.context, override_protected, propagate, env);
        }
        let (mode, depth, metered) = (env.mode, budget::depth(), limits::active());
        // What fits within the recursion limit at one depth also fits above it.
        let known = lock(&self.first)
            .clone()
            .filter(|f| f.mode == mode && f.depth >= depth && f.metered >= metered);
        let mut result = if let Some(known) = known {
            // The same limits apply as without it.
            budget::charge(known.work)?;
            limits::Held::within_limit(known.result.term_definitions.held())?;
            known.result
        } else {
            let before = budget::remaining();
            let result = process_inner(&ActiveContext::default(), &self.context, false, true, env)?;
            budget::check()?;
            let work = before - budget::remaining();
            *lock(&self.first) = Some(First { mode, depth, work, metered, result: result.clone() });
            result
        };
        result.base_iri.clone_from(&active.base_iri);
        result.original_base_url.clone_from(&active.original_base_url);
        Ok(result)
    }
}

/// Whether the result of a first context depends neither on the base IRI of the document nor
/// on another remote document. A relative `@vocab` is resolved against that base, and
/// `"@propagate": false` keeps the context before it, which has it.
fn independent(context: &Json) -> bool {
    fn vocabs_are_absolute(value: &Json) -> bool {
        match value {
            Json::Obj(members) => members.iter().all(|(name, value)| match value {
                Json::Str(iri) if name == "@vocab" => is_absolute_iri(iri) || is_blank_node(iri),
                _ => vocabs_are_absolute(value),
            }),
            Json::Arr(items) => items.iter().all(vocabs_are_absolute),
            _ => true,
        }
    }
    let propagates = |context: &Json| context.get("@propagate").is_none();
    crate::compact::self_contained(context)
        && match context {
            Json::Arr(items) => items.iter().all(propagates),
            context => propagates(context),
        }
        && vocabs_are_absolute(context)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(url: &str, size: usize) -> Arc<RemoteContext> {
        Arc::new(RemoteContext {
            source: Source {
                url: url.into(),
                import: false,
                document_url: url.into(),
                content_type: None,
                text: " ".repeat(size),
            },
            context: Json::obj(),
            document_url: url.into(),
            held: 0,
            nesting: 1,
            reusable: true,
            first: Mutex::default(),
        })
    }

    fn urls(kept: &Kept) -> Vec<&str> {
        kept.0.iter().map(|context| context.source.url.as_str()).collect()
    }

    #[test]
    fn the_least_recently_used_contexts_go_first() {
        let mut kept = Kept(Vec::new());
        for i in 0..MAX_KEPT {
            kept.insert(context(&format!("urn:{i}"), 1));
        }
        let first = RemoteDocument::new(" ", "urn:0");
        assert!(kept.candidate("urn:0", false, &first).is_some());
        assert!(kept.candidate("urn:0", true, &first).is_none());
        kept.insert(context("urn:new", 1));
        assert_eq!(kept.0.len(), MAX_KEPT);
        assert_eq!(urls(&kept)[..2], ["urn:2", "urn:3"]);
        assert_eq!(urls(&kept)[MAX_KEPT - 2..], ["urn:0", "urn:new"]);
    }

    #[test]
    fn the_texts_have_a_limit_together() {
        let mut kept = Kept(Vec::new());
        for url in ["urn:a", "urn:b", "urn:c"] {
            kept.insert(context(url, MAX_TEXT / 2));
        }
        assert_eq!(urls(&kept), ["urn:b", "urn:c"]);
        // One that is too long leaves the others alone, and a new text replaces the old one.
        kept.insert(context("urn:d", MAX_TEXT + 1));
        kept.insert(context("urn:b", 1));
        assert_eq!(urls(&kept), ["urn:c", "urn:b"]);
        kept.insert(context("urn:e", MAX_TEXT));
        assert_eq!(urls(&kept), ["urn:e"]);
    }

    #[test]
    fn only_contexts_that_ignore_the_base_are_independent() {
        for (context, expected) in [
            (r#"{"a":"http://ex/a","@vocab":"http://ex/"}"#, true),
            (r#"[null,{"@vocab":null},{"a":{"@id":"_:b","@context":{"@vocab":"_:c"}}}]"#, true),
            (r#"{"@vocab":""}"#, false),
            (r#"{"a":{"@id":"http://ex/a","@context":{"@vocab":"b"}}}"#, false),
            (r#"{"@propagate":true}"#, false),
            (r#"[{"@propagate":false}]"#, false),
            (r#"["http://ex/other"]"#, false),
            (r#"{"@import":"http://ex/other"}"#, false),
        ] {
            assert_eq!(independent(&Json::parse(context).unwrap()), expected, "{context}");
        }
    }
}
