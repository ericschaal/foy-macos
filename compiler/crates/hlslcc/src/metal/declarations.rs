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
        let key = format!("g{n}");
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
        let atomic = self.atomic_buffers.contains(&key);
        let buf = Buffer {
            storage: Storage::Threadgroup(bytes),
            stride,
            atomic,
        };
        ensure!(
            self.buffers.insert(key, buf).is_none(),
            "repeated threadgroup register"
        );
        let ty = if atomic { "atomic_uint" } else { "uint" };
        self.line(format_args!("threadgroup {ty} g{n}[{}];", bytes / 4))
    }

    pub(super) fn declare(&mut self, inst: &Instruction) -> Result<()> {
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
                let allocated: usize = self.tables.values().map(|t| t.rows.len()).sum();
                ensure!(
                    *reg < 4096
                        && *size > 0
                        && allocated + *size as usize <= 4096
                        && (1..=4).contains(components),
                    "invalid indexable temporary"
                );
                let table = Table {
                    components: *components,
                    rows: vec![[None; 4]; *size as usize],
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
                operands, flags: 0, ..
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
                let (reg, prefix, limit) =
                    if matches!(inst.opcode, Op::DclResourceStructured | Op::DclResourceRaw) {
                        (Reg::Resource, 't', 128)
                    } else {
                        ensure!(self.stage != Stage::Vertex, "vertex UAV unsupported");
                        (Reg::Uav, 'u', 8)
                    };
                let n = index(single(operands, reg)?, reg)?;
                let key = format!("{prefix}{n}");
                let slot = 14
                    + self
                        .buffers
                        .values()
                        .filter(|b| matches!(b.storage, Storage::Device(_)))
                        .count() as u32;
                let atomic = self.atomic_buffers.contains(&key);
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
                let (reg, prefix, limit) = if inst.opcode == Op::DclResource {
                    (Reg::Resource, 't', 128)
                } else {
                    ensure!(self.stage != Stage::Vertex, "vertex UAV unsupported");
                    (Reg::Uav, 'u', 8)
                };
                let slot = index(single(operands, reg)?, reg)?;
                let key = format!("{prefix}{slot}");
                let texture = Texture::new(dimension, return_type)?;
                if let Kind::DclResource { sample_count, .. } = &inst.kind {
                    ensure!(
                        *sample_count == 0
                            || (texture.multisampled() && matches!(sample_count, 1 | 2 | 4 | 8)),
                        "invalid sample count"
                    );
                }
                ensure!(
                    reg == Reg::Resource
                        || (!texture.kind.starts_with("texturecube") && !texture.multisampled()),
                    "invalid UAV texture"
                );
                ensure!(
                    slot < limit
                        && !self.buffers.contains_key(&key)
                        && self.textures.insert(key, texture).is_none(),
                    "invalid texture {prefix}{slot}"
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

    // Swapping dispatch IDs across groups requires independent threads.
    fn can_tile_volume(&self) -> bool {
        self.threads == Some([4; 3])
            && self.grid == 7
            && self.group == 0
            && self.local == 0
            && !self.group_index
            && self.buffers.is_empty()
            && self
                .textures
                .values()
                .any(|t| t.access == Some(Access::Read))
            && self
                .textures
                .values()
                .all(|t| t.kind == "texture3d" && matches!(t.access, None | Some(Access::Read)))
    }

    pub(super) fn finish(mut self) -> Result<Shader> {
        ensure!(
            self.stage != Stage::Compute || self.threads.is_some(),
            "missing thread group"
        );
        ensure!(self.branches.is_empty(), "unclosed conditional");
        ensure!(self.loops.is_empty(), "unclosed loop");
        let mut bindings = BTreeMap::new();
        let mut params = Vec::new();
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
        for (key, buf) in &self.buffers {
            let Storage::Device(slot) = buf.storage else {
                continue;
            };
            let ty = if let Some(ty) = self.record_type(key, *buf) {
                format!("const {ty}")
            } else if key.starts_with('t') {
                "const uint".into()
            } else if buf.atomic {
                "atomic_uint".into()
            } else {
                "uint".into()
            };
            params.push(format!("device {ty}* {key} [[buffer({slot})]]"));
            bindings.insert(key.clone(), slot);
            strides.insert(key.clone(), buf.stride);
        }
        for s in self.samplers.keys() {
            bindings.insert(format!("s{s}"), *s);
            params.push(format!("sampler s{s} [[sampler({s})]]"));
        }
        let mut slot = 0;
        for prefix in ['u', 't'] {
            for (name, tex) in self.textures.iter().filter(|(k, _)| k.starts_with(prefix)) {
                let (kind, access) = match tex.access {
                    Some(Access::Compare) => {
                        let depth = match tex.kind {
                            "texture2d" => "depth2d",
                            "texture2d_array" => "depth2d_array",
                            "texturecube" => "depthcube",
                            "texturecube_array" => "depthcube_array",
                            _ => bail!("invalid comparison texture"),
                        };
                        (depth, "sample")
                    }
                    Some(Access::ReadWrite) => (tex.kind, "read_write"),
                    Some(Access::Sample) => (tex.kind, "sample"),
                    None if prefix == 'u' => (tex.kind, "write"),
                    None if tex.kind.starts_with("texturecube") => (tex.kind, "sample"),
                    _ => (tex.kind, "read"),
                };
                ensure!(slot < 128, "texture limit exceeded");
                bindings.insert(name.clone(), slot);
                params.push(format!(
                    "{kind}<{}, access::{access}> {name} [[texture({slot})]]",
                    tex.ty.vector(1)
                ));
                slot += 1;
            }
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
        for (reg, table) in std::mem::take(&mut self.tables) {
            let local = table
                .rows
                .iter()
                .flatten()
                .any(|v| matches!(v, Some(Lane::Value { .. })));
            let (dst, indent, qualifier) = if local {
                (&mut self.prologue, "    ", "const")
            } else {
                (&mut msl, "", "constant")
            };
            writeln!(
                dst,
                "{indent}{qualifier} uint4 x{reg}[{}] = {{",
                table.rows.len()
            )?;
            for row in table.rows {
                let [x, y, z, w] = row.map(|v| expression(&[v.unwrap_or(Lane::Literal(0))], Uint));
                writeln!(dst, "{indent}    uint4({x}, {y}, {z}, {w}),")?;
            }
            writeln!(dst, "{indent}}};")?;
        }
        let mut body = std::mem::take(&mut self.prologue);
        std::mem::take(&mut self.body).render(&mut body)?;
        if self.stage == Stage::Compute {
            let tile = if self.can_tile_volume() {
                // This permutation is its own inverse. Only X and Z can leave the grid.
                params.push("uint3 grid [[threads_per_grid]]".into());
                concat!(
                    "    const uint swapBits = ((tid.x >> 2u) ^ tid.z) & 3u;\n",
                    "    const uint3 tiled = tid ^ uint3(swapBits << 2u, 0u, swapBits);\n",
                    "    if (all(tiled.xz < grid.xz)) tid = tiled;\n",
                )
            } else {
                ""
            };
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
            constants: self
                .constants
                .into_iter()
                .map(|(slot, rows)| (slot, rows * 16))
                .collect(),
            attributes,
            targets,
            comparison_samplers: self
                .samplers
                .into_iter()
                .filter_map(|(slot, compare)| compare.then_some(slot))
                .collect(),
            strides,
            threads: self.threads,
            bindings,
            msl,
        })
    }
}
