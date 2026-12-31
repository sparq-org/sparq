//! Applies a context once per conversion. A document can apply the same context at every
//! node: a scoped one, or one that each item embeds or names by URL. Each application over
//! the same active context gives the same result, as the loader and the options stay the same
//! too, so all but the first share it.

use std::cell::RefCell;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

use super::{budget, ActiveContext, ScopedContext};
use crate::error::JsonLdError;
use crate::fx::{FxBuild, FxMap};
use crate::json::Json;
use crate::loader::DocumentLoader;
use crate::options::JsonLdOptions;

/// The bytes that one conversion keeps. Above it, the memo starts again from empty.
#[cfg(not(test))]
const MAX_BYTES: usize = 64 << 20;
#[cfg(test)]
const MAX_BYTES: usize = 4 << 20;

/// A context to apply: one of a term definition, which the term tables share, or one that the
/// document holds.
#[derive(Clone, Copy)]
pub(crate) enum Local<'a> {
    Scoped(&'a Arc<ScopedContext>),
    Embedded(&'a Json),
}

impl Local<'_> {
    fn json(&self) -> &Json {
        match self {
            Local::Scoped(json) => json,
            Local::Embedded(json) => json,
        }
    }

    // A scoped context is not read here: a large one can apply at every small node.
    fn hash(&self, state: &mut impl Hasher) {
        match self {
            Local::Scoped(json) => state.write_usize(Arc::as_ptr(json) as usize),
            Local::Embedded(json) => hash_json(json, state),
        }
    }

    fn is(&self, kept: &Arc<ScopedContext>) -> bool {
        match self {
            Local::Scoped(json) => Arc::ptr_eq(json, kept),
            Local::Embedded(json) => *json == &***kept,
        }
    }
}

fn hash_json(json: &Json, state: &mut impl Hasher) {
    match json {
        Json::Str(s) => {
            state.write_u8(0);
            state.write(s.as_bytes());
        }
        Json::Raw(s) => {
            state.write_u8(1);
            state.write(s.as_bytes());
        }
        Json::Arr(items) => {
            state.write_u8(2);
            state.write_usize(items.len());
            items.iter().for_each(|item| hash_json(item, state));
        }
        Json::Obj(members) => {
            state.write_u8(3);
            state.write_usize(members.len());
            for (key, value) in members {
                state.write(key.as_bytes());
                hash_json(value, state);
            }
        }
    }
}

/// How a context is applied, besides what it says.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Mode {
    pub(crate) override_protected: bool,
    pub(crate) propagate: bool,
    /// An item of an array of contexts, whose own `@propagate` does not count.
    item: bool,
}

impl Mode {
    pub(crate) fn new(override_protected: bool, propagate: bool) -> Self {
        Self { override_protected, propagate, item: false }
    }
}

struct Entry {
    /// Keeps the allocations that identify it alive.
    parent: ActiveContext,
    local: Arc<ScopedContext>,
    base_url: Option<Arc<str>>,
    mode: Mode,
    result: ActiveContext,
}

impl Entry {
    fn is_for(&self, parent: &ActiveContext, local: Local<'_>, base_url: Option<&Arc<str>>, mode: Mode) -> bool {
        self.mode == mode
            && super::address(self.base_url.as_ref()) == super::address(base_url)
            && self.parent.is_same(parent)
            && local.is(&self.local)
    }
}

#[derive(Default)]
struct Kept {
    entries: FxMap<u64, Entry>,
    /// The addresses of the term tables, defaults and previous contexts that the entries keep alive.
    /// Each counts once, however many entries share it.
    shared: FxMap<usize, ()>,
    bytes: usize,
}

