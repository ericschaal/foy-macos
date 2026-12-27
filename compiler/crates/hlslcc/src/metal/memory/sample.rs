//! Sampling and gradient placement. A layer index selects a slice and never
//! contributes to the derivatives of the spatial coordinates.
use super::*;
use ir::texture::{Comparison, Sample as SampleOp, SampleOffset, Sampling};

impl Emitter {
    pub(super) fn sample(
        &mut self,
        result: TextureResult<'_>,
        opcode: Op,
        offset: Option<[i8; 3]>,
        src: &[Operand],
    ) -> Result<()> {
        use Op::*;
        let TextureResult { id, status, .. } = result;
        let (coords, args) = src.split_first().context("missing sample coordinates")?;
        // Programmable gathers insert a two-lane offset before the resource.
        let (opcode, programmable, args) = match opcode {
            Gather4Po | Gather4PoC => {
                ensure!(offset.is_none(), "multiple gather offsets");
                let (op, args) = args.split_first().context("missing gather offset")?;
                let xy = [self.uint(op, 0)?, self.uint(op, 1)?];
                (
                    if opcode == Gather4Po {
                        Gather4
                    } else {
                        Gather4C
                    },
                    Some(xy),
                    args,
                )
            }
            _ => (opcode, None, args),
        };
        let [resource, sampler, tail @ ..] = args else {
            bail!("missing sampling operand")
        };
        // A read-only texture sample using a direct interpolant can execute
        // before a divergent branch, where the whole quad has valid gradients.
        let divergent =
            matches!(opcode, Sample | SampleB) && status.is_none() && self.can_promote_gradient();
        let hoist = divergent && opcode == Sample && coords.reg_type == Reg::Input;
        ensure!(
            matches!(opcode, SampleL | SampleD | SampleCLz | Gather4 | Gather4C)
                || self.derivatives_allowed()
                || divergent,
            "implicit derivatives require uniform fragment flow"
        );
        plain(resource)?;
        plain(sampler)?;
        let slot = index(sampler, Reg::Sampler)?;
        let tex = View::Resource(index(resource, Reg::Resource)?);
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
        let layer = if matches!(texture.kind, Dimension::D2Array | Dimension::CubeArray) {
            Some(self.source(coords, &[dims as u8])?)
        } else {
            None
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
        let (tail, clamp) = if status.is_some() && matches!(opcode, Sample | SampleB | SampleD) {
            let (lod, rest) = tail.split_last().context("missing LOD clamp")?;
            (rest, Some(self.source(lod, &[0])?))
        } else {
            (tail, None)
        };
        let sampling = match (opcode, tail) {
            (Sample, []) if divergent && !hoist => {
                ensure!(
                    matches!(texture.kind, Dimension::D2 | Dimension::D3),
                    "unsupported texture for gradient motion"
                );
                let depth = self.promote_inputs(position.values().to_vec())?;
                self.branches[depth].outer.texture(TextureOp::Gradients {
                    id,
                    position: position.clone(),
                });
                Sampling::Hoisted
            }
            (Sample, []) => Sampling::Implicit,
            (SampleL, [lod]) => Sampling::Level(self.source(lod, &[0])?),
            (SampleB, [bias]) => Sampling::Bias(self.source(bias, &[0])?),
            (SampleD, [x, y]) => {
                ensure!(texture.kind.planar(), "expected 2D gradients");
                Sampling::Gradients(Box::new((
                    self.source(x, &[0, 1])?,
                    self.source(y, &[0, 1])?,
                )))
            }
            (SampleC | SampleCLz | Gather4C, [reference]) => {
                let reference = self.source(reference, &[0])?;
                let kind = match opcode {
                    Gather4C => {
                        ensure!(
                            sampler.components == Select::Scalar(0),
                            "expected depth gather"
                        );
                        Comparison::Gather
                    }
                    SampleCLz => Comparison::LevelZero,
                    _ => Comparison::Implicit,
                };
                Sampling::Compare(kind, reference)
            }
            (Gather4, []) => {
                ensure!(texture.kind.planar(), "expected 2D gather");
                let Select::Scalar(i) = sampler.components else {
                    bail!("missing gather channel")
                };
                Sampling::Gather(Some(i))
            }
            _ => bail!("invalid sampling operands"),
        };
        let offset = match (programmable, opcode, offset) {
            (Some(xy), _, _) => {
                ensure!(texture.kind.planar(), "expected 2D gather offset");
                Some(SampleOffset::Programmable(xy))
            }
            (_, Gather4, offset) => {
                let [x, y, z] = offset.unwrap_or_default();
                ensure!(z == 0, "invalid gather offset");
                Some(SampleOffset::Immediate([x, y]))
            }
            (_, _, None) => None,
            (_, _, Some([x, y, z])) => {
                ensure!(z == 0 && texture.kind.planar(), "invalid sample offset");
                Some(SampleOffset::Immediate([x, y]))
            }
        };
        let sample = Box::new(SampleOp {
            slot,
            position,
            layer,
            sampling,
            clamp,
            offset,
        });
        if matches!(opcode, SampleB | SampleL)
            && status.is_none()
            && self.stage == Stage::Fragment
            && !self.derivatives_allowed()
        {
            let mut inputs = Vec::new();
            sample.visit_inputs(|lanes| inputs.extend_from_slice(lanes));
            if opcode == SampleB {
                // Bias and explicit gradients cannot be combined. Issue the read
                // itself where every lane still contributes to implicit LOD.
                let depth = self.promote_inputs(inputs)?;
                self.promote.insert(Producer::Instruction(id), depth);
            } else {
                self.definitions.immutable_read(id, inputs);
            }
        }
        self.fetch(result, tex, Float, Fetch::Sample(sample), hoist)?;
        self.texture_result(result, resource, Float)
    }
}
