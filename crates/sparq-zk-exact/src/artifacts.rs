//! Verifier setup, independent holder compilation and CRS validation.
mod decode;
mod fixed;
mod inputs;
mod matrix;
mod orient;
mod sum;

use crate::{
    admission::Shape, plan::Program, relation::Relation, Condition, Digest, Error, Request,
};
use ark_bn254::{Bn254, Fr, G1Affine, G1Projective as G1, G2Affine, G2Projective as G2};
use ark_ec::{pairing::Pairing, AffineRepr, PrimeGroup};
use ark_ff::{Field, UniformRand, Zero};
use ark_groth16::{
    prepare_verifying_key,
    r1cs_to_qap::{LibsnarkReduction, R1CSToQAP},
    PreparedVerifyingKey, ProvingKey, VerifyingKey,
};
use ark_poly::{EvaluationDomain, GeneralEvaluationDomain as Domain};
#[cfg(test)]
use ark_relations::gr1cs::R1CS_PREDICATE_LABEL;
use ark_relations::gr1cs::{
    ConstraintSynthesizer, ConstraintSystem, ConstraintSystemRef, Matrix, SynthesisMode,
};
#[cfg(test)]
use ark_serialize::CanonicalDeserialize;
use ark_serialize::CanonicalSerialize;
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest as _, Sha256};
use std::sync::{Arc, Mutex, OnceLock};
use zeroize::Zeroizing;

pub(crate) const MAX_ARTIFACT: usize = 128 * 1024 * 1024;

#[cfg(test)]
pub(crate) fn body_decodes() -> usize {
    decode::BODY_DECODES.get()
}

// Compressed BN254: A, B in G1 and G2 and either L or the verification
// key's input vector use 160 bytes per variable, H and the powers use 64
// per domain element. The fixed
// fields include the seven-byte header, length prefixes, verification
// key, tau points and the constant offsets of H, L and the powers.
fn encoded_bytes(
    shape: &Shape,
    inputs: usize,
    variables: usize,
    constraints: usize,
) -> crate::Result<usize> {
    let n = Domain::<Fr>::new(constraints + inputs)
        .ok_or(Error::Capacity)?
        .size();
    let source = shape.program.as_ref().map_or(0, |p| p.source.len());
    // Saturate: a wrapped size on a 32-bit target would pass the limit.
    let fixed = source.saturating_add(479);
    Ok(fixed
        .saturating_add(variables.saturating_mul(160))
        .saturating_add(n.saturating_mul(64)))
}

impl Shape {
    // Compare all public inputs to Relation::template. Structural equality
    // alone allows the request to supply different statement parameters.
    pub(crate) fn same_template(&self, other: &Self) -> bool {
        self == other
            && match (&self.program, &other.program) {
                (Some(a), Some(b)) => a.same_parameters(b),
                (None, None) => true,
                _ => false,
            }
    }
}

