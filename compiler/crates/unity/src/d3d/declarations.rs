//! Resource declarations and append/consume counters are separate signals.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use dxbc::shex::Opcode::{self, *};

use super::{Instructions, Resource, opcode};

#[derive(Default)]
pub struct Declarations {
    pub constants: BTreeMap<u32, u32>,
    pub textures: BTreeMap<u32, (u32, u32)>,
    pub samplers: BTreeMap<u32, u32>,
    pub buffers: Vec<Resource>,
}

fn tail(mut words: &[u32]) -> Result<&[u32]> {
    loop {
        let (&token, rest) = words.split_first().context("truncated opcode or operand")?;
        if token >> 31 == 0 {
            return Ok(rest);
        }
        words = rest;
    }
}

fn direct_uav(words: &[u32]) -> Result<u32> {
    let &operand = words.first().context("missing UAV")?;
    let [index] = tail(words)? else {
        bail!("expected a direct UAV index")
    };
    ensure!(
        (operand >> 12) & 255 == 30 && (operand >> 20) & 31 == 1,
        "unsupported UAV operand"
    );
    Ok(*index)
}

fn counter_uav(words: &[u32]) -> Result<u32> {
    let &token = words.first().context("missing counter destination")?;
    let (kind, dims) = ((token >> 12) & 255, (token >> 20) & 3);
    ensure!(
        matches!((kind, dims), (0 | 2, 1) | (3, 2) | (13, 0)),
        "invalid counter destination"
    );
    let mut operands = tail(words)?;
    for dimension in 0..dims {
        let mode = (token >> (22 + 3 * dimension)) & 7;
        ensure!(
            matches!(mode, 0 | 2 | 3),
            "unsupported counter destination index"
        );
        if mode != 2 {
            operands = operands.get(1..).context("missing immediate index")?;
        }
        if mode != 0 {
            let &index = operands.first().context("missing relative index")?;
            ensure!((index >> 20) & 31 == 1, "unsupported relative index");
            operands = tail(operands)?
                .get(1..)
                .context("truncated relative index")?;
        }
    }
    direct_uav(operands)
}

fn dimension(token: u32) -> Result<u32> {
    let kind = ((token >> 11) & 31) as usize;
    [0, 1, 2, 4, 6, 8, 9, 3, 5, 7, 10]
        .get(kind)
        .copied()
        .filter(|&v| v > 0)
        .context("unknown D3D resource dimension")
}

fn buffer_type(op: Opcode) -> Option<u32> {
    Some(match op {
        DclUnorderedAccessViewTyped => 4,
        DclUnorderedAccessViewRaw => 8,
        DclUnorderedAccessViewStructured => 6,
        DclResourceRaw => 7,
        DclResourceStructured => 5,
        _ => return None,
    })
}

impl Declarations {
    pub fn read(code: &Instructions) -> Result<Self> {
        let mut data = Self::default();
        let mut uavs = BTreeMap::new();
        let mut counters = BTreeSet::new();
        for row in code.rows() {
            let token = row[0];
            let op = opcode(token);
            if matches!(op, ImmAtomicAlloc | ImmAtomicConsume) {
                counters.insert(counter_uav(tail(row)?)?);
                continue;
            }
            if !matches!(op, DclResource | DclConstantBuffer | DclSampler)
                && buffer_type(op).is_none()
            {
                continue;
            }
            let operand = tail(row)?;
            let indices = tail(operand)?;
            let &slot = indices.first().context("missing declaration register")?;
            ensure!(
                indices.len() >= 2
                    || matches!(op, DclSampler | DclUnorderedAccessViewRaw | DclResourceRaw),
                "truncated declaration"
            );
            let return_type = row[row.len() - 1] & 15;
            match op {
                DclConstantBuffer => {
                    data.constants.insert(slot, indices[1]);
                }
                DclResource => {
                    data.textures.insert(slot, (dimension(token)?, return_type));
                }
                DclSampler => {
                    data.samplers.insert(slot, (token >> 11) & 15);
                }
                _ => {
                    let kind = buffer_type(op).context("unknown buffer type")?;
                    let writable = matches!(kind, 4 | 6 | 8);
                    if kind == 6 {
                        direct_uav(&operand[..operand.len() - 1])?;
                        if token & 0x0080_0000 != 0 {
                            counters.insert(slot);
                        }
                    }
                    if writable {
                        ensure!(
                            uavs.insert(slot, data.buffers.len()).is_none(),
                            "duplicate UAV u{slot}"
                        );
                    }
                    let name = if writable {
                        format!("uav{slot}")
                    } else {
                        format!("buf{slot}")
                    };
                    let (ret, dim) = if kind == 4 {
                        (return_type, dimension(token)?)
                    } else {
                        (6, 1)
                    };
                    data.buffers.push(Resource::new(name, kind, ret, dim, slot));
                }
            }
        }
        for slot in counters {
            let index = uavs
                .get(&slot)
                .with_context(|| format!("counter u{slot} has no UAV"))?;
            let buffer = &mut data.buffers[*index];
            ensure!(buffer.kind == 6, "counter u{slot} needs a structured UAV");
            buffer.kind = 11;
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn declarations(extra: &[u32]) -> Result<Declarations> {
        let mut words = vec![0x50050, 0, 0x0400009e, 0x0011e000, 2, 16];
        words.extend_from_slice(extra);
        words[1] = words.len() as u32;
        let data = words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect::<Vec<_>>();
        Declarations::read(&Instructions::new(&data)?)
    }

    #[test]
    fn counter_is_a_direct_uav_use_only() -> Result<()> {
        for op in [0x050000b2, 0x050000b3] {
            let alloc = [op, 0x00100012, 0, 0x0011e000, 2];
            assert_eq!(declarations(&alloc)?.buffers[0].kind, 11);
            let mut custom = vec![0x35, 7];
            custom.extend(alloc);
            assert_eq!(declarations(&custom)?.buffers[0].kind, 6);
        }
        assert!(declarations(&[0x050000b2, 0x00100012, 0, 0x0011e000, 5]).is_err());
        assert!(declarations(&[0x050000b2, 0x00100012, 0, 0x00107000, 2]).is_err());
        assert!(declarations(&[0x35, 0]).is_err());
        Ok(())
    }
}
