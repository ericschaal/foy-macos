//! Promote fully addressed tables to ordinary registers and classify remaining writes.
//! Run before liveness so loop-carried rows and conditional writes use normal joins.
use super::*;

// Bound code growth to eight copies of at most 32 instructions.
const MAX_LOOP: usize = 32;
const MAX_TRIPS: u32 = 8;

// Prove a zero-based induction and substitute only its exact lane.
fn unroll(code: &[Instruction], out: &mut Vec<Instruction>) -> Option<usize> {
    let [init, start, cmp, edge, tail @ ..] = code else {
        return None;
    };
    let end = tail
        .iter()
        .take(MAX_LOOP)
        .position(|i| i.opcode == Op::EndLoop)?;
    let (step, body) = tail[..end].split_last()?;
    let ([initial, zero], [test, counter, bound], [flag], [next, old, one]) = (
        init.operands(),
        cmp.operands(),
        edge.operands(),
        step.operands(),
    ) else {
        return None;
    };
    let Select::Scalar(lane) = counter.components else {
        return None;
    };
    let Select::Scalar(bit) = flag.components else {
        return None;
    };
    let [limit @ 1..=MAX_TRIPS] = bound.immediate_values.as_slice() else {
        return None;
    };
    let writes = |o: &Operand| {
        o.reg_type == Reg::Temp
            && o.indices == counter.indices
            && matches!(o.components, Select::Mask(m) if m & (1 << lane) != 0)
    };
    if init.opcode != Op::Mov
        || start.opcode != Op::Loop
        || !matches!(cmp.opcode, Op::IGe | Op::UGe)
        || edge.opcode != Op::Breakc
        || !edge.test_nonzero
        || step.opcode != Op::Iadd
        || !start.operands().is_empty()
        || !tail[end].operands().is_empty()
        || [init, start, cmp, edge, step, &tail[end]]
            .iter()
            .any(|i| i.saturate || i.precise_mask != 0)
    {
        return None;
    }
    if counter.reg_type != Reg::Temp
        || !writes(initial)
        || !writes(next)
        || next.components != Select::Mask(1 << lane)
        || counter != old
        || test.reg_type != Reg::Temp
        || flag.reg_type != Reg::Temp
        || test.indices != flag.indices
        || test.components != Select::Mask(1 << bit)
        || writes(test)
        || plain(flag).is_err()
        || plain(counter).is_err()
    {
        return None;
    }
    if [zero, one, bound]
        .iter()
        .any(|o| o.reg_type != Reg::Immediate32 || plain(o).is_err())
        || zero
            .immediate_values
            .get(component(zero, lane).ok()? as usize)?
            != &0
        || one.immediate_values.as_slice() != [1]
    {
        return None;
    }
    let mut depth = 0usize;
    let mut indexed = false;
    let uses_counter = |op: &Operand| {
        op.reg_type == Reg::IndexableTemp
            && matches!(op.indices.as_slice(), [Imm32(_), Relative(r)] if **r == *counter)
    };
    for inst in body {
        if !matches!(inst.kind, Kind::Generic { .. }) {
            return None;
        }
        match inst.opcode {
            Op::If => depth += 1,
            Op::Else if depth > 0 => (),
            Op::EndIf => depth = depth.checked_sub(1)?,
            Op::Else
            | Op::Case
            | Op::Loop
            | Op::Break
            | Op::Breakc
            | Op::Continue
            | Op::Continuec
            | Op::Ret
            | Op::Retc => return None,
            _ => (),
        }
        for op in inst.operands() {
            if writes(op) {
                return None;
            }
            indexed |= uses_counter(op);
        }
    }
    if depth != 0 || !indexed {
        return None;
    }
    for i in 0..*limit {
        out.push(cmp.clone());
        for mut inst in body.iter().cloned() {
            let Kind::Generic { operands } = &mut inst.kind else {
                unreachable!()
            };
            for op in operands {
                if uses_counter(op) {
                    op.indices[1] = Imm32(i);
                }
            }
            out.push(inst);
        }
        out.push(step.clone());
    }
    out.push(cmp.clone()); // The comparison result can remain live after the loop.
    Some(4 + end)
}

