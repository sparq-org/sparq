//! Partial answers. With `partial=true` a SELECT that reaches a limit returns the rows so far in a
//! complete document. Its last member, `partial`, tells whether rows are missing, and holds the
//! token for the next request. The token names a place in the answer and no server state.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::ControlFlow;
use std::time::{Duration, SystemTime};

use axum::http::StatusCode;
use axum::response::Response;
use sparq_core::Graph;
use sparq_engine::{AnswerPart, BudgetExceeded, PartEnd, Position, PreparedQuery, QueryBudget};

use crate::exec::DatasetOverride;
use crate::http::{bad_request, json_error, PinnedGen, ServerConfig, StreamItem};

/// The rows before the token's place are no longer the same.
pub(crate) const MOVED: &str = "partial answer: the rows before the token have changed";

/// The most time a part keeps back from its deadline to write the end of the document.
const RESERVE: Duration = Duration::from_millis(250);

/// The store version and the place where the next part of an answer starts.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Token {
    query: u64,
    generation: u64,
    /// Tells apart generations with the same number, before and after a restore or restart.
    published: u64,
    at: Position,
}

/// The value of the `partial` parameter.
#[derive(Clone, Copy)]
pub(crate) struct Partial(Option<Token>);

impl Partial {
    pub(crate) fn requested(
        url_params: &HashMap<String, String>,
        body_params: Option<&HashMap<String, String>>,
    ) -> Result<Option<Self>, Response> {
        let Some(raw) = body_params
            .and_then(|m| m.get("partial"))
            .or_else(|| url_params.get("partial"))
        else {
            return Ok(None);
        };
        match raw.as_str() {
            "true" => Ok(Some(Self(None))),
            "false" => Ok(None),
            token => match Token::parse(token) {
                Some(token) => Ok(Some(Self(Some(token)))),
                None => Err(bad_request(
                    "invalid 'partial' parameter: expected 'true', 'false' or the 'next' token of a partial answer",
                )),
            },
        }
    }

    /// The generation that a token continues on. `pinned` is the `generation` parameter.
    pub(crate) fn generation(&self, pinned: Option<&String>) -> Result<Option<u64>, Response> {
        let number = self.0.map(|t| t.generation);
        match (number, pinned) {
            (Some(number), Some(pinned)) if pinned.parse() != Ok(number) => Err(bad_request(&format!(
                "the 'partial' token continues an answer on generation {number}, not on the one in 'generation'"
            ))),
            _ => Ok(number),
        }
    }

    pub(crate) fn fits(&self, gen: &PinnedGen) -> bool {
        self.0.is_none_or(|t| t.published == published(gen))
    }

    /// The part to evaluate, unless the token belongs to another query.
    pub(crate) fn part(
        self,
        sparql: &str,
        dataset: &DatasetOverride,
        gen: &PinnedGen,
    ) -> Result<Part, Response> {
        let mut hasher = DefaultHasher::new();
        (sparql, &dataset.default, &dataset.named).hash(&mut hasher);
        let start = Token {
            query: hasher.finish(),
            generation: gen.number(),
            published: published(gen),
            at: Position::default(),
        };
        match self.0 {
            Some(token) if token.query != start.query => Err(bad_request(
                "the 'partial' token belongs to another query or dataset",
            )),
            token => Ok(Part(token.unwrap_or(start))),
        }
    }
}

/// The answer to a token whose rows can't be continued.
pub(crate) fn gone() -> Response {
    json_error(
        StatusCode::GONE,
        "the store version of the 'partial' token is no longer available; start again with partial=true",
    )
}

fn published(gen: &PinnedGen) -> u64 {
    let since = gen.published_at().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |d| d.as_nanos() as u64)
}

impl Token {
    fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix("1-")?;
        if hex.len() != 80 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let word = |i: usize| u64::from_str_radix(&hex[16 * i..16 * (i + 1)], 16).ok();
        Some(Self {
            query: word(0)?,
            generation: word(1)?,
            published: word(2)?,
            at: Position {
                rows: usize::try_from(word(3)?).ok()?,
                digest: word(4)?,
            },
        })
    }
}

impl std::fmt::Display for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Token {
            query,
            generation,
            published,
            at,
        } = self;
        write!(
            f,
            "1-{query:016x}{generation:016x}{published:016x}{:016x}{:016x}",
            at.rows, at.digest
        )
    }
}

pub(crate) struct Part(Token);

impl Part {
    /// `--max-results` is the size of a part. Without `--max-query-rows` it also limits the
    /// evaluation, as it does for a complete answer.
    pub(crate) fn limit(&self, budget: &mut QueryBudget, config: &ServerConfig) {
        budget.max_rows = config.max_query_rows.or(config.max_results);
        if let (Some(deadline), Some(timeout)) = (&mut budget.deadline, config.query_timeout) {
            *deadline -= (timeout / 10).min(RESERVE);
        }
    }

