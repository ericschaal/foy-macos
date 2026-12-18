//! Version a simple increasing loop at its entry. Only the guarded copy
//! can read a whole structured record directly. The original loop remains
//! the fallback for negative bounds, partial views and empty ranges.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::metal) struct Record {
    pub row: Base,
    pub index: Lane,
    pub register: u32,
    pub buffer: Buffer,
}

impl Record {
    pub(super) fn render(self, out: &mut String) -> Result<()> {
        let i = expression(&[self.index], Uint);
        write!(
            out,
            "const auto {} = {i} < {} ? t{}[{i}] : {}{{}};",
            self.row,
            self.buffer.element_count(),
            self.register,
            self.buffer.record_type()
        )?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(in crate::metal) struct Range {
    pub counter: u32,
    end: Lane,
}

impl Range {
    pub(in crate::metal) fn candidate(
        op: Op,
        nonzero: bool,
        a: &Source,
        b: &Source,
    ) -> Option<Self> {
        if a.negate
            || b.negate
            || a.abs
            || b.abs
            || !matches!(
                (op, nonzero),
                (Op::IGe | Op::UGe, true) | (Op::ILt | Op::ULt, false)
            )
        {
            return None;
        }
        let Lane::Value {
            base: Base::Merge(counter),
            ..
        } = a.lanes[0]
        else {
            return None;
        };
        let end = b.lanes[0];
        if matches!(
            end,
            Lane::Value {
                base: Base::Merge(_) | Base::Head { .. },
                ..
            }
        ) {
            return None;
        }
        Some(Self { counter, end })
    }

    fn is_counter(self, lane: Lane) -> bool {
        matches!(lane, Lane::Value {base: Base::Head {id,..}, ..} if id == self.counter)
    }

    pub(in crate::metal) fn increments_by_one(self, value: &ValueKey) -> bool {
        let [a, b] = value.args.as_ref() else {
            return false;
        };
        if value.opcode != Op::Iadd.to_u32()
            || value.saturate
            || a.negate
            || b.negate
            || a.abs
            || b.abs
        {
            return false;
        }
        matches!((a.values(), b.values()),([x],[Lane::Literal(1)]) | ([Lane::Literal(1)],[x]) if self.is_counter(*x))
    }
}

impl Block {
    pub(in crate::metal) fn record(&mut self, indent: usize, record: Record) {
        self.0.push(Line {
            indent,
            statement: Statement::Record(record),
        });
    }

    pub(in crate::metal) fn version_loop(&mut self, body_start: usize, range: Range) {
        let Some(record) = self.0[body_start..]
            .iter()
            .find_map(|line| match line.statement {
                Statement::Record(r) if range.is_counter(r.index) => Some(r),
                _ => None,
            })
        else {
            return;
        };
        // Multiword records have stride >= 8. A 32-bit byte length bounds end
        // below INT_MAX, so signed and unsigned comparisons agree throughout.
        let original = self.0.split_off(body_start - 1);
        let indent = original[0].indent;
        let m = Base::Merge(range.counter);
        let end = expression(&[range.end], Uint);
        let count = record.buffer.element_count();
        self.text(
            indent,
            format_args!("if (({m} < {end}) & ({end} <= {count})) {{"),
        );
        self.text(indent + 4, format_args!("while ({m} < {end}) {{"));
        for line in &original[1..] {
            let statement = match line.statement {
                Statement::Record(r) if r.row == record.row => Statement::Effect(format!(
                    "const auto {} = t{}[{i}];",
                    r.row,
                    r.register,
                    i = expression(&[r.index], Uint)
                )),
                _ => line.statement.clone(),
            };
            self.0.push(Line {
                indent: line.indent + 4,
                statement,
            });
        }
        self.text(indent, "} else {");
        for mut line in original {
            line.indent += 4;
            self.0.push(line);
        }
        self.text(indent, "}");
    }
}
