//! `why-not`: says which part of a query keeps an answer out.

use sparq_prov::{explain_missing, parse_answer};

pub(crate) const USAGE: &str =
    "sparq-cli why-not <data-file> <format> <sparql> ['?var=term' ...]  # why a query lacks an answer";

pub(crate) fn cmd_why_not(args: &[String]) {
    let refuse = |message: &str| -> ! {
        eprintln!("{message}\nusage: {USAGE}");
        std::process::exit(2);
    };
    let [path, format, sparql, values @ ..] = &args[2..] else {
        refuse("why-not needs a data file, its format and a query");
    };
    // Mistakes in the arguments show before a large file is read.
    if let Err(error) = sparq_engine::PreparedQuery::parse(sparql) {
        crate::die_query(error);
    }
    let pairs: Vec<_> = values
        .iter()
        .map(|value| match value.split_once('=') {
            Some(pair) => pair,
            None => refuse(&format!("write '{value}' like this: '?name=\"Alice\"'")),
        })
        .collect();
    let answer = parse_answer(sparql, pairs).unwrap_or_else(|error| refuse(&error));

    let graph = crate::load(path, format);
    match explain_missing(&graph, sparql, &answer) {
        Ok(Some(reason)) => println!("{reason}"),
        Ok(None) if answer.is_empty() => {
            println!("The query returns answers. Give values of the one that you miss.");
        }
        Ok(None) => println!("The query returns this answer."),
        Err(error) => crate::die_query(error.to_string()),
    }
}
