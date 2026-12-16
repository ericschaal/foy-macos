//! Edit only the SDK's serialized rendering controls. Unity's native prefix and
//! the managed fields from this installation determine every byte boundary.
use std::{collections::BTreeMap, io::Cursor, os::unix::fs::MetadataExt, path::Path};

use anyhow::{Context, Result, ensure};
use byteorder::LE;
use rabex::{
    objects::{ClassId, PPtr},
    serde_typetree as tree,
    typetree::TypeTreeNode,
};
use serde::{Deserialize, de::IgnoredAny};

use crate::{
    archive::{Archive, Schemas},
    managed, overlay,
};

use super::{
    Binding,
    contract::{ASSEMBLY, SCRIPT},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub(super) struct Settings {
    #[serde(rename = "m_Script")]
    pub script: PPtr,
    #[serde(rename = "hasCustomRenderingSettings")]
    pub custom: u8,
    #[serde(rename = "customRenderingSettings")]
    pub binding: Binding,
}

pub(super) struct Record {
    pub value: Settings,
    bytes: Vec<u8>,
    schema: TypeTreeNode,
}

impl Record {
    pub fn read(data: &Path, path: &Path, id: i64, tpk: &Schemas) -> Result<Self> {
        let archive = Archive::open(path)?;
        let info = archive
            .file
            .get_object_info(id)
            .context("missing settings asset")?;
        ensure!(
            info.m_ClassID == ClassId::MonoBehaviour,
            "expected MonoBehaviour settings"
        );
        let pointer = archive
            .file
            .script_type(info)
            .context("missing MonoScript reference")?;
        ensure!(
            pointer.m_FileID.value() > 0
                && pointer.m_FileID.get_external(&archive.file)
                    == Some("globalgamemanagers.assets"),
            "unexpected MonoScript catalog"
        );
        let scripts = managed::scripts(data, tpk)?;
        let script = scripts
            .get(&pointer.m_PathID)
            .context("missing settings script")?;
        ensure!(
            script.name == SCRIPT && script.assembly == ASSEMBLY,
            "unexpected settings script {}",
            script.name
        );
        let schema = managed::schema(data, &archive, info, tpk, &script.assembly, &script.name)?;
        let bytes = archive.raw(info)?;
        let value = tree::from_slice::<Settings, LE>(&bytes, &schema)?;
        ensure!(
            value.script == pointer && value.custom <= 1,
            "invalid GPU Instancer settings header"
        );
        Ok(Self {
            value,
            bytes,
            schema,
        })
    }

    fn encode(&self, value: Settings) -> Result<Vec<u8>> {
        let mut cursor = Cursor::new(self.bytes.clone());
        let mut controls = 0;
        for field in &self.schema.children {
            let begin = cursor.position();
            tree::from_reader::<IgnoredAny, LE>(&mut cursor, field)?;
            let end = cursor.position();
            match field.m_Name.as_str() {
                "hasCustomRenderingSettings" => {
                    cursor.set_position(begin);
                    tree::to_writer::<_, _, LE>(&mut cursor, &value.custom, field)?;
                }
                "customRenderingSettings" => {
                    cursor.set_position(begin);
                    tree::to_writer::<_, _, LE>(&mut cursor, &value.binding, field)?;
                }
                _ => continue,
            }
            ensure!(cursor.position() == end, "changed size of {}", field.m_Name);
            controls += 1;
        }
        ensure!(
            controls == 2 && cursor.position() == self.bytes.len() as u64,
            "unsupported GPU Instancer settings layout"
        );
        let bytes = cursor.into_inner();
        ensure!(
            tree::from_slice::<Settings, LE>(&bytes, &self.schema)? == value,
            "GPU Instancer settings readback failed"
        );
        Ok(bytes)
    }

    pub fn write(&self, path: &Path, id: i64, value: Settings) -> Result<()> {
        ensure!(
            path.symlink_metadata()?.nlink() == 1,
            "expected a private staged asset"
        );
        ensure!(
            self.encode(self.value)? == self.bytes,
            "lossy settings round trip"
        );
        let changed = self.encode(value)?;
        overlay::replace(path, &BTreeMap::from([(id, changed)]))
    }
}

#[test]
fn rendering_controls_leave_unknown_fields_and_alignment_intact() -> Result<()> {
    let field = |name: &str, ty: &str| TypeTreeNode {
        m_Type: ty.to_owned(),
        m_Name: name.to_owned(),
        ..TypeTreeNode::default()
    };
    let mut script = field("m_Script", "PPtr<MonoScript>");
    script.children = vec![field("m_FileID", "int"), field("m_PathID", "SInt64")];
    let mut custom = field("hasCustomRenderingSettings", "UInt8");
    custom.m_MetaFlag = Some(0x4000); // AlignBytes after the single-byte boolean.
    let mut binding = field("customRenderingSettings", "GPUIRenderingSettings");
    binding.children = ["platform", "matrixHandlingType", "computeThreadCount"]
        .map(|name| field(name, "int"))
        .into();
    let mut schema = field("Base", SCRIPT);
    schema.children = vec![
        script,
        field("unknown", "float"),
        custom,
        binding,
        field("tail", "unsigned int"),
    ];
    let raw = |custom: u32, preset: u32| -> Vec<u8> {
        [0, 9, 0, 0x7f80_1234, custom, 2, 1, preset, 0xabcd_ef01]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect()
    };
    let bytes = raw(0, 1);
    let value = tree::from_slice::<Settings, LE>(&bytes, &schema)?;
    let mut record = Record {
        value,
        bytes,
        schema,
    };
    let mut updated = value;
    updated.custom = 1;
    updated.binding.preset = 2;
    assert_eq!(record.encode(value)?, raw(0, 1));
    assert_eq!(record.encode(updated)?, raw(1, 2));
    record.bytes.push(0);
    assert!(record.encode(updated).is_err());
    Ok(())
}
