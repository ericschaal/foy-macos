//! Prove whole accesses to statically sized threadgroup buffers. Only immutable
//! lanes have bounds. Loop-carried values and device buffer sizes stay unknown.
use super::*;
use buffer::{Address, Offset};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Result(u32, u8),
    Named(u32, Symbol, u8),
    Local(u8),
    Index,
}

fn key(lane: Lane) -> Option<Key> {
    let Lane::Value {
        base, component, ..
    } = lane
    else {
        return None;
    };
    let i = component.unwrap_or(0);
    Some(match base {
        Base::Result { id, .. } => Key::Result(id, i),
        Base::Named(id, sym) => Key::Named(id, sym, i),
        Base::Thread(Symbol::LocalId) => Key::Local(i),
        Base::GroupIndex => Key::Index,
        _ => return None,
    })
}

// Saturation gives a conservative upper bound even when the shader wraps.
// A multiple of four remains aligned even across a 32-bit wrap.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Bound {
    max: u32,
    aligned: bool,
}

impl Bound {
    const UNKNOWN: Self = Self::up_to(u32::MAX);

    const fn up_to(max: u32) -> Self {
        Self {
            max,
            aligned: max == 0,
        }
    }

    fn literal(n: u32) -> Self {
        Self {
            max: n,
            aligned: n.is_multiple_of(4),
        }
    }

    fn add(self, b: Self) -> Self {
        Self {
            max: self.max.saturating_add(b.max),
            aligned: self.aligned && b.aligned,
        }
    }

    fn mul(self, b: Self) -> Self {
        Self {
            max: self.max.saturating_mul(b.max),
            aligned: self.aligned || b.aligned,
        }
    }

    fn join(self, b: Self) -> Self {
        Self {
            max: self.max.max(b.max),
            aligned: self.aligned && b.aligned,
        }
    }
}

#[derive(Default)]
struct Bounds {
    lanes: BTreeMap<Key, Bound>,
    // Roll back only entries changed in the arm, without copying its input map.
    undo: Vec<(Key, Option<Bound>)>,
}

impl Bounds {
    fn get(&self, lane: Lane) -> Bound {
        if let Lane::Literal(n) = lane {
            return Bound::literal(n);
        }
        key(lane)
            .and_then(|k| self.lanes.get(&k).copied())
            .unwrap_or(Bound::UNKNOWN)
    }

    fn set(&mut self, k: Key, bound: Bound) {
        if bound != Bound::UNKNOWN {
            self.undo.push((k, self.lanes.insert(k, bound)));
        }
    }

    fn evaluate(&self, op: Op, args: &[Source], i: usize) -> Bound {
        let value = |a: &Source| self.get(a.lanes[i]);
        match (op, args) {
            (Op::Mov, [a]) => value(a),
            (Op::Iadd, [a, b]) => value(a).add(value(b)),
            (Op::IMul | Op::UMul, [a, b]) => value(a).mul(value(b)),
            (Op::IMad | Op::UMad, [a, b, c]) => value(a).mul(value(b)).add(value(c)),
            (Op::UMax, [a, b]) | (Op::Movc, [_, a, b]) => value(a).join(value(b)),
            (Op::UMin, [a, b]) => Bound::up_to(value(a).max.min(value(b).max)),
            (Op::And, [a, b]) => Bound {
                max: value(a).max.min(value(b).max),
                aligned: value(a).aligned || value(b).aligned,
            },
            (Op::Or | Op::Xor, [a, b]) => value(a).add(value(b)),
            (Op::Ishl | Op::Ushr, [a, b]) => {
                let Lane::Literal(bits) = b.lanes[i] else {
                    return Bound::UNKNOWN;
                };
                let shift = bits & 31;
                if op == Op::Ishl {
                    value(a).mul(Bound::literal(1 << shift))
                } else {
                    Bound::up_to(value(a).max >> shift)
                }
            }
            (Op::Ubfe, [width, _, _]) => {
                let Lane::Literal(n) = width.lanes[i] else {
                    return Bound::UNKNOWN;
                };
                Bound::up_to((1 << (n & 31)) - 1)
            }
            _ => Bound::UNKNOWN,
        }
    }

    fn limit(&mut self, lane: Lane, max: u32) {
        let old = self.get(lane);
        if max < old.max
            && let Some(k) = key(lane)
        {
            self.set(
                k,
                Bound {
                    max,
                    aligned: old.aligned || max == 0,
                },
            );
        }
    }

