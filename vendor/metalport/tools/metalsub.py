import struct, hashlib, os
S = os.path.dirname(os.path.abspath(__file__))
# Unity 2022 Metal header word 9 uses an inverted point-size flag.
# GpuProgramMetal::HasPointSizeOutput returns true when bit zero is clear.
NO_POINT_SIZE = 1
INSTANCING = 2


def prefix(msl, *, point_size):
    flag = 0x24
    if not point_size:
        flag |= NO_POINT_SIZE
    if b'instance_id' in msl or b'mtl_InstanceID' in msl:
        flag |= INSTANCING
    return struct.pack('<12I', 0xf00dcafe, 48, 7, 60, 0, 0, 0, 0, 0, flag, 0xffffffff, 0)
VS_TYPES = {15, 16}; PS_TYPES = {17, 18}          # DX11 VS/PS SM4/SM5 (UnityPy numbering)
METAL = {'VS': 23, 'PS': 24}

# Keep Unity's entry string at its original 12 bytes, including the NUL.
# Give Apple's shader diagnostics a stable symbol even when the Unity
# pipeline label is absent. The MSL preprocessor consumes the definition
# before compiling the function, with no change to the shader operations.
ENTRY = b'xlatMtlMain'
DEFINE = b'#define ' + ENTRY + b' '


def named_source(msl, vertex):
    if msl.count(ENTRY + b'(') != 1 or msl.startswith(DEFINE):
        raise ValueError('Expected a single unnamed graphics source')
    name = (b'v' if vertex else b'f') + hashlib.sha256(msl).hexdigest()[:10].encode('ascii')
    return DEFINE + name + b'\n' + msl


def entry_name(msl, vertex):
    if not msl.startswith(DEFINE):
        return ENTRY
    header, _, source = msl.partition(b'\n')
    if named_source(source, vertex) != msl:
        raise ValueError('Incorrect Metal symbol, stage or source digest')
    return header[len(DEFINE):]


def split(sp):
    """Parse a program sub-blob -> (type, header_bytes_before_size, data, tail_ints)."""
    ver, ty = struct.unpack_from('<II', sp, 0)
    p = 24; nk = struct.unpack_from('<I', sp, p)[0]; p += 4
    for _ in range(nk):
        l = struct.unpack_from('<I', sp, p)[0]; p += 4 + l; p += -p % 4
    if 201806140 <= ver < 202012090:        # Unity 2019.1-2020.1 blobs carry a second, local-keyword list before the code
        nl = struct.unpack_from('<I', sp, p)[0]; p += 4
        for _ in range(nl):
            l = struct.unpack_from('<I', sp, p)[0]; p += 4 + l; p += -p % 4
    dl = struct.unpack_from('<I', sp, p)[0]
    data = sp[p + 4:p + 4 + dl]; e = p + 4 + dl; e += -e % 4
    return ty, sp[24:p], data, struct.unpack_from('<%dI' % ((len(sp) - e) // 4), sp, e), ver

def tail_for_metal(ty, tail):
    if ty in VS_TYPES and len(tail) >= 2:
        mask, n = tail[0], tail[1]
        pairs = [tail[2 + 2 * k] for k in range(n)]
        out = [mask, n]
        for k, ch in enumerate(pairs): out += [ch, 13 + k]
        return tuple(out) + tuple(tail[2 + 2 * n:])
    return tail

def build_metal_sub(sp, msl, *, point_size):
    ty, hdr, data, tail, ver = split(sp)
    mty = METAL['VS'] if ty in VS_TYPES else METAL['PS']
    if point_size and ty not in VS_TYPES:
        raise ValueError("Point size requires a vertex program")
    entry = entry_name(msl, ty in VS_TYPES)
    body = prefix(msl, point_size=point_size) + entry + b'\0' + msl + b'\0'
    out = struct.pack('<II4I', ver, mty, 0, 0, 0, 0) + hdr + struct.pack('<I', len(body)) + body
    out += b'\0' * (-len(out) % 4)
    return out + struct.pack('<%dI' % len(tail_for_metal(ty, tail)), *tail_for_metal(ty, tail))

def dxbc_hash(sp):
    i = sp.find(b'DXBC'); dx = sp[i:i + struct.unpack_from('<I', sp, i + 24)[0]]
    return hashlib.sha1(dx).hexdigest()[:16]
