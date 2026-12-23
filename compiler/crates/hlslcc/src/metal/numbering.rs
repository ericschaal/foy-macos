//! Value numbering for arithmetic and indexed reads. At a join,
//! forget only definitions introduced since entering the branch or loop.
use super::*;

use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct FastHash(u64);

impl Hasher for FastHash {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHash>>;

#[derive(Clone, Copy)]
pub(super) struct Mark {
    expressions: usize,
    reads: usize,
}

#[derive(Default)]
pub(super) struct Available {
    values: FastMap<Rc<ValueKey>, (u32, Type)>,
    rows: FastMap<Row, Base>,
    expressions: Vec<Rc<ValueKey>>,
    reads: Vec<Row>,
}

impl Available {
    pub(super) fn reserve(&mut self, n: usize) {
        self.values.reserve(n / 2);
    }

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
}

impl Emitter {
    fn cached_row(&mut self, address: Row, define: impl FnOnce(&mut Self) -> Base) -> Base {
        if let Some(&known) = self.available.rows.get(&address) {
            return known;
        }
        let base = define(self);
        let old = self.available.rows.insert(address, base);
        debug_assert!(old.is_none());
        if !self.branches.is_empty() || !self.loops.is_empty() {
            self.available.reads.push(address);
        }
        base
    }

    pub(super) fn indexed_row(&mut self, row: Row, size: u32, ty: Type) -> Base {
        self.cached_row(row, |emitter| {
            let id = emitter.row_indices.len() as u32;
            emitter.row_indices.push(row);
            let base = Base::Named(id, Symbol::BufferRow);
            let block = if matches!(row.array, Array::MutableTable(..)) {
                &mut emitter.body
            } else {
                emitter.destination(Producer::Indexed(id))
            };
            block.buffer(BufferOp::Indexed {
                base,
                row,
                size,
                ty,
            });
            base
        })
    }

    // Keep multiword read-only records four-byte aligned, including odd strides.
    pub(super) fn record_register(&self, view: View, buffer: Buffer) -> Option<u32> {
        match view {
            View::Resource(slot) if self.stage == Stage::Compute && buffer.stride > 4 => Some(slot),
            _ => None,
        }
    }

    pub(super) fn record_row(
        &mut self,
        id: u32,
        view: View,
        buffer: Buffer,
        index: Lane,
    ) -> Option<Base> {
        let register = self.record_register(view, buffer)?;
        let address = Row {
            array: Array::Record(register),
            offset: 0,
            lane: index,
        };
        Some(self.cached_row(address, |emitter| {
            let row = Base::Named(id, Symbol::Record);
            emitter.body.record(ir::ranges::Record {
                checked: true,
                row,
                register,
                index,
                buffer,
            });
            row
        }))
    }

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
            opcode,
            saturate: inst.saturate,
            // Unity uses fma in both graphics stages. Fast math can otherwise
            // reassociate a MAD chain and change depth or fragment color.
            fused_mad: opcode == Op::Mad
                && self.stage != Stage::Compute
                && self.interface.unity.is_some(),
            width: width as u8,
            args,
        };
        let uniform = key
            .args
            .iter()
            .all(|s| s.values().iter().all(Lane::uniform));
        let (id, ty) = match self.available.values.entry(Rc::new(key)) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let key = entry.key();
                let ty = arithmetic(opcode, &key.args, width, key.fused_mad, None)?;
                let ty = if inst.saturate { Float } else { ty };
                let rhs = Expression::Arithmetic {
                    key: key.clone(),
                    in_loop: !self.loops.is_empty(),
                };
                if !self.branches.is_empty() || !self.loops.is_empty() {
                    self.available.expressions.push(key.clone());
                }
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
