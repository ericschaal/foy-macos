//! All direct uses of a statement. Child blocks are walked separately so
//! backward passes can account for both paths before visiting a branch test.
use super::*;
use buffer::{Address, Atomic, Offset};
use texture::{Coordinates, Fetch, Sampling, Subresource, TextureOp};

impl Statement {
    pub(super) fn visit_all_inputs(&self, visit: &mut impl FnMut(&[Lane])) {
        self.visit_inputs(&mut *visit);
        for block in self.children() {
            for stmt in &block.0 {
                stmt.visit_all_inputs(visit);
            }
        }
    }

    pub(super) fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        use crate::graphics::Output;
        match self {
            Self::Define { rhs, .. } => rhs.visit_inputs(visit),
            Self::Flow(flow) => flow.visit_inputs(visit),
            Self::Texture(op) => op.visit_inputs(visit),
            Self::Buffer(op) => op.visit_inputs(visit),
            Self::Record(record) => visit(&[record.index]),
            Self::Interpolate { sample, .. } => visit(sample.as_slice()),
            Self::Transform(matrix) => matrix.visit_inputs(visit),
            Self::Pair(_, pair) => match pair.as_ref() {
                Pair::SinCos(x) | Pair::Sin(x) | Pair::Cos(x) => visit(x.values()),
                Pair::Divide { a, b, .. } => {
                    visit(a);
                    visit(b);
                }
                Pair::Swap { a, b, test, .. } => {
                    visit(a);
                    visit(b);
                    visit(test);
                }
            },
            Self::Output(output) => match output.as_ref() {
                Output::Scalar(_, value) => visit(&[*value]),
                Output::Register { values, .. } => visit(values),
            },
            Self::Snapshot(_) => (),
        }
    }
}

impl Predicate {
    fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        match self {
            Self::Test(value, _) | Self::Case(value, _) => visit(&[*value]),
            Self::CompareBits(cmp) => visit(&[cmp.0, cmp.1]),
            Self::InBounds(range, _) => visit(&[range.end]),
            Self::AnyHit(_) => (),
        }
    }
}

impl Flow {
    fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        match self {
            Self::ZeroWeight { test, weight, .. } => {
                visit(&[*weight]);
                test.visit_inputs(visit);
            }
            Self::Blend { base, endpoint, .. } => {
                visit(base);
                visit(endpoint);
            }
            Self::Set { rhs, .. } => rhs.visit_inputs(visit),
            Self::InitResult {
                ty, width, from, ..
            }
            | Self::CopyResult {
                ty, width, from, ..
            } => visit(&[Lane::Value {
                base: Base::Result {
                    id: *from,
                    uniform: false,
                    width: *width as u8,
                },
                component: None,
                ty: *ty,
            }]),
            Self::March(m) => {
                m.stop.visit_inputs(&mut visit);
                m.test.visit_inputs(visit);
            }
            Self::Fold3Way(f) => f.visit_inputs(visit),
            Self::If(test, ..)
            | Self::Hit { test, .. }
            | Self::Discard { test, .. }
            | Self::Tail { skip: test, .. }
            | Self::Return {
                guard: Some(test), ..
            }
            | Self::Retire {
                mask: Mask::When(_, test),
                ..
            } => test.visit_inputs(visit),
            Self::Loop(header, _) => match header {
                Header::Compare { operands, .. } => {
                    visit(operands.0.values());
                    visit(operands.1.values());
                }
                Header::Bounded(range) => visit(&[range.end]),
                Header::Forever | Header::Masked { .. } => (),
            },
            Self::Init { value, .. } => visit(&[*value]),
            Self::Assign { value, mask, .. } => {
                visit(&[*value]);
                if let Some(Mask::When(_, test)) = mask {
                    test.visit_inputs(visit);
                }
            }
            Self::Choose { values, .. } => visit(values),
            Self::Retire { .. }
            | Self::Return { guard: None, .. }
            | Self::Merge { .. }
            | Self::Choice { .. }
            | Self::Break
            | Self::Continue => (),
        }
    }
}

impl Address {
    fn visit_inputs(self, mut visit: impl FnMut(&[Lane])) {
        visit(&[self.index]);
        if let Offset::Bytes { value, .. } = self.offset {
            visit(&[value]);
        }
    }
}

impl BufferOp {
    fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        match self {
            Self::Load { address, .. } => address.visit_inputs(visit),
            Self::Indexed { row, .. } => visit(&[row.lane]),
            Self::TableStore { row, values, .. } => {
                if let buffer::TableRow::Dynamic { lane, .. } = row {
                    visit(&[*lane]);
                }
                visit(values);
            }
            Self::Store { address, values } => {
                address.visit_inputs(&mut visit);
                visit(values);
            }
            Self::Atomic {
                address, op, value, ..
            } => {
                address.visit_inputs(&mut visit);
                visit(&[*value]);
                if let Atomic::CompareExchange(new) = op {
                    visit(&[*new]);
                }
            }
            Self::Shared { .. } | Self::Counter { .. } | Self::Barrier(_) | Self::Length { .. } => {
            }
        }
    }
}

impl Coordinates {
    fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        match self {
            Self::Buffer(i) => visit(&[*i]),
            Self::D2 { xy, layer, .. } => {
                visit(xy);
                visit(layer.as_slice());
            }
            Self::D3 { xyz, .. } => visit(xyz),
            Self::MaskedGrid(test) => test.visit_inputs(visit),
        }
    }
}

impl TextureOp {
    fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        match self {
            Self::Gradients { position, .. } => visit(position.values()),
            Self::Dimensions { level, .. } => visit(&[*level]),
            Self::SampleCount { .. } => (),
            Self::SamplePosition { index, .. } => visit(&[*index]),
            Self::ReuseLayer {
                sample,
                layers,
                previous,
                ..
            } => {
                visit(layers);
                visit(previous);
                sample.visit_inputs(visit);
            }
            Self::Atomic { coords, value, .. } => {
                coords.visit_inputs(&mut visit);
                visit(&[*value]);
            }
            Self::Write { coords, value, .. } => {
                coords.visit_inputs(&mut visit);
                visit(value.values());
            }
            Self::Read { fetch, .. } => match fetch {
                Fetch::Load(coords, sub) => {
                    coords.visit_inputs(&mut visit);
                    if let Subresource::Mip(value) | Subresource::Sample(value) = sub {
                        visit(&[*value]);
                    }
                }
                Fetch::Sample(sample) => sample.visit_inputs(visit),
            },
        }
    }
}

impl texture::Sample {
    pub(in crate::metal) fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        visit(self.position.values());
        if let Some(texture::SampleOffset::Programmable(ref xy)) = self.offset {
            visit(xy);
        }
        for value in [&self.layer, &self.clamp].into_iter().flatten() {
            visit(value.values());
        }
        match &self.sampling {
            Sampling::Level(x) | Sampling::Bias(x) | Sampling::Compare(_, x) => visit(x.values()),
            Sampling::Gradients(pair) => {
                visit(pair.0.values());
                visit(pair.1.values());
            }
            Sampling::Implicit | Sampling::Hoisted | Sampling::Gather(_) => (),
        }
    }
}
