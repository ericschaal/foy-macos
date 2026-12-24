//! Validate the container and normalize token encodings before decoding SM4/5.
use crate::{Stage, graphics};
use anyhow::{Context, Result, ensure};
use dxbc::shex::{self, Opcode, Program};

pub(super) fn word(bytes: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(
        bytes.get(..4).context("truncated DXBC word")?.try_into()?,
    ))
}

// dxbc 0.1 preserves the D3D11.2 tiled resource opcodes as raw numbers.
pub(super) const CHECK_MAPPED: Opcode = Opcode::Unknown(234);

pub(super) fn feedback_op(op: Opcode) -> Option<Opcode> {
    use Opcode::*;
    Some(match op {
        Unknown(219) => Gather4,
        Unknown(221) => Gather4Po,
        Unknown(223) => Ld,
        Unknown(225) => LdUavTyped,
        Unknown(228) => SampleL,
        Unknown(230) => Sample,
        Unknown(231) => SampleB,
        Unknown(232) => SampleD,
        _ => return None,
    })
}

pub(super) fn sampling(op: Opcode) -> bool {
    use Opcode::*;
    matches!(
        op,
        Sample
            | SampleL
            | SampleB
            | SampleD
            | SampleC
            | SampleCLz
            | Gather4
            | Gather4C
            | Gather4Po
            | Gather4PoC
    )
}

pub(super) fn resource_read(op: Opcode) -> bool {
    use Opcode::*;
    sampling(op)
        || matches!(
            op,
            Ld | LdMs
                | LdUavTyped
                | LdRaw
                | LdStructured
                | Resinfo
                | BufInfo
                | SampleInfo
                | SamplePos
        )
        || feedback_op(op).is_some()
}

// dxbc 0.1 drops empty modifiers and minimum precision on re-encode.
// Require byte equality everywhere else, including indices and literals.
fn round_trips(code: &[u8], program: &Program) -> Result<bool> {
    use shex::{OperandIndex, RegisterType as Reg};
    let encoded = shex::encode(program);
    if encoded == code {
        return Ok(true);
    }
    let mut normalized = Vec::with_capacity(code.len());
    normalized.extend_from_slice(&code[..8]);
    let mut rest = &code[8..];
    let mut min_precision = false;
    for inst in &program.instructions {
        let token = word(rest)?;
        let len = if inst.opcode == Opcode::CustomData {
            word(&rest[4..])?
        } else {
            (token >> 24) & 127
        };
        let (raw, next) = rest
            .split_at_checked(len as usize * 4)
            .context("truncated instruction")?;
        rest = next;
        let start = normalized.len();
        normalized.extend_from_slice(raw);
        if inst.opcode == Opcode::DclGlobalFlags {
            min_precision = token & (1 << 16) != 0;
        }
        let mut offset = start + 4;
        while word(&normalized[offset - 4..])? >> 31 != 0 {
            offset += 4;
            ensure!(offset <= normalized.len(), "truncated opcode extension");
        }
        for op in inst.operands() {
            if !op
                .indices
                .iter()
                .all(|i| matches!(i, OperandIndex::Imm32(_)))
            {
                break;
            }
            if word(&normalized[offset..])? >> 31 != 0 {
                let modifier = word(&normalized[offset + 4..])?;
                let direct = op.indices.len() == 1
                    && matches!(op.reg_type, Reg::Temp | Reg::Input | Reg::Output);
                let hint = modifier == 0x4001
                    || op.reg_type == Reg::Temp && matches!(modifier, 0x10001 | 0x14001);
                if direct && (modifier == 1 || min_precision && hint) {
                    normalized[offset + 3] &= 0x7f;
                    normalized.drain(offset + 4..offset + 8);
                    normalized[start + 3] -= 1;
                } else {
                    offset += 4;
                }
            }
            offset += 4 * (1 + op.indices.len() + op.immediate_values.len());
            ensure!(offset <= normalized.len(), "truncated direct operand");
        }
    }
    let len = (normalized.len() / 4) as u32;
    normalized[4..8].copy_from_slice(&len.to_le_bytes());
    Ok(rest.is_empty() && encoded == normalized)
}

