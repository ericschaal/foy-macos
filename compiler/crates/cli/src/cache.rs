//! An expendable local cache. Validate both the key and the full product
//! before reuse. Only replace a record after its new contents are complete.
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use unity_shader_plan::{Digest, Job, JobId, Product};

const RECORD_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    checksum: Digest,
    product: Product,
}

pub struct Cache(PathBuf);

fn directory(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "cache directory is linked or invalid: {}",
        path.display()
    );
    Ok(())
}

impl Cache {
    pub fn open(root: &Path) -> Result<Self> {
        directory(root)?;
        Ok(Self(root.canonicalize()?))
    }

    fn location(&self, id: JobId) -> Result<PathBuf> {
        let key = id.0.to_string();
        let shard = self.0.join(&key[..2]);
        directory(&shard)?;
        Ok(shard.join(key))
    }

    pub fn get(&self, id: JobId, job: &Job) -> Result<Option<Product>> {
        let path = self.location(id)?;
        let metadata = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            metadata.is_file(),
            "unexpected cache record at {}",
            path.display()
        );
        if metadata.len() > RECORD_LIMIT as u64 {
            return Ok(None);
        }
        let data = fs::read(path)?;
        if data.len() < 4 || u32::from_le_bytes(data[..4].try_into()?) as usize > RECORD_LIMIT {
            return Ok(None);
        }
        let Ok(payload) = lz4_flex::block::decompress_size_prepended(&data) else {
            return Ok(None);
        };
        let Ok(record) = serde_json::from_slice::<Record>(&payload) else {
            return Ok(None);
        };
        if Digest::of_record(&(id, &record.product))? != record.checksum
            || record.product.validate(job).is_err()
        {
            return Ok(None);
        }
        Ok(Some(record.product))
    }

    pub fn store(&self, id: JobId, product: Product) -> Result<Product> {
        let path = self.location(id)?;
        let checksum = Digest::of_record(&(id, &product))?;
        let record = Record { checksum, product };
        let raw = serde_json::to_vec(&record)?;
        ensure!(
            raw.len() <= RECORD_LIMIT,
            "program exceeds the cache record limit"
        );
        let mut temporary = NamedTempFile::new_in(path.parent().unwrap_or(&self.0))?;
        temporary.write_all(&lz4_flex::block::compress_prepend_size(&raw))?;
        temporary.persist(&path)?;
        Ok(record.product)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unity_shader_plan::{GraphicsReflection, Reflection, Stage};
    #[test]
    fn corrupt_or_renamed_cache_entries_are_misses() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let cache = Cache::open(temp.path())?;
        let job = Job {
            stage: Stage::Vertex,
            bytecode: Digest::of(b"input"),
            moves: vec![],
            samplers: vec![],
            instances: vec![],
        };
        let (a, b) = (JobId(Digest::of(b"a")), JobId(Digest::of(b"b")));
        let product = Product {
            msl: "vertex void xlatMtlMain() {}".into(),
            reflection: Reflection::Graphics(GraphicsReflection {
                point_size: false,
                bindings: vec![],
            }),
        };
        cache.store(a, product)?;
        assert!(cache.get(a, &job)?.is_some());
        fs::copy(cache.location(a)?, cache.location(b)?)?;
        assert!(cache.get(b, &job)?.is_none());
        fs::write(cache.location(a)?, [0xff; 128])?;
        assert!(cache.get(a, &job)?.is_none());
        Ok(())
    }
}
