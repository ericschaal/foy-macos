use super::*;

const VERSION: u32 = 3;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frozen {
    job: Job,
    cpp: Digest,
    rust: Digest,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    rust_compiler_sha256: Digest,
    cpp_worker_sha256: Digest,
    shaders: Vec<Frozen>,
    cases: Vec<Stimulus>,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stimulus {
    id: String,
    dxbc: String,
    stage: Stage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    linked_fragment: Option<String>,
    batch: usize,
    stimulus_sha256: Digest,
}

fn stimuli(recipes: &[Case]) -> Result<Vec<Stimulus>> {
    recipes
        .iter()
        .map(|case| {
            let mut jobs = case.jobs();
            let (dxbc, stage) = jobs.next().context("missing replay stage")?;
            Ok(Stimulus {
                id: case.id.into(),
                dxbc: dxbc.into(),
                stage,
                linked_fragment: jobs.next().map(|(id, _)| id.into()),
                batch: case.batch,
                stimulus_sha256: Digest::of_record(&case.fixture())?,
            })
        })
        .collect()
}

fn plain_graphics(job: &Job) -> bool {
    job.stage != Stage::Compute
        && job.moves.is_empty()
        && job.samplers.is_empty()
        && job.instances.is_empty()
}

pub(super) fn freeze(data: &Path, dir: &Path) -> Result<()> {
    let rust_compiler_sha256 = compiler_digest()?;
    let tools = unity_mac::Toolchain::load(probe::path()?.parent())?;
    let (inventory, programs) = unity_serialized::prepare_with_instancing(data, true)?;
    let inputs: BTreeMap<_, _> = inventory
        .assets
        .iter()
        .flat_map(|file| &file.objects)
        .flat_map(|object| &object.programs)
        .filter(|job| plain_graphics(job))
        .map(|job| (job.bytecode.to_string(), job))
        .collect();
    let mut shaders = Vec::new();
    let recipes = islands::cases();
    let cases = stimuli(&recipes)?;
    for (id, stage) in recipes
        .iter()
        .flat_map(Case::jobs)
        .collect::<BTreeMap<_, _>>()
    {
        let job = *inputs
            .get(id)
            .with_context(|| format!("missing {id} from build 27436499"))?;
        ensure!(job.stage == stage, "wrong shader stage for {id}");
        let code = programs.get(job.bytecode)?;
        fs::write(dir.join(format!("{}.dxbc", job.bytecode)), code)?;
        let save = |output: unity_shader_plan::Product| -> Result<_> {
            output.validate(job)?;
            let digest = Digest::of(output.msl.as_bytes());
            fs::write(dir.join(format!("{digest}.metal")), output.msl)?;
            Ok(digest)
        };
        let rust = save(
            programs
                .translate_rust(job)?
                .context("Rust translation requires a fallback")?,
        )?;
        let cpp = save(unity_mac::translate_dxbc(&tools, dir, job, code)?)?;
        shaders.push(Frozen {
            job: job.clone(),
            rust,
            cpp,
        });
    }
    tools.check()?;
    ensure!(
        rust_compiler_sha256 == compiler_digest()?,
        "compiler changed during freeze"
    );
    let manifest = Manifest {
        version: VERSION,
        rust_compiler_sha256,
        cpp_worker_sha256: tools.identity.graphics,
        shaders,
        cases,
    };
    fs::write(
        dir.join("bundle.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(())
}

pub(super) struct Shader {
    pub job: Job,
    pub code: Vec<u8>,
    pub rust: String,
    pub cpp: String,
}

pub(super) struct Bundle<'a> {
    pub digest: Digest,
    pub cases: &'a [Case],
    pub shaders: BTreeMap<String, Shader>,
}

pub(super) fn load<'a>(dir: &Path, recipes: &'a [Case]) -> Result<Bundle<'a>> {
    let path = dir.join("bundle.json");
    let info = path.symlink_metadata()?;
    ensure!(
        info.is_file() && info.len() <= 1024 * 1024,
        "invalid replay manifest"
    );
    let bytes = fs::read(path)?;
    let saved: Manifest = serde_json::from_slice(&bytes)?;
    let cases = match saved.version {
        1 => recipes.get(..11).context("missing version 1 fixtures")?,
        2 => recipes.get(..15).context("missing version 2 fixtures")?,
        VERSION => recipes,
        other => anyhow::bail!("unsupported replay bundle version {other}"),
    };
    ensure!(saved.cases == stimuli(cases)?, "replay fixtures changed");
    let mut expected = cases
        .iter()
        .flat_map(Case::jobs)
        .collect::<BTreeMap<_, _>>();
    let metal = |hash: Digest| -> Result<_> {
        Ok(String::from_utf8(cases::verified_input(
            &dir.join(format!("{hash}.metal")),
            hash,
        )?)?)
    };
    let mut shaders = BTreeMap::new();
    for Frozen { job, rust, cpp } in saved.shaders {
        let id = job.bytecode.to_string();
        ensure!(
            plain_graphics(&job) && expected.remove(id.as_str()) == Some(job.stage),
            "unexpected replay job {id}"
        );
        let code = cases::verified_input(&dir.join(format!("{id}.dxbc")), job.bytecode)?;
        shaders.insert(
            id,
            Shader {
                job,
                code,
                rust: metal(rust)?,
                cpp: metal(cpp)?,
            },
        );
    }
    ensure!(expected.is_empty(), "missing replay jobs");
    Ok(Bundle {
        digest: Digest::of(&bytes),
        cases,
        shaders,
    })
}

