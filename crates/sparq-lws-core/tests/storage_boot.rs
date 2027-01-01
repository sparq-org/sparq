//! Exercise native boot decisions through the real executable and literal environment names.
#![cfg(not(target_arch = "wasm32"))]

mod common;
use common::process::{Directory, Process};
use std::io::{Error, ErrorKind};

fn refuses(values: &[(&str, &str)], expected: &str) -> String {
    Process::start(env!("CARGO_BIN_EXE_sparq-lws-core"), values)
        .assert_boot_refusal(Error::new(ErrorKind::InvalidInput, expected.to_owned()))
}

#[cfg(all(target_os = "linux", feature = "embedded-sparq", feature = "blob-fs"))]
fn journal_lengths(dir: &std::path::Path) -> Vec<u64> {
    let mut lengths = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            lengths.extend(journal_lengths(&path));
        } else if matches!(
            path.file_name().unwrap().to_str(),
            Some("wal.log" | "txn.log")
        ) {
            lengths.push(std::fs::metadata(path).unwrap().len());
        }
    }
    lengths
}

#[test]
fn native_boot_refuses_conflicting_paths_and_backend_selection() {
    let dir = Directory::new();
    let path = dir.0.to_str().unwrap();
    refuses(
        &[
            ("SOLID_SERVER_DATA_DIR", path),
            ("SOLID_SERVER_SPARQ_DIR", "old"),
        ],
        "SOLID_SERVER_DATA_DIR and SOLID_SERVER_SPARQ_DIR cannot be set together",
    );
    for backend in ["memory", "http", "unknown", ""] {
        refuses(
            &[
                ("SOLID_SERVER_DATA_DIR", path),
                ("PSS_SPARQ_BACKEND", backend),
            ],
            "SOLID_SERVER_DATA_DIR requires PSS_SPARQ_BACKEND=embedded; \
             unset PSS_SPARQ_BACKEND or set it to embedded",
        );
    }
    assert!(std::fs::read_dir(&dir.0).unwrap().next().is_none());
}

#[test]
fn native_boot_keeps_the_durable_index_ephemeral_blob_guard() {
    let dir = Directory::new();
    for backend in ["embedded", "http"] {
        for allow in ["0", "1"] {
            refuses(
                &[
                    ("PSS_SPARQ_BACKEND", backend),
                    ("SOLID_SERVER_SPARQ_DIR", dir.0.to_str().unwrap()),
                    ("SOLID_SERVER_ALLOW_INCONSISTENT_DURABILITY", allow),
                ],
                "a durable/shared SPARQ index requires a durable blob store; \
                 the in-memory blob store is ephemeral",
            );
        }
    }
    assert!(std::fs::read_dir(&dir.0).unwrap().next().is_none());
}

#[test]
fn native_boot_refuses_invalid_lock_wait_values() {
    for value in ["-1", "bad", "0.5"] {
        refuses(
            &[("SOLID_SERVER_WAIT_FOR_LOCK_SECS", value)],
            "SOLID_SERVER_WAIT_FOR_LOCK_SECS must be a non-negative integer in seconds",
        );
    }
}

#[cfg(feature = "sparql-endpoint")]
#[test]
fn native_boot_refuses_an_out_of_range_query_barrier() {
    for (value, refusal) in [
        ("0", "must be a positive integer"),
        ("2000", "must be positive and less than 2000 ms"),
    ] {
        Process::start(
            env!("CARGO_BIN_EXE_sparq-lws-core"),
            &[("SOLID_SERVER_LWS_SPARQL_BARRIER_MS", value)],
        )
        .assert_boot_refusal(format!("SOLID_SERVER_LWS_SPARQL_BARRIER_MS {refusal}"));
    }
}

#[cfg(not(feature = "blob-object"))]
#[test]
fn native_boot_refuses_object_url_without_feature_before_creating_data() {
    let dir = Directory::new();
    let stderr = refuses(
        &[
            ("SOLID_SERVER_DATA_DIR", dir.0.to_str().unwrap()),
            ("SOLID_SERVER_BLOB_URL", "file:///private-object-location/"),
        ],
        "SOLID_SERVER_BLOB_URL requires the opt-in `blob-object` build feature",
    );
    assert!(!stderr.contains("private-object-location"), "{stderr}");
    assert!(std::fs::read_dir(&dir.0).unwrap().next().is_none());
}

