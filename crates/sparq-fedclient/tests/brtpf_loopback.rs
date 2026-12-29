//! The brTPF client against a real `sparq-server` `/tpf` endpoint: the binding block the
//! client writes is the block the server reads.

#![cfg(feature = "fedclient")]

use std::collections::BTreeSet;
use std::sync::mpsc;

use sparq_core::Graph;
use sparq_fedclient::source::HttpFragmentTransport;
use sparq_fedclient::{BrTpfSource, EgressGuard, FragBinding, FragPattern, FragTerm, PatternTerm};
use sparq_server::{router, serve, AppState, ServerConfig};

/// Serves `graph` on a loopback port for as long as the returned runtime lives.
fn start(graph: Graph) -> (String, tokio::runtime::Runtime) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    runtime.spawn(async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        tx.send(listener.local_addr().unwrap()).unwrap();
        let config = ServerConfig {
            tpf: true,
            ..ServerConfig::default()
        };
        let app = router(AppState::with_config(graph, config));
        serve(listener, app, None, None, std::future::pending())
            .await
            .unwrap();
    });
    let addr = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    (format!("http://{addr}/tpf"), runtime)
}

fn ex(name: &str) -> FragTerm {
    FragTerm::iri(format!("http://ex/{name}"))
}

fn var(name: &str) -> PatternTerm {
    PatternTerm::Var(name.to_string())
}

/// Every way the block can restrict a pattern gives the rows a local join would keep.
#[test]
fn binding_blocks_reach_the_server_as_the_client_means_them() {
    let names = [
        "\"Al\"",
        "\"Alice Smith\"",
        r#""a = \"b\" \\""#,
        "\"tab\\tnewline\\n\"@en",
        "\"1 2\"^^<http://ex/pair>",
        "<<( <http://ex/s> <http://ex/p> \"a b\" )>>",
    ];
    let mut data = String::new();
    for (i, name) in names.iter().enumerate() {
        data += &format!("<http://ex/n{i}> <http://ex/name> {name} .\n");
        // More rows per binding than one page holds.
        for j in 0..130 {
            data += &format!("<http://ex/n{i}> <http://ex/knows> <http://ex/f{j}> .\n");
        }
    }
    let (url, _server) = start(Graph::load_str(&data, "nt").unwrap());
    let guard = EgressGuard::deny_private().allow_host("127.0.0.1");

    let name_of =
        |object: &str| FragPattern::new(var("x"), PatternTerm::Bound(ex("name")), var(object));
    let knows = FragPattern::new(var("o"), PatternTerm::Bound(ex("knows")), var("s"));
    let bind = |var: &str, term: FragTerm| -> FragBinding { vec![(var.to_string(), term)] };
    let literal = |s: &str| FragTerm::Literal(s.to_string());

    let by_name: Vec<FragBinding> = names[1..]
        .iter()
        .map(|n| bind("label", literal(n)))
        .collect();
    // `?o` is the subject of `knows` and `?s` its object, against the position keys.
    let by_subject = vec![
        bind("o", ex("n1")),
        bind("o", ex("n3")),
        bind("o", ex("absent")),
    ];
    let by_both = vec![[bind("o", ex("n1")), bind("s", ex("f7"))].concat()];
    let overlapping = vec![
        bind("o", ex("n1")),
        bind("s", ex("f7")),
        bind("o", ex("n1")),
    ];
    let unrelated = vec![
        bind("o", ex("n1")),
        bind("elsewhere", ex("n2")),
        bind("o", ex("n1")),
    ];
    let to_f7 = FragPattern::new(var("x"), var("via"), PatternTerm::Bound(ex("f7")));
    let no_predicate = vec![
        bind("via", literal("\"knows\"")),
        bind("via", FragTerm::Blank("b".to_string())),
    ];
    let one_predicate = [no_predicate.clone(), vec![bind("via", ex("knows"))]].concat();

    for (pattern, bindings, expected) in [
        (&name_of("label"), &by_name, 5),
        (&knows, &by_subject, 2 * 130),
        (&knows, &by_both, 1),
        (&knows, &overlapping, 130 + 5),
        (&knows, &unrelated, 6 * 130),
        (&to_f7, &no_predicate, 0),
        (&to_f7, &one_predicate, 6),
    ] {
        let source = |max_mpr| {
            let transport = HttpFragmentTransport::from_guard(&guard);
            BrTpfSource::new(url.clone(), max_mpr, Box::new(transport))
        };
        let all = source(1).solutions(pattern, &[]).unwrap();
        let joined: BTreeSet<String> = all
            .iter()
            .filter(|row| {
                bindings.iter().any(|binding| {
                    binding.iter().all(|(name, term)| {
                        row.iter()
                            .find(|(n, _)| n == name)
                            .is_none_or(|(_, t)| t == term)
                    })
                })
            })
            .map(|row| format!("{row:?}"))
            .collect();
        assert_eq!(joined.len(), expected);
        for max_mpr in [1, 2, 50] {
            let rows = source(max_mpr).solutions(pattern, bindings).unwrap();
            assert_eq!(rows.len(), expected, "{bindings:?} in blocks of {max_mpr}");
            assert_eq!(
                rows.iter()
                    .map(|row| format!("{row:?}"))
                    .collect::<BTreeSet<_>>(),
                joined
            );
        }
    }
}
