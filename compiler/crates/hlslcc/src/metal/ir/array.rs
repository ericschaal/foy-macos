//! Fold congruent explicit-LOD texture-array blend arms behind layer checks.
//! Reusing the blended result keeps one live value instead of every raw texel.
//! For 3-arm groups, a symmetric 3-way collapse keeps the 3-distinct path in one
//! straight-line 6-read block for memory latency overlap and collapses all three
//! 2-layer cases into a single SIMD-convergent extra arm. Consecutive same-texture
//! 3-arm groups whose outputs combine pairwise (e.g. near/far LOD blends) fuse
//! into one macro 3-way group, halving live output registers and branches.
use super::*;
use texture::{Fetch, Sample, Sampling, Texel, TextureOp};

const MAX_GROUPS: usize = 3;
const MAX_CONGRUENCE_DEPTH: u8 = 8;

#[derive(Clone)]
pub(in crate::metal) struct SelectTemp {
    pub(super) ty: Type,
    pub(super) a: Source,
    pub(super) b: Source,
}

#[derive(Clone)]
pub(in crate::metal) enum EitherArg {
    Same(Source),
    Select { idx: usize, abs: bool, negate: bool },
}

impl EitherArg {
    fn render(&self, tag: u32, ty: Type, out: &mut String) -> Result<()> {
        match self {
            Self::Same(src) => write!(out, "{}", src.display(ty)?)?,
            Self::Select { idx, abs, negate } => match (*abs, *negate) {
                (false, false) => write!(out, "s{tag}_{idx}")?,
                (true, false) => write!(out, "abs(s{tag}_{idx})")?,
                (false, true) => write!(out, "(-s{tag}_{idx})")?,
                (true, true) => write!(out, "(-abs(s{tag}_{idx}))")?,
            },
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(in crate::metal) enum EitherStep {
    Sample {
        id: u32,
        view: View,
        slot: u32,
        position: EitherArg,
        layer: EitherArg,
        lod: EitherArg,
        offset: Option<[i8; 2]>,
    },
    Define {
        id: u32,
        ty: Type,
        width: usize,
        opcode: u32,
        saturate: bool,
        fused_mad: bool,
        args: Box<[EitherArg]>,
        is_result: bool,
    },
}

#[derive(Clone)]
pub(in crate::metal) struct Fold3Way {
    pub(super) id: u32,
    pub(super) layers: [Lane; 3],
    pub(super) results: [(u32, Type, usize); 3],
    pub(super) arm0: Block,
    pub(super) both: Block,
    pub(super) selects: Vec<SelectTemp>,
    pub(super) either: Vec<EitherStep>,
}

impl Fold3Way {
    pub(super) fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        visit(&self.layers);
        for sel in &self.selects {
            visit(sel.a.values());
            visit(sel.b.values());
        }
        for step in &self.either {
            match step {
                EitherStep::Sample {
                    position,
                    layer,
                    lod,
                    ..
                } => {
                    for arg in [position, layer, lod] {
                        if let EitherArg::Same(src) = arg {
                            visit(src.values());
                        }
                    }
                }
                EitherStep::Define { args, .. } => {
                    for arg in args {
                        if let EitherArg::Same(src) = arg {
                            visit(src.values());
                        }
                    }
                }
            }
        }
    }

    pub(super) fn render(&self, out: &mut String, indent: usize) -> Result<()> {
        use crate::values::operand;
        let tag = self.id;
        let [(r0, ty0, w0), (r1, ty1, w1), (r2, ty2, w2)] = self.results;
        let [l0, l1, l2] = self.layers;
        let pad = " ".repeat(indent);

        // Arm 0 runs straight-line (skip leading indent since caller already emitted it for the first line).
        let mut arm0_buf = String::new();
        self.arm0.render_at(&mut arm0_buf, indent)?;
        out.push_str(arm0_buf.trim_start_matches(' '));
        let l0s = operand(std::slice::from_ref(&l0), Uint);
        let l1s = operand(std::slice::from_ref(&l1), Uint);
        let l2s = operand(std::slice::from_ref(&l2), Uint);
        writeln!(out, "{pad}{} v{r1} = v{r0};", ty1.vector(w1))?;
        writeln!(out, "{pad}{} v{r2} = v{r0};", ty2.vector(w2))?;
        writeln!(out, "{pad}const bool d01_{tag} = {l0s} != {l1s};")?;
        writeln!(out, "{pad}const bool d02_{tag} = {l0s} != {l2s};")?;
        writeln!(out, "{pad}if (d01_{tag} | d02_{tag}) {{")?;
        writeln!(
            out,
            "{pad}    if (d01_{tag} & d02_{tag} & ({l1s} != {l2s})) {{"
        )?;
        self.both.render_at(out, indent + 8)?;
        writeln!(out, "{pad}    }} else {{")?;
        let epad = " ".repeat(indent + 8);
        for (idx, sel) in self.selects.iter().enumerate() {
            let vty = sel.ty.vector(usize::from(sel.a.size));
            let a = sel.a.display(sel.ty)?;
            let b = sel.b.display(sel.ty)?;
            writeln!(
                out,
                "{epad}const {vty} s{tag}_{idx} = d01_{tag} ? {a} : {b};"
            )?;
        }
        for step in &self.either {
            out.push_str(&epad);
            match step {
                EitherStep::Sample {
                    id,
                    view,
                    slot,
                    position,
                    layer,
                    lod,
                    offset,
                } => {
                    write!(out, "const float4 v{id} = {view}.sample(s{slot}, ")?;
                    position.render(tag, Float, out)?;
                    out.push_str(", uint(clamp(rint(");
                    layer.render(tag, Float, out)?;
                    write!(
                        out,
                        "), 0.0f, float({view}.get_array_size() - 1u))), level("
                    )?;
                    lod.render(tag, Float, out)?;
                    out.push(')');
                    if let Some([x, y]) = offset {
                        write!(out, ", int2({x}, {y})")?;
                    }
                    writeln!(out, ");")?;
                }
                EitherStep::Define {
                    id,
                    ty,
                    width,
                    opcode,
                    saturate,
                    fused_mad,
                    args,
                    is_result,
                } => {
                    let vty = ty.vector(*width);
                    if *is_result {
                        write!(out, "const {vty} ex{tag} = ")?;
                    } else {
                        write!(out, "const {vty} v{id} = ")?;
                    }
                    render_either_arith(
                        tag,
                        Op::from_u32(*opcode),
                        *width,
                        *saturate,
                        *fused_mad,
                        args,
                        out,
                    )?;
                    writeln!(out, ";")?;
                }
            }
        }
        let _ = (ty0, w0);
        writeln!(out, "{epad}if (d01_{tag}) v{r1} = ex{tag};")?;
        writeln!(out, "{epad}if (d02_{tag}) v{r2} = ex{tag};")?;
        writeln!(out, "{pad}    }}")?;
        write!(out, "{pad}}}")?;
        Ok(())
    }
}

fn render_either_arith(
    tag: u32,
    op: Op,
    width: usize,
    saturate: bool,
    fused_mad: bool,
    args: &[EitherArg],
    out: &mut String,
) -> Result<()> {
    let fty = Float.vector(width);
    if saturate {
        write!(out, "fmin({fty}(1.0f), fmax({fty}(0.0f), ")?;
    }
    let r = |arg: &EitherArg| -> Result<String> {
        let mut s = String::new();
        arg.render(tag, Float, &mut s)?;
        Ok(s)
    };
    match (op, args) {
        (Op::Mov, [a]) => out.push_str(&r(a)?),
        (Op::Add, [a, b]) => write!(out, "{} + {}", r(a)?, r(b)?)?,
        (Op::Mul, [a, b]) => write!(out, "{} * {}", r(a)?, r(b)?)?,
        (Op::Div, [a, b]) => write!(out, "{} / {}", r(a)?, r(b)?)?,
        (Op::Mad, [a, b, c]) if fused_mad => {
            write!(out, "fma({}, {}, {})", r(a)?, r(b)?, r(c)?)?;
        }
        (Op::Mad, [a, b, c]) => write!(out, "{} * {} + {}", r(a)?, r(b)?, r(c)?)?,
        (Op::Min, [a, b]) => write!(out, "fmin({}, {})", r(a)?, r(b)?)?,
        (Op::Max, [a, b]) => write!(out, "fmax({}, {})", r(a)?, r(b)?)?,
        (Op::Dp2 | Op::Dp3 | Op::Dp4, [a, b]) => {
            if width == 1 {
                write!(out, "dot({}, {})", r(a)?, r(b)?)?;
            } else {
                write!(out, "{fty}(dot({}, {}))", r(a)?, r(b)?)?;
            }
        }
        (Op::Rcp, [a]) => write!(out, "1.0f / {}", r(a)?)?,
        (Op::Sqrt, [a]) => write!(out, "sqrt({})", r(a)?)?,
        (Op::Rsq, [a]) => write!(out, "rsqrt({})", r(a)?)?,
        (Op::Frc, [a]) => write!(out, "fract({})", r(a)?)?,
        (Op::Exp, [a]) => write!(out, "exp2({})", r(a)?)?,
        (Op::Log, [a]) => write!(out, "log2({})", r(a)?)?,
        (Op::Round_ni, [a]) => write!(out, "floor({})", r(a)?)?,
        (Op::Round_pi, [a]) => write!(out, "ceil({})", r(a)?)?,
        (Op::Round_z, [a]) => write!(out, "trunc({})", r(a)?)?,
        (Op::Round_ne, [a]) => write!(out, "rint({})", r(a)?)?,
        _ => bail!("unsupported op in Fold3Way either arm"),
    }
    if saturate {
        out.push_str("))");
    }
    Ok(())
}

fn either_op_supported(op: Op) -> bool {
    use Op::*;
    matches!(
        op,
        Mov | Add
            | Mul
            | Div
            | Mad
            | Min
            | Max
            | Dp2
            | Dp3
            | Dp4
            | Rcp
            | Sqrt
            | Rsq
            | Frc
            | Exp
            | Log
            | Round_ni
            | Round_pi
            | Round_z
            | Round_ne
    )
}

#[derive(Clone)]
struct Arm {
    start: usize,
    end: usize,
    layer: Lane,
    view: Option<View>,
    res_id: u32,
    ty: Type,
    width: usize,
    reads: usize,
}

#[derive(Clone)]
struct Combine {
    start: usize,
    end: usize,
    res_id: u32,
    ty: Type,
    width: usize,
}

enum FoldPlan {
    Single {
        start: usize,
        end: usize,
        arms: Vec<Arm>,
    },
    Paired {
        start: usize,
        end: usize,
        gap_start: usize,
        gap_end: usize,
        ga: Vec<Arm>,
        gb: Vec<Arm>,
        combines: [Combine; 3],
    },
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
            Flow::Fold3Way(f) => {
                visit_block_inputs(&f.arm0, visit);
                visit_block_inputs(&f.both, visit);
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
                    view: single_view,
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

/// Parse one pure float combine chain starting at `start` that consumes `in_a` and `in_b`
/// and closes both inputs plus all internal temps into a single live-out result.
fn parse_combine(
    stmts: &[Statement],
    start: usize,
    in_a: u32,
    in_b: u32,
    last_use: &[usize],
    exact_len: Option<usize>,
) -> Option<Combine> {
    let mut defined = vec![in_a, in_b];
    let mut used_a = false;
    let mut used_b = false;
    let limit = match exact_len {
        Some(len) => start.checked_add(len)?.min(stmts.len()),
        None => (start + 6).min(stmts.len()),
    };
    for (j, stmt) in stmts.iter().enumerate().take(limit).skip(start) {
        let (id, ty, width, _) = arm_arithmetic(stmt)?;
        let mut uses_local = false;
        stmt.visit_inputs(|lanes| {
            for lane in lanes {
                if let Lane::Value {
                    base: Base::Result { id: src, .. },
                    ..
                } = lane
                {
                    if *src == in_a {
                        used_a = true;
                    }
                    if *src == in_b {
                        used_b = true;
                    }
                    if defined.contains(src) {
                        uses_local = true;
                    }
                }
            }
        });
        if !uses_local {
            return None;
        }
        let closed = used_a && used_b && defined.iter().all(|&d| last_use[d as usize] <= j);
        defined.push(id);
        if closed && last_use[id as usize] > j {
            let len = j - start + 1;
            if exact_len.is_none_or(|want| len == want) {
                return Some(Combine {
                    start,
                    end: j,
                    res_id: id,
                    ty,
                    width,
                });
            }
        }
    }
    None
}

fn combines_congruent(
    stmts: &[Statement],
    a: (&Combine, &Arm, &Arm),
    b: (&Combine, &Arm, &Arm),
    defs: &Definitions,
    reads: &HashMap<u32, (View, &Sample)>,
) -> bool {
    let (ca, ga_a, gb_a) = a;
    let (cb, ga_b, gb_b) = b;
    let len = ca.end - ca.start + 1;
    if len != cb.end - cb.start + 1 || ca.ty != cb.ty || ca.width != cb.width {
        return false;
    }
    let mut ids_a = vec![ga_a.res_id, gb_a.res_id];
    let mut ids_b = vec![ga_b.res_id, gb_b.res_id];
    let (la, lb) = (ga_a.layer, ga_b.layer);
    for m in 0..len {
        let (Some(ia), Some(ib)) = (
            stmt_def_id(&stmts[ca.start + m]),
            stmt_def_id(&stmts[cb.start + m]),
        ) else {
            return false;
        };
        ids_a.push(ia);
        ids_b.push(ib);
    }
    let lane_ok = |x: Lane, y: Lane| -> bool {
        if let Lane::Value {
            base: Base::Result {
                id: ia, width: wa, ..
            },
            component: ca_c,
            ty: ta,
        } = x
            && let Some(pos) = ids_a.iter().position(|&d| d == ia)
        {
            return matches!(
                y,
                Lane::Value {
                    base: Base::Result { id: ib, width: wb, .. },
                    component: cb_c,
                    ty: tb,
                } if ib == ids_b[pos] && wa == wb && ca_c == cb_c && ta == tb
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
        congruent(x, y, la, lb, defs, reads, MAX_CONGRUENCE_DEPTH)
    };
    let source_ok = |sa: &Source, sb: &Source| -> bool {
        sa.size == sb.size
            && sa.abs == sb.abs
            && sa.negate == sb.negate
            && sa
                .values()
                .iter()
                .zip(sb.values())
                .all(|(&x, &y)| lane_ok(x, y))
    };
    for m in 0..len {
        let (Some((_, ta, wa, ka)), Some((_, tb, wb, kb))) = (
            arm_arithmetic(&stmts[ca.start + m]),
            arm_arithmetic(&stmts[cb.start + m]),
        ) else {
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
    true
}

fn gap_independent_of(
    stmts: &[Statement],
    ga_start: usize,
    ga_end: usize,
    gb_start: usize,
) -> bool {
    let mut ga_defs = Vec::new();
    for s in &stmts[ga_start..=ga_end] {
        if let Some(id) = stmt_def_id(s) {
            ga_defs.push(id);
        }
    }
    for s in &stmts[ga_end + 1..gb_start] {
        if !is_hoistable_gap_stmt(s) {
            return false;
        }
        let mut depends = false;
        visit_stmt_inputs(s, &mut |lanes| {
            for lane in lanes {
                if let Lane::Value {
                    base: Base::Result { id, .. },
                    ..
                } = lane
                    && ga_defs.contains(id)
                {
                    depends = true;
                }
            }
        });
        if depends {
            return false;
        }
    }
    true
}

/// Build the unified SIMD-convergent `else` arm from two congruent statement lists `(s1, s2)`.
/// Internal IDs from `s1` are preserved; differing external `Source`s are hoisted into `selects`.
fn build_either_arm(
    s1: &[&Statement],
    s2: &[&Statement],
    selects: &mut Vec<SelectTemp>,
) -> Option<Vec<EitherStep>> {
    if s1.len() != s2.len() || s1.is_empty() {
        return None;
    }
    let ids1: Vec<u32> = s1.iter().filter_map(|s| stmt_def_id(s)).collect();
    let ids2: Vec<u32> = s2.iter().filter_map(|s| stmt_def_id(s)).collect();
    if ids1.len() != s1.len() || ids2.len() != s2.len() {
        return None;
    }

    let mut map_source = |a: &Source, b: &Source| -> Option<EitherArg> {
        if a.size != b.size || a.abs != b.abs || a.negate != b.negate {
            return None;
        }
        if a == b {
            return Some(EitherArg::Same(a.clone()));
        }
        let mut all_internal_or_same = true;
        let mut all_external = true;
        for (&la, &lb) in a.values().iter().zip(b.values()) {
            let is_int_a = matches!(la, Lane::Value { base: Base::Result { id, .. }, .. } if ids1.contains(&id));
            let is_int_b = matches!(lb, Lane::Value { base: Base::Result { id, .. }, .. } if ids2.contains(&id));
            if is_int_a || is_int_b {
                all_external = false;
                if !(is_int_a && is_int_b) {
                    return None;
                }
            } else if la != lb {
                all_internal_or_same = false;
            }
        }
        if all_internal_or_same {
            // Internal IDs match `ids1` directly in the `either` scope!
            return Some(EitherArg::Same(a.clone()));
        }
        if !all_external {
            return None;
        }
        let plain_a = Source {
            abs: false,
            negate: false,
            ..a.clone()
        };
        let plain_b = Source {
            abs: false,
            negate: false,
            ..b.clone()
        };
        let idx = if let Some(pos) = selects
            .iter()
            .position(|s| s.ty == Float && s.a == plain_a && s.b == plain_b)
        {
            pos
        } else {
            let pos = selects.len();
            selects.push(SelectTemp {
                ty: Float,
                a: plain_a,
                b: plain_b,
            });
            pos
        };
        Some(EitherArg::Select {
            idx,
            abs: a.abs,
            negate: a.negate,
        })
    };

    let mut steps = Vec::with_capacity(s1.len());
    let last = s1.len() - 1;
    for (idx, (&a, &b)) in s1.iter().zip(s2.iter()).enumerate() {
        if let (Some((id, view, ra, _)), Some((_, vb, rb, _))) = (array_read(a), array_read(b)) {
            if idx == last || view != vb || ra.slot != rb.slot || ra.offset != rb.offset {
                return None;
            }
            let (Sampling::Level(la), Sampling::Level(lb)) = (&ra.sampling, &rb.sampling) else {
                return None;
            };
            let (Some(lay_a), Some(lay_b)) = (&ra.layer, &rb.layer) else {
                return None;
            };
            steps.push(EitherStep::Sample {
                id,
                view,
                slot: ra.slot,
                position: map_source(&ra.position, &rb.position)?,
                layer: map_source(lay_a, lay_b)?,
                lod: map_source(la, lb)?,
                offset: ra.offset,
            });
        } else if let (Some((id, ty, width, ka)), Some((_, tb, wb, kb))) =
            (arm_arithmetic(a), arm_arithmetic(b))
        {
            let op = Op::from_u32(ka.opcode);
            if ty != tb
                || width != wb
                || ka.opcode != kb.opcode
                || ka.saturate != kb.saturate
                || ka.fused_mad != kb.fused_mad
                || !either_op_supported(op)
            {
                return None;
            }
            let mut mapped = Vec::with_capacity(ka.args.len());
            for (xa, xb) in ka.args.iter().zip(&kb.args) {
                mapped.push(map_source(xa, xb)?);
            }
            steps.push(EitherStep::Define {
                id,
                ty,
                width,
                opcode: ka.opcode,
                saturate: ka.saturate,
                fused_mad: ka.fused_mad,
                args: mapped.into_boxed_slice(),
                is_result: idx == last,
            });
        } else {
            return None;
        }
    }
    Some(steps)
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

fn push_combine_as_set(out: &mut Block, stmts: &[Statement], c: &Combine) {
    out.0.extend_from_slice(&stmts[c.start..c.end]);
    let Statement::Define { id, rhs, .. } = &stmts[c.end] else {
        unreachable!("combine ends in Define");
    };
    out.flow(Flow::Set {
        id: *id,
        rhs: rhs.clone(),
    });
}

fn build_single_3way(
    stmts: &[Statement],
    arms: &[Arm],
    defs: &Definitions,
    reads: &HashMap<u32, (View, &Sample)>,
) -> Option<Fold3Way> {
    if arms.len() != 3 || !arms_congruent(stmts, &arms[1], &arms[2], defs, reads) {
        return None;
    }
    let s1: Vec<&Statement> = stmts[arms[1].start..=arms[1].end].iter().collect();
    let s2: Vec<&Statement> = stmts[arms[2].start..=arms[2].end].iter().collect();
    let mut selects = Vec::new();
    let either = build_either_arm(&s1, &s2, &mut selects)?;

    let mut arm0 = Block::default();
    arm0.0
        .extend_from_slice(&stmts[arms[0].start..=arms[0].end]);
    let mut both = Block::default();
    both.0.extend(arm_body(stmts, &arms[1]).0);
    both.0.extend(arm_body(stmts, &arms[2]).0);

    Some(Fold3Way {
        id: arms[1].res_id,
        layers: [arms[0].layer, arms[1].layer, arms[2].layer],
        results: [
            (arms[0].res_id, arms[0].ty, arms[0].width),
            (arms[1].res_id, arms[1].ty, arms[1].width),
            (arms[2].res_id, arms[2].ty, arms[2].width),
        ],
        arm0,
        both,
        selects,
        either,
    })
}

fn build_paired_3way(
    stmts: &[Statement],
    ga: &[Arm],
    gb: &[Arm],
    combines: &[Combine; 3],
) -> Option<Fold3Way> {
    let mut s1: Vec<&Statement> = Vec::new();
    s1.extend(stmts[ga[1].start..=ga[1].end].iter());
    s1.extend(stmts[gb[1].start..=gb[1].end].iter());
    s1.extend(stmts[combines[1].start..=combines[1].end].iter());

    let mut s2: Vec<&Statement> = Vec::new();
    s2.extend(stmts[ga[2].start..=ga[2].end].iter());
    s2.extend(stmts[gb[2].start..=gb[2].end].iter());
    s2.extend(stmts[combines[2].start..=combines[2].end].iter());

    let mut selects = Vec::new();
    let either = build_either_arm(&s1, &s2, &mut selects)?;

    let mut arm0 = Block::default();
    arm0.0.extend_from_slice(&stmts[ga[0].start..=ga[0].end]);
    arm0.0.extend_from_slice(&stmts[gb[0].start..=gb[0].end]);
    arm0.0
        .extend_from_slice(&stmts[combines[0].start..=combines[0].end]);

    // Group near1+near2 (same mip!) then far1+far2 (same mip!) in the 3-distinct path!
    let mut both = Block::default();
    both.0.extend_from_slice(&stmts[ga[1].start..=ga[1].end]);
    both.0.extend_from_slice(&stmts[ga[2].start..=ga[2].end]);
    both.0.extend_from_slice(&stmts[gb[1].start..=gb[1].end]);
    both.0.extend_from_slice(&stmts[gb[2].start..=gb[2].end]);
    push_combine_as_set(&mut both, stmts, &combines[1]);
    push_combine_as_set(&mut both, stmts, &combines[2]);

    Some(Fold3Way {
        id: combines[1].res_id,
        layers: [ga[0].layer, ga[1].layer, ga[2].layer],
        results: [
            (combines[0].res_id, combines[0].ty, combines[0].width),
            (combines[1].res_id, combines[1].ty, combines[1].width),
            (combines[2].res_id, combines[2].ty, combines[2].width),
        ],
        arm0,
        both,
        selects,
        either,
    })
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

        // Phase 1: collect all candidate congruent arm groups in program order.
        let mut raw_groups: Vec<Vec<Arm>> = Vec::new();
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
                raw_groups.push(arms);
                i = next;
            } else {
                i += 1;
            }
        }
        if raw_groups.is_empty() {
            return false;
        }

        // Phase 2: fuse consecutive same-texture 3-arm groups whose outputs combine
        // pairwise (hoisting any independent LOD/derivative gap above the pair), or
        // accept standalone groups that do not cross a derivative before first use.
        let mut plans: Vec<FoldPlan> = Vec::new();
        let mut g = 0usize;
        while g < raw_groups.len() && plans.len() < MAX_GROUPS {
            let ga = &raw_groups[g];
            let mut fused = false;
            if g + 1 < raw_groups.len() && ga.len() == 3 {
                let gb = &raw_groups[g + 1];
                if gb.len() == 3
                    && ga[0].view.is_some()
                    && ga[0].view == gb[0].view
                    && [ga[0].layer, ga[1].layer, ga[2].layer]
                        == [gb[0].layer, gb[1].layer, gb[2].layer]
                    && arms_congruent(&self.0, &ga[1], &ga[2], defs, &reads)
                    && arms_congruent(&self.0, &gb[1], &gb[2], defs, &reads)
                    && gap_independent_of(&self.0, ga[0].start, ga[2].end, gb[0].start)
                {
                    let c_start = gb[2].end + 1;
                    if let Some(c0) = parse_combine(
                        &self.0,
                        c_start,
                        ga[0].res_id,
                        gb[0].res_id,
                        &last_use,
                        None,
                    ) {
                        let clen = c0.end - c0.start + 1;
                        if let Some(c1) = parse_combine(
                            &self.0,
                            c0.end + 1,
                            ga[1].res_id,
                            gb[1].res_id,
                            &last_use,
                            Some(clen),
                        ) && let Some(c2) = parse_combine(
                            &self.0,
                            c1.end + 1,
                            ga[2].res_id,
                            gb[2].res_id,
                            &last_use,
                            Some(clen),
                        ) {
                            // Each proof assumes a different pair of equal layers.
                            let corner = [
                                (&c0, &ga[0], &gb[0]),
                                (&c1, &ga[1], &gb[1]),
                                (&c2, &ga[2], &gb[2]),
                            ];
                            let interchangeable =
                                [(0, 1), (0, 2), (1, 2)].into_iter().all(|(i, j)| {
                                    combines_congruent(&self.0, corner[i], corner[j], defs, &reads)
                                });
                            let earliest = [c0.res_id, c1.res_id, c2.res_id]
                                .into_iter()
                                .map(|id| first_use[id as usize])
                                .min()
                                .unwrap_or(self.0.len());
                            let crosses_deriv = earliest < self.0.len()
                                && deriv_prefix[earliest] > deriv_prefix[c2.end + 1];
                            if interchangeable && !crosses_deriv {
                                plans.push(FoldPlan::Paired {
                                    start: ga[0].start,
                                    end: c2.end,
                                    gap_start: ga[2].end + 1,
                                    gap_end: gb[0].start,
                                    ga: ga.clone(),
                                    gb: gb.clone(),
                                    combines: [c0, c1, c2],
                                });
                                g += 2;
                                fused = true;
                            }
                        }
                    }
                }
            }
            if !fused {
                let group_end = ga[ga.len() - 1].end;
                let earliest_use = ga
                    .iter()
                    .map(|a| first_use[a.res_id as usize])
                    .min()
                    .unwrap_or(self.0.len());
                let crosses_derivative = earliest_use < self.0.len()
                    && deriv_prefix[earliest_use] > deriv_prefix[group_end + 1];
                if !crosses_derivative {
                    plans.push(FoldPlan::Single {
                        start: ga[0].start,
                        end: group_end,
                        arms: ga.clone(),
                    });
                }
                g += 1;
            }
        }
        if plans.is_empty() {
            return false;
        }

        let mut out = Block::default();
        out.reserve(self.0.len());
        let mut cursor = 0;
        let mut folded_any = false;
        for plan in &plans {
            match plan {
                FoldPlan::Paired {
                    start,
                    end,
                    gap_start,
                    gap_end,
                    ga,
                    gb,
                    combines,
                } => {
                    if let Some(fold) = build_paired_3way(&self.0, ga, gb, combines) {
                        out.0.extend_from_slice(&self.0[cursor..*start]);
                        // Hoist the independent gap (e.g. far-LOD derivatives) before the fused pair.
                        out.0.extend_from_slice(&self.0[*gap_start..*gap_end]);
                        out.flow(Flow::Fold3Way(Box::new(fold)));
                        cursor = end + 1;
                        folded_any = true;
                    }
                }
                FoldPlan::Single { start, end, arms } => {
                    out.0.extend_from_slice(&self.0[cursor..*start]);
                    if let Some(fold) = build_single_3way(&self.0, arms, defs, &reads) {
                        out.flow(Flow::Fold3Way(Box::new(fold)));
                    } else {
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
                            let branch_body = if k >= 2
                                && arms_congruent(&self.0, prev, arm, defs, &reads)
                            {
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
                    }
                    cursor = end + 1;
                    folded_any = true;
                }
            }
        }
        if !folded_any {
            return false;
        }
        out.0.extend_from_slice(&self.0[cursor..]);
        *self = out;
        true
    }
}
