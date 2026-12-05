use crate::{hex, AnyResult};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

pub(super) const LIBRARY_DIRS: &[&str] =
    &["noir-query/core", "compose/compose_core", "dual-leaf-v2"];
pub(super) const PEAK_RSS_SCOPE: &str =
    "maximum GNU time RSS across measured tool child processes, per process, not summed";

pub(super) fn verifiers(node: bool) -> Value {
    let mut result = vec![json!({"name": "native bb verify", "outcome": "not-attempted"})];
    if node {
        result.push(json!({"name": "Node bb.js", "outcome": "not-attempted"}));
    }
    json!(result)
}

pub(super) fn verify_scope(node: bool) -> Value {
    let mut scope = json!({
        "host_verify_s": {"backend": "native", "scope": "answer presentation", "includes_process_start": true},
        "native_verify_s": {"backend": "native", "scope": "raw proof", "includes_process_start": true},
    });
    if node {
        scope["node_verify_ms"] =
            json!({"backend": "Node bb.js", "scope": "raw proof", "includes_process_start": false});
        scope["node_wall_s"] = json!({"backend": "Node bb.js", "scope": "process including backend initialization and raw proof verification", "includes_process_start": true});
    }
    scope
}

pub(super) fn circuit_library(zk: &Path) -> AnyResult<Value> {
    fn visit(root: &Path, dir: &Path, files: &mut BTreeMap<String, PathBuf>) -> AnyResult<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() && entry.file_name() != "target" {
                visit(root, &path, files)?;
            } else if kind.is_file()
                && (entry.file_name() == "Nargo.toml"
                    || path.extension().is_some_and(|ext| ext == "nr"))
            {
                let relative = path
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or("non-UTF-8 circuit library path")?;
                files.insert(relative.to_owned(), path);
            }
        }
        Ok(())
    }

    let mut files = BTreeMap::new();
    for dir in LIBRARY_DIRS {
        visit(zk, &zk.join(dir), &mut files)?;
    }
    let mut hash = Sha256::new();
    for (relative, path) in files {
        let name = relative.as_bytes();
        let bytes = fs::read(path)?;
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name);
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    let mut args = vec!["status", "--porcelain", "--untracked-files=all", "--"];
    args.extend(LIBRARY_DIRS);
    Ok(json!({
        "commit": command(zk, Path::new("git"), &["rev-parse", "HEAD"]),
        "dirty": command(zk, Path::new("git"), &args).as_str().map(|s| !s.is_empty()),
        "tree_sha256": hex(&hash.finalize()),
    }))
}

pub(super) const METRICS: &[&str] = &[
    "compile_s",
    "compile_max_rss_kib",
    "cached_compile_s",
    "cached_compile_max_rss_kib",
    "keygen_s",
    "keygen_max_rss_kib",
    "gates_circuit_size",
    "gates_acir_opcodes",
    "gates_s",
    "gates_max_rss_kib",
    "witness_s",
    "witness_max_rss_kib",
    "prove_s",
    "prove_max_rss_kib",
    "native_verify_s",
    "native_verify_max_rss_kib",
    "tool_overhead_s",
    "tool_overhead_max_rss_kib",
    "crs_setup_s",
    "crs_setup_max_rss_kib",
    "proof_bytes",
    "public_inputs",
    "public_input_bytes",
    "vk_bytes",
    "host_prepare_s",
    "host_prove_s",
    "host_verify_s",
    "issuance_s",
    "node_backend_init_ms",
    "node_verify_ms",
    "node_wall_s",
    "node_max_rss_kib",
];

pub(super) fn resolve_tool(name: &str, setting: &str) -> AnyResult<PathBuf> {
    if let Some(path) = env::var_os(setting) {
        return Ok(fs::canonicalize(path)?);
    }
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        let path = dir.join(name);
        if fs::metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        {
            return Ok(fs::canonicalize(path)?);
        }
    }
    Err(format!("{name} is missing from PATH and {setting} is unset").into())
}

pub(super) struct Tools {
    pub nargo: PathBuf,
    pub bb: PathBuf,
    log: PathBuf,
    dir: tempfile::TempDir,
}

pub(super) struct RawVerification<'a> {
    pub proof: &'a [u8],
    pub inputs: &'a [u8],
    pub vk: &'a [u8],
}

