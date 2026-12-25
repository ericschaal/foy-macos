//! Overlap an unconditional read with a preceding uniform sampling branch.
//! Keep implicit derivatives in the same quad and never speculate a new read.
use super::*;

fn can_cross(s: &Statement) -> bool {
    match s {
        Statement::Flow(flow) => match flow.as_ref() {
            Flow::If(Predicate::Test(test, _), ..) => test.uniform(),
            Flow::Merge { .. } | Flow::Assign { mask: None, .. } => true,
            _ => false,
        },
        // Moving across implicit sampling changed fast-math rounding on M5 Pro.
        _ => s.pure_arithmetic() || s.explicit_read().is_some(),
    }
}

pub(super) fn sampling_branch(s: &Statement) -> bool {
    matches!(s, Statement::Flow(f) if matches!(f.as_ref(), Flow::If(..)))
        && can_cross(s)
        && s.children().all(|b| !b.any(&|stmt| !can_cross(stmt)))
        && s.children()
            .any(|b| b.any(&|stmt| stmt.explicit_read().is_some()))
}

// Take only a contiguous chain rooted in stage inputs and constants. In
// particular, no phi, gradient snapshot or branch-local value can move.
fn next_sample(after: &[Statement]) -> Option<(usize, usize)> {
    let end = after.iter().take(8).position(|s| !s.pure_arithmetic())?;
    after[end].simple_sample_id()?;
    let mut needed = BTreeSet::new();
    for i in (0..=end).rev() {
        let s = &after[i];
        if i < end && !needed.remove(&s.movable_id()?.0) {
            return None;
        }
        let mut available = true;
        s.visit_inputs(|lanes| {
            for lane in lanes {
                let Lane::Value { base, .. } = lane else {
                    continue;
                };
                match base {
                    Base::Input(..) | Base::Flat(_) | Base::Constant(..) => (),
                    Base::Result { id, .. } => {
                        needed.insert(*id);
                    }
                    _ => available = false,
                }
            }
        });
        if !available {
            return None;
        }
        if needed.is_empty() {
            return Some((i, end));
        }
    }
    None
}

impl Block {
    pub(super) fn overlap_samples(&mut self) {
        // At most one extra texel lives across the branch.
        for i in (0..self.len()).rev() {
            if sampling_branch(&self.0[i])
                && let Some((first, last)) = next_sample(&self.0[i + 1..])
            {
                self.0[i..=i + 1 + last].rotate_right(last - first + 1);
            }
        }
    }
}
