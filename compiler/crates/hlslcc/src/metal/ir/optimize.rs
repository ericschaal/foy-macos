//! Run these passes once, after control flow and derivative placement are final.
//! Rewrites keep the result ID, so subsequent passes see the replacement's uses.
use super::*;

impl Block {
    // Every translation test also checks that a final cleanup would be a no-op.
    #[cfg(test)]
    pub(in crate::metal) fn check_final_liveness(&self, defs: &Definitions) -> Result<()> {
        let mut cleaned = self.clone();
        cleaned.eliminate_dead(&mut Live::new(defs.0.len()));
        let mut before = String::new();
        let mut after = String::new();
        self.render(&mut before)?;
        cleaned.render(&mut after)?;
        assert_eq!(before, after, "late rewrite invalidated liveness");
        Ok(())
    }

    pub(in crate::metal) fn optimize(
        &mut self,
        stage: Stage,
        defs: &Definitions,
        normals: u32,
        rows: &[Row],
    ) {
        match stage {
            Stage::Compute => {
                self.fold_lookups(defs, &mut lookup::Lookups::default());
                self.refine_division(Some(defs));
            }
            Stage::Fragment => self.refine_division(None),
            Stage::Vertex => (),
        }
        self.eliminate_dead(&mut Live::new(defs.0.len()));
        if stage == Stage::Vertex && normals != 0 && self.uses(Op::Rsq) {
            self.guard_normals(normals, rows, &mut Live::new(defs.0.len()));
        }
        if stage == Stage::Fragment && (self.uses(Op::Movc) || self.uses(Op::Mad)) {
            self.sink_branches(defs, &mut Live::new(defs.0.len()));
        }
        if stage == Stage::Fragment {
            self.schedule_march();
            if !self.fold_array_arms(defs) {
                self.reuse_array_samples();
            }
        }
    }

    // Both passes need only the original casts and roots. Neither rewrites those.
    fn fold_lookups(&mut self, defs: &Definitions, tables: &mut lookup::Lookups) {
        for statement in &mut self.0 {
            for block in statement.children_mut() {
                block.fold_lookups(defs, tables);
            }
            let Statement::Define {
                id, ty: Uint, rhs, ..
            } = statement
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

    fn refine_division(&mut self, compute: Option<&Definitions>) {
        for statement in &mut self.0 {
            for block in statement.children_mut() {
                block.refine_division(compute);
            }
            let Statement::Define { rhs, .. } = statement else {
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
        for statement in self.0.iter_mut().rev() {
            if matches!(statement, Statement::Define { id, .. } if !live.values[*id as usize]) {
                continue;
            }
            // A scheduled march tests values defined inside its check and step.
            statement.visit_inputs(|args| live.keep(args));
            for block in statement.children_mut().rev() {
                block.eliminate_dead(live);
            }
        }
        self.0.retain(|statement| match statement {
            Statement::Output(_)
            | Statement::Pair(..)
            | Statement::Interpolate { .. }
            | Statement::Record(_)
            | Statement::Flow(_)
            | Statement::Buffer(_)
            | Statement::Texture(_) => true,
            Statement::Snapshot(id) => live.heads.contains(id),
            Statement::Define { id, .. } => live.values[*id as usize],
        });
    }
}

// Integer casts bound every nonzero magnitude to [1, 2^32]. Only a broadcast
// unsigned divisor guarantees a positive zero for the zero-scale case.
fn integer_ratio(defs: &Definitions, x: &Source, d: &Source) -> bool {
    let cast = |lane: &Lane| match lane {
        Lane::Value {
            base: Base::Result { id, .. },
            ..
        } => defs.arithmetic(*id).map(|k| Op::from_u32(k.opcode)),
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
