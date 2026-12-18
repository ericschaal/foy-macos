//! Value numbering for arithmetic and immutable indexed reads. At a join,
//! forget only definitions introduced since entering the branch or loop.
use super::*;

type Address = (Array, u32, Lane);

#[derive(Clone, Copy)]
pub(super) struct Mark {
    expressions: usize,
    reads: usize,
}

#[derive(Default)]
pub(super) struct Available {
    values: BTreeMap<Rc<ValueKey>, (u32, Type)>,
    rows: HashMap<Address, Base>,
    expressions: Vec<Rc<ValueKey>>,
    reads: Vec<Address>,
}

impl Available {
    pub(super) fn mark(&self) -> Mark {
        Mark {
            expressions: self.expressions.len(),
            reads: self.reads.len(),
        }
    }

    pub(super) fn restore(&mut self, mark: Mark) {
        for key in self.expressions.drain(mark.expressions..) {
            self.values.remove(&key);
        }
        for address in self.reads.drain(mark.reads..) {
            self.rows.remove(&address);
        }
    }

    pub(super) fn row(&self, address: &Address) -> Option<&Base> {
        self.rows.get(address)
    }

    pub(super) fn remember(&mut self, address: Address, base: Base) {
        let old = self.rows.insert(address, base);
        debug_assert!(old.is_none());
        self.reads.push(address);
    }
}

impl Emitter {
    pub(super) fn number(
        &mut self,
        id: u32,
        inst: &Instruction,
        dst: &Operand,
        lanes: &[u8],
        args: Box<[Source]>,
        early_derivative: bool,
    ) -> Result<()> {
        let opcode = inst.opcode;
        let width = lanes.len();
        let key = ValueKey {
            opcode: opcode.to_u32(),
            saturate: inst.saturate,
            // Unity's built-in vertex transforms use fma. Matching their rounding
            // keeps depth equal across passes even when Metal enables fast math.
            fused_mad: opcode == Op::Mad
                && self.stage == Stage::Vertex
                && self.interface.unity.is_some(),
            width: width as u8,
            args,
        };
        let uniform = key
            .args
            .iter()
            .all(|s| s.values().iter().all(Lane::uniform));
        let (id, ty) = match self.available.values.entry(Rc::new(key)) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let ty = arithmetic(
                    opcode,
                    &entry.key().args,
                    width,
                    entry.key().fused_mad,
                    None,
                )?;
                let ty = if inst.saturate { Float } else { ty };
                let rhs = Expression::Arithmetic {
                    key: entry.key().clone(),
                    in_loop: !self.loops.is_empty(),
                };
                self.available.expressions.push(entry.key().clone());
                entry.insert((id, ty));
                if early_derivative {
                    self.prologue.define(id, ty, width, rhs);
                } else {
                    self.define(id, ty, width, rhs);
                }
                (id, ty)
            }
        };
        self.result(
            dst,
            lanes,
            Base::Result {
                id,
                uniform,
                width: width as u8,
            },
            ty,
        )
    }
}
