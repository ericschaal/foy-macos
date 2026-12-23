//! Survey an installed player offline. Keep only hashes, counts and diagnostics.
use super::*;
use std::collections::BTreeSet;
use unity_serialized::corpus::{self, Payload};
use unity_shader_plan::Stage;

pub(super) fn files(data: &Path) -> Result<Vec<PathBuf>> {
    let data = data.canonicalize()?;
    ensure!(
        data.join("globalgamemanagers").is_file(),
        "expected a Unity Data directory"
    );
    let mut paths = Vec::new();
    for entry in WalkDir::new(&data) {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if name.ends_with(".assets")
            || name.ends_with(".bundle")
            || matches!(
                &*name,
                "globalgamemanagers" | "unity_builtin_extra" | "unity default resources"
            )
            || name
                .strip_prefix("level")
                .is_some_and(|n| n.parse::<u32>().is_ok())
        {
            paths.push(entry.into_path());
        }
    }
    // macOS keeps the player defaults next to Data.
    let defaults = data.with_file_name("unity default resources");
    if defaults.is_file() && !defaults.is_symlink() {
        paths.push(defaults);
    }
    paths.sort();
    Ok(paths)
}

#[derive(Default, Serialize)]
struct Coverage {
    inputs: usize,
    translated: usize,
}

pub(super) fn run(data: &Path, check_metal: bool) -> Result<()> {
    let temp = check_metal.then(tempfile::tempdir).transpose()?;
    let msl = temp.as_ref().map(|dir| dir.path().join("msl"));
    if let Some(dir) = &msl {
        fs::create_dir(dir)?;
    }
    let mut dxbc = BTreeSet::new();
    let mut metal = BTreeSet::new();
    let mut sources = BTreeMap::new();
    let mut graphics = BTreeMap::new();
    let mut rejected = BTreeMap::new();
    let mut stages = BTreeMap::<_, Coverage>::new();
    let (mut dxbc_count, mut metal_count, mut other) = (0, 0, 0);
    let inventory = corpus::scan(&files(data)?, |program| {
        let (stage, bytes) = match program {
            Payload::Metal(code) => {
                metal_count += 1;
                metal.insert(Digest::of(code));
                return Ok(());
            }
            Payload::Dxbc(stage, bytes) => (stage, bytes),
        };
        dxbc_count += 1;
        let input = Digest::of(bytes);
        if !dxbc.insert(input) {
            return Ok(());
        }
        let Some(stage) = stage else {
            other += 1;
            return Ok(());
        };
        let (label, expected) = match stage {
            Stage::Compute => ("compute", hlslcc::Stage::Compute),
            Stage::Vertex => ("vertex", hlslcc::Stage::Vertex),
            Stage::Fragment => ("fragment", hlslcc::Stage::Fragment),
        };
        let coverage = stages.entry(label).or_default();
        coverage.inputs += 1;
        match hlslcc::translate(bytes) {
            Ok(shader) => {
                ensure!(
                    shader.stage == expected,
                    "shader stage disagrees with player record"
                );
                coverage.translated += 1;
                let key = Digest::of(shader.msl.as_bytes());
                match stage {
                    Stage::Vertex => {
                        graphics.insert(input, (key, shader.attributes, shader.point_size));
                    }
                    Stage::Fragment => {
                        graphics.insert(input, (key, shader.targets, false));
                    }
                    Stage::Compute => {}
                }
                let target = compare::target(
                    stage,
                    !shader.atomic_textures.is_empty(),
                    shader.vertex_prepass,
                );
                if sources.insert(key, target).is_none()
                    && let Some(dir) = &msl
                {
                    fs::write(dir.join(format!("{key}.metal")), shader.msl)?;
                }
            }
            Err(error) => {
                *rejected
                    .entry(error.root_cause().to_string())
                    .or_insert(0usize) += 1
            }
        }
        Ok(())
    })?;
    ensure!(
        !dxbc.is_empty() || !metal.is_empty(),
        "no D3D11 or Metal programs found"
    );
    let mut translated_pairs = 0;
    let mut pipelines = BTreeMap::new();
    for (v, f) in &inventory.pairs {
        if let (Some((vs, attributes, point)), Some((fs, targets, _))) =
            (graphics.get(v), graphics.get(f))
        {
            translated_pairs += 1;
            pipelines
                .entry((*vs, *fs))
                .or_insert((attributes, targets, point));
        }
    }
    let mut checked = None;
    let mut linked = None;
    if let Some(dir) = &temp
        && !sources.is_empty()
    {
        fs::write(
            dir.path().join("msl/sources.json"),
            serde_json::to_vec(&sources)?,
        )?;
        let checker = std::env::current_exe()?.with_file_name("check");
        checked = Some(compare::check(dir.path(), &checker)?.len());
        let requests: Vec<_> = pipelines
            .iter()
            .enumerate()
            .map(|(i, ((vs, fs), (attributes, targets, point)))| {
                (i.to_string(), vs, fs, attributes, targets, point)
            })
            .collect();
        fs::write(
            dir.path().join("link-requests.json"),
            serde_json::to_vec(&requests)?,
        )?;
        linked = Some(compare::link(dir.path(), &checker.with_file_name("check-links"))?.len());
    }
    let prepasses = sources
        .values()
        .filter(|target| matches!(target, compare::Target::VertexPrepass { .. }))
        .count();
    let report = serde_json::json!({
        "version":1, "inventory":inventory,
        "player_metal":{"records":metal_count,"distinct":metal.len(),"digest":Digest::of_record(&metal)?},
        "dxbc":{"records":dxbc_count,"distinct":dxbc.len(),"other_stages":other,"digest":Digest::of_record(&dxbc)?},
        "rust":{"stages":stages,"rejected":rejected,"distinct_metal":sources.len(),
            "graphics_pairs":{"dxbc":inventory.pairs.len(),"translated":translated_pairs,
                "distinct_metal":pipelines.len(),"linked":linked},
            "vertex_prepasses":prepasses,"compiled_metal":checked,"digest":Digest::of_record(&sources)?}
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    ensure!(
        checked.is_none_or(|n| n == sources.len()),
        "Metal rejected translated programs"
    );
    ensure!(
        linked.is_none_or(|n| n == pipelines.len()),
        "Metal rejected translated pipelines"
    );
    Ok(())
}
