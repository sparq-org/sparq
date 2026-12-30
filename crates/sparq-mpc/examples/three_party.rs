//! One program of a run with three computing parties (`sparq_mpc::three_party`).
//!
//! ```text
//! three_party run-id PLAN                        prints the plan with a new random identifier
//! three_party party ID PLAN LISTEN NEXT          one computing party, ID is 0, 1 or 2
//! three_party holder H PLAN FOLDER P0 P1 P2      one holder
//! three_party local PLAN FOLDER                  every program as a process on this machine
//!
//! three_party sparql-plan QUERY LIMITS                      prints the plan of a SPARQL query
//! three_party sparql-holder H PLAN QUERY LIMITS DATA P0 P1 P2    one holder with RDF data
//! three_party sparql QUERY LIMITS DATA…                     everything in this process
//! ```
//!
//! `PLAN` is a file, see `Plan::from_text`. `run-id` is for tests: in a real run the identifier comes
//! from random numbers of all programs, see `Plan::new`.
//! `LISTEN`, `NEXT`, `P0`, `P1` and `P2` are addresses like `127.0.0.1:7000`. The connections are
//! neither encrypted nor authenticated: use this program on a trusted network or inside a tunnel.
//!
//! A holder's folder has tab-separated files without a header. A missing file is an empty table.
//!
//! - `fact.tsv`: one key per join, an identity key for `distinct facts`, the group number, the value.
//! - `register-0.tsv`, `register-1.tsv`, …: the key and the amount.
//!
//! A key is an RDF term as N-Triples writes it. For `local`, `FOLDER` has one folder `holder-H` for
//! each holder.
//!
//! A party prints one line of JSON with the answer and the cost of each phase.
//! The `plan` field gives the plan digest in hash byte order as lowercase hex.
//!
//! For `sparql`, `QUERY` is a file with a query of the class in `sparq_mpc::three_party::sparql`,
//! and `DATA` is a file with the N-Quads of one holder. `LIMITS` has lines like those of a plan:
//! `fact 10 10`, one line `register 5 5` for each other table, `max-value 1000`, and for a query with
//! groups one line `group TERM` for each group, with an IRI or a string in N-Triples.
//! Use one register line per explicit block in text order, then one per EXISTS or NOT EXISTS.
//! The identity step takes no extra register limits or file.
//! One optional line `layout columns` or `layout rows` forces the layout.
//! Use `security checked` in PLAN or in the SPARQL LIMITS to request
//! the experimental, externally unreviewed checks before opening.
//! Holders and parties compare the query and the ordered group list through the plan.
//! Use identical query bytes, including white space.

use std::error::Error;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use sparq_core::Graph;
use sparq_mpc::three_party::sparql::{Limits, SumQuery};
use sparq_mpc::three_party::{
    connect_holder, connect_party, digest_hex, run, run_in_process, share_rows, Answer, FactRow,
    HolderRows, JoinKey, Layout, Outcome, Party, Plan, RegisterRow,
};

/// How long a program waits for the others to start. A holder first reads and checks its data.
const PATIENCE: Duration = Duration::from_secs(600);

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if let Err(error) = command(&args) {
        eprintln!("three_party {}: {error}", args.first().unwrap_or(&""));
        std::process::exit(1);
    }
}

fn command(args: &[&str]) -> Result<()> {
    match args[..] {
        ["run-id", plan] => run_id(plan),
        ["party", id, plan, listen, next] => party(id, plan, listen, next),
        ["holder", holder, plan, folder, p0, p1, p2] => {
            share(holder, plan, Path::new(folder), [p0, p1, p2])
        }
        ["local", plan, folder] => local(plan, Path::new(folder)),
        ["sparql-plan", query, limits] => sparql_plan(query, limits),
        ["sparql-holder", holder, plan, query, limits, data, p0, p1, p2] => {
            let (query, (limits, checked)) = (read_query(query)?, read_limits(limits)?);
            let plan = read_plan(plan)?;
            if checked && !plan.is_checked() {
                return Err("the holder requires security checked".into());
            }
            let rows = query.rows(&read_graph(data)?, &limits)?;
            send(holder, &plan, rows, [p0, p1, p2])
        }
        ["sparql", query, limits, ref data @ ..] => sparql(query, limits, data),
        _ => Err("see the comment at the top of the source for the arguments".into()),
    }
}

fn read_plan(path: &str) -> Result<Plan> {
    Ok(Plan::from_text(&std::fs::read_to_string(path)?)?)
}

fn run_id(plan: &str) -> Result<()> {
    let text = std::fs::read_to_string(plan)?;
    let query: String = text
        .lines()
        .filter(|l| !l.trim().starts_with("run "))
        .map(|l| format!("{l}\n"))
        .collect();
    let run = random_id()?;
    let hex: String = run.iter().map(|b| format!("{b:02x}")).collect();
    let text = format!("{query}run {hex}\n");
    Plan::from_text(&text)?;
    print!("{text}");
    Ok(())
}

