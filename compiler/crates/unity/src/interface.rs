//! Independently recover the interface of a packed Metal entry point. This
//! checks the contract between Unity's binding tables and the native compiler.
use std::collections::BTreeSet;

use anyhow::{Result, bail, ensure};
use byteorder::{ByteOrder, LittleEndian as LE};
use regex::Regex;
use unity_shader_plan::Digest;

use crate::{
    blob::{Program, VERTEX},
    layout::{custom, trailing_scalars},
    params::{BUFFER, CONSTANT, Parameters, SAMPLER, TEXTURE},
};

pub type Bindings = BTreeSet<(i32, i32)>;
pub type Slots = Vec<(String, u8)>;

#[derive(Debug)]
pub struct Interface {
    pub digest: Digest,
    pub kind: u32,
    pub varyings: BTreeSet<(String, String)>,
    pub attributes: Slots,
    pub colors: Slots,
    pub point: bool,
    pub layer: bool,
    pub required: Bindings,
}

pub fn provided(mut common: Parameters, variant: &[u8]) -> Result<Bindings> {
    common.merge(&Parameters::parse(variant)?);
    let mut result = BTreeSet::new();
    for b in common.bindings {
        ensure!(
            b.kind != SAMPLER,
            "standalone inline sampler in Metal binding table"
        );
        result.insert((b.kind, b.index));
        if b.kind == TEXTURE {
            result.insert((SAMPLER, b.extra));
        }
    }
    for group in common.groups {
        ensure!(
            !custom(&group.name) || trailing_scalars(group.fields.iter()).is_empty(),
            "a scalar still overlaps float3 alignment in {}",
            group.name
        );
    }
    Ok(result)
}

pub struct Parser {
    resource_marker: Regex,
    resource: Regex,
    varying: Regex,
    attribute: Regex,
    color: Regex,
}

fn slots(pattern: &Regex, marker: &str, text: &str, limit: u8) -> Result<Slots> {
    let mut slots = Vec::new();
    let mut seen = BTreeSet::new();
    for row in pattern.captures_iter(text) {
        let id = row[2].parse::<u8>()?;
        ensure!(
            id < limit && seen.insert(id),
            "invalid or repeated Metal slot {id}"
        );
        slots.push((row[1].to_owned(), id));
    }
    ensure!(
        slots.len() == text.matches(marker).count(),
        "unrecognized Metal interface at {marker}"
    );
    Ok(slots)
}

impl Parser {
    pub fn new() -> Result<Self> {
        Ok(Self {
            resource_marker: Regex::new(r"\[\[\s*(?:texture|buffer|sampler)\s*\(")?,
            resource: Regex::new(
                r"\b(cb|buf|tex|uav|sampler_s|b|t|u|s)(\d+)\s*\[\[\s*(buffer|texture|sampler)\s*\(\s*(\d+)\s*\)",
            )?,
            varying: Regex::new(r"(\w+)\s+\w+\s*\[\[\s*user\(\s*(\w+)\s*\)")?,
            attribute: Regex::new(r"(\w+)\s+\w+\s*\[\[\s*attribute\((\d+)\)")?,
            color: Regex::new(r"(\w+)\s+\w+\s*\[\[\s*color\(xlt_remap_o\[(\d+)\]")?,
        })
    }

    fn bindings(&self, source: &str, vertex: bool) -> Result<Bindings> {
        let mut used = BTreeSet::new();
        let mut required = BTreeSet::new();
        for row in self.resource.captures_iter(source) {
            let register: i32 = row[2].parse()?;
            let slot: i32 = row[4].parse()?;
            let space = &row[3];
            ensure!(
                used.insert((space.to_owned(), slot)),
                "overlapping Metal {space}({slot})"
            );
            let kind = match (&row[1], space) {
                ("tex" | "t", "texture") => TEXTURE,
                ("cb" | "b", "buffer") => CONSTANT,
                ("buf" | "t", "buffer") => BUFFER,
                ("sampler_s" | "s", "sampler") => SAMPLER,
                ("uav" | "u", "buffer" | "texture") => {
                    ensure!(
                        !vertex && register == slot && slot < 8,
                        "invalid random-write slot {slot}"
                    );
                    continue; // Bound directly by SetRandomWriteTarget.
                }
                _ => bail!("unexpected Metal resource declaration"),
            };
            required.insert((kind, slot));
        }
        let count = self.resource_marker.find_iter(source).count();
        ensure!(
            count == used.len(),
            "unrecognized Metal resource declaration"
        );
        Ok(required)
    }

    /// Metal vertex and render-target slots, including HLSLcc's attribute remapping.
    pub fn graphics_slots(&self, source: &str) -> Result<(Slots, Slots)> {
        Ok((
            slots(&self.attribute, "[[ attribute(", source, 31)?,
            slots(&self.color, "[[ color(", source, 8)?,
        ))
    }

    pub(crate) fn parse(
        &self,
        program: &Program,
        source: &str,
        digest: Digest,
    ) -> Result<Interface> {
        let varyings: BTreeSet<_> = self
            .varying
            .captures_iter(source)
            .map(|pair| (pair[1].to_owned(), pair[2].to_owned()))
            .collect();
        ensure!(
            varyings.len() == source.matches("[[ user(").count(),
            "unrecognized Metal varying"
        );
        let vertex = program.kind == VERTEX;
        // The serialized Metal point-size bit is inverted in Unity 2022.
        let point = LE::read_u32(&program.code.bytes[36..]) & 1 == 0;
        ensure!(!point || vertex, "point-size flag on a fragment");
        let (attributes, colors) = self.graphics_slots(source)?;
        Ok(Interface {
            digest,
            kind: program.kind,
            varyings,
            attributes,
            colors,
            point,
            layer: source.contains("render_target_array_index"),
            required: self.bindings(source, vertex)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resources_share_slots_by_metal_namespace() -> Result<()> {
        let parser = Parser::new()?;
        assert_eq!(
            parser.bindings("sampler_s2 [[ sampler (1) ]]", false)?,
            BTreeSet::from([(SAMPLER, 1)])
        );
        let source = "cb1 [[ buffer(0) ]] tex1 [[ texture(0) ]] sampler_s2 [[ sampler(1) ]]";
        assert_eq!(
            parser.bindings(source, false)?,
            parser.bindings(
                "b1 [[buffer(0)]] t1 [[texture(0)]] s2 [[sampler(1)]]",
                false
            )?
        );
        assert!(parser.bindings("b1 [[texture(0)]]", false).is_err());
        assert_eq!(
            parser.bindings("t2 [[buffer(3)]] t3 [[texture(3)]]", true)?,
            BTreeSet::from([(BUFFER, 3), (TEXTURE, 3)])
        );
        assert_eq!(
            parser.bindings(source, false)?,
            BTreeSet::from([(CONSTANT, 0), (TEXTURE, 0), (SAMPLER, 1)])
        );
        assert!(
            parser
                .bindings("cb1 [[ buffer(0) ]] buf2 [[ buffer(0) ]]", false)
                .is_err()
        );
        assert!(parser.bindings("uav1 [[ texture(2) ]]", false).is_err());
        assert!(parser.bindings("uav1 [[ texture(1) ]]", true).is_err());
        assert!(parser.bindings("unknown [[ texture(1) ]]", false).is_err());
        Ok(())
    }
}