impl Tools {
    pub fn install() -> AnyResult<Self> {
        let nargo = resolve_tool("nargo", "SPARQ_NARGO")?;
        let bb = resolve_tool("bb", "SPARQ_BB")?;
        let dir = tempfile::Builder::new()
            .prefix("sparq-paper-tools-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let log = dir.path().join("tools.jsonl");
        fs::File::create(&log)?;
        let shim = r#"#!/bin/sh
tool=${0##*/}
case "$tool" in
    nargo) real="$SPARQ_BENCH_REAL_NARGO"; export HOME="$SPARQ_BENCH_NARGO_HOME" ;;
    bb) real="$SPARQ_BENCH_REAL_BB" ;;
esac
case "$tool:${1-}" in
    nargo:compile|nargo:execute|bb:write_vk|bb:prove|bb:verify|bb:gates|*:--version) subcommand="$1" ;;
    *) subcommand=other ;;
esac
measure() {
    name=$1
    action=$2
    shift 2
    sample=$(mktemp "${SPARQ_BENCH_TOOL_LOG}.XXXXXX") || return 1
    case "$name:$action" in
        nargo:compile|nargo:execute)
            if [ -n "${SPARQ_BENCH_CORPUS_TIMEOUT:-}" ]; then
                set -- timeout --kill-after=5s "${SPARQ_BENCH_CORPUS_TIMEOUT}s" "$@"
            fi
            ;;
    esac
    digest=null
    case "$name:$action:${3-}" in
        bb:prove:-b|bb:write_vk:-b)
            digest=$(sha256sum < "$4") || exit 1
            digest="\"${digest%% *}\""
            ;;
    esac
    LC_ALL=C /usr/bin/time -q -a -o "$sample" -f '{"elapsed_s":%e,"max_rss_kib":%M,"user_s":%U,"sys_s":%S,"time_exit_status":%x}' "$@"
    status=$?
    metrics=
    if IFS= read -r metrics < "$sample"; then
        printf '%s,"tool":"%s","subcommand":"%s","exit_status":%s,"program_sha256":%s}\n' "${metrics%\}}" "$name" "$action" "$status" "$digest" >> "$SPARQ_BENCH_TOOL_LOG"
    fi
    rm -f "$sample"
    # GNU time reports a zero %x for a signal and returns the shell signal code.
    case "$metrics" in
        *'"time_exit_status":0}') if [ "$status" -gt 128 ]; then kill -"$((status - 128))" "$$"; fi ;;
    esac
    return "$status"
}
# Size the HTTPS-populated CRS before bb has a chance to use its fallback.
if [ "$tool:$subcommand" = bb:write_vk ]; then
    if [ "$2" != "-b" ]; then
        echo "unexpected bb write_vk argument order" >&2
        exit 1
    fi
    if ! "$0" gates -v -t noir-recursive -b "$3" >"$SPARQ_BENCH_GATE_JSON" 2>"$SPARQ_BENCH_GATE_STDERR"; then
        cat "$SPARQ_BENCH_GATE_STDERR" >&2
        exit 1
    fi
    measure harness crs_setup "$SPARQ_BENCH_SELF" __extend-crs || exit "$?"
