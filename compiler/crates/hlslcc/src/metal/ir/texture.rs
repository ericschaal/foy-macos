//! Spatial coordinates, array slices and subresources are distinct operands.
//! A sparse operation returns both the residency bit and the texel in one read.
use super::*;
use crate::values::{channel, operand};

#[derive(Clone)]
pub(in crate::metal) enum Coordinates {
    Buffer(Lane),
    D2 {
        xy: [Lane; 2],
        layer: Option<Lane>,
        offset: Option<[i8; 2]>,
    },
    D3 {
        xyz: [Lane; 3],
        offset: Option<[i8; 3]>,
    },
    MaskedGrid(Predicate),
}

impl std::fmt::Display for Coordinates {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Buffer(i) => write!(out, "{}", operand(&[*i], Uint)),
            Self::D2 { xy, layer, offset } => {
                let position = operand(xy, Uint);
                if let Some([x, y]) = offset {
                    write!(out, "({position} + uint2(int2({x}, {y})))")?;
                } else {
                    write!(out, "{position}")?;
                }
                if let Some(index) = layer {
                    write!(out, ", {}", operand(&[*index], Uint))?;
                }
                Ok(())
            }
            Self::D3 { xyz, offset } => {
                let position = operand(xyz, Uint);
                match offset {
                    Some([x, y, z]) => write!(out, "({position} + uint3(int3({x}, {y}, {z})))"),
                    None => write!(out, "{position}"),
                }
            }
            Self::MaskedGrid(test) => {
                write!(out, "uint3({test} ? tid.x : 0xffffffffu, tid.y, tid.z)")
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::metal) enum Subresource {
    Base,
    Mip(Lane),
    Sample(Lane),
}

#[derive(Clone, Copy)]
pub(in crate::metal) enum Comparison {
    Implicit,
    LevelZero,
    Gather,
}

#[derive(Clone)]
pub(in crate::metal) enum Sampling {
    Implicit,
    Level(Source),
    Bias(Source),
    Gradients(Box<(Source, Source)>),
    Hoisted,
    Compare(Comparison, Source),
    Gather(Option<u8>), // Depth gathers have no component selector.
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::metal) enum SampleOffset {
    Immediate([i8; 2]),
    Programmable([Lane; 2]),
}

#[derive(Clone)]
pub(in crate::metal) struct Sample {
    pub slot: u32,
    pub position: Source,
    pub layer: Option<Source>,
    pub sampling: Sampling,
    pub clamp: Option<Source>,
    pub offset: Option<SampleOffset>,
}

impl Sample {
    fn render(&self, out: &mut String, id: u32, tex: View) -> Result<()> {
        let method = match self.sampling {
            Sampling::Gather(_) => "gather",
            Sampling::Compare(Comparison::Gather, _) => "gather_compare",
            Sampling::Compare(..) => "sample_compare",
            _ => "sample",
        };
        write!(
            out,
            "{method}(s{}, {}",
            self.slot,
            self.position.display(Float)?
        )?;
        if let Some(SampleOffset::Programmable(xy)) = self.offset {
            // DXBC sign-extends six bits. Metal offsets allow only -8..7.
            // A gather always addresses the base level, including on array views.
            write!(
                out,
                " + float2(extract_bits({}, 0u, 6u)) / float2({tex}.get_width(), {tex}.get_height())",
                operand(&xy, Type::Int)
            )?;
        }
        if let Some(layer) = &self.layer {
            write!(
                out,
                ", uint(clamp(rint({}), 0.0f, float({tex}.get_array_size() - 1u)))",
                layer.display(Float)?
            )?;
        }
        match &self.sampling {
            Sampling::Implicit | Sampling::Gather(_) => (),
            Sampling::Level(lod) => write!(out, ", level({})", lod.display(Float)?)?,
            Sampling::Bias(bias) => write!(out, ", bias({})", bias.display(Float)?)?,
            Sampling::Gradients(pair) => write!(
                out,
                ", gradient2d({}, {})",
                pair.0.display(Float)?,
                pair.1.display(Float)?
            )?,
            Sampling::Hoisted => write!(out, ", gradient{}d(dx{id}, dy{id})", self.position.size)?,
            Sampling::Compare(kind, reference) => {
                write!(out, ", {}", reference.display(Float)?)?;
                if matches!(kind, Comparison::LevelZero) {
                    out.push_str(", level(0.0f)");
                }
            }
        }
        if let Some(min) = &self.clamp {
            write!(out, ", min_lod_clamp({})", min.display(Float)?)?;
        }
        match self.offset {
            Some(SampleOffset::Immediate([x, y])) => write!(out, ", int2({x}, {y})")?,
            Some(SampleOffset::Programmable(_)) => out.push_str(", int2(0)"),
            None => (),
        }
        if let Sampling::Gather(Some(i)) = self.sampling {
            write!(out, ", component::{}", channel(i))?;
        }
        out.push(')');
        Ok(())
    }
}

#[derive(Clone)]
pub(in crate::metal) enum Fetch {
    Load(Coordinates, Subresource),
    Sample(Box<Sample>),
}

#[derive(Clone, Copy)]
pub(in crate::metal) enum Texel {
    Vector(Type),
    Depth,
}

// A split quad saves a whole texel per early hit. The final step must
// sample unconditionally before selecting between the two results.
#[derive(Clone, Copy)]
pub(in crate::metal) enum ReadResult {
    Value,
    Assign,
    Sparse,
    SaveHit(u32),
    ResolveHit,
}

#[derive(Clone)]
pub(in crate::metal) enum TextureOp {
    Gradients {
        id: u32,
        position: Source,
    },
    Read {
        id: u32,
        view: View,
        texel: Texel,
        fetch: Fetch,
        result: ReadResult,
    },
    ReuseLayer {
        id: u32,
        view: View,
        sample: Box<Sample>,
        layers: [Lane; 2],
        previous: [Lane; 4],
    },
    Write {
        view: View,
        ty: Type,
        coords: Coordinates,
        value: Source,
    },
    Atomic {
        view: View,
        ty: Type,
        op: buffer::Atomic,
        coords: Coordinates,
        value: Lane,
        result: Option<u32>,
    },
    SampleCount {
        id: u32,
        view: Option<u32>,
        nullable: bool,
        ty: Type,
    },
    SamplePosition {
        id: u32,
        view: Option<u32>,
        nullable: bool,
        index: Lane,
    },
    Dimensions {
        id: u32,
        view: View,
        nullable: bool,
        ty: Type,
        kind: Dimension,
        level: Lane,
    },
}

impl TextureOp {
    pub(super) fn render(&self, out: &mut String, indent: usize) -> Result<()> {
        match *self {
            Self::Gradients { id, ref position } => {
                let uv = position.display(Float)?;
                write!(
                    out,
                    "const float{} dx{id} = dfdx({uv}), dy{id} = dfdy({uv});",
                    position.size
                )?;
            }
            Self::ReuseLayer {
                id,
                view,
                ref sample,
                layers: [a, b],
                ref previous,
            } => {
                write!(
                    out,
                    "const float4 v{id} = {} != {} ? {view}.",
                    operand(&[a], Uint),
                    operand(&[b], Uint)
                )?;
                sample.render(out, id, view)?;
                write!(out, " : {};", operand(previous, Float))?;
            }
            Self::Read {
                id,
                view,
                texel,
                ref fetch,
                result,
            } => {
                let ty = match texel {
                    Texel::Vector(ty) => ty.vector(4),
                    Texel::Depth => "float4",
                };
                let depth = matches!(texel, Texel::Depth);
                let compare = matches!(fetch, Fetch::Sample(sample) if matches!(sample.sampling, Sampling::Compare(..)));
                if matches!(result, ReadResult::Sparse) {
                    write!(out, "const auto access{id} = {view}.sparse_")?;
                } else {
                    match result {
                        ReadResult::Assign => write!(out, "v{id} = ")?,
                        ReadResult::ResolveHit => write!(out, "const {ty} raw{id} = ")?,
                        _ => write!(out, "const {ty} v{id} = ")?,
                    }
                    if compare || depth {
                        out.push_str("float4(");
                    }
                    write!(out, "{view}.")?;
                }
                match fetch {
                    Fetch::Load(coords, sub) => {
                        write!(out, "read({coords}")?;
                        if let Subresource::Mip(value) | Subresource::Sample(value) = sub {
                            write!(out, ", {}", operand(&[*value], Uint))?;
                        }
                        out.push(')');
                    }
                    Fetch::Sample(sample) => sample.render(out, id, view)?,
                }
                if matches!(result, ReadResult::Sparse) {
                    write!(
                        out,
                        ";\n{:indent$}const uint mapped{id} = 0u - uint(access{id}.resident());",
                        ""
                    )?;
                    write!(out, "\n{:indent$}const {ty} v{id} = ", "")?;
                    if depth {
                        out.push_str("float4(");
                    }
                    write!(out, "access{id}.value()")?;
                }
                if depth {
                    out.push_str(", 0.0f, 0.0f, 1.0f)");
                } else if compare {
                    out.push(')');
                }
                out.push(';');
                match result {
                    ReadResult::SaveHit(hit) => write!(
                        out,
                        "\n{:indent$}early{id} = hit{hit} ? v{id} : early{id};",
                        ""
                    )?,
                    ReadResult::ResolveHit => write!(
                        out,
                        "\n{:indent$}const {ty} v{id} = hasEarly ? early{id} : raw{id};",
                        ""
                    )?,
                    ReadResult::Value | ReadResult::Assign | ReadResult::Sparse => (),
                }
            }
            Self::Write {
                view,
                ty,
                ref coords,
                ref value,
            } => {
                write!(out, "{view}.write({}, {coords});", value.display(ty)?)?;
            }
            Self::Atomic {
                view,
                ty,
                op,
                ref coords,
                value,
                result,
            } => {
                if let Some(id) = result {
                    write!(out, "const uint v{id} = as_type<uint>(")?;
                }
                write!(
                    out,
                    "{view}.atomic_{}({coords}, {}({}))",
                    op.method()?,
                    ty.vector(4),
                    operand(&[value], ty)
                )?;
                if result.is_some() {
                    out.push_str(".x)");
                }
                out.push(';');
            }
            Self::SampleCount {
                id,
                view,
                nullable,
                ty,
            } => {
                let v = ty.vector(4);
                write!(out, "const {v} v{id} = {v}(")?;
                if let Some(tex) = view {
                    if nullable {
                        write!(out, "is_null_texture(t{tex}) ? 0u : ")?;
                    }
                    write!(out, "t{tex}.")?;
                }
                out.push_str("get_num_samples(), 0, 0, 0);");
            }
            Self::SamplePosition {
                id,
                view,
                nullable,
                index,
            } => {
                let i = operand(std::slice::from_ref(&index), Uint);
                write!(out, "const float4 v{id} = ")?;
                if let Some(reg) = view {
                    let positions = crate::Resource::SamplePositions(reg);
                    if nullable {
                        write!(out, "!is_null_texture(t{reg}) && ")?;
                    }
                    write!(
                        out,
                        "{i} < t{reg}.get_num_samples() ? float4({positions}[{i}]"
                    )?;
                } else {
                    write!(
                        out,
                        "{i} < get_num_samples() ? float4(get_sample_position({i})"
                    )?;
                }
                out.push_str(" - 0.5f, 0.0f, 0.0f) : float4(0.0f);");
            }
            Self::Dimensions {
                id,
                view,
                nullable,
                ty,
                kind,
                level,
            } => {
                let level = expression(&[level], Uint);
                let (levels, mip) = if kind.multisampled() || !view.read_only() {
                    ("1u".to_owned(), "")
                } else {
                    (format!("{view}.get_num_mip_levels()"), level.as_str())
                };
                let z = match kind {
                    Dimension::D2Array | Dimension::CubeArray | Dimension::D2MsArray => {
                        format!("{view}.get_array_size()")
                    }
                    Dimension::D3 => format!("{view}.get_depth({mip})"),
                    _ => "0u".to_owned(),
                };
                // Metal does not define member calls on a null texture (MSL §6.13).
                let vector = ty.vector(4);
                write!(out, "const {vector} v{id} = ")?;
                if nullable {
                    write!(out, "is_null_texture({view}) ? {vector}(0) : ")?;
                }
                if ty == Float {
                    out.push_str("float4(");
                }
                write!(
                    out,
                    "uint4({level} < {levels} ? uint3({view}.get_width({mip}), {view}.get_height({mip}), {z}) : uint3(0u), {levels})"
                )?;
                if ty == Float {
                    out.push(')');
                }
                out.push(';');
            }
        }
        Ok(())
    }
}

impl Statement {
    pub(super) fn resource_sample(&self) -> Option<(u32, View, Texel, &Sample)> {
        let Statement::Texture(op) = self else {
            return None;
        };
        let TextureOp::Read {
            id,
            view: view @ View::Resource(_),
            texel,
            fetch: Fetch::Sample(sample),
            result: ReadResult::Value,
        } = op.as_ref()
        else {
            return None;
        };
        Some((*id, *view, *texel, sample))
    }

