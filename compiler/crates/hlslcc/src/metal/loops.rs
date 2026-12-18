//! Snapshot loop-carried values at the head so a swap at any outgoing edge
//! still reads both original values.
use super::*;
use ir::ranges::Range;

#[derive(Clone, Copy)]
struct Carried {
    id: u32,
    uniform: bool,
    initial: Lane,
}

struct Header {
    condition: String,
    range: Option<Range>,
}

pub(super) struct Loop {
    mark: Mark,
    pub(super) depth: usize,
    pub(super) needs_uniform_flow: bool,
    pub(super) active: Option<String>,
    exit: bool,
    written: BTreeMap<u32, u8>,
    lanes: BTreeMap<(usize, usize), Option<Carried>>,
    body_start: usize,
    range: Option<Range>,
    guarded: bool,
    pure_entry: bool,
}

impl Emitter {
    // On a straight-line hit path ending in break, keep implicit sampling
    // inside the quad-wide branch. Only the lanes that hit commit results.
    pub(super) fn mark_quad_exit(&mut self, tail: &[Instruction]) -> Result<()> {
        let scope = self.loops.last().context("missing loop")?;
        let Some(active) = &scope.active else {
            return Ok(());
        };
        if self.branches.len() != scope.depth + 1 {
            return Ok(());
        }
        let mut sample = false;
        for (i, inst) in tail.iter().enumerate() {
            match inst.opcode {
                Op::Sample | Op::SampleC | Op::SampleB => sample = true,
                Op::Break if sample && tail.get(i + 1).is_some_and(|op| op.opcode == Op::EndIf) => {
                    let b = self.branches.last_mut().context("missing branch")?;
                    b.uniform = true;
                    b.quad_exit = true;
                    b.outer.text(
                        4 * (scope.depth + 2),
                        format_args!("const bool hit{} = {active} && ({});", b.start, b.condition),
                    );
                    break;
                }
                Op::If | Op::Case | Op::Else | Op::EndIf | Op::Break | Op::Breakc | Op::EndLoop => {
                    break;
                }
                _ => (),
            }
        }
        Ok(())
    }

    // Test the live induction values before snapshotting the next iteration.
    // A carried predicate would also need a write on the zero-trip exit.
    fn while_condition(&mut self, tail: &[Instruction]) -> Result<Option<Header>> {
        let [cmp, edge, ..] = tail else {
            return Ok(None);
        };
        let ([dst, a, b], [test]) = (cmp.operands(), edge.operands()) else {
            return Ok(None);
        };
        let Select::Mask(mask @ (1 | 2 | 4 | 8)) = dst.components else {
            return Ok(None);
        };
        let c = channels(mask)[0];
        if self.stage != Stage::Compute
            || !matches!(
                cmp.opcode,
                Op::IEq | Op::INe | Op::IGe | Op::ILt | Op::UGe | Op::ULt
            )
            || edge.opcode != Op::Breakc
            || [cmp, edge]
                .iter()
                .any(|op| op.saturate || op.precise_mask != 0)
            || dst.reg_type != Reg::Temp
            || test.reg_type != Reg::Temp
            || dst.indices != test.indices
            || component(test, 0)? != c
            || self.temps[index(dst, Reg::Temp)? as usize][usize::from(c)].is_some()
            || a.indices
                .iter()
                .chain(&b.indices)
                .any(|i| !matches!(i, Imm32(_)))
        {
            return Ok(None);
        }
        plain(test)?;
        let left = self.source(a, &[c])?;
        let right = self.source(b, &[c])?;
        let condition = crate::alu::comparison(cmp.opcode, &left, &right)?;
        let predicate = if edge.test_nonzero { 0 } else { u32::MAX };
        self.write(dst, &[c], &[Lane::Literal(predicate)])?;
        let condition = if edge.test_nonzero {
            format!("!({condition})")
        } else {
            condition.to_string()
        };
        let range = Range::candidate(cmp.opcode, edge.test_nonzero, &left, &right);
        Ok(Some(Header { condition, range }))
    }

