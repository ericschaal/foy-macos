//! Locality and divergence transforms for independent texture work.
use super::*;

// Moving bit 0 to bit 5 makes a whole 32-lane half of an 8x8 group
// take the same path. A test that also reads bit 5 would still diverge.
pub(super) fn tests_low_bit(key: &ValueKey) -> bool {
    if key.opcode != Op::And.to_u32() {
        return false;
    }
    let [a, b] = key.args.as_ref() else {
        return false;
    };
    let index = Lane::Value {
        ty: Uint,
        base: Base::GroupIndex,
        component: None,
    };
    matches!((a.values(),b.values()),([v],[Lane::Literal(mask)]) | ([Lane::Literal(mask)],[v])
        if *v == index && mask & 0x21 == 1)
}

impl Emitter {
    pub(super) fn dispatch_layout(&self, params: &mut Vec<String>) -> &'static str {
        // Never permute shared storage, read/write textures or explicit local IDs.
        if self.local != 0
            || !self.buffers.is_empty()
            || !self
                .textures
                .values()
                .any(|t| t.access == Some(Access::Read))
            || self
                .textures
                .values()
                .any(|t| !matches!(t.access, None | Some(Access::Read)))
        {
            return "";
        }

        if self.threads == Some([4; 3])
            && self.grid == 7
            && self.group == 0
            && !self.group_index
            && self.textures.values().all(|t| t.kind == "texture3d")
        {
            // This permutation is its own inverse. Only X and Z can leave the grid.
            params.push("uint3 grid [[threads_per_grid]]".into());
            return concat!(
                "    const uint swapBits = ((tid.x >> 2u) ^ tid.z) & 3u;\n",
                "    const uint3 tiled = tid ^ uint3(swapBits << 2u, 0u, swapBits);\n",
                "    if (all(tiled.xz < grid.xz)) tid = tiled;\n",
            );
        }

        if self.threads == Some([8, 8, 1])
            && self.grid & 3 == 3
            && self.branches_on_low_bit
            && self
                .textures
                .values()
                .all(|t| matches!(t.kind, "texture2d" | "texture2d_array"))
        {
            // Metal linearizes a full 8x8 group as x + 8*y. Update both views of the ID.
            params.push("uint3 groupSize [[threads_per_threadgroup]]".into());
            return concat!(
                "    if (all(groupSize == uint3(8u, 8u, 1u))) {\n",
                "        const uint swapBits = (gi ^ (gi >> 5u)) & 1u;\n",
                "        gi ^= swapBits | (swapBits << 5u);\n",
                "        tid.xy = (tid.xy & ~7u) | uint2(gi & 7u, gi >> 3u);\n",
                "    }\n",
            );
        }
        ""
    }
}
