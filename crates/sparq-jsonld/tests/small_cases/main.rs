//! Small documents, one a line in `cases.jsonl`, with the answer that both this crate and
//! jsonld.js give. (Some compacted documents are only equivalent: jsonld.js reads them as the
//! same statements as the input.) Each was found by planting a fault that no other test noticed, running
//! random documents until one was answered differently, and leaving out of it what did not
//! matter. `run.rs` says what a line means.

use sparq_jsonld::Json;

mod run;

#[test]
fn small_documents_get_the_answers_that_jsonld_js_gives() {
    let mut wrong = Vec::new();
    for (number, line) in include_str!("cases.jsonl").lines().enumerate() {
        let case = Json::parse(line).expect("a line of JSON");
        let expected = run::text(case.get("answer").expect("an answer"));
        // A thread of its own, so that no context is left from another line. The second time
        // it is.
        let answers = std::thread::spawn(move || [run::answer(&case), run::answer(&case)]);
        match answers.join() {
            Ok(answers) => {
                for answer in answers.iter().map(run::text).filter(|answer| *answer != expected) {
                    wrong.push(format!("line {}: {line}\n  gives {answer}", number + 1));
                }
            }
            Err(_) => wrong.push(format!("line {}: {line}\n  panics", number + 1)),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
