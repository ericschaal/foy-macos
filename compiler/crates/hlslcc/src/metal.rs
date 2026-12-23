//! Lower the decoded SM5 program into Metal, tracking every temporary component.
mod control;
mod declarations;
mod dispatch;
mod ir;
mod lookup;
mod loops;
mod memory;
mod moves;
mod numbering;
mod plan;
mod resources;
mod tables;

use ir::buffer::{Array, BufferOp, Fence, Row};
use ir::{Block, Definitions, Expression, Flow, Header, Mask, Pair, Predicate};
use numbering::{Available, Mark};
use resources::{Access, Buffer, Dimension, Storage, Texture, View};
use std::rc::Rc;

use crate::{
    Shader, Stage,
    alu::{Source, arithmetic},
    graphics::{Interface, scalar_output},
    values::{
        Base, Lane, Symbol, Type,
        Type::{Float, Uint},
        channels, component, expression, index, plain,
    },
};
use anyhow::{Context, Result, bail, ensure};
use dxbc::shex::{
    ComponentSelect as Select, Instruction, InstructionKind as Kind, Opcode as Op, Operand,
    OperandIndex::{Imm32, Relative, RelativePlusImm},
    Program, RegisterType as Reg, ReturnType,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write,
};

#[derive(Clone, PartialEq, Eq, Hash)]
struct ValueKey {
    opcode: u32,
    saturate: bool,
    fused_mad: bool,
    width: u8,
    args: Box<[Source]>,
}

type Changes = BTreeMap<(usize, usize), Option<Lane>>;

struct Table {
    components: u32,
    rows: Vec<[Option<Lane>; 4]>,
    mutable: bool,
    version: u32,
}

struct Branch {
    mark: Mark,
    start: u32,
    first_merge: u32,
    first_row: u32,
    outer: Block,
    condition: Predicate,
    uniform: bool,
    quad_exit: bool,
    before: Changes,
    written: BTreeMap<u32, u8>,
    then_arm: Option<(Block, Changes)>,
}

#[derive(Clone, Copy)]
enum TailGuard {
    QuadVote,
    LoopEntry,
}

// One DXBC instruction may address several independent constant rows.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Producer {
    Instruction(u32),
    Indexed(u32),
}

#[derive(Default)]
struct Emitter {
    buffers: BTreeMap<View, Buffer>,
    atomic_views: BTreeSet<View>,
    counters: BTreeSet<View>,
    stage: Stage,
    interface: Interface,
    samplers: BTreeMap<u32, bool>,
    threads: Option<[u32; 3]>,
    grid: u8,
    group: u8,
    local: u8,
    group_index: bool,
    branches_on_low_bit: bool,
    constants: BTreeMap<u32, u32>,
    textures: BTreeMap<View, Texture>,
    temps: Vec<[Option<Lane>; 4]>,
    branches: Vec<Branch>,
    sampling_tail: Option<TailGuard>,
    divergent_return: bool,
    guarded: BTreeMap<(usize, usize), moves::Guarded>,
    loops: Vec<loops::Loop>,
    merges: u32,
    prologue: Block,
    body: Block,
    available: Available,
    definitions: Definitions,
    promote: BTreeMap<Producer, usize>,
    tables: BTreeMap<u32, Table>,
    mutable_tables: BTreeSet<u32>,
    immediate: Vec<[u32; 4]>,
    row_indices: Vec<Row>,
}

impl Emitter {
    // Keep multiword read-only records four-byte aligned, including odd strides.
    fn reads_records(&self, key: View, buf: Buffer) -> bool {
        self.stage == Stage::Compute && key.read_only() && buf.stride > 4
    }

    // Both layouts are four raw 32-bit lanes. Graphics constants are mostly
    // floats, so use the floating view there and bitcast only integer uses.
    fn constant_type(&self) -> Type {
        if self.stage == Stage::Compute {
            Uint
        } else {
            Float
        }
    }

    fn derivatives_allowed(&self) -> bool {
        self.stage == Stage::Fragment && self.uniform_flow()
    }

    fn uniform_flow(&self) -> bool {
        !self.divergent_return && self.branches.iter().all(|branch| branch.uniform)
    }

    pub(super) fn bump_mutable_tables(&mut self) {
        for table in self.tables.values_mut() {
            if table.mutable {
                table.version += 1;
            }
        }
    }

