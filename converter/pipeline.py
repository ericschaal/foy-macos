"""Compile, validate and publish a self-contained macOS player."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from paths import APP_NAME, ROOT
import source_check
from . import environment, preparation, publish, settings


BUILD = environment.BUILD
TESTS = (
    "test_runtime", "test_source_check", "test_mac_settings", "test_maintenance", "test_assembly",
    "converter.test_settings", "converter.test_publish", "converter.test_cli", "converter.test_preparation",
    "compatibility.test_audit", "compatibility.test_mesh_access", "compatibility.test_managed_mesh",
    "compatibility.test_gpui", "diagnostics.test_lobby", "diagnostics.test_host",
    "diagnostics.test_crossplay", "diagnostics.test_errors", "diagnostics.test_flicker", "diagnostics.test_pan",
    "diagnostics.test_underwater", "diagnostics.test_hangs", "diagnostics.test_managed_symbols",
    "diagnostics.test_performance", "diagnostics.test_warm_timing", "diagnostics.test_shimmer",
    "diagnostics.test_shadow_trace", "diagnostics.test_temporal_readback", "graphics.test_warmup",
    "diagnostics.test_cascade_edge", "diagnostics.test_overrides", "input.test_build",
    "text.test_build", "postprocessing.test_build", "renderer.test_camera_fixture",
    "renderer.test_check", "renderer.test_companions", "renderer.test_daylight", "renderer.test_water",
    "renderer.test_warmup_plan",
)


def progress(message):
    print(f"[foy] {message}", file=sys.stderr, flush=True)


def output_directory(location, game=None):
    location = Path(location).expanduser().absolute()
    if location.is_symlink() or location.suffix.lower() == ".app":
        raise ValueError("Choose a real output directory that will contain the app")
    root = location.resolve()
    if (root in (ROOT, BUILD, Path.home(), Path(root.anchor)) or root.is_relative_to(ROOT / ".git")
            or any(p.lower().endswith(".app") or p.startswith(".foy-") for p in root.parts)
            or root.is_relative_to(ROOT / "game")
            or game is not None and (root.is_relative_to(game) or BUILD.resolve().is_relative_to(game))):
        raise ValueError("Keep the installation, output and converter cache separate")
    return root


def _links():
    """Require one successful result for every requested stage pair."""
    root = BUILD / "graphics"
    jobs = json.loads((root / "link-requests.json").read_bytes())
    seen = set()
    with (root / "link-report.ndjson").open() as stream:
        for line in stream:
            row = json.loads(line)
            job = row["job"]
            if (type(job) is not int or not 0 <= job < len(jobs) or job in seen
                    or row["name"] != jobs[job][0] or row["error"]):
                raise ValueError("Invalid or failed Metal pipeline result")
            seen.add(job)
    if not seen or len(seen) != len(jobs):
        raise ValueError("Incomplete Metal link results")
    return len(seen)


def _check_shader_catalog(refs, by_index):
    """Each numbered resource maps to one distinct external Unity PPtr."""
    if set(by_index) != set(range(len(refs))):
        raise ValueError("Metal warmup catalog indices are missing or out of range")
    previous = None
    for ref in refs:
        if not isinstance(ref, dict) or ref.keys() != {"m_FileID", "m_PathID"}:
            raise ValueError("Invalid Metal warmup catalog reference")
        file_id, path_id = ref["m_FileID"], ref["m_PathID"]
        if (type(file_id) is not int or not 0 < file_id < 2**31
                or type(path_id) is not int or not -2**63 <= path_id < 2**63 or not path_id
                or previous is not None and (file_id, path_id) <= previous):
            raise ValueError("Invalid, repeated or unsorted Metal warmup catalog reference")
        previous = file_id, path_id


def _warmup(directory, manifest, *, scenes):
    """Check that the signed local plan and the advertised player feature agree."""
    plan = directory / APP_NAME / "Contents/Resources/FOYWarmup.tsv"
    fixes = manifest.get("fixes", {})
    controls = fixes.get("controls", []) if isinstance(fixes, dict) else None
    if not isinstance(controls, list) or not all(isinstance(c, str) for c in controls):
        raise ValueError("Invalid Metal warmup capabilities")
    catalog = "prepare-shaders" in controls
    if (not catalog and "prewarm" not in controls and preparation.CAPABILITY not in controls
            and "warmup" not in manifest and not os.path.lexists(plan)):
        return None  # Older conversions have no plan.
    meta = manifest.get("warmup")
    if ("prewarm" not in controls or not isinstance(meta, dict) or not plan.is_file()
            or plan.is_symlink() or plan.stat().st_size > 1024 * 1024):
        raise ValueError("Missing or unexpected Metal warmup plan")
    # Earlier five-column plans had no format field, even when they had a catalog.
    indexed = "format" in meta
    if indexed and (type(meta["format"]) is not int or meta["format"] != 2 or not catalog):
        raise ValueError("Unsupported Metal warmup catalog format or capability")
    entry = manifest.get("entry")
    executable = directory / APP_NAME / "Contents/MacOS/FountainOfYouth"
    if (not isinstance(entry, dict) or entry.get("option") != "-max-async-pso-job-count"
            or entry.get("value") != "1" or not executable.is_file() or executable.is_symlink()
            or entry.get("sha256") != hashlib.sha256(executable.read_bytes()).hexdigest()):
        raise ValueError("Metal warmup requires the matching parallel player entry")
    payload = plan.read_bytes()
    rows = payload.splitlines()
    counts = meta.get("scene_rows")
    covered, total = meta.get("covered_references"), meta.get("references")
    if (meta.get("backend") != "metal-async" or any(type(meta.get(k)) is not int for k in ("bytes", "rows", "scenes"))
            or len(payload) != meta.get("bytes")
            or hashlib.sha256(payload).hexdigest() != meta.get("sha256")
            or not 0 < len(rows) <= 8192 or len(rows) != meta.get("rows")
            or not isinstance(counts, list) or len(counts) != scenes or meta.get("scenes") != scenes
            or not all(type(n) is int and 0 <= n <= len(rows) for n in counts)
            or type(covered) is not int or type(total) is not int or not 0 < covered <= total):
        raise ValueError("Metal warmup plan differs from its build manifest")
    # Check the actual requests, independently of the builder's exclusion counts.
    actual = [0] * scenes
    names = set()
    by_index = {}
    for row in rows:
        fields = row.split(b"\t")
        if len(fields) != (6 if indexed else 5):
            raise ValueError("Unexpected Metal warmup column count")
        mask, kind, name, layout, keys = fields[:5]
        if indexed:
            slot = fields[5]
            if len(slot) != 4 or not slot.isdigit() or by_index.setdefault(int(slot), name) != name:
                raise ValueError("Invalid Metal warmup catalog index or inconsistent shader name")
        if (not mask.isdigit() or not 0 < int(mask) < 1 << scenes or kind not in (b"0", b"4", b"5", b"8")
                or not name or not 0 < len(layout) <= 112 or len(layout) % 8):
            raise ValueError("Invalid Metal warmup request")
        if {b"PROCEDURAL_INSTANCING_ON", b"DOTS_INSTANCING_ON"}.intersection(keys.split()):
            raise ValueError("Unsupported instancing mode in the Metal warmup plan")
        # This player supplies the stride only for the first authored stream.
        if (any(c not in b"0123456789abcdef" for c in layout)
                or any(bytes.fromhex(layout.decode("ascii"))[3::4])):
            raise ValueError("Unsupported vertex stream in the Metal warmup plan")
        bits = int(mask)
        names.add(name)
        for i in range(scenes):
            actual[i] += (bits >> i) & 1
    if actual != counts:
        raise ValueError("Metal warmup plan has inconsistent scene coverage")
    if catalog:
        refs = meta.get("shader_resources")
        player = manifest.get("settings")
        manager = player.get("ResourceManager") if isinstance(player, dict) else None
        count = manager.get("shader_references") if isinstance(manager, dict) else None
        if (not isinstance(refs, list) or not len(names) <= len(refs) <= 8192
                or type(meta.get("shader_names")) is not int or meta["shader_names"] != len(names)
                or type(count) is not int or count != len(refs)):
            raise ValueError("Metal warmup shader catalog differs from the plan")
        if indexed:
            _check_shader_catalog(refs, by_index)
    preparation.verify(directory / APP_NAME / "Contents", manifest, len(rows))
    return dict(backend=meta["backend"], rows=len(rows), scenes=scenes, shader_names=len(names),
                covered_references=covered, references=total)


class Pipeline:
    def __init__(self, source, *, offline):
        self.source = source
        self.python, sdk = environment.prepare(offline=offline)
        self.env = dict(os.environ, FOY_GAME_DIR=str(source), PYTHON=self.python, SDKROOT=sdk,
                        FOY_OFFLINE="1" if offline else "0", PYTHONDONTWRITEBYTECODE="1",
                        PATH=str(Path(self.python).parent) + os.pathsep + os.environ.get("PATH", ""))
        self.env.pop("FOY_CHECK_DIR", None)
        self.env.pop("PYTHONPATH", None)
        self.env["RUN_METAL_TESTS"] = "1"

    def run(self, *cmd, capture=False, **env):
        return subprocess.run(cmd, env=self.env | env, cwd=ROOT, check=True, text=True,
                              stdout=subprocess.PIPE if capture else sys.stderr).stdout

    def build(self, stage, *, launcher, memory):
        for label, script in (("Unity runtime", "runtime"), ("Steamworks.NET", "steam.build"),
                              ("TextMesh Pro", "text.build"), ("Input System", "input.build"),
                              ("Post Processing", "postprocessing.build")):
            progress(label)
            self.run(self.python, "-m", script)
        progress("Compiling and validating Metal programs")
        self.run("sh", "graphics/build.sh")
        progress("Linking Metal stage pairs")
        self.run(self.python, "graphics/links.py", "--all")
        count = _links()
        self.run(self.python, "diagnostics/install.py", "--check")
        progress("Assembling and signing a private candidate")
        self.run(self.python, "assemble.py", "--stage", stage, "--memory", memory, "--fixes")
        if launcher:
            progress("Building and testing the optional Mac launcher")
            self.run(self.python, "launcher/build.py", stage)
        progress("Running offline integration tests on the candidate")
        self.run(self.python, "-m", "unittest", *TESTS, FOY_CANDIDATE_DIR=str(stage))
        return count

    def verify(self, directory, *, gpu, source):
        manifest = publish.installed(directory)
        progress("Checking the signature, Steam library, original game code and co-op data")
        try:
            check = self.run(self.python, "-m", "diagnostics.crossplay", "--game", self.source,
                             "--candidate", directory, capture=True)
        except subprocess.CalledProcessError as error:
            # The audit intentionally returns 1 for a valid report with failed checks.
            if error.returncode != 1 or not error.stdout:
                raise
            check = error.stdout
            if json.loads(check).get("ok") is not False:
                raise
        crossplay = json.loads(check)
        if crossplay.get("ok") is not True:
            raise RuntimeError(f"Co-op audit failed: {crossplay['failures']}")
        if (directory / publish.LAUNCHER).exists():
            self.run("codesign", "--verify", "--strict", "--deep", directory / publish.LAUNCHER)
        progress("Checking ARM64 compatibility" + (" and running Metal kernels" if gpu else ""))
        flags = () if gpu else ("--static",)
        evidence = BUILD / "compatibility"
        evidence.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=evidence, prefix="verification-") as work:
            root = Path(work) / "results"
            self.run("sh", "compatibility/check.sh", *flags, directory / APP_NAME, FOY_CHECK_DIR=str(root))
            audit = json.loads((root / "result.json").read_bytes())
        if audit.get("passed") is not True or audit.get("mode") != ("hardware" if gpu else "static"):
            raise RuntimeError("Compatibility report is missing or incomplete")
        if manifest.get("windows", source) != source:
            raise ValueError("The source installation differs from the verified release")
        if manifest["graphics"]["unique_msl"] != audit["assets"]["packedMSL"]["distinctSources"]:
            raise ValueError("The packed shaders do not match the compiler inventory")
        warmup = _warmup(directory, manifest, scenes=crossplay["matching_scenes"])
        return dict(format=1, source=source, crossplay=crossplay, compatibility=audit,
                    warmup=warmup,
                    manifest_sha256=hashlib.sha256((directory / publish.MANIFEST).read_bytes()).hexdigest(),
                    launcher=(directory / publish.LAUNCHER).is_dir())


def convert(game, destination, *, offline, launcher, memory, overrides):
    """Hold the build lock throughout. Defer replacing any installed file until all checks pass."""
    out = output_directory(destination, game)
    progress("Checking the Windows installation against the supported Steam build")
    source = source_check.verify(game)
    out.mkdir(parents=True, exist_ok=True)
    with settings.locked(out):
        previous = publish.installed(out, allow_empty=True)
        launch = (out / publish.LAUNCHER).exists() if launcher is None else launcher
        if memory is None:
            legacy = (previous or {}).get("settings", {}).get("QualitySettings", {})
            default = "compact" if "streamingMipmapsMemoryBudget" in legacy else "game"
            memory = (previous or {}).get("memory", default)
        legacy_settings = publish.legacy_settings(previous)
        current = settings.read(out, legacy=legacy_settings)
        policy = settings.update(current, **overrides)
        starting_files = publish._inventory(out)
        publish.ensure_idle()
    job = Pipeline(game, offline=offline)
    stage = Path(tempfile.mkdtemp(dir=out, prefix=publish.STAGE))
    try:
        count = job.build(stage, launcher=launch, memory=memory)
        settings.write(stage, policy)
        receipt = job.verify(stage, gpu=True, source=source)
        receipt["metal_pipelines"] = count
        (stage / publish.RECEIPT).write_text(json.dumps(receipt, sort_keys=True, indent=2) + "\n")
        progress("Checks passed. Installing the verified local app")
        with settings.locked(out):
            if settings.read(out, legacy=legacy_settings) != current or publish._inventory(out) != starting_files:
                raise RuntimeError("The existing output changed during conversion. It has been preserved.")
            backup = publish.promote(out, stage)
    finally:
        # Only discard our private stage. Leave any interrupted transaction recoverable.
        if not os.path.lexists(out / publish.JOURNAL) and stage.is_dir() and not stage.is_symlink():
            shutil.rmtree(stage)
    return dict(app=str(out / APP_NAME), backup=str(backup) if backup else None, launcher=launch,
                warmup=receipt.get("warmup"),
                memory=memory, fixes=policy, verified=True, metal_pipelines=count, report=str(out / publish.RECEIPT))
