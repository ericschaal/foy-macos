"""Compile one stripped D3D program with its Unity layout and return its Metal ABI."""
from dataclasses import dataclass
from functools import lru_cache
import hashlib
import json
from pathlib import Path
import struct
import subprocess

from dxbc_rdef import add_rdef
from metal_check import BUILD
import translation_cache

FLAGS = '0x1020081'
H2M = BUILD / 'bin/h2m'
CACHE = BUILD / 'cache/graphics'


@dataclass(frozen=True)
class Program:
    source: bytes
    bindings: dict
    point_size: bool


@lru_cache(maxsize=1)
def converter_identity():
    """The executable includes the exact HLSLcc backend used for this run."""
    h = hashlib.sha256(FLAGS.encode())
    tools = Path(__file__).parent
    for file in (H2M, Path(__file__), tools / 'dxbc_rdef.py', tools / 'compute_shader/rdef.py'):
        h.update(file.read_bytes())
    return h.digest()


def bytecode(sub):
    start = sub.find(b'DXBC')
    if start < 0 or len(sub) < start + 32:
        raise ValueError('Missing DXBC in subprogram')
    size, = struct.unpack_from('<I', sub, start + 24)
    if size < 32 or start + size > len(sub):
        raise ValueError('Invalid DXBC length')
    return sub[start:start+size]


def unpack(data):
    header, separator, source = data.partition(b'\n')
    if not separator or b'xlatMtlMain' not in source:
        raise ValueError('Invalid Metal compiler output')
    reflection = json.loads(header)
    if not isinstance(reflection, dict) or type(reflection.get('point_size')) is not bool:
        raise ValueError('Missing Metal point-size reflection')
    bindings = {}
    for kind, reg, metal in reflection['bindings']:
        if kind not in range(5) or not 0 <= reg < 128 or not 0 <= metal < 128:
            raise ValueError('Invalid Metal reflection record')
        if (kind, reg) in bindings:
            raise ValueError('Duplicate Metal resource binding')
        bindings[kind, reg] = metal
    return Program(source, bindings, reflection['point_size'])


def reflect(dx, moves, samplers):
    """Prepare the exact bytecode the Metal translator consumes."""
    minimum = {}
    for slot, old_reg, lane, new_reg in moves:
        minimum[slot] = max(minimum.get(slot, 0), new_reg + 1)
    return add_rdef(dx, minimum, inline_samplers=samplers)


def compile_program(sub, relocations=(), inline_samplers=()):
    dx = bytecode(sub)
    moves = sorted(relocations)
    samplers = sorted(inline_samplers)
    args = [':'.join(map(str, move)) for move in moves]
    options = json.dumps([moves, samplers], separators=(',', ':')).encode()
    key = hashlib.sha256(converter_identity() + options + b'\0' + dx).hexdigest()
    path = CACHE / key[:2] / key
    record = translation_cache.read(path)
    if record is not None:
        return unpack(record)
    reflected = reflect(dx, moves, samplers)
    result = subprocess.run([H2M, '-', FLAGS, '--bindings', *args], input=reflected,
                            capture_output=True, timeout=60)
    if result.returncode:
        reason = result.stderr.decode(errors='replace')[:1000]
        raise ValueError(f'HLSLcc failed for {key} with layout {moves}: {reason}')
    program = unpack(result.stdout)
    if any((4, slot) in program.bindings for slot, _ in samplers):
        raise ValueError('HLSLcc emitted a runtime binding for an inline sampler')
    translation_cache.write(path, result.stdout)
    return program
