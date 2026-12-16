use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, ensure};
use rabex::{
    files::serializedfile::ObjectInfo,
    objects::{ClassId, PPtr},
};
use serde::Deserialize;
use serde_json::Value;

use crate::archive::{Archive, Schemas};

use super::{
    Access::{self, Draw, Retain},
    graph::{Graph, Key, State},
    hierarchy::{Basis, Hierarchy, Owner, Provider},
    inventory::{Consumer, consumers, serialized_files},
};

#[derive(Deserialize)]
struct Renderer {
    #[serde(rename = "m_AdditionalVertexStreams")]
    additional: PPtr,
    #[serde(rename = "m_EnlightenVertexStream")]
    enlighten: PPtr,
}

#[derive(Deserialize)]
pub(super) struct Collider {
    #[serde(rename = "m_GameObject")]
    pub owner: PPtr,
    #[serde(rename = "m_Mesh")]
    pub mesh: PPtr,
    #[serde(rename = "m_Convex")]
    pub convex: bool,
    #[serde(rename = "m_CookingOptions")]
    pub cooking: i32,
}

impl Collider {
    pub fn record(&self, graph: &mut Graph, key: Key, basis: Basis) {
        // Unity 2022 default cooking options and a geometric tolerance for
        // quaternion/scale roundoff in otherwise orthogonal transforms.
        const DEFAULT_COOKING: i32 = 2 | 4 | 8 | 16;
        const SHEAR_EPSILON: f64 = 1e-5;
        if self.cooking != DEFAULT_COOKING {
            graph.record(Some(key.clone()), "MeshCollider.custom_cooking", Retain);
        }
        if self.convex && basis.reflected {
            graph.record(Some(key.clone()), "MeshCollider.mirrored_convex", Retain);
        }
        match basis.shear() {
            None => {
                *graph
                    .report
                    .review
                    .entry("MeshCollider.degenerate_scale".into())
                    .or_default() += 1
            }
            Some(skew) if skew > SHEAR_EPSILON => {
                graph.record(Some(key), "MeshCollider.shear", Retain)
            }
            _ => {}
        }
    }
}

#[derive(Deserialize)]
struct Particles {
    #[serde(rename = "ShapeModule")]
    shape: Shape,
}

#[derive(Deserialize)]
struct Shape {
    enabled: bool,
    #[serde(rename = "type")]
    kind: i32,
    #[serde(rename = "m_Mesh")]
    mesh: PPtr,
    #[serde(rename = "m_MeshRenderer")]
    renderer: PPtr,
    #[serde(rename = "m_SkinnedMeshRenderer")]
    skinned: PPtr,
}

#[derive(Deserialize)]
struct ParticleRenderer {
    #[serde(rename = "m_RenderMode")]
    mode: u16,
    #[serde(rename = "m_EnableGPUInstancing")]
    instanced: bool,
    #[serde(rename = "m_Mesh")]
    mesh: PPtr,
    #[serde(rename = "m_Mesh1")]
    mesh1: PPtr,
    #[serde(rename = "m_Mesh2")]
    mesh2: PPtr,
    #[serde(rename = "m_Mesh3")]
    mesh3: PPtr,
}

pub(super) fn particle_role(
    mode: u16,
    instanced: bool,
    slot: &'static str,
) -> (&'static str, Access) {
    match (mode, instanced) {
        (4, false) => ("ParticleSystemRenderer.cpu_mesh", Retain),
        (4, true) => ("ParticleSystemRenderer.instanced_mesh", Draw),
        _ => (slot, Draw),
    }
}

/// Unknown native components are audited as drawing consumers. Walk the
/// complete field path including array elements, and flag references for review.
pub(super) fn pointers(value: &Value, path: &[String], found: &mut Vec<PPtr>) -> Result<()> {
    match path {
        [] => found.push(PPtr::deserialize(value)?),
        [array, data, tail @ ..] if array == "Array" && data == "data" => {
            for item in value
                .as_array()
                .context("expected an array of mesh references")?
            {
                pointers(item, tail, found)?;
            }
        }
        [field, tail @ ..] => {
            pointers(value.get(field).context("missing mesh field")?, tail, found)?
        }
    }
    Ok(())
}

