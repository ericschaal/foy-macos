//! The only module that knows Unity's serialized file and TypeTree formats.

use std::{
    borrow::Cow,
    collections::BTreeSet,
    fs::{self, File},
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use byteorder::{BigEndian as BE, ByteOrder, LittleEndian as LE};
use rabex::{
    files::{SerializedFile, serializedfile::ObjectInfo},
    objects::ClassId,
    serde_typetree as tree,
    tpk::TpkTypeTreeBlob,
    typetree::{TypeTreeNode, typetree_cache::TypeTreeCache},
};
use serde::Serialize;

use crate::schema::{COMPUTE_SHADER_HASH, ComputeShader, SHADER_HASH, Shader};
use unity_shader_plan::is_asset;

pub(crate) type Schemas = TypeTreeCache<TpkTypeTreeBlob>;

#[derive(Debug)]
pub(crate) enum Object {
    Graphics(Box<Shader>),
    Compute(ComputeShader),
}

impl Object {
    pub fn encode(&self, node: &TypeTreeNode) -> Result<Vec<u8>> {
        match self {
            Self::Graphics(value) => Ok(tree::to_vec::<_, LE>(value.as_ref(), node)?),
            Self::Compute(value) => Ok(tree::to_vec::<_, LE>(value, node)?),
        }
    }
}

pub(crate) struct Archive<R = BufReader<File>> {
    pub file: SerializedFile,
    reader: R,
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self> {
        let handle = File::open(path)?;
        let len = handle.metadata()?.len();
        Self::from_reader(BufReader::new(handle), len)
    }

    /// Read by file offset so independent projections never interfere with a
    /// streaming shader visit or require a second file handle.
    #[cfg(feature = "packaging")]
    pub fn raw(&self, info: &ObjectInfo) -> Result<Vec<u8>> {
        use std::os::unix::fs::FileExt;
        let mut bytes = vec![0; info.m_Size as usize];
        self.reader
            .get_ref()
            .read_exact_at(&mut bytes, info.m_Offset.try_into()?)?;
        Ok(bytes)
    }

    #[cfg(feature = "packaging")]
    pub fn decode<T: serde::de::DeserializeOwned>(
        &self,
        info: &ObjectInfo,
        tpk: &Schemas,
    ) -> Result<T> {
        let node = self.file.get_typetree_for(info, tpk)?;
        tree::from_slice::<T, LE>(&self.raw(info)?, &node)
            .with_context(|| format!("decoding {:?} object {}", info.m_ClassID, info.m_PathID))
    }
}

impl<R: Read + Seek> Archive<R> {
    pub(crate) fn from_reader(mut reader: R, len: u64) -> Result<Self> {
        let mut header = [0; 48];
        reader.read_exact(&mut header)?;
        ensure!(
            BE::read_u32(&header[8..]) == 22 && header[16] == 0,
            "expected little-endian Unity serialized format 22"
        );
        let offset = BE::read_u64(&header[32..]);
        ensure!(
            BE::read_u64(&header[24..]) == len
                && offset <= len
                && u64::from(BE::read_u32(&header[20..])) + 48 <= offset,
            "inconsistent Unity file size"
        );
        reader.rewind()?;
        let file = SerializedFile::from_reader(&mut reader)?;
        let mut seen = BTreeSet::new();
        for obj in file.objects() {
            let start = u64::try_from(obj.m_Offset)?;
            ensure!(
                start >= offset && start <= len && u64::from(obj.m_Size) <= len - start,
                "object {} lies outside the file",
                obj.m_PathID
            );
            ensure!(
                seen.insert(obj.m_PathID),
                "duplicate object ID {}",
                obj.m_PathID
            );
        }
        Ok(Self { file, reader })
    }

    pub fn shaders(&self) -> impl Iterator<Item = &ObjectInfo> {
        self.file
            .objects()
            .filter(|o| matches!(o.m_ClassID, ClassId::Shader | ClassId::ComputeShader))
    }

    pub fn schema<'a>(
        &'a self,
        obj: &ObjectInfo,
        tpk: &'a Schemas,
    ) -> Result<Cow<'a, TypeTreeNode>> {
        let expected = match obj.m_ClassID {
            ClassId::Shader => SHADER_HASH,
            ClassId::ComputeShader => COMPUTE_SHADER_HASH,
            _ => anyhow::bail!("unexpected class {:?}", obj.m_ClassID),
        };
        let ty = self
            .file
            .m_Types
            .get(usize::try_from(obj.m_TypeID)?)
            .context("missing serialized type")?;
        ensure!(
            ty.m_ClassID == obj.m_ClassID && ty.m_OldTypeHash == expected,
            "unsupported {:?} type hash for object {}",
            obj.m_ClassID,
            obj.m_PathID
        );
        let node = self.file.get_typetree_for(obj, tpk)?;
        ensure!(
            node.hash() == expected,
            "unexpected type tree for {:?}",
            obj.m_ClassID
        );
        Ok(node)
    }

    pub fn visit(
        &mut self,
        tpk: &Schemas,
        mut visitor: impl FnMut(&ObjectInfo, &TypeTreeNode, Object) -> Result<()>,
    ) -> Result<()> {
        let ids = self.shaders().map(|o| o.m_PathID).collect::<Vec<_>>();
        for id in ids {
            let obj = self
                .file
                .get_object_info(id)
                .context("missing shader object")?;
            self.reader
                .seek(SeekFrom::Start(u64::try_from(obj.m_Offset)?))?;
            let mut raw = vec![0; obj.m_Size as usize];
            self.reader.read_exact(&mut raw)?;
            let node = self.schema(obj, tpk)?;
            let parsed = match obj.m_ClassID {
                ClassId::Shader => {
                    Object::Graphics(Box::new(tree::from_slice::<Shader, LE>(&raw, &node)?))
                }
                ClassId::ComputeShader => {
                    Object::Compute(tree::from_slice::<ComputeShader, LE>(&raw, &node)?)
                }
                _ => anyhow::bail!("unexpected shader class"),
            };
            // Source bytes must round trip before any mutation or repacking.
            ensure!(
                parsed.encode(&node)? == raw,
                "lossy {:?} round trip for object {id}",
                obj.m_ClassID
            );
            drop(raw);
            visitor(obj, &node, parsed)
                .with_context(|| format!("{:?} object {id}", obj.m_ClassID))?;
        }
        Ok(())
    }
}

