//! Structured Metal statements. Formatting happens after the final rewrite.
mod array;
mod blend;
mod bounds;
mod branch;
pub(super) mod buffer;
mod flow;
mod inputs;
mod march;
mod normal;
pub(super) use flow::{DiscardMode, Flow, Header, Mask, Predicate, ReturnValue};
mod optimize;
mod pair;
pub(super) use pair::Pair;
pub(super) mod ranges;
mod schedule;
mod specialize;
pub(super) mod texture;
mod transform;
mod vertex;
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BinaryFn {
    BoundedRatio,
    UniformRatio,
    BlendRatio,
    OrderedAdd,
}

#[derive(Clone)]
pub(super) enum Expression {
    Arithmetic {
        key: Rc<ValueKey>,
        in_loop: bool,
    },
    Binary {
        key: Rc<ValueKey>,
        function: BinaryFn,
    },
    Ordered(Rc<Source>),
    NormalScale(Lane),
    Clamped(Rc<(Source, Source)>),
    Select(Rc<lookup::Selection>),
}

impl Expression {
    fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        match self {
            Self::Arithmetic { key, .. } | Self::Binary { key, .. } => {
                for arg in &key.args {
                    visit(arg.values());
                }
            }
            Self::Ordered(value) => visit(value.values()),
            Self::NormalScale(length) => visit(std::slice::from_ref(length)),
            Self::Clamped(cast) => visit(cast.0.values()),
            Self::Select(select) => {
                for &(x, _) in select.tests.iter().flatten() {
                    visit(&[x]);
                }
            }
        }
    }

    fn render(&self, out: &mut String) -> Result<()> {
        match self {
            Self::Arithmetic { key, .. } | Self::Binary { key, .. } => {
                let width = usize::from(key.width);
                let op = key.opcode;
                let ty = Float.vector(width);
                let cast = key.saturate
                    && op == Op::Movc
                    && key.args[1..].iter().all(|arg| !arg.abs && !arg.negate);
                if key.saturate {
                    write!(out, "fmin({ty}(1.0f), fmax({ty}(0.0f), ")?;
                }
                if cast {
                    write!(out, "as_type<{ty}>(")?;
                }
                if let Self::Binary { function, .. } = self {
                    let function = match function {
                        BinaryFn::BoundedRatio => "refinedRatio<true>",
                        BinaryFn::UniformRatio => "refinedRatio<false>",
                        BinaryFn::BlendRatio => "blendRatio",
                        BinaryFn::OrderedAdd => "orderedAdd",
                    };
                    write!(
                        out,
                        "{function}({}, {})",
                        key.args[0].display(Float)?,
                        key.args[1].display(Float)?
                    )?;
                } else {
                    arithmetic(op, &key.args, width, key.fused_mad, Some(out))?;
                }
                if cast {
                    out.push(')');
                }
                if key.saturate {
                    out.push_str("))");
                }
            }
            Self::Ordered(value) => {
                // Fast math may assume every float is ordered. Test the magnitude bits
                // so both infinities pass and all NaN payloads fail.
                let ty = Uint.vector(value.values().len());
                write!(
                    out,
                    "0u - {ty}(({} & 0x7fffffffu) <= 0x7f800000u)",
                    value.display(Uint)?
                )?;
            }
            Self::NormalScale(length) => {
                let d = crate::values::operand(std::slice::from_ref(length), Float);
                write!(out, "rsqrt({d} == 0.0f ? 1.0f : {d})")?;
            }
            Self::Clamped(cast) => {
                let (src, cap) = cast.as_ref();
                let width = src.values().len();
                let mut limits = cap.lanes;
                for lane in &mut limits[..width] {
                    if let Lane::Literal(n) = lane {
                        *n = (*n as f32).to_bits();
                    }
                }
                write!(
                    out,
                    "{}(fmin(fmax({}, {}(0.0f)), {}))",
                    Uint.vector(width),
                    src.display(Float)?,
                    Float.vector(width),
                    crate::values::operand(&limits[..width], Float)
                )?;
            }
            Self::Select(select) => select.render(out)?,
        }
        Ok(())
    }
}

