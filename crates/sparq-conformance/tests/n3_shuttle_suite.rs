//! The generated N3 parser (`sparq_reason::n3::generated`, #3041) and the hand-written one
//! read every file of the N3 suites the same. `scripts/fetch-inference-suites.sh` fetches
//! the suites. CI runs this in the inference job, which looks for the `TOTAL` line.

#[cfg(not(feature = "n3-shuttle"))]
#[test]
fn n3_shuttle_suite_skipped_without_feature() {
    eprintln!("SKIP: build with `--features n3-shuttle` to compare the N3 parsers");
}

#[cfg(feature = "n3-shuttle")]
mod gated {
    use sparq_reason::n3::parser::{self, Parsed};
    use sparq_reason::n3::{Rule, generated};
    use std::path::{Path, PathBuf};

    /// Files of the pinned suites that both parsers read, with the same result.
    const SAME: usize = 1576;

    /// Why the generated parser may refuse a file that the hand-written one reads.
    fn known(file: &str) -> bool {
        // `@keywords` is no longer N3, and no fixed token rules can describe it.
        file.starts_with("N3Tests/original/with_keywords/")
            // A statement without its final dot, which the grammar demands.
            || file == "N3Tests/cwm_includes/t10-ref.n3"
            // Must be refused as Turtle. The hand-written parser forgives these faults in N3.
            || file.contains("-bad-")
    }

    fn files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files(&path, out);
            } else if path.extension().is_some_and(|e| e == "n3" || e == "ttl") {
                out.push(path);
            }
        }
    }

    fn everything(p: &Parsed) -> String {
        let rules = |rs: &[Rule]| {
            let sides = rs.iter().map(|r| (&r.premise, &r.conclusion));
            format!("{:?}", sides.collect::<Vec<_>>())
        };
        let (forward, backward) = (rules(&p.rules), rules(&p.backward_rules));
        format!("{:?}\n{forward}\n{backward}\n{}", p.facts, p.base)
    }

    #[test]
    fn the_parsers_read_the_n3_suites_the_same() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/w3c/n3/tests");
        if !root.exists() {
            eprintln!(
                "SKIP: no {}, run scripts/fetch-inference-suites.sh",
                root.display()
            );
            return;
        }
        let mut paths = Vec::new();
        files(&root, &mut paths);
        paths.sort();
        let (mut same, mut wrong) = (0, Vec::new());
        for path in &paths {
            let file = path.strip_prefix(&root).unwrap().to_str().unwrap();
            // One file is not UTF-8.
            let Ok(src) = std::fs::read_to_string(path) else {
                continue;
            };
            let base = format!("https://w3c.github.io/N3/tests/{file}");
            let hand = parser::parse_with_base(&src, &base).map(|p| everything(&p));
            let generated = generated::parse_with_base(&src, &base).map(|p| everything(&p));
            match (hand, generated) {
                (Ok(a), Ok(b)) if a == b => same += 1,
                (Ok(_), Ok(_)) => wrong.push(format!("{file}: read differently")),
                (Ok(_), Err(e)) if !known(file) => wrong.push(format!("{file}: refused: {e}")),
                (Err(e), Ok(_)) => wrong.push(format!("{file}: only generated: {e}")),
                (Ok(_) | Err(_), Err(_)) => {}
            }
        }
        println!("TOTAL n3-shuttle {same} {}", wrong.len());
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert_eq!(same, SAME);
    }
}
