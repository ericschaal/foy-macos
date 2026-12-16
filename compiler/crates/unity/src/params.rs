//! Unity's versioned shader parameter table. Retain the opaque tail and
//! preserve order when expanding shared and per-variant layout information.
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
};

use anyhow::{Context, Result, ensure};
use binrw::{BinReaderExt, BinWriterExt, binrw};
use unity_shader_plan::InlineSampler;

use crate::{
    blob::AlignedBytes,
    schema::{MatrixParameter, SerializedPass, SerializedProgramParameters, VectorParameter},
};

pub const TEXTURE: i32 = 0;
pub const CONSTANT: i32 = 1;
pub const BUFFER: i32 = 2;
pub const UAV: i32 = 3;
pub const SAMPLER: i32 = 4;

fn decode(s: AlignedBytes) -> Result<String, std::string::FromUtf8Error> {
    String::from_utf8(s.bytes)
}
fn encode(s: &str) -> AlignedBytes {
    AlignedBytes {
        bytes: s.as_bytes().to_vec(),
    }
}

#[binrw]
#[brw(little)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    #[br(try_map=decode)]
    #[bw(map=|s:&String|encode(s))]
    pub name: String,
    pub ty: i32,
    pub rows: i32,
    pub cols: i32,
    pub matrix: i32,
    pub array: i32,
    pub offset: i32,
}

#[binrw]
#[brw(little)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Structure {
    #[br(try_map=decode)]
    #[bw(map=|s:&String|encode(s))]
    pub name: String,
    pub offset: i32,
    pub array: i32,
    pub size: i32,
    #[br(temp,assert(count<=65_536))]
    #[bw(try_calc=u32::try_from(members.len()))]
    count: u32,
    #[br(count=count)]
    pub members: Vec<Field>,
}

#[binrw]
#[brw(little)]
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Group {
    #[br(try_map=decode)]
    #[bw(map=|s:&String|encode(s))]
    pub name: String,
    pub size: i32,
    #[br(temp,assert(count<=65_536))]
    #[bw(try_calc=u32::try_from(fields.len()))]
    count: u32,
    #[br(count=count)]
    pub fields: Vec<Field>,
    #[br(temp,assert(nstruct<=65_536))]
    #[bw(try_calc=u32::try_from(structs.len()))]
    nstruct: u32,
    #[br(count=nstruct)]
    pub structs: Vec<Structure>,
}

#[binrw]
#[brw(little)]
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    #[br(try_map=decode)]
    #[bw(map=|s:&String|encode(s))]
    pub name: String,
    pub kind: i32,
    pub index: i32,
    pub extra: i32,
    #[br(if(kind==TEXTURE))]
    #[bw(if(*kind==TEXTURE))]
    pub texture: u32,
}

#[binrw]
#[brw(little, magic = 202012090u32)]
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Parameters {
    #[br(temp,assert(count<=65_536))]
    #[bw(try_calc=u32::try_from(groups.len()))]
    count: u32,
    #[br(count=count)]
    pub groups: Vec<Group>,
    #[br(temp,assert(nbindings<=65_536))]
    #[bw(try_calc=u32::try_from(bindings.len()))]
    nbindings: u32,
    #[br(count=nbindings)]
    pub bindings: Vec<Binding>,
    #[br(parse_with=binrw::helpers::until_eof)]
    pub tail: Vec<u8>,
}

pub struct Names(BTreeMap<i32, String>);
impl Names {
    pub fn from_pass(pass: &SerializedPass) -> Result<Self> {
        let names = pass
            .name_indices
            .iter()
            .map(|(n, &i)| (i, n.clone()))
            .collect::<BTreeMap<_, _>>();
        ensure!(
            names.len() == pass.name_indices.len(),
            "ambiguous pass name table"
        );
        Ok(Self(names))
    }
    pub fn get(&self, index: i32) -> Result<&str> {
        self.0
            .get(&index)
            .map(String::as_str)
            .with_context(|| format!("missing parameter name {index}"))
    }
    fn fields(
        &self,
        vectors: &[VectorParameter],
        matrices: &[MatrixParameter],
    ) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for v in vectors {
            fields.push(Field {
                name: self.get(v.name_index)?.into(),
                ty: v.ty.into(),
                rows: 1,
                cols: v.dim.into(),
                matrix: 0,
                array: v.array_size,
                offset: v.index,
            });
        }
        for m in matrices {
            fields.push(Field {
                name: self.get(m.name_index)?.into(),
                ty: m.ty.into(),
                rows: m.row_count.into(),
                cols: m.row_count.into(),
                matrix: 1,
                array: m.array_size,
                offset: m.index,
            });
        }
        Ok(fields)
    }
}

