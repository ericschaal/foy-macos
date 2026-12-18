//! Guard texture reads and structured views before issuing memory operations.
use super::*;
use crate::values::channel;

fn view(resource: &Operand) -> Result<String> {
    plain(resource)?;
    let prefix = match resource.reg_type {
        Reg::Resource => 't',
        Reg::Uav => 'u',
        Reg::ThreadGroupSharedMemory => 'g',
        _ => bail!("expected a resource or UAV"),
    };
    Ok(format!("{prefix}{}", index(resource, resource.reg_type)?))
}

pub(super) fn writable(op: &Operand) -> Result<String> {
    ensure!(op.reg_type != Reg::Resource, "read-only buffer");
    view(op)
}

// Immediate atomics also return the original word, before the resource operand.
pub(super) fn atomic_target(op: Op) -> Option<usize> {
    use Op::*;
    match op {
        AtomicAnd | AtomicOr | AtomicXor | AtomicCmpStore | AtomicIAdd | AtomicIMax
        | AtomicIMin | AtomicUMax | AtomicUMin => Some(0),
        ImmAtomicAnd | ImmAtomicOr | ImmAtomicXor | ImmAtomicCmpExch | ImmAtomicExch
        | ImmAtomicIAdd | ImmAtomicIMax | ImmAtomicIMin | ImmAtomicUMax | ImmAtomicUMin => Some(1),
        _ => None,
    }
}

impl Emitter {
    // Hoist the coordinates' immutable dependencies, including bounds-checked
    // SRV reads and explicit-LOD samples. Leave the actual sample in its branch.
    fn gradients(&mut self, id: u32, coords: &Operand, uv: &mut String, dim: usize) -> Result<()> {
        let depth = self
            .branches
            .iter()
            .position(|b| !b.uniform)
            .context("no uniform dominator")?;
        let start = self.branches[depth].start;
        let mut work = self.source(coords, &[0, 1, 2][..dim])?.values().to_vec();
        let mut definitions = None;
        while let Some(lane) = work.pop() {
            let Lane::Value { base, .. } = lane else {
                continue;
            };
            match base {
                Base::Input(..) | Base::Constant(..) | Base::Builtin(_) => (),
                Base::Merge(n) if n < self.branches[depth].first_merge => (),
                Base::Head { id, .. } if id < self.branches[depth].first_merge => (),
                Base::Result { id, .. } => {
                    if id < start || self.promote.insert(id, depth).is_some() {
                        continue;
                    }
                    if let Some(inputs) = self.movable_inputs.get(&id) {
                        work.extend_from_slice(inputs);
                        continue;
                    }
                    let by_id = definitions.get_or_insert_with(|| {
                        self.pure
                            .iter()
                            .map(|(key, &(i, _))| (i, key))
                            .collect::<HashMap<_, _>>()
                    });
                    let key = by_id
                        .get(&id)
                        .context("gradient depends on branch-local read")?;
                    work.extend(
                        key.args
                            .iter()
                            .flat_map(|source| source.values().iter().copied()),
                    );
                }
                _ => bail!("gradient depends on unproven value"),
            }
        }
        writeln!(
            self.branches[depth].outer,
            "{:indent$}const float{dim} dx{id} = dfdx({uv}), dy{id} = dfdy({uv});",
            "",
            indent = 4 * (1 + depth + self.loops.len())
        )?;
        write!(uv, ", gradient{dim}d(dx{id}, dy{id})")?;
        Ok(())
    }