    fn assume(&mut self, predicate: &Predicate, arm: bool, defs: &Definitions) {
        let Predicate::Test(test, nonzero) = *predicate else {
            return;
        };
        let truth = arm == nonzero;
        // Walk the original DAG once per tested component. Building a tree of
        // comparison facts duplicates both subtrees on each repeated operand.
        let mut work = vec![test];
        let mut seen = BTreeSet::new();
        while let Some(lane) = work.pop() {
            if !truth {
                self.limit(lane, 0);
            }
            let Some(Key::Result(id, component)) = key(lane) else {
                continue;
            };
            if !seen.insert((id, component)) {
                continue;
            }
            let Some(k) = defs.arithmetic(id) else {
                continue;
            };
            if k.saturate || k.args.iter().any(|a| a.abs || a.negate) {
                continue;
            }
            let [a, b] = k.args.as_ref() else { continue };
            let (x, y) = (a.lanes[component as usize], b.lanes[component as usize]);
            match (k.opcode, truth) {
                (Op::And, true) | (Op::Or, false) => work.extend([x, y]),
                (Op::ULt, true) | (Op::UGe, false) => {
                    if let Some(max) = self.get(y).max.checked_sub(1) {
                        self.limit(x, max);
                    }
                }
                (Op::UGe, true) | (Op::ULt, false) => self.limit(y, self.get(x).max),
                (Op::IEq, true) | (Op::INe, false) => {
                    let max = self.get(x).max.min(self.get(y).max);
                    self.limit(x, max);
                    self.limit(y, max);
                }
                _ => (),
            }
        }
    }

    fn proves(&self, addr: Address, last: u32) -> bool {
        let Storage::Threadgroup(bytes) = addr.buffer.storage else {
            return false;
        };
        let stride = addr.buffer.stride;
        let index = self.get(addr.index).max;
        match addr.offset {
            Offset::Raw => (index / 4).saturating_add(last) < bytes / 4,
            Offset::Scalar => stride == 4 && index < bytes / 4,
            Offset::Words(word) => {
                stride >= 4 && index < bytes / stride && word.saturating_add(last) < stride / 4
            }
            Offset::Bytes { value, limit } => {
                let offset = self.get(value);
                stride >= 4 && index < bytes / stride && offset.aligned && offset.max < limit
            }
        }
    }

    fn address(&self, op: &mut BufferOp) {
        let (addr, last) = match op {
            BufferOp::Load {
                address, fields, ..
            } => (address, fields.iter().copied().max().unwrap_or(0)),
            BufferOp::Store { address, values } => (address, values.len() as u32 - 1),
            BufferOp::Atomic { address, .. } => (address, 0),
            _ => return,
        };
        if self.proves(*addr, last) {
            addr.checked = false;
        }
    }

    fn block(&mut self, block: &mut Block, defs: &Definitions) {
        for s in &mut block.0 {
            match s {
                Statement::Define {
                    id,
                    width,
                    rhs: Expression::Arithmetic { key, .. },
                    ..
                } if !key.saturate && !key.args.iter().any(|a| a.abs || a.negate) => {
                    for i in 0..*width {
                        let bound = self.evaluate(key.opcode, &key.args, i);
                        self.set(Key::Result(*id, i as u8), bound);
                    }
                }
                Statement::Pair(id, pair) => {
                    let (sym, _, _) = pair.result();
                    let (a, b) = match pair.as_ref() {
                        Pair::Divide { a, b, .. } | Pair::Swap { a, b, .. } => (a, b),
                        _ => continue,
                    };
                    for (i, (&x, &y)) in a.iter().zip(b).enumerate() {
                        let x = self.get(x);
                        let bound = match (sym, y) {
                            (Symbol::Quotient, Lane::Literal(d)) if d != 0 => {
                                Bound::up_to(x.max / d)
                            }
                            (Symbol::Remainder, Lane::Literal(d)) if d != 0 => {
                                Bound::up_to(x.max.min(d - 1))
                            }
                            (Symbol::Left | Symbol::Right, _) => x.join(self.get(y)),
                            _ => continue,
                        };
                        self.set(Key::Named(*id, sym, i as u8), bound);
                    }
                }
                Statement::Buffer(op) => self.address(op),
                Statement::Flow(f) => {
                    if let Flow::If(pred, yes, no) = f.as_mut() {
                        self.child(yes, Some((pred, true)), defs);
                        if let Some(no) = no {
                            self.child(no, Some((pred, false)), defs);
                        }
                    } else {
                        for child in s.children_mut() {
                            self.child(child, None, defs);
                        }
                    }
                }
                _ => (),
            }
        }
    }

    fn child(
        &mut self,
        block: &mut Block,
        condition: Option<(&Predicate, bool)>,
        defs: &Definitions,
    ) {
        let checkpoint = self.undo.len();
        if let Some((pred, arm)) = condition {
            self.assume(pred, arm, defs);
        }
        self.block(block, defs);
        for (k, old) in self.undo.drain(checkpoint..).rev() {
            if let Some(bound) = old {
                self.lanes.insert(k, bound);
            } else {
                self.lanes.remove(&k);
            }
        }
    }
}

impl Block {
    pub(super) fn prove_shared_bounds(&mut self, threads: [u32; 3], defs: &Definitions) {
        if !self.0.iter().any(|s| matches!(s, Statement::Buffer(op) if matches!(op.as_ref(), BufferOp::Shared { .. }))) {
            return;
        }
        // The declaration validates nonzero dimensions and a product <= 1024.
        let mut bounds = Bounds::default();
        for (axis, count) in threads.into_iter().enumerate() {
            bounds.set(Key::Local(axis as u8), Bound::up_to(count - 1));
        }
        bounds.set(
            Key::Index,
            Bound::up_to(threads.into_iter().product::<u32>() - 1),
        );
        bounds.block(self, defs);
    }
}