pub(crate) fn file_path(data: &Path, file: &str) -> Result<PathBuf> {
    ensure!(is_asset(file), "invalid Unity asset name {file:?}");
    let path = data.join(file);
    ensure!(
        path.canonicalize()? == path && path.is_file(),
        "expected an unlinked file at {}",
        path.display()
    );
    Ok(path)
}

pub(crate) fn assets(data: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(data)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "assets") {
            let file = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("non-UTF8 asset path")?;
            names.push(file.to_owned());
        }
    }
    let builtins = "Resources/unity_builtin_extra";
    if data.join(builtins).try_exists()? {
        names.push(builtins.to_owned());
    }
    names.sort();
    Ok(names)
}

#[derive(Debug, Serialize, Default)]
pub struct Inspection {
    pub unity: String,
    pub backend: &'static str,
    pub files: usize,
    pub graphics: usize,
    pub compute: usize,
    pub round_tripped: usize,
    pub blockers: Vec<String>,
}

pub fn inspect(data: &Path, round_trip: bool) -> Result<Inspection> {
    let manager = Archive::open(&data.join("globalgamemanagers")).context("globalgamemanagers")?;
    let version = manager
        .file
        .m_UnityVersion
        .context("missing Unity version")?;
    let mut report = Inspection {
        unity: version.to_string(),
        backend: if data.join("il2cpp_data").is_dir()
            || data
                .parent()
                .is_some_and(|p| p.join("GameAssembly.dll").is_file())
        {
            "IL2CPP"
        } else if data.join("Managed/Assembly-CSharp.dll").is_file() {
            "Mono"
        } else {
            "unknown"
        },
        ..Inspection::default()
    };
    if report.backend != "Mono" {
        report
            .blockers
            .push(format!("requires a Mono player, found {}", report.backend));
    }
    if (version.major, version.minor) != (2022, 3) {
        report
            .blockers
            .push("requires Unity 2022.3 asset layouts".into());
    }
    if data.join("StreamingAssets/aa").exists() {
        report
            .blockers
            .push("Addressables require a bundle conversion pass".into());
    }
    let schemas = Schemas::embedded();
    for name in assets(data)? {
        let mut archive = Archive::open(&file_path(data, &name)?).with_context(|| name.clone())?;
        let mut count = 0;
        for info in archive.shaders() {
            archive
                .schema(info, &schemas)
                .with_context(|| name.clone())?;
            match info.m_ClassID {
                ClassId::Shader => report.graphics += 1,
                _ => report.compute += 1,
            }
            count += 1;
        }
        if count > 0 {
            report.files += 1;
            if round_trip {
                archive
                    .visit(&schemas, |_, _, _| Ok(()))
                    .with_context(|| name.clone())?;
                report.round_tripped += count;
            }
        }
    }
    if report.files == 0 {
        report
            .blockers
            .push("no loose shader objects were found".into());
    }
    Ok(report)
}

/// Built-in resources are referenced by numeric path ID, even across files.
/// The native player resource file must supply each of the same object types.
#[cfg(feature = "packaging")]
pub fn check_builtin_ids(windows: &Path, mac: &Path) -> Result<()> {
    let expected = Archive::open(windows)?;
    let actual = Archive::open(mac)?;
    ensure!(
        expected.file.objects().len() == actual.file.objects().len(),
        "different built-in resource inventory"
    );
    for obj in expected.file.objects() {
        ensure!(
            actual
                .file
                .get_object_info(obj.m_PathID)
                .is_some_and(|new| new.m_ClassID == obj.m_ClassID),
            "incompatible built-in resource {}",
            obj.m_PathID
        );
    }
    Ok(())
}
