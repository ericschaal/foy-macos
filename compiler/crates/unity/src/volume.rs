//! Preserve the source color on discarded pixels of a proven full-screen
//! volume composite. A Metal render target can start with undefined contents.
//! Unknown state, signatures, or data flow leave the shader unchanged.
use std::collections::BTreeSet;

use crate::{
    blob::Table,
    d3d::{Container, Instructions},
    graphics::Lowered,
    params::{Binding, CONSTANT, Names, Parameters, TEXTURE},
    passes::{self, Field, Semantic, dx_at, fields},
    schema::{SerializedPass, SerializedShaderFloatValue, Shader},
};
use anyhow::Result;

#[cfg(test)]
mod tests;

const TEMP: u32 = 0x00100002;
const OUTPUT: u32 = 0x00102002;
const TEMP_RGBA: u32 = 0x00100e46;
const TEMP_RGB: u32 = 0x00100246;
const TEMP_A: u32 = 0x00100ff6;
const UV: u32 = 0x00101046;
const RESOURCE: u32 = 0x00107e46;
const SAMPLER: u32 = 0x00106000;
const RET: [u32; 1] = [0x0100003e];

fn fixed(value: &SerializedShaderFloatValue, expected: f32) -> bool {
    value.val == expected && matches!(value.name.as_str(), "" | "<noninit>")
}

pub fn full_overwrite(pass: &SerializedPass) -> bool {
    let s = &pass.state;
    let b = &s.rt_blend0;
    pass.ty == 0
        && pass.program_mask == passes::GRAPHICS
        && pass.tags.tags.is_empty()
        && s.tags.tags.is_empty()
        && pass.use_name.is_empty()
        && pass.texture_name.is_empty()
        && !pass.has_instancing_variant
        && !pass.has_procedural_instancing_variant
        && !s.rt_separate_blend
        && !s.lighting
        && fixed(&s.z_test, 8.)
        && fixed(&s.z_write, 0.)
        && fixed(&s.alpha_to_mask, 0.)
        && (fixed(&s.culling, 0.) || fixed(&s.culling, 2.))
        && fixed(&b.src_blend, 1.)
        && fixed(&b.dest_blend, 0.)
        && fixed(&b.src_blend_alpha, 1.)
        && fixed(&b.dest_blend_alpha, 0.)
        && fixed(&b.blend_op, 0.)
        && fixed(&b.blend_op_alpha, 0.)
        && fixed(&b.col_mask, 15.)
        && [&s.stencil_op, &s.stencil_op_front, &s.stencil_op_back]
            .into_iter()
            .all(|op| {
                fixed(&op.comp, 8.)
                    && fixed(&op.fail, 0.)
                    && fixed(&op.pass, 0.)
                    && fixed(&op.z_fail, 0.)
            })
}

fn field(name: &str, system: u32, mask: u8, reg: u32, used: u8) -> Field {
    (
        Semantic {
            name: name.into(),
            index: 0,
            system,
            ty: 3,
            mask,
        },
        reg,
        used,
    )
}
fn uv(used: u8) -> Field {
    field("TEXCOORD", 0, 3, 1, used)
}
fn position() -> Field {
    field("SV_POSITION", 1, 15, 0, 0)
}

fn op(row: &[u32]) -> u32 {
    row[0] & 0x7ff
}

struct Sequence<'a> {
    decls: Vec<&'a [u32]>,
    count: u32,
    body: Vec<&'a [u32]>,
}
impl<'a> Sequence<'a> {
    fn parse(dx: &Container<'_>, code: &'a Instructions, stage: u32) -> Option<Self> {
        let model = if dx.chunk(b"SHDR").is_some() {
            0x40
        } else {
            0x50
        };
        if dx.section_count() != 3 || code.version != stage | model {
            return None;
        }
        let mut rows = code.rows().collect::<Vec<_>>();
        if rows.pop()? != RET || rows.iter().any(|r| r[0] >> 31 != 0) {
            return None;
        }
        let at = rows.iter().position(|row| op(row) == 104)?;
        let body = rows.split_off(at + 1);
        let [_, count] = rows.pop()? else { return None };
        if !(1..=4094).contains(count) || body.iter().any(|row| op(row) == 104) {
            return None;
        }
        Some(Self {
            decls: rows,
            count: *count,
            body,
        })
    }
}

