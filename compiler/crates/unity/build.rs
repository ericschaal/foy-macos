//! Generate typed Unity records from the public TPK bundled with rabex.
//! A build never inspects a game. At runtime the serialized type hash must
//! match this schema before we read a single shader object.
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::PathBuf;
use std::{env, fs};

use heck::ToSnakeCase;
use rabex::{UnityVersion, objects::ClassId, tpk::TpkTypeTreeBlob, typetree::TypeTreeNode};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Default)]
struct Definitions(BTreeMap<String, String>);

impl Definitions {
    fn field_type(&mut self, node: &TypeTreeNode) -> Result<String> {
        Ok(match node.m_Type.as_str() {
            "string" => "String".into(),
            "int" => "i32".into(),
            "unsigned int" => "u32".into(),
            "SInt8" => "i8".into(),
            "UInt8" => "u8".into(),
            "UInt16" => "u16".into(),
            "SInt64" => "i64".into(),
            "UInt64" => "u64".into(),
            "TypelessData" => "Vec<u8>".into(),
            "bool" => "bool".into(),
            "float" => "f32".into(),
            "vector" | "staticvector" | "fixed_bitset" => {
                let item = self.field_type(&node.children[0].children[1])?;
                format!("Vec<{item}>")
            }
            "map" => {
                let pair = &node.children[0].children[1];
                let key = self.field_type(&pair.children[0])?;
                let value = self.field_type(&pair.children[1])?;
                if node.m_Name == "m_Container" {
                    // A resource path can have several sub-assets. The native
                    // container serializes as an ordered array of pairs.
                    format!("Vec<({key},{value})>")
                } else {
                    format!("indexmap::IndexMap<{key},{value}>")
                }
            }
            "pair" => self.record("KeywordIndex", node)?,
            "AABB" => self.record("Aabb", node)?,
            "GUID" => self.record("Guid", node)?,
            "ResourceManager_Dependency" => self.record("ResourceDependency", node)?,
            "PackedBitVector" if node.children.iter().any(|c| c.m_Name == "m_Range") => {
                self.record("PackedFloatVector", node)?
            }
            name if name.starts_with("PPtr<") => self.record("ObjectReference", node)?,
            name => self.record(name, node)?,
        })
    }

    fn record(&mut self, name: &str, node: &TypeTreeNode) -> Result<String> {
        if node.children.is_empty() {
            return Err(format!("unknown Unity primitive {name}").into());
        }
        let mut fields = String::new();
        for field in &node.children {
            let native = &field.m_Name;
            let field_name = match native.strip_prefix("m_").unwrap_or(native) {
                "type" | "Type" => "ty".into(),
                "GraphicsAPIs" => "graphics_apis".into(),
                name => name.to_snake_case(),
            };
            let ty = self.field_type(field)?;
            writeln!(
                fields,
                "#[serde(rename = {native:?})] pub {field_name}: {ty},"
            )?;
        }
        if let Some(previous) = self.0.get(name) {
            if previous != &fields {
                return Err(format!("conflicting definitions for {name}").into());
            }
        } else {
            self.0.insert(name.into(), fields);
        }
        Ok(name.into())
    }
}

fn main() -> Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    let table = TpkTypeTreeBlob::embedded();
    let version = UnityVersion::new(2022, 3, 7);
    let mut defs = Definitions::default();
    let mut output = String::new();
    let mut classes = vec![ClassId::Shader, ClassId::ComputeShader];
    if cfg!(feature = "packaging") {
        classes.extend([
            ClassId::Mesh,
            ClassId::BuildSettings,
            ClassId::GraphicsSettings,
            ClassId::PlayerSettings,
            ClassId::QualitySettings,
            ClassId::ResourceManager,
        ]);
    }
    for class in classes {
        let node = table
            .get_typetree_node(class, &version)
            .ok_or_else(|| format!("missing {class:?} schema"))?;
        defs.field_type(&node)?;
        let name = node.m_Type.to_snake_case().to_uppercase();
        writeln!(
            output,
            "pub const {name}_HASH: [u8;16] = {:?};",
            node.hash()
        )?;
    }
    for (name, fields) in defs.0 {
        writeln!(
            output,
            "#[derive(Debug,Clone,Default,PartialEq,serde::Deserialize,serde::Serialize)]"
        )?;
        writeln!(output, "pub struct {name} {{\n{fields}}}")?;
    }
    let dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing Cargo build directory")?);
    fs::write(dir.join("schema.rs"), output)?;
    Ok(())
}
