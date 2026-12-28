//! Estimates what `oxjsonld` 0.2 holds and does to expand a document, without expanding it.
//!
//! The estimate follows the document once. Whatever can be repeated below a place (a subject, a
//! predicate, a graph name, a map key, a datatype) is passed down to everything inside, so that it
//! does not matter which keywords lie between. A term counts as the largest of its definitions in
//! any context of the document. The constants are measured, in bytes and in steps of about 100 ns.

use std::collections::HashMap;
use std::slice;

use super::{
    is_keyword, key_prefix, longest_paths, named_terms, Members, Value, COMPOSED_KEYWORD,
    CONTEXTS_TOO_LARGE, GRAPH_LIST, TOO_COSTLY,
};
use crate::json::MAX_UNTRUSTED_NESTING;
use crate::rdf_text::{expansion_limit, EXPANDS_TOO_FAR};

/// The memory that a document may take: this, or so much per byte if that is more.
const MEMORY: usize = 448 << 20;
const MEMORY_PER_BYTE: usize = 192;
/// The steps that nested objects and contexts may take: this, and so many per byte.
const STEPS: usize = 32 << 20;
const STEPS_PER_BYTE: usize = 8;

/// Memory for a string, number or literal, with its quad.
const SCALAR: usize = 400;
const ARRAY: usize = 128;
const OBJECT: usize = 650;
const KEY: usize = 300;
/// What each further quad adds: the second of a list item, those for the key of a map, and that of
/// the graph around an object in a graph container.
const QUAD: usize = 300;
/// Memory for a parser event in the buffer of each object around it.
const EVENT: usize = 126;
/// Memory for a term definition, for a JSON value in a context that a definition carries, and for an
/// error, without their text.
const DEFINITION: usize = 700;
const NODE: usize = 150;
const ERROR: usize = 230;
/// What quoting an error in another adds to its text.
const QUOTED: usize = 32;

/// The events around the values of a property.
const PROPERTY: usize = 2;

/// Steps to buffer an event once.
const BUFFER_EVENT: usize = 2;
/// Steps to copy a definition or a JSON value in one, and to define a term, per JSON value.
const COPY_DEFINITION: usize = 3;
const COPY_NODE: usize = 2;
const DEFINE_NODE: usize = 12;
/// Text copied in one step.
const COPY_TEXT: usize = 256;
/// Text quoted in one step.
const QUOTED_TEXT: usize = 128;

/// How many remote contexts `oxjsonld` loads inside one another.
const REMOTE_NESTING: usize = 8;

fn memory_limit(length: usize) -> usize {
    MEMORY.max(times(length, MEMORY_PER_BYTE))
}

fn step_limit(length: usize) -> usize {
    sum([STEPS, times(length, STEPS_PER_BYTE)])
}

fn sum<const N: usize>(parts: [usize; N]) -> usize {
    parts.into_iter().fold(0, usize::saturating_add)
}

fn times(a: usize, b: usize) -> usize {
    a.saturating_mul(b)
}

/// Whether a document without contexts keeps within the limits however it is laid out, so that there
/// is no need to parse it.
pub(super) fn fits(bytes: &[u8], base_length: usize, nesting: usize) -> bool {
    let (mut values, mut longest, mut start) = (1usize, 0, None);
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match (byte, start) {
            (b'"', None) => start = Some(at),
            (b'"', Some(from)) => {
                longest = longest.max(at - from);
                start = None;
            }
            (b'\\', Some(_)) => at += 1,
            (b',' | b':' | b'[', None) => values += 1,
            _ => {}
        }
        at += 1;
    }
    // Each value repeats at most a graph name, a subject and a predicate, twice in a list, and holds
    // an object. It is at most four events: those of a property, and of an object in it.
    let text = times(sum([longest, base_length]), times(values, 5));
    let events = times(values, 4 * (nesting + 1));
    let fixed = times(values, OBJECT + KEY + SCALAR + QUAD);
    // Events within the memory limit are also within that for steps.
    text <= expansion_limit(bytes.len())
        && sum([times(events, EVENT), fixed, times(text, 2)]) <= memory_limit(bytes.len())
}

/// Checks `document`, given every context in it and in the `remote` context documents.
pub(super) fn check<'a>(
    document: &'a Value,
    contexts: &[&'a Members],
    remote: &'a [(&'a str, Value)],
    length: usize,
    base_length: usize,
) -> Result<(), &'static str> {
    let mut expansion = Expansion::new(contexts, remote, length)?;
    expansion.buffer(document);
    if expansion.steps > step_limit(length) {
        return Err(TOO_COSTLY);
    }
    expansion.walk(document, base_length)
}

/// Which keywords a name can stand for, as bits.
mod names {
    pub(super) const ID: u8 = 1;
    pub(super) const TYPE: u8 = 2;
    pub(super) const GRAPH: u8 = 4;
    pub(super) const LIST: u8 = 8;
    pub(super) const SET: u8 = 16;
    /// `@value` and what stands beside it.
    pub(super) const VALUE: u8 = 32;
    pub(super) const VOCAB: u8 = 64;
    pub(super) const ALL: [(&str, u8); 9] = [
        ("@id", ID),
        ("@type", TYPE),
        ("@graph", GRAPH),
        ("@list", LIST),
        ("@set", SET),
        ("@value", VALUE),
        ("@language", VALUE),
        ("@direction", VALUE),
        ("@vocab", VOCAB),
    ];
}

/// What applying a `@context` value does, contexts inside its term definitions included: a processor
/// applies those too, once to check them and again where the term is used.
#[derive(Clone, Copy, Default)]
struct Scope {
    /// How many times the context in force is copied. 0 if there is no context.
    copies: usize,
    definitions: usize,
    /// The JSON values in the context, and those of them in contexts that definitions carry.
    nodes: usize,
    carried: usize,
    /// The text of the definitions, without what `@vocab` or `@base` adds to each.
    text: usize,
    /// The longest `@vocab` or `@base` that stands alone, and all those that extend the one before.
    absolute: usize,
    relative: usize,
    /// The longest default `@language`, which every plain string repeats.
    language: usize,
    /// The most errors in the definitions, contexts inside them included, their text, and the text
    /// copied to quote each in one for every context around it.
    errors: usize,
    error_text: usize,
    quoted: usize,
    /// How many times the context is `null`.
    nulls: usize,
    protected: bool,
    /// Whether the context it replaces is kept beside it.
    keeps_previous: bool,
}