// The original definition survives scope exits. Reusing an expression at a
// new instruction is a separate, stricter question handled by value numbering.
#[derive(Clone)]
enum Definition {
    Pure(Expression),
    Read(Vec<Lane>),
}

#[derive(Default)]
pub(super) struct Definitions(Vec<Option<Definition>>);

impl Definitions {
    pub(super) fn new(count: usize) -> Self {
        Self(vec![None; count])
    }

    pub(super) fn define(&mut self, id: u32, expr: &Expression) {
        self.0[id as usize] = Some(Definition::Pure(expr.clone()));
    }

    pub(super) fn immutable_read(&mut self, id: u32, inputs: Vec<Lane>) {
        // A two-destination instruction can use disjoint lanes under a single ID.
        let slot = &mut self.0[id as usize];
        if let Some(Definition::Read(previous)) = slot {
            previous.extend(inputs);
        } else {
            debug_assert!(slot.is_none());
            *slot = Some(Definition::Read(inputs));
        }
    }

    pub(super) fn arithmetic(&self, id: u32) -> Option<&ValueKey> {
        match self.0[id as usize].as_ref()? {
            Definition::Pure(Expression::Arithmetic { key, .. }) => Some(key),
            _ => None,
        }
    }

    pub(super) fn scalar(&self, lane: Lane) -> Option<&ValueKey> {
        match lane {
            Lane::Value {
                base: Base::Result { id, .. },
                component: None,
                ..
            } => self.arithmetic(id),
            _ => None,
        }
    }

    pub(super) fn extend_inputs(&self, id: u32, work: &mut Vec<Lane>) -> Result<()> {
        match self.0[id as usize]
            .as_ref()
            .context("gradient depends on branch-local read")?
        {
            Definition::Read(inputs) => work.extend_from_slice(inputs),
            Definition::Pure(rhs) => rhs.visit_inputs(|args| work.extend_from_slice(args)),
        }
        Ok(())
    }
}

#[derive(Clone)]
enum Statement {
    Output(Box<crate::graphics::Output>),
    Interpolate {
        id: u32,
        slot: u32,
        sample: Option<Lane>,
    },
    Pair(u32, Box<Pair>),
    Transform(Box<transform::Transform>),
    Flow(Box<Flow>),
    Buffer(Box<BufferOp>),
    Texture(Box<texture::TextureOp>),
    Record(ranges::Record),
    Snapshot(u32),
    Define {
        id: u32,
        ty: Type,
        width: usize,
        rhs: Expression,
    },
}

fn vector_id(src: &Source) -> Option<u32> {
    let Lane::Value {
        base: Base::Result { id, width, .. },
        ..
    } = src.lanes[0]
    else {
        return None;
    };
    let ordered = src.values().iter().enumerate().all(|(i, lane)| {
        let component = (width > 1).then_some(i as u8);
        lane.result_id() == Some(id)
            && matches!(lane, Lane::Value { component: c, .. } if *c == component)
    });
    (src.size == width && ordered).then_some(id)
}

fn float_vector(src: &Source, width: usize) -> Option<Base> {
    let Lane::Value { base, .. } = src.lanes[0] else {
        return None;
    };
    (src.values() == &float_lanes(base)[..width]).then_some(base)
}

fn float_lanes(base: Base) -> [Lane; 4] {
    [0, 1, 2, 3].map(|i| Lane::Value {
        base,
        ty: Float,
        component: Some(i),
    })
}

impl Statement {
    fn plain_float(&self) -> Option<(u32, usize, Op, &[Source])> {
        let (id, Float, width, key) = self.arithmetic()? else {
            return None;
        };
        (!key.saturate && !key.args.iter().any(|s| s.negate || s.abs))
            .then_some((id, width, key.opcode, &key.args))
    }

