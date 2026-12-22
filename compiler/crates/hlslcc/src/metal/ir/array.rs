//! Fold congruent explicit-LOD texture-array blend arms behind layer checks.
//! Reusing the blended result keeps one live value instead of every raw texel.
use super::*;
use texture::{Fetch, Sample, Sampling, Texel, TextureOp};

const MAX_GROUPS: usize = 4;
const MAX_CONGRUENCE_DEPTH: u8 = 8;

struct Arm {
    start: usize,
    end: usize,
    layer: Lane,
    res_id: u32,
    ty: Type,
    width: usize,
    reads: usize,
}

fn array_read(statement: &Statement) -> Option<(u32, View, &Sample, Lane)> {
    let Statement::Texture(op) = statement else {
        return None;
    };
    let TextureOp::Read {
        id,
        view: view @ View::Resource(_),
        texel: Texel::Vector(Float),
        fetch: Fetch::Sample(sample),
        sparse: false,
    } = op.as_ref()
    else {
        return None;
    };
    let (Sampling::Level(_), Some(layer)) = (&sample.sampling, &sample.layer) else {
        return None;
    };
    if layer.abs || layer.negate || sample.clamp.is_some() {
        return None;
    }
    let lane = layer.lanes[0];
    (!matches!(lane, Lane::Literal(_))).then_some((*id, *view, sample, lane))
}

fn explicit_read(statement: &Statement) -> Option<(u32, View, &Sample)> {
    let Statement::Texture(op) = statement else {
        return None;
    };
    let TextureOp::Read {
        id,
        view: view @ View::Resource(_),
        texel: Texel::Vector(Float),
        fetch: Fetch::Sample(sample),
        sparse: false,
    } = op.as_ref()
    else {
        return None;
    };
    (matches!(sample.sampling, Sampling::Level(_)) && sample.clamp.is_none())
        .then_some((*id, *view, sample))
}

fn arm_arithmetic(statement: &Statement) -> Option<(u32, Type, usize, &ValueKey)> {
    let (id, ty, width, key) = statement.arithmetic()?;
    (ty == Float && !crate::alu::derivative(Op::from_u32(key.opcode)))
        .then_some((id, ty, width, key))
}

fn is_derivative(statement: &Statement) -> bool {
    match statement {
        Statement::Texture(op) => matches!(op.as_ref(), TextureOp::Gradients { .. }),
        Statement::Define {
            rhs: Expression::Arithmetic { key, .. },
            ..
        } => crate::alu::derivative(Op::from_u32(key.opcode)),
        _ => false,
    }
}

fn visit_block_inputs(block: &Block, visit: &mut impl FnMut(&[Lane])) {
    for s in &block.0 {
        visit_stmt_inputs(s, visit);
    }
}

fn visit_stmt_inputs(statement: &Statement, visit: &mut impl FnMut(&[Lane])) {
    statement.visit_inputs(|lanes| visit(lanes));
    if let Statement::Flow(flow) = statement {
        match flow.as_ref() {
            Flow::If(_, yes, no) => {
                visit_block_inputs(yes, visit);
                if let Some(no) = no {
                    visit_block_inputs(no, visit);
                }
            }
            Flow::Loop(_, body) | Flow::Blend { body, .. } => visit_block_inputs(body, visit),
            Flow::Tail {
                sample, fallback, ..
            } => {
                visit_block_inputs(sample, visit);
                visit_block_inputs(fallback, visit);
            }
            Flow::March(m) => {
                visit_block_inputs(&m.check, visit);
                visit_block_inputs(&m.step, visit);
                visit_block_inputs(&m.shade, visit);
            }
            _ => (),
        }
    }
}