    pub(super) fn explicit_read(&self) -> Option<(u32, View, &Sample)> {
        let (id, view, Texel::Vector(Float), sample) = self.resource_sample()? else {
            return None;
        };
        (matches!(sample.sampling, Sampling::Level(_)) && sample.clamp.is_none())
            .then_some((id, view, sample))
    }

    pub(super) fn simple_sample_id(&self) -> Option<u32> {
        let (id, _, _, sample) = self.resource_sample()?;
        matches!(sample.sampling, Sampling::Implicit | Sampling::Level(_)).then_some(id)
    }
}

impl Block {
    // At material boundaries, several projections of a texture array can
    // select the same layer. Keep the comparison local to each fragment.
    pub(super) fn reuse_array_samples(&mut self, folded: bool) {
        let mut available = BTreeMap::new();
        let mut hits = BTreeMap::new();
        for (i, statement) in self.0.iter().enumerate() {
            if matches!(statement, Statement::Define { .. }) {
                continue;
            }
            let Some((id, view, Texel::Vector(Float), sample)) = statement.resource_sample() else {
                available.clear();
                continue;
            };
            // Only explicit levels are independent of neighboring fragments.
            let (Sampling::Level(lod), Some(layer)) = (&sample.sampling, &sample.layer) else {
                continue;
            };
            if layer.abs || layer.negate || sample.clamp.is_some() {
                continue;
            }
            let key = (view, sample.slot, &sample.position, lod, sample.offset);
            // After blend folding, retaining several projections changed fast-math rounding on M5 Pro.
            if folded && !available.contains_key(&key) {
                available.clear();
            }
            let b = layer.lanes[0];
            let first = available.entry(key).or_insert((i, id, b));
            let (at, original, a) = *first;
            // Extending float4 lifetimes past 16 statements slowed down
            // several multi-target terrain shaders on the M5 Pro.
            if i - at > 16 {
                *first = (i, id, b);
            } else if a != b && !matches!((a, b), (Lane::Literal(_), Lane::Literal(_))) {
                let base = Base::Result {
                    id: original,
                    uniform: false,
                    width: 4,
                };
                let reuse = TextureOp::ReuseLayer {
                    id,
                    view,
                    sample: Box::new(sample.clone()),
                    layers: [a, b],
                    previous: [0, 1, 2, 3].map(|c| Lane::Value {
                        base,
                        component: Some(c),
                        ty: Float,
                    }),
                };
                hits.entry((a, b)).or_insert_with(Vec::new).push((i, reuse));
            }
        }
        // Keep only the most reused base layer to limit live texels. A
        // comparison must save at least three reads to amortize the branch.
        let Some((&(base, _), _)) = hits
            .iter()
            .max_by_key(|(_, uses)| (uses.len(), std::cmp::Reverse(uses[0].0)))
        else {
            return;
        };
        for ((a, _), uses) in hits {
            if a != base || uses.len() < 3 {
                continue;
            }
            for (i, reuse) in uses {
                self.0[i] = Statement::Texture(Box::new(reuse));
            }
        }
    }

