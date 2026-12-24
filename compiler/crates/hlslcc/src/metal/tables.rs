//! Promote fully addressed tables to ordinary registers and classify remaining writes.
//! Run before liveness so loop-carried rows and conditional writes use normal joins.
use super::*;

pub(super) fn has_tables(code: &[Instruction]) -> bool {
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
    for inst in code {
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
        } else {
            started |= matches!(inst.kind, Kind::Generic { .. });
            out.push(inst.clone());
        }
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
