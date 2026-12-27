//! Shade once after all rays in a quad finish. At an earlier hit, sample
//! with that step's coordinates for all four pixels and save only hit pixels.
//! At the last step, sample first, then select each pixel's saved texels.
use super::*;
use texture::{ReadResult, Sampling, Texel};

type Export = (u32, Type, usize);

#[derive(Clone)]
pub(in crate::metal::ir) struct Deferred {
    pub(in crate::metal::ir) capture: Block,
    samples: Vec<(u32, Type)>,
    carry: Vec<Export>,
}

#[derive(Default)]
struct Inputs {
    coordinates: BTreeSet<u32>,
    shading: BTreeSet<u32>,
    samples: Vec<(u32, Type)>,
}

fn read(s: &Statement, values: &mut BTreeSet<u32>) {
    s.visit_inputs(|lanes| values.extend(lanes.iter().copied().filter_map(Lane::result_id)));
}

impl Inputs {
    // Trace backwards through arithmetic. If any implicit read needs a
    // previous texel or a blend result, keep the ordinary per-hit schedule.
    fn trace(&mut self, block: &Block) -> Option<()> {
        for s in block.0.iter().rev() {
            match s {
                Statement::Texture(_) => {
                    let (id, _, texel, sample) = s.resource_sample()?;
                    if !matches!(sample.sampling, Sampling::Implicit)
                        || self.coordinates.contains(&id)
                    {
                        return None;
                    }
                    let ty = match texel {
                        Texel::Vector(ty) => ty,
                        Texel::Depth => Float,
                    };
                    self.samples.push((id, ty));
                    read(s, &mut self.coordinates);
                }
                Statement::Define { id, .. } if s.pure_arithmetic() => {
                    if self.coordinates.contains(id) {
                        read(s, &mut self.coordinates);
                    }
                    if self.shading.contains(id) {
                        read(s, &mut self.shading);
                    }
                }
                Statement::Flow(f) => {
                    match f.as_ref() {
                        Flow::Blend { id, body, .. } if !self.coordinates.contains(id) => {
                            self.trace(body)?
                        }
                        Flow::Assign { .. } | Flow::Set { .. } => (),
                        _ => return None,
                    }
                    read(s, &mut self.shading);
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn split(&self, block: &mut Block, hit: u32, capture: &mut Block) {
        for s in &mut block.0 {
            match s {
                Statement::Texture(op) => {
                    let mut saved = op.clone();
                    if let (
                        TextureOp::Read { result: early, .. },
                        TextureOp::Read { result: late, .. },
                    ) = (saved.as_mut(), op.as_mut())
                    {
                        *early = ReadResult::SaveHit(hit);
                        *late = ReadResult::ResolveHit;
                        capture.0.push(Statement::Texture(saved));
                    }
                }
                Statement::Define { id, .. } if self.coordinates.contains(id) => {
                    capture.0.push(s.clone())
                }
                Statement::Flow(f) => {
                    if let Flow::Blend { body, .. } = f.as_mut() {
                        // guard_blend introduced this optional skip for pure reads.
                        // Only fetch their texels here. Evaluate the blend once below.
                        self.split(body, hit, capture);
                    }
                }
                _ => (),
            }
        }
    }
}

impl Deferred {
    pub(super) fn plan(shade: &mut Block, exports: &[Export], hit: u32) -> Option<Self> {
        let mut inputs = Inputs::default();
        inputs.trace(shade)?;
        if inputs.samples.len() < 2 {
            return None;
        }

        let mut carry = Vec::new();
        for &(id, ty, width) in exports {
            if inputs.shading.contains(&id) {
                // A step value used for coordinates must stay at the last
                // step, even for retired lanes contributing to derivatives.
                if inputs.coordinates.contains(&id) {
                    return None;
                }
                carry.push((id, ty, width));
            }
        }
        let mut capture = Block::default();
        inputs.split(shade, hit, &mut capture);
        Some(Self {
            capture,
            samples: inputs.samples,
            carry,
        })
    }
}

impl March {
    fn advance(&self, out: &mut String, indent: usize) -> Result<()> {
        let (a, h) = (self.active, self.hit);
        let pad = " ".repeat(indent);
        writeln!(out, "{pad}{{")?;
        self.sample_step(out, indent + 4)?;
        writeln!(
            out,
            "{pad}    active{a} = active{a} & !hit{h} & inRange;\n{pad}}}"
        )?;
        Ok(())
    }

    pub(super) fn render_deferred(
        &self,
        plan: &Deferred,
        out: &mut String,
        indent: usize,
    ) -> Result<()> {
        let (a, h) = (self.active, self.hit);
        let pad = " ".repeat(indent);

        // Empty quads can retire. The first hit hands all remaining quads
        // to the next phase, including those still searching for a hit.
        self.advance(out, indent)?;
        writeln!(out, "{pad}bool groupHit = simd_any(hit{h});")?;
        writeln!(out, "{pad}if (!groupHit & quad_any(active{a})) {{")?;
        writeln!(out, "{pad}    while (true) {{")?;
        self.advance(out, indent + 8)?;
        writeln!(out, "{pad}        groupHit = simd_any(hit{h});")?;
        writeln!(
            out,
            "{pad}        if (groupHit | !quad_any(active{a})) break;"
        )?;
        writeln!(out, "{pad}    }}\n{pad}}}")?;
        writeln!(out, "{pad}if (groupHit) {{")?;
        writeln!(out, "{pad}    bool everHit = hit{h};")?;
        for &(id, ty) in &plan.samples {
            let v = ty.vector(4);
            writeln!(out, "{pad}    {v} early{id} = {v}(0);")?;
        }
        writeln!(out, "{pad}    if (quad_any(active{a})) {{")?;
        for &(id, ty, width) in &plan.carry {
            writeln!(out, "{pad}        {} keep{id} = v{id};", ty.vector(width))?;
        }
        writeln!(
            out,
            "{pad}        do {{\n{pad}            if (quad_any(hit{h})) {{"
        )?;
        plan.capture.render_at(out, indent + 16)?;
        writeln!(out, "{pad}            }}")?;
        self.advance(out, indent + 12)?;
        for &(id, _, _) in &plan.carry {
            writeln!(
                out,
                "{pad}            keep{id} = hit{h} ? v{id} : keep{id};"
            )?;
        }
        writeln!(out, "{pad}            everHit |= hit{h};")?;
        writeln!(out, "{pad}        }} while (quad_any(active{a}));")?;
        for &(id, _, _) in &plan.carry {
            writeln!(out, "{pad}        v{id} = keep{id};")?;
        }
        writeln!(out, "{pad}    }}")?;
        writeln!(out, "{pad}    const bool hasEarly = everHit & !hit{h};")?;
        writeln!(out, "{pad}    hit{h} = everHit;")?;
        self.shade.render_at(out, indent + 4)?;
        writeln!(out, "{pad}}}")?;
        Ok(())
    }
}