fi
measure "$tool" "$subcommand" "$real" "$@"
"#;
        for name in ["nargo", "bb"] {
            let path = dir.path().join(name);
            fs::write(&path, shim)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        // This example runs serially. Keep the driver's PATH changes process-local.
        let path = env::join_paths(
            std::iter::once(dir.path().to_path_buf())
                .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
        )?;
        env::set_var("SPARQ_BENCH_NARGO_HOME", dir.path().join("nargo-home"));
        fs::create_dir(dir.path().join("nargo-home"))?;
        env::set_var("SPARQ_BENCH_SELF", env::current_exe()?);
        env::set_var("SPARQ_BENCH_GATE_JSON", dir.path().join("gates.json"));
        env::set_var("SPARQ_BENCH_GATE_STDERR", dir.path().join("gates.stderr"));
        env::set_var("SPARQ_BENCH_REAL_NARGO", &nargo);
        env::set_var("SPARQ_BENCH_REAL_BB", &bb);
        env::set_var("SPARQ_BENCH_TOOL_LOG", &log);
        env::set_var("PATH", path);
        if env::var_os("RAYON_NUM_THREADS").is_none() {
            env::set_var("RAYON_NUM_THREADS", "1");
        }
        if env::var_os("HARDWARE_CONCURRENCY").is_none() {
            env::set_var("HARDWARE_CONCURRENCY", "1");
        }
        Ok(Self {
            nargo,
            bb,
            log,
            dir,
        })
    }

    pub fn phase<T, E>(
        &self,
        record: &mut Value,
        phase: &str,
        run: impl FnOnce() -> Result<T, E>,
    ) -> AnyResult<T>
    where
        E: Into<Box<dyn std::error::Error>>,
    {
        fs::write(&self.log, "")?;
        let start = std::time::Instant::now();
        let result = run();
        if matches!(phase, "prepare" | "prove" | "verify") {
            record[format!("host_{phase}_s")] = json!(start.elapsed().as_secs_f64());
        }
        let reused = record["compile_cache"] == "reused";
        for line in fs::read_to_string(&self.log)?.lines() {
            let mut call: Value = serde_json::from_str(line)?;
            call["phase"] = json!(phase);
            let stage = match (call["tool"].as_str(), call["subcommand"].as_str()) {
                (Some("nargo"), Some("compile")) => {
                    if reused {
                        "cached_compile"
                    } else {
                        "compile"
                    }
                }
                (Some("bb"), Some("write_vk")) => "keygen",
                (Some("nargo"), Some("execute")) if phase == "baseline_witness" => {
                    "baseline_witness"
                }
                (Some("nargo"), Some("execute")) => "witness",
                (Some("bb"), Some("prove")) => {
                    call["writes_vk"] = json!(true);
                    "prove"
                }
                (Some("bb"), Some("verify")) if phase == "baseline_verify" => "baseline_verify",
                (Some("bb"), Some("verify")) => "native_verify",
                (Some("bb"), Some("gates")) => "gates",
                (Some("harness"), Some("crs_setup")) => "crs_setup",
                (_, Some("--version")) => "tool_overhead",
                _ => "other_tool",
            };
            call["stage"] = json!(stage);
            if !call["program_sha256"].is_null() {
                record["program_sha256"] = call["program_sha256"].clone();
            }
            if phase == "prove"
                && (stage == "prove"
                    || (matches!(stage, "compile" | "cached_compile") && call["exit_status"] != 0))
            {
                record["failure_stage"] = json!("proof generation");
            }
            record["tool_calls"]
                .as_array_mut()
                .expect("tool calls array")
                .push(call);
        }
        result.map_err(Into::into)
    }

    pub fn gates(&self, record: &mut Value, artifact: &Path) -> AnyResult<u64> {
        let output = self.phase(record, "gates", || {
            Command::new(self.dir.path().join("bb"))
                .args(["gates", "-v", "-t", "noir-recursive", "-b"])
                .arg(artifact)
                .output()
        })?;
        let output = checked_output("bb gates", output)?;
        record_gates(record, &output)
    }

    pub fn verify_raw(
        &self,
        record: &mut Value,
        phase: &str,
        work: &Path,
        RawVerification { proof, inputs, vk }: RawVerification<'_>,
        crs: &Path,
    ) -> AnyResult<Output> {
        let [proof_path, inputs_path, vk_path] =
            ["proof", "public_inputs", "vk"].map(|p| work.join(p));
        for (path, bytes) in [(&proof_path, proof), (&inputs_path, inputs), (&vk_path, vk)] {
            fs::write(path, bytes)?;
        }
        self.phase(record, phase, || {
            Command::new(self.dir.path().join("bb"))
                .arg("verify")
                .arg("-p")
                .arg(proof_path)
                .arg("-i")
                .arg(inputs_path)
                .arg("-k")
                .arg(vk_path)
                .args(["-t", "noir-recursive", "--crs_path"])
                .arg(crs)
                .output()
        })
    }

    pub fn prepare_gates(&self, record: &mut Value) -> AnyResult<()> {
        let path = self.dir.path().join("gates.json");
        if path.exists() && fs::metadata(&path)?.len() > 0 {
            let result = record_gates(record, &fs::read(&path)?);
            fs::remove_file(path)?;
            result?;
        }
        Ok(())
    }
}

