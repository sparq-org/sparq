//! Research-grade, externally unaudited ProveKit CLI adapter for generated Noir.
//! Witness commitment hiding does not establish full-proof zero knowledge.

use super::{infrastructure, Compiled, Compiler, Driver, Error, Layout, Plan, ProofArtifacts};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};

const BACKEND: &str =
    "urn:sparq:noir:beta.26:provekit:5ecf4c7987b35b33e9abd0f807b8e31804bbbc8f:spread-btree:sha256:zk";
const NOIR: &str = "1.0.0-beta.26+40d6574f851d926f93e0c3a271bac3e6e82ac905";
// File magic, verifier format, version 4.0 and SHA-256 selector at this pin.
const PKV_HEADER: &[u8] = b"\xdc\xdfOZkp\x01\x00PrvKitVr\x04\x00\x00\x00\x01";

impl Compiler {
    /// Use the research-grade, externally unaudited ProveKit backend.
    /// Both parties supply a trusted local executable built with the pinned
    /// revision and ordered spread coefficients documented in the query skill.
    /// The caller controls the executable and both directories for the
    /// compiler's lifetime. No CRS or external Nargo installation is used.
    pub fn provekit(
        root: impl Into<PathBuf>,
        zk: impl Into<PathBuf>,
        cli: impl AsRef<Path>,
    ) -> Result<Self, Error> {
        let mut compiler = Self::new(root, zk)?;
        compiler.provekit_cli = Some(cli.as_ref().canonicalize().map_err(infrastructure)?);
        Ok(compiler)
    }
}

// A PKV contains the entire R1CS. Bind its digest in the request and keep
// the file in the local compilation workspace. This tag labels a descriptor
// only. The compiler's constructor selects the executable and proof system.
pub(crate) fn backend_id(key: &[u8]) -> Option<&'static str> {
    let digest = key.strip_prefix(BACKEND.as_bytes())?;
    (digest.len() == 32).then_some(BACKEND)
}

pub(super) struct Program {
    cli: PathBuf,
    workspace: PathBuf,
}

pub(super) fn compile(
    cli: &Path,
    plan: &Plan,
    workspace: tempfile::TempDir,
    package: &str,
) -> Result<Arc<Compiled>, Error> {
    let program = Program {
        cli: cli.to_owned(),
        workspace: workspace.path().canonicalize().map_err(infrastructure)?,
    };
    if !program
        .command(&program.workspace)
        .args(["prepare", "--hash", "sha256", "--witness-mode", "zk"])
        .args(["--pkp", "key.pkp", "--pkv", "key.pkv", package])
        .status()
        .map_err(infrastructure)?
        .success()
    {
        return Err(Error::Infrastructure("ProveKit prepare failed".into()));
    }
    let path = program
        .workspace
        .join("target")
        .join(format!("{package}.json"));
    let artifact: serde_json::Value =
        serde_json::from_slice(&fs::read(path).map_err(infrastructure)?).map_err(infrastructure)?;
    if artifact["noir_version"] != NOIR {
        return Err(Error::Infrastructure("ProveKit Noir version".into()));
    }
    Layout::new(plan).audit_authenticated_artifact(&artifact)?;
    Ok(Arc::new(Compiled {
        key: program.key()?,
        driver: Driver::ProveKit(program),
        _workspace: workspace,
        artifact,
    }))
}

impl Program {
    fn key(&self) -> Result<Vec<u8>, Error> {
        let bytes = fs::read(self.workspace.join("key.pkv")).map_err(infrastructure)?;
        if !bytes.starts_with(PKV_HEADER) || bytes.len() == PKV_HEADER.len() {
            return Err(Error::Infrastructure(
                "ProveKit verifier format or hash".into(),
            ));
        }
        let mut key = BACKEND.as_bytes().to_vec();
        key.extend(Sha256::digest(bytes));
        Ok(key)
    }

