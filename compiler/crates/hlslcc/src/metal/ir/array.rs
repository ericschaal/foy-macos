//! Fold congruent explicit-LOD texture-array blend arms behind layer checks.
//! Reusing the blended result keeps one live value instead of every raw texel.
//! Three-way groups execute one blend on uniform tiles, one additional
//! selected blend on two-layer tiles, and both remaining blends otherwise.
//! Pairing independent near/far groups keeps only the combined results live.
use super::*;
use texture::{Fetch, Sample, Sampling, Texel, TextureOp};

const MAX_GROUPS: usize = 4;
// A fourth three-way expansion changes the island terrain's fast-math rounding.
const MAX_THREE_WAY_GROUPS: usize = 3;
const MAX_CONGRUENCE_DEPTH: u8 = 8;

#[derive(Clone)]
pub(in crate::metal) struct Fold3Way {
    layers: [Lane; 3],
    outputs: [u32; 2],
    width: usize,
    pub(super) both: Block,
    pub(super) either: Block,
    choices: Vec<(Type, Source, Source)>,
    pub(super) result: Expression,
}

impl Fold3Way {
    pub(super) fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        visit(&self.layers);
        for (_, a, b) in &self.choices {
            visit(a.values());
            visit(b.values());
        }
        self.result.visit_inputs(visit);
    }

    pub(super) fn render(&self, out: &mut String, indent: usize) -> Result<()> {
        use crate::values::operand;
        let [tag, last] = self.outputs;
        let [l0, l1, l2] = self.layers;
        let pad = " ".repeat(indent);

        let l0s = operand(std::slice::from_ref(&l0), Uint);
        let l1s = operand(std::slice::from_ref(&l1), Uint);
        let l2s = operand(std::slice::from_ref(&l2), Uint);
        writeln!(out, "const bool d01_{tag} = {l0s} != {l1s};")?;
        writeln!(out, "{pad}const bool d02_{tag} = {l0s} != {l2s};")?;
        writeln!(out, "{pad}if (d01_{tag} | d02_{tag}) {{")?;
        writeln!(
            out,
            "{pad}    if (d01_{tag} & d02_{tag} & ({l1s} != {l2s})) {{"
        )?;
        self.both.render_at(out, indent + 8)?;
        writeln!(out, "{pad}    }} else {{")?;
        let epad = " ".repeat(indent + 8);
        for (idx, (ty, a, b)) in self.choices.iter().enumerate() {
            let name = ty.vector(usize::from(a.size));
            let left = a.display(*ty)?;
            let right = b.display(*ty)?;
            writeln!(
                out,
                "{epad}const {name} s{tag}_{idx} = d01_{tag} ? {left} : {right};"
            )?;
        }
        self.either.render_at(out, indent + 8)?;
        write!(out, "{epad}const {} ex{tag} = ", Float.vector(self.width))?;
        self.result.render(out)?;
        writeln!(out, ";")?;
        writeln!(out, "{epad}if (d01_{tag}) v{tag} = ex{tag};")?;
        writeln!(out, "{epad}if (d02_{tag}) v{last} = ex{tag};")?;
        writeln!(out, "{pad}    }}")?;
        write!(out, "{pad}}}")?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Arm {
    blend: Chain,
    layer: Lane,
    view: Option<View>,
}

// A contiguous sequence with one live float result.
#[derive(Clone, Copy)]
struct Chain {
    start: usize,
    end: usize,
    id: u32,
    width: usize,
}

impl Chain {
    fn body(self, stmts: &[Statement]) -> &[Statement] {
        &stmts[self.start..=self.end]
    }

    fn init(self, from: u32) -> Flow {
        Flow::InitResult {
            id: self.id,
            ty: Float,
            width: self.width,
            from,
        }
    }

    fn assign(self, stmts: &[Statement], out: &mut Block) {
        let [body @ .., Statement::Define { id, rhs, .. }] = self.body(stmts) else {
            unreachable!("blend ends in arithmetic");
        };
        out.0.extend_from_slice(body);
        out.flow(Flow::Set {
            id: *id,
            rhs: rhs.clone(),
        });
    }
}

fn array_read(statement: &Statement) -> Option<(u32, View, &Sample, Lane)> {
    let (id, view, sample) = explicit_read(statement)?;
    let layer = sample.layer.as_ref()?;
    let lane = layer.lanes[0];
    (!layer.abs && !layer.negate && !matches!(lane, Lane::Literal(_)))
        .then_some((id, view, sample, lane))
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

fn converts_float_bits(key: &ValueKey) -> bool {
    matches!(Op::from_u32(key.opcode), Op::Itof | Op::Utof)
        && key.args[0]
            .values()
            .iter()
            .any(|lane| matches!(lane, Lane::Value { ty: Float, .. }) && result_id(*lane).is_some())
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

fn is_hoistable_gap_stmt(statement: &Statement) -> bool {
    match statement {
        Statement::Define { .. } => true,
        Statement::Texture(op) => matches!(
            op.as_ref(),
            TextureOp::Gradients { .. }
                | TextureOp::Read {
                    view: View::Resource(_),
                    sparse: false,
                    ..
                }
        ),
        _ => false,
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

// Prove bit equality assuming equal layers, tracing pure arithmetic and immutable reads.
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

fn same_operation(a: &ValueKey, b: &ValueKey) -> bool {
    a.opcode == b.opcode
        && a.saturate == b.saturate
        && a.fused_mad == b.fused_mad
        && a.args.len() == b.args.len()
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
        if !same_operation(ka, kb) || crate::alu::derivative(op) {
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

#[derive(Clone, Copy)]
struct Uses {
    first: usize,
    last: usize,
}

fn result_id(lane: Lane) -> Option<u32> {
    match lane {
        Lane::Value {
            base: Base::Result { id, .. },
            ..
        } => Some(id),
        _ => None,
    }
}

fn reads_any(stmt: &Statement, ids: &[u32]) -> bool {
    let mut found = false;
    stmt.visit_inputs(|lanes| {
        found |= lanes
            .iter()
            .copied()
            .filter_map(result_id)
            .any(|id| ids.contains(&id));
    });
    found
}

fn parse_arm(
    stmts: &[Statement],
    start: usize,
    uses: &[Uses],
    exact_len: Option<usize>,
) -> Option<Arm> {
    let (first_id, first_view, _, layer) = array_read(&stmts[start])?;
    let mut defined = vec![first_id];
    let mut single_view = Some(first_view);
    let mut reads = 1usize;
    let mut best = None;
    let limit = match exact_len {
        Some(len) => start.checked_add(len)?.min(stmts.len()),
        None => (start + 24).min(stmts.len()),
    };
    for (j, stmt) in stmts.iter().enumerate().take(limit).skip(start + 1) {
        if let Some((id, view, _, l)) = array_read(stmt) {
            if l != layer {
                break;
            }
            if single_view != Some(view) {
                single_view = None;
            }
            defined.push(id);
            reads += 1;
        } else if let Some((id, _, width, _)) = arm_arithmetic(stmt) {
            if !reads_any(stmt, &defined) {
                break;
            }
            let closed = defined.iter().all(|&d| uses[d as usize].last <= j);
            defined.push(id);
            if reads >= 3
                && closed
                && uses[id as usize].last > j
                && exact_len.is_none_or(|len| j - start + 1 == len)
            {
                best = Some(Arm {
                    blend: Chain {
                        start,
                        end: j,
                        id,
                        width,
                    },
                    layer,
                    view: single_view,
                });
            }
        } else {
            break;
        }
    }
    best
}

// Consume both inputs and every intermediate in one pure float chain.
fn parse_combine(
    stmts: &[Statement],
    start: usize,
    in_a: u32,
    in_b: u32,
    uses: &[Uses],
    exact_len: Option<usize>,
) -> Option<Chain> {
    let mut defined = vec![in_a, in_b];
    let limit = match exact_len {
        Some(len) => start.checked_add(len)?.min(stmts.len()),
        None => (start + 6).min(stmts.len()),
    };
    // Fusion runs corner zero before the other corners. Both inputs must
    // be used exclusively by this combine, including their first use.
    if [in_a, in_b]
        .iter()
        .any(|&id| !(start..limit).contains(&uses[id as usize].first))
    {
        return None;
    }
    for (j, stmt) in stmts.iter().enumerate().take(limit).skip(start) {
        let (id, _, width, _) = arm_arithmetic(stmt)?;
        if !reads_any(stmt, &defined) {
            return None;
        }
        let closed = defined.iter().all(|&d| uses[d as usize].last <= j);
        defined.push(id);
        if closed && uses[id as usize].last > j && exact_len.is_none_or(|len| j - start + 1 == len)
        {
            return Some(Chain {
                start,
                end: j,
                id,
                width,
            });
        }
    }
    None
}

// The two-layer path keeps corner one's local IDs. Pack only the differing
// external lanes so a mixed operand can still use the blend computed here.
fn select_source(
    a: &mut Source,
    b: &Source,
    ty: Type,
    locals: &[u32],
    group: u32,
    choices: &mut Vec<(Type, Source, Source)>,
) -> Option<()> {
    let mut mask = 0;
    for (i, (&x, &y)) in a.values().iter().zip(b.values()).enumerate() {
        if x != y && !result_id(x).is_some_and(|id| locals.contains(&id)) {
            mask |= 1 << i;
        }
    }
    if mask == 0 {
        return Some(());
    }
    let lanes = channels(mask);
    let width = lanes.len() as u8;
    // Leave abs and negate on the consumer.
    let pack = |s: &Source| {
        let mut packed = [Lane::Literal(0); 4];
        for (dst, &i) in packed.iter_mut().zip(lanes) {
            *dst = s.lanes[usize::from(i)];
        }
        Source {
            size: width,
            lanes: packed,
            abs: false,
            negate: false,
        }
    };
    let choice = (ty, pack(a), pack(b));
    let index = choices
        .iter()
        .position(|v| v == &choice)
        .unwrap_or_else(|| {
            choices.push(choice);
            choices.len() - 1
        });
    let base = Base::ArrayChoice {
        group,
        index: index.try_into().ok()?,
        width,
    };
    for (component, &i) in lanes.iter().enumerate() {
        a.lanes[usize::from(i)] = Lane::Value {
            base,
            ty,
            component: (width > 1).then_some(component as u8),
        };
    }
    Some(())
}

struct ArrayAnalysis<'a> {
    stmts: &'a [Statement],
    defs: &'a Definitions,
    uses: Vec<Uses>,
    deriv_prefix: Vec<usize>,
    reads: HashMap<u32, (View, &'a Sample)>,
}

impl<'a> ArrayAnalysis<'a> {
    fn new(stmts: &'a [Statement], defs: &'a Definitions) -> Self {
        let n_defs = defs.0.len();
        let mut uses = vec![
            Uses {
                first: usize::MAX,
                last: 0
            };
            n_defs
        ];
        let mut deriv_prefix = vec![0usize; stmts.len() + 1];
        for (i, stmt) in stmts.iter().enumerate() {
            deriv_prefix[i + 1] = deriv_prefix[i] + usize::from(is_derivative(stmt));
            stmt.visit_all_inputs(&mut |lanes| {
                for lane in lanes {
                    if let Some(id) = result_id(*lane) {
                        let usage = &mut uses[id as usize];
                        usage.last = i;
                        usage.first = usage.first.min(i);
                    }
                }
            });
        }
        let reads: HashMap<u32, (View, &Sample)> = stmts
            .iter()
            .filter_map(explicit_read)
            .map(|(id, view, sample)| (id, (view, sample)))
            .collect();

        Self {
            stmts,
            defs,
            uses,
            deriv_prefix,
            reads,
        }
    }

    fn congruent(&self, a: &Arm, b: &Arm) -> bool {
        a.layer != b.layer && self.match_chains(a.blend, b.blend, [a.layer, b.layer], &[])
    }

    // Corresponding local IDs have already been proved equal. External operands
    // must match under this pair of layers, independently of every other pair.
    fn match_chains(&self, a: Chain, b: Chain, layers: [Lane; 2], inputs: &[(u32, u32)]) -> bool {
        let (left, right) = (a.body(self.stmts), b.body(self.stmts));
        if left.len() != right.len() || a.width != b.width {
            return false;
        }
        let mut ids = Vec::with_capacity(inputs.len() + left.len());
        ids.extend_from_slice(inputs);
        let mut proven = BTreeSet::new();
        for (lhs, rhs) in left.iter().zip(right) {
            let mut lane_ok = |x: Lane, y: Lane| {
                if let Lane::Value {
                    base: Base::Result { id, width, .. },
                    component,
                    ty,
                } = x
                    && let Some(&(_, mapped)) = ids.iter().find(|&&(local, _)| local == id)
                {
                    return matches!(y, Lane::Value {
                        base: Base::Result { id: other, width: w, .. }, component: c, ty: t,
                    } if other == mapped && w == width && c == component && t == ty);
                }
                if let Some(id) = result_id(y)
                    && ids.iter().any(|&(_, local)| local == id)
                {
                    return false;
                }
                prove_lanes(
                    x,
                    y,
                    layers,
                    self.defs,
                    &self.reads,
                    MAX_CONGRUENCE_DEPTH,
                    &mut proven,
                )
            };
            let mut same = |x: &Source, y: &Source| matching_sources(x, y, &mut lane_ok);
            if let (Some((ia, va, ra, _)), Some((ib, vb, rb, _))) =
                (array_read(lhs), array_read(rhs))
            {
                let (Sampling::Level(la), Sampling::Level(lb)) = (&ra.sampling, &rb.sampling)
                else {
                    return false;
                };
                if va != vb
                    || ra.slot != rb.slot
                    || ra.offset != rb.offset
                    || !same(&ra.position, &rb.position)
                    || !same(la, lb)
                {
                    return false;
                }
                ids.push((ia, ib));
            } else if let (Some((ia, _, wa, ka)), Some((ib, _, wb, kb))) =
                (arm_arithmetic(lhs), arm_arithmetic(rhs))
            {
                if wa != wb
                    || !same_operation(ka, kb)
                    || !ka.args.iter().zip(&kb.args).all(|(x, y)| same(x, y))
                {
                    return false;
                }
                ids.push((ia, ib));
            } else {
                return false;
            }
        }
        true
    }

    fn groups(&self) -> impl Iterator<Item = Vec<Arm>> + '_ {
        let mut i = 0;
        std::iter::from_fn(move || {
            while i < self.stmts.len() {
                let start = i;
                i += 1;
                let Some(first) = parse_arm(self.stmts, start, &self.uses, None) else {
                    continue;
                };
                let len = first.blend.body(self.stmts).len();
                let mut arms = vec![first];
                let mut next = start + len;
                while next < self.stmts.len() {
                    let Some(arm) = parse_arm(self.stmts, next, &self.uses, Some(len)) else {
                        break;
                    };
                    if arms.iter().any(|a| a.layer == arm.layer) || !self.congruent(&arms[0], &arm)
                    {
                        break;
                    }
                    next = arm.blend.end + 1;
                    arms.push(arm);
                }
                if arms.len() >= 2 {
                    i = next;
                    return Some(arms);
                }
            }
            None
        })
    }

    fn crosses_derivative(&self, end: usize, first: usize) -> bool {
        first < self.stmts.len() && self.deriv_prefix[first] > self.deriv_prefix[end + 1]
    }

    fn pair(&self, near: &[Arm], far: &[Arm]) -> Option<(Block, usize)> {
        let near: &[Arm; 3] = near.try_into().ok()?;
        let far: &[Arm; 3] = far.try_into().ok()?;
        if near[0].view.is_none()
            || near[0].view != far[0].view
            || !near.iter().zip(far).all(|(a, b)| a.layer == b.layer)
            || !self.congruent(&near[1], &near[2])
            || !self.congruent(&far[1], &far[2])
            || !self.stmts[near[2].blend.end + 1..far[0].blend.start]
                .iter()
                .all(is_hoistable_gap_stmt)
        {
            return None;
        }
        let combine = |i: usize, start, len| {
            parse_combine(
                self.stmts,
                start,
                near[i].blend.id,
                far[i].blend.id,
                &self.uses,
                len,
            )
        };
        let c0 = combine(0, far[2].blend.end + 1, None)?;
        let len = Some(c0.end - c0.start + 1);
        let c1 = combine(1, c0.end + 1, len)?;
        let c2 = combine(2, c1.end + 1, len)?;
        let end = c2.end;
        let combines = [c0, c1, c2];
        let first = combines
            .iter()
            .map(|c| self.uses[c.id as usize].first)
            .min()?;
        if first <= end || self.crosses_derivative(end, first) {
            return None;
        }
        for (i, j) in [(0, 1), (0, 2), (1, 2)] {
            if !self.match_chains(
                combines[i],
                combines[j],
                [near[i].layer, near[j].layer],
                &[
                    (near[i].blend.id, near[j].blend.id),
                    (far[i].blend.id, far[j].blend.id),
                ],
            ) {
                return None;
            }
        }
        let rows = [near.map(|a| a.blend), far.map(|a| a.blend), combines];
        Some((self.build_three_way(near.map(|a| a.layer), &rows)?, end))
    }

    fn single(&self, arms: &[Arm], first_use: usize) -> Option<Block> {
        let arms: &[Arm; 3] = arms.try_into().ok()?;
        // Do not test a layer before the arm that computes it.
        if first_use <= arms[2].blend.end || !self.congruent(&arms[1], &arms[2]) {
            return None;
        }
        self.build_three_way(arms.map(|a| a.layer), &[arms.map(|a| a.blend)])
    }

    // Reinterpreted bits can dwarf the other blend inputs. Keep the serial
    // guards when the first consumer converts or adds them (fast-math rounding).
    fn needs_serial_order(&self, chain: &Chain) -> bool {
        let first = self.uses[chain.id as usize].first;
        let Some((_, _, _, key)) = self.stmts[first].arithmetic() else {
            return false;
        };
        converts_float_bits(key)
            || key
                .args
                .iter()
                .flat_map(Source::values)
                .copied()
                .filter_map(result_id)
                .filter_map(|id| self.defs.arithmetic(id))
                .any(converts_float_bits)
    }

    // Each row has three corresponding layers. A fused group has near, far
    // and combine rows, a standalone group has only its blends.
    fn build_three_way(&self, layers: [Lane; 3], rows: &[[Chain; 3]]) -> Option<Block> {
        let (results, inputs) = rows.split_last()?;
        if rows
            .iter()
            .flatten()
            .any(|chain| self.needs_serial_order(chain))
        {
            return None;
        }
        let mut choices = Vec::new();
        let mut locals = Vec::new();
        let mut out = Block::default();
        let mut either = Block::default();
        for [first, left, right] in rows {
            out.0.extend_from_slice(first.body(self.stmts));
            for (a, b) in left.body(self.stmts).iter().zip(right.body(self.stmts)) {
                let mut stmt = a.clone();
                let mut select = |x: &mut Source, y: &Source, ty| {
                    select_source(x, y, ty, &locals, results[1].id, &mut choices)
                };
                let id = match &mut stmt {
                    Statement::Texture(op) => {
                        let TextureOp::Read {
                            id,
                            fetch: Fetch::Sample(sample),
                            ..
                        } = op.as_mut()
                        else {
                            return None;
                        };
                        let (_, _, other, _) = array_read(b)?;
                        let (Sampling::Level(lod), Sampling::Level(other_lod)) =
                            (&mut sample.sampling, &other.sampling)
                        else {
                            return None;
                        };
                        select(&mut sample.position, &other.position, Float)?;
                        select(sample.layer.as_mut()?, other.layer.as_ref()?, Float)?;
                        select(lod, other_lod, Float)?;
                        *id
                    }
                    Statement::Define {
                        id,
                        rhs: Expression::Arithmetic { key, .. },
                        ..
                    } => {
                        let (_, _, _, other) = arm_arithmetic(b)?;
                        // DXBC operands may be consumed as integers. Select raw bits
                        // and let the normal ALU renderer apply the typed conversion.
                        for (x, y) in Rc::make_mut(key).args.iter_mut().zip(&other.args) {
                            select(x, y, Uint)?;
                        }
                        *id
                    }
                    _ => return None,
                };
                locals.push(id);
                either.0.push(stmt);
            }
        }
        let Statement::Define { rhs: result, .. } = either.0.pop()? else {
            return None;
        };

        // Keep all distinct-layer reads grouped by mip for latency overlap.
        let mut both = Block::default();
        for row in inputs {
            for chain in &row[1..] {
                both.0.extend_from_slice(chain.body(self.stmts));
            }
        }
        for chain in &results[1..] {
            out.flow(chain.init(results[0].id));
            chain.assign(self.stmts, &mut both);
        }
        out.flow(Flow::Fold3Way(Box::new(Fold3Way {
            layers,
            outputs: [results[1].id, results[2].id],
            width: results[1].width,
            both,
            either,
            choices,
            result,
        })));
        Some(out)
    }

    fn emit_serial(&self, arms: &[Arm], out: &mut Block) {
        let a0 = &arms[0];
        out.0.extend_from_slice(a0.blend.body(self.stmts));
        for (k, arm) in arms.iter().enumerate().skip(1) {
            out.flow(arm.blend.init(a0.blend.id));
            let mut body = Block::default();
            arm.blend.assign(self.stmts, &mut body);
            let prev = &arms[k - 1];
            let branch_body = if k >= 2 && self.congruent(prev, arm) {
                let mut hit = Block::default();
                hit.flow(Flow::CopyResult {
                    id: arm.blend.id,
                    ty: Float,
                    width: arm.blend.width,
                    from: prev.blend.id,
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
    }

    fn fold(&self) -> Option<Block> {
        let mut groups = self.groups().peekable();
        let mut out = Block::default();
        let mut cursor = 0;
        let mut count = 0;
        let mut three_way = 0;
        while count < MAX_GROUPS {
            let Some(arms) = groups.next() else { break };
            if arms.len() == 3 && three_way == MAX_THREE_WAY_GROUPS {
                continue;
            }
            let start = arms[0].blend.start;
            let end = arms.last()?.blend.end;
            // Do not consume the next group until the fused arm can be emitted.
            if arms.len() == 3
                && let Some(far) = groups.peek()
                && let Some((fold, last)) = self.pair(&arms, far)
            {
                out.0.extend_from_slice(&self.stmts[cursor..start]);
                out.0
                    .extend_from_slice(&self.stmts[end + 1..far[0].blend.start]);
                out.0.extend(fold.0);
                cursor = last + 1;
                groups.next();
            } else {
                let first = arms
                    .iter()
                    .map(|a| self.uses[a.blend.id as usize].first)
                    .min()?;
                if self.crosses_derivative(end, first) {
                    continue;
                }
                out.0.extend_from_slice(&self.stmts[cursor..start]);
                if let Some(fold) = self.single(&arms, first) {
                    out.0.extend(fold.0);
                } else {
                    self.emit_serial(&arms, &mut out);
                }
                cursor = end + 1;
            }
            count += 1;
            three_way += usize::from(arms.len() == 3);
        }
        if count == 0 {
            return None;
        }
        out.0.extend_from_slice(&self.stmts[cursor..]);
        Some(out)
    }
}

impl Block {
    pub(super) fn fold_array_arms(&mut self, defs: &Definitions) -> bool {
        // Require two three-read arms before allocating liveness tables.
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
        let Some(folded) = ArrayAnalysis::new(&self.0, defs).fold() else {
            return false;
        };
        *self = folded;
        true
    }
}
