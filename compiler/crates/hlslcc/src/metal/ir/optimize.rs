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
        if stage == Stage::Compute {
            self.fold_lookups(defs, &mut lookup::Lookups::default());
        }
        self.lower_binary(stage, defs);
        self.eliminate_dead(&mut Live::new(defs));
        if let Some(size) = threads {
            self.prove_shared_bounds(size, defs);
        }
        if stage == Stage::Vertex {
            if normals != 0 && self.uses_any(&[Op::Rsq]) {
                self.guard_normals(normals, rows, &mut Live::new(defs));
            }
            self.overlap_vertex_products();
            if self.uses_any(&[Op::Movc]) {
                self.sink_branches(stage, defs, &mut Live::new(defs));
            }
            self.specialize_transform();
        }
        if stage == Stage::Fragment {
            if self.uses_any(&[Op::Movc, Op::Mad]) {
                self.sink_branches(stage, defs, &mut Live::new(defs));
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

    fn lower_binary(&mut self, stage: Stage, defs: &Definitions) {
        for statement in &mut self.0 {
            for block in statement.children_mut() {
                block.lower_binary(stage, defs);
            }
            let Statement::Define { rhs, .. } = statement else {
                continue;
            };
            let Expression::Arithmetic { key, in_loop } = rhs else {
                continue;
            };
            let [x, y] = key.args.as_ref() else { continue };
            if x.abs || x.negate || y.abs || y.negate {
                continue;
            }
            let function = match (stage, key.opcode) {
                (_, Op::Or) if !key.saturate => {
                    if let Some(value) = ordered_mask(defs, x, y) {
                        *rhs = Expression::Ordered(Rc::new(value.clone()));
                    }
                    continue;
                }
                // Reassociating projected coordinates can shift the phase between vertex passes.
                (Stage::Vertex, Op::Add)
                    if x.values() != y.values() && scalar_dot(defs, x) && scalar_dot(defs, y) =>
                {
                    BinaryFn::OrderedAdd
                }
                (Stage::Compute, Op::Div) if integer_ratio(defs, x, y) => BinaryFn::BoundedRatio,
                // A loop-invariant vector divisor can share its reciprocal across iterations.
                (Stage::Fragment, Op::Div)
                    if *in_loop
                        && y.values().len() > 1
                        && y.values().iter().all(Lane::uniform)
                        && !x.values().iter().all(Lane::uniform) =>
                {
                    BinaryFn::UniformRatio
                }
                _ => continue,
            };
            *rhs = Expression::Binary {
                key: key.clone(),
                function,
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
            | Statement::Transform(_)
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

// (x < 0) | (0 < x) | (x == 0) is an ordered comparison, even if the
// three masks were combined in a different order. Follow only whole results.
fn ordered_mask<'a>(defs: &'a Definitions, x: &Source, y: &Source) -> Option<&'a Source> {
    let binary = |src: &Source| {
        let key = defs.arithmetic(vector_id(src)?)?;
        let [a, b] = key.args.as_ref() else {
            return None;
        };
        if key.saturate || src.abs || src.negate {
            return None;
        }
        Some((key.opcode, a, b))
    };
    let (a, b, last) = match (binary(x)?, binary(y)?) {
        ((Op::Or, a, b), last) | (last, (Op::Or, a, b)) => (a, b, last),
        _ => return None,
    };
    let zero = |s: &Source| s.values().iter().all(|v| matches!(v, Lane::Literal(0)));
    let mut value = None;
    let mut tests = 0;
    for cmp in [binary(a)?, binary(b)?, last] {
        let (src, bit) = match cmp {
            (Op::Lt, src, z) if zero(z) => (src, 1),
            (Op::Lt, z, src) if zero(z) => (src, 2),
            (Op::Eq, src, z) if zero(z) => (src, 4),
            (Op::Eq, z, src) if zero(z) => (src, 4),
            _ => return None,
        };
        if src.abs || src.negate || *value.get_or_insert(src) != src {
            return None;
        }
        tests |= bit;
    }
    value.filter(|_| tests == 7)
}

fn scalar_dot(defs: &Definitions, arg: &Source) -> bool {
    let &[lane] = arg.values() else { return false };
    defs.scalar(lane)
        .is_some_and(|k| matches!(k.opcode, Op::Dp2 | Op::Dp3 | Op::Dp4))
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
