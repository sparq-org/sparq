//! Typed, bounded algebra. The shape encoding excludes ordinary parameter values and
//! variable names. It binds folded scalar results, the [`ConstantClass`] of constants
//! used by the generator and the [`GenerationMode`], so each hash names one program.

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

/// Term instructions shared with the Noir expression evaluator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TermOp {
    Bound = 9,
    Iri,
    Blank,
    Literal,
    Numeric,
    SameTerm,
    If,
    Coalesce,
    /// Internal domain lookup, including the unbound entry.
    Matches,
    /// Operations consuming the bytes of a checked RDF term.
    Str = 32,
    Lang,
    Datatype,
    StrLen,
    EncodeForUri,
    Year = 40,
    Month,
    Day,
    Hours,
    Minutes,
    Seconds,
    Tz,
    Timezone,
    DateTime,
    StrStarts = 50,
    StrEnds,
    Contains,
    StrBefore,
    StrAfter,
    Concat,
    LangMatches,
    StrLang,
    StrDt,
    SubStr,
    Sha256 = 60,
    Sha384,
    Sha512,
    MakeIri,
    UCase,
    LCase,
    Regex,
    Replace,
    Add = 70,
    Sub,
    Mul,
    Div,
    ReverseSub,
    ReverseDiv,
    Positive,
    Negative,
    Abs,
    Round,
    Ceil,
    Floor,
    CastInteger,
    CastDecimal,
    CastFloat,
    CastDouble,
    CastBoolean,
    CastString,
    NumericPredicate,
    /// Read a full lexical for a comparison with a folded literal.
    LiteralComparison,
}

impl TermOp {
    pub(crate) fn boolean(self) -> bool {
        matches!(
            self,
            Self::Bound
                | Self::Iri
                | Self::Blank
                | Self::Literal
                | Self::Numeric
                | Self::SameTerm
                | Self::Matches
                | Self::LiteralComparison
                | Self::NumericPredicate
                | Self::Regex
                | Self::StrStarts
                | Self::StrEnds
                | Self::Contains
                | Self::LangMatches
                | Self::CastBoolean
        )
    }

    pub(crate) fn binary_number(self) -> bool {
        (Self::Add as u8..=Self::ReverseDiv as u8).contains(&(self as u8))
    }

    pub(crate) fn number(self) -> bool {
        (Self::Add as u8..=Self::NumericPredicate as u8).contains(&(self as u8))
    }

    pub(crate) fn cast(self) -> bool {
        (Self::CastInteger as u8..=Self::CastString as u8).contains(&(self as u8))
    }

    pub(crate) fn pattern(self) -> bool {
        matches!(self, Self::Regex | Self::Replace)
    }

    pub(crate) fn case_mapping(self) -> bool {
        matches!(self, Self::UCase | Self::LCase)
    }

    pub(crate) fn calendar(self) -> bool {
        (Self::Year as u8..=Self::DateTime as u8).contains(&(self as u8))
    }

    pub(crate) fn text_pair(self) -> bool {
        (Self::StrStarts as u8..=Self::StrDt as u8).contains(&(self as u8))
    }

    pub(crate) fn digest(self) -> bool {
        matches!(self, Self::Sha256 | Self::Sha384 | Self::Sha512)
    }
}

/// Initial expression contract. Evaluation has an explicit error lane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Term(Slot),
    Call(TermOp, Vec<Expr>),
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

/// What an expression reads of an operand.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reads {
    Term,
    Truth,
    Equality,
    Order,
}

impl Reads {
    fn comparison(op: Compare) -> Self {
        if op == Compare::Equal {
            Self::Equality
        } else {
            Self::Order
        }
    }
}

struct Marks<'a> {
    plan: &'a Plan,
    ids: Vec<ParameterId>,
}

impl Marks<'_> {
    // A FILTER drops an error and a false alike. There, the equality of a
    // string without a value and another literal needs no mark. A negation, a
    // conditional or a bound result shows the error.
    fn constant(&mut self, id: ParameterId, reads: Reads, visible: bool) {
        let Parameter::Term(oxrdf::Term::Literal(literal)) = &self.plan.parameters[id as usize]
        else {
            return;
        };
        let read = match reads {
            Reads::Term => false,
            Reads::Order => true,
            Reads::Truth => crate::value::ill_typed_string(literal),
            Reads::Equality => visible || !crate::value::ill_typed_string(literal),
        };
        if read && crate::value::marked(literal) {
            self.ids.push(id);
        }
    }

    fn expression(&mut self, e: &Expr, reads: Reads, visible: bool) {
        match e {
            Expr::Term(Slot::Parameter(id)) => self.constant(*id, reads, visible),
            Expr::Term(Slot::Variable(_)) => {}
            Expr::Compare(op, a, b) => {
                // A nested result shows its own errors.
                self.operand(a, Reads::comparison(*op), visible);
                self.operand(b, Reads::comparison(*op), visible);
            }
            Expr::And(a, b) | Expr::Or(a, b) => {
                self.expression(a, Reads::Truth, visible);
                self.expression(b, Reads::Truth, visible);
            }
            Expr::Not(a) => self.expression(a, Reads::Truth, true),
            Expr::In(value, list) => {
                for e in std::iter::once(&**value).chain(list) {
                    self.operand(e, Reads::Equality, visible);
                }
            }
            Expr::InList { value, start, .. } => {
                self.operand(value, Reads::Equality, visible);
                for id in *start..*start + IN_CAPACITY as u32 {
                    self.constant(id, Reads::Equality, visible);
                }
            }
            Expr::Call(op, args) => {
                for (i, e) in args.iter().enumerate() {
                    let reads = match op {
                        TermOp::If if i == 0 => Reads::Truth,
                        TermOp::If | TermOp::Coalesce => reads,
                        _ => Reads::Term,
                    };
                    self.expression(e, reads, true);
                }
            }
        }
    }

    fn operand(&mut self, e: &Expr, reads: Reads, visible: bool) {
        self.expression(e, reads, visible || !matches!(e, Expr::Term(_)));
    }

    fn predicate(&mut self, p: &crate::plan_closed::Predicate, visible: bool) {
        use crate::{closed_arith::Integer, plan_closed::Predicate as P};
        match p {
            P::Expression(e) => self.expression(e, Reads::Truth, visible),
            P::Arithmetic(c) => {
                for side in [&c.left, &c.right] {
                    if let Integer::Term(Slot::Parameter(id)) = side {
                        // Only the equality of a number and another kind
                        // of literal is no error, and it is false.
                        if visible && c.op == Compare::Equal {
                            self.constant(*id, Reads::Equality, true);
                        }
                    }
                }
            }
            P::Not(p) => self.predicate(p, true),
            P::And(a, b) | P::Or(a, b) => {
                self.predicate(a, visible);
                self.predicate(b, visible);
            }
            P::Exists(_) | P::SemiJoin(_) | P::Membership { .. } => {}
        }
    }
}

