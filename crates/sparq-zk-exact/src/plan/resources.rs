//! The bounds below are accumulated during lowering, before wallet access.
use super::*;
use sparq_merkle_suite::columns;

/// Physical storage and maximum live occurrences, in lowering order.
#[derive(Debug, Clone)]
pub struct Intermediate {
    pub operator: &'static str,
    pub physical_rows: usize,
    pub live_rows: usize,
    pub variables: usize,
}

/// How to interpret the reported expression widths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidthEncoding {
    /// The ordinary typed term representation, including fixed-point bounds.
    Term,
    /// The issuer signs the result identity or the components used to
    /// reconstruct it. For `IRIPATH2` these are a prefix selector and a
    /// suffix digest. The request supplies BASE. Only serialized widths apply.
    SignedIdentity,
    /// A terminal product verified by its inverse interval. No scaled
    /// result cell is allocated. Decimal precision and lexical width apply.
    Product,
}

/// Upper bounds for an expression that can depend on a credential.
#[derive(Debug, Clone)]
pub struct Width {
    pub encoding: WidthEncoding,
    /// Fixed-point magnitude for Term only. Zero in other encodings is unused.
    pub magnitude_scaled: u128,
    pub fractional_digits: u32,
    pub lexical_bytes: usize,
    pub iri_bytes: usize,
}

/// The query preview counts encoded answer bytes. Request previews include
/// the carrier, proof and any pinned trust-list content as well.
#[derive(Default, Debug, Clone)]
pub struct ResourceReport {
    /// The plan's canonical list, also available when the request omitted it.
    pub conditions: Vec<crate::Condition>,
    pub schema: u64,
    pub slots: u8,
    pub triples_per_slot: usize,
    pub lexical_bytes: usize,
    pub iri_bytes: usize,
    pub path_edges: usize,
    pub steps: Vec<Intermediate>,
    pub expressions: Vec<Width>,
    pub public_projection: bool,
    /// Both endpoints evaluate a SELECT suffix on the released core bag.
    pub public_tail: bool,
    /// Why a previously ordinary closed SELECT needed a folded template.
    /// A successful fold still leaves `first_failure` empty.
    pub ordinary_failure: Option<String>,
    pub result_rows: usize,
    pub blank_labels: usize,
    pub work: usize,
    pub encoded_bytes: usize,
    /// Serialized setup size for a checked request, including the source.
    /// Zero means unmeasured in a plan preview or after an earlier failure,
    /// and is the value for every post-quantum request, which has no setup.
    pub setup_bytes: usize,
    /// Comparison key bits and equality variables, including repetitions.
    /// The early guard charges 160 bytes per bit, independently of setup sizing.
    pub comparison_bits: usize,
    pub first_failure: Option<String>,
}
impl ResourceReport {
    pub(super) fn comparisons(&mut self, pairs: usize, width: usize) -> Result<()> {
        self.comparison_bits = self
            .comparison_bits
            .saturating_add(pairs.saturating_mul(width));
        self.check(
            "comparison key bytes",
            self.comparison_bits.saturating_mul(160),
            crate::artifacts::MAX_ARTIFACT,
        )
    }
    pub(crate) fn profile(&mut self, schema: u64, slots: u8) -> Result<()> {
        self.schema = schema;
        self.slots = slots;
        self.triples_per_slot = columns::capacity(schema).ok_or(Error::Issuer)?;
        self.lexical_bytes = columns::WIDE_TEXT_BYTES;
        self.iri_bytes = columns::WIDE_IRI_BYTES;
        self.path_edges = VERTICES / 2;
        Ok(())
    }
    pub(crate) fn check(&mut self, name: &str, n: usize, max: usize) -> Result<()> {
        if n > max {
            self.first_failure
                .get_or_insert_with(|| format!("{name} {n} > {max}"));
            return Err(Error::Capacity);
        }
        Ok(())
    }
    pub(crate) fn finish(mut self, r: Result<crate::Plan>) -> Self {
        if let Err(e) = r {
            self.first_failure.get_or_insert_with(|| format!("{e:?}"));
        }
        self
    }
    pub(super) fn step(
        &mut self,
        op: &Op,
        physical_rows: usize,
        live_rows: usize,
        variables: usize,
    ) {
        let operator = match op {
            Op::Scan(..) => "scan",
            Op::Values(..) => "values",
            Op::Filter(..) => "filter",
            Op::Project(..) => "project",
            Op::Extend(..) => "extend",
            Op::Order(..) => "order",
            Op::Distinct(..) => "distinct",
            Op::Slice(_, _, Some(_), _) => "quantity slice",
            Op::Slice(..) => "slice",
            Op::Hide(..) => "hide",
            Op::Closure(..) => "closure",
            Op::Construct(..) => "construct",
            Op::Group(..) => "group",
            Op::Graph(..) => "graph",
            Op::Binary(t, ..) => match t {
                Binary::Join => "join",
                Binary::Semi => "semijoin",
                Binary::Minus => "minus",
                Binary::Union => "union",
                Binary::Optional(_) => "left join",
            },
        };
        self.steps.push(Intermediate {
            operator,
            physical_rows,
            live_rows,
            variables,
        });
    }