fn random_id() -> Result<[u8; 32]> {
    let mut run = [0; 32];
    getrandom::fill(&mut run)?;
    Ok(run)
}

fn party(id: &str, plan: &str, listen: &str, next: &str) -> Result<()> {
    let (id, plan) = (id.parse()?, read_plan(plan)?);
    let listener = TcpListener::bind(listen)?;
    let mut links = connect_party(id, &listener, next, plan.holders(), PATIENCE)?;
    let begin = Instant::now();
    let mut party = Party::connect(id, links.next, links.previous, plan.digest())?;
    let outcome = run(&mut party, &plan, &mut links.holders)?;
    let seconds = begin.elapsed().as_secs_f64();
    party.finish()?;
    println!("{}", json(id, &outcome, seconds));
    Ok(())
}

fn json(id: usize, outcome: &Outcome, seconds: f64) -> String {
    let answer = match &outcome.answer {
        Answer::Totals(totals) => {
            let total = |t: &Option<u64>| t.map_or("null".into(), |t| t.to_string());
            format!(
                "[{}]",
                totals.iter().map(total).collect::<Vec<_>>().join(",")
            )
        }
        Answer::Above(above) => format!("{above:?}"),
    };
    let phases: Vec<String> = outcome
        .phases
        .iter()
        .map(|p| {
            format!(
                "{{\"name\":\"{}\",\"seconds\":{:.6},\"rounds\":{},\"sent_bytes\":{},\"input_bytes\":{}}}",
                p.name,
                p.time.as_secs_f64(),
                p.traffic.rounds,
                p.traffic.sent_bytes,
                p.traffic.input_bytes
            )
        })
        .collect();
    let phases = phases.join(",");
    let peak = peak_memory().map_or("null".into(), |bytes| bytes.to_string());
    let plan = digest_hex(&outcome.plan);
    format!(
        "{{\"party\":{id},\"plan\":\"{plan}\",\"answer\":{answer},\"seconds\":{seconds:.6},\"peak_memory_bytes\":{peak},\"phases\":[{phases}]}}"
    )
}

/// The most memory that this process has had. Linux only.
fn peak_memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"))?;
    Some(line.trim().strip_suffix(" kB")?.parse::<u64>().ok()? * 1024)
}

fn share(holder: &str, plan: &str, folder: &Path, parties: [&str; 3]) -> Result<()> {
    let plan = read_plan(plan)?;
    let rows = read_rows(folder, &plan)?;
    send(holder, &plan, rows, parties)
}

fn send(holder: &str, plan: &Plan, rows: HolderRows, parties: [&str; 3]) -> Result<()> {
    let holder = holder.parse()?;
    let mut links = connect_holder(holder, parties, PATIENCE)?;
    share_rows(plan, holder, &rows, &mut links)?;
    for link in links {
        link.finish()?;
    }
    Ok(())
}

fn read_table<T: Send>(
    folder: &Path,
    name: &str,
    columns: usize,
    parse: impl Fn(&[&str]) -> std::result::Result<T, std::num::ParseIntError> + Sync,
) -> Result<Vec<T>> {
    let path = folder.join(name);
    if !path.exists() {
        return Ok(vec![]);
    }
    let text = std::fs::read_to_string(path)?;
    let lines: Vec<_> = text.lines().collect();
    // Collect in file order before propagating an error. A later line
    // may finish first. Each task reuses its slice of borrowed cells.
    let rows: Vec<_> = lines
        .into_par_iter()
        .enumerate()
        .map_init(
            || Vec::with_capacity(columns),
            |cells, (at, line)| {
                cells.clear();
                cells.extend(line.split('\t').take(columns + 1));
                if cells.len() != columns {
                    return Err(format!("{name}, line {}: not {columns} columns", at + 1));
                }
                parse(cells).map_err(|e| format!("{name}, line {}: {e}", at + 1))
            },
        )
        .collect();
    Ok(rows.into_iter().collect::<std::result::Result<_, _>>()?)
}

fn read_rows(folder: &Path, plan: &Plan) -> Result<HolderRows> {
    let joins = plan.query().joins.len();
    let keys = joins + usize::from(plan.query().distinct);
    let fact = read_table(folder, "fact.tsv", keys + 2, |cells| {
        Ok(FactRow {
            keys: cells[..keys].iter().map(|k| JoinKey::of_term(k)).collect(),
            group: cells[keys].parse()?,
            value: cells[keys + 1].parse()?,
        })
    })?;
    let mut registers = vec![];
    for join in 0..joins {
        registers.push(read_table(
            folder,
            &format!("register-{join}.tsv"),
            2,
            |cells| {
                Ok(RegisterRow {
                    key: JoinKey::of_term(cells[0]),
                    amount: cells[1].parse()?,
                })
            },
        )?);
    }
    Ok(HolderRows {
        // A table made by hand has no query to check.
        source: plan.source().copied(),
        fact,
        registers,
    })
}

