//! Prove bit equality under one pair of equal texture layers before folding arms.
use super::*;

const MAX_CONGRUENCE_DEPTH: u8 = 8;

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

fn same_operation(a: &ValueKey, b: &ValueKey) -> bool {
    a.opcode == b.opcode
        && a.saturate == b.saturate
        && a.fused_mad == b.fused_mad
        && a.args.len() == b.args.len()
}

fn matching_samples(
    (va, a): (View, &Sample),
    (vb, b): (View, &Sample),
    mut same: impl FnMut(&Source, &Source) -> bool,
) -> bool {
    if va != vb || a.slot != b.slot || a.offset != b.offset {
        return false;
    }
    let (Sampling::Level(la), Sampling::Level(lb)) = (&a.sampling, &b.sampling) else {
        return false;
    };
    let layers_match = match (&a.layer, &b.layer) {
        (None, None) => true,
        (Some(x), Some(y)) => same(x, y),
        _ => false,
    };
    layers_match && same(&a.position, &b.position) && same(la, lb)
}

// Successful comparisons depend on both the assumed layer pair and the remaining depth.
struct LayerProof<'a> {
    analysis: &'a ArrayAnalysis<'a>,
    layers: [Lane; 2],
    proven: BTreeSet<(Lane, Lane, u8)>,
}

impl<'a> LayerProof<'a> {
    fn new(analysis: &'a ArrayAnalysis<'a>, layers: [Lane; 2]) -> Self {
        Self {
            analysis,
            layers,
            proven: BTreeSet::new(),
        }
    }

    fn prove(&mut self, a: Lane, b: Lane, depth: u8) -> bool {
        if a == b || [a, b] == self.layers || [b, a] == self.layers {
            return true;
        }
        if depth == 0 {
            return false;
        }
        // Swizzles can revisit the same pair eight times per dot. Keep the depth limit per path.
        if self.proven.contains(&(a, b, depth)) {
            return true;
        }
        let ok = self
            .analysis
            .matching_definitions(a, b, |x, y| self.prove(x, y, depth - 1));
        if ok {
            self.proven.insert((a, b, depth));
        }
        ok
    }
}

impl ArrayAnalysis<'_> {
    fn matching_definitions(
        &self,
        a: Lane,
        b: Lane,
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
        if let (Some(ka), Some(kb)) = (self.defs.arithmetic(id_a), self.defs.arithmetic(id_b)) {
            let op = ka.opcode;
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
        let (Some(&lhs), Some(&rhs)) = (self.reads.get(&id_a), self.reads.get(&id_b)) else {
            return false;
        };
        comp_a == comp_b && matching_samples(lhs, rhs, |x, y| matching_sources(x, y, &mut lane_ok))
    }

    pub(super) fn congruent(&self, a: &Arm, b: &Arm) -> bool {
        a.layer != b.layer && self.match_chains(a.blend, b.blend, [a.layer, b.layer], &[])
    }

    // Corresponding local IDs have already been proved equal. External operands
    // must match under this pair of layers, independently of every other pair.
    pub(super) fn match_chains(
        &self,
        a: Chain,
        b: Chain,
        layers: [Lane; 2],
        inputs: &[(u32, u32)],
    ) -> bool {
        let (left, right) = (a.body(self.stmts), b.body(self.stmts));
        if left.len() != right.len() || a.width != b.width {
            return false;
        }
        let mut ids = Vec::with_capacity(inputs.len() + left.len());
        ids.extend_from_slice(inputs);
        let mut proof = LayerProof::new(self, layers);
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
                if let Some(id) = y.result_id()
                    && ids.iter().any(|&(_, local)| local == id)
                {
                    return false;
                }
                proof.prove(x, y, MAX_CONGRUENCE_DEPTH)
            };
            let mut same = |x: &Source, y: &Source| matching_sources(x, y, &mut lane_ok);
            if let (Some((ia, va, ra, _)), Some((ib, vb, rb, _))) =
                (array_read(lhs), array_read(rhs))
            {
                if !matching_samples((va, ra), (vb, rb), same) {
                    return false;
                }
                ids.push((ia, ib));
            } else if let (Some((ia, wa, ka)), Some((ib, wb, kb))) =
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
                opcode: Op::Dp4,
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
    let analysis = ArrayAnalysis::new(&[], &defs);
    let mut proof = LayerProof::new(&analysis, layers);
    let [a, b] = pair;
    assert!(proof.prove(a, b, depth));
    assert!(!proof.prove(a, b, depth - 1));
    assert_eq!(proof.proven.len(), usize::from(depth));
    assert!(!LayerProof::new(&analysis, [layers[0], Lane::Literal(0)]).prove(a, b, depth));
}