impl Scope {
    /// This scope, then `other`.
    fn then(self, other: Self) -> Self {
        Self {
            copies: sum([self.copies, other.copies]),
            definitions: sum([self.definitions, other.definitions]),
            nodes: sum([self.nodes, other.nodes]),
            carried: sum([self.carried, other.carried]),
            text: sum([self.text, other.text]),
            absolute: self.absolute.max(other.absolute),
            relative: sum([self.relative, other.relative]),
            language: self.language.max(other.language),
            errors: sum([self.errors, other.errors]),
            error_text: sum([self.error_text, other.error_text]),
            quoted: sum([self.quoted, other.quoted]),
            nulls: sum([self.nulls, other.nulls]),
            protected: self.protected || other.protected,
            keeps_previous: self.keeps_previous || other.keeps_previous,
        }
    }

    /// The most of either.
    fn or(self, other: Self) -> Self {
        Self {
            copies: self.copies.max(other.copies),
            definitions: self.definitions.max(other.definitions),
            nodes: self.nodes.max(other.nodes),
            carried: self.carried.max(other.carried),
            text: self.text.max(other.text),
            absolute: self.absolute.max(other.absolute),
            relative: self.relative.max(other.relative),
            language: self.language.max(other.language),
            errors: self.errors.max(other.errors),
            error_text: self.error_text.max(other.error_text),
            quoted: self.quoted.max(other.quoted),
            nulls: self.nulls.max(other.nulls),
            protected: self.protected || other.protected,
            keeps_previous: self.keeps_previous || other.keeps_previous,
        }
    }
}

/// The most that any definition of a term makes of it.
#[derive(Clone, Copy, Default)]
struct Term {
    /// How long its IRI can get, `@vocab` aside.
    iri: usize,
    /// The keywords that it can stand for.
    names: u8,
    /// The text of its definition.
    text: usize,
    /// What its own context puts in force.
    scope: Scope,
    /// What it is a container of.
    kind: Kind,
}

/// How a term's definition changes the values of the term.
#[derive(Clone, Copy, Default)]
struct Kind {
    list: bool,
    set: bool,
    /// Whether the keys of its value are not properties.
    map: bool,
    /// Whether it has a type or language that goes with each value.
    typed: bool,
    /// Whether a string becomes a node, and whether its name is then expanded a second time.
    node: bool,
    twice: bool,
    /// How many levels below the term the objects are that stand for a graph, 0 for none.
    graph: u8,
    /// What the key of a map adds to each value, for the map and for a value in it.
    under_key: Extra,
    extra: Extra,
}

/// What `oxjsonld` adds to a node for the key of the map that it is in.
#[derive(Clone, Copy, Default)]
struct Extra {
    events: usize,
    quads: usize,
}

impl Extra {
    fn or(self, other: Self) -> Self {
        Self { events: self.events.max(other.events), quads: self.quads.max(other.quads) }
    }
}

impl Kind {
    fn or(self, other: Self) -> Self {
        Self {
            list: self.list || other.list,
            set: self.set || other.set,
            map: self.map || other.map,
            typed: self.typed || other.typed,
            node: self.node || other.node,
            twice: self.twice || other.twice,
            graph: self.graph.max(other.graph),
            under_key: self.under_key.or(other.under_key),
            extra: self.extra.or(other.extra),
        }
    }

    /// What a map whose `@index` names a term of this kind writes for each value: the property, its
    /// value and, if that is a list, the list.
    fn as_index(self) -> Extra {
        Extra {
            events: 3 + 2 * usize::from(self.node) + 2 * usize::from(self.list || self.set),
            quads: 1 + 2 * usize::from(self.list),
        }
    }

    /// The parser events that `value` becomes, without what is inside it. `alone` is whether it is
    /// not in an array.
    fn events(self, value: &Value, alone: bool) -> usize {
        let container = 2 * usize::from(alone && (self.list || self.set));
        match value {
            Value::Str(_) if self.node => 3 + self.extra.events + container,
            Value::Str(_) | Value::Scalar => 1 + container,
            Value::Arr(_) => 2,
            Value::Obj(_) => 2 + 4 * usize::from(self.graph > 0) + self.extra.events + container,
        }
    }
}

/// What is in force for a value in the document.
#[derive(Clone, Copy, Default)]
struct Place {
    /// The size of the active context.
    definitions: usize,
    carried: usize,
    text: usize,
    protected: bool,
    /// The memory for every context held for this place and those around it.
    held: usize,
    /// The most that `@vocab` or `@base` adds to a name.
    vocabulary: usize,
    /// The most that a default `@language` adds to a string.
    language: usize,
    /// The longest subject, graph name, and predicate with its datatype that a statement here can
    /// repeat.
    subject: usize,
    graph: usize,
    predicate: usize,
    /// The context of the property that the value belongs to, and the container.
    scope: Scope,
    kind: Kind,
    /// Whether a type, a language or the key of a map goes with each value here.
    typed: bool,
}

/// An open container.
enum Open<'a> {
    Items(slice::Iter<'a, Value>, Place),
    Members(slice::Iter<'a, (String, Value)>, Place),
}

struct Expansion<'a> {
    length: usize,
    terms: HashMap<&'a str, Term>,
    /// The most that a context can hold, with one definition for each term: the JSON values in
    /// contexts that definitions carry, and the text as in [`Scope`].
    carried: usize,
    held_text: usize,
    /// The most that expanding a name a second time adds to it.
    again: usize,
    scopes: HashMap<*const Members, Scope>,
    remote: HashMap<&'a str, Scope>,
    /// Text of terms, memory besides that text, and memory for errors.
    text: usize,
    fixed: usize,
    errors: usize,
    steps: usize,
}

