//! Questions in plain language over one RDF graph, for the browser: [`sparq_nlq`] writes the
//! prompt and checks the reply, the page talks to the model.
//!
//! The page hands [`Questions::ask`] a function that sends a prompt to a model and gives back its
//! reply. So the address of the model and its key never enter this module. The checked query is
//! returned and not run.
#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use oxrdf::NamedNode;
use serde::Serialize;
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_nlq::guard::printable;
use sparq_nlq::{Llm, Nlq, NlqConfig, Turn};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, JsFuture};

/// The replies so far. [`Nlq`] wants an answer at once and the page answers later, so the
/// conversation is replayed from its start after each reply, up to the first prompt without one.
#[derive(Default)]
struct Replies {
    given: RefCell<Vec<String>>,
    read: Cell<usize>,
    open_prompt: RefCell<Option<String>>,
}

impl Llm for Replies {
    fn complete(&self, prompt: &str) -> Result<String, String> {
        let i = self.read.replace(self.read.get() + 1);
        self.given.borrow().get(i).cloned().ok_or_else(|| {
            self.open_prompt.replace(Some(prompt.to_owned()));
            "the model has not replied yet".into()
        })
    }
}

#[derive(Debug, Serialize)]
struct Round {
    prompt: String,
    reply: String,
    /// Why the query of this reply was refused.
    problem: Option<String>,
}

#[derive(Debug, Serialize)]
struct Outcome {
    /// The checked query, or the last one when all were refused.
    sparql: Option<String>,
    error: Option<String>,
    rounds: Vec<Round>,
}

enum Step {
    Send(String),
    Done(Outcome),
}

struct Conversation<'g> {
    nlq: Nlq<'g>,
    replies: Rc<Replies>,
    question: String,
    graph_name: Option<NamedNode>,
}

impl<'g> Conversation<'g> {
    fn new(graph: &'g Graph, question: &str, graph_name: Option<NamedNode>) -> Self {
        let replies = Rc::new(Replies::default());
        let config = NlqConfig {
            // The model sees classes and predicates. These add the names and values in the question.
            link_entities: true,
            link_values: true,
            check_dictionary: true,
            // One for a syntax error and one for an unknown term.
            max_repair_rounds: 2,
            ..NlqConfig::default()
        };
        Self {
            nlq: Nlq::with_config(graph, Box::new(replies.clone()), config),
            replies,
            question: question.to_owned(),
            graph_name,
        }
    }

    fn step(&self) -> Step {
        self.replies.read.set(0);
        let (sparql, error, turns) = match self.nlq.translate(&self.question) {
            Ok(query) => (Some(query.sparql), None, query.transcript),
            Err(e) => {
                if let Some(prompt) = self.replies.open_prompt.take() {
                    return Step::Send(prompt);
                }
                let last = e.transcript.iter().rev().find_map(|t| t.sparql.clone());
                (last, Some(e.message), e.transcript)
            }
        };
        let sparql = sparql.map(|query| match &self.graph_name {
            Some(name) if error.is_none() => read_only_from(&query, name),
            _ => query,
        });
        Step::Done(Outcome {
            sparql: sparql.as_deref().map(printable),
            error: error.as_deref().map(printable),
            rounds: turns.into_iter().map(round).collect(),
        })
    }

    fn reply(&self, text: String) {
        self.replies.given.borrow_mut().push(text);
    }
}

fn round(turn: Turn) -> Round {
    Round {
        problem: turn.outcome.problem().as_deref().map(printable),
        prompt: turn.prompt,
        reply: printable(&turn.completion),
    }
}

/// `sparql` with a `FROM` clause for `graph`. The model is not told that its data are a named
/// graph. A query that names a dataset itself stays as it is.
fn read_only_from(sparql: &str, graph: &NamedNode) -> String {
    let parse = |text: &str| SparqlParser::new().parse_query(text).ok();
    let Some(mut query) = parse(sparql).filter(|q| q.dataset().is_none()) else {
        return sparql.to_owned();
    };
    if let Some(at) = where_clause(sparql) {
        let (head, body) = sparql.split_at(at);
        let space = if head.ends_with(char::is_whitespace) {
            ""
        } else {
            " "
        };
        let text = format!("{head}{space}FROM {graph}\n{body}");
        if let Some(new) = parse(&text) {
            if new.dataset().is_some_and(|d| d.default == [graph.clone()]) {
                return text;
            }
        }
    }
    let (Query::Select { dataset, .. }
    | Query::Ask { dataset, .. }
    | Query::Construct { dataset, .. }
    | Query::Describe { dataset, .. }) = &mut query;
    *dataset = Some(spargebra::algebra::QueryDataset {
        default: vec![graph.clone()],
        named: None,
    });
    query.to_string()
}

