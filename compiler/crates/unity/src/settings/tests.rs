//! Exercise actual format-22 serialization, independent of any installed title.

use std::{fs, os::unix::fs::symlink};

use rabex::{
    UnityVersion,
    files::serializedfile::{CommonOffsetMap, builder::SerializedFileBuilder},
    tpk::TpkTypeTreeBlob,
};
use serde_json::json;

use super::*;
use crate::schema::{ObjectReference, PlatformShaderDefines, ResourceDependency};

fn reference(id: i64) -> ObjectReference {
    ObjectReference {
        file_id: 1,
        path_id: id,
    }
}

fn table() -> ResourceManager {
    ResourceManager {
        container: vec![
            ("Common".into(), reference(3)),
            ("sprites".into(), reference(7)),
            ("sprites".into(), reference(6)),
            ("z".into(), reference(1)),
        ],
        dependent_assets: vec![ResourceDependency {
            object: reference(7),
            dependencies: vec![reference(6)],
        }],
    }
}

fn quality() -> QualitySettings {
    QualitySettings {
        current_quality: 1,
        quality_settings: vec![
            QualitySetting {
                name: "Low".into(),
                streaming_mipmaps_memory_budget: 512.0,
                async_upload_buffer_size: 32,
                ..Default::default()
            },
            QualitySetting {
                name: "High".into(),
                streaming_mipmaps_memory_budget: 8192.0,
                async_upload_buffer_size: 512,
                anti_aliasing: 4,
                shadow_distance: 123.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn player() -> PlayerSettings {
    PlayerSettings {
        company_name: "Publisher".into(),
        product_name: "Example".into(),
        fullscreen_mode: 3,
        default_is_native_resolution: true,
        default_screen_height: 1440,
        default_screen_width: 2560,
        ..Default::default()
    }
}

fn fixture(apis: Vec<i32>) -> Result<Vec<u8>> {
    let version = UnityVersion::new(2022, 3, 7);
    let schemas = TpkTypeTreeBlob::embedded();
    let offsets = CommonOffsetMap::default();
    let mut file = SerializedFileBuilder::new(&version, &schemas, &offsets, false);
    file.get_or_insert_external("example.assets");
    file.add_object_at(
        47,
        &BuildSettings {
            graphics_apis: apis,
            scenes: vec!["Intro".into()],
            ..Default::default()
        },
    )?;
    file.add_object_at(
        21,
        &GraphicsSettings {
            shader_defines_per_shader_compiler: vec![PlatformShaderDefines {
                shader_platform: D3D11 as i32,
                defines_tier2: vec![13, 11, 101],
                ..Default::default()
            }],
            ..Default::default()
        },
    )?;
    file.add_object_at(22, &quality())?;
    file.add_object_at(52, &player())?;
    file.add_object_at(64, &table())?;
    Ok(file.write_vec()?)
}

#[test]
fn production_edits_keep_display_quality_and_resource_defaults() -> Result<()> {
    let data = tempfile::tempdir()?;
    fs::write(
        data.path().join(records::FILE),
        fixture(vec![DIRECT3D11_DEVICE])?,
    )?;
    let report = apply(data.path(), false, &[], None)?;
    let file = Managers::open(data.path())?;
    assert_eq!(
        file.read::<BuildSettings>()?.value.graphics_apis,
        [METAL_DEVICE]
    );
    let compiler = file
        .read::<GraphicsSettings>()?
        .value
        .shader_defines_per_shader_compiler;
    assert_eq!(compiler[0].shader_platform, METAL as i32);
    assert_eq!(compiler[0].defines_tier2, [13, 11, 101]);
    assert_eq!(file.read::<QualitySettings>()?.value, quality());
    assert_eq!(file.read::<ResourceManager>()?.value, table());
    assert_eq!(
        file.read::<PlayerSettings>()?.value,
        PlayerSettings {
            resizable_window: true,
            ..player()
        }
    );
    assert_eq!(
        serde_json::to_value(report)?,
        json!({
            "BuildSettings":{"m_GraphicsAPIs":[[2],[16]]},
            "GraphicsSettings":{"shaderPlatform":[4,14]},
            "PlayerSettings":{"resizableWindow":[false,true]},
            "QualitySettings":{}
        })
    );
    Ok(())
}

#[test]
fn compact_caps_large_budgets_and_registration_preserves_sub_assets() -> Result<()> {
    let data = tempfile::tempdir()?;
    fs::write(
        data.path().join(records::FILE),
        fixture(vec![DIRECT3D11_DEVICE])?,
    )?;
    let alias = ("warm/0000".to_owned(), "Example.assets".to_owned(), 4);
    let identity = Identity {
        company: "Testing",
        product: "Isolated",
    };
    apply(data.path(), true, &[alias], Some(identity))?;
    let file = Managers::open(data.path())?;
    let mut expected = quality();
    expected.quality_settings[1].streaming_mipmaps_memory_budget = 1536.0;
    expected.quality_settings[1].async_upload_buffer_size = 64;
    assert_eq!(file.read::<QualitySettings>()?.value, expected);
    assert_eq!(
        file.read::<PlayerSettings>()?.value,
        PlayerSettings {
            resizable_window: true,
            company_name: "Testing".into(),
            product_name: "Isolated".into(),
            ..player()
        }
    );
    let mut expected = table();
    expected
        .container
        .insert(3, ("warm/0000".into(), reference(4)));
    assert_eq!(file.read::<ResourceManager>()?.value, expected);
    let index = resources(data.path())?;
    assert_eq!(index["common"], ("example.assets".to_owned(), 3));
    assert_eq!(index["warm/0000"], ("example.assets".to_owned(), 4));
    assert!(!index.contains_key("sprites"));
    Ok(())
}

#[test]
fn ambiguous_aliases_and_wrong_platform_leave_staged_input_intact() -> Result<()> {
    let data = tempfile::tempdir()?;
    let path = data.path().join(records::FILE);
    let source = fixture(vec![DIRECT3D11_DEVICE])?;
    fs::write(&path, &source)?;
    for (alias, file, id) in [
        ("SPRITES/0000", "example.assets", 9),
        ("warm/0000", "absent.assets", 9),
        ("warm/0000", "example.assets", 0),
        ("warm/../sample", "example.assets", 4),
    ] {
        assert!(apply(data.path(), true, &[(alias.into(), file.into(), id)], None).is_err());
        assert_eq!(fs::read(&path)?, source);
    }
    let unsupported = fixture(vec![DIRECT3D11_DEVICE, METAL_DEVICE])?;
    fs::write(&path, &unsupported)?;
    assert!(apply(data.path(), false, &[], None).is_err());
    assert_eq!(fs::read(&path)?, unsupported);
    Ok(())
}

#[test]
fn linked_manager_is_never_replaced() -> Result<()> {
    let data = tempfile::tempdir()?;
    let original = data.path().join("original");
    let source = fixture(vec![DIRECT3D11_DEVICE])?;
    fs::write(&original, &source)?;
    let path = data.path().join(records::FILE);
    symlink(&original, &path)?;
    assert!(apply(data.path(), false, &[], None).is_err());
    assert!(path.is_symlink());
    assert_eq!(fs::read(&original)?, source);
    Ok(())
}
