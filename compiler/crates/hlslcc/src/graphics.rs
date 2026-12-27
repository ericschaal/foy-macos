//! Stage interfaces use the original D3D register and component packing.
//! Vertex attributes and pixel inputs must be bound by register, not semantic order.
use crate::{
    Slot, Stage,
    decode::word,
    values::{Base, Lane, Symbol, Type, channel, channels, index, operand, plain},
};
use anyhow::{Context, Result, bail, ensure};
use dxbc::{
    chunks::signature::{MinPrecision, parse_signature},
    shex::{ComponentSelect, Operand, RegisterType},
};
use std::{collections::BTreeMap, fmt::Write};
mod semantics;

// DXBC uses the same sentinel register for these independent scalar outputs.
const DEPTH: u8 = 1;
const COVERAGE: u8 = 2;
const STENCIL: u8 = 4;
const DEPTH_GE: u8 = 8;
const DEPTH_LE: u8 = 16;
const DEPTH_MODES: u8 = DEPTH | DEPTH_GE | DEPTH_LE;

#[derive(Clone, Copy)]
pub enum Scalar {
    Depth,
    DepthGreaterEqual,
    DepthLessEqual,
    Coverage,
    Stencil,
}

impl Scalar {
    fn info(self) -> (u8, &'static str, Type) {
        match self {
            Self::Depth => (DEPTH, "depth", Type::Float),
            Self::DepthGreaterEqual => (DEPTH_GE, "depth", Type::Float),
            Self::DepthLessEqual => (DEPTH_LE, "depth", Type::Float),
            Self::Coverage => (COVERAGE, "coverage", Type::Uint),
            Self::Stencil => (STENCIL, "stencil", Type::Uint),
        }
    }
}

pub fn scalar_output(reg: RegisterType) -> Option<Scalar> {
    match reg {
        RegisterType::OutputDepth => Some(Scalar::Depth),
        RegisterType::OutputDepthGE => Some(Scalar::DepthGreaterEqual),
        RegisterType::OutputDepthLE => Some(Scalar::DepthLessEqual),
        RegisterType::OutputCoverageMask => Some(Scalar::Coverage),
        RegisterType::Unknown(41) => Some(Scalar::Stencil),
        _ => None,
    }
}

#[derive(Clone)]
pub enum Output {
    Scalar(Scalar, Lane),
    Register {
        slot: u32,
        swizzle: u8,
        ty: Type,
        values: Box<[Lane]>,
        clip: Box<[(usize, u8)]>,
    },
}

impl Output {
    pub fn render(&self, out: &mut String) -> Result<()> {
        match self {
            Self::Scalar(field, value) => {
                let (_, name, ty) = field.info();
                write!(out, "out.{name} = {};", operand(&[*value], ty))?;
            }
            Self::Register {
                slot,
                swizzle,
                ty,
                values,
                clip,
            } => {
                write!(out, "out.o{slot}")?;
                if *swizzle != 0 {
                    out.push('.');
                    out.extend(channels(*swizzle).iter().copied().map(channel));
                }
                write!(out, " = {};", operand(values, *ty))?;
                for &(i, c) in clip {
                    write!(out, " out.clip[{i}] = out.o{slot}.{};", channel(c))?;
                }
            }
        }
        Ok(())
    }
}

