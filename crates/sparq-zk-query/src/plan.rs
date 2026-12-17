//! Typed, bounded algebra. The shape encoding excludes parameter values and variable names,
//! but includes every property of a parameter that the generator reads (its [`ConstantClass`])
//! and the [`GenerationMode`], so the plan hash names exactly one program.

use crate::capacity::{Bounds, Capacity, OpeningProfile};
use oxrdf::Term;

pub type Var = u32;
pub type NodeId = u32;
pub type ParameterId = u32;

/// Constant membership-list capacity; its active length is a public parameter.
pub const IN_CAPACITY: usize = 16;

/// An occurrence of a public term constant, or a variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    Variable(Var),
    Parameter(ParameterId),
}

/// Supported value comparisons; equality follows value semantics, joins use identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare {
    Equal,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

/// Initial expression contract. Evaluation has an explicit error lane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Term(Slot),
    Compare(Compare, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    In(Box<Expr>, Vec<Expr>),
    InList {
        value: Box<Expr>,
        start: ParameterId,
        count: ParameterId,
    },
}

impl Expr {
    pub(crate) fn visit_variables(&self, visit: &mut impl FnMut(Var)) {
        match self {
            Self::Term(Slot::Variable(v)) => visit(*v),
            Self::Term(Slot::Parameter(_)) => (),
            Self::Compare(_, a, b) | Self::And(a, b) | Self::Or(a, b) => {
                a.visit_variables(visit);
                b.visit_variables(visit);
            }
            Self::Not(a) | Self::InList { value: a, .. } => a.visit_variables(visit),
            Self::In(a, list) => {
                a.visit_variables(visit);
                for b in list {
                    b.visit_variables(visit);
                }
            }
        }
    }
}

/// The datatype family the generator reads from a public term constant in an expression.
/// Two constants of one class generate the same program; this is the only parameter
/// property in the hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstantClass {
    NonLiteral = 0,
    /// `xsd:integer` or `xsd:decimal`.
    Numeric = 1,
    Date = 2,
    DateTime = 3,
    Boolean = 4,
    /// `xsd:string` without a language tag.
    String = 5,
    /// Any other literal, including language-tagged strings.
    OtherLiteral = 6,
}

impl ConstantClass {
    pub fn of(term: &Term) -> Self {
        let Term::Literal(l) = term else {
            return Self::NonLiteral;
        };
        if l.language().is_some() {
            return Self::OtherLiteral;
        }
        match l
            .datatype()
            .as_str()
            .strip_prefix("http://www.w3.org/2001/XMLSchema#")
        {
            Some("integer" | "decimal") => Self::Numeric,
            Some("date") => Self::Date,
            Some("dateTime") => Self::DateTime,
            Some("boolean") => Self::Boolean,
            Some("string") => Self::String,
            _ => Self::OtherLiteral,
        }
    }
}

/// The class byte an expression occurrence of parameter `p` encodes.
pub(crate) fn class_byte(parameters: &[Parameter], p: ParameterId) -> u8 {
    match parameters.get(p as usize) {
        Some(Parameter::Term(t)) => ConstantClass::of(t) as u8,
        _ => u8::MAX,
    }
}

/// Which program the generator emits for a plan. Each mode hashes differently, so one
/// hash never names two programs. Production preparation uses `CanonicalEnvelope`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerationMode {
    /// Operator relation over supplied cells; authenticates nothing.
    Operator = 0,
    /// Issuer-authenticated suite opening without the canonical envelope.
    Suite = 1,
    /// Issuer authentication and the canonical envelope consumer.
    CanonicalEnvelope = 2,
}

/// Public parameters are separate from the circuit shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parameter {
    Term(Term),
    Index(u32),
}

/// Intermediate bags are canonical. A terminal private sort retains its sequence.
/// Ordering preserves multiplicity for bag-valued operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanonicalOrder {
    TermEncoding,
    Sequence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schema {
    pub variables: Vec<Var>,
    pub capacity: u32,
    pub order: CanonicalOrder,
}