pub(super) fn resolve(files: &[Option<&str>], pointer: PPtr) -> Result<Option<Key>> {
    if pointer.m_PathID == 0 {
        return Ok(None);
    }
    let file = files
        .get(usize::try_from(pointer.m_FileID.value())?)
        .and_then(|s| *s)
        .with_context(|| format!("unresolved mesh file index {}", pointer.m_FileID))?;
    Ok(Some((file.to_owned(), pointer.m_PathID)))
}

type Deferred = BTreeMap<String, Vec<(i64, &'static str)>>;

struct Scene<'a> {
    archive: &'a Archive,
    schemas: &'a Schemas,
    files: Vec<Option<&'a str>>,
    hierarchy: Hierarchy<'a>,
}

impl<'a> Scene<'a> {
    fn new(
        archive: &'a Archive,
        schemas: &'a Schemas,
        name: &'a str,
        names: &BTreeMap<String, &'a str>,
    ) -> Self {
        let mut files = vec![Some(name)];
        files.extend(archive.file.externals_paths().map(|path| {
            let component = path.rsplit(['/', '\\']).next().unwrap_or(path);
            names.get(&component.to_lowercase()).copied()
        }));
        Self {
            archive,
            schemas,
            files,
            hierarchy: Hierarchy::new(archive, schemas),
        }
    }

    fn key(&self, pointer: PPtr) -> Result<Option<Key>> {
        resolve(&self.files, pointer)
    }

    fn indirect(
        &self,
        graph: &mut Graph,
        deferred: &mut Deferred,
        pointer: PPtr,
        role: &'static str,
    ) -> Result<()> {
        let key = match self.key(pointer)? {
            Some((name, id)) if pointer.is_external() => {
                deferred.entry(name).or_default().push((id, role));
                return Ok(());
            }
            Some((_, id)) => self.key(self.hierarchy.renderer_mesh(id)?)?,
            None => None,
        };
        graph.record(key, role, Retain);
        Ok(())
    }

    fn consume(
        &mut self,
        graph: &mut Graph,
        deferred: &mut Deferred,
        info: &ObjectInfo,
        schema: &Consumer,
    ) -> Result<()> {
        let archive = self.archive;
        let tpk = self.schemas;
        let fields = match info.m_ClassID {
            ClassId::MeshFilter | ClassId::SkinnedMeshRenderer => {
                let provider: Provider = archive.decode(info, tpk)?;
                let role = if info.m_ClassID == ClassId::MeshFilter {
                    "MeshFilter.m_Mesh"
                } else {
                    "SkinnedMeshRenderer.m_Mesh"
                };
                graph.record(self.key(provider.mesh)?, role, Draw);
                1
            }
            ClassId::MeshRenderer => {
                let renderer: Renderer = archive.decode(info, tpk)?;
                graph.record(
                    self.key(renderer.additional)?,
                    "MeshRenderer.m_AdditionalVertexStreams",
                    Draw,
                );
                graph.record(
                    self.key(renderer.enlighten)?,
                    "MeshRenderer.m_EnlightenVertexStream",
                    Draw,
                );
                2
            }
            ClassId::MeshCollider => {
                let collider: Collider = archive.decode(info, tpk)?;
                let key = self.key(collider.mesh)?;
                graph.record(key.clone(), "MeshCollider.m_Mesh", Draw);
                if let Some(key) = key {
                    collider.record(graph, key, self.hierarchy.world(collider.owner)?);
                }
                1
            }
            ClassId::Cloth => {
                let owner: Owner = archive.decode(info, tpk)?;
                let renderer = self
                    .hierarchy
                    .sibling(owner.object, &[ClassId::SkinnedMeshRenderer])?
                    .map(|info| PPtr::local(info.m_PathID))
                    .unwrap_or_default();
                self.indirect(graph, deferred, renderer, "Cloth.simulation")?;
                0
            }
            ClassId::ParticleSystem => {
                let shape = archive.decode::<Particles>(info, tpk)?.shape;
                let key = self.key(shape.mesh)?;
                if shape.enabled && shape.kind == 6 {
                    graph.record(key, "ParticleSystem.mesh_shape", Retain);
                } else {
                    graph.record(key, "ParticleSystem.ShapeModule.m_Mesh", Draw);
                }
                match (shape.enabled, shape.kind) {
                    (true, 13) => self.indirect(
                        graph,
                        deferred,
                        shape.renderer,
                        "ParticleSystem.m_MeshRenderer",
                    )?,
                    (true, 14) => self.indirect(
                        graph,
                        deferred,
                        shape.skinned,
                        "ParticleSystem.m_SkinnedMeshRenderer",
                    )?,
                    _ => {}
                }
                1
            }
            ClassId::ParticleSystemRenderer => {
                let renderer: ParticleRenderer = archive.decode(info, tpk)?;
                let slots = [
                    ("ParticleSystemRenderer.m_Mesh", renderer.mesh),
                    ("ParticleSystemRenderer.m_Mesh1", renderer.mesh1),
                    ("ParticleSystemRenderer.m_Mesh2", renderer.mesh2),
                    ("ParticleSystemRenderer.m_Mesh3", renderer.mesh3),
                ];
                for (slot, mesh) in slots {
                    let (role, access) = particle_role(renderer.mode, renderer.instanced, slot);
                    graph.record(self.key(mesh)?, role, access);
                }
                slots.len()
            }
            _ => {
                let object: Value = archive.decode(info, tpk)?;
                for path in &schema.fields {
                    let role = format!("{}.{}", schema.name, path.join("."));
                    let mut found = Vec::new();
                    pointers(&object, path, &mut found)?;
                    for pointer in found {
                        let key = self.key(pointer)?;
                        if key.is_some() {
                            *graph.report.review.entry(role.clone()).or_default() += 1;
                        }
                        graph.record(key, &role, Draw);
                    }
                }
                schema.fields.len()
            }
        };
        ensure!(
            fields == schema.fields.len(),
            "unclassified mesh field in {}",
            schema.name
        );
        Ok(())
    }