pub(super) fn check_program_digest(record: &Value, prepared_digest: &Value) -> AnyResult<()> {
    let used_digest = record["tool_calls"]
        .as_array()
        .expect("tool calls array")
        .iter()
        .rfind(|call| call["tool"] == "bb" && call["subcommand"] == "prove")
        .map(|call| &call["program_sha256"]);
    if prepared_digest.is_null() || used_digest != Some(prepared_digest) {
        return Err("bb prove ACIR digest is missing or differs from key generation".into());
    }
    Ok(())
}

fn record_gates(record: &mut Value, output: &[u8]) -> AnyResult<u64> {
    let result: Value = serde_json::from_slice(output)?;
    let functions = result["functions"]
        .as_array()
        .ok_or("bb gates output has no functions")?;
    let mut size = 0u64;
    let mut opcodes = 0u64;
    for function in functions {
        size += function["circuit_size"]
            .as_u64()
            .ok_or("missing circuit_size")?;
        opcodes += function["acir_opcodes"]
            .as_u64()
            .ok_or("missing acir_opcodes")?;
    }
    if size == 0 {
        return Err("bb gates returned an empty circuit".into());
    }
    record["gates_functions"] = json!(functions);
    record["gates_circuit_size"] = json!(size);
    record["gates_acir_opcodes"] = json!(opcodes);
    let dyadic = size
        .checked_next_power_of_two()
        .ok_or("dyadic circuit size overflow")?;
    record["gates_dyadic_circuit_size"] = json!(dyadic);
    Ok(dyadic)
}

pub(super) fn aggregate(record: &mut Value) {
    let calls = record["tool_calls"].as_array().expect("tool calls array");
    let mut summaries = std::collections::BTreeMap::<String, (f64, u64, usize)>::new();
    for call in calls {
        let stage = call["stage"].as_str().expect("tool stage");
        let summary = summaries.entry(stage.to_owned()).or_default();
        summary.0 += call["elapsed_s"].as_f64().expect("elapsed seconds");
        summary.1 = summary
            .1
            .max(call["max_rss_kib"].as_u64().expect("peak RSS"));
        summary.2 += 1;
    }
    record["peak_rss_kib"] = json!(summaries
        .values()
        .map(|&(_, rss, _)| rss)
        .chain(record["node_max_rss_kib"].as_u64())
        .max());
    for (stage, (seconds, rss, count)) in summaries {
        record[format!("{stage}_s")] = json!(seconds);
        record[format!("{stage}_max_rss_kib")] = json!(rss);
        record[format!("{stage}_count")] = json!(count);
    }
}

