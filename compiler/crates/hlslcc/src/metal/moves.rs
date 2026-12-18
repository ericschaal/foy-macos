//! Carry undefined padding through copies. A conditional value is readable
//! only on a branch or select arm proving its predicate.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Guarded {
    test: Lane,
    nonzero: bool,
    pub value: Lane,
}

impl Guarded {
    pub(super) fn defined(self, defs: &Definitions, test: Lane, nonzero: bool) -> Option<bool> {
        if self.test == test {
            return Some(nonzero == self.nonzero);
        }
        let a = defs.scalar(self.test)?;
        let b = defs.scalar(test)?;
        use Op::*;
        let opposite = match (Op::from_u32(a.opcode), Op::from_u32(b.opcode)) {
            (Eq, Ne) | (Ne, Eq) | (IEq, INe) | (INe, IEq) => a.args == b.args,
            (_, Not) => b.args[0].values() == [self.test] && defs.is_mask(self.test),
            (Not, _) => a.args[0].values() == [test] && defs.is_mask(test),
            _ => false,
        };
        opposite.then_some(nonzero != self.nonzero)
    }
}

impl Definitions {
    // A bitwise complement negates a predicate only for all-zero/all-one masks.
    fn is_mask(&self, value: Lane) -> bool {
        use Op::*;
        let mut work = vec![value];
        let mut seen = BTreeSet::new();
        while let Some(v) = work.pop() {
            if matches!(v, Lane::Literal(0 | u32::MAX)) || !seen.insert(v) {
                continue;
            }
            let Some(key) = self.scalar(v) else {
                return false;
            };
            match Op::from_u32(key.opcode) {
                Eq | Ne | Lt | Ge | IEq | INe | ILt | IGe | ULt | UGe => (),
                And | Or | Xor | Not => work.extend(key.args.iter().map(|arg| arg.values()[0])),
                _ => return false,
            }
        }
        true
    }
}

impl Emitter {
    pub(super) fn copy_temp(&mut self, dst: &Operand, lanes: &[u8], src: &Operand) -> Result<()> {
        plain(dst)?;
        let from = index(src, Reg::Temp)? as usize;
        let to = index(dst, Reg::Temp)? as usize;
        let row = self.temps.get(from).context("undeclared temporary")?;
        // Snapshot all source lanes before writing an aliased destination.
        let mut values = [None; 4];
        let mut guards = [None; 4];
        for (i, &c) in lanes.iter().enumerate() {
            let k = component(src, c)? as usize;
            values[i] = row[k];
            guards[i] = self.guarded.get(&(from, k)).copied();
        }
        self.write_temp(dst, lanes, values)?;
        for (&c, guard) in lanes.iter().zip(guards) {
            if let Some(guard) = guard {
                self.guarded.insert((to, c as usize), guard);
            }
        }
        Ok(())
    }

    fn arm(&mut self, op: &Operand, c: u8, test: Lane, nonzero: bool) -> Result<Option<Lane>> {
        if op.reg_type != Reg::Temp {
            return self.lane(op, c).map(Some);
        }
        let r = index(op, Reg::Temp)? as usize;
        let k = component(op, c)? as usize;
        if let Some(guard) = self.guarded.get(&(r, k)) {
            let defined = guard
                .defined(&self.definitions, test, nonzero)
                .context("unrelated conditional initializations")?;
            return Ok(defined.then_some(guard.value));
        }
        Ok(self.temps.get(r).context("undeclared temporary")?[k])
    }

    pub(super) fn select_temp(
        &mut self,
        id: u32,
        inst: &Instruction,
        dst: &Operand,
        lanes: &[u8],
        [predicate, yes, no]: [&Operand; 3],
    ) -> Result<()> {
        plain(dst)?;
        plain(predicate)?;
        let slot = index(dst, Reg::Temp)? as usize;
        let mut args = Box::new(std::array::from_fn::<_, 3, _>(|_| Source {
            size: 0,
            lanes: [Lane::Literal(0); 4],
            abs: false,
            negate: false,
        }));
        let mut complete = 0;
        let mut pending = [None; 4];
        for &c in lanes {
            let test = self.lane(predicate, c)?;
            let a = self.arm(yes, c, test, true)?;
            let b = self.arm(no, c, test, false)?;
            if let (Some(a), Some(b)) = (a, b) {
                complete |= 1 << c;
                for (src, v) in args.iter_mut().zip([test, a, b]) {
                    src.lanes[src.size as usize] = v;
                    src.size += 1;
                }
            } else {
                let value = a.or(b).context("undefined temporary lane")?;
                pending[c as usize] = Some(Guarded {
                    test,
                    nonzero: a.is_some(),
                    value,
                });
            }
        }
        for (c, guard) in pending.into_iter().enumerate() {
            if let Some(guard) = guard {
                self.write_temp(dst, &[c as u8], [None])?;
                self.guarded.insert((slot, c), guard);
            }
        }
        if complete != 0 {
            self.number(id, inst, dst, channels(complete), args, false)?;
        }
        Ok(())
    }
}
