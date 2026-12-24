//! Compile source cases using an external DXBC frontend.
use hlslcc::Stage;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use unity_packager::{output, resolve_output, run_bounded, verify};
use unity_shader_plan::Digest;

use crate::Library;

const SOURCES: &[&str] = &[
    "builtin/DefaultResourcesExtra/Unlit/Unlit-Color.shader",
    "builtin/DefaultResourcesExtra/Internal-BlitToDepth_MSAA.shader",
    "builtin/DefaultResourcesExtra/VR/Shaders/BlitTexArraySliceToDepth_MSAA.shader",
    "builtin/EditorDefaultResources/SceneView/SceneViewSelected.shader",
    "builtin/EditorDefaultResources/Previews/Preview3DSDF.shader",
    "builtin/EditorDefaultResources/Previews/Preview3DSliced.shader",
    "Packages/com.unity.postprocessing/PostProcessing/Shaders/Debug/Vectorscope.compute",
    "Packages/com.unity.postprocessing/PostProcessing/Shaders/Builtins/Copy.shader",
    "Packages/com.unity.postprocessing/PostProcessing/Shaders/Builtins/ScreenSpaceReflections.shader",
    "Assets/Crest/Crest-Examples/Examples/Shaders/Resources/MaskFill.shader",
    "Assets/Crest/Crest-Examples/Whirlpool/Shaders/Resources/AnimWavesWhirlpool.shader",
    "Assets/Crest/Crest/Shaders/Resources/ClearToBlack.compute",
    "Assets/Crest/Crest/Shaders/Resources/Gerstner.compute",
    "Packages/com.unity.postprocessing/PostProcessing/Shaders/Builtins/Texture3DLerp.compute",
    "Packages/com.unity.postprocessing/PostProcessing/Shaders/Builtins/MultiScaleVODownsample2.compute",
    "builtin/DefaultResources/Internal-CreateFoveatedShadingRateTextureArray.compute",
    "builtin/DefaultResources/Internal-CreateFoveatedShadingRateTextureNoArray.compute",
];

struct Job<'a> {
    id: String,
    path: &'a str,
    input: PathBuf,
    stage: Stage,
    entry: &'a str,
    geometry: Option<&'a str>,
    defines: Vec<String>,
    variant: bool,
}

enum Frontend {
    Vkd3d(OsString),
    Fxc {
        wine: OsString,
        exe: PathBuf,
    },
    Replay {
        dir: PathBuf,
        rows: BTreeMap<String, Value>,
    },
}

impl Frontend {
    fn load(mode: &Mode, index: Digest) -> Result<(Self, String)> {
        if let Mode::Survey {
            replay: Some(dir), ..
        } = mode
        {
            let mut run: Value = serde_json::from_slice(&fs::read(dir.join("cases.json"))?)?;
            ensure!(
                run["version"] == 1 && run["index"] == json!(index),
                "different replay source index"
            );
            let mut rows = BTreeMap::new();
            for record in run["cases"]
                .as_array_mut()
                .context("missing replay cases")?
            {
                let id = record["id"]
                    .as_str()
                    .context("missing identifier")?
                    .to_owned();
                ensure!(
                    rows.insert(id, record.take()).is_none(),
                    "duplicate replay job"
                );
            }
            return Ok((
                Self::Replay {
                    dir: dir.clone(),
                    rows,
                },
                run["frontend"]
                    .as_str()
                    .context("missing frontend")?
                    .to_owned(),
            ));
        }
        if let Mode::Survey { fxc: Some(dir), .. } = mode {
            let dir = dir.canonicalize()?;
            let exe = dir.join("fxc.exe");
            verify(
                &exe,
                "a5cc32564a657c19244e406a0648f0ed952472eabd3b0ca27b12b9c817f81f64",
            )?;
            verify(
                &dir.join("d3dcompiler_47.dll"),
                "4cbc59bd615e4936cf7de09f2aaee7d39feda11decb754c0ddd369585c05f4d5",
            )?;
            let wine = env::var_os("WINE").unwrap_or_else(|| "wine".into());
            return Ok((
                Self::Fxc { wine, exe },
                "FXC x64 Windows SDK 10.0.26100.3916 /O3 /Gec".into(),
            ));
        }
        let compiler = env::var_os("VKD3D_COMPILER").unwrap_or_else(|| "vkd3d-compiler".into());
        let frontend = output(Command::new(&compiler).arg("--version"))?;
        ensure!(
            frontend.split_whitespace().last() == Some("1.19"),
            "expected vkd3d-shader 1.19, found {frontend}"
        );
        Ok((Self::Vkd3d(compiler), frontend))
    }
}

