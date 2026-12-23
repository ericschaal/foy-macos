//! Multi-result operations capture every source before writing either destination.
use super::*;
use crate::values::operand;

#[derive(Clone)]
pub(in crate::metal) enum Pair {
    SinCos(Source),
    Sin(Source),
    Cos(Source),
    Divide {
        a: Box<[Lane]>,
        b: Box<[Lane]>,
        remainder: bool,
    },
    Swap {
        a: Box<[Lane]>,
        b: Box<[Lane]>,
        test: Box<[Lane]>,
        right: bool,
    },
}

impl Pair {
    pub(super) fn result(&self) -> (Symbol, Type, usize) {
        match self {
            Self::SinCos(x) | Self::Sin(x) => (Symbol::Sin, Float, x.values().len()),
            Self::Cos(x) => (Symbol::Cos, Float, x.values().len()),
            Self::Divide { a, remainder, .. } => (
                if *remainder {
                    Symbol::Remainder
                } else {
                    Symbol::Quotient
                },
                Uint,
                a.len(),
            ),
            Self::Swap { a, right, .. } => (
                if *right { Symbol::Right } else { Symbol::Left },
                Uint,
                a.len(),
            ),
        }
    }

    pub(super) fn render(&self, out: &mut String, id: u32, indent: usize) -> Result<()> {
        let (symbol, ty, width) = self.result();
        let ty = ty.vector(width);
        if matches!(self, Self::SinCos(_)) {
            write!(out, "{ty} cos{id};\n{:indent$}", "")?;
        }
        write!(out, "const {ty} {symbol}{id} = ")?;
        match self {
            Self::SinCos(x) => write!(out, "sincos({}, cos{id});", x.display(Float)?)?,
            Self::Sin(x) | Self::Cos(x) => write!(out, "{symbol}({});", x.display(Float)?)?,
            Self::Swap { a, b, test, .. } => write!(
                out,
                "select({}, {}, {} != 0u);",
                operand(a, Uint),
                operand(b, Uint),
                operand(test, Uint)
            )?,
            Self::Divide { a, b, remainder } => {
                let (a, b) = (operand(a, Uint), operand(b, Uint));
                let op = if *remainder { "%" } else { "/" };
                // SM5 returns all bits set in both outputs when the divisor is zero.
                write!(
                    out,
                    "select({a} {op} max({b}, {ty}(1u)), {ty}(0xffffffffu), {b} == 0u);"
                )?;
            }
        }
        Ok(())
    }
}

impl Emitter {
    pub(in crate::metal) fn pair(&mut self, id: u32, op: Pair) -> (Base, Type) {
        let (symbol, ty, _) = op.result();
        let statement = Statement::Pair(id, Box::new(op));
        if self.can_promote_gradient() {
            let mut inputs = Vec::new();
            statement.visit_inputs(|lanes| inputs.extend_from_slice(lanes));
            self.definitions.immutable_read(id, inputs);
        }
        self.destination(Producer::Instruction(id))
            .0
            .push(statement);
        (Base::Named(id, symbol), ty)
    }
}