    // SM5 indexable operations can repeat the dimension, stride and four
    // return types. Reject disagreement with the actual declaration.
    fn check_resource(&self, inst: &Instruction, src: &[Operand]) -> Result<()> {
        if inst.resource_dim.is_none() && inst.resource_return_type.is_none() {
            return Ok(());
        }
        let op = src
            .iter()
            .find(|op| matches!(op.reg_type, Reg::Resource | Reg::Uav))
            .context("missing extended resource")?;
        let key = view(op)?;
        let (dim, types) = if let Some(buf) = self.buffers.get(&key) {
            (
                if buf.stride == 0 {
                    11
                } else {
                    12 | (buf.stride << 5)
                },
                0x6666,
            )
        } else {
            let tex = self
                .textures
                .get(&key)
                .context("undeclared extended resource")?;
            let dim = match tex.kind {
                "texture_buffer" => 1,
                "texture2d" => 3,
                "texture2d_ms" => 4,
                "texture3d" => 5,
                "texturecube" => 6,
                "texture2d_array" => 8,
                "texture2d_ms_array" => 9,
                "texturecube_array" => 10,
                _ => bail!("invalid resource dimension"),
            };
            (dim, tex.format.to_u32() * 0x1111)
        };
        ensure!(
            inst.resource_dim
                .is_none_or(|d| d & 0x7fff_ffff == 2 | (dim << 6))
                && inst
                    .resource_return_type
                    .is_none_or(|t| t == 3 | (types << 6)),
            "inconsistent extended resource {key}"
        );
        Ok(())
    }

    fn coordinates(
        &mut self,
        op: &Operand,
        kind: &str,
        tex: &str,
        level: &str,
        offset: Option<[i8; 3]>,
    ) -> Result<(String, String)> {
        let mut xy = self.read(op, &[0, 1], Uint)?;
        if let Some([x, y, z]) = offset {
            ensure!(z == 0, "unsupported load offset in z");
            xy = format!("({xy} + uint2(int2({x}, {y})))");
        }
        let z = if matches!(kind, "texture2d" | "texture2d_ms") {
            String::new()
        } else {
            self.read(op, &[2], Uint)?
        };
        let args = match kind {
            "texture3d" if offset.is_some() => format!("uint3({xy}, {z})"),
            "texture3d" => self.read(op, &[0, 1, 2], Uint)?,
            "texture2d_array" | "texture2d_ms_array" => format!("{xy}, {z}"),
            _ => xy.clone(),
        };
        let mut guard =
            format!("all({xy} < uint2({tex}.get_width({level}), {tex}.get_height({level})))");
        if kind == "texture3d" {
            write!(guard, " && {z} < {tex}.get_depth({level})")?;
        }
        if matches!(kind, "texture2d_array" | "texture2d_ms_array") {
            write!(guard, " && {z} < {tex}.get_array_size()")?;
        }
        Ok((args, guard))
    }

    fn texture_result(
        &mut self,
        dst: &Operand,
        lanes: &[u8],
        resource: &Operand,
        id: u32,
        ty: Type,
    ) -> Result<()> {
        let mut values = [Lane::Literal(0); 4];
        for (value, &lane) in values.iter_mut().zip(lanes) {
            *value = Lane::Value {
                base: Base::Result {
                    id,
                    uniform: false,
                    width: 4,
                },
                ty,
                component: Some(component(resource, lane)?),
            };
        }
        self.write(dst, lanes, &values[..lanes.len()])
    }

    // Both destinations observe one texture operation. Residency is independent
    // of the returned color, including for a mapped black texel.
    fn texture_access(
        &mut self,
        id: u32,
        status: Option<&Operand>,
        tex: &str,
        method: &str,
        args: &str,
    ) -> Result<String> {
        let Some(flag) = status else {
            return Ok(format!("{tex}.{method}({args})"));
        };
        let Select::Mask(mask @ (1 | 2 | 4 | 8)) = flag.components else {
            bail!("expected a scalar texture status")
        };
        self.line(format_args!(
            "const auto access{id} = {tex}.sparse_{method}({args});"
        ))?;
        self.line(format_args!(
            "const uint mapped{id} = 0u - uint(access{id}.resident());"
        ))?;
        self.result(
            flag,
            channels(mask),
            Base::Named(id, Symbol::Residency),
            Uint,
        )?;
        Ok(format!("access{id}.value()"))
    }

