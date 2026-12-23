//! Allocate Metal argument slots and produce the matching reflection together.
use super::*;

pub(super) struct Arguments {
    pub params: Vec<String>,
    pub bindings: BTreeMap<String, u32>,
    pub strides: BTreeMap<String, u32>,
    pub comparison_samplers: Vec<u32>,
    pub atomic_textures: BTreeMap<u32, &'static str>,
}

impl Emitter {
    pub(super) fn arguments(&self) -> Result<Arguments> {
        let unity = self.interface.unity.as_ref();
        let mut bindings = BTreeMap::new();
        let mut params = Vec::new();
        // Unity binds random-write targets at their D3D register. Keep other
        // constants in place and reserve slot 30 for vertex data.
        let pinned = |slot| unity.is_some() && self.buffers.contains_key(&View::Uav(slot));
        let mut free = (0..30).filter(|n| !pinned(*n) && !self.constants.contains_key(n));
        let mut allocate = || free.next().context("no free Metal buffer slot");
        for &reg in self.constants.keys() {
            let slot = if pinned(reg) { allocate()? } else { reg };
            bindings.insert(format!("b{reg}"), slot);
            params.push(format!(
                "constant {}* b{reg} [[buffer({slot})]]",
                self.constant_type().vector(4)
            ));
        }
        let mut strides = BTreeMap::new();
        if self
            .buffers
            .values()
            .any(|b| matches!(b.storage, Storage::Device(_)))
        {
            params.push("constant uint* sizes [[buffer(29)]]".into());
            bindings.insert("sizes".into(), 29);
        }
        // Preserve the published lexical slot order (t10 before t2).
        let mut buffers: Vec<_> = self.buffers.iter().collect();
        if unity.is_none() {
            buffers.sort_by_cached_key(|(key, _)| key.to_string());
        }
        for (&key, buf) in buffers {
            let slot = match buf.storage {
                Storage::Device(slot) => slot,
                Storage::Unity { .. } => match key {
                    View::Uav(reg) => reg,
                    _ => allocate()?,
                },
                Storage::Threadgroup(_) => continue,
            };
            let ty = if self.record_register(key, *buf).is_some() {
                format!("const {}", buf.record_type())
            } else if key.read_only() {
                "const uint".into()
            } else if buf.atomic {
                "atomic_uint".into()
            } else {
                "uint".into()
            };
            params.push(format!("device {ty}* {key} [[buffer({slot})]]"));
            bindings.insert(key.to_string(), slot);
            strides.insert(key.to_string(), buf.stride);
        }
        for (i, view) in self.counters.iter().enumerate() {
            let slot = if unity.is_some() {
                ensure!(
                    self.stage == Stage::Compute,
                    "Unity graphics cannot bind a UAV counter"
                );
                allocate()?
            } else {
                let slot = 14 + (strides.len() + i) as u32;
                ensure!(slot < 29, "no Metal buffer slot for {view} counter");
                slot
            };
            let name = format!("{view}_counter");
            params.push(format!("device atomic_uint* {name} [[buffer({slot})]]"));
            bindings.insert(name, slot);
        }
        let mut sampler_slot = 0;
        let mut comparison_samplers = Vec::new();
        for (&s, &compare) in &self.samplers {
            if unity.is_some_and(|u| u.layout.samplers.contains_key(&s)) {
                continue;
            }
            let slot = if unity.is_some() { sampler_slot } else { s };
            sampler_slot += 1;
            if compare {
                comparison_samplers.push(slot);
            }
            bindings.insert(format!("s{s}"), slot);
            params.push(format!("sampler s{s} [[sampler({slot})]]"));
        }
        let mut atomic_textures = BTreeMap::new();
        let mut textures: Vec<_> = self.textures.iter().collect();
        if unity.is_none() {
            textures.sort_by_cached_key(|(key, _)| (key.read_only(), key.to_string()));
        } else if self.stage == Stage::Compute {
            // Unity's native compute adapter assigns writable textures first.
            textures.sort_by_key(|(key, _)| key.read_only());
        }
        // Graphics binds uN directly, independently in the texture and buffer tables.
        let fixed_uavs = unity.is_some() && self.stage == Stage::Fragment;
        let mut available =
            (0..128).filter(|n| !fixed_uavs || !self.textures.contains_key(&View::Uav(*n)));
        for (name, tex) in textures {
            let slot = match *name {
                View::Uav(reg) if fixed_uavs => reg,
                _ => available.next().context("texture limit exceeded")?,
            };
            let (kind, access) = tex.declaration(!name.read_only())?;
            if self.atomic_views.contains(name) {
                let format = match tex.ty {
                    Uint => "r32Uint",
                    Type::Int => "r32Sint",
                    Float => bail!("floating-point texture atomic"),
                };
                atomic_textures.insert(slot, format);
            }
            bindings.insert(name.to_string(), slot);
            params.push(format!(
                "{kind}<{}, access::{access}> {name} [[texture({slot})]]",
                tex.ty.vector(1)
            ));
        }
        Ok(Arguments {
            params,
            bindings,
            strides,
            comparison_samplers,
            atomic_textures,
        })
    }
}
