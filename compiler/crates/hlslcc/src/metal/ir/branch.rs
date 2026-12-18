//! Combine adjacent selects when a uniform condition can skip expensive work.
//! Only sink a contiguous, exclusively used arithmetic suffix. Moving a texture
//! sample or a derivative across this branch would require a separate proof.
use super::*;

struct Choice<'a> {
    id: u32,
    ty: Type,
    width: usize,
    test: Lane,
    yes: &'a Source,
    no: &'a Source,
}

impl Line {
    fn arithmetic(&self) -> Option<(u32, Type, usize, &ValueKey)> {
        let Statement::Define { id, ty, width, rhs } = &self.statement else {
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

    fn choice(&self) -> Option<Choice<'_>> {
        let (id, ty, width, key) = self.arithmetic()?;
        if key.opcode != Op::Movc.to_u32() || key.args.iter().any(|a| a.abs || a.negate) {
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
    pub(super) fn sink_uniform_choices(&mut self, live: &mut Live) {
        let mut end = self.len();
        let mut moved = Vec::new();
        while end != 0 {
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
                if end - first >= 2
                    && let Some((begin, group)) = self.sink_group(first, end, live)
                {
                    first = begin;
                    replacement = Some(group);
                }
            }
            for line in &self.0[first..end] {
                if let Statement::Define { rhs, .. } = &line.statement {
                    rhs.visit_inputs(|args| live.keep(args));
                }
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

    fn sink_group(&self, start: usize, end: usize, live: &mut Live) -> Option<(usize, Self)> {
        let (last, ..) = self.0.get(start.checked_sub(1)?)?.arithmetic()?;
        let choices: Vec<_> = self.0[start..end].iter().filter_map(Line::choice).collect();
        // DCE already removed unused values. The last definition determines
        // which arm can own the suffix. Shared inputs stay above the branch.
        let yes = choices.iter().any(|c| {
            c.yes
                .values()
                .iter()
                .any(|v| matches!(v,Lane::Value {base:Base::Result{id,..},..} if *id==last))
        });
        live.keep(&[choices[0].test]);
        for c in &choices {
            live.keep(if yes { c.no.values() } else { c.yes.values() });
        }
        let begin = self.exclusive_suffix(start, live)?;
        Some((begin, self.branch(begin, start, &choices, yes)))
    }

    fn exclusive_suffix(&self, end: usize, live: &Live) -> Option<usize> {
        let mut costly = 0;
        let mut first = end;
        for line in self.0[..end].iter().rev() {
            let Some((id, _, _, key)) = line.arithmetic() else {
                break;
            };
            let op = Op::from_u32(key.opcode);
            if live.values[id as usize] || op == Op::Movc || crate::alu::derivative(op) {
                break;
            }
            first -= 1;
            if matches!(op, Op::Sqrt | Op::Rsq | Op::Div | Op::Log | Op::Exp) {
                costly += 1;
            }
        }
        // Small selects stay branchless. One shared branch amortizes the control cost.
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
        let indent = self.0[start].indent;
        for c in choices {
            block.text(indent, format_args!("{} v{};", c.ty.vector(c.width), c.id));
        }
        block.text(
            indent,
            format_args!("if ({} != 0u) {{", expression(&[choices[0].test], Uint)),
        );
        for yes in [true, false] {
            if !yes {
                block.text(indent, "} else {");
            }
            if yes == moved_on_true {
                for mut line in self.0[begin..start].iter().cloned() {
                    line.indent += 4;
                    block.0.push(line);
                }
            }
            for c in choices {
                let arg = if yes { c.yes } else { c.no };
                let value = expression(arg.values(), Uint);
                let name = c.ty.vector(c.width);
                // Only saturated, unmodified movc has a floating result here.
                if c.ty == Float {
                    let result = format_args!(
                        "v{} = fmin({name}(1.0f), fmax({name}(0.0f), as_type<{name}>({value})));",
                        c.id
                    );
                    block.text(indent + 4, result);
                } else {
                    block.text(indent + 4, format_args!("v{} = {value};", c.id));
                }
            }
        }
        block.text(indent, "}");
        block
    }
}
