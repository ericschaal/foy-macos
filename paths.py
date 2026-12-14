"""Shared paths for the source installation and the local converter."""
import os
from pathlib import Path


ROOT = Path(__file__).resolve().parent
NAME = "Survival Fountain of Youth"
DATA_NAME = NAME + "_Data"
WINDOWS_EXE = NAME + ".exe"
APP_NAME = NAME + ".app"
STEAM_ID = "1967630"
STEAM_BUILD = "26728037"


def get_game(source=None):
    """Resolve a Windows install directory or the executable inside it."""
    location = Path(source if source is not None else os.environ.get("FOY_GAME_DIR", ROOT / "game"))
    location = location.expanduser().resolve()
    if location.name.casefold() in (WINDOWS_EXE.casefold(), DATA_NAME.casefold()):
        return location.parent
    return location
