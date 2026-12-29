//! Linux Graph ingest probe. The driver supplies distinct subjects and one literal per node.
use sparq_core::Graph;
use std::{env, fs, hint::black_box, time::Instant};

fn main() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let path = args.next().unwrap();
    let count: usize = args.next().unwrap().parse().unwrap();
    let repetitions: u32 = args.next().unwrap().parse().unwrap();
    let input = (repetitions > 1).then(|| fs::read_to_string(&path).unwrap());
    let load = || match &input {
        Some(s) => Graph::load_str(black_box(s), "jsonld"),
        None => Graph::load_reader(fs::File::open(&path).map_err(|e| e.to_string())?, "jsonld"),
    };
    if input.is_some() {
        drop(load()?);
    }
    let start = Instant::now();
    for _ in 1..repetitions {
        black_box(load()?);
    }
    let graph = load()?;
    let nanos = start.elapsed().as_nanos();
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    // Check every triple outside the timed section, independently of both parsers.
    assert_eq!(graph.len(), count);
    let mut seen = vec![false; count];
    for [s, p, o] in graph.iter_ids() {
        let term = |id| graph.dict().term(id).to_string();
        let subject = term(s);
        let i = subject
            .strip_prefix("<urn:s:")
            .unwrap()
            .strip_suffix('>')
            .unwrap()
            .parse::<usize>()
            .unwrap();
        assert!(!std::mem::replace(&mut seen[i], true));
        assert_eq!(term(p), "<urn:name>");
        assert_eq!(term(o), format!("\"name{i}\""));
    }
    assert!(seen.into_iter().all(|v| v));
    println!("{} {}", nanos / u128::from(repetitions), peak);
    Ok(())
}
