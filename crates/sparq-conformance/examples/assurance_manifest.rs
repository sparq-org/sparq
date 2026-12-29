//! Inventory the pinned W3C manifest without applying native conformance waivers.
use serde_json::json;
use sparq_conformance::{manifest, rdf, results};
use std::{env, path::Path};

fn main() {
    let root = Path::new(&env::args_os().nth(1).expect("rdf-tests path"))
        .join("sparql")
        .canonicalize()
        .unwrap();
    let mut entries = vec![];
    manifest::collect(
        &root.join("sparql11/manifest-sparql11-query.ttl"),
        &root,
        &mut entries,
    )
    .unwrap();
    let subset = env::args().nth(2);
    for (n, e) in entries.iter().enumerate() {
        let a = &e.action;
        let q = a.query.as_ref().unwrap();
        let mut row = json!({"number":n+1,"id":e.id,"name":e.name,"suite":e.suite,
            "kind":format!("{:?}",e.kind),"withdrawn":e.withdrawn,"feature":a.unsupported_feature,
            "query_file":q,"base":rdf::file_iri(q),"data":a.data,"named":a.graph_data,"result_file":e.result_file});
        if let Some(numbers) = &subset {
            if !numbers.split(',').any(|s| s == (n + 1).to_string()) {
                continue;
            }
            assert!(a.graph_data.is_empty() && a.data.len() <= 1);
            let mut graph = std::collections::BTreeSet::new();
            for path in &a.data {
                for quad in rdf::parse_file_quads(path).unwrap() {
                    assert!(quad.graph_name.is_default_graph());
                    graph.insert(format!(
                        "{} {} {} .\n",
                        quad.subject, quad.predicate, quad.object
                    ));
                }
            }
            row["nt"] = json!(graph.into_iter().collect::<String>());
            // Match run::with_base. This preserves explicit BASE directives and the query bytes.
            row["query"] = json!(format!(
                "BASE <{}>\n{}",
                rdf::file_iri(q),
                std::fs::read_to_string(q).unwrap()
            ));
            row["expected"] = match results::parse_expected(e.result_file.as_ref().unwrap())
                .unwrap()
            {
                results::Expected::Boolean(b) => json!(b),
                results::Expected::Bindings {
                    vars,
                    rows,
                    indexed,
                } => {
                    let aligned = rows
                        .iter()
                        .map(|r| {
                            assert!(r.iter().all(|(v, _)| vars.contains(v)));
                            vars.iter()
                                .map(|v| r.iter().find(|(k, _)| k == v).map(|(_, t)| t.to_string()))
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>();
                    json!({"variables":vars,"rows":aligned,"indexed":indexed})
                }
            };
        }
        println!("{row}");
    }
}
