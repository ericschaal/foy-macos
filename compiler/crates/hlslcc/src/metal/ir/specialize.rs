//! Specialize a uniform blend only when its zero-weight path can skip a
//! texture request. Keep the original branch for every other weight.
use super::*;

// Charge nested arms too. A short outer block can contain a large subtree.
fn clone_budget(remaining: usize, block: &Block) -> Option<usize> {
    block
        .0
        .iter()
        .flat_map(Statement::children)
        .try_fold(remaining.checked_sub(block.len())?, clone_budget)
}

// Look for a broadcast multiplier tested by the surrounding branch.
fn zero_arm(s: &Statement, defs: &Definitions) -> Option<(Predicate, Lane, Block)> {
    let Statement::Flow(f) = s else { return None };
    let Flow::If(test @ Predicate::Test(condition, _), yes, Some(_)) = f.as_ref() else {
        return None;
    };
    let comparison = defs.scalar(*condition)?;
    if !matches!(comparison.opcode, Op::Lt | Op::Ge) || !schedule::sampling_branch(s) {
        return None;
    }
    clone_budget(64, yes)?;
    let mut zero = yes.clone();
    for stmt in zero.0.iter_mut().rev() {
        let Statement::Define {
            ty: Float,
            width: 2..=4,
            rhs:
                Expression::Arithmetic {
                    key,
                    in_loop: false,
                },
            ..
        } = stmt
        else {
            continue;
        };
        if key.opcode != Op::Mad {
            continue;
        }
        for (index, factor) in key.args[..2].iter().enumerate() {
            let weight = factor.lanes[0];
            if !matches!(
                weight,
                Lane::Value {
                    base: Base::Constant(..),
                    ..
                }
            ) || !factor.values().iter().all(|&v| v == weight)
                || !comparison.args.iter().any(|arg| arg.values() == [weight])
            {
                continue;
            }
            // Zero the other factor, retaining the original addend and saturation.
            Rc::make_mut(key).args[1 - index]
                .lanes
                .fill(Lane::Literal(0));
            return Some((test.clone(), weight, zero));
        }
    }
    None
}

// Collect the exclusive backward slice up to the nearest explicit-level read.
// A retained instruction pins all its inputs, even if it is itself a sample.
fn exclusive_read(before: &[Statement], live: &mut Live) -> Option<usize> {
    for (i, s) in before.iter().enumerate().rev().take(32) {
        if matches!(s, Statement::Flow(flow) if matches!(flow.as_ref(), Flow::Merge { .. })) {
            continue;
        }
        let (id, read) = s.movable_id()?;
        if live.values[id as usize] {
            s.visit_inputs(|lanes| live.keep(lanes));
        } else if read {
            s.explicit_read()?;
            return Some(i);
        }
    }
    None
}

impl Block {
    pub(super) fn specialize_weight(&mut self, defs: &Definitions) {
        // Version at most one top-level branch, never an already cloned path.
        let Some((i, (test, weight, mut zero))) = self
            .0
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, s)| zero_arm(s, defs).map(|arm| (i, arm)))
        else {
            return;
        };
        let mut live = Live::new(defs);
        for s in &self.0[i + 1..] {
            s.visit_all_inputs(&mut |lanes| live.keep(lanes));
        }
        let live_out = live.values.clone();
        self.0[i].visit_inputs(|lanes| live.keep(lanes));
        zero.eliminate_dead(&mut live);
        let Some(first) = exclusive_read(&self.0[..i], &mut live) else {
            return;
        };
        let tail = self.0.split_off(i + 1);
        let mut fallback = Self(
            self.0
                .extract_if(first.., |s| {
                    matches!(s, Statement::Flow(f) if matches!(f.as_ref(), Flow::If(..)))
                        || s.movable_id()
                            .is_some_and(|(id, _)| !live.values[id as usize])
                })
                .collect(),
        );
        let delayed = self.sink_cutout_samples(&mut zero, &mut fallback, &live_out);
        self.flow(Flow::ZeroWeight {
            test,
            weight,
            zero,
            fallback,
        });
        self.0.extend(delayed);
        self.0.extend(tail);
    }
}