fn local(plan_file: &str, folder: &Path) -> Result<()> {
    let plan = read_plan(plan_file)?;
    // Take three free ports. Another program could take one before the parties do. The run then
    // fails, and can be started again.
    let free = [0; 3].map(|_| TcpListener::bind("127.0.0.1:0"));
    let mut ports = vec![];
    for listener in &free {
        let listener = listener.as_ref().map_err(|e| e.to_string())?;
        ports.push(listener.local_addr()?.to_string());
    }
    drop(free);
    let program = std::env::current_exe()?;
    let start = |args: &[&str]| {
        Command::new(&program)
            .args(args)
            .stdin(Stdio::null())
            .spawn()
    };
    let mut children = vec![];
    for id in 0..3 {
        let next = &ports[(id + 1) % 3];
        children.push(start(&[
            "party",
            &id.to_string(),
            plan_file,
            &ports[id],
            next,
        ])?);
    }
    for holder in 0..plan.holders() {
        let rows = folder.join(format!("holder-{holder}"));
        let rows = rows.to_str().ok_or("the folder name is not UTF-8")?;
        let number = holder.to_string();
        let args = [
            "holder", &number, plan_file, rows, &ports[0], &ports[1], &ports[2],
        ];
        children.push(start(&args)?);
    }
    // If one program fails, the others would wait for it.
    let mut failed = false;
    while !children.is_empty() && !failed {
        let mut running = vec![];
        for mut child in children {
            match child.try_wait()? {
                Some(status) => failed |= !status.success(),
                None => running.push(child),
            }
        }
        children = running;
        std::thread::sleep(Duration::from_millis(5));
    }
    for mut child in children {
        // An error means that it has ended by itself.
        let _ = child.kill();
        child.wait()?;
    }
    if failed {
        return Err("a program of the run failed".into());
    }
    Ok(())
}

fn read_query(path: &str) -> Result<SumQuery> {
    Ok(SumQuery::parse(&std::fs::read_to_string(path)?)?)
}

fn read_graph(path: &str) -> Result<Graph> {
    Ok(Graph::load_dataset(
        &std::fs::read_to_string(path)?,
        "nquads",
    )?)
}

fn read_limits(path: &str) -> Result<(Limits, bool)> {
    let mut checked = false;
    let mut limits = Limits {
        layout: Layout::Cheapest,
        fact_rows: vec![],
        register_rows: vec![],
        max_value: 1,
        groups: vec![],
    };
    for line in std::fs::read_to_string(path)?
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let (name, values) = line
            .trim()
            .split_once(' ')
            .ok_or(format!("no value: {line}"))?;
        let rows = || {
            values
                .split_whitespace()
                .map(str::parse)
                .collect::<std::result::Result<_, _>>()
        };
        match name {
            "fact" => limits.fact_rows = rows()?,
            "register" => limits.register_rows.push(rows()?),
            "max-value" => limits.max_value = values.parse()?,
            "group" => limits.groups.push(values.parse()?),
            "layout" if limits.layout == Layout::Cheapest => {
                limits.layout = match values.trim() {
                    "rows" => Layout::Rows,
                    "columns" => Layout::Columns,
                    _ => return Err(format!("unknown layout: {values}").into()),
                };
            }
            "security" if values.trim() == "checked" && !checked => checked = true,
            "security" => return Err("expected a single security checked line".into()),
            "layout" => return Err("two layout lines".into()),
            _ => return Err(format!("an unknown limit: {line}").into()),
        }
    }
    Ok((limits, checked))
}

fn query_plan(query: &SumQuery, limits: &Limits, checked: bool) -> Result<Plan> {
    let plan = query.plan(limits, random_id()?)?;
    Ok(if checked { plan.with_checks()? } else { plan })
}

fn sparql_plan(query: &str, limits: &str) -> Result<()> {
    let (limits, checked) = read_limits(limits)?;
    print!("{}", query_plan(&read_query(query)?, &limits, checked)?.to_text());
    Ok(())
}

fn sparql(query: &str, limits: &str, data: &[&str]) -> Result<()> {
    let (query, (limits, checked)) = (read_query(query)?, read_limits(limits)?);
    let plan = query_plan(&query, &limits, checked)?;
    let mut holders = vec![];
    for path in data {
        holders.push(query.rows(&read_graph(path)?, &limits)?);
    }
    let [outcome, ..] = run_in_process(&plan, &holders)?;
    let solutions = query.solutions(&plan, &outcome.answer, &limits)?;
    println!(
        "{}",
        solutions
            .vars
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\t")
    );
    for row in solutions.rows {
        let cells = row
            .iter()
            .map(|t| t.as_ref().map_or(String::new(), |t| t.to_string()));
        println!("{}", cells.collect::<Vec<_>>().join("\t"));
    }
    Ok(())
}

