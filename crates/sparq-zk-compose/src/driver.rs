//! The nargo and bb subprocess driver. One [`CircuitProver`] points at a Nargo
//! workspace, `zk/compose/` by default. It compiles a package, makes a witness
//! from a Prover.toml, proves, recomputes the key and verifies.
//!
//! File conventions (nargo 1.0.0-beta.21, bb 5.0.0-nightly.20260324):
//! - `nargo execute <name> --package P` writes `target/<name>.gz` (witness)
//!   and requires `target/P.json` (ACIR) from `nargo compile`.
//! - `bb prove -b acir.json -w witness.gz -o OUTDIR` writes `OUTDIR/proof`
//!   and `OUTDIR/public_inputs`.
//! - `bb write_vk -b acir.json -o OUTDIR` writes `OUTDIR/vk`.
//! - `bb verify -p proof -i public_inputs -k vk` exits 0 on success.

use std::path::{Path, PathBuf};
use std::process::Command;

// Owned, opt-in measurements never enter a presentation or global state.
mod metrics;
pub use metrics::{
    AcirCacheObservation, DriverStage, DriverStageEvent, DriverStageMetrics, DriverStageOutcome,
};
use metrics::{Collector, StageTimer};

/// Driver / proving error.
#[derive(Debug)]
pub enum DriverError {
    Spawn {
        tool: String,
        source: std::io::Error,
    },
    Tool {
        tool: String,
        stderr: String,
    },
    Io(std::io::Error),
}

impl std::fmt::Display for DriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DriverError::Spawn { tool, source } => {
                write!(f, "failed to spawn `{tool}`: {source}")
            }
            DriverError::Tool { tool, stderr } => {
                write!(f, "`{tool}` failed:\n{stderr}")
            }
            DriverError::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

impl std::error::Error for DriverError {}

impl From<std::io::Error> for DriverError {
    fn from(e: std::io::Error) -> Self {
        DriverError::Io(e)
    }
}

// Tags are filename labels, never paths or subprocess options. Preserve
// the legacy empty tag and common ASCII punctuation inside a single component.
pub(crate) fn validate_witness_tag(tag: &str) -> Result<(), DriverError> {
    if tag == "."
        || tag == ".."
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "witness tag must be an ASCII alphanumeric/underscore/hyphen/dot label, not a path",
        )
        .into());
    }
    Ok(())
}

// nargo treats a dot in --prover-name as an extension and replaces it.
// Percent is outside the admitted alphabet, so this encoding is injective while
// preserving existing labels without dots. Only this internal filename changes.
fn witness_file_label(tag: &str) -> String {
    tag.replace('.', "%2E")
}

/// A produced proof: bb proof bytes, its public-inputs bytes, and the vk.
#[derive(Debug, Clone)]
pub struct ProofArtifacts {
    pub proof: Vec<u8>,
    pub public_inputs: Vec<u8>,
    pub vk: Vec<u8>,
}

// Atomic directory allocation prevents shared-root calls from mixing
// verification tuples. The counter is only a name hint: create_dir arbitrates.
static SCRATCH_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
struct ScratchDir(PathBuf);
impl ScratchDir {
    fn new(root: &Path, label: &str) -> Result<Self, DriverError> {
        std::fs::create_dir_all(root)?;
        for _ in 0..1024 {
            let id = SCRATCH_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = root.join(format!("sparq_{label}_{}_{}", std::process::id(), id));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(DriverError::Io(e)),
            }
        }
        Err(DriverError::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "unable to allocate isolated proof workspace",
        )))
    }
}
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// nargo beta.21 has no target-directory override. Every driver compile
// and execute holds this advisory per-workspace OS lock, including implicit
// compilation during execute. Opening a fresh fd per acquisition coordinates
// independent driver instances, threads, and processes on a local filesystem.
// Closing the exclusively owned File releases flock on every return/unwind path.
struct NargoCacheLock {
    _file: std::fs::File,
}
impl NargoCacheLock {
    fn acquire(target_dir: &Path) -> Result<Self, DriverError> {
        std::fs::create_dir_all(target_dir)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(target_dir.join("sparq_nargo.lock"))?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // SAFETY: file exclusively owns this valid open fd and remains live
            // throughout the call. flock takes no pointers and does not close it.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(Self { _file: file })
        }
        #[cfg(not(unix))]
        {
            let _ = file;
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "nargo cache locking requires an OS advisory lock",
            )
            .into())
        }
    }
}

// The witness is born under 0700, before nargo creates it. Neither this
// owner nor its credential-input path is serializable or printable with Debug.
pub(crate) struct PrivateWitness {
    pub(crate) path: PathBuf,
    input_path: PathBuf,
    _scratch: ScratchDir,
}
impl Drop for PrivateWitness {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.input_path);
    }
}

/// Drives nargo/bb against the `zk/compose/` Noir workspace.
pub struct CircuitProver {
    /// Path to `zk/compose/` (the Nargo workspace root).
    compose_dir: PathBuf,
    /// bb verifier target (Noir circuits use `noir-recursive`).
    target: String,
    crs_path: Option<PathBuf>,
    metrics: Option<Collector>,
}

impl CircuitProver {
    /// `compose_dir` is the `zk/compose/` workspace root.
    pub fn new(compose_dir: impl Into<PathBuf>) -> Self {
        CircuitProver {
            compose_dir: compose_dir.into(),
            target: "noir-recursive".to_string(),
            crs_path: None,
            metrics: None,
        }
    }