pub fn signatures(
    stage: Stage,
    signatures: [Option<(&str, &[u8])>; 2],
    layout: crate::MetalLayout,
) -> Result<Interface> {
    let mut interface = Interface {
        capture: stage == Stage::Vertex && layout.graphics().is_none(),
        layout,
        ..Interface::default()
    };
    if stage == Stage::Compute {
        return Ok(interface);
    }
    for (i, (tag, chunk)) in ["ISGN", "OSGN"].into_iter().zip(signatures).enumerate() {
        let (tag, data) = chunk.with_context(|| format!("missing {tag}"))?;
        let n = word(data)? as usize;
        let stride = if tag.ends_with('1') { 32 } else { 24 };
        ensure!(
            n <= 128 && data.len() >= 8 + stride * n,
            "invalid {tag} length"
        );
        let fields = parse_signature(tag, data);
        ensure!(fields.len() == n, "truncated {tag}");
        for f in fields {
            ensure!(
                f.stream.unwrap_or(0) == 0
                    && matches!(
                        (f.min_precision, f.component_type),
                        (None | Some(MinPrecision::Default), _) | (Some(MinPrecision::Float16), 3)
                    ),
                "unsupported {tag} stream or precision"
            );
            ensure!(
                !f.semantic_name.is_empty() && (1..=15).contains(&f.mask),
                "invalid {tag} field"
            );
            if i == 1 && stage == Stage::Fragment && f.register == u32::MAX {
                let bit = match (
                    f.semantic_name.to_ascii_lowercase().as_str(),
                    f.component_type,
                ) {
                    ("depth" | "sv_depth", 3) => DEPTH,
                    ("sv_depthgreaterequal", 3) => DEPTH_GE,
                    ("sv_depthlessequal", 3) => DEPTH_LE,
                    ("sv_coverage", 1) => COVERAGE,
                    ("sv_stencilref", 1) => STENCIL,
                    _ => bail!("unsupported scalar fragment output"),
                };
                ensure!(
                    interface.scalars & bit == 0
                        && ((interface.scalars | bit) & DEPTH_MODES).count_ones() <= 1
                        && f.mask == 1
                        && f.semantic_index == 0,
                    "invalid scalar output signature"
                );
                interface.scalars |= bit;
                continue;
            }
            if f.system_value == 4 {
                ensure!(
                    matches!((i, stage), (0, Stage::Fragment) | (1, Stage::Vertex))
                        && f.component_type == 1
                        && f.mask == 1
                        && interface.layer[i].replace(f.register).is_none(),
                    "invalid render target array index"
                );
            }
            ensure!(f.register < 32, "invalid {tag} register");
            let scalar = match (i, stage, f.system_value) {
                (0, Stage::Fragment, 7) => Some(Symbol::PrimitiveId),
                (0, Stage::Fragment, 9) => Some(Symbol::FrontFacing),
                (0, Stage::Fragment, 10) => Some(Symbol::SampleId),
                _ => None,
            };
            if let Some(name) = scalar {
                ensure!(
                    f.component_type == 1
                        && f.mask.is_power_of_two()
                        && !interface.builtins.values().any(|&v| v == name)
                        && interface
                            .builtins
                            .insert((f.register, f.mask), name)
                            .is_none(),
                    "invalid {name} signature"
                );
                continue;
            }
            let ty = match (f.component_type, f.system_value) {
                (3, _) => Type::Float,
                (1, 0 | 4) => Type::Uint,
                (1, 6 | 8) if i == 0 && f.mask == 1 => Type::Uint,
                (2, 0) => Type::Int,
                _ => bail!("unsupported {tag} signature"),
            };
            if interface.layout.graphics().is_some() {
                interface.semantics.field(i, &f, ty)?;
            }
            if stage == Stage::Vertex && i == 1 && f.system_value == 2 {
                for &lane in crate::values::channels(f.mask) {
                    interface.clip.push((f.register, lane));
                }
                ensure!(interface.clip.len() <= 8, "too many clip distances");
            }
            let (mask, kind) = interface.signature[i].entry(f.register).or_insert((0, ty));
            ensure!(*mask & f.mask == 0, "overlapping {tag} fields");
            // FXC can keep a user varying in OSGN while omitting its declaration
            // from a variant. Output masks mark lanes that are never written.
            if stage == Stage::Vertex && i == 1 {
                if f.system_value != 0 || f.semantic_name.eq_ignore_ascii_case("SV_Position") {
                    interface.capture = false;
                }
                if f.system_value != 0 || f.rw_mask & f.mask != f.mask {
                    interface.unwritten &= !(1 << f.register);
                } else if *mask == 0 {
                    interface.unwritten |= 1 << f.register;
                }
            }
            if *kind != ty {
                // Flat varyings can share a register. Use a raw carrier on both
                // sides of the link and reinterpret each lane at its use.
                ensure!(
                    matches!((i, stage), (0, Stage::Fragment) | (1, Stage::Vertex))
                        && f.system_value == 0
                        && interface.layer[i] != Some(f.register),
                    "mixed types in {tag} register"
                );
                *kind = Type::Uint;
            }
            *mask |= f.mask;
            if i == 1
                && stage == Stage::Vertex
                && f.semantic_name.eq_ignore_ascii_case("POSITION")
                && f.semantic_index == 0
                && f.mask == 15
            {
                interface.legacy_position = Some(f.register);
                interface.capture = false;
            }
        }
    }
    // Built-ins occupy DXBC lanes, but never determine the Metal varying's type.
    for &(slot, mask) in interface.builtins.keys() {
        let (used, _) = interface.signature[0]
            .entry(slot)
            .or_insert((0, Type::Uint));
        ensure!(*used & mask == 0, "overlapping input fields");
        *used |= mask;
    }
    Ok(interface)
}