    pub(super) fn enter_loop(&mut self, id: u32, tail: &[Instruction]) -> Result<bool> {
        self.guarded.clear();
        ensure!(self.loops.len() < 16, "excessive loop nesting");
        let mut nested = 0;
        let mut writes = BTreeSet::new();
        let mut guard = BTreeSet::new();
        let mut header = true;
        let mut single_path = self.loops.is_empty();
        let mut needs_uniform_flow = false;
        // In a speculative fragment tail, retired lanes must still participate
        // in quad derivatives, but may never change their saved exit values.
        let active = self.sampling_tail.map(|_| format!("active{id}"));
        ensure!(
            active.is_none() || (self.loops.is_empty() && self.derivatives_allowed()),
            "masked loop needs uniform entry"
        );
        for (i, inst) in tail.iter().enumerate() {
            if i >= 2
                && matches!(
                    inst.opcode,
                    Op::If
                        | Op::Case
                        | Op::Loop
                        | Op::Continue
                        | Op::Continuec
                        | Op::Break
                        | Op::Breakc
                        | Op::Ret
                        | Op::Retc
                        | Op::Discard
                )
            {
                single_path = false;
            }
            if active.is_some() {
                ensure!(
                    !matches!(
                        inst.opcode,
                        Op::Loop | Op::Continue | Op::Continuec | Op::Discard | Op::Ret | Op::Retc
                    ) && !inst.operands().iter().any(
                        |op| op.reg_type == Reg::Output || scalar_output(op.reg_type).is_some()
                    ),
                    "masked loop requires a read-only body"
                );
            }
            match inst.opcode {
                Op::EndLoop if nested == 0 => break,
                Op::EndLoop => nested -= 1,
                Op::Loop => nested += 1,
                Op::Break | Op::Breakc if nested == 0 => header = false,
                op if matches!(
                    crate::decode::feedback_op(op).unwrap_or(op),
                    Op::Sample | Op::SampleB | Op::SampleC | Op::Sync
                ) || crate::alu::derivative(op) =>
                {
                    needs_uniform_flow = true
                }
                _ => (),
            }
            for op in inst.operands().iter().filter(|o| o.reg_type == Reg::Temp) {
                let slot = index(op, Reg::Temp)? as usize;
                ensure!(slot < self.temps.len(), "undeclared loop temporary");
                match op.components {
                    Select::Mask(mask) => {
                        writes.extend(channels(mask).iter().map(|&i| (slot, i as usize)));
                    }
                    Select::Scalar(i) if header => {
                        guard.insert((slot, i as usize));
                    }
                    Select::Swizzle(sw) if header => {
                        guard.extend(sw.map(|i| (slot, i as usize)));
                    }
                    _ => (),
                }
            }
        }
        ensure!(!header, "loop needs an explicit break");
        let pure_entry = active.is_some()
            && self.branches.len() == 1
            && self.body.pure_from(0)
            && tail
                .iter()
                .skip_while(|i| i.opcode != Op::EndLoop)
                .skip(1)
                .all(|i| matches!(i.opcode, Op::Mov | Op::EndIf));
        let mut lanes = BTreeMap::new();
        for key @ (r, c) in writes {
            let old = self.temps[r][c];
            if let Some(parent) = self.branches.last_mut() {
                parent.before.entry(key).or_insert(old);
            }
            let mut slot = None;
            if let Some(old) = old {
                let id = self.merges;
                self.merges += 1;
                self.live.keep(&[old]);
                self.line(format_args!("uint m{id} = {};", expression(&[old], Uint)))?;
                let uniform =
                    needs_uniform_flow && active.is_none() && guard.contains(&key) && old.uniform();
                slot = Some(Carried {
                    id,
                    uniform,
                    initial: old,
                });
                self.temps[r][c] = Some(Lane::Value {
                    base: Base::Merge(id),
                    ty: Uint,
                    component: None,
                });
            }
            lanes.insert(key, slot);
        }
        // Keep the explicit exit checks when uniformity must be proved.
        let condition = if needs_uniform_flow {
            None
        } else {
            self.while_condition(tail)?
        };
        if let Some(name) = &active {
            self.line(format_args!("bool {name} = takeTail;"))?;
            self.line("do {")?;
        } else {
            self.line(format_args!(
                "while ({}) {{",
                condition.as_ref().map_or("true", |h| &h.condition)
            ))?;
        }
        let body_start = self.body.len();
        for (&(r, c), slot) in &lanes {
            if let Some(Carried { id, uniform, .. }) = *slot {
                self.body
                    .snapshot(4 * (2 + self.branches.len() + self.loops.len()), id);
                self.temps[r][c] = Some(Lane::Value {
                    base: Base::Head { id, uniform },
                    ty: Uint,
                    component: None,
                });
            }
        }
        self.loops.push(Loop {
            mark: self.available.mark(),
            depth: self.branches.len(),
            needs_uniform_flow,
            active,
            exit: condition.is_some(),
            written: self.interface.written.clone(),
            lanes,
            body_start,
            range: condition
                .as_ref()
                .and_then(|h| h.range)
                .filter(|_| single_path),
            guarded: false,
            pure_entry,
        });
        Ok(condition.is_some())
    }

