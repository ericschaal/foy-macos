//! Preserve incoming register lanes across structured conditional branches.
use super::*;

// Turn straight-line switch arms into the same nested branches used by if/else.
// Each else restores the selector's original lanes, even if a case overwrites it.
pub(super) fn lower_switches(code: &mut Vec<Instruction>) -> Result<()> {
    use Op::*;
    if !code
        .iter()
        .any(|i| matches!(i.opcode, Switch | Case | Default | EndSwitch))
    {
        return Ok(());
    }
    let mut arms = BTreeSet::new();
    let mut selector = None;
    let mut ended = false;
    let mut fallback = false;
    for mut inst in std::mem::take(code) {
        if matches!(
            inst.opcode,
            Switch | Case | Default | EndSwitch | Break | Nop
        ) {
            ensure!(
                !inst.saturate && inst.precise_mask == 0,
                "invalid switch modifier"
            );
        }
        match (inst.opcode, inst.operands()) {
            (Switch, [test]) if selector.is_none() => {
                plain(test)?;
                selector = Some(test.clone());
                arms.clear();
                fallback = false;
                ended = false;
            }
            (Case | Default, values) => {
                let test = selector.as_ref().context("case outside switch")?;
                ensure!(
                    !fallback && (arms.is_empty() || ended),
                    "unsupported switch fallthrough"
                );
                if !arms.is_empty() {
                    let mut otherwise = inst.clone();
                    otherwise.opcode = Else;
                    otherwise.kind = Kind::Generic {
                        operands: std::default::Default::default(),
                    };
                    code.push(otherwise);
                }
                if inst.opcode == Default {
                    ensure!(values.is_empty() && !arms.is_empty(), "invalid default");
                    fallback = true;
                } else {
                    let [label] = values else {
                        bail!("invalid switch label")
                    };
                    plain(label)?;
                    let [n] = label.immediate_values.as_slice() else {
                        bail!("nonliteral case")
                    };
                    ensure!(
                        label.reg_type == Reg::Immediate32 && arms.insert(*n) && arms.len() <= 64,
                        "invalid, repeated or excessive cases"
                    );
                    inst.kind = Kind::Generic {
                        operands: [test.clone(), label.clone()].into_iter().collect(),
                    };
                    code.push(inst);
                }
                ended = false;
            }
            (EndSwitch, []) if selector.take().is_some() => {
                ensure!(ended && !arms.is_empty(), "unterminated switch arm");
                inst.opcode = EndIf;
                code.extend(std::iter::repeat_n(inst, arms.len()));
            }
            (Nop, []) => (),
            (Switch | EndSwitch, _) => bail!("invalid or nested switch"),
            _ if selector.is_some() => {
                ensure!(
                    !arms.is_empty()
                        && !ended
                        && !matches!(inst.opcode, If | Else | EndIf | Loop | EndLoop | Breakc),
                    "unsupported switch control flow"
                );
                ended = matches!(inst.opcode, Break | Ret);
                if inst.opcode == Break {
                    ensure!(inst.operands().is_empty(), "invalid switch break");
                } else {
                    code.push(inst);
                }
            }
            _ => code.push(inst),
        }
    }
    ensure!(selector.is_none(), "unclosed switch");
    Ok(())
}

// Turn an outermost "if (...) { ...; return; } <suffix>" into an if/else,
// so the gradient scheduler can still place work ahead of the divergent exit.
pub(super) fn fold_early_return(code: &mut Vec<Instruction>) {
    let mut depth = 0i32;
    let mut single_arm = false;
    for (i, inst) in code.iter().enumerate() {
        match inst.opcode {
            Op::If | Op::Case => {
                if depth == 0 {
                    single_arm = inst.opcode == Op::If;
                }
                depth += 1;
            }
            Op::Else if depth == 1 => single_arm = false,
            Op::EndIf | Op::EndLoop => depth -= 1,
            Op::Loop => {
                if depth == 0 {
                    single_arm = false;
                }
                depth += 1;
            }
            Op::Ret
                if depth == 1
                    && single_arm
                    && i + 2 < code.len()
                    && code[i + 1].opcode == Op::EndIf
                    && inst.operands().is_empty()
                    && inst.precise_mask == 0
                    && !inst.saturate
                    && code[i + 2..].iter().any(|op| op.opcode == Op::Sample) =>
            {
                let end = code.remove(i + 1);
                code[i].opcode = Op::Else;
                code.insert(code.len() - 1, end);
                return;
            }
            _ => (),
        }
    }
}

