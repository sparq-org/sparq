//! Form edits through the same JSON-RPC path an MCP client uses.
#![cfg(feature = "shacl")]

use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_mcp::{McpServer, ServerConfig};

const EDIT: &str = "apply_form_edit";
const DATA: &str = r#"<urn:a> <urn:name> "Ann" ; <urn:id> "fixed" ."#;
const SHAPES: &str = r#"
    @prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix dash: <http://datashapes.org/dash#> .
    <urn:S> a sh:NodeShape ; sh:targetNode <urn:a> ;
        sh:property [ sh:path <urn:name> ; sh:minCount 1 ; sh:order 1 ;
                      dash:propertyRole dash:LabelRole ] ;
        sh:property [ sh:path <urn:id> ; dash:readOnly true ] .
"#;

fn writable(data: &str) -> McpServer {
    McpServer::with_config(
        Graph::load_str(data, "turtle").unwrap(),
        ServerConfig {
            allow_update: true,
            ..ServerConfig::default()
        },
    )
}

fn rpc(server: &mut McpServer, method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc":"2.0", "id":7, "method":method, "params":params});
    serde_json::from_str(&server.handle_message(&request.to_string()).unwrap()).unwrap()
}

fn call(server: &mut McpServer, name: &str, arguments: Value) -> Value {
    rpc(
        server,
        "tools/call",
        json!({"name":name, "arguments":arguments}),
    )
}

fn payload(server: &mut McpServer, name: &str, args: Value) -> Value {
    let response = call(server, name, args);
    assert!(response.get("error").is_none(), "{response}");
    let result = &response["result"];
    assert_ne!(result["isError"], true, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn describe(server: &mut McpServer, shapes: &str) -> Value {
    payload(
        server,
        "describe_form",
        json!({"focus":"urn:a", "shapes":shapes, "validate":true}),
    )
}

fn snapshot(server: &McpServer) -> String {
    sparq_engine::construct_ntriples(server.graph(), "CONSTRUCT WHERE { ?s ?p ?o }").unwrap()
}

fn refused(server: &mut McpServer, args: Value, why: &str) {
    let before = snapshot(server);
    let response = call(server, EDIT, args);
    assert_eq!(response["result"]["isError"], true, "{response}");
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(why), "expected {why:?} in {text:?}");
    assert_eq!(snapshot(server), before);
}

fn name(value: &str) -> Value {
    json!({"subject":{"kind":"iri","value":"urn:a"}, "predicate":"urn:name",
           "object":{"kind":"literal","value":value}})
}

fn edit(added: &[Value]) -> Value {
    json!({"focus":"urn:a", "shapes":SHAPES, "changes":{"added":added, "removed":[name("Ann")]}})
}

#[test]
fn only_a_writable_server_lists_and_accepts_the_tool() {
    let tools = |server: &mut McpServer| {
        rpc(server, "tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == EDIT)
            .cloned()
    };
    let mut server = McpServer::new(Graph::load_str(DATA, "turtle").unwrap());
    let before = snapshot(&server);
    assert_eq!(tools(&mut server), None);
    for args in [edit(&[name("changed")]), json!({"dry_run":true})] {
        let response = call(&mut server, EDIT, args);
        assert_eq!(response["error"]["code"], -32601, "{response}");
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("read-only"));
        assert_eq!(snapshot(&server), before);
    }
    let mut server = writable(DATA);
    let schema = &tools(&mut server).unwrap()["inputSchema"];
    assert_eq!(schema["required"], json!(["focus", "shapes", "changes"]));
    assert_eq!(schema["properties"]["guard"]["default"], true);
    assert_eq!(schema["properties"]["dry_run"]["default"], false);
    assert_eq!(
        schema["properties"]["changes"]["required"],
        json!(["added", "removed"])
    );
    assert!(payload(&mut server, EDIT, edit(&[name("changed")]))["applied"] == true);
}

#[test]
fn a_suggestion_round_trips_with_anonymous_shapes_and_an_annotation() {
    let shapes = SHAPES.replace("sh:minCount 1", r#"sh:in ( "Anne" )"#);
    let mut server = writable(&format!(
        r#"{DATA}
        [] <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <urn:a> <urn:name> "Ann" )>> ;
           <urn:source> "register" ."#
    ));
    let mut before = describe(&mut server, &shapes);
    let repair = &mut before["groups"][0]["fields"][0]["validation"][0]["suggestions"][0];
    assert_eq!(repair["kind"], "closest-value");
    let changes = repair["changes"].clone();
    assert_eq!(changes["added"].as_array().unwrap().len(), 2);
    // Only the triples may reach the store, even if a client has changed its preview.
    repair["update"] = json!("DROP ALL");
    let args = json!({"focus":"urn:a","shapes":shapes,"changes":changes,"based_on":before});
    let result = payload(&mut server, EDIT, args);
    assert_eq!(result["applied"], true);
    assert_eq!(result["violations"], json!([]));
    assert_eq!(result["new_violations"], json!([]));
    assert_eq!(result["notes"], json!([]));
    assert_eq!(result["form"]["label"], "Anne");
    assert_eq!(result["form"], describe(&mut server, &shapes));
    assert!(result["update"].as_str().unwrap().starts_with("DELETE"));
    assert!(sparq_engine::ask(
        server.graph(),
        r#"ASK {
        <urn:a> <urn:name> "Anne" ; <urn:id> "fixed" .
        ?r <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <urn:a> <urn:name> "Anne" )>> ;
           <urn:source> "register" .
    }"#
    )
    .unwrap());
    assert_eq!(server.graph().len(), 4);
}

