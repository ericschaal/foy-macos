//! Synthesize the RDEF section stripped by Unity. This is a private compiler
//! input. It never replaces the Windows bytecode stored inside the asset.
use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use unity_shader_plan::{InlineSampler, Relocation};

use super::{Container, Declarations};

#[derive(Debug)]
pub struct Resource {
    pub name: String,
    pub kind: u32,
    pub return_type: u32,
    pub dimension: u32,
    pub slot: u32,
}

impl Resource {
    pub fn new(
        name: impl Into<String>,
        kind: u32,
        return_type: u32,
        dimension: u32,
        slot: u32,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            return_type,
            dimension,
            slot,
        }
    }
}

pub struct ConstantBuffer {
    pub name: String,
    pub bytes: u32,
    pub variables: Vec<Variable>,
}

pub struct Variable {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub class: u16,
    pub ty: u16,
    pub rows: u16,
    pub cols: u16,
    pub array: u16,
}

pub struct Reflection {
    pub version: u32,
    pub compute: bool,
    pub resources: Vec<Resource>,
    pub constants: Vec<ConstantBuffer>,
}

pub fn sampler_name(state: u32) -> Result<String> {
    ensure!(
        state < 512 && state & 3 != 3,
        "unsupported inline sampler filter"
    );
    let filter = ["point", "linear", "trilinear"][(state & 3) as usize];
    let wrap = |shift: u32| {
        ["repeat", "clamp", "mirror"]
            .get(((state >> shift) & 3) as usize)
            .copied()
            .context("MirrorOnce requires a different sampler implementation")
    };
    let (u, v, w) = (wrap(2)?, wrap(4)?, wrap(6)?);
    let modes = if u == v && v == w {
        u.to_owned()
    } else {
        format!("{u}u_{v}v_{w}w")
    };
    let compare = if state & 256 != 0 { "_compare" } else { "" };
    Ok(format!("sampler_{filter}_{modes}{compare}"))
}

impl Container<'_> {
    pub fn graphics(&self, moves: &[Relocation], samplers: &[InlineSampler]) -> Result<Vec<u8>> {
        if self.chunk(b"RDEF").is_some() {
            ensure!(
                moves.is_empty() && samplers.is_empty(),
                "cannot extend an existing RDEF"
            );
            return Ok(self.bytes.to_vec());
        }
        let code = self.instructions()?;
        let mut d = Declarations::read(&code)?;
        for &Relocation(slot, _, _, target) in moves {
            let count = d
                .constants
                .get_mut(&u32::from(slot))
                .context("missing relocated constant buffer")?;
            *count = (*count).max(u32::from(target) + 1);
        }
        let mut constants = Vec::new();
        let mut resources = Vec::new();
        for (reg, n) in d.constants {
            ensure!(n <= 4096, "oversized constant buffer cb{reg}");
            let name = format!("cb{reg}");
            resources.push(Resource::new(&name, 0, 0, 0, reg));
            let var = Variable {
                name: format!("{name}_data"),
                offset: 0,
                size: n * 16,
                class: 1,
                ty: 3,
                rows: 1,
                cols: 4,
                array: n as u16,
            };
            constants.push(ConstantBuffer {
                name,
                bytes: n * 16,
                variables: vec![var],
            });
        }
        for (reg, (dim, ret)) in d.textures {
            resources.push(Resource::new(format!("tex{reg}"), 2, ret, dim, reg));
        }
        let mut names = BTreeMap::new();
        for &InlineSampler(slot, state) in samplers {
            let reg = u32::from(slot);
            let mode = d
                .samplers
                .get(&reg)
                .context("inline sampler is undeclared")?;
            ensure!(
                reg < 16 && (state & 256 != 0) == (*mode == 1),
                "inconsistent comparison sampler s{reg}"
            );
            let name = format!("{}_s{reg}", sampler_name(state)?);
            ensure!(
                names.insert(reg, name).is_none(),
                "duplicate sampler s{reg}"
            );
        }
        for reg in d.samplers.keys() {
            let name = names
                .remove(reg)
                .unwrap_or_else(|| format!("sampler_s{reg}"));
            resources.push(Resource::new(name, 3, 0, 0, *reg));
        }
        resources.extend(d.buffers);
        self.with_reflection(&Reflection {
            version: code.version,
            compute: false,
            resources,
            constants,
        })
    }
}