pub(super) fn decode(
    bytes: &[u8],
    layout: crate::MetalLayout,
) -> Result<(Stage, Program, graphics::Interface)> {
    ensure!(
        bytes.starts_with(b"DXBC") && (32..=32 * 1024 * 1024).contains(&bytes.len()),
        "expected one DXBC container"
    );
    let count = word(&bytes[28..])? as usize;
    ensure!(
        word(&bytes[20..])? == 1
            && word(&bytes[24..])? as usize == bytes.len()
            && (1..=128).contains(&count)
            && 32 + 4 * count <= bytes.len(),
        "invalid DXBC header"
    );
    // Sort only the bounded offset table. A chunk may not overlap the
    // header or the previous payload, regardless of the table's order.
    let mut offsets = [0u32; 128];
    let mut end = 32 + 4 * count;
    let offsets = &mut offsets[..count];
    for (offset, field) in offsets.iter_mut().zip(bytes[32..end].as_chunks::<4>().0) {
        *offset = u32::from_le_bytes(*field);
    }
    offsets.sort_unstable();
    let mut shader = None;
    let mut signatures = [None, None];
    for &offset in offsets.iter() {
        let start = offset as usize;
        ensure!(start >= end, "overlapping DXBC chunks");
        let chunk = bytes.get(start..).context("invalid chunk offset")?;
        let (header, bytes) = chunk
            .split_at_checked(8)
            .context("truncated DXBC chunk header")?;
        let size = word(&header[4..])? as usize;
        let data = bytes.get(..size).context("truncated DXBC chunk")?;
        end = start + 8 + size;
        let tag = &header[..4];
        let signature = match tag {
            b"ISGN" => Some((0, "ISGN")),
            b"OSGN" => Some((1, "OSGN")),
            b"ISG1" => Some((0, "ISG1")),
            b"OSG1" => Some((1, "OSG1")),
            _ => None,
        };
        if let Some((index, tag)) = signature {
            ensure!(
                signatures[index].replace((tag, data)).is_none(),
                "duplicate signature"
            );
        }
        if matches!(tag, b"SHEX" | b"SHDR") {
            ensure!(shader.replace(data).is_none(), "multiple shader chunks");
        }
    }
    let code = shader.context("missing SHEX or SHDR")?;
    let stage = match word(code)? {
        0x50050 => Stage::Compute,
        0x10040 | 0x10041 | 0x10050 => Stage::Vertex,
        0x40 | 0x41 | 0x50 => Stage::Fragment,
        _ => anyhow::bail!("expected SM4.0/4.1/5.0 graphics or cs_5_0"),
    };
    layout.validate(stage)?;
    let interface = graphics::signatures(stage, signatures, layout)?;
    ensure!(
        word(&code[4..])? as usize * 4 == code.len(),
        "invalid token count"
    );
    let mut rest = &code[8..];
    let mut instructions = 0;
    let mut sample_info = Vec::new();
    let mut expanded = Vec::new();
    while !rest.is_empty() {
        let token = word(rest)?;
        let op = Opcode::from_u32(token & 0x7ff);
        // Bit 31 marks an extended opcode. Bound recursive relative operands
        // before the general-purpose decoder sees untrusted bytecode.
        let len = if op == Opcode::CustomData {
            let count = word(&rest[4..])? as usize;
            ensure!(
                token == 0x1835 && (6..=16386).contains(&count) && count % 4 == 2,
                "expected a bounded immediate constant buffer"
            );
            count
        } else {
            let len = ((token >> 24) & 0x7f) as usize;
            ensure!(
                (1..=32).contains(&len)
                    && (token >> 31 == 0
                        || (!matches!(op, Opcode::SampleInfo | Opcode::SamplePos)
                            && resource_read(op))),
                "invalid length or unsupported instruction extension {op:?}"
            );
            len
        };
        let instruction = rest.get(..len * 4).context("truncated instruction")?;
        // dxbc 0.1 parses threadgroup declarations as generic operands. Give
        // their trailing size words explicit immediate tokens for the decoder.
        if matches!(
            op,
            Opcode::DclThreadGroupSharedMemoryRaw | Opcode::DclThreadGroupSharedMemoryStructured
        ) {
            ensure!(
                stage == Stage::Compute
                    && matches!(token, 0x0400009f | 0x050000a0)
                    && word(&instruction[4..])? == 0x11f000,
                "invalid threadgroup declaration"
            );
            if expanded.is_empty() {
                expanded.extend_from_slice(&code[..code.len() - rest.len()]);
            }
            expanded.extend_from_slice(&(token + (((len - 3) as u32) << 24)).to_le_bytes());
            expanded.extend_from_slice(&instruction[4..12]);
            for value in instruction[12..].as_chunks::<4>().0 {
                expanded.extend_from_slice(&0x4001u32.to_le_bytes());
                expanded.extend_from_slice(value);
            }
        } else if !expanded.is_empty() {
            expanded.extend_from_slice(instruction);
        }
        rest = rest.get(len * 4..).context("truncated instruction")?;
        if op == Opcode::SampleInfo {
            sample_info.push((instructions, (token >> 11) & 1));
        }
        instructions += 1;
        ensure!(instructions <= 16384, "instruction budget exceeded");
    }
    let code = if expanded.is_empty() {
        code
    } else {
        let len = (expanded.len() / 4) as u32;
        expanded[4..8].copy_from_slice(&len.to_le_bytes());
        &expanded
    };
    let mut program = shex::decode(code).map_err(|e| anyhow::anyhow!("{e}"))?;
    // dxbc 0.1 decodes the return type bits for resinfo only. Recover
    // sample_info_uint before the lossless round-trip check.
    for (i, mode) in sample_info {
        let inst = program
            .instructions
            .get_mut(i)
            .context("missing sample info")?;
        ensure!(inst.opcode == Opcode::SampleInfo, "invalid sample info");
        inst.resinfo_return_type = Some(mode);
    }
    ensure!(
        program.warnings.is_empty() && round_trips(code, &program)?,
        "lossy or malformed instruction stream"
    );
    Ok((stage, program, interface))
}