#[test]
fn tsv_preserves_order_and_reports_the_first_bad_line() {
    use std::fs;

    let folder = std::env::temp_dir().join(format!("sparq-mpc-rows-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let plan = Plan::from_text(&format!(
        "fact 4096 0\nregister once 0 2\ngroups 1\nmax-value 4096\noutput total\nrun {}\n",
        "00".repeat(32)
    ))
    .unwrap();
    let read = || read_rows(&folder, &plan);
    let empty = read().unwrap();
    assert!(empty.fact.is_empty() && empty.registers[0].is_empty());

    let fact = folder.join("fact.tsv");
    let register = folder.join("register-0.tsv");
    let lines: Vec<_> = (0..4096).map(|i| format!("<urn:{i}>\t0\t{i}")).collect();
    fs::write(&fact, lines.join("\r\n")).unwrap();
    fs::write(&register, "<urn:1>\t3\n<urn:0>\t4\n").unwrap();
    let rows = read().unwrap();
    assert_eq!(rows.fact.len(), lines.len());
    for (i, row) in rows.fact.iter().enumerate() {
        assert!(row.keys == [JoinKey::of_term(&format!("<urn:{i}>"))]);
        assert_eq!((row.group, row.value), (0, i as u64));
    }
    assert!(rows.registers[0][0].key == rows.fact[1].keys[0]);
    assert_eq!(rows.registers[0][1].amount, 4);

    let error = || read().err().unwrap().to_string();
    fs::write(&fact, "a\t0\t2\nb\t0\tbad\nc\n").unwrap();
    assert!(error().starts_with("fact.tsv, line 2: invalid digit"));
    fs::write(&fact, "a\t0\t2\textra\nb\tbad\t1\n").unwrap();
    assert_eq!(error(), "fact.tsv, line 1: not 3 columns");
    fs::write(&fact, "").unwrap();
    fs::write(&register, "a\t1\nb\nc\tbad\n").unwrap();
    assert_eq!(error(), "register-0.tsv, line 2: not 2 columns");
    let distinct = Plan::from_text(&plan.to_text().replace("register once", "distinct facts\nregister absent")).unwrap();
    fs::write(&fact, "<urn:k>\t<urn:id>\t0\t9\n").unwrap();
    fs::write(&register, "<urn:k>\t0\n").unwrap();
    let rows = read_rows(&folder, &distinct).unwrap();
    assert!(rows.fact[0].keys == [JoinKey::of_term("<urn:k>"), JoinKey::of_term("<urn:id>")]);
    assert_eq!((rows.fact[0].value, rows.registers.len()), (9, 1));
    fs::remove_file(fact).unwrap();
    fs::remove_file(register).unwrap();
    fs::remove_dir(folder).unwrap();
}

#[test]
fn json_prints_the_plan_digest_in_hash_order() {
    let fixture = include_str!("../tests/data/three-party-store.txt");
    let (text, rest) = fixture
        .strip_prefix("plan\n")
        .unwrap()
        .split_once("end_plan\n")
        .unwrap();
    let expected = rest
        .lines()
        .find_map(|l| l.strip_prefix("digest "))
        .unwrap();
    let outcome = Outcome {
        plan: Plan::from_text(text).unwrap().digest(),
        answer: Answer::Totals(vec![Some(0)]),
        commitments: vec![],
        phases: vec![],
    };
    assert!(json(0, &outcome, 0.0).contains(&format!(r#""plan":"{expected}""#)));
}

#[test]
fn limits_read_one_optional_layout() {
    let path = std::env::temp_dir().join(format!("sparq-layout-{}", std::process::id()));
    let read = |line: &str| {
        std::fs::write(&path, format!("fact 2\nregister 2\n{line}")).unwrap();
        read_limits(path.to_str().unwrap())
    };
    assert_eq!(read("").unwrap().0.layout, Layout::Cheapest);
    assert_eq!(read("layout rows").unwrap().0.layout, Layout::Rows);
    assert_eq!(read("layout columns").unwrap().0.layout, Layout::Columns);
    assert!(read("layout rows\nlayout columns").is_err());
    assert!(read("layout unknown").is_err());
    assert!(!read("").unwrap().1);
    assert!(read("security checked").unwrap().1);
    assert!(read("security checked\nsecurity checked").is_err());
    assert!(read("security unknown").is_err());
    std::fs::remove_file(path).unwrap();
}