#[cfg(all(feature = "embedded-sparq", not(feature = "blob-fs")))]
#[test]
fn data_directory_boot_refuses_the_missing_filesystem_adapter() {
    let dir = Directory::new();
    Process::start(
        env!("CARGO_BIN_EXE_sparq-lws-core"),
        &[("SOLID_SERVER_DATA_DIR", dir.0.to_str().unwrap())],
    )
    .assert_boot_refusal(Error::new(
        ErrorKind::Unsupported,
        format!(
            "SOLID_SERVER_DATA_DIR cannot boot: the filesystem blob store is not built in; \
             enable the `blob-fs` feature (requested {})",
            dir.0.join("blobs").display()
        ),
    ));
    assert!(dir.0.join("format.json").is_file());
    assert!(!dir.0.join("blobs").exists());
    // The failed blob constructor must drop and join the index actor.
    drop(sparq_lws_core::store::EmbeddedSparqClient::open_or_create(&dir.0.join("index")).unwrap());
}

#[cfg(not(feature = "embedded-sparq"))]
#[test]
fn data_directory_boot_requires_the_embedded_feature() {
    let dir = Directory::new();
    Process::start(
        env!("CARGO_BIN_EXE_sparq-lws-core"),
        &[("SOLID_SERVER_DATA_DIR", dir.0.to_str().unwrap())],
    )
    .assert_boot_refusal(
        "PSS_SPARQ_BACKEND=embedded requires the `embedded-sparq` build feature (ON by \
         default; this binary was built with --no-default-features) — rebuild with the \
         default feature set, or use PSS_SPARQ_BACKEND=memory.",
    );
    assert!(std::fs::read_dir(&dir.0).unwrap().next().is_none());
}

/// App Service and Container Apps answer for the system-assigned identity unless the
/// token request names a user-assigned one.
#[cfg(all(
    feature = "crypt-azure-kv",
    feature = "embedded-sparq",
    feature = "blob-fs"
))]
#[test]
fn azure_boot_requests_a_token_for_the_configured_client_id() {
    use std::io::{Read, Write};

    let dir = Directory::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/msi/token", listener.local_addr().unwrap());
    let identity = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        // A refusal ends the boot without a vault.
        stream
            .write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n\r\n")
            .unwrap();
        String::from_utf8(request).unwrap()
    });
    let output = Process::start(
        env!("CARGO_BIN_EXE_sparq-lws-core"),
        &[
            ("SOLID_SERVER_DATA_DIR", dir.0.to_str().unwrap()),
            ("SOLID_SERVER_CRYPT_PROVIDER", "azure-kv"),
            (
                "SOLID_SERVER_CRYPT_AZURE_KEY_URL",
                "https://sparq-lws.vault.azure.net/keys/blob-kek",
            ),
            ("IDENTITY_ENDPOINT", &endpoint),
            ("IDENTITY_HEADER", "header"),
            ("AZURE_CLIENT_ID", " 1111-2222 "),
        ],
    )
    .finish();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("AZURE_CLIENT_ID"), "{stderr}");
    let request = identity.join().unwrap();
    let target = request.split(' ').nth(1).unwrap();
    assert!(target.ends_with("&client_id=1111-2222"), "{target}");
}