impl<'a> Expansion<'a> {
    fn new(
        contexts: &[&'a Members],
        remote: &'a [(&'a str, Value)],
        length: usize,
    ) -> Result<Self, &'static str> {
        // One node for each name, whichever contexts define it: a definition can use a term from
        // any context applied before its own.
        let mut index: HashMap<&'a str, usize> = HashMap::new();
        for (key, _) in contexts.iter().copied().flatten() {
            let next = index.len();
            index.entry(key).or_insert(next);
        }
        let mut weights = vec![0; index.len()];
        let mut edges: Vec<Vec<usize>> = vec![Vec::new(); index.len()];
        let mut aliases: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
        let mut kinds = vec![Kind::default(); index.len()];
        let (mut composed, mut types, mut indexes) = (false, Vec::new(), Vec::new());
        for (key, definition) in contexts.iter().copied().flatten() {
            let node = index[key.as_str()];
            weights[node] = weights[node].max(key.len());
            edges[node].extend(key_prefix(key).and_then(|prefix| index.get(prefix)));
            if let Some(prefix) = key.strip_suffix(':') {
                aliases.entry(prefix.strip_prefix(':').unwrap_or(prefix)).or_default().push(key);
            }
            composed |= composes(key);
            let mut mention = |value: &'a str| {
                weights[node] = weights[node].max(value.len());
                edges[node].extend(named_terms(value).filter_map(|term| index.get(term)));
            };
            match definition {
                Value::Str(iri) => {
                    composed |=
                        composes(iri) || (iri.is_empty() && key != "@vocab" && key != "@base");
                    mention(iri);
                    aliases.entry(iri).or_default().push(key);
                }
                Value::Obj(members) => {
                    let kind = kind_of(members);
                    kinds[node] = kinds[node].or(kind);
                    for (member, value) in members {
                        let Value::Str(value) = value else { continue };
                        mention(value);
                        match member.as_str() {
                            "@id" | "@reverse" => {
                                composed |= composes(value) || value.is_empty();
                                aliases.entry(value).or_default().push(key);
                            }
                            "@type" => types.push((key.as_str(), value.as_str())),
                            "@index" => {
                                indexes.push((key.as_str(), value.as_str(), kind.graph > 0))
                            }
                            _ => {}
                        }
                    }
                }
                Value::Arr(_) | Value::Scalar => {}
            }
        }
        // The names below do not show such a keyword.
        if composed {
            return Err(COMPOSED_KEYWORD);
        }
        for (node, targets) in edges.iter_mut().enumerate() {
            targets.sort_unstable();
            targets.dedup();
            targets.retain(|&target| target != node);
        }
        // Terms that name each other across contexts grow each time one is applied.
        let laps = contexts.len().min(MAX_UNTRUSTED_NESTING) * MAX_UNTRUSTED_NESTING;
        let paths = longest_paths(&edges, &weights, laps);
        let mut terms: HashMap<&'a str, Term> = index
            .iter()
            .map(|(&term, &node)| {
                (term, Term { iri: paths[node], kind: kinds[node], ..Term::default() })
            })
            .collect();
        for (keyword, bit) in names::ALL {
            let mut pending = vec![keyword];
            while let Some(name) = pending.pop() {
                for &alias in aliases.get(name).into_iter().flatten() {
                    let term = terms.entry(alias).or_default();
                    if term.names & bit == 0 {
                        term.names |= bit;
                        pending.push(alias);
                    }
                }
            }
        }
        let mut expansion = Self {
            length,
            terms,
            carried: 0,
            held_text: 0,
            again: 0,
            scopes: HashMap::new(),
            remote: HashMap::new(),
            text: 0,
            fixed: 0,
            errors: 0,
            steps: 0,
        };
        // `oxjsonld` adds the key of a graph map as a member, and miscounts if that is a value.
        let value = |name| expansion.names(name) & names::VALUE != 0;
        if indexes.iter().any(|&(_, name, graph)| graph && value(name)) {
            return Err(GRAPH_LIST);
        }
        // A name put together from a relative `@vocab` and the rest can start with a prefix.
        let relative = |(key, definition): &(String, Value)| {
            let iri = match definition {
                _ if matches!(key.as_str(), "@base" | "@language") => return false,
                Value::Obj(members) => members.iter().rev().find(|(member, _)| member == "@id"),
                _ => None,
            };
            let iri = iri.map_or(definition, |(_, iri)| iri);
            matches!(iri, Value::Str(iri) if !iri.is_empty() && !is_keyword(iri) && !is_iri(iri))
        };
        if contexts.iter().copied().flatten().any(relative) {
            expansion.again = expansion.terms.values().map(|term| term.iri).max().unwrap_or(0);
        }
        let rounds = if remote.is_empty() { 1 } else { REMOTE_NESTING + 1 };
        for _ in 0..rounds {
            // The contexts inside a context come after it, so take them first.
            for &context in contexts.iter().rev() {
                expansion.add_context(context);
            }
            let loaded =
                remote.iter().map(|(url, document)| (*url, expansion.loaded(document))).collect();
            expansion.remote = loaded;
        }
        for term in expansion.terms.values() {
            expansion.carried = sum([expansion.carried, term.scope.nodes]);
            expansion.held_text = sum([expansion.held_text, term.text]);
        }
        for (key, name) in types {
            let names = expansion.names(name);
            if let Some(term) = expansion.terms.get_mut(key) {
                term.kind.node |= names & (names::ID | names::VOCAB) != 0;
                term.kind.twice |= names & names::VOCAB != 0;
            }
        }
        // A map writes its keys out as values of the property that `@index` names.
        for (key, name, _) in indexes {
            let index = expansion.terms.get(name).copied().unwrap_or_default();
            if let Some(term) = expansion.terms.get_mut(key) {
                term.scope = term.scope.then(index.scope);
                term.kind.twice |= index.kind.twice;
                term.kind.under_key = term.kind.under_key.or(index.kind.as_index());
            }
        }
        Ok(expansion)
    }

    /// The keywords that `name` can stand for.
    fn names(&self, name: &str) -> u8 {
        match names::ALL.iter().find(|(keyword, _)| *keyword == name) {
            Some(&(_, bit)) => bit,
            None => self.terms.get(name).map_or(0, |term| term.names),
        }
    }

    fn add_context(&mut self, context: &'a Members) {
        let mut scope = Scope::default();
        for (key, definition) in context {
            match (key.as_str(), definition) {
                ("@vocab" | "@base", Value::Str(iri)) => {
                    if self.is_absolute(iri) {
                        scope.absolute = scope.absolute.max(iri.len());
                    } else {
                        scope.relative = sum([scope.relative, self.expanded(iri, 0)]);
                    }
                }
                ("@language", Value::Str(language)) => {
                    scope.language = scope.language.max(language.len())
                }
                // Its value was dropped, so take it for the one that costs more.
                ("@protected", _) => scope.protected = true,
                ("@propagate", _) => scope.keeps_previous = true,
                _ => {}
            }
            scope.definitions += 1;
            let iri = self.terms[key.as_str()].iri;
            let (nodes, text) = size(definition);
            scope.nodes = sum([scope.nodes, nodes]);
            let mut whole = sum([key.len(), text, iri, iri]);
            scope.text = sum([scope.text, whole]);
            scope.errors += faults(definition);
            scope.error_text = sum([scope.error_text, whole]);
            let members = match definition {
                Value::Obj(members) => members.as_slice(),
                _ => &[],
            };
            scope.protected |= members.iter().any(|(member, _)| member == "@protected");
            for (_, own) in members.iter().filter(|(member, _)| member == "@context") {
                let own = self.scope(own);
                whole = sum([whole, own.text]);
                let error_text = sum([own.error_text, times(own.errors, QUOTED)]);
                scope = scope.then(Scope {
                    definitions: 0,
                    carried: own.nodes,
                    nulls: 0,
                    keeps_previous: false,
                    error_text,
                    quoted: sum([own.quoted, error_text]),
                    ..own
                });
                if let Some(term) = self.terms.get_mut(key.as_str()) {
                    term.scope = term.scope.or(own);
                }
            }
            if let Some(term) = self.terms.get_mut(key.as_str()) {
                term.text = term.text.max(whole);
            }
        }
        self.scopes.insert(context, scope);
    }

    /// What a whole `@context` value puts in force.
    fn scope(&self, value: &Value) -> Scope {
        let items = match value {
            Value::Arr(items) => items.as_slice(),
            value => slice::from_ref(value),
        };
        let start = Scope { copies: 1, nodes: 1, ..Scope::default() };
        items.iter().fold(start, |scope, item| {
            scope.then(match item {
                Value::Obj(members) => self.scopes[&(members.as_slice() as *const _)],
                // A URL can be written in another way, so one that is not there counts as any.
                Value::Str(url) => {
                    let loaded = self.remote.get(url.as_str()).copied().unwrap_or_else(|| {
                        self.remote.values().fold(Scope::default(), |any, &scope| any.or(scope))
                    });
                    // It can fail to load, with an error that quotes it.
                    let failed = Scope { nodes: 1, errors: 1, error_text: url.len(), ..Scope::default() };
                    loaded.then(failed)
                }
                Value::Scalar => Scope { nulls: 1, nodes: 1, errors: 1, ..Scope::default() },
                Value::Arr(_) => Scope { nodes: 1, errors: 1, ..Scope::default() },
            })
        })
    }

    /// What a remote context document puts in force.
    fn loaded(&self, document: &Value) -> Scope {
        let Value::Obj(members) = document else {
            return Scope::default();
        };
        let contexts = members.iter().filter(|(member, _)| member == "@context");
        contexts.fold(Scope::default(), |widest, (_, context)| widest.or(self.scope(context)))
    }

    /// Whether `name` is an IRI that nothing in force is added to.
    fn is_absolute(&self, name: &str) -> bool {
        let as_term = self.terms.contains_key(name)
            || key_prefix(name).is_some_and(|p| self.terms.contains_key(p));
        !as_term && is_iri(name)
    }

    /// The most that `name` can expand to where `@vocab` or `@base` adds `vocabulary`.
    fn expanded(&self, name: &str, vocabulary: usize) -> usize {
        if is_keyword(name) {
            return name.len();
        }
        let whole = self.terms.get(name).map(|term| term.iri);
        let prefix =
            key_prefix(name).and_then(|prefix| self.terms.get(prefix)).map(|term| term.iri);
        match whole.max(prefix) {
            None if is_iri(name) => name.len(),
            iri => sum([name.len(), iri.unwrap_or(0), vocabulary]),
        }
    }

    /// Puts `scope` in force at `place`.
    fn apply(&mut self, place: &mut Place, scope: Scope) -> Result<(), &'static str> {
        place.vocabulary = sum([place.vocabulary.max(scope.absolute), scope.relative]);
        place.language = place.language.max(scope.language);
        place.protected |= scope.protected;
        // A definition holds two names, its own and that of its type.
        let names = |definitions| times(definitions, times(place.vocabulary, 2));
        let (added, most) = (names(scope.definitions), names(self.terms.len()));
        let added = sum([scope.text, added]);
        place.definitions = sum([place.definitions, scope.definitions]).min(self.terms.len());
        place.carried = sum([place.carried, scope.carried]).min(self.carried);
        place.text = sum([place.text, added]).min(sum([self.held_text, most]));

        let copies = 1 + usize::from(scope.keeps_previous);
        let size =
            sum([times(place.definitions, DEFINITION), times(place.carried, NODE), place.text]);
        place.held = sum([place.held, times(size, copies)]);

        let copy = sum([
            times(place.definitions, COPY_DEFINITION),
            times(place.carried, COPY_NODE),
            place.text / COPY_TEXT,
        ]);
        self.steps = sum([
            self.steps,
            times(copy, scope.copies + copies - 1),
            times(scope.nodes, DEFINE_NODE),
            scope.quoted / QUOTED_TEXT,
        ]);

        // Any definition can be an error, and `null` is one for each protected term in force. They
        // are all held until the top-level value ends.
        let nulls = if place.protected { scope.nulls } else { 0 };
        self.errors = sum([
            self.errors,
            times(scope.errors, ERROR),
            scope.error_text,
            names(scope.errors),
            times(nulls, sum([times(place.definitions, ERROR), place.text])),
        ]);
        if self.steps > step_limit(self.length) {
            return Err(CONTEXTS_TOO_LARGE);
        }
        self.check_memory(place)
    }

    fn check_memory(&self, place: &Place) -> Result<(), &'static str> {
        if sum([self.fixed, self.text, self.errors, place.held]) > memory_limit(self.length) {
            Err(TOO_COSTLY)
        } else {
            Ok(())
        }
    }

    /// Counts a statement at `place` with `object`, which takes `memory` besides its text.
    fn statement(
        &mut self,
        place: &Place,
        object: usize,
        memory: usize,
    ) -> Result<(), &'static str> {
        let (list, quads) = (usize::from(place.kind.list), place.kind.extra.quads);
        let object = sum([object, if place.kind.twice { self.again } else { 0 }]);
        let graph = times(place.graph, 1 + list);
        let text = sum([place.subject, graph, place.predicate, object]);
        // `oxjsonld` holds the value, and a type or map key, before it makes quads.
        let value = if place.typed { text } else { object };
        let memory = sum([memory, (list + quads) * QUAD, value]);
        self.count(place, times(text, 1 + quads), memory)
    }

    fn count(&mut self, place: &Place, text: usize, memory: usize) -> Result<(), &'static str> {
        self.text = sum([self.text, text]);
        self.fixed = sum([self.fixed, memory]);
        if self.text > expansion_limit(self.length) {
            return Err(EXPANDS_TOO_FAR);
        }
        self.check_memory(place)
    }

    /// Counts the events that are held to expand `document`.
    fn buffer(&mut self, document: &Value) {
        let roots = match document {
            Value::Arr(items) => items.as_slice(),
            value => slice::from_ref(value),
        };
        for root in roots {
            let (events, buffers) = self.buffers(root, Kind::default(), true);
            // Those of a top-level object are all held once more before it yields a quad.
            self.fixed = self.fixed.max(sum([buffers, times(events, EVENT)]));
        }
    }

    /// The parser events of `value`, and the most memory that the buffers of the objects in it take at
    /// once: an object buffers all that is inside it, and keeps the buffer while it expands its members.
    /// `alone` is as in [`Kind::events`]. The caller has bounded the nesting.
    fn buffers(&mut self, value: &Value, kind: Kind, alone: bool) -> (usize, usize) {
        let (mut events, mut peak) = (kind.events(value, alone), 0);
        match value {
            Value::Str(_) | Value::Scalar => {}
            Value::Arr(items) => {
                for item in items {
                    let (inside, buffers) = self.buffers(item, kind, false);
                    events += inside;
                    peak = peak.max(buffers);
                }
            }
            Value::Obj(members) => {
                for (key, value) in members {
                    let (inside, buffers) = self.buffers(value, self.kind(key, kind), true);
                    events += PROPERTY + inside;
                    peak = peak.max(buffers);
                }
                // A graph around the object is an object that buffers it again.
                let buffered = events * (1 + usize::from(kind.graph > 0));
                self.steps = sum([self.steps, times(buffered, BUFFER_EVENT)]);
                peak = sum([peak, times(buffered, EVENT)]);
            }
        }
        (events, peak)
    }

    /// The kind of the value of `key` in an object that is a value of kind `around`.
    fn kind(&self, key: &str, around: Kind) -> Kind {
        let names = self.names(key);
        let mut kind = self.terms.get(key).map(|term| term.kind).unwrap_or_default();
        // The values of a map, a list or a set belong to the property around it.
        if around.map || names & (names::LIST | names::SET) != 0 {
            kind.node |= around.node;
            kind.twice |= around.twice;
        }
        if around.map {
            kind.extra = around.under_key;
            kind.graph = kind.graph.max(around.graph.saturating_sub(1));
        }
        kind.list |= names & names::LIST != 0 || (names & names::SET != 0 && around.list);
        kind
    }

    fn walk(&mut self, document: &'a Value, base_length: usize) -> Result<(), &'static str> {
        let top = Place { vocabulary: base_length, ..Place::default() };
        let mut stack: Vec<Open<'a>> = self.enter(document, top)?.into_iter().collect();
        while let Some(open) = stack.last_mut() {
            let next = match open {
                Open::Items(items, place) => items.next().map(|item| (item, *place)),
                Open::Members(members, inside) => {
                    let inside = *inside;
                    // A context has been applied, but in a map `@context` is a key like any other.
                    members
                        .find(|(key, _)| key != "@context" || inside.kind.map)
                        .map(|(key, value)| (value, self.member(key, inside)))
                }
            };
            match next {
                Some((value, place)) => stack.extend(self.enter(value, place)?),
                None => {
                    stack.pop();
                }
            }
        }
        Ok(())
    }

    /// The place of the value of `key` in an object, given what is in force inside the object.
    fn member(&mut self, key: &str, inside: Place) -> Place {
        let names = self.names(key);
        let term = self.terms.get(key).copied().unwrap_or_default();
        let name = self.expanded(key, inside.vocabulary);
        self.fixed = sum([self.fixed, KEY, name]);
        let mut place = Place {
            predicate: inside.predicate.max(name),
            scope: term.scope,
            kind: self.kind(key, inside.kind),
            typed: inside.typed || term.kind.typed || inside.kind.map,
            ..inside
        };
        if key.starts_with('@') && names & (names::ID | names::VALUE) != 0 && !inside.kind.map {
            // Its value is part of the statement that the object makes.
            (place.subject, place.graph, place.predicate) = (0, 0, 0);
        }
        if names & names::GRAPH != 0 {
            place.graph = place.graph.max(place.subject);
        }
        if inside.kind.map {
            place.subject = place.subject.max(name);
        }
        // The values of a map, a list or a set belong to the property around it.
        if inside.kind.map || names & (names::LIST | names::SET) != 0 {
            place.scope = inside.scope.then(place.scope);
        }
        place
    }

    /// Counts `value`, and opens it if it is a container.
    fn enter(&mut self, value: &'a Value, place: Place) -> Result<Option<Open<'a>>, &'static str> {
        let mut inside = place;
        if let Value::Arr(items) = value {
            self.count(&place, place.predicate, ARRAY + usize::from(place.kind.list) * OBJECT)?;
            return Ok(Some(Open::Items(items.iter(), place)));
        }
        // The context of a property is applied again for each of its values, plain ones too.
        if place.scope.copies > 0 {
            self.apply(&mut inside, place.scope)?;
        }
        let members = match value {
            Value::Obj(members) => members,
            Value::Str(text) => {
                let text = self.expanded(text, inside.vocabulary).saturating_add(inside.language);
                self.statement(&place, text, SCALAR)?;
                return Ok(None);
            }
            Value::Scalar | Value::Arr(_) => {
                self.statement(&place, 0, SCALAR)?;
                return Ok(None);
            }
        };
        for (_, context) in members.iter().filter(|(member, _)| member == "@context") {
            let scope = self.scope(context);
            self.apply(&mut inside, scope)?;
        }
        let mut subject = 0;
        for (member, value) in members {
            let names = self.names(member);
            if place.kind.graph > 0 && names & (names::LIST | names::SET) != 0 {
                return Err(GRAPH_LIST);
            }
            if names & names::TYPE != 0 {
                for name in strings(value) {
                    let scope = self
                        .terms
                        .get(name)
                        .map(|term| term.scope)
                        .filter(|scope| scope.copies > 0);
                    if let Some(scope) = scope {
                        self.apply(&mut inside, Scope { keeps_previous: true, ..scope })?;
                    }
                }
            }
            if names & names::ID != 0 {
                let longest = strings(value).map(|id| self.expanded(id, inside.vocabulary)).max();
                subject = subject.max(longest.unwrap_or(0));
            }
        }
        inside.subject = inside.subject.max(subject);
        let mut memory = OBJECT;
        if place.kind.graph > 0 {
            inside.graph = inside.graph.max(inside.subject);
            memory += QUAD;
        }
        self.statement(&place, subject, memory)?;
        Ok(Some(Open::Members(members.iter(), inside)))
    }
}

