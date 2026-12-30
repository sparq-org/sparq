//! Query and object consistency under delayed apply and storage failures.
use super::*;
use crate::tests::RealEnvVar;

const QUERY: &str =
    "SELECT ?v WHERE { GRAPH <https://pod.example/item> { <urn:s> <urn:p> ?v } } ORDER BY ?v";
const BARRIER: &str = "SOLID_SERVER_LWS_SPARQL_BARRIER_MS";
const INITIAL: &str = "<urn:s> <urn:p> \"initial\" .\n";

fn query(site: &Site, replica: &Server) -> RequestBuilder {
    site.signed(replica, Method::POST, "/sparql")
        .header("content-type", "application/sparql-query")
        .body(QUERY)
}

async fn answer(r: Response) -> Vec<String> {
    let data = body(r).await;
    let value = serde_json::from_str::<serde_json::Value>(&data).unwrap();
    let rows = value["results"]["bindings"].as_array().unwrap();
    rows.iter()
        .map(|row| row["v"]["value"].as_str().unwrap().to_owned())
        .collect()
}

async fn current_key(writer: &Server) -> String {
    writer.index.get_meta(ITEM).await.unwrap().blob_key
}

async fn fixture(site: &Site, writer: &Server) -> [String; 3] {
    site.upload(writer, "/item", "text/turtle", INITIAL).await;
    let acl = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>. <#access> a acl:Authorization; acl:agent <{WEBID}>; acl:accessTo <{ITEM}>; acl:mode acl:Read, acl:Write, acl:Control. \
         <#append> a acl:Authorization; acl:agent <{OTHER}>; acl:accessTo <{ITEM}>; acl:mode acl:Append."
    );
    site.upload(writer, "/item.acl", "text/turtle", &acl).await;
    for word in ["first", "second"] {
        site.patch(writer, "/item", word, OTHER).await;
    }
    let meta = writer.index.get_meta(ITEM).await.unwrap();
    assert_eq!(meta.append_seq, 2);
    let dir = sparq_lws_core::store::append_dir(&meta.blob_key);
    let names = writer.index.list_children(&dir).await.unwrap();
    assert_eq!(names.len(), 2);
    let insert = writer.index.get_meta(&names[0]).await.unwrap();
    let acl = writer.index.get_meta(&format!("{ITEM}.acl")).await.unwrap();
    [acl.blob_key, meta.blob_key, insert.blob_key]
}

#[test]
fn missing_acl_body_or_insert_refuses_get_and_the_whole_query() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let keys = fixture(&site, &writer).await;
        let image = site.image(&writer).await;
        let objects = site.writer(false).native_blobs(None).unwrap();
        for (i, key) in keys.iter().enumerate() {
            let (_dir, replica) = site.follow(&image, &writer.listener.url, 2000).await;
            let saved = objects.get(key).await.unwrap();
            objects.delete(key).await.unwrap();
            refused(site.read(&replica, "/item").await).await;
            if i == 0 {
                // Falling through to the root ACL would grant the owner and
                // deny this second agent. Neither verdict is valid.
                refused(site.for_agent(&replica, "/item", OTHER).await).await;
            }
            refused(query(&site, &replica).send().await.unwrap()).await;
            let unused = Directory::new();
            let cfg = site.follower(&unused, &writer.listener.url, 2000);
            assert!(cfg.bootstrap_replica(&image).await.is_err());
            objects.put(key, saved).await.unwrap();
            let expected = body(site.read(&writer, "/item").await).await;
            assert_eq!(body(site.read(&replica, "/item").await).await, expected);
            assert_eq!(
                answer(query(&site, &replica).send().await.unwrap()).await,
                ["first", "initial", "second"]
            );
            replica.stop().await;
        }
        writer.stop().await;
    });
}

#[test]
fn one_failed_read_on_either_server_refuses_the_query() {
    run(async {
        let _body = RealEnvVar::set(crate::ENV_BODY_CACHE_BYTES, Some("0"));
        let _acls = RealEnvVar::set(crate::ENV_ACL_CACHE_CAPACITY, Some("0"));
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let keys = fixture(&site, &writer).await;
        let (_dir, replica) = site
            .follow(&site.image(&writer).await, &writer.listener.url, 2000)
            .await;
        for server in [&writer, &replica] {
            for key in &keys {
                site.faults.fail(key);
                let message = refused(query(&site, server).send().await.unwrap()).await;
                assert!(!message.contains("injected"));
                assert!(site.faults.consumed(), "did not read the faulting key");
                assert_eq!(
                    answer(query(&site, server).send().await.unwrap()).await,
                    ["first", "initial", "second"]
                );
            }
        }
        replica.stop().await;
        writer.stop().await;
    });
}

// Force two real optimistic attempts to overlap an apply, then hold the
// fallback barrier. A missing WriteGate::change makes the first attempt
// return an old answer instead of going through a second read.
async fn overlap(site: &Site, writer: &Server, replica: &Server, expire: bool) {
    let (started, mut resume) = site.faults.block(current_key(writer).await);
    let mut running = tokio::spawn(query(site, replica).send());
    started.await.unwrap();
    let mut generation = String::new();
    for attempt in 0..2 {
        for n in 0..6 {
            generation = format!("value-{expire}-{attempt}-{n}");
            site.upload(
                writer,
                "/item",
                "text/turtle",
                &format!("<urn:s> <urn:p> \"{generation}\" ."),
            )
            .await;
        }
        at(replica, site.position(writer).await).await;
        let (retry, next) = site.faults.block(current_key(writer).await);
        resume.send(()).unwrap();
        tokio::select! {
            hit = retry => hit.unwrap(),
            response = &mut running => panic!("query failed to retry after apply: {}", response.unwrap().unwrap().text().await.unwrap()),
        }
        resume = next;
    }
    let before = site.position(writer).await;
    site.upload(writer, "/item", "text/turtle", INITIAL).await;
    let after = site.position(writer).await;
    assert!(after.seq > before.seq);
    sleep(Duration::from_millis(125)).await;
    // The query barrier blocks apply. It must not block the actor itself.
    let state = timeout(Duration::from_millis(600), replica.index.replica_history())
        .await
        .expect("apply queued ahead of the query while waiting for its gate")
        .unwrap();
    assert_eq!(state.position(), before);
    if expire {
        // Reads need the commit that the query holds back. They get it once the
        // query has used up its time, well before the request deadline.
        assert_eq!(body(site.read(replica, "/item").await).await, INITIAL);
        let reply = running.await.unwrap().unwrap();
        assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(resume.send(()).is_err(), "body work outlived its query");
    } else {
        resume.send(()).unwrap();
        assert_eq!(answer(running.await.unwrap().unwrap()).await, [generation]);
    }
    at(replica, after).await;
    assert_eq!(
        answer(query(site, replica).send().await.unwrap()).await,
        ["initial"]
    );
}

#[test]
fn overlapping_queries_retry_under_apply_and_release_the_barrier_in_time() {
    run(async {
        let _body = RealEnvVar::set(crate::ENV_BODY_CACHE_BYTES, Some("0"));
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.upload(&writer, "/item", "text/turtle", INITIAL).await;
        for expire in [false, true] {
            // The query that must finish gets room on a busy machine.
            let _held = RealEnvVar::set(BARRIER, (!expire).then_some("1900"));
            let (_dir, replica) = site
                .follow(&site.image(&writer).await, &writer.listener.url, 5000)
                .await;
            overlap(&site, &writer, &replica, expire).await;
            replica.stop().await;
        }
        writer.stop().await;
    });
}
