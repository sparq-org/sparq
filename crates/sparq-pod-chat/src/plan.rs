//! What the planner writes, and how one step of it uses another.

use spargebra::algebra::GraphPattern as G;
use spargebra::{Query, SparqlParser};
use sparq_pod_mirror::Passage;
use std::collections::BTreeSet;
use std::fmt::Write;

/// One thing that a plan does. The steps of a conversation are numbered from 1 on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Looks for texts that fit these words.
    Search(String),
    /// Runs a SELECT or ASK query over all pods.
    Query(String),
}

/// Why a plan gave no result.
pub(crate) enum Problem {
    /// The planner can repair this. The text has nothing from the pods.
    Plan(String),
    Other(String),
}

impl From<String> for Problem {
    fn from(why: String) -> Problem {
        Problem::Plan(why)
    }
}

/// Gives the passages of a search, by the number of its step and its words.
type Find<'a> = dyn FnMut(usize, &str) -> Result<Vec<Passage>, Problem> + 'a;

/// How many steps one plan can have, and how long each can be.
const MAX_STEPS: usize = 8;
const MAX_LENGTH: usize = 8_000;
/// How long a query can get by the steps that it uses.
const MAX_EXPANDED: usize = 200_000;

/// The steps in the reply of the planner. None means those of the last question again.
pub(crate) fn read(reply: &str) -> Result<Option<Vec<Step>>, String> {
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut inside = false;
    for line in reply.lines() {
        let mark = line.trim().strip_prefix("```");
        match (inside, mark) {
            (false, Some(kind)) => blocks.push((kind.trim().to_lowercase(), String::new())),
            (false, None) => continue,
            (true, None) => {
                let (_, content) = blocks.last_mut().expect("a block is open");
                *content += line;
                *content += "\n";
            }
            (true, Some(_)) => {}
        }
        inside ^= mark.is_some();
    }
    if inside {
        return Err("The last block has no end.".into());
    }
    if blocks.len() > MAX_STEPS {
        return Err(format!("A plan can have {MAX_STEPS} steps at most."));
    }
    if let [(kind, _)] = &blocks[..] {
        if kind == "again" {
            return Ok(None);
        }
    }
    let steps = blocks.into_iter().map(|(kind, content)| {
        let content = content.trim().to_owned();
        let step = match &kind[..] {
            "search" => Step::Search(content),
            "sparql" => Step::Query(content),
            _ => {
                return Err(
                    "A block must start with ```search or ```sparql, or be the only one \
                            and start with ```again.",
                )
            }
        };
        let (Step::Search(content) | Step::Query(content)) = &step;
        match content.is_empty() || content.len() > MAX_LENGTH {
            true => Err("A block is empty or too long."),
            false => Ok(step),
        }
    });
    let steps = steps.collect::<Result<Vec<_>, _>>()?;
    match steps.is_empty() {
        true => Err("There is no block with a step.".into()),
        false => Ok(Some(steps)),
    }
}

/// The parsed query of a step, or what is wrong with it.
pub(crate) fn parse(query: &str, declared: &str) -> Result<Query, String> {
    let query = SparqlParser::new()
        .parse_query(&format!("{declared}{query}"))
        .map_err(|e| format!("The query is no valid SPARQL: {e}"))?;
    match query {
        Query::Select { dataset: None, .. } | Query::Ask { dataset: None, .. } => Ok(query),
        _ => Err("A query must be a SELECT or ASK without FROM.".into()),
    }
}

/// The steps with their prefixes.
#[derive(Clone, Copy)]
pub(crate) struct Steps<'a> {
    pub(crate) steps: &'a [Step],
    pub(crate) declared: &'a str,
}

