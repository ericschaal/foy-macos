use super::*;
use dotnetdll::prelude::{
    Accessibility, Assembly, Method as Definition, MethodSignature, Module, Resolution, ReturnType,
    TypeDefinition, WriteOptions,
};
use std::{fs, os::unix::fs::symlink};

const ID: &str = "01234567-89ab-cdef-0123-456789abcdef";
const GUID: Guid = [
    0x67, 0x45, 0x23, 0x01, 0xab, 0x89, 0xef, 0xcd, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
];

fn assembly(name: &str) -> Result<Vec<u8>> {
    let mut module = Module::new("Synthetic.dll");
    module.mvid = GUID;
    let mut file = Resolution::new(module);
    file.assembly = Some(Assembly::new(name));
    file.push_type_definition(TypeDefinition::new(None, "Empty"));
    for (owner, method) in [("Player", "Update"), ("Network", "IMap<Key,Value>.Remove")] {
        let ty = file.push_type_definition(TypeDefinition::new(None, owner));
        file.push_method(
            ty,
            Definition::new(
                Accessibility::Public,
                MethodSignature::static_member(ReturnType::VOID, vec![]),
                method,
                None,
            ),
        );
    }
    Ok(file.write(WriteOptions::default())?)
}

fn image(folder: &Path, assembly_name: &str) -> Result<Image> {
    let data = assembly(assembly_name)?;
    let path = folder.join(format!("{assembly_name}.dll"));
    fs::write(&path, &data)?;
    Ok(Image {
        paths: vec![path],
        size: Some(data.len() as u64),
        digest: hex::encode(Sha256::digest(data)),
    })
}

#[test]
fn candidates_follow_the_profile_and_selected_cache() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let cache = root.join("custom cache");
    let runtime = cache.join("unity-mac/runtime").join("ab".repeat(32));
    fs::create_dir_all(&runtime)?;
    let mut profile = crate::profile::test_profile();
    let file = format!("{}_Data/Managed/Synthetic.dll", profile.product);
    profile.files.insert(
        file.clone(),
        serde_json::from_value(json!([12, "cd".repeat(32)]))?,
    );
    for (name, source, digest) in [
        ("Synthetic.dll", Origin::Original, "cd"),
        ("Package.dll", Origin::Rebuilt, "ab"),
    ] {
        profile.managed.insert(
            name.into(),
            unity_packager::Assembly {
                source,
                sha256: digest.repeat(32),
            },
        );
    }
    let images = candidates(&SymbolSources {
        root,
        profile: &profile,
        cache: &cache,
    })?;
    let installed = root
        .join("out")
        .join(profile.app())
        .join("Contents/Resources/Data/Managed/Synthetic.dll");
    assert!(images.iter().any(|entry| entry.digest == "ab".repeat(32)
        && entry.paths == [installed.with_file_name("Package.dll")]));
    assert!(images.iter().any(|entry| entry.size == Some(12)
        && entry.digest == "cd".repeat(32)
        && entry.paths[0].ends_with(&file)
        && entry.paths[1] == installed));
    assert!(
        images
            .iter()
            .any(|entry| entry.paths.iter().any(|path| path.starts_with(&runtime)))
    );
    Ok(())
}

#[test]
fn matched_rows_use_verified_metadata_and_little_endian_guid_fields() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let index = format!(
        "UnityPort managed v1 4\nJ abcde0 16 {ID} 1\nJ 1000 2 {ID} 2\nJ 9800 2 {ID} 3\nUnityPort managed end 3\n"
    );
    let pcs = BTreeSet::from([0xabcdef, 0xabcdf0, 0x1000, 0x9800]);
    let (info, names) = resolve_with(&index, &pcs, |wanted| {
        assert_eq!(wanted, &BTreeSet::from([(GUID, 1), (GUID, 2), (GUID, 3)]));
        lookup(vec![image(&root, "Synthetic")?], wanted)
    })?;
    assert_eq!(
        info,
        json!({"status":"partial","ranges":3,"matched":3,"resolved":2})
    );
    assert_eq!(names[&0xabcdef], "Synthetic!Player.Update");
    assert_eq!(names[&0x1000], "Synthetic!Network.IMap<Key,Value>.Remove");
    Ok(())
}

#[test]
fn duplicates_tampering_links_and_unsafe_names_are_not_attributed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let wanted = BTreeSet::from([(GUID, 1)]);
    assert!(lookup(vec![image(&root, "One")?, image(&root, "Two")?], &wanted)?.is_empty());
    let mut file = image(&root, "Backup")?;
    let original = &file.paths[0];
    let backup = root.join("installed.dll");
    fs::rename(original, &backup)?;
    symlink(&backup, original)?;
    assert!(file.verified().is_none());
    file.paths.push(backup.clone());
    assert!(file.verified().is_some());
    fs::write(
        backup,
        vec![0; fs::metadata(&file.paths[1])?.len() as usize],
    )?;
    assert!(file.verified().is_none());
    for name in ["../secret", "0x1234", "line\nbreak", "alias!method"] {
        assert!(!safe(name));
    }
    Ok(())
}

#[test]
fn invalidated_malformed_and_ambiguous_indices_never_trigger_lookup() -> Result<()> {
    let row = format!("J abcde0 16 {ID} 1\n");
    let valid = format!("UnityPort managed v1 1\n{row}UnityPort managed end 1\n");
    let overlap =
        format!("UnityPort managed v1 2\n{row}J abcde0 16 {ID} 2\nUnityPort managed end 2\n");
    for (index, status) in [
        ("UnityPort managed invalidated\n".into(), "invalidated"),
        (valid.replace("end 1", "end 2"), "malformed"),
        (valid.replace("abcde0", "ffffffffffffffff"), "malformed"),
        (valid.replace("16 ", "15 "), "captured"),
        (
            valid.replace(" 1\nUnityPort", " 16777216\nUnityPort"),
            "malformed",
        ),
        (overlap, "captured"),
    ] {
        let (info, labels) = resolve_with(&index, &BTreeSet::from([0xabcdef]), |_| unreachable!())?;
        assert_eq!(info["status"], status);
        assert!(labels.is_empty());
    }
    Ok(())
}
