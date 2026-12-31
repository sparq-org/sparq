//! One source-launched ARQ worker. A timeout invalidates both pipes and the pending case.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use serde_json::{json, Value};
use sparq_difftest::answer::{Answer, Table};
use sparq_difftest::json::{parse_results_value, parse_term, QueryResults};
use sparq_difftest::numeric::fold_derived_integer;
use sparq_difftest::Term;

use super::oracle::{Evaluation, Oracle, OracleError};
use super::{query_form, Case, Form};

const STARTUP: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESTARTS: u8 = 2;
const MAX_REPLY: u64 = 16 * 1024 * 1024;

pub(super) struct Jena {
    command: Command,
    worker: Option<Worker>,
    next_id: u64,
    restarts: u8,
    timeout: Duration,
}

impl Jena {
    pub(super) fn new() -> Result<Self, String> {
        let home = std::env::var_os("JENA_HOME")
            .filter(|s| !s.is_empty())
            .ok_or("--jena requires JENA_HOME pointing to the Apache Jena distribution")?;
        let lib = PathBuf::from(home).join("lib");
        if !lib.is_dir() {
            return Err(format!(
                "--jena requires a usable JENA_HOME (missing {})",
                lib.display()
            ));
        }
        let mut java = Command::new("java");
        java.arg("-cp").arg(lib.join("*")).arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/oracles/JenaOracle.java"
        ));
        Self::start(java)
    }

    fn start(command: Command) -> Result<Self, String> {
        let mut jena = Self {
            command,
            worker: None,
            next_id: 0,
            restarts: 0,
            timeout: TIMEOUT,
        };
        jena.connect()?;
        Ok(jena)
    }

    fn connect(&mut self) -> Result<(), String> {
        self.worker = Some(
            Worker::spawn(&mut self.command)
                .map_err(|e| format!("cannot launch java for --jena: {e}"))?,
        );
        // The source launcher can start successfully with an unusable classpath.
        match self.request("", "ASK {}", None, STARTUP) {
            Ok(Answer::Boolean(true)) => Ok(()),
            other => Err(format!(
                "Jena startup failed (check java and JENA_HOME): {other:?}"
            )),
        }
    }

    fn request(
        &mut self,
        data: &str,
        query: &str,
        named: Option<&str>,
        timeout: Duration,
    ) -> Evaluation {
        let id = self.next_id;
        self.next_id += 1;
        let mut line = json!({"id":id, "data":data, "query":query, "named":named})
            .to_string()
            .into_bytes();
        line.push(b'\n');
        let worker = self.worker.as_ref().expect("connected Jena worker");
        let reply = worker
            .exchange(line, timeout)
            .map_err(OracleError::Failed)?;
        decode(&reply, id, query_form(query))
    }
}

impl Oracle for Jena {
    fn name(&self) -> &'static str {
        "jena"
    }

    fn eval_case(&mut self, case: &Case) -> Evaluation {
        if self.worker.is_none() {
            if self.exhausted() {
                return Err(OracleError::failed("Jena restart limit reached"));
            }
            self.restarts += 1;
            if let Err(error) = self.connect() {
                self.worker = None;
                return Err(OracleError::Failed(error));
            }
        }
        let result = self.request(&case.data, case.jena_query(), case.named, self.timeout);
        if matches!(result, Err(OracleError::Failed(_))) {
            // Never retry the failed seed or reuse a pipe that could hold a late reply.
            self.worker = None;
        }
        result
    }

    fn exhausted(&self) -> bool {
        self.worker.is_none() && self.restarts >= MAX_RESTARTS
    }
}

struct Worker {
    child: Child,
    requests: Sender<Vec<u8>>,
    replies: Receiver<Result<Vec<u8>, String>>,
}

