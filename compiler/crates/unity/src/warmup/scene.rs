//! Resolve scene slots by file and path ID, keeping only the reached objects.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use rabex::{files::serializedfile::ObjectInfo, objects::ClassId};
use serde::Deserialize;

use crate::{
    archive::{Archive, Schemas, assets},
    schema::ObjectReference,
};

use super::{
    Report,
    layout::Layout,
    variants::{Lighting, Material, Passes},
};

#[derive(Deserialize)]
struct BuildSettings {
    scenes: Vec<String>,
}

pub(super) fn count(settings: &Archive, schemas: &Schemas) -> Result<usize> {
    let mut builds = settings
        .file
        .objects()
        .filter(|o| o.m_ClassID == ClassId::BuildSettings);
    let info = builds.next().context("missing BuildSettings")?;
    ensure!(builds.next().is_none(), "multiple BuildSettings objects");
    let build: BuildSettings = settings.decode(info, schemas)?;
    let count = build.scenes.len();
    ensure!(
        (1..=63).contains(&count),
        "scene count {count} outside the warmup bitmask"
    );
    Ok(count)
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Source {
    pub file: String,
    pub id: i64,
}

fn resolve(archive: &Archive, local: &str, ptr: &ObjectReference) -> Result<Option<Source>> {
    if ptr.path_id == 0 {
        return Ok(None);
    }
    let file = match usize::try_from(ptr.file_id)? {
        0 => local.to_owned(),
        external => archive
            .file
            .m_Externals
            .get(external - 1)
            .context("invalid warmup asset reference")?
            .pathName
            .clone(),
    };
    Ok(Some(Source {
        file,
        id: ptr.path_id,
    }))
}

#[derive(Deserialize)]
struct Filter {
    #[serde(rename = "m_GameObject")]
    owner: ObjectReference,
    #[serde(rename = "m_Mesh")]
    mesh: ObjectReference,
}

#[derive(Deserialize)]
struct Light {
    #[serde(rename = "m_Enabled")]
    enabled: u8,
    #[serde(rename = "m_Type")]
    kind: i32,
}

#[derive(Deserialize)]
struct Batch {
    #[serde(rename = "subMeshCount")]
    submeshes: u16,
}

#[derive(Deserialize)]
struct Renderer {
    #[serde(rename = "m_GameObject")]
    owner: ObjectReference,
    #[serde(rename = "m_Enabled")]
    enabled: bool,
    #[serde(rename = "m_Materials")]
    materials: Vec<ObjectReference>,
    #[serde(rename = "m_StaticBatchInfo")]
    batch: Batch,
    #[serde(rename = "m_AdditionalVertexStreams")]
    streams: ObjectReference,
    #[serde(rename = "m_LightmapIndex")]
    lightmap: u16,
    #[serde(rename = "m_CastShadows")]
    cast: u8,
    #[serde(rename = "m_ReceiveShadows")]
    receive: u8,
    #[serde(rename = "m_LightProbeUsage")]
    probes: u8,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Slot {
    pub mesh: Source,
    pub material: Source,
    pub enabled: bool,
    pub lighting: Lighting,
}

pub(super) type Scene = BTreeMap<Slot, usize>;

pub(super) fn scan(
    data: &Path,
    index: usize,
    schemas: &Schemas,
    report: &mut Report,
) -> Result<Scene> {
    let name = format!("level{index}");
    let archive = Archive::open(&data.join(&name))?;
    let mut meshes = BTreeMap::new();
    let mut lighting = Lighting::default();
    for info in archive.file.objects() {
        match info.m_ClassID {
            ClassId::MeshFilter => {
                let row: Filter = archive.decode(info, schemas)?;
                meshes.insert(row.owner.path_id, resolve(&archive, &name, &row.mesh)?);
            }
            ClassId::Light => {
                let row: Light = archive.decode(info, schemas)?;
                lighting.spot |= row.enabled != 0 && row.kind == 0;
                lighting.point |= row.enabled != 0 && row.kind == 2;
            }
            ClassId::MeshRenderer => (),
            class => {
                if let Some(kind) = class.name().filter(|name| name.ends_with("Renderer")) {
                    *report.other_renderers.entry(kind.into()).or_default() += 1;
                }
            }
        }
    }

    let mut scene = Scene::new();
    for info in archive
        .file
        .objects()
        .filter(|o| o.m_ClassID == ClassId::MeshRenderer)
    {
        report.mesh_renderers += 1;
        let row: Renderer = archive.decode(info, schemas)?;
        let mesh = meshes.get(&row.owner.path_id).and_then(Option::as_ref);
        report.references += row.materials.len();
        if !row.enabled {
            report.disabled_references += row.materials.len();
        }
        for ptr in &row.materials {
            let Some((mesh, material)) = mesh.zip(resolve(&archive, &name, ptr)?) else {
                report.skip("unassigned", 1);
                continue;
            };
            if row.batch.submeshes != 0 || row.streams.path_id != 0 {
                report.skip("alternate_layout", 1);
            } else if row.lightmap < 65534 {
                report.skip("lightmapped", 1);
            } else {
                let slot = Slot {
                    mesh: mesh.clone(),
                    material,
                    enabled: row.enabled,
                    lighting: Lighting {
                        cast: row.cast,
                        receive: row.receive != 0,
                        probes: row.probes != 0,
                        ..lighting
                    },
                };
                *scene.entry(slot).or_default() += 1;
            }
        }
    }
    Ok(scene)
}

const STOCK: &str = "Library/unity default resources";

// Never open a path supplied by a PPtr. Intersect references with the known
// player asset inventory, then read each archive once per traversal.
fn visit<'a>(
    data: &Path,
    scenes: usize,
    sources: impl Iterator<Item = &'a Source>,
    mut object: impl FnMut(Source, &Archive, &ObjectInfo) -> Result<()>,
) -> Result<()> {
    let mut wanted = BTreeMap::<&str, BTreeSet<i64>>::new();
    for source in sources {
        wanted.entry(&source.file).or_default().insert(source.id);
    }
    let mut files = assets(data)?;
    files.push(STOCK.into());
    files.extend((0..scenes).map(|i| format!("level{i}")));
    for file in files {
        let Some(ids) = wanted.get(file.as_str()) else {
            continue;
        };
        let path = if file == STOCK {
            data.parent()
                .context("missing player resources")?
                .join("unity default resources")
        } else {
            data.join(&file)
        };
        ensure!(path.canonicalize()? == path, "linked warmup asset {file}");
        let archive = Archive::open(&path).with_context(|| file.clone())?;
        for &id in ids {
            if let Some(info) = archive.file.get_object_info(id) {
                object(
                    Source {
                        file: file.clone(),
                        id,
                    },
                    &archive,
                    info,
                )
                .with_context(|| format!("{file} object {id}"))?;
            }
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Catalog {
    pub meshes: BTreeMap<Source, Result<Layout, &'static str>>,
    pub materials: BTreeMap<Source, (Source, Material)>,
    pub shaders: BTreeMap<Source, Passes>,
}

impl Catalog {
    pub fn collect(data: &Path, scenes: &[Scene], schemas: &Schemas) -> Result<Self> {
        let mut catalog = Self::default();
        let wanted = scenes
            .iter()
            .flat_map(|scene| scene.keys())
            .flat_map(|slot| [&slot.mesh, &slot.material]);
        visit(data, scenes.len(), wanted, |source, archive, info| {
            match info.m_ClassID {
                ClassId::Mesh => {
                    let mesh = archive.decode(info, schemas)?;
                    catalog.meshes.insert(source, Layout::from_mesh(mesh));
                }
                ClassId::Material => {
                    let material: Material = archive.decode(info, schemas)?;
                    if let Some(shader) = resolve(archive, &source.file, &material.shader)? {
                        catalog.materials.insert(source, (shader, material));
                    }
                }
                _ => (),
            }
            Ok(())
        })?;
        let shaders = catalog.materials.values().map(|(shader, _)| shader);
        visit(data, scenes.len(), shaders, |source, archive, info| {
            if info.m_ClassID == ClassId::Shader {
                let shader = archive.decode(info, schemas)?;
                catalog.shaders.insert(source, Passes::collect(shader)?);
            }
            Ok(())
        })?;
        Ok(catalog)
    }
}