/// The container that a term definition sets.
fn kind_of(definition: &Members) -> Kind {
    let mut kind = Kind::default();
    for (member, value) in definition {
        match member.as_str() {
            "@type" | "@language" => {
                kind.typed |= !strings(value).all(is_keyword);
            }
            _ => {}
        }
        if member != "@container" {
            continue;
        }
        for container in strings(value) {
            match container {
                "@list" => kind.list = true,
                "@set" => kind.set = true,
                "@index" | "@language" => kind.map = true,
                "@id" => (kind.map, kind.under_key.events) = (true, 1),
                "@type" => {
                    (kind.map, kind.node) = (true, true);
                    kind.under_key = Extra { events: 1, quads: 1 };
                }
                "@graph" => kind.graph = 1,
                _ => {}
            }
        }
    }
    if kind.graph > 0 && kind.map {
        kind.graph = 2;
    }
    kind
}

/// Whether `name` ends in the start of a keyword, which another part could complete: an IRI is put
/// together from a vocabulary or a prefix and the rest of a name.
fn composes(name: &str) -> bool {
    let tail = name.rsplit(':').next().unwrap_or(name);
    tail.strip_prefix('@').is_some_and(|rest| {
        (tail.len() < name.len() || rest.is_empty())
            && rest.bytes().all(|b| b.is_ascii_alphabetic())
    })
}

