use crate::{measure, AnyResult, Options, SCHEMA, SCHEMA_REVISION};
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

// Apply the same evidence checks when writing, resuming and summarizing.
// In particular, a host answer or gate count cannot stand in for a proof.
fn complete(record: &Value) -> bool {
    if record["status"] != "ok"
        || record["schema_revision"] != SCHEMA_REVISION
        || ["error", "skip_reason", "proof_skip_reason", "refusal"]
            .iter()
            .any(|key| !record[key].is_null())
        || !matches!(&record["signature_mode"], Value::Null | Value::String(_))
        || record["signature_mode"]
            .as_str()
            .is_some_and(|mode| !matches!(mode, "hidden" | "revealed"))
    {
        return false;
    }
    let positive = |field: &str| record[field].as_u64().is_some_and(|n| n > 0);
    if record["suite"] == "issuer-signing" {
        return record["signing_s"].is_number() && record["issuance_s"].is_number();
    }
    if record["record_type"] == "gates" {
        return positive("gates_circuit_size");
    }
    if record["answer_matches"] != true
        || record["engine_answer_matches"] != true
        || record["answer"].is_null()
        || record["engine_answer"].is_null()
    {
        return false;
    }
    if record["measurement_scope"] == "gates-only" {
        return record["suite"] == "scaling" && positive("gates_circuit_size");
    }
    if !positive("proof_bytes") {
        return false;
    }
    if record["record_type"] == "proof" {
        return record["verified"] == true;
    }
    record["measurement_scope"] == "proof"
        && record["answer_source"] == "native-verified"
        && record["proved_answer"] == record["answer"]
        && record["verifiers"].as_array().is_some_and(|checks| {
            !checks.is_empty() && checks.iter().all(|check| check["outcome"] == "ok")
        })
        && (record["node_status"].is_null()
            || (record["node_status"] == "ok" && record["node_verified"] == true))
}

fn reusable(record: &Value, options: &Options) -> bool {
    if record["schema"] != SCHEMA || record["schema_revision"] != SCHEMA_REVISION {
        return false;
    }
    if record["status"] == "refused" {
        return record["refusal"].is_string()
            && (record["suite"] == "issuer-scoped-negative"
                || record["record_type"] == "capacity-probe");
    }
    complete(record)
        && options
            .scoped_signature_mode_name()
            .is_none_or(|mode| record["signature_mode"] == mode)
        && (!options.node_verify || record["node_verified"] == true)
        && (record["suite"] != "scaling"
            || (record["measurement_scope"] == "proof") == options.prove_log2.is_some())
}

impl Output {
    pub fn open(options: &Options) -> AnyResult<Self> {
        let resume = options.resume;
        let file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&options.out)?;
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
                if resume && reusable(&record, options) {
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
        if value["status"] == "ok" && !complete(value) {
            return Err("refusing to write an incomplete success record".into());
        }
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.flush()?;
        Ok(())
    }
}