    pub(super) fn atomic(&mut self, id: u32, op: Op, target: usize, ops: &[Operand]) -> Result<()> {
        use Op::*;
        let Some([dst, address, value, tail @ ..]) = ops.get(target..) else {
            bail!("missing atomic operand")
        };
        let name = writable(dst)?;
        let buf = *self
            .buffers
            .get(&name)
            .context("undeclared atomic buffer")?;
        ensure!(buf.atomic, "expected atomic storage");
        let x = self.read(address, &[0], Uint)?;
        let (guard, word) = if buf.stride == 0 {
            let size = buf.bytes();
            (format!("{x} / 4u < {size} / 4u"), format!("{x} / 4u"))
        } else {
            let offset = self.lane(address, 1)?;
            // vkd3d broadcasts a scalar index for single-word structures.
            let scalar = address.reg_type == Reg::Temp
                && matches!(address.components, Select::Swizzle([a,b,c,d]) if a == b && a == c && a == d);
            if buf.stride == 4 && (scalar || offset == Lane::Literal(0)) {
                (format!("{x} < {} / 4u", buf.bytes()), x)
            } else {
                buf.dynamic_address(&x, &expression(&[offset], Uint), 1)?
            }
        };
        let value = self.read(value, &[0], Uint)?;
        let ptr = format!("&{name}[{word}]");
        let compare = matches!(op, AtomicCmpStore | ImmAtomicCmpExch);
        let signed = matches!(op, AtomicIMax | ImmAtomicIMax | AtomicIMin | ImmAtomicIMin);
        ensure!(
            tail.len() == usize::from(compare),
            "invalid atomic operands"
        );
        if target != 0 || compare || signed {
            self.line(format_args!("uint v{id} = 0u;"))?;
        }
        if compare || signed {
            // Retry spurious weak failures. A real compare mismatch returns the observed word.
            let (initial, test, desired) = if compare {
                (
                    value.clone(),
                    format!("v{id} == {value}"),
                    self.read(&tail[0], &[0], Uint)?,
                )
            } else {
                // A raw buffer can mix signed and unsigned min/max on the same word.
                let cmp = if matches!(op, AtomicIMax | ImmAtomicIMax) {
                    "<"
                } else {
                    ">"
                };
                (
                    format!("atomic_load_explicit({ptr}, memory_order_relaxed)"),
                    format!("as_type<int>(v{id}) {cmp} as_type<int>({value})"),
                    value,
                )
            };
            self.line(format_args!("if ({guard}) {{"))?;
            self.line(format_args!("    v{id} = {initial};"))?;
            self.line(format_args!("    while ({test} && !atomic_compare_exchange_weak_explicit({ptr}, &v{id}, {desired}, memory_order_relaxed, memory_order_relaxed)) {{}}"))?;
            self.line("}")?;
        } else {
            let method = match op {
                AtomicAnd | ImmAtomicAnd => "fetch_and",
                AtomicOr | ImmAtomicOr => "fetch_or",
                AtomicXor | ImmAtomicXor => "fetch_xor",
                AtomicIAdd | ImmAtomicIAdd => "fetch_add",
                AtomicUMin | ImmAtomicUMin => "fetch_min",
                AtomicUMax | ImmAtomicUMax => "fetch_max",
                ImmAtomicExch => "exchange",
                _ => bail!("invalid atomic operation"),
            };
            let assign = if target == 0 {
                String::new()
            } else {
                format!("v{id} = ")
            };
            self.line(format_args!("if ({guard}) {assign}atomic_{method}_explicit({ptr}, {value}, memory_order_relaxed);"))?;
        }
        if target == 1 {
            let Select::Mask(mask @ (1 | 2 | 4 | 8)) = ops[0].components else {
                bail!("invalid atomic result mask")
            };
            self.result(
                &ops[0],
                channels(mask),
                Base::Result {
                    id,
                    uniform: false,
                    width: 1,
                },
                Uint,
            )?;
        }
        Ok(())
    }