fn has_tables(code: &[Instruction]) -> bool {
    code.iter()
        .any(|i| matches!(i.kind, Kind::DclIndexableTemp { .. }))
}

pub(super) fn scalarize(code: &[Instruction]) -> Option<Vec<Instruction>> {
    if !has_tables(code) {
        return None;
    }
    let original = code.iter().find_map(|i| match i.kind {
        Kind::DclTemps {
            count: n @ 1..=4096,
        } => Some(n),
        _ => None,
    })?;
    let mut count = original;
    let mut slots = BTreeMap::new();
    let mut out = Vec::with_capacity(code.len());
    let mut started = false;
    let mut i = 0;
    while let Some(inst) = code.get(i) {
        if let Kind::DclIndexableTemp {
            reg,
            size,
            components,
        } = inst.kind
        {
            if started
                || reg >= 4096
                || size == 0
                || components != 4
                || size > 4096 - count
                || slots.insert(reg, (count, size)).is_some()
            {
                return None;
            }
            count += size;
        } else if inst.opcode == Op::Loop
            && i > 0
            && let Some(n) = unroll(&code[i - 1..], &mut out)
        {
            i += n;
            continue;
        } else {
            started |= matches!(inst.kind, Kind::Generic { .. });
            out.push(inst.clone());
        }
        i += 1;
    }
    // Every remaining reference must have a literal row and refer to a
    // declared array. Otherwise leave the original program untouched.
    for inst in &mut out {
        if let Kind::DclTemps { count: n } = &mut inst.kind {
            *n = count;
        }
        let Kind::Generic { operands } = &mut inst.kind else {
            continue;
        };
        for op in operands {
            // Fresh slots must never make an undeclared source register valid.
            let invalid = |o: &Operand| {
                o.reg_type == Reg::Temp && !index(o, Reg::Temp).is_ok_and(|r| r < original)
            };
            if invalid(op)
                || op
                    .indices
                    .iter()
                    .any(|idx| matches!(idx, Relative(r) | RelativePlusImm(_,r) if invalid(r)))
            {
                return None;
            }
            if op.reg_type == Reg::IndexableTemp {
                let [Imm32(slot), Imm32(row)] = op.indices.as_slice() else {
                    return None;
                };
                let (base, size) = slots.get(slot)?;
                if row >= size {
                    return None;
                }
                op.reg_type = Reg::Temp;
                op.indices[0] = Imm32(base + row);
                op.indices.truncate(1);
            }
        }
    }
    Some(out)
}

// Only unconditional, first writes of constants before any read may initialize
// a fixed table. Classify the final instruction stream once, before lowering.
pub(super) fn mutable_slots(code: &[Instruction]) -> BTreeSet<u32> {
    let mut mutable = BTreeSet::new();
    if !has_tables(code) {
        return mutable;
    }
    let mut depth = 0usize;
    let mut read = BTreeSet::new();
    let mut written = BTreeMap::new();
    for inst in code {
        match inst.opcode {
            Op::If | Op::Case | Op::Loop => depth += 1,
            Op::EndIf | Op::EndLoop => depth = depth.saturating_sub(1),
            _ => (),
        }
        let Kind::Generic { operands } = &inst.kind else {
            continue;
        };
        for (i, operand) in operands.iter().enumerate() {
            let (Reg::IndexableTemp, [Imm32(slot), rest @ ..]) =
                (operand.reg_type, operand.indices.as_slice())
            else {
                continue;
            };
            let Select::Mask(bits) = operand.components else {
                read.insert(*slot);
                continue;
            };
            if let [Imm32(row)] = rest
                && depth == 0
                && !read.contains(slot)
                && i == 0
                && inst.opcode == Op::Mov
                && !inst.saturate
                && operands.get(1).is_some_and(|src| {
                    !src.abs
                        && !src.negate
                        && matches!(src.reg_type, Reg::Immediate32 | Reg::ConstantBuffer)
                        && src.indices.iter().all(|i| matches!(i, Imm32(_)))
                })
            {
                let seen = written.entry((*slot, *row)).or_insert(0);
                if *seen & bits == 0 {
                    *seen |= bits;
                    continue;
                }
            }
            mutable.insert(*slot);
        }
    }
    mutable
}
