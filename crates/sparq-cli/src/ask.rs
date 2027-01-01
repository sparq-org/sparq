//! `ask`: a question in plain language, answered by a SPARQL query that a language model writes.
//! The answer is what this query finds, and it is always shown with the query.

use std::path::Path;
use std::rc::Rc;

use sparq_nlq::endpoint::{EndpointConfig, EndpointLlm};
use sparq_nlq::{Llm, Nlq, NlqConfig, QueryResult, RecordingLlm, ReplayLlm, Turn, TurnOutcome};

use super::{json_str, OutFormat};

const USAGE: &str = "usage: sparq-cli ask <data-file> <format> <question> [options]
       sparq-cli ask <index-dir> <question> [options]
  --format <table|tsv|csv|xml|json>  how to print the answer (default table)
  --no-run                           check the query and print it, but do not run it
  --transcript                       show every prompt and every reply
  --record <file>                    save the replies of the model
  --replay <file>                    use saved replies, and no endpoint";

const SETTINGS: &str = "A model behind your own chat-completions endpoint writes the query:
  SPARQ_NLQ_ENDPOINT_URL    its base URL, such as http://localhost:11434/v1
  SPARQ_NLQ_ENDPOINT_MODEL  the name of the model
  SPARQ_NLQ_ENDPOINT_KEY    the key, if it needs one
Saved replies work without an endpoint: --replay <file>";

struct Options<'a> {
    /// The data and the question.
    words: Vec<&'a str>,
    format: OutFormat,
    run: bool,
    transcript: bool,
    record: Option<&'a str>,
    replay: Option<&'a str>,
}

pub(super) fn cmd_ask(args: &[String]) {
    let options = options(args);
    let (path, format, question) = match options.words[..] {
        [dir, question] if Path::new(dir).is_dir() => (dir, None, question),
        [file, format, question] => (file, Some(format), question),
        _ => usage("expected a data file with its format, or an index directory, and one question"),
    };
    if question.trim().is_empty() {
        usage("the question is empty");
    }
    if let Some(file) = options.record {
        super::refuse_output_in_store(file);
    }
    let model: Rc<dyn Llm> = match options.replay {
        Some(file) => Rc::new(ReplayLlm::from_file(file).unwrap_or_else(|e| fail(1, &e))),
        None => {
            Rc::new(Endpoint::from_env().unwrap_or_else(|e| fail(2, &format!("{e}\n{SETTINGS}"))))
        }
    };
    let model = Rc::new(RecordingLlm::new(model));

    let graph = match format {
        Some(format) => super::load(path, format),
        None => super::open_index(path),
    };
    let named = graph.named().len();
    if named > 0 {
        eprintln!("note: the model knows the default graph only, not the {named} named graph(s)");
    }
    let config = NlqConfig {
        // The model sees classes and predicates. These add the names and values in the question.
        link_entities: true,
        link_values: true,
        // A named graph has its own dictionary, which the check does not read.
        check_dictionary: named == 0,
        // One for a syntax error and one for an unknown term.
        max_repair_rounds: 2,
        ..NlqConfig::default()
    };
    let nlq = Nlq::with_config(&graph, Box::new(model.clone()), config);
    let reply = if options.run {
        nlq.ask(question)
            .map(|a| (a.sparql, Some(a.result), a.transcript))
    } else {
        nlq.translate(question)
            .map(|t| (t.sparql, None, t.transcript))
    };
    let report = match reply {
        Ok((sparql, result, turns)) => Report {
            sparql: Some(sparql),
            result,
            turns,
            error: None,
        },
        Err(e) => Report {
            sparql: e.transcript.iter().rev().find_map(|t| t.sparql.clone()),
            result: None,
            turns: e.transcript,
            error: Some(e.message),
        },
    };

    if options.format == OutFormat::Json {
        println!("{}", report.to_json(question, &options));
    } else {
        report.print(&options);
    }
    if let Some(file) = options.record.filter(|_| !model.exchanges().is_empty()) {
        super::write_out(file, model.to_json().as_bytes())
            .unwrap_or_else(|e| fail(1, &format!("cannot write {file}: {e}")));
    }
    if let Some(error) = report.error {
        fail(1, &error);
    }
}

fn options(args: &[String]) -> Options<'_> {
    let mut options = Options {
        words: Vec::new(),
        format: super::out_format_flag(args),
        run: true,
        transcript: false,
        record: None,
        replay: None,
    };
    let mut rest = args[2..].iter().map(String::as_str);
    while let Some(arg) = rest.next() {
        match arg {
            "--format" => drop(rest.next()),
            "--no-run" => options.run = false,
            "--transcript" => options.transcript = true,
            "--record" | "--replay" => {
                let file = rest.next();
                if file.is_none() {
                    usage(&format!("{arg} needs a file"));
                }
                match arg {
                    "--record" => options.record = file,
                    _ => options.replay = file,
                }
            }
            _ if arg.starts_with("--") => usage(&format!("unknown option {arg}")),
            _ => options.words.push(arg),
        }
    }
    options
}

fn usage(problem: &str) -> ! {
    fail(2, &format!("{problem}\n{USAGE}"))
}

fn fail(code: i32, message: &str) -> ! {
    eprintln!("ask: {}", printable(message));
    std::process::exit(code);
}

