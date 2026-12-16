use std::{env, fs, path::PathBuf};

use anyhow::{Context, Result};
use glam::{DQuat, DVec3};
use rabex::{
    UnityVersion,
    files::serializedfile::{CommonOffsetMap, builder::SerializedFileBuilder},
    objects::{ClassId, ClassIdType, PPtr, pptr::FileId},
    tpk::TpkTypeTreeBlob,
};
use serde_json::json;
use unity_shader_plan::Digest;

use super::{
    Access::{Draw, Read, Retain},
    Requirement, convert,
    graph::{Graph, State},
    hierarchy::Basis,
    scan::{self, Collider, particle_role, pointers, resolve},
    serialized_files,
    storage::{self, prepare, read_stream},
};
use crate::{
    archive::{Archive, Schemas},
    schema::{Mesh, StreamingInfo},
};

fn streamed() -> Mesh {
    let mut mesh = Mesh {
        stream_data: StreamingInfo {
            path: "vertices.resS".into(),
            offset: 3,
            size: 12,
        },
        index_buffer: vec![1, 2, 3],
        ..Mesh::default()
    };
    mesh.vertex_data.vertex_count = 1;
    mesh
}

impl ClassIdType for Mesh {
    const CLASS_ID: ClassId = ClassId::Mesh;
}

#[test]
fn private_conversion_rejects_stale_data_and_preserves_unrelated_staged_changes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("windows");
    let stage = temp.path().join("stage");
    fs::create_dir(&source)?;
    fs::create_dir(&stage)?;
    let version = UnityVersion::new(2022, 3, 7);
    let types = TpkTypeTreeBlob::embedded();
    let offsets = CommonOffsetMap::default();
    let asset = |stale: bool, label: &str| -> Result<Vec<u8>> {
        let mut file = SerializedFileBuilder::new(&version, &types, &offsets, false);
        file.add_object_at(
            3,
            &Mesh {
                is_readable: stale,
                ..streamed()
            },
        )?;
        file.add_object_at(
            5,
            &Mesh {
                name: label.into(),
                ..streamed()
            },
        )?;
        Ok(file.write_vec()?)
    };
    let name = "resources.assets";
    let target = stage.join(name);
    let original = asset(false, "source")?;
    fs::write(source.join(name), &original)?;
    fs::write(source.join("vertices.resS"), b"abc123456789012")?;
    let requirements = || {
        [Retain, Read].map(|access| Requirement {
            file: name.into(),
            path_id: 3,
            reason: format!("{access:?}"),
            access,
        })
    };
    assert!(convert(&source, &source, requirements()).is_err());
    let stale = asset(true, "staged")?;
    fs::write(&target, &stale)?;
    assert!(convert(&source, &stage, requirements()).is_err());
    assert_eq!(fs::read(&target)?, stale);
    fs::write(&target, asset(false, "staged")?)?;
    let report = convert(&source, &stage, requirements())?;
    assert_eq!(report.changed, 1);
    assert_eq!(report.inline_bytes, 12);
    assert_eq!(report.converted[name][0].access, Read);
    assert_eq!(fs::read(source.join(name))?, original);
    let output = Archive::open(&target)?;
    let tpk = Schemas::embedded();
    let mesh = |id| {
        output.decode::<Mesh>(
            output.file.get_object_info(id).context("mesh is missing")?,
            &tpk,
        )
    };
    let read = mesh(3)?;
    assert!(read.is_readable);
    assert_eq!(read.vertex_data.data_size, b"123456789012");
    assert_eq!(
        mesh(5)?,
        Mesh {
            name: "staged".into(),
            ..streamed()
        }
    );
    Ok(())
}

#[test]
fn materializes_geometry_only_once_for_cpu_consumers() -> Result<()> {
    for access in [Draw, Retain, Read] {
        let mut mesh = streamed();
        let data = b"123456789012".to_vec();
        prepare(&mut mesh, access, |_| Ok(data.clone()))?;
        if access == Draw {
            assert_eq!(mesh, streamed());
        } else {
            assert_eq!(mesh.vertex_data.data_size, data);
            assert_eq!(mesh.stream_data, StreamingInfo::default());
            assert_eq!(mesh.index_buffer, streamed().index_buffer);
            assert_eq!(mesh.is_readable, access == Read);
            assert_eq!(mesh.keep_vertices && mesh.keep_indices, access == Retain);
        }
        let again = mesh.clone();
        prepare(&mut mesh, access, |_| {
            anyhow::bail!("read vertex stream twice")
        })?;
        assert_eq!(mesh, again);
    }
    Ok(())
}