pub(super) fn write_json(path: &Path, value: &Value) -> AnyResult<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("missing output parent")?)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    file.persist(path)?;
    Ok(())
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
    let mut groups = BTreeMap::<(String, String, String, String), Samples>::new();
    let mut proved_scaling = BTreeMap::<String, BTreeMap<[u64; 3], String>>::new();
    let mut issues = vec![];
    for record in records(&File::open(input)?) {
        let record = record?;
        if !matches!(
            record["schema"].as_str(),
            Some(SCHEMA | "sparq.noir-paper-bench-node.v1")
        ) {
            continue;
        }
        if complete(&record) {
            let suite = record["suite"].as_str().ok_or("missing suite")?;
            let case = record["case_id"].as_str().ok_or("missing case_id")?;
            let scope = record["measurement_scope"]
                .as_str()
                .or(record["record_type"].as_str())
                .unwrap_or("signing");
            let mode = record["signature_mode"].as_str().unwrap_or_default();
            let samples = groups
                .entry((suite.into(), case.into(), scope.into(), mode.into()))
                .or_default();
            for (key, value) in record.as_object().ok_or("record must be an object")? {
                if let Some(value) = value.as_f64().filter(|_| is_metric(key)) {
                    samples.entry(key.clone()).or_default().push(value);
                }
                if matches!(
                    key.as_str(),
                    "credential_quad_counts"
                        | "credential_quad_bounds"
                        | "intermediate_rows"
                        | "table_capacities"
                ) {
                    for (index, value) in value.as_array().into_iter().flatten().enumerate() {
                        if let Some(value) = value.as_f64() {
                            samples
                                .entry(format!("{key}[{index}]"))
                                .or_default()
                                .push(value);
                        }
                    }
                }
            }
            if suite == "scaling"
                && record["measurement_scope"] == "proof"
                && record["proof_bytes"].is_u64()
            {
                let dimensions =
                    ["credentials", "quads_per_credential", "rows_per_table"].map(|key| {
                        record[key]
                            .as_u64()
                            .ok_or_else(|| format!("missing scaling {key}"))
                    });
                let [credentials, quads, rows] = dimensions;
                let query = record["query_id"]
                    .as_str()
                    .ok_or("missing scaling query_id")?;
                proved_scaling
                    .entry(query.into())
                    .or_default()
                    .insert([credentials?, quads?, rows?], case.into());
            }
        } else if record["status"] == "ok" {
            issues.push(issue(
                &record,
                "incomplete",
                Some("missing or incompatible measurement evidence"),
            ));
        } else {
            issues.push(issue(
                &record,
                record["status"].as_str().unwrap_or_default(),
                record["refusal"]
                    .as_str()
                    .or(record["error"].as_str())
                    .or(record["skip_reason"].as_str()),
            ));
        }
    }
    let mut markdown = String::from("# Paper benchmark summary\n\n| Suite | Case | Scope | Signature mode | Metric | Samples | Median | Q1 | Q3 | Min | Max |\n| --- | --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    let mut result = vec![];
    for ((suite, case, scope, mode), samples) in groups {
        let mut metrics = Map::new();
        for (metric, mut samples) in samples {
            samples.sort_by(f64::total_cmp);
            let n = samples.len();
            let [q1, median, q3] = [0.25, 0.5, 0.75].map(|p| quantile(&samples, p));
            let (min, max) = (samples[0], samples[n - 1]);
            use std::fmt::Write;
            writeln!(
                markdown,
                "| {} | {} | {} | {} | {metric} | {n} | {median} | {q1} | {q3} | {min} | {max} |",
                escape(&suite),
                escape(&case),
                escape(&scope),
                escape(&mode)
            )?;
            metrics.insert(
                metric,
                json!({"n":n,"median":median,"q1":q1,"q3":q3,"min":min,"max":max}),
            );
        }
        result.push(json!({"suite":suite,"case_id":case,"metrics":metrics,
            "measurement_scope": scope, "signature_mode": (!mode.is_empty()).then_some(mode)}));
    }
    let mut largest = Vec::new();
    for (query, proved) in proved_scaling {
        for (dimensions @ [credentials, quads, rows], case) in &proved {
            if proved.keys().any(|other| {
                other != dimensions && other.iter().zip(dimensions).all(|(a, b)| a >= b)
            }) {
                continue;
            }
            largest.push(
                json!({"query_id":query, "case_id":case, "credentials":credentials,
                "quads_per_credential":quads, "rows_per_table":rows}),
            );
        }
    }
    if !largest.is_empty() {
        markdown.push_str("\n## Largest proved scaling inputs\n\n| Query | Case | Credentials | Quads per credential | Rows per table |\n| --- | --- | ---: | ---: | ---: |\n");
        for entry in &largest {
            use std::fmt::Write;
            writeln!(
                markdown,
                "| {} | {} | {} | {} | {} |",
                escape(entry["query_id"].as_str().unwrap_or_default()),
                escape(entry["case_id"].as_str().unwrap_or_default()),
                entry["credentials"],
                entry["quads_per_credential"],
                entry["rows_per_table"]
            )?;
        }
    }
    markdown.push_str("\n| Suite | Case | Rep | Status | Stage | Reason |\n| --- | --- | ---: | --- | --- | --- |\n");
    for issue in &issues {
        use std::fmt::Write;
        let cell = |key: &str| escape(issue[key].as_str().unwrap_or_default());
        writeln!(
            markdown,
            "| {} | {} | {} | {} | {} | {} |",
            cell("suite"),
            cell("case_id"),
            issue["rep"],
            cell("status"),
            cell("stage"),
            cell("reason")
        )?;
    }
    if let Some(path) = outputs.get("--out") {
        write_json(
            path,
            &json!({"schema":SCHEMA, "schema_revision":SCHEMA_REVISION,
            "groups":result,"issues":issues, "largest_proved_scaling_inputs":largest}),
        )?;
    }
    if let Some(path) = outputs.get("--md") {
        fs::write(path, markdown)?;
    }
    if outputs.is_empty() {
        return Err("summarize requires an external --out or --md path".into());
    }
    Ok(())
}

fn is_metric(key: &str) -> bool {
    measure::METRICS.contains(&key)
        || matches!(key, "occupied_quads" | "peak_rows_per_table")
        || ["_s", "_ms", "_kib", "_bytes", "_count", "_size", "_opcodes"]
            .iter()
            .any(|suffix| key.ends_with(suffix))
}

fn quantile(sorted: &[f64], probability: f64) -> f64 {
    let rank = (sorted.len() - 1) as f64 * probability;
    let low = rank.floor() as usize;
    let high = rank.ceil() as usize;
    sorted[low] + (sorted[high] - sorted[low]) * rank.fract()
}

fn issue(record: &Value, status: &str, reason: Option<&str>) -> Value {
    json!({
        "suite":record["suite"], "case_id":record["case_id"], "rep":record["rep"],
        "status":status, "reason":reason,
        "stage":record["refusal_stage"].as_str().or(record["failure_stage"].as_str()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_proofs_are_never_reused_or_summarized_as_successes() {
        let good = json!({
            "schema_revision": SCHEMA_REVISION, "status":"ok", "measurement_scope":"proof",
            "answer_matches":true, "engine_answer_matches":true, "proof_bytes":1,
            "answer":{"boolean":true}, "engine_answer":{"boolean":true}, "proved_answer":{"boolean":true},
            "answer_source":"native-verified", "verifiers":[{"outcome":"ok"}]
        });
        assert!(complete(&good));
        for (field, bad) in [
            ("answer_matches", json!(false)),
            ("engine_answer_matches", Value::Null),
            ("node_status", json!("skipped")),
            ("skip_reason", json!("over threshold")),
            ("refusal", json!("unsupported")),
            ("verifiers", json!([])),
            ("answer_source", json!("host-interpreted")),
            ("signature_mode", json!("unknown")),
        ] {
            let mut changed = good.clone();
            changed[field] = bad;
            assert!(!complete(&changed), "accepted {field}");
        }
    }

    #[test]
    fn quartiles_interpolate_between_adjacent_observations() {
        let samples = [1.0, 2.0, 4.0, 9.0];
        assert_eq!(
            [0.25, 0.5, 0.75].map(|p| quantile(&samples, p)),
            [1.75, 3.0, 5.25]
        );
        assert_eq!(quantile(&[3.0], 0.75), 3.0);
    }
}

fn escape(cell: &str) -> String {
    cell.replace('|', "\\|").replace(['\r', '\n'], " ")
}
