//! Query preparation and proof lifecycle over the shared native proving driver.
//! All credential profiles use the canonical issuer membership tree.

use crate::{
    answer::Answer,
    capacity::{Bounds, BucketPolicy, OpeningProfile},
    codegen,
    credential::{Credential, SuiteEncoder},
    credential_pq::{self, PqCredential, PqPolicy},
    envelope_policy::TrustMember,
    interp::{self, EncodeTerm},
    lower::lower,
    plan::{CommitmentHash, EnvelopeFeatures, Plan},
    request::{self, IssuerPolicy, Request},
    statement::{public_input_bytes, Layout, Statement},
    witness, Error,
};
use oxrdf::Term;
use sparq_query_protocol::{consume_challenge, ChallengeStore, Identifier};
use sparq_zk_compose::driver::{ProgramProver, ProofArtifacts};
use std::{
    collections::BTreeMap,
    fs,
    panic::{RefUnwindSafe, UnwindSafe},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub use crate::presentation::{Prepared, Presentation};

#[cfg(feature = "provekit")]
pub(crate) mod provekit;

/// Authorized private inputs and independently reconstructed statement for a native prover.
pub struct BackendWitness<'a> {
    pub credentials: &'a [Credential],
    pub trace: &'a interp::Trace,
    pub salt: [u8; 32],
    pub evidence: &'a witness::EnvelopeWitness,
    pub public: &'a [u8],
}

/// Trusted local alternative to the Noir program driver. Each compiler owns
/// one backend and one isolated key cache. No presentation selects the backend.
pub trait NativeBackend: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// Compile from the plan alone and return the artifact and canonical key.
    fn compile(&self, plan: &Plan, work: &Path) -> Result<(serde_json::Value, Vec<u8>), Error>;
    fn prove(
        &self,
        plan: &Plan,
        input: BackendWitness<'_>,
        work: &Path,
    ) -> Result<ProofArtifacts, Error>;
    fn verify(&self, proof: &[u8], public: &[u8], key: &[u8], work: &Path) -> Result<bool, Error>;
}

struct ProvingData<'a, S> {
    plan: &'a Plan,
    compiled: &'a Compiled,
    envelope: &'a crate::statement::EnvelopeInputs,
    cells: &'a [interp::CredentialCells],
    issuers: &'a [interp::Cell],
    vocabulary: &'a [Term],
    input_commitment: [u8; 32],
    revealed_signatures: Vec<S>,
}

trait Evidence: Sized {
    fn revealed(
        request: &Request,
        p: &Presentation<Self>,
    ) -> Result<Option<crate::statement::RevealedInputs>, Error>;
}
impl Evidence for crate::statement::RevealedSignature {
    fn revealed(
        request: &Request,
        p: &Presentation,
    ) -> Result<Option<crate::statement::RevealedInputs>, Error> {
        if request.opening_profile().ecdsa_bounds().is_some() {
            return Err(Error::Invalid("credential suite mismatch".into()));
        }
        request.revealed_inputs(p)
    }
}
impl Evidence for credential_pq::ReleasedSignature {
    fn revealed(
        request: &Request,
        p: &credential_pq::Presentation,
    ) -> Result<Option<crate::statement::RevealedInputs>, Error> {
        request.revealed_inputs_pq(p)
    }
}
impl Evidence for crate::ecdsa::RevealedSignature {
    fn revealed(
        request: &Request,
        p: &crate::ecdsa::Presentation,
    ) -> Result<Option<crate::statement::RevealedInputs>, Error> {
        if request.opening_profile().ecdsa_bounds().is_none() {
            return Err(Error::Invalid("credential suite mismatch".into()));
        }
        crate::ecdsa::revealed(request, p)
    }
}

enum Driver {
    Noir(ProgramProver),
    #[cfg(feature = "provekit")]
    ProveKit(provekit::Program),
    Native(Arc<dyn NativeBackend>),
}