fn is_componentwise(op: Op) -> bool {
    use Op::*;
    matches!(
        op,
        Add | Mul
            | Mad
            | Min
            | Max
            | Mov
            | Movc
            | Frc
            | Rcp
            | Rsq
            | Sqrt
            | Exp
            | Log
            | Div
            | Round_ne
            | Round_ni
            | Round_pi
            | Round_z
            | Iadd
            | IMul
            | UMul
            | IMad
            | UMad
            | And
            | Or
            | Xor
            | Not
            | Eq
            | Ne
            | Lt
            | Ge
            | IEq
            | INe
            | ILt
            | IGe
            | ULt
            | UGe
            | Ftoi
            | Ftou
            | Itof
            | Utof
    )
}

fn matching_sources(a: &Source, b: &Source, mut lanes: impl FnMut(Lane, Lane) -> bool) -> bool {
    a.size == b.size
        && a.abs == b.abs
        && a.negate == b.negate
        && a.values()
            .iter()
            .zip(b.values())
            .all(|(&x, &y)| lanes(x, y))
}

// Prove bit-equality of `a` and `b` whenever `bits(la) == bits(lb)`, tracing
// through pure arithmetic and immutable explicit-LOD texture lookups.
fn congruent(
    a: Lane,
    b: Lane,
    la: Lane,
    lb: Lane,
    defs: &Definitions,
    reads: &HashMap<u32, (View, &Sample)>,
    depth: u8,
) -> bool {
    prove_lanes(a, b, [la, lb], defs, reads, depth, &mut BTreeSet::new())
}

fn prove_lanes(
    a: Lane,
    b: Lane,
    layers: [Lane; 2],
    defs: &Definitions,
    reads: &HashMap<u32, (View, &Sample)>,
    depth: u8,
    proven: &mut BTreeSet<(Lane, Lane, u8)>,
) -> bool {
    if a == b || [a, b] == layers || [b, a] == layers {
        return true;
    }
    if depth == 0 {
        return false;
    }
    // Swizzles can revisit the same pair eight times per dot. Keep the depth limit per path.
    if proven.contains(&(a, b, depth)) {
        return true;
    }
    let ok = matching_definitions(a, b, defs, reads, |x, y| {
        prove_lanes(x, y, layers, defs, reads, depth - 1, proven)
    });
    if ok {
        proven.insert((a, b, depth));
    }
    ok
}

fn matching_definitions(
    a: Lane,
    b: Lane,
    defs: &Definitions,
    reads: &HashMap<u32, (View, &Sample)>,
    mut lane_ok: impl FnMut(Lane, Lane) -> bool,
) -> bool {
    let (
        Lane::Value {
            base: Base::Result { id: id_a, .. },
            component: comp_a,
            ty: ty_a,
        },
        Lane::Value {
            base: Base::Result { id: id_b, .. },
            component: comp_b,
            ty: ty_b,
        },
    ) = (a, b)
    else {
        return false;
    };
    if ty_a != ty_b {
        return false;
    }
    if let (Some(ka), Some(kb)) = (defs.arithmetic(id_a), defs.arithmetic(id_b)) {
        let op = Op::from_u32(ka.opcode);
        if ka.opcode != kb.opcode
            || ka.saturate != kb.saturate
            || ka.fused_mad != kb.fused_mad
            || ka.args.len() != kb.args.len()
            || crate::alu::derivative(op)
        {
            return false;
        }
        if is_componentwise(op) {
            let ia = usize::from(comp_a.unwrap_or(0));
            let ib = usize::from(comp_b.unwrap_or(0));
            return ka.args.iter().zip(&kb.args).all(|(xa, xb)| {
                xa.abs == xb.abs
                    && xa.negate == xb.negate
                    && ia < usize::from(xa.size)
                    && ib < usize::from(xb.size)
                    && lane_ok(xa.lanes[ia], xb.lanes[ib])
            });
        }
        return ka.width == kb.width
            && comp_a == comp_b
            && ka
                .args
                .iter()
                .zip(&kb.args)
                .all(|(xa, xb)| matching_sources(xa, xb, &mut lane_ok));
    }
    if let (Some(&(va, sa)), Some(&(vb, sb))) = (reads.get(&id_a), reads.get(&id_b)) {
        if comp_a != comp_b || va != vb || sa.slot != sb.slot || sa.offset != sb.offset {
            return false;
        }
        let (Sampling::Level(lod_a), Sampling::Level(lod_b)) = (&sa.sampling, &sb.sampling) else {
            return false;
        };
        let layer_ok = match (&sa.layer, &sb.layer) {
            (None, None) => true,
            (Some(xa), Some(xb)) => matching_sources(xa, xb, &mut lane_ok),
            _ => false,
        };
        return layer_ok
            && matching_sources(&sa.position, &sb.position, &mut lane_ok)
            && matching_sources(lod_a, lod_b, lane_ok);
    }
    false
}

