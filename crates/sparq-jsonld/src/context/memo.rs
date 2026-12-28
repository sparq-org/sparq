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
    base_url: Option<String>,
    mode: Mode,
    result: ActiveContext,
}

#[derive(Default)]
struct Kept {
    entries: FxMap<u64, Entry>,
    /// The addresses of the term tables and previous contexts that the entries keep alive.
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
        let own = 512 + entry.local.held() + entry.parent.defaults_size() + entry.result.defaults_size();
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

    /// The address and bytes of each table and previous context that only `entry` keeps alive.
    fn not_counted(&self, entry: &Entry) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        for context in [&entry.parent, &entry.result] {
            context.shared(&|address| self.shared.contains_key(&address), &mut found);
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
        base_url: Option<&str>,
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
                                base_url,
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
                parent.process(json, base_url, loader, options)
            } else {
                parent.process_scoped(
                    json,
                    base_url,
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
        base_url: Option<&str>,
        mode: Mode,
        process: impl FnOnce() -> Result<ActiveContext, JsonLdError>,
    ) -> Result<ActiveContext, JsonLdError> {
        budget::charge(1 + parent.previous_count / 8)?;
        budget::charge_text(parent.defaults_size(), 1)?;
        let mut state = FxBuild::default().build_hasher();
        parent.hash_identity(&mut state);
        state.write_u8(
            u8::from(mode.override_protected)
                | u8::from(mode.propagate) << 1
                | u8::from(mode.item) << 2,
        );
        state.write(base_url.unwrap_or_default().as_bytes());
        local.hash(&mut state);
        let key = state.finish();
        if let Some(entry) = self.0.borrow().entries.get(&key) {
            if entry.mode == mode
                && entry.base_url.as_deref() == base_url
                && entry.parent.is_same(parent)
                && local.is(&entry.local)
            {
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
            base_url: base_url.map(str::to_string),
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