// A terminal read-only else can run across a whole quad. The first arm then
// replaces its outputs for lanes that missed, with no live temporaries to merge.
pub(super) fn sampling_tail(body: &[Instruction]) -> Option<usize> {
    use Op::*;
    if body.last()?.opcode != EndIf {
        return None;
    }
    let mut depth = 0;
    let mut sample = false;
    for (i, inst) in body.iter().enumerate().rev() {
        match inst.opcode {
            EndIf => depth += 1,
            If | Case if depth == 1 => break,
            If | Case => depth -= 1,
            Else if depth == 1 => return sample.then_some(i),
            Sample => sample = true,
            op if memory::atomic_target(op).is_some() => break,
            Ret | Retc | Continue | Continuec | StoreStructured | StoreRaw | StoreUavTyped => break,
            _ => (),
        }
    }
    None
}

impl Emitter {
    // A masked self-copy keeps undefined lanes undefined. A conditional
    // initialization becomes available only on an edge proving its predicate.
    pub(super) fn conditional_move(
        &mut self,
        dst: &Operand,
        mask: u8,
        src: &[Operand],
        opcode: Op,
    ) -> Result<u8> {
        let lanes = channels(mask);
        let Some(old) = src.last() else {
            return Ok(mask);
        };
        if old.reg_type != Reg::Temp
            || old.indices != dst.indices
            || old.abs
            || old.negate
            || !lanes.iter().all(|&i| component(old, i).ok() == Some(i))
        {
            return Ok(mask);
        }
        plain(dst)?;
        let slot = index(dst, Reg::Temp)? as usize;
        let temp = *self.temps.get(slot).context("undeclared destination")?;
        if opcode == Op::Mov {
            ensure!(src.len() == 1, "invalid move");
            return Ok(0);
        }
        let [test, new, _] = src else {
            return Ok(mask);
        };
        if new.abs || new.negate {
            return Ok(mask);
        }
        plain(test)?;
        let mut remaining = mask;
        for &i in lanes {
            // Defined lanes still need the ordinary select on both paths.
            if temp[i as usize].is_some() {
                continue;
            }
            let predicate = self.lane(test, i)?;
            let value = self.lane(new, i)?;
            let (prior, pending) = self
                .guarded
                .get_or_insert_with(|| (predicate, Changes::new()));
            ensure!(*prior == predicate, "unrelated conditional initializations");
            pending.insert((slot, i as usize), Some(value));
            remaining &= !(1 << i);
        }
        Ok(remaining)
    }

    fn definition(&self, lane: Lane) -> Option<&ValueKey> {
        let Lane::Value {
            base: Base::Result { id, .. },
            component: None,
            ..
        } = lane
        else {
            return None;
        };
        self.pure
            .iter()
            .find_map(|(k, &(n, _))| (n == id).then_some(k))
    }