/// Whether `name` is an IRI by itself, whatever the base and vocabulary: a blank node, anything with
/// `://`, or a valid IRI. It takes some that are valid, with characters outside ASCII, for relative.
fn is_iri(name: &str) -> bool {
    let Some((scheme, rest)) = name.split_once(':') else {
        return false;
    };
    if scheme == "_" || rest.starts_with("//") {
        return true;
    }
    let mut bytes = rest.bytes();
    let mut fragments = 0;
    while let Some(byte) = bytes.next() {
        let valid = match byte {
            b'%' => (0..2).all(|_| bytes.next().is_some_and(|b| b.is_ascii_hexdigit())),
            b'#' => {
                fragments += 1;
                fragments == 1
            }
            _ => byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/?".contains(&byte),
        };
        if !valid {
            return false;
        }
    }
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
}

/// The strings that `value` is or lists.
fn strings(value: &Value) -> impl Iterator<Item = &str> {
    let items = match value {
        Value::Arr(items) => items.as_slice(),
        value => slice::from_ref(value),
    };
    items.iter().filter_map(|item| match item {
        Value::Str(text) => Some(text.as_str()),
        _ => None,
    })
}

/// The most errors that a term definition can give, without a context of its own: one for each of its
/// members, and for each item of an array.
fn faults(definition: &Value) -> usize {
    match definition {
        Value::Obj(members) => {
            1 + members
                .iter()
                .map(|(_, value)| if let Value::Arr(items) = value { items.len() } else { 1 })
                .sum::<usize>()
        }
        _ => 1,
    }
}