    fn pure_arithmetic(&self) -> bool {
        matches!(self, Self::Define {
            rhs: Expression::Arithmetic { key, .. } | Expression::Binary { key, .. }, ..
        } if !crate::alu::derivative(key.opcode))
    }

    // Only immutable samples and pure arithmetic may move within a block.
    fn movable_id(&self) -> Option<(u32, bool)> {
        match self {
            Self::Define { id, .. } if self.pure_arithmetic() => Some((*id, false)),
            Self::Texture(_) => self.simple_sample_id().map(|id| (id, true)),
            _ => None,
        }
    }

    fn arithmetic(&self) -> Option<(u32, Type, usize, &ValueKey)> {
        let Statement::Define { id, ty, width, rhs } = self else {
            return None;
        };
        let Expression::Arithmetic {
            key,
            in_loop: false,
        } = rhs
        else {
            return None;
        };
        Some((*id, *ty, *width, key))
    }

    fn expression(&self) -> Option<&Expression> {
        match self {
            Self::Define { rhs, .. } => Some(rhs),
            Self::Flow(flow) => match flow.as_ref() {
                Flow::Set { rhs, .. } => Some(rhs),
                Flow::Fold3Way(f) => Some(&f.result),
                _ => None,
            },
            _ => None,
        }
    }

    fn children(&self) -> impl DoubleEndedIterator<Item = &Block> {
        let blocks = match self {
            Self::Flow(flow) => match flow.as_ref() {
                Flow::If(_, yes, no) => [Some(yes), no.as_ref(), None, None],
                Flow::ZeroWeight { zero, fallback, .. } => [Some(zero), Some(fallback), None, None],
                Flow::March(m) => [
                    Some(&m.check),
                    Some(&m.step),
                    m.deferred.as_ref().map(|c| &c.capture),
                    Some(&m.shade),
                ],
                Flow::Fold3Way(f) => [Some(&f.both), Some(&f.either), None, None],
                Flow::Tail {
                    sample, fallback, ..
                } => [Some(sample), Some(fallback), None, None],
                Flow::Loop(_, body) | Flow::Blend { body, .. } => [Some(body), None, None, None],
                _ => [None, None, None, None],
            },
            _ => [None, None, None, None],
        };
        blocks.into_iter().flatten()
    }

    fn children_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut Block> {
        let blocks = match self {
            Self::Flow(flow) => match flow.as_mut() {
                Flow::If(_, yes, no) => [Some(yes), no.as_mut(), None, None],
                Flow::ZeroWeight { zero, fallback, .. } => [Some(zero), Some(fallback), None, None],
                Flow::March(m) => [
                    Some(&mut m.check),
                    Some(&mut m.step),
                    m.deferred.as_mut().map(|c| &mut c.capture),
                    Some(&mut m.shade),
                ],
                Flow::Fold3Way(f) => [Some(&mut f.both), Some(&mut f.either), None, None],
                Flow::Tail {
                    sample, fallback, ..
                } => [Some(sample), Some(fallback), None, None],
                Flow::Loop(_, body) | Flow::Blend { body, .. } => [Some(body), None, None, None],
                _ => [None, None, None, None],
            },
            _ => [None, None, None, None],
        };
        blocks.into_iter().flatten()
    }
}

#[derive(Default, Clone)]
pub(super) struct Block(Vec<Statement>);

impl Block {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn pure(&self) -> bool {
        self.0
            .iter()
            .all(|s| matches!(s, Statement::Define { .. } | Statement::Snapshot(_)))
    }

    pub(super) fn reserve(&mut self, n: usize) {
        self.0.reserve(n);
    }

    pub(super) fn output(&mut self, output: crate::graphics::Output) {
        self.0.push(Statement::Output(Box::new(output)));
    }

    pub(super) fn interpolate(&mut self, id: u32, slot: u32, sample: Option<Lane>) {
        self.0.push(Statement::Interpolate { id, slot, sample });
    }

    pub(super) fn texture(&mut self, op: texture::TextureOp) {
        self.0.push(Statement::Texture(Box::new(op)));
    }

