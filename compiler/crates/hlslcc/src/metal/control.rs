//! Preserve incoming register lanes across structured conditional branches.
use super::*;

impl Emitter {
    fn return_value(&self) -> ir::ReturnValue {
        if self.stage == Stage::Compute {
            ir::ReturnValue::Void
        } else if self.stage == Stage::Vertex && self.interface.layout.graphics().is_some() {
            ir::ReturnValue::PackedVertex
        } else if self.interface.has_outputs() && !self.interface.capture {
            ir::ReturnValue::Output
        } else {
            ir::ReturnValue::Void
        }
    }

    pub(super) fn can_promote_gradient(&self) -> bool {
        self.stage == Stage::Fragment
            && !self.divergent_return
            && self.loops.iter().all(|scope| scope.active.is_some())
            && !self.derivatives_allowed()
    }

    // Trace only pure definitions and immutable reads to uniform control.
    pub(super) fn promote_inputs(&mut self, mut work: Vec<Lane>) -> Result<usize> {
        let depth = self
            .branches
            .iter()
            .position(|b| !b.uniform)
            .context("no uniform dominator")?;
        let start = self.branches[depth].start;
        while let Some(lane) = work.pop() {
            let Lane::Value { base, .. } = lane else {
                continue;
            };
            match base {
                Base::Input(..) | Base::Flat(_) | Base::Constant(..) | Base::Builtin(_) => (),
                Base::Merge(n) if n < self.branches[depth].first_merge => (),
                Base::Head { id, .. } if id < self.branches[depth].first_merge => (),
                Base::Named(row, Symbol::BufferRow) => {
                    if row >= self.branches[depth].first_row {
                        ensure!(
                            !matches!(
                                self.row_indices[row as usize].array,
                                Array::MutableTable(..)
                            ),
                            "gradient depends on branch-local read"
                        );
                        if self.promote.insert(Producer::Indexed(row), depth).is_none() {
                            work.push(self.row_indices[row as usize].lane);
                        }
                    }
                }
                Base::Result { id, .. }
                | Base::Named(
                    id,
                    Symbol::Sin
                    | Symbol::Cos
                    | Symbol::Quotient
                    | Symbol::Remainder
                    | Symbol::Left
                    | Symbol::Right,
                ) => {
                    if id < start
                        || self
                            .promote
                            .insert(Producer::Instruction(id), depth)
                            .is_some()
                    {
                        continue;
                    }
                    self.definitions.extend_inputs(id, &mut work)?;
                }
                _ => bail!("gradient depends on unproven value"),
            }
        }
        Ok(depth)
    }

    pub(super) fn control(&mut self, id: u32, inst: &Instruction, ops: &[Operand]) -> Result<()> {
        use Op::*;
        match (inst.opcode, ops) {
            (Ret, []) | (Retc, [_]) => {
                let guard = if let [test] = ops {
                    let value = self.uint(test, 0)?;
                    self.divergent_return |= !value.uniform();
                    Some(Predicate::Test(value, inst.test_nonzero))
                } else {
                    ensure!(!self.branches.is_empty(), "unexpected return");
                    None
                };
                ensure!(
                    !self.loops.iter().any(|scope| scope.needs_uniform_flow),
                    "early return in loop with derivatives or barriers"
                );
                if self.stage == Stage::Fragment && (!self.uniform_flow() || !self.loops.is_empty())
                {
                    self.divergent_return = true;
                }
                if self.stage == Stage::Compute {
                    self.divergent_return = true;
                } else {
                    self.interface.check_writes()?;
                }
                let output = self.return_value();
                self.body.flow(Flow::Return { guard, output });
                Ok(())
            }
            (Discard, [test]) if self.stage == Stage::Fragment => {
                let test = Predicate::Test(self.uint(test, 0)?, inst.test_nonzero);
                let mode = if self.sampling_tail.is_some() {
                    ir::DiscardMode::Tail
                } else {
                    ir::DiscardMode::Pixel(self.return_value())
                };
                self.body.flow(Flow::Discard { test, mode });
                Ok(())
            }
            (If, [test]) | (Case, [test, _, ..]) => {
                ensure!(self.branches.len() < 64, "excessive nesting");
                let cond = self.uint(test, 0)?;
                if inst.opcode == If && self.group_index {
                    self.branches_on_low_bit |= self
                        .definitions
                        .scalar(cond)
                        .is_some_and(dispatch::tests_low_bit);
                }
                let condition = if inst.opcode == Case {
                    ensure!(self.guarded.is_empty(), "unproven switch initialization");
                    let labels = ops[1..]
                        .iter()
                        .map(|label| label.immediate_values[0])
                        .collect();
                    Predicate::Case(cond, labels)
                } else {
                    Predicate::Test(cond, inst.test_nonzero)
                };
                let mut before = Changes::new();
                for (key @ (r, c), guard) in std::mem::take(&mut self.guarded) {
                    let defined = guard
                        .defined(&self.definitions, cond, inst.test_nonzero)
                        .context("unproven conditional initialization")?;
                    if defined {
                        self.temps[r][c] = Some(guard.value);
                        before.insert(key, None);
                    } else {
                        before.insert(key, Some(guard.value));
                    }
                }
                self.bump_mutable_tables();
                self.branches.push(Branch {
                    start: id,
                    mark: self.available.mark(),
                    first_merge: self.merges,
                    first_row: self.row_indices.len() as u32,
                    outer: std::mem::take(&mut self.body),
                    condition,
                    uniform: cond.uniform(),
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
                self.bump_mutable_tables();
                Ok(())
            }

            _ => bail!("invalid control instruction"),
        }
    }

    pub(super) fn merge(&mut self, join: &crate::liveness::Join) -> Result<()> {
        self.guarded.clear();
        let branch = self.branches.pop().context("unexpected endif")?;
        self.available.restore(branch.mark);
        self.bump_mutable_tables();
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
            self.body
                .flow(Flow::If(Predicate::AnyHit(branch.start), yes, None));
            return Ok(());
        }
        if let Some(guard) = self.sampling_tail
            && self.branches.is_empty()
        {
            ensure!(
                first.is_some() && join.live.iter().all(|&m| m == 0),
                "invalid sampling tail"
            );
            self.body.flow(Flow::Tail {
                skip: branch.condition,
                guard,
                save_output: self.interface.has_outputs(),
                sample: no,
                fallback: yes,
            });
            return Ok(());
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
                    let id = self.merges;
                    let base = Base::Merge(id);
                    self.merges += 1;
                    let ty = match (a, b) {
                        (Lane::Value { ty, .. }, Lane::Value { ty: other, .. }) if ty == other => {
                            ty
                        }
                        _ => Uint,
                    };
                    self.body.flow(Flow::Merge { id, ty });
                    yes.flow(Flow::Assign {
                        id,
                        ty,
                        value: a,
                        mask: None,
                    });
                    no.flow(Flow::Assign {
                        id,
                        ty,
                        value: b,
                        mask: None,
                    });
                    Some(Lane::Value {
                        base,
                        ty,
                        component: None,
                    })
                }
                _ => None,
            };
        }
        let no = (no.len() != 0).then_some(no);
        self.body.flow(Flow::If(branch.condition, yes, no));
        Ok(())
    }
}
