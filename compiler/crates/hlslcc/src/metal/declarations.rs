//! Validate stage declarations and assign Metal argument slots.
use super::*;

fn single(args: &[Operand], reg: Reg) -> Result<&Operand> {
    let [arg] = args else {
        bail!("expected one {reg:?} operand")
    };
    plain(arg)?;
    ensure!(arg.reg_type == reg, "expected {reg:?}");
    Ok(arg)
}

impl Emitter {
    pub(super) fn shared(&mut self, ops: &[Operand]) -> Result<()> {
        let [reg, sizes @ ..] = ops else {
            bail!("missing threadgroup register")
        };
        let value = |op: &Operand| -> Result<u32> {
            let [n] = op.immediate_values.as_slice() else {
                bail!("missing threadgroup size")
            };
            Ok(*n)
        };
        let (stride, bytes) = match sizes {
            [size] => (0, value(size)?),
            [width, count] => {
                let stride = value(width)?;
                ensure!(
                    (4..=2048).contains(&stride) && stride.is_multiple_of(4),
                    "invalid threadgroup stride"
                );
                (
                    stride,
                    stride
                        .checked_mul(value(count)?)
                        .context("oversized threadgroup array")?,
                )
            }
            _ => bail!("invalid threadgroup declaration"),
        };
        let n = index(reg, Reg::ThreadGroupSharedMemory)?;
        let key = View::Shared(n);
        let allocated: u32 = self
            .buffers
            .values()
            .map(|b| match b.storage {
                Storage::Threadgroup(size) => size,
                Storage::Device(_) => 0,
            })
            .sum();
        ensure!(
            n < 8192 && bytes.is_multiple_of(4) && (4..=32768 - allocated).contains(&bytes),
            "invalid threadgroup allocation"
        );
        let atomic = self.atomic_views.contains(&key);
        let buf = Buffer {
            storage: Storage::Threadgroup(bytes),
            stride,
            atomic,
        };
        ensure!(
            self.buffers.insert(key, buf).is_none(),
            "repeated threadgroup register"
        );
        self.body.buffer(BufferOp::Shared {
            slot: n,
            words: bytes / 4,
            atomic,
        });
        Ok(())
    }

