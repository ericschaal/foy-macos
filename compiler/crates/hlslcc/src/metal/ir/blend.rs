//! Guard a costly blend weight when the endpoints are identical. Keep the
//! original expression for the whole quad if any pixel needs the weight.
use super::*;
use texture::{Fetch, Sampling, TextureOp};

fn vector_id(src: &Source) -> Option<u32> {
    let Lane::Value {
        base: Base::Result { id, width, .. },
        ..
    } = src.lanes[0]
    else {
        return None;
    };
    (src.size == width && src.values().iter().enumerate().all(|(i,lane)| {
        matches!(lane, Lane::Value {base: Base::Result {id:n,..},component,..} if *n == id && *component == (width>1).then_some(i as u8))
    })).then_some(id)
}

fn gather(ids: &mut BTreeSet<u32>, lanes: &[Lane]) {
    for lane in lanes {
        if let Lane::Value {
            base: Base::Result { id, .. },
            ..
        } = lane
        {
            ids.insert(*id);
        }
    }
}

impl Statement {
    // Limit motion to immutable reads and pure expressions in one straight line.
    fn movable_id(&self) -> Option<(u32, bool)> {
        match self {
            Self::Define {
                id,
                rhs: Expression::Arithmetic { key, .. },
                ..
            } if !crate::alu::derivative(Op::from_u32(key.opcode)) => Some((*id, false)),
            Self::Define {
                id,
                rhs: Expression::Ratio { .. },
                ..
            } => Some((*id, false)),
            Self::Texture(op) => match op.as_ref() {
                TextureOp::Read {
                    id,
                    view: View::Resource(_),
                    fetch: Fetch::Sample(sample),
                    sparse: false,
                    ..
                } if matches!(sample.sampling, Sampling::Implicit | Sampling::Level(_)) => {
                    Some((*id, true))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

impl Block {
    pub(super) fn guard_blend(
        &self,
        end: usize,
        defs: &Definitions,
        live: &Live,
    ) -> Option<(usize, Self)> {
        let Statement::Define {
            id,
            ty: Float,
            width: 2..=4,
            rhs: rhs @ Expression::Arithmetic { key, in_loop: true },
        } = &self.0[end - 1]
        else {
            return None;
        };
        if key.opcode != Op::Mad.to_u32()
            || key.saturate
            || key.args.iter().any(|a| a.abs || a.negate)
        {
            return None;
        }
        let [weight, delta, base] = key.args.as_ref() else {
            return None;
        };
        let diff = defs.arithmetic(vector_id(delta)?)?;
        let [x, y] = diff.args.as_ref() else {
            return None;
        };
        if diff.opcode != Op::Add.to_u32()
            || diff.saturate
            || x.abs
            || y.abs
            || x.negate == y.negate
        {
            return None;
        }
        let (negative, endpoint) = if x.negate { (x, y) } else { (y, x) };
        // Bit equality with a normal literal avoids NaN, infinity, signed zero
        // and subnormal corner cases. Saturation guarantees a finite weight.
        if negative.values() != base.values()
            || !endpoint
                .values()
                .iter()
                .all(|v| matches!(v, Lane::Literal(bits) if f32::from_bits(*bits).is_normal()))
            || !weight
                .values()
                .iter()
                .all(|&v| defs.scalar(v).is_some_and(|k| k.saturate))
        {
            return None;
        }
        let mut needed = BTreeSet::new();
        let mut fixed = BTreeSet::new();
        gather(&mut needed, weight.values());
        gather(&mut fixed, delta.values());
        gather(&mut fixed, base.values());
        let mut moved = Vec::new();
        let mut reads = 0;
        // Bound the lookback even on adversarial chains of nested blends.
        for (i, s) in self.0[..end - 1].iter().enumerate().rev().take(64) {
            let Some((result, read)) = s.movable_id() else {
                break;
            };
            let exclusive =
                needed.remove(&result) && !fixed.contains(&result) && !live.values[result as usize];
            if exclusive {
                moved.push(i);
                reads += usize::from(read);
                s.visit_inputs(|args| gather(&mut needed, args));
            } else {
                s.visit_inputs(|args| gather(&mut fixed, args));
            }
            if needed.is_empty() {
                break;
            }
        }
        // A quad vote and dependent branch must avoid several texture reads.
        if reads < 2 {
            return None;
        }
        let begin = *moved.last()?;
        let mut block = Self::default();
        let mut body = Self::default();
        for (i, statement) in self.0[..end - 1].iter().enumerate().skip(begin) {
            let mut s = statement.clone();
            if moved.last() == Some(&i) {
                moved.pop();
                // A conditional divide no longer amortizes a speculative reciprocal.
                if let Statement::Define { rhs, .. } = &mut s
                    && let Expression::Ratio {
                        key,
                        bounded: false,
                    } = rhs
                {
                    *rhs = Expression::Arithmetic {
                        key: key.clone(),
                        in_loop: true,
                    };
                }
                body.0.push(s);
            } else {
                block.0.push(s);
            }
        }
        body.flow(Flow::Set {
            id: *id,
            rhs: rhs.clone(),
        });
        block.flow(Flow::Blend {
            id: *id,
            base: base.values().into(),
            endpoint: endpoint.values().into(),
            body,
        });
        Some((begin, block))
    }
}
