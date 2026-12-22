//! Work backwards from each join. A branch only needs to merge lanes read
//! later, before their next unconditional overwrite.
use anyhow::{Context, Result, ensure};
use dxbc::shex::{
    ComponentSelect as Select, Instruction, InstructionKind, Opcode,
    OperandIndex::{Imm32, Relative, RelativePlusImm},
    RegisterType,
};
use std::collections::BTreeMap;

pub struct Join {
    pub live: Vec<u8>,
    pub fallback: Option<Fallback>,
}

// Lanes read before overwrite on the two paths of a following flag test.
#[derive(Clone)]
pub struct Fallback {
    pub reg: usize,
    pub lane: usize,
    pub zero: Vec<u8>,
    pub ones: Vec<u8>,
}

#[derive(Default)]
pub struct Liveness {
    pub joins: BTreeMap<usize, Join>,
    pub last_read: Vec<usize>,
}

pub fn analyze(code: &[Instruction]) -> Result<Liveness> {
    let mut result = BTreeMap::new();
    if !code.iter().any(|i| i.opcode == Opcode::EndIf) {
        return Ok(Liveness::default());
    }
    let n = code
        .iter()
        .find_map(|i| match i.kind {
            InstructionKind::DclTemps { count } => Some(count as usize),
            _ => None,
        })
        .unwrap_or(0);
    ensure!(n <= 4096, "invalid temporary count");
    let mut live = vec![0u8; n];
    let mut last_read = vec![0; n];
    let mut branches = Vec::new();
    let mut fallback = None;
    for (id, inst) in code.iter().enumerate().rev() {
        let next = fallback.take();
        match inst.opcode {
            // Conservatively keep every lane at a back edge and at each loop exit.
            Opcode::EndLoop
            | Opcode::Break
            | Opcode::Breakc
            | Opcode::Continue
            | Opcode::Continuec => live.fill(15),
            Opcode::EndIf => {
                ensure!(branches.len() < 64, "excessive nesting");
                result.insert(
                    id,
                    Join {
                        live: live.clone(),
                        fallback: next,
                    },
                );
                fallback = result[&id].fallback.clone();
                branches.push((id, None));
            }
            Opcode::Else => {
                let (end, alternate) = branches.last_mut().context("unexpected else")?;
                ensure!(alternate.is_none(), "duplicate else");
                let join = &result[end];
                *alternate = Some(std::mem::replace(&mut live, join.live.clone()));
                fallback = join.fallback.clone();
            }
            Opcode::If | Opcode::Case => {
                let (end, alternate) = branches.pop().context("unclosed if")?;
                let other = alternate.as_ref().unwrap_or(&result[&end].live);
                if id > 0
                    && matches!(
                        code[id - 1].opcode,
                        Opcode::EndIf | Opcode::Mov | Opcode::Not
                    )
                    && let [test] = inst.operands()
                    && test.reg_type == RegisterType::Temp
                    && !test.negate
                    && !test.abs
                    && let [Imm32(r)] = test.indices.as_slice()
                    && let Ok(c) = crate::values::component(test, 0)
                {
                    let (zero, ones) = if inst.test_nonzero {
                        (other, &live)
                    } else {
                        (&live, other)
                    };
                    fallback = Some(Fallback {
                        reg: *r as usize,
                        lane: c as usize,
                        zero: zero.clone(),
                        ones: ones.clone(),
                    });
                }
                for (a, b) in live.iter_mut().zip(other) {
                    *a |= *b;
                }
            }
            Opcode::Mov | Opcode::Not => {
                if let Some(mut flag) = next
                    && let [dst, src] = inst.operands()
                    && !inst.saturate
                    && !src.abs
                    && !src.negate
                    && dst.reg_type == RegisterType::Temp
                    && src.reg_type == RegisterType::Temp
                    && dst.indices.as_slice() == [Imm32(flag.reg as u32)]
                    && src.indices == dst.indices
                    && dst.components == Select::Mask(1 << flag.lane)
                    && crate::values::component(src, flag.lane as u8).ok() == Some(flag.lane as u8)
                {
                    if inst.opcode == Opcode::Not {
                        std::mem::swap(&mut flag.zero, &mut flag.ones);
                    }
                    fallback = Some(flag);
                }
            }
            _ => (),
        }
        // A first destination's table index is a source even if the second
        // destination overwrites it. Process that read after the register kill.
        let (table, rest) = match inst.operands() {
            [dst, rest @ ..] if dst.reg_type == RegisterType::IndexableTemp => (Some(dst), rest),
            ops => (None, ops),
        };
        for op in rest.iter().chain(table) {
            let op = match op.indices.as_slice() {
                [Imm32(_), Relative(addr) | RelativePlusImm(_, addr)]
                | [Relative(addr) | RelativePlusImm(_, addr)] => addr.as_ref(),
                _ => op,
            };
            if op.reg_type != RegisterType::Temp {
                continue;
            }
            let [Imm32(reg)] = op.indices.as_slice() else {
                anyhow::bail!("indirect temporary")
            };
            let mask = live
                .get_mut(*reg as usize)
                .context("undeclared temporary")?;
            if !matches!(op.components, Select::Mask(_)) {
                last_read[*reg as usize] = last_read[*reg as usize].max(id);
            }
            match op.components {
                Select::Mask(bits) => *mask &= !bits,
                Select::Scalar(i) => *mask |= 1 << i,
                Select::Swizzle(sw) => {
                    for i in sw {
                        *mask |= 1 << i;
                    }
                }
                _ => *mask = 15,
            }
        }
    }
    ensure!(branches.is_empty(), "unexpected endif");
    Ok(Liveness {
        joins: result,
        last_read,
    })
}