// Only cache public dimensions.
pub(crate) fn setup_bytes(shape: Shape) -> crate::Result<usize> {
    thread_local! {
        static SIZES: std::cell::RefCell<Vec<(Shape, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let find = |sizes: &[(Shape, usize)]| {
        let hit = sizes.iter().find(|(s, _)| s.same_template(&shape));
        hit.map(|&(_, bytes)| bytes)
    };
    if let Some(bytes) = SIZES.with_borrow(|sizes| find(sizes)) {
        return Ok(bytes);
    }
    // Synthesis can wait for the pool. This thread may then start another
    // call, so hold no borrow here.
    let bytes = preview_bytes(&shape, &synthesize(shape.clone())?)?;
    // Post-quantum shapes stay only in the caches that `forget_keys` clears.
    if shape.pq {
        return Ok(bytes);
    }
    SIZES.with_borrow_mut(|sizes| {
        if find(sizes).is_none() {
            if sizes.len() == 8 {
                sizes.remove(0);
            }
            sizes.push((shape.clone(), bytes));
        }
    });
    Ok(bytes)
}

pub(crate) struct Template {
    pub matrices: Vec<Matrix<Fr>>,
    /// Instance columns, which come first. Column zero is the constant.
    pub inputs: usize,
    pub variables: usize,
    pub domain: Domain<Fr>,
}

impl Template {
    // Canonical serialization frames every matrix and every sparse row,
    // including its coefficient and column index in the local field.
    pub(crate) fn digest(&self) -> Digest {
        let mut h = Sha256::new_with_prefix(b"sparq/exact-g16/matrices/v2");
        h.update((self.inputs as u64).to_be_bytes());
        h.update((self.variables as u64).to_be_bytes());
        h.update((self.domain.size() as u64).to_be_bytes());
        self.matrices
            .serialize_compressed(&mut h)
            .expect("digest writer");
        h.finalize().into()
    }

    pub(crate) fn check(&self, z: &[Fr]) -> crate::Result<()> {
        if z.len() != self.variables || z.first() != Some(&Fr::from(1)) {
            return Err(Error::Plan);
        }
        let [a, b, c] = self.matrices.as_slice() else {
            return Err(Error::Plan);
        };
        if a.len() != b.len() || a.len() != c.len() {
            return Err(Error::Plan);
        }
        let mut satisfied = true;
        for ((left, right), out) in a.iter().zip(b).zip(c) {
            let dot = |row: &[(Fr, usize)]| row.iter().map(|(v, j)| *v * z[*j]).sum::<Fr>();
            satisfied &= dot(left) * dot(right) == dot(out);
        }
        if satisfied {
            Ok(())
        } else {
            Err(Error::Proof)
        }
    }
}

fn synthesize(shape: Shape) -> crate::Result<ConstraintSystemRef<Fr>> {
    synthesize_in(shape, ConstraintSystem::new_ref())
}

fn synthesize_in(
    shape: Shape,
    cs: ConstraintSystemRef<Fr>,
) -> crate::Result<ConstraintSystemRef<Fr>> {
    // Assignment-only mode omits the rows needed to size the domain.
    cs.set_mode(SynthesisMode::Setup);
    Relation::template(shape).generate_constraints(cs.clone())?;
    // The early dimension checks rely on ordinary inlining. Only the
    // synthetic tests of the finalization helpers install an outliner.
    if cs.should_outline_instances() {
        return Err(Error::Plan);
    }
    Ok(cs)
}

fn system_bytes(shape: &Shape, cs: &ConstraintSystemRef<Fr>) -> crate::Result<usize> {
    let inputs = cs.num_instance_variables();
    encoded_bytes(
        shape,
        inputs,
        cs.num_witness_variables() + inputs,
        cs.num_constraints(),
    )
}

fn preview_bytes(shape: &Shape, cs: &ConstraintSystemRef<Fr>) -> crate::Result<usize> {
    // Inlining expands coefficients without changing either count.
    // Instance outlining can add both witnesses and constraints.
    if cs.should_outline_instances() {
        cs.finalize();
    }
    system_bytes(shape, cs)
}

// Check before expanding ordinary symbolic rows and again against the
// extracted dimensions. An outliner changes the counts, so let arkworks
// finalize such systems before taking either measurement.
fn finalize_checked<T>(
    cs: ConstraintSystemRef<Fr>,
    check: impl Fn(usize, usize, usize) -> crate::Result<T>,
) -> crate::Result<(T, Template)> {
    if cs.should_outline_instances() {
        cs.finalize();
    }
    let inputs = cs.num_instance_variables();
    let variables = cs.num_witness_variables() + inputs;
    let rows = cs.num_constraints();
    check(inputs, variables, rows)?;
    let t = template(cs);
    debug_assert_eq!(
        (inputs, variables, rows),
        (t.inputs, t.variables, t.matrices[0].len())
    );
    Ok((check(t.inputs, t.variables, t.matrices[0].len())?, t))
}

fn finalize_for_generation(
    shape: &Shape,
    cs: ConstraintSystemRef<Fr>,
    limit: usize,
) -> crate::Result<(usize, Template)> {
    finalize_checked(cs, |inputs, variables, rows| {
        let bytes = encoded_bytes(shape, inputs, variables, rows)?;
        if bytes > limit {
            return Err(Error::Capacity);
        }
        Ok(bytes)
    })
}

fn finalize_for_approval(
    cs: ConstraintSystemRef<Fr>,
    inputs: usize,
    variables: usize,
    domain: usize,
) -> crate::Result<Template> {
    let (_, t) = finalize_checked(cs, |local_inputs, local_variables, rows| {
        // Different lengths can have the same compressed total. Check each
        // one independently against the locally synthesized circuit.
        if (local_inputs, local_variables) != (inputs, variables)
            || Domain::<Fr>::new(rows + local_inputs).map(|d| d.size()) != Some(domain)
        {
            return Err(Error::Plan);
        }
        Ok(())
    })?;
    Ok(t)
}

#[cfg(test)]
fn compile(shape: Shape) -> ConstraintSystemRef<Fr> {
    let cs = synthesize(shape).expect("static relation");
    cs.finalize();
    cs
}

fn template(cs: ConstraintSystemRef<Fr>) -> Template {
    let inputs = cs.num_instance_variables();
    let mut t = Template {
        inputs,
        variables: cs.num_witness_variables() + inputs,
        domain: Domain::new(cs.num_constraints() + inputs).expect("bounded domain"),
        matrices: matrix::matrices(&cs),
    };
    drop(cs);
    orient::orient(&mut t);
    t
}

/// Rows, public inputs without the constant, and the resulting domain.
#[cfg(test)]
pub(crate) fn dimensions(shape: Shape) -> (usize, usize, usize) {
    let cs = compile(shape);
    let (rows, inputs) = (cs.num_constraints(), cs.num_instance_variables());
    let domain = Domain::<Fr>::new(rows + inputs).expect("bounded domain");
    (rows, inputs - 1, domain.size())
}

// Independent reference for the raw rows before factor ordering.
#[cfg(test)]
fn extract(cs: ConstraintSystemRef<Fr>) -> Template {
    let inputs = cs.num_instance_variables();
    let domain = Domain::new(cs.num_constraints() + inputs).expect("bounded domain");
    let mut all = cs.to_matrices().expect("R1CS");
    assert_eq!(all.len(), 1);
    let matrices = all.remove(R1CS_PREDICATE_LABEL).expect("R1CS");
    assert_eq!(matrices.len(), 3);
    assert!(matrices.iter().all(|m| m.len() == cs.num_constraints()));
    Template {
        matrices,
        inputs,
        variables: cs.num_witness_variables() + inputs,
        domain,
    }
}

/// Whether the rows of `cs` hold with `words` in place of its first witness values. The system
/// keeps the value of each linear combination, so `is_satisfied` does not see such a change.
#[cfg(test)]
pub(crate) fn holds_with(cs: ConstraintSystemRef<Fr>, words: &[Fr]) -> bool {
    cs.finalize();
    let mut z = cs.instance_assignment().expect("assigned");
    let inputs = z.len();
    z.extend(cs.witness_assignment().expect("assigned"));
    z[inputs..][..words.len()].copy_from_slice(words);
    extract(cs).check(&z).is_ok()
}

// Only locally compiled matrices and the local reduction determine this template.
static BASE_TEMPLATE: OnceLock<Arc<Template>> = OnceLock::new();

// Synthesis can wait for the thread pool, whose threads may want the same
// template. Compile it before entering the cell, and keep the first.
fn base_template() -> crate::Result<Arc<Template>> {
    if let Some(t) = BASE_TEMPLATE.get() {
        return Ok(t.clone());
    }
    let t = Arc::new(template(synthesize(Shape::BASE)?));
    Ok(BASE_TEMPLATE.get_or_init(|| t).clone())
}

#[cfg(test)]
pub(crate) static TEMPLATE: std::sync::LazyLock<Arc<Template>> =
    std::sync::LazyLock::new(|| base_template().expect("fixed test template"));

#[cfg(test)]
thread_local! {
    static LOCAL_SOURCES: std::cell::RefCell<Option<Vec<Option<String>>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn observe_local<T>(run: impl FnOnce() -> T) -> (T, Vec<Option<String>>) {
    assert!(LOCAL_SOURCES.replace(Some(Vec::new())).is_none());
    (run(), LOCAL_SOURCES.take().unwrap())
}

#[cfg(test)]
pub(crate) fn local(shape: Shape) -> Arc<Template> {
    local_template(&shape, None).expect("static relation")
}

// Check historical planner layouts with arkworks' original factor order.
#[cfg(test)]
pub(crate) fn raw_matrix_digest(shape: Shape) -> Digest {
    extract(compile(shape)).digest()
}

/// The matrices of a post-quantum shape and their size under the rule that
/// bounds a setup. The size is checked before the rows are expanded.
pub(crate) fn pq_template(shape: &Shape) -> crate::Result<(usize, Template)> {
    let cs = synthesize(shape.clone())?;
    let sized = finalize_for_generation(shape, cs, MAX_ARTIFACT)?;
    #[cfg(test)]
    LOCAL_SOURCES.with_borrow_mut(|trace| {
        if let Some(sources) = trace {
            sources.push(shape.program.as_ref().map(|p| p.source.clone()));
        }
    });
    Ok(sized)
}

fn local_template(shape: &Shape, key: Option<&ProvingKey<Bn254>>) -> crate::Result<Arc<Template>> {
    // BASE is one fixed process-wide matrix, independent of peer input.
    // For any other shape reuse the checked synthesis for extraction.
    let local = if *shape == Shape::BASE {
        base_template()?
    } else {
        let cs = synthesize(shape.clone())?;
        Arc::new(match key {
            Some(pk) => finalize_for_approval(
                cs,
                pk.vk.gamma_abc_g1.len(),
                pk.a_query.len(),
                pk.h_query.len() + 1,
            )?,
            None => template(cs),
        })
    };
    #[cfg(test)]
    LOCAL_SOURCES.with_borrow_mut(|trace| {
        if let Some(sources) = trace {
            sources.push(shape.program.as_ref().map(|p| p.source.clone()));
        }
    });
    Ok(local)
}

#[derive(Clone, CanonicalSerialize)]
#[cfg_attr(test, derive(CanonicalDeserialize))]
struct Artifact {
    pk: ProvingKey<Bn254>,
    powers: Vec<G1Affine>,
    tau: G2Affine,
    tau_n: G2Affine,
}

/// Generated locally. Only the public artifact has a wire encoding.
pub struct Setup(Artifact, Shape);

// One entry per approval. Only a complete request and matrix digest match
// can reuse this plan. Every other request gets its own admitted plan, even
// when the previous comparison applies. Replace all three fields together
// so concurrent callers never read another request's plan with this key.
struct Validated {
    request: Request,
    matrix: Digest,
    plan: Arc<crate::Plan>,
}

/// Checked holder material cannot be used as a verifier's trust anchor.
#[derive(Clone)]
pub struct Approved {
    // Distinct validated prover artifacts may share a verifier pin.
    pub(crate) artifact_digest: Digest,
    last: Arc<Mutex<Option<Validated>>>,
    #[cfg(test)]
    pub(crate) comparisons: Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) template: Arc<Template>,
    pub(crate) matrix_digest: Digest,
    pub(crate) pk: Arc<ProvingKey<Bn254>>,
    pub(crate) prover: crate::prover::Prover,
    pub(crate) verifier: VerifierKey,
}

impl Approved {
    pub(crate) fn validated(&self, req: &Request) -> crate::Result<Arc<crate::Plan>> {
        {
            let last = self.last.lock().map_err(|_| Error::Refused)?;
            if let Some(entry) = last.as_ref() {
                if entry.request == *req && entry.matrix == self.matrix_digest {
                    return Ok(entry.plan.clone());
                }
            }
        }
        let plan = Arc::new(
            req.admit_for(&self.verifier)
                .map_err(Error::admission_refusal)?,
        );
        // Admission above rechecks the new policy and challenge. Reuse
        // only a matrix comparison for the identical query source, public
        // capacities and complete circuit shape under this approval.
        let shape = req.shape_for(&plan);
        let matched = self
            .last
            .lock()
            .map_err(|_| Error::Refused)?
            .as_ref()
            .is_some_and(|entry| {
                entry.matrix == self.matrix_digest
                    && entry.request.query == req.query
                    && entry.request.max_results == req.max_results
                    && entry.request.shape_for(&entry.plan).same_template(&shape)
            });
        let matrix = self.matrix_digest;
        if !matched {
            #[cfg(test)]
            self.comparisons
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // Prefetch compiled the approved shape locally and checked the
            // artifact against those matrices. Identical synthesis inputs,
            // including source text, justify reuse. Rehash defensively to
            // detect any divergence from the approved digest.
            let template = if shape.same_template(&self.verifier.shape) {
                self.template.clone()
            } else {
                local_template(&shape, None).map_err(|_| Error::Refused)?
            };
            if template.digest() != matrix {
                return Err(Error::Refused);
            }
        }
        *self.last.lock().map_err(|_| Error::Refused)? = Some(Validated {
            request: req.clone(),
            matrix,
            plan: plan.clone(),
        });
        Ok(plan)
    }

    /// Allocated bytes of portable prover tables for this approval,
    /// including its shareable domain transform. Stock arkworks returns zero.
    pub fn prover_table_bytes(&self) -> usize {
        self.prover.bytes(true)
    }

    /// Number of constraints in the independently compiled matrix.
    pub fn constraints(&self) -> usize {
        self.template.matrices[0].len()
    }

    pub fn digest(&self) -> Digest {
        self.verifier.digest()
    }
}

// Charge allocations by capacity, including spare elements and the row
// headers of sparse matrices. No input from the peer sets these weights.
fn vector_bytes<T>(v: &Vec<T>) -> usize {
    v.capacity() * size_of::<T>()
}

struct Entry {
    approved: Approved,
    key_bytes: usize,
    matrix_bytes: usize,
}

impl Entry {
    fn new(approved: Approved) -> Self {
        let p = &approved.pk;
        let prepared = &approved.verifier.prepared;
        let key_bytes = vector_bytes(&p.vk.gamma_abc_g1)
            + vector_bytes(&prepared.vk.gamma_abc_g1)
            + vector_bytes(&prepared.gamma_g2_neg_pc.ell_coeffs)
            + vector_bytes(&prepared.delta_g2_neg_pc.ell_coeffs)
            + approved.verifier.inputs.bytes()
            + vector_bytes(&p.a_query)
            + vector_bytes(&p.b_g1_query)
            + vector_bytes(&p.b_g2_query)
            + vector_bytes(&p.h_query)
            + vector_bytes(&p.l_query);
        let m = &approved.template.matrices;
        let matrix_bytes = vector_bytes(m)
            + m.iter()
                .map(|matrix| vector_bytes(matrix) + matrix.iter().map(vector_bytes).sum::<usize>())
                .sum::<usize>();
        Self {
            approved,
            key_bytes,
            matrix_bytes,
        }
    }

    fn bytes(&self, previous: &[Self]) -> usize {
        let a = &self.approved;
        let same_matrix = previous
            .iter()
            .any(|e| Arc::ptr_eq(&a.template, &e.approved.template));
        let same_transform = previous
            .iter()
            .any(|e| a.prover.shares_transform(&e.approved.prover));
        let matrix = if same_matrix { 0 } else { self.matrix_bytes };
        self.key_bytes + matrix + a.prover.bytes(!same_transform)
    }
}

/// Least recently used eviction. Key on the entire artifact, including
/// the prover queries and auxiliary material, even when the VK is unchanged.
pub struct HolderCache {
    entries: Vec<Entry>,
    capacity: usize,
    byte_limit: usize,
}

impl Default for HolderCache {
    fn default() -> Self {
        Self::with_limits(8, 8 * MAX_ARTIFACT)
    }
}

impl HolderCache {
    /// Limit the number of artifacts only. Zero disables retention.
    pub fn with_capacity(artifacts: usize) -> Self {
        Self::with_limits(artifacts, usize::MAX)
    }

    /// Limit both entry count and retained table bytes. The default cache
    /// retains at most eight entries and one GiB of tables. An approval
    /// larger than the budget is returned without evicting other entries.
    pub fn with_limits(artifacts: usize, bytes: usize) -> Self {
        Self {
            entries: Vec::new(),
            capacity: artifacts,
            byte_limit: bytes,
        }
    }

    /// Allocated bytes of key queries, prepared verifier vectors, local matrices
    /// and prover tables. Shared tables count once. Excludes metadata, requests,
    /// working memory and approvals held only by callers.
    pub fn retained_bytes(&self) -> usize {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, e)| e.bytes(&self.entries[..i]))
            .sum()
    }

    /// Remove a local approval by verifier pin. Outstanding clones remain valid.
    pub fn evict(&mut self, pin: Digest) -> bool {
        let n = self.entries.len();
        self.entries.retain(|e| e.approved.digest() != pin);
        self.entries.len() != n
    }

    /// Approve local bytes before wallet inspection. Supply the VK digest
    /// in X. Call [`crate::service::StoredRequest::check_profile`] first
    /// for a stored request. Use [`crate::service::ReleaseSlot::receive`]
    /// when the peer can choose the artifact or observe retrieval.
    pub fn prefetch(&mut self, pin: Digest, bytes: &[u8]) -> crate::Result<Approved> {
        let digest = artifact_digest(bytes)?;
        if let Some(i) = self
            .entries
            .iter()
            .position(|e| e.approved.artifact_digest == digest)
        {
            if self.entries[i].approved.digest() != pin {
                return Err(Error::Key);
            }
            let entry = self.entries.remove(i);
            let approved = entry.approved.clone();
            self.entries.push(entry);
            return Ok(approved);
        }
        let Setup(artifact, shape) = Setup::decode_with_pin(bytes, Some(pin))?;
        // Check the independently decoded key even after the prefix match.
        if vk_digest(&artifact.pk.vk) != pin {
            return Err(Error::Key);
        }
        // A rotated key can reuse local rows only for identical synthesis
        // inputs. Validate every new artifact against those rows before
        // preparing any key-specific tables or changing the eviction order.
        let template = match self
            .entries
            .iter()
            .find(|e| e.approved.verifier.shape.same_template(&shape))
        {
            Some(entry) => entry.approved.template.clone(),
            None => local_template(&shape, Some(&artifact.pk))?,
        };
        artifact.validate_queries(&template)?;
        let verifier = VerifierKey::new(&artifact, shape)?;
        // Validation and the verifier's size calculation both need the
        // powers. Release them before allocating the prover tables.
        drop(artifact.powers);
        let pk = Arc::new(artifact.pk);
        let cached = self
            .entries
            .iter()
            .find(|e| e.approved.template.domain == template.domain)
            .map(|e| &e.approved.prover);
        let approved = Approved {
            artifact_digest: digest,
            last: Arc::default(),
            #[cfg(test)]
            comparisons: Arc::default(),
            prover: crate::prover::Prover::prepare(&template, &pk, cached)?,
            matrix_digest: template.digest(),
            template,
            verifier,
            pk,
        };
        if self.capacity != 0 && self.byte_limit != 0 {
            let entry = Entry::new(approved.clone());
            if entry.bytes(&[]) <= self.byte_limit {
                self.entries.push(entry);
                while self.entries.len() > self.capacity || self.retained_bytes() > self.byte_limit
                {
                    self.entries.remove(0);
                }
            }
        }
        Ok(approved)
    }
}