#[derive(Default)]
struct Strings<'a> {
    values: BTreeMap<&'a str, u32>,
    bytes: Vec<u8>,
}
impl<'a> Strings<'a> {
    fn offset(&mut self, base: u32, name: &'a str) -> Result<u32> {
        if let Some(&offset) = self.values.get(name) {
            return Ok(offset);
        }
        ensure!(!name.contains('\0'), "embedded zero in resource name");
        let offset = base
            .checked_add(u32::try_from(self.bytes.len())?)
            .context("reflection string overflow")?;
        self.values.insert(name, offset);
        self.bytes.extend_from_slice(name.as_bytes());
        self.bytes.push(0);
        Ok(offset)
    }
}

fn words<const N: usize>(out: &mut Vec<u8>, values: [u32; N]) {
    out.extend(values.into_iter().flat_map(u32::to_le_bytes));
}

impl Reflection {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let major = (self.version >> 4) & 15;
        let minor = self.version & 15;
        ensure!(matches!(major, 4 | 5), "unsupported Direct3D shader model");
        let version = if self.compute {
            0x4353_0000 | (major << 4) | minor
        } else {
            (major << 8) | minor
        };
        let resource_count = u32::try_from(self.resources.len())?;
        let cb_count = u32::try_from(self.constants.len())?;
        let nvars = u32::try_from(
            self.constants
                .iter()
                .map(|b| b.variables.len())
                .sum::<usize>(),
        )?;
        ensure!(
            resource_count <= 65536 && cb_count <= 65536 && nvars <= 1_000_000,
            "oversized reflection"
        );
        let var_size = if major >= 5 { 40 } else { 24 };
        let cb_base = 28 + resource_count * 32;
        let vars_base = cb_base + cb_count * 24;
        let types_base = vars_base + nvars * var_size;
        let strings_base = types_base + nvars * 16;
        let mut strings = Strings::default();
        let mut output = Vec::with_capacity(strings_base as usize);
        let creator = if self.compute { "RoR2-Mac" } else { "rdef" };
        words(
            &mut output,
            [
                cb_count,
                cb_base,
                resource_count,
                28,
                version,
                0,
                strings.offset(strings_base, creator)?,
            ],
        );
        for r in &self.resources {
            let name = strings.offset(strings_base, &r.name)?;
            let (samples, flags) = if r.kind == 2 { (u32::MAX, 12) } else { (0, 0) };
            words(
                &mut output,
                [
                    name,
                    r.kind,
                    r.return_type,
                    r.dimension,
                    samples,
                    r.slot,
                    1,
                    flags,
                ],
            );
        }
        let mut start = vars_base;
        for cb in &self.constants {
            let name = strings.offset(strings_base, &cb.name)?;
            let count = cb.variables.len() as u32;
            words(&mut output, [name, count, start, cb.bytes, 0, 0]);
            start += var_size * count;
        }
        let variables = self.constants.iter().flat_map(|b| &b.variables);
        for (i, var) in variables.clone().enumerate() {
            let name = strings.offset(strings_base, &var.name)?;
            words(
                &mut output,
                [name, var.offset, var.size, 2, types_base + i as u32 * 16, 0],
            );
            if major >= 5 {
                words(&mut output, [u32::MAX, 0, u32::MAX, 0]);
            }
        }
        for var in variables {
            output.extend(
                [var.class, var.ty, var.rows, var.cols, var.array, 0]
                    .into_iter()
                    .flat_map(u16::to_le_bytes),
            );
            words(&mut output, [0]);
        }
        ensure!(
            output.len() == strings_base as usize,
            "incorrect string table base"
        );
        output.extend(strings.bytes);
        output.resize(output.len().next_multiple_of(4), 0);
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_states_do_not_fall_back_to_default_sampling() -> Result<()> {
        assert_eq!(sampler_name(85)?, "sampler_linear_clamp");
        assert_eq!(sampler_name(0x155)?, "sampler_linear_clamp_compare");
        assert_eq!(
            sampler_name(38)?,
            "sampler_trilinear_clampu_mirrorv_repeatw"
        );
        for bad in [3, 12, 512] {
            assert!(sampler_name(bad).is_err());
        }
        Ok(())
    }
}