struct Compiled {
    _workspace: tempfile::TempDir,
    driver: Driver,
    key: Vec<u8>,
    artifact: serde_json::Value,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct CacheKey {
    plan: [u8; 32],
    library: [u8; 32],
}

type CapacityDiagnostic = Box<dyn Fn(&str) + Send + Sync + UnwindSafe + RefUnwindSafe>;

/// In-process key cache indexed by plan hash and trusted library source.
/// Keys are derived locally.
pub struct Compiler {
    root: PathBuf,
    zk: PathBuf,
    backend: Option<Arc<dyn NativeBackend>>,
    #[cfg(feature = "provekit")]
    provekit_cli: Option<PathBuf>,
    crs_path: Option<PathBuf>,
    bucket_policy: BucketPolicy,
    commitment_hash: CommitmentHash,
    capacity_diagnostic: Option<CapacityDiagnostic>,
    cache: Mutex<BTreeMap<CacheKey, Arc<Compiled>>>,
}

impl Compiler {
    /// Both directories are local configuration. `zk` is the repository's trusted
    /// library tree; `root` holds private, isolated generated workspaces.
    /// Choose `root` outside any existing Nargo workspace.
    /// The holder policy starts with the published catalogue.
    pub fn new(root: impl Into<PathBuf>, zk: impl Into<PathBuf>) -> Result<Self, Error> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(infrastructure)?;
        Ok(Self {
            root,
            backend: None,
            #[cfg(feature = "provekit")]
            provekit_cli: None,
            zk: zk.into().canonicalize().map_err(infrastructure)?,
            crs_path: None,
            bucket_policy: BucketPolicy::catalogue()?.clone(),
            commitment_hash: CommitmentHash::default(),
            capacity_diagnostic: None,
            cache: Mutex::new(BTreeMap::new()),
        })
    }
    /// Use a locally configured native backend with its own tool and CRS configuration.
    /// This constructor needs no Noir source tree.
    pub fn native(
        root: impl Into<PathBuf>,
        backend: impl NativeBackend + 'static,
    ) -> Result<Self, Error> {
        let root = root.into();
        let mut compiler = Self::new(&root, &root)?;
        compiler.backend = Some(Arc::new(backend));
        Ok(compiler)
    }

