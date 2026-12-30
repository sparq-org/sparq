//! A row-preserving SELECT suffix. Both endpoints replace its input with
//! VALUES over projected variables. Only the core bag enters the relation.
use super::*;
use spargebra::term::GroundTerm;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::plan) struct Tail {
    // The original projection, order and extensions over an empty VALUES.
    template: Query,
    // Positions in the final projection, and the subset actually read,
    // indexed in core order. No hidden binding can enter VALUES.
    core: Vec<usize>,
    inputs: Vec<usize>,
    keys: Option<BTreeSet<Variable>>,
    pub(in crate::plan) extra_bytes: usize,
}

fn operand(key: &OrderExpression) -> &E {
    let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = key;
    e
}

impl Tail {
    pub(in crate::plan) fn split(query: &Query) -> Option<(Query, Self)> {
        let mut template = query.clone();
        let Query::Select {
            pattern: G::Project { inner, variables },
            base_iri,
            dataset: None,
        } = &mut template
        else {
            return None;
        };
        if variables.len() > 16
            || variables.iter().collect::<BTreeSet<_>>().len() != variables.len()
        {
            return None;
        }
        let mut reads = BTreeSet::new();
        let mut allowed = |expr: &E| {
            let mut inputs = BTreeSet::new();
            let ok = classify::scalar_reads(expr, 1, &mut |v| {
                inputs.insert(v.clone());
                variables.contains(v)
            });
            if ok {
                reads.extend(inputs);
            }
            ok
        };
        let mut keys = None;
        let mut input = match inner.as_mut() {
            G::OrderBy { inner, expression } => {
                if !expression.iter().all(|key| allowed(operand(key))) {
                    return None;
                }
                keys = Some(
                    expression
                        .iter()
                        .filter_map(|key| match operand(key) {
                            E::Variable(v) => Some(v.clone()),
                            _ => None,
                        })
                        .collect(),
                );
                inner.as_mut()
            }
            other => other,
        };
        let mut derived = BTreeSet::new();
        // Stop at the first expression that needs the core. In particular,
        // the parser aliases aggregate results from a hidden variable here.
        // Keep that alias and GROUP in the circuit. A later ORDER BY can
        // still use the released aggregate, without reading its members.
        while let G::Extend {
            expression,
            variable,
            ..
        } = &*input
        {
            if !variables.contains(variable) || !allowed(expression) {
                break;
            }
            if !derived.insert(variable.clone()) {
                return None;
            }
            let G::Extend { inner, .. } = input else {
                unreachable!()
            };
            input = inner.as_mut();
        }
        if derived.is_empty() && keys.is_none() {
            return None;
        }
        // An extension cannot replace an existing column, even through a
        // nested projection. Keep the original in-scope variable bound.
        let mut scope = BTreeSet::new();
        input.on_in_scope_variable(|v| {
            scope.insert(v.clone());
        });
        if !scope.is_disjoint(&derived) || scope.len() + derived.len() > 16 {
            return None;
        }
        let core: Vec<_> = (0..variables.len())
            .filter(|&i| !derived.contains(&variables[i]))
            .collect();
        let columns: Vec<_> = core.iter().map(|&i| variables[i].clone()).collect();
        let inputs: Vec<_> = (0..columns.len())
            .filter(|&i| reads.contains(&columns[i]))
            .collect();
        let table = G::Values {
            variables: inputs.iter().map(|&i| columns[i].clone()).collect(),
            bindings: vec![],
        };
        let core_query = Query::Select {
            dataset: None,
            base_iri: base_iri.clone(),
            pattern: G::Project {
                inner: Box::new(std::mem::replace(input, table)),
                variables: columns,
            },
        };
        Some((
            core_query,
            Self {
                template,
                core,
                inputs,
                keys,
                extra_bytes: 0,
            },
        ))
    }

    pub(in crate::plan) fn ordered(&self) -> bool {
        self.keys.is_some()
    }

    fn variables(&self) -> &[Variable] {
        let Query::Select {
            pattern: G::Project { variables, .. },
            ..
        } = &self.template
        else {
            unreachable!()
        };
        variables
    }

