//! D3D11 can write storage from a vertex shader. Unity's Metal player exposes
//! these writes to fragments. Only move deterministic inputless point stores.
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    blob::Table,
    d3d::{Container, Declarations},
    graphics::Lowered,
    layout::Layout,
    params::{CONSTANT, Names, Parameters},
    passes::{self, Selection, Semantic, dx_at, signature},
    schema::{SerializedProgramParameters, Shader},
};
use anyhow::{Context, Result, bail, ensure};
use byteorder::{ByteOrder, LittleEndian as LE};

fn writes_buffer(dx: &Container<'_>) -> Result<bool> {
    if let Some(feature) = dx.chunk(b"SFI0") {
        ensure!(feature.len() >= 8, "short feature flags");
        if LE::read_u64(feature) & 4 != 0 {
            return Ok(true);
        }
    }
    if dx.chunk(b"SHEX").is_none()
        || dx
            .chunk(b"ISGN")
            .is_none_or(|v| v.len() < 4 || LE::read_u32(v) != 0)
    {
        return Ok(false);
    }
    Ok(Declarations::read(&dx.instructions()?)?
        .buffers
        .iter()
        .any(|r| matches!(r.kind, 4 | 6 | 8 | 11)))
}

fn validate_output(decl: &[u32], instruction: &[u32], position: bool) -> Result<()> {
    let output = if position {
        &[0x04000067, 0x001020f2, 0, 1][..]
    } else {
        &[0x03000065, 0x001020f2, 0][..]
    };
    ensure!(
        decl == output
            && instruction.len() == 8
            && instruction[..4] == [0x08000036, 0x001020f2, 0, 0x4002],
        "expected one complete immediate output"
    );
    if position {
        let [x, y, z, w] = <[u32; 4]>::try_from(&instruction[4..])?.map(f32::from_bits);
        ensure!(
            w.is_finite() && x.abs() < w && y.abs() < w && (0.0..=w).contains(&z),
            "point outside clip volume"
        );
    }
    Ok(())
}

fn lower(vs: &Container<'_>, ps: &Container<'_>) -> Result<(Vec<u8>, Vec<u8>)> {
    let output = |name: &str, system| {
        BTreeSet::from([Semantic {
            name: name.into(),
            index: 0,
            system,
            ty: 3,
            mask: 15,
        }])
    };
    ensure!(
        signature(vs, b"ISGN")?.is_empty()
            && signature(ps, b"ISGN")?.is_empty()
            && signature(vs, b"OSGN")? == output("SV_POSITION", 1)
            && signature(ps, b"OSGN")? == output("SV_TARGET", 0),
        "unsupported vertex storage signature"
    );
    let vertex = vs.instructions()?;
    let fragment = ps.instructions()?;
    let a = vertex.rows().collect::<Vec<_>>();
    let b = fragment.rows().collect::<Vec<_>>();
    let opcode = |row: &[u32]| row[0] & 0x7ff;
    ensure!(
        vertex.version == 0x10050
            && fragment.version == 0x50
            && a.len() >= 5
            && b.iter().map(|r| opcode(r)).eq([106, 101, 54, 62])
            && a[0] == b[0]
            && a.last() == b.last()
            && b[3] == [0x0100003e]
            && a.iter().chain(&b).all(|row| row[0] >> 31 == 0),
        "unsupported point shader"
    );
    let writable = Declarations::read(&vertex)?
        .buffers
        .into_iter()
        .filter(|r| r.kind == 6)
        .map(|r| r.slot)
        .collect::<BTreeSet<_>>();
    ensure!(
        !writable.is_empty() && writable.iter().all(|&reg| reg < 8),
        "invalid random write targets"
    );
    let (mut output, mut resources, mut temps, mut body) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut stored = BTreeSet::new();
    for &row in &a[1..a.len() - 2] {
        match opcode(row) {
            103 if body.is_empty() => output.push(row),
            89 | 158 if body.is_empty() => resources.push(row),
            104 if body.is_empty() => temps.push(row),
            168 => {
                ensure!(
                    row.len() >= 4 && row[1] >> 12 == 0x11e,
                    "unsupported storage destination"
                );
                stored.insert(row[2]);
                body.push(row);
            }
            2 | 3 | 22 | 48 => body.push(row),
            0
            | 1
            | 14..=17
            | 24
            | 27..=30
            | 32..=35
            | 39..=43
            | 49..=52
            | 54..=57
            | 59
            | 60
            | 79
            | 80
            | 82..=87
                if row.len() >= 2 && (row[1] >> 12) & 255 == 0 =>
            {
                body.push(row)
            }
            op => bail!("unsupported instruction {op} in vertex storage shader"),
        }
    }
    ensure!(
        output.len() == 1 && stored == writable,
        "unverified storage access"
    );
    validate_output(output[0], a[a.len() - 2], true)?;
    validate_output(b[1], b[2], false)?;
    let v = vs.rebuild(
        vertex.version,
        [a[0], output[0], a[a.len() - 2], a[a.len() - 1]],
    )?;
    let p = ps.rebuild(
        fragment.version,
        [b[0]]
            .into_iter()
            .chain(resources)
            .chain([b[1]])
            .chain(temps)
            .chain(body)
            .chain([b[2], b[3]]),
    )?;
    Ok((v, p))
}

