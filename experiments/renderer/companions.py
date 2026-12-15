"""Keep a viewer scene and Unity's implicit sharedassetsN.assets preload together."""
from collections.abc import Iterable
import gc
import json
from pathlib import Path
import re

import UnityPy


def _shared(index):
    return f"sharedassets{index}.assets"


def _same_payload(original, saved):
    if original.data is not None:  # e.g. viewer settings registered before retarget()
        return original.data == saved.get_raw_data()
    if original.byte_size != saved.byte_size:
        return False
    # Some single objects exceed 200 MB. Compare in blocks without materializing
    # both payloads or seeking back to the start of the file between objects.
    original.reset()
    saved.reset()
    remaining = original.byte_size
    while remaining:
        count = min(remaining, 1024 * 1024)
        block = original.reader.read(count)
        if len(block) != count or block != saved.reader.read(count):
            return False
        remaining -= count
    return True


class Companions:
    """Permute serialized filenames without renumbering PPtrs or resource streams.

    Unity loads all objects in sharedassetsN.assets for build index N, in
    addition to resolving the external references in the level. Moving the
    level alone can pull the original scene's entire UI into an island.
    """

    def __init__(self, source: Path, islands: Iterable[int]):
        indices = tuple(islands)
        if (not indices or any(type(i) is not int or i < 0 for i in indices)
                or len(set(indices)) != len(indices)):
            raise ValueError("Expected distinct nonnegative scene indices")
        self.islands = indices
        self._levels = {f"level{old}": f"level{new}" for new, old in enumerate(indices)}
        # Move the selected companions first. Existing occupants still have
        # callers, so assign them the slots vacated by those moves.
        moves = {_shared(old): _shared(new) for new, old in enumerate(indices)}
        displaced = set(moves.values()) - moves.keys()
        vacant = moves.keys() - set(moves.values())
        moves.update(zip(sorted(displaced), sorted(vacant), strict=True))
        for name in moves:
            if not (source / name).is_file():
                raise FileNotFoundError(source / name)
        self._moves = {old: new for old, new in moves.items() if old != new}

    def retarget(self, serialized_file) -> int:
        """Apply once, after any fixture registrations that need original filenames."""
        count = 0
        for ref in serialized_file.externals:
            replacement = self._moves.get(ref.path.casefold())
            if replacement is not None:
                ref.path = replacement
                count += 1
        return count

    def _scene_name(self, path, dest_name):
        # extract() saves each standalone fixture as level0 next to its manifest.
        manifest = path.with_name("scene.json")
        name = json.loads(manifest.read_bytes())["source"] if manifest.is_file() else path.name
        expected = self._levels.get(name)
        if expected is None or (dest_name is not None and dest_name != expected):
            raise ValueError(f"Unexpected scene {name} for {dest_name}")
        return expected

    @staticmethod
    def verify(serialized_file, saved_path: Path):
        """Compare every object and ordered external against the intended in-memory file."""
        result = UnityPy.load(str(saved_path)).file
        if result.externals != serialized_file.externals:
            raise ValueError(f"Changed external table in {saved_path.name}")
        if result.objects.keys() != serialized_file.objects.keys():
            raise ValueError(f"Changed object IDs in {saved_path.name}")
        for pid, obj in serialized_file.objects.items():
            saved = result.objects[pid]
            if (obj.class_id != saved.class_id or obj.type_id != saved.type_id
                    or not _same_payload(obj, saved)):
                raise ValueError(f"Changed serialized object in {saved_path.name} at {pid}")

    def copy(self, source_path: Path, dest_directory: Path, copy_file, dest_name=None) -> int:
        """Copy a viewer input and optionally check the requested destination level."""
        name = source_path.name
        if re.fullmatch(r"level[0-9]+", name):
            name = self._scene_name(source_path, dest_name)
        elif dest_name is not None:
            raise ValueError("Only a level can override its destination filename")
        elif source_path.suffix == ".assets":
            name = self._moves.get(name.casefold(), name)
        elif source_path.suffix not in (".resS", ".resource"):
            raise ValueError(f"Unexpected viewer input {name}")
        dest = dest_directory / name
        if dest.exists() or dest.is_symlink():
            raise FileExistsError(dest)
        # Stream paths live in the object payloads. Renaming the serialized
        # file must leave those explicit filenames intact.
        if source_path.suffix in (".resS", ".resource"):
            copy_file(source_path, dest)
            return 0
        file = UnityPy.load(str(source_path)).file
        changes = self.retarget(file)
        if changes:
            with dest.open("xb") as output:
                output.write(file.save())
            self.verify(file, dest)
        else:
            copy_file(source_path, dest)
        # UnityPy readers and objects own each other. Free both sets before
        # processing another island with hundreds of thousands of components.
        del file
        gc.collect()
        return changes
