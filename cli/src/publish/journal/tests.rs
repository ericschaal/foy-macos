use super::super::{
    FILE, ID_FILE, latest,
    tests::{fixture, stock_profile},
};
use super::*;
use crate::profile::test_profile;
use std::os::unix::fs::symlink;

#[test]
fn recover_every_interrupted_move_and_partial_undo() -> Result<()> {
    for profile in [test_profile(), stock_profile()] {
        let layout = Layout::new(&profile);
        let members = layout.members().collect::<Vec<_>>();
        for cut in 0..=members.len() * 2 + 1 {
            let temp = tempfile::tempdir()?;
            let root = temp.path();
            let stage = private(root, STAGE)?;
            fixture(root, "first", profile.runtime, &profile)?;
            fixture(stage.path(), "second", false, &profile)?;
            let record = Journal::prepare(root, stage.path(), &layout)?;
            let backup = root.join(&record.backup);
            for (i, name) in members
                .iter()
                .copied()
                .chain(members.iter().copied().rev())
                .take(cut)
                .enumerate()
            {
                if i < members.len() {
                    relocate(root, &backup, name, record.old[name])?;
                } else {
                    relocate(stage.path(), root, name, record.new[name])?;
                }
            }
            if cut > members.len() * 2 {
                // Simulate interruption while returning the new app to staging.
                relocate(root, stage.path(), &layout.app, record.new[&layout.app])?;
            }
            restore(root, &layout)?;
            assert_eq!(layout.inventory(root)?, record.old);
            assert_eq!(layout.inventory(stage.path())?, record.new);
            assert!(!root.join(JOURNAL).exists());
        }
    }
    Ok(())
}

#[test]
fn recovery_checks_identity_before_touching_an_interrupted_install() -> Result<()> {
    let profile = test_profile();
    let layout = Layout::new(&profile);
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let stage = private(root, STAGE)?;
    fixture(root, "first", true, &profile)?;
    fixture(stage.path(), "next", false, &profile)?;
    let record = Journal::prepare(root, stage.path(), &layout)?;
    let backup = root.join(&record.backup);
    relocate(root, &backup, &layout.app, record.old[&layout.app])?;
    let mut other = test_profile();
    other.identifier.push_str(".other");
    assert!(restore(root, &Layout::new(&other)).is_err());
    assert!(backup.join(&layout.app).exists());
    assert!(!root.join(&layout.app).exists());
    assert!(root.join(JOURNAL).exists());
    let foreign = root.join("other-checks.json");
    fs::write(&foreign, "another title")?;
    restore(root, &layout)?;
    assert_eq!(fs::read_to_string(&foreign)?, "another title");
    assert_eq!(layout.inventory(root)?, record.old);
    Ok(())
}

#[test]
fn interrupted_first_install_retains_the_private_stage_until_recovery() -> Result<()> {
    let profile = test_profile();
    let layout = Layout::new(&profile);
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let tx = super::super::Transaction::start(&root, &profile)?;
    let stage = tx.stage().to_owned();
    fixture(&stage, "first", false, &profile)?;
    let record = Journal::prepare(&root, &stage, &layout)?;
    relocate(&stage, &root, ID_FILE, record.new[ID_FILE])?;
    drop(tx);
    assert!(stage.exists());
    assert!(super::super::installed(&root, false, &profile).is_err());
    let original = root.join("renamed");
    fs::rename(&stage, &original)?;
    fs::create_dir(&stage)?;
    assert!(restore(&root, &layout).is_err());
    assert!(root.join(ID_FILE).exists());
    fs::remove_dir(&stage)?;
    fs::rename(original, &stage)?;
    restore(&root, &layout)?;
    assert!(layout.inventory(&root)?.is_empty());
    assert_eq!(layout.inventory(&stage)?, record.new);
    Ok(())
}

#[test]
fn rollback_preserves_unmanaged_files_and_finder_metadata() -> Result<()> {
    let profile = test_profile();
    let layout = Layout::new(&profile);
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join("notes"), "untouched")?;
    let stage = private(root, STAGE)?;
    fixture(stage.path(), "first", true, &profile)?;
    let first = layout.inventory(stage.path())?;
    assert!(replace(root, stage.path(), &layout)?.is_none());
    let stage = private(root, STAGE)?;
    fixture(stage.path(), "second", false, &profile)?;
    let second = layout.inventory(stage.path())?;
    let backup = replace(root, stage.path(), &layout)?.context("missing predecessor")?;
    fs::write(backup.join(".DS_Store"), "metadata")?;
    assert_eq!(latest(root)?, backup);
    let next = replace(root, &backup, &layout)?.context("missing rollback backup")?;
    assert_eq!(layout.inventory(root)?, first);
    assert_eq!(layout.inventory(&next)?, second);
    assert_eq!(latest(root)?, next);
    assert_eq!(fs::read_to_string(backup.join(".DS_Store"))?, "metadata");
    assert_eq!(fs::read_to_string(root.join("notes"))?, "untouched");
    Ok(())
}

#[test]
fn compromised_journal_or_missing_member_blocks_all_moves() -> Result<()> {
    let profile = test_profile();
    let layout = Layout::new(&profile);
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let stage = private(root, STAGE)?;
    fixture(root, "old", true, &profile)?;
    fixture(stage.path(), "new", false, &profile)?;
    let mut record = Journal::prepare(root, stage.path(), &layout)?;
    let backup = root.join(&record.backup);
    relocate(root, &backup, &layout.app, record.old[&layout.app])?;
    let original = record.source.clone();
    record.source = "../other".into();
    fs::write(root.join(JOURNAL), serde_json::to_vec(&record)?)?;
    assert!(restore(root, &layout).is_err());
    assert!(!root.join(&layout.app).exists());
    record.source = original;
    let mut incomplete = serde_json::to_value(&record)?;
    incomplete
        .as_object_mut()
        .context("missing journal")?
        .remove("locations");
    fs::write(root.join(JOURNAL), serde_json::to_vec(&incomplete)?)?;
    assert!(restore(root, &layout).is_err());
    assert!(!root.join(&layout.app).exists());
    fs::write(root.join(JOURNAL), serde_json::to_vec(&record)?)?;
    let missing = stage.path().join(ID_FILE);
    fs::rename(&missing, root.join("missing"))?;
    assert!(restore(root, &layout).is_err());
    assert!(!root.join(&layout.app).exists());
    fs::rename(root.join("missing"), missing)?;
    restore(root, &layout)?;
    assert_eq!(layout.inventory(root)?, record.old);
    Ok(())
}

#[test]
fn refuses_unmanaged_stage_files_and_exclusive_move_collisions() -> Result<()> {
    let profile = test_profile();
    let layout = Layout::new(&profile);
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let stage = private(root, STAGE)?;
    fixture(stage.path(), "new", false, &profile)?;
    symlink("unrelated", stage.path().join("unknown"))?;
    assert!(replace(root, stage.path(), &layout).is_err());
    assert!(!root.join(JOURNAL).exists());
    for name in [FILE, layout.app.as_str()] {
        let target = root.join(name);
        if name == FILE {
            fs::write(&target, "unrelated")?;
        } else {
            fs::create_dir(&target)?;
        }
        let prior = id(&target.symlink_metadata()?);
        let source = id(&stage.path().join(name).symlink_metadata()?);
        assert!(relocate(stage.path(), root, name, source).is_err());
        assert_eq!(id(&target.symlink_metadata()?), prior);
        assert_eq!(id(&stage.path().join(name).symlink_metadata()?), source);
    }
    Ok(())
}
