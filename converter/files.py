"""Install a file or directory without replacing a concurrently created destination."""
import ctypes
import os
import sys


def move_exclusive(source, destination):
    if sys.platform == "darwin":
        # macOS stdio.h RENAME_EXCL. Works for bundles and ordinary files and
        # does not need hard links on the volume holding the converted app.
        rename = ctypes.CDLL(None, use_errno=True).renamex_np
        rename.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint]
        rename.restype = ctypes.c_int
        if rename(os.fsencode(source), os.fsencode(destination), 0x4):
            number = ctypes.get_errno()
            raise OSError(number, os.strerror(number), destination)
    else:
        # Portable source tests run under the same advisory directory lock.
        if os.path.lexists(destination):
            raise FileExistsError(destination)
        os.rename(source, destination)
