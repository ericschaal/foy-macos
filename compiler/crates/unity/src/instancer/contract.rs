//! Recover the SDK's resource names and dispatch table from assembly metadata
//! and CIL. Never load the plug-in into a managed runtime.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use dotnetdll::prelude::{
    Constant, FieldSource, Instruction as Op, ReadOptions, Resolution, TypeIndex,
};

use super::{Binding, Divisors};

pub(super) const ASSEMBLY: &str = "GPUInstancer.dll";
pub(super) const SCRIPT: &str = "GPUInstancer.GPUInstancerSettings";
const CONSTANTS: &str = "GPUInstancerConstants";

pub(super) struct Contract {
    pub settings_path: String,
    pub compute_paths: BTreeSet<String>,
    pub metal: Binding,
    pub divisors: BTreeMap<i32, Divisors>,
}

fn one<T>(mut matches: impl Iterator<Item = T>, description: &str) -> Result<T> {
    let found = matches
        .next()
        .with_context(|| format!("missing {description}"))?;
    ensure!(matches.next().is_none(), "ambiguous {description}");
    Ok(found)
}

fn class(res: &Resolution<'_>, name: &str) -> Result<TypeIndex> {
    one(
        res.enumerate_type_definitions()
            .filter(|(_, ty)| ty.namespace.as_deref() == Some("GPUInstancer") && ty.name == name)
            .map(|(index, _)| index),
        name,
    )
}

fn instructions<'a>(res: &'a Resolution<'_>, owner: &str, name: &str) -> Result<&'a [Op]> {
    let method = one(
        res.enumerate_methods(class(res, owner)?)
            .filter(|(_, method)| method.name == name)
            .map(|(index, _)| index),
        name,
    )?;
    Ok(&res.method_body(method)?.instructions)
}

fn stores<'a>(
    res: &'a Resolution<'_>,
    code: &'a [Op],
    owner: &'a str,
    is_static: bool,
) -> impl Iterator<Item = (&'a str, &'a Op)> {
    code.windows(2).filter_map(move |ops| {
        let field = match &ops[1] {
            Op::StoreStaticField { param0, .. } if is_static => param0,
            Op::StoreField { param0, .. } if !is_static => param0,
            _ => return None,
        };
        let FieldSource::Definition(index) = field else {
            return None;
        };
        (res[index.parent_type()].name == owner).then_some((res[*index].name.as_ref(), &ops[0]))
    })
}

fn paths(res: &Resolution<'_>) -> Result<(String, BTreeSet<String>)> {
    let code = instructions(res, CONSTANTS, ".cctor")?;
    let mut constants = BTreeMap::new();
    for (field, load) in stores(res, code, CONSTANTS, true) {
        if let Op::LoadString(value) = load {
            let path = String::from_utf16(value)?.to_lowercase();
            ensure!(
                constants.insert(field, path).is_none(),
                "ambiguous string constant {field}"
            );
        }
    }
    let root = constants
        .get("SETTINGS_PATH")
        .context("missing settings path")?;
    let name = constants
        .get("GPUI_SETTINGS_DEFAULT_NAME")
        .context("missing settings name")?;
    let settings = format!("{root}{name}");
    let compute: BTreeSet<_> = constants
        .into_iter()
        .filter(|(k, _)| k.contains("RESOURCE_PATH") || k.contains("COMPUTE") && k.contains("PATH"))
        .map(|(_, path)| path)
        .collect();
    ensure!(
        !compute.is_empty() && !compute.contains("") && !compute.contains(&settings),
        "invalid compute resource declarations"
    );
    Ok((settings, compute))
}