    fn relative_index(&mut self, row: &dxbc::shex::OperandIndex) -> Result<(Lane, u32)> {
        let (offset, address) = match row {
            Relative(address) => (0, address),
            RelativePlusImm(n, address) => (*n, address),
            _ => bail!("invalid relative index"),
        };
        plain(address)?;
        ensure!(
            matches!(
                address.reg_type,
                Reg::Temp
                    | Reg::Input
                    | Reg::ThreadID
                    | Reg::ThreadGroupID
                    | Reg::ThreadIDInGroup
                    | Reg::ThreadIDInGroupFlattened
            ) && matches!(address.components, Select::Scalar(_)),
            "invalid relative index"
        );
        Ok((self.source(address, &[0])?.lanes[0], offset))
    }

    fn lane(&mut self, op: &Operand, i: u8) -> Result<Lane> {
        let c = component(op, i)?;
        let ty = if op.reg_type == Reg::ConstantBuffer {
            self.constant_type()
        } else {
            Uint
        };
        let base = match op.reg_type {
            Reg::Input | Reg::Coverage => return self.interface.read(op, c),
            Reg::Temp => {
                return self
                    .temps
                    .get(index(op, Reg::Temp)? as usize)
                    .and_then(|r| r[usize::from(c)])
                    .context("undefined temporary lane");
            }
            Reg::ThreadID if op.indices.is_empty() && self.grid & (1 << c) != 0 => {
                Base::Thread(Symbol::GridId)
            }
            Reg::ThreadGroupID if op.indices.is_empty() && self.group & (1 << c) != 0 => {
                Base::Thread(Symbol::GroupId)
            }
            Reg::ThreadIDInGroup if op.indices.is_empty() && self.local & (1 << c) != 0 => {
                Base::Thread(Symbol::LocalId)
            }
            Reg::ThreadIDInGroupFlattened
                if op.indices.is_empty() && c == 0 && self.group_index =>
            {
                return Ok(Lane::Value {
                    ty: Uint,
                    base: Base::GroupIndex,
                    component: None,
                });
            }
            Reg::ConstantBuffer | Reg::IndexableTemp | Reg::ImmConstBuffer => {
                let (slot, row) = match (op.reg_type, op.indices.as_slice()) {
                    (Reg::ImmConstBuffer, [row]) => (&0, row),
                    (Reg::ConstantBuffer | Reg::IndexableTemp, [Imm32(slot), row]) => (slot, row),
                    _ => bail!("invalid indexed reference"),
                };
                let (array, size) = if op.reg_type == Reg::ImmConstBuffer {
                    ensure!(!self.immediate.is_empty(), "undeclared immediate buffer");
                    if let Imm32(i) = row {
                        return Ok(Lane::Literal(
                            self.immediate
                                .get(*i as usize)
                                .context("invalid immediate row")?[c as usize],
                        ));
                    }
                    (Array::Immediate, self.immediate.len() as u32)
                } else if op.reg_type == Reg::IndexableTemp {
                    let table = self.tables.get(slot).context("undeclared table")?;
                    ensure!(u32::from(c) < table.components, "invalid table component");
                    if table.mutable {
                        let size = table.rows.len() as u32;
                        let array = Array::MutableTable(*slot, table.version);
                        let (lane, offset) = match row {
                            Imm32(i) => {
                                ensure!(*i < size, "invalid table index");
                                (Lane::Literal(*i), 0)
                            }
                            Relative(_) | RelativePlusImm(..) => self.relative_index(row)?,
                            _ => bail!("invalid row"),
                        };
                        let key = Row {
                            array,
                            offset,
                            lane,
                        };
                        let base = if let Some(&known) = self.available.row(&key) {
                            known
                        } else {
                            let id = self.row_indices.len() as u32;
                            let base = Base::Named(id, Symbol::BufferRow);
                            self.row_indices.push(key);
                            self.body.buffer(BufferOp::Indexed {
                                base,
                                row: key,
                                size,
                                ty,
                            });
                            let scoped = !self.branches.is_empty() || !self.loops.is_empty();
                            self.available.remember(key, base, scoped);
                            base
                        };
                        return Ok(Lane::Value {
                            ty,
                            base,
                            component: Some(c),
                        });
                    }
                    if let Imm32(i) = row {
                        return table
                            .rows
                            .get(*i as usize)
                            .and_then(|r| r[c as usize])
                            .context("uninitialized table entry");
                    }
                    ensure!(
                        table.rows.iter().all(|r| r[c as usize].is_some()),
                        "incomplete table column"
                    );
                    (Array::Table(*slot), table.rows.len() as u32)
                } else {
                    let size = *self.constants.get(slot).context("undeclared cbuffer")?;
                    let array = self
                        .interface
                        .unity
                        .as_ref()
                        .and_then(|u| u.layout.instances.get(slot))
                        .map_or(Array::Constant(*slot), |&(_, stride)| {
                            Array::Instance(*slot, stride)
                        });
                    (array, size)
                };
                match row {
                    Imm32(row) => {
                        ensure!(*row < size, "undeclared cbuffer row");
                        if let Some(target) = self
                            .interface
                            .unity
                            .as_ref()
                            .and_then(|u| u.layout.moves.get(&(*slot, *row, c)))
                        {
                            return Ok(Lane::Value {
                                ty,
                                base: Base::Constant(*slot, *target),
                                component: Some(0),
                            });
                        }
                        Base::Constant(*slot, *row)
                    }
                    Relative(_) | RelativePlusImm(..) => {
                        if op.reg_type == Reg::ConstantBuffer
                            && let Some(u) = &self.interface.unity
                        {
                            ensure!(
                                !u.layout.moves.keys().any(|(s, _, _)| s == slot),
                                "dynamic indexing of relocated constants"
                            );
                        }
                        let (lane, offset) = self.relative_index(row)?;
                        let key = Row {
                            array,
                            offset,
                            lane,
                        };
                        if let Some(&known) = self.available.row(&key) {
                            known
                        } else {
                            let id = self.row_indices.len() as u32;
                            let base = Base::Named(id, Symbol::BufferRow);
                            self.row_indices.push(key);
                            self.destination(Producer::Indexed(id))
                                .buffer(BufferOp::Indexed {
                                    base,
                                    row: key,
                                    size,
                                    ty,
                                });
                            let scoped = !self.branches.is_empty() || !self.loops.is_empty();
                            self.available.remember(key, base, scoped);
                            base
                        }
                    }
                    _ => bail!("invalid row"),
                }
            }
            Reg::Immediate32
                if op.indices.is_empty() && matches!(op.immediate_values.len(), 1 | 4) =>
            {
                return Ok(Lane::Literal(
                    *op.immediate_values
                        .get(usize::from(c))
                        .context("missing immediate lane")?,
                ));
            }
            _ => bail!("unsupported or undeclared source {:?}", op.reg_type),
        };
        Ok(Lane::Value {
            ty,
            base,
            component: Some(c),
        })
    }