    // A comparison can follow an ordinary read of the same view. Only
    // resolve the scalar result after every use of the binding is known.
    pub(in crate::metal) fn resolve_depth_reads(
        &mut self,
        textures: &BTreeMap<View, Texture>,
    ) -> Result<()> {
        for s in &mut self.0 {
            for block in s.children_mut() {
                block.resolve_depth_reads(textures)?;
            }
            let Statement::Texture(op) = s else { continue };
            let TextureOp::Read {
                view, texel, fetch, ..
            } = op.as_mut()
            else {
                continue;
            };
            if textures.get(view).context("undeclared texture")?.access != Some(Access::Compare) {
                continue;
            }
            if let Fetch::Sample(sample) = fetch {
                match &mut sample.sampling {
                    Sampling::Compare(..) => continue,
                    Sampling::Gather(channel) => {
                        ensure!(
                            channel.is_none_or(|c| c == 0),
                            "expected red channel for depth gather"
                        );
                        *channel = None;
                        continue;
                    }
                    _ => (),
                }
            }
            *texel = Texel::Depth;
        }
        Ok(())
    }

    // MSL §6.13 ignores out-of-bounds texture writes. Predicate just the
    // destination of a short pointwise arm. Every speculative read is a
    // bound SRV load at mip zero with defined out-of-bounds results.
    pub(in crate::metal) fn predicate_volume_store(&mut self) {
        let Some(Statement::Flow(flow)) = self.0.last_mut() else {
            return;
        };
        let Flow::If(test, body, None) = flow.as_mut() else {
            return;
        };
        if !matches!(*test, Predicate::Test(value, _) if !value.uniform()) {
            return;
        };
        let Some((Statement::Texture(store), work)) = body.0.split_last_mut() else {
            return;
        };
        let TextureOp::Write { coords, .. } = store.as_mut() else {
            return;
        };
        let mut reads = 0;
        for s in work.iter() {
            match s {
                Statement::Texture(t)
                    if matches!(
                        t.as_ref(),
                        TextureOp::Read {
                            view: View::Resource(_),
                            fetch: Fetch::Load(_, Subresource::Mip(Lane::Literal(0))),
                            ..
                        }
                    ) =>
                {
                    reads += 1;
                }
                Statement::Define {
                    ty: Float,
                    rhs: Expression::Arithmetic { key, .. },
                    ..
                } if matches!(key.opcode, Op::Add | Op::Mul | Op::Mad) => (),
                _ => return,
            }
        }
        // Budget for two inputs and a lerp, including separate multiply and add.
        if (1..=2).contains(&reads) && work.len() - reads <= 3 {
            *coords = Coordinates::MaskedGrid(test.clone());
            let arm = std::mem::take(&mut body.0);
            self.0.pop();
            self.0.extend(arm);
        }
    }

    // The host can regroup independent texels without remapping IDs in the
    // kernel. Reject every group-sensitive operation, including barriers.
    pub(in crate::metal) fn pointwise_volume(&self) -> bool {
        let grid = std::array::from_fn(|i| Lane::Value {
            base: Base::Thread(Symbol::GridId),
            component: Some(i as u8),
            ty: Uint,
        });
        self.0.iter().all(|statement| match statement {
            Statement::Define { .. } | Statement::Pair(..) => true,
            Statement::Flow(flow) => match flow.as_ref() {
                Flow::If(_, yes, no) => {
                    yes.pointwise_volume() && no.as_ref().is_none_or(Block::pointwise_volume)
                }
                Flow::Return { .. } => true,
                _ => false,
            },
            Statement::Texture(op) => match op.as_ref() {
                TextureOp::Read {
                    fetch: Fetch::Load(Coordinates::D3 { xyz, offset: None }, Subresource::Mip(_)),
                    result: ReadResult::Value,
                    ..
                }
                | TextureOp::Write {
                    coords: Coordinates::D3 { xyz, offset: None },
                    ..
                } => *xyz == grid,
                _ => false,
            },
            _ => false,
        })
    }
}