    /// Use a caller-configured CRS cache; absent, bb uses its default directory.
    pub fn with_crs_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.crs_path = Some(path.into());
        self
    }

    fn configure_crs(&self, command: &mut Command) {
        if let Some(path) = &self.crs_path {
            command.arg("--crs_path").arg(path);
        }
    }

    // Scope stub lookup to this instance's subprocesses, without changing the
    // test process environment or affecting concurrently running live tests.
    #[cfg(test)]
    pub(crate) fn with_test_command_env<T>(
        &self,
        env: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
        run: impl FnOnce() -> T,
    ) -> T {
        test_command_environment::scope(self, env, run)
    }

    /// Enable bounded local driver timings without modifying proof statements.
    ///
    /// Disabled by default: no clock or collector is used until opted in.
    /// A second call replaces the collector and discards its previous events.
    /// See [`DriverStageMetrics`] for disclosure and concurrent attribution limits.
    pub fn with_stage_metrics(mut self) -> Self {
        self.metrics = Some(Collector::default());
        self
    }

    /// Drain local measurements, or return None when collection is disabled.
    ///
    /// Draining resets retained events and the overflow counter. It does not
    /// establish an operation boundary when other threads are using this driver.
    pub fn take_stage_metrics(&self) -> Option<DriverStageMetrics> {
        self.metrics.as_ref().map(Collector::take)
    }

    fn timer(&self, stage: DriverStage) -> StageTimer<'_> {
        StageTimer::start(self.metrics.as_ref(), stage)
    }

    fn cache_lock(&self) -> Result<NargoCacheLock, DriverError> {
        let timer = self.timer(DriverStage::NargoCacheLock);
        let lock = NargoCacheLock::acquire(&self.target_dir())?;
        timer.finish(DriverStageOutcome::Success, None);
        Ok(lock)
    }

    fn run_stage(
        &self,
        stage: DriverStage,
        tool: &str,
        cmd: &mut Command,
    ) -> Result<(), DriverError> {
        if tool == "bb" {
            self.configure_crs(cmd);
        }
        #[cfg(test)]
        test_command_environment::apply(self, cmd);
        let timer = self.timer(stage);
        run(tool, cmd)?;
        timer.finish(DriverStageOutcome::Success, None);
        Ok(())
    }

    /// Locate `zk/compose/` relative to this crate (workspace layout).
    pub fn from_crate_root() -> Self {
        // crates/sparq-zk-compose -> ../../zk/compose
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let compose = here
            .parent()
            .and_then(Path::parent)
            .map(|root| root.join("zk").join("compose"))
            .expect("workspace layout");
        CircuitProver::new(compose)
    }

    fn target_dir(&self) -> PathBuf {
        self.compose_dir.join("target")
    }

    /// Compiles a package and returns an immutable, content-addressed ACIR snapshot.
    ///
    /// Snapshots live in the ignored target cache and may be reused until that
    /// cache is removed. Unlike nargo's mutable `target/P.json`, the returned
    /// file is never rewritten by this driver. Compile/execute cache operations
    /// are serialized across cooperating processes using this local workspace.
    /// Do not run external nargo writes or remove the cache during driver jobs.
    pub(crate) fn compile_package(&self, pkg: &str) -> Result<PathBuf, DriverError> {
        self.with_compiled_bytes(pkg, |bytes, _lock| self.snapshot_acir(pkg, bytes))
    }

    fn with_compiled_bytes<T>(
        &self,
        pkg: &str,
        consume: impl FnOnce(&[u8], &NargoCacheLock) -> Result<T, DriverError>,
    ) -> Result<T, DriverError> {
        let lock = self.cache_lock()?;
        self.run_stage(
            DriverStage::NargoCompile,
            "nargo",
            Command::new("nargo")
                .arg("compile")
                .arg("--package")
                .arg(pkg)
                .current_dir(&self.compose_dir),
        )?;
        let bytes = std::fs::read(self.target_dir().join(format!("{pkg}.json")))?;
        consume(&bytes, &lock)
    }

    // Called while the workspace lock is held. Verify existing cache content;
    // publish a new immutable name atomically so a crash cannot cache half JSON.
    fn snapshot_acir(&self, pkg: &str, bytes: &[u8]) -> Result<PathBuf, DriverError> {
        let timer = self.timer(DriverStage::AcirSnapshot);
        let root = self.target_dir().join("sparq_acir_cache");
        std::fs::create_dir_all(&root)?;
        let digest = blake3::hash(bytes).to_hex();
        let path = root.join(format!("{pkg}_{digest}.json"));
        match std::fs::read(&path) {
            Ok(existing) if existing == bytes => {
                timer.finish(
                    DriverStageOutcome::Success,
                    Some(AcirCacheObservation::ReusedVerifiedSnapshot),
                );
                return Ok(path);
            }
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "compiled ACIR snapshot differs from its content address",
                )
                .into())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let temporary = ScratchDir::new(&root, "publish")?;
        let file = temporary.0.join("acir.json");
        std::fs::write(&file, bytes)?;
        std::fs::rename(file, &path)?;
        timer.finish(
            DriverStageOutcome::Success,
            Some(AcirCacheObservation::PublishedSnapshot),
        );
        Ok(path)
    }

    fn compile_into(&self, pkg: &str, job_dir: &Path) -> Result<PathBuf, DriverError> {
        self.with_compiled_bytes(pkg, |bytes, _lock| {
            let timer = self.timer(DriverStage::AcirPrivateCopy);
            let path = job_dir.join("acir.json");
            std::fs::write(&path, bytes)?;
            timer.finish(DriverStageOutcome::Success, None);
            Ok(path)
        })
    }

    // Write the input file and run `nargo execute`. The caller chooses names that
    // no other job in the same workspace uses.
    fn gen_named_witness(
        &self,
        pkg: &str,
        prover_toml: &str,
        prover_name: &str,
        witness_name: &str,
    ) -> Result<PathBuf, DriverError> {
        // Execute can implicitly rewrite shared compilation caches too. Hold the
        // same OS lock through input publication, compilation and witness writing.
        let _cache_lock = self.cache_lock()?;
        let toml_path = self
            .compose_dir
            .join(pkg)
            .join(format!("{prover_name}.toml"));
        // Input files contain credential secrets: restrict before writing.
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // A caller-selected label must not follow an existing input symlink.
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut input = options.open(&toml_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            input.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        std::io::Write::write_all(&mut input, prover_toml.as_bytes())?;
        let witness_path = self.target_dir().join(format!("{witness_name}.gz"));
        // nargo execute exits 0 even on a failed assertion / bad input — it
        // signals failure by NOT writing the witness file (and printing to
        // stderr). So we delete any stale witness first and treat its absence
        // afterwards as the unsatisfiability signal.
        let _ = std::fs::remove_file(&witness_path);
        let timer = self.timer(DriverStage::NargoExecute);
        let mut command = Command::new("nargo");
        command.arg("execute")
            .arg(witness_name)
            .arg("--package")
            .arg(pkg)
            .arg("--prover-name")
            .arg(prover_name)
            .current_dir(&self.compose_dir);
        #[cfg(test)]
        test_command_environment::apply(self, &mut command);
        let out = command.output()
            .map_err(|source| DriverError::Spawn {
                tool: "nargo".into(),
                source,
            })?;
        if !witness_path.exists() {
            return Err(DriverError::Tool {
                tool: "nargo execute".into(),
                stderr: format!(
                    "no witness produced (relation unsatisfiable or bad input):\n{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ),
            });
        }
        timer.finish(DriverStageOutcome::Success, None);
        Ok(witness_path)
    }

    // A caller tag is descriptive; the actual input/witness names are
    // allocated internally so even identical caller tags cannot collide.
    pub(crate) fn private_package_witness(
        &self,
        pkg: &str,
        prover_toml: &str,
        tag: &str,
    ) -> Result<PrivateWitness, DriverError> {
        validate_witness_tag(tag)?;
        let tag = witness_file_label(tag);
        let scratch = ScratchDir::new(&self.target_dir(), "witness")?;
        let directory = scratch
            .0
            .file_name()
            .expect("allocated directory name")
            .to_string_lossy()
            .into_owned();
        let prover_name = format!("Prover_{tag}_{directory}");
        let witness_name = format!("{directory}/witness");
        let private = PrivateWitness {
            path: scratch.0.join("witness.gz"),
            input_path: self
                .compose_dir
                .join(pkg)
                .join(format!("{prover_name}.toml")),
            _scratch: scratch,
        };
        self.gen_named_witness(pkg, prover_toml, &prover_name, &witness_name)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&private.path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(private)
    }

    pub(crate) fn prove_private_package(
        &self,
        pkg: &str,
        prover_toml: &str,
        out_dir: &Path,
        tag: &str,
    ) -> Result<ProofArtifacts, DriverError> {
        validate_witness_tag(tag)?;
        let scratch = ScratchDir::new(out_dir, "prove")?;
        let acir = self.compile_into(pkg, &scratch.0)?;
        let witness = self.private_package_witness(pkg, prover_toml, tag)?;
        self.prove_witness(&acir, &witness.path, &scratch.0)
    }

    fn prove_witness(
        &self,
        acir: &Path,
        witness: &Path,
        out_dir: &Path,
    ) -> Result<ProofArtifacts, DriverError> {
        self.prove_witness_into(acir, witness, out_dir)?;
        Ok(ProofArtifacts {
            proof: std::fs::read(out_dir.join("proof"))?,
            public_inputs: std::fs::read(out_dir.join("public_inputs"))?,
            vk: std::fs::read(out_dir.join("vk"))?,
        })
    }

    /// Write proof, public_inputs and vk for an ACIR artifact and gzip witness.
    /// Use a fresh private output directory. With SPARQ_BB_PROVER set, stock bb
    /// writes the key before the selected prover runs.
    pub fn prove_witness_into(
        &self,
        acir: &Path,
        witness: &Path,
        out_dir: &Path,
    ) -> Result<(), DriverError> {
        std::fs::create_dir_all(out_dir)?;

        let selected = std::env::var_os("SPARQ_BB_PROVER");
        let mut cmd = Command::new(selected.as_deref().unwrap_or("bb".as_ref()));
        cmd.arg("prove")
            .arg("-b")
            .arg(acir)
            .arg("-w")
            .arg(witness)
            .arg("-o")
            .arg(out_dir);
        let stock_vk = if let Some(prover) = selected {
            for binary in [std::ffi::OsStr::new("bb"), &prover] {
                let version = Command::new(binary)
                    .arg("--version")
                    .output()
                    .map_err(|source| DriverError::Spawn {
                        tool: binary.to_string_lossy().into_owned(),
                        source,
                    })?;
                if !version.status.success()
                    || !crate::toolchain::pinned_version_output("bb", &version.stdout)
                {
                    return Err(DriverError::Tool {
                        tool: binary.to_string_lossy().into_owned(),
                        stderr: "expected pinned bb version".into(),
                    });
                }
            }
            self.write_vk(acir, out_dir)?;
            let key = out_dir.join("vk");
            cmd.arg("-k").arg(&key);
            Some(std::fs::read(key)?)
        } else {
            cmd.arg("--write_vk");
            None
        };
        self.run_stage(
            DriverStage::BbProveAndWriteVk,
            "bb",
            cmd.arg("-t").arg(&self.target),
        )?;
        if let Some(key) = stock_vk {
            if std::fs::read(out_dir.join("vk"))? != key {
                return Err(DriverError::Tool {
                    tool: "bb".into(),
                    stderr: "prover changed the stock verification key".into(),
                });
            }
        }
        Ok(())
    }

    // Rebuilds a member key locally; never consumes an untrusted bundled VK.
    pub(crate) fn canonical_package_vk(
        &self,
        pkg: &str,
        work_dir: &Path,
    ) -> Result<Vec<u8>, DriverError> {
        let scratch = ScratchDir::new(work_dir, "vk")?;
        let acir = self.compile_into(pkg, &scratch.0)?;
        self.write_vk(&acir, &scratch.0)?;
        Ok(std::fs::read(scratch.0.join("vk"))?)
    }

    fn write_vk(&self, acir: &Path, work_dir: &Path) -> Result<(), DriverError> {
        self.run_stage(
            DriverStage::BbWriteVk,
            "bb",
            Command::new("bb")
                .arg("write_vk")
                .arg("-b")
                .arg(acir)
                .arg("-o")
                .arg(work_dir)
                .arg("-t")
                .arg(&self.target),
        )
    }

    /// Verify a proof against an EXPLICIT verification key and public-input
    /// bytes — the verifier supplies the canonical member vk (from
    /// [`ProgramProver::canonical_vk`]) and the reconstructed-and-byte-checked public
    /// inputs, NEVER the prover's `art.vk` / `art.public_inputs`. Returns
    /// Ok(true) on a valid proof, Ok(false) if bb rejects, Err on spawn/io.
    // verify against caller-pinned vk + public inputs (audit #1/#2).
    pub fn verify_with(
        &self,
        proof: &[u8],
        public_inputs: &[u8],
        vk: &[u8],
        work_dir: &Path,
    ) -> Result<bool, DriverError> {
        let scratch = ScratchDir::new(work_dir, "verify")?;
        let work_dir = &scratch.0;
        let proof_p = work_dir.join("proof");
        let pi_p = work_dir.join("public_inputs");
        let vk_p = work_dir.join("vk");
        std::fs::write(&proof_p, proof)?;
        std::fs::write(&pi_p, public_inputs)?;
        std::fs::write(&vk_p, vk)?;

        let timer = self.timer(DriverStage::BbVerify);
        let mut command = Command::new("bb");
        command.arg("verify")
            .arg("-p")
            .arg(&proof_p)
            .arg("-i")
            .arg(&pi_p)
            .arg("-k")
            .arg(&vk_p)
            .arg("-t")
            .arg(&self.target);
        self.configure_crs(&mut command);
        #[cfg(test)]
        test_command_environment::apply(self, &mut command);
        let out = command.output()
            .map_err(|source| DriverError::Spawn {
                tool: "bb".into(),
                source,
            })?;
        let accepted = out.status.success();
        timer.finish(
            if accepted {
                DriverStageOutcome::Success
            } else {
                DriverStageOutcome::Rejected
            },
            None,
        );
        Ok(accepted)
    }
}

/// The existing driver over a locally generated package, with exact toolchain pins.
/// Package sources and the workspace must be controlled by the caller.
pub struct ProgramProver {
    driver: CircuitProver,
    package: String,
}

impl ProgramProver {
    /// Use an explicitly configured CRS cache for all native key/proof operations.
    pub fn with_crs_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.driver = self.driver.with_crs_path(path);
        self
    }
    /// Select a generated package using a single identifier, never a path.
    pub fn new(workspace: impl Into<PathBuf>, package: &str) -> Result<Self, DriverError> {
        validate_witness_tag(package)?;
        if package.is_empty()
            || !package
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || package.as_bytes()[0].is_ascii_digit()
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid generated package name",
            )
            .into());
        }
        Ok(Self {
            driver: CircuitProver::new(workspace),
            package: package.into(),
        })
    }

    fn pins(&self) -> Result<(), DriverError> {
        for (tool, _) in crate::toolchain::PINNED_TOOLS {
            let out = Command::new(tool)
                .arg("--version")
                .output()
                .map_err(|source| DriverError::Spawn {
                    tool: tool.into(),
                    source,
                })?;
            if !out.status.success() || !crate::toolchain::pinned_version_output(tool, &out.stdout)
            {
                return Err(DriverError::Tool {
                    tool: tool.into(),
                    stderr: "query method requires the pinned toolchain".into(),
                });
            }
        }
        Ok(())
    }

    /// Compile to the driver's immutable content-addressed snapshot.
    pub fn compile(&self) -> Result<PathBuf, DriverError> {
        self.pins()?;
        self.driver.compile_package(&self.package)
    }

    /// Execute with isolated private inputs and discard the resulting witness.
    pub fn execute(&self, prover_toml: &str, tag: &str) -> Result<(), DriverError> {
        validate_witness_tag(tag)?;
        self.pins()?;
        self.driver
            .private_package_witness(&self.package, prover_toml, tag)?;
        Ok(())
    }

    /// Prove through the shared private-witness and isolated-artifact driver.
    pub fn prove(
        &self,
        prover_toml: &str,
        work_dir: &Path,
        tag: &str,
    ) -> Result<ProofArtifacts, DriverError> {
        validate_witness_tag(tag)?;
        self.pins()?;
        self.driver
            .prove_private_package(&self.package, prover_toml, work_dir, tag)
    }

    /// Recompute the key from the locally generated program.
    pub fn canonical_vk(&self, work_dir: &Path) -> Result<Vec<u8>, DriverError> {
        self.pins()?;
        self.driver.canonical_package_vk(&self.package, work_dir)
    }

    /// Verify only with independently reconstructed inputs and a locally pinned key.
    pub fn verify_with(
        &self,
        proof: &[u8],
        public_inputs: &[u8],
        vk: &[u8],
        work_dir: &Path,
    ) -> Result<bool, DriverError> {
        self.pins()?;
        self.driver.verify_with(proof, public_inputs, vk, work_dir)
    }
}

