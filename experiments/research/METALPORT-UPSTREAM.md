# MetalPort upstream comparison

Compared on 16 December 2026 using FOY converter `173f213`, Steam build
26728037 (Unity 2022.3.7f1, Mono), an Apple M5 Pro and Xcode 26.6.

**Contribute the independent fixes upstream. Give the new compiler its own
typed plan and verification interface.** The original FOY converter served as
the reference for equivalence and local play. Supporting another title still
requires a real compatibility check.

## What we imported

[MetalPort 0.7.0](https://github.com/zeriaxdev/metalport/tree/b1c006bd5b59985a47bb9a93dc695355236e9b2b)
was still the tip of `main` when checked. All 23 files in our initial import
matched the corresponding blobs among its 104 tracked files. We imported
shader tools, tests and notices. Our CLI and app assembly have separate histories.

| Area | Baseline | Local difference at `173f213` |
| --- | --- | --- |
| MetalPort tools | `2912079:vendor/metalport/tools` | 18 changed paths, +1,438 / −462. Shared layout planning, reflection, variant handling, caching and validation. |
| MetalPort tests | `2912079:vendor/metalport/tests` | 15 changed paths, +1,694 / −22. Includes synthetic shader and GPU readback cases. |
| Unity HLSLcc | [`3ea1fcd`](https://github.com/Unity-Technologies/HLSLcc/tree/3ea1fcd6bd0ac445bc078de0bf32f0950188577b) with MetalPort's four distinct patches | Applying that union without fuzz reproduced `0c0fa30:vendor/hlslcc`. Six paths differ after that point, +267 / −7. Count only those later edits as local work. |

To repeat the line comparison from this repository, run the following.

```sh
git diff --stat 2912079 173f213 -- vendor/metalport/tools
git diff --stat 2912079 173f213 -- vendor/metalport/tests
git diff --stat 0c0fa30 173f213 -- vendor/hlslcc
```

## Two independent upstream candidates

1. **Recover compute counters.** Restore missing structured UAV counter
   information from DXBC declarations and allocation or consumption instructions.
   Require a matching Unity output binding. The isolated change from `6048021`
   has eight synthetic tests and leaves unrelated constant-buffer work out.
   It fits the [upstream roadmap](https://github.com/zeriaxdev/metalport/blob/b1c006bd5b59985a47bb9a93dc695355236e9b2b/docs/ROADMAP.md)
   for incorrect resource bindings.
2. **Preserve shader blockers in `metalport check`.** The inspector found
   two issues while the final CLI verdict said candidate. Report the count in
   the final text and JSON. Treat missing coverage as unknown. Three tests
   cover precedence, malformed input and unchanged verdicts on clean inputs.
   A completed scan can still exit successfully. No porting checks are relaxed.

Both drafts applied independently to clean `b1c006b` and together. On the
combined tree the [upstream checks](https://github.com/zeriaxdev/metalport#contributing-and-tests)
scanned 106 tracked files and passed 57 tests under Python 3.12 with nine
skips. Enabling Metal passed 63 of 66. The other three require an optional
external game bundle. No game files are in either change.

| Local test | Stock | Counter change only |
| --- | --- | --- |
| Game compute pipelines created with Metal 2.3 | 120 / 126 | 126 / 126 |
| Counter bindings | 0 | 10 across exactly the six failed programs |
| MSL and binding results for the other 120 | Reference | Identical |
| Graphics DXBC after rebuilding reflection | 28,819 digests | All identical |

The [standalone checker](check_metal.m) built pipelines independently.
All 51 game compute assets passed serialization and readback after the fix.
Three [visibility dispatches](check_visibility.mm) matched CPU results on
1,031 inputs each. The graphics comparison above covers rebuilt DXBC only.

The isolated counter change matched the packed MSL hashes of 82 of 126 FOY
compute records. Applying only the HLSLcc structured-access guard from
`9373900` on top matched all 126. That guard rejects impossible D3D11
indices. It does not infer a live buffer length. Validate it on a second
workload before proposing it separately.

## Why keep a separate compiler interface

* The [upstream command](https://github.com/zeriaxdev/metalport/blob/b1c006bd5b59985a47bb9a93dc695355236e9b2b/tools/metalport)
  already covers discovery, player acquisition, bundles and app packaging.
  Its scan still rejects one Unity default compute resource and one extra
  geometry stage. The FOY path verifies matching Mac default resources and
  [proves alternate passes](../../compiler/crates/unity/src/passes.rs).
  Retain those checks and the [Steam and gameplay requirements](../../RELEASE.md).
* Original DXBC alone cannot identify every output. One original program
  needed separate regular and point-draw translations. Plan across complete
  passes before deduplication. Use [compiler reflection](../../graphics/README.md#local-compiler-forks)
  to populate packed bindings. Coordinate changes to injection or parallel
  validation with [MetalPort PR 4](https://github.com/zeriaxdev/metalport/pull/4).
* A separate strict Python trial typed the reflection parser. It rejected
  three deliberate mistakes involving a slot type, an omitted field and an
  incorrect call. All 28,819 graphics digests and 126 compute sources matched
  the counter candidate. Typing can improve the existing adapters independently.
* A Rust replay used the original Python planner and C++ translator. Two runs
  with different input orders and worker counts produced identical source
  assignments and reflection digests. All 51,957 graphics destinations in
  341 objects matched the installed player's packed sources after accounting
  for the diagnostic entry symbol. There were 28,819 jobs and 25,398 distinct
  graphics sources. The verifier rejected swapped, missing and repeated
  destinations. This exercises the compiler interface, without establishing
  a performance comparison or gameplay parity.

## Native compiler follow-up

The [Rust workspace](../../compiler/README.md) replaces the replay experiment.
It reads the original Unity assets with typed records generated from a public
TypeTree package. It plans, translates, packs and verifies the shaders with
no Python dependency. The existing HLSLcc backend and two Objective-C Metal
checkers build directly from source. The [archive target](../../compiler/source.sh)
selects only the required native source files, compiler workspace and notices.
The [Rust packager](../../compiler/crates/packager/) now assembles apps
with the [FOY adapter](../../compiler/titles/foy/) providing the title recipe.

On the local Steam build, 395 shader objects in 13 files round-tripped
byte-for-byte before conversion. The Rust planner produced 28,819 graphics
jobs and 124 compute jobs. All 52,083 packed destinations matched the
corresponding player. Both the default overlay and optional shared-color
profile matched their own reference shader metadata after decompression.
An independent build from the exported tree, with an empty translation cache
and no interpreter on the search path, reproduced the same plan and sources.

The M5 Pro compiled 25,522 distinct packed programs and linked all 27,035
requested test descriptors for the shared-color profile. The sorted request
list matched the previous validator. Three particle fragment variants had
no exact vertex match. Their standalone stages compiled. The new verifier
reports them separately. These [synthetic pipeline checks](../../graphics/README.md#pipeline-linking)
do not test runtime draws or enumerate every possible frame.

Keep game fingerprints, package versions, Steam identity, preferences and
co-op requirements in the title profile. Keep the original managed gameplay
assemblies. [Unity Mono uses JIT](https://docs.unity3d.com/2022.3/Documentation/Manual/scripting-backends.html).
The ahead-of-time work here targets shaders and assets. Physical M1 testing
and Windows host and guest sessions remain separate release checks.
