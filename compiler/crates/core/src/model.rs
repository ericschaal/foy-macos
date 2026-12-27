//! Value types shared by the planner, translator and packed-object verifier.

use std::{collections::BTreeSet, fmt};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Digest(#[serde(with = "hex::serde")] [u8; 32]);

impl Digest {
    pub fn read(mut reader: impl std::io::Read) -> std::io::Result<Self> {
        let mut hash = Sha256::new();
        let mut block = vec![0; 128 * 1024];
        loop {
            let n = reader.read(&mut block)?;
            if n == 0 {
                break;
            }
            hash.update(&block[..n]);
        }
        Ok(Self(hash.finalize().into()))
    }

    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    pub fn of_record(value: &impl Serialize) -> Result<Self, serde_json::Error> {
        Ok(Self::of(&serde_json::to_vec(value)?))
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&hex::encode(self.0))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Vertex,
    Fragment,
    Compute,
}

/// Unity constant buffer, source register, source lane, destination register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Relocation(pub u8, pub u16, pub u8, pub u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InlineSampler(pub u8, pub u32);

/// Unity flexible instance buffer, UnityDrawCallInfo buffer and float4 rows per instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InstanceArray(pub u8, pub u8, pub u16);

/// Prepared bytecode already includes recovered reflection and structural lowerings.
/// Locations in the source installation never participate in translation identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub stage: Stage,
    pub bytecode: Digest,
    pub moves: Vec<Relocation>,
    pub samplers: Vec<InlineSampler>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instances: Vec<InstanceArray>,
}

impl Job {
    pub(crate) fn canonicalize(&mut self) -> Result<(), &'static str> {
        if self.stage == Stage::Compute
            && (!self.moves.is_empty() || !self.samplers.is_empty() || !self.instances.is_empty())
        {
            return Err("compute kernel has graphics layout options");
        }
        self.moves.sort_unstable();
        self.samplers.sort_unstable();
        self.instances.sort_unstable();
        let mut arrays = BTreeSet::new();
        for &InstanceArray(slot, draw, rows) in &self.instances {
            if slot >= 14
                || draw >= 14
                || slot == draw
                || draw != self.instances[0].1
                || !(1..=2048).contains(&rows)
                || !arrays.insert(slot)
            {
                return Err("invalid or duplicate Unity instance array");
            }
        }
        let mut sources = BTreeSet::new();
        let mut destinations = BTreeSet::new();
        for &Relocation(slot, reg, lane, target) in &self.moves {
            if slot >= 14 || reg >= 4096 || lane >= 4 || target >= 4096 || reg == target {
                return Err("constant relocation outside the HLSLcc register layout");
            }
            if !sources.insert((slot, reg, lane)) || !destinations.insert((slot, target)) {
                return Err("conflicting constant relocations");
            }
        }
        let mut registers = BTreeSet::new();
        for &InlineSampler(slot, _) in &self.samplers {
            if slot >= 128 || !registers.insert(slot) {
                return Err("invalid or duplicate inline sampler");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Kind {
    Shader,
    ComputeShader,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub version: u32,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub file: String,
    pub original: Digest,
    pub objects: Vec<ShaderObject>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderObject {
    pub path_id: i64,
    pub kind: Kind,
    /// The order is the position in Unity's packed Metal program table.
    pub programs: Vec<Job>,
}

#[must_use]
pub fn is_asset(file: &str) -> bool {
    file == "Resources/unity_builtin_extra"
        || (!file.starts_with('.')
            && file.ends_with(".assets")
            && !file.contains(['/', '\\', '\0', ':'])
            && !file.chars().any(char::is_control))
}
