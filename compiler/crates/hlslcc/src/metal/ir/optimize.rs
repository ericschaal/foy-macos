//! Run these passes once, after control flow and derivative placement are final.
//! Rewrites keep the result ID, so subsequent passes see the replacement's uses.
use super::*;

impl Block {
    pub(in crate::metal) fn optimize(&mut self, plan: &plan::Plan, live: &mut Live) {
        match plan.stage {
            Stage::Compute => {
                let defs = self.definitions(plan.body.len());
                self.fold_lookups(&defs);
                self.refine_division(Some(&defs));
            }
            Stage::Fragment => self.refine_division(None),
            Stage::Vertex => (),
        }
        if plan.stage == Stage::Fragment && self.uses(Op::Movc) {
            self.eliminate_dead(&mut live.clone());
            self.sink_uniform_choices(live);
        } else {
            self.eliminate_dead(live);
        }
    }

    // Both passes need only the original casts and roots. Neither rewrites those.
    fn definitions(&self, len: usize) -> Vec<Option<Rc<ValueKey>>> {
        let mut defs = vec![None; len];
        for line in &self.0 {
            if let Statement::Define {
                id,
                rhs: Expression::Arithmetic { key, .. },
                ..
            } = &line.statement
            {
                defs[*id as usize] = Some(key.clone());
            }
        }
        defs
    }

    fn fold_lookups(&mut self, defs: &[Option<Rc<ValueKey>>]) {
        let mut tables = lookup::Lookups::default();
        for line in &mut self.0 {
            let Statement::Define {
                id, ty: Uint, rhs, ..
            } = &mut line.statement
            else {
                continue;
            };
            match rhs {
                Expression::Clamped(cast) => tables.seed(*id, &cast.0, cast.1.values(), defs),
                Expression::Arithmetic { key, .. } if !key.saturate => {
                    let opcode = Op::from_u32(key.opcode);
                    if let Some(select) = tables.fold(*id, opcode, &key.args) {
                        *rhs = Expression::Select(Rc::new(select));
                    }
                }
                _ => (),
            }
        }
    }

    fn refine_division(&mut self, compute: Option<&[Option<Rc<ValueKey>>]>) {
        for line in &mut self.0 {
            let Statement::Define { rhs, .. } = &mut line.statement else {
                continue;
            };
            let Expression::Arithmetic { key, in_loop } = rhs else {
                continue;
            };
            if key.opcode != Op::Div.to_u32() {
                continue;
            }
            let [x, d] = key.args.as_ref() else { continue };
            if x.abs || x.negate || d.abs || d.negate {
                continue;
            }
            // A loop-invariant vector divisor can share its reciprocal across iterations.
            let eligible = match compute {
                Some(defs) => integer_ratio(defs, x, d),
                None => {
                    *in_loop
                        && d.values().len() > 1
                        && d.values().iter().all(Lane::uniform)
                        && !x.values().iter().all(Lane::uniform)
                }
            };
            if eligible {
                *rhs = Expression::Ratio {
                    key: key.clone(),
                    bounded: compute.is_some(),
                };
            }
        }
    }

    fn eliminate_dead(&mut self, live: &mut Live) {
        // Phi assignments break cycles. All arithmetic inputs precede their uses.
        // Copies of a peeled iteration share IDs and keep the union of their uses.
        for line in self.0.iter().rev() {
            if let Statement::Define { id, rhs, .. } = &line.statement
                && live.values[*id as usize]
            {
                rhs.visit_inputs(|args| live.keep(args));
            }
        }
        self.0.retain(|line| match &line.statement {
            Statement::Effect(_) | Statement::Record(_) => true,
            Statement::Snapshot(id) => live.heads.contains(id),
            Statement::Define { id, .. } => live.values[*id as usize],
        });
    }
}

// Integer casts bound every nonzero magnitude to [1, 2^32]. Only a broadcast
// unsigned divisor guarantees a positive zero for the zero-scale case.
fn integer_ratio(defs: &[Option<Rc<ValueKey>>], x: &Source, d: &Source) -> bool {
    let cast = |lane: &Lane| match lane {
        Lane::Value {
            base: Base::Result { id, .. },
            ..
        } => defs[*id as usize].as_ref().map(|k| Op::from_u32(k.opcode)),
        _ => None,
    };
    let divisor = &d.values()[0];
    divisor.uniform()
        && cast(divisor) == Some(Op::Utof)
        && d.values().iter().all(|v| v == divisor)
        && x.values()
            .iter()
            .all(|v| matches!(cast(v), Some(Op::Itof | Op::Utof)))
}
