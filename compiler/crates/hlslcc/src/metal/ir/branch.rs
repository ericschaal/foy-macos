//! Sink exclusive work into uniform branches. Adjacent selects only move
//! arithmetic. The blend pass proves when a whole quad can skip samples.
use super::*;

struct Choice<'a> {
    id: u32,
    ty: Type,
    width: usize,
    test: Lane,
    yes: &'a Source,
    no: &'a Source,
}

impl Statement {
    fn choice(&self) -> Option<Choice<'_>> {
        let (id, ty, width, key) = self.arithmetic()?;
        if key.opcode != Op::Movc || key.args.iter().any(|a| a.abs || a.negate) {
            return None;
        }
        let [condition, yes, no] = key.args.as_ref() else {
            return None;
        };
        let test = condition.values()[0];
        if !test.uniform() || !condition.values().iter().all(|&v| v == test) {
            return None;
        }
        Some(Choice {
            id,
            ty,
            width,
            test,
            yes,
            no,
        })
    }
}

impl Block {
    // Walk backwards so live includes effects and every definition after the group.
    pub(super) fn sink_branches(&mut self, stage: Stage, defs: &Definitions, live: &mut Live) {
        let mut end = self.len();
        let mut moved = Vec::new();
        while end != 0 {
            for block in self.0[end - 1].children_mut().rev() {
                block.sink_branches(stage, defs, live);
            }
            let mut first = end - 1;
            let mut replacement = None;
            if let Some(choice) = self.0[first].choice() {
                while first > 0
                    && self.0[first - 1]
                        .choice()
                        .is_some_and(|c| c.test == choice.test)
                {
                    first -= 1;
                }
                if (stage == Stage::Vertex || end - first >= 2)
                    && let Some((begin, group)) = self.sink_group(stage, first, end, live)
                {
                    first = begin;
                    replacement = Some(group);
                }
            } else if stage == Stage::Fragment
                && let Some((begin, group)) = self.guard_blend(end, defs, live)
            {
                first = begin;
                replacement = Some(group);
            }
            for line in &self.0[first..end] {
                line.visit_inputs(|args| live.keep(args));
            }
            if let Some(group) = replacement {
                // Consume each suffix once, even with many groups.
                moved.extend(self.0.drain(end..).rev());
                moved.extend(group.0.into_iter().rev());
                self.0.truncate(first);
            }
            end = first;
        }
        if !moved.is_empty() {
            moved.extend(self.0.drain(..).rev());
            moved.reverse();
            self.0 = moved;
        }
    }

    fn sink_group(
        &self,
        stage: Stage,
        start: usize,
        end: usize,
        live: &mut Live,
    ) -> Option<(usize, Self)> {
        let (last, ..) = self.0.get(start.checked_sub(1)?)?.arithmetic()?;
        let choices: Vec<_> = self.0[start..end]
            .iter()
            .filter_map(Statement::choice)
            .collect();
        // DCE already removed unused values. The last definition determines
        // which arm can own the suffix. Shared inputs stay above the branch.
        let yes = choices
            .iter()
            .any(|c| c.yes.values().iter().any(|v| v.result_id() == Some(last)));
        live.keep(&[choices[0].test]);
        for c in &choices {
            live.keep(if yes { c.no.values() } else { c.yes.values() });
        }
        let begin = self.exclusive_suffix(stage, start, live)?;
        Some((begin, self.branch(begin, start, &choices, yes)))
    }

    fn exclusive_suffix(&self, stage: Stage, end: usize, live: &Live) -> Option<usize> {
        let mut costly = 0;
        let mut first = end;
        for line in self.0[..end].iter().rev() {
            if stage == Stage::Vertex
                && let Statement::Pair(id, pair) = line
                && matches!(pair.as_ref(), Pair::SinCos(_))
                && !live.values[*id as usize]
            {
                first -= 1;
                costly += 1;
                continue;
            }
            let Some((id, _, _, key)) = line.arithmetic() else {
                break;
            };
            let op = key.opcode;
            if live.values[id as usize] || op == Op::Movc || crate::alu::derivative(op) {
                break;
            }
            first -= 1;
            if stage == Stage::Fragment
                && matches!(op, Op::Sqrt | Op::Rsq | Op::Div | Op::Log | Op::Exp)
            {
                costly += 1;
            }
        }
        // Two range reductions can pay for a branch even for one vertex select.
        (costly >= 2).then_some(first)
    }

    fn branch(
        &self,
        begin: usize,
        start: usize,
        choices: &[Choice<'_>],
        moved_on_true: bool,
    ) -> Self {
        let mut block = Self::default();
        for c in choices {
            block.flow(Flow::Choice {
                id: c.id,
                ty: c.ty,
                width: c.width,
            });
        }
        let arm = |yes| {
            let mut arm = Self::default();
            if yes == moved_on_true {
                arm.0.extend_from_slice(&self.0[begin..start]);
            }
            for c in choices {
                let arg = if yes { c.yes } else { c.no };
                arm.flow(Flow::Choose {
                    id: c.id,
                    ty: c.ty,
                    values: arg.values().into(),
                });
            }
            arm
        };
        block.flow(Flow::If(
            Predicate::Test(choices[0].test, true),
            arm(true),
            Some(arm(false)),
        ));
        block
    }
}
