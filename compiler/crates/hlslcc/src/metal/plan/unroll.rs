//! Expose literal table rows and individual raster-ordered operations before liveness.
use super::*;

fn is_ordered(op: &Operand, ordered: &BTreeSet<View>) -> bool {
    op.reg_type == Reg::Uav
        && matches!(op.indices.as_slice(), [Imm32(n)] if ordered.contains(&View::Uav(*n)))
}

pub(super) fn run(code: &mut Vec<Instruction>, ordered: &BTreeSet<View>) -> Result<()> {
    if (ordered.is_empty() && !tables::has_tables(code))
        || !code.iter().any(|i| i.opcode == Op::Loop)
    {
        return Ok(());
    }
    let mut out = Vec::with_capacity(code.len());
    let mut depth = 0usize;
    let mut i = 0;
    while let Some(inst) = code.get(i) {
        match inst.opcode {
            Op::Loop
                if i > 0
                    && (depth == 0 || ordered.is_empty())
                    && let Some(n) = unroll(&code[i - 1..], ordered, &mut out) =>
            {
                i += n;
                continue;
            }
            Op::Loop => depth += 1,
            Op::EndLoop => depth = depth.saturating_sub(1),
            // A dynamic Metal loop can replay an ordered write once per covered sample.
            _ if depth != 0 && inst.operands().iter().any(|op| is_ordered(op, ordered)) => {
                bail!("raster-ordered access requires a statically bounded loop")
            }
            _ => (),
        }
        out.push(inst.clone());
        i += 1;
    }
    *code = out;
    Ok(())
}

// Bound code growth to eight copies of at most 32 instructions.
const MAX_LOOP: usize = 32;
const MAX_TRIPS: u32 = 8;

// Prove a zero-based induction and substitute only its exact lane.
fn unroll(
    code: &[Instruction],
    ordered: &BTreeSet<View>,
    out: &mut Vec<Instruction>,
) -> Option<usize> {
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
    let mut expand = false;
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
            expand |= uses_counter(op) || is_ordered(op, ordered);
        }
    }
    if depth != 0 || !expand {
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