    fn source(&mut self, op: &Operand, lanes: &[u8]) -> Result<Source> {
        let mut values = [Lane::Literal(0); 4];
        for (dst, &i) in values.iter_mut().zip(lanes) {
            *dst = self.lane(op, i)?;
        }
        Ok(Source {
            size: lanes.len() as u8,
            lanes: values,
            abs: op.abs,
            negate: op.negate,
        })
    }

    fn uint(&mut self, op: &Operand, lane: u8) -> Result<Lane> {
        let source = self.source(op, &[lane])?;
        let _ = source.display(Uint)?;
        Ok(source.lanes[0])
    }

    fn uints(&mut self, value: &Operand, lanes: &[u8]) -> Result<Box<[Lane]>> {
        lanes.iter().map(|&i| self.uint(value, i)).collect()
    }

    fn write(&mut self, dst: &Operand, lanes: &[u8], values: &[Lane]) -> Result<()> {
        plain(dst)?;
        if dst.reg_type == Reg::IndexableTemp {
            let [Imm32(slot), row] = dst.indices.as_slice() else {
                bail!("invalid table index")
            };
            let (mutable, size, components) = {
                let table = self.tables.get(slot).context("undeclared table")?;
                (table.mutable, table.rows.len() as u32, table.components)
            };
            for &c in lanes {
                ensure!(u32::from(c) < components, "invalid table component");
            }
            if mutable {
                let target = match row {
                    Imm32(index) => {
                        ensure!(*index < size, "invalid table index");
                        ir::buffer::TableRow::Static(*index)
                    }
                    Relative(_) | RelativePlusImm(..) => {
                        let (lane, offset) = self.relative_index(row)?;
                        ir::buffer::TableRow::Dynamic { lane, offset }
                    }
                    _ => bail!("invalid table index"),
                };
                let mut mask = [0u8; 4];
                for (i, &c) in lanes.iter().enumerate() {
                    mask[i] = c;
                }
                self.body.buffer(BufferOp::TableStore {
                    slot: *slot,
                    size,
                    row: target,
                    lanes: mask,
                    len: lanes.len() as u8,
                    values: values.into(),
                });
                if let Some(table) = self.tables.get_mut(slot) {
                    table.version += 1;
                }
                return Ok(());
            }
            // Only immutable entry values can initialize an unconditional lookup table.
            ensure!(
                self.branches.is_empty() && self.loops.is_empty(),
                "conditional table write"
            );
            let Imm32(index) = row else {
                bail!("dynamic table write")
            };
            let table = self.tables.get_mut(slot).context("undeclared table")?;
            let row = table
                .rows
                .get_mut(*index as usize)
                .context("invalid table index")?;
            for (&c, &value) in lanes.iter().zip(values) {
                ensure!(
                    matches!(
                        value,
                        Lane::Literal(_)
                            | Lane::Value {
                                base: Base::Constant(..),
                                ..
                            }
                    ),
                    "nonconstant table entry"
                );
                ensure!(
                    row[c as usize].replace(value).is_none(),
                    "invalid or repeated table write"
                );
            }
            return Ok(());
        }
        if dst.reg_type == Reg::Output || scalar_output(dst.reg_type).is_some() {
            self.body
                .output(self.interface.write(self.stage, dst, lanes, values)?);
            return Ok(());
        }
        self.write_temp(dst, lanes, values.iter().copied().map(Some))
    }

