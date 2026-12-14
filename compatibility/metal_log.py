"""Apple Metal validation options and account-free diagnostic counts."""
from collections import Counter
import re


ENVIRONMENT = {
    "MTL_DEBUG_LAYER": "1",
    "MTL_DEBUG_LAYER_ERROR_MODE": "nslog",
    "MTL_SHADER_VALIDATION": "1",
    "MTL_SHADER_VALIDATION_REPORT_TO_STDERR": "1",
    "MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING": "1",
}

ENABLED = re.compile(r"\bmetal (api|gpu) validation enabled\s*$")
MISSING = re.compile(r"\bmissing (?:sampler|texture|buffer|acceleration structure) binding at index\b")
ERROR = re.compile(r"\b(?:draw|dispatch|blit) errors validation\b|\bshader validation (?:error|fault)|"
                   r"\b(?:vertex|fragment|compute|kernel) function\(.*?\).*?"
                   r"(?:invalid|missing|failed|out.of.bounds|unbound|not bound)")


class Validation:
    def __init__(self):
        self.layers = set()
        self.counts = Counter()

    def receive(self, line):
        """Recognize only diagnostics, without retaining paths, addresses or labels."""
        line = line.lower()
        layer = ENABLED.search(line)
        if layer:
            self.layers.add(layer[1])
        elif MISSING.search(line):
            self.counts["missing_metal_bindings"] += 1
        elif "invalid metal usage:" in line:
            if "inf or nan detected in interpolant" in line:
                self.counts["nonfinite_interpolants"] += 1
            elif "invalid store" in line or "invalid load" in line:
                self.counts["invalid_memory_accesses"] += 1
            else:
                self.counts["metal_usage_errors"] += 1
        elif ERROR.search(line):
            self.counts["metal_validation_errors"] += 1
        else:
            return False
        return True

    def active(self):
        return self.layers == {"api", "gpu"}

    @classmethod
    def report(cls, directory):
        validation = cls()
        for name in ("Player.log", "console.log"):
            path = directory / name
            if path.exists():
                with path.open(errors="replace") as stream:
                    for line in stream:
                        validation.receive(line)
        return dict(active=validation.active(), diagnostics=dict(validation.counts),
                    ok=validation.active() and not validation.counts)