pub fn verified_input(path: &Path, hash: Digest) -> Result<Vec<u8>> {
    let info = path.symlink_metadata()?;
    ensure!(
        info.is_file() && info.len() <= 32 * 1024 * 1024,
        "invalid saved input {}",
        path.display()
    );
    let bytes = fs::read(path)?;
    ensure!(
        Digest::of(&bytes) == hash,
        "saved input changed: {}",
        path.display()
    );
    Ok(bytes)
}

impl Job<'_> {
    fn attempt(&self, root: &Path, dir: &Path, compiler: &Frontend) -> Result<Value> {
        let (stage, profile) = match self.stage {
            Stage::Vertex => ("VERTEX", "vs_5_0"),
            Stage::Fragment => ("FRAGMENT", "ps_5_0"),
            Stage::Compute => ("COMPUTE", "cs_5_0"),
        };
        let mut row = json!({"id":self.id,"profile":profile,"path":self.path,"entry":self.entry,"defines":self.defines});
        if let Some(geometry) = self.geometry {
            row["geometry"] = json!(geometry);
        }
        if self.variant {
            row["variant"] = json!(true);
        }
        let input = dir.join(format!("{}.hlsl", self.id));
        let dxbc = dir.join(format!("{}.dxbc", self.id));
        let mut errors = tempfile::tempfile_in(dir)?;
        let mut command = match compiler {
            Frontend::Replay { dir: old, rows } => {
                let saved = rows.get(&self.id).context("missing replay job")?;
                for key in ["path", "entry", "defines", "profile", "geometry", "variant"] {
                    ensure!(saved[key] == row[key], "replay job changed: {key}");
                }
                let restore = |ext: &str, dest: &Path| -> Result<()> {
                    let hash = serde_json::from_value(saved[ext].clone())?;
                    let bytes = verified_input(&old.join(format!("{}.{ext}", self.id)), hash)?;
                    fs::write(dest, bytes)?;
                    Ok(())
                };
                if saved["status"] != "preprocessor" {
                    restore("hlsl", &input)?;
                    row["hlsl"] = saved["hlsl"].clone();
                }
                match saved["status"].as_str() {
                    Some("preprocessor" | "frontend") => {
                        row["status"] = saved["status"].clone();
                        row["error"] = json!(
                            saved["error"]
                                .as_str()
                                .context("missing saved diagnostic")?
                        );
                        return Ok(row);
                    }
                    Some("translated" | "unsupported") => restore("dxbc", &dxbc)?,
                    _ => anyhow::bail!("unknown replay status"),
                }
                return self.translate(dir, row, dxbc);
            }
            Frontend::Vkd3d(path) => {
                let mut cmd = Command::new(path);
                cmd.args([
                    "-x", "hlsl", "-p", profile, "-e", self.entry, "-b", "dxbc-tpf", "-o",
                ])
                .arg(&dxbc)
                .arg(&input);
                cmd
            }
            Frontend::Fxc { wine, exe } => {
                let mut cmd = Command::new(wine);
                cmd.current_dir(dir)
                    .env("WINEDLLOVERRIDES", "d3dcompiler_47=n")
                    .arg(exe)
                    .args([
                        "/nologo", "/O3", "/Gec", "/T", profile, "/E", self.entry, "/Fo",
                    ])
                    .arg(format!("{}.dxbc", self.id))
                    .arg(format!("{}.hlsl", self.id))
                    .stdout(errors.try_clone()?);
                cmd
            }
        };
        let parent = Path::new(self.path)
            .parent()
            .context("missing shader parent")?;
        let pre = Command::new("/usr/bin/clang")
            .current_dir(root)
            .args([
                "-E",
                "-P",
                "-x",
                "c",
                "-undef",
                "-nostdinc",
                "-I.",
                "-Ibuiltin/CGIncludes",
                "-DSHADER_API_D3D11=1",
                "-DUNITY_COLORSPACE_GAMMA=1",
                "-DUNITY_PBS_USE_BRDF1=1",
                "-DUNITY_SPECCUBE_BOX_PROJECTION=1",
                // Use desktop precision for legacy half spellings. Keep min16float explicit.
                "-Dhalf=float",
                "-Dhalf2=float2",
                "-Dhalf3=float3",
                "-Dhalf4=float4",
                "-Dhalf2x2=float2x2",
                "-Dhalf3x3=float3x3",
                "-Dhalf4x4=float4x4",
                "-DSHADER_TARGET=50",
                "-DUNITY_VERSION=202237",
            ])
            .arg(format!("-DSHADER_STAGE_{stage}=1"))
            .arg("-I")
            .arg(parent)
            .args(self.defines.iter().map(|d| format!("-D{d}")))
            .arg(&self.input)
            .output()?;
        if !pre.status.success() {
            return Ok(failed(row, "preprocessor", &pre.stderr, root, dir));
        }
        // ShaderLab consumes Unity's pragmas before the HLSL frontend.
        let hlsl = std::str::from_utf8(&pre.stdout)?
            .lines()
            .filter(|l| !l.trim_start().starts_with("#pragma "))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&input, &hlsl)?;
        row["hlsl"] = json!(Digest::of(hlsl.as_bytes()));
        command.stderr(errors.try_clone()?);
        let status = run_bounded(&mut command, Duration::from_secs(30))?;
        if !status.success() {
            errors.rewind()?;
            let mut diagnostic = Vec::new();
            errors.take(8192).read_to_end(&mut diagnostic)?;
            if matches!(compiler, Frontend::Fxc { .. }) {
                let log = String::from_utf8_lossy(&diagnostic);
                ensure!(
                    log.contains("error X"),
                    "FXC launch or infrastructure failure ({status}): {log}"
                );
            }
            if dxbc.exists() {
                fs::remove_file(dxbc)?;
            }
            return Ok(failed(row, "frontend", &diagnostic, root, dir));
        }
        self.translate(dir, row, dxbc)
    }

    fn translate(&self, dir: &Path, mut row: Value, dxbc: PathBuf) -> Result<Value> {
        let bytes = fs::read(dxbc)?;
        row["dxbc"] = json!(Digest::of(&bytes));
        match hlslcc::translate(&bytes) {
            Err(error) => {
                row["status"] = json!("unsupported");
                row["error"] = json!(format!("{error:#}"));
            }
            Ok(result) => {
                ensure!(
                    result.stage == self.stage,
                    "frontend returned wrong shader stage"
                );
                fs::write(dir.join(format!("{}.metal", self.id)), &result.msl)?;
                row["metal"] = json!(Digest::of(result.msl.as_bytes()));
                row["attributes"] = json!(result.attributes);
                row["targets"] = json!(result.targets);
                row["compile_target"] = json!(crate::compare::target(self.stage, &result));
                if let Some(slots) = &result.vertex_capture {
                    row["vertex_capture"] = json!(slots);
                }
                if let Some(entry) = result.vertex_prepass {
                    row["vertex_prepass"] = json!(entry);
                }
                if result.point_size {
                    row["point_size"] = json!(true);
                }
                row["comparison_samplers"] = json!(result.comparison_samplers);
                if !result.atomic_textures.is_empty() {
                    row["atomic_textures"] = json!(result.atomic_textures);
                }
                row["strides"] = json!(result.strides);
                row["constants"] = json!(result.constants);
                row["threads"] = json!(result.threads);
                if let Some(size) = result.metal_threads {
                    row["metal_threads"] = json!(size);
                }
                row["bindings"] = json!(result.bindings);
                if !result.buffer_arguments.is_empty() {
                    row["buffer_arguments"] = json!(result.buffer_arguments);
                }
                row["status"] = json!("translated");
            }
        }
        Ok(row)
    }
}

