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

/// Every operator produces lexicographically ordered term encodings in schema order.
/// Ordering preserves multiplicity for bag-valued operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanonicalOrder {
    TermEncoding,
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
pub enum Operator {
    Closed(crate::plan_closed::ClosedOperator),
    Unit,
    Scan([Slot; 3]),
    Join(NodeId, NodeId),
    Filter(NodeId, Expr),
    Project(NodeId),
    Distinct(NodeId),
    Slice {
        input: NodeId,
        offset: ParameterId,
        limit: Option<ParameterId>,
    },
    Values(Vec<Vec<Option<ParameterId>>>),
}

impl Operator {
    pub fn inputs(&self) -> Vec<NodeId> {
        match self {
            Self::Closed(op) => op.inputs(),
            Self::Join(a, b) => vec![*a, *b],
            Self::Filter(a, _) | Self::Project(a) | Self::Distinct(a) => vec![*a],
            Self::Slice { input, .. } => vec![*input],
            Self::Unit | Self::Scan(_) | Self::Values(_) => vec![],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub operator: Operator,
    pub output: Schema,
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

// Versions six and seven retain their exact bytes. The versioned extension
// header is followed by one little-endian capability word. Additional
// features can use a new bit without inventing a separate header layout.
const EXTENDED_PLAN_VERSION: u8 = 15;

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
}

/// A plan is constructed only by lowering, with topologically ordered nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub(crate) bounds: Bounds,
    pub(crate) capacity: Capacity,
    pub(crate) opening_profile: OpeningProfile,
    // Compiled once per opening profile. Codegen and witness sites
    // use the same column widths, which depend only on public inputs.
    pub(crate) lexical_widths: Result<Vec<crate::lexical::Widths>, crate::Error>,
    pub(crate) envelope_features: EnvelopeFeatures,
    pub(crate) issuer_suite: IssuerSuite,
    pub(crate) commitment_hash: CommitmentHash,
    pub(crate) credential_quad_bounds: Vec<u32>,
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
        self.lexical_widths = crate::lexical::widths(&self);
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
        let Operator::Closed(ClosedOperator::Compute { bindings, .. }) =
            &self.nodes[input as usize].operator
        else {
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
                Operator::Join(a, b) | Operator::Closed(C::Join { left: a, right: b }) => {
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

    fn uses_lexical(&self, select: impl Fn(TermOp) -> bool) -> bool {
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
    pub(crate) fn needs_vocabulary(&self) -> bool {
        self.lexical_reads()
            || !self.disclosure.bindings.is_empty()
            || self
                .nodes
                .iter()
                .enumerate()
                .any(|(i, node)| match &node.operator {
                    Operator::Filter(_, _) => true,
                    Operator::Closed(_) => !crate::reads_closed::sites(self, i).is_empty(),
                    _ => false,
                })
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
        let d = &self.disclosure;
        // Preserve the exact version-six bytes for unaffected requests.
        let mut w = Encoding(b"sparq.noir-query.plan\0".to_vec(), &self.parameters);
        if self.scalar_program {
            let mapping = self.unicode_mapping();
            let render = self.renders_numbers();
            let aggregate_expression = self.nodes.iter().any(|node| {
                matches!(&node.operator,
                    Operator::Closed(crate::plan_closed::ClosedOperator::Group { aggregates, .. })
                    if aggregates.iter().any(|a| a.expression))
            });
            let mut flags = Capability::Scalars as u32;
            for (flag, enabled) in [
                (Capability::FoldedTerms, !self.folded_terms.is_empty()),
                (Capability::LexicalReads, self.lexical_reads()),
                (Capability::Unicode, mapping.is_some()),
                (Capability::FloatOutput, render),
                (Capability::NumericGroup, self.numeric_group()),
                (
                    Capability::NumericPredicate,
                    self.uses_lexical(|op| op == TermOp::NumericPredicate),
                ),
                (Capability::AggregateExpression, aggregate_expression),
            ] {
                if enabled {
                    flags |= flag as u32;
                }
            }
            w.u8(EXTENDED_PLAN_VERSION);
            w.u32(flags);
            if render {
                w.0.extend(crate::float_output::digest());
            }
            if let Some(mapping) = mapping {
                w.0.extend(mapping.digest);
            }
            // In addition to statement binding, pin the exact RDF constants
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
        }
        if *d == Default::default() && !self.scalar_program {
            w.u8(6);
        } else {
            if !self.scalar_program {
                w.u8(7);
            }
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
                    w.expr::<true>(e);
                }
                Operator::Project(a) => {
                    w.u8(4);
                    w.u32(*a);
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
    // The original core IN-list encoding includes its capacity. Closed
    // operators use the fixed list size implicitly in their legacy format.
    pub(crate) fn expr<const CORE: bool>(&mut self, e: &Expr) {
        match e {
            Expr::Call(op, args) => {
                self.u8(7);
                self.u8(*op as u8);
                self.len(args.len());
                for arg in args {
                    self.expr::<CORE>(arg);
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
                self.expr::<CORE>(a);
                self.expr::<CORE>(b);
            }
            Expr::And(a, b) => {
                self.u8(2);
                self.expr::<CORE>(a);
                self.expr::<CORE>(b);
            }
            Expr::Or(a, b) => {
                self.u8(3);
                self.expr::<CORE>(a);
                self.expr::<CORE>(b);
            }
            Expr::Not(a) => {
                self.u8(4);
                self.expr::<CORE>(a);
            }
            Expr::In(a, bs) => {
                self.u8(5);
                self.expr::<CORE>(a);
                self.len(bs.len());
                for b in bs {
                    self.expr::<CORE>(b);
                }
            }
            Expr::InList {
                value,
                start,
                count,
            } => {
                self.u8(6);
                self.expr::<CORE>(value);
                self.u32(*start);
                self.u32(*count);
                if CORE {
                    self.u32(IN_CAPACITY as u32);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lower::lower, plan_closed::with_row_bounds, Error};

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
