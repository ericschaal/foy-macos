//! Ordered Metal statements. Effects keep their position, while immutable
//! arithmetic retains typed operands until the last optimization has run.
mod branch;
mod optimize;
pub(super) mod ranges;
use super::*;

#[derive(Clone)]
pub(super) enum Expression {
    Arithmetic { key: Rc<ValueKey>, in_loop: bool },
    Ratio { key: Rc<ValueKey>, bounded: bool },
    Clamped(Rc<(Source, Source)>),
    Select(Rc<lookup::Selection>),
}

impl Expression {
    fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        match self {
            Self::Arithmetic { key, .. } | Self::Ratio { key, .. } => {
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
            Self::Arithmetic { key, .. } | Self::Ratio { key, .. } => {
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
                    src.render(Float)?,
                    Float.vector(width),
                    expression(&limits[..width], Float)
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
    Read(Box<[Lane]>),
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
        self.0[id as usize] = Some(Definition::Read(inputs.into_boxed_slice()));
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
    Effect(String),
    Record(ranges::Record),
    Snapshot(u32),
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

    pub(super) fn pure_from(&self, start: usize) -> bool {
        self.0[start..].iter().all(|line| {
            matches!(
                line.statement,
                Statement::Define { .. } | Statement::Snapshot(_)
            )
        })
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

    pub(super) fn snapshot(&mut self, indent: usize, id: u32) {
        self.0.push(Line {
            indent,
            statement: Statement::Snapshot(id),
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

    pub(super) fn uses(&self, opcode: Op) -> bool {
        self.0.iter().any(|line| matches!(&line.statement,
            Statement::Define {rhs: Expression::Arithmetic {key, ..}, ..} if key.opcode == opcode.to_u32()))
    }

    pub(super) fn uses_ratio(&self) -> bool {
        self.0.iter().any(|line| {
            matches!(
                &line.statement,
                Statement::Define {
                    rhs: Expression::Ratio { .. },
                    ..
                }
            )
        })
    }

    pub(super) fn render(self, out: &mut String) -> Result<()> {
        out.reserve(self.len() * 48);
        for line in self.0 {
            write!(out, "{:indent$}", "", indent = line.indent)?;
            match line.statement {
                Statement::Effect(text) => out.push_str(&text),
                Statement::Record(record) => record.render(out)?,
                Statement::Snapshot(id) => write!(out, "const uint h{id} = m{id};")?,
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

// Phi inputs are explicit assignments. Both arms and every loop exit keep the
// assigned values live even if the corresponding computation is in another block.
#[derive(Clone, Default)]
pub(super) struct Live {
    values: Vec<bool>,
    heads: BTreeSet<u32>,
}

impl Live {
    pub(super) fn new(count: usize) -> Self {
        Self {
            values: vec![false; count],
            ..Default::default()
        }
    }

    pub(super) fn keep(&mut self, values: &[Lane]) {
        for v in values {
            match v {
                Lane::Value {
                    base: Base::Result { id, .. },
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
