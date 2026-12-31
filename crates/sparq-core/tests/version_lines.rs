//! `VERSION "1.2"` is a line of its own in N-Triples and N-Quads. The loaders that build on disk
//! read it too. `crates/sparq-conformance/tests/rdf12_turtle_forms.rs` covers those in memory.
#![cfg(feature = "mmap")]

use sparq_core::Graph;

#[test]
fn builds_on_disk_read_the_version() {
    let base = std::env::temp_dir().join(format!("sparq-version-lines-{}", std::process::id()));
    let statement = "<e:s> <e:p> <e:o> .";
    let build = |doc: &str, format: &str| {
        let dir = base.join(format);
        let result = if format == "nquads" {
            Graph::build_external_quads(doc.as_bytes(), format, &dir, 64)
        } else {
            Graph::build_external(doc.as_bytes(), format, &dir, 64)
        };
        result.map(|()| Graph::open(&dir).unwrap().len())
    };
    std::fs::create_dir_all(&base).unwrap();
    for format in ["ntriples", "nquads"] {
        for doc in [
            format!("VERSION \"1.2\"\n{statement}\n"),
            format!("{statement}\n VERSION \"1.2\" # the last line"),
        ] {
            assert_eq!(build(&doc, format), Ok(1), "{format}: {doc:?}");
        }
        for doc in [
            format!("VERSION \"1.2\" {statement}\n"),
            format!("VERSION\n{statement}\n"),
            format!("version \"1.2\"\n{statement}\n"),
        ] {
            assert!(build(&doc, format).is_err(), "{format}: {doc:?}");
        }
    }
    std::fs::remove_dir_all(&base).unwrap();
}
