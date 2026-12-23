use std::collections::BTreeMap;

#[test]
fn compute_counter_slots_do_not_alias_another_binding() -> Result<(), Box<dyn std::error::Error>> {
    use unity_shader_plan::{BufferSlots, ComputeBinding};
    assert_eq!(BufferSlots(0x0004_0001).split()?, (1, Some(3)));
    assert_eq!(BufferSlots(0x0001_0001).split()?, (1, Some(0)));
    assert_eq!(BufferSlots(2).split()?, (2, None));
    for (data, counter) in [(1, Some(0)), (0, Some(127)), (2, None)] {
        assert_eq!(BufferSlots::pack(data, counter)?.split()?, (data, counter));
    }
    assert!(BufferSlots::pack(4, Some(4)).is_err());
    assert!(BufferSlots::pack(0, Some(128)).is_err());
    assert!(BufferSlots::pack(128, None).is_err());
    for bad in [0x0002_0001, 128, 0x0081_0000] {
        assert!(BufferSlots(bad).split().is_err());
    }
    let job = Job {
        stage: Stage::Compute,
        samplers: vec![],
        moves: vec![],
        ..job()
    };
    let program = Product {
        msl: "kernel void computeMain() {}".into(),
        reflection: Reflection::Compute(vec![
            ComputeBinding::Buffer {
                name: "indices".into(),
                index: BufferSlots(0x0004_0001),
                uav: true,
            },
            ComputeBinding::Cbuffer {
                name: "params".into(),
                index: 3,
            },
        ]),
    };
    assert!(program.validate(&job).is_err());
    Ok(())
}

use unity_shader_plan::{
    Asset, Digest, GraphicsReflection, InlineSampler, Inventory, Job, Kind, Mismatch, Plan,
    PlanError, Product, Reflection, Relocation, ShaderObject, Stage, Tools,
};

fn tools() -> Tools {
    Tools {
        graphics: Digest::of(b"graphics"),
        compute: Digest::of(b"compute"),
    }
}

fn job() -> Job {
    Job {
        stage: Stage::Fragment,
        bytecode: Digest::of(b"dxbc"),
        moves: vec![Relocation(0, 3, 1, 5), Relocation(0, 1, 1, 6)],
        samplers: vec![InlineSampler(3, 85), InlineSampler(0, 84)],
        instances: vec![],
    }
}

fn inventory(jobs: Vec<Job>) -> Inventory {
    Inventory {
        version: 1,
        assets: vec![Asset {
            file: "shared.assets".to_owned(),
            original: Digest::of(b"file"),
            objects: vec![ShaderObject {
                path_id: 7,
                kind: Kind::Shader,
                programs: jobs,
            }],
        }],
    }
}

#[test]
fn jobs_share_only_canonical_requests() -> Result<(), PlanError> {
    let mut reversed = job();
    reversed.samplers.reverse();
    reversed.moves.reverse();
    let mut changed_state = job();
    changed_state.samplers[1].1 = 85;
    let mut changed_move = job();
    changed_move.moves[0].3 = 8;
    let mut instanced = job();
    instanced
        .instances
        .push(unity_shader_plan::InstanceArray(2, 1, 5));
    let plan = Plan::new(
        inventory(vec![
            job(),
            reversed,
            changed_state,
            changed_move,
            instanced,
        ]),
        tools(),
    )?;
    assert_eq!(plan.records(), 5);
    assert_eq!(plan.jobs().len(), 4);
    let ids = &plan.files()["shared.assets"].objects[&7];
    assert_eq!(ids[0], ids[1]);
    Ok(())
}

#[test]
fn only_the_relevant_backend_invalidates_a_job() -> Result<(), PlanError> {
    let base = Plan::new(inventory(vec![job()]), tools())?;
    let compute = Plan::new(
        inventory(vec![job()]),
        Tools {
            compute: Digest::of(b"v2"),
            ..tools()
        },
    )?;
    let graphics = Plan::new(
        inventory(vec![job()]),
        Tools {
            graphics: Digest::of(b"v2"),
            ..tools()
        },
    )?;
    assert!(base.jobs().keys().eq(compute.jobs().keys()));
    assert!(base.jobs().keys().ne(graphics.jobs().keys()));
    Ok(())
}

#[test]
fn reordering_assets_preserves_identity() -> Result<(), PlanError> {
    let mut input = inventory(vec![job()]);
    let mut other = inventory(vec![job()]).assets.remove(0);
    other.file = String::from("other.assets");
    input.assets.push(other);
    let mut reversed = inventory(vec![job()]);
    let mut other = inventory(vec![job()]).assets.remove(0);
    other.file = String::from("other.assets");
    reversed.assets.insert(0, other);
    let a = Plan::new(input, tools())?;
    let b = Plan::new(reversed, tools())?;
    assert_eq!(a.jobs().len(), 1);
    assert_eq!(a.fingerprint()?, b.fingerprint()?);
    Ok(())
}

