mod fixtures;

use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::publish::APP;

use super::{
    KIT, clean,
    files::{self, Entry, Inventory},
};
use fixtures::{Fixture, lines, write_json};

fn load(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn total(paths: &[PathBuf]) -> Result<u64> {
    paths.iter().map(|p| Ok(fs::metadata(p)?.len())).sum()
}

#[test]
fn preview_and_apply_only_verified_obsolete_builds() -> Result<()> {
    let lab = Fixture::new()?;
    let old = [
        lab.bundle("diag-previous-abc01_23")?,
        lab.bundle("candidate-abcdef12")?,
    ];
    let mut keep = Vec::new();
    for name in [
        "play-previous-abcd1234",
        "test",
        "working",
        "current",
        "candidate-not-a-temp",
        "candidate-abcd1234.old",
        ".foy-backup-00000000",
    ] {
        keep.push(lab.bundle(name)?);
    }
    let mut expected = Vec::new();
    for dir in &old {
        for entry in walkdir::WalkDir::new(dir) {
            let item = entry?;
            if item.file_type().is_file() {
                expected.push(item.into_path());
            }
        }
    }
    let mut preview = clean(&lab.root, false, false)?;
    assert_eq!(preview["logical_bytes"], total(&expected)?);
    assert_eq!(preview["files"], expected.len());
    assert_eq!(preview["apply"], false);
    assert_eq!(preview["groups"]["diagnostics"]["items"], 1);
    assert_eq!(preview["groups"]["candidates"]["items"], 1);
    assert!(old.iter().all(|p| p.exists()));
    preview["apply"] = json!(true);
    assert_eq!(clean(&lab.root, true, false)?, preview);
    assert!(old.iter().all(|p| !p.exists()));
    assert!(keep.iter().all(|p| p.join("manifest.json").is_file()));
    assert_eq!(clean(&lab.root, true, false)?["files"], 0);
    Ok(())
}

#[test]
fn links_and_dangling_render_lab_references_protect_builds() -> Result<()> {
    let lab = Fixture::new()?;
    let render = lab.build.join("renderlab/old lab/Contents");
    fs::create_dir_all(&render)?;
    for i in 0..4 {
        let name = format!("candidate-{i:08}");
        let folder = lab.bundle(&name)?;
        match i {
            0 => symlink(
                Path::new("../../..")
                    .join(&name)
                    .join(APP)
                    .join("Contents/Resources/Data/globalgamemanagers"),
                render.join("asset"),
            )?,
            1 => symlink(folder.join("missing child"), render.join("broken"))?,
            2 => symlink(&folder, lab.build.join("current"))?,
            _ => {
                fs::create_dir(lab.root.join("out"))?;
                symlink(folder.join(APP), lab.root.join("out").join(APP))?;
            }
        }
    }
    let report = clean(&lab.root, true, false)?;
    assert_eq!(report["files"], 0);
    assert_eq!(report["skipped"]["referenced"], 4);
    Ok(())
}

#[test]
fn nested_capture_links_and_cycles_fail_closed() -> Result<()> {
    let lab = Fixture::new()?;
    let (_, streams) = lab.frames("reload-1234abcd", 0)?;
    let render = lab.build.join("renderlab");
    fs::create_dir(&render)?;
    symlink(&streams[0], render.join("capture"))?;
    let report = clean(&lab.root, true, true)?;
    assert_eq!(report["skipped"]["referenced"], 1);
    assert!(streams.iter().all(|p| p.is_file()));
    symlink("cycle", render.join("cycle"))?;
    assert!(clean(&lab.root, true, true).is_err());
    assert!(streams.iter().all(|p| p.is_file()));
    Ok(())
}

#[test]
fn signature_entries_cannot_direct_deletion() -> Result<()> {
    let lab = Fixture::new()?;
    let keep = lab.bundle("candidate-11111111")?;
    let outside = lab.build.join("personal.txt");
    fs::write(&outside, b"private")?;
    let seal = keep.join(APP).join("Contents/_CodeSignature/CodeResources");
    let mut signed: Value = plist::from_file(&seal)?;
    signed["files2"]["../../../personal.txt"] = json!({});
    plist::to_file_xml(&seal, &signed)?;
    assert_eq!(clean(&lab.root, true, false)?["files"], 0);
    assert!(keep.is_dir());
    assert_eq!(fs::read(outside)?, b"private");
    Ok(())
}

#[test]
fn underwater_keeps_everything_except_complete_opted_in_raw_sets() -> Result<()> {
    let lab = Fixture::new()?;
    let (run, mut files) = lab.dive("reload-abc12_34", 1280, 720)?;
    files.extend(lab.dive("reload-aaa22222", 1920, 1080)?.1);
    let mut keep = vec![run.join("summary.json"), run.join("events.jsonl")];
    for name in [
        "Player.log",
        "console.log",
        "seabed.png",
        "untouched.png",
        "compare.html",
        "untouched-before.rgba16f",
        "air-extra.rgba16f",
        "other.rgba16f",
    ] {
        let path = run.join(name);
        fs::write(&path, "private")?;
        keep.push(path);
    }
    assert_eq!(clean(&lab.root, true, false)?["files"], 0);
    let mut preview = clean(&lab.root, false, true)?;
    assert_eq!(
        preview["groups"]["captures"],
        json!({
            "items":2, "files":64, "logical_bytes":(1280*720 + 1920*1080)*32*8,
        })
    );
    assert!(files.iter().all(|p| p.exists()));
    preview["apply"] = json!(true);
    assert_eq!(clean(&lab.root, true, true)?, preview);
    assert!(keep.iter().all(|p| p.is_file()));
    assert!(files.iter().all(|p| !p.exists()));
    assert_eq!(clean(&lab.root, false, true)?["skipped"], json!({}));
    Ok(())
}

#[test]
fn underwater_must_match_summary_events_and_app_lifecycle() -> Result<()> {
    let lab = Fixture::new()?;
    let (run, files) = lab.dive("reload-oooooooo", 1280, 720)?;
    let path = run.join("events.jsonl");
    let summary = run.join("summary.json");
    let original = fs::read_to_string(&path)?
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<Vec<Value>>>()?;
    let report = load(&summary)?;
    for key in [
        "isolated",
        "renderer",
        "duplicate",
        "phase",
        "spans",
        "width",
        "display",
        "restored",
        "stop",
        "quitting",
        "failed",
        "pixels",
        "plane",
        "mixed",
        "error",
    ] {
        let mut rows = original.clone();
        let mut candidate = report.clone();
        let end = rows.len();
        match key {
            "isolated" => rows[0][key] = json!(false),
            "renderer" => rows[1][key] = json!("other"),
            "duplicate" => rows.insert(4, rows[2].clone()),
            "phase" => rows[2][key] = json!("../other"),
            "spans" => rows[3][key] = json!(true),
            "width" => rows[4]["height_px"] = json!(1280),
            "display" => candidate[key][0]["width"] = json!(1920),
            "restored" => rows[end - 3][key] = json!(false),
            "stop" => rows[end - 2]["reason"] = json!("timeout"),
            "quitting" => {
                rows.pop();
            }
            "failed" => candidate["checks"]["underwater"] = json!(false),
            "pixels" => candidate["underwater"]["views"]["air"]["pixels"] = json!(1),
            "plane" => candidate["underwater"]["views"]["air"]["before"] = Value::Null,
            "mixed" => candidate["checks"]["flicker"] = json!(true),
            _ => rows.insert(5, json!({"event":"probe_error"})),
        }
        lines(&path, &rows)?;
        write_json(&summary, &candidate)?;
        assert_eq!(clean(&lab.root, true, true)?["files"], 0, "{key}");
        assert!(files.iter().all(|p| p.is_file()));
    }
    Ok(())
}

#[test]
fn incomplete_modified_linked_or_late_underwater_frames_keep_every_plane() -> Result<()> {
    let lab = Fixture::new()?;
    for (i, flag) in [
        "missing", "changed", "newer", "hardlink", "symlink", "events",
    ]
    .into_iter()
    .enumerate()
    {
        let (run, files) = lab.dive(&format!("reload-{i:08}"), 1280, 720)?;
        let target = files.last().context("missing target")?;
        match flag {
            "missing" => fs::remove_file(target)?,
            "changed" => fs::write(target, b"changed")?,
            "newer" => {
                let t = run.join("summary.json").metadata()?.modified()? + Duration::from_secs(5);
                fs::File::open(target)?.set_modified(t)?;
            }
            "hardlink" => fs::hard_link(target, lab.root.join("personal"))?,
            "symlink" => {
                fs::remove_file(target)?;
                symlink(&files[0], target)?;
            }
            _ => fs::remove_file(run.join("events.jsonl"))?,
        }
        assert_eq!(clean(&lab.root, true, true)?["files"], 0);
        assert!(files[0].is_file());
    }
    Ok(())
}

#[test]
fn rejects_alias_roots_linked_metadata_and_linked_subdirectories() -> Result<()> {
    let lab = Fixture::new()?;
    let alias = lab.root.join("alias");
    symlink(&lab.root, &alias)?;
    assert!(clean(&alias, true, false).is_err());
    assert!(clean(&lab.build, true, false).is_err());
    for name in ["logs", "renderlab"] {
        let path = lab.build.join(name);
        symlink(&lab.root, &path)?;
        assert!(clean(&lab.root, true, true).is_err());
        fs::remove_file(path)?;
    }
    fs::remove_dir(&lab.build)?;
    assert_eq!(clean(&lab.root, true, true)?["files"], 0);
    symlink(&lab.root, &lab.build)?;
    assert!(clean(&lab.root, true, false).is_err());
    fs::remove_file(&lab.build)?;
    let marker = lab.root.join(KIT[0]);
    fs::remove_file(&marker)?;
    symlink(lab.root.join(KIT[1]), &marker)?;
    assert!(clean(&lab.root, true, false).is_err());
    Ok(())
}

#[test]
fn descriptor_relative_removal_rejects_replaced_files_and_parent_links() -> Result<()> {
    let lab = Fixture::new()?;
    let id = files::directory(&lab.build)?;
    let dir = lab.build.join("case");
    fs::create_dir(&dir)?;
    let target = dir.join("flicker.rgba");
    fs::write(&target, b"raw")?;
    let plan = Inventory::from([(target.clone(), Entry::file(&target)?)]);
    let other = lab.root.join("other");
    fs::rename(&dir, &other)?;
    symlink(&other, &dir)?;
    assert!(files::remove(&lab.build, id, &plan).is_err());
    assert!(other.join("flicker.rgba").is_file());
    fs::remove_file(&dir)?;
    fs::create_dir(&dir)?;
    fs::write(&target, b"new")?;
    assert!(files::remove(&lab.build, id, &plan).is_err());
    assert_eq!(fs::read(&target)?, b"new");
    Ok(())
}

#[test]
fn unknown_files_links_or_wrong_identity_keep_the_whole_tree() -> Result<()> {
    let lab = Fixture::new()?;
    let private = lab.root.join("personal.txt");
    fs::write(&private, "private")?;
    let mut builds = Vec::new();
    for (i, flag) in [
        "note", "save", "link", "hardlink", "manifest", "oversize", "empty",
    ]
    .into_iter()
    .enumerate()
    {
        let dir = lab.bundle(&format!("diag-previous-{i:08}"))?;
        let contents = dir.join(APP).join("Contents");
        match flag {
            "note" => fs::write(contents.join("note.txt"), "private")?,
            "save" => {
                let seal = contents.join("_CodeSignature/CodeResources");
                let mut signed: Value = plist::from_file(&seal)?;
                signed["files2"]["Resources/Data/game.SAV"] = json!({});
                plist::to_file_xml(&seal, &signed)?;
                fs::write(contents.join("Resources/Data/game.SAV"), "save")?;
            }
            "link" => symlink(&private, contents.join("link"))?,
            "hardlink" => fs::hard_link(&private, contents.join("hardlink"))?,
            "manifest" => fs::write(dir.join("manifest.json"), r#"{"game":"another"}"#)?,
            "oversize" => fs::File::create(dir.join("manifest.json"))?.set_len(1_048_577)?,
            _ => fs::create_dir(contents.join("empty"))?,
        }
        builds.push(dir);
    }
    symlink(&lab.root, lab.build.join("candidate-abcd1234"))?;
    let result = clean(&lab.root, true, false)?;
    assert_eq!(result["files"], 0);
    assert_eq!(result["skipped"]["unverified"], builds.len() + 1);
    assert!(builds.iter().all(|p| p.exists()));
    assert_eq!(fs::read_to_string(private)?, "private");
    Ok(())
}

#[test]
fn signed_inventory_controls_native_helpers() -> Result<()> {
    let lab = Fixture::new()?;
    let old = lab.bundle("diag-previous-abcdef12")?;
    let keep = lab.bundle("candidate-abcdef12")?;
    for dir in [&old, &keep] {
        let contents = dir.join(APP).join("Contents");
        let seal = contents.join("_CodeSignature/CodeResources");
        let mut signed: Value = plist::from_file(&seal)?;
        for name in ["Frameworks/UnityPlayer.dylib", "Helpers/FOYShaderProgress"] {
            let path = contents.join(name);
            fs::create_dir_all(path.parent().context("missing parent")?)?;
            fs::write(path, b"fixture")?;
            if dir == &old || name.starts_with("Frameworks/") {
                signed["files2"][name] = json!({"cdhash":"fixture"});
            }
        }
        plist::to_file_xml(&seal, &signed)?;
    }
    let report = clean(&lab.root, true, false)?;
    assert_eq!(report["groups"]["diagnostics"]["items"], 1);
    assert!(!old.exists());
    assert!(
        keep.join(APP)
            .join("Contents/Helpers/FOYShaderProgress")
            .is_file()
    );
    Ok(())
}

#[test]
fn only_opted_in_completed_frame_streams_can_be_removed() -> Result<()> {
    let lab = Fixture::new()?;
    let (run, mut targets) = lab.frames("reload-abc12_34", 4)?;
    targets.extend(lab.frames("reload-aaa22222", 1)?.1);
    let mut keep = vec![run.join("summary.json"), run.join("reference/events.jsonl")];
    for name in [
        "Player.log",
        "reference/test.png",
        "reference/frame.rgba",
        "compare.html",
        "custom/flicker.rgba",
        "reference/save.sav",
    ] {
        let file = run.join(name);
        fs::create_dir_all(file.parent().context("missing parent")?)?;
        fs::write(&file, b"private")?;
        keep.push(file);
    }
    assert_eq!(clean(&lab.root, true, false)?["files"], 0);
    let preview = clean(&lab.root, false, true)?;
    assert_eq!(preview["logical_bytes"], total(&targets)?);
    assert_eq!(preview["files"], 19);
    assert_eq!(clean(&lab.root, true, true)?["files"], 19);
    assert!(keep.iter().all(|p| p.is_file()));
    assert!(targets.iter().all(|p| !p.exists()));
    Ok(())
}

#[test]
fn incomplete_or_unrelated_runs_are_retained() -> Result<()> {
    let lab = Fixture::new()?;
    let (run, _) = lab.frames("reload-00000001", 0)?;
    let path = run.join("summary.json");
    let mut summary = load(&path)?;
    summary["checks"]["closed"] = json!(false);
    write_json(&path, &summary)?;
    fs::remove_file(lab.frames("reload-00000002", 0)?.0.join("summary.json"))?;
    let (_, files) = lab.frames("reload-00000003", 0)?;
    fs::write(&files[1], b"changed")?;
    let (run, _) = lab.frames("reload-00000004", 0)?;
    fs::write(run.join("aa-1/events.jsonl"), b"[]")?;
    lab.frames("host-00000005", 0)?;
    symlink(&lab.root, lab.build.join("logs/reload-00000006"))?;
    assert_eq!(clean(&lab.root, true, true)?["files"], 0);
    assert!(files.iter().all(|p| p.is_file()));
    Ok(())
}
