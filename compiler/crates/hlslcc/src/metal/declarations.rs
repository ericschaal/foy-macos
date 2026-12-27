//! Validate stage declarations and assign Metal argument slots.
use super::*;
use ir::BinaryFn;

// Keep the quotient and nonzero residuals normal. Preserve signed zero.
const CHECKED_QUOTIENT: &str = "all((abs(d) >= T(0x1p-60f)) & (abs(d) < T(0x1p61f))) &&
           all(((abs(x) >= T(0x1p-60f)) | (x == T(0.0f))) & (abs(x) < T(0x1p61f)))
        ? select(y, q, x == T(0.0f)) : x / d;
";

fn single(args: &[Operand], reg: Reg) -> Result<&Operand> {
    let [arg] = args else {
        bail!("expected one {reg:?} operand")
    };
    plain(arg)?;
    ensure!(arg.reg_type == reg, "expected {reg:?}");
    Ok(arg)
}

// Decode the UAV memory contract before planning loops or allocating arguments.
pub(super) fn ordered_views(stage: Stage, code: &[Instruction]) -> Result<BTreeSet<View>> {
    let mut ordered = BTreeSet::new();
    for inst in code {
        let flags = match inst.kind {
            Kind::DclUavStructured { flags: 0x80, .. } => continue,
            Kind::DclUavTyped { flags, .. }
            | Kind::DclUavRaw { flags, .. }
            | Kind::DclUavStructured { flags, .. } => flags,
            _ => continue,
        };
        // dxbc decodes declaration bits 16..23 as the low byte.
        match flags {
            0 => (),
            2 if stage == Stage::Fragment => {
                let slot = index(single(inst.operands(), Reg::Uav)?, Reg::Uav)?;
                ordered.insert(View::Uav(slot));
            }
            _ => bail!("unsupported UAV flags {flags:#x} for {stage:?}"),
        }
    }
    Ok(ordered)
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
                Storage::Device(_) | Storage::External { .. } => 0,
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

    fn declared_view(&self, inst: &Instruction) -> Result<View> {
        if matches!(
            inst.opcode,
            Op::DclResource | Op::DclResourceRaw | Op::DclResourceStructured
        ) {
            let slot = index(single(inst.operands(), Reg::Resource)?, Reg::Resource)?;
            ensure!(slot < 128, "invalid resource t{slot}");
            return Ok(View::Resource(slot));
        }
        ensure!(
            self.stage != Stage::Vertex
                || (matches!(self.interface.layout.stage, StageLayout::Standalone)
                    && inst.opcode != Op::DclUnorderedAccessViewTyped),
            "vertex UAV requires a standalone buffer binding"
        );
        let slot = index(single(inst.operands(), Reg::Uav)?, Reg::Uav)?;
        ensure!(slot < 64, "invalid UAV u{slot}");
        Ok(View::Uav(slot))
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
                    *slot < arguments::CONSTANT_SLOTS
                        && (1..=4096).contains(size)
                        && self.constants.insert(*slot, *size).is_none(),
                    "invalid cbuffer b{slot}"
                );
            }
            Kind::DclResourceRaw { .. }
            | Kind::DclUavRaw { .. }
            | Kind::DclResourceStructured { .. }
            | Kind::DclUavStructured { .. } => {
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
                let key = self.declared_view(inst)?;
                let storage = if self.interface.layout.buffers == BufferSlots::CallerChecked {
                    // D3D11 limits buffers to 2^27 elements and a 32-bit ByteWidth.
                    // Reject impossible indices before computing a flat word address.
                    let records = u32::MAX.checked_div(stride).context("unbound raw view")?;
                    Storage::External {
                        max_records: records.min(1 << 27),
                    }
                } else {
                    let index = self
                        .buffers
                        .values()
                        .filter(|b| matches!(b.storage, Storage::Device(_)))
                        .count();
                    Storage::Device(self.device_slot(index)?)
                };
                let atomic = self.atomic_views.contains(&key);
                ensure!(
                    !self.textures.contains_key(&key)
                        && self
                            .buffers
                            .insert(
                                key,
                                Buffer {
                                    storage,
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
                ..
            }
            | Kind::DclUavTyped {
                dimension,
                return_type,
                ..
            } => {
                let key = self.declared_view(inst)?;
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
                    key.read_only() || (!texture.kind.cube() && !texture.kind.multisampled()),
                    "invalid UAV texture"
                );
                ensure!(
                    !self.buffers.contains_key(&key)
                        && self.textures.insert(key, texture).is_none(),
                    "invalid texture {key}"
                );
            }
            Kind::DclGlobalFlags { flags } => {
                for &flag in flags {
                    match flag {
                        "refactoringAllowed"
                        | "enableMinPrecision"
                        | "enableRawAndStructuredBuffers"
                        | "enable11_1ShaderExtensions" => (),
                        "forceEarlyDepthStencil" if self.stage == Stage::Fragment => {
                            self.interface.force_early_tests()?;
                        }
                        _ => bail!("unsupported shader flag {flag}"),
                    }
                }
            }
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
        let point_size = self.interface.point_size(self.stage);
        if let Some(layout) = self.interface.layout.graphics() {
            for (&slot, &(draw, stride)) in &layout.instances {
                // FXC can drop trailing unused rows of the second record.
                ensure!(
                    draw != slot
                        && self.constants.contains_key(&draw)
                        && (1..=2048).contains(&stride)
                        && self
                            .constants
                            .get(&slot)
                            .is_some_and(|&n| n > stride && n <= stride * 2)
                        && !layout.moves.keys().any(|&(s, _, _)| s == slot || s == draw),
                    "invalid instance layout b{slot}"
                );
            }
            for (&(slot, row, lane), &target) in &layout.moves {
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
        let mut msl = String::with_capacity(self.body.len() * 48 + 512);
        msl.push_str("#include <metal_stdlib>\nusing namespace metal;\n\n");
        let mut body = String::new();
        let arguments::Arguments {
            mut params,
            bindings,
            buffer_arguments,
            strides,
            comparison_samplers,
            atomic_textures,
        } = self.arguments(&mut msl, &mut body)?;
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
        self.inline_samplers(&mut msl)?;
        if self.body.uses_any(&[Op::Msad]) {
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
        if self.stage == Stage::Vertex && self.body.uses_transform() {
            // In a dot against a unit vector, zero is negative only when every
            // product is negative zero. Keep the final translation dot intact.
            msl.push_str(
                "inline float3x4 transformRows(float3x4 rows, float4x4 columns) {
    float3x4 result;
#if defined(__FAST_MATH__) && __FAST_MATH__ && defined(__FINITE_MATH_ONLY__) && __FINITE_MATH_ONLY__
    const float4x4 identity(1.0f);
    uint4 difference = 0u;
    for (uint j = 0; j < 3; ++j)
        difference |= as_type<uint4>(columns[j]) ^ as_type<uint4>(identity[j]);
    if (all(difference == 0u)) {
        for (uint i = 0; i < 3; ++i) {
            uint4 bits = as_type<uint4>(rows[i]);
            float zero = as_type<float>(bits.x & bits.y & bits.z & bits.w & 0x80000000u);
            result[i] = float4(rows[i].xyz + zero, dot(rows[i], columns[3]));
        }
        return result;
    }
#endif
    for (uint i = 0; i < 3; ++i)
        for (uint j = 0; j < 4; ++j)
            result[i][j] = dot(rows[i], columns[j]);
    return result;
}

",
            );
        }
        if self.stage == Stage::Vertex && self.body.uses_binary(&[BinaryFn::OrderedAdd]) {
            msl.push_str(
                "inline float orderedAdd(float x, float y) {
    #pragma METAL fp math_mode(safe)
    return x + y;
}

",
            );
        }
        if self
            .body
            .uses_binary(&[BinaryFn::BoundedRatio, BinaryFn::UniformRatio])
        {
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
    return ",
            );
            msl.push_str(CHECKED_QUOTIENT);
            msl.push_str("}\n\n");
        }
        if self.body.uses_binary(&[BinaryFn::BlendRatio]) {
            // Keep native fast-math rounding. In precise mode certify the
            // reciprocal before using it. See shaders/RESULTS.md.
            msl.push_str(
                "template<typename T>
inline T blendRatio(T x, T d) {
#if defined(__FAST_MATH__) && __FAST_MATH__
    return x / d;
#else
    #pragma METAL fp math_mode(safe)
    const T seed = fast::divide(T(1.0f), d);
    const T error = fma(-seed, d, T(1.0f));
    const T r = fma(error, seed, seed);
    const T q = x * r;
    const T y = fma(fma(-q, d, x), r, q);
    return all(abs(error) < T(0x1p-24f)) &&
           ",
            );
            msl.push_str(CHECKED_QUOTIENT);
            msl.push_str("#endif\n}\n\n");
        }
        if !self.immediate.is_empty() {
            writeln!(msl, "constant uint4 i0[{}] = {{", self.immediate.len())?;
            for [x, y, z, w] in &self.immediate {
                writeln!(msl, "    uint4({x}u, {y}u, {z}u, {w}u),")?;
            }
            msl.push_str("};\n");
        }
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
        let mut prepass = None;
        if self.stage == Stage::Vertex
            && !self.interface.capture
            && self.buffers.keys().any(|key| matches!(key, View::Uav(_)))
            && let Some(stores) = self.body.split_vertex_stores(&self.definitions)?
        {
            let mut effects = body.clone();
            stores.render(&mut effects)?;
            prepass = Some(effects);
        }
        self.body.render(&mut body)?;
        msl.reserve(body.len() + 512);
        let vertex_capture = self
            .interface
            .capture
            .then(|| self.interface.output_slots(self.stage).collect());
        if self.stage == Stage::Compute {
            let tile = layout.render(&mut params);
            let args = params.join(",\n    ");
            write!(
                msl,
                "kernel void computeMain(\n    {args}) {{\n{tile}{}}}\n",
                body
            )?;
        } else {
            self.interface.finish(
                self.stage,
                params,
                &body,
                prepass.as_deref(),
                &bindings,
                &mut msl,
            )?;
        }
        Ok(Shader {
            stage: self.stage,
            vertex_prepass: prepass.map(|_| crate::VERTEX_PREPASS),
            vertex_capture,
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
            buffer_arguments,
            msl,
        })
    }
}