impl Schema {
    /// Noir entry points use a canonical unbound column for an empty schema.
    pub fn abi_width(&self) -> usize {
        self.variables.len().max(1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortKey {
    /// The input column. A missing variable or a constant ties every row.
    pub column: Option<usize>,
    pub absolute: bool,
    pub descending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operator {
    Closed(crate::plan_closed::ClosedOperator),
    Unit,
    Scan([Slot; 3]),
    Join(NodeId, NodeId),
    Filter(NodeId, Expr),
    Project(NodeId),
    /// Sort the full input before projection, duplicate elimination and slicing.
    Ordered {
        input: NodeId,
        keys: Vec<SortKey>,
        distinct: bool,
        offset: ParameterId,
        limit: Option<ParameterId>,
    },
    Distinct(NodeId),
    Slice {
        input: NodeId,
        offset: ParameterId,
        limit: Option<ParameterId>,
    },
    Values(Vec<Vec<Option<ParameterId>>>),
    /// Append one GROUP_CONCAT result to each complete group.
    Concat {
        input: NodeId,
        groups: NodeId,
        keys: Vec<usize>,
        column: usize,
        distinct: bool,
        separator: String,
    },
}

impl Operator {
    pub fn inputs(&self) -> Vec<NodeId> {
        match self {
            Self::Closed(op) => op.inputs(),
            Self::Join(a, b) => vec![*a, *b],
            Self::Concat { input, groups, .. } => vec![*input, *groups],
            Self::Filter(a, _) | Self::Project(a) | Self::Distinct(a) => vec![*a],
            Self::Slice { input, .. } | Self::Ordered { input, .. } => vec![*input],
            Self::Unit | Self::Scan(_) | Self::Values(_) => vec![],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub operator: Operator,
    pub output: Schema,
}

impl Node {
    fn dataset_pattern(&self) -> Option<&[Slot; 3]> {
        match &self.operator {
            Operator::Scan(pattern)
            | Operator::Closed(crate::plan_closed::ClosedOperator::DatasetScan { pattern }) => {
                Some(pattern)
            }
            _ => None,
        }
    }

    /// Direct VALUES operands retain their original public order and shape.
    pub(crate) fn concat_bindings(&self) -> Option<usize> {
        match &self.operator {
            Operator::Values(rows) if !rows.is_empty() => Some(rows.len()),
            _ => None,
        }
    }

    pub(crate) fn concat_capacity(&self) -> usize {
        self.concat_bindings()
            .unwrap_or(self.output.capacity as usize)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultForm {
    Select,
    Ask,
    Construct,
}

/// Status entries checked per credential when the status consumer is selected.
/// The circuit proves these slots cover every signed entry, so a credential with
/// more entries has no proof. Committed in the plan hash with the status feature.
pub const STATUS_SLOTS: usize = 1;

/// Verifier-selected optional consumers. Issuer authorization is always enforced.
/// Policy values remain public parameters; this selection is circuit structure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnvelopeFeatures {
    pub holder: bool,
    pub status: bool,
    pub validity: bool,
    pub freshness: bool,
}

impl EnvelopeFeatures {
    pub const ALL: Self = Self {
        holder: true,
        status: true,
        validity: true,
        freshness: true,
    };

    /// Stable feature tag in the plan encoding and stored request parameters.
    pub fn mask(self) -> u8 {
        u8::from(self.holder)
            | (u8::from(self.status) << 1)
            | (u8::from(self.validity) << 2)
            | (u8::from(self.freshness) << 3)
    }

    pub fn from_policy(policy: &crate::statement::EnvelopeInputs) -> Self {
        Self {
            holder: policy.holder_required,
            status: policy.status_required,
            validity: policy.validity_required,
            freshness: policy.freshness_required,
        }
    }

    /// Refuse a public policy whose required consumers differ from this circuit.
    pub fn check(self, policy: &crate::statement::EnvelopeInputs) -> Result<(), crate::Error> {
        policy.validate()?;
        if self != Self::from_policy(policy) {
            return Err(crate::Error::Invalid("compiled envelope features".into()));
        }
        Ok(())
    }
}

/// Issuer suite member the canonical program authenticates. The default
/// Baby Jubjub member keeps its exact plan encoding and verification key; the
/// other members are opt-in and change the plan hash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IssuerSuite {
    /// `schnorr-poseidon2-merkle-2026` with a Baby Jubjub holder signature.
    #[default]
    Schnorr,
    /// `lms-poseidon2-merkle-2026`: hash-based issuer signature verified in
    /// the proof, hash-preimage holder key.
    HashBased,
    /// `mldsa44-poseidon2-merkle-2026`: ML-DSA-44 issuer signature verified by
    /// the verifier over a released message, hash-preimage holder key.
    MlDsa44,
}
impl IssuerSuite {
    /// Cryptosuite name, also the plan-encoding tag of an opt-in member.
    pub fn name(self) -> &'static str {
        match self {
            Self::Schnorr => "schnorr-poseidon2-merkle-2026",
            Self::HashBased => sparq_merkle_suite::hbs::LMS_POSEIDON2_MERKLE_2026,
            Self::MlDsa44 => sparq_merkle_suite::mldsa::MLDSA44_POSEIDON2_MERKLE_2026,
        }
    }
    /// Members whose holder key is a hash preimage rather than a signing key.
    pub fn post_quantum(self) -> bool {
        self != Self::Schnorr
    }
}

/// The hash of the salted dataset commitment. SHA-256 is the registered default.
/// Poseidon2 reuses the suite's permutation and tag style and needs the direct ACIR
/// backend. The choice is circuit structure and statement encoding, so it is in the plan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommitmentHash {
    #[default]
    Sha256,
    Poseidon2,
}

impl CommitmentHash {
    /// The stored request parameter value.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Poseidon2 => "poseidon2",
        }
    }
    /// Commit to the ordered message words with the presentation salt.
    pub fn commit(self, messages: &[[u8; 32]], salt: [u8; 32]) -> Result<[u8; 32], crate::Error> {
        match self {
            Self::Sha256 => Ok(crate::credential::commit_messages(messages, salt)),
            Self::Poseidon2 => crate::credential::poseidon2_commitment(messages, salt),
        }
    }
}

// Extend the feature vector in layout_features when adding a new operator
// family. The two base layouts predate all private-member extensions.
const EXTENDED_PLAN_VERSION: u8 = 17;

/// A plan is constructed only by lowering, with topologically ordered nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub(crate) bounds: Bounds,
    pub(crate) capacity: Capacity,
    pub(crate) opening_profile: OpeningProfile,
    pub(crate) envelope_features: EnvelopeFeatures,
    pub(crate) issuer_suite: IssuerSuite,
    pub(crate) commitment_hash: CommitmentHash,
    pub(crate) credential_quad_bounds: Vec<u32>,
    // Retain the required domains even if the current buckets cover them.
    // A later verifier policy can narrow any bucket independently.
    // Each entry stores the required row count and the original public
    // table bucket, before reserving private members.
    pub(crate) member_domains: std::collections::BTreeMap<usize, (u32, u32)>,
    // Domains exceeding a requested bucket use a dataset bound check.
    // Ordered indices make this part of the program identity deterministic.
    pub(crate) member_scans: std::collections::BTreeMap<usize, u32>,
    pub(crate) nodes: Vec<Node>,
    pub(crate) parameters: Vec<Parameter>,
    pub(crate) variable_names: Vec<String>,
    pub(crate) result: NodeId,
    pub(crate) form: ResultForm,
    pub(crate) template: Vec<[crate::construct::Slot; 3]>,
    pub(crate) disclosure: crate::disclosure::Disclosure,
}

impl Plan {
    /// Select optional envelope checks before deriving the plan hash or key.
    pub fn with_envelope_features(mut self, features: EnvelopeFeatures) -> Self {
        self.envelope_features = features;
        self
    }
    pub fn envelope_features(&self) -> EnvelopeFeatures {
        self.envelope_features
    }

    /// Select an opt-in issuer suite member before deriving the plan hash or key.
    pub fn with_issuer_suite(mut self, suite: IssuerSuite) -> Self {
        self.issuer_suite = suite;
        self
    }
    pub fn issuer_suite(&self) -> IssuerSuite {
        self.issuer_suite
    }

    /// Choose opening bounds from the verifier's request, independently of witnesses.
    pub fn with_opening_profile(mut self, profile: OpeningProfile) -> Self {
        self.opening_profile = profile;
        self
    }
    pub fn opening_profile(&self) -> OpeningProfile {
        self.opening_profile
    }
    /// Choose the dataset commitment hash before deriving the plan hash or key.
    pub fn with_commitment_hash(mut self, hash: CommitmentHash) -> Self {
        self.commitment_hash = hash;
        self
    }
    pub fn commitment_hash(&self) -> CommitmentHash {
        self.commitment_hash
    }
    /// Refine public per-credential bounds without using private cardinalities.
    pub fn with_credential_quad_bounds(mut self, bounds: &[u32]) -> Result<Self, crate::Error> {
        if bounds.len() != self.bounds.credentials as usize
            || bounds
                .iter()
                .any(|&n| n == 0 || n > self.bounds.quads_per_credential)
        {
            return Err(crate::Error::Capacity("per-credential quad bounds".into()));
        }
        self.credential_quad_bounds = bounds.to_vec();
        if self.has_reach() {
            // Recompute every retained path input, including steps that
            // lowering reserved for a filtered endpoint or fixed chain.
            let old = std::mem::take(&mut self.member_domains);
            for (&index, &(_, bucket)) in &old {
                self.nodes[index].output.capacity = bucket;
            }
            for index in old.keys() {
                self.reserve_members(*index as NodeId);
            }
            self.size_member_scans()?;
            self.check_path_capacity()?;
        }
        Ok(self)
    }
    pub fn credential_quad_bounds(&self) -> Vec<u32> {
        if self.credential_quad_bounds.is_empty() {
            vec![self.bounds.quads_per_credential; self.bounds.credentials as usize]
        } else {
            self.credential_quad_bounds.clone()
        }
    }
    pub(crate) fn check_credential_counts(&self, counts: &[usize]) -> Result<(), crate::Error> {
        self.check_path_capacity()?;
        self.bounds.check_credentials(counts)?;
        if counts
            .iter()
            .zip(self.credential_quad_bounds())
            .any(|(&count, bound)| count > bound as usize)
        {
            return Err(crate::Error::Capacity("per-credential quad count".into()));
        }
        Ok(())
    }
    pub fn credential_quad_capacities(&self) -> Vec<u32> {
        let mut capacities: Vec<_> = self
            .credential_quad_bounds()
            .into_iter()
            .map(|n| {
                crate::capacity::Bounds {
                    quads_per_credential: n,
                    ..self.bounds
                }
                .capacity()
                .expect("validated bounds")
                .quads_per_credential
            })
            .collect();
        capacities.resize(self.capacity.credentials as usize, 4);
        capacities
    }
    pub fn bounds(&self) -> Bounds {
        self.bounds
    }
    pub(crate) fn quad_bound(&self) -> u32 {
        if !self.credential_quad_bounds.is_empty() && self.has_reach() {
            self.credential_quad_bounds.iter().sum()
        } else {
            self.bounds.credentials * self.bounds.quads_per_credential
        }
    }