    /// One predicate of page 0, with the rows before and after.
    pub(super) fn compaction(&mut self, physical_rows: usize, live_rows: usize) {
        self.steps.push(Intermediate {
            operator: "compaction",
            physical_rows,
            live_rows,
            variables: 0,
        });
    }

    pub(super) fn answer(&mut self, p: &Program, public: Option<&Release>) -> Result<()> {
        if let Some(r) = public {
            if let Some(s) = &r.select {
                self.result_rows = s.rows.len();
                self.encoded_bytes = s.json().to_string().len();
            } else if let Some(g) = &r.graph {
                self.result_rows = g.len();
                self.encoded_bytes = g.json().to_string().len();
            }
            return Ok(());
        }
        // A JSON escape takes at most six bytes per input byte. Issued
        // literals have a bounded language tag or a known datatype. The
        // only longer literal is a canonical ASCII holder key. Legal IRIs
        // contain neither JSON escapes nor control characters.
        let mut term = 1152.max(
            p.params
                .iter()
                .map(|v| 128 + 6 * v.to_string().len())
                .max()
                .unwrap_or(0),
        );
        if let Some(resolver) = &p.resolver {
            self.expressions.push(Width {
                encoding: WidthEncoding::SignedIdentity,
                magnitude_scaled: 0,
                fractional_digits: 0,
                lexical_bytes: 0,
                iri_bytes: resolver.output_bytes(),
            });
            term = term.max(128 + resolver.output_bytes());
        }
        if let Some(product) = p.product {
            // A terminal product is represented by an inverse interval,
            // not a scaled field result. Report the full typed width.
            self.expressions.push(Width {
                encoding: WidthEncoding::Product,
                magnitude_scaled: 0,
                fractional_digits: if product.square() { 36 } else { 0 },
                lexical_bytes: 41,
                iri_bytes: 0,
            });
        }
        if let Some(text) = &p.text {
            let lexical_bytes = text.bytes();
            self.expressions.push(Width {
                encoding: if matches!(text, text::Transform::Unary(_)) {
                    WidthEncoding::SignedIdentity
                } else {
                    WidthEncoding::Term
                },
                magnitude_scaled: 0,
                fractional_digits: 0,
                lexical_bytes,
                iri_bytes: if matches!(text, text::Transform::Unary(columns::text::View::Iri)) {
                    lexical_bytes
                } else {
                    0
                },
            });
            term = term.max(128 + 6 * lexical_bytes);
        }
        if let Some(projection) = &p.projection {
            let lexical_bytes = projection.bytes();
            self.expressions.push(Width {
                encoding: WidthEncoding::Term,
                magnitude_scaled: 0,
                fractional_digits: 0,
                lexical_bytes,
                iri_bytes: 0,
            });
            let mut select = p.blank().select.expect("single projected column");
            let head = select.json().to_string().len();
            select.rows.push(vec![Some(projection.largest_cell()?)]);
            let row = select.json().to_string().len() - head;
            self.encoded_bytes = head + row * self.result_rows + self.result_rows.saturating_sub(1);
            return Ok(());
        }
        if let Some(names) = &p.names {
            let head = p.blank().select.unwrap().json().to_string().len();
            let row = 3
                + p.tail.as_ref().map_or(0, |tail| tail.extra_bytes)
                + names
                    .iter()
                    .map(|name| term + 4 + 6 * name.len())
                    .sum::<usize>();
            self.encoded_bytes = head + row * self.result_rows;
        } else if p.construct() {
            let row = term + 2 * columns::WIDE_IRI_BYTES + 64;
            self.check("canonical graph bytes", row * self.result_rows, 131072)?;
            self.encoded_bytes = 16 + row * self.result_rows;
        }
        Ok(())
    }
}