fn failed(mut row: Value, status: &str, log: &[u8], root: &Path, dir: &Path) -> Value {
    let message = String::from_utf8_lossy(log);
    let line = message
        .lines()
        .find(|line| line.contains("error:") || line.contains(": E") || line.contains("error X"))
        .or_else(|| message.lines().next())
        .unwrap_or("compiler exited without a diagnostic");
    let line = line.rsplit('\\').next().unwrap_or(line);
    row["status"] = json!(status);
    row["error"] = json!(
        line.replace(&format!("{}/", root.display()), "")
            .replace(&format!("{}/", dir.display()), "")
    );
    row
}

#[derive(PartialEq, Eq)]
pub enum Mode {
    Regression,
    Survey {
        compare: bool,
        variants: bool,
        fxc: Option<PathBuf>,
        replay: Option<PathBuf>,
    },
}

pub fn compile(root: &Path, library: &Library, dest: &Path, mode: Mode) -> Result<()> {
    let survey = mode != Mode::Regression;
    let dest = resolve_output(dest)?;
    ensure!(
        !dest.starts_with(root) && !dest.try_exists()?,
        "choose a new output directory outside the library"
    );
    let parent = dest.parent().context("missing output parent")?;
    fs::create_dir_all(parent)?;
    let temp = tempfile::tempdir_in(parent)?;
    let dir = temp.path();
    let index = Digest::read(fs::File::open(root.join("index.json"))?)?;
    let (compiler, frontend) = Frontend::load(&mode, index)?;
    let mut jobs = Vec::new();
    let mut counts = BTreeMap::new();
    for (path, source) in &library.files {
        if !survey && !SOURCES.contains(&path.as_str()) {
            continue;
        }
        let stem = Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .context("missing filename")?;
        let prefix = if survey {
            format!("{}-{stem}", &Digest::of(path.as_bytes()).to_string()[..12])
        } else {
            stem.to_owned()
        };

        if path.ends_with(".shader") {
            let text = fs::read_to_string(root.join(path))?;
            for pass in source
                .passes(&text)?
                .into_iter()
                .filter(|pass| {
                    survey
                        || match stem {
                            "SceneViewSelected" => pass.start == 234,
                            "ScreenSpaceReflections" => pass.start == 61,
                            _ => true,
                        }
                })
                .take(if survey { usize::MAX } else { 1 })
            {
                let id = if survey {
                    format!("{prefix}-L{}", pass.start)
                } else {
                    prefix.clone()
                };
                let input = dir.join(format!("{id}.hlsl"));
                fs::write(&input, &pass.source)?;
                let mut add_pair = |pair: &str, keywords: [Vec<&str>; 2]| {
                    for ((stage, entry, suffix), names) in [
                        (Stage::Vertex, pass.vertex, "vertex"),
                        (Stage::Fragment, pass.fragment, "fragment"),
                    ]
                    .into_iter()
                    .zip(keywords)
                    {
                        let mut defines = pass.defines.to_vec();
                        defines.extend(names.iter().map(|name| format!("{name}=1")));
                        jobs.push(Job {
                            id: format!("{pair}-{suffix}"),
                            path,
                            input: input.clone(),
                            stage,
                            entry,
                            geometry: pass.geometry,
                            defines,
                            variant: pair != id,
                        });
                    }
                };
                add_pair(&id, Default::default());
                if matches!(mode, Mode::Survey { variants: true, .. }) {
                    for keywords in pass.variants() {
                        let hash = Digest::of_record(&keywords)?.to_string();
                        add_pair(&format!("{id}-K{}", &hash[..12]), keywords);
                    }
                }
            }
        } else if path.ends_with(".compute") {
            for (i, kernel) in source.kernels().enumerate() {
                let (entry, defines) = kernel.split_first().context("missing kernel name")?;
                jobs.push(Job {
                    id: format!("{prefix}-{i}"),
                    path,
                    input: root.join(path),
                    stage: Stage::Compute,
                    entry,
                    geometry: None,
                    defines: defines.to_vec(),
                    variant: false,
                });
            }
        }
    }
    if !survey {
        for (id, path, source) in [
            (
                "structured",
                "fixtures/structured.hlsl",
                include_str!("../fixtures/structured.hlsl"),
            ),
            (
                "ratio",
                "fixtures/ratio.hlsl",
                include_str!("../fixtures/ratio.hlsl"),
            ),
            (
                "flow",
                "fixtures/flow.hlsl",
                include_str!("../fixtures/flow.hlsl"),
            ),
            (
                "indexed",
                "fixtures/indexed.hlsl",
                include_str!("../fixtures/indexed.hlsl"),
            ),
            (
                "shadow",
                "fixtures/shadow.hlsl",
                include_str!("../fixtures/shadow.hlsl"),
            ),
        ] {
            let input = dir.join(format!("{id}-source.hlsl"));
            fs::write(&input, source)?;
            jobs.push(Job {
                id: id.into(),
                path,
                input,
                stage: Stage::Compute,
                entry: "probe",
                geometry: None,
                defines: vec![],
                variant: false,
            });
        }
    }
    let mut cases = Vec::new();
    let mut sources = BTreeMap::new();
    let mut links = Vec::new();
    if survey {
        fs::create_dir(dir.join("msl"))?;
    }
    let mut vertices = BTreeMap::new();
    // Keep progress and the manifest in source order regardless of completion order.
    for batch in jobs.chunks(4) {
        std::thread::scope(|s| -> Result<()> {
            let workers: Vec<_> = batch
                .iter()
                .map(|job| s.spawn(|| job.attempt(root, dir, &compiler)))
                .collect();
            for (job, worker) in batch.iter().zip(workers) {
                let result = worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("worker panicked in {}", job.id))?;
                cases.push(result.with_context(|| job.id.clone())?);
            }
            Ok(())
        })?;
        if cases.len().is_multiple_of(200) {
            eprintln!("{}/{} stages", cases.len(), jobs.len());
        }
    }
    for (job, row) in jobs.iter().zip(&cases) {
        let status = row["status"].as_str().context("missing case status")?;
        ensure!(
            survey || status == "translated",
            "{} {status}: {}",
            job.id,
            row["error"]
        );
        *counts.entry(status.to_owned()).or_insert(0usize) += 1;
        if survey && status == "translated" {
            let key = row["metal"].as_str().context("missing digest")?;
            let target = &row["compile_target"];
            if sources.insert(key.to_owned(), target).is_none() {
                fs::copy(
                    dir.join(format!("{}.metal", job.id)),
                    dir.join("msl").join(format!("{key}.metal")),
                )?;
            }
            let pair = job
                .id
                .rsplit_once('-')
                .context("missing stage suffix")?
                .0
                .to_owned();
            match job.stage {
                Stage::Vertex if job.geometry.is_none() && row.get("vertex_capture").is_none() => {
                    vertices.insert(
                        pair,
                        (
                            key.to_owned(),
                            row["attributes"].clone(),
                            row["point_size"] == true,
                        ),
                    );
                }
                Stage::Fragment => {
                    if let Some((vertex, attributes, point)) = vertices.remove(&pair) {
                        links.push(json!([
                            pair,
                            vertex,
                            key,
                            attributes,
                            row["targets"],
                            point
                        ]));
                    }
                }
                Stage::Vertex | Stage::Compute => (),
            }
        }
    }
    if survey {
        ensure!(
            cases
                .iter()
                .filter(|row| row.get("variant").is_none())
                .count()
                == 1151,
            "expected 523 explicit graphics pairs and 105 kernel declarations"
        );
        fs::write(dir.join("msl/sources.json"), serde_json::to_vec(&sources)?)?;
        fs::write(dir.join("link-requests.json"), serde_json::to_vec(&links)?)?;
        println!(
            "{} distinct Metal programs, {} graphics pairs",
            sources.len(),
            links.len()
        );
    }
    ensure!(
        survey || cases.len() == 35,
        "unexpected regression suite size"
    );
    fs::write(
        dir.join("cases.json"),
        serde_json::to_vec_pretty(
            &json!({"version":1,"frontend":frontend.trim(),"index":index,"counts":counts,"cases":cases}),
        )?,
    )?;
    if matches!(mode, Mode::Survey { compare: true, .. }) {
        crate::compare::run(dir, &cases)?;
    }
    fs::rename(dir, &dest)?;
    println!("{} jobs {counts:?} in {}", cases.len(), dest.display());
    Ok(())
}

#[test]
fn saved_inputs_must_be_regular_bounded_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("probe.dxbc");
    let link = dir.path().join("alias.dxbc");
    let hash = Digest::of(b"probe");
    fs::write(&path, b"probe")?;
    std::os::unix::fs::symlink(&path, &link)?;
    assert_eq!(verified_input(&path, hash)?, b"probe");
    assert!(verified_input(&link, hash).is_err());
    fs::File::create(&path)?.set_len(32 * 1024 * 1024 + 1)?;
    let error = verified_input(&path, hash)
        .err()
        .context("accepted oversized DXBC")?;
    assert!(error.to_string().contains("invalid saved input"));
    Ok(())
}