#[derive(Clone, Default)]
pub struct Interface {
    pub(crate) layout: crate::MetalLayout,
    // Only standalone vertex stages with no raster interface can capture outputs.
    pub(crate) capture: bool,
    pub(crate) semantics: semantics::Semantics,
    inputs: BTreeMap<u32, u8>,
    outputs: BTreeMap<u32, u8>,
    unwritten: u32,
    pub(crate) written: BTreeMap<u32, u8>,
    position: Option<u32>,
    layer: [Option<u32>; 2],
    clip: Vec<(u32, u8)>,
    signature: [BTreeMap<u32, (u8, Type)>; 2],
    legacy_position: Option<u32>,
    scalars: u8,
    declared_scalars: u8,
    coverage_input: bool,
    early_tests: bool,
    builtins: BTreeMap<(u32, u8), Symbol>,
    interpolation: BTreeMap<u32, &'static str>,
    pulled: u32,
}

fn declare(fields: &mut BTreeMap<u32, u8>, op: &Operand, reg: RegisterType) -> Result<u32> {
    plain(op)?;
    let slot = index(op, reg)?;
    let ComponentSelect::Mask(mask @ 1..=15) = op.components else {
        bail!("missing interface mask")
    };
    let used = fields.entry(slot).or_default();
    ensure!(
        slot < 32 && *used & mask == 0,
        "invalid or overlapping stage declaration"
    );
    *used |= mask;
    Ok(slot)
}

impl Interface {
    fn varying_mask(&self, slot: u32) -> u8 {
        self.builtins
            .keys()
            .filter(|(s, _)| *s == slot)
            .fold(self.inputs[&slot], |used, (_, mask)| used & !mask)
    }

