"""Compare known FOY Unity messages without copying the contents of a player log."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re


# Preserve the spelling emitted by the supported Windows game.
MESSAGES = {
    "join_callback": "OnJoinRoomFailed",
    "join_error": "Failed to join room",
    "early_adapter": "Access to GameManagerAdapter before Init",
    "placement": "Can't find position for player placement",
    "early_level": "Access to game level instance before invoke Init",
    "no_interpolation": "No interpolation",
    "missing_body": "No rigidbody",
    "ocean": "Failed to retreive ocean collison data",
    "missing_controller": "SceneInstance: PlayerController not specified",
    "empty_entity": "Empty EntityName",
}


def log_counts(lines):
    """Return only fixed labels, counts and version hints, never arbitrary strings."""
    messages = {k: v.lower() for k, v in MESSAGES.items()}
    messages["host_fallback"] = "host rejoin failed"
    counts = Counter()
    flags = {k: False for k in ("unity_2022_3_7f1", "coop_1842", "direct3d", "metal")}
    missing = []
    for line in lines:
        line = line.lower()
        flags["unity_2022_3_7f1"] |= "initialize engine version: 2022.3.7f1" in line
        flags["coop_1842"] |= bool(re.search(r"\bcoop_1842\b", line))
        flags["direct3d"] |= bool(re.search(r"^\s*(?:version:\s*)?direct3d\b", line))
        flags["metal"] |= "metal device" in line or "metal renderer" in line
        for key, message in messages.items():
            if message not in line:
                continue
            if key != "host_fallback":
                counts[key] += 1
            if (key in ("join_callback", "join_error", "host_fallback")
                    and re.search(r"\b32758\b", line) and "game does not exist" in line):
                if key not in missing:
                    missing.append(key)
            break
    return dict(**flags, matches=dict(counts), room_missing=missing)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path, help="Local Unity Player.log or Player-prev.log")
    args = parser.parse_args(argv)
    if not args.log.is_file():
        parser.error("Choose an existing player log")
    with args.log.open(encoding="utf-8-sig", errors="replace") as stream:
        result = log_counts(stream)
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
