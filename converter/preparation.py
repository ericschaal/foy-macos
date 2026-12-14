"""Bind the startup decision to the exact converted rendering inputs."""
from hashlib import sha256
import json
import plistlib


CAPABILITY = "automatic-prewarm"
HELPER = "Helpers/FOYShaderProgress"


def build_key(manifest):
    """Use rendering inputs only. Paths, signatures and user choices are transient."""
    plan = manifest["warmup"]
    recipe = dict(version=1, build=manifest["steam_build"], unity=manifest["player"],
                  renderer=manifest["postprocessing"]["sha256"], defaults=manifest["default_resources"],
                  plan=plan["sha256"], resources=plan["shader_resources"],
                  shaders={name: row["sha256"] for name, row in manifest["graphics"]["files"].items()})
    return sha256(json.dumps(recipe, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def verify(contents, manifest, rows):
    """Check the signed player metadata and helper while supporting older conversions."""
    controls = manifest["fixes"]["controls"]
    digest = manifest["entry"].get("progress_helper_sha256")
    helper = contents / HELPER
    if CAPABILITY not in controls:
        if digest is not None or helper.exists() or helper.is_symlink():
            raise ValueError("Unexpected shader progress helper")
        return
    if (manifest["warmup"].get("format") != 2 or not isinstance(digest, str)
            or helper.parent.is_symlink() or helper.is_symlink() or not helper.is_file()
            or not helper.stat().st_mode & 0o111 or sha256(helper.read_bytes()).hexdigest() != digest):
        raise ValueError("Missing or modified shader progress helper")
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    if (type(info.get("FOYShaderWarmupRows")) is not int or info["FOYShaderWarmupRows"] != rows
            or info.get("FOYShaderWarmupKey") != build_key(manifest)):
        raise ValueError("Shader preparation metadata differs from the signed app")