    fn has_reach(&self) -> bool {
        self.nodes.iter().any(|node| {
            matches!(
                node.operator,
                Operator::Closed(crate::plan_closed::ClosedOperator::PathReach { .. })
            )
        })
    }

    fn edge_bound(&self, slot: Option<u32>) -> u32 {
        match slot {
            Some(i) if i == self.capacity.credentials => self.bounds.credentials,
            Some(i) if i >= self.bounds.credentials => 0,
            Some(i) => self
                .credential_quad_bounds
                .get(i as usize)
                .copied()
                .unwrap_or(self.bounds.quads_per_credential),
            None => self.quad_bound(),
        }
    }

    // Bound both the checked successor array and the row pairs needed
    // for binding a closure. Allow a full two-direction edge relation
    // feeding one table at the largest public result profile. Check the
    // final shape, after optional per-credential refinement.
    pub(crate) fn check_path_capacity(&self) -> Result<(), crate::Error> {
        use crate::capacity::{MAX_CREDENTIALS, MAX_QUADS, MAX_ROWS};
        use crate::plan_closed::ClosedOperator as C;
        const PAIRS: u64 = (2 * MAX_CREDENTIALS * MAX_QUADS * MAX_ROWS) as u64;
        for node in &self.nodes {
            if let Operator::Closed(C::PathReach { edges, .. }) = node.operator {
                let rows = node.output.capacity;
                let steps = self.nodes[edges as usize].output.capacity;
                if u64::from(rows) * u64::from(steps.max(rows)) > PAIRS {
                    return Err(crate::Error::Capacity("path closure relation".into()));
                }
            }
        }
        Ok(())
    }

    pub fn capacity(&self) -> Capacity {
        self.capacity
    }
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }
    pub fn parameters(&self) -> &[Parameter] {
        &self.parameters
    }
    pub fn variable_names(&self) -> &[String] {
        &self.variable_names
    }
    pub fn result_node(&self) -> NodeId {
        self.result
    }
    pub fn form(&self) -> ResultForm {
        self.form
    }

    fn fixed_predicate(&self, id: NodeId) -> Option<&Term> {
        let Slot::Parameter(p) = self.nodes[id as usize].dataset_pattern()?[1] else {
            return None;
        };
        match &self.parameters[p as usize] {
            Parameter::Term(term) => Some(term),
            Parameter::Index(_) => None,
        }
    }

    // A direct scan always binds all its variables. An inner join can
    // duplicate a scan's key tuple but cannot introduce another one.
    fn keys_from_one_scan(&self, id: NodeId, keys: &[Var]) -> bool {
        use crate::plan_closed::ClosedOperator as C;
        let node = &self.nodes[id as usize];
        match node.operator {
            Operator::Join(left, right) | Operator::Closed(C::Join { left, right }) => {
                self.keys_from_one_scan(left, keys) || self.keys_from_one_scan(right, keys)
            }
            _ => {
                node.dataset_pattern().is_some()
                    && keys.iter().all(|k| node.output.variables.contains(k))
            }
        }
    }

    // SCAN proves distinct mappings. If the other input binds every
    // column of this scan, each of its rows matches at most one scan row.
    // A projection or UNION in place of a scan can retain duplicates.
    fn unique_scan_match(&self, scan: NodeId, other: NodeId) -> bool {
        let node = &self.nodes[scan as usize];
        node.dataset_pattern().is_some() && self.keys_from_one_scan(other, &node.output.variables)
    }

    fn join_member_bound(
        &self,
        left: NodeId,
        right: NodeId,
        a: u32,
        b: u32,
        optional: bool,
    ) -> u32 {
        let left_unique = self.unique_scan_match(left, right);
        let right_unique = self.unique_scan_match(right, left);
        let disjoint = matches!(
            (self.fixed_predicate(left), self.fixed_predicate(right)),
            (Some(p), Some(q)) if p != q
        );
        let domain = self.quad_bound();
        if optional {
            // Each left row contributes its matches or one fallback. With
            // unique left keys, each right row can match only once, and
            // at least one fallback disappears if there are any matches.
            if right_unique || b <= 1 {
                return a;
            }
            if left_unique {
                let rows = a.saturating_add(b - 1);
                return if disjoint { rows.min(domain) } else { rows };
            }
        }
        let rows = match (left_unique, right_unique) {
            (true, true) => a.min(b),
            (true, false) => b,
            (false, true) => a,
            (false, false) => a.saturating_mul(b),
        };
        if !disjoint {
            return rows;
        }
        // A one-to-one join spends two quads per pair. Otherwise the
        // largest product occurs at the most even split. OPTIONAL also
        // allows the entire quad budget on the left with an empty right.
        let half = domain / 2;
        if left_unique && right_unique {
            rows.min(half)
        } else {
            let pairs = half * domain.div_ceil(2);
            rows.min(if optional { pairs.max(a) } else { pairs })
        }
    }

    fn issuer_graph(&self, selector: &Slot) -> bool {
        matches!(selector, Slot::Parameter(p) if matches!(
            &self.parameters[*p as usize],
            Parameter::Term(Term::NamedNode(n))
                if n.as_str() == crate::credential::VERIFIED_ISSUERS
        ))
    }

    // The published issuer-policy joins have explicit per-table buckets,
    // including one EXISTS capture per slot. These apply to unordered
    // policies only. A private ordering or concatenation must inspect the
    // full input even if the request also verifies an issuer.
    fn issuer_join_bucket(&self, input: NodeId) -> bool {
        use crate::plan_closed::ClosedOperator as C;
        if !self.disclosure.order.is_empty()
            || self.nodes.iter().any(|n| {
                matches!(
                    n.operator,
                    Operator::Ordered { .. } | Operator::Concat { .. }
                )
            })
        {
            return false;
        }
        let mut pending = vec![input];
        let mut visited = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop() {
            if visited.insert(id) {
                let op = &self.nodes[id as usize].operator;
                if let Operator::Closed(C::GraphScan { selector, .. }) = op {
                    if self.issuer_graph(selector) {
                        return true;
                    }
                }
                pending.extend(op.inputs());
            }
        }
        false
    }