    fn write_temp(
        &mut self,
        dst: &Operand,
        lanes: &[u8],
        values: impl IntoIterator<Item = Option<Lane>>,
    ) -> Result<()> {
        let slot = index(dst, Reg::Temp)? as usize;
        let temp = self.temps.get_mut(slot).context("undeclared destination")?;
        for (&i, value) in lanes.iter().zip(values) {
            let i = usize::from(i);
            self.guarded.remove(&(slot, i));
            if let Some(branch) = self.branches.last_mut() {
                branch.before.entry((slot, i)).or_insert(temp[i]);
            }
            temp[i] = value;
        }
        Ok(())
    }

    fn destination(&mut self, id: Producer) -> &mut Block {
        match self.promote.get(&id) {
            Some(&depth) if depth < self.branches.len() => &mut self.branches[depth].outer,
            _ => &mut self.body,
        }
    }

    fn define(&mut self, id: u32, ty: Type, width: usize, rhs: Expression) {
        self.definitions.define(id, &rhs);
        self.destination(Producer::Instruction(id))
            .define(id, ty, width, rhs);
    }

    // min(ftou(x), k) can clamp before conversion for exactly representable
    // bounds. fmax maps NaNs to zero and fmin bounds positive infinity.
    fn bounded_ftou(&mut self, id: u32, cast: &Instruction, min: &Instruction) -> Result<bool> {
        let ([dst, src], [out, value, limit]) = (cast.operands(), min.operands()) else {
            return Ok(false);
        };
        let Select::Mask(mask @ 1..=15) = dst.components else {
            return Ok(false);
        };
        let lanes = channels(mask);
        if min.opcode != Op::UMin
            || cast.saturate
            || min.saturate
            || cast.precise_mask != 0
            || min.precise_mask != 0
            || dst.reg_type != Reg::Temp
            || dst != out
            || value.reg_type != Reg::Temp
            || dst.indices != value.indices
            || limit.reg_type != Reg::Immediate32
            || limit.abs
            || limit.negate
            || value.abs
            || value.negate
            || !lanes.iter().all(|&c| component(value, c).ok() == Some(c))
        {
            return Ok(false);
        }
        let cap = self.source(limit, lanes)?;
        if !cap
            .values()
            .iter()
            .all(|v| matches!(v, Lane::Literal(n) if *n <= 1 << 24))
        {
            return Ok(false);
        }
        let src = self.source(src, lanes)?;
        let uniform = src.values().iter().all(Lane::uniform);
        self.define(
            id,
            Uint,
            lanes.len(),
            Expression::Clamped(Rc::new((src, cap))),
        );
        self.result(
            dst,
            lanes,
            Base::Result {
                id,
                uniform,
                width: lanes.len() as u8,
            },
            Uint,
        )?;
        Ok(true)
    }

