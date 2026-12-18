//! Experimental SM4/5 to Metal compiler. Accepts stripped DXBC.
//! D3D register numbers identify resources independently of reflection names.
mod alu;
mod graphics;
mod liveness;
mod metal;
mod values;

use anyhow::{Context, Result, ensure};
use dxbc::shex::{self, Opcode, Program};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Vertex,
    Fragment,
    #[default]
    Compute,
}

/// Metal vector type and slot in the stage interface.
pub type Slot = (&'static str, u32);

#[derive(Debug, Serialize)]
pub struct Shader {
    pub stage: Stage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<[u32; 3]>,
    /// Minimum constant buffer length in bytes, indexed by b register.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub constants: BTreeMap<u32, u32>,
    /// Byte stride of each device buffer. Zero denotes a raw byte-address view.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub strides: BTreeMap<String, u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<Slot>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<Slot>,
    /// Metal sampler slots requiring a caller-selected depth comparison function.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub comparison_samplers: Vec<u32>,
    /// D3D register to Metal slot. For structured buffers, sizes[slot] is the view length in bytes.
    pub bindings: BTreeMap<String, u32>,
    pub msl: String,
}

fn word(bytes: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(
        bytes.get(..4).context("truncated DXBC word")?.try_into()?,
    ))
}

// dxbc 0.1 preserves the D3D11.2 tiled resource opcodes as raw numbers.
const CHECK_MAPPED: Opcode = Opcode::Unknown(234);

fn feedback_op(op: Opcode) -> Option<Opcode> {
    use Opcode::*;
    Some(match op {
        Unknown(219) => Gather4,
        Unknown(223) => Ld,
        Unknown(225) => LdUavTyped,
        Unknown(228) => SampleL,
        Unknown(230) => Sample,
        Unknown(231) => SampleB,
        Unknown(232) => SampleD,
        _ => return None,
    })
}

// dxbc 0.1 drops minimum precision on re-encode. Widen only explicit min16f
// stage I/O on direct operands, then round-trip the entire normalized stream.
fn widen_io(instruction: &mut Vec<u8>, mov: bool) -> Result<()> {
    let mut offset = 4;
    for _ in 0..=usize::from(mov) {
        let token = word(&instruction[offset..])?;
        match token & 0xffff_f000 {
            0x8010_1000 | 0x8010_2000 if word(&instruction[offset + 4..])? == 0x4001 => {
                instruction[offset + 3] &= 0x7f;
                instruction.drain(offset + 4..offset + 8);
                instruction[3] -= 1;
            }
            0x0010_0000 | 0x0010_1000 | 0x0010_2000 => (),
            _ => break,
        }
        offset += 8;
        ensure!(offset <= instruction.len(), "truncated direct operand");
    }
    Ok(())
}

fn decode(bytes: &[u8]) -> Result<(Stage, Program, graphics::Interface)> {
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
    let interface = graphics::signatures(stage, signatures)?;
    ensure!(
        word(&code[4..])? as usize * 4 == code.len(),
        "invalid token count"
    );
    let mut rest = &code[8..];
    let mut instructions = 0;
    let mut sample_info = Vec::new();
    let mut expanded = Vec::new();
    let mut min_precision = false;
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
                        || feedback_op(op).is_some()
                        || matches!(
                            op,
                            Opcode::Sample
                                | Opcode::SampleL
                                | Opcode::SampleB
                                | Opcode::SampleD
                                | Opcode::SampleC
                                | Opcode::SampleCLz
                                | Opcode::Gather4
                                | Opcode::Gather4C
                                | Opcode::Ld
                                | Opcode::LdMs
                                | Opcode::LdUavTyped
                                | Opcode::LdRaw
                                | Opcode::LdStructured
                                | Opcode::Resinfo
                                | Opcode::BufInfo
                        )),
                "invalid length or unsupported instruction extension {op:?}"
            );
            len
        };
        let instruction = rest.get(..len * 4).context("truncated instruction")?;
        if op == Opcode::DclGlobalFlags {
            min_precision = token & (1 << 16) != 0;
        }
        let mut widened;
        let instruction = if min_precision
            && matches!(op, Opcode::DclInputPs | Opcode::DclOutput | Opcode::Mov)
        {
            widened = instruction.to_vec();
            widen_io(&mut widened, op == Opcode::Mov)?;
            if expanded.is_empty() {
                expanded.extend_from_slice(&code[..code.len() - rest.len()]);
            }
            &widened[..]
        } else {
            instruction
        };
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
        program.warnings.is_empty() && shex::encode(&program) == code,
        "lossy or malformed instruction stream"
    );
    Ok((stage, program, interface))
}

/// Translate one DXBC stage. Unsupported instructions fail the whole translation.
pub fn translate(bytes: &[u8]) -> Result<Shader> {
    let (stage, p, interface) = decode(bytes)?;
    metal::emit(stage, p, interface)
}

#[cfg(test)]
mod tests;
