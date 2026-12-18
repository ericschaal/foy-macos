//! Preserve incoming register lanes across structured conditional branches.
use super::*;

impl Emitter {
    pub(super) fn control(&mut self, id: u32, inst: &Instruction, ops: &[Operand]) -> Result<()> {
        use Op::*;
        match (inst.opcode, ops) {
            (Ret, []) | (Retc, [_]) => {
                let guard = if let [test] = ops {
                    let cmp = if inst.test_nonzero { "!=" } else { "==" };
                    let test = self.source(test, &[0])?;
                    self.divergent_return |= !test.values()[0].uniform();
                    format!("if ({} {cmp} 0u) ", test.render(Uint)?)
                } else {
                    ensure!(!self.branches.is_empty(), "unexpected return");
                    String::new()
                };
                ensure!(
                    !self.loops.iter().any(|scope| scope.needs_uniform_flow),
                    "early return in loop with derivatives or barriers"
                );
                if self.stage == Stage::Fragment && (!self.uniform_flow() || !self.loops.is_empty())
                {
                    self.divergent_return = true;
                }
                let value = if self.stage == Stage::Compute {
                    self.divergent_return = true;
                    ""
                } else {
                    self.interface.check_writes()?;
                    if self.interface.has_outputs() {
                        " out"
                    } else {
                        ""
                    }
                };
                self.line(format_args!("{guard}return{value};"))
            }
            (Discard, [test]) if self.stage == Stage::Fragment => {
                let cond = self.read(test, &[0], Uint)?;
                let cmp = if inst.test_nonzero { "!=" } else { "==" };
                let guard = if self.sampling_tail.is_some() {
                    "takeTail && "
                } else {
                    ""
                };
                self.line(format_args!(
                    "if ({guard}{cond} {cmp} 0u) discard_fragment();"
                ))
            }
            (If, [test]) | (Case, [test, _]) => {
                ensure!(self.branches.len() < 64, "excessive nesting");
                let source = self.source(test, &[0])?;
                let cond = source.render(Uint)?;
                if inst.opcode == If && self.group_index {
                    self.branches_on_low_bit |= self
                        .definitions
                        .scalar(source.values()[0])
                        .is_some_and(dispatch::tests_low_bit);
                }
                let condition = if let [_, label] = ops {
                    ensure!(self.guarded.is_empty(), "unproven switch initialization");
                    format!("{cond} == {}", self.read(label, &[0], Uint)?)
                } else {
                    let cmp = if inst.test_nonzero { "!=" } else { "==" };
                    format!("{cond} {cmp} 0u")
                };
                let mut before = Changes::new();
                for (key @ (r, c), guard) in std::mem::take(&mut self.guarded) {
                    let defined = guard
                        .defined(&self.definitions, source.values()[0], inst.test_nonzero)
                        .context("unproven conditional initialization")?;
                    if defined {
                        self.temps[r][c] = Some(guard.value);
                        before.insert(key, None);
                    } else {
                        before.insert(key, Some(guard.value));
                    }
                }
                self.branches.push(Branch {
                    start: id,
                    mark: self.available.mark(),
                    first_merge: self.merges,
                    outer: std::mem::take(&mut self.body),
                    condition,
                    uniform: source.values()[0].uniform(),
                    quad_exit: false,
                    before,
                    written: self.interface.written.clone(),
                    then_arm: None,
                });
                Ok(())
            }
            (Else, []) => {
                self.guarded.clear();
                let branch = self.branches.last_mut().context("unexpected else")?;
                ensure!(branch.then_arm.is_none(), "duplicate else");
                let mut values = Changes::new();
                std::mem::swap(&mut self.interface.written, &mut branch.written);
                for (&(r, c), &old) in &branch.before {
                    values.insert((r, c), self.temps[r][c]);
                    self.temps[r][c] = old;
                }
                branch.then_arm = Some((std::mem::take(&mut self.body), values));
                self.available.restore(branch.mark);
                Ok(())
            }

            _ => bail!("invalid control instruction"),
        }
    }