    fn instruction(&mut self, id: u32, inst: &Instruction, ops: &[Operand]) -> Result<()> {
        use Op::*;
        let opcode = inst.opcode;
        ensure!(inst.precise_mask == 0, "unsupported precise modifier");
        if inst.saturate {
            ensure!(
                matches!(
                    opcode,
                    Mov | Movc
                        | Add
                        | Mul
                        | Div
                        | Mad
                        | Min
                        | Max
                        | Dp2
                        | Dp3
                        | Dp4
                        | Frc
                        | Exp
                        | Log
                        | Sqrt
                        | Rcp
                        | Rsq
                        | Round_ne
                        | Round_ni
                        | Round_pi
                        | Round_z
                ) || crate::alu::derivative(opcode),
                "unsupported saturation modifier"
            );
        }
        if let Some(target) = memory::atomic_target(opcode) {
            return self.atomic(id, inst, target, ops);
        }
        match (opcode, ops) {
            (Sync, []) => {
                ensure!(
                    self.stage == Stage::Compute && self.uniform_flow(),
                    "barrier requires uniform compute flow"
                );
                // Only non-globally-coherent UAVs are accepted. Both UAV fence
                // scopes therefore order accesses within this threadgroup.
                let fence = match inst.sync_flags {
                    1 => Fence::Execution,
                    3 => Fence::Shared,
                    5 | 9 => Fence::Device,
                    7 | 11 => Fence::Both,
                    _ => bail!("expected a threadgroup execution barrier"),
                };
                self.body.buffer(BufferOp::Barrier(fence));
                return Ok(());
            }
            (Sincos, [sin, cos, src])
                if sin.reg_type != Reg::Null
                    && cos.reg_type != Reg::Null
                    && sin.components == cos.components =>
            {
                let Select::Mask(mask @ 1..=15) = sin.components else {
                    bail!("invalid result mask")
                };
                let lanes = channels(mask);
                let x = self.source(src, lanes)?;
                self.pair(id, Pair::SinCos(x));
                return self.write_pair(&mut [
                    (sin, lanes, Base::Named(id, Symbol::Sin), Float),
                    (cos, lanes, Base::Named(id, Symbol::Cos), Float),
                ]);
            }
            (Sincos | UDiv | Swapc, [first, second, ..]) => {
                if opcode == Swapc {
                    ensure!(
                        first.reg_type != second.reg_type || first.indices != second.indices,
                        "aliased swap destinations"
                    );
                }
                let mut results = Vec::new();
                // Both destinations see the old source even when one aliases it.
                for (which, dst) in [first, second].into_iter().enumerate() {
                    plain(dst)?;
                    if dst.reg_type == Reg::Null {
                        continue;
                    }
                    let Select::Mask(mask @ 1..=15) = dst.components else {
                        bail!("invalid result mask")
                    };
                    let lanes = channels(mask);
                    let rhs = match (opcode, &ops[2..]) {
                        (Swapc, [test, a, b]) => {
                            let (x, y) = [(a, b), (b, a)][which];
                            Pair::Swap {
                                a: self.uints(x, lanes)?,
                                b: self.uints(y, lanes)?,
                                test: self.uints(test, lanes)?,
                                right: which == 1,
                            }
                        }
                        (Sincos, [input]) => {
                            let x = self.source(input, lanes)?;
                            if which == 0 {
                                Pair::Sin(x)
                            } else {
                                Pair::Cos(x)
                            }
                        }
                        (UDiv, [left, right]) => Pair::Divide {
                            a: self.uints(left, lanes)?,
                            b: self.uints(right, lanes)?,
                            remainder: which == 1,
                        },
                        _ => bail!("invalid operands"),
                    };
                    let (base, ty) = self.pair(id, rhs);
                    results.push((dst, lanes, base, ty));
                }
                return self.write_pair(&mut results);
            }
            (Discard | If | Case | Else | Ret | Retc, _) => return self.control(id, inst, ops),
            (StoreStructured | StoreRaw | StoreUavTyped, _) => {
                return self.store(opcode, ops);
            }
            _ => (),
        }
        let ops = match (opcode, ops) {
            (IMul | UMul, [high, tail @ ..]) => {
                plain(high)?;
                ensure!(high.reg_type == Reg::Null, "multiply-high result");
                tail
            }
            _ => ops,
        };
        let (dst, src) = ops.split_first().context("expected destination")?;
        let mask = match dst.components {
            Select::OneComponent if scalar_output(dst.reg_type).is_some() => 1,
            Select::Mask(mask @ 1..=15) => mask,
            _ => bail!("invalid write mask"),
        };
        let lanes = channels(mask);
        if opcode == Movc
            && !inst.saturate
            && dst.reg_type == Reg::Temp
            && let [test, yes, no] = src
            && !yes.abs
            && !yes.negate
            && !no.abs
            && !no.negate
        {
            return self.select_temp(id, inst, dst, lanes, [test, yes, no]);
        }
        if matches!(opcode, Eval_sampleIndex | Eval_centroid) {
            let Some((input, tail)) = src.split_first() else {
                bail!("missing interpolant")
            };
            let slot = index(input, Reg::Input)?;
            let mut values = self.source(input, lanes)?.values().to_vec();
            for lane in &mut values {
                let Lane::Value {
                    base: base @ Base::Input(_, true),
                    ty: Float,
                    ..
                } = lane
                else {
                    bail!("expected a floating-point interpolant");
                };
                *base = Base::Result {
                    id,
                    uniform: false,
                    width: 4,
                };
            }
            let sample = match (opcode, tail) {
                (Eval_sampleIndex, [sample]) => Some(self.uint(sample, 0)?),
                (Eval_centroid, []) => None,
                _ => bail!("invalid interpolation operands"),
            };
            self.body.interpolate(id, slot, sample);
            return self.write(dst, lanes, &values);
        }
        if let (Mov, [s]) = (opcode, src)
            && !inst.saturate
            && !s.abs
            && !s.negate
        {
            if dst.reg_type == Reg::Temp && s.reg_type == Reg::Temp {
                return self.copy_temp(dst, lanes, s);
            }
            let source = self.source(s, lanes)?;
            return self.write(dst, lanes, source.values());
        }
        if let (crate::decode::CHECK_MAPPED, [status]) = (opcode, src) {
            let status = self.source(status, lanes)?;
            ensure!(
                !status.abs
                    && !status.negate
                    && status.values().iter().all(|v| matches!(
                        v,
                        Lane::Value {
                            base: Base::Named(_, Symbol::Residency),
                            ..
                        }
                    )),
                "expected texture residency status"
            );
            return self.write(dst, lanes, status.values());
        }
        if matches!(
            opcode,
            LdStructured
                | LdRaw
                | BufInfo
                | Sample
                | SampleL
                | SampleB
                | SampleD
                | SampleC
                | SampleCLz
                | Gather4
                | Gather4C
                | Resinfo
                | SampleInfo
                | LdMs
                | Ld
                | LdUavTyped
        ) || crate::decode::feedback_op(opcode).is_some()
        {
            return self.load(id, inst, dst, lanes, src);
        }
        // Value numbering uses immutable register lanes, never emitted source text.
        // Dot products consume the first N source lanes regardless of the destination mask.
        let read_lanes: &[u8] = match opcode {
            Dp2 => &[0, 1],
            Dp3 => &[0, 1, 2],
            Dp4 => &[0, 1, 2, 3],
            _ => lanes,
        };
        let mut args = Vec::with_capacity(src.len());
        for op in src {
            args.push(self.source(op, read_lanes)?);
        }
        let mut early_derivative = false;
        if crate::alu::derivative(opcode) && !self.derivatives_allowed() {
            if self.can_promote_gradient() {
                // Only the value moves. A conditional destination still belongs to its arm.
                let [arg] = args.as_slice() else {
                    bail!("expected a derivative operand")
                };
                let depth = self.promote_inputs(arg.values().to_vec())?;
                self.promote.insert(Producer::Instruction(id), depth);
            } else {
                // A direct stage input is available before a divergent return.
                ensure!(
                    self.stage == Stage::Fragment
                        && self.divergent_return
                        && self.branches.is_empty()
                        && self.loops.is_empty()
                        && matches!(src, [input] if input.reg_type == Reg::Input),
                    "derivative outside uniform fragment flow"
                );
                early_derivative = true;
            }
        }
        self.number(
            id,
            inst,
            dst,
            lanes,
            args.into_boxed_slice(),
            early_derivative,
        )
    }

