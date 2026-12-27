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

fn uniform_branch(s: &Statement) -> bool {
    matches!(s, Statement::Flow(f) if matches!(f.as_ref(), Flow::If(..)))
        && can_cross(s)
        && s.children().all(|b| !b.any(&|stmt| !can_cross(stmt)))
}

pub(super) fn sampling_branch(s: &Statement) -> bool {
    uniform_branch(s)
        && s.children()
            .any(|b| b.any(&|stmt| stmt.explicit_read().is_some()))
}

fn immutable_inputs(s: &Statement, mut used: impl FnMut(u32)) -> bool {
    let mut valid = true;
    s.visit_inputs(|lanes| {
        for lane in lanes {
            if let Lane::Value { base, .. } = lane {
                match base {
                    Base::Input(..) | Base::Flat(_) | Base::Constant(..) => (),
                    Base::Result { id, .. } => used(*id),
                    _ => valid = false,
                }
            }
        }
    });
    valid
}

// Take only a contiguous chain rooted in stage inputs and constants. In
// particular, no phi, gradient snapshot or branch-local value can move.
fn next_sample(after: &[Statement]) -> Option<(usize, usize)> {
    let end = after.iter().take(8).position(|s| !s.pure_arithmetic())?;
    Some((sample_start(&after[..=end])?, end))
}

fn sample_start(before: &[Statement]) -> Option<usize> {
    let end = before.len().checked_sub(1)?;
    before[end].simple_sample_id()?;
    let mut needed = BTreeSet::new();
    for (i, s) in before.iter().enumerate().rev().take(8) {
        if i < end && (!s.pure_arithmetic() || !needed.remove(&s.movable_id()?.0)) {
            return None;
        }
        if !immutable_inputs(s, |id| {
            needed.insert(id);
        }) {
            return None;
        }
        if needed.is_empty() {
            return Some(i);
        }
    }
    None
}

fn reads_pending(s: &Statement, pending: &BTreeSet<u32>) -> bool {
    let mut dependent = false;
    s.visit_all_inputs(&mut |args| {
        dependent |= args.iter().any(|arg| {
            matches!(arg,
                Lane::Value {base: Base::Result { id, .. } | Base::Named(id, _), ..}
                if pending.contains(id)
            )
        });
    });
    dependent
}

fn implicit(s: &Statement) -> Option<u32> {
    let (id, _, texture::Texel::Vector(Float), sample) = s.resource_sample()? else {
        return None;
    };
    (matches!(sample.sampling, texture::Sampling::Implicit)
        && sample.layer.is_none()
        && sample.clamp.is_none()
        && sample.offset.is_none())
    .then_some(id)
}

// Preserve the definition site and make the read assign its value on
// each path. The original declaration dominates all three exits.
fn defer_read(s: &mut Statement) -> Statement {
    if let Statement::Texture(op) = s
        && let texture::TextureOp::Read { id, result, .. } = op.as_mut()
    {
        *result = texture::ReadResult::Assign;
        let decl = Flow::Choice {
            id: *id,
            ty: Float,
            width: 4,
        };
        std::mem::replace(s, Statement::Flow(Box::new(decl)))
    } else {
        unreachable!("both reads were matched by implicit")
    }
}

// Keep the samples together, in source order. Sink the early sample's
// consumers past the join only if this shortens multiple live ranges.
struct Cutout {
    early: usize,
    kill: usize,
    coords: usize,
    consumers: BTreeSet<u32>,
}