fn screen_vertex(dx: &Container<'_>) -> Result<bool> {
    let code = dx.instructions()?;
    let Some(seq) = Sequence::parse(dx, &code, 0x10000) else {
        return Ok(false);
    };
    if fields(dx, b"ISGN")? != [field("POSITION", 0, 15, 0, 3), uv(3)]
        || fields(dx, b"OSGN")? != [position(), uv(12)]
    {
        return Ok(false);
    }
    let interface: [&[u32]; 4] = [
        &[0x0300005f, 0x00101032, 0],
        &[0x0300005f, 0x00101032, 1],
        &[0x04000067, OUTPUT | 0xf0, 0, 1],
        &[0x03000065, OUTPUT | 0x30, 1],
    ];
    if seq
        .decls
        .into_iter()
        .filter(|r| !matches!(op(r), 89 | 106))
        .ne(interface)
    {
        return Ok(false);
    }
    let (mut copies, mut positions) = (0, 0);
    for row in seq.body {
        if row == [0x05000036, OUTPUT | 0x30, 1, UV, 1] {
            copies += 1;
            continue;
        }
        if !matches!(op(row), 0 | 50 | 54 | 56) || row.len() < 3 {
            return Ok(false);
        }
        if row[1..3] == [OUTPUT | 0xf0, 0] {
            positions += 1;
        } else if row[1] & !0xf0 != TEMP {
            return Ok(false);
        }
    }
    Ok(copies == 1 && positions == 1)
}

fn sample<'a>(row: &[u32], textures: &[&'a Binding], dim: u32) -> Option<&'a Binding> {
    if row.len() != 9
        || row[0] != 0x09000045
        || row[1] != TEMP | 0xf0
        || row[5] != RESOURCE
        || row[7] != SAMPLER
    {
        return None;
    }
    textures
        .iter()
        .copied()
        .find(|t| t.index as u32 == row[6] && t.texture == dim << 1 && t.extra as u32 == row[8])
}

fn texture_set(decls: &[&[u32]], textures: &[&Binding]) -> bool {
    let samplers: BTreeSet<_> = textures.iter().map(|t| t.extra).collect();
    let resources: BTreeSet<_> = textures.iter().map(|t| t.index).collect();
    if samplers.len() != textures.len()
        || resources.len() != textures.len()
        || samplers.iter().any(|s| !(0..16).contains(s))
        || textures
            .iter()
            .any(|t| !matches!(t.texture, 4 | 6) || t.index < 0)
        || textures.iter().filter(|t| t.name == "_MainTex").count() != 1
    {
        return false;
    }
    let mut expected = BTreeSet::new();
    for t in textures {
        let dim = if t.texture == 4 {
            0x04001858
        } else {
            0x04002858
        };
        expected.insert(vec![dim, 0x00107000, t.index as u32, 0x5555]);
        expected.insert(vec![0x0300005a, SAMPLER, t.extra as u32]);
    }
    for &d in decls.iter().filter(|r| matches!(op(r), 88 | 90)) {
        if !expected.remove(d) {
            return false;
        }
    }
    expected.is_empty()
}

