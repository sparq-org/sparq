#![cfg(feature = "rl-oracle")]

use sparq_reason_diff::rl::{load_disposition, load_golden, sparq_rl_closure_lines};
use std::path::Path;

fn fixture<T>(body: &str, load: fn(&Path) -> Result<T, String>) -> Result<T, String> {
    let path = std::env::temp_dir().join(format!(
        "reason-diff-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap()
    ));
    std::fs::write(&path, body).unwrap();
    let result = load(&path);
    std::fs::remove_file(path).unwrap();
    result
}

#[test]
fn blank_node_text_is_ordinary_data() {
    for line in [
        r#"<urn:a> <urn:p> "example _:label" ."#,
        "<urn:a_:b> <urn:p> <urn:c> .",
        r#"<urn:a> <urn:p> <<( <urn:b> <urn:q> "_:text" )>> ."#,
    ] {
        let closure = sparq_rl_closure_lines(line).unwrap();
        assert!(closure.contains(&line.to_string()), "{closure:?}");
        let golden = fixture(&format!("# tool: v1\n{line}"), load_golden).unwrap();
        assert_eq!(golden.lines, [line]);
    }
    for object in ["_:label", "<<( _:label <urn:q> <urn:c> )>>"] {
        let nt = format!("<urn:a> <urn:p> {object} .");
        assert!(sparq_rl_closure_lines(&nt)
            .unwrap_err()
            .contains("blank node"));
    }
}

#[test]
fn normalization_cannot_hide_a_blank_node_in_the_golden() {
    let body = "# tool: v1\n<http://www.w3.org/2002/07/owl#Thing> <urn:p> _:b .";
    assert!(fixture(body, load_golden)
        .unwrap_err()
        .contains("blank node"));
}

#[test]
fn golden_requires_one_nonempty_pin() {
    for header in [
        "# tool:   ",
        "# tool: v1\n# tool: v2",
        "# tool: v1\n# tool: v1",
    ] {
        assert!(fixture(header, load_golden)
            .unwrap_err()
            .contains("# tool:"));
    }
}

#[test]
fn a_second_declaration_cannot_override_the_first() {
    for extra in ["disposition: TEMP", "reason: first"] {
        let body = format!(
            "{extra}\ndisposition: PERMANENT\nreason: second\noracle-only: <urn:a> <urn:p> <urn:b> ."
        );
        assert!(fixture(&body, load_disposition).is_err(), "{extra}");
    }
}

#[test]
fn empty_difference_entries_are_not_triples() {
    for side in ["oracle-only", "sparq-only"] {
        let body = format!("disposition: PERMANENT\nreason: mismatch\n{side}:  ");
        assert!(fixture(&body, load_disposition).is_err(), "{side}");
    }
}

#[test]
fn a_disposition_cannot_pin_a_blank_node() {
    let body = "disposition: PERMANENT\nreason: mismatch\nsparq-only: _:b <urn:p> <urn:c> .";
    assert!(fixture(body, load_disposition)
        .unwrap_err()
        .contains("blank node"));
}
