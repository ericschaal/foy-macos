//! Unity binds vertex data in declaration order. Between stages, semantics
//! identify individual fields even when several share a DXBC register.
use super::*;
use crate::UnityLayout;
use dxbc::chunks::signature::SignatureElement;

#[derive(Clone)]
struct Field {
    name: String,
    slot: u32,
    ty: Type,
    mask: u8,
}

impl Field {
    fn width(&self) -> usize {
        self.mask.count_ones() as usize
    }

    fn lanes(&self) -> String {
        channels(self.mask).iter().copied().map(channel).collect()
    }

    fn cast(&self, carrier: Type, value: &str, input: bool) -> String {
        if self.ty == carrier {
            value.to_owned()
        } else {
            let ty = if input { carrier } else { self.ty };
            format!("as_type<{}>({value})", ty.vector(self.width()))
        }
    }
}

#[derive(Clone)]
pub(crate) struct Unity {
    pub layout: UnityLayout,
    pub(super) attributes: Vec<u32>,
    fields: [Vec<Field>; 2],
}

impl Unity {
    pub(crate) fn inline_samplers(
        &self,
        samplers: &BTreeMap<u32, bool>,
        code: &mut String,
    ) -> Result<()> {
        for (&slot, &state) in &self.layout.samplers {
            let compare = state & 256 != 0;
            ensure!(
                state < 512 && samplers.get(&slot) == Some(&compare),
                "invalid inline sampler s{slot}"
            );
            let filter = [
                "filter::nearest",
                "filter::linear, mip_filter::nearest",
                "filter::linear, mip_filter::linear",
            ]
            .get((state & 3) as usize)
            .context("invalid sampler filter")?;
            let address = |shift: u32| {
                ["repeat", "clamp_to_edge", "mirrored_repeat"]
                    .get(((state >> shift) & 3) as usize)
                    .context("invalid sampler address")
            };
            let test = if compare {
                "compare_func::greater_equal, "
            } else {
                ""
            };
            writeln!(
                code,
                "constexpr sampler s{slot}({test}{filter}, s_address::{}, t_address::{}, r_address::{});",
                address(2)?,
                address(4)?,
                address(6)?
            )?;
        }
        Ok(())
    }

    pub(super) fn new(layout: UnityLayout) -> Self {
        Self {
            layout,
            attributes: Vec::new(),
            fields: Default::default(),
        }
    }

    pub(super) fn field(&mut self, i: usize, f: &SignatureElement<'_>, ty: Type) -> Result<()> {
        if f.system_value != 0 {
            return Ok(());
        }
        let name = format!("{}{}", f.semantic_name, f.semantic_index);
        ensure!(
            name.len() <= 256
                && !name.as_bytes()[0].is_ascii_digit()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !self.fields[i].iter().any(|other| other.name == name),
            "invalid or duplicate Unity semantic"
        );
        self.fields[i].push(Field {
            name,
            slot: f.register,
            ty,
            mask: f.mask,
        });
        Ok(())
    }
}

impl Interface {
    pub(crate) fn point_size(&self, stage: Stage) -> bool {
        self.unity.is_some()
            && stage == Stage::Vertex
            && self.signature[0].is_empty()
            && self.signature[1].len() == 1
            && self.position.is_some()
    }

    fn fields(&self, signature: usize) -> impl Iterator<Item = &Field> {
        self.unity.iter().flat_map(move |u| &u.fields[signature])
    }

    pub(super) fn unity_attributes(&self) -> Vec<Slot> {
        self.unity
            .iter()
            .flat_map(|u| u.attributes.iter().copied())
            .enumerate()
            .map(|(i, slot)| {
                let (mask, ty) = self.signature[0][&slot];
                (ty.vector(mask.count_ones() as usize), i as u32)
            })
            .collect()
    }