#[test]
fn impossible_layouts_do_not_reach_the_translator() {
    for movement in [
        Relocation(0, 1, 1, 7),
        Relocation(0, 8, 2, 6),
        Relocation(14, 0, 1, 2),
        Relocation(1, 0, 4, 2),
    ] {
        let mut bad = job();
        bad.moves.push(movement);
        assert!(matches!(
            Plan::new(inventory(vec![bad]), tools()),
            Err(PlanError::Program { .. })
        ));
    }
    let mut bad = job();
    bad.samplers.push(InlineSampler(0, 83));
    assert!(Plan::new(inventory(vec![bad]), tools()).is_err());
}

#[test]
fn malformed_inventories_are_rejected() {
    for name in [
        "..",
        "../outside.assets",
        "/tmp/x.assets",
        "X:\\x.assets",
        "resources/escape.assets",
    ] {
        let mut input = inventory(vec![job()]);
        input.assets[0].file = name.to_owned();
        assert!(matches!(
            Plan::new(input, tools()),
            Err(PlanError::Asset(_))
        ));
    }
    let mut input = inventory(vec![job()]);
    input.version = 2;
    assert!(matches!(
        Plan::new(input, tools()),
        Err(PlanError::Version(2))
    ));
    let mut input = inventory(vec![job()]);
    input.assets[0].objects.push(ShaderObject {
        path_id: 7,
        kind: Kind::Shader,
        programs: vec![],
    });
    assert!(matches!(
        Plan::new(input, tools()),
        Err(PlanError::Object { .. })
    ));
    assert!(matches!(
        Plan::new(inventory(vec![]), tools()),
        Err(PlanError::Empty)
    ));
}

#[test]
fn the_same_source_set_in_different_slots_fails_verification() -> Result<(), Mismatch> {
    let mut second = job();
    second.bytecode = Digest::of(b"different");
    let plan = Plan::new(inventory(vec![job(), second]), tools())?;
    assert!(matches!(
        plan.evidence(&BTreeMap::new()),
        Err(Mismatch::Jobs)
    ));
    let ids = &plan.files()["shared.assets"].objects[&7];
    let receipts = BTreeMap::from([(ids[0], Digest::of(b"a")), (ids[1], Digest::of(b"b"))]);
    let expected = plan.evidence(&receipts)?;
    let mut actual = expected.programs.clone();
    expected.verify(&actual)?;
    let objects = actual.entry("shared.assets".to_owned()).or_default();
    objects.entry(7).or_default().reverse();
    assert!(matches!(
        expected.verify(&actual),
        Err(Mismatch::Source {
            id: 7,
            index: 0,
            ..
        })
    ));
    actual
        .entry("shared.assets".to_owned())
        .or_default()
        .entry(7)
        .or_default()
        .pop();
    assert!(matches!(
        expected.verify(&actual),
        Err(Mismatch::Count { .. })
    ));
    actual.clear();
    assert!(matches!(expected.verify(&actual), Err(Mismatch::Files)));
    Ok(())
}

#[test]
fn reconstructed_plans_bind_every_use_of_a_shared_job() -> Result<(), Mismatch> {
    let plan = Plan::new(inventory(vec![job(), job()]), tools())?;
    let id = plan.files()["shared.assets"].objects[&7][0];
    let mut evidence = plan.evidence(&BTreeMap::from([(id, Digest::of(b"packed"))]))?;
    evidence.check_plan(&plan)?;
    let changed = Plan::new(inventory(vec![job()]), tools())?;
    assert!(matches!(
        evidence.check_plan(&changed),
        Err(Mismatch::Fingerprint)
    ));
    evidence
        .programs
        .entry("shared.assets".to_owned())
        .or_default()
        .entry(7)
        .or_default()[1] = Digest::of(b"other");
    assert!(matches!(
        evidence.check_plan(&plan),
        Err(Mismatch::InconsistentJob)
    ));
    Ok(())
}

#[test]
fn invalid_reflection_is_rejected() {
    for bindings in [
        vec![(4, 3, 2)],
        vec![(2, 3, 1), (2, 3, 2)],
        vec![(0, 1, 128)],
    ] {
        let item = Product {
            msl: "fragment void xlatMtlMain() {}".into(),
            reflection: Reflection::Graphics(GraphicsReflection {
                bindings,
                point_size: false,
            }),
        };
        assert!(item.validate(&job()).is_err());
    }
}

#[test]
fn minified_compute_bytes_are_verified() -> Result<(), Box<dyn std::error::Error>> {
    let kernel = Product {
        msl: "  kernel void computeMain() {\n\n   }   \n".into(),
        reflection: Reflection::Compute(vec![]),
    };
    kernel.validate(&Job {
        stage: Stage::Compute,
        moves: vec![],
        samplers: vec![],
        ..job()
    })?;
    assert_eq!(
        kernel.packed_digest(Stage::Compute),
        Digest::of(b"kernel void computeMain() {\n}\n")
    );
    assert!(kernel.validate(&job()).is_err());
    Ok(())
}