impl Parameters {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Ok(Cursor::new(bytes).read_le()?)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut writer = Cursor::new(Vec::new());
        writer.write_le(self)?;
        Ok(writer.into_inner())
    }

    pub fn common(names: &Names, source: &SerializedProgramParameters) -> Result<Self> {
        let mut groups = vec![Group {
            fields: names.fields(&source.vector_params, &source.matrix_params)?,
            ..Group::default()
        }];
        for cb in &source.constant_buffers {
            let mut structs = Vec::new();
            for st in &cb.struct_params {
                structs.push(Structure {
                    name: names.get(st.name_index)?.into(),
                    offset: st.index,
                    size: st.struct_size,
                    array: st.array_size,
                    members: names.fields(&st.vector_members, &st.matrix_members)?,
                });
            }
            groups.push(Group {
                name: names.get(cb.name_index)?.into(),
                size: cb.size,
                structs,
                fields: names.fields(&cb.vector_params, &cb.matrix_params)?,
            });
        }
        let mut bindings = Vec::new();
        for t in &source.texture_params {
            bindings.push(Binding {
                name: names.get(t.name_index)?.into(),
                kind: TEXTURE,
                index: t.index,
                extra: t.sampler_index,
                texture: (u32::try_from(t.dim)? << 1) | u32::from(t.multi_sampled),
            });
        }
        for (kind, entries) in [
            (CONSTANT, &source.constant_buffer_bindings),
            (BUFFER, &source.buffer_params),
        ] {
            for b in entries {
                bindings.push(Binding {
                    name: names.get(b.name_index)?.into(),
                    kind,
                    index: b.index,
                    extra: b.array_size,
                    texture: 0,
                });
            }
        }
        for b in &source.uav_params {
            bindings.push(Binding {
                name: names.get(b.name_index)?.into(),
                kind: UAV,
                index: b.index,
                extra: b.original_index,
                texture: 0,
            });
        }
        for b in &source.samplers {
            bindings.push(Binding {
                name: String::new(),
                kind: SAMPLER,
                index: b.bind_point,
                extra: b.sampler.try_into()?,
                texture: 0,
            });
        }
        Ok(Self {
            groups,
            bindings,
            tail: Vec::new(),
        })
    }

    pub fn inline_samplers(&self) -> Result<Vec<InlineSampler>> {
        let mut inline = Vec::new();
        let dynamic = self
            .bindings
            .iter()
            .filter(|b| b.kind == TEXTURE)
            .map(|b| b.extra)
            .collect::<BTreeSet<_>>();
        for b in self.bindings.iter().filter(|b| b.kind == SAMPLER) {
            ensure!(
                !dynamic.contains(&b.index),
                "inline and texture-bound samplers overlap"
            );
            inline.push(InlineSampler(
                u8::try_from(b.index)?,
                u32::try_from(b.extra)?,
            ));
        }
        inline.sort_unstable();
        Ok(inline)
    }

    pub fn remap(&mut self, slots: &[(u8, u8, u8)]) {
        let slot = |kind: i32, index: i32| {
            slots
                .iter()
                .find(|&&(ty, reg, _)| i32::from(ty) == kind && i32::from(reg) == index)
                .map_or(index, |&(_, _, metal)| i32::from(metal))
        };
        for binding in &mut self.bindings {
            binding.index = slot(binding.kind, binding.index);
            if binding.kind == TEXTURE {
                binding.extra = slot(SAMPLER, binding.extra);
            }
        }
    }

    pub fn merge(&mut self, other: &Self) {
        for group in &other.groups {
            if let Some(found) = self.groups.iter_mut().find(|g| g.name == group.name) {
                for f in &group.fields {
                    if !found.fields.iter().any(|old| old.name == f.name) {
                        found.fields.push(f.clone());
                    }
                }
                for st in &group.structs {
                    if !found.structs.iter().any(|old| old.name == st.name) {
                        found.structs.push(st.clone());
                    }
                }
                found.size = found.size.max(group.size);
            } else {
                self.groups.push(group.clone());
            }
        }
        if self.groups.iter().all(|g| !g.name.is_empty()) {
            self.groups.insert(0, Group::default());
        }
        for b in &other.bindings {
            if !self
                .bindings
                .iter()
                .any(|e| e.kind == b.kind && e.name == b.name && e.index == b.index)
            {
                self.bindings.push(b.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sampler_slots_and_texture_slots_are_distinct() -> Result<()> {
        let mut p = Parameters {
            bindings: vec![
                Binding {
                    name: "image".into(),
                    kind: TEXTURE,
                    index: 1,
                    extra: 3,
                    texture: 4,
                },
                Binding {
                    kind: SAMPLER,
                    index: 2,
                    extra: 85,
                    ..Binding::default()
                },
            ],
            tail: vec![3, 4],
            ..Parameters::default()
        };
        assert_eq!(p.inline_samplers()?, vec![InlineSampler(2, 85)]);
        p.remap(&[(0, 1, 2), (4, 3, 7)]);
        assert_eq!(p.bindings[0].index, 2);
        assert_eq!(p.bindings[0].extra, 7);
        assert_eq!(Parameters::parse(&p.encode()?)?, p);
        p.bindings[0].extra = 2;
        assert!(p.inline_samplers().is_err());
        Ok(())
    }
}
