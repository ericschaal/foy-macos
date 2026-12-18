//! Lower the decoded SM5 program into Metal, tracking every temporary component.
mod control;
mod dce;
mod declarations;
mod lookup;
mod loops;
mod memory;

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
    collections::{BTreeMap, BTreeSet, HashMap, btree_map::Entry},
    fmt::Write,
};

#[derive(Clone, Copy)]
struct Texture {
    kind: &'static str,
    ty: Type,
    format: ReturnType,
    access: Option<Access>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    ReadWrite,
    Sample,
    Compare,
}

impl Texture {
    fn new(dimension: &'static str, types: &[ReturnType; 4]) -> Result<Self> {
        let kind = match dimension {
            "buffer" => "texture_buffer",
            "texture2d" | "texture3d" | "texturecube" => dimension,
            "texture2darray" => "texture2d_array",
            "texturecubearray" => "texturecube_array",
            "texture2dms" => "texture2d_ms",
            "texture2dmsarray" => "texture2d_ms_array",
            _ => bail!("unsupported texture dimension {dimension}"),
        };
        ensure!(
            types.iter().all(|&t| t == types[0]),
            "mixed texture return types"
        );
        let ty = match types[0] {
            ReturnType::Float | ReturnType::Unorm | ReturnType::Snorm => Float,
            ReturnType::Uint => Uint,
            ReturnType::Sint => Type::Int,
            _ => bail!("unsupported texture type"),
        };
        Ok(Self {
            kind,
            ty,
            format: types[0],
            access: None,
        })
    }

    fn use_as(&mut self, access: Access) -> Result<Self> {
        ensure!(
            !self.multisampled() || access == Access::Read,
            "invalid MSAA access"
        );
        self.access = Some(match (self.access, access) {
            (None, mode) => mode,
            (Some(old), mode) if old == mode => mode,
            (Some(Access::Read), Access::Sample) | (Some(Access::Sample), Access::Read) => {
                Access::Sample
            }
            _ => bail!("incompatible texture access modes"),
        });
        Ok(*self)
    }

    fn multisampled(self) -> bool {
        matches!(self.kind, "texture2d_ms" | "texture2d_ms_array")
    }
}

#[derive(Clone, Copy)]
enum Storage {
    Device(u32),
    Threadgroup(u32),
}

#[derive(Clone, Copy)]
struct Buffer {
    storage: Storage,
    stride: u32,
    atomic: bool,
}
impl Buffer {
    fn bytes(self) -> String {
        match self.storage {
            Storage::Device(slot) => format!("sizes[{slot}]"),
            Storage::Threadgroup(bytes) => format!("{bytes}u"),
        }
    }

    fn read(self, addr: String) -> String {
        if self.atomic {
            format!("atomic_load_explicit(&{addr}, memory_order_relaxed)")
        } else {
            addr
        }
    }

    fn write(self, addr: &str, value: &str) -> String {
        if self.atomic {
            format!("atomic_store_explicit(&{addr}, {value}, memory_order_relaxed);")
        } else {
            format!("{addr} = {value};")
        }
    }

    fn address(&self, offset: &Operand) -> Result<(String, u32)> {
        plain(offset)?;
        let [bytes] = offset.immediate_values.as_slice() else {
            bail!("dynamic structured offset")
        };
        ensure!(
            offset.reg_type == Reg::Immediate32 && bytes % 4 == 0 && *bytes < self.stride,
            "invalid structured offset"
        );
        Ok((format!("{} / {}u", self.bytes(), self.stride), bytes / 4))
    }

