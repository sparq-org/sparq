use crate::{measure, AnyResult, SCHEMA};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::Path,
};

type Key = (String, String, u64);

pub(super) struct Output {
    file: File,
    completed: BTreeSet<Key>,
}

impl Output {
    pub fn open(path: &Path, resume: bool) -> AnyResult<Self> {
        let file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(path)?;
        let mut completed = BTreeSet::new();
        let mut reader = BufReader::new(&file);
        let mut offset = 0;
        let mut line = Vec::new();
        let mut line_number = 0;
        while reader.read_until(b'\n', &mut line)? != 0 {
            line_number += 1;
            let has_newline = line.ends_with(b"\n");
            if !line.iter().all(u8::is_ascii_whitespace) && (resume || !has_newline) {
                let record = match serde_json::from_slice::<Value>(&line) {
                    Ok(record) => record,
                    Err(_) if !has_newline => {
                        // Keep every complete record after an interrupted append.
                        file.set_len(offset)?;
                        break;
                    }
                    Err(error) => return Err(format!("JSONL line {line_number}: {error}").into()),
                };
                if resume && record["schema"] == SCHEMA && record["status"] == "ok" {
                    if let (Some(suite), Some(id), Some(rep)) = (
                        record["suite"].as_str(),
                        record["case_id"].as_str(),
                        record["rep"].as_u64(),
                    ) {
                        completed.insert((suite.to_owned(), id.to_owned(), rep));
                    }
                }
            }
            if !has_newline {
                (&file).write_all(b"\n")?;
                break;
            }
            offset += u64::try_from(line.len())?;
            line.clear();
        }
        Ok(Self { file, completed })
    }

    pub fn contains(&self, suite: &str, id: &str, rep: usize) -> bool {
        self.completed
            .contains(&(suite.to_owned(), id.to_owned(), rep as u64))
    }

    pub fn append(&mut self, value: &Value) -> AnyResult<()> {
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.flush()?;
        Ok(())
    }
}

fn records(file: &File) -> impl Iterator<Item = AnyResult<Value>> + '_ {
    BufReader::new(file)
        .lines()
        .enumerate()
        .filter_map(|(index, line)| match line {
            Ok(line) if line.trim().is_empty() => None,
            Ok(line) => Some(
                serde_json::from_str(&line)
                    .map_err(|error| format!("JSONL line {}: {error}", index + 1).into()),
            ),
            Err(error) => Some(Err(error.into())),
        })
}

pub(super) fn summarize(root: &Path, args: &[String]) -> AnyResult<()> {
    let input = args.first().ok_or("summarize requires a JSONL input")?;
    let input = Path::new(input).canonicalize()?;
    let mut outputs = BTreeMap::new();
    for pair in args[1..].chunks(2) {
        let [flag, path] = pair else {
            return Err("summarize option requires a path".into());
        };
        if !matches!(flag.as_str(), "--out" | "--md") {
            return Err(format!("unknown summarize option {flag}").into());
        }
        let path = measure::external_path(root, Path::new(path))?;
        if path == input || outputs.values().any(|prior| *prior == path) {
            return Err("summary files must be distinct from the input and each other".into());
        }
        outputs.insert(flag.as_str(), path);
    }

    type Samples = BTreeMap<String, Vec<f64>>;
    let mut groups = BTreeMap::<(String, String), Samples>::new();
    let mut issues = vec![];
    for record in records(&File::open(input)?) {
        let record = record?;
        if !matches!(
            record["schema"].as_str(),
            Some(SCHEMA | "sparq.noir-paper-bench-node.v1")
        ) {
            continue;
        }
        if record["status"] == "ok" {
            let suite = record["suite"].as_str().ok_or("missing suite")?;
            let case = record["case_id"].as_str().ok_or("missing case_id")?;
            let samples = groups.entry((suite.into(), case.into())).or_default();
            for (key, value) in record.as_object().ok_or("record must be an object")? {
                let numeric_metric = measure::METRICS.contains(&key.as_str())
                    || ["_s", "_ms", "_kib", "_bytes", "_count", "_size", "_opcodes"]
                        .iter()
                        .any(|suffix| key.ends_with(suffix));
                if let Some(value) = value
                    .as_f64()
                    .filter(|_| numeric_metric && key != "credential_count")
                {
                    samples.entry(key.clone()).or_default().push(value);
                }
            }
        } else {
            issues.push(json!({
                "suite":record["suite"], "case_id":record["case_id"], "rep":record["rep"],
                "status":record["status"], "reason":record["refusal"].as_str()
                    .or(record["error"].as_str()).or(record["skip_reason"].as_str()),
            }));
        }
    }
    let mut markdown = String::from("# Paper benchmark summary\n\n| Suite | Case | Metric | Samples | Median | Min | Max |\n| --- | --- | --- | ---: | ---: | ---: | ---: |\n");
    let mut result = vec![];
    for ((suite, case), samples) in groups {
        let mut metrics = Map::new();
        for (metric, mut samples) in samples {
            samples.sort_by(f64::total_cmp);
            let n = samples.len();
            let median = if n % 2 == 0 {
                (samples[n / 2 - 1] + samples[n / 2]) / 2.0
            } else {
                samples[n / 2]
            };
            let (min, max) = (samples[0], samples[n - 1]);
            use std::fmt::Write;
            writeln!(
                markdown,
                "| {} | {} | {metric} | {n} | {median} | {min} | {max} |",
                escape(&suite),
                escape(&case)
            )?;
            metrics.insert(metric, json!({"n":n,"median":median,"min":min,"max":max}));
        }
        result.push(json!({"suite":suite,"case_id":case,"metrics":metrics}));
    }
    markdown
        .push_str("\n| Suite | Case | Rep | Status | Reason |\n| --- | --- | ---: | --- | --- |\n");
    for issue in &issues {
        use std::fmt::Write;
        let cell = |key: &str| escape(issue[key].as_str().unwrap_or_default());
        writeln!(
            markdown,
            "| {} | {} | {} | {} | {} |",
            cell("suite"),
            cell("case_id"),
            issue["rep"],
            cell("status"),
            cell("reason")
        )?;
    }
    if let Some(path) = outputs.get("--out") {
        let mut text = serde_json::to_string_pretty(&json!({"groups":result,"issues":issues}))?;
        text.push('\n');
        fs::write(path, text)?;
    }
    if let Some(path) = outputs.get("--md") {
        fs::write(path, markdown)?;
    }
    if outputs.is_empty() {
        return Err("summarize requires an external --out or --md path".into());
    }
    Ok(())
}

fn escape(cell: &str) -> String {
    cell.replace('|', "\\|").replace(['\r', '\n'], " ")
}
