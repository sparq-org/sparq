//! What one request costs as the number of users and of their documents grows.
//!
//! One server holds the pods of many users. Each request here belongs to one of them, so its cost
//! should depend on what that user reads or writes, not on how much the server holds for others.
//! The benchmark builds the same world in several sizes, sends every size the same kinds of
//! request through the whole server (sign-in, access rules, store), and reports for each:
//!  - `work`: calls to the index and to the store of bytes, and the size of the answer. These are
//!    counts, equal on every machine, so two sizes can be compared exactly.
//!  - `micros`: how long it took. That depends on the machine.
//!
//! A pod is a tree of folders of a hundred documents. Its owner may do everything, the first
//! folder is public, the second is shared with the next user, and every tenth document of the
//! others has access rules of its own.
//!
//! Run through `bench/solid-scale/run.sh`. `--pods 10,100 --documents 100,1000` measures every
//! combination. `--check` fails if a request for one resource takes more calls in a later world than
//! in the first.

#[cfg(not(all(feature = "embedded-sparq", feature = "sparql-endpoint")))]
fn main() {
    panic!("scale_bench needs the features embedded-sparq and sparql-endpoint");
}

#[cfg(all(feature = "embedded-sparq", feature = "sparql-endpoint"))]
#[path = "support/mod.rs"]
mod support;

#[cfg(all(feature = "embedded-sparq", feature = "sparql-endpoint"))]
fn main() {
    scale::main();
}

#[cfg(all(feature = "embedded-sparq", feature = "sparql-endpoint"))]
mod scale {
    use std::sync::Arc;
    use std::time::Instant;

    use axum::body::Bytes;
    use serde_json::{json, Value};

    use super::support::*;
    use sparq_lws_core::store::{
        counting::{BackendCounters, CountingBlobStore, CountingSparqClient},
        CompositeStore, EmbeddedSparqClient, InMemoryBlobStore, InMemoryStoreLimits, Store,
    };

    /// Documents in one folder.
    const FOLDER: usize = 100;
    const TURTLE: &str = "text/turtle";
    const ACL: &str = "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n\
                       @prefix foaf: <http://xmlns.com/foaf/0.1/>.\n";

    fn owner(pod: usize) -> String {
        format!("{BASE_URL}/u{pod}/f0/d0#me")
    }

    fn document(pod: usize, n: usize) -> String {
        format!("/u{pod}/f{}/d{n}", n / FOLDER)
    }

    fn body(pod: usize, n: usize) -> Bytes {
        Bytes::from(format!(
            "@prefix s: <https://schema.org/>.\n\
             <#it> a s:Note ; s:name \"Note {n}\" ; s:position {n} ; s:author <{}> ;\n\
             \x20   s:about <https://topic.example/t{}> ; s:text \"What was said on day {n}.\" .\n",
            owner(pod),
            n % 50
        ))
    }

    /// Access rules for `target`: everything for `owner`, reading for whoever `reader` names.
    fn rules(target: &str, owner: &str, reader: Option<&str>) -> Bytes {
        let scope = if target.ends_with('/') {
            format!("acl:accessTo <{target}>; acl:default <{target}>")
        } else {
            format!("acl:accessTo <{target}>")
        };
        let reader = reader.map_or(String::new(), |reader| {
            format!("<#reader> a acl:Authorization; {reader}; {scope}; acl:mode acl:Read.\n")
        });
        Bytes::from(format!(
            "{ACL}<#owner> a acl:Authorization; acl:agent <{owner}>; {scope};\n\
             \x20 acl:mode acl:Read, acl:Write, acl:Control.\n{reader}"
        ))
    }

    async fn fill<S: Store>(store: &S, pods: usize, documents: usize) -> usize {
        let root = format!("{BASE_URL}/");
        let mut written = 1;
        store.write(&root, Bytes::new(), TURTLE).await.unwrap();
        for pod in 0..pods {
            let (me, next) = (owner(pod), owner((pod + 1) % pods));
            let home = format!("{BASE_URL}/u{pod}/");
            store
                .create_in_container(&root, &home, Bytes::new(), TURTLE)
                .await
                .unwrap();
            let acl = |target: &str, reader: Option<&str>| {
                (format!("{target}.acl"), rules(target, &me, reader))
            };
            let mut own_rules = vec![acl(&home, None)];
            written += 1;
            for n in 0..documents {
                let folder = format!("{home}f{}/", n / FOLDER);
                if n % FOLDER == 0 {
                    store
                        .create_in_container(&home, &folder, Bytes::new(), TURTLE)
                        .await
                        .unwrap();
                    written += 1;
                    match n / FOLDER {
                        0 => own_rules.push(acl(&folder, Some("acl:agentClass foaf:Agent"))),
                        1 => own_rules.push(acl(&folder, Some(&format!("acl:agent <{next}>")))),
                        _ => {}
                    }
                }
                let target = format!("{BASE_URL}{}", document(pod, n));
                store
                    .create_in_container(&folder, &target, body(pod, n), TURTLE)
                    .await
                    .unwrap();
                written += 1;
                if n >= 2 * FOLDER && n % 10 == 0 {
                    own_rules.push(acl(&target, None));
                }
            }
            written += own_rules.len();
            for (name, rules) in own_rules {
                store.write(&name, rules, TURTLE).await.unwrap();
            }
        }
        written
    }