impl Steps<'_> {
    /// The numbers of the earlier steps that step `number` names.
    pub(crate) fn used_by(self, number: usize) -> BTreeSet<usize> {
        let query = match &self.steps[number - 1] {
            Step::Query(query) => &query[..],
            Step::Search(_) => "",
        };
        let after = query.split(STEP).skip(1);
        let numbers = after.map(|rest| rest.split(|c: char| !c.is_ascii_digit()).next());
        let numbers = numbers.filter_map(|n| n?.parse().ok());
        numbers.filter(|earlier| *earlier < number).collect()
    }

    /// The query of step `number`, with the other steps that it uses as a part of it.
    pub(crate) fn expand(self, number: usize, found: &mut Find) -> Result<String, Problem> {
        let Step::Query(query) = &self.steps[number - 1] else {
            return Err(format!("Step {number} is a search and no query.").into());
        };
        let query = parse(query, self.declared)?.to_string();
        let mut expanded = String::new();
        let mut rest = &query[..];
        while let Some(at) = rest.find(STEP) {
            let block = rest[..at].rfind("VALUES ( ?").and_then(|start| {
                let (variable, uses, end) = values(&rest[start..])?;
                Some((start, variable, uses, end))
            });
            let Some((start, variable, uses, end)) = block else {
                return Err(ONLY_VALUES.to_owned().into());
            };
            expanded += &rest[..start];
            for (i, used) in uses.into_iter().enumerate() {
                expanded += if i == 0 { "{ " } else { " UNION " };
                expanded += &self.values_of(number, variable, used, found)?;
            }
            expanded += " }";
            rest = &rest[start + end..];
            if expanded.len() > MAX_EXPANDED {
                return Err("The query is too long with the steps that it uses."
                    .to_owned()
                    .into());
            }
        }
        expanded += rest;
        // The reason would be about a text that the planner doesn't know.
        match SparqlParser::new().parse_query(&expanded) {
            Ok(_) => Ok(expanded),
            Err(_) => Err(
                "The query doesn't fit together with the steps that it uses. Put VALUES \
                           inside of WHERE, and use no names for blank nodes."
                    .to_owned()
                    .into(),
            ),
        }
    }

    /// A pattern that binds `variable` to each thing that `used`, such as `3` or `3#name`, stands
    /// for. A step can only use those before it.
    fn values_of(
        self,
        number: usize,
        variable: &str,
        used: &str,
        found: &mut Find,
    ) -> Result<String, Problem> {
        let (earlier, name) = match used.split_once('#') {
            Some((earlier, name)) => (earlier, Some(name)),
            None => (used, None),
        };
        let earlier = earlier.parse().ok().filter(|n| (1..number).contains(n));
        let earlier: usize =
            earlier.ok_or_else(|| format!("There is no step {used} before step {number}."))?;
        let query = match (&self.steps[earlier - 1], name) {
            (Step::Query(query), _) => query,
            (Step::Search(words), None) => {
                // The graph makes the resource of the passage a source of the answer.
                let mut pattern =
                    format!("{{ SELECT DISTINCT ?{variable} {{ VALUES (?the_hit ?{variable}) {{ ");
                for Passage { resource, subject } in found(earlier, words)? {
                    let _ = write!(pattern, "({resource} {subject}) ");
                }
                return Ok(pattern + "} GRAPH ?the_hit {} } }");
            }
            (Step::Search(_), Some(_)) => {
                return Err(format!("Step {earlier} is a search: use <step:{earlier}>.").into())
            }
        };
        let names = match parse(query, self.declared)? {
            Query::Select { pattern, .. } => columns(&pattern),
            _ => Vec::new(),
        };
        let name = match (name, &names[..]) {
            (Some(name), _) if names.iter().any(|n| n == name) => name,
            (None, [name]) => name,
            _ => {
                let names: Vec<_> = names.iter().map(|n| format!("?{n}")).collect();
                let names = names.join(" ");
                return Err(format!(
                    "Step {earlier} has the variables ({names}): use one of them as \
                     <step:{earlier}#name>."
                )
                .into());
            }
        };
        let query = self.expand(earlier, found)?;
        // Nothing but the one variable can meet the names in the later query.
        let values = format!("{{ SELECT DISTINCT ?{name} {{ {{ {query} }} }} }}");
        Ok(match name == variable {
            true => values,
            false => format!("{{ SELECT (?{name} AS ?{variable}) {{ {values} }} }}"),
        })
    }
}

const STEP: &str = "<step:";
const ONLY_VALUES: &str =
    "A step can only be used alone in VALUES with one variable, as in VALUES ?x { <step:3> }.";

/// The variable, the steps and the length of a VALUES block that has nothing but steps, as the
/// parser writes it.
fn values(text: &str) -> Option<(&str, Vec<&str>, usize)> {
    let (variable, mut rest) = text.strip_prefix("VALUES ( ?")?.split_once(" ) { ")?;
    let mut uses = Vec::new();
    while let Some(row) = rest.strip_prefix("( <step:") {
        let (used, after) = row.split_once("> ) ")?;
        uses.push(used);
        rest = after;
    }
    let rest = rest.strip_prefix(" }")?;
    let simple = !variable.contains(' ') && !uses.is_empty();
    simple.then_some((variable, uses, text.len() - rest.len()))
}

/// The variables of a SELECT.
fn columns(pattern: &G) -> Vec<String> {
    let mut pattern = pattern;
    while let G::Slice { inner, .. }
    | G::Distinct { inner }
    | G::Reduced { inner }
    | G::OrderBy { inner, .. } = pattern
    {
        pattern = inner;
    }
    match pattern {
        G::Project { variables, .. } => variables.iter().map(|v| v.as_str().to_owned()).collect(),
        _ => Vec::new(),
    }
}