#[cfg(target_os = "linux")]
#[test]
fn native_server_drains_on_terminate_and_interrupt() {
    #[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
    let dir = Directory::new();
    let configurations: &[&[(&str, &str)]] = &[
        &[],
        #[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
        &[
            ("SOLID_SERVER_DATA_DIR", dir.0.to_str().unwrap()),
            // Only this disposable directory permits fixtures in a durable backend.
            ("SOLID_SERVER_SEED_DEMO", "1"),
            ("SOLID_SERVER_ALLOW_SEED_NONMEMORY", "1"),
        ],
    ];
    for values in configurations {
        for signal in ["-TERM", "-INT"] {
            let mut process = Process::start(env!("CARGO_BIN_EXE_sparq-lws-core"), values);
            process.wait_signal_handlers();
            #[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
            if !values.is_empty() {
                assert!(journal_lengths(&dir.0.join("index"))
                    .iter()
                    .any(|len| *len > 0));
            }
            process.signal(signal);
            assert_eq!(process.finish().status.code(), Some(0));
            #[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
            if !values.is_empty() {
                let lengths = journal_lengths(&dir.0.join("index"));
                assert!(!lengths.is_empty());
                assert!(lengths.iter().all(|len| *len == 0));
                drop(
                    sparq_lws_core::store::EmbeddedSparqClient::open_or_create(
                        &dir.0.join("index"),
                    )
                    .unwrap(),
                );
            }
        }
    }
    #[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
    {
        assert!(dir.0.join("format.json").is_file());
        assert!(dir.0.join("index").is_dir());
        for path in ["blobs/objects", "blobs/pool", "blobs/tmp"] {
            assert!(dir.0.join(path).is_dir(), "missing {path}");
        }
    }
}

#[test]
fn native_boot_refuses_an_access_control_system_it_cannot_run() {
    let system = |values: &[(&str, &str)], expected: &str| {
        Process::start(env!("CARGO_BIN_EXE_sparq-lws-core"), values).assert_boot_refusal(expected);
    };
    let name = "SOLID_SERVER_ACCESS_CONTROL";
    system(
        &[(name, "acl")],
        "SOLID_SERVER_ACCESS_CONTROL: unknown access control system `acl`: use wac or acp",
    );
    if !cfg!(feature = "acp") {
        system(
            &[(name, "acp")],
            "SOLID_SERVER_ACCESS_CONTROL: this server was built without the `acp` feature",
        );
        return;
    }
    system(
        &[(name, "acp"), ("SOLID_SERVER_PROTOCOL", "lws")],
        "SOLID_SERVER_ACCESS_CONTROL is for the Solid surface: the LWS surface has access control \
         of its own",
    );
    for seed in ["SOLID_SERVER_SEED_BENCH", "SOLID_SERVER_SEED_DEMO"] {
        system(
            &[(name, "acp"), (seed, "1")],
            "the bench and demo seeds need SOLID_SERVER_ACCESS_CONTROL=wac",
        );
    }
}

/// Other users' access to an existing data directory is reported once and left as it is; group
/// access (a Kubernetes volume root with `fsGroup`) is not reported.
#[cfg(all(target_os = "linux", feature = "embedded-sparq", feature = "blob-fs"))]
#[test]
fn boot_warns_when_other_users_can_access_an_existing_data_directory() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Directory::new();
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    for (existing, expected, warnings) in [
        (None, 0o700, 0),
        (Some(0o700), 0o700, 0),
        (Some(0o2770), 0o2770, 0),
        (Some(0o755), 0o755, 1),
        (Some(0o701), 0o701, 1),
    ] {
        let data = dir
            .0
            .join(format!("parent-{expected:o}-{}/data", existing.is_some()));
        if let Some(bits) = existing {
            std::fs::create_dir_all(&data).unwrap();
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(bits)).unwrap();
        }
        let mut process = Process::start(
            env!("CARGO_BIN_EXE_sparq-lws-core"),
            &[("SOLID_SERVER_DATA_DIR", data.to_str().unwrap())],
        );
        process.wait_signal_handlers();
        process.signal("-TERM");
        let output = process.finish();
        let log = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(0), "{log}");
        assert_eq!(
            log.matches("is accessible by other users").count(),
            warnings,
            "{existing:?}: {log}"
        );
        assert_eq!(mode(&data), expected);
        if existing.is_none() {
            assert_eq!(mode(data.parent().unwrap()), 0o700, "missing parent");
        }
        // Shutdown compacted the index into a new directory.
        for plane in ["index", "blobs"] {
            assert_eq!(mode(&data.join(plane)) & 0o777, 0o700, "{plane}");
        }
    }
}