fn metal_binding(res: &Resolution<'_>) -> Result<Binding> {
    let platforms = &res[class(res, "GPUIPlatform")?].fields;
    let field = one(
        platforms.iter().filter(|field| field.name == "Metal"),
        "Metal enum",
    )?;
    let Some(Constant::Int32(platform)) = field.default else {
        anyhow::bail!("expected an Int32 Metal enum");
    };
    // This spelling is part of the SDK. At startup it regenerates the preset
    // list, so an existing serialized list does not tell us the Metal default.
    let code = instructions(res, "GPUInstancerSettings", "SetDefultBindings")?;
    let mut selected = false;
    let mut fields = BTreeMap::new();
    for (name, value) in stores(res, code, "GPUIRenderingSettings", false) {
        let Op::LoadConstantInt32(value) = value else {
            continue;
        };
        if name == "platform" {
            selected = *value == platform;
        }
        if selected {
            ensure!(
                fields.insert(name, *value).is_none(),
                "ambiguous Metal preset field {name}"
            );
        }
    }
    Ok(Binding {
        platform,
        matrix: *fields
            .get("matrixHandlingType")
            .context("missing Metal matrix mode")?,
        preset: *fields
            .get("computeThreadCount")
            .context("missing Metal compute preset")?,
    })
}

pub(super) fn divisor(op: &Op) -> Result<u32> {
    let value = match op {
        Op::LoadConstantInt32(n) => f64::from(*n),
        Op::LoadConstantFloat32(n) => f64::from(*n),
        Op::LoadConstantFloat64(n) => *n,
        _ => anyhow::bail!("computed dispatch divisor is unsupported"),
    };
    ensure!(
        value.fract() == 0.0 && (1.0..=f64::from(u16::MAX)).contains(&value),
        "invalid dispatch divisor {value}"
    );
    Ok(value as u32)
}

fn dispatch_table(res: &Resolution<'_>) -> Result<BTreeMap<i32, Divisors>> {
    let code = instructions(res, "GPUInstancerUtility", "SetPlatformDependentVariables")?;
    let targets = one(
        code.iter().filter_map(|op| match op {
            Op::Switch(targets) => Some(targets),
            _ => None,
        }),
        "compute thread switch",
    )?;
    let mut table = BTreeMap::new();
    for (choice, &index) in targets.iter().enumerate() {
        // dotnetdll resolves each switch target to an instruction index.
        let tail = code
            .get(index..)
            .context("invalid dispatch switch target")?;
        let end = tail
            .iter()
            .position(|op| matches!(op, Op::Return))
            .context("unterminated dispatch case")?;
        ensure!(
            !targets
                .iter()
                .any(|&start| index < start && start < index + end),
            "overlapping GPU Instancer dispatch cases"
        );
        let mut fields = BTreeMap::new();
        for (field, load) in stores(res, &tail[..end], CONSTANTS, true) {
            if matches!(
                field,
                "COMPUTE_SHADER_THREAD_COUNT" | "COMPUTE_SHADER_THREAD_COUNT_2D"
            ) {
                ensure!(
                    fields.insert(field, divisor(load)?).is_none(),
                    "ambiguous divisor {field}"
                );
            }
        }
        table.insert(
            i32::try_from(choice)?,
            Divisors {
                threads: *fields
                    .get("COMPUTE_SHADER_THREAD_COUNT")
                    .context("missing linear divisor")?,
                side: *fields
                    .get("COMPUTE_SHADER_THREAD_COUNT_2D")
                    .context("missing planar divisor")?,
            },
        );
    }
    Ok(table)
}

impl Contract {
    pub fn read(data: &Path) -> Result<Self> {
        let assembly = data.join("Managed").join(ASSEMBLY);
        ensure!(
            assembly.canonicalize()? == assembly && assembly.is_file(),
            "invalid {ASSEMBLY}"
        );
        let bytes = fs::read(assembly)?;
        let options = ReadOptions::new()
            .with_lazy_method_bodies(true)
            .with_lazy_attributes(true);
        let res = Resolution::parse(&bytes, options)?;
        let (settings_path, compute_paths) = paths(&res)?;
        let metal = metal_binding(&res)?;
        let divisors = dispatch_table(&res)?;
        ensure!(
            divisors.contains_key(&metal.preset),
            "unknown stock Metal compute preset"
        );
        Ok(Self {
            settings_path,
            compute_paths,
            metal,
            divisors,
        })
    }
}
