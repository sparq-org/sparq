//! The default server binary loads an RDF/XML file at startup (`rdfxml`, default ON).

/// The test below is compiled out without the feature, so it cannot notice `rdfxml` leaving
/// the default set.
#[test]
fn rdfxml_is_a_default_feature() {
    let default = include_str!("../Cargo.toml")
        .lines()
        .find(|line| line.starts_with("default = ["))
        .unwrap();
    assert!(default.contains("\"rdfxml\""), "{default}");
}

#[cfg(all(feature = "server", feature = "rdfxml"))]
mod startup {
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    struct Server(Child);

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[tokio::test]
    async fn startup_file_may_be_rdfxml() {
        let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("startup.rdf");
        std::fs::write(
            &file,
            r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:ex="http://ex/">
             <rdf:Description rdf:about="http://ex/s"><ex:p rdf:resource="http://ex/o"/></rdf:Description>
           </rdf:RDF>"#,
        )
        .unwrap();
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_sparq-server"))
            .args([
                file.to_str().unwrap(),
                "--format",
                "rdfxml",
                "--addr",
                &addr.to_string(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut server = Server(child);
        let request = reqwest::Client::new()
            .get(format!("http://{addr}/sparql"))
            .query(&[("query", "ASK { <http://ex/s> <http://ex/p> <http://ex/o> }")]);
        for _ in 0..200 {
            if let Ok(response) = request.try_clone().unwrap().send().await {
                let body = response.text().await.unwrap();
                assert!(body.contains("true"), "{body}");
                return;
            }
            assert!(
                server.0.try_wait().unwrap().is_none(),
                "the server exited at startup"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the server did not answer");
    }
}