    pub(super) fn store(&mut self, opcode: Op, ops: &[Operand]) -> Result<()> {
        use Op::*;
        match (opcode, ops) {
            (StoreRaw, [dst, address, value]) => {
                let name = writable(dst)?;
                let buf = self.raw(&name)?;
                let size = buf.bytes();
                let Select::Mask(mask @ (1 | 3 | 7 | 15)) = dst.components else {
                    bail!("noncontiguous raw store")
                };
                let bytes = self.read(address, &[0], Uint)?;
                for &i in channels(mask) {
                    let bits = self.read(value, &[i], Uint)?;
                    let word = format!("({bytes} / 4u + {i}u)");
                    let store = buf.write(&format!("{name}[{word}]"), &bits);
                    self.line(format_args!("if ({word} < {size} / 4u) {store}"))?;
                }
                Ok(())
            }
            (StoreStructured, [dst, record, offset, value]) => {
                let name = writable(dst)?;
                let buf = *self
                    .buffers
                    .get(&name)
                    .context("undeclared structured buffer")?;
                let Select::Mask(mask @ (1 | 3 | 7 | 15)) = dst.components else {
                    bail!("noncontiguous structured store")
                };
                let record = self.read(record, &[0], Uint)?;
                let count = mask.count_ones();
                let (guard, base, start) = if offset.reg_type == Reg::Immediate32 {
                    let (length, start) = buf.address(offset)?;
                    let words = buf.stride / 4;
                    ensure!(start + count <= words, "store crosses record");
                    (
                        format!("{record} < {length}"),
                        format!("{record} * {words}u"),
                        start,
                    )
                } else {
                    plain(offset)?;
                    let offset = self.read(offset, &[0], Uint)?;
                    let (guard, base) = buf.dynamic_address(&record, &offset, count)?;
                    (guard, base, 0)
                };
                let bits = (0..count)
                    .map(|i| self.read(value, &[i as u8], Uint))
                    .collect::<Result<Vec<_>>>()?;
                self.line(format_args!("if ({guard}) {{"))?;
                for (i, bits) in bits.into_iter().enumerate() {
                    let addr = format!("{name}[{base} + {}u]", start + i as u32);
                    self.line(format_args!("    {}", buf.write(&addr, &bits)))?;
                }
                self.line("}")
            }
            (StoreUavTyped, [dst, coords, value]) => {
                plain(dst)?;
                ensure!(dst.components == Select::Mask(15), "partial texture store");
                let name = format!("u{}", index(dst, Reg::Uav)?);
                let texture = *self.textures.get(&name).context("undeclared UAV")?;
                // MSL texture writes outside the view are discarded, including array
                // slices. Reads still need guards because absent alpha defaults to one.
                let args = match texture.kind {
                    "texture_buffer" => self.read(coords, &[0], Uint)?,
                    "texture2d" => self.read(coords, &[0, 1], Uint)?,
                    "texture2d_array" => format!(
                        "{}, {}",
                        self.read(coords, &[0, 1], Uint)?,
                        self.read(coords, &[2], Uint)?
                    ),
                    "texture3d" => self.read(coords, &[0, 1, 2], Uint)?,
                    _ => bail!("invalid UAV kind"),
                };
                let value = self.read(value, &[0, 1, 2, 3], texture.ty)?;
                self.line(format_args!("{name}.write({value}, {args});"))
            }
            _ => bail!("invalid store operands"),
        }
    }
    fn raw(&self, key: &str) -> Result<Buffer> {
        let buf = self.buffers.get(key).context("undeclared raw view")?;
        ensure!(buf.stride == 0, "expected raw view");
        Ok(*buf)
    }

