//! Case selection and evidence for one part of a sharded live test.
//!
//! `SPARQ_QUERY_CASE_PART=i/n` keeps every n-th case, starting at case i.
//! `SPARQ_QUERY_CASE_EVIDENCE` names a new file that receives the complete
//! scope, then one line for each case whose checks have finished. A partial
//! selection without that file is refused: the shard aggregate accepts a live
//! test only when the parts recorded there add up to the whole scope.
//!
//! `SPARQ_QUERY_CASE_PART=representative:i/n` selects from the bounded program
//! selection of the runs after merges instead. The evidence repeats that word, so it
//! never counts towards the complete sweep. A test without such a selection
//! refuses the value.
use std::{fs::File, io::Write};

const REPRESENTATIVE: &str = "representative:";

pub(crate) struct CasePart {
    selected: Vec<String>,
    passed: std::collections::BTreeSet<String>,
    evidence: Option<File>,
}

fn parse_part(text: &str) -> Option<(usize, usize)> {
    let (index, parts) = text.split_once('/')?;
    let (index, parts) = (index.parse().ok()?, parts.parse().ok()?);
    (1 <= index && index <= parts).then_some((index, parts))
}

fn select(scope: &[String], index: usize, parts: usize) -> Vec<String> {
    assert!(
        parts <= scope.len(),
        "{parts} parts for {} cases",
        scope.len()
    );
    let kept = scope.iter().skip(index - 1).step_by(parts);
    kept.cloned().collect()
}

impl CasePart {
    pub(crate) fn from_env(scope: &[String]) -> Self {
        Self::new(scope, "", std::env::var("SPARQ_QUERY_CASE_PART").ok())
    }

    /// As `from_env`, for a test that also has a representative selection.
    pub(crate) fn from_env_or_representative(scope: &[String], bounded: &[String]) -> Self {
        assert!(bounded.iter().all(|item| scope.contains(item)));
        let part = std::env::var("SPARQ_QUERY_CASE_PART").ok();
        match part.as_deref().and_then(|p| p.strip_prefix(REPRESENTATIVE)) {
            Some(part) => Self::new(bounded, REPRESENTATIVE, Some(part.into())),
            None => Self::new(scope, "", part),
        }
    }

    fn new(scope: &[String], label: &str, part: Option<String>) -> Self {
        let path = std::env::var_os("SPARQ_QUERY_CASE_EVIDENCE");
        assert!(
            part.is_none() || path.is_some(),
            "SPARQ_QUERY_CASE_PART requires SPARQ_QUERY_CASE_EVIDENCE"
        );
        let part = part.unwrap_or_else(|| "1/1".into());
        let (index, parts) =
            parse_part(&part).unwrap_or_else(|| panic!("invalid SPARQ_QUERY_CASE_PART: {part}"));
        let selected = select(scope, index, parts);
        // One file holds one selection: an existing file is an error.
        let mut evidence = path.map(|path| File::create_new(path).unwrap());
        if let Some(file) = &mut evidence {
            let mut text = format!("part {label}{part}\n");
            for id in scope {
                assert!(!id.contains(char::is_whitespace), "case identity: {id}");
                text += &format!("scope {id}\n");
            }
            file.write_all(text.as_bytes()).unwrap();
        }
        if parts > 1 {
            eprintln!(
                "Case part {label}{part}: {} of {} cases",
                selected.len(),
                scope.len()
            );
        }
        Self {
            selected,
            passed: Default::default(),
            evidence,
        }
    }

    pub(crate) fn selects(&self, id: &str) -> bool {
        self.selected.iter().any(|selected| selected == id)
    }

    pub(crate) fn passed(&mut self, id: &str) {
        assert!(self.selects(id) && self.passed.insert(id.to_owned()));
        if let Some(file) = &mut self.evidence {
            file.write_all(format!("passed {id}\n").as_bytes()).unwrap();
        }
    }

    pub(crate) fn finish(self) {
        assert_eq!(
            self.passed.len(),
            self.selected.len(),
            "a selected case did not run"
        );
    }
}

#[test]
fn case_parts_are_disjoint_and_complete() {
    let scope: Vec<String> = (0..23).map(|n| format!("case-{n}")).collect();
    for parts in 1..=scope.len() {
        let mut union: Vec<_> = (1..=parts).flat_map(|i| select(&scope, i, parts)).collect();
        union.sort();
        let mut expected = scope.clone();
        expected.sort();
        assert_eq!(union, expected);
    }
    for invalid in [
        "",
        "1",
        "0/2",
        "3/2",
        "1/0",
        "a/2",
        "1/2/3",
        "-1/2",
        "representative:1/2",
    ] {
        assert_eq!(parse_part(invalid), None, "{invalid}");
    }
    assert!(std::panic::catch_unwind(|| select(&scope, 1, scope.len() + 1)).is_err());
}