#[test]
fn guard_blocks_new_violations_and_can_be_turned_off() {
    let mut server = writable(DATA);
    let before = snapshot(&server);
    let mut args = edit(&[]);
    let blocked = payload(&mut server, EDIT, args.clone());
    assert_eq!(blocked["applied"], false);
    assert_eq!(snapshot(&server), before);
    assert_eq!(blocked["violations"], blocked["new_violations"]);
    assert_eq!(blocked["new_violations"][0]["path"], "<urn:name>");
    assert_eq!(
        blocked["form"]["groups"][0]["fields"][0]["values"],
        json!([])
    );
    assert!(blocked["update"].as_str().unwrap().contains("\"Ann\""));
    args["guard"] = json!(false);
    let written = payload(&mut server, EDIT, args);
    assert_eq!(written["applied"], true);
    assert_eq!(written["new_violations"], blocked["new_violations"]);
    assert!(!sparq_engine::ask(server.graph(), "ASK { <urn:a> <urn:name> ?name }").unwrap());
    assert_eq!(server.graph().len(), 1);
}

#[test]
fn old_violations_do_not_block_an_edit() {
    let mut server = writable(DATA);
    let mut args = edit(&[name("Another")]);
    args["shapes"] = json!(format!(r#"{SHAPES} <urn:S> sh:targetNode <urn:b> ."#));
    let result = payload(&mut server, EDIT, args);
    assert_eq!(result["applied"], true);
    assert_eq!(result["violations"][0]["focus"]["value"], "urn:b");
    assert_eq!(result["new_violations"], json!([]));
}

#[test]
fn dry_run_previews_the_reviewed_update_without_writing() {
    let mut server = writable(DATA);
    let before = snapshot(&server);
    let mut args = edit(&[name("Anna")]);
    args["dry_run"] = json!(true);
    let preview = payload(&mut server, EDIT, args.clone());
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["form"]["label"], "Anna");
    assert_eq!(snapshot(&server), before);
    let after = sparq_engine::update(server.graph(), preview["update"].as_str().unwrap()).unwrap();
    assert!(sparq_engine::ask(&after, r#"ASK { <urn:a> <urn:name> "Anna" }"#).unwrap());
    args["dry_run"] = json!(false);
    let written = payload(&mut server, EDIT, args.clone());
    assert_eq!(written["applied"], true);
    assert_eq!(written["form"], preview["form"]);
    let unchanged = payload(&mut server, EDIT, args);
    assert_eq!(unchanged["applied"], false);
    assert!(unchanged["update"].is_null());
}

#[test]
fn stale_input_returns_current_values_and_keeps_the_graph() {
    let mut server = writable(DATA);
    let mut args = edit(&[name("Al")]);
    args["based_on"] = describe(&mut server, SHAPES);
    let mut other = edit(&[name("Anna")]);
    other["based_on"] = args["based_on"].clone();
    let changed = call(
        &mut server,
        "update",
        json!({"sparql": "INSERT DATA { <urn:b> <urn:p> 1 }"}),
    );
    assert_ne!(changed["result"]["isError"], true);
    assert_eq!(payload(&mut server, EDIT, other)["applied"], true);
    let before = snapshot(&server);
    args["guard"] = json!(false);
    let stale = payload(&mut server, EDIT, args);
    assert_eq!(stale["applied"], false);
    assert_eq!(stale["stale"], true);
    assert!(stale["update"].is_null());
    assert_eq!(stale["form"], describe(&mut server, SHAPES));
    assert_eq!(stale["form"]["label"], "Anna");
    assert_eq!(snapshot(&server), before);
}

#[test]
fn a_read_only_or_unknown_field_refuses_the_whole_change() {
    let mut server = writable(DATA);
    for predicate in ["urn:id", "urn:unknown", "urn:computed"] {
        let mut args = edit(&[name("Annette"), name("new")]);
        args["changes"]["added"][1]["predicate"] = json!(predicate);
        args["shapes"] = json!(format!(
            r#"{SHAPES}
            <urn:S> sh:property [ sh:path <urn:computed> ; sh:values "fixed" ] ."#
        ));
        args["guard"] = json!(false);
        refused(&mut server, args, "cannot be edited");
    }
}

#[test]
fn two_indistinguishable_blank_nodes_cannot_be_edited_by_guessing() {
    let mut server = writable(r#"<urn:a> <urn:name> [ <urn:p> 1 ], [ <urn:p> 1 ] ."#);
    let before = describe(&mut server, SHAPES);
    let mut args = edit(&[]);
    args["changes"]["removed"][0]["object"] =
        before["groups"][0]["fields"][0]["values"][0]["term"].clone();
    args["based_on"] = before;
    refused(&mut server, args, "blank node");
}

#[test]
fn malformed_changes_and_options_are_tool_errors() {
    let mut server = writable(DATA);
    for (key, bad) in [
        ("focus", json!("relative")),
        ("shapes", json!("[ broken")),
        ("shape", json!("relative")),
        ("format", json!(42)),
        ("guard", json!("true")),
        ("dry_run", json!(0)),
        ("based_on", json!({})),
        ("changes", Value::Null),
        ("changes", json!({"added":[]})),
        ("changes", json!({"added":[],"removed":[{}]})),
        ("changes", json!({"added":"DROP ALL","removed":[]})),
        (
            "changes",
            json!({"added":[],"removed":[],"update":"DROP ALL"}),
        ),
        ("update", json!("DROP ALL")),
    ] {
        let mut args = edit(&[name("Anna")]);
        args[key] = bad;
        refused(&mut server, args, "");
    }
    let mut args = edit(&[name("Anna")]);
    args["based_on"] = json!("a form");
    refused(&mut server, args, "argument `based_on` must be an object");
    for bad in [
        json!({"kind":"iri","value":"relative"}),
        json!({"kind":"literal","value":"x","dir":"rtl"}),
        json!({"kind":"literal","value":"x","direction":"rtl"}),
        json!({"kind":"literal","value":"x","language":"en","datatype":"urn:other"}),
        json!({"kind":"bnode","value":"bad label"}),
        json!({"kind":"triple","value":"<<( <urn:s> <urn:p> 1 )>> ; DROP ALL"}),
    ] {
        let mut args = edit(&[name("Anna")]);
        args["changes"]["added"][0]["object"] = bad;
        refused(&mut server, args, "");
    }
}

#[test]
fn limits_are_checked_before_review() {
    let mut server = writable(DATA);
    let mut args = edit(&[]);
    args["shapes"] = json!(format!(
        "@prefix q: <urn:{}> . {}",
        "x".repeat(20_000),
        "q:s q:p q:o . ".repeat(1000)
    ));
    refused(&mut server, args, "expand");

    let mut args = edit(&[]);
    args["changes"]["added"] = json!(vec![name("x"); 10_000]);
    args["shapes"] = json!("[ broken");
    refused(&mut server, args.clone(), "10000");
    args["changes"]["added"].as_array_mut().unwrap().pop();
    refused(&mut server, args, "invalid SHACL shapes graph");
    // The member itself is one level below the argument.
    let deepest = sparq_shacl::path::MAX_DEPTH - 1;
    for (key, next_check) in [("changes", "`extra`"), ("based_on", "shapes graph")] {
        for wrap in [|inner| json!([inner]), |inner| json!({ "x": inner })] {
            let mut args = edit(&[name("Anna")]);
            args["based_on"] = describe(&mut server, SHAPES);
            args["shapes"] = json!("[ broken");
            let nested: Value = (0..deepest).fold(json!(0), |inner, _| wrap(inner));
            args[key]["extra"] = nested.clone();
            refused(&mut server, args.clone(), next_check);
            args[key]["extra"] = wrap(nested);
            refused(&mut server, args, "nested too deeply");
        }
    }
    for key in ["changes", "based_on", "shapes"] {
        let mut small = McpServer::with_config(
            Graph::load_str(DATA, "turtle").unwrap(),
            ServerConfig {
                allow_update: true,
                max_request_bytes: Some(512),
                ..ServerConfig::default()
            },
        );
        let mut args = edit(&[]);
        args[key] = json!("x".repeat(1024));
        let before = snapshot(&small);
        let response = call(&mut small, EDIT, args);
        assert_eq!(response["error"]["code"], -32600, "{response}");
        assert_eq!(snapshot(&small), before);
    }
}

#[test]
fn server_query_limits_also_bound_review() {
    let config = ServerConfig {
        allow_update: true,
        max_rows: Some(1),
        ..ServerConfig::default()
    };
    let mut server = McpServer::with_config(Graph::load_str(DATA, "turtle").unwrap(), config);
    for constraint in [
        "sh:class <urn:Missing> ; sh:nodeKind sh:Literal",
        r#"sh:property [ sh:path <urn:all> ; sh:values [ sh:select "SELECT ?o { ?s ?p ?o }" ] ]"#,
        r#"sh:sparql [ sh:select "SELECT $this WHERE { $this ?p ?o }" ]"#,
    ] {
        let mut args = edit(&[name("Anna")]);
        args["shapes"] = json!(format!("{SHAPES} <urn:S> {constraint} ."));
        args["dry_run"] = json!(true);
        refused(&mut server, args, "query budget exceeded (max-rows)");
    }
    let mut expired = McpServer::with_config(
        Graph::load_str(DATA, "turtle").unwrap(),
        ServerConfig {
            allow_update: true,
            query_timeout_ms: Some(0),
            ..ServerConfig::default()
        },
    );
    refused(
        &mut expired,
        edit(&[name("Anna")]),
        "query budget exceeded (timeout)",
    );
}

#[test]
fn an_explicit_shape_and_format_work_on_an_unnamed_focus() {
    let mut server = writable(r#"_:person <urn:name> "Ann" ."#);
    let shapes = r#"
        <urn:S> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/shacl#NodeShape> .
        <urn:S> <http://www.w3.org/ns/shacl#property> <urn:P> .
        <urn:P> <http://www.w3.org/ns/shacl#path> <urn:name> .
    "#;
    let mut args = json!({"focus":"_:person","shapes":shapes,"format":"ntriples","shape":"urn:S"});
    let form = payload(&mut server, "describe_form", args.clone());
    let mut changes = edit(&[name("Anne")])["changes"].clone();
    for key in ["added", "removed"] {
        changes[key][0]["subject"] = form["focus"].clone();
    }
    args["changes"] = changes;
    args["based_on"] = form;
    let result = payload(&mut server, EDIT, args);
    assert_eq!(result["applied"], true);
    assert_eq!(result["form"]["shape"]["value"], "urn:S");
    assert_eq!(result["form"]["focus"]["value"], "b0");
    assert!(sparq_engine::ask(
        server.graph(),
        r#"ASK { ?s <urn:name> "Anne" FILTER(isBlank(?s)) }"#
    )
    .unwrap());
    assert_eq!(server.graph().len(), 1);
}

#[test]
fn a_stale_computed_value_or_annotation_also_returns_the_current_form() {
    let mut server = writable(&format!(
        r#"{DATA}
        <urn:x> <urn:p> "One" .
        <urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <urn:a> <urn:name> "Ann" )>> ;
            <urn:source> "First" ."#
    ));
    let shapes = format!(
        r#"{SHAPES}
        <urn:S> sh:property [ sh:path <urn:other> ;
            sh:values [ sh:select "SELECT ?o {{ <urn:x> <urn:p> ?o }}" ] ] ."#
    );
    for update in [
        r#"INSERT DATA { <urn:x> <urn:p> "Two" }"#,
        r#"INSERT DATA { <urn:r> <urn:source> "Second" }"#,
    ] {
        let mut args = edit(&[name("Anna")]);
        args["shapes"] = json!(shapes);
        args["based_on"] = describe(&mut server, &shapes);
        let changed = call(&mut server, "update", json!({"sparql":update}));
        assert_ne!(changed["result"]["isError"], true);
        let before = snapshot(&server);
        let result = payload(&mut server, EDIT, args);
        assert_eq!(result["stale"], true, "{result}");
        assert_eq!(result["applied"], false);
        assert_eq!(result["form"], describe(&mut server, &shapes));
        assert_eq!(snapshot(&server), before);
    }
}

#[test]
fn a_created_value_can_have_one_of_the_offered_classes() {
    let shapes = format!(
        r#"{SHAPES} <urn:S> sh:property [ sh:path <urn:pet> ; sh:class <urn:Animal> ] .
        <urn:Animal> dash:abstract true ."#
    );
    let mut server = writable(&format!(
        r#"{DATA}
        <urn:Cat> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <urn:Animal> ."#
    ));
    let mut args = json!({"focus":"urn:a","shapes":shapes,"guard":false,"changes":{
        "added":[
            {"subject":{"kind":"iri","value":"urn:a"},"predicate":"urn:pet","object":{"kind":"bnode","value":"new-pet"}},
            {"subject":{"kind":"bnode","value":"new-pet"},"predicate":"http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
             "object":{"kind":"iri","value":"urn:Animal"}}
        ],"removed":[]
    }});
    refused(&mut server, args.clone(), "cannot be edited");
    args["changes"]["added"][1]["object"]["value"] = json!("urn:Cat");
    let result = payload(&mut server, EDIT, args);
    assert_eq!(result["applied"], true);
    assert_eq!(result["form"], describe(&mut server, &shapes));
    assert!(
        sparq_engine::ask(server.graph(), "ASK { <urn:a> <urn:pet> [ a <urn:Cat> ] }").unwrap()
    );
}

#[test]
fn a_shape_cannot_turn_a_read_only_field_into_a_writable_suggestion() {
    let shapes = format!(
        r#"{SHAPES}
        <urn:S> sh:property [ sh:path <urn:x> ; sh:minCount 1 ;
            dash:suggestionGenerator [ a dash:SPARQLUpdateSuggestionGenerator ;
                sh:update "INSERT {{ $focusNode <urn:id> 'changed' }} WHERE {{}}" ] ] ."#
    );
    let mut args = edit(&[]);
    args["shapes"] = json!(shapes);
    let mut id = name("changed");
    id["predicate"] = json!("urn:id");
    args["changes"] = json!({"added":[id], "removed":[]});
    args["guard"] = json!(false);
    refused(&mut writable(DATA), args, "cannot be edited");
}

#[test]
fn untrusted_triple_terms_in_both_inputs_are_bounded() {
    let mut server = writable(DATA);
    let deep = format!(
        "{}<urn:x>{}",
        "<<( <urn:a> <urn:p> ".repeat(129),
        " )>>".repeat(129)
    );
    let term = json!({"kind":"triple", "value":deep});
    for based_on in [true, false] {
        let mut args = edit(&[name("Anna")]);
        args["based_on"] = describe(&mut server, SHAPES);
        if based_on {
            args["based_on"]["groups"][0]["fields"][0]["values"][0]["term"] = term.clone();
        } else {
            args["changes"]["added"][0]["object"] = term.clone();
        }
        args["shapes"] = json!("[ broken");
        refused(&mut server, args, "triple term");
    }
}

#[test]
fn a_single_replacement_keeps_annotations_unless_explicitly_removed() {
    let data = format!(
        r#"{DATA}
        <urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <urn:a> <urn:name> "Ann" )>> ;
                <urn:source> "HR" ."#
    );
    for remove in [false, true] {
        let mut server = writable(&data);
        let mut args = edit(&[name("Anna")]);
        if remove {
            args["changes"]["removed"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "subject":{"kind":"iri","value":"urn:r"},
                    "predicate":"http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies",
                    "object":{"kind":"triple","value":"<<( <urn:a> <urn:name> \"Ann\" )>>"}
                }));
        }
        let result = payload(&mut server, EDIT, args);
        assert_eq!(result["applied"], true);
        assert_eq!(result["form"], describe(&mut server, SHAPES));
        assert_eq!(sparq_engine::ask(server.graph(), r#"ASK {
            <urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <urn:a> <urn:name> "Anna" )>> ;
                    <urn:source> "HR" .
        }"#).unwrap(), !remove);
        assert_eq!(server.graph().len(), if remove { 2 } else { 4 });
    }
}

#[test]
fn unexpected_members_in_a_change_cannot_drop_part_of_the_edit() {
    let mut server = writable(DATA);
    let mut args = edit(&[name("Anna")]);
    args["changes"]["added"][0]["graph"] = json!("urn:other");
    refused(&mut server, args, "graph");
}

#[test]
fn computed_values_can_be_sent_back_in_another_order() {
    let mut server = writable(DATA);
    let shapes = format!(
        r#"{SHAPES} <urn:S> sh:property [ sh:path <urn:all> ; sh:order 0 ;
        sh:values [ sh:select "SELECT ?o {{ <urn:a> ?p ?o }}" ] ] ."#
    );
    let mut base = describe(&mut server, &shapes);
    let values = base["groups"][0]["fields"][0]["computed"]["values"]
        .as_array_mut()
        .unwrap();
    assert_eq!(values.len(), 2);
    values.reverse();
    let mut args = edit(&[name("Anna")]);
    args["shapes"] = json!(shapes);
    args["based_on"] = base;
    assert_eq!(payload(&mut server, EDIT, args)["applied"], true);
}