    fn opposite(&self, a: Lane, b: Lane) -> bool {
        use Op::*;
        let (Some(a_def), Some(b_def)) = (self.definition(a), self.definition(b)) else {
            return false;
        };
        let (left, right) = (Op::from_u32(a_def.opcode), Op::from_u32(b_def.opcode));
        match (left, right) {
            (Eq, Ne) | (Ne, Eq) | (IEq, INe) | (INe, IEq) => a_def.args == b_def.args,
            // Only comparisons guarantee all-zero or all-one bits.
            (Eq | Ne | Lt | Ge | IEq | INe | ILt | IGe | ULt | UGe, Not) => {
                b_def.args[0].values() == [a]
            }
            _ => false,
        }
    }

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
                let guard = if self.sampling_tail {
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
                let condition = if let [_, label] = ops {
                    ensure!(self.guarded.is_none(), "unproven switch initialization");
                    format!("{cond} == {}", self.read(label, &[0], Uint)?)
                } else {
                    let cmp = if inst.test_nonzero { "!=" } else { "==" };
                    format!("{cond} {cmp} 0u")
                };
                let mut before = Changes::new();
                if let Some((predicate, pending)) = self.guarded.take() {
                    let same = predicate == source.values()[0];
                    ensure!(
                        same || self.opposite(predicate, source.values()[0]),
                        "unproven conditional initialization"
                    );
                    for (key @ (r, c), value) in pending {
                        if let Some(parent) = self.branches.last_mut() {
                            parent.before.entry(key).or_insert(None);
                        }
                        if same == inst.test_nonzero {
                            self.temps[r][c] = value;
                            before.insert(key, None);
                        } else {
                            before.insert(key, value);
                        }
                    }
                }
                self.branches.push(Branch {
                    start: id,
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
                self.guarded = None;
                let branch = self.branches.last_mut().context("unexpected else")?;
                ensure!(branch.then_arm.is_none(), "duplicate else");
                let mut values = Changes::new();
                std::mem::swap(&mut self.interface.written, &mut branch.written);
                for (&(r, c), &old) in &branch.before {
                    values.insert((r, c), self.temps[r][c]);
                    self.temps[r][c] = old;
                }
                branch.then_arm = Some((std::mem::take(&mut self.body), values));
                self.pure.clear();
                self.indexed.clear();
                Ok(())
            }

            _ => bail!("invalid control instruction"),
        }
    }

    pub(super) fn merge(&mut self, join: &crate::liveness::Join) -> Result<()> {
        self.guarded = None;
        self.pure.clear();
        self.indexed.clear();
        let branch = self.branches.pop().context("unexpected endif")?;
        self.interface.merge_writes(
            &branch.written,
            self.stage == Stage::Vertex && branch.uniform,
        );
        let body = std::mem::replace(&mut self.body, branch.outer);
        let (mut yes, mut no, first) = match branch.then_arm {
            Some((code, values)) => (code, body, Some(values)),
            None => (body, String::new(), None),
        };
        if branch.quad_exit {
            // Only the non-exiting edge reaches the next instruction.
            for ((slot, c), old) in branch.before {
                self.temps[slot][c] = old;
            }
            self.line(format_args!("if (quad_any(hit{})) {{", branch.start))?;
            self.body.push_str(&yes);
            return self.line("}");
        }
        if self.sampling_tail && self.branches.is_empty() {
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
            self.line("if (quad_any(takeTail)) {")?;
            self.body.push_str(&no);
            self.line("}")?;
            self.line("if (!takeTail) {")?;
            if self.interface.has_outputs() {
                self.line("    out = saved;")?;
            }
            self.body.push_str(&yes);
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
                    let base = Base::Merge(self.merges);
                    self.merges += 1;
                    let ty = match (a, b) {
                        (Lane::Value { ty, .. }, Lane::Value { ty: other, .. }) if ty == other => {
                            ty
                        }
                        _ => Uint,
                    };
                    self.line(format_args!("{} {base};", ty.vector(1)))?;
                    writeln!(yes, "{:indent$}{base} = {};", "", expression(&[a], ty))?;
                    writeln!(no, "{:indent$}{base} = {};", "", expression(&[b], ty))?;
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
        self.body.push_str(&yes);
        if !no.is_empty() {
            self.line("} else {")?;
            self.body.push_str(&no);
        }
        self.line("}")
    }
}