    /// Reserve every occurrence before a private reduction. Track the
    /// absolute row bound as well as whether it depends on the dataset.
    /// A VALUES arm contributes its public length, even in a mixed UNION.
    pub(crate) fn reserve_members(&mut self, input: NodeId) -> (u32, bool) {
        use crate::plan_closed::{ClosedOperator as C, PathQuantifier};
        let domain = self.quad_bound();
        let (rows, private) = match self.nodes[input as usize].operator {
            Operator::Scan(_) | Operator::Closed(C::DatasetScan { .. }) => {
                // With no variables every match is the same empty mapping.
                let ground = self.nodes[input as usize].output.variables.is_empty();
                (if ground { 1 } else { domain }, true)
            }
            Operator::Closed(C::GraphScan { ref selector, .. }) if self.issuer_graph(selector) => {
                (self.bounds.credentials, true)
            }
            Operator::Closed(C::GraphScan { ref pattern, .. }) => {
                // GRAPH ?g scans named credential quads and may also
                // include one derived issuer assertion per credential.
                let issuer = match pattern[1] {
                    Slot::Variable(_) => true,
                    Slot::Parameter(p) => matches!(
                        &self.parameters[p as usize],
                        Parameter::Term(Term::NamedNode(n))
                            if n.as_str() == crate::credential::VERIFIED_ISSUER
                    ),
                };
                (domain + u32::from(issuer) * self.bounds.credentials, true)
            }
            Operator::Closed(C::Scan { credential, .. }) => (self.edge_bound(credential), true),
            Operator::Closed(C::PathNegated { scope, .. }) => {
                (self.edge_bound(scope.map(|(_, slot)| slot)), true)
            }
            Operator::Unit
            | Operator::Closed(C::Unit { .. } | C::Capture { .. } | C::GraphSeed { .. }) => {
                (1, false)
            }
            Operator::Values(ref rows) => (rows.len() as u32, false),
            Operator::Closed(C::Group { ref keys, .. }) if keys.is_empty() => (1, false),
            Operator::Closed(C::Group {
                input, ref keys, ..
            }) => {
                let single = self.keys_from_one_scan(input, keys);
                let (members, private) = self.reserve_members(input);
                (if single { members.min(domain) } else { members }, private)
            }
            Operator::Project(input)
            | Operator::Distinct(input)
            | Operator::Filter(input, _)
            | Operator::Closed(
                C::Extend { input, .. } | C::Graph { input, .. } | C::Substitute { input, .. },
            ) => self.reserve_members(input),
            Operator::Join(..) | Operator::Closed(C::Join { .. } | C::BindBoolean { .. })
                if self.issuer_join_bucket(input) =>
            {
                (self.nodes[input as usize].output.capacity, false)
            }
            Operator::Closed(
                C::Filter {
                    input,
                    ref predicate,
                    ..
                }
                | C::BindBoolean {
                    input,
                    ref predicate,
                    ..
                },
            ) => {
                // A semijoin can inspect a larger table than it emits.
                let mut rights = Vec::new();
                predicate.inputs(&mut rights);
                for right in rights {
                    self.reserve_members(right);
                }
                self.reserve_members(input)
            }
            Operator::Closed(C::PathMatch { input, ref ends }) => {
                // A repeated variable keeps only the diagonal of the closure.
                let diagonal = ends[0] == ends[1];
                let (pairs, private) = self.reserve_members(input);
                let rows = if diagonal {
                    pairs.min(2 * domain)
                } else {
                    pairs
                };
                (rows, private)
            }
            Operator::Concat { groups, .. } => self.reserve_members(groups),
            Operator::Ordered { input, limit, .. } | Operator::Slice { input, limit, .. } => {
                let (rows, private) = self.reserve_members(input);
                let maximum = match limit.map(|p| &self.parameters[p as usize]) {
                    Some(Parameter::Index(n)) => rows.min(*n),
                    _ => rows,
                };
                (maximum, private)
            }
            // A fixed start can reach either endpoint of each source quad.
            // If the seed is absent the entire relation is at most one row.
            Operator::Closed(C::PathReach {
                seed: Some(_),
                scope,
                ..
            }) => {
                let quads = self.edge_bound(scope.map(|(_, slot)| slot));
                ((2 * quads).max(1), true)
            }
            Operator::Closed(C::PathReach {
                edges,
                seed: None,
                scope,
                quantifier,
                ..
            }) => {
                // Without a fixed seed each positive walk starts and ends on
                // a step. A nullable path also includes every graph node,
                // even when that node is absent from the step relation.
                let (steps, _) = self.reserve_members(edges);
                let nodes = 2 * self.edge_bound(scope.map(|(_, slot)| slot));
                let endpoints = steps.min(nodes);
                let positive = endpoints * endpoints;
                let pairs = match quantifier {
                    PathQuantifier::OneOrMore => positive,
                    PathQuantifier::ZeroOrMore => positive + nodes,
                    PathQuantifier::ZeroOrOne => steps.saturating_add(nodes),
                };
                (pairs.min(nodes * nodes), true)
            }
            Operator::Closed(C::Union { left, right }) => {
                let (a, lhs) = self.reserve_members(left);
                let (b, rhs) = self.reserve_members(right);
                (a.saturating_add(b), lhs || rhs)
            }
            Operator::Closed(C::Minus { left, right }) => {
                // Every right row can remove a left row, none can add one.
                let (a, lhs) = self.reserve_members(left);
                let (_, rhs) = self.reserve_members(right);
                (a, lhs || rhs)
            }
            Operator::Join(left, right)
            | Operator::Closed(C::Join { left, right } | C::LeftJoin { left, right, .. }) => {
                let optional = matches!(
                    self.nodes[input as usize].operator,
                    Operator::Closed(C::LeftJoin { .. })
                );
                let (a, lhs) = self.reserve_members(left);
                let (b, rhs) = self.reserve_members(right);
                let rows = self.join_member_bound(left, right, a, b, optional);
                (rows, lhs || rhs)
            }
            _ => (self.nodes[input as usize].output.capacity, false),
        };
        // Never round a small, statically limited subquery back up to
        // the entire dataset if the requested table already covers it.
        let current = self
            .bounds
            .rows_per_table
            .min(self.nodes[input as usize].output.capacity);
        if private && (rows >= domain || rows > current) {
            let capacity = self.nodes[input as usize].output.capacity;
            let required = self
                .member_domains
                .entry(input as usize)
                .or_insert((0, capacity));
            required.0 = required.0.max(rows);
        }
        (rows, private)
    }