    /// One kind of request: `(name, expected status, the request of a user)`.
    type Kind = (&'static str, u16, Box<dyn Fn(&User, usize) -> PreReq>);

    struct User {
        pod: usize,
        pods: usize,
        documents: usize,
        key: Arc<BenchKey>,
        token: String,
    }

    impl User {
        fn send(&self, method: &str, path: &str, body: Bytes) -> PreReq {
            let kind = (!body.is_empty()).then_some(TURTLE);
            authed_prereq(&self.key, &self.token, method, path, kind, &[], body)
        }

        fn query(&self, text: &str) -> PreReq {
            let mut request = self.send("POST", "/sparql", Bytes::from(text.to_owned()));
            request.content_type = Some("application/sparql-query".into());
            request
        }
    }

    fn kinds(documents: usize) -> Vec<Kind> {
        let mut kinds: Vec<Kind> = vec![
            (
                "read own document",
                200,
                Box::new(|user, i| {
                    let path = document(user.pod, i * 7 % user.documents);
                    user.send("GET", &path, Bytes::new())
                }),
            ),
            (
                "read public document without signing in",
                200,
                Box::new(|user, i| {
                    anon_prereq("GET", &document(user.pod, i % FOLDER.min(user.documents)))
                }),
            ),
            (
                "list own folder",
                200,
                Box::new(|user, _| user.send("GET", &format!("/u{}/f0/", user.pod), Bytes::new())),
            ),
            (
                "replace own document",
                204,
                Box::new(|user, i| {
                    let n = i * 7 % user.documents;
                    user.send("PUT", &document(user.pod, n), body(user.pod, n))
                }),
            ),
            (
                "create document",
                201,
                Box::new(|user, i| {
                    let path = format!("/u{}/f0/new-{i}", user.pod);
                    user.send("PUT", &path, body(user.pod, i))
                }),
            ),
            (
                "query one own document",
                200,
                Box::new(|user, i| {
                    let name = document(user.pod, i % user.documents);
                    user.query(&format!(
                        "SELECT ?name {{ GRAPH <{BASE_URL}{name}> {{ ?it <https://schema.org/name> ?name }} }}"
                    ))
                }),
            ),
            (
                "query everything the user may read",
                200,
                Box::new(|user, _| {
                    user.query("SELECT (COUNT(DISTINCT ?g) AS ?n) { GRAPH ?g { ?s ?p ?o } }")
                }),
            ),
        ];
        if documents > FOLDER {
            kinds.insert(
                1,
                (
                    "read document that another user shares",
                    200,
                    Box::new(|user, i| {
                        let other = (user.pod + user.pods - 1) % user.pods;
                        user.send("GET", &document(other, FOLDER + i % FOLDER), Bytes::new())
                    }),
                ),
            );
        }
        if documents > 2 * FOLDER {
            kinds.insert(
                2,
                (
                    "refuse document of another user",
                    403,
                    Box::new(|user, i| {
                        let other = (user.pod + 1) % user.pods;
                        user.send(
                            "GET",
                            &document(other, 2 * FOLDER + i % FOLDER),
                            Bytes::new(),
                        )
                    }),
                ),
            );
        }
        kinds
    }

    /// The resident memory of this process, or 0 where `/proc` does not say.
    fn resident_bytes() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let line = status.lines().find_map(|line| line.strip_prefix("VmRSS:"));
        let kib = line.and_then(|line| line.split_whitespace().next()?.parse::<u64>().ok());
        kib.unwrap_or(0) * 1024
    }