    pub(super) fn load(
        &mut self,
        id: u32,
        inst: &Instruction,
        dst: &Operand,
        lanes: &[u8],
        src: &[Operand],
    ) -> Result<()> {
        use Op::*;
        let (opcode, status, src) = if let Some(op) = crate::feedback_op(inst.opcode) {
            let (flag, src) = src.split_first().context("missing texture status")?;
            ensure!(
                flag.reg_type == Reg::Temp
                    && (flag.reg_type != dst.reg_type || flag.indices != dst.indices),
                "invalid or aliased texture status"
            );
            (op, Some(flag), src)
        } else {
            (inst.opcode, None, src)
        };
        let width = lanes.len();
        let name = format!("v{id}");
        self.check_resource(inst, src)?;
        if inst.tex_offsets.is_some() {
            ensure!(
                matches!(
                    opcode,
                    Sample
                        | SampleL
                        | SampleB
                        | SampleD
                        | SampleC
                        | SampleCLz
                        | Gather4
                        | Gather4C
                        | Ld
                        | LdMs
                ),
                "unexpected texture offset"
            );
        }
        if let (BufInfo, [resource]) = (opcode, src) {
            let key = view(resource)?;
            let count = if let Some(buf) = self.buffers.get(&key) {
                let size = buf.bytes();
                if buf.stride == 0 {
                    size
                } else {
                    format!("{size} / {}u", buf.stride)
                }
            } else {
                ensure!(
                    self.textures
                        .get(&key)
                        .is_some_and(|tex| tex.kind == "texture_buffer"),
                    "expected a buffer"
                );
                format!("{key}.get_width()")
            };
            self.line(format_args!(
                "const uint4 {name} = uint4({count}, 0u, 0u, 0u);"
            ))?;
            return self.texture_result(dst, lanes, resource, id, Uint);
        }
        if let (LdRaw, [address, resource]) = (opcode, src) {
            let key = view(resource)?;
            let buf = self.raw(&key)?;
            let size = buf.bytes();
            let input = self.source(address, &[0])?;
            let bytes = input.render(Uint)?;
            let mut fields = Vec::new();
            for &i in lanes {
                let c = component(resource, i)?;
                let word = format!("({bytes} / 4u + {c}u)");
                let val = buf.read(format!("{key}[{word}]"));
                fields.push(format!("{word} < {size} / 4u ? {val} : 0u"));
            }
            let ty = Uint.vector(width);
            self.line(format_args!(
                "const {ty} {name} = {ty}({});",
                fields.join(", ")
            ))?;
            return self.result(
                dst,
                lanes,
                Base::Result {
                    id,
                    uniform: resource.reg_type == Reg::Resource && input.values()[0].uniform(),
                    width: width as u8,
                },
                Uint,
            );
        }
        if let (LdStructured, [record, offset, resource]) = (opcode, src) {
            let key = view(resource)?;
            let buf = *self
                .buffers
                .get(&key)
                .context("undeclared structured input")?;
            let (length, start) = buf.address(offset)?;
            let words = buf.stride / 4;
            let input = self.source(record, &[0])?;
            let record = input.render(Uint)?;
            let uniform = resource.reg_type == Reg::Resource && input.values()[0].uniform();
            // Share the bounds check and the record across loads of its fields.
            let row = if let Some(ty) = self.record_type(&key, buf) {
                let address = ('t', index(resource, Reg::Resource)?, 0, input.values()[0]);
                let row = if let Some(&known) = self.indexed.get(&address) {
                    known
                } else {
                    let row = Base::Named(id, Symbol::Record);
                    self.line(format_args!(
                        "const auto {row} = {record} < {length} ? {key}[{record}] : {ty}{{}};"
                    ))?;
                    self.indexed.insert(address, row);
                    row
                };
                Some(row)
            } else {
                None
            };
            if resource.reg_type == Reg::Resource
                && self.stage == Stage::Fragment
                && !self.derivatives_allowed()
            {
                self.movable_inputs.insert(id, input.values().to_vec());
            }
            let ty = Uint.vector(width);
            let mut fields = Vec::new();
            for &i in lanes {
                let word = start + u32::from(component(resource, i)?);
                ensure!(word < words, "load crosses record");
                fields.push(match row {
                    Some(row) => format!("{row}[{word}u]"),
                    None => buf.read(format!("{key}[{record} * {words}u + {word}u]")),
                });
            }
            let mut rhs = format!("{ty}({})", fields.join(", "));
            if row.is_none() {
                rhs = format!("{record} < {length} ? {rhs} : {ty}(0u)");
            }
            self.definition_line(id, format_args!("const {ty} {name} = {rhs};"))?;
            return self.result(
                dst,
                lanes,
                Base::Result {
                    id,
                    uniform,
                    width: width as u8,
                },
                Uint,
            );
        }
        if matches!(
            opcode,
            Sample | SampleL | SampleB | SampleD | SampleC | SampleCLz | Gather4 | Gather4C
        ) {
            let [coords, resource, sampler, tail @ ..] = src else {
                bail!("missing sampling operand")
            };
            // A read-only texture sample using a direct interpolant can execute
            // before a divergent branch, where the whole quad has valid gradients.
            let divergent = opcode == Sample
                && status.is_none()
                && self.stage == Stage::Fragment
                && !self.divergent_return
                && self.loops.iter().all(|scope| scope.active.is_some())
                && !self.derivatives_allowed();
            let hoist = divergent && coords.reg_type == Reg::Input;
            ensure!(
                matches!(opcode, SampleL | SampleD | SampleCLz | Gather4 | Gather4C)
                    || self.derivatives_allowed()
                    || divergent,
                "implicit derivatives require uniform fragment flow"
            );
            plain(resource)?;
            plain(sampler)?;
            let slot = index(sampler, Reg::Sampler)?;
            let tex = format!("t{}", index(resource, Reg::Resource)?);
            let compare = matches!(opcode, SampleC | SampleCLz | Gather4C);
            let access = if compare {
                Access::Compare
            } else {
                Access::Sample
            };
            let texture = self
                .textures
                .get_mut(&tex)
                .context("undeclared texture")?
                .use_as(access)?;
            ensure!(
                status.is_none() || texture.kind == "texture2d",
                "expected sparse 2D texture"
            );
            ensure!(
                self.samplers.get(&slot) == Some(&compare)
                    && texture.ty == Float
                    && texture.kind != "texture_buffer",
                "expected compatible float texture and sampler"
            );
            let mut uv = match texture.kind {
                "texture2d" => self.read(coords, &[0, 1], Float)?,
                "texture2d_array" | "texturecube_array" => {
                    let dims = if texture.kind == "texture2d_array" {
                        2
                    } else {
                        3
                    };
                    let xy = self.read(coords, &[0, 1, 2][..dims], Float)?;
                    let layer = self.read(coords, &[dims as u8], Float)?;
                    format!(
                        "{xy}, uint(clamp(rint({layer}), 0.0f, float({tex}.get_array_size() - 1u)))"
                    )
                }
                _ => self.read(coords, &[0, 1, 2], Float)?,
            };
            // FXC can pad sparse samples with one unused zero-component word.
            let tail = match (opcode, tail) {
                (Sample | SampleB | SampleL | SampleD, [args @ .., pad])
                    if status.is_some()
                        && pad.components == Select::ZeroComponent
                        && matches!(pad.reg_type, Reg::Temp | Reg::Output)
                        && pad.indices.is_empty()
                        && !pad.abs
                        && !pad.negate =>
                {
                    args
                }
                _ => tail,
            };
            let (tail, clamp) = if status.is_some() && matches!(opcode, Sample | SampleB | SampleD)
            {
                let (lod, rest) = tail.split_last().context("missing LOD clamp")?;
                (rest, Some(self.read(lod, &[0], Float)?))
            } else {
                (tail, None)
            };
            match (opcode, tail) {
                (Sample, []) if divergent && !hoist => {
                    let dim = match texture.kind {
                        "texture2d" => 2,
                        "texture3d" => 3,
                        _ => bail!("unsupported texture for gradient motion"),
                    };
                    self.gradients(id, coords, &mut uv, dim)?;
                }
                (Sample | Gather4, []) => (),
                (SampleL, [lod]) => {
                    let level = self.source(lod, &[0])?;
                    write!(uv, ", level({})", level.render(Float)?)?;
                    if status.is_none()
                        && self.stage == Stage::Fragment
                        && !self.derivatives_allowed()
                    {
                        let dims = match texture.kind {
                            "texture2d" => 2,
                            "texturecube_array" => 4,
                            _ => 3,
                        };
                        let mut inputs = self
                            .source(coords, &[0, 1, 2, 3][..dims])?
                            .values()
                            .to_vec();
                        inputs.extend(level.values());
                        self.movable_inputs.insert(id, inputs);
                    }
                }
                (SampleB, [bias]) => write!(uv, ", bias({})", self.read(bias, &[0], Float)?)?,
                (SampleD, [x, y]) => {
                    ensure!(
                        matches!(texture.kind, "texture2d" | "texture2d_array"),
                        "expected 2D gradients"
                    );
                    write!(
                        uv,
                        ", gradient2d({}, {})",
                        self.read(x, &[0, 1], Float)?,
                        self.read(y, &[0, 1], Float)?
                    )?;
                }
                (SampleC | SampleCLz | Gather4C, [reference]) => {
                    let reference = self.read(reference, &[0], Float)?;
                    write!(uv, ", {reference}")?;
                    if opcode == SampleCLz {
                        uv.push_str(", level(0.0f)");
                    }
                    if let Some([x, y, z]) = inst.tex_offsets {
                        ensure!(
                            z == 0 && !texture.kind.starts_with("texturecube"),
                            "invalid compare offset"
                        );
                        write!(uv, ", int2({x}, {y})")?;
                    }
                    let method = if opcode == Gather4C {
                        ensure!(
                            sampler.components == Select::Scalar(0),
                            "expected depth gather"
                        );
                        "gather_compare"
                    } else {
                        "sample_compare"
                    };
                    self.line(format_args!(
                        "const float4 {name} = float4({tex}.{method}(s{slot}, {uv}));"
                    ))?;
                    return self.texture_result(dst, lanes, resource, id, Float);
                }
                _ => bail!("invalid sampling operands"),
            }
            if opcode == Gather4 {
                ensure!(
                    matches!(texture.kind, "texture2d" | "texture2d_array"),
                    "expected 2D gather"
                );
                let Select::Scalar(i) = sampler.components else {
                    bail!("missing gather channel")
                };
                let [x, y, z] = inst.tex_offsets.unwrap_or_default();
                ensure!(z == 0, "invalid gather offset");
                let args = format!("s{slot}, {uv}, int2({x}, {y}), component::{}", channel(i));
                let gather = self.texture_access(id, status, &tex, "gather", &args)?;
                self.line(format_args!("const float4 {name} = {gather};"))?;
            } else {
                if let Some(min) = clamp {
                    write!(uv, ", min_lod_clamp({min})")?;
                }
                if let Some([x, y, z]) = inst.tex_offsets {
                    ensure!(
                        z == 0 && matches!(texture.kind, "texture2d" | "texture2d_array"),
                        "invalid sample offset"
                    );
                    write!(uv, ", int2({x}, {y})")?;
                }
                let sample =
                    self.texture_access(id, status, &tex, "sample", &format!("s{slot}, {uv}"))?;
                let line = format_args!("const float4 {name} = {sample};");
                if hoist {
                    let outer = &mut self.branches.first_mut().context("missing branch")?.outer;
                    writeln!(outer, "    {line}")?;
                } else {
                    self.definition_line(id, line)?;
                }
            }
            return self.texture_result(dst, lanes, resource, id, Float);
        }
        if let (SampleInfo, [resource]) = (opcode, src) {
            plain(resource)?;
            let prefix = if resource.reg_type == Reg::Rasterizer {
                ensure!(
                    self.stage == Stage::Fragment && resource.indices.is_empty(),
                    "invalid rasterizer query"
                );
                String::new()
            } else {
                let tex = format!("t{}", index(resource, Reg::Resource)?);
                ensure!(
                    self.textures.get(&tex).is_some_and(|t| t.multisampled()),
                    "expected multisample resource"
                );
                format!("{tex}.")
            };
            let ty = if inst.resinfo_return_type == Some(1) {
                Uint
            } else {
                Float
            };
            let v = ty.vector(4);
            self.line(format_args!(
                "const {v} {name} = {v}({prefix}get_num_samples(), 0, 0, 0);"
            ))?;
            return self.texture_result(dst, lanes, resource, id, ty);
        }
        if let (Resinfo, [level, resource]) = (opcode, src) {
            let tex = view(resource)?;
            let texture = *self.textures.get(&tex).context("undeclared texture")?;
            ensure!(texture.kind != "texture_buffer", "resinfo on buffer");
            let level = self.read(level, &[0], Uint)?;
            let (levels, mip) = if texture.multisampled() || resource.reg_type == Reg::Uav {
                ("1u".to_owned(), "")
            } else {
                (format!("{tex}.get_num_mip_levels()"), level.as_str())
            };
            let z = match texture.kind {
                "texture2d_array" | "texturecube_array" | "texture2d_ms_array" => {
                    format!("{tex}.get_array_size()")
                }
                "texture3d" => format!("{tex}.get_depth({mip})"),
                _ => "0u".to_owned(),
            };
            let xyz = format!(
                "{level} < {levels} ? uint3({tex}.get_width({mip}), {tex}.get_height({mip}), {z}) : uint3(0u)"
            );
            let ty = match inst.resinfo_return_type {
                Some(0) => Float,
                Some(2) => Uint,
                _ => bail!("unsupported resinfo return mode"),
            };
            let v = ty.vector(4);
            let dimensions = format!("uint4({xyz}, {levels})");
            let rhs = if ty == Float {
                format!("float4({dimensions})")
            } else {
                dimensions
            };
            self.line(format_args!("const {v} {name} = {rhs};"))?;
            return self.texture_result(dst, lanes, resource, id, ty);
        }
        if let (Ld | LdUavTyped | LdMs, [coords, resource, tail @ ..]) = (opcode, src) {
            plain(resource)?;
            let uav = opcode == LdUavTyped;
            let (prefix, reg) = if uav {
                ("u", Reg::Uav)
            } else {
                ("t", Reg::Resource)
            };
            let tex = format!("{prefix}{}", index(resource, reg)?);
            let access = if uav { Access::ReadWrite } else { Access::Read };
            let texture = self
                .textures
                .get_mut(&tex)
                .context("undeclared texture")?
                .use_as(access)?;
            ensure!(
                status.is_none() || texture.kind == "texture2d",
                "expected sparse 2D texture"
            );
            ensure!(
                !texture.kind.starts_with("texturecube")
                    && (opcode == LdMs) == texture.multisampled()
                    && tail.len() == usize::from(opcode == LdMs),
                "invalid load"
            );
            if texture.kind == "texture_buffer" {
                ensure!(inst.tex_offsets.is_none(), "offset on typed buffer");
                let i = self.read(coords, &[0], Uint)?;
                let ty = texture.ty.vector(4);
                self.line(format_args!(
                    "const {ty} {name} = {i} < {tex}.get_width() ? {tex}.read({i}) : {ty}(0);"
                ))?;
                return self.texture_result(dst, lanes, resource, id, texture.ty);
            }
            let mip = if uav || texture.multisampled() {
                None
            } else {
                Some(self.source(coords, &[3])?)
            };
            let level = mip
                .as_ref()
                .map(|s| s.render(Uint))
                .transpose()?
                .unwrap_or_default();
            let (args, guard) =
                self.coordinates(coords, texture.kind, &tex, &level, inst.tex_offsets)?;
            // MSL 6.13 already zeroes out-of-bounds RGB. A format without
            // alpha supplies one in W, whereas DXBC requires zero there too.
            let mut needs_alpha = false;
            for &i in lanes {
                needs_alpha |= component(resource, i)? == 3;
            }
            let (read, valid) = if let [sample] = tail {
                let sample = self.read(sample, &[0], Uint)?;
                (
                    format!("{tex}.read({args}, {sample})"),
                    format!("{guard} && {sample} < {tex}.get_num_samples()"),
                )
            } else if uav {
                (self.texture_access(id, status, &tex, "read", &args)?, guard)
            } else {
                let valid = if mip.is_some_and(|s| s.values() == [Lane::Literal(0)]) {
                    guard
                } else {
                    format!("{level} < {tex}.get_num_mip_levels() && {guard}")
                };
                (
                    self.texture_access(id, status, &tex, "read", &format!("{args}, {level}"))?,
                    valid,
                )
            };
            let ty = texture.ty.vector(4);
            if needs_alpha {
                self.line(format_args!("{ty} {name} = {read};"))?;
                self.line(format_args!("{name}.w = {valid} ? {name}.w : 0;"))?;
            } else {
                self.line(format_args!("const {ty} {name} = {read};"))?;
            }
            return self.texture_result(dst, lanes, resource, id, texture.ty);
        }
        bail!("invalid load operands")
    }
}