#[test]
fn repeated_dot_inputs_need_one_comparison_per_level() {
    let depth = MAX_CONGRUENCE_DEPTH;
    let layers = [0, 1].map(|c| Lane::Value {
        base: Base::Input(0, false),
        ty: Float,
        component: Some(c),
    });
    let mut defs = Definitions::new(2 * usize::from(depth));
    let mut pair = layers;
    for level in 0..depth {
        for (i, lane) in pair.iter_mut().enumerate() {
            let id = 2 * u32::from(level) + i as u32;
            let arg = Source {
                size: 4,
                lanes: [*lane; 4],
                abs: false,
                negate: false,
            };
            let key = Rc::new(ValueKey {
                opcode: Op::Dp4.to_u32(),
                saturate: false,
                fused_mad: false,
                width: 1,
                args: Box::new([arg.clone(), arg]),
            });
            defs.define(
                id,
                &Expression::Arithmetic {
                    key,
                    in_loop: false,
                },
            );
            *lane = Lane::Value {
                base: Base::Result {
                    id,
                    uniform: false,
                    width: 1,
                },
                ty: Float,
                component: None,
            };
        }
    }
    let reads = HashMap::new();
    let mut proven = BTreeSet::new();
    let [a, b] = pair;
    let mut compare = |limit| prove_lanes(a, b, layers, &defs, &reads, limit, &mut proven);
    assert!(compare(depth));
    assert!(!compare(depth - 1));
    assert_eq!(proven.len(), usize::from(depth));
}

fn stmt_def_id(statement: &Statement) -> Option<u32> {
    match statement {
        Statement::Texture(op) => match op.as_ref() {
            TextureOp::Read { id, .. } => Some(*id),
            _ => None,
        },
        Statement::Define { id, .. } => Some(*id),
        _ => None,
    }
}

fn parse_arm(
    stmts: &[Statement],
    start: usize,
    last_use: &[usize],
    exact_len: Option<usize>,
) -> Option<Arm> {
    let (first_id, _, _, layer) = array_read(&stmts[start])?;
    let mut defined = vec![first_id];
    let mut reads = 1usize;
    let mut best = None;
    let limit = match exact_len {
        Some(len) => start.checked_add(len)?.min(stmts.len()),
        None => (start + 24).min(stmts.len()),
    };
    for (j, stmt) in stmts.iter().enumerate().take(limit).skip(start + 1) {
        if let Some((id, _, _, l)) = array_read(stmt) {
            if l != layer {
                break;
            }
            defined.push(id);
            reads += 1;
        } else if let Some((id, ty, width, _)) = arm_arithmetic(stmt) {
            let mut uses_local = false;
            stmt.visit_inputs(|lanes| {
                for lane in lanes {
                    if let Lane::Value {
                        base: Base::Result { id: src, .. },
                        ..
                    } = lane
                        && defined.contains(src)
                    {
                        uses_local = true;
                    }
                }
            });
            if !uses_local {
                break;
            }
            let closed = defined.iter().all(|&d| last_use[d as usize] <= j);
            defined.push(id);
            if closed && last_use[id as usize] > j {
                let candidate = Arm {
                    start,
                    end: j,
                    layer,
                    res_id: id,
                    ty,
                    width,
                    reads,
                };
                if exact_len.is_none_or(|len| j - start + 1 == len) {
                    best = Some(candidate);
                }
            }
        } else {
            break;
        }
    }
    best
}

