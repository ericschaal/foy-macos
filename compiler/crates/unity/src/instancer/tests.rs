use std::{env, fs, path::PathBuf};

use dotnetdll::prelude::Instruction;
use rabex::objects::PPtr;
use serde_json::json;

use super::*;

fn api() -> Contract {
    Contract {
        settings_path: "settings/example".into(),
        compute_paths: ["compute/example".into()].into(),
        metal: Binding {
            platform: 4,
            matrix: 2,
            preset: 1,
        },
        divisors: [
            (
                0,
                Divisors {
                    threads: 32,
                    side: 4,
                },
            ),
            (
                1,
                Divisors {
                    threads: 64,
                    side: 8,
                },
            ),
            (
                2,
                Divisors {
                    threads: 128,
                    side: 8,
                },
            ),
        ]
        .into(),
    }
}

fn current(custom: bool) -> Settings {
    Settings {
        script: PPtr::local(42),
        custom: u8::from(custom),
        binding: Binding {
            platform: 3,
            matrix: 5,
            preset: 0,
        },
    }
}

#[test]
fn selects_one_preset_for_every_kernel_and_preserves_custom_matrix() -> Result<()> {
    let groups = Groups::from([
        ([1, 1, 1], 1),
        ([128, 1, 1], 3),
        ([8, 8, 1], 2),
        ([8, 1, 8], 1),
    ]);
    for custom in [false, true] {
        let api = api();
        let before = current(custom);
        let after = api.plan(before, &groups)?;
        assert_eq!(
            after.binding,
            Binding {
                preset: 2,
                ..api.effective(before)
            }
        );
        assert_eq!(after.custom, 1);
        assert_eq!(api.plan(after, &groups)?, after);
    }
    Ok(())
}

#[test]
fn compatible_ambiguous_and_unknown_dispatches() -> Result<()> {
    let api = api();
    let planar = Groups::from([([8, 8, 1], 1)]);
    assert_eq!(api.plan(current(false), &planar)?, current(false));
    assert!(api.plan(current(true), &planar).is_err());
    let conflict = Groups::from([([128, 1, 1], 2), ([4, 4, 1], 1)]);
    assert!(api.plan(current(false), &conflict).is_err());
    assert!(api.plan(current(false), &Groups::new()).is_err());
    let mut unknown = current(true);
    unknown.binding.preset = 100;
    assert!(api.plan(unknown, &planar).is_err());
    Ok(())
}

#[test]
fn dispatch_divisors_must_be_positive_integral_constants() -> Result<()> {
    assert_eq!(
        contract::divisor(&Instruction::LoadConstantFloat32(32.0))?,
        32
    );
    assert_eq!(contract::divisor(&Instruction::LoadConstantInt32(16))?, 16);
    for op in [
        Instruction::LoadConstantFloat32(-1.0),
        Instruction::LoadConstantFloat64(f64::NAN),
        Instruction::LoadConstantFloat32(10.5),
        Instruction::LoadConstantInt32(0),
        Instruction::LoadConstantInt32(65536),
        Instruction::Return,
    ] {
        assert!(contract::divisor(&op).is_err());
    }
    Ok(())
}

#[test]
#[ignore = "requires a local Unity player and its verified shader pack"]
fn local_player() -> Result<()> {
    let data =
        PathBuf::from(env::var_os("UNITY_MAC_TEST_DATA").context("set UNITY_MAC_TEST_DATA")?)
            .canonicalize()?;
    let pack =
        PathBuf::from(env::var_os("UNITY_MAC_TEST_PACK").context("set UNITY_MAC_TEST_PACK")?)
            .canonicalize()?;
    let temp = tempfile::tempdir()?;
    let stage = temp.path().canonicalize()?;
    let api = Contract::read(&data)?;
    let names = settings::resources(&data)?;
    let mut files =
        std::collections::BTreeSet::from(["globalgamemanagers", "globalgamemanagers.assets"]);
    for key in api.compute_paths.iter().chain([&api.settings_path]) {
        let (file, _) = names.get(key).with_context(|| format!("missing {key}"))?;
        files.insert(file);
    }
    for file in files {
        let source = if pack.join(file).is_file() {
            &pack
        } else {
            &data
        };
        fs::copy(source.join(file), stage.join(file))?;
    }
    let managed = stage.join("Managed");
    fs::create_dir(&managed)?;
    for item in fs::read_dir(data.join("Managed"))? {
        let item = item?;
        if item.file_type()?.is_file() && item.path().extension().is_some_and(|ext| ext == "dll") {
            fs::copy(item.path(), managed.join(item.file_name()))?;
        }
    }
    let before = verify(&stage);
    let first = apply(&stage)?;
    assert_eq!(before.is_err(), first.changed);
    let again = verify(&stage)?;
    assert!(!apply(&stage)?.changed);
    assert!(first.compatible && again.compatible && !again.changed);
    assert_eq!(first.sha256, again.sha256);
    let read = |folder: &Path| -> Result<Digest> {
        let archive = Archive::open(&file_path(folder, &first.file)?)?;
        let info = archive
            .file
            .get_object_info(first.settings_id)
            .context("missing settings")?;
        Ok(Digest::of(&archive.raw(info)?))
    };
    let digest = read(&stage)?;
    if let Some(other) = env::var_os("UNITY_MAC_TEST_COMPATIBLE_DATA") {
        assert_eq!(digest, read(&PathBuf::from(other).canonicalize()?)?);
    }
    println!("{}", json!({ "report": first, "record_sha256": digest }));
    Ok(())
}