    pub(crate) fn size_member_scans(&mut self) -> Result<(), crate::Error> {
        use crate::plan_closed::ClosedOperator as C;
        for i in 0..self.nodes.len() {
            let input = match &self.nodes[i].operator {
                // Every aggregate consumes the complete bag, including a
                // single implicit group. A terminal DISTINCT can also lose
                // many duplicates before the verifier sorts released keys.
                Operator::Ordered { input, .. }
                | Operator::Concat { input, .. }
                | Operator::Distinct(input)
                | Operator::Closed(C::Group { input, .. }) => *input,
                // HAVING can discard every group except one. Check the entire
                // grouping relation even when the answer has a tiny bucket.
                Operator::Filter(input, _) | Operator::Closed(C::Filter { input, .. })
                    if matches!(
                        self.nodes[*input as usize].operator,
                        Operator::Closed(C::Group { .. }) | Operator::Concat { .. }
                    ) =>
                {
                    *input
                }
                _ => continue,
            };
            self.reserve_members(input);
        }
        // A nested ORDER can emit multiple rows on the way to a single
        // existence bit. No intermediate solution is released by ASK.
        if self.form == ResultForm::Ask
            && self
                .nodes
                .iter()
                .any(|n| matches!(n.operator, Operator::Ordered { .. }))
        {
            self.reserve_members(self.result);
        }
        self.apply_member_bounds()?;
        crate::plan_closed::check_capture_rows(self)
    }

    pub(crate) fn apply_member_bounds(&mut self) -> Result<(), crate::Error> {
        self.member_scans.clear();
        let dataset = self.quad_bound();
        let paths = self.has_reach();
        for (&index, &(rows, _)) in &self.member_domains {
            let overflow = || crate::Error::Capacity("private member rows".into());
            let scans = rows.div_ceil(dataset);
            let domain = if paths {
                rows
            } else {
                dataset.checked_mul(scans).ok_or_else(overflow)?
            };
            let bucket = &mut self.nodes[index].output.capacity;
            if domain > self.bounds.rows_per_table.min(*bucket) {
                *bucket = domain.checked_next_power_of_two().ok_or_else(overflow)?;
                self.member_scans.insert(index, scans);
            }
        }
        Ok(())
    }