pub(super) fn checked_output(name: &str, output: Output) -> AnyResult<Vec<u8>> {
    if output.status.success() {
        return Ok(output.stdout);
    }
    Err(format!(
        "{name} ({}): {}{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    )
    .into())
}

fn command(root: &Path, exe: &Path, args: &[&str]) -> Value {
    Command::new(exe)
        .args(args)
        .current_dir(root)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map_or(Value::Null, |out| {
            json!(String::from_utf8_lossy(&out.stdout).trim())
        })
}

pub(super) fn environment(root: &Path, tools: Option<&Tools>) -> Value {
    let shell = |exe: &str, args: &[&str]| command(root, Path::new(exe), args);
    let cpu = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mem = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    json!({
        "git_commit": shell("git", &["rev-parse", "HEAD"]),
        "git_dirty": shell("git", &["status", "--porcelain"]).as_str().map(|s| !s.is_empty()),
        "nargo_version": tools.map(|tools| command(root, &tools.nargo, &["--version"])),
        "bb_version": tools.map(|tools| command(root, &tools.bb, &["--version"])),
        "node_version": shell("node", &["--version"]),
        "rustc_version": shell("rustc", &["-V"]),
        "kernel": shell("uname", &["-r"]),
        "os_release": fs::read_to_string("/etc/os-release").ok(),
        "machine_provider": env::var("SPARQ_BENCH_MACHINE_PROVIDER").ok(),
        "machine_size": env::var("SPARQ_BENCH_MACHINE_SIZE").ok(),
        "cpu_model": proc_values(&cpu, "model name").next(),
        "logical_cpu_count": proc_values(&cpu, "processor").count(),
        "mem_total_kib": proc_values(&mem, "MemTotal").next().and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse::<u64>().ok()),
        "hostname": shell("hostname", &[]),
        "machine_note": env::var("SPARQ_BENCH_MACHINE_NOTE").ok(),
        "rayon_num_threads": env::var("RAYON_NUM_THREADS").ok(),
        "hardware_concurrency": env::var("HARDWARE_CONCURRENCY").ok(),
        // Fixed by sparq-zk-compose's ProgramProver and this harness; recorded so
        // each record states its exact proving configuration.
        "proving_configuration": {
            "proof_system": "UltraHonk (Barretenberg)",
            "bb_prove": "bb prove -b <acir> -w <witness> -o <dir> --write_vk -t noir-recursive",
            "bb_write_vk": "bb write_vk -b <acir> -o <dir> -t noir-recursive",
            "bb_verify": "bb verify -p <proof> -i <public_inputs> -k <vk> -t noir-recursive",
            "verifier_target": "noir-recursive (Poseidon2 transcript, zero-knowledge variant)",
            "zero_knowledge": true,
            "crs": "BN254 CRS points fetched and checked against js/zk-query/assets/crs.pins.json",
            "dataset_commitment": "SHA-256(\"NQ/SUITE/V1\" domain || 32-byte presentation salt || ordered signed suite messages) (credential::dataset_commitment)",
            "presentation_salt": "fixed 32-byte value [3; 32] in this harness; a holder samples it per presentation",
            "credential_suite": "schnorr-poseidon2-merkle-2026",
        },
    })
}

fn proc_values<'a>(text: &'a str, field: &'a str) -> impl Iterator<Item = &'a str> {
    text.lines().filter_map(move |line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == field).then(|| value.trim())
    })
}

pub(super) fn load() -> Option<f64> {
    fs::read_to_string("/proc/loadavg")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

pub(super) fn timestamp(root: &Path) -> Value {
    command(root, Path::new("date"), &["-u", "+%Y-%m-%dT%H:%M:%SZ"])
}

pub(super) fn external_path(root: &Path, path: &Path) -> AnyResult<PathBuf> {
    let resolved = match path.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            parent
                .canonicalize()?
                .join(path.file_name().ok_or("output file name required")?)
        }
        Err(error) => return Err(error.into()),
    };
    if resolved.starts_with(root) {
        return Err("measurement output must be outside the repository".into());
    }
    Ok(resolved)
}

pub(super) fn verify_node(
    record: &mut Value,
    root: &Path,
    scratch: &Path,
    vk: &[u8],
    proof: &[u8],
    inputs: &[u8],
) -> AnyResult<()> {
    record["node_verify_scope"] = json!("bbjs-raw-proof");
    let package = root.join("js/zk-query");
    for prerequisite in ["internal/runtime.mjs", "node_modules/@aztec/bb.js"] {
        if !package.join(prerequisite).exists() {
            record["node_status"] = json!("skipped");
            record["node_reason"] = json!("run npm ci and js/zk-query/scripts/build.mjs first");
            return Ok(());
        }
    }
    let files = [
        scratch.join("vk"),
        scratch.join("proof"),
        scratch.join("public_inputs"),
    ];
    for (path, bytes) in files.iter().zip([vk, proof, inputs]) {
        fs::write(path, bytes)?;
    }
    let stats = scratch.join("node.time");
    let output = Command::new("/usr/bin/time")
        .args(["-q", "-f", "%e %M", "-o"])
        .arg(&stats)
        .arg("node")
        .arg(package.join("scripts/paper-bench-verify.mjs"))
        .args(files)
        .output()?;
    if let Ok(stats) = fs::read_to_string(stats) {
        let mut fields = stats.split_whitespace();
        record["node_wall_s"] = json!(fields.next().and_then(|s| s.parse::<f64>().ok()));
        record["node_max_rss_kib"] = json!(fields.next().and_then(|s| s.parse::<u64>().ok()));
    }
    let checked = serde_json::from_slice::<Value>(&output.stdout);
    if let Ok(checked) = &checked {
        for field in ["node_backend_init_ms", "node_verify_ms", "node_verified"] {
            record[field] = checked[field].clone();
        }
    }
    checked_output("Node proof verification", output)?;
    let checked = checked?;
    if checked["node_verified"] != true {
        return Err("Node rejected the native proof".into());
    }
    Ok(())
}

