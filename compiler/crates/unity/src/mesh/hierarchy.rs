//! Native components can refer to a mesh indirectly through their owning object,
//! or depend on the composed transform of that object's ancestors.
use std::collections::{HashMap, hash_map::Entry};

use anyhow::{Context, Result, ensure};
use glam::{DMat3, DQuat, DVec3};
use rabex::{
    files::serializedfile::ObjectInfo,
    objects::{ClassId, PPtr},
};
use serde::Deserialize;

use crate::archive::{Archive, Schemas};

#[derive(Deserialize)]
struct GameObject {
    #[serde(rename = "m_Component")]
    components: Vec<Component>,
}

#[derive(Deserialize)]
struct Component {
    component: PPtr,
}

#[derive(Deserialize)]
pub(super) struct Owner {
    #[serde(rename = "m_GameObject")]
    pub object: PPtr,
}

#[derive(Deserialize)]
pub(super) struct Provider {
    #[serde(rename = "m_Mesh")]
    pub mesh: PPtr,
}

#[derive(Deserialize)]
struct Vector {
    x: f32,
    y: f32,
    z: f32,
}

#[derive(Deserialize)]
struct Rotation {
    x: f32,
    y: f32,
    z: f32,
    w: f32,
}

#[derive(Deserialize)]
struct Transform {
    #[serde(rename = "m_LocalScale")]
    scale: Vector,
    #[serde(rename = "m_LocalRotation")]
    rotation: Rotation,
    #[serde(rename = "m_Father")]
    parent: PPtr,
}

/// Translation has no effect on collider cooking. Keep reflection parity even
/// when a zero scale on an ancestor makes the full matrix singular.
#[derive(Clone, Copy)]
pub(super) struct Basis {
    columns: DMat3,
    pub reflected: bool,
}

impl Basis {
    pub fn new(rotation: DQuat, scale: DVec3) -> Result<Self> {
        ensure!(
            rotation.is_finite() && rotation.length_squared() > 0.0 && scale.is_finite(),
            "invalid collider rotation or scale"
        );
        let columns = DMat3::from_quat(rotation.normalize()) * DMat3::from_diagonal(scale);
        Ok(Self {
            columns,
            reflected: scale.x * scale.y * scale.z < 0.0,
        })
    }

    pub fn compose(self, local: Self) -> Result<Self> {
        let columns = self.columns * local.columns;
        ensure!(columns.is_finite(), "collider transform overflow");
        Ok(Self {
            columns,
            reflected: self.reflected ^ local.reflected,
        })
    }

    pub fn shear(self) -> Option<f64> {
        let DMat3 {
            x_axis: x,
            y_axis: y,
            z_axis: z,
        } = self.columns;
        if x.length().min(y.length()).min(z.length()) < 1e-12 {
            return None;
        }
        let [x, y, z] = [x, y, z].map(DVec3::normalize);
        Some(x.dot(y).abs().max(x.dot(z).abs()).max(y.dot(z).abs()))
    }
}

pub(super) struct Hierarchy<'a> {
    archive: &'a Archive,
    schemas: &'a Schemas,
    worlds: HashMap<i64, Option<Basis>>,
}

impl<'a> Hierarchy<'a> {
    pub fn new(archive: &'a Archive, schemas: &'a Schemas) -> Self {
        Self {
            archive,
            schemas,
            worlds: HashMap::new(),
        }
    }

    fn local(&self, pointer: PPtr) -> Result<&'a ObjectInfo> {
        ensure!(
            pointer.is_local() && pointer.m_PathID != 0,
            "invalid local pointer {pointer:?}"
        );
        self.archive
            .file
            .get_object_info(pointer.m_PathID)
            .with_context(|| format!("missing component {}", pointer.m_PathID))
    }

    pub fn sibling(&self, owner: PPtr, kinds: &[ClassId]) -> Result<Option<&'a ObjectInfo>> {
        let info = self.local(owner)?;
        ensure!(
            info.m_ClassID == ClassId::GameObject,
            "invalid component owner"
        );
        let object: GameObject = self.archive.decode(info, self.schemas)?;
        for item in object.components {
            if let Some(pointer) = item.component.optional() {
                let info = self.local(pointer)?;
                if kinds.contains(&info.m_ClassID) {
                    return Ok(Some(info));
                }
            }
        }
        Ok(None)
    }

    pub fn renderer_mesh(&self, id: i64) -> Result<PPtr> {
        let mut info = self.local(PPtr::local(id))?;
        if info.m_ClassID == ClassId::MeshRenderer {
            let owner: Owner = self.archive.decode(info, self.schemas)?;
            let Some(filter) = self.sibling(owner.object, &[ClassId::MeshFilter])? else {
                return Ok(PPtr::null());
            };
            info = filter;
        }
        ensure!(
            matches!(
                info.m_ClassID,
                ClassId::MeshFilter | ClassId::SkinnedMeshRenderer
            ),
            "unexpected mesh provider {:?}",
            info.m_ClassID
        );
        Ok(self.archive.decode::<Provider>(info, self.schemas)?.mesh)
    }

    /// Cache each world transform per scene. A pending entry means we reached
    /// the same transform twice before finishing its parent chain.
    pub fn world(&mut self, owner: PPtr) -> Result<Basis> {
        let types = [ClassId::Transform, ClassId::RectTransform];
        let mut current = self
            .sibling(owner, &types)?
            .context("missing collider transform")?;
        let mut chain = Vec::new();
        let mut world = loop {
            let id = current.m_PathID;
            match self.worlds.entry(id) {
                Entry::Occupied(entry) => {
                    break (*entry.get()).context("cycle in transform hierarchy")?;
                }
                Entry::Vacant(slot) => {
                    slot.insert(None);
                }
            }
            let t: Transform = self.archive.decode(current, self.schemas)?;
            let q = t.rotation;
            let s = t.scale;
            let rotation = DQuat::from_xyzw(q.x.into(), q.y.into(), q.z.into(), q.w.into());
            let scale = DVec3::new(s.x.into(), s.y.into(), s.z.into());
            chain.push((id, Basis::new(rotation, scale)?));
            let Some(parent) = t.parent.optional() else {
                break Basis {
                    columns: DMat3::IDENTITY,
                    reflected: false,
                };
            };
            current = self.local(parent)?;
            ensure!(
                types.contains(&current.m_ClassID),
                "invalid transform parent"
            );
        };
        for (id, local) in chain.into_iter().rev() {
            world = world.compose(local)?;
            self.worlds.insert(id, Some(world));
        }
        Ok(world)
    }
}