fn composite(seq: Sequence<'_>, textures: &[&Binding]) -> Option<Vec<Vec<u32>>> {
    let Sequence { decls, count, body } = seq;
    let interface: [&[u32]; 2] = [
        &[0x03001062, 0x00101032, 1],
        &[0x03000065, OUTPUT | 0xf0, 0],
    ];
    if decls
        .iter()
        .copied()
        .filter(|r| !matches!(op(r), 88..=90 | 106))
        .ne(interface)
        || !texture_set(&decls, textures)
        || body.len() < 7
    {
        return None;
    }
    let [coords, volume, source, blend, alpha] = &body[body.len() - 5..] else {
        return None;
    };
    sample(volume, textures, 3)?;
    if sample(source, textures, 2)?.name != "_MainTex"
        || source[3..5] != [UV, 1]
        || volume[3] != TEMP_RGB
        || volume[4] >= count
        || *coords != [0x05000036, TEMP | 0x30, volume[4], UV, 1]
    {
        return None;
    }
    let (src, vol) = (source[2], volume[2]);
    if src == vol
        || src.max(vol) >= count
        || *blend
            != [
                0x09000032,
                OUTPUT | 0x70,
                0,
                TEMP_RGB,
                src,
                TEMP_A,
                vol,
                TEMP_RGB,
                vol,
            ]
        || *alpha != [0x05000036, OUTPUT | 0x80, 0, 0x4001, 0x3f800000]
    {
        return None;
    }
    let mut output = decls.into_iter().map(<[u32]>::to_vec).collect::<Vec<_>>();
    output.push(vec![0x02000068, count + 2]);
    let mut condition = None;
    let mut mask = false;
    for &row in &body[..body.len() - 4] {
        if op(row) == 13 {
            if !mask
                || condition.is_some()
                || row.len() != 3
                || !matches!(row[0], 0x0300000d | 0x0304000d)
                || row[1] & !0x30 != 0x0010000a
                || row[2] >= count
            {
                return None;
            }
            let last = output.last()?;
            let lane = (row[1] >> 4) & 3;
            if !matches!(op(last), 24 | 29 | 49 | 57)
                || last[1..3] != [TEMP | (0x10 << lane), row[2]]
            {
                return None;
            }
            condition = Some(row[0] & (1 << 18) != 0);
            output.push(vec![0x05000036, TEMP | 0x10, count, row[1], row[2]]);
            continue;
        }
        if row.len() < 3 || row[1] & !0xf0 != TEMP || row[2] >= count {
            return None;
        }
        match op(row) {
            69 => {
                sample(row, textures, 2)?;
                if condition.is_some() || row[3..5] != [UV, 1] || row[6] == source[6] {
                    return None;
                }
                mask = true;
            }
            0 | 1 | 14 | 24 | 25 | 29 | 47 | 49..=52 | 54..=57 | 59 | 60 => {}
            _ => return None,
        }
        output.push(row.to_vec());
    }
    // Both samples still execute with valid implicit derivatives. Select the
    // unmodified source if the original discard predicate would have fired.
    let out = count + 1;
    let (yes, no) = if condition? { (src, out) } else { (out, src) };
    output.extend([volume.to_vec(), source.to_vec()]);
    for (row, mask) in [(*blend, 0x70), (*alpha, 0x80)] {
        let mut copy = row.to_vec();
        copy[1] = TEMP | mask;
        copy[2] = out;
        output.push(copy);
    }
    output.push(vec![
        0x09000037,
        OUTPUT | 0xf0,
        0,
        0x00100006,
        count,
        TEMP_RGBA,
        yes,
        TEMP_RGBA,
        no,
    ]);
    output.push(RET.to_vec());
    Some(output)
}

pub fn plan(shader: &Shader, table: &Table) -> Result<Option<(usize, Lowered)>> {
    let parsed = &shader.parsed_form;
    let ([prop], [sub]) = (
        parsed.prop_info.props.as_slice(),
        parsed.sub_shaders.as_slice(),
    ) else {
        return Ok(None);
    };
    let [pass] = sub.passes.as_slice() else {
        return Ok(None);
    };
    if prop.name != "_MainTex"
        || prop.ty != 4
        || prop.def_texture.tex_dim != 2
        || !sub.tags.tags.is_empty()
        || !full_overwrite(pass)
    {
        return Ok(None);
    }
    let v = passes::entries(&pass.prog_vertex)?;
    let f = passes::entries(&pass.prog_fragment)?;
    let ([vs], [ps]) = (v.as_slice(), f.as_slice()) else {
        return Ok(None);
    };
    if vs.tier != ps.tier
        || !vs.keywords.is_empty()
        || !ps.keywords.is_empty()
        || !screen_vertex(&dx_at(table, vs.program)?)?
    {
        return Ok(None);
    }
    let dx = dx_at(table, ps.program)?;
    let instructions = dx.instructions()?;
    let Some(seq) = Sequence::parse(&dx, &instructions, 0) else {
        return Ok(None);
    };
    if fields(&dx, b"ISGN")? != [position(), uv(3)]
        || fields(&dx, b"OSGN")? != [field("SV_TARGET", 0, 15, 0, 0)]
    {
        return Ok(None);
    }
    let mut params = Parameters::common(
        &Names::from_pass(pass)?,
        &pass.prog_fragment.common_parameters,
    )?;
    params
        .bindings
        .extend(Parameters::parse(&table.records[ps.parameters])?.bindings);
    if params
        .bindings
        .iter()
        .any(|b| !matches!(b.kind, TEXTURE | CONSTANT))
    {
        return Ok(None);
    }
    let textures = params
        .bindings
        .iter()
        .filter(|b| b.kind == TEXTURE)
        .collect::<Vec<_>>();
    let Some(rows) = composite(seq, &textures) else {
        return Ok(None);
    };
    let code = dx.rebuild(instructions.version, rows.iter().map(Vec::as_slice))?;
    Ok(Some((
        ps.program,
        Lowered {
            code,
            constants: Some(ps.program),
            parameters: None,
        },
    )))
}