#[test]
fn verifies_jobs_and_stimuli_before_running_metal() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let mut cases = [Case {
        id: "test",
        pipeline: Pipeline::Fragment(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        batch: 1,
        draw: |_| json!({"vertex":"vs"}),
    }];
    let job = Job {
        stage: Stage::Fragment,
        bytecode: Digest::of(b"abc"),
        moves: vec![],
        samplers: vec![],
        instances: vec![],
    };
    let dxbc = dir.join(format!("{}.dxbc", job.bytecode));
    fs::write(&dxbc, "abc")?;
    let rust = Digest::of(b"candidate");
    let cpp = Digest::of(b"reference");
    let metal = dir.join(format!("{rust}.metal"));
    fs::write(&metal, "candidate")?;
    fs::write(dir.join(format!("{cpp}.metal")), "reference")?;
    let manifest = Manifest {
        version: VERSION,
        rust_compiler_sha256: Digest::of(b"compiler"),
        cpp_worker_sha256: Digest::of(b"worker"),
        cases: stimuli(&cases)?,
        shaders: vec![Frozen { job, rust, cpp }],
    };
    let write = |v: &Value| fs::write(dir.join("bundle.json"), v.to_string());
    let mut saved = json!(manifest);
    write(&saved)?;
    let bundle = load(dir, &cases)?;
    assert_eq!(bundle.shaders[&manifest.cases[0].dxbc].cpp, "reference");
    assert_eq!(bundle.digest, Digest::of(saved.to_string().as_bytes()));
    saved["version"] = json!(1);
    write(&saved)?;
    let expanded = [cases[0]; 16];
    assert!(load(dir, &expanded).is_err());
    saved["cases"] = json!(stimuli(&expanded[..11])?);
    write(&saved)?;
    assert_eq!(load(dir, &expanded)?.cases.len(), 11);
    saved["version"] = json!(2);
    write(&saved)?;
    assert!(load(dir, &expanded).is_err());
    saved["cases"] = json!(stimuli(&expanded[..15])?);
    write(&saved)?;
    assert_eq!(load(dir, &expanded)?.cases.len(), 15);
    saved["version"] = json!(VERSION);
    write(&saved)?;
    assert!(load(dir, &expanded).is_err());
    saved = json!(manifest);
    write(&saved)?;
    cases[0].batch = 2;
    assert!(load(dir, &cases).is_err());
    cases[0].batch = 1;
    for (path, old) in [(&metal, "candidate"), (&dxbc, "abc")] {
        fs::write(path, "altered")?;
        assert!(load(dir, &cases).is_err());
        fs::write(path, old)?;
    }
    let shader = saved["shaders"][0].clone();
    for invalid in [json!([]), json!([shader, shader])] {
        saved["shaders"] = invalid;
        write(&saved)?;
        assert!(load(dir, &cases).is_err());
    }
    saved["shaders"] = json!([shader]);
    saved["shaders"][0]["job"]["stage"] = json!("vertex");
    write(&saved)?;
    assert!(load(dir, &cases).is_err());
    Ok(())
}

#[test]
fn linked_cases_pin_both_shader_stages() -> Result<()> {
    let linked = Case {
        id: "pair",
        pipeline: Pipeline::Linked {
            vertex: "vs",
            fragment: "fs",
        },
        batch: 1,
        draw: |_| json!({"vertex":{"bindings":{}}}),
    };
    let fixtures = stimuli(&[linked])?;
    assert_eq!(fixtures[0].stage, Stage::Vertex);
    assert_eq!(fixtures[0].dxbc, "vs");
    assert_eq!(fixtures[0].linked_fragment.as_deref(), Some("fs"));
    let mut other = linked;
    other.pipeline = Pipeline::Linked {
        vertex: "vs",
        fragment: "other",
    };
    assert!(fixtures != stimuli(&[other])?);
    let draw = linked.fixture();
    assert_eq!(draw["fastVertexMath"], true);
    assert_eq!(draw["fastFragmentMath"], true);
    assert!(draw.get("reference").is_none());
    Ok(())
}
