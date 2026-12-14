"""Isolated test runner for CheckLayout.dll. No Steam account or Unity window is involved."""
import ctypes
import os
from pathlib import Path
import sys


def main():
    mono_path, assemblies, check, report, platform = sys.argv[1:]
    mono = ctypes.CDLL(mono_path, mode=ctypes.RTLD_GLOBAL)
    ptr, string, integer = ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int

    def function(name, result, *args):
        symbol = getattr(mono, name)
        symbol.argtypes = args
        symbol.restype = result
        return symbol

    function("mono_set_assemblies_path", None, string)(os.fsencode(assemblies))
    domain = function("mono_jit_init_version", ptr, string, string)(b"CheckLayout", b"v4.0.30319")
    if not domain:
        raise RuntimeError("Mono initialization failed")
    try:
        assembly = function("mono_domain_assembly_open", ptr, ptr, string)(
            domain, os.fsencode(Path(check).resolve()))
        if not assembly:
            raise RuntimeError("CheckLayout.dll failed to load")
        image = function("mono_assembly_get_image", ptr, ptr)(assembly)
        klass = function("mono_class_from_name", ptr, ptr, string, string)(image, b"", b"CheckLayout")

        def invoke(name):
            method = function("mono_class_get_method_from_name", ptr, ptr, string, integer)(
                klass, name.encode(), 0) if klass else None
            if not method:
                raise RuntimeError(f"CheckLayout.{name} was not found")
            exc = ptr()
            result = function("mono_runtime_invoke", ptr, ptr, ptr, ptr, ctypes.POINTER(ptr))(
                method, None, None, ctypes.byref(exc))
            if exc.value:
                cls = function("mono_object_get_class", ptr, ptr)(exc)
                reason = function("mono_class_get_name", string, ptr)(cls)
                raise RuntimeError(f"CheckLayout.{name} raised {reason.decode()}")
            if not result:
                raise RuntimeError(f"CheckLayout.{name} returned no result")
            return result

        if platform == "mac":
            code = function("mono_object_unbox", ctypes.POINTER(integer), ptr)(invoke("Run"))[0]
            if code:
                raise RuntimeError(f"CheckLayout.cs failed at check {code}")
            print("Unity Mono ARM64 packing and callback layout checks passed")
        records = function("mono_string_to_utf8", string, ptr)(invoke("Surface"))
        Path(report).write_bytes(records)
    finally:
        function("mono_jit_cleanup", None, ptr)(domain)


if __name__ == "__main__":
    main()