pub(super) fn extend_crs(root: &Path) -> AnyResult<()> {
    let path = env::var_os("SPARQ_BENCH_GATE_JSON").ok_or("missing gates output path")?;
    let crs = env::var_os("SPARQ_BENCH_CRS").ok_or("missing CRS cache path")?;
    let dyadic = record_gates(&mut json!({}), &fs::read(path)?)?;
    let bytes = required_crs_g1_bytes(dyadic)?;
    let crs = Path::new(&crs);
    if fs::metadata(crs.join("bn254_g1.dat"))?.len() >= bytes {
        return Ok(());
    }
    install_crs(root, crs, bytes)
}

pub(super) fn required_crs_g1_bytes(dyadic: u64) -> AnyResult<u64> {
    // UltraHonk uses a BN254 G1 point for each position and one extra point.
    Ok(dyadic
        .checked_add(1)
        .and_then(|n| n.checked_mul(64))
        .ok_or("CRS size overflow")?)
}

pub(super) fn pinned_crs_g1_bytes(root: &Path) -> AnyResult<u64> {
    let pins: Value =
        serde_json::from_slice(&fs::read(root.join("js/zk-query/assets/crs.pins.json"))?)?;
    Ok(pins["bn254_g1.dat"]["bytes"]
        .as_u64()
        .ok_or("missing G1 CRS pin size")?)
}

pub(super) fn check_pinned_crs_g1(available: u64, required: u64) -> Result<(), String> {
    if required > available {
        return Err(format!(
            "dyadic domain requires {required} G1 bytes; fixed pinned prefix has {available}"
        ));
    }
    Ok(())
}

pub(super) fn ensure_crs(root: &Path, crs: &Path) -> AnyResult<()> {
    install_crs(root, crs, 0)
}

fn install_crs(root: &Path, crs: &Path, g1_bytes: u64) -> AnyResult<()> {
    use sha2::{Digest, Sha256};
    fs::create_dir_all(crs)?;
    let pins: Value =
        serde_json::from_slice(&fs::read(root.join("js/zk-query/assets/crs.pins.json"))?)?;
    for (name, pin) in pins.as_object().ok_or("CRS pins must be an object")? {
        let path = crs.join(name);
        let bytes = pin["bytes"].as_u64().ok_or("CRS pin bytes")?;
        let download_bytes = if name == "bn254_g1.dat" {
            bytes.max(g1_bytes)
        } else {
            bytes
        };
        let expected = pin["sha256"].as_str().ok_or("CRS pin digest")?;
        let check = |path: &Path| -> AnyResult<bool> {
            let mut file = fs::File::open(path)?;
            if file.metadata()?.len() < download_bytes {
                return Ok(false);
            }
            let mut digest = Sha256::new();
            std::io::copy(&mut (&mut file).take(bytes), &mut digest)?;
            Ok(hex(&digest.finalize()) == expected)
        };
        if path.exists() && check(&path)? {
            continue;
        }
        let url = pin["url"].as_str().ok_or("CRS pin URL")?;
        if !url.starts_with("https://") {
            return Err("CRS pins must use HTTPS".into());
        }
        let download = tempfile::NamedTempFile::new_in(crs)?;
        checked_output(
            "HTTPS CRS fetch",
            Command::new("curl")
                .args([
                    "--fail",
                    "--location",
                    "--silent",
                    "--show-error",
                    "--retry",
                    "3",
                    "--connect-timeout",
                    "30",
                    "--max-time",
                    "600",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--tlsv1.2",
                    "--range",
                ])
                .arg(format!("0-{}", download_bytes - 1))
                .arg("--max-filesize")
                .arg(download_bytes.to_string())
                .arg("--output")
                .arg(download.path())
                .arg(url)
                .output()?,
        )?;
        if !check(download.path())? {
            return Err(format!("CRS pin mismatch for {name}").into());
        }
        download.persist(path)?;
    }
    Ok(())
}
