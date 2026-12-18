//! Write complete, isolated Unity asset files by appending only replacement
//! object payloads. The original object order and unrelated bytes stay intact.
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use byteorder::{BigEndian as BE, ByteOrder, LittleEndian as LE};
use memchr::memmem;
use rabex::files::serializedfile::ObjectInfo;
use unity_shader_plan::{Digest, JobId, Placements, Plan, Product};

use crate::{
    archive::{Archive, Object, Schemas, file_path},
    compute,
    graphics::GraphicsPlan,
};

/// Unity format 22 stores a file-relative size in the big-endian header and
/// data-section-relative offsets in little-endian 24-byte object entries.
struct Writer {
    file: File,
    start: i64,
    header: Vec<u8>,
}

impl Writer {
    fn new(
        source: &Path,
        destination: &Path,
        expected: Option<Digest>,
        archive: &Archive,
    ) -> Result<Self> {
        ensure!(!destination.try_exists()?, "output asset already exists");
        let parent = destination.parent().context("missing output folder")?;
        fs::create_dir_all(parent)?;
        fs::copy(source, destination)?;
        // Steam files and mounted Windows installations can be read-only.
        // Grant write access to the owner of the private copy alone.
        let mode = destination.metadata()?.permissions().mode();
        if mode & 0o200 == 0 {
            fs::set_permissions(destination, fs::Permissions::from_mode(mode | 0o200))?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(destination)?;
        if let Some(expected) = expected {
            ensure!(
                Digest::read(&mut file)? == expected,
                "Windows asset changed during compilation"
            );
            file.rewind()?;
        }
        let start = archive.file.m_Header.m_DataOffset;
        let mut header = vec![0; start.try_into()?];
        file.read_exact(&mut header)?;
        Ok(Self {
            file,
            start,
            header,
        })
    }

    fn append(&mut self, info: &ObjectInfo, payload: &[u8]) -> Result<()> {
        let mut original = [0; 24];
        LE::write_i64(&mut original, info.m_PathID);
        LE::write_i64(&mut original[8..], info.m_Offset - self.start);
        LE::write_u32(&mut original[16..], info.m_Size);
        LE::write_i32(&mut original[20..], info.m_TypeID);
        let mut candidates = memmem::find_iter(&self.header, &original);
        let pos = candidates.next().context("missing object descriptor")?;
        ensure!(
            pos >= 48 && candidates.next().is_none(),
            "ambiguous object descriptor"
        );
        let end = self.file.seek(SeekFrom::End(0))?;
        let offset = i64::try_from(end)? - self.start;
        let padding = (-offset).rem_euclid(8) as usize;
        self.file.write_all(&[0; 7][..padding])?;
        self.file.write_all(payload)?;
        LE::write_i64(&mut self.header[pos + 8..], offset + padding as i64);
        LE::write_u32(&mut self.header[pos + 16..], payload.len().try_into()?);
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        BE::write_u64(&mut self.header[24..], self.file.metadata()?.len());
        self.file.rewind()?;
        self.file.write_all(&self.header)?;
        self.file.sync_all()?;
        Ok(())
    }
}

/// Replace objects only in a private staging tree. Validate a fresh read of
/// each replacement before atomically exchanging the asset.
#[cfg(feature = "packaging")]
pub(crate) fn replace(path: &Path, updates: &BTreeMap<i64, Vec<u8>>) -> Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected a regular asset"
    );
    let work = tempfile::tempdir_in(path.parent().context("missing staging directory")?)?;
    let staged = work.path().join("asset");
    let before = Archive::open(path)?;
    let mut writer = Writer::new(path, &staged, None, &before)?;
    for (&id, bytes) in updates {
        let obj = before
            .file
            .get_object_info(id)
            .context("missing object to replace")?;
        writer.append(obj, bytes)?;
    }
    writer.finish()?;
    let after = Archive::open(&staged)?;
    for (&id, bytes) in updates {
        let obj = after
            .file
            .get_object_info(id)
            .context("missing replacement")?;
        ensure!(after.raw(obj)? == *bytes, "incorrect replacement for {id}");
    }
    fs::rename(staged, path)?;
    Ok(())
}

fn asset(
    data: &Path,
    output: &Path,
    name: &str,
    placements: &Placements,
    programs: &BTreeMap<JobId, Product>,
    tpk: &Schemas,
    color_tag: Option<&str>,
) -> Result<()> {
    let path = file_path(data, name)?;
    let mut archive = Archive::open(&path)?;
    ensure!(
        archive.shaders().count() == placements.objects.len(),
        "shader object inventory changed"
    );
    let mut writer = Writer::new(
        &path,
        &output.join(name),
        Some(placements.original),
        &archive,
    )?;
    archive.visit(tpk, |info, node, mut object| {
        let slots = placements
            .objects
            .get(&info.m_PathID)
            .context("unplanned object")?;
        let selected = slots
            .iter()
            .map(|id| programs.get(id).context("uncompiled program"))
            .collect::<Result<Vec<_>>>()?;
        match &mut object {
            Object::Graphics(shader) => {
                GraphicsPlan::prepare(shader, false)?.pack(shader, &selected, color_tag)?
            }
            Object::Compute(shader) => compute::pack(shader, &selected)?,
        }
        writer.append(info, &object.encode(node)?)
    })?;
    writer.finish()?;
    let packed = Archive::open(&output.join(name))?;
    ensure!(
        packed.file.objects().len() == archive.file.objects().len(),
        "object count changed"
    );
    for old in archive.file.objects() {
        let new = packed
            .file
            .get_object_info(old.m_PathID)
            .context("object disappeared")?;
        ensure!(
            new.m_TypeID == old.m_TypeID && new.m_ClassID == old.m_ClassID,
            "object changed type"
        );
        if !placements.objects.contains_key(&old.m_PathID) {
            ensure!(
                old.m_Size == new.m_Size && old.m_Offset == new.m_Offset,
                "unrelated object moved"
            );
        }
    }
    Ok(())
}

pub fn write_overlay(
    data: &Path,
    output: &Path,
    plan: &Plan,
    programs: &BTreeMap<JobId, Product>,
    color_tag: Option<&str>,
) -> Result<BTreeMap<String, Digest>> {
    let tpk = Schemas::embedded();
    let mut hashes = BTreeMap::new();
    ensure!(
        plan.jobs().keys().eq(programs.keys()),
        "missing or extra program results"
    );
    for (name, placements) in plan.files() {
        asset(data, output, name, placements, programs, &tpk, color_tag)
            .with_context(|| name.clone())?;
        hashes.insert(name.clone(), Digest::read(File::open(output.join(name))?)?);
    }
    Ok(hashes)
}