// Test-only, scoped to one borrowed prover on the current test thread. The
// pointer is an identity token only; it is never dereferenced. The borrow keeps
// the prover in place for the scope, and Drop restores nested scopes on panic.
#[cfg(test)]
mod test_command_environment {
    use super::{CircuitProver, Command};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::ffi::OsString;

    type Environment = BTreeMap<OsString, OsString>;
    type ScopedEnvironment = Option<(*const CircuitProver, Environment)>;
    thread_local! {
        static CURRENT: RefCell<ScopedEnvironment> = const { RefCell::new(None) };
    }

    pub(super) fn scope<T>(prover: &CircuitProver, env: Environment, run: impl FnOnce() -> T) -> T {
        struct Restore(ScopedEnvironment);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.with(|slot| { slot.replace(self.0.take()); });
            }
        }
        let previous = CURRENT.with(|slot| slot.replace(Some((prover, env))));
        let _restore = Restore(previous);
        run()
    }

    pub(super) fn apply(prover: &CircuitProver, command: &mut Command) {
        CURRENT.with(|slot| {
            if let Some((owner, env)) = slot.borrow().as_ref() {
                if std::ptr::eq(*owner, prover) {
                    command.envs(env);
                }
            }
        });
    }
}

fn run(tool: &str, cmd: &mut Command) -> Result<(), DriverError> {
    let out = cmd.output().map_err(|source| DriverError::Spawn {
        tool: tool.into(),
        source,
    })?;
    if !out.status.success() {
        return Err(DriverError::Tool {
            tool: tool.into(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(())
}

// sq-bif.6: GLUE unit tests for the nargo/bb subprocess wrapper's
// ERROR-classification + tag-based path isolation. These are toolchain-FREE: they
// drive the error arms with a guaranteed-absent binary (the `Spawn` arm) and a
// real-but-failing binary (the `Tool` arm), and check the tag-isolation file-naming
// glue against a scratch dir — NO nargo/bb proving, NO cryptographic claim. The
// real proving e2e lives in `tests/e2e.rs`, gated on the toolchain being present.
#[cfg(test)]
mod driver_glue_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn prover_override_only_selects_prove() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        // Isolate process-wide PATH and the override from the concurrent suite.
        if let Ok(mode) = std::env::var("SPARQ_TEST_PROVER_MODE") {
            let root = std::env::current_dir().unwrap();
            let driver = CircuitProver::new(&root).with_crs_path(root.join("cache"));
            let result = driver.prove_witness(Path::new("a.json"), Path::new("w.gz"), &root);
            let rejection = |want: &str| {
                assert!(
                    matches!(&result, Err(DriverError::Tool { stderr, .. }) if stderr == want),
                    "{mode}: {result:?}"
                );
            };
            match mode.as_str() {
                "bad-version" => return rejection("expected pinned bb version"),
                "changed-key" => return rejection("prover changed the stock verification key"),
                "missing" => {
                    // zk-toolchain-gate: allow the override names a deliberately ABSENT executable; the subject is that it fails as a Spawn of that path, before any proving
                    let spawn = matches!(&result, Err(DriverError::Spawn { tool, source }) if tool.ends_with("missing") && source.kind() == std::io::ErrorKind::NotFound);
                    assert!(spawn, "{result:?}");
                    return;
                }
                "bb" | "device" => {}
                other => panic!("unknown prover test mode {other}"),
            }
            let artifacts = result.unwrap();
            assert_eq!(artifacts.vk, b"stock");
            assert_eq!(artifacts.proof, mode.as_bytes());
            assert!(driver
                .verify_with(&artifacts.proof, &artifacts.public_inputs, &artifacts.vk, &root).unwrap());
            return;
        }
        let script = r#"#!/bin/sh
set -eu
tool=${0##*/}
op=$1
shift
if [ "$op" = --version ]; then
    if [ "$tool" = device ] && [ "$SPARQ_TEST_PROVER_MODE" = bad-version ]; then
        echo '5.0.0-nightly.20260324-extra'
    else
        echo '5.0.0-nightly.20260324'
    fi
    exit
fi
echo "$tool $op" >> calls
key= write= crs=
while [ "$#" -gt 0 ]; do
    case "$1" in
        -k) key=$2;;
        -o) out=$2;;
        --write_vk) write=1; shift; continue;;
        --crs_path) crs=$2;;
    esac
    shift 2
done
test "$crs" = "$PWD/cache"
case "$tool $op" in
    "bb write_vk") printf stock > "$out/vk";;
    "bb verify") test -s "$key";;
    "bb prove"|"device prove")
        if [ "$tool" = device ]; then
            test -z "$write" && test -s "$key" || exit 3
            if [ "$SPARQ_TEST_PROVER_MODE" = changed-key ]; then printf changed > "$key"; fi
        else
            test "$write" = 1
            printf stock > "$out/vk"
        fi
        printf '%s' "$tool" > "$out/proof"
        printf inputs > "$out/public_inputs";;
    *) exit 4;;