#[test]
fn only_widen_recognized_precision_hints_at_direct_operand_boundaries() -> Result<()> {
    let accepts = |ops: &[u32], min_precision| {
        let flags = if min_precision {
            0x0101086a
        } else {
            0x0100086a
        };
        let bytes: Vec<_> = [0x50050, ops.len() as u32 + 3, flags]
            .into_iter()
            .chain(ops.iter().copied())
            .flat_map(u32::to_le_bytes)
            .collect();
        shex::decode(&bytes).is_ok_and(|program| {
            program.warnings.is_empty() && round_trips(&bytes, &program).unwrap_or(false)
        })
    };
    let mov = [0x07000036, 0x80102032, 0x4001, 0, 0x80101046, 0x4001, 1];
    assert!(accepts(&mov, true));
    assert!(!accepts(&mov, false));
    let mad = [
        0x0a000032, 0x100012, 0, 0x8010000a, 1, 0, 0x4001, 1, 0x4001, 0,
    ];
    assert!(accepts(&mad, false));
    let load = [
        0x8a00002d, 0x800000c2, 0x155543, 0x100032, 5, 0x80100e46, 0x10001, 4, 0x107e46, 2,
    ];
    assert!(accepts(&load, true));
    assert!(!accepts(&load, false));
    let literal = [
        0x09000036, 0x80100012, 0x4001, 0, 0x4002, 0x80100012, 0x4001, 0, 0,
    ];
    assert!(accepts(&literal, true));
    let mut bad = literal;
    bad[1] |= 1 << 8; // reserved mask bit still fails beside a valid hint
    assert!(!accepts(&bad, true));
    assert!(!accepts(&[0x03000062, 0x80101032, 0x4001], true));
    for modifier in [0x4002, 0x4041, 0x10001, 0x80004001] {
        assert!(!accepts(&[0x04000062, 0x80101032, modifier, 0], true));
    }
    Ok(())
}
