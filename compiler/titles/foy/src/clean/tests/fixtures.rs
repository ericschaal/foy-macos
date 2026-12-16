//! Deliberately tiny, unsigned fixtures. The frame streams are sparse.
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

use anyhow::Result;
use serde_json::{Value, json};
use tempfile::{Builder, TempDir};

use super::super::{
    KIT,
    captures::{CASES, PHASES, PLANES},
};
use crate::{
    publish::APP,
    source::{BUILD, EXECUTABLE, IDENTIFIER, PRODUCT, STEAM_ID},
};

pub(super) struct Fixture {
    _temp: TempDir,
    pub root: PathBuf,
    pub build: PathBuf,
}

pub(super) fn write_json(path: &Path, value: &Value) -> Result<()> {
    fs::write(path, serde_json::to_vec(value)?)?;
    Ok(())
}

pub(super) fn lines(path: &Path, events: &[Value]) -> Result<()> {
    let mut buffer = String::new();
    for row in events {
        buffer.push_str(&row.to_string());
        buffer.push('\n');
    }
    fs::write(path, buffer)?;
    Ok(())
}

impl Fixture {
    pub fn new() -> Result<Self> {
        let temp = Builder::new().prefix("disposable cache test ").tempdir()?;
        let root = temp.path().canonicalize()?;
        for marker in KIT {
            let path = root.join(marker);
            fs::create_dir_all(path.parent().unwrap_or(&root))?;
            fs::write(path, b"fixture")?;
        }
        let build = root.join(".build");
        fs::create_dir(&build)?;
        Ok(Self {
            _temp: temp,
            root,
            build,
        })
    }

    pub fn bundle(&self, name: &str) -> Result<PathBuf> {
        let diagnostic = name.starts_with("diag-previous-");
        let suffix = if diagnostic { ".test.123456abcdef" } else { "" };
        let identifier = format!("{IDENTIFIER}{suffix}");
        let dir = self.build.join(name);
        let contents = dir.join(APP).join("Contents");
        let data = contents.join("Resources/Data");
        fs::create_dir_all(data.join("Managed"))?;
        fs::create_dir_all(contents.join("MacOS"))?;
        fs::create_dir_all(contents.join("_CodeSignature"))?;
        fs::write(contents.join("MacOS").join(EXECUTABLE), b"dummy")?;
        fs::write(data.join("globalgamemanagers"), b"asset")?;
        fs::write(data.join("Managed/Assembly-CSharp.dll"), b"game")?;
        if diagnostic {
            fs::write(data.join("app.info"), b"FOY Diagnostics\nFOY Network Test")?;
            fs::write(data.join("Managed/FoyDiagnostics.dll"), b"fixture")?;
        } else {
            fs::write(dir.join("steam_appid.txt"), STEAM_ID)?;
            fs::write(data.join("app.info"), format!("Odinsoft\n{PRODUCT}"))?;
        }
        plist::to_file_xml(
            contents.join("Info.plist"),
            &json!({
                "CFBundleIdentifier":identifier, "CFBundleExecutable":EXECUTABLE,
                "CFBundleName":PRODUCT, "CFBundleVersion":BUILD
            }),
        )?;
        write_json(
            &dir.join("manifest.json"),
            &json!({
                "game":PRODUCT, "arch":"arm64", "steam_build":BUILD, "diagnostic":diagnostic,
                "bundle_identifier":identifier
            }),
        )?;
        let mut files = json!({});
        for item in walkdir::WalkDir::new(&data) {
            let item = item?;
            if item.file_type().is_file() {
                files[item
                    .path()
                    .strip_prefix(&contents)?
                    .to_string_lossy()
                    .as_ref()] = json!({});
            }
        }
        plist::to_file_binary(
            contents.join("_CodeSignature/CodeResources"),
            &json!({ "files2": files }),
        )?;
        Ok(dir)
    }

    pub fn frames(&self, name: &str, mode: usize) -> Result<(PathBuf, Vec<PathBuf>)> {
        let run = self.build.join("logs").join(name);
        let (mode, cases) = CASES[mode];
        let mut files = Vec::new();
        for case in cases.split_whitespace() {
            let folder = run.join(case);
            fs::create_dir_all(&folder)?;
            let count = if mode == "temporal" && case.starts_with("aa-") {
                120
            } else {
                90
            };
            let rows = (0..count)
                .map(|i| {
                    json!({
                        "event":"flicker_frame", "width":1280, "height":720, "i":i
                    })
                })
                .collect::<Vec<_>>();
            lines(&folder.join("events.jsonl"), &rows)?;
            let mut streams = vec![("flicker.rgba", count * 4)];
            if mode == "shadow_trace" {
                streams.extend([("mask.r8", count), ("depth.f32", 4)]);
            }
            for (file, stride) in streams {
                let target = folder.join(file);
                File::create(&target)?.set_len(1280 * 720 * stride)?;
                files.push(target);
            }
        }
        write_json(
            &run.join("summary.json"),
            &json!({
                "reload":true, "return_code":0,
                "checks":{"closed":true,"isolated":true,"completed":true,(mode):true}
            }),
        )?;
        Ok((run, files))
    }

    pub fn dive(&self, name: &str, width: u64, height: u64) -> Result<(PathBuf, Vec<PathBuf>)> {
        let run = self.build.join("logs").join(name);
        fs::create_dir_all(&run)?;
        let mut rows = vec![
            json!({"event":"profile","isolated":true,"host_test":true}),
            json!({"event":"started","renderer":"Metal"}),
        ];
        let mut views = json!({});
        let mut files = Vec::new();
        for phase in PHASES {
            let wet = !matches!(phase, "air" | "return");
            rows.extend([
                json!({"event":"dive","phase":phase,"camera":true,"active":wet,"width":width,"height_px":height}),
                json!({"event":"water_pass","phase":phase,"spans":wet}),
            ]);
            views[phase] = json!({"ok":true,"pixels":width*height});
            for plane in PLANES {
                views[phase][plane] = json!({"ok":true});
                let target = run.join(format!("{phase}-{plane}.rgba16f"));
                File::create(&target)?.set_len(width * height * 8)?;
                files.push(target);
            }
        }
        rows.insert(6, json!({"event":"frames"}));
        rows.extend([
            json!({"event":"display","width":width,"height":height}),
            json!({"event":"playable","restored":true}),
            json!({"event":"host_stop","reason":"complete"}),
            json!({"event":"quitting"}),
        ]);
        lines(&run.join("events.jsonl"), &rows)?;
        write_json(
            &run.join("summary.json"),
            &json!({
                "reload":true, "return_code":0, "display":[{"width":width,"height":height}],
                "checks":{"closed":true,"isolated":true,"completed":true,"underwater":true},
                "underwater":{"ok":true,"views":views}
            }),
        )?;
        Ok((run, files))
    }
}