    pub(super) fn unity_inputs(
        &self,
        vertex: bool,
        params: &mut Vec<String>,
        prologue: &mut String,
        code: &mut String,
    ) -> Result<()> {
        ensure!(
            self.pulled == 0,
            "Unity pull-model interpolation is unsupported"
        );
        let slots = if vertex {
            &self
                .unity
                .as_ref()
                .context("missing Unity attributes")?
                .attributes
        } else {
            &self.stage_inputs().collect::<Vec<_>>()
        };
        if slots.is_empty() {
            return Ok(());
        }
        let mut registers = String::from("struct Input {\n");
        code.push_str("struct StageIn {\n");
        prologue.push_str("    Input in = {};\n");
        for (i, &slot) in slots.iter().enumerate() {
            let (mask, ty) = self.signature[0][&slot];
            writeln!(registers, "    {} v{slot};", ty.vector(4))?;
            if self.position == Some(slot) && !vertex {
                writeln!(code, "    float4 v{slot} [[ position ]];")?;
                writeln!(prologue, "    in.v{slot} = src.v{slot};")?;
                continue;
            }
            let mut used = self.inputs[&slot] & !self.builtins.get(&slot).map_or(0, |&(m, _)| m);
            for f in self.fields(0).filter(|f| f.slot == slot) {
                if f.mask & used == 0 {
                    continue;
                }
                let mut attr = if vertex {
                    ensure!(f.mask == mask, "packed Unity vertex attribute");
                    format!("attribute({i})")
                } else {
                    format!("user({})", f.name)
                };
                if let Some(mode) = self.interpolation.get(&slot).filter(|m| !m.is_empty()) {
                    write!(attr, " ]] [[ {mode}")?;
                }
                let id = format!("v{slot}_{}", f.mask);
                writeln!(code, "    {} {id} [[ {attr} ]];", f.ty.vector(f.width()))?;
                let value = f.cast(ty, &format!("src.{id}"), true);
                writeln!(prologue, "    in.v{slot}.{} = {value};", f.lanes())?;
                used &= !f.mask;
            }
            ensure!(used == 0, "unmapped Unity input v{slot}");
        }
        writeln!(code, "}};\n{registers}}};")?;
        params.push("StageIn src [[stage_in]]".into());
        Ok(())
    }

    pub(super) fn unity_vertex(
        &self,
        params: &[String],
        prologue: &str,
        body: &str,
        code: &mut String,
    ) -> Result<()> {
        let position = self
            .position
            .or(self.legacy_position)
            .context("missing position")?;
        ensure!(self.clip.is_empty(), "Unity clip distances are unsupported");
        code.push_str("struct Output {\n");
        for (&slot, &(_, ty)) in &self.signature[1] {
            let width = if self.layer[1] == Some(slot) { 1 } else { 4 };
            writeln!(code, "    {} o{slot};", ty.vector(width))?;
        }
        code.push_str("};\nstruct StageOut {\n    float4 pos [[ position ]];\n");
        let mut packed = format!("value.o{position}");
        if self.point_size(Stage::Vertex) {
            code.push_str("    float size [[ point_size ]];\n");
            packed.push_str(", 1.0f");
        }
        if let Some(slot) = self.layer[1] {
            code.push_str("    uint layer [[ render_target_array_index ]];\n");
            write!(packed, ", value.o{slot}")?;
        }
        for f in self.fields(1).filter(|f| f.slot != position) {
            ensure!(f.name != "PSIZE0", "explicit point size is unsupported");
            writeln!(
                code,
                "    {} v{}_{} [[ user({}) ]];",
                f.ty.vector(f.width()),
                f.slot,
                f.mask,
                f.name
            )?;
            let value = format!("value.o{}.{}", f.slot, f.lanes());
            write!(
                packed,
                ", {}",
                f.cast(self.signature[1][&f.slot].1, &value, false)
            )?;
        }
        let args = params.join(",\n    ");
        writeln!(
            code,
            "}};\ninline StageOut packVertex(Output value) {{ return {{ {packed} }}; }}\n\nvertex StageOut xlatMtlMain(\n    {args}) {{\n    Output out = {{}};\n{prologue}{body}    return packVertex(out);\n}}"
        )?;
        Ok(())
    }
}