fn artifact_digest(bytes: &[u8]) -> crate::Result<Digest> {
    if bytes.len() > MAX_ARTIFACT {
        return Err(Error::Capacity);
    }
    Ok(Sha256::digest(bytes).into())
}

fn vk_digest(vk: &VerifyingKey<Bn254>) -> Digest {
    Sha256::digest(crate::witness::encode(vk)).into()
}

/// A locally owned verification key. No conversion from holder material.
#[derive(Clone)]
pub struct VerifierKey {
    pub(crate) shape: Shape,
    // Locally generated or independently validated. Never take dimensions
    // from unverified header fields or an incoming presentation.
    pub(crate) fixed_setup_bytes: usize,
    pub(crate) prepared: PreparedVerifyingKey<Bn254>,
    // Signed windows of every input point, prepared once per key.
    pub(crate) inputs: Arc<inputs::Table>,
    pub(crate) digest: Digest,
}
impl VerifierKey {
    fn new(artifact: &Artifact, shape: Shape) -> crate::Result<Self> {
        let vk = &artifact.pk.vk;
        // A missing point would leave its input unchecked. The template
        // comparison fixes the count for artifacts that arrive as bytes.
        if vk.gamma_g2.is_zero()
            || vk.gamma_abc_g1.len() < 2
            || vk.gamma_abc_g1[1..].iter().any(|p| p.is_zero())
        {
            return Err(Error::Key);
        }
        Ok(Self {
            // Recompute e(alpha, beta) locally. Never decode prepared pairings.
            fixed_setup_bytes: 7 + artifact.compressed_size(),
            shape,
            prepared: prepare_verifying_key(vk),
            inputs: Arc::new(inputs::Table::new(&vk.gamma_abc_g1[1..])),
            digest: vk_digest(vk),
        })
    }

    /// Explicit owner registration. The full artifact pin must come from the
    /// verifier's private setup records or an exclusively trusted registry.
    pub fn register_own(bytes: &[u8], owner_pin: Digest) -> crate::Result<Self> {
        if artifact_digest(bytes)? != owner_pin {
            return Err(Error::Key);
        }
        let Setup(artifact, shape) = Setup::decode(bytes)?;
        let template = local_template(&shape, Some(&artifact.pk))?;
        artifact.validate_queries(&template)?;
        Self::new(&artifact, shape)
    }

    pub fn digest(&self) -> Digest {
        self.digest
    }