esac
"#;
        for (mode, expected) in [
            ("bb", "bb prove\nbb verify\n"),
            ("device", "bb write_vk\ndevice prove\nbb verify\n"),
            ("changed-key", "bb write_vk\ndevice prove\n"),
            ("bad-version", ""),
            ("missing", ""),
        ] {
            let root = ScratchDir::new(&std::env::temp_dir(), "selection").unwrap();
            for name in ["bb", "device"] {
                let path = root.0.join(name);
                fs::write(&path, script).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            }
            // zk-toolchain-gate: allow re-execs THIS test binary so PATH and the prover
            // override are scoped to the child; PATH holds only hermetic shell stubs.
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .current_dir(&root.0)
                .args([
                    "--exact",
                    "driver::driver_glue_tests::prover_override_only_selects_prove",
                ])
                .env("PATH", &root.0)
                .env("SPARQ_TEST_PROVER_MODE", mode)
                .env_remove("SPARQ_BB_PROVER");
            if mode != "bb" {
                child.env(
                    "SPARQ_BB_PROVER",
                    root.0.join(if mode == "missing" { mode } else { "device" }),
                );
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{mode}: {}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert_eq!(
                fs::read_to_string(root.0.join("calls")).unwrap_or_default(),
                expected
            );
        }
    }

    #[test]
    fn test_command_environment_is_scoped_and_restored() {
        use std::collections::BTreeMap;
        use std::ffi::OsString;
        fn env(value: &str) -> BTreeMap<OsString, OsString> {
            BTreeMap::from([("SPARQ_STUB_SCOPE".into(), value.into())])
        }
        fn configured(prover: &CircuitProver) -> BTreeMap<OsString, OsString> {
            let mut command = Command::new("/usr/bin/true");
            test_command_environment::apply(prover, &mut command);
            command.get_envs().map(|(k, v)| (k.to_owned(), v.unwrap().to_owned())).collect()
        }
        let prover = CircuitProver::new("stub-scope");
        let other = CircuitProver::new("stub-scope");
        assert!(configured(&prover).is_empty());
        prover.with_test_command_env(env("outer"), || {
            assert_eq!(configured(&prover), env("outer"));
            assert!(configured(&other).is_empty());
            std::thread::scope(|scope| {
                scope.spawn(|| assert!(configured(&prover).is_empty())).join().unwrap();
            });
            prover.with_test_command_env(env("inner"), || {
                assert_eq!(configured(&prover), env("inner"));
            });
            assert_eq!(configured(&prover), env("outer"));
            std::panic::catch_unwind(|| {
                prover.with_test_command_env(env("panic"), || panic!("restore the outer environment"));
            }).expect_err("the scoped panic must propagate");
            assert_eq!(configured(&prover), env("outer"));
        });
        assert!(configured(&prover).is_empty());
    }

    #[test]
    fn concurrent_verification_workspaces_never_share_artifact_paths() {
        let root =
            std::env::temp_dir().join(format!("sparq_workspace_race_{}", std::process::id()));
        let barrier = std::sync::Barrier::new(8);
        let paths = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0u8..8)
                .map(|id| {
                    let root = &root;
                    let barrier = &barrier;
                    scope.spawn(move || {
                        let scratch = ScratchDir::new(root, "verify").unwrap();
                        let path = scratch.0.join("proof");
                        std::fs::write(&path, [id]).unwrap();
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            assert_eq!(
                                std::fs::metadata(&scratch.0).unwrap().permissions().mode() & 0o777,
                                0o700
                            );
                        }
                        barrier.wait();
                        assert_eq!(std::fs::read(&path).unwrap(), vec![id]);
                        path
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            paths
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            8
        );
        assert!(paths.iter().all(|p| !p.exists()));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn content_addressed_compile_cache_never_rewrites_returned_snapshots() {
        let root = ScratchDir::new(&std::env::temp_dir(), "compile_cache_test").unwrap();
        let prover = CircuitProver::new(&root.0).with_stage_metrics();
        let _lock = NargoCacheLock::acquire(&prover.target_dir()).unwrap();
        let first = prover
            .snapshot_acir("member", b"first compiled circuit")
            .unwrap();
        let second = prover
            .snapshot_acir("member", b"second compiled circuit")
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"first compiled circuit");
        assert_eq!(
            prover
                .snapshot_acir("member", b"first compiled circuit")
                .unwrap(),
            first
        );
        std::fs::write(&first, b"corrupted cache").unwrap();
        assert!(prover
            .snapshot_acir("member", b"first compiled circuit")
            // zk-toolchain-gate: allow snapshot_acir rejects a corrupted cache entry by
            //   comparing BYTES on disk; no tool is spawned on this path, so a missing tool
            //   cannot produce this error
            .is_err());
        let metrics = prover.take_stage_metrics().unwrap();
        assert!(metrics.complete);
        assert_eq!(metrics.events.len(), 4);
        assert_eq!(
            metrics
                .events
                .iter()
                .map(|e| e.acir_cache)
                .collect::<Vec<_>>(),
            vec![
                Some(AcirCacheObservation::PublishedSnapshot),
                Some(AcirCacheObservation::PublishedSnapshot),
                Some(AcirCacheObservation::ReusedVerifiedSnapshot),
                None,
            ]
        );
        assert_eq!(metrics.events[3].outcome, DriverStageOutcome::Failed);
    }

    #[test]
    fn measurements_are_opt_in_and_spawn_errors_remain_failures() {
        let root = ScratchDir::new(&std::env::temp_dir(), "metrics_test").unwrap();
        let plain = CircuitProver::new(&root.0);
        assert!(plain.take_stage_metrics().is_none());
        let measured = CircuitProver::new(&root.0).with_stage_metrics();
        let absent = root.0.join("missing-program");
        assert!(matches!(
            measured.run_stage(
                DriverStage::BbProveAndWriteVk,
                "deliberately absent",
                // zk-toolchain-gate: allow a deliberately ABSENT program path drives the Spawn
                //   arm of the error classifier; this module's tests are toolchain-FREE by design
                //   (see the module comment)
                &mut Command::new(absent)
            ),
            Err(DriverError::Spawn { .. })
        ));
        let metrics = measured.take_stage_metrics().unwrap();
        assert!(metrics.complete);
        assert_eq!(metrics.events.len(), 1);
        assert_eq!(metrics.events[0].stage, DriverStage::BbProveAndWriteVk);
        assert_eq!(metrics.events[0].outcome, DriverStageOutcome::Failed);
        assert!(metrics.events[0].acir_cache.is_none());
    }

    // Run by the parent regression in independent processes. The sentinel must
    // never already exist while a cooperating process holds the advisory lock.
    #[test]
    fn nargo_cache_lock_process_worker() {
        let Some(root) = std::env::var_os("SPARQ_TEST_NARGO_LOCK_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        for _ in 0..8 {
            let _lock = NargoCacheLock::acquire(&root).unwrap();
            let sentinel = root.join("writer_active");
            let _writer = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&sentinel)
                .expect("two processes entered the nargo cache concurrently");
            let counter_path = root.join("count");
            let value: u32 = std::fs::read_to_string(&counter_path)
                .unwrap()
                .parse()
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
            std::fs::write(counter_path, (value + 1).to_string()).unwrap();
            std::fs::remove_file(sentinel).unwrap();
        }
    }

    #[test]
    fn nargo_cache_lock_serializes_independent_processes_and_releases_on_drop() {
        let root = ScratchDir::new(&std::env::temp_dir(), "process_lock_test").unwrap();
        std::fs::write(root.0.join("count"), "0").unwrap();
        let mut children: Vec<_> = (0..4)
            .map(|_| {
                // zk-toolchain-gate: allow re-execs THIS test binary to serialize the nargo
                //   cache lock across processes; the spawned program is the test binary, not a ZK
                //   tool
                Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "driver::driver_glue_tests::nargo_cache_lock_process_worker",
                        "--nocapture",
                    ])
                    .env("SPARQ_TEST_NARGO_LOCK_ROOT", &root.0)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in children.drain(..) {
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "lock worker failed: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert_eq!(std::fs::read_to_string(root.0.join("count")).unwrap(), "32");
        let lock = NargoCacheLock::acquire(&root.0).unwrap();
        drop(lock);
        let _reacquired = NargoCacheLock::acquire(&root.0).unwrap();
    }

    #[test]
    #[ignore = "requires pinned nargo; stresses shared compiler cache and immutable snapshots"]
    fn real_concurrent_compile_returns_immutable_complete_acir() {
        let Some(live) = crate::support::gate(
            "real_concurrent_compile_returns_immutable_complete_acir",
            &["nargo"],
        ) else {
            return;
        };
        let package = "holder_set_once_d4";
        let prover = CircuitProver::from_crate_root();
        let expected = std::fs::read(prover.compile_package(package).unwrap()).unwrap();
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..4)
                .map(|_| {
                    let expected = &expected;
                    let barrier = &barrier;
                    scope.spawn(move || {
                        let independent = CircuitProver::from_crate_root();
                        barrier.wait();
                        for _ in 0..3 {
                            let snapshot = independent.compile_package(package).unwrap();
                            let bytes = std::fs::read(&snapshot).unwrap();
                            assert_eq!(&bytes, expected);
                            assert!(serde_json::from_slice::<serde_json::Value>(&bytes).is_ok());
                            assert!(snapshot.parent().unwrap().ends_with("sparq_acir_cache"));
                        }
                    })
                })
                .collect();
            for job in jobs {
                job.join().unwrap();
            }
        });
        crate::support::complete(live);
    }

    /// A name no executable on a sane PATH resolves to — drives the `Spawn` arm
    /// (`std::io::Error` from a failed `fork`/`exec`) deterministically, with or
    /// without the nargo/bb toolchain installed.
    const ABSENT_TOOL: &str = "sparq-zk-compose-no-such-tool-xyzzy";
    /// A binary that EXISTS but always exits non-zero — drives the `Tool` arm
    /// (the process ran but reported failure). POSIX `false` is universally present.
    const FAILING_TOOL: &str = "/usr/bin/false";

    // --- error classification: the `run` helper --------------------------

    /// Spawning a non-existent tool is classified as `DriverError::Spawn` (a typed
    /// error carrying the io source), NOT a panic / unwrap. This is the contract the
    /// methods of `ProgramProver` rely on.
    #[test]
    fn run_missing_tool_is_spawn_error_not_panic() {
        // zk-toolchain-gate: allow ABSENT_TOOL drives the Spawn arm deliberately: the assertion
        //   below is that an absent tool is CLASSIFIED as Spawn, which is the contract the
        //   wrappers rely on
        let err = run(ABSENT_TOOL, &mut Command::new(ABSENT_TOOL))
            .expect_err("a non-existent tool must surface an error, never spawn");
        match err {
            // zk-toolchain-gate: allow the subject under test IS the Spawn classification,
            //   asserted positively with a named variant and a panicking wildcard; it is not an
            //   accepted soft pass
            DriverError::Spawn { tool, source } => {
                assert_eq!(tool, ABSENT_TOOL, "the Spawn error names the failing tool");
                // The io source is NotFound (the binary is not on PATH).
                // zk-toolchain-gate: allow asserts the io source of that deliberate Spawn error
                //   is NotFound; the absence is the input, not an excuse
                assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("expected Spawn classification, got {:?}", other),
        }
    }

    /// A tool that runs but exits non-zero is classified as `DriverError::Tool`
    /// (distinct from `Spawn`) and carries the tool name. `false` writes nothing to
    /// stderr, so the captured stderr is empty — the glue still classifies on the
    /// exit status, not on stderr content.
    #[test]
    fn run_failing_tool_is_tool_error_distinct_from_spawn() {
        // zk-toolchain-gate: allow FAILING_TOOL is /usr/bin/false: a real binary that always
        //   exits non-zero, which drives the Tool arm distinctly from Spawn
        let err = run("false", &mut Command::new(FAILING_TOOL))
            .expect_err("a non-zero exit must be an error");
        match err {
            DriverError::Tool { tool, stderr } => {
                assert_eq!(tool, "false", "the Tool error names the failing tool");
                assert!(stderr.is_empty(), "`false` emits no stderr");
            }
            other => panic!("expected Tool classification, got {:?}", other),
        }
    }

    /// A tool that exists and exits zero is `Ok(())` — the success arm of the same
    /// classifier (so the error tests above are not vacuously always-erroring).
    #[test]
    fn run_succeeding_tool_is_ok() {
        run("true", &mut Command::new("/usr/bin/true")).expect("exit 0 is Ok");
    }

    // --- Display + From glue ---------------------------------------------

    /// Each `DriverError` variant renders a distinct, human-readable message that
    /// names its tool / cause — the operator-facing surface the CLI prints.
    #[test]
    fn display_renders_each_variant_distinctly() {
        let spawn = DriverError::Spawn {
            tool: "nargo".into(),
            // zk-toolchain-gate: allow constructs a DriverError value for a Display test;
            //   nothing is spawned
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "not found"),
        };
        let tool = DriverError::Tool {
            tool: "bb".into(),
            stderr: "boom".into(),
        };
        let io = DriverError::Io(std::io::Error::other("disk full"));
        let s_msg = spawn.to_string();
        let t_msg = tool.to_string();
        let io_msg = io.to_string();
        assert!(
            s_msg.contains("spawn") && s_msg.contains("nargo"),
            "Spawn names the tool"
        );
        assert!(
            t_msg.contains("bb") && t_msg.contains("boom"),
            "Tool carries name + stderr"
        );
        assert!(io_msg.contains("io error") && io_msg.contains("disk full"));
        // The three renderings are mutually distinct (no two variants collide).
        assert_ne!(s_msg, t_msg);
        assert_ne!(t_msg, io_msg);
        assert_ne!(s_msg, io_msg);
    }

    /// `?` on a bare `std::io::Error` lands in the `Io` arm via the `From` impl
    /// (the `std::fs::read`/`write`/`create_dir_all` calls in `prove`/`verify_with`
    /// rely on this conversion).
    #[test]
    fn io_error_converts_into_io_variant() {
        let e: DriverError =
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "nope").into();
        match e {
            DriverError::Io(inner) => {
                assert_eq!(inner.kind(), std::io::ErrorKind::PermissionDenied)
            }
            other => panic!("io::Error must convert to DriverError::Io, got {:?}", other),
        }
    }

    /// A work directory that can't be made is an `Io` error, before bb starts.
    #[test]
    fn an_uncreatable_work_directory_is_an_io_error() {
        let scratch = ScratchDir::new(&std::env::temp_dir(), "no_work_dir").unwrap();
        let file = scratch.0.join("file");
        std::fs::write(&file, "not a directory").unwrap();
        let error = CircuitProver::new(&scratch.0)
            .verify_with(b"proof", b"inputs", b"key", &file.join("work"))
            .unwrap_err();
        assert!(matches!(error, DriverError::Io(_)));
    }

    // Reject caller-controlled path fragments before input publication,
    // scratch allocation or compilation, including an existing traversal path.
    #[test]
    fn unsafe_witness_tags_reject_before_any_artifact_write() {
        let scratch = ScratchDir::new(&std::env::temp_dir(), "bad_tag").unwrap();
        let pkg = "member";
        std::fs::create_dir_all(scratch.0.join(pkg).join("Prover_escape")).unwrap();
        let sentinel = scratch.0.join("sentinel.toml");
        std::fs::write(&sentinel, "unchanged").unwrap();
        let out = scratch.0.join("proof_output");
        let prover = CircuitProver::new(&scratch.0);
        for tag in [
            "escape/../../sentinel",
            "../outside",
            "/absolute",
            "a\\b",
            ".",
            "..",
            "a b",
            "a\nb",
            "\0",
            "é",
            "proof%2Ev1",
        ] {
            let assert_invalid = |error: DriverError| {
                assert!(
                    matches!(error, DriverError::Io(ref e) if e.kind() == std::io::ErrorKind::InvalidInput),
                    "tag {tag:?}: {error}"
                );
            };
            assert_invalid(
                prover
                    .private_package_witness(pkg, "secret", tag)
                    .err()
                    .unwrap(),
            );
            assert_invalid(
                prover
                    .prove_private_package(pkg, "secret", &out, tag)
                    .unwrap_err(),
            );
            assert!(!out.exists());
            assert!(!prover.target_dir().exists());
            assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "unchanged");
        }
        for tag in ["", "legacy", "Job_1", "proof-v1.2", "--help"] {
            assert!(validate_witness_tag(tag).is_ok(), "safe tag {tag:?}");
        }
        assert_eq!(witness_file_label("proof-v1.2"), "proof-v1%2E2");
        assert_eq!(witness_file_label("proof-v1_2"), "proof-v1_2");
    }

    #[cfg(unix)]
    #[test]
    fn input_symlink_cannot_overwrite_its_target() {
        let scratch = ScratchDir::new(&std::env::temp_dir(), "symlink_tag").unwrap();
        let pkg = scratch.0.join("member");
        std::fs::create_dir_all(&pkg).unwrap();
        let sentinel = scratch.0.join("sentinel.toml");
        std::fs::write(&sentinel, "unchanged").unwrap();
        std::os::unix::fs::symlink(&sentinel, pkg.join("Prover_safe.toml")).unwrap();
        let error = CircuitProver::new(&scratch.0)
            .gen_named_witness("member", "secret", "Prover_safe", "witness")
            .unwrap_err();
        assert!(matches!(error, DriverError::Io(ref e) if e.raw_os_error() == Some(libc::ELOOP)));
        assert_eq!(std::fs::read_to_string(sentinel).unwrap(), "unchanged");
    }
}