    fn stage_inputs(&self) -> impl Iterator<Item = u32> + '_ {
        self.inputs
            .keys()
            .copied()
            .filter(|&slot| self.varying_mask(slot) != 0)
    }

    pub fn pull(&mut self, input: &Operand) -> Result<()> {
        plain(input)?;
        let slot = index(input, RegisterType::Input)?;
        ensure!(slot < 32, "invalid interpolation register");
        self.pulled |= 1 << slot;
        Ok(())
    }

    pub fn input(
        &mut self,
        stage: Stage,
        op: &Operand,
        interpolation: Option<&str>,
        sv: Option<&str>,
    ) -> Result<()> {
        if op.reg_type == RegisterType::Coverage {
            plain(op)?;
            ensure!(
                stage == Stage::Fragment
                    && !self.coverage_input
                    && op.indices.is_empty()
                    && op.components == ComponentSelect::OneComponent
                    && interpolation.is_none()
                    && sv.is_none(),
                "invalid coverage input"
            );
            self.coverage_input = true;
            return Ok(());
        }
        let slot = declare(&mut self.inputs, op, RegisterType::Input)?;
        let &(_, ty) = self.signature[0]
            .get(&slot)
            .context("missing input signature")?;
        if self.layer[0] == Some(slot) {
            ensure!(
                sv == Some("render_target_array_index")
                    && op.components == ComponentSelect::Mask(1),
                "invalid layer input"
            );
        }
        let builtin = match (stage, sv) {
            (Stage::Vertex, Some("vertex_id")) => Some(Symbol::VertexId),
            (Stage::Vertex, Some("instance_id")) => Some(Symbol::InstanceId),
            (Stage::Fragment, Some("is_front_face")) => Some(Symbol::FrontFacing),
            (Stage::Fragment, Some("sample_index")) => Some(Symbol::SampleId),
            (Stage::Fragment, Some("primitive_id")) => Some(Symbol::PrimitiveId),
            (Stage::Fragment, Some("render_target_array_index")) if self.layer[0] == Some(slot) => {
                Some(Symbol::Layer)
            }
            _ => None,
        };
        let ComponentSelect::Mask(mask) = op.components else {
            bail!("missing input mask");
        };
        if let Some(name) = builtin {
            if matches!(
                name,
                Symbol::PrimitiveId | Symbol::FrontFacing | Symbol::SampleId
            ) {
                ensure!(
                    self.builtins.get(&(slot, mask)) == Some(&name),
                    "invalid {name} input"
                );
            } else {
                ensure!(
                    mask == 1
                        && self.signature[0][&slot].0 == 1
                        && !self.builtins.values().any(|&v| v == name)
                        && self.builtins.insert((slot, mask), name).is_none(),
                    "invalid {name} input"
                );
            }
            return Ok(());
        }
        ensure!(
            self.varying_mask(slot) & mask == mask,
            "system input declared as a varying"
        );
        match (stage, sv, interpolation) {
            (Stage::Vertex, None, None) if slot < 31 => {
                if self.layout.graphics().is_some() && !self.semantics.attributes.contains(&slot) {
                    self.semantics.attributes.push(slot);
                }
            }
            (Stage::Fragment, None, Some(mode)) => {
                let attr = match mode {
                    "linear" => "",
                    "constant" => "flat",
                    "linearCentroid" => "centroid_perspective",
                    "linearSample" => "sample_perspective",
                    "linearNoperspective" => "center_no_perspective",
                    "linearNoperspectiveCentroid" => "centroid_no_perspective",
                    "linearNoperspectiveSample" => "sample_no_perspective",
                    _ => bail!("unsupported interpolation {mode}"),
                };
                ensure!(
                    attr == "flat" || ty == Type::Float,
                    "interpolated integer input"
                );
                ensure!(
                    *self.interpolation.entry(slot).or_insert(attr) == attr,
                    "mixed interpolation in v{slot}"
                );
            }
            (Stage::Fragment, Some("position"), Some("linear" | "linearNoperspective")) => {
                ensure!(
                    ty == Type::Float && self.position.replace(slot).is_none(),
                    "invalid position"
                );
            }
            _ => bail!("unsupported input {sv:?} {interpolation:?}"),
        }
        Ok(())
    }

    pub fn output(&mut self, stage: Stage, op: &Operand, sv: Option<&str>) -> Result<()> {
        if let Some(field) = scalar_output(op.reg_type) {
            let (bit, name, _) = field.info();
            plain(op)?;
            ensure!(
                self.scalars & bit != 0
                    && self.declared_scalars & bit == 0
                    && sv.is_none()
                    && op.indices.is_empty()
                    && (op.components == ComponentSelect::OneComponent
                        || (bit == COVERAGE && op.components == ComponentSelect::ZeroComponent)),
                "invalid {name} declaration"
            );
            self.declared_scalars |= bit;
            return Ok(());
        }
        let slot = declare(&mut self.outputs, op, RegisterType::Output)?;
        let &(_, ty) = self.signature[1]
            .get(&slot)
            .context("missing output signature")?;
        if let ComponentSelect::Mask(mask) = op.components {
            for &lane in crate::values::channels(mask) {
                ensure!(
                    self.clip.contains(&(slot, lane)) == (sv == Some("clip_distance")),
                    "clip declaration disagrees with signature"
                );
            }
        }
        if self.layer[1] == Some(slot) {
            ensure!(
                sv == Some("render_target_array_index")
                    && op.components == ComponentSelect::Mask(1),
                "invalid layer output"
            );
            return Ok(());
        }
        match (stage, sv) {
            (Stage::Vertex, Some("position")) => {
                self.capture = false;
                ensure!(
                    ty == Type::Float
                        && op.components == ComponentSelect::Mask(15)
                        && self.position.replace(slot).is_none(),
                    "invalid position output"
                );
            }
            (Stage::Vertex, Some("clip_distance")) if ty == Type::Float => (),
            (Stage::Vertex, None) => (),
            (Stage::Fragment, None) if slot < 8 => (),
            _ => bail!("unsupported output {sv:?}"),
        }
        Ok(())
    }

    pub fn read(&self, op: &Operand, c: u8) -> Result<Lane> {
        if op.reg_type == RegisterType::Coverage {
            ensure!(
                self.coverage_input && op.indices.is_empty() && c == 0,
                "invalid coverage read"
            );
            return Ok(Lane::Value {
                base: Base::Builtin(Symbol::Coverage),
                ty: Type::Uint,
                component: None,
            });
        }
        let slot = index(op, RegisterType::Input)?;
        ensure!(
            self.inputs
                .get(&slot)
                .is_some_and(|mask| mask & (1 << c) != 0),
            "undeclared input"
        );
        if let Some(&name) = self.builtins.get(&(slot, 1 << c)) {
            return Ok(Lane::Value {
                base: Base::Builtin(name),
                ty: Type::Uint,
                component: None,
            });
        }
        Ok(Lane::Value {
            base: if self.interpolation.get(&slot) == Some(&"flat") {
                Base::Flat(slot)
            } else {
                Base::Input(slot, self.pulled & (1 << slot) != 0)
            },
            ty: self.signature[0][&slot].1,
            component: Some(c),
        })
    }

    fn output_type(&self, stage: Stage, slot: u32) -> &'static str {
        let (mask, ty) = self.signature[1][&slot];
        match (stage, ty, mask) {
            (Stage::Fragment, Type::Float, 1) => "float",
            (Stage::Fragment, Type::Float, 3) => "float2",
            _ => ty.vector(4),
        }
    }

    pub fn write(
        &mut self,
        stage: Stage,
        op: &Operand,
        lanes: &[u8],
        values: &[Lane],
    ) -> Result<Output> {
        if let Some(field) = scalar_output(op.reg_type) {
            let (bit, name, _) = field.info();
            ensure!(
                self.declared_scalars & bit != 0 && lanes == [0] && op.indices.is_empty(),
                "undeclared {name}"
            );
            *self.written.entry(u32::MAX).or_default() |= bit;
            return Ok(Output::Scalar(field, values[0]));
        }
        let slot = index(op, RegisterType::Output)?;
        let mask = lanes.iter().fold(0, |bits, c| bits | (1 << c));
        ensure!(
            self.outputs.get(&slot).is_some_and(|m| m & mask == mask),
            "undeclared output"
        );
        *self.written.entry(slot).or_default() |= mask;
        let layer = self.layer[1] == Some(slot);
        let ty = if layer {
            Type::Uint
        } else {
            self.signature[1][&slot].1
        };
        let swizzle = if layer || self.output_type(stage, slot) == ty.vector(lanes.len()) {
            0
        } else {
            mask
        };
        // Keep the original varying register available to the following stage.
        let clip = self
            .clip
            .iter()
            .enumerate()
            .filter_map(|(i, &(reg, c))| {
                (!layer && reg == slot && mask & (1 << c) != 0).then_some((i, c))
            })
            .collect();
        Ok(Output::Register {
            slot,
            swizzle,
            ty,
            values: values.into(),
            clip,
        })
    }

    pub fn output_slots(&self, stage: Stage) -> impl ExactSizeIterator<Item = Slot> + '_ {
        self.outputs
            .keys()
            .map(move |&s| (self.output_type(stage, s), s))
    }

    pub fn slots(&self, stage: Stage) -> (Vec<Slot>, Vec<Slot>) {
        match stage {
            Stage::Vertex if self.layout.graphics().is_some() => (self.named_attributes(), vec![]),
            Stage::Vertex => (
                self.stage_inputs()
                    .map(|s| (self.signature[0][&s].1.vector(4), s))
                    .collect(),
                vec![],
            ),
            Stage::Fragment => (vec![], self.output_slots(stage).collect()),
            Stage::Compute => (vec![], vec![]),
        }
    }

    // Inputless position-only draws have no vertex variation. A point is the
    // only nondegenerate primitive, and D3D11 gives it a one-pixel footprint.
    pub(crate) fn point_size(&self, stage: Stage) -> bool {
        stage == Stage::Vertex
            && self.signature[0].is_empty()
            && self.signature[1].len() == 1
            && self.position.is_some()
    }

    pub fn has_outputs(&self) -> bool {
        self.scalars != 0 || !self.outputs.is_empty()
    }

    pub fn force_early_tests(&mut self) -> Result<()> {
        ensure!(
            self.scalars & (DEPTH_MODES | STENCIL) == 0,
            "early fragment tests cannot export depth or stencil"
        );
        self.early_tests = true;
        Ok(())
    }

    pub fn merge_writes(&mut self, other: &BTreeMap<u32, u8>, uniform_vertex: bool) {
        // Draw-wide modes can leave unused user varyings at their zero initializer.
        // Position, clip, layer and fragment outputs must be defined on every path.
        for &slot in self.outputs.keys() {
            let mask = other.get(&slot).copied().unwrap_or_default();
            let written = self.written.entry(slot).or_default();
            if uniform_vertex
                && Some(slot) != self.position.or(self.legacy_position)
                && Some(slot) != self.layer[1]
                && !self.clip.iter().any(|&(reg, _)| reg == slot)
            {
                *written |= mask;
            } else {
                *written &= mask;
            }
        }
        if let Some(bits) = self.written.get_mut(&u32::MAX) {
            *bits &= other.get(&u32::MAX).copied().unwrap_or_default();
        }
    }

    pub fn check_writes(&self) -> Result<()> {
        ensure!(
            self.outputs
                .iter()
                .all(|(s, m)| self.written.get(s) == Some(m))
                && self
                    .clip
                    .iter()
                    .all(|&(s, c)| self.written.get(&s).is_some_and(|m| m & (1 << c) != 0))
                && self.written.get(&u32::MAX).copied().unwrap_or_default() == self.scalars,
            "incomplete graphics outputs"
        );
        Ok(())
    }

    fn capture_vertex(
        &self,
        mut params: Vec<String>,
        body: &str,
        bindings: &crate::Bindings,
        code: &mut String,
    ) -> Result<()> {
        ensure!(
            self.signature[1]
                .iter()
                .all(|(s, (mask, _))| self.outputs.get(s) == Some(mask)),
            "incomplete vertex capture signature"
        );
        let mut prologue = String::new();
        for (id, base) in [
            (Symbol::VertexId, "base_vertex"),
            (Symbol::InstanceId, "base_instance"),
        ] {
            let used = self.builtins.values().any(|&v| v == id);
            if !used && !self.has_outputs() {
                continue;
            }
            if !used {
                params.push(format!("uint sys_{id} [[{id}]]"));
            }
            params.push(format!("uint sys_{base} [[{base}]]"));
            writeln!(prologue, "    sys_{id} -= sys_{base};")?;
        }
        if self.has_outputs() {
            writeln!(code, "struct Output {{")?;
            for (ty, slot) in self.output_slots(Stage::Vertex) {
                writeln!(code, "    {ty} o{slot};")?;
            }
            writeln!(code, "}};\n")?;
            let slot = bindings
                .get("vertex_output")
                .context("missing capture binding")?;
            writeln!(prologue,
                "    if (sys_vertex_id >= vertex_count || sys_instance_id >= sizes[{slot}] / sizeof(Output) / vertex_count) return;
    device Output& out = vertex_output[sys_instance_id * vertex_count + sys_vertex_id];
    out = Output{{}};")?;
        }
        let args = params.join(",\n    ");
        writeln!(
            code,
            "vertex void xlatMtlMain(\n    {args}) {{\n{prologue}{body}}}"
        )?;
        Ok(())
    }

    pub fn finish(
        self,
        stage: Stage,
        mut params: Vec<String>,
        body: &str,
        prepass: Option<&str>,
        bindings: &crate::Bindings,
        code: &mut String,
    ) -> Result<()> {
        self.check_writes()?;
        for (fields, signature) in [&self.inputs, &self.outputs]
            .into_iter()
            .zip(&self.signature)
        {
            for (slot, mask) in fields {
                ensure!(
                    signature.get(slot).is_some_and(|(m, _)| m & mask == *mask),
                    "stage register {slot} not in signature"
                );
            }
        }
        let vertex = stage == Stage::Vertex;
        let position = self.position.or(self.legacy_position);
        ensure!(
            !vertex
                || self.capture
                || position
                    .is_some_and(|s| self.outputs.get(&s) == Some(&15)
                        && self.signature[1][&s].1 == Type::Float),
            "missing vertex position"
        );
        if let Some(slot) = position {
            ensure!(
                self.pulled & (1 << slot) == 0,
                "cannot interpolate position"
            );
        }
        if self.coverage_input {
            params.push("uint sys_sample_mask [[sample_mask]]".into());
        }
        for (&(slot, mask), name) in &self.builtins {
            if !self.inputs.get(&slot).is_some_and(|used| used & mask != 0) {
                continue;
            }
            let ty = if *name == Symbol::FrontFacing {
                "bool"
            } else {
                "uint"
            };
            params.push(format!("{ty} sys_{name} [[{name}]]"));
        }
        let mut prologue = String::new();
        if let Some(layout) = self.layout.graphics() {
            self.named_inputs(vertex, &mut params, &mut prologue, code)?;
            self.instance(layout, vertex, &mut params, &mut prologue)?;
            if vertex {
                return self.named_vertex(&params, &prologue, body, code);
            }
            if !self.outputs.is_empty() {
                code.push_str("#ifndef XLT_REMAP_O\n#define XLT_REMAP_O {0, 1, 2, 3, 4, 5, 6, 7}\n#endif\nconstexpr constant uint xlt_remap_o[] = XLT_REMAP_O;\n");
            }
        }
        if self.pulled != 0 {
            writeln!(code, "#include <metal_interpolate>")?;
        }
        let mut inputs = self.stage_inputs().peekable();
        if self.layout.graphics().is_none() && inputs.peek().is_some() {
            writeln!(code, "struct Input {{")?;
            for slot in inputs {
                let mode = self.interpolation.get(&slot).copied().unwrap_or("");
                let attr = if vertex {
                    format!("attribute({slot})")
                } else if position == Some(slot) {
                    "position".into()
                } else if self.pulled & (1 << slot) != 0 {
                    let perspective = match mode {
                        "" => "perspective",
                        "center_no_perspective" => "no_perspective",
                        _ => bail!("invalid pull-model interpolation"),
                    };
                    writeln!(
                        code,
                        "    interpolant<float4, interpolation::{perspective}> v{slot} [[user(locn{slot})]];"
                    )?;
                    continue;
                } else if !mode.is_empty() {
                    format!("user(locn{slot}), {mode}")
                } else {
                    format!("user(locn{slot})")
                };
                let ty = self.signature[0][&slot].1.vector(4);
                writeln!(code, "    {ty} v{slot} [[{attr}]];")?;
            }
            writeln!(code, "}};")?;
            params.push("Input in [[stage_in]]".into());
        }
        if self.capture {
            return self.capture_vertex(params, body, bindings, code);
        }
        let args = params.join(",\n    ");
        if let Some(stores) = prepass {
            writeln!(
                code,
                "vertex void {}(\n    {args}) {{\n{prologue}{stores}}}\n",
                crate::VERTEX_PREPASS
            )?;
        }
        let qualifier = if vertex {
            "vertex"
        } else if self.early_tests {
            "[[early_fragment_tests]] fragment"
        } else {
            "fragment"
        };
        if !self.has_outputs() {
            ensure!(
                !vertex && self.signature[1].is_empty(),
                "missing stage outputs"
            );
            writeln!(
                code,
                "{qualifier} void xlatMtlMain(\n    {args}) {{\n{prologue}{body}}}"
            )?;
            return Ok(());
        }
        writeln!(code, "struct Output {{")?;
        if self.point_size(stage) {
            writeln!(code, "    float size [[point_size]];")?;
            prologue.push_str("    out.size = 1.0f;\n");
        }
        if !self.clip.is_empty() {
            writeln!(
                code,
                "    [[clip_distance]] float clip[{}];",
                self.clip.len()
            )?;
        }
        for &slot in self.signature[1].keys() {
            if !self.outputs.contains_key(&slot) && self.unwritten & (1 << slot) == 0 {
                continue;
            }
            if self.layer[1] == Some(slot) {
                writeln!(code, "    uint o{slot} [[render_target_array_index]];")?;
                continue;
            }
            let attr = if self.layout.graphics().is_some() {
                format!(" color(xlt_remap_o[{slot}]) ")
            } else if !vertex {
                format!("color({slot})")
            } else if position == Some(slot) {
                "position".into()
            } else {
                format!("user(locn{slot})")
            };
            let ty = self.output_type(stage, slot);
            writeln!(code, "    {ty} o{slot} [[{attr}]];")?;
        }
        if self.scalars & DEPTH_MODES != 0 {
            let mode = match self.scalars & DEPTH_MODES {
                DEPTH_GE => "greater",
                DEPTH_LE => "less",
                _ => "any",
            };
            writeln!(code, "    float depth [[depth({mode})]];")?;
        }
        if self.scalars & COVERAGE != 0 {
            writeln!(code, "    uint coverage [[sample_mask]];")?;
        }
        if self.scalars & STENCIL != 0 {
            writeln!(code, "    uint stencil [[stencil]];")?;
        }
        writeln!(
            code,
            "}};\n\n{qualifier} Output xlatMtlMain(\n    {args}) {{\n    Output out = {{}};\n{prologue}{body}    return out;\n}}"
        )?;
        Ok(())
    }
}