    /// Data conditions pinned by this setup, in canonical order.
    pub fn conditions(&self) -> &[crate::Condition] {
        self.shape.program.as_ref().map_or(&[], |p| &p.conditions)
    }

    // Allocated bytes of the prepared input windows. Registration builds
    // them from the key alone. Their size depends only on the input count.
    #[cfg(test)]
    pub(crate) fn input_table_bytes(&self) -> usize {
        self.inputs.bytes()
    }

    /// The same sum as arkworks' prepared inputs, without the constant.
    pub(crate) fn input_sum(&self, inputs: &[Fr]) -> crate::Result<G1> {
        self.inputs.sum(inputs)
    }
}

impl Setup {
    fn header(&self) -> Vec<u8> {
        // The two low bits select holder binding. Five formerly unused
        // bits pin the list independently rederived from the template.
        let conditions = self
            .1
            .program
            .as_ref()
            .map_or(0, |p| crate::ConditionSet::new(&p.conditions).bits());
        let mut bytes = vec![
            self.1.slots,
            self.1.holder as u8 | ((self.1.pseudonym as u8) << 1) | (conditions << 2),
            self.1.status as u8
                | ((self.1.signed as u8) << 7)
                | ((self.1.linkable as u8) << 1)
                | match self.1.schema {
                    sparq_merkle_suite::columns::WIDE_SCHEMA => 4,
                    sparq_merkle_suite::columns::NUMERIC_SCHEMA => 16,
                    sparq_merkle_suite::columns::INDEXED_SCHEMA => 32,
                    sparq_merkle_suite::columns::TEXT_SCHEMA => 64,
                    sparq_merkle_suite::columns::REFERENCE_SCHEMA => 80,
                    _ => 0,
                }
                | ((self.1.subject as u8) << 3),
        ];
        let (query, limit) = self
            .1
            .program
            .as_ref()
            .map_or(("", 0), |p| (p.source.as_str(), p.limit.max(1)));
        bytes.extend((query.len() as u16).to_be_bytes());
        bytes.extend((limit as u16).to_be_bytes());
        bytes.extend(query.as_bytes());
        bytes
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = self.header();
        bytes.reserve_exact(self.0.compressed_size());
        self.0.serialize_compressed(&mut bytes).expect("vector");
        bytes
    }
    fn decode(bytes: &[u8]) -> crate::Result<Self> {
        Self::decode_with_pin(bytes, None)
    }
    fn decode_with_pin(bytes: &[u8], pin: Option<Digest>) -> crate::Result<Self> {
        let &[slots, binding, flags, ref rest @ ..] = bytes else {
            return Err(Error::Key);
        };
        let holder = binding & 3;
        if holder == 3 {
            return Err(Error::Key);
        }
        let &[a, b, c, d, ref payload @ ..] = rest else {
            return Err(Error::Key);
        };
        let (query, rest) = payload
            .split_at_checked(u16::from_be_bytes([a, b]) as usize)
            .ok_or(Error::Key)?;
        let signed = flags & 128 != 0;
        let status = flags & 1 != 0;
        let schema = match flags & 116 {
            0 => sparq_merkle_suite::columns::SCHEMA,
            4 => sparq_merkle_suite::columns::WIDE_SCHEMA,
            16 => sparq_merkle_suite::columns::NUMERIC_SCHEMA,
            32 => sparq_merkle_suite::columns::INDEXED_SCHEMA,
            64 => sparq_merkle_suite::columns::TEXT_SCHEMA,
            80 => sparq_merkle_suite::columns::REFERENCE_SCHEMA,
            _ => return Err(Error::Key),
        };
        // The header names the lowering, because the size of the whole request
        // decided about it. Admission repeats that decision and compares.
        let compact = crate::ConditionSet::from_bits(binding >> 2).contains(Condition::FewRows);
        let program = if query.is_empty() {
            None
        } else {
            let lower = if compact {
                Program::compile_compact
            } else {
                Program::compile
            };
            Some(Arc::new(lower(
                std::str::from_utf8(query).map_err(|_| Error::Key)?,
                slots,
                u16::from_be_bytes([c, d]).into(),
                schema,
                &mut Default::default(),
            )?))
        };
        if binding >> 2
            != program
                .as_ref()
                .map_or(0, |p| crate::ConditionSet::new(&p.conditions).bits())
        {
            return Err(Error::Key);
        }
        let shape = Shape {
            program,
            schema,
            subject: flags & 8 != 0,
            slots,
            holder: holder == 1,
            pseudonym: holder == 2,
            status,
            signed,
            linkable: flags & 2 != 0,
            pq: false,
        }
        .check()?;
        // Every accepted body round-trips to its canonical bytes, starting
        // with the compressed verifier key. A mismatch can therefore reject
        // a cache miss before any point recovery. A match grants no trust.
        if let Some(expected) = pin {
            let (vk, _) = decode::split_vk(rest)?;
            if Digest::from(Sha256::digest(vk)) != expected {
                return Err(Error::Key);
            }
        }
        let setup = Self(Artifact::decode(rest)?, shape);
        if setup.header() != bytes[..bytes.len() - rest.len()] {
            return Err(Error::Key);
        }
        Ok(setup)
    }
    pub fn verifier(&self) -> crate::Result<VerifierKey> {
        VerifierKey::new(&self.0, self.1.clone())
    }
    pub fn generate() -> crate::Result<Self> {
        Self::generate_shape(Shape::BASE)
    }
    /// Compile the public algebra, page selection, capacities and check flags.
    /// Constants can vary when the structural plan is unchanged.
    pub fn generate_for(req: &Request) -> crate::Result<Self> {
        if req.is_pq() {
            return Err(Error::Plan);
        }
        Self::generate_shape(req.shape_for_generation()?)
    }
    fn generate_shape(shape: Shape) -> crate::Result<Self> {
        let cs = synthesize(shape.clone())?;
        let (bytes, t) = finalize_for_generation(&shape, cs, MAX_ARTIFACT)?;
        let artifact = Artifact::generate(&t)?;
        artifact.check_shape(&t)?;
        if artifact.compressed_size() + 7 + shape.program.as_ref().map_or(0, |p| p.source.len())
            != bytes
        {
            return Err(Error::Plan);
        }
        Ok(Self(artifact, shape))
    }
}

fn random(n: usize) -> Vec<Fr> {
    (0..n)
        .map(|_| {
            let mut bytes = [0u8; 16];
            OsRng.fill_bytes(&mut bytes);
            Fr::from(u128::from_le_bytes(bytes))
        })
        .collect()
}

impl Template {
    // LibsnarkReduction::instance_map_with_evaluation on the same ordered
    // matrices that the holder checks and the prover uses. The constant and
    // each public input get their own A row immediately before padding. These
    // rows keep the input columns independent, including the statement digest
    // that no other row reads, so a proof is bound to all of them.
    fn evaluate(&self, tau: &Fr) -> [Zeroizing<Vec<Fr>>; 3] {
        let basis = Zeroizing::new(self.domain.evaluate_all_lagrange_coefficients(*tau));
        let rows = self.matrices[0].len();
        let mut values = std::array::from_fn(|_| Zeroizing::new(vec![Fr::zero(); self.variables]));
        values[0][..self.inputs].copy_from_slice(&basis[rows..rows + self.inputs]);
        for (matrix, out) in self.matrices.iter().zip(&mut values) {
            for (row, weight) in matrix.iter().zip(&basis[..rows]) {
                for &(coeff, j) in row {
                    out[j] += *weight * coeff;
                }
            }
        }
        values
    }
}

impl Artifact {
    fn generate(t: &Template) -> crate::Result<Self> {
        let d = &t.domain;
        let n = d.size();
        let tau = Zeroizing::new(d.sample_element_outside_domain(&mut OsRng));
        let secrets = Zeroizing::new(std::array::from_fn::<_, 4, _>(|_| Fr::rand(&mut OsRng)));
        let [alpha, beta, gamma, delta] = &*secrets;
        let gi = Zeroizing::new(gamma.inverse().ok_or(Error::Key)?);
        let di = Zeroizing::new(delta.inverse().ok_or(Error::Key)?);
        let [a, b, c] = t.evaluate(&tau);
        let z = Zeroizing::new(d.evaluate_vanishing_polynomial(*tau));
        let abc = Zeroizing::new(
            (0..a.len())
                .map(|j| {
                    (*beta * a[j] + *alpha * b[j] + c[j]) * if j < t.inputs { *gi } else { *di }
                })
                .collect::<Vec<_>>(),
        );
        let powers = Zeroizing::new(
            std::iter::successors(Some(Fr::from(1)), |x| Some(*x * *tau))
                .take(n + 1)
                .collect::<Vec<_>>(),
        );
        let h = Zeroizing::new(LibsnarkReduction::h_query_scalars::<Fr, Domain<Fr>>(
            n - 1,
            *tau,
            *z,
            *di,
        )?);
        let g = G1::generator();
        let q = G2::generator();
        let table = fixed::FixedBase::new(g, n);
        let vk = VerifyingKey {
            alpha_g1: (g * alpha).into(),
            beta_g2: (q * beta).into(),
            gamma_g2: (q * gamma).into(),
            delta_g2: (q * delta).into(),
            gamma_abc_g1: table.batch_mul(&abc[..t.inputs]),
        };
        let pk = ProvingKey {
            vk,
            beta_g1: (g * beta).into(),
            delta_g1: (g * delta).into(),
            a_query: table.batch_mul(&a),
            b_g1_query: table.batch_mul(&b),
            b_g2_query: fixed::FixedBase::new(q, n).batch_mul(&b),
            h_query: table.batch_mul(&h),
            l_query: table.batch_mul(&abc[t.inputs..]),
        };
        Ok(Self {
            pk,
            powers: table.batch_mul(&powers),
            tau: (q * *tau).into(),
            tau_n: (q * powers[n]).into(),
        })
    }

