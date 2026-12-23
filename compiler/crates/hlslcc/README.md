# Rust HLSLcc

[`translate(bytes)`](src/lib.rs) accepts one SM4/5 DXBC stage and returns a
`Shader` containing Metal source and the layout needed to use it. It also
accepts stripped bytecode. The [binding contract](../../shaders/README.md#calling-the-rust-compiler)
covers buffer lengths, texture slots and the stage interface.

The compiler emits MSL directly. HLSL source compilation, shader selection,
pipeline linking and Metal execution live in the [shader library](../../shaders/).
[`translate_unity_graphics`](src/lib.rs) uses a separate [Unity stage
interface](src/graphics/unity.rs) over the same typed operations. It packs
vertex attributes in declaration order, splits shared register lanes by
semantic and applies constant relocations before swizzling. The player
also needs inline samplers, color target remapping and the point-size bit.
Unity vertex shaders use Metal `fma` for DXBC `mad` so their depth rounds
like the built-in passes drawing the same geometry. Separate multiply and
add instructions stay separate.
The [layout planner](../unity/src/layout.rs) recognizes Unity's flexible
two-element declarations and records the draw buffer and stride in each
job. A dynamic read can access the current instance record within the
64 KiB constant-buffer limit. All other arrays retain their declared bounds.
[`translate_unity_compute`](src/lib.rs) preserves Unity's dispatch size.
The [compute adapter](../unity/src/compute/layout.rs) uses the original
constant offsets, sampler associations and resource names.
The [hybrid converter](../cli/src/translation.rs) uses the C++ worker for
device buffers, since Unity does not bind the standalone view-length array.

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
Labels sharing a switch body become one condition in the plan. A label
after executable code without a terminating break or return still fails.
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
  word. Device buffer sizes still come from the bound view.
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
  both code shape and pixel values. Use [paired GPU timings](../../shaders/src/gpu/timing.rs)
  to measure a speedup.