    // All sort and concatenation reads can come from the credential
    // profile, a query constant, or a computed xsd:string.
    fn opening_widths<'a>(&self, terms: impl Iterator<Item = &'a Term>) -> [usize; 3] {
        let limits = self.opening_profile.limits();
        let mut lexical = limits.object.max(limits.resource) as usize;
        let mut datatype = 64.max(limits.datatype as usize);
        let mut language = 16.max(limits.language as usize);
        for term in terms {
            if let Term::Literal(l) = term {
                lexical = lexical.max(l.value().len());
                datatype = datatype.max(l.datatype().as_str().len());
                language = language.max(l.language().map_or(0, str::len));
            } else if let Term::NamedNode(iri) = term {
                lexical = lexical.max(iri.as_str().len());
            }
        }
        [lexical, datatype, language]
    }

    pub(crate) fn read_metadata(&self) -> (usize, usize) {
        let [_, datatype, language] = self.opening_widths(self.read_terms());
        (datatype, language)
    }

    /// Upper bounds for the private preimages read at each operator. Only
    /// GROUP_CONCAT can produce a spelling wider than the base term bucket.
    /// Compute widths from the public shape even for empty and DISTINCT groups.
    pub(crate) fn read_capacities(&self) -> Result<Vec<usize>, crate::Error> {
        use crate::plan_closed::ClosedOperator as C;
        use std::collections::BTreeMap;
        let [base, datatype, language] = self.opening_widths(self.read_terms());
        let object = self.opening_profile.limits().object as usize;
        let mut reads: Vec<_> = self
            .nodes
            .iter()
            .map(|node| {
                if matches!(
                    node.operator,
                    Operator::Concat { .. } | Operator::Ordered { .. }
                ) {
                    base
                } else {
                    object
                }
            })
            .collect();
        if !self
            .nodes
            .iter()
            .any(|n| matches!(n.operator, Operator::Concat { .. }))
        {
            return Ok(reads);
        }
        let mut widths: Vec<BTreeMap<Var, usize>> = Vec::with_capacity(self.nodes.len());
        for (i, node) in self.nodes.iter().enumerate() {
            let mut output = BTreeMap::new();
            // Keep the widest possible source of a variable across unions
            // and joins. An Extend can also rename a computed term.
            for input in node.operator.inputs() {
                for (&var, &width) in &widths[input as usize] {
                    let slot = output.entry(var).or_insert(base);
                    *slot = (*slot).max(width);
                }
            }
            let column_width = |id: NodeId, col: usize| {
                let var = self.nodes[id as usize].output.variables[col];
                widths[id as usize].get(&var).copied().unwrap_or(base)
            };
            // A site reads only its referenced columns. Track full
            // computed strings across projections and subquery aliases.
            if let Some(site) = self.text_filter(&node.operator) {
                reads[i] = column_width(site.input, site.column);
            } else {
                let mut extend = |id: NodeId, columns: &[usize]| {
                    for &col in columns {
                        let var = self.nodes[id as usize].output.variables[col];
                        if let Some(&size) = widths[id as usize].get(&var) {
                            reads[i] = reads[i].max(size);
                        }
                    }
                };
                if let Operator::Filter(input, expr) = &node.operator {
                    extend(
                        *input,
                        &crate::codegen::read_columns(
                            expr,
                            &self.nodes[*input as usize].output.variables,
                        ),
                    );
                }
                for site in crate::reads_closed::sites(self, i) {
                    extend(site.input, &site.columns);
                }
            }
            match &node.operator {
                Operator::Concat {
                    input,
                    column,
                    separator,
                    ..
                } => {
                    let n = self.nodes[*input as usize].concat_capacity();
                    reads[i] = column_width(*input, *column);
                    // Noir allocates n * (L + S) bytes and frames the resulting
                    // literal. The last member never needs a trailing separator.
                    // Framing adds datatype, language, length prefixes and
                    // rounding to the next 31-byte Poseidon word.
                    let framing = datatype + language + 13 + 30;
                    let size = reads[i]
                        .checked_add(separator.len())
                        .and_then(|stride| stride.checked_mul(n))
                        .filter(|&size| size <= u32::MAX as usize - framing)
                        .ok_or_else(|| {
                            crate::Error::Capacity("GROUP_CONCAT lexical bytes".into())
                        })?;
                    let result = *node.output.variables.last().expect("concat output");
                    output.insert(result, size - separator.len());
                }
                Operator::Ordered { input, keys, .. } => {
                    for column in keys.iter().filter_map(|key| key.column) {
                        reads[i] = reads[i].max(column_width(*input, column));
                    }
                }
                Operator::Closed(C::Extend {
                    variable,
                    value: Slot::Variable(src),
                    ..
                }) => {
                    if let Some(width) = output.get(src).copied() {
                        output.insert(*variable, width);
                    }
                }
                Operator::Closed(C::Group { aggregates, .. }) => {
                    for aggregate in aggregates {
                        if let Some(width) = aggregate.operand.and_then(|v| output.get(&v)).copied()
                        {
                            output.insert(aggregate.variable, width);
                        }
                    }
                }
                _ => {}
            }
            output.retain(|var, _| node.output.variables.contains(var));
            widths.push(output);
        }
        Ok(reads)
    }

    pub fn result_schema(&self) -> &Schema {
        &self.nodes[self.result as usize].output
    }

    pub(crate) fn supports_bucket_bound_check(&self) -> bool {
        self.bounds.rows_per_table == self.capacity.rows_per_table && self.has_uniform_row_bucket()
    }

    fn has_uniform_row_bucket(&self) -> bool {
        !crate::credential_graphs::is_profile(self)
            && self
                .nodes
                .iter()
                .all(|n| n.output.capacity == self.capacity.rows_per_table)
    }

    /// The canonical-envelope encoding: [`Self::canonical_bytes_for`] in production mode.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        self.canonical_bytes_for(GenerationMode::CanonicalEnvelope)
    }

    /// Length-prefixed, tagged, little-endian shape encoding. No serializer defaults.
    /// Parameter kinds, occurrence positions, the generation mode and the class of every
    /// constant an expression reads are encoded; parameter values are not, and neither are
    /// the classes of public list members or pattern constants, which the generator never
    /// reads. When the planner uses distinct public predicates to tighten
    /// a join, the resulting capacities and scan multipliers are encoded.
    pub fn canonical_bytes_for(&self, mode: GenerationMode) -> Vec<u8> {
        self.shape_encoding(mode, false)
    }

    /// Recognize a stored shape from an earlier compiler. This does not
    /// authorize an old proving program or substitute an old key at verification.
    pub fn recognizes_shape(&self, mode: GenerationMode, bytes: &[u8]) -> bool {
        self.canonical_bytes_for(mode) == bytes
            || (!self.evaluated_groups() && self.shape_encoding(mode, true) == bytes)
    }

    fn evaluated_groups(&self) -> bool {
        use crate::plan_closed::{ClosedOperator as C, GroupAggregate};
        self.nodes.iter().any(|n| {
            matches!(&n.operator, Operator::Closed(C::Group { aggregates, .. })
                if GroupAggregate::needs_error_mask(aggregates))
        })
    }

    // Fixed positions, each encoded as a byte. An extension never prefixes a
    // second version number. All extension layouts include disclosure fields.
    fn layout_features(&self) -> [bool; 5] {
        use crate::plan_closed::ClosedOperator as C;
        let has =
            |predicate: fn(&Operator) -> bool| self.nodes.iter().any(|n| predicate(&n.operator));
        [
            has(|op| matches!(op, Operator::Ordered { .. })),
            has(|op| matches!(op, Operator::Concat { .. })),
            has(|op| {
                matches!(
                    op,
                    Operator::Closed(C::PathReach {
                        origins: Some(_),
                        ..
                    })
                )
            }),
            !self.member_scans.is_empty(),
            self.evaluated_groups(),
        ]
    }

    // Compatibility reader for the historical extension headers only.
    // Old layouts sized every parameter, including unused constants.
    fn archived_header(&self, w: &mut Encoding<'_>) -> bool {
        let [sequence, concat, origins, members, ..] = self.layout_features();
        if origins {
            w.u8(16);
        }
        let lexical = sequence || concat;
        let alternatives = self.member_scans.values().any(|&n| n > 1);
        if !lexical && !members {
            return self.base_header(w);
        }
        w.u8(if lexical {
            15
        } else if alternatives {
            11
        } else {
            10
        });
        self.encode_members(w, lexical || alternatives);
        let [width, dt, lang] =
            self.opening_widths(self.parameters.iter().filter_map(|p| match p {
                Parameter::Term(term) => Some(term),
                _ => None,
            }));
        w.len(width);
        if lexical {
            w.len(dt);
            w.len(lang);
        }
        true
    }

    fn encode_members(&self, w: &mut Encoding<'_>, multipliers: bool) {
        w.len(self.member_scans.len());
        for (&index, &scans) in &self.member_scans {
            w.len(index);
            if multipliers {
                w.u32(scans);
            }
        }
    }

    // Retain the published, unextended plan identities.
    fn base_header(&self, w: &mut Encoding<'_>) -> bool {
        let disclosure = self.disclosure != Default::default();
        w.u8(if disclosure { 7 } else { 6 });
        disclosure
    }

    fn shape_encoding(&self, mode: GenerationMode, archived: bool) -> Vec<u8> {
        let mut w = Encoding(b"sparq.noir-query.plan\0".to_vec(), &self.parameters);
        let flags = self.layout_features();
        let disclosure = if archived {
            self.archived_header(&mut w)
        } else if flags.iter().any(|&active| active) {
            w.u8(EXTENDED_PLAN_VERSION);
            w.len(flags.len());
            for flag in flags {
                w.u8(u8::from(flag));
            }
            self.encode_members(&mut w, true);
            for width in self.opening_widths(self.read_terms()) {
                w.len(width);
            }
            true
        } else {
            self.base_header(&mut w)
        };
        if disclosure {
            let d = &self.disclosure;
            w.u8(u8::from(d.distinct));
            w.u8(u8::from(d.folded));
            w.len(d.order.len());
            for key in &d.order {
                w.len(key.column);
                w.u8(u8::from(key.descending));
            }
            w.len(d.projection.len());
            for &v in &d.projection {
                w.u32(v);
            }
            w.len(d.bindings.len());
            for op in &d.bindings {
                let bytes = op.canonical_bytes(&self.parameters);
                w.len(bytes.len());
                w.0.extend(bytes);
            }
        }
        w.u8(mode as u8);
        for n in [
            self.capacity.credentials,
            self.capacity.quads_per_credential,
            self.capacity.rows_per_table,
        ] {
            w.u32(n);
        }
        for n in self.credential_quad_capacities() {
            w.u32(n);
        }
        let limits = self.opening_profile.limits();
        for capacity in [
            limits.resource,
            limits.object,
            limits.scalar,
            limits.datatype,
            limits.language,
            limits.created,
            limits.method,
        ] {
            w.u32(capacity);
        }
        if let Some(bytes) = self.opening_profile.ecdsa_bounds() {
            w.0.extend(b"ecdsa-rdfc-2019");
            w.u32(bytes.document_bytes);
            w.u32(bytes.config_bytes);
        }
        // Absent for SHA-256, which keeps the bytes of every earlier plan.
        if self.commitment_hash == CommitmentHash::Poseidon2 {
            w.0.extend(b"poseidon2-commitment");
        }
        if self.issuer_suite.post_quantum() {
            // Absent for the default member, whose encoding is unchanged.
            w.0.extend(self.issuer_suite.name().as_bytes());
        }
        w.u32(crate::credential::ISSUER_DEPTH);
        w.u8(self.envelope_features.mask());
        if self.envelope_features.status {
            w.u32(STATUS_SLOTS as u32);
        }
        w.u8(match self.form {
            ResultForm::Select => 0,
            ResultForm::Ask => 1,
            ResultForm::Construct => 2,
        });
        if self.form == ResultForm::Construct {
            w.len(self.template.len());
            for slot in self.template.iter().flatten() {
                let (tag, index) = match *slot {
                    crate::construct::Slot::Column(i) => (0, i),
                    crate::construct::Slot::Constant(i) => (1, i),
                    crate::construct::Slot::Blank(i) => (2, i),
                };
                w.u8(tag);
                w.u32(index);
            }
        }
        w.u32(self.result);
        w.len(self.parameters.len());
        for p in &self.parameters {
            w.u8(match p {
                Parameter::Term(_) => 0,
                Parameter::Index(_) => 1,
            });
        }
        w.len(self.nodes.len());
        for node in &self.nodes {
            w.u32(node.output.capacity);
            w.u8(match node.output.order {
                CanonicalOrder::TermEncoding => 0,
                CanonicalOrder::Sequence => 1,
            });
            w.len(node.output.variables.len());
            for &v in &node.output.variables {
                w.u32(v);
            }
            match &node.operator {
                Operator::Closed(op) => {
                    w.u8(8);
                    let bytes = op.canonical_bytes(&self.parameters);
                    w.len(bytes.len());
                    w.0.extend(bytes);
                }
                Operator::Unit => w.u8(0),
                Operator::Scan(slots) => {
                    // Tag 1 encoded the scan without private target and source indices.
                    w.u8(9);
                    for s in slots {
                        w.slot(s);
                    }
                }
                Operator::Join(a, b) => {
                    w.u8(2);
                    w.u32(*a);
                    w.u32(*b);
                }
                Operator::Filter(a, e) => {
                    w.u8(3);
                    w.u32(*a);
                    w.expr(e);
                }
                Operator::Project(a) => {
                    w.u8(4);
                    w.u32(*a);
                }
                Operator::Ordered {
                    input,
                    keys,
                    distinct,
                    offset,
                    limit,
                } => {
                    w.u8(10);
                    w.u32(*input);
                    w.len(keys.len());
                    for key in keys {
                        w.len(key.column.map_or(0, |i| i + 1));
                        w.u8(u8::from(key.absolute));
                        w.u8(u8::from(key.descending));
                    }
                    w.u8(u8::from(*distinct));
                    w.u32(*offset);
                    w.u32(limit.unwrap_or(u32::MAX));
                }
                Operator::Distinct(a) => {
                    w.u8(5);
                    w.u32(*a);
                }
                Operator::Slice {
                    input,
                    offset,
                    limit,
                } => {
                    w.u8(6);
                    w.u32(*input);
                    w.u32(*offset);
                    w.u8(u8::from(limit.is_some()));
                    if let Some(n) = limit {
                        w.u32(*n);
                    }
                }
                Operator::Concat {
                    input,
                    groups,
                    keys,
                    column,
                    distinct,
                    separator,
                } => {
                    w.u8(11);
                    w.u32(*input);
                    w.u32(*groups);
                    w.len(keys.len());
                    for &key in keys {
                        w.len(key);
                    }
                    w.len(*column);
                    w.u8(u8::from(*distinct));
                    w.len(separator.len());
                    w.0.extend_from_slice(separator.as_bytes());
                }
                Operator::Values(rows) => {
                    w.u8(7);
                    w.len(rows.len());
                    for row in rows {
                        w.len(row.len());
                        for p in row {
                            w.u8(u8::from(p.is_some()));
                            if let Some(n) = p {
                                w.u32(*n);
                            }
                        }
                    }
                }
            }
        }
        // Uniform buckets previously shared an identity even when their
        // public ceilings selected different bound checks. Keep the exact
        // bucket identity, and tag the independent check for uniform buckets.
        // Heterogeneous buckets and credential profiles already imply it.
        if self.has_uniform_row_bucket() && !self.supports_bucket_bound_check() {
            w.u8(1);
        }
        w.0
    }

    /// The plan hash in production (canonical envelope) mode.
    pub fn hash(&self) -> [u8; 32] {
        self.hash_for(GenerationMode::CanonicalEnvelope)
    }

    /// The hash that names the program generated in `mode`.
    pub fn hash_for(&self, mode: GenerationMode) -> [u8; 32] {
        *blake3::hash(&self.canonical_bytes_for(mode)).as_bytes()
    }
}