    pub(super) fn buffer(&mut self, op: BufferOp) {
        self.0.push(Statement::Buffer(Box::new(op)));
    }

    pub(super) fn flow(&mut self, flow: Flow) {
        self.0.push(Statement::Flow(Box::new(flow)));
    }

    pub(super) fn snapshot(&mut self, id: u32) {
        self.0.push(Statement::Snapshot(id));
    }

    pub(super) fn define(&mut self, id: u32, ty: Type, width: usize, rhs: Expression) {
        self.0.push(Statement::Define { id, ty, width, rhs });
    }

    fn any(&self, test: &impl Fn(&Statement) -> bool) -> bool {
        self.0
            .iter()
            .any(|stmt| test(stmt) || stmt.children().any(|block| block.any(test)))
    }

    pub(super) fn has_barrier(&self) -> bool {
        self.any(
            &|s| matches!(s, Statement::Buffer(op) if matches!(op.as_ref(), BufferOp::Barrier(_))),
        )
    }

    pub(super) fn uses_any(&self, opcodes: &[Op]) -> bool {
        self.any(&|s| match s.expression() {
            Some(Expression::Arithmetic { key, .. }) => opcodes.contains(&key.opcode),
            _ => false,
        })
    }

    pub(super) fn uses_binary(&self, functions: &[BinaryFn]) -> bool {
        self.any(&|s| match s.expression() {
            Some(Expression::Binary { function, .. }) => functions.contains(function),
            _ => false,
        })
    }

    pub(super) fn render(&self, out: &mut String) -> Result<()> {
        out.reserve(self.len() * 48);
        self.render_at(out, 4)
    }

    fn render_at(&self, out: &mut String, indent: usize) -> Result<()> {
        const SPACES: &str = "                                ";
        for statement in &self.0 {
            let mut rem = indent;
            while rem > 0 {
                let n = rem.min(SPACES.len());
                out.push_str(&SPACES[..n]);
                rem -= n;
            }
            match statement {
                Statement::Output(output) => output.render(out)?,
                Statement::Pair(id, pair) => pair.render(out, *id, indent)?,
                Statement::Interpolate { id, slot, sample } => {
                    write!(out, "const float4 v{id} = in.v{slot}.interpolate_at_")?;
                    if let Some(index) = sample {
                        write!(out, "sample({});", crate::values::operand(&[*index], Uint))?;
                    } else {
                        out.push_str("centroid();");
                    }
                }
                Statement::Transform(matrix) => matrix.render(out, indent)?,
                Statement::Flow(flow) => flow.render(out, indent)?,
                Statement::Buffer(op) => op.render(out, indent)?,
                Statement::Texture(op) => op.render(out, indent)?,
                Statement::Record(record) => record.render(out)?,
                Statement::Snapshot(id) => write!(out, "const uint h{id} = m{id};")?,
                Statement::Define { id, ty, width, rhs } => {
                    write!(out, "const {} v{id} = ", ty.vector(*width))?;
                    rhs.render(out)?;
                    out.push(';');
                }
            }
            out.push('\n');
        }
        Ok(())
    }
}

// Phi inputs are explicit assignments. Both arms and every loop exit keep the
// assigned values live even if the corresponding computation is in another block.
#[derive(Default)]
struct Live {
    values: Vec<bool>,
    heads: BTreeSet<u32>,
}

impl Live {
    fn new(defs: &Definitions) -> Self {
        Self {
            values: vec![false; defs.0.len()],
            ..Default::default()
        }
    }

    fn keep(&mut self, values: &[Lane]) {
        for v in values {
            match v {
                Lane::Value {
                    // Either named output pins a paired trigonometric instruction.
                    base: Base::Result { id, .. } | Base::Named(id, Symbol::Sin | Symbol::Cos),
                    ..
                } => self.values[*id as usize] = true,
                Lane::Value {
                    base: Base::Head { id, .. },
                    ..
                } => {
                    self.heads.insert(*id);
                }
                _ => (),
            }
        }
    }
}