    pub(super) fn loop_edge(&mut self, inst: &Instruction, operands: &[Operand]) -> Result<()> {
        self.guarded.clear();
        let mut scope = self.loops.pop().context("unexpected loop edge")?;
        let exit = matches!(inst.opcode, Op::Break | Op::Breakc);
        let end = inst.opcode == Op::EndLoop;
        let conditional = matches!(inst.opcode, Op::Breakc | Op::Continuec);
        if !end {
            ensure!(
                !scope.needs_uniform_flow || scope.active.is_some() || self.uniform_flow(),
                "nonuniform loop edge with derivatives or barriers"
            );
            scope.exit |= exit;
        } else {
            ensure!(
                scope.exit && self.branches.len() == scope.depth,
                "unbalanced loop"
            );
        }
        let test = if conditional {
            let [test] = operands else {
                bail!("invalid loop test")
            };
            let test = self.source(test, &[0])?;
            ensure!(
                !scope.needs_uniform_flow || scope.active.is_some() || test.values()[0].uniform(),
                "varying loop test with derivatives or barriers"
            );
            let cmp = if inst.test_nonzero { "!=" } else { "==" };
            Some(format!("{} {cmp} 0u", test.render(Uint)?))
        } else {
            ensure!(operands.is_empty(), "unexpected loop operand");
            None
        };
        let mask = if let Some(name) = &scope.active {
            Some(if let Some(test) = &test {
                format!("{name} && ({test})")
            } else if let Some(b) = self.branches.last().filter(|b| b.quad_exit) {
                format!("hit{}", b.start)
            } else {
                name.clone()
            })
        } else {
            if let Some(test) = &test {
                self.line(format_args!("if ({test}) {{"))?;
            }
            None
        };
        let mut version = None;
        for (&(r, c), &slot) in &scope.lanes {
            let mut outside = None;
            if let Some(Carried {
                id,
                uniform,
                initial,
            }) = slot
            {
                let value = self.temps[r][c].context("missing loop-carried lane")?;
                if end
                    && let Some(range) = scope.range
                    && id == range.counter
                    && self
                        .definitions
                        .scalar(value)
                        .is_some_and(|key| range.increments_by_one(key))
                {
                    version = Some(range);
                }
                // A uniform induction variable must stay uniform on the back edge.
                ensure!(
                    exit || !uniform || value.uniform(),
                    "varying loop induction"
                );
                let unchanged = matches!(value, Lane::Value { base:Base::Head { id: original, .. }, .. } if original == id);
                // Masked loops have one back edge. A lane restored to its entry
                // value there only ever needs a write on the retiring edge.
                if !unchanged && !(end && mask.is_some() && value == initial) {
                    self.live.keep(&[value]);
                    let rhs = expression(&[value], Uint);
                    if let Some(mask) = &mask {
                        self.line(format_args!("    m{id} = {mask} ? {rhs} : m{id};"))?;
                    } else {
                        self.line(format_args!("    m{id} = {rhs};"))?;
                    }
                }
                outside = Some(Lane::Value {
                    base: Base::Merge(id),
                    ty: Uint,
                    component: None,
                });
            }
            if end {
                self.temps[r][c] = outside;
            }
        }
        if !end {
            if let (Some(name), Some(mask)) = (&scope.active, mask) {
                // The first loop vote already excludes every inactive quad. No
                // intervening sample or effect may run before that vote.
                if scope.pure_entry
                    && !scope.guarded
                    && self.branches.len() == scope.depth
                    && self.body.pure_from(scope.body_start)
                {
                    self.sampling_tail = Some(TailGuard::LoopEntry);
                }
                let retire = test.unwrap_or(mask);
                self.line(format_args!("    {name} &= !({retire});"))?;
                if self.branches.len() == scope.depth {
                    self.line(format_args!("    if (!quad_any({name})) break;"))?;
                    scope.guarded = true;
                }
                self.loops.push(scope);
                return Ok(());
            }
            self.loops.push(scope);
            let action = if exit { "break;" } else { "continue;" };
            if conditional {
                self.line(format_args!("    {action}"))?;
                self.line("}")
            } else {
                self.line(action)
            }
        } else {
            // An earlier exit can bypass writes within the loop.
            self.interface.written = scope.written;
            self.available.restore(scope.mark);
            if let Some(name) = &scope.active {
                if scope.guarded && scope.needs_uniform_flow {
                    // Peel one step. Subsequent steps already vote at the
                    // unconditional exit test, so need no second loop vote.
                    let step = scope.body_start..self.body.len();
                    self.line(format_args!("    if (quad_any({name})) while (true) {{"))?;
                    self.body.repeat(step);
                    self.line("    }")?;
                    return self.line("} while (false);");
                }
                return self.line(format_args!("}} while (quad_any({name}));"));
            }
            self.line("}")?;
            if let Some(range) = version {
                self.body.version_loop(scope.body_start, range);
            }
            Ok(())
        }
    }
}
