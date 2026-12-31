//! Reuse a self-contained context applied over a non-initial active context.
//! Keep these entries separate so nested contexts cannot evict their own roots.

use std::cell::RefCell;
use std::sync::Arc;

use super::{process_inner, ActiveContext, Env, Json, JsonLdError, Lru, ProcessingMode};
use crate::context::budget;

struct Entry {
    parent: ActiveContext,
    local: Json,
    base_url: Option<Arc<str>>,
    mode: ProcessingMode,
    override_protected: bool,
    propagate: bool,
    depth: usize,
    work: usize,
    result: ActiveContext,
}

thread_local! {
    static CACHE: RefCell<Lru<Entry>> = const { RefCell::new(Lru::new()) };
}

fn same_reversion(a: &ActiveContext, b: &ActiveContext) -> bool {
    a.previous_context.as_ref().map(Arc::as_ptr) == b.previous_context.as_ref().map(Arc::as_ptr)
}

pub(super) fn process(
    parent: &ActiveContext,
    local: &Json,
    override_protected: bool,
    propagate: bool,
    mut env: Env<'_>,
) -> Result<ActiveContext, JsonLdError> {
    // Reproduce the cold fold's charges. At a different depth or with too little
    // budget, let the algorithm determine the exact error (including scoped errors).
    let depth = budget::depth();
    let left = budget::remaining();
    let hit = CACHE.with(|cache| {
        cache
            .borrow_mut()
            .get(|e| {
                e.depth == depth
                    && e.work <= left
                    && e.mode == env.mode
                    && e.override_protected == override_protected
                    && e.propagate == propagate
                    // Holding the parent keeps its allocations alive.
                    && e.parent.is_same(parent)
                    && e.base_url == env.base_url
                    && e.local == *local
            })
            .map(|e| (e.work, e.result.clone()))
    });
    if let Some((work, result)) = hit {
        budget::charge(work)?;
        return Ok(result);
    }

    let result = process_inner(parent, local, override_protected, propagate, &mut env)?;
    // Compaction keys reversions by Arc identity. Keep links created by a
    // non-propagating scope or a null reset local to that application.
    if !same_reversion(parent, &result) {
        return Ok(result);
    }
    CACHE.with(|cache| {
        let size = local.size() + result.size();
        let entry = Entry {
            parent: parent.clone(),
            local: local.clone(),
            base_url: env.base_url,
            mode: env.mode,
            override_protected,
            propagate,
            depth,
            work: left - budget::remaining(),
            result: result.clone(),
        };
        cache.borrow_mut().insert(entry, size);
    });
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        expand, DocumentLoader, JsonLdErrorCode, JsonLdOptions, NoopLoader, RemoteDocument,
    };
    use std::cell::Cell;

    fn parse(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    fn parent() -> ActiveContext {
        ActiveContext::new(Some("https://ex/"))
            .process(
                &parse(r#"{"x":"https://ex/x"}"#),
                None,
                &NoopLoader,
                &JsonLdOptions::default(),
            )
            .unwrap()
    }

    fn hits() -> usize {
        CACHE.with(|cache| cache.borrow().hits)
    }

    #[test]
    fn expand_reuses_a_scoped_context_across_different_documents() {
        let before = hits();
        for name in ["Ada", "Bob"] {
            let doc = parse(&format!(
                r#"{{
                "@context":{{"team":{{"@id":"https://ex/team","@context":{{"n":"https://ex/name"}}}}}},
                "team":{{"n":"{name}"}}
            }}"#
            ));
            let expanded = expand(&doc, &JsonLdOptions::default(), &NoopLoader).unwrap();
            assert_eq!(
                expanded,
                parse(&format!(
                    r#"[{{"https://ex/team":[{{"https://ex/name":[{{"@value":"{name}"}}]}}]}}]"#
                ))
            );
        }
        assert_eq!(hits() - before, 1);
    }

    /// The room for contexts is counted by what an entry has, its context and the result.
    #[test]
    fn a_context_of_middling_size_is_kept() {
        let terms: Vec<_> = (0..100).map(|i| format!(r#""t{i}":"https://ex/{i}""#)).collect();
        let doc = parse(&format!(
            r#"{{"@context":{{"p":{{"@id":"https://ex/p","@context":{{{}}}}}}},"p":{{"t1":1}}}}"#,
            terms.join(",")
        ));
        let before = hits();
        for _ in 0..3 {
            expand(&doc, &JsonLdOptions::default(), &NoopLoader).unwrap();
        }
        assert_eq!(hits() - before, 2);
    }

    #[test]
    fn different_frames_can_share_a_scope_without_sharing_matches() {
        use crate::frame::{frame_match, FrameOptions};
        let input = parse(
            r#"[
            {"@id":"https://ex/a","https://ex/team":{"https://ex/name":"Ada"}},
            {"@id":"https://ex/b","https://ex/team":{"https://ex/name":"Bob"}}
        ]"#,
        );
        let before = hits();
        for id in ["https://ex/a", "https://ex/b"] {
            let mut frame = parse(
                r#"{
                "@context":{"team":{"@id":"https://ex/team","@context":{"n":"https://ex/name"}}},
                "team":{"n":{}}
            }"#,
            );
            frame.set("@id", Json::Str(id.into()));
            let matched = frame_match(
                &input,
                &frame,
                &JsonLdOptions::default(),
                &FrameOptions::default(),
                &NoopLoader,
            )
            .unwrap();
            let Json::Arr(nodes) = matched else {
                panic!("{matched:?}")
            };
            assert_eq!(nodes.len(), 1);
            assert_eq!(nodes[0].get("@id"), Some(&Json::Str(id.into())));
        }
        assert_eq!(hits() - before, 1);
    }

    #[test]
    fn nested_contexts_promote_hits_and_evict_the_least_recent_entry() {
        let p = parent();
        let get = |i| {
            p.process(
                &parse(&format!(r#"{{"y":"https://ex/{i}"}}"#)),
                None,
                &NoopLoader,
                &JsonLdOptions::default(),
            )
            .unwrap()
        };
        let first: Vec<_> = (0..8).map(get).collect();
        get(0);
        get(8);
        assert!(Arc::ptr_eq(
            &first[0].term_definitions,
            &get(0).term_definitions
        ));
        assert!(!Arc::ptr_eq(
            &first[1].term_definitions,
            &get(1).term_definitions
        ));
    }

    #[test]
    fn loader_dependent_folds_decline_even_after_a_local_hit() {
        #[derive(Default)]
        struct Loader(Cell<usize>);
        impl DocumentLoader for Loader {
            fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
                let i = self.0.get();
                self.0.set(i + 1);
                Ok(RemoteDocument::new(
                    format!(r#"{{"@context":{{"y":"https://ex/{i}"}}}}"#),
                    url,
                ))
            }
        }
        let p = parent();
        let options = JsonLdOptions::default();
        let loader = Loader::default();
        let before = hits();
        for local in [
            r#"{"y":"https://ex/local"}"#,
            r#""https://ex/ctx""#,
            r#"{"@import":"https://ex/ctx"}"#,
            r#"{"y":{"@id":"https://ex/y","@context":"https://ex/ctx"}}"#,
        ] {
            for _ in 0..2 {
                p.process(&parse(local), None, &loader, &options).unwrap();
            }
        }
        assert_eq!(hits() - before, 1);
        assert_eq!(loader.0.get(), 6);
        assert_eq!(
            p.process(
                &Json::Str("https://ex/ctx".into()),
                None,
                &NoopLoader,
                &options
            )
            .unwrap_err()
            .code(),
            JsonLdErrorCode::LoadingRemoteContextFailed
        );
    }

    #[test]
    fn scoped_folds_inherit_their_own_reversion_link_until_a_null_reset() {
        let options = JsonLdOptions::default();
        let p = parent();
        let local = parse(r#"{"@propagate":false}"#);
        let scope = || p.process(&local, None, &NoopLoader, &options).unwrap();
        let apply = |scoped: &ActiveContext, local: &Json| {
            scoped
                .process_scoped(local, None, false, false, &NoopLoader, &options)
                .unwrap()
                .previous_context
                .unwrap()
        };
        let (a, b) = (scope(), scope());
        let inherited = a.previous_context.as_ref().unwrap();
        assert!(Arc::ptr_eq(inherited, &apply(&a, &Json::obj())));
        assert!(!Arc::ptr_eq(inherited, &apply(&b, &Json::obj())));
        let first = apply(&a, &Json::null());
        let second = apply(&a, &Json::null());
        assert!(!Arc::ptr_eq(inherited, &first));
        assert!(!Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn cached_folds_preserve_work_and_depth_limits() {
        let p = parent();
        let local = parse(r#"{"y":{"@id":"https://ex/y","@context":{"z":"https://ex/z"}}}"#);
        let fold = || p.process(&local, None, &NoopLoader, &JsonLdOptions::default());
        budget::with_budget(|| {
            let before = hits();
            let start = budget::remaining();
            fold().unwrap();
            let cost = start - budget::remaining();
            fold().unwrap();
            assert_eq!(hits() - before, 1);
            assert_eq!(start - budget::remaining(), cost * 2);
            budget::charge(budget::remaining() - cost + 1).unwrap();
            // The last charge occurs during validation of y's own scoped context.
            assert_eq!(
                fold().unwrap_err().code(),
                JsonLdErrorCode::InvalidScopedContext
            );
        });
        let _levels: Vec<_> = (1..budget::MAX_CONTEXT_NESTING)
            .map(|_| budget::nest_context().unwrap())
            .collect();
        assert_eq!(fold().unwrap_err().code(), JsonLdErrorCode::ContextOverflow);
    }

    #[test]
    fn randomized_folds_match_uncached_processing() {
        let p = parent();
        // Vary one part of the parent at a time, including changes that leave
        // the term table shared. Alternate protected and ordinary applications.
        let mut parents: [ActiveContext; 7] = std::array::from_fn(|_| p.clone());
        parents[0].base_iri = None;
        parents[1].original_base_url = None;
        parents[2].vocabulary_mapping = Some("https://vocab/".into());
        parents[3].default_language = Some("fr".into());
        parents[4].default_base_direction = Some(crate::Direction::Rtl);
        parents[5].previous_context = Some(Arc::new(p.clone()));
        parents[6] = p
            .process(
                &parse(r#"{"@protected":true,"x":"https://ex/x"}"#),
                None,
                &NoopLoader,
                &JsonLdOptions::default(),
            )
            .unwrap();
        let cases = [
            r#"{"x":"https://ex/other"}"#,
            r#"{"@version":1.1,"y":{"@id":"https://ex/y","@context":{}}}"#,
            r#"{"@vocab":"./","z":"local"}"#,
            r#"[null,{"z":"https://ex/z"}]"#,
            r#"{"x":"y","y":"x"}"#,
            r#"{"@language":"de"}"#,
        ]
        .map(parse);
        let mut seed = 6785_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        let before = hits();
        for _ in 0..512 {
            let variant = &parents[next() % parents.len()];
            let local = &cases[next() % cases.len()];
            let base = [None, Some("https://ex/ctx/")][next() % 2];
            let mode = [ProcessingMode::JsonLd10, ProcessingMode::JsonLd11][next() % 2];
            let options = JsonLdOptions {
                processing_mode: mode,
                ..JsonLdOptions::default()
            };
            let propagate = next() % 2 == 0;
            for (active, over) in [
                (&p, true),
                (variant, true),
                (variant, false),
                (variant, true),
            ] {
                let mut env = Env {
                    loader: &NoopLoader,
                    mode,
                    base_url: base.map(Arc::from),
                    remote_contexts: vec![],
                    validate_scoped: true,
                };
                let expected =
                    budget::with_budget(|| process_inner(active, local, over, propagate, &mut env));
                let actual =
                    active.process_scoped(local, base.map(Arc::from), over, propagate, &NoopLoader, &options);
                assert_eq!(actual, expected);
            }
        }
        assert!(hits() > before);
    }
}