    fn check_shape(&self, t: &Template) -> crate::Result<()> {
        let p = &self.pk;
        let v = &p.vk;
        let g = G1Affine::generator();
        let n = t.domain.size();
        if self.powers.len() != n + 1
            || p.h_query.len() != n - 1
            || p.l_query.len() != t.variables - t.inputs
            || v.gamma_abc_g1.len() != t.inputs
            || p.a_query.len() != t.variables
            || p.b_g1_query.len() != t.variables
            || p.b_g2_query.len() != t.variables
        {
            return Err(Error::Plan);
        }
        if self.powers[0] != g
            || self.powers[1].is_zero()
            || self.powers[n] == g
            || self.tau.is_zero()
            || self.tau_n.is_zero()
            || v.alpha_g1.is_zero()
            || p.beta_g1.is_zero()
            || v.beta_g2.is_zero()
            || v.gamma_g2.is_zero()
            || p.delta_g1.is_zero()
            || v.delta_g2.is_zero()
            || v.gamma_abc_g1[1..].iter().any(|p| p.is_zero())
        {
            return Err(Error::Key);
        }
        Ok(())
    }

    /// Called only after checked, canonical decoding or local generation.
    fn validate_queries(&self, t: &Template) -> crate::Result<()> {
        self.check_shape(t)?;
        let p = &self.pk;
        let v = &p.vk;
        let g = G1Affine::generator();
        let q = G2Affine::generator();
        let n = t.domain.size();
        for (a, b) in [
            (p.beta_g1, v.beta_g2),
            (p.delta_g1, v.delta_g2),
            (self.powers[1], self.tau),
            (self.powers[n], self.tau_n),
        ] {
            if Bn254::pairing(a, q) != Bn254::pairing(g, b) {
                return Err(Error::Key);
            }
        }
        // Every check below is linear in the key, whose points are fixed
        // before any coefficient is drawn. A false equation holds for at most
        // one value of any one of its coefficients, so checks may share them:
        // an invalid key passes no more often than its best false equation.
        let r = random(n);
        let (high, (low, h)) = rayon::join(
            || msm(&self.powers[1..], &r),
            || {
                rayon::join(
                    || msm(&self.powers[..n - 1], &r[..n - 1]),
                    || msm(&p.h_query, &r[..n - 1]),
                )
            },
        );
        let low = low?;
        let all = low + self.powers[n - 1] * r[n - 1];
        if Bn254::pairing(high?, q) != Bn254::pairing(all, self.tau)
            || Bn254::pairing(h?, v.delta_g2) != Bn254::pairing(low, self.tau_n - q)
        {
            return Err(Error::Key);
        }
        // Release each batch before allocating the next. Shadowing a
        // vector would keep its allocation until the end of this scope.
        drop(r);

        // Interpolate the local row sums, including LibsnarkReduction's
        // input-consistency rows. Both provers use this monomial basis.
        let r = random(t.variables);
        let sums = |i: usize| {
            let m = &t.matrices[i];
            let mut values = vec![Fr::zero(); n];
            for (out, row) in values.iter_mut().zip(m) {
                *out = row.iter().map(|&(c, j)| c * r[j]).sum();
            }
            if i == 0 {
                values[m.len()..m.len() + t.inputs].copy_from_slice(&r[..t.inputs])
            }
            values
        };
        let eval = |mut values: Vec<Fr>| {
            t.domain.ifft_in_place(&mut values);
            msm(&self.powers[..n], &values)
        };
        // Both G1 queries against the local rows, joined by one more
        // coefficient.
        let join = random(1)[0];
        let ((a, b1), local) = rayon::join(
            || rayon::join(|| msm(&p.a_query, &r), || msm(&p.b_g1_query, &r)),
            || {
                let (mut left, right) = rayon::join(|| sums(0), || sums(1));
                for (x, y) in left.iter_mut().zip(right) {
                    *x += join * y;
                }
                eval(left)
            },
        );
        let (a, b1) = (a?, b1?);
        if a + b1 * join != local? {
            return Err(Error::Plan);
        }
        #[cfg(test)]
        sum::LAST_BATCH_TERMS.set(0);
        let l = msm(&p.l_query, &r[t.inputs..])?;
        // Capture this sum before any of the right-hand sums run.
        #[cfg(test)]
        sum::L_BATCH_TERMS.set(sum::LAST_BATCH_TERMS.get());
        let inputs = msm(&v.gamma_abc_g1, &r[..t.inputs])?;
        let (b2, c) = rayon::join(|| sum::checked(&p.b_g2_query, &r), || eval(sums(2)));
        let b2 = b2?;
        // Every variable has its own coefficient, so one equation covers the
        // private and the public ones with their separate divisors.
        if Bn254::pairing(b1, q) != Bn254::pairing(g, b2)
            || Bn254::pairing(l, v.delta_g2) + Bn254::pairing(inputs, v.gamma_g2)
                != Bn254::pairing(a, v.beta_g2)
                    + Bn254::pairing(v.alpha_g1, b2)
                    + Bn254::pairing(c?, q)
        {
            return Err(Error::Key);
        }
        Ok(())
    }
}

fn msm(points: &[G1Affine], r: &[Fr]) -> crate::Result<G1> {
    sum::checked(points, r)
}

#[cfg(test)]
mod tests {
    mod mutations;
    mod rotation;

    use super::*;
    use crate::witness::encode;
    use ark_relations::lc;

    #[test]
    fn template_identity_includes_source_and_parameters() {
        let shape = |query: &str| {
            let mut r = crate::tests::request([1; 32]);
            r.query = format!("PREFIX : <urn:payments:> {query}");
            r.max_results = 256;
            r.max_bytes = 1 << 20;
            r.shape_for_generation().unwrap()
        };
        let query = "SELECT ?v { ?s :amount ?v FILTER(?v > 5) }";
        let a = shape(query);
        assert!(a.same_template(&shape(query)));
        let spelling = shape(&format!("{query} # comment"));
        assert_eq!(a, spelling);
        assert!(!a.same_template(&spelling));
        for q in [
            "SELECT ?v { ?s :amount ?v FILTER(?v > 6) }",
            "SELECT ?w { ?s :amount ?w FILTER(?w > 5) }",
        ] {
            let mut b = shape(q);
            assert_eq!(a, b);
            // Even inconsistent metadata claiming the same source cannot
            // hide a different compiled literal or output variable.
            Arc::make_mut(b.program.as_mut().unwrap()).source =
                a.program.as_ref().unwrap().source.clone();
            assert!(!a.same_template(&b));
        }
        for changed in [
            Shape {
                slots: 2,
                ..a.clone()
            },
            Shape {
                holder: true,
                ..a.clone()
            },
            Shape {
                status: true,
                ..a.clone()
            },
            Shape {
                subject: true,
                ..a.clone()
            },
            Shape {
                linkable: true,
                ..a.clone()
            },
            Shape {
                schema: 0,
                ..a.clone()
            },
        ] {
            assert!(!a.same_template(&changed));
        }
    }