    /// Select bb's CRS cache without changing its toolchain or verifier target.
    pub fn with_crs_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.crs_path = Some(path.into());
        self
    }
    /// Replace the catalogue defaults with the holder's locally configured allow-list.
    pub fn with_bucket_policy(mut self, policy: BucketPolicy) -> Self {
        self.bucket_policy = policy;
        self
    }

    /// Prepare plans with this dataset commitment hash. Proving and verification
    /// take it from the request, whose descriptor names the prepared plan.
    pub fn with_commitment_hash(mut self, hash: CommitmentHash) -> Self {
        self.commitment_hash = hash;
        self
    }

    /// Receive interpreter capacity details in a holder-local callback.
    /// The callback must be unwind-safe so the compiler can be used in `catch_unwind`.
    pub fn with_capacity_diagnostics(
        mut self,
        diagnostic: impl Fn(&str) + Send + Sync + UnwindSafe + RefUnwindSafe + 'static,
    ) -> Self {
        self.capacity_diagnostic = Some(Box::new(diagnostic));
        self
    }

    /// Reconstruct and check the request's plan against the holder's row bucket policy.
    pub fn holder_plan(&self, request: &Request) -> Result<Plan, Error> {
        let plan = request.plan()?;
        self.bucket_policy.check(&plan)?;
        Ok(plan)
    }
    pub fn prepare(&self, query: &str, bounds: Bounds) -> Result<Prepared, Error> {
        let plan = lower(query, bounds)?;
        self.prepare_plan(plan)
    }
    /// Select heterogeneous quad buckets from verifier-declared limits.
    pub fn prepare_with_credential_quad_bounds(
        &self,
        query: &str,
        bounds: Bounds,
        quad_bounds: &[u32],
    ) -> Result<Prepared, Error> {
        self.prepare_plan(lower(query, bounds)?.with_credential_quad_bounds(quad_bounds)?)
    }
    /// Select lexical and metadata bounds from the verifier's request.
    pub fn prepare_with_opening_profile(
        &self,
        query: &str,
        bounds: Bounds,
        quad_bounds: Option<&[u32]>,
        profile: OpeningProfile,
    ) -> Result<Prepared, Error> {
        self.prepare_with_envelope_features(query, bounds, quad_bounds, profile, Default::default())
    }
    /// Prepare the exact optional consumers the verifier will store in its policy.
    /// Ordinary preparation selects issuer authorization without optional checks.
    pub fn prepare_with_envelope_features(
        &self,
        query: &str,
        bounds: Bounds,
        quad_bounds: Option<&[u32]>,
        profile: OpeningProfile,
        features: EnvelopeFeatures,
    ) -> Result<Prepared, Error> {
        self.prepare_with_table_rows(query, bounds, quad_bounds, profile, features, None)
    }
    /// Prepare with per-table row capacities (one per plan node); the request must store
    /// the same vector so the verifier rebuilds the same plan.
    pub fn prepare_with_table_rows(
        &self,
        query: &str,
        bounds: Bounds,
        quad_bounds: Option<&[u32]>,
        profile: OpeningProfile,
        features: EnvelopeFeatures,
        table_rows: Option<&[u32]>,
    ) -> Result<Prepared, Error> {
        self.prepare_plan(crate::request::shaped_plan(
            query,
            bounds,
            profile,
            features,
            quad_bounds,
            table_rows,
            self.commitment_hash,
        )?)
    }
    /// Prepare a canonical Noir query for the listed PQ suite and its optional
    /// consumers. Use the same policy and bounds in [`Request::new_pq`].
    pub fn prepare_pq(
        &self,
        query: &str,
        bounds: Bounds,
        policy: &PqPolicy,
        quad_bounds: Option<&[u32]>,
        profile: OpeningProfile,
        table_rows: Option<&[u32]>,
    ) -> Result<Prepared, Error> {
        let features = EnvelopeFeatures::from_policy(&policy.inputs()?);
        let plan = request::shaped_plan(
            query,
            bounds,
            profile,
            features,
            quad_bounds,
            table_rows,
            self.commitment_hash,
        )?;
        self.prepare_plan(plan.with_issuer_suite(policy.suite))
    }

    fn prepare_plan(&self, plan: Plan) -> Result<Prepared, Error> {
        let plan = plan.with_commitment_hash(self.commitment_hash);
        let compiled = self.compiled(&plan)?;
        Ok(Prepared {
            descriptor: request::descriptor(&plan, &compiled.key)?,
            plan,
            verification_key: compiled.key.clone(),
            artifact: compiled.artifact.clone(),
        })
    }
    fn compiled(&self, plan: &Plan) -> Result<Arc<Compiled>, Error> {
        if self.backend.is_some() && plan.issuer_suite().post_quantum() {
            return Err(Error::Unsupported(
                "post-quantum suite requires Noir".into(),
            ));
        }
        if self.backend.is_some() && plan.opening_profile().ecdsa_bounds().is_some() {
            return Err(Error::Unsupported("ecdsa-rdfc-2019 requires Noir".into()));
        }
        if self.backend.is_none() && plan.commitment_hash() != CommitmentHash::Sha256 {
            return Err(Error::Unsupported(
                "Poseidon2 commitment requires direct ACIR".into(),
            ));
        }
        let files = if self.backend.is_some() {
            if matches!(plan.opening_profile(), OpeningProfile::Indexed { .. }) {
                return Err(Error::Unsupported("indexed opening requires Noir".into()));
            }
            BTreeMap::new()
        } else {
            library_files(&self.zk)?
        };
        let mut fingerprint = blake3::Hasher::new();
        for (name, bytes) in &files {
            fingerprint.update(&(name.len() as u64).to_be_bytes());
            fingerprint.update(name.as_bytes());
            fingerprint.update(&(bytes.len() as u64).to_be_bytes());
            fingerprint.update(bytes);
        }
        let cache_key = CacheKey {
            plan: plan.hash(),
            library: *fingerprint.finalize().as_bytes(),
        };
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| Error::Infrastructure("key cache lock".into()))?;
        if let Some(compiled) = cache.get(&cache_key) {
            return Ok(Arc::clone(compiled));
        }
        let workspace = tempfile::Builder::new()
            .prefix("noir_query_")
            .tempdir_in(&self.root)
            .map_err(infrastructure)?;
        if let Some(backend) = &self.backend {
            let (artifact, key) = backend.compile(plan, workspace.path())?;
            let compiled = Arc::new(Compiled {
                _workspace: workspace,
                driver: Driver::Native(Arc::clone(backend)),
                key,
                artifact,
            });
            cache.insert(cache_key, Arc::clone(&compiled));
            return Ok(compiled);
        }
        let package = codegen::generate(plan)?;
        for (name, bytes) in files {
            write(workspace.path().join("zk").join(name), bytes)?;
        }
        for (name, bytes) in package.files {
            write(workspace.path().join(name), bytes)?;
        }
        #[cfg(feature = "provekit")]
        if let Some(cli) = &self.provekit_cli {
            let compiled = provekit::compile(cli, plan, workspace, &package.name)?;
            cache.insert(cache_key, Arc::clone(&compiled));
            return Ok(compiled);
        }
        let mut driver =
            ProgramProver::new(workspace.path(), &package.name).map_err(infrastructure)?;
        if let Some(path) = &self.crs_path {
            fs::create_dir_all(path).map_err(infrastructure)?;
            driver = driver.with_crs_path(path);
        }
        let artifact = driver.compile().map_err(infrastructure)?;
        let artifact = serde_json::from_slice(&fs::read(artifact).map_err(infrastructure)?)
            .map_err(infrastructure)?;
        Layout::new(plan).audit_authenticated_artifact(&artifact)?;
        let key = driver
            .canonical_vk(workspace.path())
            .map_err(infrastructure)?;
        let compiled = Arc::new(Compiled {
            _workspace: workspace,
            driver: Driver::Noir(driver),
            key,
            artifact,
        });
        cache.insert(cache_key, Arc::clone(&compiled));
        Ok(compiled)
    }

    /// Check the request's key before reading private credential cells.
    /// The caller supplies a private independently generated presentation salt.
    pub fn prove(
        &self,
        request: &Request,
        credentials: &[Credential],
        vocabulary: &[Term],
        _encoder: &impl EncodeTerm,
        salt: [u8; 32],
        now: impl Fn() -> u64,
    ) -> Result<Presentation, Error> {
        self.prove_with_envelope(
            request,
            credentials,
            vocabulary,
            salt,
            &witness::EnvelopeWitness::default(),
            now,
        )
    }

    /// Prove with private holder signatures and status paths for the stored policy.
    /// Public envelope values are reconstructed from `request`.
    pub fn prove_with_envelope(
        &self,
        request: &Request,
        credentials: &[Credential],
        vocabulary: &[Term],
        salt: [u8; 32],
        evidence: &witness::EnvelopeWitness,
        now: impl Fn() -> u64,
    ) -> Result<Presentation, Error> {
        let envelope = request.envelope_inputs()?;
        let plan = self.holder_plan(request)?;
        let compiled = self.checked_key(request, &plan)?;
        freshness(request, now())?;
        evidence.check_slots(&plan, credentials)?;
        let revealed_signatures = request.disclosed_signatures(credentials)?;
        let messages = match request.signature_mode() {
            request::SignatureMode::Hidden => {
                crate::credential::messages_for_plan(&plan, credentials)?
            }
            // disclosed_signatures already checked the bound and credential identities.
            request::SignatureMode::Revealed => {
                revealed_signatures.iter().map(|s| s.message).collect()
            }
        };
        let authorized;
        let (credentials, issuers) = if let Some(policy) = request.envelope_policy() {
            let (with_paths, issuers) = witness::authorize(credentials, policy, &envelope)?;
            authorized = with_paths;
            (authorized.as_slice(), issuers)
        } else {
            (
                credentials,
                witness::authenticated_issuers(credentials, &envelope)?,
            )
        };
        let cells = credentials
            .iter()
            .enumerate()
            .map(|(i, c)| c.cells_with_profile(i as u32, plan.opening_profile()))
            .collect::<Result<Vec<_>, _>>()?;
        let vocabulary = release_vocabulary(credentials, vocabulary)?;
        self.prove_data(
            request,
            now,
            ProvingData {
                plan: &plan,
                compiled: &compiled,
                envelope: &envelope,
                cells: &cells,
                issuers: &issuers,
                vocabulary: &vocabulary,
                input_commitment: plan.commitment_hash().commit(&messages, salt)?,
                revealed_signatures,
            },
            |trace, public, revealed, work| {
                let plan = &plan;
                match &compiled.driver {
                    Driver::Native(backend) => backend.prove(
                        plan,
                        BackendWitness {
                            credentials,
                            trace,
                            salt,
                            evidence,
                            public,
                        },
                        work,
                    ),
                    Driver::Noir(driver) => {
                        let input = witness::render_authorized(
                            plan,
                            credentials,
                            trace,
                            request.digest(),
                            salt,
                            witness::CanonicalInput {
                                public: &envelope,
                                evidence,
                                revealed,
                            },
                        )?;
                        driver.prove(&input, work, "query").map_err(infrastructure)
                    }
                    #[cfg(feature = "provekit")]
                    Driver::ProveKit(driver) => {
                        let input = witness::render_authorized(
                            plan,
                            credentials,
                            trace,
                            request.digest(),
                            salt,
                            witness::CanonicalInput {
                                public: &envelope,
                                evidence,
                                revealed,
                            },
                        )?;
                        driver.prove(&input, work)
                    }
                }
            },
        )
    }

    /// Prove with the request's listed PQ issuers. Holder slots index the
    /// private preimages, with slot zero as the default. Supply empty slices
    /// when no presented credential requires holder binding.
    pub fn prove_pq(
        &self,
        request: &Request,
        credentials: &[PqCredential],
        salt: [u8; 32],
        holders: &[witness::HashHolderWitness],
        holder_slots: &[u32],
        now: impl Fn() -> u64,
    ) -> Result<credential_pq::Presentation, Error> {
        let policy = request.pq_policy()?;
        let plan = self.holder_plan(request)?;
        let compiled = self.checked_key(request, &plan)?;
        freshness(request, now())?;
        let opened = witness::pq::open(
            &plan,
            credentials,
            salt,
            witness::PqInput {
                policy: &policy.envelope,
                members: &policy.members,
                holders,
                holder_slots,
            },
        )?;
        let vocabulary = crate::lexical::vocabulary(credentials.iter().map(|c| c.quads()))?;
        let revealed_signatures = match request.signature_mode() {
            request::SignatureMode::Hidden => vec![],
            request::SignatureMode::Revealed => credential_pq::released_signatures(credentials)?,
        };
        self.prove_data(
            request,
            now,
            ProvingData {
                plan: &plan,
                compiled: &compiled,
                envelope: &opened.envelope,
                cells: &opened.cells,
                issuers: &opened.issuers,
                vocabulary: &vocabulary,
                input_commitment: opened.commitment,
                revealed_signatures,
            },
            |trace, _, revealed, work| {
                let input =
                    witness::pq::render(&plan, &opened, trace, request.digest(), salt, revealed)?;
                match &compiled.driver {
                    Driver::Noir(driver) => {
                        driver.prove(&input, work, "query").map_err(infrastructure)
                    }
                    #[cfg(feature = "provekit")]
                    Driver::ProveKit(driver) => driver.prove(&input, work),
                    Driver::Native(_) => Err(Error::Unsupported(
                        "post-quantum suite requires Noir".into(),
                    )),
                }
            },
        )
    }

    /// Prove a complete answer over listed P-256 credentials.
    pub fn prove_ecdsa(
        &self,
        request: &Request,
        credentials: &[crate::ecdsa::Credential],
        salt: [u8; 32],
        now: impl Fn() -> u64,
    ) -> Result<crate::ecdsa::Presentation, Error> {
        let envelope = request.envelope_inputs()?;
        let plan = self.holder_plan(request)?;
        let compiled = self.checked_key(request, &plan)?;
        freshness(request, now())?;
        let leaves = request
            .ecdsa_members
            .iter()
            .map(crate::ecdsa::TrustMember::digest)
            .collect::<Result<Vec<_>, _>>()?;
        let data = crate::ecdsa::open(&plan, &leaves, credentials, salt)?;
        let revealed_signatures = match request.signature_mode() {
            request::SignatureMode::Hidden => vec![],
            request::SignatureMode::Revealed => {
                data.openings.iter().map(|o| o.disclosure.clone()).collect()
            }
        };
        self.prove_data(
            request,
            now,
            ProvingData {
                plan: &plan,
                compiled: &compiled,
                envelope: &envelope,
                cells: &data.cells,
                issuers: &data.issuers,
                vocabulary: &data.vocabulary,
                input_commitment: data.commitment,
                revealed_signatures,
            },
            |trace, _, revealed, work| {
                let Driver::Noir(driver) = &compiled.driver else {
                    return Err(Error::Unsupported("ecdsa-rdfc-2019 requires Noir".into()));
                };
                let input = witness::render_ecdsa(
                    &plan,
                    &data,
                    trace,
                    request.digest(),
                    salt,
                    &envelope,
                    revealed,
                )?;
                driver.prove(&input, work, "query").map_err(infrastructure)
            },
        )
    }

    fn prove_data<S: Evidence>(
        &self,
        request: &Request,
        now: impl Fn() -> u64,
        data: ProvingData<'_, S>,
        prove: impl FnOnce(
            &interp::Trace,
            &[u8],
            Option<&crate::statement::RevealedInputs>,
            &Path,
        ) -> Result<ProofArtifacts, Error>,
    ) -> Result<Presentation<S>, Error>
    where
        for<'a> serde_json::Value: From<&'a S>,
    {
        let ProvingData {
            plan,
            compiled,
            envelope,
            cells,
            issuers,
            vocabulary,
            input_commitment,
            revealed_signatures,
        } = data;
        let encoder = &SuiteEncoder;
        let mut dataset = crate::credential::assemble_dataset(cells, issuers, request.digest())?;
        if plan.needs_vocabulary() {
            dataset.vocabulary.extend_from_slice(vocabulary);
        }
        let mut trace = interp::evaluate_for_holder(plan, &dataset, encoder, |reason| {
            if let Some(diagnostic) = &self.capacity_diagnostic {
                diagnostic(reason);
            }
        })?;
        let result = trace.release(plan, vocabulary, encoder)?;
        check_result_bound(request, &result)?;
        agreement(request, input_commitment)?;
        let mut presentation = Presentation {
            request_digest: request.digest(),
            input_commitment,
            signature_mode: request.signature_mode().word(),
            revealed_signatures,
            result,
            proof: Vec::new(),
        };
        let revealed = S::revealed(request, &presentation)?;
        let statement = Statement::for_answer(
            plan,
            request.digest(),
            input_commitment,
            request.signature_mode().word(),
            &presentation.result,
        )?;
        let public = public_input_bytes(&Layout::new(plan).reconstruct_authenticated_mode(
            plan,
            &statement,
            envelope,
            revealed.as_ref(),
        )?);
        let work = tempfile::Builder::new()
            .prefix("proof_")
            .tempdir_in(&self.root)
            .map_err(infrastructure)?;
        let artifacts = prove(&trace, &public, revealed.as_ref(), work.path())?;
        if artifacts.vk != compiled.key {
            return Err(Error::Invalid("prover key mismatch".into()));
        }
        if artifacts.public_inputs != public {
            return Err(Error::Invalid("prover public-input mismatch".into()));
        }
        presentation.proof = artifacts.proof;
        resource_bounds(request, &presentation)?;
        freshness(request, now())?;
        Ok(presentation)
    }

    /// Rebuild the statement from the stored query and RDF answer. Consume the
    /// original protocol challenge only after proof, policy and freshness checks.
    pub fn verify(
        &self,
        request: &Request,
        presentation: &Presentation,
        _encoder: &impl EncodeTerm,
        expected_audience: &Identifier,
        store: &dyn ChallengeStore,
        now: impl Fn() -> u64,
    ) -> Result<Answer, Error> {
        if request.issuer_policy() == &IssuerPolicy::Open {
            return Err(Error::Invalid("open issuer decision required".into()));
        }
        self.verify_with_issuer_decision(
            request,
            presentation,
            expected_audience,
            store,
            now,
            |_| true,
        )
    }

    /// Verify the statement, then apply the verifier's decision to the issuer,
    /// the verification method and the key of every open credential in slot
    /// order, including repeated ones. The proof binds each of them. Listed
    /// and digest-pinned requests enforce membership without calling `accept`.
    pub fn verify_with_issuer_decision(
        &self,
        request: &Request,
        presentation: &Presentation,
        expected_audience: &Identifier,
        store: &dyn ChallengeStore,
        now: impl Fn() -> u64,
        accept: impl FnOnce(&[TrustMember]) -> bool,
    ) -> Result<Answer, Error> {
        self.verify_data(request, presentation, expected_audience, store, now, || {
            if request.issuer_policy() == &IssuerPolicy::Open {
                let signers = presentation.revealed_signatures.iter().map(|s| {
                    let issuer = s.identifiers.issuer.clone();
                    Ok(TrustMember {
                        issuer: issuer
                            .ok_or_else(|| Error::Invalid("open issuer disclosure".into()))?,
                        verification_method: s.identifiers.verification_method.clone(),
                        key: s.key,
                    })
                });
                if !accept(&signers.collect::<Result<Vec<_>, Error>>()?) {
                    return Err(Error::Invalid("open issuer decision rejected".into()));
                }
            }
            Ok(())
        })
    }

    /// Verify with the stored PQ suite and trust set. The ML-DSA signature
    /// check and proof verification both precede challenge consumption.
    pub fn verify_pq(
        &self,
        request: &Request,
        presentation: &credential_pq::Presentation,
        expected_audience: &Identifier,
        store: &dyn ChallengeStore,
        now: impl Fn() -> u64,
    ) -> Result<Answer, Error> {
        self.verify_data(request, presentation, expected_audience, store, now, || {
            Ok(())
        })
    }

    /// Check a P-256 presentation against the verifier's stored request.
    pub fn verify_ecdsa(
        &self,
        request: &Request,
        presentation: &crate::ecdsa::Presentation,
        expected_audience: &Identifier,
        store: &dyn ChallengeStore,
        now: impl Fn() -> u64,
    ) -> Result<Answer, Error> {
        self.verify_data(request, presentation, expected_audience, store, now, || {
            Ok(())
        })
    }

    fn verify_data<S: Evidence>(
        &self,
        request: &Request,
        presentation: &Presentation<S>,
        expected_audience: &Identifier,
        store: &dyn ChallengeStore,
        now: impl Fn() -> u64,
        decision: impl FnOnce() -> Result<(), Error>,
    ) -> Result<Answer, Error>
    where
        for<'a> serde_json::Value: From<&'a S>,
    {
        let envelope = request.envelope_inputs()?;
        if request.stored().audience() != expected_audience {
            return Err(Error::Invalid("request audience".into()));
        }
        freshness(request, now())?;
        if presentation.request_digest != request.digest() {
            return Err(Error::Invalid("request digest".into()));
        }
        agreement(request, presentation.input_commitment)?;
        request.check_signature_disclosure(
            presentation.signature_mode,
            presentation.revealed_signatures.len(),
        )?;
        resource_bounds(request, presentation)?;
        let revealed = S::revealed(request, presentation)?;
        let plan = request.plan()?;
        let compiled = self.checked_key(request, &plan)?;
        // The rows and the result digest come from the presented RDF result.
        let statement = Statement::for_answer(
            &plan,
            request.digest(),
            presentation.input_commitment,
            request.signature_mode().word(),
            &presentation.result,
        )?;
        let public = public_input_bytes(&Layout::new(&plan).reconstruct_authenticated_mode(
            &plan,
            &statement,
            &envelope,
            revealed.as_ref(),
        )?);
        let work = tempfile::Builder::new()
            .prefix("verify_")
            .tempdir_in(&self.root)
            .map_err(infrastructure)?;
        let valid = match &compiled.driver {
            Driver::Native(backend) => {
                backend.verify(&presentation.proof, &public, &compiled.key, work.path())?
            }
            Driver::Noir(driver) => driver
                .verify_with(&presentation.proof, &public, &compiled.key, work.path())
                .map_err(infrastructure)?,
            #[cfg(feature = "provekit")]
            Driver::ProveKit(driver) => {
                driver.verify(&presentation.proof, &public, &compiled.key, work.path())?
            }
        };
        if !valid {
            return Err(Error::Invalid("query proof".into()));
        }
        decision()?;
        freshness(request, now())?;
        let answer = presentation.result.clone();
        consume_challenge(store, request.stored()).map_err(Error::Protocol)?;
        Ok(answer)
    }
    fn checked_key(&self, request: &Request, plan: &Plan) -> Result<Arc<Compiled>, Error> {
        let compiled = self.compiled(plan)?;
        if compiled.key != request.key() {
            return Err(Error::Invalid("verification key mismatch".into()));
        }
        Ok(compiled)
    }
}

