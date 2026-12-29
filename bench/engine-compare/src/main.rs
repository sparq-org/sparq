use sparq_core::Graph;
use sparq_engine::*;
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    io::{BufRead, BufReader},
    time::{Duration, Instant},
};
fn data_dir() -> String {
    env::var("DATA").expect("DATA = folder with sp2b.ttl and watdiv.nt")
}
fn us(t: Instant) -> u128 {
    t.elapsed().as_micros()
}
fn digest(a: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    a.hash(&mut h);
    h.finish()
}
fn load(sp: bool) {
    let (path, format) = if sp {
        ("sp2b.ttl", "turtle")
    } else {
        ("watdiv.nt", "ntriples")
    };
    let t = Instant::now();
    let g = Graph::load_file(format!("{}/{path}", data_dir()), format).unwrap();
    let time = us(t);
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let peak = status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap();
    println!("load {path} {} {time} {peak}", g.len());
    if env::var_os("VERIFY").is_some() {
        let mut ids = DefaultHasher::new();
        let mut graph = (0u64, 0u64);
        for row in g.iter_ids() {
            row.hash(&mut ids);
            let h = digest(row.map(|id| g.dict().term(id)));
            graph.0 = graph.0.wrapping_add(h);
            graph.1 = graph.1.wrapping_add(h.wrapping_mul(h));
        }
        println!(
            "graph {path} {} {} {} {}",
            g.len(),
            ids.finish(),
            graph.0,
            graph.1
        );
    }
}
enum Answer {
    Ask(bool),
    Select(QueryResult),
}
#[inline(never)]
fn measured_query(
    g: &Graph,
    prep: &PreparedQuery,
    budget: &QueryBudget,
    ask: bool,
) -> Result<Answer, String> {
    if ask {
        ask_prepared_with_budget(g, prep, budget).map(Answer::Ask)
    } else {
        query_prepared_with_budget(g, prep, budget).map(Answer::Select)
    }
}
fn main() {
    let args: Vec<_> = env::args().collect();
    let ds = &args[1];
    let sp = ds == "sp2b";
    if args[2] == "load" {
        return load(sp);
    }
    let n: usize = args[2].parse().unwrap();
    let filter = &args[3];
    let t = Instant::now();
    let (g, del) = if sp {
        let mut data = String::new();
        let mut f = BufReader::new(fs::File::open(format!("{}/sp2b.ttl", data_dir())).unwrap());
        for _ in 0..1_000_009 {
            if f.read_line(&mut data).unwrap() == 0 {
                break;
            }
        }
        (
            Graph::load_str(&data, "turtle").unwrap(),
            "<http://localhost/vocabulary/bench/Journal> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://xmlns.com/foaf/0.1/Document> .",
        )
    } else {
        (
            Graph::load_file(format!("{}/watdiv.nt", data_dir()), "ntriples").unwrap(),
            "<http://db.uwaterloo.ca/~galuc/wsdbm/User0> <http://xmlns.com/foaf/familyName> \"HARLAN\" .",
        )
    };
    println!("load {} {} {}", ds, g.len(), us(t));
    let mut qs = vec![];
    for path in fs::read_dir(format!("{}/{ds}", env::var("QUERIES").unwrap())).unwrap() {
        let p = path.unwrap().path();
        let name = p.file_stem().unwrap().to_str().unwrap().to_string();
        if filter != "all" && !filter.split(',').any(|s| s == name) {
            continue;
        }
        let q = fs::read_to_string(p).unwrap();
        qs.push((name, q));
    }
    qs.sort();
    let cg = env::var_os("CG").is_some();
    for case in args[4].split(',') {
        let t = Instant::now();
        let mut h = g.fork();
        let fork = us(t);
        let k = match case {
            "ins" | "hit" => 1,
            "big" | "both" => 1000,
            _ => 0,
        };
        let mut u = String::new();
        if case == "del" || case == "both" {
            u = format!("DELETE DATA {{ {del} }}; ");
        }
        if k > 0 {
            u += "INSERT DATA { ";
            for i in 0..k {
                let p = if case == "hit" {
                    "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
                } else {
                    "urn:new"
                };
                u += &format!("<urn:new{i}> <{p}> <http://xmlns.com/foaf/0.1/Person> . ");
            }
            u += "}";
        }
        let t = Instant::now();
        if !u.is_empty() {
            update_in_place(&mut h, &u).unwrap();
        }
        let upd = us(t);
        println!(
            "case {} {} {} {} {}",
            case,
            h.store().overlay_len(),
            fork,
            upd,
            h.heap_bytes()
        );
        for mode in args.get(5).map_or("time", String::as_str).split(',') {
            let budget = QueryBudget {
                deadline: (mode != "none").then(|| Instant::now() + Duration::from_secs(43200)),
                max_rows: if mode == "rows" { Some(1 << 30) } else { None },
                max_bytes: if mode == "bytes" { Some(1 << 42) } else { None },
                ..Default::default()
            };
            for i in 0..n {
                for (name, q) in &qs {
                    let t = Instant::now();
                    let (raw, v) =
                        parse_versioned_query(spargebra::SparqlParser::new(), q).unwrap();
                    let prep = PreparedQuery::from_query_with_versions(raw, v).unwrap();
                    let parse = us(t);
                    let t = Instant::now();
                    let r = measured_query(&h, &prep, &budget, q.contains("ASK "));
                    let exec = us(t);
                    let (count, bag, ordered) = match r {
                        Err(e) => {
                            println!("error {case} {mode} {name} {i} {e}");
                            continue;
                        }
                        Ok(Answer::Ask(b)) => (b as usize, 0, 0),
                        Ok(Answer::Select(r)) => {
                            if cg {
                                black_box(&r);
                                (r.rows.len(), 0, 0)
                            } else {
                                let mut ids = r.rows.iter().map(digest).collect::<Vec<_>>();
                                let order = if q.contains("ORDER BY") {
                                    digest(&ids)
                                } else {
                                    0
                                };
                                ids.sort_unstable();
                                (r.rows.len(), digest((&r.vars, ids)), order)
                            }
                        }
                    };
                    println!("q {case} {mode} {name} {i} {parse} {exec} {count} {bag} {ordered}");
                }
            }
        }
    }
}
