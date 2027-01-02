//! Project the complete solution bag onto the variables the template reads.
use super::Builder;
use crate::{
    capacity::row_bucket,
    construct::{check_pairs, Slot},
    plan::{Operator, Slot as Binding},
    Error,
};
use spargebra::term::{TermPattern, TriplePattern};

fn index<T: Eq>(values: &mut Vec<T>, value: T) -> u32 {
    values.iter().position(|x| *x == value).unwrap_or_else(|| {
        values.push(value);
        values.len() - 1
    }) as u32
}

impl Builder {
    pub(super) fn construct(&mut self, template: Vec<TriplePattern>) -> Result<(), Error> {
        // Refuse templates that cannot fit even the smallest projection bucket.
        check_pairs(row_bucket(1)?, template.len())?;
        let input = self.plan.result;
        let mut variables = Vec::new();
        let mut blanks = Vec::new();
        let mut slot = |term: TermPattern| -> Result<Slot, Error> {
            if let TermPattern::BlankNode(b) = term {
                return Ok(Slot::Blank(index(&mut blanks, b) + 1));
            }
            Ok(match self.slot(&term)? {
                Binding::Parameter(p) => Slot::Constant(p),
                Binding::Variable(v) => Slot::Column(index(&mut variables, v)),
            })
        };
        self.plan.template = template
            .into_iter()
            .map(|t| Ok([slot(t.subject)?, slot(t.predicate.into())?, slot(t.object)?]))
            .collect::<Result<_, Error>>()?;
        // A sorted slice must break complete ties on the columns that
        // actually reach the template, excluding hidden WHERE bindings.
        let source = &mut self.plan.nodes[input as usize];
        let hides_bindings = source
            .output
            .variables
            .iter()
            .any(|v| !variables.contains(v));
        if matches!(source.operator, Operator::Ordered { .. }) {
            source.output.variables = variables;
        } else {
            self.plan.result = self.push(Operator::Project(input), variables)?;
        }
        // Different hidden bindings can produce the same graph. Keep the
        // complete private bag through any window, then collapse equal
        // projections unless each occurrence creates fresh template blanks.
        if hides_bindings && blanks.is_empty() {
            let projected = self.plan.result;
            self.plan.result = self.push(Operator::Distinct(projected), self.schema(projected))?;
        }
        Ok(())
    }
}