    pub(super) fn declare(
        &mut self,
        inst: &Instruction,
        mutable_tables: &BTreeSet<u32>,
    ) -> Result<()> {
        match &inst.kind {
            Kind::CustomData { values, .. } => {
                ensure!(
                    self.immediate.is_empty() && !values.is_empty(),
                    "invalid immediate buffer"
                );
                self.immediate = values.iter().map(|v| v.map(f32::to_bits)).collect();
            }
            Kind::DclThreadGroup { x, y, z } if self.stage == Stage::Compute => {
                ensure!(
                    (1..=1024).contains(x)
                        && (1..=1024).contains(y)
                        && (1..=64).contains(z)
                        && x * y * z <= 1024,
                    "invalid thread group"
                );
                ensure!(
                    self.threads.replace([*x, *y, *z]).is_none(),
                    "duplicate thread group"
                );
            }
            Kind::DclTemps { count } => {
                ensure!(
                    (1..=4096).contains(count) && self.temps.is_empty(),
                    "invalid temporary count"
                );
                self.temps.resize_with(*count as usize, Default::default);
            }
            Kind::DclIndexableTemp {
                reg,
                size,
                components,
            } => {
                let allocated: u32 = self.tables.values().map(Table::size).sum();
                ensure!(
                    *reg < 4096
                        && *size > 0
                        && *size <= 4096 - allocated
                        && (1..=4).contains(components),
                    "invalid indexable temporary"
                );
                let table = Table {
                    components: *components,
                    rows: if mutable_tables.contains(reg) {
                        TableRows::Mutable {
                            size: *size,
                            version: 0,
                        }
                    } else {
                        TableRows::Fixed(vec![[None; 4]; *size as usize])
                    },
                };
                ensure!(self.tables.insert(*reg, table).is_none(), "duplicate table");
            }
            Kind::DclInput {
                operands,
                interpolation,
                system_value,
            } if self.stage != Stage::Compute => {
                let [op] = operands.as_slice() else {
                    bail!("invalid input declaration")
                };
                self.interface
                    .input(self.stage, op, *interpolation, *system_value)?;
            }
            Kind::DclOutput {
                operands,
                system_value,
            } if self.stage != Stage::Compute => {
                self.interface.output(
                    self.stage,
                    match operands.as_slice() {
                        [op] => op,
                        _ => bail!("invalid output declaration"),
                    },
                    *system_value,
                )?;
            }
            Kind::DclSampler {
                mode: mode @ ("default" | "comparison"),
                operands,
            } => {
                let slot = index(single(operands, Reg::Sampler)?, Reg::Sampler)?;
                ensure!(
                    slot < 16 && self.samplers.insert(slot, *mode == "comparison").is_none(),
                    "invalid sampler s{slot}"
                );
            }
            Kind::DclInput { operands, .. } if inst.opcode == Op::DclInput => {
                let [op] = operands.as_slice() else {
                    bail!("invalid input")
                };
                plain(op)?;
                ensure!(op.indices.is_empty(), "indexed system input");
                match (op.reg_type, &op.components) {
                    (Reg::ThreadID, Select::Mask(mask @ 1..=7)) if self.grid == 0 => {
                        self.grid = *mask
                    }
                    (Reg::ThreadGroupID, Select::Mask(mask @ 1..=7)) if self.group == 0 => {
                        self.group = *mask
                    }
                    (Reg::ThreadIDInGroup, Select::Mask(mask @ 1..=7)) if self.local == 0 => {
                        self.local = *mask
                    }
                    (Reg::ThreadIDInGroupFlattened, Select::Mask(1) | Select::ZeroComponent)
                        if !self.group_index =>
                    {
                        self.group_index = true
                    }
                    _ => bail!("unsupported or repeated input {:?}", op.reg_type),
                }
            }
            Kind::DclConstantBuffer {
                access: "immediateIndexed" | "dynamicIndexed",
                operands,
            } => {
                let op = single(operands, Reg::ConstantBuffer)?;
                let [Imm32(slot), Imm32(size)] = op.indices.as_slice() else {
                    bail!("invalid cbuffer")
                };
                ensure!(
                    *slot < 14
                        && (1..=4096).contains(size)
                        && self.constants.insert(*slot, *size).is_none(),
                    "invalid cbuffer b{slot}"
                );
            }
            Kind::DclResourceRaw { operands }
            | Kind::DclUavRaw { operands, flags: 0 }
            | Kind::DclResourceStructured { operands, .. }
            | Kind::DclUavStructured {
                // dxbc decodes the order-preserving counter bit (23) at bit 7.
                operands,
                flags: 0 | 0x80,
                ..
            } => {
                let stride = match &inst.kind {
                    Kind::DclResourceStructured { stride, .. }
                    | Kind::DclUavStructured { stride, .. } => {
                        ensure!(
                            stride.is_multiple_of(4) && (4..=2048).contains(stride),
                            "invalid structured stride"
                        );
                        *stride
                    }
                    _ => 0,
                };
                let (reg, limit) =
                    if matches!(inst.opcode, Op::DclResourceStructured | Op::DclResourceRaw) {
                        (Reg::Resource, 128)
                    } else {
                        ensure!(self.stage != Stage::Vertex, "vertex UAV unsupported");
                        (Reg::Uav, 8)
                    };
                let n = index(single(operands, reg)?, reg)?;
                let key = if reg == Reg::Resource {
                    View::Resource(n)
                } else {
                    View::Uav(n)
                };
                let slot = 14
                    + self
                        .buffers
                        .values()
                        .filter(|b| matches!(b.storage, Storage::Device(_)))
                        .count() as u32;
                let atomic = self.atomic_views.contains(&key);
                ensure!(n < limit && slot < 29, "invalid buffer declaration");
                ensure!(
                    !self.textures.contains_key(&key)
                        && self
                            .buffers
                            .insert(
                                key,
                                Buffer {
                                    storage: Storage::Device(slot),
                                    stride,
                                    atomic,
                                }
                            )
                            .is_none(),
                    "overlapping resource"
                );
            }
            Kind::DclResource {
                dimension,
                return_type,
                operands,
                ..
            }
            | Kind::DclUavTyped {
                dimension,
                return_type,
                operands,
                flags: 0,
            } => {
                let (reg, limit) = if inst.opcode == Op::DclResource {
                    (Reg::Resource, 128)
                } else {
                    ensure!(self.stage != Stage::Vertex, "vertex UAV unsupported");
                    (Reg::Uav, 8)
                };
                let slot = index(single(operands, reg)?, reg)?;
                let key = if reg == Reg::Resource {
                    View::Resource(slot)
                } else {
                    View::Uav(slot)
                };
                let texture = Texture::new(dimension, return_type)?;
                if let Kind::DclResource { sample_count, .. } = &inst.kind {
                    ensure!(
                        *sample_count == 0
                            || (texture.kind.multisampled()
                                && matches!(sample_count, 1 | 2 | 4 | 8)),
                        "invalid sample count"
                    );
                }
                ensure!(
                    reg == Reg::Resource || (!texture.kind.cube() && !texture.kind.multisampled()),
                    "invalid UAV texture"
                );
                ensure!(
                    slot < limit
                        && !self.buffers.contains_key(&key)
                        && self.textures.insert(key, texture).is_none(),
                    "invalid texture {key}"
                );
            }
            Kind::DclGlobalFlags { flags }
                if flags.iter().all(|&s| {
                    matches!(
                        s,
                        "refactoringAllowed"
                            | "enableMinPrecision"
                            | "enableRawAndStructuredBuffers"
                            | "enable11_1ShaderExtensions"
                    )
                }) => {}
            _ => bail!("unsupported declaration {:?}", inst.opcode),
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Shader> {
        ensure!(
            self.stage != Stage::Compute || self.threads.is_some(),
            "missing thread group"
        );
        ensure!(self.branches.is_empty(), "unclosed conditional");
        ensure!(self.loops.is_empty(), "unclosed loop");
        let layout = self.schedule_dispatch();
        #[cfg(test)]
        self.body.check_final_liveness(&self.definitions)?;
        let mut bindings = BTreeMap::new();
        let mut params = Vec::new();
        let unity = self.interface.unity.as_ref();
        let point_size = self.interface.point_size(self.stage);
        if let Some(u) = unity {
            for (&slot, &(draw, stride)) in &u.layout.instances {
                // FXC can drop trailing unused rows of the second record.
                ensure!(
                    draw != slot
                        && self.constants.contains_key(&draw)
                        && (1..=2048).contains(&stride)
                        && self
                            .constants
                            .get(&slot)
                            .is_some_and(|&n| n > stride && n <= stride * 2)
                        && !u
                            .layout
                            .moves
                            .keys()
                            .any(|&(s, _, _)| s == slot || s == draw),
                    "invalid Unity instance layout b{slot}"
                );
            }
            for (&(slot, row, lane), &target) in &u.layout.moves {
                let size = self
                    .constants
                    .get_mut(&slot)
                    .context("undeclared relocated buffer")?;
                ensure!(
                    row < 4096 && lane < 4 && target < 4096 && target != row,
                    "invalid constant relocation"
                );
                *size = (*size).max(target + 1);
            }
        }
        for slot in self.constants.keys() {
            bindings.insert(format!("b{slot}"), *slot);
            params.push(format!(
                "constant {}* b{slot} [[buffer({slot})]]",
                self.constant_type().vector(4)
            ));
        }
        let mut strides = BTreeMap::new();
        if self
            .buffers
            .values()
            .any(|b| matches!(b.storage, Storage::Device(_)))
        {
            params.push("constant uint* sizes [[buffer(29)]]".into());
            bindings.insert("sizes".into(), 29);
        }
        // Preserve the published lexical slot order (t10 before t2).
        let mut buffers: Vec<_> = self.buffers.iter().collect();
        buffers.sort_by_cached_key(|(key, _)| key.to_string());
        for (&key, buf) in buffers {
            let Storage::Device(slot) = buf.storage else {
                continue;
            };
            let ty = if self.reads_records(key, *buf) {
                format!("const {}", buf.record_type())
            } else if key.read_only() {
                "const uint".into()
            } else if buf.atomic {
                "atomic_uint".into()
            } else {
                "uint".into()
            };
            params.push(format!("device {ty}* {key} [[buffer({slot})]]"));
            bindings.insert(key.to_string(), slot);
            strides.insert(key.to_string(), buf.stride);
        }
        for (i, view) in self.counters.iter().enumerate() {
            let slot = 14 + (strides.len() + i) as u32;
            ensure!(slot < 29, "no Metal buffer slot for {view} counter");
            let name = format!("{view}_counter");
            params.push(format!("device atomic_uint* {name} [[buffer({slot})]]"));
            bindings.insert(name, slot);
        }
        let mut sampler_slot = 0;
        let mut comparison_samplers = Vec::new();
        for (&s, &compare) in &self.samplers {
            if unity.is_some_and(|u| u.layout.samplers.contains_key(&s)) {
                continue;
            }
            let slot = if unity.is_some() { sampler_slot } else { s };
            sampler_slot += 1;
            if compare {
                comparison_samplers.push(slot);
            }
            bindings.insert(format!("s{s}"), slot);
            params.push(format!("sampler s{s} [[sampler({slot})]]"));
        }
        let mut atomic_textures = BTreeMap::new();
        let mut textures: Vec<_> = self.textures.iter().collect();
        if unity.is_none() {
            textures.sort_by_cached_key(|(key, _)| (key.read_only(), key.to_string()));
        } else if self.stage == Stage::Compute {
            // Unity's native compute adapter assigns writable textures first.
            textures.sort_by_key(|(key, _)| key.read_only());
        }
        for (slot, (name, tex)) in textures.into_iter().enumerate() {
            let (kind, access) = tex.declaration(!name.read_only())?;
            ensure!(slot < 128, "texture limit exceeded");
            if self.atomic_views.contains(name) {
                let format = match tex.ty {
                    Uint => "r32Uint",
                    Type::Int => "r32Sint",
                    Float => bail!("floating-point texture atomic"),
                };
                atomic_textures.insert(slot as u32, format);
            }
            bindings.insert(name.to_string(), slot as u32);
            params.push(format!(
                "{kind}<{}, access::{access}> {name} [[texture({slot})]]",
                tex.ty.vector(1)
            ));
        }
        if self.grid != 0 {
            params.push("uint3 tid [[thread_position_in_grid]]".into());
        }
        if self.group != 0 {
            params.push("uint3 group_id [[threadgroup_position_in_grid]]".into());
        }
        if self.local != 0 {
            params.push("uint3 local_id [[thread_position_in_threadgroup]]".into());
        }
        if self.group_index {
            params.push("uint gi [[thread_index_in_threadgroup]]".into());
        }
        let (attributes, targets) = self.interface.slots(self.stage);
        let mut msl = String::with_capacity(self.body.len() * 48 + 512);
        msl.push_str("#include <metal_stdlib>\nusing namespace metal;\n\n");
        if let Some(u) = unity {
            u.inline_samplers(&self.samplers, &mut msl)?;
        }
        if self.body.uses(Op::Msad) {
            msl.push_str(
                "template<typename T>
inline T maskedSad(T ref, T src, T acc) {
    for (uint i = 0; i < 4; ++i) {
        const T b = ref & 255u;
        acc += select(T(0u), absdiff(b, src & 255u), b != 0u);
        ref >>= 8u;
        src >>= 8u;
    }
    return acc;
}

",
            );
        }
        if self.body.uses_ratio() {
            // One FMA correction with a correctly rounded reciprocal. See the
            // binary32 rounding bound in shaders/RESULTS.md.
            msl.push_str(
                "template<bool bounded, typename T>
inline T refinedRatio(T x, T d) {
    #pragma METAL fp math_mode(safe)
    const T r = T(1.0f) / d;
    const T q = x * r;
    if (bounded && all(d == T(0.0f))) return q;
    const T y = fma(fma(-q, d, x), r, q);
    if (bounded) return y;
    // Keep the quotient and nonzero residuals normal. Preserve signed zero.
    return all((abs(d) >= T(0x1p-60f)) & (abs(d) < T(0x1p61f))) &&
           all(((abs(x) >= T(0x1p-60f)) | (x == T(0.0f))) & (abs(x) < T(0x1p61f)))
        ? select(y, q, x == T(0.0f)) : x / d;
}

",
            );
        }
        if !self.immediate.is_empty() {
            writeln!(msl, "constant uint4 i0[{}] = {{", self.immediate.len())?;
            for [x, y, z, w] in &self.immediate {
                writeln!(msl, "    uint4({x}u, {y}u, {z}u, {w}u),")?;
            }
            msl.push_str("};\n");
        }
        let mut body = String::new();
        let tables = std::mem::take(&mut self.tables);
        for (&reg, table) in &tables {
            if let TableRows::Mutable { size, .. } = table.rows {
                writeln!(body, "    uint4 x{reg}[{size}] = {{}};")?;
            }
        }
        self.prologue.render(&mut body)?;
        for (reg, table) in tables {
            let TableRows::Fixed(rows) = table.rows else {
                continue;
            };
            let local = rows
                .iter()
                .flatten()
                .any(|v| matches!(v, Some(Lane::Value { .. })));
            let (dst, indent, qualifier) = if local {
                (&mut body, "    ", "const")
            } else {
                (&mut msl, "", "constant")
            };
            writeln!(dst, "{indent}{qualifier} uint4 x{reg}[{}] = {{", rows.len())?;
            for row in rows {
                let lanes = row.map(|v| v.unwrap_or(Lane::Literal(0)));
                writeln!(
                    dst,
                    "{indent}    uint4({}, {}, {}, {}),",
                    crate::values::operand(&lanes[0..1], Uint),
                    crate::values::operand(&lanes[1..2], Uint),
                    crate::values::operand(&lanes[2..3], Uint),
                    crate::values::operand(&lanes[3..4], Uint)
                )?;
            }
            writeln!(dst, "{indent}}};")?;
        }
        self.body.render(&mut body)?;
        msl.reserve(body.len() + 512);
        if self.stage == Stage::Compute {
            let tile = layout.render(&mut params);
            let args = params.join(",\n    ");
            write!(
                msl,
                "kernel void computeMain(\n    {args}) {{\n{tile}{}}}\n",
                body
            )?;
        } else {
            self.interface.finish(self.stage, params, &body, &mut msl)?;
        }
        Ok(Shader {
            stage: self.stage,
            point_size,
            constants: self
                .constants
                .into_iter()
                .map(|(slot, rows)| (slot, rows * 16))
                .collect(),
            attributes,
            targets,
            comparison_samplers,
            atomic_textures,
            strides,
            threads: self.threads,
            metal_threads: layout.metal_threads(),
            bindings,
            msl,
        })
    }
}