impl Worker {
    fn spawn(command: &mut Command) -> std::io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (requests, incoming) = mpsc::channel::<Vec<u8>>();
        let (outgoing, replies) = mpsc::channel();
        let worker = Self {
            child,
            requests,
            replies,
        };
        // Bound both halves of the exchange, including a write to a child that stopped reading.
        std::thread::Builder::new()
            .name("jena-io".into())
            .spawn(move || {
                for line in incoming {
                    let result = (|| -> std::io::Result<Vec<u8>> {
                        input.write_all(&line)?;
                        input.flush()?;
                        let mut reply = Vec::new();
                        output
                            .by_ref()
                            .take(MAX_REPLY)
                            .read_until(b'\n', &mut reply)?;
                        Ok(reply)
                    })();
                    if outgoing.send(result.map_err(|e| e.to_string())).is_err() {
                        break;
                    }
                }
            })?;
        Ok(worker)
    }

    fn exchange(&self, line: Vec<u8>, timeout: Duration) -> Result<Vec<u8>, String> {
        self.requests.send(line).map_err(|_| "Jena input closed")?;
        let reply = self.replies.recv_timeout(timeout).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => format!("Jena timed out after {timeout:?}"),
            mpsc::RecvTimeoutError::Disconnected => "Jena output closed".into(),
        })??;
        if reply.last() != Some(&b'\n') {
            return Err("Jena exited or sent an incomplete or oversized reply".into());
        }
        Ok(reply)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn decode(line: &[u8], id: u64, form: Form) -> Evaluation {
    let reply: Value = serde_json::from_slice(line).map_err(OracleError::failed)?;
    if reply["id"].as_u64() != Some(id) {
        return Err(OracleError::failed(format!(
            "expected Jena id {id}, got {}",
            reply["id"]
        )));
    }
    // Exactly one outcome alongside the id. Reject contradictory and wrong-form replies.
    if reply.as_object().is_none_or(|o| o.len() != 2) {
        return Err(OracleError::failed("malformed Jena reply"));
    }
    if let Some(reason) = reply["unsupported"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        return Err(OracleError::Unsupported(reason.into()));
    }
    if let Some(reason) = reply["failed"].as_str().filter(|s| !s.trim().is_empty()) {
        return Err(OracleError::Failed(reason.into()));
    }
    match form {
        Form::Ask => {
            if let Some(b) = reply["boolean"].as_bool() {
                return Ok(Answer::Boolean(b));
            }
        }
        Form::Select => {
            let result = parse_results_value(&reply["solutions"]).map_err(OracleError::failed)?;
            if let QueryResults::Solutions {
                vars,
                mut solutions,
            } = result
            {
                for t in solutions.iter_mut().flat_map(|row| row.values_mut()) {
                    fold(t);
                }
                return Ok(Answer::Solutions(Table {
                    vars,
                    rows: solutions,
                }));
            }
        }
        Form::Graph => {
            if let Some(triples) = reply["graph"].as_array() {
                let mut graph = Vec::with_capacity(triples.len());
                for triple in triples {
                    let Some([s, p, o]) = triple.as_array().map(Vec::as_slice) else {
                        return Err(OracleError::failed("invalid Jena triple"));
                    };
                    let term = |x| parse_term(x).map_err(OracleError::failed);
                    let mut terms = [term(s)?, term(p)?, term(o)?];
                    if !matches!(terms[0], Term::Iri(_) | Term::Blank(_))
                        || !matches!(terms[1], Term::Iri(_))
                    {
                        return Err(OracleError::failed("invalid Jena subject or predicate"));
                    }
                    fold(&mut terms[2]);
                    graph.push(terms);
                }
                return Ok(Answer::Graph(graph));
            }
        }
    }
    Err(OracleError::failed(format!(
        "expected a Jena {form:?} reply"
    )))
}

fn fold(term: &mut Term) {
    match term {
        Term::Literal { datatype, .. } => {
            let folded = fold_derived_integer(datatype);
            if folded != datatype {
                *datatype = folded.into();
            }
        }
        Term::Triple(triple) => fold(&mut triple[2]),
        _ => {}
    }
}

#[cfg(test)]
mod tests;