    // The CLI can print witness diagnostics. Keep subprocess output private.
    fn command(&self, work: &Path) -> Command {
        let mut command = Command::new(&self.cli);
        command
            .current_dir(work)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    pub(super) fn prove(&self, input: &str, work: &Path) -> Result<ProofArtifacts, Error> {
        fs::write(work.join("Prover.toml"), input).map_err(infrastructure)?;
        if !self
            .command(work)
            .args([
                "prove",
                "--input",
                "Prover.toml",
                "--out",
                "proof.json",
                "--prover",
            ])
            .arg(self.workspace.join("key.pkp"))
            .status()
            .map_err(infrastructure)?
            .success()
        {
            return Err(Error::Infrastructure("ProveKit prove failed".into()));
        }
        let proof = fs::read(work.join("proof.json")).map_err(infrastructure)?;
        Ok(ProofArtifacts {
            public_inputs: public_inputs(&proof)
                .ok_or_else(|| Error::Invalid("ProveKit public inputs".into()))?,
            proof,
            vk: self.key()?,
        })
    }

    pub(super) fn verify(
        &self,
        proof: &[u8],
        public: &[u8],
        key: &[u8],
        work: &Path,
    ) -> Result<bool, Error> {
        // CLI verification binds the inputs carried in the proof. Independently
        // require the complete request-derived statement before accepting it.
        if public_inputs(proof).as_deref() != Some(public) || self.key()? != key {
            return Ok(false);
        }
        fs::write(work.join("proof.json"), proof).map_err(infrastructure)?;
        Ok(self
            .command(work)
            .args(["verify", "--proof", "proof.json", "--verifier"])
            .arg(self.workspace.join("key.pkv"))
            .status()
            .map_err(infrastructure)?
            .success())
    }
}

// ProveKit's serde_ark_vec writes one little-endian hex string per field.
// The query layout uses big-endian words. Never reduce values modulo the field.
fn public_inputs(proof: &[u8]) -> Option<Vec<u8>> {
    let value: serde_json::Value = serde_json::from_slice(proof).ok()?;
    let words = value["public_inputs"].as_array()?;
    if words.is_empty() {
        return None;
    }
    let mut bytes = Vec::with_capacity(words.len() * 32);
    for word in words {
        let s = word.as_str()?;
        if s.len() != 64 || !s.as_bytes().iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        for start in (0..64).step_by(2).rev() {
            bytes.push(u8::from_str_radix(&s[start..start + 2], 16).ok()?);
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn proof_fields_have_exact_width_order_and_endianness() {
        let proof = |words| serde_json::to_vec(&json!({"public_inputs": words})).unwrap();
        let mut expected = [0u8; 64];
        expected[1] = 0xab;
        expected[31] = 1;
        expected[63] = 2;
        let a = format!("01{}ab00", "00".repeat(29));
        let b = format!("02{}", "00".repeat(31));
        assert_eq!(public_inputs(&proof(vec![a.clone(), b])).unwrap(), expected);
        for bad in [
            "".into(),
            a[..62].into(),
            format!("{a}00"),
            "+1".repeat(32),
            "é".repeat(32),
        ] {
            assert_eq!(public_inputs(&proof(vec![bad])), None);
        }
        for invalid in [
            b"".as_slice(),
            b"{}",
            br#"{"public_inputs":[]}"#,
            br#"{"public_inputs":[1]}"#,
        ] {
            assert_eq!(public_inputs(invalid), None);
        }
    }

    #[test]
    fn rejects_another_statement_or_key_before_calling_the_cli() {
        let dir = tempfile::tempdir().unwrap();
        let program = Program {
            cli: dir.path().join("absent"),
            workspace: dir.path().into(),
        };
        let path = dir.path().join("key.pkv");
        let mut pkv = b"\xdc\xdfOZkp\x01\x00PrvKitVr\x04\0\0\0\x01body".to_vec();
        fs::write(&path, &pkv).unwrap();
        let key = program.key().unwrap();
        assert_eq!(backend_id(&key), Some(BACKEND));
        assert_eq!(backend_id(&key[1..]), None);
        assert_eq!(backend_id(&key[..key.len() - 1]), None);
        let proof = json!({"public_inputs": ["00".repeat(32)]}).to_string();
        let verify = |public: &[u8]| program.verify(proof.as_bytes(), public, &key, dir.path());
        assert!(matches!(verify(&[0; 32]), Err(Error::Infrastructure(_))));
        assert!(!verify(&[1; 32]).unwrap());
        assert!(!verify(&[0; 64]).unwrap());
        pkv.push(1);
        fs::write(&path, &pkv).unwrap();
        assert!(!verify(&[0; 32]).unwrap());
        pkv[20] = 0;
        fs::write(&path, &pkv).unwrap();
        assert!(program.key().is_err());
    }
}