/// The JSON values in a term definition and their text, without a context of its own. The caller has
/// bounded the nesting.
fn size(value: &Value) -> (usize, usize) {
    let sum = |(nodes, text): (usize, usize), (more, longer): (usize, usize)| {
        (nodes + more, text + longer)
    };
    match value {
        Value::Str(text) => (1, text.len()),
        Value::Scalar => (1, 0),
        Value::Arr(items) => items.iter().map(size).fold((1, 0), sum),
        Value::Obj(members) => members
            .iter()
            .filter(|(key, _)| key != "@context")
            .map(|(key, value)| sum((0, key.len()), size(value)))
            .fold((1, 0), sum),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{contexts_in, parse};
    use super::*;

    /// What a document costs for each item that `document(items, depth)` has more.
    struct Cost {
        text: usize,
        memory: usize,
        steps: usize,
        errors: usize,
        /// Its parser events: those held at `depth` 0, and those for each level.
        held: usize,
        events: usize,
    }

    fn cost(document: impl Fn(usize, usize) -> String) -> Cost {
        let whole = |items: usize, depth: usize| {
            let document = parse(&document(items, depth)).unwrap();
            let contexts = contexts_in(&document).unwrap();
            let mut expansion = Expansion::new(&contexts, &[], 1 << 20).unwrap();
            expansion.buffer(&document);
            let held = expansion.fixed;
            expansion.walk(&document, 0).unwrap();
            [expansion.text, expansion.fixed, expansion.steps, expansion.errors, held]
        };
        let (few, many) = (whole(10, 0), whole(20, 0));
        let item = |i: usize| (many[i] - few[i]) / 10;
        let level = |items| whole(items, 10)[4] - whole(items, 0)[4];
        Cost {
            text: item(0),
            memory: item(1) - item(4),
            steps: item(2),
            errors: item(3),
            held: item(4) / EVENT,
            events: (level(20) - level(10)) / (100 * EVENT),
        }
    }

    fn array(items: usize, item: &str) -> String {
        format!("[{}]", vec![item; items].join(","))
    }

    /// A value `depth` objects down, where `m` is a term with `definition` and `i` one with `index`.
    fn at(depth: usize, definition: &str, index: &str, value: &str) -> String {
        format!(
            "{{\"@context\":{{\"@vocab\":\"u:\",\"d\":\"@id\",\"s\":\"@set\",\"T\":{{{index}\"@id\":\"u:T\"}},\
             \"m\":{{{definition}\"@id\":\"u:m\"}}}},\"p\":{}{value}{}}}",
            "{\"p\":".repeat(depth),
            "}".repeat(depth)
        )
    }

    /// The parser events that `oxjsonld` makes of one value.
    #[test]
    fn a_value_is_all_the_events_that_its_term_makes_of_it() {
        let index = "\"@container\":\"@index\",\"@index\":\"T\",";
        for (definition, of_index, wrap, item, events) in [
            ("", "", ("", ""), "\"x\"", 1),
            ("", "", ("", ""), "{}", 2),
            ("", "", ("", ""), "[]", 2),
            ("", "", ("", ""), "{\"q\":1}", 5),
            ("\"@type\":\"@id\",", "", ("", ""), "\"x\"", 3),
            ("\"@type\":\"@vocab\",", "", ("", ""), "\"x\"", 3),
            ("\"@type\":\"d\",", "", ("", ""), "\"x\"", 3),
            ("\"@type\":\"@id\",", "", ("{\"@set\":", "}"), "\"x\"", 3),
            ("\"@type\":\"@id\",", "", ("{\"s\":", "}"), "\"x\"", 3),
            ("\"@type\":\"@id\",\"@container\":\"@index\",", "", ("{\"k\":", "}"), "\"x\"", 3),
            ("\"@container\":\"@id\",", "", ("{\"k\":", "}"), "{}", 3),
            ("\"@container\":\"@type\",", "", ("{\"k\":", "}"), "\"x\"", 4),
            (index, "", ("{\"k\":", "}"), "{}", 5),
            (index, "\"@type\":\"@id\",", ("{\"k\":", "}"), "{}", 7),
            (index, "\"@container\":\"@list\",", ("{\"k\":", "}"), "{}", 7),
            ("\"@container\":\"@graph\",", "", ("", ""), "{}", 6),
            ("\"@container\":[\"@graph\",\"@id\"],", "", ("{\"k\":", "}"), "{}", 7),
        ] {
            let found = cost(|items, depth| {
                let value = format!("{{\"m\":{}{}{}}}", wrap.0, array(items, item), wrap.1);
                at(depth, definition, of_index, &value)
            });
            assert_eq!(found.events, events, "{definition} {of_index} {item}");
        }
        // One value of a list or set container is a list or set by itself.
        for (container, events) in [("@index", 5), ("@list", 7), ("@set", 7)] {
            let definition = format!("\"@container\":\"{container}\",");
            let found = cost(|items, depth| at(depth, &definition, "", &array(items, "{\"m\":1}")));
            assert_eq!(found.events, events, "{container}");
        }
        // Each object in a graph container is in another one, which stands for the graph.
        let nested = |definition: &str| {
            let context = format!("{{\"m\":{{{definition}\"@id\":\"u:m\"}}}}");
            cost(|items, depth| {
                let (open, close) = ("{\"m\":".repeat(depth), "}".repeat(depth));
                format!("{{\"@context\":{context},\"m\":{open}{}{close}}}", array(items, "1"))
            })
        };
        assert_eq!(nested("").events, 1);
        // The top-level object buffers each value, and holds it again.
        assert_eq!(nested("").held, 2);
        assert_eq!(nested("\"@container\":\"@graph\",").events, 2);
    }

    #[test]
    fn a_map_or_a_list_repeats_what_is_around_a_value() {
        let id = "u".repeat(10_000);
        let repeats = |definition: &str, index: &str, value: &dyn Fn(usize) -> String| {
            let found = cost(|items, _| {
                let value = format!("{{\"@id\":\"http://x/{id}\",{}}}", value(items));
                at(0, definition, index, &value)
            });
            (found.text / id.len(), found.memory / id.len())
        };
        let index = "\"@container\":\"@index\",\"@index\":\"T\",";
        let map = |items: usize| format!("\"m\":{{\"k\":{}}}", array(items, "{}"));
        assert_eq!(repeats("\"@container\":\"@index\",", "", &map).0, 1);
        assert_eq!(repeats("\"@container\":\"@type\",", "", &map).0, 2);
        assert_eq!(repeats(index, "", &map).0, 2);
        assert_eq!(repeats(index, "\"@container\":\"@list\",", &map).0, 4);
        // The names of the graph are in both statements of a list item.
        let graph = |list: &'static str| {
            move |items: usize| {
                format!("\"@graph\":{{\"@id\":\"u:g\",\"p\":{{\"{list}\":{}}}}}", array(items, "1"))
            }
        };
        assert_eq!(repeats("", "", &graph("@set")).0, 2);
        assert_eq!(repeats("", "", &graph("@list")).0, 3);
        // What stands with a type is held with each value too, here the type and the subject.
        let typed = format!("\"@type\":\"http://x/{id}\",");
        let plain = |items: usize| format!("\"m\":{}", array(items, "1"));
        assert_eq!(repeats("", "", &plain), (1, 0));
        assert_eq!(repeats(&typed, "", &plain).1, 2);
    }

    /// Limits below are what was measured, not the constants.
    #[test]
    fn each_statement_and_each_context_of_a_value_counts() {
        let map = |definition: &str, index: &str| {
            cost(|items, _| {
                at(0, definition, index, &format!("{{\"m\":{{\"k\":{}}}}}", array(items, "{}")))
            })
        };
        let container = "\"@container\":\"@index\",";
        let index = "\"@container\":\"@index\",\"@index\":\"T\",";
        // Every quad takes some 180 bytes, and an array in a list is a node.
        let quad = 180;
        assert!(map(index, "").memory >= map(container, "").memory + quad);
        let values = |definition: &str, item: &str| {
            cost(|items, _| at(0, definition, "", &format!("{{\"m\":{}}}", array(items, item))))
                .memory
        };
        let list = "\"@container\":\"@list\",";
        assert!(values("\"@container\":\"@graph\",", "{}") >= values("", "{}") + quad);
        assert!(values(list, "1") >= values("", "1") + quad);
        assert!(values(list, "[]") >= values("", "[]") + 3 * quad);
        // The context of the property that `@index` names acts beside that of the map.
        let own = |name: &str| format!("\"@context\":{{\"{name}1\":\"u:1\",\"{name}2\":\"u:2\"}},");
        let define = 2 * DEFINE_NODE;
        let (none, map_only) =
            (map(index, "").steps, map(&format!("{index}{}", own("a")), "").steps);
        let both = map(&format!("{index}{}", own("a")), &own("b")).steps;
        assert!(map_only >= none + define && both >= map_only + define, "{none} {map_only} {both}");
    }

    /// The cost of each `item` where `T` is a term with `definition`, in a context with `terms` too.
    fn used(terms: &str, definition: &str, item: &str) -> Cost {
        cost(|items, _| {
            let context = format!("{{{terms}\"T\":{{{definition}\"@id\":\"u:T\"}}}}");
            format!("{{\"@context\":{context},\"u:p\":{}}}", array(items, item))
        })
    }

    #[test]
    fn a_context_is_copied_with_all_that_it_holds() {
        let steps = |terms: &str| used(terms, "", "{\"@context\":{}}").steps;
        let none = steps("");
        let terms: String = (0..1_000).map(|i| format!("\"t{i}\":\"u:x\",")).collect();
        assert!(steps(&terms) >= none + 2_000);
        let carried = format!("\"s\":{{\"@context\":{{\"a\":{}}}}},", array(1_000, "1"));
        assert!(steps(&carried) >= none + 1_000);
        assert!(steps(&format!("\"{}\":\"u:x\",", "a".repeat(1 << 20))) >= none + 4_000);
        // The context of a type keeps the one around it.
        let own = "\"@context\":{\"a\":\"u:a\"},";
        let by_type = used(&terms, own, "{\"@type\":\"T\"}").steps;
        assert!(by_type >= used(&terms, own, "{\"T\":1}").steps + 2_000);
    }

    #[test]
    fn an_error_counts_with_the_names_that_it_quotes() {
        let long = "a".repeat(10_000);
        let errors = |terms: &str, own: &str| {
            used(terms, &format!("\"@context\":{{{own}}},"), "{\"T\":1}").errors
        };
        let entries = format!("\"a\":{{\"@container\":{}}}", array(100, "1"));
        assert!(errors("", &entries) >= 100 * 180);
        assert!(errors("", &format!("\"{long}\":1")) >= errors("", "\"a\":1") + long.len());
        let vocabulary = format!("\"@vocab\":\"http://x/{long}\",");
        assert!(errors(&vocabulary, &entries) >= 100 * long.len());
    }

    #[test]
    fn a_scan_accepts_only_what_fits() {
        let fits = |document: String| fits(document.as_bytes(), 0, 3);
        let ones = |n: usize| array(n, "1");
        assert!(fits(format!("{{\"u:p\":{}}}", ones(50_000))));
        assert!(!fits(format!("{{\"u:p\":{}}}", ones(200_000))));
        assert!(!fits(format!("{{\"u:{}\":{}}}", "p".repeat(1_000), ones(5_000))));
    }

    #[test]
    fn an_iri_that_counts_as_absolute_is_one() {
        for name in [
            "http://x/",
            "u:x",
            "a+b.c-1:/x?y#z",
            "urn:%41",
            "_:b",
            "x://[bad",
            "mailto:a@b.example",
        ] {
            assert!(is_iri(name), "{name}");
        }
        for name in
            ["", "x", "x/:", "/:k", "1:k", "a:<b>", "a:#b#c", "a:%4", "a:%zz", "a_b:c", ":a", "é:x"]
        {
            assert!(!is_iri(name), "{name}");
        }
        // Every string of up to five of these characters, so that no odd mix is missed.
        let alphabet = ["a", "1", ":", "/", "#", "%", "?", "@", "[", " ", "_"];
        let mut names = vec![String::new()];
        for _ in 0..5 {
            names = names.iter().flat_map(|name| alphabet.map(|c| format!("{name}{c}"))).collect();
            for name in names.iter().filter(|name| is_iri(name)) {
                assert!(
                    name.starts_with("_:")
                        || name.contains("://")
                        || oxiri::Iri::parse(name.as_str()).is_ok(),
                    "{name}"
                );
            }
        }
    }
}
