//! Sampling and gradient placement. A layer index selects a slice and never
//! contributes to the derivatives of the spatial coordinates.
use super::*;
use crate::values::channel;

impl Emitter {
    // Hoist the coordinates' immutable dependencies, including bounds-checked
    // SRV reads and explicit-LOD samples. Leave the actual sample in its branch.
    fn gradients(&mut self, id: u32, inputs: &[Lane], uv: &mut String) -> Result<()> {
        let depth = self
            .branches
            .iter()
            .position(|b| !b.uniform)
            .context("no uniform dominator")?;
        let start = self.branches[depth].start;
        let dim = inputs.len();
        let mut work = inputs.to_vec();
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
                    self.definitions.extend_inputs(id, &mut work)?;
                }
                _ => bail!("gradient depends on unproven value"),
            }
        }
        self.branches[depth].outer.text(
            4 * (1 + depth + self.loops.len()),
            format_args!("const float{dim} dx{id} = dfdx({uv}), dy{id} = dfdy({uv});"),
        );
        write!(uv, ", gradient{dim}d(dx{id}, dy{id})")?;
        Ok(())
    }

    pub(super) fn sample(
        &mut self,
        result: TextureResult<'_>,
        opcode: Op,
        offset: Option<[i8; 3]>,
        src: &[Operand],
    ) -> Result<()> {
        use Op::*;
        let TextureResult { id, status, .. } = result;
        let name = format!("v{id}");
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
            status.is_none() || texture.kind == Dimension::D2,
            "expected sparse 2D texture"
        );
        ensure!(
            self.samplers.get(&slot) == Some(&compare)
                && texture.ty == Float
                && texture.kind != Dimension::Buffer,
            "expected compatible float texture and sampler"
        );
        let dims = if texture.kind.planar() { 2 } else { 3 };
        let position = self.source(coords, &[0, 1, 2][..dims])?;
        let mut uv = position.render(Float)?;
        let mut layer = None;
        if matches!(texture.kind, Dimension::D2Array | Dimension::CubeArray) {
            let index = self.source(coords, &[dims as u8])?;
            write!(
                uv,
                ", uint(clamp(rint({}), 0.0f, float({tex}.get_array_size() - 1u)))",
                index.render(Float)?
            )?;
            layer = Some(index.values()[0]);
        }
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
        let (tail, clamp) = if status.is_some() && matches!(opcode, Sample | SampleB | SampleD) {
            let (lod, rest) = tail.split_last().context("missing LOD clamp")?;
            (rest, Some(self.read(lod, &[0], Float)?))
        } else {
            (tail, None)
        };
        match (opcode, tail) {
            (Sample, []) if divergent && !hoist => {
                ensure!(
                    matches!(texture.kind, Dimension::D2 | Dimension::D3),
                    "unsupported texture for gradient motion"
                );
                self.gradients(id, position.values(), &mut uv)?;
            }
            (Sample | Gather4, []) => (),
            (SampleL, [lod]) => {
                let level = self.source(lod, &[0])?;
                write!(uv, ", level({})", level.render(Float)?)?;
                if status.is_none() && self.stage == Stage::Fragment && !self.derivatives_allowed()
                {
                    let mut inputs = position.values().to_vec();
                    inputs.extend(layer);
                    inputs.extend(level.values());
                    self.definitions.immutable_read(id, inputs);
                }
            }
            (SampleB, [bias]) => write!(uv, ", bias({})", self.read(bias, &[0], Float)?)?,
            (SampleD, [x, y]) => {
                ensure!(texture.kind.planar(), "expected 2D gradients");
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
                if let Some([x, y, z]) = offset {
                    ensure!(z == 0 && !texture.kind.cube(), "invalid compare offset");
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
                return self.texture_result(result, resource, Float);
            }
            _ => bail!("invalid sampling operands"),
        }
        if opcode == Gather4 {
            ensure!(texture.kind.planar(), "expected 2D gather");
            let Select::Scalar(i) = sampler.components else {
                bail!("missing gather channel")
            };
            let [x, y, z] = offset.unwrap_or_default();
            ensure!(z == 0, "invalid gather offset");
            let args = format!("s{slot}, {uv}, int2({x}, {y}), component::{}", channel(i));
            let gather = self.texture_access(result, &tex, "gather", &args)?;
            self.line(format_args!("const float4 {name} = {gather};"))?;
        } else {
            if let Some(min) = clamp {
                write!(uv, ", min_lod_clamp({min})")?;
            }
            if let Some([x, y, z]) = offset {
                ensure!(z == 0 && texture.kind.planar(), "invalid sample offset");
                write!(uv, ", int2({x}, {y})")?;
            }
            let sample = self.texture_access(result, &tex, "sample", &format!("s{slot}, {uv}"))?;
            let line = format_args!("const float4 {name} = {sample};");
            if hoist {
                let outer = &mut self.branches.first_mut().context("missing branch")?.outer;
                outer.text(4, line);
            } else {
                self.definition_line(id, line)?;
            }
        }
        self.texture_result(result, resource, Float)
    }
}
