//! Match built-in forward renderer states to actual Metal vertex/fragment tiers.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::{
    blob::{FRAGMENT, METAL, VERTEX},
    schema::{ObjectReference, SerializedPlayerSubProgram, Shader},
};

type Keywords = BTreeSet<String>;

#[derive(Deserialize, Default)]
pub(super) struct Material {
    #[serde(rename = "m_Shader")]
    pub shader: ObjectReference,
    #[serde(rename = "m_ValidKeywords")]
    keywords: Keywords,
    #[serde(rename = "m_EnableInstancingVariants")]
    instancing: bool,
    #[serde(rename = "disabledShaderPasses")]
    disabled: Vec<String>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Lighting {
    pub cast: u8,
    pub receive: bool,
    pub probes: bool,
    pub spot: bool,
    pub point: bool,
}

// Declaration order is warmup priority, independent of Unity's PassType numbers.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Mode {
    ForwardBase,
    Always,
    ShadowCaster,
    ForwardAdd,
}

impl Mode {
    fn parse(tag: &str) -> Option<Self> {
        match tag.to_ascii_uppercase().as_str() {
            "FORWARDBASE" => Some(Self::ForwardBase),
            "" | "ALWAYS" => Some(Self::Always),
            "SHADOWCASTER" => Some(Self::ShadowCaster),
            "FORWARDADD" => Some(Self::ForwardAdd),
            _ => None,
        }
    }

    pub fn number(self) -> u8 {
        match self {
            Self::ForwardBase => 4,
            Self::Always => 0,
            Self::ShadowCaster => 8,
            Self::ForwardAdd => 5,
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Variant {
    pub mode: Mode,
    pub keywords: Vec<String>,
}

struct Stage {
    all: Keywords,
    required: Keywords,
    variants: BTreeSet<Keywords>,
}

impl Stage {
    fn collect(
        rows: &[SerializedPlayerSubProgram],
        names: &[String],
        kind: u32,
    ) -> Result<Option<Self>> {
        let mut variants = BTreeSet::new();
        for row in rows.iter().filter(|row| row.gpu_program_type == kind as i8) {
            let keys = row
                .keyword_indices
                .iter()
                .map(|&index| {
                    names
                        .get(usize::from(index))
                        .cloned()
                        .context("invalid Metal keyword index")
                })
                .collect::<Result<Keywords>>()?;
            variants.insert(keys);
        }
        let Some(first) = variants.first() else {
            return Ok(None);
        };
        let mut all = Keywords::new();
        let mut required = first.clone();
        for keys in &variants {
            all.extend(keys.iter().cloned());
            required.retain(|key| keys.contains(key));
        }
        Ok(Some(Self {
            all,
            required,
            variants,
        }))
    }

    fn select(&self, requested: &Keywords) -> Option<Keywords> {
        // A fragment-only keyword must never disqualify a vertex program, and vice versa.
        let keys = requested & &self.all;
        self.variants.contains(&keys).then_some(keys)
    }
}

struct Group {
    mode: Mode,
    vertex: Stage,
    fragment: Stage,
}

impl Group {
    fn select(&self, requested: &Keywords) -> Option<Keywords> {
        Some(&self.vertex.select(requested)? | &self.fragment.select(requested)?)
    }

    fn variants(&self, base: &Keywords, light: Lighting, output: &mut BTreeSet<Variant>) {
        const SHADOWS_ONLY: u8 = 3;
        const LOD: &str = "LOD_FADE_PERCENTAGE";
        if light.cast == SHADOWS_ONLY && self.mode != Mode::ShadowCaster {
            return;
        }

        let mut requested = base | &self.vertex.required;
        requested.extend(self.fragment.required.iter().cloned());
        let mut submit = |extra: &[&str]| {
            let mut keys = requested.clone();
            keys.extend(extra.iter().map(|&s| s.to_owned()));
            let Some(selected) = self.select(&keys).or_else(|| {
                // Some passes require a LOD mode even outside a crossfade.
                if !self.vertex.all.contains(LOD) || !keys.insert(LOD.into()) {
                    return None;
                }
                self.select(&keys)
            }) else {
                return;
            };
            if !selected.contains("PROCEDURAL_INSTANCING_ON")
                && !selected.contains("DOTS_INSTANCING_ON")
            {
                output.insert(Variant {
                    mode: self.mode,
                    keywords: selected.into_iter().collect(),
                });
            }
        };
        match self.mode {
            Mode::Always => submit(&[]),
            Mode::ShadowCaster if light.cast != 0 => {
                submit(&["SHADOWS_DEPTH", "UNITY_PASS_SHADOWCASTER"])
            }
            Mode::ShadowCaster => (),
            Mode::ForwardBase => {
                let mut sun = vec!["DIRECTIONAL"];
                if light.probes {
                    sun.push("LIGHTPROBE_SH");
                }
                submit(&sun);
                if light.receive {
                    sun.push("SHADOWS_SCREEN");
                    submit(&sun);
                }
            }
            Mode::ForwardAdd => {
                if light.point {
                    submit(&["POINT"]);
                }
                if light.spot {
                    submit(&["SPOT"]);
                }
            }
        }
    }
}

pub(super) struct Passes {
    pub name: String,
    groups: Vec<Group>,
}

impl Passes {
    pub fn collect(shader: Shader) -> Result<Self> {
        let parsed = shader.parsed_form;
        let mut groups = Vec::new();
        if shader.platforms.contains(&METAL) {
            for sub in &parsed.sub_shaders {
                for pass in sub.passes.iter().filter(|pass| pass.ty == 0) {
                    let tag = pass
                        .state
                        .tags
                        .tags
                        .get("LIGHTMODE")
                        .map_or("", String::as_str);
                    let Some(mode) = Mode::parse(tag) else {
                        continue;
                    };
                    let vertex = &pass.prog_vertex.player_sub_programs;
                    let fragment = &pass.prog_fragment.player_sub_programs;
                    for (vs, fs) in vertex.iter().zip(fragment) {
                        let names = &parsed.keyword_names;
                        if let (Some(vertex), Some(fragment)) = (
                            Stage::collect(vs, names, VERTEX)?,
                            Stage::collect(fs, names, FRAGMENT)?,
                        ) {
                            groups.push(Group {
                                mode,
                                vertex,
                                fragment,
                            });
                        }
                    }
                }
                // A lower fallback can silently omit features of the selected subshader.
                if !groups.is_empty() {
                    break;
                }
            }
        }
        Ok(Self {
            name: parsed.name,
            groups,
        })
    }

    pub fn variants(&self, material: &Material, light: Lighting) -> BTreeSet<Variant> {
        let mut base = material.keywords.clone();
        if material.instancing {
            base.insert("INSTANCING_ON".into());
        }
        let mut output = BTreeSet::new();
        for group in &self.groups {
            if !material
                .disabled
                .iter()
                .any(|tag| !tag.is_empty() && Mode::parse(tag) == Some(group.mode))
            {
                group.variants(&base, light, &mut output);
            }
        }
        output
    }
}