#[test]
fn rejects_broken_or_ambiguous_streams() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("vertices.resS"), b"abc123456789012more")?;
    let link = streamed().stream_data;
    assert_eq!(read_stream(dir.path(), &link)?, b"123456789012");
    for name in [
        "../vertices.resS",
        "a/b.resS",
        r"a\b.resS",
        "/vertices.resS",
        "vertices.dll",
    ] {
        let bad = StreamingInfo {
            path: name.to_owned(),
            ..link.clone()
        };
        assert!(read_stream(dir.path(), &bad).is_err());
    }
    for (offset, size) in [(0, 0), (u64::MAX, 1), (12, 12)] {
        let bad = StreamingInfo {
            offset,
            size,
            ..link.clone()
        };
        assert!(read_stream(dir.path(), &bad).is_err());
    }
    let linked = dir.path().join("linked.resS");
    std::os::unix::fs::symlink(dir.path().join("vertices.resS"), linked)?;
    assert!(
        read_stream(
            dir.path(),
            &StreamingInfo {
                path: "linked.resS".into(),
                ..link
            }
        )
        .is_err()
    );
    let mut mesh = streamed();
    assert!(prepare(&mut mesh, Read, |_| Ok(vec![0; 11])).is_err());
    mesh.vertex_data.data_size = vec![0; 12];
    assert!(prepare(&mut mesh, Read, |_| Ok(vec![0; 12])).is_err());
    let mut compressed = streamed();
    compressed.compressed_mesh.vertices.num_items = 3;
    assert!(prepare(&mut compressed, Retain, |_| Ok(vec![0; 12])).is_err());
    Ok(())
}

fn state() -> State {
    State {
        digest: Digest::of(&[]),
        kept: false,
        readable: false,
        vertices: 1,
        streamed: 12,
        compressed: false,
    }
}

#[test]
fn flags_alone_cannot_satisfy_streamed_access() {
    let mut mesh = state();
    mesh.readable = true;
    mesh.kept = true;
    assert!(mesh.satisfies(Draw));
    assert!(!mesh.satisfies(Retain));
    assert!(!mesh.satisfies(Read));
    mesh.streamed = 0;
    mesh.readable = false;
    assert!(mesh.satisfies(Retain));
    assert!(!mesh.satisfies(Read));
}

#[test]
fn strongest_requirement_is_per_file_and_path() -> Result<()> {
    for requirements in [[Draw, Retain, Read], [Read, Retain, Draw]] {
        let mut graph = Graph::default();
        for file in ["a", "b"] {
            graph.meshes.insert((file.to_owned(), 42), state());
        }
        for requirement in requirements {
            graph.record(Some(("a".into(), 42)), "role", requirement);
        }
        graph.record(Some(("b".into(), 42)), "role", Draw);
        let report = graph.finish()?;
        assert_eq!(report.inline_bytes, 12);
        assert_eq!(report.changed, 1);
        assert_eq!(report.unique_per_role["role"], 2);
        assert_eq!(report.references["role"], 4);
        assert_eq!(report.edits()["a"][0].usage.access, Read);
    }
    let mut missing = Graph::default();
    missing.record(Some(("unknown".into(), 1)), "renderer", Draw);
    assert!(missing.finish().is_err());
    Ok(())
}

#[test]
fn local_external_null_and_array_references() -> Result<()> {
    let files = [Some("scene"), Some("mesh.assets")];
    let json =
        json!({ "rows": [ { "mesh": PPtr::local(1) }, { "mesh": PPtr::new(FileId::new(1), 2) } ] });
    let mut list = Vec::new();
    pointers(
        &json,
        &["rows", "Array", "data", "mesh"].map(str::to_owned),
        &mut list,
    )?;
    assert_eq!(list.len(), 2);
    assert_eq!(resolve(&files, list[0])?, Some(("scene".into(), 1)));
    assert_eq!(resolve(&files, list[1])?, Some(("mesh.assets".into(), 2)));
    assert_eq!(resolve(&files, PPtr::null())?, None);
    assert!(resolve(&files, PPtr::new(FileId::new(2), 3)).is_err());
    Ok(())
}