/// Where the `WHERE` clause starts: at the word, or at the brace when the word is left out.
fn where_clause(sparql: &str) -> Option<usize> {
    let mut depth = 0;
    let mut word = None;
    let mut at = 0;
    while let Some(c) = sparql[at..].chars().next() {
        let rest = &sparql[at..];
        let length = match c {
            '#' => rest.find(['\n', '\r']).unwrap_or(rest.len()),
            '"' | '\'' => string_length(rest, c),
            '<' => iri_length(rest),
            _ if c.is_alphanumeric() || matches!(c, '_' | '?' | '$' | ':') => {
                let end = rest.find(|c: char| !(c.is_alphanumeric() || "_?$:-.".contains(c)));
                end.unwrap_or(rest.len())
            }
            _ => c.len_utf8(),
        };
        match c {
            '{' if depth == 0 => return Some(word.unwrap_or(at)),
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        // Only white space and comments may stand between the word and its brace.
        if rest[..length].eq_ignore_ascii_case("where") {
            word = Some(at);
        } else if !c.is_whitespace() && c != '#' {
            word = None;
        }
        at += length;
    }
    None
}

fn string_length(text: &str, quote: char) -> usize {
    let long: String = [quote; 3].iter().collect();
    let end = if text.starts_with(&long) {
        long
    } else {
        quote.to_string()
    };
    let mut at = end.len();
    while let Some(c) = text[at..].chars().next() {
        if text[at..].starts_with(&end) {
            return at + end.len();
        }
        at += c.len_utf8();
        if c == '\\' {
            at += text[at..].chars().next().map_or(0, char::len_utf8);
        }
    }
    text.len()
}

/// The length of an IRI, or 1 for the operator `<`.
fn iri_length(text: &str) -> usize {
    match text[1..].find(|c: char| c <= ' ' || "<>\"{}|^`\\".contains(c)) {
        Some(end) if text[1 + end..].starts_with('>') => end + 2,
        _ => 1,
    }
}

fn graph_name(name: Option<String>) -> Result<Option<NamedNode>, String> {
    name.map(NamedNode::new)
        .transpose()
        .map_err(|e| format!("not a graph name: {e}"))
}

/// One RDF graph that can be asked questions. It holds wasm memory until `free()`.
///
/// ```js
/// const data = new Questions(ntriples, "ntriples");
/// const { sparql, error, rounds } = JSON.parse(
///   await data.ask("Who works at Acme?", async (prompt) => await myModel(prompt)),
/// );
/// data.free();
/// ```
#[wasm_bindgen]
pub struct Questions {
    graph: Rc<Graph>,
    name: Option<NamedNode>,
}

#[wasm_bindgen]
impl Questions {
    /// Reads `data` (`"ntriples"`, `"turtle"`, `"nquads"` or `"trig"`, the last two as one graph).
    /// With `graph`, its name in the store, the queries get a `FROM` clause for it.
    #[wasm_bindgen(constructor)]
    pub fn new(data: &str, format: &str, graph: Option<String>) -> Result<Questions, JsError> {
        Self::load(data, format, graph).map_err(|e| JsError::new(&e))
    }

    /// The text that [`Self::ask`] would send first: the rules, a summary of the data with sample
    /// values, names from the data that the question mentions, and the question.
    pub fn prompt(&self, question: &str) -> Result<String, JsError> {
        match Conversation::new(&self.graph, question, None).step() {
            Step::Send(prompt) => Ok(prompt),
            Step::Done(outcome) => Err(JsError::new(&outcome.error.unwrap_or_default())),
        }
    }

    /// Sends prompts through `complete` until the model has written a query that passes the
    /// checks, at most three. Gives JSON `{"sparql", "error", "rounds": [{"prompt", "reply",
    /// "problem"}]}`; `error` is null for a query that passed. Rejects with what `complete`
    /// rejects with. No query is run.
    #[wasm_bindgen(unchecked_return_type = "Promise<string>")]
    pub fn ask(
        &self,
        question: String,
        #[wasm_bindgen(unchecked_param_type = "(prompt: string) => Promise<string>")]
        complete: js_sys::Function,
    ) -> js_sys::Promise {
        let (graph, name) = (self.graph.clone(), self.name.clone());
        future_to_promise(async move {
            let conversation = Conversation::new(&graph, &question, name);
            loop {
                match conversation.step() {
                    Step::Done(outcome) => {
                        let json = serde_json::to_string(&outcome);
                        return json
                            .map(JsValue::from)
                            .map_err(|e| JsError::new(&e.to_string()).into());
                    }
                    Step::Send(prompt) => {
                        let sent = complete.call1(&JsValue::NULL, &JsValue::from(prompt))?;
                        let reply = JsFuture::from(js_sys::Promise::resolve(&sent)).await?;
                        let text = reply.as_string();
                        conversation
                            .reply(text.ok_or_else(|| JsError::new("the reply is not text"))?);
                    }
                }
            }
        })
    }
}

impl Questions {
    fn load(data: &str, format: &str, graph: Option<String>) -> Result<Self, String> {
        Ok(Self {
            name: graph_name(graph)?,
            graph: Rc::new(Graph::load_str(data, format)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = r#"
        @prefix ex: <http://example.org/> .
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        ex:ada a ex:Person ; rdfs:label "Ada" ; ex:worksAt ex:acme .
        ex:bob a ex:Person ; rdfs:label "Bob" ; ex:worksAt ex:acme .
        ex:acme a ex:Company ; rdfs:label "Acme" ."#;
    const QUESTION: &str = "Who works at Acme?";

    fn sent(step: Step) -> String {
        match step {
            Step::Send(prompt) => prompt,
            Step::Done(outcome) => panic!("no prompt: {outcome:?}"),
        }
    }

    fn done(step: Step) -> Outcome {
        match step {
            Step::Done(outcome) => outcome,
            Step::Send(prompt) => panic!("one more prompt: {prompt}"),
        }
    }

    fn fenced(query: &str) -> String {
        format!("```sparql\n{query}\n```")
    }

    fn worker(predicate: &str) -> String {
        format!(
            "PREFIX ex: <http://example.org/>\nSELECT ?who WHERE {{ ?who ex:{predicate} ex:acme }}"
        )
    }

    /// Reply by reply, the same prompts and the same result as `Nlq::translate` in one go.
    #[test]
    fn a_conversation_in_steps_is_the_conversation_in_one_go() {
        struct Recorded(RefCell<Vec<String>>, RefCell<Vec<String>>);
        impl Llm for Recorded {
            fn complete(&self, prompt: &str) -> Result<String, String> {
                self.1.borrow_mut().push(prompt.to_owned());
                Ok(self.0.borrow_mut().remove(0))
            }
        }
        let graph = Graph::load_str(DATA, "turtle").unwrap();
        let replies = [
            "SELECT ?who WHERE {".to_owned(),
            worker("employer"),
            worker("worksAt"),
        ];
        let replies = replies.map(|query| fenced(&query));

        let conversation = Conversation::new(&graph, QUESTION, None);
        let mut prompts = Vec::new();
        for reply in &replies {
            prompts.push(sent(conversation.step()));
            conversation.reply(reply.clone());
        }
        let outcome = done(conversation.step());

        let recorded = Rc::new(Recorded(replies.to_vec().into(), RefCell::default()));
        let config = NlqConfig {
            link_entities: true,
            link_values: true,
            check_dictionary: true,
            max_repair_rounds: 2,
            ..NlqConfig::default()
        };
        let whole = Nlq::with_config(&graph, Box::new(recorded.clone()), config);
        let translation = whole.translate(QUESTION).unwrap();
        assert_eq!(prompts, *recorded.1.borrow());
        assert_eq!(outcome.sparql, Some(translation.sparql));
        assert_eq!(outcome.error, None);

        assert!(
            prompts[0].contains("<http://example.org/acme>"),
            "{}",
            prompts[0]
        );
        assert!(prompts[1].contains("Your previous query failed"));
        assert!(prompts[2].contains("http://example.org/employer"));
        let problems: Vec<_> = outcome
            .rounds
            .iter()
            .map(|r| r.problem.as_deref())
            .collect();
        assert!(problems[0].unwrap().starts_with("not valid SPARQL"));
        assert_eq!(
            problems[1..],
            [
                Some("the data does not contain <http://example.org/employer>"),
                None
            ]
        );
        assert_eq!(
            outcome.rounds.iter().map(|r| &r.prompt).collect::<Vec<_>>(),
            prompts.iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn three_refused_queries_end_the_conversation() {
        let graph = Graph::load_str(DATA, "turtle").unwrap();
        let conversation = Conversation::new(&graph, QUESTION, None);
        let refused = "SELECT * WHERE { SERVICE <http://elsewhere.example/> { ?s ?p ?o } }";
        for _ in 0..3 {
            sent(conversation.step());
            conversation.reply(fenced(refused));
        }
        let outcome = done(conversation.step());
        assert_eq!(outcome.sparql.as_deref(), Some(refused));
        assert!(outcome.error.unwrap().contains("no valid query"));
        assert_eq!(outcome.rounds.len(), 3);
        assert!(outcome.rounds.iter().all(|r| r.problem.is_some()));
    }

    #[test]
    fn a_question_that_is_too_long_is_not_sent() {
        let graph = Graph::load_str(DATA, "turtle").unwrap();
        let outcome = done(Conversation::new(&graph, &"why ".repeat(2000), None).step());
        assert!(outcome.error.unwrap().contains("question rejected"));
        assert!(outcome.rounds.is_empty() && outcome.sparql.is_none());
    }

    #[test]
    fn hidden_characters_of_a_reply_become_escapes() {
        let graph = Graph::load_str(DATA, "turtle").unwrap();
        let conversation = Conversation::new(&graph, QUESTION, None);
        sent(conversation.step());
        conversation.reply(fenced("SELECT ?s WHERE { ?s ?p \"\u{202E}x\" }"));
        let outcome = done(conversation.step());
        assert_eq!(
            outcome.sparql.unwrap(),
            "SELECT ?s WHERE { ?s ?p \"\\u202Ex\" }"
        );
        assert!(outcome.rounds[0].reply.contains("\\u202Ex"));
    }

    #[test]
    fn a_question_about_a_named_graph_reads_that_graph() {
        let questions =
            Questions::load(DATA, "turtle", Some("http://example.org/g".into())).unwrap();
        let conversation = Conversation::new(&questions.graph, QUESTION, questions.name.clone());
        sent(conversation.step());
        conversation.reply(fenced(&worker("worksAt")));
        let sparql = done(conversation.step()).sparql.unwrap();
        assert_eq!(
            sparql,
            "PREFIX ex: <http://example.org/>\nSELECT ?who FROM <http://example.org/g>\nWHERE { ?who ex:worksAt ex:acme }"
        );

        let store = Graph::load_dataset(
            "<http://example.org/ada> <http://example.org/worksAt> <http://example.org/acme> <http://example.org/g> .\n\
             <http://example.org/eve> <http://example.org/worksAt> <http://example.org/acme> .",
            "nquads",
        )
        .unwrap();
        let rows = sparq_engine::query(&store, &sparql).unwrap().rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0][0].as_ref().unwrap().to_string(),
            "<http://example.org/ada>"
        );

        assert!(Questions::load(DATA, "turtle", Some("not an IRI".into())).is_err());
        assert!(Questions::load("not turtle", "turtle", None).is_err());
    }

    /// The clause goes before the outermost `WHERE`, wherever else its word or a brace stand.
    #[test]
    fn from_clause_goes_before_the_where_clause() {
        let graph = NamedNode::new("http://e/g").unwrap();
        for (query, expected) in [
            ("ASK { ?s ?p ?o }", "ASK FROM <http://e/g>\n{ ?s ?p ?o }"),
            ("ASK{?s ?p ?o}", "ASK FROM <http://e/g>\n{?s ?p ?o}"),
            ("select*where{?s ?p [] }", "select* FROM <http://e/g>\nwhere{?s ?p [] }"),
            (
                "# where {\nPREFIX where: <http://e/#where>\nSELECT ?where WHERE # {\n{ ?where where:where 'where {' }",
                "# where {\nPREFIX where: <http://e/#where>\nSELECT ?where FROM <http://e/g>\nWHERE # {\n{ ?where where:where 'where {' }",
            ),
            (
                "SELECT (EXISTS { ?s ?p ?o } AS ?any) (1 < 2 AS ?b) ('''a'{\"\\'''' AS ?c) { }",
                "SELECT (EXISTS { ?s ?p ?o } AS ?any) (1 < 2 AS ?b) ('''a'{\"\\'''' AS ?c) FROM <http://e/g>\n{ }",
            ),
            (
                "SELECT ?s { { SELECT ?s WHERE { ?s ?p ?o } } }",
                "SELECT ?s FROM <http://e/g>\n{ { SELECT ?s WHERE { ?s ?p ?o } } }",
            ),
            (
                "SELECT ?s FROM <http://e/other> WHERE { ?s ?p ?o }",
                "SELECT ?s FROM <http://e/other> WHERE { ?s ?p ?o }",
            ),
        ] {
            assert_eq!(read_only_from(query, &graph), expected);
        }
    }
}
