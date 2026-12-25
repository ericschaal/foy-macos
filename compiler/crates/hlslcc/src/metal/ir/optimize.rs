//! Run these passes once, after control flow and derivative placement are final.
//! Rewrites keep the result ID, so subsequent passes see the replacement's uses.
use super::*;

impl Block {
    // Every translation test also checks that a final cleanup would be a no-op.
    #[cfg(test)]
    pub(in crate::metal) fn check_final_liveness(&self, defs: &Definitions) -> Result<()> {
        let mut cleaned = self.clone();
        cleaned.eliminate_dead(&mut Live::new(defs));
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
        threads: Option<[u32; 3]>,
    ) {
        match stage {
            Stage::Compute => {
                self.fold_lookups(defs, &mut lookup::Lookups::default());
                self.refine_division(Some(defs));
            }
            Stage::Fragment => self.refine_division(None),
            Stage::Vertex => (),
        }
        self.eliminate_dead(&mut Live::new(defs));
        if let Some(size) = threads {
            self.prove_shared_bounds(size, defs);
        }
        if stage == Stage::Vertex {
            if normals != 0 && self.uses_any(&[Op::Rsq]) {
                self.guard_normals(normals, rows, &mut Live::new(defs));
            }
            self.overlap_vertex_products();
        }
        if stage == Stage::Fragment {
            if self.uses_any(&[Op::Movc, Op::Mad]) {
                self.sink_branches(defs, &mut Live::new(defs));
            }
            self.schedule_march();
            let folded = self.fold_array_arms(defs);
            self.reuse_array_samples(folded);
            // Folded array arms already keep several projections live at once.
            if !folded {
                self.overlap_samples();
                self.specialize_weight(defs);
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
                    if let Some(select) = tables.fold(*id, key.opcode, &key.args) {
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
            if key.opcode != Op::Div {
                continue;
            }
            let [x, d] = key.args.as_ref() else { continue };
            if x.abs || x.negate || d.abs || d.negate {
                continue;
            }
            // A loop-invariant vector divisor can share its reciprocal across iterations.
            let mode = match compute {
                Some(defs) if integer_ratio(defs, x, d) => Ratio::Bounded,
                None if *in_loop
                    && d.values().len() > 1
                    && d.values().iter().all(Lane::uniform)
                    && !x.values().iter().all(Lane::uniform) =>
                {
                    Ratio::UniformDivisor
                }
                _ => continue,
            };
            *rhs = Expression::Ratio {
                key: key.clone(),
                mode,
            };
        }
    }

    pub(super) fn eliminate_dead(&mut self, live: &mut Live) {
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
    let cast = |lane: &Lane| defs.arithmetic(lane.result_id()?).map(|k| k.opcode);
    let divisor = &d.values()[0];
    divisor.uniform()
        && cast(divisor) == Some(Op::Utof)
        && d.values().iter().all(|v| v == divisor)
        && x.values()
            .iter()
            .all(|v| matches!(cast(v), Some(Op::Itof | Op::Utof)))
}
