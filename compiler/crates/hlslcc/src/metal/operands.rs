//! Resolve DXBC operand lanes before updating register or table destinations.
use super::*;

impl Emitter {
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
        Ok((self.lane(address, 0)?, offset))
    }

    pub(super) fn lane(&mut self, op: &Operand, i: u8) -> Result<Lane> {
        let c = component(op, i)?;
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
                return self.indexed_lane(op, c);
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
            ty: Uint,
            base,
            component: Some(c),
        })
    }

    fn indexed_lane(&mut self, op: &Operand, c: u8) -> Result<Lane> {
        let (array, size, row, ty) = match (op.reg_type, op.indices.as_slice()) {
            (Reg::ImmConstBuffer, [row]) => {
                ensure!(!self.immediate.is_empty(), "undeclared immediate buffer");
                if let Imm32(i) = row {
                    let values = self
                        .immediate
                        .get(*i as usize)
                        .context("invalid immediate row")?;
                    return Ok(Lane::Literal(values[c as usize]));
                }
                (Array::Immediate, self.immediate.len() as u32, row, Uint)
            }
            (Reg::IndexableTemp, [Imm32(slot), row]) => {
                let table = self.tables.get(slot).context("undeclared table")?;
                ensure!(u32::from(c) < table.components, "invalid table component");
                let array = if table.mutable {
                    Array::MutableTable(*slot, table.version)
                } else {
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
                    Array::Table(*slot)
                };
                (array, table.rows.len() as u32, row, Uint)
            }
            (Reg::ConstantBuffer, [Imm32(slot), row]) => {
                let size = *self.constants.get(slot).context("undeclared cbuffer")?;
                let ty = self.constant_type();
                let layout = self.interface.unity.as_ref().map(|u| &u.layout);
                if let Imm32(i) = row {
                    ensure!(*i < size, "undeclared cbuffer row");
                    let (offset, lane) = layout
                        .and_then(|l| l.moves.get(&(*slot, *i, c)))
                        .map_or((*i, c), |&target| (target, 0));
                    return Ok(Lane::Value {
                        ty,
                        base: Base::Constant(*slot, offset),
                        component: Some(lane),
                    });
                }
                if let Some(layout) = layout {
                    ensure!(
                        !layout.moves.keys().any(|(s, _, _)| s == slot),
                        "dynamic indexing of relocated constants"
                    );
                }
                let array = layout
                    .and_then(|l| l.instances.get(slot))
                    .map_or(Array::Constant(*slot), |&(_, stride)| {
                        Array::Instance(*slot, stride)
                    });
                (array, size, row, ty)
            }
            _ => bail!("invalid indexed reference"),
        };
        let (lane, offset) = match row {
            Imm32(i) => {
                ensure!(*i < size, "invalid table index");
                (Lane::Literal(*i), 0)
            }
            Relative(_) | RelativePlusImm(..) => self.relative_index(row)?,
            _ => bail!("invalid row"),
        };
        let base = self.indexed_row(
            Row {
                array,
                lane,
                offset,
            },
            size,
            ty,
        );
        Ok(Lane::Value {
            ty,
            base,
            component: Some(c),
        })
    }

    pub(super) fn source(&mut self, op: &Operand, lanes: &[u8]) -> Result<Source> {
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

    pub(super) fn uint(&mut self, op: &Operand, lane: u8) -> Result<Lane> {
        let source = self.source(op, &[lane])?;
        let _ = source.display(Uint)?;
        Ok(source.lanes[0])
    }

    pub(super) fn uints(&mut self, value: &Operand, lanes: &[u8]) -> Result<Box<[Lane]>> {
        lanes.iter().map(|&i| self.uint(value, i)).collect()
    }

    pub(super) fn write(&mut self, dst: &Operand, lanes: &[u8], values: &[Lane]) -> Result<()> {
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

    pub(super) fn write_temp(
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

    pub(super) fn write_pair(
        &mut self,
        results: &mut [(&Operand, &[u8], Base, Type)],
    ) -> Result<()> {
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

    pub(super) fn result(
        &mut self,
        dst: &Operand,
        lanes: &[u8],
        base: Base,
        ty: Type,
    ) -> Result<()> {
        let width = lanes.len();
        let mut values = [Lane::Literal(0); 4];
        for (i, slot) in values.iter_mut().take(width).enumerate() {
            *slot = Lane::Value {
                base,
                ty,
                component: (width > 1).then_some(i as u8),
            };
        }
        self.write(dst, lanes, &values[..width])
    }
}
