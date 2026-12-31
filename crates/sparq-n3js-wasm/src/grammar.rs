//! The grammar of N-Triples, N-Quads, Turtle, TriG and N3, as N3.js reads them: a state for
//! each kind of token that can come next, and a stack for lists, nodes, formulas and triples.

use crate::iri::{is_absolute, Base};
use crate::lexer::{Plain, Type, View};
use crate::terms::{Kind, Terms, DEFAULT_GRAPH};

/// No term.
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    Start,
    Document,
    Formula,
    Subject,
    Predicate,
    PredicateAfterVerb,
    PredicateOrGraph,
    Object,
    Graph,
    NodeHead,
    NodeId,
    NodeIdPredicate,
    NodeTail,
    PredicateAfterNode,
    ListItem,
    ObjectLiteral,
    ListLiteral,
    SubjectLiteral,
    PredicateLiteral,
    Direction,
    FormulaTail,
    Punctuation,
    QuadPunctuation,
    Prefix,
    PrefixIri,
    Base,
    Version,
    GraphLabel,
    GraphNodeLabel,
    DeclarationEnd,
    Quantifiers,
    QuantifiersEnd,
    Path,
    ForwardPath,
    BackwardPath,
    TermTail,
    TripleTailOrReifier,
    TripleTail,
    PredicateOrTripleEnd,
    Reifier,
    Annotation,
    AnnotationReifier,
    AnnotationBlockOrReifier,
    AnnotationEnd,
    /// The document has ended, or has an error.
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scope {
    Node,
    List,
    Formula,
    /// A list item that may be followed by a path.
    Item,
    Term,
    Triple,
    Annotation,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Position {
    Subject,
    Predicate,
    Object,
}

/// Names of prefixes with the IRIs that they had before.
type PrefixChanges = Vec<(Vec<u8>, Option<Vec<u8>>)>;

/// What a scope of N3 changes for its inside, to undo at its end.
struct Outer {
    inverse: bool,
    expect_of: bool,
    blank_prefix: Vec<u8>,
    prefix_changes: Option<PrefixChanges>,
    quantified: Option<Vec<(u32, u32)>>,
    empty_formula: bool,
    base: Option<Base>,
}

struct Context {
    scope: Scope,
    subject: u32,
    predicate: u32,
    object: u32,
    graph: u32,
    /// The triple term that an annotation block is about.
    triple: u32,
    outer: Option<Box<Outer>>,
}

/// What a document can say besides quads, with the number of quads before it.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub(crate) enum Event {
    /// A prefix (the text) and its IRI (the term).
    Prefix = 1,
    Version,
    Directive,
    Comment,
    End,
    Error,
    /// The lexer found no token at the text.
    Unexpected,
    /// The name of a prefix that is still declared at the end; the next one has its IRI.
    LastPrefix,
    LastIri,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Options {
    pub(crate) line_mode: bool,
    pub(crate) n3: bool,
    pub(crate) named_graphs: bool,
    pub(crate) quads: bool,
    pub(crate) implicit_empty_prefix: bool,
    pub(crate) empty_formula_as_true: bool,
    pub(crate) explicit_quantifiers: bool,
    pub(crate) formula_scoped_blanks: bool,
    pub(crate) any_version: bool,
    /// Keep the case of language tags, which a custom data factory gets to see.
    pub(crate) keep_case: bool,
    pub(crate) max_depth: u32,
}

/// From this length on, a base IRI is not copied for each IRI that is relative to it.
const LONG: usize = 256;
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const NAMED: [&str; 11] = [
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#first",
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest",
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil",
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies",
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
    "http://www.w3.org/2002/07/owl#sameAs",
    "http://www.w3.org/2000/10/swap/log#implies",
    "http://www.w3.org/2000/10/swap/log#isImpliedBy",
    "http://www.w3.org/2000/10/swap/reify#forSome",
    "http://www.w3.org/2000/10/swap/reify#forAll",
    "urn:n3:quantifiers",
];

#[derive(Clone, Copy)]
enum Named {
    First,
    Rest,
    Nil,
    Reifies,
    Type,
    SameAs,
    Implies,
    ImpliedBy,
    ForSome,
    ForAll,
    Quantifiers,
}

pub(crate) struct Grammar {
    pub(crate) options: Options,
    pub(crate) terms: Terms,
    /// Subject, predicate, object and graph of the quads that nobody has taken yet.
    pub(crate) quads: Vec<u32>,
    /// Number of quads before it, event, term, and where its text starts and ends.
    pub(crate) events: Vec<u32>,
    pub(crate) event_text: Vec<u8>,
    pub(crate) state: State,
    pub(crate) base: Base,
    /// The number of blank nodes without a label.
    fresh: u32,
    prefixes: Vec<(Vec<u8>, Vec<u8>)>,
    /// Comes before the labels of blank nodes. In a formula it starts with a zero byte.
    blank_prefix: Vec<u8>,
    directives: Vec<Vec<u8>>,
    named: [u32; 11],
    stack: Vec<Context>,
    subject: u32,
    predicate: u32,
    object: u32,
    graph: u32,
    triple: u32,
    reifier: u32,
    sparql_style: bool,
    prefix: Vec<u8>,
    /// The literal that is being read, with its quotes.
    literal: Vec<u8>,
    literal_position: Position,
    literal_in_list: bool,
    inverse: bool,
    expect_of: bool,
    empty_formula: bool,
    annotated: bool,
    quantifier_is_blank: bool,
    /// The replacement of each quantified term.
    quantified: Vec<(u32, u32)>,
    prefix_changes: Option<PrefixChanges>,
    after_path: State,
    path_position: Position,
    depth: u32,
    scratch: Vec<u8>,
}

impl Grammar {
    pub(crate) fn new() -> Self {
        Grammar {
            options: Options::default(),
            terms: Terms::new(),
            quads: Vec::new(),
            events: Vec::new(),
            event_text: Vec::new(),
            state: State::Done,
            base: Base::default(),
            fresh: 0,
            prefixes: Vec::new(),
            blank_prefix: Vec::new(),
            directives: Vec::new(),
            named: [0; 11],
            stack: Vec::new(),
            subject: NONE,
            predicate: NONE,
            object: NONE,
            graph: NONE,
            triple: NONE,
            reifier: NONE,
            sparql_style: false,
            prefix: Vec::new(),
            literal: Vec::new(),
            literal_position: Position::Object,
            literal_in_list: false,
            inverse: false,
            expect_of: false,
            empty_formula: false,
            annotated: false,
            quantifier_is_blank: false,
            quantified: Vec::new(),
            prefix_changes: None,
            after_path: State::Done,
            path_position: Position::Object,
            depth: 0,
            scratch: Vec::new(),
        }
    }

    /// Starts a document. `version` is the one that its media type announces.
    pub(crate) fn reset(
        &mut self,
        options: Options,
        base: &str,
        blank_prefix: &str,
        version: &str,
        directives: Vec<Vec<u8>>,
    ) {
        self.options = options;
        self.terms.clear();
        self.named = [0; 11];
        self.take();
        self.state = State::Start;
        self.base = Base::new(base.as_bytes());
        self.prefixes.clear();
        self.blank_prefix = blank_prefix.into();
        self.directives = directives;
        self.stack.clear();
        for term in [
            &mut self.subject,
            &mut self.predicate,
            &mut self.object,
            &mut self.graph,
            &mut self.triple,
            &mut self.reifier,
        ] {
            *term = NONE;
        }
        self.sparql_style = false;
        self.inverse = false;
        self.expect_of = false;
        self.empty_formula = false;
        self.quantified.clear();
        self.prefix_changes = None;
        self.depth = 0;
        self.fresh = 0;
        // The version waits here for the first token, which has the line of the error.
        self.prefix = version.into();
        if options.n3 && options.implicit_empty_prefix && !self.base.iri.is_empty() {
            let mut namespace = Vec::new();
            self.base.resolve(b"#", &mut namespace);
            self.prefixes.push((Vec::new(), namespace));
        }
    }

    /// Forgets the quads and events that were taken.
    pub(crate) fn take(&mut self) {
        self.quads.clear();
        self.events.clear();
        self.event_text.clear();
    }

    /// Starts a new table of terms with only those that the open statements need. The result
    /// has their old numbers.
    pub(crate) fn recycle(&mut self) -> Vec<u32> {
        let old = std::mem::replace(&mut self.terms, Terms::new());
        self.named = [0; 11];
        let terms = &mut self.terms;
        let mut carried = vec![DEFAULT_GRAPH];
        let mut keep = |term: &mut u32| *term = carry(&old, terms, &mut carried, *term);
        for term in [
            &mut self.subject,
            &mut self.predicate,
            &mut self.object,
            &mut self.graph,
            &mut self.triple,
            &mut self.reifier,
        ] {
            keep(term);
        }
        for (from, to) in &mut self.quantified {
            keep(from);
            keep(to);
        }
        for context in &mut self.stack {
            for term in [
                &mut context.subject,
                &mut context.predicate,
                &mut context.object,
                &mut context.graph,
                &mut context.triple,
            ] {
                keep(term);
            }
            let outer = context.outer.as_mut().and_then(|o| o.quantified.as_mut());
            for (from, to) in outer.into_iter().flatten() {
                keep(from);
                keep(to);
            }
        }
        carried
    }

    pub(crate) fn event(&mut self, event: Event, term: u32, text: &[u8]) {
        let start = self.event_text.len() as u32;
        self.event_text.extend_from_slice(text);
        self.events.extend_from_slice(&[
            self.quads.len() as u32 / 4,
            event as u32,
            term,
            start,
            self.event_text.len() as u32,
        ]);
    }

    pub(crate) fn step(&mut self, token: &View) {
        self.state = self.read(self.state, token);
    }

    fn fail(&mut self, message: &[&[u8]]) -> State {
        let message = message.concat();
        self.event(Event::Error, 0, &message);
        State::Done
    }

    fn named(&mut self, name: Named) -> u32 {
        let at = name as usize;
        if self.named[at] == 0 {
            self.named[at] = self.terms.intern(Kind::Iri, NAMED[at].as_bytes());
        }
        self.named[at]
    }

    /// A blank node without a label in the document.
    fn blank(&mut self) -> u32 {
        self.fresh(Kind::Fresh)
    }

    fn fresh(&mut self, kind: Kind) -> u32 {
        self.scratch.clear();
        push_number(&mut self.scratch, self.fresh);
        self.fresh += 1;
        self.terms.intern(kind, &self.scratch)
    }

    fn emit(&mut self, subject: u32, predicate: u32, object: u32, graph: u32) {
        let graph = if graph == NONE { DEFAULT_GRAPH } else { graph };
        self.quads
            .extend_from_slice(&[subject, predicate, object, graph]);
    }

    /// Emits the current quad in the direction that its predicate has.
    fn emit_current(&mut self, graph: u32) {
        if self.inverse && self.options.n3 {
            self.emit(self.object, self.predicate, self.subject, graph);
        } else {
            self.emit(self.subject, self.predicate, self.object, graph);
        }
    }

    /// The current quad as a term.
    fn quad_term(&mut self, graph: u32) -> u32 {
        let graph = if graph == NONE { DEFAULT_GRAPH } else { graph };
        let (subject, object) = if self.inverse && self.options.n3 {
            (self.object, self.subject)
        } else {
            (self.subject, self.object)
        };
        self.terms
            .intern_triple([subject, self.predicate, object, graph])
    }

    fn scope(&self) -> Option<Scope> {
        self.stack.last().map(|context| context.scope)
    }

    fn enter(&mut self, scope: Scope, graph: u32, subject: u32, predicate: u32, object: u32) {
        let formula = scope == Scope::Formula;
        let outer = self.options.n3.then(|| {
            // Blank nodes and quantifiers belong to a scope.
            let rescope = formula || !self.options.formula_scoped_blanks;
            let blank_prefix = if rescope {
                // No blank node label starts with a dot.
                let label = if matches!(self.graph, NONE | DEFAULT_GRAPH) {
                    b".".to_vec()
                } else {
                    [b"\0", self.terms.text(self.graph), b"."].concat()
                };
                std::mem::replace(&mut self.blank_prefix, label)
            } else {
                self.blank_prefix.clone()
            };
            Box::new(Outer {
                inverse: std::mem::take(&mut self.inverse),
                expect_of: std::mem::take(&mut self.expect_of),
                blank_prefix,
                // Prefix and base declarations belong to their formula.
                prefix_changes: if formula {
                    self.prefix_changes.replace(Vec::new())
                } else {
                    None
                },
                quantified: rescope.then(|| self.quantified.clone()),
                empty_formula: self.empty_formula,
                base: formula.then(|| self.base.clone()),
            })
        });
        self.stack.push(Context {
            scope,
            subject,
            predicate,
            object,
            graph,
            triple: NONE,
            outer,
        });
        if self.options.n3 && formula {
            self.subject = NONE;
            self.empty_formula = true;
        }
    }

    /// Leaves a scope. False if it is not the innermost one.
    fn leave(&mut self, scope: Scope) -> bool {
        let Some(context) = self.stack.pop() else {
            return false;
        };
        if context.scope != scope {
            return false;
        }
        self.subject = context.subject;
        self.predicate = context.predicate;
        self.object = context.object;
        self.graph = context.graph;
        if let Some(outer) = context.outer {
            self.inverse = outer.inverse;
            self.expect_of = outer.expect_of;
            self.blank_prefix = outer.blank_prefix;
            self.empty_formula = outer.empty_formula;
            if let Some(quantified) = outer.quantified {
                self.quantified = quantified;
            }
            if let Some(base) = outer.base {
                self.base = base;
                let changes = std::mem::replace(&mut self.prefix_changes, outer.prefix_changes);
                for (name, iri) in changes.into_iter().flatten().rev() {
                    match iri {
                        Some(iri) => self.declare(&name, iri),
                        None => self.prefixes.retain(|(other, _)| *other != name),
                    }
                }
            }
        }
        true
    }

    fn unexpected(&mut self, token: &View) -> State {
        self.fail(&[b"Unexpected ", token.name()])
    }

    fn declare(&mut self, name: &[u8], iri: Vec<u8>) {
        match self.prefixes.iter_mut().find(|(other, _)| other == name) {
            Some((_, old)) => *old = iri,
            None => self.prefixes.push((name.to_vec(), iri)),
        }
    }

    /// Resolves an IRI into `scratch`.
    fn resolve(&mut self, iri: &[u8]) -> bool {
        self.scratch.clear();
        if is_absolute(iri) {
            self.scratch.extend_from_slice(iri);
            true
        } else {
            !self.options.line_mode && self.base.resolve(iri, &mut self.scratch)
        }
    }

    /// The IRI relative to a long base IRI, which is not copied for each of them.
    fn long_iri(&mut self, iri: &[u8]) -> Option<u32> {
        // In N3, terms have to be equal if their IRIs are.
        if self.base.iri.len() < LONG || self.options.n3 || self.options.line_mode {
            return None;
        }
        let (which, start) = self.base.start(iri)?;
        let number = match self.base.starts[which] {
            Some(number) => number,
            None => {
                let number = self.fresh;
                self.fresh += 1;
                self.scratch.clear();
                push_number(&mut self.scratch, number);
                self.scratch.push(b'.');
                self.scratch.extend_from_slice(start);
                self.terms.intern(Kind::Start, &self.scratch);
                self.base.starts[which] = Some(number);
                number
            }
        };
        self.scratch.clear();
        push_number(&mut self.scratch, number);
        self.scratch.push(b'.');
        self.scratch.extend_from_slice(iri);
        Some(self.terms.intern(Kind::Joined, &self.scratch))
    }

    /// The text of an IRI that was just read.
    fn iri_text(&self, iri: u32) -> Vec<u8> {
        let text = self.terms.text(iri);
        if self.terms.kind(iri) != Kind::Joined {
            return text.to_vec();
        }
        let rest = &text[text.iter().position(|&b| b == b'.').map_or(0, |at| at + 1)..];
        let (_, start) = self.base.start(rest).unwrap_or_default();
        [start, rest].concat()
    }

    /// Reads an IRI, prefixed name, blank node or variable.
    fn entity(&mut self, token: &View) -> Option<u32> {
        let term = self.plain_entity(token)?;
        if !self.quantified.is_empty() {
            if let Some((_, to)) = self.quantified.iter().rev().find(|(from, _)| *from == term) {
                return Some(*to);
            }
        }
        Some(term)
    }

    fn plain_entity(&mut self, token: &View) -> Option<u32> {
        let value = token.value;
        Some(match token.ty {
            Type::Iri | Type::Datatype => {
                if is_absolute(value) {
                    return Some(self.terms.intern(Kind::Iri, value));
                }
                if let Some(joined) = self.long_iri(value) {
                    return Some(joined);
                }
                if !self.resolve(value) {
                    self.fail(&[b"Invalid IRI"]);
                    return None;
                }
                self.iri()
            }
            Type::Prefixed | Type::Shorthand => {
                let found = self.prefixes.iter().find(|(name, _)| name == token.prefix);
                let Some((_, iri)) = found else {
                    self.fail(&[b"Undefined prefix \"", token.prefix, b":\""]);
                    return None;
                };
                self.scratch.clear();
                self.scratch.extend_from_slice(iri);
                self.scratch.extend_from_slice(value);
                self.iri()
            }
            Type::Blank => {
                self.scratch.clear();
                let kind = if let [0, formula @ ..] = &self.blank_prefix[..] {
                    self.scratch.extend_from_slice(formula);
                    Kind::Scoped
                } else {
                    self.scratch.extend_from_slice(&self.blank_prefix);
                    Kind::Blank
                };
                self.scratch.extend_from_slice(value);
                self.terms.intern(kind, &self.scratch)
            }
            Type::Variable => {
                let name = value.strip_prefix(b"?").unwrap_or(value);
                self.terms.intern(Kind::Variable, name)
            }
            _ => {
                self.fail(&[b"Expected entity but got ", token.name()]);
                return None;
            }
        })
    }

    /// The IRI in `scratch`.
    fn iri(&mut self) -> u32 {
        self.terms.intern(Kind::Iri, &self.scratch)
    }

    /// Reads a number or boolean.
    fn plain_literal(&mut self, token: &View) -> u32 {
        self.start_literal(token);
        self.typed_literal(token.prefix)
    }

    fn start_literal(&mut self, token: &View) {
        self.literal.clear();
        self.literal.push(b'"');
        self.literal.extend_from_slice(token.value);
        self.literal.push(b'"');
    }

    fn typed_literal(&mut self, datatype: &[u8]) -> u32 {
        if !datatype.is_empty() && datatype != b"http://www.w3.org/2001/XMLSchema#string" {
            self.literal.extend_from_slice(b"^^");
            self.literal.extend_from_slice(datatype);
        }
        self.terms.intern(Kind::Literal, &self.literal)
    }

    fn enter_triple(&mut self, scope: Scope, subject: u32, predicate: u32) -> State {
        let max = self.options.max_depth;
        if self.depth >= max {
            let mut text = Vec::new();
            push_number(&mut text, max);
            let levels: &[u8] = if max == 1 { b" level" } else { b" levels" };
            return self.fail(&[b"Triple terms nested deeper than ", &text, levels]);
        }
        self.depth += 1;
        self.enter(scope, self.graph, subject, predicate, NONE);
        self.graph = NONE;
        State::Subject
    }

    fn enter_list(&mut self, subject: u32, predicate: u32, object: u32) -> State {
        if self.scope() == Some(Scope::Triple) {
            return self.fail(&[b"Unexpected list in reified triple"]);
        }
        self.enter(Scope::List, self.graph, subject, predicate, object);
        self.subject = NONE;
        State::ListItem
    }

    /// The state for the statements of the current scope.
    fn statement(&self) -> State {
        if self.scope() == Some(Scope::Formula) {
            State::Formula
        } else {
            State::Document
        }
    }

    /// The state after an object.
    fn after_object(&self) -> State {
        match self.scope() {
            None => State::Punctuation,
            Some(Scope::Node) => State::NodeTail,
            Some(Scope::List) => State::ListItem,
            Some(Scope::Formula) => State::FormulaTail,
            Some(Scope::Term) => State::TermTail,
            Some(Scope::Triple) => State::TripleTailOrReifier,
            Some(Scope::Annotation) => State::AnnotationEnd,
            Some(Scope::Item) => State::Done,
        }
    }

    /// Lets a path follow the term that was read, and goes on with `after`.
    fn path(&mut self, after: State) -> State {
        let position = if self.predicate == NONE {
            Position::Subject
        } else {
            Position::Object
        };
        self.path_at(after, position)
    }

    fn path_at(&mut self, after: State, position: Position) -> State {
        self.after_path = after;
        self.path_position = position;
        State::Path
    }

    fn read(&mut self, state: State, token: &View) -> State {
        use State::*;
        match state {
            Start => {
                let version = std::mem::take(&mut self.prefix);
                if !version.is_empty() && !self.is_version(&version) {
                    return self.fail(&[
                        b"Detected unsupported version as media type parameter: \"",
                        &version,
                        b"\"",
                    ]);
                }
                self.document(token)
            }
            Document => self.document(token),
            Formula => match self.declaration(token, false) {
                Some(state) => state,
                None => self.read_subject(token),
            },
            Subject => self.read_subject(token),
            Predicate => self.read_predicate(token),
            PredicateAfterVerb => match token.ty {
                Type::Has | Type::Is | Type::Of | Type::InversePredicate => {
                    self.fail(&[b"Expected expression but got ", token.name()])
                }
                _ => self.read_predicate(token),
            },
            PredicateOrGraph => self.predicate_or_graph(token),
            Object => self.read_object(token),
            Graph => {
                if token.ty != Type::Open {
                    return self.fail(&[b"Expected graph but got ", token.name()]);
                }
                self.graph = std::mem::replace(&mut self.subject, NONE);
                Subject
            }
            NodeHead => self.node_head(token),
            NodeId => self.node_id(token),
            NodeIdPredicate => match token.ty {
                Type::Semicolon | Type::NodeClose | Type::Dot | Type::Close => {
                    self.fail(&[b"Expected predicate but got ", token.name()])
                }
                _ => self.read_predicate(token),
            },
            NodeTail => self.node_tail(token),
            PredicateAfterNode => match token.ty {
                Type::Dot | Type::Close => {
                    self.subject = NONE;
                    self.punctuation(token)
                }
                _ => self.read_predicate(token),
            },
            ListItem => self.list_item(token),
            ObjectLiteral => self.complete_object(token, false),
            ListLiteral => self.complete_object(token, true),
            SubjectLiteral => self.complete_term(token, Position::Subject),
            PredicateLiteral => self.complete_term(token, Position::Predicate),
            Direction => self.direction(token),
            FormulaTail => self.formula_tail(token),
            Punctuation => self.punctuation(token),
            QuadPunctuation => {
                if token.ty != Type::Dot {
                    return self.fail(&[b"Expected dot to follow quad"]);
                }
                Document
            }
            Prefix => {
                if token.ty != Type::PrefixName {
                    return self.fail(&[b"Expected prefix to follow @prefix"]);
                }
                self.prefix.clear();
                self.prefix.extend_from_slice(token.value);
                PrefixIri
            }
            PrefixIri => self.prefix_iri(token),
            Base => {
                if token.ty != Type::Iri || !self.resolve(token.value) || self.scratch.is_empty() {
                    return self.fail(&[b"Expected valid IRI to follow base declaration"]);
                }
                self.base = crate::iri::Base::new(&self.scratch);
                DeclarationEnd
            }
            Version => self.version(token),
            GraphLabel => match token.ty {
                Type::Iri | Type::Blank | Type::Prefixed => {
                    if self.read_subject(token) == Done {
                        return Done;
                    }
                    Graph
                }
                Type::NodeOpen => GraphNodeLabel,
                _ => self.fail(&[b"Invalid graph label"]),
            },
            GraphNodeLabel => {
                if token.ty != Type::NodeClose {
                    return self.fail(&[b"Invalid graph label"]);
                }
                self.subject = self.blank();
                Graph
            }
            DeclarationEnd => {
                let next = self.statement();
                if self.sparql_style {
                    self.sparql_style = false;
                    return self.read(next, token);
                }
                if token.ty != Type::Dot {
                    return self.fail(&[b"Expected declaration to end with a dot"]);
                }
                next
            }
            Quantifiers => self.quantifiers(token),
            QuantifiersEnd => {
                if token.ty == Type::Comma {
                    return Quantifiers;
                }
                if self.options.explicit_quantifiers {
                    let (rest, nil) = (self.named(Named::Rest), self.named(Named::Nil));
                    let graph = self.named(Named::Quantifiers);
                    self.emit(self.subject, rest, nil, graph);
                    self.subject = NONE;
                }
                self.read(self.after_object(), token)
            }
            Path => self.read_path(token),
            ForwardPath | BackwardPath => self.path_step(token, state == ForwardPath),
            TermTail => self.term_tail(token),
            TripleTailOrReifier => {
                if token.ty == Type::Tilde {
                    return Reifier;
                }
                self.triple_tail(token)
            }
            TripleTail => self.triple_tail(token),
            PredicateOrTripleEnd => {
                if token.ty == Type::Dot {
                    self.subject = NONE;
                    return self.punctuation(token);
                }
                self.read_predicate(token)
            }
            Reifier => {
                // Without a name, the reifier is a new blank node.
                if token.ty == Type::TripleClose {
                    return self.triple_tail(token);
                }
                match self.entity(token) {
                    Some(reifier) => {
                        self.reifier = reifier;
                        TripleTail
                    }
                    None => Done,
                }
            }
            Annotation => self.annotation(token),
            AnnotationReifier => match token.ty {
                Type::Iri
                | Type::Datatype
                | Type::Shorthand
                | Type::Prefixed
                | Type::Blank
                | Type::Variable => match self.entity(token) {
                    Some(reifier) => {
                        self.reifier = reifier;
                        AnnotationBlockOrReifier
                    }
                    None => Done,
                },
                _ => {
                    self.reifier = self.blank();
                    self.read(AnnotationBlockOrReifier, token)
                }
            },
            AnnotationBlockOrReifier => {
                if token.ty == Type::AnnotationOpen {
                    return self.annotation_block();
                }
                self.reify();
                self.annotation(token)
            }
            AnnotationEnd => self.annotation_end(token),
            Done => Done,
        }
    }

    /// A declaration, which starts the same in a document and in a formula.
    fn declaration(&mut self, token: &View, document: bool) -> Option<State> {
        let (state, sparql) = match token.ty {
            Type::Prefix => (State::Prefix, true),
            Type::AtPrefix => (State::Prefix, false),
            Type::Base => (State::Base, true),
            Type::AtBase => (State::Base, false),
            Type::Version if document => (State::Version, true),
            Type::AtVersion if document => (State::Version, false),
            _ => return None,
        };
        self.sparql_style |= sparql;
        Some(state)
    }

    fn document(&mut self, token: &View) -> State {
        if let Some(state) = self.declaration(token, true) {
            return state;
        }
        match token.ty {
            Type::Eof => {
                if self.graph != NONE {
                    return self.fail(&[b"Unclosed graph"]);
                }
                let prefixes = std::mem::take(&mut self.prefixes);
                for (name, iri) in &prefixes {
                    self.event(Event::LastPrefix, 0, name);
                    self.event(Event::LastIri, 0, iri);
                }
                self.event(Event::End, 0, b"");
                State::Done
            }
            Type::Open if self.options.named_graphs => {
                self.graph = DEFAULT_GRAPH;
                self.subject = NONE;
                State::Subject
            }
            Type::Open | Type::Graph if self.options.named_graphs => State::GraphLabel,
            Type::AtWord | Type::Directive if self.graph == NONE => {
                let name = token.value;
                let found = self.directives.iter().rposition(|directive| match name {
                    [b'@', name @ ..] => name == directive.to_ascii_lowercase(),
                    name => name == directive.to_ascii_uppercase(),
                });
                let Some(at) = found else {
                    return self.read_subject(token);
                };
                self.sparql_style = token.ty == Type::Directive;
                self.event(Event::Directive, at as u32, b"");
                State::DeclarationEnd
            }
            _ => self.read_subject(token),
        }
    }

    fn read_subject(&mut self, token: &View) -> State {
        self.predicate = NONE;
        // Any statement means that the formula around it is not empty.
        if token.ty != Type::Close {
            self.empty_formula = false;
        }
        let n3 = self.options.n3;
        match token.ty {
            Type::NodeOpen => {
                let graph = self.graph;
                self.subject = self.blank();
                self.enter(Scope::Node, graph, self.subject, NONE, NONE);
                State::NodeHead
            }
            Type::ListOpen => {
                let nil = self.named(Named::Nil);
                self.enter_list(nil, NONE, NONE)
            }
            Type::Open => {
                if !n3 {
                    return self.fail(&[b"Unexpected graph"]);
                }
                let outer = self.graph;
                self.graph = self.blank();
                self.enter(Scope::Formula, outer, self.graph, NONE, NONE);
                State::Formula
            }
            Type::Close => self.punctuation(token),
            Type::AtForSome | Type::AtForAll => {
                if !n3 {
                    return self.fail(&[b"Unexpected \"", token.name(), b"\""]);
                }
                self.subject = NONE;
                self.quantifier_is_blank = token.ty == Type::AtForSome;
                self.predicate = self.named(if self.quantifier_is_blank {
                    Named::ForSome
                } else {
                    Named::ForAll
                });
                State::Quantifiers
            }
            Type::Literal => {
                if !n3 {
                    return self.fail(&[b"Unexpected literal"]);
                }
                if token.plain == Plain::None {
                    self.start_literal(token);
                    return State::SubjectLiteral;
                }
                self.subject = self.plain_literal(token);
                self.path(State::PredicateOrGraph)
            }
            Type::TermOpen => {
                if !n3 {
                    return self.fail(&[b"Disallowed triple term as subject"]);
                }
                self.enter_triple(Scope::Term, NONE, NONE)
            }
            Type::TripleOpen => self.enter_triple(Scope::Triple, NONE, NONE),
            _ => {
                let Some(subject) = self.entity(token) else {
                    return State::Done;
                };
                self.subject = subject;
                if n3 {
                    self.path(State::PredicateOrGraph)
                } else {
                    State::PredicateOrGraph
                }
            }
        }
    }

    fn predicate_or_graph(&mut self, token: &View) -> State {
        if token.ty == Type::Open && self.options.named_graphs {
            self.graph = std::mem::replace(&mut self.subject, NONE);
            return State::Subject;
        }
        self.read_predicate(token)
    }

    fn read_predicate(&mut self, token: &View) -> State {
        let n3 = self.options.n3;
        let mut path = false;
        match token.ty {
            Type::Inverse | Type::Abbreviation => {
                if token.ty == Type::Inverse {
                    self.inverse = true;
                }
                self.predicate = self.named(match token.value {
                    b"a" => Named::Type,
                    b"=" => Named::SameAs,
                    b">" => Named::Implies,
                    _ => Named::ImpliedBy,
                });
            }
            Type::Has => return State::PredicateAfterVerb,
            Type::Is => {
                self.inverse = true;
                self.expect_of = true;
                return State::PredicateAfterVerb;
            }
            Type::InversePredicate => {
                self.inverse = true;
                return State::PredicateAfterVerb;
            }
            Type::AnnotationClose => {
                // The block is empty or ends with a semicolon.
                self.subject = NONE;
                return self.annotation_end(token);
            }
            Type::Dot | Type::NodeClose | Type::Close => {
                // In N3, a subject such as a path can be a statement.
                if self.predicate == NONE && !n3 {
                    return self.unexpected(token);
                }
                self.subject = NONE;
                return if token.ty == Type::NodeClose {
                    self.node_tail(token)
                } else {
                    self.punctuation(token)
                };
            }
            Type::Semicolon => {
                return if self.predicate == NONE {
                    self.fail(&[b"Expected predicate but got ;"])
                } else {
                    State::Predicate
                };
            }
            Type::Literal => {
                if !n3 {
                    return self.fail(&[b"Unexpected literal"]);
                }
                if token.plain == Plain::None {
                    self.start_literal(token);
                    return State::PredicateLiteral;
                }
                self.predicate = self.plain_literal(token);
                path = true;
            }
            Type::ListOpen if n3 => {
                let nil = self.named(Named::Nil);
                return self.enter_list(self.subject, nil, NONE);
            }
            Type::NodeOpen => {
                if !n3 {
                    return self.fail(&[b"Disallowed blank node as predicate"]);
                }
                let node = self.blank();
                self.enter(Scope::Node, self.graph, self.subject, node, NONE);
                self.subject = node;
                return State::NodeHead;
            }
            Type::Open if n3 => {
                let outer = self.graph;
                let subject = self.subject;
                self.graph = self.blank();
                self.enter(Scope::Formula, outer, subject, self.graph, NONE);
                return State::Subject;
            }
            Type::Blank if !n3 => return self.fail(&[b"Disallowed blank node as predicate"]),
            _ => {
                let Some(predicate) = self.entity(token) else {
                    return State::Done;
                };
                self.predicate = predicate;
                path = n3;
            }
        }
        self.annotated = true;
        if path {
            self.path_at(State::Object, Position::Predicate)
        } else {
            State::Object
        }
    }

    fn read_object(&mut self, token: &View) -> State {
        if self.expect_of {
            if token.ty != Type::Of {
                return self.fail(&[b"Expected of but got ", token.name()]);
            }
            self.expect_of = false;
            return State::Object;
        }
        let n3 = self.options.n3;
        match token.ty {
            Type::Literal => {
                if token.plain == Plain::None {
                    self.start_literal(token);
                    return State::ObjectLiteral;
                }
                self.object = self.plain_literal(token);
            }
            Type::NodeOpen => {
                let node = self.blank();
                self.enter(Scope::Node, self.graph, self.subject, self.predicate, node);
                self.subject = node;
                return State::NodeHead;
            }
            Type::ListOpen => {
                let nil = self.named(Named::Nil);
                return self.enter_list(self.subject, self.predicate, nil);
            }
            Type::Open => {
                if !n3 {
                    return self.fail(&[b"Unexpected graph"]);
                }
                let outer = self.graph;
                let subject = self.subject;
                self.graph = self.blank();
                self.enter(Scope::Formula, outer, subject, self.predicate, self.graph);
                return State::Formula;
            }
            Type::TermOpen => return self.enter_triple(Scope::Term, self.subject, self.predicate),
            Type::TripleOpen => {
                return self.enter_triple(Scope::Triple, self.subject, self.predicate)
            }
            _ => {
                let Some(object) = self.entity(token) else {
                    return State::Done;
                };
                self.object = object;
            }
        }
        let after = self.after_object();
        if n3 {
            self.path(after)
        } else {
            after
        }
    }

    fn node_head(&mut self, token: &View) -> State {
        if token.ty == Type::NodeClose {
            self.subject = NONE;
            return self.node_tail(token);
        }
        let outer = self.stack.len().checked_sub(2);
        if outer.is_some_and(|at| self.stack[at].scope == Scope::Triple) {
            return self.fail(&[b"Unexpected compound blank node expression in reified triple"]);
        }
        if token.ty == Type::Id {
            return State::NodeId;
        }
        self.predicate = NONE;
        self.read_predicate(token)
    }

    /// The IRI that a property list has in place of a blank node.
    fn node_id(&mut self, token: &View) -> State {
        let Some(iri) = self.entity(token) else {
            return State::Done;
        };
        if !matches!(self.terms.kind(iri), Kind::Iri | Kind::Joined) {
            return self.fail(&[b"Expected IRI after id but got ", token.name()]);
        }
        let node = std::mem::replace(&mut self.subject, iri);
        if let Some(context) = self.stack.last_mut() {
            for term in [
                &mut context.subject,
                &mut context.predicate,
                &mut context.object,
            ] {
                if *term == node {
                    *term = iri;
                }
            }
        }
        self.predicate = NONE;
        State::NodeIdPredicate
    }

    fn node_tail(&mut self, token: &View) -> State {
        if token.ty != Type::NodeClose {
            return self.node_punctuation(token);
        }
        if self.subject != NONE {
            self.emit_current(self.graph);
        }
        let empty = self.predicate == NONE;
        if !self.leave(Scope::Node) {
            return self.unexpected(token);
        }
        if self.object != NONE {
            self.after_object()
        } else if self.predicate != NONE {
            self.path_at(State::Object, Position::Predicate)
        } else if empty {
            // An empty node can be the label of a graph.
            State::PredicateOrGraph
        } else {
            State::PredicateAfterNode
        }
    }

    fn list_item(&mut self, token: &View) -> State {
        let previous = self.subject;
        let parent = self.stack.len() - 1;
        let n3 = self.options.n3;
        let first = self.named(Named::First);
        let rest = self.named(Named::Rest);
        let nil = self.named(Named::Nil);
        let (mut item, mut list, mut next) = (NONE, NONE, State::ListItem);
        match token.ty {
            Type::NodeOpen => {
                list = self.blank();
                item = self.blank();
                self.enter(Scope::Node, self.graph, list, first, item);
                self.subject = item;
                next = State::NodeHead;
            }
            Type::ListOpen => {
                list = self.blank();
                self.enter(Scope::List, self.graph, list, first, nil);
                self.subject = NONE;
            }
            Type::ListClose => {
                if !self.leave(Scope::List) {
                    return self.unexpected(token);
                }
                // A list in a list is an item of the outer one.
                if self.scope() == Some(Scope::List) {
                    if n3 {
                        // The list can be the start of a path, so end it before that.
                        if previous != NONE {
                            self.emit(previous, rest, nil, self.graph);
                        }
                        self.enter(
                            Scope::Item,
                            self.graph,
                            self.subject,
                            self.predicate,
                            self.object,
                        );
                        self.subject = self.object;
                        self.predicate = NONE;
                        return self.path(State::ListItem);
                    }
                    self.emit(self.subject, self.predicate, self.object, self.graph);
                }
                let empty;
                if self.predicate == NONE {
                    next = if n3 {
                        self.path(State::Predicate)
                    } else {
                        State::Predicate
                    };
                    empty = self.subject == nil;
                } else if self.object == NONE {
                    next = self.path_at(State::Object, Position::Predicate);
                    empty = self.predicate == nil;
                } else {
                    next = self.after_object();
                    if n3 {
                        next = self.path(next);
                    }
                    empty = self.object == nil;
                }
                if empty {
                    return next;
                }
                list = nil;
            }
            Type::Literal => {
                if token.plain == Plain::None {
                    self.start_literal(token);
                    next = State::ListLiteral;
                } else {
                    item = self.plain_literal(token);
                    next = self.after_object();
                }
            }
            Type::Open => {
                if !n3 {
                    return self.fail(&[b"Unexpected graph"]);
                }
                // The formula is an item of the list in the graph around it.
                list = self.blank();
                item = self.blank();
                if previous != NONE {
                    self.emit(previous, rest, list, self.graph);
                } else if self.stack[parent].predicate == NONE {
                    self.stack[parent].subject = list;
                } else {
                    self.stack[parent].object = list;
                }
                self.emit(list, first, item, self.graph);
                let outer = std::mem::replace(&mut self.graph, item);
                self.enter(Scope::Formula, outer, list, first, item);
                self.subject = NONE;
                return State::Formula;
            }
            Type::TermOpen | Type::TripleOpen => {
                let scope = if token.ty == Type::TermOpen {
                    Scope::Term
                } else {
                    Scope::Triple
                };
                next = self.enter_triple(scope, NONE, NONE);
                if next == State::Done {
                    return next;
                }
            }
            _ => match self.entity(token) {
                Some(entity) => item = entity,
                None => return State::Done,
            },
        }

        if list == NONE {
            list = self.blank();
            self.subject = list;
        }
        // The triple is an item of this list, which its context has as the subject.
        if matches!(token.ty, Type::TermOpen | Type::TripleOpen) {
            if let Some(context) = self.stack.last_mut() {
                context.subject = list;
            }
        }
        if previous != NONE {
            self.emit(previous, rest, list, self.graph);
        } else if let Some(parent) = self.stack.get_mut(parent) {
            // The first item: the list has its place in the statement around it.
            if parent.predicate == NONE {
                parent.subject = list;
            } else if parent.object == NONE {
                parent.predicate = list;
            } else {
                parent.object = list;
            }
        }
        if item != NONE {
            let can_start_path = matches!(
                token.ty,
                Type::Iri | Type::Prefixed | Type::Variable | Type::Blank | Type::Literal
            );
            if n3 && can_start_path {
                self.enter(Scope::Item, self.graph, list, first, item);
                self.subject = item;
                self.predicate = NONE;
                return self.path(State::ListItem);
            }
            self.emit(list, first, item, self.graph);
        }
        next
    }

    /// Completes a string with the datatype or language that may follow it. The first part of
    /// the result is the literal, the second one whether the token belongs to it, and the third
    /// one whether a direction can still follow.
    fn complete(&mut self, token: &View, position: Position) -> Option<(u32, bool, bool)> {
        match token.ty {
            Type::Shorthand | Type::Datatype => {
                let datatype = self.entity(token)?;
                let datatype = self.iri_text(datatype);
                if matches!(
                    datatype.strip_prefix(RDF.as_bytes()),
                    Some(b"langString" | b"dirLangString")
                ) {
                    self.fail(&[
                        b"Detected illegal (directional) languaged-tagged string with explicit datatype",
                    ]);
                    return None;
                }
                Some((self.typed_literal(&datatype), true, false))
            }
            Type::Language => {
                if token.value.split(|&b| b == b'-').any(|part| part.len() > 8) {
                    self.fail(&[b"Detected language tag with subtag longer than 8 characters"]);
                    return None;
                }
                self.literal.push(b'@');
                self.literal.extend_from_slice(token.value);
                if !self.options.keep_case {
                    let start = self.literal.len() - token.value.len();
                    self.literal[start..].make_ascii_lowercase();
                }
                self.literal_position = position;
                let literal = self.terms.intern(Kind::Literal, &self.literal);
                Some((literal, true, true))
            }
            _ => Some((self.typed_literal(b""), false, false)),
        }
    }

    fn direction(&mut self, token: &View) -> State {
        let with_direction = token.ty == Type::Direction;
        if with_direction {
            self.literal.extend_from_slice(b"--");
            self.literal.extend_from_slice(token.value);
            let literal = self.terms.intern(Kind::Literal, &self.literal);
            match self.literal_position {
                Position::Subject => self.subject = literal,
                Position::Predicate => self.predicate = literal,
                Position::Object => self.object = literal,
            }
        }
        let token = (!with_direction).then_some(token);
        match self.literal_position {
            Position::Object => self.after_object_literal(token, self.literal_in_list),
            position => self.after_term_literal(token, position),
        }
    }

    fn complete_object(&mut self, token: &View, in_list: bool) -> State {
        let Some((literal, used, more)) = self.complete(token, Position::Object) else {
            return State::Done;
        };
        self.object = literal;
        if more {
            self.literal_in_list = in_list;
            return State::Direction;
        }
        self.after_object_literal((!used).then_some(token), in_list)
    }

    /// Goes on after a string as object or list item, with the token if it isn't part of it.
    fn after_object_literal(&mut self, token: Option<&View>, in_list: bool) -> State {
        let path = token.is_none_or(|token| matches!(token.ty, Type::Path | Type::Caret));
        if self.options.n3 && path {
            let after = if in_list {
                // The item is written after its path.
                let first = self.named(Named::First);
                self.enter(Scope::Item, self.graph, self.subject, first, self.object);
                self.subject = self.object;
                self.predicate = NONE;
                State::ListItem
            } else {
                self.after_object()
            };
            let state = self.path(after);
            return self.go_on(state, token);
        }
        if in_list {
            let first = self.named(Named::First);
            self.emit(self.subject, first, self.object, self.graph);
        }
        self.go_on(self.after_object(), token)
    }

    /// Reads the token in the state, unless it was part of what came before.
    fn go_on(&mut self, state: State, token: Option<&View>) -> State {
        match token {
            Some(token) => self.read(state, token),
            None => state,
        }
    }

    fn complete_term(&mut self, token: &View, position: Position) -> State {
        let Some((literal, used, more)) = self.complete(token, position) else {
            return State::Done;
        };
        if position == Position::Subject {
            self.subject = literal;
        } else {
            self.predicate = literal;
            self.annotated = true;
        }
        if more {
            self.literal_in_list = false;
            return State::Direction;
        }
        self.after_term_literal((!used).then_some(token), position)
    }

    /// Goes on after a string as subject or predicate, which only N3 has.
    fn after_term_literal(&mut self, token: Option<&View>, position: Position) -> State {
        let next = if position == Position::Subject {
            State::PredicateOrGraph
        } else {
            State::Object
        };
        let path = token.is_none_or(|token| matches!(token.ty, Type::Path | Type::Caret));
        let state = if path {
            self.path_at(next, position)
        } else {
            next
        };
        self.go_on(state, token)
    }

    fn formula_tail(&mut self, token: &View) -> State {
        if token.ty != Type::Close {
            return self.punctuation(token);
        }
        if self.subject != NONE {
            self.emit_current(self.graph);
        }
        let (formula, empty) = (self.graph, self.empty_formula);
        if !self.leave(Scope::Formula) {
            return self.unexpected(token);
        }
        if empty && self.options.empty_formula_as_true {
            self.literal.clear();
            self.literal.extend_from_slice(b"\"true\"");
            let yes = self.typed_literal(Plain::Boolean.datatype());
            if self.subject == formula {
                self.subject = yes;
            } else if self.predicate == formula {
                self.predicate = yes;
            } else {
                self.object = yes;
            }
        }
        if self.object != NONE {
            self.path_at(self.after_object(), Position::Object)
        } else if self.predicate != NONE {
            self.path_at(State::Object, Position::Predicate)
        } else {
            self.path_at(State::Predicate, Position::Subject)
        }
    }

    fn punctuation_error(&mut self) -> State {
        let object = if self.object == NONE { 0 } else { self.object };
        // JavaScript adds the object, because it knows the names of all blank nodes.
        self.event(Event::Error, object, b"Expected punctuation to follow ");
        State::Done
    }

    fn punctuation(&mut self, token: &View) -> State {
        let subject = self.subject;
        let mut graph = self.graph;
        let inverse = self.inverse;
        let next = match token.ty {
            Type::Close | Type::Dot => {
                if token.ty == Type::Close {
                    if self.graph == NONE {
                        return self.fail(&[b"Unexpected graph closing"]);
                    }
                    if self.options.n3 {
                        return self.formula_tail(token);
                    }
                    self.graph = NONE;
                }
                self.triple = NONE;
                self.statement()
            }
            Type::Semicolon => State::Predicate,
            Type::Comma => State::Object,
            Type::Tilde | Type::AnnotationOpen => return self.annotation_start(token),
            Type::AnnotationClose => return self.fail(&[b"Unexpected annotation syntax closing"]),
            _ => {
                // In N-Quads, the graph follows the object.
                if !self.options.quads || self.graph != NONE {
                    return self.punctuation_error();
                }
                match self.entity(token) {
                    Some(label) => graph = label,
                    None => return State::Done,
                }
                State::QuadPunctuation
            }
        };
        if subject != NONE {
            self.inverse = inverse;
            self.emit_current(graph);
        }
        if matches!(token.ty, Type::Close | Type::Dot) {
            self.subject = NONE;
        }
        if matches!(token.ty, Type::Close | Type::Dot | Type::Semicolon) {
            self.inverse = false;
        }
        next
    }

    fn node_punctuation(&mut self, token: &View) -> State {
        let next = match token.ty {
            Type::Semicolon => State::Predicate,
            Type::Comma => State::Object,
            Type::Tilde | Type::AnnotationOpen => return self.annotation_start(token),
            Type::AnnotationClose => return self.fail(&[b"Unexpected annotation syntax closing"]),
            _ => return self.punctuation_error(),
        };
        self.emit_current(self.graph);
        if token.ty == Type::Semicolon {
            self.inverse = false;
        }
        next
    }

    fn prefix_iri(&mut self, token: &View) -> State {
        let name = std::mem::take(&mut self.prefix);
        if token.ty != Type::Iri {
            return self.fail(&[b"Expected IRI to follow prefix \"", &name, b":\""]);
        }
        let Some(iri) = self.entity(token) else {
            return State::Done;
        };
        if let Some(changes) = &mut self.prefix_changes {
            let old = self.prefixes.iter().find(|(other, _)| *other == name);
            changes.push((name.clone(), old.map(|(_, iri)| iri.clone())));
        }
        let text = self.iri_text(iri);
        self.declare(&name, text);
        self.event(Event::Prefix, iri, &name);
        State::DeclarationEnd
    }

    fn is_version(&self, version: &[u8]) -> bool {
        self.options.any_version || matches!(version, b"1.2" | b"1.2-basic" | b"1.1")
    }

    fn version(&mut self, token: &View) -> State {
        if token.ty != Type::Literal {
            return self.fail(&[b"Expected literal to follow version declaration"]);
        }
        if token.plain != Plain::None || token.triple_quoted {
            return self.fail(&[b"Version declarations must use single quotes"]);
        }
        self.event(Event::Version, 0, token.value);
        if !self.is_version(token.value) {
            return self.fail(&[b"Detected unsupported version: \"", token.value, b"\""]);
        }
        State::DeclarationEnd
    }

    fn quantifiers(&mut self, token: &View) -> State {
        if !matches!(token.ty, Type::Iri | Type::Prefixed) {
            return self.unexpected(token);
        }
        let Some(entity) = self.plain_entity(token) else {
            return State::Done;
        };
        if self.options.explicit_quantifiers {
            let graph = self.named(Named::Quantifiers);
            let node = self.blank();
            if self.subject == NONE {
                let about = if self.graph == NONE {
                    DEFAULT_GRAPH
                } else {
                    self.graph
                };
                self.emit(about, self.predicate, node, graph);
            } else {
                let rest = self.named(Named::Rest);
                self.emit(self.subject, rest, node, graph);
            }
            self.subject = node;
            let first = self.named(Named::First);
            self.emit(node, first, entity, graph);
        } else {
            let replacement = self.fresh(if self.quantifier_is_blank {
                Kind::Fresh
            } else {
                Kind::FreshVariable
            });
            self.quantified.push((entity, replacement));
        }
        State::QuantifiersEnd
    }

    fn read_path(&mut self, token: &View) -> State {
        match token.ty {
            Type::Path => State::ForwardPath,
            Type::Caret => State::BackwardPath,
            _ => {
                let after = self.after_path;
                // The item of a list is what is left after its path.
                if self.scope() == Some(Scope::Item) {
                    let item = self.subject;
                    self.leave(Scope::Item);
                    let first = self.named(Named::First);
                    self.emit(self.subject, first, item, self.graph);
                }
                self.read(after, token)
            }
        }
    }

    fn path_step(&mut self, token: &View, forward: bool) -> State {
        let node = self.blank();
        let Some(predicate) = self.entity(token) else {
            return State::Done;
        };
        // The node replaces the term that the path starts from.
        let place = match self.path_position {
            Position::Subject => &mut self.subject,
            Position::Predicate => &mut self.predicate,
            Position::Object => &mut self.object,
        };
        let start = std::mem::replace(place, node);
        if forward {
            self.emit(start, predicate, node, self.graph);
        } else {
            self.emit(node, predicate, start, self.graph);
        }
        State::Path
    }

    fn term_tail(&mut self, token: &View) -> State {
        if token.ty != Type::TermClose {
            return self.fail(&[b"Expected )>> but got ", token.name()]);
        }
        let term = self.quad_term(self.graph);
        self.leave(Scope::Term);
        self.depth -= 1;
        if self.scope() == Some(Scope::List) {
            let first = self.named(Named::First);
            self.emit(self.subject, first, term, self.graph);
            return self.after_object();
        }
        if self.subject == NONE {
            self.subject = term;
            State::Predicate
        } else {
            self.object = term;
            self.after_object()
        }
    }

    fn triple_tail(&mut self, token: &View) -> State {
        if token.ty != Type::TripleClose {
            return self.fail(&[b"Expected >> but got ", token.name()]);
        }
        self.triple = NONE;
        let reifier = self.reify();
        self.leave(Scope::Triple);
        self.depth -= 1;
        if self.scope() == Some(Scope::List) {
            let first = self.named(Named::First);
            self.emit(self.subject, first, reifier, self.graph);
            return self.after_object();
        }
        if self.subject == NONE {
            self.subject = reifier;
            State::PredicateOrTripleEnd
        } else {
            self.object = reifier;
            self.after_object()
        }
    }

    /// Says which triple the reifier is about.
    fn reify(&mut self) -> u32 {
        let outer = self.stack.last().map_or(NONE, |context| context.graph);
        let reifier = match std::mem::replace(&mut self.reifier, NONE) {
            NONE => self.blank(),
            reifier => reifier,
        };
        if self.triple == NONE {
            self.triple = self.quad_term(NONE);
        }
        let reifies = self.named(Named::Reifies);
        let graph = if matches!(outer, NONE | DEFAULT_GRAPH) {
            self.graph
        } else {
            outer
        };
        self.emit(reifier, reifies, self.triple, graph);
        reifier
    }

    fn annotation_start(&mut self, token: &View) -> State {
        self.emit_current(self.graph);
        self.triple = NONE;
        self.annotation(token)
    }

    fn annotation(&mut self, token: &View) -> State {
        match token.ty {
            Type::Tilde => return State::AnnotationReifier,
            Type::AnnotationOpen => return self.annotation_block(),
            _ => {}
        }
        self.triple = NONE;
        match token.ty {
            Type::Semicolon => {
                self.inverse = false;
                State::Predicate
            }
            Type::Comma => State::Object,
            _ => {
                // The quad was written when its annotation started.
                self.subject = NONE;
                self.read(self.after_object(), token)
            }
        }
    }

    fn annotation_block(&mut self) -> State {
        let reifier = self.reify();
        self.enter(
            Scope::Annotation,
            self.graph,
            self.subject,
            self.predicate,
            self.object,
        );
        if let Some(context) = self.stack.last_mut() {
            context.triple = self.triple;
        }
        self.subject = reifier;
        self.predicate = NONE;
        self.object = NONE;
        self.triple = NONE;
        self.inverse = false;
        self.annotated = false;
        State::Predicate
    }

    fn annotation_end(&mut self, token: &View) -> State {
        if token.ty != Type::AnnotationClose {
            return self.node_punctuation(token);
        }
        if self.scope() != Some(Scope::Annotation) {
            return self.fail(&[b"Unexpected annotation syntax closing"]);
        }
        if !self.annotated {
            return self.fail(&[b"Annotation block can not be empty"]);
        }
        if self.subject != NONE {
            self.emit_current(self.graph);
        }
        let triple = self.stack.last().map_or(NONE, |context| context.triple);
        self.leave(Scope::Annotation);
        self.triple = triple;
        State::Annotation
    }
}

/// Brings a term of the old table into the new one.
fn carry(old: &Terms, new: &mut Terms, carried: &mut Vec<u32>, term: u32) -> u32 {
    if matches!(term, NONE | DEFAULT_GRAPH) {
        return term;
    }
    let id = if old.kind(term) == Kind::Triple {
        let parts = old.triple(term).map(|part| carry(old, new, carried, part));
        new.intern_triple(parts)
    } else {
        new.intern(old.kind(term), old.text(term))
    };
    if id as usize == carried.len() {
        carried.push(term);
    }
    id
}

fn push_number(out: &mut Vec<u8>, mut number: u32) {
    let start = out.len();
    loop {
        out.push(b'0' + (number % 10) as u8);
        number /= 10;
        if number == 0 {
            break;
        }
    }
    out[start..].reverse();
}