/// Combine caller-supplied result terms with the terms in each credential
/// for [`Answer::release`]. This reads the documents without authenticating them.
pub fn release_vocabulary(
    credentials: &[Credential],
    vocabulary: &[Term],
) -> Result<Vec<Term>, Error> {
    let mut terms = vocabulary.to_vec();
    terms.extend(crate::lexical::vocabulary(
        credentials.iter().map(Credential::quads),
    )?);
    Ok(terms)
}

fn freshness(request: &Request, now: u64) -> Result<(), Error> {
    if now < request.stored().not_before() || now >= request.stored().not_after() {
        return Err(Error::Invalid("request validity window".into()));
    }
    Ok(())
}
fn agreement(request: &Request, commitment: [u8; 32]) -> Result<(), Error> {
    if request
        .stored()
        .requirements()
        .anchor()
        .is_some_and(|anchor| anchor.as_bytes() != &commitment)
    {
        return Err(Error::Invalid("dataset commitment agreement".into()));
    }
    Ok(())
}
fn check_result_bound(request: &Request, result: &Answer) -> Result<(), Error> {
    let count = match result {
        Answer::Select { rows, .. } => rows.len(),
        Answer::Construct { ntriples } => ntriples.lines().count(),
        Answer::Ask(_) => 0,
    };
    if count > request.stored().requirements().resources().released_rows() as usize {
        return Err(Error::Capacity("released result".into()));
    }
    Ok(())
}
fn resource_bounds<S>(request: &Request, presentation: &Presentation<S>) -> Result<(), Error>
where
    for<'a> serde_json::Value: From<&'a S>,
{
    let bounds = request.stored().requirements().resources();
    check_result_bound(request, &presentation.result)?;
    if presentation
        .encoded()?
        .len()
        .saturating_add(request.issuer_evidence_len())
        > bounds.presentation_bytes() as usize
    {
        return Err(Error::Capacity("presentation bytes".into()));
    }
    Ok(())
}
fn infrastructure(error: impl std::fmt::Display) -> Error {
    Error::Infrastructure(error.to_string())
}
fn write(path: PathBuf, bytes: impl AsRef<[u8]>) -> Result<(), Error> {
    fs::create_dir_all(path.parent().unwrap()).map_err(infrastructure)?;
    fs::write(path, bytes).map_err(infrastructure)
}
fn library_files(zk: &Path) -> Result<BTreeMap<String, Vec<u8>>, Error> {
    fn visit(root: &Path, path: &Path, out: &mut BTreeMap<String, Vec<u8>>) -> Result<(), Error> {
        for entry in fs::read_dir(path).map_err(infrastructure)? {
            let entry = entry.map_err(infrastructure)?;
            let path = entry.path();
            let ty = entry.file_type().map_err(infrastructure)?;
            if ty.is_dir() && entry.file_name() != "target" {
                visit(root, &path, out)?;
            } else if ty.is_file()
                && (path.extension().is_some_and(|x| x == "nr")
                    || path.file_name().is_some_and(|x| x == "Nargo.toml"))
            {
                let name = path
                    .strip_prefix(root)
                    .map_err(infrastructure)?
                    .to_str()
                    .ok_or_else(|| Error::Invalid("library path".into()))?
                    .to_owned();
                out.insert(name, fs::read(path).map_err(infrastructure)?);
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    for dir in ["noir-query/core", "compose/compose_core", "dual-leaf-v2"] {
        visit(zk, &zk.join(dir), &mut out)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn released_vocabulary_covers_signed_metadata_and_the_issuer_assertion() {
        use crate::envelope_policy::{PolicyInput, TrustMember};
        use oxrdf::NamedNode;
        let key = sparq_zk::sig::SecretKey::from_seed(19);
        let source = "<urn:credential> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:credential> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n<urn:credential> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n<urn:s> <urn:p> <urn:o> .\n";
        let config = sparq_merkle_suite::configuration(
            sparq_merkle_suite::poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
            &oxrdf::NamedNode::new_unchecked("urn:method"),
            None,
        );
        let data = [Credential {
            credential: sparq_merkle_suite::poseidon::issue(
                source,
                &config,
                &key,
                sparq_merkle_suite::Fr::from(101u64),
            )
            .unwrap(),
            issuer: key.public_key(),
            issuer_index: 0,
            issuer_siblings: vec![],
        }];
        let policy = PolicyInput {
            trust_members: vec![TrustMember {
                issuer: NamedNode::new_unchecked("urn:issuer"),
                verification_method: NamedNode::new_unchecked("urn:method"),
                key: key.public_key(),
            }],
            ..Default::default()
        };
        let dataset =
            crate::credential::assemble_issuer_dataset(&data, &policy.trust_members, [7; 32])
                .unwrap();
        let terms = release_vocabulary(&data, &[]).unwrap();
        for query in [
            "SELECT ?p WHERE {?s ?p ?o}",
            "SELECT ?graph ?p WHERE {GRAPH ?graph {?s ?p ?o}}",
        ] {
            let plan = lower(
                query,
                Bounds {
                    credentials: 1,
                    quads_per_credential: 4,
                    rows_per_table: 5,
                },
            )
            .unwrap();
            let trace = interp::evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
            let answer = Answer::release(&trace.result, &plan, &terms, &SuiteEncoder).unwrap();
            assert_eq!(
                answer.encode_for_plan(&plan).unwrap(),
                trace.witness_result(&plan).unwrap()
            );
        }
    }
}