fn cutout(before: &[Statement], fallback: &Block, live_out: &[bool]) -> Option<Cutout> {
    let late = implicit(before.last()?)?;
    let coords = sample_start(before)?;
    let start = coords.saturating_sub(96);
    // MSL 2.3 keeps helper lanes after discard. Require an existing implicit
    // read after that discard and only quad-uniform branches along the way.
    let kill = before[start..coords].iter().rposition(|s| {
        matches!(s, Statement::Flow(f) if matches!(f.as_ref(), Flow::Discard { mode: DiscardMode::Pixel(_), .. }))
    })? + start;
    let early = before[start..kill]
        .iter()
        .position(|s| implicit(s).is_some())?
        + start;
    sample_start(&before[early..=early])?;
    let mut consumers = BTreeSet::from([implicit(&before[early])?]);
    let mut carried = 0;
    for (i, s) in before.iter().enumerate().take(coords).skip(early + 1) {
        if reads_pending(s, &consumers) {
            let Statement::Define { id, width, .. } = s else {
                return None;
            };
            if !s.pure_arithmetic() || !immutable_inputs(s, |_| {}) {
                return None;
            }
            consumers.insert(*id);
            if live_out[*id as usize] {
                carried += width;
            }
        } else if i != kill
            && s.movable_id().is_none()
            && !matches!(s, Statement::Flow(f) if matches!(f.as_ref(), Flow::Merge { .. }))
            && !uniform_branch(s)
        {
            return None;
        }
    }
    // Two extra copies of both reads and the coordinate chain. Short slices
    // also changed fast-math rounding under shader validation on M5 Pro.
    let growth = 2 * (1 + before.len() - coords);
    if consumers.len() - 1 <= growth || carried <= 4 || !live_out[late as usize] {
        return None;
    }
    // Coordinates become branch-local, so none may escape either path.
    for s in &before[coords..before.len() - 1] {
        let id = s.movable_id()?.0;
        if live_out[id as usize] {
            return None;
        }
        consumers.insert(id);
    }
    consumers.insert(late);
    // The zero path is a subset of the original branch's dependencies.
    (!fallback.0.iter().any(|s| reads_pending(s, &consumers))).then_some(Cutout {
        early,
        kill,
        coords,
        consumers,
    })
}

// The Metal scheduler can wait on the first dependent instruction even
// with independent dot products available later in the block. Find one
// contiguous group so its internal order and rounding stay unchanged.
fn vertex_products(after: &[Statement], first: u32) -> Option<(usize, usize, usize)> {
    let second = after.iter().take(8).position(|s| !s.pure_arithmetic())?;
    let (other, _, _) = after[second].explicit_read()?;
    let mut pending = BTreeSet::from([first]);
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
    pub(super) fn sink_cutout_samples(
        &mut self,
        zero: &mut Block,
        fallback: &mut Block,
        live_out: &[bool],
    ) -> Vec<Statement> {
        let Some(Cutout {
            early,
            kill,
            coords,
            consumers,
        }) = cutout(&self.0, fallback, live_out)
        else {
            return vec![];
        };
        let Some(Statement::Flow(f)) = fallback.0.last_mut() else {
            return vec![];
        };
        let Flow::If(_, yes, Some(no)) = f.as_mut() else {
            return vec![];
        };

        // Only a group without covered survivors can skip the implicit reads.
        // Partially covered quads still need every lane for derivatives.
        if let Statement::Flow(f) = &mut self.0[kill]
            && let Flow::Discard { mode, .. } = f.as_mut()
            && let DiscardMode::Pixel(output) = *mode
        {
            *mode = DiscardMode::Group(output);
        }
        let end = self.len() - 1;
        let mut reads = Vec::with_capacity(end - coords + 2);
        reads.push(defer_read(&mut self.0[early]));
        let late = defer_read(&mut self.0[end]);
        reads.extend(self.0.drain(coords..end));
        reads.push(late);
        let delayed = self
            .0
            .extract_if(
                early..,
                |s| matches!(s, Statement::Define { id, .. } if consumers.contains(id)),
            )
            .collect();

        // Define both texels on every exit, including in safe math.
        zero.0.extend_from_slice(&reads);
        yes.0.extend_from_slice(&reads);
        no.0.extend(reads);
        delayed
    }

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
