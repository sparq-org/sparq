//! Direct ACIR for the bounded query method. Research grade, externally unaudited.
//! Use [`compiler`] for request, proof, answer and challenge handling.
mod circuit;
mod crypto;
mod envelope;
mod format;
mod operators;
mod scalar;
mod suite;
mod term;

use base64::{engine::general_purpose::STANDARD, Engine};
use circuit::{Circuit, W};
use serde_json::{json, Value};
use sparq_zk_compose::driver::{CircuitProver, ProofArtifacts};
use sparq_zk_query::{
    driver::{BackendWitness, Compiler, NativeBackend},
    plan::{Plan, ResultForm},
    statement::Layout,
    Error,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Public {
    words: Vec<W>,
    limits: Vec<W>,
    policy: Vec<W>,
    revealed: Vec<W>,
    result: Vec<W>,
}
impl Public {
    fn new(c: &Circuit, plan: &Plan, input: Option<&BackendWitness<'_>>) -> Result<Self, Error> {
        let l = Layout::new(plan);
        let result = 68 + 8 * l.parameters + l.indices;
        // CIRC-25 item 7 ends with the digest bytes of the canonical result.
        let digest = result
            + 1
            + if l.form == ResultForm::Ask {
                0
            } else {
                8 * l.rows * l.variables
            };
        let policy = digest + 32;
        let limits = policy + 17;
        let revealed = limits + l.credentials;
        // The record count, four blocks and the binding word.
        let n = revealed + 2 + 4 * l.credentials;
        let mut words = Vec::with_capacity(n);
        if let Some(w) = input {
            if w.public.len() != 32 * n {
                return Err(Error::Invalid("ACIR statement length".into()));
            }
            for b in w.public.chunks_exact(32) {
                let f =
                    term::checked_word(b.try_into().unwrap(), "ACIR noncanonical public field")?;
                words.push(c.public(f));
            }
        } else {
            words.extend((0..n).map(|_| c.public(circuit::ZERO)));
        }
        c.section.set("statement");
        // Only C1 reads the result digest: its bytes enter the binding alone.
        for &b in words[..64].iter().chain(&words[digest..policy]) {
            c.range(b, 8);
        }
        for &w in &words[65..68] {
            c.range(w, 32);
        }
        envelope::policy(c, plan, &words[policy..limits])?;
        c.range(words[policy + 1], 3);
        c.range(c.sub(c.constant(4), words[policy + 1]), 3);
        for &w in &words[limits..revealed] {
            c.range(w, 32);
            c.range(c.sub(words[66], w), 32);
        }
        let mut binding = c.constant(0x4e5153544d5431u64);
        for &w in &words[..n - 1] {
            binding = c.hash(&[binding, w]);
        }
        c.constrain(binding, words[n - 1]);
        Ok(Self {
            result: words[result..digest].to_vec(),
            policy: words[policy..limits].to_vec(),
            limits: words[limits..revealed].to_vec(),
            revealed: words[revealed..n - 1].to_vec(),
            words,
        })
    }
}

/// The executable artifact, optionally accompanied by a checked native
/// witness. Keep witness bytes private.
pub struct Program {
    pub artifact: Value,
    pub witness: Option<Vec<u8>>,
    pub opcodes: BTreeMap<&'static str, usize>,
    pub sections: Vec<(&'static str, usize)>,
}

/// Emit a plan alone for key derivation, or solve it using authorized inputs.
/// This low-level interface performs no request authentication.
pub fn emit(plan: &Plan, input: Option<BackendWitness<'_>>) -> Result<Program, Error> {
    if plan.opening_profile().ecdsa_bounds().is_some() {
        return Err(Error::Unsupported("ecdsa-rdfc-2019 requires Noir".into()));
    }
    if let Some(w) = &input {
        w.evidence.check_slots(plan, w.credentials)?;
    }
    let c = Circuit::default();
    let public = Public::new(&c, plan, input.as_ref())?;

    let reads = scalar::Reads::default();
    let dataset = suite::dataset(&c, plan, &public, input.as_ref(), &reads)?;

    operators::evaluate(
        &c,
        plan,
        &public,
        &dataset,
        input.as_ref().map(|w| w.trace),
        reads,
    )?;

    Program::from_circuit(c, input.is_some())
}

impl Program {
    fn from_circuit(c: Circuit, solve: bool) -> Result<Self, Error> {
        let witness = if solve {
            c.check()?;
            Some(c.witness().gzip())
        } else {
            None
        };
        Ok(Self {
            artifact: json!({"bytecode":STANDARD.encode(c.bytecode().gzip())}),
            witness,
            opcodes: c.stats.into_inner(),
            sections: c.sections.into_inner(),
        })
    }
}

fn infra(e: impl std::fmt::Display) -> Error {
    Error::Infrastructure(e.to_string())
}
fn pin() -> Result<(), Error> {
    let out = Command::new("bb")
        .arg("--version")
        .output()
        .map_err(infra)?;
    if !out.status.success()
        || String::from_utf8_lossy(&out.stdout).trim() != "5.0.0-nightly.20260324"
    {
        return Err(infra("ACIR requires the pinned bb"));
    }
    Ok(())
}
struct Backend(PathBuf);
impl Backend {
    fn run(&self, program: &Program, work: &Path) -> Result<(), Error> {
        pin()?;
        let source = work.join("program.json");
        fs::write(&source, program.artifact.to_string()).map_err(infra)?;
        if let Some(witness) = &program.witness {
            let path = work.join("witness.gz");
            fs::write(&path, witness).map_err(infra)?;
            return CircuitProver::new(work)
                .with_crs_path(&self.0)
                .prove_witness_into(&source, &path, work)
                .map_err(|_| infra("ACIR proof generation failed"));
        }
        let out = Command::new("bb")
            .arg("write_vk")
            .arg("-b")
            .arg(source)
            .arg("-o")
            .arg(work)
            .args(["-t", "noir-recursive", "--crs_path"])
            .arg(&self.0)
            .output()
            .map_err(infra)?;
        if !out.status.success() {
            return Err(infra(format!("bb exited with {}", out.status)));
        }
        Ok(())
    }
}
impl NativeBackend for Backend {
    fn compile(&self, plan: &Plan, work: &Path) -> Result<(Value, Vec<u8>), Error> {
        let program = emit(plan, None)?;
        self.run(&program, work)?;
        Ok((program.artifact, fs::read(work.join("vk")).map_err(infra)?))
    }
    fn prove(
        &self,
        plan: &Plan,
        input: BackendWitness<'_>,
        work: &Path,
    ) -> Result<ProofArtifacts, Error> {
        let program = emit(plan, Some(input))?;
        self.run(&program, work)?;
        let read = |name: &str| fs::read(work.join(name)).map_err(infra);
        Ok(ProofArtifacts {
            proof: read("proof")?,
            vk: read("vk")?,
            public_inputs: read("public_inputs")?,
        })
    }
    fn verify(&self, proof: &[u8], public: &[u8], key: &[u8], work: &Path) -> Result<bool, Error> {
        pin()?;
        CircuitProver::new(work)
            .with_crs_path(&self.0)
            .verify_with(proof, public, key, work)
            .map_err(infra)
    }
}

/// Construct a native-only compiler. The holder's default bucket policy is unchanged.
pub fn compiler(root: impl Into<PathBuf>, crs: impl Into<PathBuf>) -> Result<Compiler, Error> {
    Compiler::native(root, Backend(crs.into()))
}