    fn dynamic_address(self, record: &str, offset: &str, count: u32) -> Result<(String, String)> {
        let stride = self.stride;
        let limit = stride
            .checked_sub(4 * count)
            .context("store crosses record")?
            + 4;
        // Check before adding the offset so a wrap cannot address another record.
        Ok((
            format!(
                "{record} < {} / {stride}u && {offset} < {limit}u && ({offset} & 3u) == 0u",
                self.bytes()
            ),
            format!("{record} * {}u + {offset} / 4u", stride / 4),
        ))
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct ValueKey {
    opcode: u32,
    saturate: bool,
    width: u8,
    args: Box<[Source]>,
}

type Changes = BTreeMap<(usize, usize), Option<Lane>>;

enum IntegerCast {
    UniformUint,
    Other,
}

struct Table {
    components: u32,
    rows: Vec<[Option<Lane>; 4]>,
}

struct Branch {
    start: u32,
    first_merge: u32,
    outer: String,
    condition: String,
    uniform: bool,
    quad_exit: bool,
    before: Changes,
    written: BTreeMap<u32, u8>,
    then_arm: Option<(String, Changes)>,
}

#[derive(Default)]
struct Emitter {
    buffers: BTreeMap<String, Buffer>,
    atomic_buffers: BTreeSet<String>,
    stage: Stage,
    interface: Interface,
    samplers: BTreeMap<u32, bool>,
    threads: Option<[u32; 3]>,
    grid: u8,
    group: u8,
    local: u8,
    group_index: bool,
    constants: BTreeMap<u32, u32>,
    textures: BTreeMap<String, Texture>,
    temps: Vec<[Option<Lane>; 4]>,
    branches: Vec<Branch>,
    sampling_tail: bool,
    divergent_return: bool,
    guarded: Option<(Lane, Changes)>,
    loops: Vec<loops::Loop>,
    merges: u32,
    prologue: String,
    expression: String,
    body: String,
    dce: Option<dce::Dce>,
    pure: BTreeMap<ValueKey, (u32, Type)>,
    lookups: lookup::Lookups,
    integer_casts: HashMap<u32, IntegerCast>,
    uses_refined_ratio: bool,
    uses_msad: bool,
    movable_inputs: HashMap<u32, Vec<Lane>>,
    promote: BTreeMap<u32, usize>,
    tables: BTreeMap<u32, Table>,
    immediate: Vec<[u32; 4]>,
    indexed: HashMap<(char, u32, u32, Lane), Base>,
    loads: u32,
}

impl Emitter {
    fn refined_ratio(&self, args: &[Source]) -> Option<String> {
        let [x, d] = args else { return None };
        if x.abs || x.negate || d.abs || d.negate {
            return None;
        }
        // A loop-invariant vector divisor can share its reciprocal across iterations.
        // Arbitrary floats still need the runtime exponent checks.
        let vector = self.stage == Stage::Fragment
            && !self.loops.is_empty()
            && d.values().len() > 1
            && d.values().iter().all(Lane::uniform)
            && !x.values().iter().all(Lane::uniform);
        let cast = |lane| match lane {
            Lane::Value {
                base: Base::Result { id, .. },
                ..
            } => self.integer_casts.get(&id),
            _ => None,
        };
        let divisor = *d.values().first()?;
        // Integer casts bound every nonzero magnitude to [1, 2^32].
        let bounded = matches!(cast(divisor), Some(IntegerCast::UniformUint))
            && d.values().iter().all(|&v| v == divisor)
            && x.values().iter().all(|&v| cast(v).is_some());
        if !bounded && !vector {
            return None;
        }
        Some(format!(
            "refinedRatio<{bounded}>({}, {})",
            expression(x.values(), Float),
            expression(d.values(), Float)
        ))
    }

    // Keep multiword read-only records four-byte aligned, including odd strides.
    fn record_type(&self, key: &str, buf: Buffer) -> Option<String> {
        (self.stage == Stage::Compute && key.starts_with('t') && buf.stride > 4)
            .then(|| format!("array<uint, {}>", buf.stride / 4))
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
                let (prefix, size) = if op.reg_type == Reg::ImmConstBuffer {
                    ensure!(!self.immediate.is_empty(), "undeclared immediate buffer");
                    if let Imm32(i) = row {
                        return Ok(Lane::Literal(
                            self.immediate
                                .get(*i as usize)
                                .context("invalid immediate row")?[c as usize],
                        ));
                    }
                    ('i', self.immediate.len() as u32)
                } else if op.reg_type == Reg::IndexableTemp {
                    let table = self.tables.get(slot).context("undeclared table")?;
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
                    ('x', table.rows.len() as u32)
                } else {
                    (
                        'b',
                        *self.constants.get(slot).context("undeclared cbuffer")?,
                    )
                };
                match row {
                    Imm32(row) => {
                        ensure!(*row < size, "undeclared cbuffer row");
                        Base::Constant(*slot, *row)
                    }
                    Relative(address) | RelativePlusImm(_, address) => {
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
                        let offset = if let RelativePlusImm(n, _) = row {
                            *n
                        } else {
                            0
                        };
                        let lane = self.source(address, &[0])?.lanes[0];
                        let key = (prefix, *slot, offset, lane);
                        if let Some(&known) = self.indexed.get(&key) {
                            known
                        } else {
                            let base = Base::Named(self.loads, Symbol::BufferRow);
                            self.loads += 1;
                            let mut index = expression(&[lane], Uint);
                            if offset != 0 {
                                write!(index, " + {offset}u")?;
                            }
                            let vector = ty.vector(4);
                            self.line(format_args!("const {vector} {base} = {index} < {size}u ? {prefix}{slot}[{index}] : {vector}(0);"))?;
                            self.indexed.insert(key, base);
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
        let src = self.alu_source(op, lanes)?;
        if let Some(dce) = &mut self.dce {
            dce.keep(src.values());
        }
        Ok(src)
    }

    fn alu_source(&mut self, op: &Operand, lanes: &[u8]) -> Result<Source> {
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

    fn read(&mut self, op: &Operand, lanes: &[u8], ty: Type) -> Result<String> {
        self.source(op, lanes)?.render(ty)
    }

    fn write(&mut self, dst: &Operand, lanes: &[u8], values: &[Lane]) -> Result<()> {
        plain(dst)?;
        if dst.reg_type == Reg::IndexableTemp {
            // Only immutable entry values can initialize an unconditional lookup table.
            ensure!(
                self.branches.is_empty() && self.loops.is_empty(),
                "conditional table write"
            );
            let [Imm32(slot), Imm32(index)] = dst.indices.as_slice() else {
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
                    u32::from(c) < table.components && row[c as usize].replace(value).is_none(),
                    "invalid or repeated table write"
                );
            }
            return Ok(());
        }
        if dst.reg_type == Reg::Output || scalar_output(dst.reg_type).is_some() {
            if let Some(dce) = &mut self.dce {
                dce.keep(values);
            }
            let line = self.interface.write(self.stage, dst, lanes, values)?;
            return self.line(line);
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
            if let Some((_, pending)) = &mut self.guarded {
                pending.remove(&(slot, i));
            }
            if let Some(branch) = self.branches.last_mut() {
                branch.before.entry((slot, i)).or_insert(temp[i]);
            }
            temp[i] = value;
        }
        Ok(())
    }

    fn line(&mut self, text: impl std::fmt::Display) -> Result<()> {
        for _ in 0..=self.branches.len() + self.loops.len() {
            self.body.push_str("    ");
        }
        writeln!(self.body, "{text}")?;
        Ok(())
    }

    fn definition_line(&mut self, id: u32, line: std::fmt::Arguments<'_>) -> Result<()> {
        if let Some(&depth) = self.promote.get(&id) {
            writeln!(
                self.branches[depth].outer,
                "{:indent$}{line}",
                "",
                indent = 4 * (1 + depth + self.loops.len())
            )?;
            Ok(())
        } else {
            self.line(line)
        }
    }

    fn pure_line(&mut self, id: u32, line: std::fmt::Arguments<'_>) -> Result<()> {
        let start = self.body.len();
        self.definition_line(id, line)?;
        if let Some(dce) = &mut self.dce {
            dce.define(id, start..self.body.len());
        }
        Ok(())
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
        let mut cap = self.source(limit, lanes)?.values().to_vec();
        if !cap
            .iter()
            .all(|v| matches!(v, Lane::Literal(n) if *n <= 1 << 24))
        {
            return Ok(false);
        }
        let src = self.alu_source(src, lanes)?;
        if let Some(dce) = &mut self.dce {
            dce.operands(src.values().iter());
        }
        if self.stage == Stage::Compute {
            self.lookups.seed(id, &src, &cap, &self.pure);
        }
        for lane in &mut cap {
            if let Lane::Literal(n) = lane {
                *n = (*n as f32).to_bits();
            }
        }
        let uniform = src.values().iter().all(Lane::uniform);
        let ty = Uint.vector(lanes.len());
        let rhs = format!(
            "{ty}(fmin(fmax({}, {}(0.0f)), {}))",
            src.render(Float)?,
            Float.vector(lanes.len()),
            expression(&cap, Float)
        );
        if self.stage == Stage::Fragment && !self.derivatives_allowed() {
            self.movable_inputs.insert(id, src.values().to_vec());
        }
        self.pure_line(id, format_args!("const {ty} v{id} = {rhs};"))?;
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
                ) || crate::alu::derivative(opcode),
                "unsupported saturation modifier"
            );
        }
        // An early return can retire a derivative's neighbors. Direct stage
        // inputs are already defined before any lane leaves the fragment.
        let early_derivative = crate::alu::derivative(opcode)
            && self.stage == Stage::Fragment
            && self.divergent_return
            && self.branches.is_empty()
            && self.loops.is_empty()
            && matches!(ops, [_, input] if input.reg_type == Reg::Input);
        if crate::alu::derivative(opcode) {
            ensure!(
                self.derivatives_allowed() || early_derivative,
                "derivative outside uniform fragment flow"
            );
        }
        if let Some(target) = memory::atomic_target(opcode) {
            return self.atomic(id, opcode, target, ops);
        }
        match (opcode, ops) {
            (Sync, []) => {
                ensure!(
                    self.stage == Stage::Compute && self.uniform_flow(),
                    "barrier requires uniform compute flow"
                );
                // Only non-globally-coherent UAVs are accepted. Both UAV fence
                // scopes therefore order accesses within this threadgroup.
                let flags = match inst.sync_flags {
                    1 => "mem_flags::mem_none",
                    3 => "mem_flags::mem_threadgroup",
                    5 | 9 => "mem_flags::mem_device | mem_flags::mem_texture",
                    7 | 11 => {
                        "mem_flags::mem_device | mem_flags::mem_texture | mem_flags::mem_threadgroup"
                    }
                    _ => bail!("expected a threadgroup execution barrier"),
                };
                return self.line(format_args!("threadgroup_barrier({flags});"));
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
                let ty = Float.vector(lanes.len());
                let x = self.read(src, lanes, Float)?;
                self.line(format_args!("{ty} cos{id};"))?;
                self.line(format_args!("const {ty} sin{id} = sincos({x}, cos{id});"))?;
                self.result(sin, lanes, Base::Named(id, Symbol::Sin), Float)?;
                return self.result(cos, lanes, Base::Named(id, Symbol::Cos), Float);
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
                    let (ty, op, rhs) = match (opcode, &ops[2..]) {
                        (Swapc, [test, a, b]) => {
                            let (op, x, y) = [(Symbol::Left, a, b), (Symbol::Right, b, a)][which];
                            (
                                Uint,
                                op,
                                format!(
                                    "select({}, {}, {} != 0u)",
                                    self.read(x, lanes, Uint)?,
                                    self.read(y, lanes, Uint)?,
                                    self.read(test, lanes, Uint)?
                                ),
                            )
                        }
                        (Sincos, [input]) => {
                            let op = [Symbol::Sin, Symbol::Cos][which];
                            (
                                Float,
                                op,
                                format!("{op}({})", self.read(input, lanes, Float)?),
                            )
                        }
                        (UDiv, [left, right]) => {
                            let a = self.read(left, lanes, Uint)?;
                            let b = self.read(right, lanes, Uint)?;
                            let (op, symbol) =
                                [(Symbol::Quotient, "/"), (Symbol::Remainder, "%")][which];
                            let ty = Uint.vector(lanes.len());
                            // SM5 returns all bits set in both outputs when the divisor is zero.
                            (
                                Uint,
                                op,
                                format!(
                                    "select({a} {symbol} max({b}, {ty}(1u)), {ty}(0xffffffffu), {b} == 0u)"
                                ),
                            )
                        }
                        _ => bail!("invalid operands"),
                    };
                    let base = Base::Named(id, op);
                    self.line(format_args!(
                        "const {} {base} = {rhs};",
                        ty.vector(lanes.len())
                    ))?;
                    let values = (0..lanes.len())
                        .map(|i| Lane::Value {
                            base,
                            ty,
                            component: (lanes.len() > 1).then_some(i as u8),
                        })
                        .collect::<Vec<_>>();
                    results.push((dst, lanes, values));
                }
                ensure!(!results.is_empty(), "missing destination");
                for (dst, lanes, values) in results {
                    self.write(dst, lanes, &values)?;
                }
                return Ok(());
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
        let mut mask = match dst.components {
            Select::OneComponent if scalar_output(dst.reg_type).is_some() => 1,
            Select::Mask(mask @ 1..=15) => mask,
            _ => bail!("invalid write mask"),
        };
        if matches!(opcode, Mov | Movc) && !inst.saturate && dst.reg_type == Reg::Temp {
            mask = self.conditional_move(dst, mask, src, opcode)?;
            if mask == 0 {
                return Ok(());
            }
        }
        let lanes = channels(mask);
        let width = lanes.len();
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
            let call = match (opcode, tail) {
                (Eval_sampleIndex, [sample]) => {
                    format!("interpolate_at_sample({})", self.read(sample, &[0], Uint)?)
                }
                (Eval_centroid, []) => "interpolate_at_centroid()".into(),
                _ => bail!("invalid interpolation operands"),
            };
            self.line(format_args!("const float4 v{id} = in.v{slot}.{call};"))?;
            return self.write(dst, lanes, &values);
        }
        if let (Mov, [s]) = (opcode, src)
            && !inst.saturate
            && !s.abs
            && !s.negate
        {
            if dst.reg_type == Reg::Temp && s.reg_type == Reg::Temp {
                plain(dst)?;
                // Preserve undefined padding through copies. Only a use of the lane
                // needs a value, and aliased writes read from the same snapshot.
                let src = *self
                    .temps
                    .get(index(s, Reg::Temp)? as usize)
                    .context("undeclared temporary")?;
                let mut values = [None; 4];
                for (i, &c) in lanes.iter().enumerate() {
                    values[i] = src[component(s, c)? as usize];
                }
                return self.write_temp(dst, lanes, values);
            }
            let source = self.source(s, lanes)?;
            return self.write(dst, lanes, source.values());
        }
        if let (crate::CHECK_MAPPED, [status]) = (opcode, src) {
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
        ) || crate::feedback_op(opcode).is_some()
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
            args.push(self.alu_source(op, read_lanes)?);
        }
        let key = ValueKey {
            opcode: opcode.to_u32(),
            saturate: inst.saturate,
            width: width as u8,
            args: args.into_boxed_slice(),
        };
        let uniform = key
            .args
            .iter()
            .all(|s| s.values().iter().all(Lane::uniform));
        let ratio = if opcode == Div {
            self.refined_ratio(&key.args)
        } else {
            None
        };
        let (id, ty) = match self.pure.entry(key) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let args = &entry.key().args;
                self.uses_msad |= opcode == Msad;
                let mut rhs = std::mem::take(&mut self.expression);
                rhs.clear();
                let mut ty = if let Some(refined) = ratio {
                    self.uses_refined_ratio = true;
                    rhs = refined;
                    Float
                } else {
                    arithmetic(opcode, args, width, &mut rhs)?
                };
                if self.stage == Stage::Compute && matches!(opcode, Itof | Utof) {
                    let cast = if opcode == Utof && args[0].values().iter().all(Lane::uniform) {
                        IntegerCast::UniformUint
                    } else {
                        IntegerCast::Other
                    };
                    self.integer_casts.insert(id, cast);
                }
                let mut folded = None;
                if inst.saturate {
                    let t = Float.vector(width);
                    if ty == Uint && opcode == Movc {
                        rhs = format!("as_type<{t}>({rhs})");
                        ty = Float;
                    }
                    rhs = format!("fmin({t}(1.0f), fmax({t}(0.0f), {rhs}))");
                } else if ty == Uint {
                    folded = self.lookups.fold(id, opcode, args, &mut rhs);
                }
                if let Some(dce) = &mut self.dce {
                    if let Some(inputs) = folded {
                        dce.operands(inputs.iter());
                    } else {
                        dce.operands(args.iter().flat_map(Source::values));
                    }
                }
                entry.insert((id, ty));
                let line = format_args!("const {} v{id} = {rhs};", ty.vector(width));
                if early_derivative {
                    writeln!(self.prologue, "    {line}")?;
                } else {
                    self.pure_line(id, line)?;
                }
                self.expression = rhs;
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

    fn result(&mut self, dst: &Operand, lanes: &[u8], base: Base, ty: Type) -> Result<()> {
        let width = lanes.len();
        let values = (0..width).map(|i| Lane::Value {
            base,
            ty,
            component: (width > 1).then_some(i as u8),
        });
        if dst.reg_type == Reg::Temp {
            plain(dst)?;
            return self.write_temp(dst, lanes, values.map(Some));
        }
        self.write(dst, lanes, &values.collect::<Vec<_>>())
    }
}

pub fn emit(stage: Stage, mut p: Program, interface: Interface) -> Result<Shader> {
    control::lower_switches(&mut p.instructions)?;
    if stage == Stage::Fragment {
        control::fold_early_return(&mut p.instructions);
    }
    let (ret, body) = p.instructions.split_last().context("missing return")?;
    ensure!(
        ret.opcode == Op::Ret
            && matches!(&ret.kind, Kind::Generic { operands } if operands.is_empty())
            && !ret.saturate
            && ret.precise_mask == 0,
        "expected final ret"
    );
    let joins = crate::liveness::joins(body)?;
    let mut emitter = Emitter {
        stage,
        dce: dce::Dce::new(body),
        interface: interface.clone(),
        ..Default::default()
    };
    lower(&mut emitter, body, &joins)?;
    // Only re-emit if a divergent sample required moving earlier pure operations.
    if !emitter.promote.is_empty() {
        emitter = Emitter {
            stage,
            interface,
            promote: emitter.promote,
            ..Default::default()
        };
        lower(&mut emitter, body, &joins)?;
    }
    if let Some(dce) = emitter.dce.take() {
        dce.eliminate(&mut emitter.body);
    }
    emitter.finish()
}

fn lower(
    emitter: &mut Emitter,
    body: &[Instruction],
    joins: &BTreeMap<usize, crate::liveness::Join>,
) -> Result<()> {
    let mut started = false;
    emitter.body.reserve(body.len() * 48);
    let tail = if emitter.stage == Stage::Fragment {
        control::sampling_tail(body)
    } else {
        None
    };
    for inst in body {
        if let Some(target) = memory::atomic_target(inst.opcode) {
            let dst = inst
                .operands()
                .get(target)
                .context("missing atomic destination")?;
            emitter.atomic_buffers.insert(memory::writable(dst)?);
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
                emitter.merge(&joins[&i])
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
        if inst.opcode == Op::If && emitter.sampling_tail && !emitter.loops.is_empty() {
            emitter.mark_quad_exit(&body[i + 1..])?;
        }
        if tail == Some(i)
            && let [outer] = emitter.branches.as_mut_slice()
            && !outer.uniform
            && emitter.loops.is_empty()
            && !emitter.divergent_return
        {
            outer.uniform = true;
            emitter.sampling_tail = true;
        }
    }
    Ok(())
}
