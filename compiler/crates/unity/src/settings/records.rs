//! Guard manager edits with schema checks and a lossless TypeTree round trip.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use byteorder::LittleEndian as LE;
use rabex::{
    objects::{ClassId, ClassIdType},
    serde_typetree as tree,
    typetree::TypeTreeNode,
};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    archive::{Archive, Schemas},
    overlay, schema,
};

pub(super) const FILE: &str = "globalgamemanagers";

// Bind each generated record to its own wire identity. Callers can't supply a
// different class ID or type hash when requesting a particular record.
pub(super) trait Setting: ClassIdType + Serialize + DeserializeOwned {
    const HASH: [u8; 16];
}

macro_rules! setting {
    ($name:ident, $hash:ident) => {
        impl ClassIdType for schema::$name {
            const CLASS_ID: ClassId = ClassId::$name;
        }
        impl Setting for schema::$name {
            const HASH: [u8; 16] = schema::$hash;
        }
    };
}
setting!(BuildSettings, BUILD_SETTINGS_HASH);
setting!(GraphicsSettings, GRAPHICS_SETTINGS_HASH);
setting!(PlayerSettings, PLAYER_SETTINGS_HASH);
setting!(QualitySettings, QUALITY_SETTINGS_HASH);
setting!(ResourceManager, RESOURCE_MANAGER_HASH);

pub(super) struct Managers {
    path: PathBuf,
    archive: Archive,
    schemas: Schemas,
}

pub(super) struct Record<'a, T> {
    id: i64,
    node: Cow<'a, TypeTreeNode>,
    original: Vec<u8>,
    pub value: T,
}

pub(super) type Replacements = BTreeMap<i64, Vec<u8>>;

impl<T: Setting> Record<'_, T> {
    pub fn stage(self, updates: &mut Replacements) -> Result<()> {
        let bytes = tree::to_vec::<_, LE>(&self.value, &self.node)?;
        if bytes != self.original {
            let check: T = tree::from_slice::<T, LE>(&bytes, &self.node)?;
            ensure!(
                tree::to_vec::<_, LE>(&check, &self.node)? == bytes,
                "lossy settings edit for {}",
                self.id
            );
            updates.insert(self.id, bytes);
        }
        Ok(())
    }
}

impl Managers {
    pub fn open(data: &Path) -> Result<Self> {
        let path = data.canonicalize()?.join(FILE);
        ensure!(
            path.symlink_metadata()?.is_file(),
            "expected a regular {FILE}"
        );
        let archive = Archive::open(&path)?;
        let version = archive
            .file
            .m_UnityVersion
            .as_ref()
            .context("missing player version")?;
        ensure!(
            (version.major, version.minor) == (2022, 3),
            "unsupported player settings version {version}"
        );
        Ok(Self {
            path,
            archive,
            schemas: Schemas::embedded(),
        })
    }

    pub fn externals(&self) -> Vec<&str> {
        self.archive.file.externals_paths().collect()
    }

    pub fn read<T: Setting>(&self) -> Result<Record<'_, T>> {
        let class = T::CLASS_ID;
        let file = &self.archive.file;
        let mut objects = file.objects().filter(|o| o.m_ClassID == class);
        let info = objects
            .next()
            .with_context(|| format!("missing {class:?}"))?;
        ensure!(objects.next().is_none(), "multiple {class:?} objects");
        let ty = file
            .m_Types
            .get(usize::try_from(info.m_TypeID)?)
            .context("invalid settings type")?;
        let node = file.get_typetree_for(info, &self.schemas)?;
        ensure!(
            ty.m_ClassID == class && ty.m_OldTypeHash == T::HASH && node.hash() == T::HASH,
            "unsupported {class:?} schema"
        );
        let original = self.archive.raw(info)?;
        let value = tree::from_slice::<T, LE>(&original, &node)
            .with_context(|| format!("reading {class:?}"))?;
        ensure!(
            tree::to_vec::<_, LE>(&value, &node)? == original,
            "opaque data in {class:?}"
        );
        Ok(Record {
            id: info.m_PathID,
            node,
            original,
            value,
        })
    }

    pub fn write(self, updates: Replacements) -> Result<()> {
        overlay::replace(&self.path, &updates)?;
        // The original file handle still identifies the previous inode.
        let staged = Archive::open(&self.path)?;
        ensure!(
            self.archive.file.objects().len() == staged.file.objects().len()
                && self.archive.file.m_Externals == staged.file.m_Externals,
            "player object or external table changed"
        );
        for old in self.archive.file.objects() {
            let id = old.m_PathID;
            let info = staged
                .file
                .get_object_info(id)
                .context("missing player object")?;
            ensure!(
                info.m_TypeID == old.m_TypeID,
                "player object type changed for {id}"
            );
            if !updates.contains_key(&id) {
                ensure!(
                    staged.raw(info)? == self.archive.raw(old)?,
                    "unrelated player object changed for {id}"
                );
            }
        }
        Ok(())
    }
}
