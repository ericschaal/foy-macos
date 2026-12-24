//! Allocate Metal argument slots and produce the matching reflection together.
use super::*;
use crate::layout::{AddressMode, Filter, SamplerSlots, TextureSlots};
use crate::{Bindings, Resource};

pub(super) struct Arguments {
    pub params: Vec<String>,
    pub bindings: Bindings,
    pub strides: BTreeMap<String, u32>,
    pub comparison_samplers: Vec<u32>,
    pub atomic_textures: BTreeMap<u32, &'static str>,
}

impl Emitter {
    // Keep the published layout for the first 15 views. Overflow views and
    // append counters share the remaining slots below the byte-length table.
    pub(super) fn device_slot(&self, index: usize) -> Result<u32> {
        (14..29)
            .chain((0..14).filter(|n| !self.constants.contains_key(n)))
            .nth(index)
            .context("no free Metal buffer slot")
    }

    pub(super) fn inline_samplers(&self, code: &mut String) -> Result<()> {
        let SamplerSlots::Compact(states) = &self.interface.layout.samplers else {
            return Ok(());
        };
        for (&slot, state) in states {
            ensure!(
                self.samplers.get(&slot) == Some(&state.compare_greater_equal),
                "invalid inline sampler s{slot}"
            );
            let test = if state.compare_greater_equal {
                "compare_func::greater_equal, "
            } else {
                ""
            };
            let filter = match state.filter {
                Filter::Nearest => "filter::nearest",
                Filter::Bilinear => "filter::linear, mip_filter::nearest",
                Filter::Trilinear => "filter::linear, mip_filter::linear",
            };
            let [s, t, r] = state.address.map(|mode| match mode {
                AddressMode::Repeat => "repeat",
                AddressMode::ClampToEdge => "clamp_to_edge",
                AddressMode::MirroredRepeat => "mirrored_repeat",
            });
            writeln!(
                code,
                "constexpr sampler s{slot}({test}{filter}, s_address::{s}, t_address::{t}, r_address::{r});"
            )?;
        }
        Ok(())
    }

    pub(super) fn arguments(&self) -> Result<Arguments> {
        let layout = &self.interface.layout;
        let external = layout.buffers == BufferSlots::CallerChecked;
        let mut bindings = Bindings::default();
        let mut params = Vec::new();
        let mut bind = |resource: Resource, slot, ty: &str| {
            let space = match resource {
                Resource::Texture(_) | Resource::WritableTexture(_) => "texture",
                Resource::Sampler(_) => "sampler",
                Resource::Constant(_)
                | Resource::Buffer(_)
                | Resource::WritableBuffer(_)
                | Resource::ViewSizes
                | Resource::VertexOutput
                | Resource::VertexCount
                | Resource::SamplePositions(_)
                | Resource::Counter(_) => "buffer",
            };
            let order = match resource {
                Resource::WritableBuffer(i) | Resource::WritableTexture(i)
                    if self.raster_ordered.contains(&View::Uav(i)) =>
                {
                    ", raster_order_group(0)"
                }
                _ => "",
            };
            params.push(format!("{ty} {resource} [[{space}({slot}){order}]]"));
            bindings.insert(resource, slot)
        };
        // Keep non-conflicting constants in place and reserve slot 30 for vertex data.
        let pinned = |slot| external && self.buffers.contains_key(&View::Uav(slot));
        let mut free = (0..30).filter(|n| !pinned(*n) && !self.constants.contains_key(n));
        let mut allocate = || free.next().context("no free Metal buffer slot");
        for &reg in self.constants.keys() {
            let slot = if pinned(reg) { allocate()? } else { reg };
            bind(
                Resource::Constant(reg),
                slot,
                &format!("constant {}*", self.constant_type().vector(4)),
            )?;
        }
        let mut strides = BTreeMap::new();
        let capture = self.interface.capture && self.interface.has_outputs();
        if capture
            || self
                .buffers
                .values()
                .any(|b| matches!(b.storage, Storage::Device(_)))
        {
            bind(Resource::ViewSizes, 29, "constant uint*")?;
        }
        // Preserve the published lexical slot order (t10 before t2).
        let mut buffers: Vec<_> = self.buffers.iter().collect();
        if !external {
            buffers.sort_by_cached_key(|(key, _)| key.to_string());
        }
        for (&key, buf) in buffers {
            let slot = match buf.storage {
                Storage::Device(slot) => slot,
                Storage::External { .. } => match key {
                    View::Uav(reg) => {
                        ensure!(reg < 30, "cannot pin {key} to a Metal buffer slot");
                        reg
                    }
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
            let resource = match key {
                View::Resource(reg) => Resource::Buffer(reg),
                View::Uav(reg) => Resource::WritableBuffer(reg),
                View::Shared(_) => bail!("threadgroup buffer in Metal arguments"),
            };
            bind(resource, slot, &format!("device {ty}*"))?;
            strides.insert(resource.to_string(), buf.stride);
        }
        let mut next = strides.len();
        let mut auxiliary = || {
            if external {
                return allocate();
            }
            let slot = self.device_slot(next)?;
            next += 1;
            Ok(slot)
        };
        for view in &self.counters {
            ensure!(
                !external || self.stage == Stage::Compute,
                "fixed graphics slots cannot bind a UAV counter"
            );
            let View::Uav(reg) = *view else {
                bail!("counter on a non-UAV")
            };
            bind(Resource::Counter(reg), auxiliary()?, "device atomic_uint*")?;
        }
        if capture {
            ensure!(!external, "vertex capture requires buffer lengths");
            bind(Resource::VertexOutput, auxiliary()?, "device Output*")?;
            bind(Resource::VertexCount, auxiliary()?, "constant uint&")?;
            let registers = self.interface.output_slots(self.stage).len();
            strides.insert(Resource::VertexOutput.to_string(), (registers * 16) as u32);
        }
        let mut sampler_slot = 0;
        let mut comparison_samplers = Vec::new();
        for (&s, &compare) in &self.samplers {
            let slot = match &layout.samplers {
                SamplerSlots::Registers => s,
                SamplerSlots::Compact(states) if states.contains_key(&s) => continue,
                SamplerSlots::Compact(_) => sampler_slot,
            };
            sampler_slot += 1;
            if compare {
                comparison_samplers.push(slot);
            }
            bind(Resource::Sampler(s), slot, "sampler")?;
        }
        let mut atomic_textures = BTreeMap::new();
        let mut textures: Vec<_> = self.textures.iter().collect();
        match layout.textures {
            TextureSlots::Lexical => {
                textures.sort_by_cached_key(|(key, _)| (key.read_only(), key.to_string()))
            }
            TextureSlots::WritableFirst => textures.sort_by_key(|(key, _)| key.read_only()),
            TextureSlots::FixedWrites => (),
        }
        let fixed_uavs = layout.textures == TextureSlots::FixedWrites;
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
            let resource = match *name {
                View::Resource(reg) => {
                    if tex.sample_positions {
                        bind(
                            Resource::SamplePositions(reg),
                            auxiliary()?,
                            "constant float2*",
                        )?;
                    }
                    Resource::Texture(reg)
                }
                View::Uav(reg) => Resource::WritableTexture(reg),
                View::Shared(_) => bail!("threadgroup texture in Metal arguments"),
            };
            bind(
                resource,
                slot,
                &format!("{kind}<{}, access::{access}>", tex.ty.vector(1)),
            )?;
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
