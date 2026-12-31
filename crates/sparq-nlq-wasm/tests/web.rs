//! The exported API in a WebAssembly runtime: `wasm-pack test --node`.
#![cfg(target_arch = "wasm32")]

use sparq_nlq_wasm::Questions;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;

const DATA: &str = r#"
    <http://e/ada> <http://e/worksAt> <http://e/acme> .
    <http://e/acme> <http://www.w3.org/2000/01/rdf-schema#label> "Acme" ."#;
const QUESTION: &str = "Who works at Acme?";

async fn ask(graph: Option<String>, model: &str) -> Result<serde_json::Value, JsValue> {
    let questions = Questions::new(DATA, "ntriples", graph).ok().unwrap();
    let model = js_sys::Function::new_with_args("prompt", model);
    let answer = questions.ask(QUESTION.into(), model);
    // The page may free the data while the model still thinks.
    drop(questions);
    let json = JsFuture::from(answer).await?.as_string().unwrap();
    Ok(serde_json::from_str(&json).unwrap())
}

#[wasm_bindgen_test]
async fn a_refused_query_is_sent_back_to_the_model() {
    let model = r#"const p = prompt.includes("previous query failed") ? "worksAt" : "employer";
        return Promise.resolve("```sparql\nSELECT ?who WHERE { ?who <http://e/" + p + "> ?where }\n```");"#;
    let outcome = ask(Some("http://e/g".into()), model).await.unwrap();
    let expected = "SELECT ?who FROM <http://e/g>\nWHERE { ?who <http://e/worksAt> ?where }";
    assert_eq!(outcome["sparql"], expected);
    assert_eq!(outcome["error"], serde_json::Value::Null);
    let rounds = outcome["rounds"].as_array().unwrap();
    assert_eq!(rounds.len(), 2);
    assert_eq!(
        rounds[0]["problem"],
        "the data does not contain <http://e/employer>"
    );

    let questions = Questions::new(DATA, "ntriples", None).ok().unwrap();
    let prompt = questions.prompt(QUESTION).ok().unwrap();
    assert_eq!(rounds[0]["prompt"], prompt);
    assert!(prompt.contains("<http://e/acme>") && prompt.ends_with(QUESTION));
}

/// The page tells a stopped request from a failed one by the value it threw itself.
#[wasm_bindgen_test]
async fn what_the_model_function_throws_comes_back_unchanged() {
    for model in ["throw 'stopped'", "return Promise.reject('stopped')"] {
        assert_eq!(ask(None, model).await.unwrap_err(), "stopped");
    }
    let error = ask(None, "return 5").await.unwrap_err();
    assert!(format!("{error:?}").contains("the reply is not text"));
}

#[wasm_bindgen_test]
fn bad_input_is_an_error() {
    assert!(Questions::new("not turtle", "turtle", None).is_err());
    assert!(Questions::new(DATA, "ntriples", Some("not an IRI".into())).is_err());
    let questions = Questions::new(DATA, "ntriples", None).ok().unwrap();
    assert!(questions.prompt(&"why ".repeat(2000)).is_err());
}
