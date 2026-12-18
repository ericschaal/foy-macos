//! Ordered Metal statements. Effects keep their position, while immutable
//! arithmetic retains typed operands until the last optimization has run.
use super::*;

#[derive(Clone)]
pub(super) enum Expression {
    Arithmetic(Rc<ValueKey>),
    Ratio { key: Rc<ValueKey>, bounded: bool },
    Clamped(Rc<(Source, Source)>),
    Select(Rc<lookup::Selection>),
}

impl Expression {
    fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        match self {
            Self::Arithmetic(key) | Self::Ratio { key, .. } => {
                for arg in &key.args {
                    visit(arg.values());
                }
            }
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
            Self::Arithmetic(key) | Self::Ratio { key, .. } => {
                let width = usize::from(key.width);
                let op = Op::from_u32(key.opcode);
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
                if let Self::Ratio { bounded, .. } = self {
                    write!(
                        out,
                        "refinedRatio<{bounded}>({}, {})",
                        key.args[0].render(Float)?,
                        key.args[1].render(Float)?
                    )?;
                } else {
                    arithmetic(op, &key.args, width, Some(out))?;
                }
                if cast {
                    out.push(')');
                }
                if key.saturate {
                    out.push_str("))");
                }
            }
            Self::Clamped(cast) => {
                let (src, cap) = cast.as_ref();
                let width = src.values().len();
                write!(
                    out,
                    "{}(fmin(fmax({}, {}(0.0f)), {}))",
                    Uint.vector(width),
                    src.render(Float)?,
                    Float.vector(width),
                    expression(cap.values(), Float)
                )?;
            }
            Self::Select(select) => select.render(out)?,
        }
        Ok(())
    }
}

#[derive(Clone)]
enum Statement {
    Effect(String),
    Define {
        id: u32,
        ty: Type,
        width: usize,
        rhs: Expression,
    },
}

#[derive(Clone)]
struct Line {
    indent: usize,
    statement: Statement,
}

#[derive(Default)]
pub(super) struct Block(Vec<Line>);

impl Block {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn reserve(&mut self, n: usize) {
        self.0.reserve(n);
    }

    pub(super) fn text(&mut self, indent: usize, text: impl std::fmt::Display) {
        self.0.push(Line {
            indent,
            statement: Statement::Effect(text.to_string()),
        });
    }

    pub(super) fn define(
        &mut self,
        indent: usize,
        id: u32,
        ty: Type,
        width: usize,
        rhs: Expression,
    ) {
        self.0.push(Line {
            indent,
            statement: Statement::Define { id, ty, width, rhs },
        });
    }

    pub(super) fn append(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    pub(super) fn repeat(&mut self, range: std::ops::Range<usize>) {
        for i in range {
            let mut line = self.0[i].clone();
            line.indent += 4;
            self.0.push(line);
        }
    }

    pub(super) fn eliminate_dead(&mut self, mut live: Live) {
        // Every operand refers to an earlier definition in straight-line code.
        for line in self.0.iter().rev() {
            if let Statement::Define { id, rhs, .. } = &line.statement
                && live.0[*id as usize]
            {
                rhs.visit_inputs(|args| live.keep(args));
            }
        }
        self.0.retain(|line| match &line.statement {
            Statement::Effect(_) => true,
            Statement::Define { id, .. } => live.0[*id as usize],
        });
    }

    pub(super) fn render(self, out: &mut String) -> Result<()> {
        out.reserve(self.len() * 48);
        for line in self.0 {
            write!(out, "{:indent$}", "", indent = line.indent)?;
            match line.statement {
                Statement::Effect(text) => out.push_str(&text),
                Statement::Define { id, ty, width, rhs } => {
                    write!(out, "const {} v{id} = ", ty.vector(width))?;
                    rhs.render(out)?;
                    out.push(';');
                }
            }
            out.push('\n');
        }
        Ok(())
    }
}

pub(super) struct Live(Vec<bool>);

impl Live {
    pub(super) fn new(body: &[Instruction]) -> Option<Self> {
        if body
            .iter()
            .any(|i| matches!(i.opcode, Op::If | Op::Case | Op::Loop))
        {
            return None;
        }
        Some(Self(vec![false; body.len()]))
    }

    pub(super) fn keep(&mut self, values: &[Lane]) {
        for v in values {
            if let Lane::Value {
                base: Base::Result { id, .. },
                ..
            } = v
            {
                self.0[*id as usize] = true;
            }
        }
    }
}
