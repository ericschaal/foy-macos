//! Guard texture reads and structured views before issuing memory operations.
use super::*;
mod sample;
use ir::buffer::{Address, Atomic, Offset};

#[derive(Clone, Copy)]
struct TextureResult<'a> {
    id: u32,
    dst: &'a Operand,
    lanes: &'a [u8],
    status: Option<&'a Operand>,
}

fn view(resource: &Operand) -> Result<View> {
    plain(resource)?;
    let make = match resource.reg_type {
        Reg::Resource => View::Resource,
        Reg::Uav => View::Uav,
        Reg::ThreadGroupSharedMemory => View::Shared,
        _ => bail!("expected a resource or UAV"),
    };
    Ok(make(index(resource, resource.reg_type)?))
}

pub(super) fn writable(op: &Operand) -> Result<View> {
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
            (tex.kind as u32, tex.format.to_u32() * 0x1111)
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
        kind: Dimension,
        offset: Option<[i8; 3]>,
    ) -> Result<String> {
        if kind == Dimension::Buffer {
            ensure!(offset.is_none(), "offset on typed buffer");
            return self.read(op, &[0], Uint);
        }
        if kind == Dimension::D3 {
            let xyz = self.read(op, &[0, 1, 2], Uint)?;
            return Ok(match offset {
                Some([x, y, z]) => format!("({xyz} + uint3(int3({x}, {y}, {z})))"),
                None => xyz,
            });
        }
        let mut xy = self.read(op, &[0, 1], Uint)?;
        if let Some([x, y, z]) = offset {
            ensure!(z == 0, "invalid 2D texture offset");
            xy = format!("({xy} + uint2(int2({x}, {y})))");
        }
        match kind {
            Dimension::D2 | Dimension::D2Ms => Ok(xy),
            Dimension::D2Array | Dimension::D2MsArray => {
                Ok(format!("{xy}, {}", self.read(op, &[2], Uint)?))
            }
            _ => bail!("invalid texture coordinates"),
        }
    }

    fn texture_result(
        &mut self,
        result: TextureResult<'_>,
        resource: &Operand,
        ty: Type,
    ) -> Result<()> {
        let TextureResult { id, dst, lanes, .. } = result;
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
        result: TextureResult<'_>,
        tex: View,
        method: &str,
        args: &str,
    ) -> Result<String> {
        let id = result.id;
        let Some(flag) = result.status else {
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
        let index = self.uint(address, 0)?;
        let offset = if buf.stride == 0 {
            Offset::Raw
        } else {
            let offset = self.uint(address, 1)?;
            // vkd3d broadcasts a scalar index for single-word structures.
            let scalar = address.reg_type == Reg::Temp
                && matches!(address.components, Select::Swizzle([a,b,c,d]) if a == b && a == c && a == d);
            if buf.stride == 4 && (scalar || offset == Lane::Literal(0)) {
                Offset::Scalar
            } else {
                Offset::dynamic(buf, offset, 1)?
            }
        };
        let value = self.uint(value, 0)?;
        let op = match (op, tail) {
            (AtomicAnd | ImmAtomicAnd, []) => Atomic::And,
            (AtomicOr | ImmAtomicOr, []) => Atomic::Or,
            (AtomicXor | ImmAtomicXor, []) => Atomic::Xor,
            (AtomicIAdd | ImmAtomicIAdd, []) => Atomic::Add,
            (AtomicUMin | ImmAtomicUMin, []) => Atomic::UMin,
            (AtomicUMax | ImmAtomicUMax, []) => Atomic::UMax,
            (AtomicIMin | ImmAtomicIMin, []) => Atomic::IMin,
            (AtomicIMax | ImmAtomicIMax, []) => Atomic::IMax,
            (ImmAtomicExch, []) => Atomic::Exchange,
            (AtomicCmpStore | ImmAtomicCmpExch, [new]) => {
                Atomic::CompareExchange(self.uint(new, 0)?)
            }
            _ => bail!("invalid atomic operands"),
        };
        self.body.buffer(BufferOp::Atomic {
            id,
            address: Address {
                view: name,
                buffer: buf,
                index,
                offset,
            },
            value,
            op,
            returns: target == 1,
        });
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
                let view = writable(dst)?;
                let buffer = self.raw(&view)?;
                let Select::Mask(mask @ (1 | 3 | 7 | 15)) = dst.components else {
                    bail!("noncontiguous raw store")
                };
                let index = self.uint(address, 0)?;
                let values = self.uints(value, channels(mask))?;
                self.body.buffer(BufferOp::Store {
                    address: Address {
                        view,
                        buffer,
                        index,
                        offset: Offset::Raw,
                    },
                    values,
                });
                Ok(())
            }
            (StoreStructured, [dst, record, offset, value]) => {
                let view = writable(dst)?;
                let buffer = *self
                    .buffers
                    .get(&view)
                    .context("undeclared structured buffer")?;
                let Select::Mask(mask @ (1 | 3 | 7 | 15)) = dst.components else {
                    bail!("noncontiguous structured store")
                };
                let index = self.uint(record, 0)?;
                let count = mask.count_ones();
                let offset = if offset.reg_type == Reg::Immediate32 {
                    let start = buffer.word_offset(offset)?;
                    ensure!(start + count <= buffer.stride / 4, "store crosses record");
                    Offset::Words(start)
                } else {
                    plain(offset)?;
                    Offset::dynamic(buffer, self.uint(offset, 0)?, count)?
                };
                let values = self.uints(value, channels(mask))?;
                self.body.buffer(BufferOp::Store {
                    address: Address {
                        view,
                        buffer,
                        index,
                        offset,
                    },
                    values,
                });
                Ok(())
            }
            (StoreUavTyped, [dst, coords, value]) => {
                plain(dst)?;
                ensure!(dst.components == Select::Mask(15), "partial texture store");
                let name = View::Uav(index(dst, Reg::Uav)?);
                let texture = *self.textures.get(&name).context("undeclared UAV")?;
                let args = self.coordinates(coords, texture.kind, None)?;
                let value = self.read(value, &[0, 1, 2, 3], texture.ty)?;
                self.line(format_args!("{name}.write({value}, {args});"))
            }
            _ => bail!("invalid store operands"),
        }
    }
    fn uints(&mut self, value: &Operand, lanes: &[u8]) -> Result<Box<[Lane]>> {
        lanes.iter().map(|&i| self.uint(value, i)).collect()
    }

    fn raw(&self, key: &View) -> Result<Buffer> {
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
        let (opcode, status, src) = if let Some(op) = crate::decode::feedback_op(inst.opcode) {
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
        let result = TextureResult {
            id,
            dst,
            lanes,
            status,
        };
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
        if matches!(
            opcode,
            Sample | SampleL | SampleB | SampleD | SampleC | SampleCLz | Gather4 | Gather4C
        ) {
            return self.sample(result, opcode, inst.tex_offsets, src);
        }
        let width = lanes.len();
        let name = format!("v{id}");
        if let (BufInfo, [resource]) = (opcode, src) {
            let key = view(resource)?;
            let buffer = self.buffers.get(&key).copied();
            ensure!(
                buffer.is_some()
                    || self
                        .textures
                        .get(&key)
                        .is_some_and(|tex| tex.kind == Dimension::Buffer),
                "expected a buffer"
            );
            self.body.buffer(BufferOp::Length {
                id,
                view: key,
                buffer,
            });
            return self.texture_result(result, resource, Uint);
        }
        if let (LdRaw, [address, resource]) = (opcode, src) {
            let view = view(resource)?;
            let buffer = self.raw(&view)?;
            let index = self.uint(address, 0)?;
            let fields = lanes
                .iter()
                .map(|&i| component(resource, i).map(u32::from))
                .collect::<Result<_>>()?;
            self.body.buffer(BufferOp::Load {
                id,
                view,
                buffer,
                index,
                fields,
                row: None,
            });
            return self.result(
                dst,
                lanes,
                Base::Result {
                    id,
                    uniform: view.read_only() && index.uniform(),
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
            let start = buf.word_offset(offset)?;
            let words = buf.stride / 4;
            let input = self.uint(record, 0)?;
            let uniform = key.read_only() && input.uniform();
            // Share the bounds check and the record across loads of its fields.
            let row = if self.reads_records(key, buf) {
                let register = index(resource, Reg::Resource)?;
                let address = (Array::Record(register), 0, input);
                let row = if let Some(&known) = self.available.row(&address) {
                    known
                } else {
                    let row = Base::Named(id, Symbol::Record);
                    self.body.record(ir::ranges::Record {
                        checked: true,
                        row,
                        register,
                        index: input,
                        buffer: buf,
                    });
                    self.available.remember(address, row);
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
                self.definitions.immutable_read(id, vec![input]);
            }
            let fields = lanes
                .iter()
                .map(|&i| {
                    let word = start + u32::from(component(resource, i)?);
                    ensure!(word < words, "load crosses record");
                    Ok(word)
                })
                .collect::<Result<_>>()?;
            self.destination(id).buffer(BufferOp::Load {
                id,
                view: key,
                buffer: buf,
                index: input,
                fields,
                row,
            });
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
        if let (SampleInfo, [resource]) = (opcode, src) {
            plain(resource)?;
            let prefix = if resource.reg_type == Reg::Rasterizer {
                ensure!(
                    self.stage == Stage::Fragment && resource.indices.is_empty(),
                    "invalid rasterizer query"
                );
                String::new()
            } else {
                let tex = View::Resource(index(resource, Reg::Resource)?);
                ensure!(
                    self.textures
                        .get(&tex)
                        .is_some_and(|t| t.kind.multisampled()),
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
            return self.texture_result(result, resource, ty);
        }
        if let (Resinfo, [level, resource]) = (opcode, src) {
            let tex = view(resource)?;
            let texture = *self.textures.get(&tex).context("undeclared texture")?;
            ensure!(texture.kind != Dimension::Buffer, "resinfo on buffer");
            let level = self.read(level, &[0], Uint)?;
            let (levels, mip) = if texture.kind.multisampled() || resource.reg_type == Reg::Uav {
                ("1u".to_owned(), "")
            } else {
                (format!("{tex}.get_num_mip_levels()"), level.as_str())
            };
            let z = match texture.kind {
                Dimension::D2Array | Dimension::CubeArray | Dimension::D2MsArray => {
                    format!("{tex}.get_array_size()")
                }
                Dimension::D3 => format!("{tex}.get_depth({mip})"),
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
            return self.texture_result(result, resource, ty);
        }
        if let (Ld | LdUavTyped | LdMs, [coords, resource, tail @ ..]) = (opcode, src) {
            plain(resource)?;
            let uav = opcode == LdUavTyped;
            let tex = if uav {
                View::Uav(index(resource, Reg::Uav)?)
            } else {
                View::Resource(index(resource, Reg::Resource)?)
            };
            let access = if uav { Access::ReadWrite } else { Access::Read };
            let texture = self
                .textures
                .get_mut(&tex)
                .context("undeclared texture")?
                .use_as(access)?;
            ensure!(
                status.is_none() || texture.kind == Dimension::D2,
                "expected sparse 2D texture"
            );
            ensure!(
                !texture.kind.cube()
                    && (opcode == LdMs) == texture.kind.multisampled()
                    && tail.len() == usize::from(opcode == LdMs),
                "invalid load"
            );
            // D3D11.3 §§19.1.3.3, 22.4.6 and MSL §6.13 agree on bound textures.
            // Out-of-range loads zero present channels and preserve missing-channel defaults.
            let mut args = self.coordinates(coords, texture.kind, inst.tex_offsets)?;
            if let [sample] = tail {
                write!(args, ", {}", self.read(sample, &[0], Uint)?)?;
            } else if !uav && texture.kind != Dimension::Buffer {
                write!(args, ", {}", self.read(coords, &[3], Uint)?)?;
            }
            let read = self.texture_access(result, tex, "read", &args)?;
            let ty = texture.ty.vector(4);
            self.line(format_args!("const {ty} {name} = {read};"))?;
            return self.texture_result(result, resource, texture.ty);
        }
        bail!("invalid load operands")
    }
}