fn arms_congruent(
    stmts: &[Statement],
    a: &Arm,
    b: &Arm,
    defs: &Definitions,
    reads: &HashMap<u32, (View, &Sample)>,
) -> bool {
    let len = a.end - a.start + 1;
    if len != b.end - b.start + 1 || a.layer == b.layer || a.ty != b.ty || a.width != b.width {
        return false;
    }
    let ids_a: Vec<u32> = stmts[a.start..=a.end]
        .iter()
        .filter_map(stmt_def_id)
        .collect();
    let ids_b: Vec<u32> = stmts[b.start..=b.end]
        .iter()
        .filter_map(stmt_def_id)
        .collect();
    if ids_a.len() != len || ids_b.len() != len {
        return false;
    }
    let lane_ok = |x: Lane, y: Lane| -> bool {
        if let Lane::Value {
            base: Base::Result {
                id: ia, width: wa, ..
            },
            component: ca,
            ty: ta,
        } = x
            && let Some(pos) = ids_a.iter().position(|&d| d == ia)
        {
            return matches!(
                y,
                Lane::Value {
                    base: Base::Result { id: ib, width: wb, .. },
                    component: cb,
                    ty: tb,
                } if ib == ids_b[pos] && wa == wb && ca == cb && ta == tb
            );
        }
        if let Lane::Value {
            base: Base::Result { id: ib, .. },
            ..
        } = y
            && ids_b.contains(&ib)
        {
            return false;
        }
        congruent(x, y, a.layer, b.layer, defs, reads, MAX_CONGRUENCE_DEPTH)
    };
    let source_ok = |sa: &Source, sb: &Source| matching_sources(sa, sb, lane_ok);
    for m in 0..len {
        let sa = &stmts[a.start + m];
        let sb = &stmts[b.start + m];
        match (array_read(sa), array_read(sb)) {
            (Some((_, va, ra, _)), Some((_, vb, rb, _))) => {
                let (Sampling::Level(la), Sampling::Level(lb)) = (&ra.sampling, &rb.sampling)
                else {
                    return false;
                };
                if va != vb
                    || ra.slot != rb.slot
                    || ra.offset != rb.offset
                    || !source_ok(&ra.position, &rb.position)
                    || !source_ok(la, lb)
                {
                    return false;
                }
            }
            (None, None) => {
                let (Some((_, ta, wa, ka)), Some((_, tb, wb, kb))) =
                    (arm_arithmetic(sa), arm_arithmetic(sb))
                else {
                    return false;
                };
                if ta != tb
                    || wa != wb
                    || ka.opcode != kb.opcode
                    || ka.saturate != kb.saturate
                    || ka.fused_mad != kb.fused_mad
                    || ka.args.len() != kb.args.len()
                    || !ka
                        .args
                        .iter()
                        .zip(&kb.args)
                        .all(|(xa, xb)| source_ok(xa, xb))
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn arm_body(stmts: &[Statement], arm: &Arm) -> Block {
    let mut body = Block::default();
    body.0.extend_from_slice(&stmts[arm.start..arm.end]);
    let Statement::Define { id, rhs, .. } = &stmts[arm.end] else {
        unreachable!("arm ends in Define");
    };
    body.flow(Flow::Set {
        id: *id,
        rhs: rhs.clone(),
    });
    body
}

impl Block {
    pub(super) fn fold_array_arms(&mut self, defs: &Definitions) -> bool {
        // Require at least two 3-read arms before allocating liveness tables.
        if self
            .0
            .iter()
            .filter(|s| array_read(s).is_some())
            .take(6)
            .count()
            < 6
        {
            return false;
        }
        let n_defs = defs.0.len();
        let mut last_use = vec![0usize; n_defs];
        let mut first_use = vec![usize::MAX; n_defs];
        let mut deriv_prefix = vec![0usize; self.0.len() + 1];
        for (i, stmt) in self.0.iter().enumerate() {
            deriv_prefix[i + 1] = deriv_prefix[i] + usize::from(is_derivative(stmt));
            visit_stmt_inputs(stmt, &mut |lanes| {
                for lane in lanes {
                    if let Lane::Value {
                        base: Base::Result { id, .. },
                        ..
                    } = lane
                    {
                        let idx = *id as usize;
                        last_use[idx] = last_use[idx].max(i);
                        first_use[idx] = first_use[idx].min(i);
                    }
                }
            });
        }
        let reads: HashMap<u32, (View, &Sample)> = self
            .0
            .iter()
            .filter_map(explicit_read)
            .map(|(id, view, sample)| (id, (view, sample)))
            .collect();

        let mut groups: Vec<Vec<Arm>> = Vec::new();
        let mut i = 0;
        while i < self.0.len() {
            let Some(first) = parse_arm(&self.0, i, &last_use, None) else {
                i += 1;
                continue;
            };
            if first.reads < 3 {
                i += 1;
                continue;
            }
            let len = first.end - first.start + 1;
            let mut arms = vec![first];
            let mut next = i + len;
            while next < self.0.len() {
                let Some(arm) = parse_arm(&self.0, next, &last_use, Some(len)) else {
                    break;
                };
                if arms.iter().any(|prev| prev.layer == arm.layer)
                    || !arms_congruent(&self.0, &arms[0], &arm, defs, &reads)
                {
                    break;
                }
                next = arm.end + 1;
                arms.push(arm);
            }
            if arms.len() >= 2 {
                let group_end = arms[arms.len() - 1].end;
                let earliest_use = arms
                    .iter()
                    .map(|a| first_use[a.res_id as usize])
                    .min()
                    .unwrap_or(self.0.len());
                // Avoid holding branched arm results across quad-derivative
                // barriers before their first consumer.
                let crosses_derivative = earliest_use < self.0.len()
                    && deriv_prefix[earliest_use] > deriv_prefix[group_end + 1];
                if !crosses_derivative {
                    groups.push(arms);
                    if groups.len() == MAX_GROUPS {
                        break;
                    }
                }
                i = next;
            } else {
                i += 1;
            }
        }
        if groups.is_empty() {
            return false;
        }

        let mut out = Block::default();
        out.reserve(self.0.len());
        let mut cursor = 0;
        for arms in &groups {
            let start = arms[0].start;
            let end = arms[arms.len() - 1].end;
            out.0.extend_from_slice(&self.0[cursor..start]);
            out.0
                .extend_from_slice(&self.0[arms[0].start..=arms[0].end]);
            let a0 = &arms[0];
            for (k, arm) in arms.iter().enumerate().skip(1) {
                out.flow(Flow::InitResult {
                    id: arm.res_id,
                    ty: arm.ty,
                    width: arm.width,
                    from: a0.res_id,
                });
                let body = arm_body(&self.0, arm);
                let prev = &arms[k - 1];
                let branch_body = if k >= 2 && arms_congruent(&self.0, prev, arm, defs, &reads) {
                    let mut hit = Block::default();
                    hit.flow(Flow::CopyResult {
                        id: arm.res_id,
                        ty: arm.ty,
                        width: arm.width,
                        from: prev.res_id,
                    });
                    let mut nested = Block::default();
                    nested.flow(Flow::If(
                        Predicate::CompareBits(Box::new((prev.layer, arm.layer, true))),
                        hit,
                        Some(body),
                    ));
                    nested
                } else {
                    body
                };
                out.flow(Flow::If(
                    Predicate::CompareBits(Box::new((a0.layer, arm.layer, false))),
                    branch_body,
                    None,
                ));
            }
            cursor = end + 1;
        }
        out.0.extend_from_slice(&self.0[cursor..]);
        *self = out;
        true
    }
}