    fn empty(&self) -> Select {
        Select {
            variables: self
                .variables()
                .iter()
                .map(|v| v.as_str().to_owned())
                .collect(),
            rows: vec![],
        }
    }

    // Plain keys must determine the RDF terms, including spelling. Numeric
    // and temporal values can tie with different spellings, so keep their
    // existing authenticated tie order unless the domain proves uniqueness.
    pub(in crate::plan) fn check(
        &mut self,
        columns: &[bounds::Column],
        rows: usize,
        report: &mut ResourceReport,
    ) -> Result<bool> {
        let variables = self.variables();
        let name = |i: usize| &variables[self.core[i]];
        if self.inputs.iter().any(|&i| columns[i].blank) {
            return Err(NO);
        }
        if let Some(keys) = &self.keys {
            for (i, column) in columns.iter().enumerate() {
                if !column.unbound && !(keys.contains(name(i)) && column.unique_key) {
                    return Err(NO);
                }
            }
        }
        let inputs = self.inputs.iter().map(|&i| (name(i).clone(), columns[i]));
        report.public_tail = true;
        let budget = Budget::tail(&self.template, rows, inputs);
        budget.check(report)?;
        self.extra_bytes = variables
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.core.contains(i))
            .map(|(_, v)| budget.encoded_cell(v) + 4 + 6 * v.as_str().len())
            .sum();
        Ok(budget.selection)
    }

    pub(in crate::plan) fn recover(&self, presented: &Select, limit: usize) -> Result<Select> {
        let names = self.variables();
        if presented.rows.len() > limit
            || !names
                .iter()
                .map(Variable::as_str)
                .eq(presented.variables.iter().map(String::as_str))
            || presented.rows.iter().any(|r| r.len() != names.len())
        {
            return Err(Error::Encoding);
        }
        Ok(Select {
            variables: self
                .core
                .iter()
                .map(|&i| presented.variables[i].clone())
                .collect(),
            rows: presented
                .rows
                .iter()
                .map(|r| self.core.iter().map(|&i| r[i].clone()).collect())
                .collect(),
        })
    }

    // Evaluate the projected expressions and the ORDER BY operands under
    // the same rules. An ORDER BY itself must never reach that evaluator.
    fn before_order(mut query: Query) -> Result<sparq_engine::QueryResult> {
        let Query::Select {
            pattern: G::Project { inner, .. },
            base_iri,
            ..
        } = &mut query
        else {
            unreachable!()
        };
        let versions = &["1.2".into()];
        let G::OrderBy {
            inner: child,
            expression,
        } = inner.as_mut()
        else {
            return evaluate(query, versions);
        };
        let order = std::mem::take(expression);
        *inner = std::mem::take(child);
        let base_iri = base_iri.clone();
        let mut result = evaluate(query, versions)?;
        let width = result.vars.len();
        let ordinal = result.vars.last().ok_or(NO)?.clone();
        let key = (0..)
            .map(|i| Variable::new_unchecked(format!("__key{i}")))
            .find(|v| !result.vars.contains(v))
            .expect("finite projection");
        let mut keys = Vec::with_capacity(order.len());
        let mut next = width;
        for item in order {
            let desc = matches!(item, OrderExpression::Desc(_));
            let (OrderExpression::Asc(expr) | OrderExpression::Desc(expr)) = item;
            if let E::Variable(v) = &expr {
                keys.push((result.vars.iter().position(|x| x == v).ok_or(NO)?, desc));
                continue;
            }

            // ORDER BY can have many operands. Keep the algebra shallow and
            // materialize only the columns each computed key actually reads.
            let mut reads = BTreeSet::new();
            classify::scalar_reads(&expr, 1, &mut |v| {
                reads.insert(v.clone());
                true
            });
            let inputs: Vec<_> = result
                .vars
                .iter()
                .enumerate()
                .filter_map(|(i, v)| reads.contains(v).then_some(i))
                .collect();
            let mut variables: Vec<_> = inputs.iter().map(|&i| result.vars[i].clone()).collect();
            variables.push(ordinal.clone());
            let bindings = bindings(&result.rows, &inputs)?;
            let query = Query::Select {
                dataset: None,
                base_iri: base_iri.clone(),
                pattern: G::Project {
                    inner: Box::new(G::Extend {
                        inner: Box::new(G::Values {
                            variables,
                            bindings,
                        }),
                        variable: key.clone(),
                        expression: expr,
                    }),
                    variables: vec![ordinal.clone(), key.clone()],
                },
            };
            for mut row in evaluate(query, versions)?.rows {
                let value = row.pop().ok_or(NO)?;
                let at = pop_index(&mut row)?;
                let target = result.rows.get_mut(at).ok_or(NO)?;
                if target.len() != next || !row.is_empty() {
                    return Err(Error::Encoding);
                }
                target.push(value);
            }
            keys.push((next, desc));
            next += 1;
        }
        order::sort(&mut result.rows, &keys)?;
        for row in &mut result.rows {
            row.truncate(width);
        }
        Ok(result)
    }

    pub(in crate::plan) fn run(&self, core: &Select) -> Result<Select> {
        if core.rows.is_empty() {
            return Ok(self.empty());
        }
        let mut query = self.template.clone();
        let Query::Select {
            pattern, base_iri, ..
        } = &mut query
        else {
            unreachable!()
        };
        let G::Project { inner, variables } = pattern else {
            unreachable!()
        };
        // Carry an ordinal for unobserved columns, in particular blank
        // nodes which cannot be represented by a SPARQL VALUES constant.
        let ordinal = (0..)
            .map(|i| Variable::new_unchecked(format!("__row{i}")))
            .find(|v| !variables.contains(v))
            .expect("finite projection");
        variables.push(ordinal.clone());
        let mut table = inner.as_mut();
        while let G::OrderBy { inner, .. } | G::Extend { inner, .. } = table {
            table = inner.as_mut();
        }
        let G::Values {
            variables,
            bindings: cells,
        } = table
        else {
            unreachable!()
        };
        variables.push(ordinal);
        *cells = bindings(&core.rows, &self.inputs)?;
        // A presentation is untrusted. Recheck the actual widths before
        // preparing any expression, including branches that might be lazy.
        Budget::measure(pattern, base_iri.as_ref().map_or(0, |b| b.as_str().len()))
            .check(&mut ResourceReport::default())?;
        let mut result = Self::before_order(query)?;
        let mut output = self.empty();
        if result.rows.len() != core.rows.len()
            || !result
                .vars
                .iter()
                .take(output.variables.len())
                .map(Variable::as_str)
                .eq(output.variables.iter().map(String::as_str))
        {
            return Err(Error::Encoding);
        }
        let mut seen = vec![false; core.rows.len()];
        for mut row in result.rows.drain(..) {
            let index = pop_index(&mut row)?;
            let used = seen.get_mut(index).ok_or(Error::Encoding)?;
            if std::mem::replace(used, true) || row.len() != output.variables.len() {
                return Err(Error::Encoding);
            }
            for (i, &j) in self.core.iter().enumerate() {
                row[j].clone_from(&core.rows[index][i]);
            }
            output.rows.push(row);
        }
        Ok(output)
    }
}

fn bindings(rows: &[Vec<Option<Term>>], inputs: &[usize]) -> Result<Vec<Vec<Option<GroundTerm>>>> {
    let mut values = Vec::with_capacity(rows.len());
    for (n, row) in rows.iter().enumerate() {
        let mut binding = Vec::with_capacity(inputs.len() + 1);
        for &i in inputs {
            binding.push(match row.get(i).ok_or(Error::Encoding)? {
                None => None,
                Some(Term::NamedNode(t)) => Some(GroundTerm::NamedNode(t.clone())),
                Some(Term::Literal(l)) if l.direction().is_none() => {
                    Some(GroundTerm::Literal(l.clone()))
                }
                _ => return Err(Error::Encoding),
            });
        }
        binding.push(Some(GroundTerm::Literal(oxrdf::Literal::from(n as i64))));
        values.push(binding);
    }
    Ok(values)
}

fn pop_index(row: &mut Vec<Option<Term>>) -> Result<usize> {
    let Some(Some(Term::Literal(at))) = row.pop() else {
        return Err(Error::Encoding);
    };
    at.value().parse::<usize>().map_err(|_| Error::Encoding)
}