    fn write_pair(&mut self, results: &mut [(&Operand, &[u8], Base, Type)]) -> Result<()> {
        ensure!(!results.is_empty(), "missing destination");
        // A table address may use the other destination's incoming temporary.
        if let [(first, ..), (second, ..)] = results
            && first.reg_type == Reg::Temp
            && second.reg_type == Reg::IndexableTemp
        {
            results.swap(0, 1);
        }
        for &(dst, lanes, base, ty) in results.iter() {
            self.result(dst, lanes, base, ty)?;
        }
        Ok(())
    }

    fn result(&mut self, dst: &Operand, lanes: &[u8], base: Base, ty: Type) -> Result<()> {
        let width = lanes.len();
        let mut values = [Lane::Literal(0); 4];
        for (i, slot) in values.iter_mut().take(width).enumerate() {
            *slot = Lane::Value {
                base,
                ty,
                component: (width > 1).then_some(i as u8),
            };
        }
        if dst.reg_type == Reg::Temp {
            plain(dst)?;
            return self.write_temp(dst, lanes, values[..width].iter().copied().map(Some));
        }
        self.write(dst, lanes, &values[..width])
    }
}

pub fn emit(stage: Stage, program: Program, interface: Interface) -> Result<Shader> {
    let plan = plan::Plan::new(stage, program)?;
    let retry_interface = (stage == Stage::Fragment).then(|| interface.clone());
    let mut emitter = lower(&plan, interface, BTreeMap::new())?;
    // Only re-emit if a gradient required moving earlier pure operations.
    if !emitter.promote.is_empty() {
        let retry = retry_interface.context("unexpected gradient promotion outside fragment")?;
        emitter = lower(&plan, retry, emitter.promote)?;
    }
    if emitter
        .textures
        .values()
        .any(|t| t.access == Some(Access::Compare))
    {
        emitter.body.resolve_depth_reads(&emitter.textures)?;
    }
    let normals = emitter
        .interface
        .unity
        .as_ref()
        .map_or(0, |u| u.normal_inputs);
    emitter
        .body
        .optimize(stage, &emitter.definitions, normals, &emitter.row_indices);
    emitter.finish()
}