impl Kept {
    /// Keeps `entry`, unless it alone takes too much. An entry with the same hash stays: were it
    /// dropped, the address of what only it kept alive could become that of something else.
    fn insert(&mut self, key: u64, entry: Entry) {
        if self.entries.contains_key(&key) {
            return;
        }
        let own = 512 + entry.local.held();
        let mut shared = self.not_counted(&entry);
        let bytes = |shared: &[(usize, usize)]| own + shared.iter().map(|(_, bytes)| bytes).sum::<usize>();
        if self.bytes + bytes(&shared) > MAX_BYTES {
            let empty = Self::default();
            shared = empty.not_counted(&entry);
            if bytes(&shared) > MAX_BYTES {
                return;
            }
            *self = empty;
        }
        self.bytes += bytes(&shared);
        self.shared.extend(shared.into_iter().map(|(address, _)| (address, ())));
        self.entries.insert(key, entry);
    }

    /// The address and bytes of each table, default, previous context and base URL that only
    /// `entry` keeps alive.
    fn not_counted(&self, entry: &Entry) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        for context in [&entry.parent, &entry.result] {
            context.shared(&|address| self.shared.contains_key(&address), &mut found);
        }
        if let Some(url) = &entry.base_url {
            let address = super::address(Some(url));
            if !self.shared.contains_key(&address) {
                found.push((address, 64 + url.len()));
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }
}

/// The contexts that one conversion has applied.
#[derive(Default)]
pub(crate) struct Memo(RefCell<Kept>);

impl Memo {
    /// Applies `local` to `parent`, as [`ActiveContext::process`] or its scoped variant does.
    pub(crate) fn apply(
        &self,
        parent: &ActiveContext,
        local: Local<'_>,
        base_url: Option<&Arc<str>>,
        mode: Mode,
        loader: &dyn DocumentLoader,
        options: &JsonLdOptions,
    ) -> Result<ActiveContext, JsonLdError> {
        self.get_or(parent, local, base_url, mode, || {
            // Items often name one URL and each add something of their own to it.
            if let Json::Arr(contexts) = local.json() {
                if contexts.len() > 1 && !crate::compact::self_contained(local.json()) {
                    let mode = Mode { item: true, ..mode };
                    let mut result = parent.clone();
                    for context in contexts {
                        result = self.get_or(&result, Local::Embedded(context), base_url, mode, || {
                            let context = Json::Arr(vec![context.clone()]);
                            result.process_scoped(
                                &context,
                                base_url.cloned(),
                                mode.override_protected,
                                mode.propagate,
                                loader,
                                options,
                            )
                        })?;
                    }
                    return Ok(result);
                }
            }
            let json = local.json();
            if matches!(local, Local::Embedded(_)) {
                parent.process_shared(json, base_url.cloned(), loader, options)
            } else {
                parent.process_scoped(
                    json,
                    base_url.cloned(),
                    mode.override_protected,
                    mode.propagate,
                    loader,
                    options,
                )
            }
        })
    }