impl Expr {
    pub(crate) fn lexical(&self) -> Option<(TermOp, Var)> {
        if let Self::Call(op, args) = self {
            if *op as u8 >= TermOp::Str as u8 {
                let [Self::Term(Slot::Variable(v)), ..] = args.as_slice() else {
                    unreachable!("lexical operation on a private column")
                };
                return Some((*op, *v));
            }
        }
        None
    }

    pub(crate) fn extra_arguments(&self) -> &[Expr] {
        let Self::Call(_, args) = self else {
            unreachable!("scalar arguments")
        };
        &args[1..]
    }

    pub(crate) fn visit_variables(&self, visit: &mut impl FnMut(Var)) {
        match self {
            Self::Call(_, args) => {
                for arg in args {
                    arg.visit_variables(visit);
                }
            }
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
/// Two ordinary constants of one class generate the same program. Scalars
/// produced by public specialization additionally bind their RDF terms.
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
    /// Exact bag join with a private inverse map over canonical output rows.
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
/// Poseidon2 reuses the suite's permutation and tag style and costs a circuit far less.
/// The choice is circuit structure and statement encoding, so it is in the plan.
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
    /// The Noir library function that recomputes the commitment.
    pub(crate) const fn circuit_check(self) -> &'static str {
        match self {
            Self::Sha256 => "check_suite_dataset",
            Self::Poseidon2 => "check_suite_dataset_poseidon2",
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

const PLAN_VERSION: u8 = 18;

#[repr(u32)]
enum Capability {
    Scalars = 1,
    FoldedTerms = 1 << 1,
    LexicalReads = 1 << 2,
    Unicode = 1 << 3,
    FloatOutput = 1 << 4,
    NumericGroup = 1 << 5,
    NumericPredicate = 1 << 6,
    AggregateExpression = 1 << 7,
    Ordered = 1 << 8,
    Concat = 1 << 9,
    PathOrigins = 1 << 10,
    MemberScans = 1 << 11,
    Totals = 1 << 12,
}

/// A plan is constructed only by lowering, with topologically ordered nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub(crate) bounds: Bounds,
    pub(crate) capacity: Capacity,
    pub(crate) opening_profile: OpeningProfile,
    // Compiled once per opening profile. Codegen and witness sites
    // use the same column widths, which depend only on public inputs.
    pub(crate) envelope_features: EnvelopeFeatures,
    pub(crate) issuer_suite: IssuerSuite,
    pub(crate) commitment_hash: CommitmentHash,
    pub(crate) credential_quad_bounds: Vec<u32>,
    // Retain the required domains even if the current buckets cover them.
    // A later verifier policy can narrow any bucket independently.
    // Each entry stores the required row count and the original public
    // table bucket, before reserving private members.
    pub(crate) member_domains: std::collections::BTreeMap<usize, (u32, u32)>,
    // Joins that hold every pair for a test of merged rows, and whether the
    // pairs that pass stay in a table of their own.
    pub(crate) tested_pairs: std::collections::BTreeMap<NodeId, bool>,
    // The entries above that only such a test needs.
    pub(crate) pair_tables: std::collections::BTreeSet<usize>,
    // Domains exceeding a requested bucket use a dataset bound check.
    // Ordered indices make this part of the program identity deterministic.
    pub(crate) member_scans: std::collections::BTreeMap<usize, u32>,
    // The verifier chose buckets other than those of the lowered plan.
    pub(crate) row_buckets: bool,
    pub(crate) nodes: Vec<Node>,
    pub(crate) parameters: Vec<Parameter>,
    pub(crate) variable_names: Vec<String>,
    pub(crate) result: NodeId,
    pub(crate) form: ResultForm,
    pub(crate) template: Vec<[crate::construct::Slot; 3]>,
    pub(crate) scalar_program: bool,
    pub(crate) folded_terms: Vec<ParameterId>,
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
    /// Whether the selected opening profile opens this plan's scans by Merkle
    /// path or sorted range over the signed index tree, instead of recomputing
    /// every signed quad. Part of the plan hash, so the verifier sees the choice.
    pub fn opens_scans_by_index(&self) -> bool {
        !self.indexed().scans.is_empty()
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
            self.reserve_again(&old)?;
            self.size_member_scans()?;
            if self.row_buckets {
                self.capacity.rows_per_table = self.result_schema().capacity;
            }
        }
        self.check_final_shape()?;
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
        self.check_final_shape()?;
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

    // The compiler can still refine the provisional table sizes and switch
    // opening profiles after lowering. Check the resulting public dimensions
    // at every entry point before allocating tables or processing credentials.
    pub(crate) fn check_final_shape(&self) -> Result<(), crate::Error> {
        use crate::plan_closed::ClosedOperator as C;
        if self.commitment_hash != CommitmentHash::Sha256
            && (self.issuer_suite.post_quantum() || self.opening_profile.ecdsa_bounds().is_some())
        {
            return Err(crate::Error::Unsupported(
                "Poseidon2 commitment outside the Merkle suite".into(),
            ));
        }
        self.check_path_capacity()?;
        self.read_capacities()?;
        self.check_graph_capacity()?;
        for node in &self.nodes {
            let cap = |id: NodeId| self.nodes[id as usize].output.capacity;
            let output = node.output.capacity;
            let check = |a: u32, b: u32| {
                if u64::from(a) * u64::from(b) > 1 << 20 {
                    return Err(crate::Error::Capacity("join work".into()));
                }
                Ok(())
            };
            let check_relation = |left, right| {
                check(cap(left), cap(right))?;
                check(output, crate::capacity::MAX_ROWS)
            };
            match node.operator {
                Operator::Join(left, right) => check(cap(left), cap(right))?,
                Operator::Closed(C::Minus { left, right }) => check_relation(left, right)?,
                Operator::Closed(C::LeftJoin {
                    left,
                    right,
                    ref condition,
                    ..
                }) if self.indexed_optional(condition.as_ref()) => check_relation(left, right)?,
                Operator::Closed(C::LeftJoin { left, right, .. }) => {
                    // OPTIONAL scans the output for every candidate pair
                    // and once more per left row for the unmatched case.
                    // Canonicalization takes at most R * (R - 1) exchanges.
                    let passes = cap(left)
                        .saturating_mul(cap(right).saturating_add(1))
                        .saturating_add(output.saturating_sub(1));
                    check(passes, output)?;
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
                    // A semijoin can occur under a Boolean connective.
                    let mut rights = Vec::new();
                    predicate.inputs(&mut rights);
                    for right in rights {
                        check_relation(input, right)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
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
    /// The node whose table this one shares. A projection to all columns of
    /// its input changes nothing, so the circuit has one table for both.
    pub fn table_of(&self, id: NodeId) -> NodeId {
        let node = &self.nodes[id as usize];
        match node.operator {
            Operator::Project(input) if self.nodes[input as usize].output == node.output => {
                self.table_of(input)
            }
            _ => id,
        }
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
        let node = &self.nodes[id as usize];
        match node.operator {
            Operator::Join(left, right) => {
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

    // An OPTIONAL without a condition is a join that also keeps the rows
    // without a match. Check a private inverse map of its output.
    pub(crate) fn indexed_optional(&self, condition: Option<&Expr>) -> bool {
        condition.is_none()
    }

    /// Whether every row of the node binds the variable. The circuit checks
    /// this again, so an unclear operator only costs the cheaper join.
    fn binds(&self, id: NodeId, v: Var) -> bool {
        use crate::plan_closed::ClosedOperator as C;
        let node = &self.nodes[id as usize];
        let Some(column) = node.output.variables.iter().position(|x| *x == v) else {
            return false;
        };
        match &node.operator {
            Operator::Scan(_)
            | Operator::Closed(
                C::DatasetScan { .. }
                | C::GraphScan { context: None, .. }
                | C::PathMatch { .. }
                | C::PathNegated { scope: None, .. },
            ) => true,
            Operator::Values(rows) => rows.iter().all(|row| row[column].is_some()),
            Operator::Join(left, right) => self.binds(*left, v) || self.binds(*right, v),
            Operator::Closed(C::Union { left, right }) => {
                self.binds(*left, v) && self.binds(*right, v)
            }
            Operator::Filter(input, _)
            | Operator::Project(input)
            | Operator::Distinct(input)
            | Operator::Slice { input, .. }
            | Operator::Ordered { input, .. }
            | Operator::Closed(
                C::Filter { input, .. }
                | C::LeftJoin { left: input, .. }
                | C::Minus { left: input, .. }
                | C::Compute { input, .. }
                | C::Extend { input, .. }
                | C::BindBoolean { input, .. }
                | C::Group { input, .. },
            ) => self.binds(*input, v),
            _ => false,
        }
    }

    /// Whether the rows of both nodes bind all the variables they share.
    pub(crate) fn binds_shared(&self, left: NodeId, right: NodeId) -> bool {
        let right_variables = &self.nodes[right as usize].output.variables;
        self.nodes[left as usize]
            .output
            .variables
            .iter()
            .filter(|v| right_variables.contains(v))
            .all(|v| self.binds(left, *v) && self.binds(right, *v))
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

    /// Room for the pairs of a join before a filter drops some of them. With
    /// more pairs than the largest table has rows, the prover refuses.
    pub(crate) fn reserve_pairs(&mut self, join: NodeId) -> Result<(), crate::Error> {
        let Operator::Join(left, right) = self.nodes[join as usize].operator else {
            unreachable!("pairs of a join")
        };
        let capacity = |id: NodeId| self.nodes[id as usize].output.capacity;
        let pairs = self
            .join_member_bound(left, right, capacity(left), capacity(right), false)
            .min(crate::capacity::MAX_ROWS);
        if pairs > capacity(join) {
            self.reserve_pair_table(join as usize, pairs);
        }
        self.tested_pairs.insert(join, false);
        self.apply_member_bounds()
    }

    fn reserve_rows(&mut self, index: usize, rows: u32) {
        let bucket = self.nodes[index].output.capacity;
        let required = self.member_domains.entry(index).or_insert((0, bucket));
        required.0 = required.0.max(rows);
    }

    fn reserve_pair_table(&mut self, index: usize, pairs: u32) {
        if !self.member_domains.contains_key(&index) {
            self.pair_tables.insert(index);
        }
        self.reserve_rows(index, pairs);
    }

    /// Repeat the reservations of a plan whose buckets have changed.
    pub(crate) fn reserve_again(
        &mut self,
        reserved: &std::collections::BTreeMap<usize, (u32, u32)>,
    ) -> Result<(), crate::Error> {
        let pairs = std::mem::take(&mut self.pair_tables);
        for index in reserved.keys().filter(|index| !pairs.contains(index)) {
            self.reserve_members(*index as NodeId);
        }
        for (join, passing) in std::mem::take(&mut self.tested_pairs) {
            self.reserve_pairs(join)?;
            self.reserve_tested(join, passing)?;
        }
        Ok(())
    }

    pub(crate) fn reserve_every_test(&mut self) -> Result<(), crate::Error> {
        for (join, passing) in self.tested_pairs.clone() {
            self.reserve_tested(join, passing)?;
        }
        Ok(())
    }

    /// The same room in the tables that a test derives from the pairs: in those
    /// that keep every row, and with `passing` also in those that keep some.
    pub(crate) fn reserve_tested(
        &mut self,
        join: NodeId,
        passing: bool,
    ) -> Result<(), crate::Error> {
        use crate::plan_closed::ClosedOperator as C;
        self.tested_pairs.insert(join, passing);
        let Some(&(pairs, _)) = self.member_domains.get(&(join as usize)) else {
            return Ok(());
        };
        let mut derived = std::collections::BTreeSet::from([join]);
        for index in join as usize + 1..self.nodes.len() {
            let input = match self.nodes[index].operator {
                Operator::Closed(
                    C::Compute { input, .. }
                    | C::Extend { input, .. }
                    | C::BindBoolean { input, .. },
                ) => input,
                Operator::Filter(input, _)
                | Operator::Project(input)
                | Operator::Closed(C::Filter { input, .. })
                    if passing =>
                {
                    input
                }
                _ => continue,
            };
            if derived.contains(&input) {
                derived.insert(index as NodeId);
                if pairs > self.nodes[index].output.capacity {
                    self.reserve_pair_table(index, pairs);
                }
            }
        }
        self.apply_member_bounds()
    }

    pub(crate) fn issuer_graph(&self, selector: &Slot) -> bool {
        matches!(selector, Slot::Parameter(p) if self.iri_parameter(*p, crate::credential::VERIFIED_ISSUERS))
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
                let issuer = self.admits_issuer(&pattern[1]);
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
                C::Compute { input, .. }
                | C::Extend { input, .. }
                | C::Graph { input, .. }
                | C::Substitute { input, .. },
            ) => self.reserve_members(input),
            Operator::Join(..) | Operator::Closed(C::BindBoolean { .. })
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
            Operator::Join(left, right) | Operator::Closed(C::LeftJoin { left, right, .. }) => {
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
            self.pair_tables.remove(&(input as usize));
            self.reserve_rows(input as usize, rows);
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

    pub fn result_schema(&self) -> &Schema {
        &self.nodes[self.result as usize].output
    }

    pub(crate) fn check_capture(&self, input: NodeId, row: u32) -> Result<(), crate::Error> {
        if row >= self.nodes[input as usize].output.capacity {
            return Err(crate::Error::Capacity("capture row".into()));
        }
        Ok(())
    }

    // Specialize only directly produced columns. Crossing a union or a
    // capture could introduce a value with a different datatype.
    pub(crate) fn producer(&self, input: NodeId, var: Var) -> Option<TermOp> {
        use crate::plan_closed::ClosedOperator;
        let node = &self.nodes[input as usize];
        if matches!(node.operator, Operator::Concat { .. })
            && node.output.variables.last() == Some(&var)
        {
            return Some(TermOp::Concat);
        }
        let Operator::Closed(ClosedOperator::Compute { bindings, .. }) = &node.operator else {
            return None;
        };
        bindings.iter().find_map(|(target, e)| match e {
            Expr::Call(op, _) if *target == var => Some(*op),
            _ => None,
        })
    }

    // Follow copies of a Boolean through later bindings and disjoint
    // joins. A join can fill an unbound column from either input when
    // both own the variable, so that case still needs the general EBV.
    pub(crate) fn boolean_column(&self, mut input: NodeId, var: Var) -> bool {
        use crate::plan_closed::ClosedOperator as C;
        loop {
            input = match &self.nodes[input as usize].operator {
                Operator::Closed(C::BindBoolean {
                    input, variable, ..
                }) => {
                    if *variable == var {
                        return true;
                    }
                    *input
                }
                Operator::Closed(C::Compute {
                    input: prev,
                    bindings,
                }) => {
                    if bindings.iter().any(|(v, _)| *v == var) {
                        return self.producer(input, var).is_some_and(TermOp::boolean);
                    }
                    *prev
                }
                Operator::Closed(C::Extend {
                    input, variable, ..
                }) if *variable != var => *input,
                Operator::Filter(input, _)
                | Operator::Project(input)
                | Operator::Distinct(input)
                | Operator::Slice { input, .. }
                | Operator::Closed(C::Filter { input, .. } | C::Minus { left: input, .. }) => {
                    *input
                }
                Operator::Join(a, b) => {
                    let owns = |id: NodeId| self.nodes[id as usize].output.variables.contains(&var);
                    match (owns(*a), owns(*b)) {
                        (true, false) => *a,
                        (false, true) => *b,
                        _ => return false,
                    }
                }
                _ => return false,
            };
        }
    }

    pub(crate) fn uses_lexical(&self, select: impl Fn(TermOp) -> bool) -> bool {
        self.nodes.iter().any(|node| {
            matches!(&node.operator,
                Operator::Closed(crate::plan_closed::ClosedOperator::Compute { bindings, .. })
                if bindings.iter().any(|(_, e)| e.lexical().is_some_and(|(op, _)| select(op))))
        })
    }

    fn numeric_group(&self) -> bool {
        self.nodes
            .iter()
            .any(|node| matches!(&node.operator, Operator::Closed(op) if op.numeric_group()))
    }

    // A keyless public term can be an operand at an ordinary value-read
    // site, even when it also appears in the verifier's parameter table.
    /// The input columns whose spelling an ORDER BY reads: its keys, then its
    /// other output columns, which settle ties. At least one.
    pub(crate) fn ordered_columns(&self, node: &Node) -> Vec<usize> {
        let Operator::Ordered { input, keys, .. } = &node.operator else {
            unreachable!("ordered node")
        };
        let schema = &self.nodes[*input as usize].output.variables;
        let outputs = node.output.variables.iter();
        let outputs = outputs.filter_map(|v| schema.iter().position(|x| x == v));
        let mut columns = vec![];
        for column in keys.iter().filter_map(|k| k.column).chain(outputs) {
            if !columns.contains(&column) {
                columns.push(column);
            }
        }
        if columns.is_empty() {
            columns.push(0);
        }
        columns
    }

    pub(crate) fn needs_vocabulary(&self) -> bool {
        self.lexical_reads() || !self.disclosure.bindings.is_empty() || self.evaluates()
    }

    /// Whether an expression reads values here.
    fn evaluates(&self) -> bool {
        use crate::plan_closed::ClosedOperator as C;
        self.nodes.iter().any(|node| {
            matches!(
                &node.operator,
                Operator::Filter(..)
                    | Operator::Ordered { .. }
                    | Operator::Concat { .. }
                    | Operator::Closed(
                        C::Filter { .. }
                            | C::BindBoolean { .. }
                            | C::Compute { .. }
                            | C::Group { .. }
                            | C::LeftJoin {
                                condition: Some(_),
                                ..
                            }
                    )
            )
        })
    }

    /// The constants whose comparison key alone gives the wrong result at a
    /// place that reads it: a string without a value and a dateTimeStamp. The
    /// program is specific to them.
    pub(crate) fn marked_terms(&self) -> Vec<ParameterId> {
        use crate::plan_closed::ClosedOperator as C;
        let mut marks = Marks {
            plan: self,
            ids: Vec::new(),
        };
        for node in &self.nodes {
            match &node.operator {
                Operator::Filter(_, e)
                | Operator::Closed(C::LeftJoin {
                    condition: Some(e), ..
                }) => marks.expression(e, Reads::Truth, false),
                Operator::Closed(C::Filter { predicate, .. }) => marks.predicate(predicate, false),
                Operator::Closed(C::BindBoolean { predicate, .. }) => {
                    marks.predicate(predicate, true)
                }
                Operator::Closed(C::Compute { bindings, .. }) => {
                    for (_, e) in bindings {
                        marks.expression(e, Reads::Term, true);
                    }
                }
                _ => {}
            }
        }
        marks.ids.sort_unstable();
        marks.ids.dedup();
        marks.ids
    }

    pub(crate) fn lexical_reads(&self) -> bool {
        self.numeric_group() || self.uses_lexical(|_| true)
    }

    pub(crate) fn unicode_mapping(&self) -> Option<&'static crate::unicode::Mapping> {
        self.uses_lexical(TermOp::case_mapping)
            .then(crate::unicode::mapping)
    }

    pub(crate) fn renders_numbers(&self) -> bool {
        self.uses_lexical(|op| op.number() && op != TermOp::NumericPredicate)
            || self.nodes.iter().any(|node| {
                matches!(&node.operator,
                    Operator::Closed(crate::plan_closed::ClosedOperator::Group { aggregates, .. })
                    if aggregates.iter().any(|a| a.lexical && a.total()))
            })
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
    /// constant an expression reads are encoded. Only folded RDF results contribute
    /// their values. Classes of public list members and pattern constants are omitted.
    pub fn canonical_bytes_for(&self, mode: GenerationMode) -> Vec<u8> {
        self.shape_encoding(mode)
    }

    /// Check that stored bytes match the current program shape and mode.
    pub fn recognizes_shape(&self, mode: GenerationMode, bytes: &[u8]) -> bool {
        self.canonical_bytes_for(mode) == bytes
    }

    fn capabilities(&self) -> u32 {
        use crate::plan_closed::ClosedOperator as C;
        let has =
            |predicate: fn(&Operator) -> bool| self.nodes.iter().any(|n| predicate(&n.operator));
        let features = [
            (Capability::Scalars, self.scalar_program),
            (Capability::FoldedTerms, !self.folded_terms.is_empty()),
            (Capability::LexicalReads, self.lexical_reads()),
            (Capability::Unicode, self.unicode_mapping().is_some()),
            (Capability::FloatOutput, self.renders_numbers()),
            (Capability::NumericGroup, self.numeric_group()),
            (
                Capability::NumericPredicate,
                self.uses_lexical(|op| op == TermOp::NumericPredicate),
            ),
            (
                Capability::AggregateExpression,
                has(
                    |op| matches!(op, Operator::Closed(C::Group { aggregates, .. }) if aggregates.iter().any(|a| a.evaluated)),
                ),
            ),
            (
                Capability::Ordered,
                has(|op| matches!(op, Operator::Ordered { .. })),
            ),
            (
                Capability::Concat,
                has(|op| matches!(op, Operator::Concat { .. })),
            ),
            (
                Capability::PathOrigins,
                has(|op| {
                    matches!(
                        op,
                        Operator::Closed(C::PathReach {
                            origins: Some(_),
                            ..
                        })
                    )
                }),
            ),
            (Capability::MemberScans, !self.member_scans.is_empty()),
            (
                Capability::Totals,
                has(
                    |op| matches!(op, Operator::Closed(C::Group {aggregates,..}) if aggregates.iter().any(|a| a.total())),
                ),
            ),
        ];
        features.into_iter().fold(
            0,
            |word, (bit, active)| if active { word | bit as u32 } else { word },
        )
    }

    fn shape_encoding(&self, mode: GenerationMode) -> Vec<u8> {
        let mut w = Encoding(b"sparq.noir-query.plan\0".to_vec(), &self.parameters);
        let flags = self.capabilities();
        w.u8(PLAN_VERSION);
        w.u32(flags);
        if self.renders_numbers() {
            w.0.extend(crate::float_output::digest());
        }
        if let Some(mapping) = self.unicode_mapping() {
            w.0.extend(mapping.digest);
        }
        // In addition to the public parameters, pin the exact RDF constants
        // produced by public scalar specialization, including datatype.
        w.len(self.folded_terms.len());
        for &id in &self.folded_terms {
            let Parameter::Term(term) = &self.parameters[id as usize] else {
                unreachable!("folded term parameter")
            };
            let text = term.to_string();
            w.u32(id);
            w.len(text.len());
            w.0.extend(text.as_bytes());
        }
        w.len(self.member_scans.len());
        for (&index, &scans) in &self.member_scans {
            w.len(index);
            w.u32(scans);
        }
        // Bind the actual private read sites, in node order. Invalid
        // provisional shapes cannot be generated or used in a request.
        if let Ok(reads) = self.read_capacities() {
            let mut sites = Vec::new();
            for (i, shape) in reads.iter().enumerate() {
                // Ordering, concatenation and text predicates consume a
                // uniform tuple of widths for this operator.
                if shape.widths[1] != 0 {
                    sites.push((i, u32::MAX, shape.widths));
                }
                use crate::plan_closed::ClosedOperator as C;
                if let Operator::Closed(op @ (C::Compute { input, .. } | C::Group { input, .. })) =
                    &self.nodes[i].operator
                {
                    let source = &self.nodes[*input as usize].output;
                    for &column in crate::lexical::columns(op, &source.variables).values() {
                        let limits = reads[*input as usize].operand(column);
                        sites.push((
                            i,
                            column as u32,
                            [limits.object, limits.datatype, limits.language].map(|n| n as usize),
                        ));
                    }
                }
            }
            w.len(sites.len());
            for (i, column, widths) in sites {
                w.len(i);
                w.u32(column);
                for width in widths {
                    w.len(width);
                }
            }
        } else {
            w.u32(u32::MAX);
        }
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
                    w.expr(e, &(IN_CAPACITY as u32).to_le_bytes());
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
        self.indexed().encode(&mut w.0);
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
pub(crate) struct Encoding<'a>(pub(crate) Vec<u8>, pub(crate) &'a [Parameter]);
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
    pub(crate) fn slot(&mut self, s: &Slot) {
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
    // Table 3 appends a capacity to each InList only within a Filter.
    pub(crate) fn expr(&mut self, e: &Expr, list_suffix: &[u8]) {
        match e {
            Expr::Call(op, args) => {
                self.u8(7);
                self.u8(*op as u8);
                self.len(args.len());
                for arg in args {
                    self.expr(arg, list_suffix);
                }
            }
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
                self.expr(a, list_suffix);
                self.expr(b, list_suffix);
            }
            Expr::And(a, b) => {
                self.u8(2);
                self.expr(a, list_suffix);
                self.expr(b, list_suffix);
            }
            Expr::Or(a, b) => {
                self.u8(3);
                self.expr(a, list_suffix);
                self.expr(b, list_suffix);
            }
            Expr::Not(a) => {
                self.u8(4);
                self.expr(a, list_suffix);
            }
            Expr::In(a, bs) => {
                self.u8(5);
                self.expr(a, list_suffix);
                self.len(bs.len());
                for b in bs {
                    self.expr(b, list_suffix);
                }
            }
            Expr::InList {
                value,
                start,
                count,
            } => {
                self.u8(6);
                self.expr(value, list_suffix);
                self.u32(*start);
                self.u32(*count);
                self.0.extend_from_slice(list_suffix);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lower::lower, plan_closed::with_row_bounds, Error};

    fn final_shape(query: &str, bounds: Bounds, profile: OpeningProfile) -> Result<Plan, Error> {
        crate::request::shaped_plan(
            query,
            bounds,
            profile,
            EnvelopeFeatures::default(),
            None,
            None,
            CommitmentHash::Sha256,
        )
    }

    fn refused_before_input(query: &str, bounds: Bounds, profile: OpeningProfile, reason: &str) {
        let expected = Error::Capacity(reason.into());
        let plan = lower(query, bounds).unwrap().with_opening_profile(profile);
        assert_eq!(final_shape(query, bounds, profile).unwrap_err(), expected);
        assert_eq!(crate::codegen::generate(&plan).unwrap_err(), expected);
        assert_eq!(
            crate::interp::evaluate(&plan, &[], &crate::credential::SuiteEncoder).unwrap_err(),
            expected
        );
    }

    #[test]
    fn optional_charges_every_row_that_it_can_keep() {
        refused_before_input(
            "SELECT (COUNT(*) AS ?n) { ?a <urn:p> ?b OPTIONAL { ?c <urn:p> ?d } }",
            Bounds {
                credentials: 1,
                quads_per_credential: 256,
                rows_per_table: 2,
            },
            OpeningProfile::Wide,
            "join work",
        );
    }

    #[test]
    fn inner_join_work_counts_input_pairs_independently_of_output() {
        let bounds = Bounds {
            credentials: 4,
            quads_per_credential: 256,
            rows_per_table: 64,
        };
        let query = "SELECT (COUNT(*) AS ?n) { ?a <urn:p> ?v . ?b <urn:p> ?v }";
        let plan = final_shape(query, bounds, OpeningProfile::Solid).unwrap();
        let join = plan
            .nodes
            .iter()
            .find(|n| matches!(n.operator, Operator::Join(..)))
            .unwrap();
        let Operator::Join(left, right) = join.operator else {
            unreachable!()
        };
        assert_eq!(plan.nodes[left as usize].output.capacity, 1024);
        assert_eq!(plan.nodes[right as usize].output.capacity, 1024);
        assert_eq!(join.output.capacity, 1 << 20);
    }

    #[test]
    fn check_final_shape() {
        let bounds = Bounds {
            credentials: 4,
            quads_per_credential: 256,
            rows_per_table: 64,
        };
        for query in [
            "SELECT (COUNT(*) AS ?n) WHERE { ?a <urn:p>/<urn:p>/<urn:p> ?b }",
            "SELECT DISTINCT ?a WHERE { ?a <urn:p>/<urn:p>/<urn:p> ?b }",
            "SELECT ?a WHERE { ?a <urn:p>/<urn:p>/<urn:p> ?b } ORDER BY ?b LIMIT 1",
            "SELECT (COUNT(*) AS ?n) WHERE { ?a <urn:p> ?v . ?b <urn:p> ?v . ?c <urn:p> ?v }",
        ] {
            refused_before_input(query, bounds, OpeningProfile::Wide, "join work");
            let small = Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 16,
            };
            let plan = final_shape(query, small, OpeningProfile::Wide).unwrap();
            crate::codegen::generate(&plan).unwrap();
        }
    }

    #[test]
    fn nested_concat_checks_framed_lengths_before_reading_credentials() {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 64,
            rows_per_table: 64,
        };
        let mut query = "SELECT (GROUP_CONCAT(?x) AS ?s0) { ?a <urn:p> ?x }".to_owned();
        // A join can replicate the previous string once per matching triple.
        for i in 1..=4 {
            let plan = final_shape(&query, bounds, OpeningProfile::Solid).unwrap();
            crate::codegen::generate(&plan).unwrap();
            if i == 4 {
                refused_before_input(
                    &query,
                    bounds,
                    OpeningProfile::Wide,
                    "GROUP_CONCAT lexical bytes",
                );
            }
            query = format!(
                "SELECT (GROUP_CONCAT(?s{}) AS ?s{i}) {{ {{ {query} }} ?a <urn:p> ?x }}",
                i - 1
            );
        }
        assert!(matches!(
            lower(&query, bounds),
            Err(Error::Capacity(reason)) if reason == "GROUP_CONCAT lexical bytes"
        ));
        // Same query, smaller public member bucket.
        assert!(lower(
            &query,
            Bounds {
                quads_per_credential: 8,
                rows_per_table: 8,
                ..bounds
            }
        )
        .is_ok());
    }

    #[test]
    fn lexical_consumers_keep_independent_public_capacities() {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 4,
        };
        let shapes = |x: &str, y: &str| {
            let query = format!(
                "SELECT (GROUP_CONCAT(?a) AS ?first) (GROUP_CONCAT(?b) AS ?second)
                 WHERE {{ VALUES (?x ?b) {{ ({x} {y}) }} BIND(?x AS ?a) }}"
            );
            let plan = lower(&query, bounds).unwrap();
            let sizes = plan.read_capacities().unwrap();
            let dims = plan
                .nodes()
                .iter()
                .zip(sizes)
                .filter_map(|(n, size)| {
                    matches!(n.operator, Operator::Concat { .. }).then_some(size.widths)
                })
                .collect::<Vec<_>>();
            assert_eq!(dims.len(), 2);
            (plan.hash(), dims)
        };
        let narrow = r#""x""#;
        let (_, baseline) = shapes(narrow, narrow);
        for wide in [
            format!("<urn:{}>", "i".repeat(124)),
            format!(r#""x"^^<urn:{}>"#, "t".repeat(100)),
            r#""x"@de-x-abcdefg-hijklmn-opqrst"#.to_owned(),
        ] {
            let (left, a) = shapes(&wide, narrow);
            let (right, b) = shapes(narrow, &wide);
            assert_ne!(a[0], baseline[0]);
            assert_eq!(a[1], baseline[1]);
            assert_eq!(b[0], baseline[0]);
            assert_eq!(b[1], a[0]);
            assert_ne!(
                left, right,
                "equal maxima at different sites must not collide"
            );
        }
    }

    #[test]
    fn group_program_binds_each_expression_error_flag() {
        let plan = lower(
            "SELECT (COUNT(?x < 1) AS ?n) (SUM(?x < 1) AS ?s) { ?s0 <urn:p> ?x }",
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap();
        let mode = GenerationMode::Operator;
        let mut changed = plan.clone();
        for node in &mut changed.nodes {
            if let Operator::Closed(crate::plan_closed::ClosedOperator::Group {
                aggregates, ..
            }) = &mut node.operator
            {
                aggregates[0].evaluated = false;
            }
        }
        assert_eq!(changed.capabilities(), plan.capabilities());
        assert_ne!(changed.hash_for(mode), plan.hash_for(mode));
        assert_ne!(
            crate::codegen::generate_operator_fixture(&plan).unwrap(),
            crate::codegen::generate_operator_fixture(&changed).unwrap(),
        );
    }

    #[test]
    fn stored_operator_shapes_remain_recognizable() {
        // Both default and ordered releases have a zero capability word.
        let cases = [
            (
                "SELECT ?x WHERE { ?s <urn:p> ?x }",
                "f3bafa726e1d21be549402739ee392b770097dd459bbd3c0f70740e08e6ea509",
            ),
            (
                "SELECT ?x WHERE { ?s <urn:p> ?x } ORDER BY ?x",
                "29226c7a3b21714c27c58a097c846ad01e7153bf920c08ba9cfe27b177148ad4",
            ),
        ];
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 4,
            rows_per_table: 2,
        };
        let mode = GenerationMode::Operator;
        let offset = b"sparq.noir-query.plan\0".len();
        for (query, hash) in cases {
            let plan = lower(query, bounds).unwrap();
            let stored = plan.canonical_bytes_for(mode);
            assert_eq!(stored[offset], 18, "{query}");
            assert_eq!(&stored[offset + 1..offset + 17], &[0; 16]);
            assert_eq!(blake3::hash(&stored).to_hex().as_str(), hash, "{query}");
            assert!(plan.recognizes_shape(mode, &stored));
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
        assert_eq!(plan.canonical_bytes()[prefix.len()], PLAN_VERSION);
        let mode = GenerationMode::CanonicalEnvelope;
        let stored = plan.canonical_bytes_for(mode);
        for old in 6..PLAN_VERSION {
            let mut other = stored.clone();
            other[prefix.len()] = old;
            assert!(!plan.recognizes_shape(mode, &other));
        }
        assert!(plan.recognizes_shape(mode, &stored));
        assert!(!plan.recognizes_shape(GenerationMode::Operator, &stored));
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
            assert!(!changed.recognizes_shape(mode, &stored));
        }
    }

    #[test]
    fn codegen_rejects_a_capture_past_the_last_input_slot() {
        use crate::{codegen, plan_closed::ClosedOperator};
        let mut plan = lower(
            "SELECT ?x { VALUES ?x { 1 2 } FILTER EXISTS { ?s <urn:p> ?y FILTER(?x = ?y) } }",
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap();
        let (index, input) = plan
            .nodes
            .iter()
            .enumerate()
            .find_map(|(i, node)| match node.operator {
                Operator::Closed(ClosedOperator::Capture { input, .. }) => Some((i, input)),
                _ => None,
            })
            .expect("correlated filter must capture a row");
        let capacity = plan.nodes[input as usize].output.capacity;
        plan.check_capture(input, capacity - 1).unwrap();
        assert!(matches!(
            plan.check_capture(input, capacity),
            Err(Error::Capacity(reason)) if reason == "capture row"
        ));
        let Operator::Closed(ClosedOperator::Capture { row, .. }) = &mut plan.nodes[index].operator
        else {
            unreachable!()
        };
        *row = capacity;
        for emit in [
            codegen::generate,
            codegen::generate_suite_fixture,
            codegen::generate_operator_fixture,
        ] {
            assert!(matches!(emit(&plan), Err(Error::Capacity(reason)) if reason == "capture row"));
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
        // The Noir library checks the same vector.
        #[rustfmt::skip]
        assert_eq!(
            CommitmentHash::Poseidon2.commit(&[], [0; 32]).unwrap(),
            [26, 212, 10, 19, 120, 193, 158, 171, 171, 21, 48, 40, 152, 199, 128, 185, 243, 81, 152, 59, 108, 72, 115, 22, 21, 207, 139, 252, 151, 112, 202, 48]
        );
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
    fn poseidon2_commitment_is_generated_for_merkle_credentials_only() {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 8,
            rows_per_table: 2,
        };
        let main = |plan: &Plan| -> Result<String, crate::Error> {
            let package = crate::codegen::generate(plan)?;
            Ok(package.files[&format!("{}/src/main.nr", package.name)].clone())
        };
        let indexed = OpeningProfile::Indexed {
            run: 1,
            presence: false,
        };
        for opening in [OpeningProfile::Solid, indexed] {
            let sha = lower("ASK { ?s <urn:p> ?o }", bounds)
                .unwrap()
                .with_opening_profile(opening);
            let poseidon2 = sha.clone().with_commitment_hash(CommitmentHash::Poseidon2);
            let [sha, poseidon2] = [sha, poseidon2].map(|plan| main(&plan).unwrap());
            assert_eq!(
                poseidon2,
                sha.replace("::check_suite_dataset(", "::check_suite_dataset_poseidon2(")
            );
            assert_ne!(poseidon2, sha);
        }
        let plan = lower("ASK { ?s <urn:p> ?o }", bounds)
            .unwrap()
            .with_commitment_hash(CommitmentHash::Poseidon2);
        let bytes = crate::capacity::EcdsaBounds {
            document_bytes: 4096,
            config_bytes: 1024,
        };
        for other in [
            plan.clone().with_issuer_suite(IssuerSuite::HashBased),
            plan.clone()
                .with_opening_profile(OpeningProfile::EcdsaRdfc2019(bytes)),
        ] {
            assert_eq!(
                main(&other),
                Err(crate::Error::Unsupported(
                    "Poseidon2 commitment outside the Merkle suite".into()
                ))
            );
        }
        assert_eq!(
            crate::codegen::generate_operator_fixture(&plan),
            Err(crate::Error::Unsupported(
                "Poseidon2 commitment over supplied cells".into()
            ))
        );
    }

    // The buckets that lowering chose, before any private reservation.
    fn lowered_rows(plan: &Plan) -> Vec<u32> {
        let bucket = |(i, node): (usize, &Node)| {
            plan.member_domains
                .get(&i)
                .map_or(node.output.capacity, |&(_, original)| original)
        };
        plan.nodes.iter().enumerate().map(bucket).collect()
    }

    const ROW_BOUND_QUERIES: [&str; 12] = [
        "SELECT ?x ?z { ?x <urn:p> ?y . ?y <urn:q> ?z }",
        "SELECT ?x { ?x <urn:p> ?y . ?y <urn:q> ?z } ORDER BY ?z LIMIT 2",
        "SELECT ?x ?z { ?x <urn:p> ?y . ?y <urn:q> ?z FILTER(?z + 1 = 2) }",
        "SELECT (COUNT(*) AS ?n) { ?x <urn:p> ?y . ?y <urn:q> ?z }",
        "SELECT (SUM(?z) AS ?n) { ?x <urn:p> ?y . ?y <urn:q> ?z } GROUP BY ?x",
        "SELECT ?x { ?x <urn:p> ?y OPTIONAL { ?x <urn:q> ?z FILTER(?y < ?z) } }",
        "SELECT ?x { ?x <urn:p> ?y FILTER NOT EXISTS { ?y <urn:q> ?x } }",
        "SELECT DISTINCT ?x { { ?x <urn:p> ?y } UNION { ?x <urn:q> ?y } }",
        "SELECT ?x ?y { ?x <urn:p>+ ?y }",
        "SELECT ?x ?y { ?x <urn:p>/<urn:q>* ?y . ?x <urn:r> ?z }",
        "SELECT ?x { VALUES ?x { <urn:a> <urn:b> } }",
        "ASK { _:b <urn:p> ?y . ?y <urn:q> _:b }",
    ];

    #[test]
    fn row_bounds_of_the_lowered_plan_change_no_byte() {
        for query in ROW_BOUND_QUERIES {
            for (quads_per_credential, rows_per_table) in [(4, 8), (8, 8), (8, 4), (16, 16)] {
                let bounds = Bounds {
                    credentials: 1,
                    quads_per_credential,
                    rows_per_table,
                };
                let plan = lower(query, bounds).unwrap();
                let rows = lowered_rows(&plan);
                let sized = with_row_bounds(plan.clone(), bounds, &rows).unwrap();
                assert_eq!(sized.canonical_bytes(), plan.canonical_bytes(), "{query}");
                let direct =
                    crate::lower::lower_with_table_rows(query, bounds, Some(&rows)).unwrap();
                assert_eq!(direct.canonical_bytes(), plan.canonical_bytes(), "{query}");
            }
        }
    }

    #[test]
    fn row_bounds_give_one_plan_before_and_after_the_default_sizing() {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 8,
            rows_per_table: 16,
        };
        for query in ROW_BOUND_QUERIES {
            let plan = lower(query, bounds).unwrap();
            for bucket in [2, 4, 8] {
                let rows = vec![bucket; plan.nodes.len()];
                let sized = with_row_bounds(plan.clone(), bounds, &rows);
                let direct = crate::lower::lower_with_table_rows(query, bounds, Some(&rows));
                let (Ok(sized), Ok(direct)) = (&sized, &direct) else {
                    assert_eq!(sized.is_err(), direct.is_err(), "{query} {bucket}");
                    continue;
                };
                assert_eq!(sized.canonical_bytes(), direct.canonical_bytes(), "{query}");
                assert_eq!(
                    sized.capacity().rows_per_table,
                    sized.result_schema().capacity
                );
            }
        }
    }

    #[test]
    fn the_result_bucket_follows_later_quad_bounds() {
        let bounds = Bounds {
            credentials: 2,
            quads_per_credential: 8,
            rows_per_table: 16,
        };
        let query = "SELECT ?x ?y { ?x <urn:p>+ ?y } ORDER BY ?y";
        let plan = lower(query, bounds).unwrap();
        let rows = vec![2; plan.nodes.len()];
        let wide = with_row_bounds(plan, bounds, &rows).unwrap();
        let narrow = wide.clone().with_credential_quad_bounds(&[1, 1]).unwrap();
        for plan in [&wide, &narrow] {
            assert_eq!(
                plan.capacity().rows_per_table,
                plan.result_schema().capacity
            );
        }
        assert_ne!(wide.canonical_bytes(), narrow.canonical_bytes());
    }

    #[test]
    fn path_origins_and_computed_columns_have_different_tags() {
        use crate::plan_closed::{ClosedOperator as C, PathQuantifier};
        let path = C::PathReach {
            edges: 1,
            seed: None,
            origins: Some((0, 1)),
            quantifier: PathQuantifier::OneOrMore,
            scope: None,
        };
        let compute = C::Compute {
            input: 0,
            bindings: vec![],
        };
        assert_ne!(
            path.canonical_bytes(&[])[0],
            compute.canonical_bytes(&[])[0]
        );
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
