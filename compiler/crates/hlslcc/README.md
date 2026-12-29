# Rust HLSLcc

[`translate(bytes)`](src/lib.rs) accepts one SM4/5 DXBC stage and returns a
`Shader` containing Metal source and the layout needed to use it. It also
accepts stripped bytecode. The [binding contract](../../shaders/README.md#calling-the-rust-compiler)
covers buffer lengths, texture slots and the stage interface.

The compiler emits MSL directly. HLSL source compilation, shader selection,
pipeline linking and Metal execution live in the [shader library](../../shaders/).

## Pipeline contract

```text
Unity assets → Unity adapter → DXBC + MetalLayout
                                  ↓
                              Rust HLSLcc
                                  ↓
Unity assets ← Unity packer  ← MSL + typed bindings
```

[`translate_with_layout`](src/lib.rs) accepts a [MetalLayout](src/layout.rs).
Choose a stage interface, buffer policy, texture slots and sampler states
independently. The [argument allocator](src/metal/arguments.rs) emits each
parameter and its [resource binding](src/bindings.rs) together. Use
`shader.bindings.typed()` to distinguish a texture from a buffer in the
same D3D register class. Named lookup and the JSON slot map are unchanged.

By default, size and sample queries on a null texture return zero. Set
`bound_textures` only when the caller provides a real texture for every
query, as required by the Unity adapter. Other texture operations still
require valid bindings in either mode.

For `sample_pos` on a multisampled texture `tN`, bind the reflected
`tN_positions` buffer to one Metal `float2` per sample in index order. Use the
normalized positions from the pass that produced the texture, or the device's
default pattern for its sample count. Metal exposes only the active pass to
`get_sample_position`. Rasterizer queries use that built-in directly.

For fragment or compute shaders with `atomic_textures`, target Metal 3.1 or
later and bind each listed texture slot with `shaderAtomic` usage and the
reflected R32 format. Ordered fragment views share raster order group zero.
The [loop pass](src/metal/plan/unroll.rs) expands small, proven trip counts
before liveness. A loop that still contains an ordered access fails translation
because a multisampled draw can repeat the write for each covered sample.

The [Unity adapter](../unity/src/translation.rs) owns packed sampler words,
instance mode, fixed dispatch geometry and Unity reflection. Rust callers
can now import `UnityLayout`, `translate_graphics` and `translate_compute`
from `unity_serialized::translation`. These replace `hlslcc::UnityLayout`
and the two `hlslcc::translate_unity_*` functions. For a prepared job,
call `Bytecode::translate_rust`.

* The [named interface](src/graphics/semantics.rs) orders attributes by
  declaration, splits register lanes by semantic and remaps color targets.
  The adapter requests fused `mad` in both graphics stages to preserve depth
  and color rounding. Separate multiplies and adds stay separate.
* The [layout planner](../unity/src/layout.rs) identifies flexible instance
  arrays. Dynamic reads stay in the current record within the 64 KiB
  constant-buffer limit. Scalar relocations happen before swizzling.
* The [compute adapter](../unity/src/compute/layout.rs) validates constant
  offsets, column-major matrix strides, counters and sampler associations.
  Compute can compact writable textures. Graphics reserves each writable
  slot at its D3D index in the appropriate Metal resource table.

### Buffer lengths and vertex writes

The standalone layout binds real view byte lengths at `buffer(29)`.
If a standalone kernel has more pointers than available slots, bind a
[Metal argument buffer](https://developer.apple.com/documentation/metal/managing-groups-of-resources-with-argument-buffers)
at `bindings.views`. The `buffer_arguments` map gives its member IDs.
Use these IDs for the corresponding entries in `sizes`. Constant buffers,
textures and samplers keep their direct bindings. The
[device tests](../../graphics/tests/shader_readback.m) use a Tier 2 device,
an argument encoder and `useResource` for each indirect allocation.

Unity supplies no such table. Its caller must keep structured accesses
inside each allocation. The compiler checks alignment, record boundaries,
the [D3D11 element limit](https://learn.microsoft.com/en-us/windows/win32/direct3d11/overviews-direct3d-11-resources-limits)
and address overflow. These checks cannot detect a short allocation.
A length query on such a buffer fails. Raw byte-address views return
`Ok(None)` so only an explicitly hybrid caller can route them to C++.

When standalone reflection includes `vertex_prepass`, run that entry
with rasterization disabled, then draw with `xlatMtlMain`. Use the same
inputs, bindings, primitive and draw range for both passes. Keep the
inputs immutable and separate from the writable ranges. The [IR split](src/metal/ir/vertex.rs)
preserves control flow and rejects reads from writable views, atomics
and counters. The writing vertex entry returns void as required by the
[Metal specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=198).
Unity has one draw. Its [paired pass](../unity/src/point.rs) moves only
proven deterministic inputless point stores to the matching fragment.

When `vertex_capture` is present, run `xlatMtlMain` once with rasterization
disabled and no fragment function. These standalone stages have no raster
position. Use a non-indexed point draw for the vertex range to process.
The [vertex and instance IDs](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
start at zero within the draw. Vertex attributes use the actual draw offsets.

* An empty list needs only the shader's own resources. UAV effects, including
  atomics, execute in this pass.
* Otherwise bind `vertex_count` to the 32-bit vertex count per instance.
  Bind `vertex_output` to a separate writable buffer and set its byte length
  in `sizes` at that binding's slot. Use `strides.vertex_output` bytes per
  vertex. Each record contains one 16-byte vector per listed register in
  order, with unused lanes zeroed. Instances occupy consecutive blocks of
  `vertex_count` records. The shader skips an instance if its full block
  would exceed the view.

Capture exposes the vertex results to the caller. Any downstream geometry
or tessellation stage still needs its own implementation.

## Follow a shader

| Phase | Responsibility | Read first |
| --- | --- | --- |
| Decode | Check chunk bounds, normalize supported token forms and validate signatures. | [decode](src/decode.rs), [graphics](src/graphics.rs) |
| Plan | Normalize control flow, classify indexable tables and assign instruction IDs by position. Compute which register components reach each join. | [plan](src/metal/plan.rs), [tables](src/metal/tables.rs), [liveness](src/liveness.rs) |
| Lower | Resolve register components to immutable values. Check resource access, track branches and loop exits, and place gradients. | [driver](src/metal.rs), [operands](src/metal/operands.rs), [resources](src/metal/resources.rs) |
| Optimize | Rewrite typed expressions and remove dead definitions while preserving observable operations. | [statements](src/metal/ir.rs), [pass order](src/metal/ir/optimize.rs) |
| Emit | Choose bindings, dispatch layout and stage signatures. Render the remaining statements and return reflection with the source. | [declarations](src/metal/declarations.rs), [dispatch](src/metal/dispatch.rs), [arithmetic](src/alu.rs) |

The [decoder](src/decode.rs) checks the re-encoded bytes. It recognizes
empty modifiers and declared minimum precision at direct operands only.
The [switch pass](src/metal/plan/switches.rs) gives nested switches separate
labels and break targets. Consecutive labels share one body. A conditional
break guards the remaining instructions of the arm. A label after executable
code without a terminating break or return still fails.
[Table promotion](src/metal/tables.rs) runs before liveness. It can expose
literal addresses in a small counted loop when the counter starts at zero,
advances by one and has no other writes. Only tables whose references all
resolve to declared rows become ordinary registers.

For tables that stay in memory, the plan determines mutability once.
Fixed tables keep their initializer lanes. Mutable tables keep a size and
a version, with storage in the shader. A conditional store makes a table
mutable. A loop test must reload a mutable row on each
iteration. A terminal sampling arm that writes a table cannot run for
neighboring pixels that take the other arm. For a two-result instruction
such as `udiv r0.x, x0[r0.x].x, 7, 3`, the index reads the incoming
`r0.x`. Both liveness and result writes must preserve that value.

The [driver](src/metal.rs) repeats lowering when a sample or derivative needs
to move ahead of a divergent branch. Both runs share the frozen plan so
instruction IDs still name the same values. The [control-flow analysis](src/metal/control.rs)
traces immutable dependencies to the first nonuniform branch. It places
explicit derivatives there and keeps the original destination write in
its arm. The [sampler](src/metal/memory/sample.rs) uses the same proof to
compute gradients early. For a biased sample the whole read must move,
including the array slice and the bias, to retain Metal's implicit mip
selection. A branch-local merge on any required input blocks the move.

## Three questions about a value

* **Where was it defined?** `Definitions` records the original expression
  or dependencies of an eligible read by instruction ID. This information
  survives a control-flow join.
* **Can this instruction reuse it?** [Value numbering](src/metal/numbering.rs)
  keys arithmetic by typed opcode, modifiers, width and [operands](src/values.rs).
  Indexed rows and structured records share a cache. Leaving a branch or
  loop discards local results, including rows first read by an exit test.
  A store advances the table version to invalidate earlier reads.
* **Does anything still use it?** The optimizer walks the rewritten expressions
  backward from live values. Outputs, memory operations, control predicates
  and merge assignments keep their inputs. The [input visitor](src/metal/ir/inputs.rs)
  exposes addresses, branch tests and arithmetic operands. Use
  `visit_inputs` when walking child blocks separately and `visit_all_inputs`
  when the analysis needs every read in the subtree.

Two other rules matter at control-flow boundaries. [Guarded moves](src/metal/moves.rs)
carry the condition under which each component is defined, including through
a swizzle. [Loops](src/metal/loops.rs) snapshot incoming components before
assigning their next values. In a sampling loop a retired lane can still
contribute to its neighbors' derivatives while its own exit result stays fixed.

## Adding an optimization

The [Khronos pass manager](https://github.com/KhronosGroup/SPIRV-Tools/blob/main/source/opt/pass_manager.cpp)
and [definition tracking](https://github.com/KhronosGroup/SPIRV-Tools/blob/main/source/opt/def_use_manager.h)
are useful references for pass order and analysis lifetime. This backend uses
a small ordered Rust pipeline. Every shader statement has a type. Each
[branch and loop](src/metal/ir/flow.rs) owns its child blocks. A peeled
loop renders its optimized body twice. The optimizer walks it once.
[Buffer operations](src/metal/ir/buffer.rs) own their bounds and address
units. [Texture operations](src/metal/ir/texture.rs) retain coordinates,
array slices, gradients, mip operands and sparse residency. Formatting
starts after the last rewrite.

* Put rewrites that change instruction numbering in the plan before liveness.
* Use lowering when a proof depends on the state at a particular edge.
  [Loop versioning](src/metal/ir/ranges.rs) checks the induction variable at
  the back edge and keeps the original checked loop as a fallback.
* Use the typed pass sequence for value rewrites. The lookup and division
  passes only consult original definitions they preserve. A pass that
  changes these facts must rebuild them or consume the rewritten expressions.
  [Uniform branch sinking](src/metal/ir/branch.rs) runs after dead-code
  removal so it can test exclusive uses.
* [Threadgroup bounds](src/metal/ir/bounds.rs) track unsigned limits and
  word alignment on immutable lanes. Branch facts expire at the join.
  Remove a guard only after proving the whole access, including its last
  word. Only a [measured view length](src/metal/resources.rs) can answer
  a buffer-size query.
* The [blend pass](src/metal/ir/blend.rs) isolates expensive weights using
  the same backward walk. The [march schedule](src/metal/ir/march.rs)
  checks which step results reach the exit block and which loop values
  can be observed after the last iteration. The [deferred schedule](src/metal/ir/march/deferred.rs)
  separates texture coordinates from shading inputs. A dependent sample
  or a step value needed in both roles keeps the per-hit schedule.
* [Array arm folding](src/metal/ir/array.rs) relies on a
  [proof for each pair of layers](src/metal/ir/array/proof.rs) that matching
  layer bits imply matching blend results. Equal outer layers tell us
  nothing about the middle layer.
  Each proof caches successful lane pairs by remaining depth so repeated
  inputs to a dot product share work. Near and far blends can share guards
  when only their corresponding combine reads each result. If fusion fails,
  each group remains eligible for an independent fold. A layer computed
  by an earlier arm keeps its serial guard after that computation.
  [Texel reuse](src/metal/ir/texture.rs) then checks independent explicit
  mip reads. A different sampler, texture, position, mip level or texel
  offset prevents reuse.
* Keep barriers, atomics, mutable reads and implicit derivatives in their
  original execution scopes unless the pass can prove the move safe.
  The volume layout checks access modes, every coordinate and nested
  control flow before it recommends a different physical group size.
* Test both a positive case and a near miss through [`translate`](src/tests.rs).
  Then [replay the same bytecode](../../shaders/README.md#fxc-and-replay)
  and check reflection, stage linking and GPU readback. The
  [array fixtures](../../shaders/src/gpu/bytecode/array.rs) exercise
  both code shape and pixel values. Use [paired GPU timings](../../shaders/src/probe/timing.rs)
  to measure a speedup.