    async fn world(pods: usize, documents: usize, users: usize, requests: usize) -> Value {
        let (before, start) = (resident_bytes(), Instant::now());
        let counters = BackendCounters::new();
        let limits = InMemoryStoreLimits::new(usize::MAX, usize::MAX);
        let store = CompositeStore::new(
            CountingSparqClient::new(EmbeddedSparqClient::in_memory().unwrap(), counters.clone()),
            CountingBlobStore::new(InMemoryBlobStore::with_limits(limits), counters.clone()),
        );
        let resources = fill(&store, pods, documents).await;
        let filled = start.elapsed();
        let memory = resident_bytes().saturating_sub(before);

        let issuer = BenchKey::generate();
        let app = assemble_app(store, &issuer, 10_000);
        let key = Arc::new(BenchKey::generate());
        // As many users in every world, evenly spread, so that caches help each world the same.
        let users: Vec<User> = (0..users)
            .map(|i| {
                let pod = i * pods / users;
                let token = mint_access_token_webid(&issuer, &key.thumbprint, &owner(pod));
                User {
                    pod,
                    pods,
                    documents,
                    key: key.clone(),
                    token,
                }
            })
            .collect();

        let mut measured = Vec::new();
        for (name, expected, request) in kinds(documents) {
            let (mut calls, mut times, mut bytes) = (Vec::new(), Vec::new(), 0);
            let mut in_time = true;
            for i in 0..requests {
                let request = request(&users[i % users.len()], i).to_request();
                let (window, start) = (counters.snapshot(), Instant::now());
                let (status, length) = drive_once(&app, request).await;
                times.push(start.elapsed().as_micros() as u64);
                // The server gives up a query at the time limit of a request.
                in_time = status != 504;
                assert!(!in_time || status == expected, "{name}: status {status}");
                calls.push(counters.snapshot().since(&window).total_backend_ops());
                bytes = bytes.max(length);
                // A slow kind of request gets as many samples as fit in a few seconds.
                if !in_time || times.iter().sum::<u64>() > 5_000_000 {
                    break;
                }
            }
            calls.sort_unstable();
            times.sort_unstable();
            let time = percentiles(&times);
            measured.push(json!({
                "request": name,
                "answered_in_time": in_time,
                "work": { "store_calls": calls[calls.len() / 2], "most_store_calls": calls.last(),
                          "answer_bytes": bytes },
                "micros": { "p50": time.p50, "p99": time.p99, "requests": times.len() },
            }));
        }
        json!({
            "pods": pods, "documents_per_pod": documents, "resources": resources,
            "fill_seconds": filled.as_secs_f64(), "bytes_per_resource": memory / resources as u64,
            "requests": measured,
        })
    }

    fn sizes(args: &std::collections::HashMap<String, String>, name: &str, or: &str) -> Vec<usize> {
        let list = args.get(name).map_or(or, String::as_str);
        let sizes: Vec<usize> = list.split(',').map(|n| n.trim().parse().unwrap()).collect();
        assert!(
            sizes.iter().all(|n| *n > 0),
            "--{name} takes positive numbers"
        );
        sizes
    }

    pub fn main() {
        let args = parse_args();
        let requests = sizes(&args, "requests", "100")[0];
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut worlds = Vec::new();
        let servers = sizes(&args, "pods", "10,100");
        // Each user also asks for documents of both neighbours, who are no users themselves.
        let users = (servers.iter().min().unwrap() / 3).clamp(1, requests);
        for pods in servers {
            for documents in sizes(&args, "documents", "300") {
                let world = runtime.block_on(world(pods, documents, users, requests));
                println!(
                    "{pods} pods of {documents} documents, {} resources",
                    world["resources"]
                );
                for one in world["requests"].as_array().unwrap() {
                    let (work, micros) = (&one["work"], &one["micros"]);
                    let late = one["answered_in_time"] == false;
                    println!(
                        "  {:<40}{:>9} calls{:>10} us p50{:>10} us p99{}",
                        one["request"].as_str().unwrap(),
                        work["store_calls"].as_u64().unwrap(),
                        micros["p50"].as_u64().unwrap(),
                        micros["p99"].as_u64().unwrap(),
                        if late { "  given up" } else { "" }
                    );
                }
                worlds.push(world);
            }
        }
        if let Some(out) = args.get("out") {
            let report = json!({
                "benchmark": "solid-scale", "generated_unix": generated_unix(),
                "build_profile": build_profile(), "worlds": worlds,
            });
            write_json(out, &report);
        }
        if args.contains_key("check") {
            check(&worlds);
        }
    }

    /// Compare the calls of every request for one resource with those in the first world. A query
    /// may read more in a larger world, so it is only reported.
    fn check(worlds: &[Value]) {
        let calls = |world: &Value| -> Vec<(String, u64)> {
            let requests = world["requests"].as_array().unwrap().iter();
            let named = requests.map(|one| {
                let most = one["work"]["most_store_calls"].as_u64().unwrap();
                (one["request"].as_str().unwrap().to_owned(), most)
            });
            named
                .filter(|(name, _)| !name.starts_with("query"))
                .collect()
        };
        let first = calls(&worlds[0]);
        for world in &worlds[1..] {
            for (name, now) in calls(world) {
                let before = first.iter().find(|(other, _)| *other == name);
                let most = before.map_or(u64::MAX, |(_, calls)| *calls);
                assert!(
                    now <= most,
                    "{name}: {now} store calls with {} pods of {} documents, {most} at first",
                    world["pods"],
                    world["documents_per_pod"]
                );
            }
        }
    }
}