/// Shape bytes, plus the parameters whose classes expression occurrences encode.
struct Encoding<'a>(Vec<u8>, &'a [Parameter]);
impl Encoding<'_> {
    fn u8(&mut self, n: u8) {
        self.0.push(n);
    }
    fn u32(&mut self, n: u32) {
        self.0.extend_from_slice(&n.to_le_bytes());
    }
    fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).expect("bounded plan length"));
    }
    fn slot(&mut self, s: &Slot) {
        match s {
            Slot::Variable(v) => {
                self.u8(0);
                self.u32(*v);
            }
            Slot::Parameter(p) => {
                self.u8(1);
                self.u32(*p);
            }
        }
    }
    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Term(s) => {
                self.u8(0);
                self.slot(s);
                if let Slot::Parameter(p) = s {
                    self.u8(class_byte(self.1, *p));
                }
            }
            Expr::Compare(op, a, b) => {
                self.u8(1);
                self.u8(match op {
                    Compare::Equal => 0,
                    Compare::Less => 1,
                    Compare::LessOrEqual => 2,
                    Compare::Greater => 3,
                    Compare::GreaterOrEqual => 4,
                });
                self.expr(a);
                self.expr(b);
            }
            Expr::And(a, b) => {
                self.u8(2);
                self.expr(a);
                self.expr(b);
            }
            Expr::Or(a, b) => {
                self.u8(3);
                self.expr(a);
                self.expr(b);
            }
            Expr::Not(a) => {
                self.u8(4);
                self.expr(a);
            }
            Expr::In(a, bs) => {
                self.u8(5);
                self.expr(a);
                self.len(bs.len());
                for b in bs {
                    self.expr(b);
                }
            }
            Expr::InList {
                value,
                start,
                count,
            } => {
                self.u8(6);
                self.expr(value);
                self.u32(*start);
                self.u32(*count);
                self.u32(IN_CAPACITY as u32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lower::lower, plan_closed::with_row_bounds, Error};

    #[test]
    fn group_program_binds_each_expression_error_flag() {
        let plan = lower(
            "SELECT (COUNT(?x < 1) AS ?n) (SUM(?x < 1) AS ?s) { VALUES ?x { 0 } }",
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap();
        let mode = GenerationMode::Operator;
        assert!(!plan.recognizes_shape(mode, &plan.shape_encoding(mode, true)));
        let mut changed = plan.clone();
        for node in &mut changed.nodes {
            if let Operator::Closed(crate::plan_closed::ClosedOperator::Group {
                aggregates, ..
            }) = &mut node.operator
            {
                aggregates[0].evaluated = false;
            }
        }
        assert_eq!(changed.layout_features(), plan.layout_features());
        assert_ne!(changed.hash_for(mode), plan.hash_for(mode));
        assert_ne!(
            crate::codegen::generate_operator_fixture(&plan).unwrap(),
            crate::codegen::generate_operator_fixture(&changed).unwrap(),
        );
    }

    #[test]
    fn stored_operator_shapes_remain_recognizable() {
        // Digests from the pre-extension compiler, independent of the
        // compatibility encoder. Check the published header and mode too.
        let cases = [
            (
                6,
                "SELECT ?x WHERE { ?s <urn:p> ?x }",
                "0a460dd537c8099533f5b606b0857babf4757bce1cd6427c2ce7a7b6db711cc1",
            ),
            (
                7,
                "SELECT ?x WHERE { ?s <urn:p> ?x } ORDER BY ?x",
                "c0cf953293d78052479c05fe9c2604c5108fbbc373695ae9418d304d4a6534b3",
            ),
            (
                10,
                "SELECT (COUNT(*) AS ?c) WHERE { ?s <urn:p> ?x }",
                "5a803c07726e7b949988b0c99b0278dcbe95bdf3153abec53228c239bfaba895",
            ),
            (
                11,
                "SELECT (COUNT(*) AS ?c) WHERE { { ?s <urn:p> ?x } UNION { ?s <urn:q> ?x } }",
                "b8298ed69faeb3d022839479dc818f6ce7a874a3f02eb01041a8e0a309c241f7",
            ),
            (
                15,
                "SELECT ?s { ?s <urn:p> ?x } ORDER BY ?x",
                "3e4702f2f7d7372990c32b6f8de78ed7a5f57859a02587e09c6c9bda2d201798",
            ),
            (
                16,
                "SELECT ?s ?o { ?s <urn:p>/<urn:q>* ?o }",
                "58cf5a3aeb6322dbeb505e06493998bf34817c734687b2d3628284f8502a48b2",
            ),
        ];
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        };
        let mode = GenerationMode::Operator;
        let offset = b"sparq.noir-query.plan\0".len();
        for (version, query, hash) in cases {
            let plan = lower(query, bounds).unwrap();
            let stored = plan.shape_encoding(mode, true);
            assert_eq!(stored[offset], version, "{query}");
            assert_eq!(blake3::hash(&stored).to_hex().as_str(), hash, "{query}");
            assert!(plan.recognizes_shape(mode, &stored));
            let current = plan.canonical_bytes_for(mode);
            assert!(plan.recognizes_shape(mode, &current));
            if version <= 7 {
                assert_eq!(current, stored);
            } else {
                assert_eq!(current[offset], EXTENDED_PLAN_VERSION);
            }
            let mut tampered = stored;
            tampered[offset + 1] ^= 1;
            assert!(!plan.recognizes_shape(mode, &tampered));
        }
    }

    #[test]
    fn path_plan_binds_both_midpoint_coordinates() {
        let plan = lower(
            "SELECT ?s ?o { ?s <urn:p>/<urn:q>* ?o }",
            Bounds {
                credentials: 4,
                quads_per_credential: 256,
                rows_per_table: 64,
            },
        )
        .unwrap();
        let prefix = b"sparq.noir-query.plan\0";
        assert_eq!(plan.canonical_bytes()[prefix.len()], EXTENDED_PLAN_VERSION);
        let mode = GenerationMode::CanonicalEnvelope;
        let archived = plan.shape_encoding(mode, true);
        assert_eq!(archived[prefix.len()], 16);
        assert!(plan.recognizes_shape(mode, &archived));
        assert!(!plan.recognizes_shape(GenerationMode::Operator, &archived));
        for change_column in [true, false] {
            let mut changed = plan.clone();
            for node in &mut changed.nodes {
                if let Operator::Closed(crate::plan_closed::ClosedOperator::PathReach {
                    origins: Some((prefix, column)),
                    ..
                }) = &mut node.operator
                {
                    if change_column {
                        *column ^= 1;
                    } else {
                        *prefix ^= 1;
                    }
                }
            }
            assert_ne!(plan.hash(), changed.hash());
            assert!(!changed.recognizes_shape(mode, &archived));
        }
    }

    #[test]
    fn check_credential_counts_enforces_each_slots_public_bound() {
        let plan = lower(
            "ASK {}",
            Bounds {
                credentials: 2,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap()
        .with_credential_quad_bounds(&[2, 4])
        .unwrap();
        assert!(plan.check_credential_counts(&[2, 4]).is_ok());
        assert!(matches!(
            plan.check_credential_counts(&[3, 4]),
            Err(Error::Capacity(reason)) if reason == "per-credential quad count"
        ));
    }
    #[test]
    fn poseidon2_commitment_is_a_separate_plan_and_commitment() {
        use sparq_merkle_suite::{poseidon::field_bytes, Fr};
        let plan = lower(
            "ASK { ?s <urn:p> ?o }",
            Bounds {
                credentials: 2,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap();
        // The default encoding gains no bytes, so earlier plan hashes stay fixed.
        let explicit = plan.clone().with_commitment_hash(CommitmentHash::Sha256);
        assert_eq!(explicit.canonical_bytes(), plan.canonical_bytes());
        let poseidon2 = plan.clone().with_commitment_hash(CommitmentHash::Poseidon2);
        assert_ne!(poseidon2.hash(), plan.hash());

        let salt = [9; 32];
        let messages = [Fr::from(5u64), -Fr::from(1u64)].map(field_bytes);
        let sha = CommitmentHash::Sha256.commit(&messages, salt).unwrap();
        assert_eq!(sha, crate::credential::commit_messages(&messages, salt));
        let p2 = CommitmentHash::Poseidon2.commit(&messages, salt).unwrap();
        assert_ne!(p2, sha);
        let salt_word =
            Fr::from(u128::from_be_bytes([9; 16])) * Fr::from(1u128 << 64) * Fr::from(1u128 << 64)
                + Fr::from(u128::from_be_bytes([9; 16]));
        let domain = Fr::from(crate::credential::POSEIDON2_DATASET_DOMAIN);
        let expected =
            sparq_zk::poseidon2::hash(&[domain, salt_word, Fr::from(5u64), -Fr::from(1u64)]);
        assert_eq!(p2, field_bytes(expected));
        // The leading domain separates the commitment from the suite's own hashes.
        for other in [
            sparq_merkle_suite::poseidon::QUAD_DOMAIN,
            sparq_merkle_suite::poseidon::MESSAGE_DOMAIN,
            sparq_merkle_suite::poseidon::NODE_DOMAIN,
        ] {
            assert_ne!(Fr::from(other), domain);
        }
        // Each message count has its own sponge length, and words must be canonical.
        assert_ne!(
            CommitmentHash::Poseidon2
                .commit(&messages[..1], salt)
                .unwrap(),
            CommitmentHash::Poseidon2
                .commit(&[messages[0], field_bytes(Fr::from(0u64))], salt)
                .unwrap()
        );
        assert!(CommitmentHash::Poseidon2
            .commit(&[[0xff; 32]], salt)
            .is_err());
    }

    #[test]
    fn supports_bucket_bound_check_requires_an_exact_uniform_bucket() {
        let bounds = |rows_per_table| Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table,
        };
        let query = "SELECT ?s { ?s <urn:p> ?o }";
        for (ceiling, expected) in [(1, false), (2, true), (3, false), (4, true), (8, true)] {
            let plan = lower(query, bounds(ceiling)).unwrap();
            assert_eq!(plan.supports_bucket_bound_check(), expected, "{ceiling}");
        }
        let plan = lower(query, bounds(4)).unwrap();
        let mut rows = vec![4; plan.nodes().len()];
        rows[0] = 2;
        let heterogeneous = with_row_bounds(plan.clone(), bounds(4), &rows).unwrap();
        assert!(!heterogeneous.supports_bucket_bound_check());
        rows.fill(4);
        let independent = with_row_bounds(plan, bounds(8), &rows).unwrap();
        assert!(!independent.supports_bucket_bound_check());
        assert!(!crate::credential_graphs::lower(query, bounds(4))
            .unwrap()
            .supports_bucket_bound_check());
    }
}
