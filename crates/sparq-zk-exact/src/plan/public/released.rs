//! Deterministic local calculations after disclosure.
use super::*;

/// A local calculation on one already released SELECT column.
#[derive(Clone, Copy, Debug)]
pub enum ReleasedOperation {
    /// SPARQL STR, including long IRIs.
    Str,
    /// SPARQL UCASE.
    Upper,
    /// SPARQL LCASE.
    Lower,
    /// SPARQL SUM with the engine's strict numeric capacity checks.
    Sum,
    /// SPARQL AVG with the engine's strict numeric capacity checks.
    Average,
}

impl Select {
    /// Apply a fixed SPARQL expression to an already disclosed bag.
    /// Returns one column named result. Verify the original answer separately.
    /// This local, unaudited calculation confers no proof on its output.
    pub fn calculate_released(&self, column: &str, op: ReleasedOperation) -> Result<Self> {
        let mut indices = self
            .variables
            .iter()
            .enumerate()
            .filter(|(_, name)| name.as_str() == column);
        let (index, _) = indices.next().ok_or(NO)?;
        if indices.next().is_some() || self.rows.len() > 256 {
            return Err(NO);
        }
        let expression = match op {
            ReleasedOperation::Str => "STR",
            ReleasedOperation::Upper => "UCASE",
            ReleasedOperation::Lower => "LCASE",
            ReleasedOperation::Sum => "SUM",
            ReleasedOperation::Average => "AVG",
        };
        // Parse only fixed templates. Splice terms as algebra, never as source.
        let mut query = SparqlParser::new()
            .parse_query(&format!(
                "SELECT ({expression}(?input) AS ?result) WHERE {{ VALUES ?input {{ }} }}"
            ))
            .map_err(|_| NO)?;
        let Query::Select { pattern, .. } = &mut query else {
            return Err(NO);
        };
        let mut leaf = &mut *pattern;
        while let G::Project { inner, .. } | G::Extend { inner, .. } | G::Group { inner, .. } = leaf
        {
            leaf = inner;
        }
        let G::Values { bindings, .. } = leaf else {
            return Err(NO);
        };
        for row in &self.rows {
            if row.len() != self.variables.len() {
                return Err(NO);
            }
            let cell = row[index]
                .clone()
                .map(TryInto::try_into)
                .transpose()
                .map_err(|_| NO)?;
            bindings.push(vec![cell]);
        }
        Budget::measure(pattern, 0).check(&mut ResourceReport::default())?;
        let result = execute(
            query,
            &["1.2".into()],
            &sparq_engine::QueryBudget {
                canonical_answers: true,
                strict_numeric_capacity: true,
                max_rows: Some(MAX_ROWS),
                max_bytes: Some(16 * 1024 * 1024),
                ..Default::default()
            },
        )?;
        Ok(Self {
            variables: result.vars.iter().map(|v| v.as_str().to_owned()).collect(),
            rows: result.rows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn released_expressions_match_engine() {
        use ReleasedOperation::*;
        let iri = format!("<https://example.org/{}>", "a".repeat(300));
        for (op, f, terms) in [
            (Str, "STR", iri.as_str()),
            (Upper, "UCASE", "'straße' 'café'@fr UNDEF"),
            (Lower, "LCASE", "'ÉTÉ' 'ÉTÉ'"),
            (Sum, "SUM", "9999999999999999999.0 9999999999999999999.0"),
            (
                Average,
                "AVG",
                "9999999999999999999.0 9999999999999999997.0",
            ),
        ] {
            let run = |expr: &str| {
                sparq_engine::query(
                    &sparq_core::Graph::new(),
                    &format!("VERSION '1.2' SELECT {expr} WHERE {{ VALUES ?x {{ {terms} }} }}"),
                )
                .unwrap()
            };
            let s = Select {
                variables: vec!["x".into()],
                rows: run("?x").rows,
            };
            let actual = s
                .calculate_released("x", op)
                .unwrap_or_else(|e| panic!("{f} {e:?}"));
            let expected = run(&format!("({f}(?x) AS ?result)"));
            assert_eq!(actual.rows, expected.rows, "{f}");
            assert!(actual.rows[0][0].is_some());
        }
    }
}
