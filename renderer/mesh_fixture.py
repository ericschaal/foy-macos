"""Expose the scanned CPU consumers to the isolated test player by Unity resource keys."""
import json
from pathlib import Path


def register_mesh_checks(file, data):
    report = json.loads((Path(__file__).resolve().parents[1] / "out/manifest.json").read_bytes())["meshes"]
    externals = {ref.name.casefold(): i for i, ref in enumerate(file.externals, 1)}
    manager, = (obj for obj in file.objects.values() if obj.type.name == "ResourceManager")
    tree = manager.read_typetree()
    resources = tree["m_Container"]
    existing = {key.casefold() for key, _ in resources}
    lines = []
    for i, entry in enumerate(report["decisions"]):
        key = f"rendererchecks/mesh{i:05}"
        if key in existing:
            raise ValueError(f"Existing resource conflicts with test key {key}")
        asset = Path(entry["file"]).name.casefold()
        if asset not in externals:
            raise ValueError(f"No resource file reference for {asset}")
        role = set()
        if entry["access"] == "READ":
            role.add("read")
        for reason in entry["reasons"]:
            if reason.startswith("Cloth."):
                role.add("cloth")
            elif reason.startswith("MeshCollider."):
                role.add("collider")
            elif reason.startswith("ParticleSystem"):
                role.add("particle")
        if not role:
            raise ValueError(f"No runtime test for {entry['reasons']}")
        resources.append((key, dict(m_FileID=externals[asset], m_PathID=entry["path_id"])))
        lines.append(f"{key}\t{entry['vertices']}\t{','.join(sorted(role))}\t{int(entry['change'])}")
    # Unity permits repeated paths with distinct resource types. Keep their order.
    resources.sort(key=lambda pair: pair[0])
    manager.save_typetree(tree)
    target = data / "StreamingAssets/mesh-cases.tsv"
    target.parent.mkdir(exist_ok=True)
    target.write_text("\n".join(lines) + "\n")
