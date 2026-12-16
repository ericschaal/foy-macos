use super::super::{FILE, ID_FILE, latest, tests::fixture};
use super::*;
use std::os::unix::fs::symlink;

#[test]
fn recover_every_interrupted_move_and_partial_undo() -> Result<()> {
    for cut in 0..=MEMBERS.len() * 2 + 1 {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let stage = private(root, STAGE)?;
        fixture(root, "first", true)?;
        fixture(stage.path(), "second", true)?;
        let record = Journal::prepare(root, stage.path())?;
        let backup = root.join(&record.backup);
        for (i, name) in MEMBERS
            .into_iter()
            .chain(MEMBERS.into_iter().rev())
            .take(cut)
            .enumerate()
        {
            if i < MEMBERS.len() {
                relocate(root, &backup, name, record.old[name])?;
            } else {
                relocate(stage.path(), root, name, record.new[name])?;
            }
        }
        if cut > MEMBERS.len() * 2 {
            // Simulate interruption while returning the new app to staging.
            relocate(root, stage.path(), APP, record.new[APP])?;
        }
        restore(root)?;
        assert_eq!(inventory(root)?, record.old);
        assert_eq!(inventory(stage.path())?, record.new);
        assert!(!root.join(JOURNAL).exists());
    }
    Ok(())
}

#[test]
fn interrupted_first_install_retains_the_private_stage_until_recovery() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let tx = super::super::Transaction::start(&root)?;
    let stage = tx.stage().to_owned();
    fixture(&stage, "first", false)?;
    let record = Journal::prepare(&root, &stage)?;
    relocate(&stage, &root, ID_FILE, record.new[ID_FILE])?;
    drop(tx);
    assert!(stage.exists());
    assert!(super::super::installed(&root, false).is_err());
    let original = root.join("renamed");
    fs::rename(&stage, &original)?;
    fs::create_dir(&stage)?;
    assert!(restore(&root).is_err());
    assert!(root.join(ID_FILE).exists());
    fs::remove_dir(&stage)?;
    fs::rename(original, &stage)?;
    restore(&root)?;
    assert!(inventory(&root)?.is_empty());
    assert_eq!(inventory(&stage)?, record.new);
    Ok(())
}

#[test]
fn rollback_preserves_unmanaged_files_and_finder_metadata() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join("notes"), "untouched")?;
    let stage = private(root, STAGE)?;
    fixture(stage.path(), "first", true)?;
    let first = inventory(stage.path())?;
    assert!(replace(root, stage.path())?.is_none());
    let stage = private(root, STAGE)?;
    fixture(stage.path(), "second", false)?;
    let second = inventory(stage.path())?;
    let backup = replace(root, stage.path())?.context("missing predecessor")?;
    fs::write(backup.join(".DS_Store"), "metadata")?;
    assert_eq!(latest(root)?, backup);
    let next = replace(root, &backup)?.context("missing rollback backup")?;
    assert_eq!(inventory(root)?, first);
    assert_eq!(inventory(&next)?, second);
    assert_eq!(latest(root)?, next);
    assert_eq!(fs::read_to_string(backup.join(".DS_Store"))?, "metadata");
    assert_eq!(fs::read_to_string(root.join("notes"))?, "untouched");
    Ok(())
}

#[test]
fn compromised_journal_or_missing_member_blocks_all_moves() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let stage = private(root, STAGE)?;
    fixture(root, "old", true)?;
    fixture(stage.path(), "new", false)?;
    let mut record = Journal::prepare(root, stage.path())?;
    let backup = root.join(&record.backup);
    relocate(root, &backup, APP, record.old[APP])?;
    let original = record.source.clone();
    record.source = "../other".into();
    fs::write(root.join(JOURNAL), serde_json::to_vec(&record)?)?;
    assert!(restore(root).is_err());
    assert!(!root.join(APP).exists());
    record.source = original;
    record.locations = None; // Legacy record with no directory identities.
    fs::write(root.join(JOURNAL), serde_json::to_vec(&record)?)?;
    let missing = stage.path().join(ID_FILE);
    fs::rename(&missing, root.join("missing"))?;
    assert!(restore(root).is_err());
    assert!(!root.join(APP).exists());
    fs::rename(root.join("missing"), missing)?;
    restore(root)?;
    assert_eq!(inventory(root)?, record.old);
    Ok(())
}

#[test]
fn refuses_unmanaged_stage_files_and_exclusive_move_collisions() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let stage = private(root, STAGE)?;
    fixture(stage.path(), "new", false)?;
    symlink("unrelated", stage.path().join("unknown"))?;
    assert!(replace(root, stage.path()).is_err());
    assert!(!root.join(JOURNAL).exists());
    for name in [FILE, APP] {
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