    fn scan(&mut self, graph: &mut Graph, deferred: &mut Deferred, name: &str) -> Result<()> {
        let types = consumers(self.archive, self.schemas, &mut graph.report)?;
        for info in self.archive.file.objects() {
            if info.m_ClassID == ClassId::Mesh {
                let node = self.archive.file.get_typetree_for(info, self.schemas)?;
                let state = State::decode(&self.archive.raw(info)?, &node)
                    .with_context(|| format!("reading Mesh {}", info.m_PathID))?;
                graph.meshes.insert((name.to_owned(), info.m_PathID), state);
                continue;
            }
            let Some(schema) = types
                .get(usize::try_from(info.m_TypeID)?)
                .context("missing native type")?
            else {
                continue;
            };
            *graph
                .report
                .components
                .entry(schema.name.clone())
                .or_default() += 1;
            self.consume(graph, deferred, info, schema)
                .with_context(|| format!("{} {}", schema.name, info.m_PathID))?;
        }
        Ok(())
    }
}

pub(super) fn analyze(data: &Path, schemas: &Schemas) -> Result<Graph> {
    let files = serialized_files(data)?;
    let names = files
        .iter()
        .map(|name| {
            let component = name.rsplit('/').next().unwrap_or(name);
            (component.to_lowercase(), name.as_str())
        })
        .collect::<BTreeMap<_, _>>();
    ensure!(
        !files.is_empty() && names.len() == files.len(),
        "missing or ambiguous Unity player files"
    );
    let mut graph = Graph::default();
    let mut deferred = Deferred::new();
    for file in &files {
        let archive = Archive::open(&data.join(file)).with_context(|| file.clone())?;
        Scene::new(&archive, schemas, file, &names)
            .scan(&mut graph, &mut deferred, file)
            .with_context(|| format!("scanning mesh consumers in {file}"))?;
    }
    // An external particle shape can reference a renderer in an earlier file.
    // Reopen only those providers, without rescanning their components.
    for (name, renderers) in deferred {
        let archive = Archive::open(&data.join(&name))?;
        let scene = Scene::new(&archive, schemas, &name, &names);
        for (id, role) in renderers {
            let pointer = scene.hierarchy.renderer_mesh(id)?;
            graph.record(scene.key(pointer)?, role, Retain);
        }
    }
    graph.report.files = files;
    Ok(graph)
}