    fn get_or(
        &self,
        parent: &ActiveContext,
        local: Local<'_>,
        base_url: Option<&Arc<str>>,
        mode: Mode,
        process: impl FnOnce() -> Result<ActiveContext, JsonLdError>,
    ) -> Result<ActiveContext, JsonLdError> {
        budget::charge(1 + parent.previous_count / 8)?;
        let mut state = FxBuild::default().build_hasher();
        parent.hash_identity(&mut state);
        state.write_u8(
            u8::from(mode.override_protected)
                | u8::from(mode.propagate) << 1
                | u8::from(mode.item) << 2,
        );
        state.write_usize(super::address(base_url));
        local.hash(&mut state);
        let key = state.finish();
        if let Some(entry) = self.0.borrow().entries.get(&key) {
            if entry.is_for(parent, local, base_url, mode) {
                return Ok(entry.result.clone());
            }
        }
        let result = process()?;
        let entry = Entry {
            parent: parent.clone(),
            local: match local {
                Local::Scoped(json) => json.clone(),
                Local::Embedded(json) => Arc::new(ScopedContext::new(json.clone())),
            },
            base_url: base_url.cloned(),
            mode,
            result: result.clone(),
        };
        self.0.borrow_mut().insert(key, entry);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoopLoader;

    fn local(json: &str) -> Arc<ScopedContext> {
        Arc::new(ScopedContext::new(Json::parse(json).unwrap()))
    }

    fn apply(memo: &Memo, parent: &ActiveContext, local: &Arc<ScopedContext>) -> ActiveContext {
        let (options, mode) = (JsonLdOptions::default(), Mode::new(true, true));
        budget::with_budget(|| memo.apply(parent, Local::Scoped(local), None, mode, &NoopLoader, &options))
            .unwrap()
    }

    fn with_nulls(n: usize) -> String {
        format!(r#"{{"x":{{"@id":"u:x","@context":[{}]}}}}"#, vec!["null"; n].join(","))
    }

    /// Two entries can have the same hash.
    #[test]
    fn an_entry_answers_only_what_it_was_made_for() {
        let (parent, kept, url) = (ActiveContext::new(None), local(r#"{"a":"u:a"}"#), Arc::<str>::from("u:url"));
        let mode = Mode::new(true, true);
        let entry = Entry {
            parent: parent.clone(),
            local: kept.clone(),
            base_url: Some(url.clone()),
            mode,
            result: parent.clone(),
        };
        let (same, another) = (local(r#"{"a":"u:a"}"#), local(r#"{"a":"u:b"}"#));
        assert!(entry.is_for(&parent, Local::Scoped(&kept), Some(&url), mode));
        assert!(entry.is_for(&parent, Local::Embedded(&same), Some(&url), mode));
        assert!(!entry.is_for(&ActiveContext::new(None), Local::Scoped(&kept), Some(&url), mode));
        assert!(!entry.is_for(&parent, Local::Scoped(&same), Some(&url), mode));
        assert!(!entry.is_for(&parent, Local::Embedded(&another), Some(&url), mode));
        assert!(!entry.is_for(&parent, Local::Scoped(&kept), None, mode));
        assert!(!entry.is_for(&parent, Local::Scoped(&kept), Some(&url), Mode::new(true, false)));
    }

    #[test]
    fn hashes_tell_contexts_and_ways_to_apply_them_apart() {
        let hash = |json: &str| {
            let mut state = FxBuild::default().build_hasher();
            hash_json(&Json::parse(json).unwrap(), &mut state);
            state.finish()
        };
        let texts = [r#""1""#, "1", "2", "[1]", "[1,1]", "[[1]]", "{}", r#"{"a":1}"#, r#"{"b":1}"#, r#"{"a":2}"#, "[]", "null"];
        let mut hashes = texts.map(hash).to_vec();
        hashes.sort_unstable();
        hashes.dedup();
        assert_eq!(hashes.len(), texts.len());

        let (memo, parent, context) = (Memo::default(), ActiveContext::new(None), Json::obj());
        let modes = [false, true].map(|overriding| [false, true].map(|propagate| Mode::new(overriding, propagate)));
        for mode in modes.into_iter().flatten().flat_map(|mode| [mode, Mode { item: true, ..mode }]) {
            let result = || Ok(parent.clone());
            budget::with_budget(|| memo.get_or(&parent, Local::Embedded(&context), None, mode, result)).unwrap();
        }
        assert_eq!(memo.0.borrow().entries.len(), 8);
    }

    #[test]
    fn a_context_kept_costs_little_and_more_after_many_nulls() {
        let (memo, context) = (Memo::default(), Json::parse(r#"{"a":"u:a"}"#).unwrap());
        let mut parent = ActiveContext::new(None);
        let (mode, options) = (Mode::new(false, true), JsonLdOptions::default());
        let mut cost = |previous_count| {
            parent.previous_count = previous_count;
            let apply = || memo.apply(&parent, Local::Embedded(&context), None, mode, &NoopLoader, &options);
            budget::with_budget(|| {
                apply().unwrap();
                let before = budget::remaining();
                apply().unwrap();
                before - budget::remaining()
            })
        };
        assert_eq!([cost(0), cost(7), cost(80)], [1, 1, 11]);
    }

    /// Only the items of an array that needs the loader are kept one by one.
    #[test]
    fn the_items_of_an_array_are_kept_if_one_is_loaded() {
        struct Loader;
        impl DocumentLoader for Loader {
            fn load_document(&self, url: &str) -> Result<crate::RemoteDocument, JsonLdError> {
                Ok(crate::RemoteDocument::new(r#"{"@context":{"a":"u:a"}}"#, url))
            }
        }
        let (parent, mode, options) = (ActiveContext::new(None), Mode::new(false, true), JsonLdOptions::default());
        let kept = |contexts: &[&str]| {
            let memo = Memo::default();
            for context in contexts {
                let context = Json::parse(context).unwrap();
                let apply = || memo.apply(&parent, Local::Embedded(&context), None, mode, &Loader, &options);
                assert!(budget::with_budget(apply).unwrap().has_term("a"));
            }
            let entries = memo.0.borrow().entries.len();
            entries
        };
        assert_eq!(kept(&[r#"["u:x"]"#]), 1);
        assert_eq!(kept(&[r#"[{"a":"u:a"},{"b":"u:b"}]"#]), 1);
        // The URL is kept once for both arrays.
        assert_eq!(kept(&[r#"["u:x",{"b":"u:b"}]"#, r#"["u:x",{"c":"u:c"}]"#]), 5);
    }

    #[test]
    fn a_table_counts_once_with_its_scoped_contexts() {
        let memo = Memo::default();
        let bytes = || memo.0.borrow().bytes;
        let table = apply(&memo, &ActiveContext::new(None), &local(&with_nulls(1_000)));
        let first = bytes();
        assert!(first > 30_000, "{first}");
        for i in 0..20 {
            apply(&memo, &table, &local(&format!(r#"{{"@language":"l{i}"}}"#)));
        }
        assert_eq!(memo.0.borrow().entries.len(), 21);
        assert!(bytes() - first < 21 * 1_000, "{}", bytes());
    }

    #[test]
    fn contexts_that_differ_in_one_default_are_both_kept() {
        let memo = Memo::default();
        let (table, scoped) = (local(r#"{"y":"u:y"}"#), local(r#"{"z":"u:z"}"#));
        let parent = apply(&memo, &ActiveContext::new(None), &table);
        let defaults = ["\"@direction\":\"ltr\"", "\"@direction\":\"rtl\"", "\"@language\":\"en\"", "\"@base\":\"u:b\""];
        let parents = defaults.map(|default| apply(&memo, &parent, &local(&format!("{{{default}}}"))));
        let results = || parents.each_ref().map(|parent| apply(&memo, parent, &scoped));
        let (first, second) = (results(), results());
        for (a, b) in first.iter().zip(&second) {
            assert!(Arc::ptr_eq(&a.term_definitions, &b.term_definitions));
        }
    }

    #[test]
    fn what_a_context_sets_is_shared_and_not_copied() {
        let memo = Memo::default();
        let long = "x".repeat(10_000);
        let table = apply(&memo, &ActiveContext::new(None), &local(r#"{"y":"u:y"}"#));
        let defaults = local(&format!(r#"{{"@base":"u:{long}","@vocab":"v:{long}","@language":"{long}"}}"#));
        let (a, b) = (apply(&memo, &table, &defaults), apply(&memo, &table, &defaults));
        assert!(a.is_same(&b));
        assert_eq!(a.base_iri().map(str::len), Some(10_002));
        // Another context that changes the table copies no definition of it.
        let changed = apply(&memo, &a, &local(r#"{"z":"u:z"}"#));
        assert!(std::ptr::eq(table.term_definition("y").unwrap(), changed.term_definition("y").unwrap()));
        assert!(!table.has_term("z") && changed.has_term("z"));

        let url: Arc<str> = "u:url".into();
        let scopes = Json::parse(r#"{"a":{"@id":"u:a","@context":{}},"b":{"@id":"u:b","@context":{}}}"#).unwrap();
        let (mode, options) = (Mode::new(false, true), JsonLdOptions::default());
        let result = budget::with_budget(|| {
            memo.apply(&table, Local::Embedded(&scopes), Some(&url), mode, &NoopLoader, &options)
        });
        let result = result.unwrap();
        for term in ["a", "b"] {
            assert!(Arc::ptr_eq(&url, result.term_definition(term).unwrap().base_url.as_ref().unwrap()));
        }
        let other: Arc<str> = "u:other".into();
        let result = budget::with_budget(|| {
            memo.apply(&table, Local::Embedded(&scopes), Some(&other), mode, &NoopLoader, &options)
        });
        assert_eq!(result.unwrap().term_definition("a").unwrap().base_url.as_deref(), Some("u:other"));
    }

    #[test]
    fn the_defaults_and_base_url_of_an_entry_count() {
        let memo = Memo::default();
        let bytes = || memo.0.borrow().bytes;
        let long = "x".repeat(100_000);
        let default = local(&format!(r#"{{"@language":"{long}"}}"#));
        let parent = apply(&memo, &ActiveContext::new(None), &default);
        assert!(bytes() > 200_000, "{}", bytes());
        // The next entry has the same default.
        let before = bytes();
        apply(&memo, &parent, &local(r#"{"y":"u:y"}"#));
        assert!(bytes() - before < 5_000, "{}", bytes());
        let (url, mode) = (Arc::from(long), Mode::new(false, true));
        let context = Json::parse(r#"{"z":"u:z"}"#).unwrap();
        let (context, options) = (Local::Embedded(&context), JsonLdOptions::default());
        budget::with_budget(|| memo.apply(&parent, context, Some(&url), mode, &NoopLoader, &options)).unwrap();
        assert!(bytes() - before > 100_000, "{}", bytes());
    }

    #[test]
    fn contexts_that_differ_in_what_they_revert_to_are_both_kept() {
        let memo = Memo::default();
        let (plain, scoped) = (ActiveContext::new(None), local(r#"{"z":"u:z"}"#));
        let reverting = |to: &str| {
            let mut context = plain.clone();
            context.set_previous(apply(&memo, &plain, &local(to))).unwrap();
            context
        };
        let parents = [plain.clone(), reverting(r#"{"a":"u:a"}"#), reverting(r#"{"b":"u:b"}"#)];
        let terms = parents.map(|parent| {
            let result = apply(&memo, &parent, &scoped);
            result.previous_context.map(|previous| (previous.has_term("a"), previous.has_term("b")))
        });
        assert_eq!(terms, [None, Some((true, false)), Some((false, true))]);
    }

    #[test]
    fn a_table_counts_the_base_url_of_its_terms_once() {
        let url: Arc<str> = "x".repeat(100_000).into();
        let scopes = Json::parse(r#"{"a":{"@id":"u:a","@context":{}},"b":{"@id":"u:b","@context":{}}}"#).unwrap();
        let context = ActiveContext::new(None)
            .process(&scopes, Some(&url), &NoopLoader, &JsonLdOptions::default())
            .unwrap();
        let held = context.term_definitions.held();
        assert!((100_000..150_000).contains(&held), "{held}");
    }

    #[test]
    fn nothing_that_holds_too_large_a_table_is_kept() {
        let memo = Memo::default();
        let large = apply(&memo, &ActiveContext::new(None), &local(&with_nulls(100_000)));
        assert!(large.term_definitions.held() > MAX_BYTES);
        // It shares the table, as both its parent and its result do.
        let result = apply(&memo, &large, &local(r#"{"@language":"en"}"#));
        assert!(Arc::ptr_eq(&large.term_definitions, &result.term_definitions));
        // Only a previous context has the table.
        let mut reverts = ActiveContext::new(None);
        reverts.set_previous(large).unwrap();
        apply(&memo, &reverts, &local(r#"{"y":"u:y"}"#));
        assert!(memo.0.borrow().entries.is_empty());
        apply(&memo, &ActiveContext::new(None), &local(r#"{"y":"u:y"}"#));
        assert_eq!(memo.0.borrow().entries.len(), 1);
    }
}
