//! Version a simple increasing loop at its entry. Only the guarded copy
//! can read a whole structured record directly. The original loop remains
//! the fallback for negative bounds, partial views and empty ranges.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::metal) struct Record {
    pub row: Base,
    pub checked: bool,
    pub index: Lane,
    pub register: u32,
    pub buffer: Buffer,
}

impl Record {
    pub(super) fn render(self, out: &mut String) -> Result<()> {
        let i = crate::values::operand(std::slice::from_ref(&self.index), Uint);
        if !self.checked {
            write!(out, "const auto {} = t{}[{i}];", self.row, self.register)?;
            return Ok(());
        }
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
    pub(super) end: Lane,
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

impl std::fmt::Display for Range {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "m{} < {}",
            self.counter,
            crate::values::operand(&[self.end], Uint)
        )
    }
}

impl Block {
    pub(in crate::metal) fn record(&mut self, record: Record) {
        self.0.push(Statement::Record(record));
    }

    pub(in crate::metal) fn emit_loop(
        &mut self,
        header: Header,
        body: Block,
        version: Option<Range>,
    ) {
        if let Some(range) = version
            && let Some(record) = body.0.iter().find_map(|s| match s {
                Statement::Record(r) if range.is_counter(r.index) => Some(*r),
                _ => None,
            })
        {
            // Multiword records have stride >= 8. A 32-bit byte length bounds end
            // below INT_MAX, so signed and unsigned comparisons agree throughout.
            let mut fast = body.clone();
            for statement in &mut fast.0 {
                if let Statement::Record(r) = statement
                    && r.row == record.row
                {
                    r.checked = false;
                }
            }
            let mut yes = Block::default();
            yes.flow(Flow::Loop(Header::Bounded(range), fast));
            let mut no = Block::default();
            no.flow(Flow::Loop(header, body));
            self.flow(Flow::If(
                Predicate::InBounds(range, record.buffer),
                yes,
                Some(no),
            ));
        } else {
            self.flow(Flow::Loop(header, body));
        }
    }
}