    // A nested linear combination makes the cost of premature inlining
    // observable without depending on allocator statistics or wall time.
    fn sizing_system(rows: usize) -> (ConstraintSystemRef<Fr>, ark_relations::gr1cs::Variable) {
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Setup);
        let y = cs.new_input_variable(|| Ok(Fr::from(4))).unwrap();
        let x = cs.new_witness_variable(|| Ok(Fr::from(2))).unwrap();
        let inner = cs.new_lc(|| lc!() + x + y).unwrap();
        let outer = cs.new_lc(|| lc!() + inner + x).unwrap();
        for _ in 0..rows {
            cs.enforce_r1cs_constraint(|| lc!() + outer, || lc!() + x, || lc!() + y)
                .unwrap();
        }
        (cs, outer)
    }

    #[test]
    fn preview_keeps_symbolic_rows_and_matches_final_domains() {
        for rows in [5, 6, 7, 13, 14, 15] {
            let (cs, outer) = sizing_system(rows);
            let nested = || cs.get_lc(outer).unwrap().iter().any(|(_, v)| v.is_lc());
            assert!(nested());
            let preview = preview_bytes(&Shape::BASE, &cs).unwrap();
            assert!(nested());
            cs.finalize();
            assert!(!nested());
            let t = extract(cs);
            assert_eq!(t.matrices[0].len(), rows);
            assert_eq!(t.variables, 3);
            assert_eq!(t.domain.size(), (rows + 2).next_power_of_two());
            assert_eq!(preview, 479 + 160 * t.variables + 64 * t.domain.size());
        }
    }

    fn reference_template(cs: ConstraintSystemRef<Fr>) -> Template {
        cs.finalize();
        let mut t = extract(cs);
        orient::orient(&mut t);
        t
    }

    fn install_outliner(cs: &ConstraintSystemRef<Fr>) {
        use ark_relations::gr1cs::instance_outliner::{outline_r1cs, InstanceOutliner};
        cs.set_instance_outliner(InstanceOutliner {
            pred_label: R1CS_PREDICATE_LABEL.into(),
            func: std::rc::Rc::new(outline_r1cs),
        });
        assert!(cs.should_outline_instances());
    }

    fn outlined_system() -> ConstraintSystemRef<Fr> {
        let (cs, _) = sizing_system(6);
        install_outliner(&cs);
        cs
    }

    #[test]
    fn synthesis_rejects_outlining_before_extraction() {
        let cs = ConstraintSystem::new_ref();
        install_outliner(&cs);
        let before = matrix::EXTRACTIONS.get();
        assert_eq!(
            synthesize_in(Shape::BASE, cs.clone()).err(),
            Some(Error::Plan)
        );
        assert!(cs.num_constraints() > 0);
        assert_eq!(matrix::EXTRACTIONS.get(), before);
    }

    #[test]
    fn preview_includes_outlined_witnesses_and_rows() {
        let cs = outlined_system();
        let preview = preview_bytes(&Shape::BASE, &cs).unwrap();
        let t = extract(cs.clone());
        // Six constraints plus the two input rows exactly fill the smaller
        // domain. Outlining adds two rows and two witness columns.
        assert_eq!(
            (t.variables, t.matrices[0].len(), t.domain.size()),
            (5, 8, 16)
        );
        assert_eq!(preview, 479 + 160 * 5 + 64 * 16);
        let check = |limit| {
            finalize_for_generation(&Shape::BASE, outlined_system(), limit).map(|(bytes, t)| {
                assert_eq!(t.matrices, reference_template(cs.clone()).matrices);
                bytes
            })
        };
        assert_eq!(check(preview - 1), Err(Error::Capacity));
        assert_eq!(check(preview), Ok(preview));
    }

    #[test]
    fn generation_refuses_before_inlining_but_finalizes_at_the_limit() {
        let (cs, outer) = sizing_system(7);
        let bytes = 479 + 160 * 3 + 64 * 16;
        let check = |limit| finalize_for_generation(&Shape::BASE, cs.clone(), limit);
        let before = matrix::EXTRACTIONS.get();
        assert_eq!(check(bytes - 1).err(), Some(Error::Capacity));
        assert_eq!(matrix::EXTRACTIONS.get(), before);
        assert!(cs.get_lc(outer).unwrap().iter().any(|(_, v)| v.is_lc()));
        let (actual, t) = check(bytes).unwrap();
        assert_eq!(matrix::EXTRACTIONS.get(), before + 1);
        assert_eq!(actual, bytes);
        assert_eq!(t.matrices, reference_template(cs).matrices);
        assert_eq!(t.variables, 3);
        assert_eq!(t.matrices[0].len(), 7);
    }

    #[test]
    fn approval_checks_every_dimension_before_inlining() {
        let (cs, outer) = sizing_system(31);
        let nested = || cs.get_lc(outer).unwrap().iter().any(|(_, v)| v.is_lc());
        // Both systems have at least one row. The second exchanges
        // 60 domain elements for 24 variables at the same byte cost.
        assert_eq!(
            system_bytes(&Shape::BASE, &cs).unwrap(),
            encoded_bytes(&Shape::BASE, 2, 27, 1).unwrap()
        );
        let before = matrix::EXTRACTIONS.get();
        for (inputs, variables, domain) in
            [(2, 4, 64), (2, 3, 32), (2, 27, 4), (1, 3, 64), (3, 3, 64)]
        {
            assert_eq!(
                finalize_for_approval(cs.clone(), inputs, variables, domain).err(),
                Some(Error::Plan)
            );
            assert!(nested());
        }
        assert_eq!(matrix::EXTRACTIONS.get(), before);
        let t = finalize_for_approval(cs.clone(), 2, 3, 64).unwrap();
        assert_eq!(matrix::EXTRACTIONS.get(), before + 1);
        assert_eq!(t.matrices, reference_template(cs).matrices);
        assert_eq!(
            finalize_for_approval(outlined_system(), 2, 3, 8).err(),
            Some(Error::Plan)
        );
        let outlined = finalize_for_approval(outlined_system(), 2, 5, 16).unwrap();
        assert_eq!((outlined.variables, outlined.matrices[0].len()), (5, 8));
    }

    #[test]
    fn small_artifact_with_a_different_program_stops_before_extraction() {
        let query = "ASK { ?s <urn:payments:amount> ?v }";
        let program =
            crate::plan::Program::compile(query, 1, 1, Shape::BASE.schema, &mut Default::default())
                .unwrap();
        let (key, _) = fixture();
        let pin = vk_digest(&key.pk.vk);
        let setup = Setup(
            key,
            Shape {
                program: Some(Arc::new(program)),
                ..Shape::BASE
            },
        );
        let bytes = setup.encode();
        let digest = artifact_digest(&bytes).unwrap();
        let mut cache = HolderCache::default();
        let before = body_decodes();
        let extractions = matrix::EXTRACTIONS.get();
        let (_, compiled) = observe_local(|| {
            assert_eq!(cache.prefetch(pin, &bytes).err(), Some(Error::Plan));
            assert_eq!(
                VerifierKey::register_own(&bytes, digest).err(),
                Some(Error::Plan)
            );
        });
        assert_eq!(body_decodes() - before, 2);
        assert!(compiled.is_empty());
        assert_eq!(matrix::EXTRACTIONS.get(), extractions);
        assert!(!cache.evict(pin));
    }

    #[test]
    fn setup_domain_rounding_crosses_the_budget() {
        let before = encoded_bytes(&Shape::BASE, 2, 500_000, (1 << 19) - 2).unwrap();
        let after = encoded_bytes(&Shape::BASE, 2, 500_000, (1 << 19) - 1).unwrap();
        assert_eq!(after - before, 64 * (1 << 19));
        assert!(before <= MAX_ARTIFACT && after > MAX_ARTIFACT);
    }

    // Use the production generator and checker on a small matrix so every
    // index of every vector can be checked independently.
    pub(super) fn fixture() -> (Artifact, Template) {
        let cs = ConstraintSystem::new_ref();
        cs.set_mode(SynthesisMode::Setup);
        let x = cs.new_witness_variable(|| Ok(Fr::from(2))).unwrap();
        let y = cs.new_witness_variable(|| Ok(Fr::from(3))).unwrap();
        let out = cs.new_input_variable(|| Ok(Fr::from(6))).unwrap();
        cs.enforce_r1cs_constraint(|| lc!() + x, || lc!() + y, || lc!() + out)
            .unwrap();
        cs.finalize();
        let t = template(cs);
        let key = Artifact::generate(&t).unwrap();
        (key, t)
    }

    #[test]
    fn local_coefficients_and_assignment() {
        let (_, mut t) = fixture();
        let z = [1, 6, 2, 3].map(Fr::from);
        t.check(&z).unwrap();
        for j in 0..z.len() {
            let mut other = z;
            other[j] += Fr::from(1);
            assert!(t.check(&other).is_err());
        }
        assert!(t.check(&z[1..]).is_err());
        let original = t.digest();
        for j in 0..3 {
            t.matrices[j][0][0].0 += Fr::from(1);
            assert_ne!(original, t.digest());
            assert!(t.check(&z).is_err());
            t.matrices[j][0][0].0 -= Fr::from(1);
        }
        assert_eq!(original, t.digest());
    }

    #[test]
    fn every_extended_key_element() {
        let (key, mut t) = fixture();
        key.validate_queries(&t).unwrap();
        let local_error = |a: &Artifact, expected| {
            let bytes = Setup(a.clone(), Shape::BASE).encode();
            let owner = artifact_digest(&bytes).unwrap();
            let pin = vk_digest(&a.pk.vk);
            assert_eq!(
                VerifierKey::register_own(&bytes, owner).err(),
                Some(expected)
            );
            assert_eq!(
                HolderCache::default().prefetch(pin, &bytes).err(),
                Some(expected)
            );
        };
        // The fixture has consistent dimensions but a smaller matrix
        // than the full template for the same header.
        local_error(&key, Error::Plan);
        let reject = |changed: Artifact| {
            let bytes = encode(&changed);
            let decoded = Artifact::decode(&bytes).unwrap();
            let stock = Artifact::deserialize_compressed(&bytes[..]).unwrap();
            assert_eq!(encode(&decoded), encode(&stock));
            assert!(decoded.validate_queries(&t).is_err());
        };
        macro_rules! perturb {
            ($group:ty, $($field:ident).+ $([$index:expr])?) => {{
                let p = key.$($field).+$([$index])?;
                let replace = |point| {
                    let mut changed = key.clone();
                    changed.$($field).+$([$index])? = point;
                    reject(changed);
                };
                replace((p + <$group>::generator()).into());
                if !p.is_zero() {
                    replace(-p);
                    replace(<$group>::zero());
                }
            }};
        }
        perturb!(G1Affine, pk.vk.alpha_g1);
        perturb!(G1Affine, pk.beta_g1);
        perturb!(G1Affine, pk.delta_g1);
        perturb!(G2Affine, pk.vk.beta_g2);
        perturb!(G2Affine, pk.vk.gamma_g2);
        perturb!(G2Affine, pk.vk.delta_g2);
        perturb!(G2Affine, tau);
        perturb!(G2Affine, tau_n);
        macro_rules! vector {
            ($group:ty, $($field:ident).+ ) => {{
                for i in 0..key.$($field).+.len() {
                    perturb!($group, $($field).+[i]);
                }
                let mut short = key.clone();
                short.$($field).+.pop();
                let mut long = key.clone();
                long.$($field).+.push(<$group>::zero());
                for changed in [short, long] {
                    let bytes = encode(&changed);
                    assert!(Artifact::deserialize_compressed(&bytes[..]).is_ok());
                    assert!(matches!(Artifact::decode(&bytes), Err(Error::Key)));
                    local_error(&changed, Error::Key);
                    assert_eq!(changed.validate_queries(&t), Err(Error::Plan));
                }
            }};
        }
        vector!(G1Affine, powers);
        vector!(G1Affine, pk.vk.gamma_abc_g1);
        vector!(G1Affine, pk.a_query);
        vector!(G1Affine, pk.b_g1_query);
        vector!(G2Affine, pk.b_g2_query);
        vector!(G1Affine, pk.l_query);
        vector!(G1Affine, pk.h_query);
        t.matrices[0][0][0].0 += Fr::from(1);
        assert_eq!(key.validate_queries(&t), Err(Error::Plan));
    }

    #[test]
    fn production_key_perturbations() {
        let key = Setup::generate().unwrap().0;
        key.validate_queries(&TEMPLATE).unwrap();
        macro_rules! change {
            ($group:ty, $($field:ident).+ $([$index:expr])?) => {{
                let mut changed = key.clone();
                let p = &mut changed.$($field).+$([$index])?;
                *p = (*p + <$group>::generator()).into();
                assert!(changed.validate_queries(&TEMPLATE).is_err(), stringify!($($field).+$([$index])?));
            }};
        }
        change!(G1Affine, pk.vk.alpha_g1);
        change!(G1Affine, pk.beta_g1);
        change!(G2Affine, pk.vk.beta_g2);
        change!(G2Affine, pk.vk.gamma_g2);
        change!(G1Affine, pk.delta_g1);
        change!(G2Affine, pk.vk.delta_g2);
        change!(G1Affine, pk.vk.gamma_abc_g1[0]);
        change!(G1Affine, pk.vk.gamma_abc_g1[1]);
        change!(G1Affine, powers[1]);
        change!(G1Affine, powers[TEMPLATE.domain.size()]);
        change!(G2Affine, tau);
        change!(G2Affine, tau_n);
        macro_rules! sample {
            ($group:ty, $query:ident) => {{
                let n = key.pk.$query.len();
                for i in [0, n / 2, n - 1] {
                    change!($group, pk.$query[i]);
                }
            }};
        }
        sample!(G1Affine, a_query);
        sample!(G1Affine, b_g1_query);
        sample!(G2Affine, b_g2_query);
        sample!(G1Affine, l_query);
        sample!(G1Affine, h_query);
        let mut short = key.clone();
        short.pk.h_query.pop();
        assert_eq!(short.validate_queries(&TEMPLATE), Err(Error::Plan));
        let mut swapped = key;
        assert_ne!(swapped.pk.l_query[3], swapped.pk.l_query[4]);
        swapped.pk.l_query.swap(3, 4);
        assert_eq!(swapped.validate_queries(&TEMPLATE), Err(Error::Key));
    }

    #[test]
    fn canonical_key_and_owner_sanity() {
        use ark_bn254::Fq2;
        let (key, t) = fixture();
        let mut bytes = encode(&key);
        let decoded = Artifact::decode(&bytes).unwrap();
        let stock = Artifact::deserialize_compressed(&bytes[..]).unwrap();
        assert_eq!(encode(&decoded), encode(&stock));
        let setup = Setup(key.clone(), Shape::BASE);
        let mut framed = vec![1, 0, 0, 0, 0, 0, 0];
        framed.extend_from_slice(&bytes);
        assert_eq!(setup.encode(), framed);
        assert_eq!(Setup::decode(&framed).unwrap().encode(), framed);
        framed[6] = 1;
        assert!(Setup::decode(&framed).is_err());
        let mut offset = key.pk.vk.compressed_size() + 2 * G1Affine::generator().compressed_size();
        for len in [
            key.pk.a_query.compressed_size(),
            key.pk.b_g1_query.compressed_size(),
            key.pk.b_g2_query.compressed_size(),
            key.pk.h_query.compressed_size(),
            key.pk.l_query.compressed_size(),
            key.powers.compressed_size(),
        ] {
            let mut invalid = bytes.clone();
            invalid[offset..offset + 8].copy_from_slice(&u64::MAX.to_le_bytes());
            assert!(Artifact::decode(&invalid).is_err());
            assert!(Artifact::decode(&bytes[..offset + len - 1]).is_err());
            offset += len;
        }
        let mut padded = key.clone();
        padded.pk.a_query[0] = G1Affine::zero();
        let mut bad = encode(&padded);
        let start = key.pk.vk.compressed_size() + 2 * G1Affine::generator().compressed_size() + 8;
        bad[start] = 1;
        assert!(Artifact::decode(&bad).is_err());
        bytes.push(0);
        assert!(Artifact::decode(&bytes).is_err());
        let mut bad = encode(&key);
        bad[..32].fill(255);
        assert!(Artifact::decode(&bad).is_err());
        let non_member = (1u64..)
            .filter_map(|x| G2Affine::get_point_from_x_unchecked(Fq2::from(x), false))
            .find(|p| !p.is_in_correct_subgroup_assuming_on_curve())
            .unwrap();
        for set in [
            |a: &mut Artifact, p| a.tau = p,
            |a: &mut Artifact, p| a.tau_n = p,
            |a: &mut Artifact, p| a.pk.vk.beta_g2 = p,
            |a: &mut Artifact, p| a.pk.vk.gamma_g2 = p,
            |a: &mut Artifact, p| a.pk.vk.delta_g2 = p,
            |a: &mut Artifact, p| a.pk.b_g2_query[1] = p,
        ] {
            let mut bad = key.clone();
            set(&mut bad, non_member);
            assert!(Artifact::decode(&encode(&bad)).is_err());
        }
        for clear in [
            |a: &mut Artifact| a.pk.vk.gamma_abc_g1[1] = Default::default(),
            |a: &mut Artifact| a.pk.vk.gamma_g2 = Default::default(),
        ] {
            let mut bad = key.clone();
            clear(&mut bad);
            assert!(VerifierKey::new(&bad, Shape::BASE).is_err());
            assert_eq!(bad.check_shape(&t), Err(Error::Key));
        }
        for clear in [
            |a: &mut Artifact| a.pk.vk.alpha_g1 = Default::default(),
            |a: &mut Artifact| a.pk.beta_g1 = Default::default(),
            |a: &mut Artifact| a.pk.delta_g1 = Default::default(),
            |a: &mut Artifact| a.pk.vk.beta_g2 = Default::default(),
            |a: &mut Artifact| a.pk.vk.delta_g2 = Default::default(),
            |a: &mut Artifact| a.powers[1] = Default::default(),
            |a: &mut Artifact| a.tau = Default::default(),
            |a: &mut Artifact| a.tau_n = Default::default(),
        ] {
            let mut bad = key.clone();
            clear(&mut bad);
            assert_eq!(bad.check_shape(&t), Err(Error::Key));
        }
    }

    #[test]
    fn owner_registration_and_witness_independent_prefetch() {
        use crate::tests::{imported, request};
        let mut setup = Setup::generate().unwrap();
        let bytes = setup.encode();
        let owner = setup.verifier().unwrap();
        let pin = owner.digest();
        let record = artifact_digest(&bytes).unwrap();
        assert!(VerifierKey::register_own(&bytes, [0; 32]).is_err());
        let restored = VerifierKey::register_own(&bytes, record).unwrap();
        assert_eq!(restored.digest(), pin);
        assert_eq!(
            restored.prepared.alpha_g1_beta_g2,
            Bn254::pairing(setup.0.pk.vk.alpha_g1, setup.0.pk.vk.beta_g2).0
        );
        let mut cache = HolderCache::default();
        let key = cache.prefetch(pin, &bytes).unwrap();
        assert!(!cache.evict([0; 32]));
        assert!(cache.evict(pin));
        assert!(!cache.evict(pin));
        assert_eq!(key.digest(), pin);
        assert_eq!(key.artifact_digest, <Digest>::from(Sha256::digest(&bytes)));
        let replacement = cache.prefetch(pin, &bytes).unwrap();
        assert_eq!(replacement.digest(), pin);
        assert!(!Arc::ptr_eq(&key.pk, &replacement.pk));
        // Different owners of the same shape can coexist. A hit refreshes
        // only that artifact. A wrong pin must not change the eviction order.
        let other = Setup::generate().unwrap();
        let other_pin = other.verifier().unwrap().digest();
        let mut lru = HolderCache::with_capacity(2);
        let first = lru.prefetch(pin, &bytes).unwrap();
        // Compute the boundary independently using the retained clone.
        // Prepared G2 lines each own three quadratic extension elements.
        let stored = &lru.entries[0].approved;
        let pk = &stored.pk;
        let v = &stored.verifier.prepared;
        let g1 = pk.a_query.capacity()
            + pk.b_g1_query.capacity()
            + pk.h_query.capacity()
            + pk.l_query.capacity()
            + pk.vk.gamma_abc_g1.capacity()
            + v.vk.gamma_abc_g1.capacity();
        let lines =
            v.gamma_g2_neg_pc.ell_coeffs.capacity() + v.delta_g2_neg_pc.ell_coeffs.capacity();
        assert!(lines > 0);
        let m = &stored.template.matrices;
        let one = g1 * size_of::<G1Affine>()
            + pk.b_g2_query.capacity() * size_of::<G2Affine>()
            + lines * size_of::<[ark_bn254::Fq2; 3]>()
            + m.capacity() * size_of::<Matrix<Fr>>()
            + m.iter().map(Vec::capacity).sum::<usize>() * size_of::<Vec<(Fr, usize)>>()
            + m.iter().flatten().map(Vec::capacity).sum::<usize>() * size_of::<(Fr, usize)>()
            + first.prover_table_bytes()
            + stored.verifier.input_table_bytes();
        // One window table per input point, each point charged once.
        let inputs = pk.vk.gamma_abc_g1.len() - 1;
        let table = stored.verifier.input_table_bytes();
        assert!(
            table >= inputs * size_of::<G1Affine>() && table <= 64 * inputs * size_of::<G1Affine>()
        );
        assert_eq!(lru.retained_bytes(), one);
        assert_eq!(
            first.prover_table_bytes() != 0,
            cfg!(feature = "fast-prover")
        );
        let second = lru.prefetch(other_pin, &other.encode()).unwrap();
        assert_eq!(
            first.prover.shares_transform(&second.prover),
            cfg!(feature = "fast-prover")
        );
        assert!(!Arc::ptr_eq(&first.pk, &second.pk));
        assert_eq!(
            lru.retained_bytes(),
            one + lru.entries[1].key_bytes + second.prover.bytes(false)
        );
        let two = lru.retained_bytes();
        let second_alone = lru.entries[1].bytes(&[]);
        assert!(Arc::ptr_eq(
            &first.pk,
            &lru.prefetch(pin, &bytes).unwrap().pk
        ));
        assert_eq!(lru.retained_bytes(), two);
        assert_eq!(lru.prefetch(pin, &other.encode()).err(), Some(Error::Key));
        let third = Setup::generate().unwrap();
        let third_pin = third.verifier().unwrap().digest();
        let third_bytes = third.encode();
        let digests = |cache: &HolderCache| {
            cache
                .entries
                .iter()
                .map(|e| e.approved.artifact_digest)
                .collect::<Vec<_>>()
        };
        let before = digests(&lru);
        decode::BODY_DECODES.set(0);
        assert!(matches!(lru.prefetch(pin, &third_bytes), Err(Error::Key)));
        assert_eq!(decode::BODY_DECODES.get(), 0);
        assert_eq!(digests(&lru), before);
        assert_eq!(lru.retained_bytes(), two);
        lru.prefetch(third_pin, &third_bytes).unwrap();
        assert_eq!(decode::BODY_DECODES.get(), 1);
        assert!(!lru.evict(other_pin));
        assert!(lru.evict(third_pin));
        assert!(lru.evict(pin));
        assert_eq!(lru.retained_bytes(), 0);
        // Count alone permits both. The byte budget evicts the older key
        // and still charges shared buffers retained by the new approval.
        let mut limited = HolderCache::with_limits(2, two - 1);
        let previous = limited.prefetch(pin, &bytes).unwrap();
        let next = limited.prefetch(other_pin, &other.encode()).unwrap();
        assert!(!limited.evict(pin));
        assert_eq!(limited.retained_bytes(), second_alone);
        assert!(limited.evict(other_pin));
        assert_eq!(limited.retained_bytes(), 0);
        assert_eq!(previous.digest(), pin);
        assert_eq!(next.digest(), other_pin);
        for limit in [0, one - 1, one] {
            let mut c = HolderCache::with_limits(1, limit);
            assert_eq!(c.prefetch(pin, &bytes).unwrap().digest(), pin);
            assert_eq!(c.retained_bytes(), if limit < one { 0 } else { one });
            assert_eq!(c.evict(pin), limit == one);
        }
        let mut once = HolderCache::with_capacity(0);
        assert_eq!(once.prefetch(pin, &bytes).unwrap().digest(), pin);
        assert!(!once.evict(pin));
        let req = request(pin);
        assert_eq!(req.check_fields(pin), Ok(()));
        assert_eq!(req.check_fields(other_pin), Err(Error::Key));
        assert!(matches!(req.admit(other_pin), Err(Error::Key)));
        let plan = req.admit(pin).unwrap();
        let assignment = |dates: &[&str]| {
            Relation::prepare(&req, &plan, &imported(1, dates, false))
                .unwrap()
                .assignment()
                .unwrap()
        };
        let empty = assignment(&[]);
        let dated = assignment(&["2009-05-23"]);
        let i = empty[2..]
            .iter()
            .zip(&dated[2..])
            .position(|(a, b)| a.is_zero() && !b.is_zero())
            .unwrap();
        let point = &mut setup.0.pk.l_query[i];
        *point = (*point + G1Affine::generator()).into();
        // Ensure this canonical but inconsistent query reaches the
        // batched validation path with the same verifier pin.
        assert!(setup.0.pk.l_query.iter().filter(|p| !p.is_zero()).count() >= 1 << 13);
        let changed = setup.encode();
        assert_eq!(setup.verifier().unwrap().digest(), pin);
        sum::L_BATCH_TERMS.set(0);
        assert!(matches!(cache.prefetch(pin, &changed), Err(Error::Key)));
        assert!(sum::L_BATCH_TERMS.get() >= 1 << 13);
        assert!(Arc::ptr_eq(
            &replacement.pk,
            &cache.prefetch(pin, &bytes).unwrap().pk
        ));
        assert!(VerifierKey::register_own(&changed, record).is_err());
        let c = imported(1, &[], false);
        restored
            .verify(
                &req,
                &key.prove(&req, &req.domain, &[c], |_| Some(0), |_, _| true)
                    .unwrap(),
            )
            .unwrap();
    }
}