/// The endpoint of the environment. Its key never leaves here, even if the server repeats it.
struct Endpoint {
    llm: EndpointLlm,
    secrets: Vec<String>,
}

impl Endpoint {
    fn from_env() -> Result<Self, String> {
        let config = EndpointConfig::from_env()?;
        let mut secrets: Vec<String> = config.api_key.iter().cloned().collect();
        // `user:password@` in the URL.
        let url = &config.base_url;
        let address = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
        if let Some((user, _)) = address.rsplit_once('@') {
            secrets.push(user.to_owned());
        }
        let llm = EndpointLlm::new(config)?;
        Ok(Self { llm, secrets })
    }

    fn hide(&self, text: String, min_len: usize) -> String {
        self.secrets
            .iter()
            .filter(|secret| secret.len() >= min_len)
            .fold(text, |text, secret| text.replace(secret, "[hidden]"))
    }
}

impl Llm for Endpoint {
    fn complete(&self, prompt: &str) -> Result<String, String> {
        match self.llm.complete(prompt) {
            // A short key is a placeholder such as "none", and a query may contain that word.
            Ok(reply) => Ok(self.hide(reply, 8)),
            Err(error) => Err(self.hide(error, 1)),
        }
    }
}

struct Report {
    /// The query that passed the checks, or else the last one that did not.
    sparql: Option<String>,
    result: Option<QueryResult>,
    turns: Vec<Turn>,
    error: Option<String>,
}

impl Report {
    /// The boolean of an ASK query.
    fn boolean(&self, result: &QueryResult) -> Option<bool> {
        let query = sparq_engine::PreparedQuery::parse(self.sparql.as_deref()?).ok()?;
        matches!(query.query(), spargebra::Query::Ask { .. }).then(|| !result.is_empty())
    }

    fn print(&self, options: &Options) {
        for (i, turn) in self.turns.iter().enumerate() {
            let (n, outcome) = (i + 1, describe(turn, options.run));
            if options.transcript {
                let (prompt, reply) = (printable(&turn.prompt), printable(&turn.completion));
                eprintln!("--- prompt {n}\n{prompt}\n--- reply {n}\n{reply}");
                eprintln!("--- outcome {n}\n{outcome}\n---");
            } else if self.error.is_none() && i + 1 < self.turns.len() {
                eprintln!("note: query {n} was refused: {outcome}");
            }
        }
        let Some(sparql) = self.sparql.as_deref().map(printable) else {
            return;
        };
        let Some(result) = &self.result else {
            return match self.error {
                Some(_) => eprintln!("the last query was\n{sparql}\n"),
                None => println!("{sparql}"),
            };
        };
        match options.format {
            OutFormat::Table => println!("{sparql}\n"),
            // Standard output holds one document in the chosen format.
            _ => eprintln!("{sparql}"),
        }
        match self.boolean(result) {
            Some(value) => super::print_boolean(value, options.format),
            None => super::print_rows(result, options.format),
        }
    }

    fn to_json(&self, question: &str, options: &Options) -> String {
        let text = |text: &Option<String>| text.as_deref().map_or("null".into(), json_str);
        let mut json = format!(
            "{{\"question\":{},\"sparql\":{}",
            json_str(question),
            text(&self.sparql)
        );
        match self.error {
            Some(_) => json += &format!(",\"error\":{}", text(&self.error)),
            None => json += &format!(",\"repairs\":{}", self.turns.len() - 1),
        }
        if let Some(result) = &self.result {
            let result = match self.boolean(result) {
                Some(value) => sparq_server::results::ask_to_json(value),
                None => sparq_engine::json::to_sparql_json(result),
            };
            json += &format!(",\"result\":{result}");
        }
        if options.transcript {
            let turns = self.turns.iter().map(|turn| {
                format!(
                    "{{\"prompt\":{},\"reply\":{},\"outcome\":{}}}",
                    json_str(&turn.prompt),
                    json_str(&turn.completion),
                    json_str(&describe(turn, options.run))
                )
            });
            let turns: Vec<_> = turns.collect();
            json += &format!(",\"transcript\":[{}]", turns.join(","));
        }
        json + "}"
    }
}

fn describe(turn: &Turn, run: bool) -> String {
    printable(&match &turn.outcome {
        TurnOutcome::Ok { rows } if run => format!("accepted, {rows} row(s)"),
        TurnOutcome::Ok { .. } => "accepted, not run".into(),
        TurnOutcome::NoSparql => "the reply has no SPARQL query".into(),
        TurnOutcome::ParseError(e) => format!("not valid SPARQL: {e}"),
        TurnOutcome::ExecError(e) => format!("it failed: {e}"),
        TurnOutcome::UngroundedTerms(terms) => {
            let terms: Vec<_> = terms.iter().map(|t| format!("<{}>", t.iri)).collect();
            format!("the data does not contain {}", terms.join(", "))
        }
        TurnOutcome::Forbidden(found) => {
            let found: Vec<_> = found.iter().map(|f| f.message()).collect();
            found.join("; ")
        }
    })
}

/// Text from outside for a terminal: a character that could hide or reorder a part of the query
/// becomes an escape, which SPARQL reads as the same character.
fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        match c {
            '\n' | '\t' => out.push(c),
            '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            _ => out.push(c),
        }
    }
    out
}
