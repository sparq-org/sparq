//! The website replays the `cli` transcripts in `site/src/data/terminal-walkthroughs.json`.
//! This test runs every command in them against the built binary and compares stdout, so
//! the page cannot drift from the CLI. After an intended change, copy the printed output
//! into that file.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// One command of a transcript, and the output lines recorded below it.
#[derive(Debug, PartialEq)]
struct Exchange {
    command: String,
    output: Vec<String>,
}

/// `$ ` starts a command, `> ` continues it, and every other line is output.
fn parse(transcript: &Value) -> Vec<Exchange> {
    let mut exchanges: Vec<Exchange> = Vec::new();
    for line in transcript.as_array().expect("transcript is an array") {
        let line = line.as_str().expect("transcript lines are strings");
        if let Some(command) = line.strip_prefix("$ ") {
            exchanges.push(Exchange {
                command: command.to_owned(),
                output: Vec::new(),
            });
            continue;
        }
        let current = exchanges
            .last_mut()
            .expect("a transcript starts with a command");
        match line.strip_prefix("> ") {
            Some(more) if current.output.is_empty() => {
                current.command.push('\n');
                current.command.push_str(more);
            }
            _ => current.output.push(line.to_owned()),
        }
    }
    exchanges
}

#[test]
fn site_transcripts_match_the_cli() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let file = manifest_dir.join("../../site/src/data/terminal-walkthroughs.json");
    let json = match std::fs::read_to_string(&file) {
        Ok(json) => json,
        // Only the crate packaged for crates.io has no website next to it.
        Err(_) if !manifest_dir.join("../../site").is_dir() => return,
        Err(e) => panic!("{}: {e}", file.display()),
    };
    let walkthroughs: Value = serde_json::from_str(&json).expect("valid JSON");

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("site-walkthrough");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let data: Vec<&str> = walkthroughs["data"]
        .as_array()
        .expect("data is an array")
        .iter()
        .map(|line| line.as_str().expect("data lines are strings"))
        .collect();
    let name = walkthroughs["file"].as_str().expect("file is a string");
    std::fs::write(dir.join(name), data.join("\n") + "\n").expect("write the dataset");

    // The page shows `sparq-cli ...`, so put the built binary first on PATH.
    let bin_dir = Path::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .parent()
        .expect("the binary has a directory");
    let mut path = bin_dir.as_os_str().to_owned();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());

    let steps = walkthroughs["cli"].as_array().expect("cli is an array");
    assert!(!steps.is_empty(), "no CLI steps recorded");
    for step in steps {
        let recorded = parse(&step["transcript"]);
        assert!(!recorded.is_empty(), "{} records no command", step["id"]);
        for exchange in recorded {
            let run = Command::new("sh")
                .args(["-c", &exchange.command])
                .current_dir(&dir)
                .env("PATH", &path)
                .output()
                .expect("run sh");
            assert!(
                run.status.success(),
                "`{}` failed: {}",
                exchange.command,
                String::from_utf8_lossy(&run.stderr)
            );
            let actual: Vec<String> = String::from_utf8(run.stdout)
                .expect("stdout is UTF-8")
                .lines()
                .map(str::to_owned)
                .collect();
            assert_eq!(
                actual, exchange.output,
                "the website's recorded output of `{}` (right) is out of date",
                exchange.command
            );
        }
    }
}
