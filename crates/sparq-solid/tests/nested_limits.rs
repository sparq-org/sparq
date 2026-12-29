//! The dataset rewrites both print and reparse the query before evaluation.
use sparq_core::Graph;
use sparq_solid::{Mode, PodStore, Session};

#[test]
fn pod_queries_keep_the_outer_limit() {
    let query = "SELECT ?x { { SELECT ?x { GRAPH ?g { ?x ?p ?y } } LIMIT 5 } } LIMIT 1";
    // LIMIT without ORDER BY may pick any row. Give all six matches the same ?x
    // so the complete bindings are deterministic, including their multiplicity.
    let data = "<https://pod.ex/doc> { <urn:item> <urn:p> 1, 2, 3, 4, 5, 6 . }";
    let plain = Graph::load_dataset(data, "trig").unwrap();
    let expected = sparq_engine::query(&plain, query).unwrap();
    assert_eq!(expected.rows.len(), 1);
    assert_eq!(
        expected.rows[0][0].as_ref().unwrap().to_string(),
        "<urn:item>"
    );

    let acl = "
        PREFIX acl: <http://www.w3.org/ns/auth/acl#>
        <https://pod.ex/doc.acl> {
            <https://pod.ex/doc.acl#a> a acl:Authorization ;
                acl:accessTo <https://pod.ex/doc> ;
                acl:agentClass <http://xmlns.com/foaf/0.1/Agent> ;
                acl:mode acl:Read .
        }";
    let mut pod = PodStore::new(Graph::load_dataset(&format!("{acl}\n{data}"), "trig").unwrap());
    pod.materialize_wac().unwrap();
    let session = Session::default();
    for result in [
        pod.query_as(&session, Mode::Read, query).unwrap(),
        pod.query_as_rewrite(&session, Mode::Read, query).unwrap(),
    ] {
        assert_eq!(result.vars, expected.vars);
        assert_eq!(result.rows, expected.rows);
    }
}
