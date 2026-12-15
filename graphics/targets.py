"""Prove when one Metal attachment can represent both colors of a screen pass.

This recognizes a strict subset of the local translator's output. Unknown
syntax or state must keep the original MRT path. The tag is only a shader
capability. The consumer must separately check texture identity and lifetime.
"""
import re

import inject
from compute_shader.unityblob import parse_program
from volume_blit import full_overwrite

TAG = "FOYIdenticalColorTargets"
VALUE = "float4-v1"
OUTPUT = b"""struct Mtl_FragmentOut
{
    float4 SV_Target0 [[ color(xlt_remap_o[0]) ]];
    float4 SV_Target1 [[ color(xlt_remap_o[1]) ]];
};"""
TAIL = re.compile(rb"    output\.SV_Target0 = (u_xlat[0-9]+);\n"
                  rb"    output\.SV_Target1 = \1;\n    return output;\n}\s*\Z")
UNSAFE = re.compile(rb"\b(?:if|for|switch|while|do|discard_fragment|device|threadgroup|"
                    rb"volatile|atomic_\w+|write|read_write|depth|sample_mask)\b")
DIRECTIVES = {
    b"#include <metal_stdlib>", b"#include <metal_texture>",
    b"#if !(__HAVE_FMA__)", b"#define fma(a,b,c) ((a) * (b) + (c))", b"#endif",
    b"#ifndef XLT_REMAP_O", b"#define XLT_REMAP_O {0, 1, 2, 3, 4, 5, 6, 7}",
}


def duplicate_colors(code):
    """Two complete, adjacent stores of the very same float4 local."""
    if code.count(OUTPUT) != 1 or code.count(b"SV_Target") != 4 or code.count(b"[[ color(") != 2:
        return False
    declarations, entry, shader = code.partition(b"fragment Mtl_FragmentOut xlatMtlMain(")
    if (OUTPUT not in declarations or b"//" in code or b"/*" in code or b"\\" in code
            or any(line.strip() not in DIRECTIVES and
                   not re.fullmatch(rb"#define xlatMtlMain f[0-9a-f]{10}", line)
                   for line in declarations.splitlines() if b"#" in line)):
        return False
    tail = TAIL.search(shader)
    if not entry or not tail or UNSAFE.search(shader) or shader.count(b"return") != 1:
        return False
    prefix = shader[:tail.start()]
    return (prefix.count(b"{") == 1 and b"}" not in prefix and b"#" not in prefix and
            prefix.count(b"output") == 1 and b"Mtl_FragmentOut output;" in prefix and
            b"    float4 " + tail[1] + b";\n" in prefix and
            b"\n    " + tail[1] + b" = " in prefix)


def eligible(tree, programs=None):
    """Require the proof on every pass and every selectable Metal variant."""
    shader = tree["m_ParsedForm"]
    subs = shader["m_SubShaders"]
    if (len(subs) != 1 or shader["m_FallbackName"] or shader["m_Dependencies"] or
            tree["m_Dependencies"] or tree["platforms"] != [4, 14]):
        return False
    passes = subs[0]["m_Passes"]
    if not passes or any(not full_overwrite(p) for p in passes):
        return False
    indices = set()
    for p in passes:
        stage = p["progFragment"]
        variants = [row for group in stage["m_PlayerSubPrograms"] for row in group]
        metal = [row for row in variants if row["m_GpuProgramType"] == 24]
        if (stage["m_SubPrograms"] or not metal or len(variants) != 2 * len(metal) or
                p["m_State"]["rtBlend0"] != p["m_State"]["rtBlend1"]):
            return False
        indices.update(row["m_BlobIndex"] for row in metal)
    if programs is None:
        programs, _ = inject.read_subs(tree, 1, bytes(tree["compressedBlob"]))
    for index in indices:
        program = parse_program(programs[index])
        if program["type"] != 24 or not duplicate_colors(program["code"][60:-1]):
            return False
    return True


def marked(tree):
    markers = [(k, v) for sub in tree["m_ParsedForm"]["m_SubShaders"]
               for k, v in sub["m_Tags"]["tags"] if k.casefold() == TAG.casefold()]
    if markers and markers != [(TAG, VALUE)]:
        raise ValueError("Invalid or duplicate color-target capability")
    return bool(markers)


def annotate(tree, stats):
    subs = tree["m_ParsedForm"]["m_SubShaders"]
    if any(key.casefold() == TAG.casefold() for sub in subs for key, _ in sub["m_Tags"]["tags"]):
        raise ValueError("Reserved color-target capability already present")
    if eligible(tree):
        subs[0]["m_Tags"]["tags"].append((TAG, VALUE))
        stats["identical_color_shaders"] += 1
