//! Guard texture reads and structured views before issuing memory operations.
use super::*;
mod sample;
use ir::buffer::{Address, Atomic, Offset};
use ir::texture::{Coordinates, Fetch, Subresource, Texel, TextureOp};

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
        ImmAtomicAlloc | ImmAtomicConsume | ImmAtomicAnd | ImmAtomicOr | ImmAtomicXor
        | ImmAtomicCmpExch | ImmAtomicExch | ImmAtomicIAdd | ImmAtomicIMax | ImmAtomicIMin
        | ImmAtomicUMax | ImmAtomicUMin => Some(1),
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
    ) -> Result<Coordinates> {
        match kind {
            Dimension::Buffer => {
                ensure!(offset.is_none(), "offset on typed buffer");
                Ok(Coordinates::Buffer(self.uint(op, 0)?))
            }
            Dimension::D3 => Ok(Coordinates::D3 {
                xyz: [self.uint(op, 0)?, self.uint(op, 1)?, self.uint(op, 2)?],
                offset,
            }),
            Dimension::D2 | Dimension::D2Ms | Dimension::D2Array | Dimension::D2MsArray => {
                let xy = [self.uint(op, 0)?, self.uint(op, 1)?];
                let offset = match offset {
                    None => None,
                    Some([x, y, 0]) => Some([x, y]),
                    _ => bail!("invalid 2D texture offset"),
                };
                let layer = if matches!(kind, Dimension::D2Array | Dimension::D2MsArray) {
                    Some(self.uint(op, 2)?)
                } else {
                    None
                };
                Ok(Coordinates::D2 { xy, layer, offset })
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
        // Resolve the texel's table address before its index can be replaced by residency.
        self.write(dst, lanes, &values[..lanes.len()])?;
        if let Some(flag) = result.status {
            let Select::Mask(mask @ (1 | 2 | 4 | 8)) = flag.components else {
                bail!("expected a scalar texture status")
            };
            self.result(
                flag,
                channels(mask),
                Base::Named(id, Symbol::Residency),
                Uint,
            )?;
        }
        Ok(())
    }

    // Both destinations observe one texture operation. Residency is independent
    // of the returned color, including for a mapped black texel.
    fn fetch(
        &mut self,
        result: TextureResult<'_>,
        view: View,
        ty: Type,
        fetch: Fetch,
        hoist: bool,
    ) -> Result<()> {
        let id = result.id;
        let block = if hoist {
            &mut self.branches.first_mut().context("missing branch")?.outer
        } else {
            self.destination(Producer::Instruction(id))
        };
        block.texture(TextureOp::Read {
            id,
            view,
            texel: Texel::Vector(ty),
            fetch,
            sparse: result.status.is_some(),
        });
        Ok(())
    }

    pub(super) fn atomic(
        &mut self,
        id: u32,
        inst: &Instruction,
        target: usize,
        ops: &[Operand],
    ) -> Result<()> {
        use Op::*;
        if matches!(inst.opcode, ImmAtomicAlloc | ImmAtomicConsume) {
            let [dst, uav] = ops else {
                bail!("invalid counter operands")
            };
            let view = writable(uav)?;
            self.check_resource(inst, std::slice::from_ref(uav))?;
            ensure!(
                matches!(view, View::Uav(_))
                    && self.buffers.get(&view).is_some_and(|b| b.stride > 0)
                    && uav.components == Select::ZeroComponent
                    && inst.tex_offsets.is_none(),
                "expected a structured UAV counter"
            );
            self.body.buffer(BufferOp::Counter {
                id,
                view,
                consume: inst.opcode == ImmAtomicConsume,
            });
            return self.atomic_result(id, dst);
        }
        let Some([dst, address, value, tail @ ..]) = ops.get(target..) else {
            bail!("missing atomic operand")
        };
        let name = writable(dst)?;
        self.check_resource(inst, std::slice::from_ref(dst))?;
        ensure!(inst.tex_offsets.is_none(), "offset on atomic operation");
        let value = self.uint(value, 0)?;
        let op = match (inst.opcode, tail) {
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
        if let Some(texture) = self.textures.get_mut(&name) {
            ensure!(
                self.stage == Stage::Compute,
                "texture atomics require a compute shader"
            );
            let texture = texture.use_as(Access::ReadWrite)?;
            ensure!(
                match op {
                    Atomic::IMax | Atomic::IMin => texture.ty == Type::Int,
                    Atomic::UMax | Atomic::UMin => texture.ty == Uint,
                    Atomic::CompareExchange(_) => false,
                    _ => texture.ty != Float,
                },
                "unsupported texture atomic or format"
            );
            let coords = self.coordinates(address, texture.kind, None)?;
            self.body.texture(TextureOp::Atomic {
                view: name,
                ty: texture.ty,
                op,
                coords,
                value,
                result: (target == 1).then_some(id),
            });
        } else {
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
        }
        if target == 1 {
            self.atomic_result(id, &ops[0])?;
        }
        Ok(())
    }

    fn atomic_result(&mut self, id: u32, dst: &Operand) -> Result<()> {
        let Select::Mask(mask @ (1 | 2 | 4 | 8)) = dst.components else {
            bail!("invalid atomic result mask")
        };
        self.result(
            dst,
            channels(mask),
            Base::Result {
                id,
                uniform: false,
                width: 1,
            },
            Uint,
        )
    }

    fn structured_offset(
        &mut self,
        buffer: Buffer,
        offset: &Operand,
        count: u32,
    ) -> Result<Offset> {
        if offset.reg_type == Reg::Immediate32 {
            let start = buffer.word_offset(offset)?;
            ensure!(start + count <= buffer.stride / 4, "access crosses record");
            Ok(Offset::Words(start))
        } else {
            plain(offset)?;
            Offset::dynamic(buffer, self.uint(offset, 0)?, count)
        }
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
                let offset = self.structured_offset(buffer, offset, mask.count_ones())?;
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
                let coords = self.coordinates(coords, texture.kind, None)?;
                let value = self.source(value, &[0, 1, 2, 3])?;
                let _ = value.display(texture.ty)?;
                self.body.texture(TextureOp::Write {
                    view: name,
                    ty: texture.ty,
                    coords,
                    value,
                });
                Ok(())
            }
            _ => bail!("invalid store operands"),
        }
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
                address: Address {
                    view,
                    buffer,
                    index,
                    offset: Offset::Raw,
                },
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
            let fields: Box<[u32]> = lanes
                .iter()
                .map(|&i| component(resource, i).map(u32::from))
                .collect::<Result<_>>()?;
            let count = fields.iter().max().context("missing load component")? + 1;
            let input = self.uint(record, 0)?;
            let offset = self.structured_offset(buf, offset, count)?;
            let mut uniform = key.read_only() && input.uniform();
            if let Offset::Bytes { value, .. } = offset {
                uniform &= value.uniform();
            }
            // Share the bounds check and the record across loads of its fields.
            let row = if self.reads_records(key, buf) {
                let register = index(resource, Reg::Resource)?;
                let address = Row {
                    array: Array::Record(register),
                    offset: 0,
                    lane: input,
                };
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
                    let scoped = !self.branches.is_empty() || !self.loops.is_empty();
                    self.available.remember(address, row, scoped);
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
                let mut inputs = vec![input];
                if let Offset::Bytes { value, .. } = offset {
                    inputs.push(value);
                }
                self.definitions.immutable_read(id, inputs);
            }
            self.destination(Producer::Instruction(id))
                .buffer(BufferOp::Load {
                    id,
                    address: Address {
                        view: key,
                        buffer: buf,
                        index: input,
                        offset,
                    },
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
            let view = if resource.reg_type == Reg::Rasterizer {
                ensure!(
                    self.stage == Stage::Fragment && resource.indices.is_empty(),
                    "invalid rasterizer query"
                );
                None
            } else {
                let tex = View::Resource(index(resource, Reg::Resource)?);
                ensure!(
                    self.textures
                        .get(&tex)
                        .is_some_and(|t| t.kind.multisampled()),
                    "expected multisample resource"
                );
                Some(tex)
            };
            let ty = if inst.resinfo_return_type == Some(1) {
                Uint
            } else {
                Float
            };
            self.body.texture(TextureOp::SampleCount { id, view, ty });
            return self.texture_result(result, resource, ty);
        }
        if let (Resinfo, [level, resource]) = (opcode, src) {
            let tex = view(resource)?;
            let texture = *self.textures.get(&tex).context("undeclared texture")?;
            ensure!(texture.kind != Dimension::Buffer, "resinfo on buffer");
            let level = self.uint(level, 0)?;
            let ty = match inst.resinfo_return_type {
                Some(0) => Float,
                Some(2) => Uint,
                _ => bail!("unsupported resinfo return mode"),
            };
            self.body.texture(TextureOp::Dimensions {
                id,
                view: tex,
                kind: texture.kind,
                ty,
                level,
            });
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
            let position = self.coordinates(coords, texture.kind, inst.tex_offsets)?;
            let sub = if let [sample] = tail {
                Subresource::Sample(self.uint(sample, 0)?)
            } else if !uav && texture.kind != Dimension::Buffer {
                Subresource::Mip(self.uint(coords, 3)?)
            } else {
                Subresource::Base
            };
            self.fetch(result, tex, texture.ty, Fetch::Load(position, sub), false)?;
            return self.texture_result(result, resource, texture.ty);
        }
        bail!("invalid load operands")
    }
}