    pub(super) fn merge(&mut self, join: &crate::liveness::Join) -> Result<()> {
        self.guarded.clear();
        let branch = self.branches.pop().context("unexpected endif")?;
        self.available.restore(branch.mark);
        self.interface.merge_writes(
            &branch.written,
            self.stage == Stage::Vertex && branch.uniform,
        );
        let body = std::mem::replace(&mut self.body, branch.outer);
        let (mut yes, mut no, first) = match branch.then_arm {
            Some((code, values)) => (code, body, Some(values)),
            None => (body, Block::default(), None),
        };
        if branch.quad_exit {
            // Only the non-exiting edge reaches the next instruction.
            for ((slot, c), old) in branch.before {
                self.temps[slot][c] = old;
            }
            self.line(format_args!("if (quad_any(hit{})) {{", branch.start))?;
            self.body.append(yes);
            return self.line("}");
        }
        if let Some(guard) = self.sampling_tail
            && self.branches.is_empty()
        {
            ensure!(
                first.is_some() && join.live.iter().all(|&m| m == 0),
                "invalid sampling tail"
            );
            self.line(format_args!(
                "const bool takeTail = !({});",
                branch.condition
            ))?;
            if self.interface.has_outputs() {
                self.line("const Output saved = out;")?;
            }
            self.line(match guard {
                TailGuard::QuadVote => "if (quad_any(takeTail)) {",
                TailGuard::LoopEntry => "{",
            })?;
            self.body.append(no);
            self.line("}")?;
            self.line("if (!takeTail) {")?;
            if self.interface.has_outputs() {
                self.line("    out = saved;")?;
            }
            self.body.append(yes);
            return self.line("}");
        }
        // FXC implements mode selection with a chain of uniform tests and no
        // default. Give the unspecified mode deterministic zero bits.
        let mode = self.stage != Stage::Compute && branch.uniform && first.is_none();
        let fallback = join.fallback.as_ref().map(|flag| {
            let (r, c) = (flag.reg, flag.lane);
            let last = self.temps[r][c];
            let old = branch.before.get(&(r, c)).copied().unwrap_or(last);
            let (a, b) = match &first {
                Some(arm) => (arm.get(&(r, c)).copied().unwrap_or(old), last),
                None => (last, old),
            };
            let reads = |value| match value {
                Some(Lane::Literal(0)) => Some(&flag.zero),
                Some(Lane::Literal(u32::MAX)) => Some(&flag.ones),
                _ => None,
            };
            (reads(a), reads(b))
        });
        let indent = 4 * (self.branches.len() + self.loops.len() + 2);
        for (key @ (slot, c), old) in branch.before {
            if let Some(parent) = self.branches.last_mut() {
                parent.before.entry(key).or_insert(old);
            }
            if join.live[slot] & (1 << c) == 0 {
                self.temps[slot][c] = None;
                continue;
            }
            let last = self.temps[slot][c];
            let (mut a, mut b) = match &first {
                Some(arm) => (arm.get(&key).copied().unwrap_or(old), last),
                None => (last, old),
            };
            if a.is_some() != b.is_some() {
                let killed = fallback
                    .and_then(|(x, y)| if a.is_none() { x } else { y })
                    .is_some_and(|live| live[slot] & (1 << c) == 0);
                if mode || killed {
                    a.get_or_insert(Lane::Literal(0));
                    b.get_or_insert(Lane::Literal(0));
                }
            }
            self.temps[slot][c] = match (a, b) {
                (Some(a), Some(b)) if a == b => Some(a),
                (Some(a), Some(b)) => {
                    self.live.keep(&[a, b]);
                    let base = Base::Merge(self.merges);
                    self.merges += 1;
                    let ty = match (a, b) {
                        (Lane::Value { ty, .. }, Lane::Value { ty: other, .. }) if ty == other => {
                            ty
                        }
                        _ => Uint,
                    };
                    self.line(format_args!("{} {base};", ty.vector(1)))?;
                    yes.text(indent, format_args!("{base} = {};", expression(&[a], ty)));
                    no.text(indent, format_args!("{base} = {};", expression(&[b], ty)));
                    Some(Lane::Value {
                        base,
                        ty,
                        component: None,
                    })
                }
                _ => None,
            };
        }
        self.line(format_args!("if ({}) {{", branch.condition))?;
        self.body.append(yes);
        if no.len() != 0 {
            self.line("} else {")?;
            self.body.append(no);
        }
        self.line("}")
    }
}