fn lower(
    plan: &plan::Plan,
    interface: Interface,
    promote: BTreeMap<Producer, usize>,
) -> Result<Emitter> {
    let body = &plan.body;
    let mut mutable_tables = BTreeSet::new();
    if body
        .iter()
        .any(|i| matches!(i.kind, Kind::DclIndexableTemp { .. }))
    {
        let mut depth = 0usize;
        let mut read_tables = BTreeSet::new();
        let mut written_lanes: BTreeMap<(u32, u32), u8> = BTreeMap::new();
        for inst in body {
            match inst.opcode {
                Op::If | Op::Case | Op::Loop => depth += 1,
                Op::EndIf | Op::EndLoop => depth = depth.saturating_sub(1),
                _ => (),
            }
            if let Kind::Generic { operands } = &inst.kind {
                for (idx, op) in operands.iter().enumerate() {
                    if op.reg_type != Reg::IndexableTemp {
                        continue;
                    }
                    let Some(&Imm32(slot)) = op.indices.first() else {
                        continue;
                    };
                    if let Select::Mask(bits) = op.components {
                        let const_mov = idx == 0
                            && inst.opcode == Op::Mov
                            && !inst.saturate
                            && operands.get(1).is_some_and(|src| {
                                !src.abs
                                    && !src.negate
                                    && matches!(
                                        src.reg_type,
                                        Reg::Immediate32 | Reg::ConstantBuffer
                                    )
                                    && src.indices.iter().all(|i| matches!(i, Imm32(_)))
                            });
                        if depth > 0 || read_tables.contains(&slot) || !const_mov {
                            mutable_tables.insert(slot);
                        } else if let [Imm32(_), Imm32(row)] = op.indices.as_slice() {
                            let seen = written_lanes.entry((slot, *row)).or_insert(0);
                            if *seen & bits != 0 {
                                mutable_tables.insert(slot);
                            }
                            *seen |= bits;
                        } else {
                            mutable_tables.insert(slot);
                        }
                    } else {
                        read_tables.insert(slot);
                    }
                }
            }
        }
    }
    let mut emitter = Emitter {
        stage: plan.stage,
        interface,
        promote,
        mutable_tables,
        definitions: Definitions::new(body.len()),
        ..Default::default()
    };
    let mut started = false;
    emitter.body.reserve(body.len());
    emitter.available.reserve(body.len());
    for inst in body {
        if let Some(target) = memory::atomic_target(inst.opcode) {
            let dst = inst
                .operands()
                .get(target)
                .context("missing atomic destination")?;
            if matches!(inst.opcode, Op::ImmAtomicAlloc | Op::ImmAtomicConsume) {
                emitter.counters.insert(memory::writable(dst)?);
            } else {
                emitter.atomic_views.insert(memory::writable(dst)?);
            }
        } else if matches!(inst.opcode, Op::Eval_sampleIndex | Op::Eval_centroid) {
            ensure!(
                emitter.stage == Stage::Fragment,
                "interpolation outside fragment"
            );
            emitter
                .interface
                .pull(inst.operands().get(1).context("missing interpolant")?)?;
        }
    }
    let mut instructions = body.iter().enumerate();
    while let Some((i, inst)) = instructions.next() {
        let id = u32::try_from(i)?;
        if matches!(inst.opcode, Op::Else | Op::EndIf)
            && let Some(scope) = emitter.loops.last()
        {
            ensure!(
                emitter.branches.len() > scope.depth,
                "conditional crosses loop boundary"
            );
        }
        // Old conditional copies can die before an unrelated branch. A back
        // edge can still read them, so use textual last reads only outside loops.
        if inst.opcode == Op::If && emitter.loops.is_empty() && !emitter.guarded.is_empty() {
            emitter
                .guarded
                .retain(|&(r, _), _| plan.live.last_read.get(r).is_none_or(|&last| last >= i));
        }
        let result = match &inst.kind {
            Kind::Generic { operands }
                if !started
                    && matches!(
                        inst.opcode,
                        Op::DclThreadGroupSharedMemoryStructured
                            | Op::DclThreadGroupSharedMemoryRaw
                    ) =>
            {
                emitter.shared(operands)
            }
            Kind::Generic { operands }
                if matches!(
                    inst.opcode,
                    Op::Loop | Op::EndLoop | Op::Break | Op::Breakc | Op::Continue | Op::Continuec
                ) =>
            {
                ensure!(
                    !inst.saturate && inst.precise_mask == 0,
                    "invalid loop instruction"
                );
                started = true;
                if inst.opcode == Op::Loop {
                    ensure!(operands.is_empty(), "invalid loop");
                    if emitter.enter_loop(id, &body[i + 1..])? {
                        // The comparison and conditional break became the while condition.
                        instructions.nth(1);
                    }
                    Ok(())
                } else {
                    emitter.loop_edge(inst, operands)
                }
            }
            Kind::Generic { operands }
                if inst.opcode == Op::EndIf
                    && operands.is_empty()
                    && !inst.saturate
                    && inst.precise_mask == 0 =>
            {
                emitter.merge(&plan.live.joins[&i])
            }
            Kind::Generic { operands } => {
                started = true;
                if inst.opcode == Op::Ftou
                    && let Some(min) = body.get(i + 1)
                    && emitter
                        .bounded_ftou(id, inst, min)
                        .with_context(|| format!("instruction {i} Ftou"))?
                {
                    instructions.next();
                    Ok(())
                } else {
                    emitter.instruction(id, inst, operands)
                }
            }
            _ if !started => emitter.declare(inst),
            _ => bail!("late declaration at {i}"),
        };
        result.with_context(|| format!("instruction {i} {:?}", inst.opcode))?;
        if inst.opcode == Op::If && emitter.sampling_tail.is_some() && !emitter.loops.is_empty() {
            emitter.mark_quad_exit(&body[i + 1..])?;
        }
        if plan.sampling_tail == Some(i)
            && let [outer] = emitter.branches.as_mut_slice()
            && !outer.uniform
            && emitter.loops.is_empty()
            && !emitter.divergent_return
        {
            outer.uniform = true;
            emitter.sampling_tail = Some(TailGuard::QuadVote);
        }
    }
    Ok(emitter)
}
