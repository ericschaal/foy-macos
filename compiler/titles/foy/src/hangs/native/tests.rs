use super::*;

const ID: &str = "01234567-1111-2222-3333-444444444444";

#[test]
fn only_trusted_arm64_images_and_relative_offsets_reach_atos() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join(UNITY);
    std::fs::write(&path, [])?;
    let images = format!("  0x1000 - 0x11ff +{UNITY} (0) <{ID}> /private/Secret\n");
    let pcs = BTreeSet::from([0x1004, 0x1028, 0x3000]);
    let (status, labels) = lookup(&root, UNITY, &pcs, &images, |command| {
        let args = command.get_args().collect::<Vec<_>>();
        if args[0] == "dwarfdump" {
            return Some(format!("UUID: {ID} (arm64) /private/Secret\n"));
        }
        assert_eq!(
            args,
            [
                "atos",
                "-arch",
                "arm64",
                "-o",
                path.to_str()?,
                "-offset",
                "0x4",
                "0x28"
            ]
        );
        Some(format!(
            "Loop::Update(float) (in {UNITY}) (/Secret:100)\n0x1028 (in {UNITY})\n"
        ))
    })?;
    assert_eq!(status, "partial");
    assert_eq!(
        labels,
        BTreeMap::from([(0x1004, "Loop::Update".to_owned())])
    );
    let (status, _) = lookup(&root, UNITY, &pcs, &images, |cmd| {
        assert_eq!(cmd.get_args().next()?.to_str()?, "dwarfdump");
        Some(format!("UUID: {ID} (x86_64) /private/Secret\n"))
    })?;
    assert_eq!(status, "uuid_mismatch");
    assert_eq!(
        lookup(&root, UNITY, &pcs, &images, |_| None)?.0,
        "tool_unavailable"
    );
    assert_eq!(
        lookup(&root, UNITY, &pcs, &images.repeat(2), |_| unreachable!())?.0,
        "ambiguous_image"
    );
    Ok(())
}