#[test]
fn a_declared_repair_is_resolved_to_triples_and_can_be_round_tripped() {
    let shapes = format!(
        r#"{SHAPES}
        <urn:S> sh:property [ sh:path <urn:code> ; sh:minCount 1 ; sh:order 0 ;
            dash:suggestionGenerator [ a dash:SPARQLUpdateSuggestionGenerator ;
                sh:update "INSERT {{ $focusNode <urn:code> 'ok' . <urn:log> <urn:event> 'saved' }} WHERE {{}}" ] ] ."#
    );
    let mut server = writable(DATA);
    let mut base = describe(&mut server, &shapes);
    let repair = &mut base["groups"][0]["fields"][0]["validation"][0]["suggestions"][0];
    let mut changes = repair["changes"].clone();
    assert_eq!(changes["added"].as_array().unwrap().len(), 2);
    repair["update"] = json!("DROP ALL");
    let mut args = json!({"focus":"urn:a","shapes":shapes,"based_on":base,"changes":changes});
    changes["added"][1]["object"] = json!({"kind":"literal","value":"forged"});
    let mut forged = args.clone();
    forged["changes"] = changes.clone();
    forged["based_on"]["groups"][0]["fields"][0]["validation"][0]["suggestions"][0]["changes"] =
        changes;
    refused(&mut server, forged, "cannot be edited");
    args["guard"] = json!(true);
    let result = payload(&mut server, EDIT, args);
    assert_eq!(result["applied"], true);
    assert!(sparq_engine::ask(
        server.graph(),
        r#"ASK {
        <urn:a> <urn:code> "ok" ; <urn:id> "fixed" . <urn:log> <urn:event> "saved"
    }"#
    )
    .unwrap());
}