    pub(crate) fn run(
        &self,
        graph: &Graph,
        query: &PreparedQuery,
        budget: &QueryBudget,
        max_rows: Option<usize>,
        sink: impl FnMut(String) -> ControlFlow<()>,
    ) -> Result<StreamItem, String> {
        let close = |part: &AnswerPart| self.closing(part);
        let part = sparq_engine::query_json_part_prepared_with_budget(
            graph, query, budget, self.0.at, max_rows, close, sink,
        )?;
        match part.end {
            PartEnd::Stopped { reason, .. } => Ok(StreamItem::Partial(label(reason))),
            PartEnd::Moved => Err(MOVED.into()),
            // The caller knows that it broke off.
            PartEnd::Complete | PartEnd::Abandoned => Ok(StreamItem::Done),
        }
    }

    fn closing(&self, part: &AnswerPart) -> String {
        let PartEnd::Stopped { reason, next } = part.end else {
            return "]},\"partial\":false}".into();
        };
        let next = next.map_or("null".into(), |at| {
            format!("\"{}\"", Token { at, ..self.0 })
        });
        format!(
            "]}},\"partial\":{{\"reason\":\"{}\",\"next\":{next},\"rows\":{}}}}}",
            label(reason),
            part.rows
        )
    }
}

/// Whether `chunk` ends with [`Part::closing`]. A solution ends with a quote and two braces.
pub(crate) fn closes(chunk: &[u8]) -> bool {
    chunk.ends_with(b"\"partial\":false}")
        || chunk.strip_suffix(b"}}").is_some_and(|c| {
            let digits = c.iter().rev().take_while(|b| b.is_ascii_digit()).count();
            digits > 0 && c[..c.len() - digits].ends_with(b",\"rows\":")
        })
}

/// The reasons of the `X-Sparq-Truncated` trailer.
fn label(reason: BudgetExceeded) -> &'static str {
    match reason {
        BudgetExceeded::Rows => "max-rows",
        BudgetExceeded::Bytes => "max-bytes",
        BudgetExceeded::Deadline => "deadline",
        BudgetExceeded::Cancelled => "cancelled",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_of_a_part_closes_the_document() {
        let at = Position {
            rows: 70_000,
            digest: u64::MAX,
        };
        let token = Token {
            query: 1,
            generation: 2,
            published: 3,
            at: Position::default(),
        };
        let part = Part(token);
        let ends = [
            PartEnd::Complete,
            PartEnd::Stopped {
                reason: BudgetExceeded::Deadline,
                next: Some(at),
            },
            PartEnd::Stopped {
                reason: BudgetExceeded::Bytes,
                next: None,
            },
        ];
        for (end, partial) in ends.into_iter().zip([
            "false".to_string(),
            format!(
                "{{\"reason\":\"deadline\",\"next\":\"{}\",\"rows\":12}}",
                Token { at, ..token }
            ),
            "{\"reason\":\"max-bytes\",\"next\":null,\"rows\":12}".to_string(),
        ]) {
            let text = part.closing(&AnswerPart { rows: 12, end });
            assert_eq!(text, format!("]}},\"partial\":{partial}}}"));
            assert!(closes(text.as_bytes()));
        }
        for row in [
            "{\"n\":{\"type\":\"literal\",\"value\":\",\\\"rows\\\":12}}\"}}",
            "{\"n\":{\"type\":\"literal\",\"value\":\"\\\"partial\\\":false}\"}}",
            "{\"head\":{\"vars\":[]},\"results\":{\"bindings\":[{},{}",
            ",\"rows\":}}",
            "12}}",
        ] {
            assert!(!closes(row.as_bytes()), "{row}");
        }
    }

    #[test]
    fn a_token_reads_back() {
        let at = Position {
            rows: 1 << 40,
            digest: u64::MAX - 1,
        };
        let token = Token {
            query: 0,
            generation: u64::MAX,
            published: 9,
            at,
        };
        assert_eq!(Token::parse(&token.to_string()), Some(token));
    }

    #[test]
    fn a_part_ends_before_the_deadline() {
        let part = Part(Token {
            query: 0,
            generation: 0,
            published: 0,
            at: Position::default(),
        });
        for (secs, reserve) in [(1, 100), (60, 250)] {
            let config = ServerConfig {
                query_timeout: Some(Duration::from_secs(secs)),
                ..ServerConfig::default()
            };
            let mut budget = crate::http::make_budget(&config, true);
            let deadline = budget.deadline.unwrap();
            part.limit(&mut budget, &config);
            assert_eq!(
                deadline - budget.deadline.unwrap(),
                Duration::from_millis(reserve)
            );
        }
    }
}
