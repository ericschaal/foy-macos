//! Overlap independent work with texture reads.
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

// The Metal scheduler can wait on the first dependent instruction even
// with independent dot products available later in the block. Find one
// contiguous group so its internal order and rounding stay unchanged.
fn vertex_products(after: &[Statement], first: u32) -> Option<(usize, usize, usize)> {
    let second = after.iter().take(8).position(|s| !s.pure_arithmetic())?;
    let (other, _, _) = after[second].explicit_read()?;
    let mut pending = BTreeSet::from([first]);
    let reads_pending = |s: &Statement, pending: &BTreeSet<u32>| {
        let mut dependent = false;
        s.visit_inputs(|args| {
            dependent |= args.iter().any(|arg| {
                matches!(arg,
                    Lane::Value {base: Base::Result { id, .. } | Base::Named(id, _), ..}
                    if pending.contains(id)
                )
            });
        });
        dependent
    };
    if after[..=second].iter().any(|s| reads_pending(s, &pending)) {
        return None;
    }
    pending.insert(other);
    let at = second + 1;
    let mut wait = 0;
    let mut count = 0;
    let mut dots = 0;
    for s in after[at..].iter().take(64) {
        let (id, dot) = match s {
            Statement::Pair(id, pair)
                if matches!(pair.as_ref(), Pair::SinCos(_) | Pair::Sin(_) | Pair::Cos(_)) =>
            {
                (*id, false)
            }
            _ if s.pure_arithmetic() => {
                let (id, _, _, key) = s.arithmetic()?;
                (id, matches!(key.opcode, Op::Dp3 | Op::Dp4))
            }
            _ => break,
        };
        // Do not move multi-result definitions. Both results share an ID.
        if matches!(s, Statement::Pair(..)) || reads_pending(s, &pending) {
            if count != 0 {
                break;
            }
            pending.insert(id);
            wait += 1;
        } else {
            count += 1;
            dots += usize::from(dot);
        }
    }
    (wait >= 2 && dots >= 2).then_some((at, at + wait, at + wait + count))
}

impl Block {
    pub(super) fn overlap_vertex_products(&mut self) {
        for i in 0..self.len() {
            if let Some((id, _, _)) = self.0[i].explicit_read()
                && let Some((at, first, end)) = vertex_products(&self.0[i + 1..], id)
            {
                self.0[i + 1 + at..i + 1 + end].rotate_right(end - first);
                break;
            }
        }
    }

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
