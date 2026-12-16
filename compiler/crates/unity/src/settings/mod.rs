//! Configure a staged Unity 2022.3 Mono player for Metal without changing
//! display resolution, graphics presets, saved preferences or gameplay data.

mod records;
mod resources;
#[cfg(test)]
mod tests;
pub use resources::resources;

use std::{collections::BTreeMap, path::Path};

use anyhow::{Result, ensure};
use serde::Serialize;

use crate::{
    blob::{D3D11, METAL},
    schema::{
        BuildSettings, GraphicsSettings, PlayerSettings, QualitySetting, QualitySettings,
        ResourceManager,
    },
};
use records::{Managers, Replacements};

// Unity's player GraphicsDeviceType values differ from its shader compiler IDs.
const DIRECT3D11_DEVICE: i32 = 2;
const METAL_DEVICE: i32 = 16;

pub struct Identity<'a> {
    pub company: &'a str,
    pub product: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Report {
    build_settings: BTreeMap<&'static str, [[i32; 1]; 2]>,
    graphics_settings: BTreeMap<&'static str, [i32; 2]>,
    player_settings: PlayerChanges,
    quality_settings: QualityChanges,
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_manager: Option<BTreeMap<&'static str, usize>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayerChanges {
    resizable_window: [bool; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    company_name: Option<[String; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    product_name: Option<[String; 2]>,
}

fn configure(player: &mut PlayerSettings, identity: Option<Identity<'_>>) -> Result<PlayerChanges> {
    let mut changes = PlayerChanges {
        resizable_window: [player.resizable_window, true],
        company_name: None,
        product_name: None,
    };
    if let Some(Identity { company, product }) = identity {
        for name in [company, product] {
            ensure!(
                !matches!(name, "" | "." | "..") && !name.contains(['\\', '/', ':', '\0']),
                "invalid diagnostic profile component"
            );
        }
        let rename = |field: &mut String, value: &str| {
            [std::mem::replace(field, value.into()), value.into()]
        };
        changes.company_name = Some(rename(&mut player.company_name, company));
        changes.product_name = Some(rename(&mut player.product_name, product));
    }
    player.resizable_window = true;
    Ok(changes)
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum QualityChanges {
    Unchanged {},
    Single(Budgets),
    Multiple { levels: Vec<Budgets> },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Budgets {
    streaming_mipmaps_memory_budget: [f32; 2],
    async_upload_buffer_size: [i32; 2],
}

fn compact(level: &mut QualitySetting) -> Budgets {
    // Limit memory without raising budgets on lower presets.
    let stream = level.streaming_mipmaps_memory_budget;
    let upload = level.async_upload_buffer_size;
    level.streaming_mipmaps_memory_budget = stream.min(1536.0);
    level.async_upload_buffer_size = upload.min(64);
    Budgets {
        streaming_mipmaps_memory_budget: [stream, level.streaming_mipmaps_memory_budget],
        async_upload_buffer_size: [upload, level.async_upload_buffer_size],
    }
}

/// Apply settings only to the caller's private staging directory. Resource
/// aliases carry external asset filenames and path IDs from the warmup plan.
pub fn apply(
    data: &Path,
    compact_memory: bool,
    resources: &[(String, String, i64)],
    diagnostic: Option<Identity<'_>>,
) -> Result<Report> {
    let file = Managers::open(data)?;
    let mut updates = Replacements::new();

    let mut build = file.read::<BuildSettings>()?;
    ensure!(
        build.value.graphics_apis == [DIRECT3D11_DEVICE],
        "expected a single D3D11 graphics API"
    );
    build.value.graphics_apis = vec![METAL_DEVICE];
    build.stage(&mut updates)?;

    let mut graphics = file.read::<GraphicsSettings>()?;
    let [defines] = graphics
        .value
        .shader_defines_per_shader_compiler
        .as_mut_slice()
    else {
        anyhow::bail!("expected a single shader compiler");
    };
    ensure!(
        defines.shader_platform == D3D11 as i32,
        "expected the D3D11 shader compiler"
    );
    defines.shader_platform = METAL as i32;
    graphics.stage(&mut updates)?;

    let mut player = file.read::<PlayerSettings>()?;
    let player_settings = configure(&mut player.value, diagnostic)?;
    player.stage(&mut updates)?;

    let mut quality = file.read::<QualitySettings>()?;
    let levels = &mut quality.value.quality_settings;
    ensure!(!levels.is_empty(), "no Unity quality settings");
    let quality_settings = if !compact_memory {
        QualityChanges::Unchanged {}
    } else if let [level] = levels.as_mut_slice() {
        QualityChanges::Single(compact(level))
    } else {
        QualityChanges::Multiple {
            levels: levels.iter_mut().map(compact).collect(),
        }
    };
    quality.stage(&mut updates)?;

    let resource_manager = if resources.is_empty() {
        None
    } else {
        let mut table = file.read::<ResourceManager>()?;
        resources::register(&mut table.value, &file.externals(), resources)?;
        table.stage(&mut updates)?;
        Some(BTreeMap::from([("shader_references", resources.len())]))
    };
    file.write(updates)?;
    Ok(Report {
        build_settings: BTreeMap::from([("m_GraphicsAPIs", [[DIRECT3D11_DEVICE], [METAL_DEVICE]])]),
        graphics_settings: BTreeMap::from([("shaderPlatform", [D3D11 as i32, METAL as i32])]),
        player_settings,
        quality_settings,
        resource_manager,
    })
}