#[test]
fn cooking_accounts_for_ancestry_and_particle_instancing() -> Result<()> {
    let rotation = Basis::new(DQuat::from_rotation_z(0.4), DVec3::ONE)?;
    let parent = Basis::new(DQuat::IDENTITY, DVec3::new(-1., 2., 1.))?;
    assert!(rotation.shear().is_some_and(|s| s < 1e-12));
    let world = parent.compose(rotation)?;
    assert!(world.shear().is_some_and(|s| s > 0.1));
    assert!(world.reflected);
    assert!(!world.compose(parent)?.reflected);
    assert_eq!(Basis::new(DQuat::IDENTITY, DVec3::ZERO)?.shear(), None);
    let mut graph = Graph::default();
    let key = ("level".to_owned(), 1);
    graph.meshes.insert(key.clone(), state());
    let mut collider = Collider {
        owner: PPtr::local(1),
        mesh: PPtr::local(1),
        convex: false,
        cooking: 30,
    };
    collider.record(&mut graph, key.clone(), parent);
    assert!(graph.report.references.is_empty());
    collider.convex = true;
    collider.cooking = 0;
    collider.record(&mut graph, key, world);
    let report = graph.finish()?;
    for role in [
        "MeshCollider.shear",
        "MeshCollider.mirrored_convex",
        "MeshCollider.custom_cooking",
    ] {
        assert_eq!(report.references[role], 1);
    }
    assert_eq!(report.access[&Retain], 1);
    assert_eq!(particle_role(4, false, "slot").1, Retain);
    assert_eq!(particle_role(4, true, "slot").1, Draw);
    assert_eq!(particle_role(0, false, "slot").1, Draw);
    Ok(())
}

#[test]
fn rejects_bundles_and_unknown_asset_formats() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("example.assets");
    fs::write(&path, b"incomplete")?;
    assert!(serialized_files(dir.path()).is_err());
    let mut header = [0; 48];
    header[8..12].copy_from_slice(&22u32.to_be_bytes());
    header[24..32].copy_from_slice(&48u64.to_be_bytes());
    fs::write(&path, header)?;
    assert_eq!(serialized_files(dir.path())?, ["example.assets"]);
    fs::write(dir.path().join("other"), b"UnityFS")?;
    assert!(serialized_files(dir.path()).is_err());
    Ok(())
}

#[test]
#[ignore = "requires a local Unity player via UNITY_MAC_TEST_DATA"]
fn loose_player() -> Result<()> {
    let data =
        PathBuf::from(env::var_os("UNITY_MAC_TEST_DATA").context("set UNITY_MAC_TEST_DATA")?)
            .canonicalize()?;
    let temporary = tempfile::tempdir()?;
    let target = temporary.path().canonicalize()?;
    let tpk = Schemas::embedded();
    let mut report = scan::analyze(&data, &tpk)?.finish()?;
    let mut converted = std::collections::BTreeMap::new();
    for (name, edits) in report.edits() {
        let path = target.join(name);
        fs::create_dir_all(path.parent().context("missing output folder")?)?;
        fs::copy(data.join(name), &path)?;
        let before = Archive::open(&data.join(name))?;
        let changes = storage::apply(&data, &target, name, &edits, &tpk)?;
        let after = Archive::open(&path)?;
        assert_eq!(before.file.objects().len(), after.file.objects().len());
        assert!(
            before
                .file
                .externals_paths()
                .eq(after.file.externals_paths())
        );
        for obj in before.file.objects() {
            let other = after
                .file
                .get_object_info(obj.m_PathID)
                .context("missing object")?;
            assert_eq!(obj.m_ClassID, other.m_ClassID);
            if let Some(change) = changes.iter().find(|c| c.path_id == obj.m_PathID) {
                assert_eq!(Digest::of(&after.raw(other)?), change.sha256);
            } else {
                assert_eq!(obj.m_Offset, other.m_Offset);
                assert_eq!(obj.m_Size, other.m_Size);
            }
        }
        converted.insert(name.to_owned(), changes);
    }
    report.converted = converted;
    assert_eq!(
        report.changed,
        report.converted.values().map(Vec::len).sum::<usize>()
    );
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