#[cfg(feature = "text")]
#[test]
fn committing_refreshes_completion_even_without_new_dictionary_terms() {
    const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
    let data = format!(r#"{DATA} <urn:a> <{LABEL}> "Old" ; <urn:tag> "Blue" ."#);
    let mut server = writable(&data);
    let lookup = |server: &mut McpServer| {
        payload(server, "complete", json!({"prefix":"blu"}))["candidates"].clone()
    };
    assert_eq!(lookup(&mut server), json!([]));
    let mut args = edit(&[name("Blue")]);
    args["shapes"] = json!(SHAPES.replace("urn:name", LABEL));
    for key in ["added", "removed"] {
        args["changes"][key][0]["predicate"] = json!(LABEL);
    }
    args["changes"]["removed"][0]["object"]["value"] = json!("Old");
    assert_eq!(payload(&mut server, EDIT, args)["applied"], true);
    assert_eq!(lookup(&mut server)[0]["iri"], "urn:a");
}

#[test]
fn a_referenced_reifier_is_kept_and_the_review_reports_why() {
    let mut server = writable(&format!(
        r#"{DATA}
        <urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <urn:a> <urn:name> "Ann" )>> ;
            <urn:source> "HR" . <urn:b> <urn:mentions> <urn:r> ."#
    ));
    let mut args = edit(&[]);
    args["guard"] = json!(false);
    let result = payload(&mut server, EDIT, args);
    assert_eq!(result["applied"], true);
    assert_eq!(
        result["notes"],
        json!(["<urn:r> is still in use, so its own triples are kept"])
    );
    assert!(sparq_engine::ask(server.graph(), r#"ASK { <urn:r> <urn:source> "HR" }"#).unwrap());
    assert_eq!(server.graph().len(), 3);
}

#[test]
fn adding_an_annotation_requires_the_same_validation_as_the_renderer() {
    let mut server = writable(DATA);
    let shapes = format!(
        r#"{SHAPES}
        <urn:S> sh:property [ sh:path <urn:salary> ; sh:order 0 ;
            sh:reifierShape <urn:Source> ; sh:reificationRequired true ] .
        <urn:Source> a sh:NodeShape ; sh:property [ sh:path <urn:by> ; sh:minCount 1 ] ."#
    );
    let mut salary = name("100");
    salary["predicate"] = json!("urn:salary");
    let mut args =
        json!({"focus":"urn:a","shapes":shapes,"changes":{"added":[salary],"removed":[]}});
    let before = snapshot(&server);
    for triple in [
        json!({"subject":{"kind":"bnode","value":"credit"},
               "predicate":"http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies",
               "object":{"kind":"triple","value":"<<( <urn:a> <urn:salary> \"100\" )>>"}}),
        json!({"subject":{"kind":"bnode","value":"credit"},"predicate":"urn:by",
               "object":{"kind":"literal","value":"HR"}}),
    ] {
        let blocked = payload(&mut server, EDIT, args.clone());
        assert_eq!(blocked["applied"], false);
        assert_eq!(blocked["new_violations"][0]["path"], "<urn:salary>");
        assert_eq!(before, snapshot(&server));
        args["changes"]["added"]
            .as_array_mut()
            .unwrap()
            .push(triple);
    }
    let committed = payload(&mut server, EDIT, args);
    assert_eq!(committed["applied"], true);
    assert_eq!(committed["form"], describe(&mut server, &shapes));
    let salary = &committed["form"]["groups"][0]["fields"][0];
    assert_eq!(salary["annotation_required"], true);
    assert_eq!(
        salary["values"][0]["annotations"][0]["shape"]["value"],
        "urn:Source"
    );
}

#[test]
fn a_directional_literal_round_trips_with_its_language() {
    let mut server = writable(DATA);
    let mut value = name("שלום");
    value["object"]["language"] = json!("he");
    value["object"]["direction"] = json!("rtl");
    let result = payload(&mut server, EDIT, edit(&[value]));
    assert_eq!(result["applied"], true);
    let term = &result["form"]["groups"][0]["fields"][0]["values"][0]["term"];
    assert_eq!(term["direction"], "rtl");
    assert_eq!(term["language"], "he");
    assert!(term["datatype"]
        .as_str()
        .unwrap()
        .ends_with("#dirLangString"));
    assert_eq!(result["form"], describe(&mut server, SHAPES));
    assert!(sparq_engine::ask(
        server.graph(),
        r#"ASK { <urn:a> <urn:name> "שלום"@he--rtl }"#
    )
    .unwrap());
}

#[test]
fn replacing_an_unasserted_value_cannot_attach_its_annotations() {
    let mut server = writable(
        r#"
        <urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <urn:a> <urn:name> "Ann" )>> ;
                <urn:source> "HR" .
    "#,
    );
    let mut args = edit(&[name("Anna")]);
    let before = snapshot(&server);
    let stale = payload(&mut server, EDIT, args.clone());
    assert_eq!(stale["stale"], true);
    assert_eq!(stale["applied"], false);
    assert_eq!(snapshot(&server), before);
    args["changes"]["removed"] = json!([]);
    let result = payload(&mut server, EDIT, args);
    assert_eq!(result["applied"], true, "{result}");
    assert_eq!(server.graph().len(), 3);
    assert!(sparq_engine::ask(server.graph(), r#"ASK {
        <urn:a> <urn:name> "Anna" .
        <urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <urn:a> <urn:name> "Ann" )>> .
    }"#).unwrap());
}

#[test]
fn a_changed_link_label_is_stale_but_a_different_focus_is_an_error() {
    let mut server = writable(&format!(
        r#"{DATA} <urn:a> <urn:friend> <urn:b> .
        <urn:b> <http://www.w3.org/2000/01/rdf-schema#label> "Bob" ."#
    ));
    let shapes = format!("{SHAPES} <urn:S> sh:property [ sh:path <urn:friend> ; sh:order 2 ] .");
    let mut args = edit(&[name("Anne")]);
    args["shapes"] = json!(shapes);
    args["based_on"] = describe(&mut server, &shapes);
    let mut wrong = args.clone();
    wrong["based_on"]["focus"]["value"] = json!("urn:b");
    refused(&mut server, wrong, "another resource");
    let other = call(
        &mut server,
        "update",
        json!({"sparql": r#"
        DELETE DATA { <urn:b> <http://www.w3.org/2000/01/rdf-schema#label> "Bob" }
    "#}),
    );
    assert_ne!(other["result"]["isError"], true);
    let before = snapshot(&server);
    let response = payload(&mut server, EDIT, args);
    assert_eq!(response["stale"], true, "{response}");
    assert_eq!(response["form"], describe(&mut server, &shapes));
    assert_eq!(before, snapshot(&server));
}

#[test]
fn a_repair_resolves_display_labels_inside_reified_triples() {
    let shapes = SHAPES
        .replace("sh:targetNode <urn:a>", "sh:targetSubjectsOf <urn:name>")
        .replace("sh:minCount 1", r#"sh:in ( "Anne" )"#);
    let mut server = writable(
        r#"
        _:owner <urn:name> "Ann" .
        <urn:claim> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>
            <<( _:owner <urn:name> "Ann" )>> ; <urn:source> "HR" .
    "#,
    );
    let mut args = json!({"focus":"_:owner","shapes":shapes,"validate":true});
    let before = payload(&mut server, "describe_form", args.clone());
    let suggestion = &before["groups"][0]["fields"][0]["validation"][0]["suggestions"][0];
    assert_eq!(suggestion["kind"], "closest-value");
    let changes = &suggestion["changes"];
    assert!(changes.to_string().contains("_:b0"));
    assert!(!changes.to_string().contains("_:owner"));
    args.as_object_mut().unwrap().remove("validate");
    args["changes"] = changes.clone();
    args["based_on"] = before;
    let result = payload(&mut server, EDIT, args);
    assert_eq!(result["applied"], true);
    assert!(sparq_engine::ask(
        server.graph(),
        r#"ASK {
        ?s <urn:name> "Anne" .
        <urn:claim> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>
            <<( ?s <urn:name> "Anne" )>> ; <urn:source> "HR" .
    }"#
    )
    .unwrap());
}

#[test]
fn missing_removal_is_stale_without_a_baseline() {
    let mut server = writable(&DATA.replace("Ann", "Carl"));
    let before = snapshot(&server);
    let result = payload(&mut server, EDIT, edit(&[name("Bob")]));
    assert_eq!(result["stale"], true);
    assert_eq!(result["applied"], false);
    assert!(result["update"].is_null());
    assert_eq!(result["form"], describe(&mut server, SHAPES));
    assert_eq!(snapshot(&server), before);
}

#[test]
fn optional_guard_reports_an_incomplete_check_and_commits() {
    let mut server = McpServer::with_config(
        Graph::load_str(DATA, "turtle").unwrap(),
        ServerConfig {
            allow_update: true,
            max_rows: Some(2),
            ..ServerConfig::default()
        },
    );
    let mut args = edit(&[name("Anna")]);
    args["shapes"] = json!(format!(
        "{SHAPES} <urn:S> sh:targetNode <urn:b>, <urn:c>, <urn:d> ."
    ));
    refused(&mut server, args.clone(), "query budget exceeded");
    args["guard"] = json!(false);
    let result = payload(&mut server, EDIT, args);
    assert_eq!(result["applied"], true);
    assert!(result["notes"]
        .to_string()
        .contains("query budget exceeded"));
    assert!(snapshot(&server).contains("Anna"));
}