pub fn plan(
    shader: &Shader,
    table: &Table,
    layout: &Layout,
    selection: &Selection,
) -> Result<BTreeMap<usize, Lowered>> {
    let mut lowered = BTreeMap::new();
    let mut ordinary = BTreeSet::new();
    let parameters = |q| -> Result<Parameters> {
        let data = layout
            .replacements
            .get(&q)
            .or_else(|| table.records.get(q))
            .context("missing point table")?;
        Parameters::parse(data)
    };
    for (si, sub) in shader.parsed_form.sub_shaders.iter().enumerate() {
        for (pi, pass) in sub.passes.iter().enumerate() {
            if selection.omitted.contains(&(si, pi)) {
                continue;
            }
            let vertices = passes::entries(&pass.prog_vertex)?;
            let fragments = passes::entries(&pass.prog_fragment)?;
            let mut writes = 0;
            for v in &vertices {
                if writes_buffer(&dx_at(table, v.program)?)? {
                    writes += 1;
                }
            }
            if writes == 0 {
                ordinary.extend(vertices.iter().chain(&fragments).map(|p| p.program));
                continue;
            }
            ensure!(
                writes == vertices.len() && vertices.len() == fragments.len(),
                "ambiguous vertex storage pairs"
            );
            ensure!(
                pass.prog_fragment.common_parameters == SerializedProgramParameters::default(),
                "unexpected shared data on point fragment"
            );
            let names = Names::from_pass(pass)?;
            let common = Parameters::common(&names, &pass.prog_vertex.common_parameters)?;
            for (v, f) in vertices.iter().zip(&fragments) {
                ensure!(
                    v.tier == f.tier && v.keywords == f.keywords,
                    "mismatched point variants"
                );
                let (vertex, fragment) =
                    lower(&dx_at(table, v.program)?, &dx_at(table, f.program)?)?;
                let mut merged = common.clone();
                merged.merge(&parameters(v.parameters)?);
                let dest = parameters(f.parameters)?;
                ensure!(
                    dest.bindings.is_empty()
                        && dest.groups.iter().all(|g| g.name.is_empty()
                            && g.fields.is_empty()
                            && g.structs.is_empty()),
                    "unexpected data on point fragment"
                );
                merged.tail = dest.tail;
                ensure!(
                    merged.bindings.iter().all(|b| b.kind == CONSTANT),
                    "expected uniform-only input for point draw"
                );
                let tiny = Lowered {
                    code: vertex,
                    ..Lowered::default()
                };
                let store = Lowered {
                    code: fragment,
                    constants: Some(v.program),
                    parameters: Some(merged.encode()?),
                };
                for (id, new) in [(v.program, tiny), (f.program, store)] {
                    if let Some(prior) = lowered.get(&id) {
                        ensure!(*prior == new, "incompatible point variants");
                    } else {
                        lowered.insert(id, new);
                    }
                }
            }
        }
    }
    ensure!(
        lowered.keys().all(|id| !ordinary.contains(id)),
        "storage program shared with an unrelated pass"
    );
    Ok(lowered)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipped_and_nonfinite_points_are_rejected() {
        let decl = [0x04000067, 0x001020f2, 0, 1];
        let mut mov = [0x08000036, 0x001020f2, 0, 0x4002, 0, 0, 0, 1f32.to_bits()];
        assert!(validate_output(&decl, &mov, true).is_ok());
        mov[4] = 1f32.to_bits();
        assert!(validate_output(&decl, &mov, true).is_err());
        mov[7] = f32::INFINITY.to_bits();
        assert!(validate_output(&decl, &mov, true).is_err());
    }
}
