//! Differential wire test over a reproducible shuffle of mutation kinds.
use super::*;

#[derive(Debug, PartialEq)]
struct Representation {
    status: StatusCode,
    headers: Vec<Vec<axum::http::HeaderValue>>,
    body: Bytes,
}

async fn get(site: &Site, server: &Server, path: &str, agent: Option<&str>) -> Representation {
    let r = match agent {
        Some(agent) => site.for_agent(server, path, agent).await,
        None => site.live(server, path).await,
    };
    let headers = ["etag", "link", "wac-allow", "content-type"]
        .iter()
        .map(|&name| r.headers().get_all(name).iter().cloned().collect())
        .collect();
    Representation {
        status: r.status(),
        headers,
        body: r.bytes().await.unwrap(),
    }
}

async fn compare(site: &Site, writer: &Server, replica: &Server, path: &str) {
    for agent in [Some(WEBID), Some(OTHER), None] {
        let (expected, received) = tokio::join!(
            get(site, writer, path, agent),
            get(site, replica, path, agent)
        );
        assert_eq!(received, expected, "GET {path} as {agent:?}");
        if agent == Some(WEBID) && path == "/" {
            assert_eq!(expected.status, StatusCode::OK);
            for (name, values) in ["etag", "link", "wac-allow"].iter().zip(&expected.headers) {
                assert!(!values.is_empty(), "missing {name}");
            }
            let listing = std::str::from_utf8(&expected.body).unwrap();
            assert!(listing.contains(ITEM), "listing omitted item: {listing}");
        }
    }
}

#[test]
fn randomized_history_matches_status_headers_bodies_and_listing_for_three_agents() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.upload(&writer, "/item", "text/turtle", "<urn:s> <urn:p> 1 .")
            .await;
        site.put(&writer, "/old", "old").await;
        let (_dir, replica) = site
            .follow(&site.image(&writer).await, &writer.listener.url, 2500)
            .await;
        let mut removable = vec!["/old".to_owned()];
        let mut seed: u32 = 0x519a_3d12;
        let mut choose = |count: usize| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % count
        };
        let agent = format!("<#friend> a acl:Authorization; acl:agent <{OTHER}>; acl:accessTo <{BASE_URL}/>; acl:default <{BASE_URL}/>; acl:mode acl:Read.");
        let public = format!("<#public> a acl:Authorization; acl:agentClass <http://xmlns.com/foaf/0.1/Agent>; acl:accessTo <{BASE_URL}/>; acl:default <{BASE_URL}/>; acl:mode acl:Read.");
        for (round, rules) in [agent.as_str(), &public, ""].into_iter().enumerate() {
            let mut actions = ["PUT", "POST", "PATCH", "DELETE", "ACL"];
            for n in (1..actions.len()).rev() {
                actions.swap(n, choose(n + 1));
            }
            for action in actions {
                let word = format!("sample-{round}-{}", choose(100_000));
                let path = match action {
                    "PUT" => {
                        let path = format!("/nested/{word}");
                        site.put(&writer, &path, &word).await;
                        compare(&site, &writer, &replica, "/nested/").await;
                        removable.push(path.clone());
                        path
                    }
                    "POST" => {
                        let r = site
                            .signed(&writer, Method::POST, "/")
                            .header("slug", &word)
                            .header("content-type", "text/plain")
                            .body(word.clone())
                            .send()
                            .await
                            .unwrap();
                        assert_eq!(r.status(), StatusCode::CREATED);
                        let path = r.headers()["location"]
                            .to_str()
                            .unwrap()
                            .strip_prefix(BASE_URL)
                            .unwrap()
                            .to_owned();
                        removable.push(path.clone());
                        path
                    }
                    "PATCH" => {
                        site.patch(&writer, "/item", &word, WEBID).await;
                        "/item".into()
                    }
                    "DELETE" => {
                        let path = removable.swap_remove(choose(removable.len()));
                        let r = site
                            .signed(&writer, Method::DELETE, &path)
                            .send()
                            .await
                            .unwrap();
                        assert!(r.status().is_success());
                        assert_eq!(
                            site.read(&replica, &path).await.status(),
                            StatusCode::NOT_FOUND
                        );
                        if path.starts_with("/nested/") {
                            compare(&site, &writer, &replica, "/nested/").await;
                        }
                        path
                    }
                    "ACL" => {
                        site.upload(&writer, "/.acl", "text/turtle", &root_acl(rules))
                            .await;
                        compare(&site, &writer, &replica, "/.acl").await;
                        let other = site.for_agent(&replica, "/item", OTHER).await;
                        assert_eq!(
                            other.status(),
                            if rules.is_empty() {
                                StatusCode::FORBIDDEN
                            } else {
                                StatusCode::OK
                            }
                        );
                        assert_eq!(
                            site.live(&replica, "/item").await.status().is_success(),
                            rules == public
                        );
                        "/item".into()
                    }
                    _ => unreachable!(),
                };
                compare(&site, &writer, &replica, &path).await;
                compare(&site, &writer, &replica, "/").await;
                at(&replica, site.position(&writer).await).await;
            }
        }
        replica.stop().await;
        writer.stop().await;
    });
}
