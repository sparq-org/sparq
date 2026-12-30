use std::process::Command;

#[test]
fn operator_report_matches_fixed_rows_and_excludes_setup() {
    let output = Command::new(env!("CARGO_BIN_EXE_alloc_track"))
        .args(["--operators-only", "--scale", "2000", "--iters", "3"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let tsv = String::from_utf8(output.stdout).unwrap();
    let mut lines = tsv.lines();
    assert_eq!(lines.next(), Some("op\tallocs\tpeak_bytes\trows\tstatus"));
    for row in include_str!("../expected-rows.tsv").lines() {
        if row.starts_with('#') {
            continue;
        }
        let (name, expected) = row.split_once('\t').unwrap();
        let fields: Vec<_> = lines.next().unwrap().split('\t').collect();
        assert_eq!(fields.len(), 5);
        assert_eq!(fields[0], name);
        assert!(fields[1].parse::<u64>().unwrap() > 0, "{name}");
        assert!(fields[2].parse::<u64>().unwrap() > 0, "{name}");
        assert_eq!(fields[3], expected, "{name}");
        assert_eq!(fields[4], "ok", "{name}");
    }
    assert_eq!(lines.next(), None);
}
