"""Rebuild Unity's stripped DXBC reflection from SHDR/SHEX declarations and counter use."""
import struct

from compute_shader.rdef import inline_sampler_name

DIM_MAP = {1: 1, 2: 2, 3: 4, 4: 6, 5: 8, 6: 9, 7: 3, 8: 5, 9: 7, 10: 10}   # SHDR resource dim -> RDEF SRV dim (2DMS != 2D array)

def chunks(dx):
    n = struct.unpack_from('<I', dx, 28)[0]
    offs = struct.unpack_from('<%dI' % n, dx, 32)
    out = []
    for o in offs:
        out.append((dx[o:o+4], dx[o+8:o+8+struct.unpack_from('<I', dx, o+4)[0]]))
    return out

_COUNTER_OPS = (0xb2, 0xb3)  # imm_atomic_alloc, imm_atomic_consume
_DCL_UAV_STRUCTURED = 0x9e
_HAS_ORDER_PRESERVING_COUNTER = 0x00800000
_BUFFER_TYPES = {0x9c: 4, 0x9d: 8, _DCL_UAV_STRUCTURED: 6, 0xa1: 7, 0xa2: 5}
_REFLECTION_OPS = frozenset((0x58, 0x59, 0x5a, *_BUFFER_TYPES, *_COUNTER_OPS))
RWSTRUCTURED_WITH_COUNTER = 11  # D3D_SIT_UAV_RWSTRUCTURED_WITH_COUNTER


def _after_token(words, pos, end):
    """Skip an opcode or operand token and its extension chain within this instruction."""
    while pos < end:
        pos += 1
        if not words[pos - 1] & 0x80000000:
            return pos
    raise ValueError('Missing or truncated DXBC token')


def _after_destination(words, pos, end):
    """Skip the destination of a counter instruction, including indexable temporaries."""
    cursor = _after_token(words, pos, end)
    token = words[pos]
    kind, dims = (token >> 12) & 0xff, (token >> 20) & 3
    if (kind, dims) not in ((0, 1), (2, 1), (3, 2), (13, 0)):  # r#, o#, x#[...], null
        raise ValueError('Invalid counter instruction destination')
    for axis in range(dims):
        mode = (token >> (22 + 3 * axis)) & 7
        if mode not in (0, 2, 3):
            raise ValueError('Unsupported counter destination index')
        if mode in (0, 3):  # immediate32 or immediate32 + relative
            cursor += 1
        if mode in (2, 3):
            index = cursor
            cursor = _after_token(words, index, end)
            if (words[index] >> 20) & 0x1f != 1:
                raise ValueError('Invalid relative register index')
            cursor += 1
    return cursor


def _uav_slot(words, pos, end):
    index = _after_token(words, pos, end)
    # SM5.0 uN is a UAV operand (type 30) with one immediate32 index.
    # Reject relative addressing instead of treating its last word as a slot.
    if (words[pos] >> 12) & 0xff != 30 or (words[pos] >> 20) & 0x1f != 1 or index + 1 != end:
        raise ValueError('Expected a direct structured UAV operand')
    return words[index]


def _reflection_ops(words):
    """Visit instruction boundaries only. Literals and custom data may resemble opcodes."""
    i = 2
    while i < len(words):
        t = words[i]
        op, length = t & 0x7ff, (t >> 24) & 0x7f
        if op == 0x35:  # Custom data stores the full block length in its second word.
            if i + 1 >= len(words) or not 2 <= words[i + 1] <= len(words) - i:
                raise ValueError('Invalid DXBC custom-data length')
            i += words[i + 1]
            continue
        end = i + length
        if not length or end > len(words):
            raise ValueError(f'Invalid DXBC instruction length at word {i}')
        if op in _REFLECTION_OPS:
            yield op, t, _after_token(words, i, end), end
        i = end


def parse_decls(shdr):
    if len(shdr) < 8 or len(shdr) % 4:
        raise ValueError('Malformed DXBC shader token stream')
    words = struct.unpack('<%dI' % (len(shdr)//4), shdr)
    if words[1] != len(words):
        raise ValueError('DXBC shader length mismatch')
    major, minor = (words[0] >> 4) & 0xf, words[0] & 0xf
    cbs, texs, samps, buffers = {}, {}, {}, []
    counters, uavs = set(), {}
    for op, token, operand, end in _reflection_ops(words):
        if op in _COUNTER_OPS:
            source = _after_destination(words, operand, end)
            counters.add(_uav_slot(words, source, end))
            continue
        index = _after_token(words, operand, end)
        if index + (1 if op in (0x5a, 0x9d, 0xa1) else 2) > end:
            raise ValueError(f'Truncated DXBC declaration at word {operand}')
        r = words[index]
        if op == 0x59:
            cbs[r] = words[index + 1]
        elif op == 0x58:
            texs[r] = ((token >> 11) & 0x1f, words[end - 1] & 0xf)
        elif op == 0x5a:
            samps[r] = (token >> 11) & 0xf
        else:
            if op == _DCL_UAV_STRUCTURED:
                r = _uav_slot(words, operand, end - 1)  # Last word is the stride.
                if token & _HAS_ORDER_PRESERVING_COUNTER:
                    counters.add(r)
            uav = op in (0x9c, 0x9d, _DCL_UAV_STRUCTURED)
            if uav:
                if r in uavs:
                    raise ValueError(f'Duplicate UAV declaration u{r}')
                uavs[r] = len(buffers)
            ret = words[end - 1] & 0xf if op == 0x9c else 6
            dim = DIM_MAP.get((token >> 11) & 0x1f) if op == 0x9c else 1
            if dim is None:
                raise ValueError(f'Invalid typed UAV dimension for u{r}')
            name = f'uav{r}' if uav else f'buf{r}'
            buffers.append((name, _BUFFER_TYPES[op], ret, dim, 0, r, 1, 0))
    # Append/consume shaders can omit the order-preserving declaration flag.
    # Match the UAV namespace only, even when tN and uN share the same index.
    for slot in counters:
        index = uavs.get(slot)
        if index is None or buffers[index][1] != _BUFFER_TYPES[_DCL_UAV_STRUCTURED]:
            raise ValueError(f'Counter u{slot} has no structured UAV declaration')
        row = buffers[index]
        buffers[index] = (row[0], RWSTRUCTURED_WITH_COUNTER, *row[2:])
    return major, minor, cbs, texs, samps, buffers

def sampler_name(register, state):
    """Recover a unique Unity inline sampler name for HLSLcc's Metal emitter."""
    if type(register) is not int or not 0 <= register < 16:
        raise ValueError(f'Invalid sampler register {register}')
    # Unity's packed InlineSamplerType has two bits each for filter and
    # U/V/W addressing, then comparison and anisotropic filtering. Reject
    # modes the Metal constexpr emitter cannot reproduce exactly.
    if type(state) is not int or not 0 <= state < 512 or state & 3 == 3:
        raise ValueError(f'Unsupported inline sampler state {state}')
    if any((state >> shift) & 3 == 3 for shift in (2, 4, 6)):
        raise ValueError('MirrorOnce has no equivalent Metal constexpr address mode')
    return f'{inline_sampler_name(state)}_s{register}'


def build_rdef(major, minor, cbs, texs, samps, buffers, *, inline_samplers=()):
    strs = bytearray(); soff = {}
    def S(s):
        if s not in soff:
            soff[s] = len(strs); strs.extend(s.encode() + b'\0')
        return soff[s]
    sm5 = major >= 5
    ress = []   # (name, type, ret, dim, samples, bind, count, flags)
    for r, n in sorted(cbs.items()):   ress.append((f'cb{r}', 0, 0, 0, 0, r, 1, 0))
    for r, (d, ret) in sorted(texs.items()):  ress.append((f'tex{r}', 2, ret, DIM_MAP.get(d, 4), 0xffffffff, r, 1, 0x0c))
    names = {}
    for r, state in inline_samplers:
        if r not in samps or r in names:
            raise ValueError(f'Missing or duplicate inline sampler s{r}')
        names[r] = sampler_name(r, state)
        if bool(state & 256) != (samps[r] == 1):
            raise ValueError(f'Inconsistent comparison sampler s{r}')
    for r in sorted(samps):
        ress.append((names.get(r, f'sampler_s{r}'), 3, 0, 0, 0, r, 1, 0))
    ress.extend(buffers)
    nvar = 10 if sm5 else 6
    hdr = 28
    res_off = hdr; res_sz = 8 * 4 * len(ress)
    cb_off = res_off + res_sz; cb_sz = 24 * len(cbs)
    var_off = cb_off + cb_sz; var_sz = nvar * 4 * len(cbs)
    typ_off = var_off + var_sz; typ_sz = (4 * 4 if sm5 else 4 * 4) * len(cbs)  # type desc = 4 dwords
    str_off = typ_off + typ_sz
    # strings first (need offsets) -> build with placeholder base then shift
    body = bytearray(); base = str_off
    creator = S('rdef')
    res_b = bytearray(); cb_b = bytearray(); var_b = bytearray(); typ_b = bytearray()
    for (n, t, rt, dm, ns, bp, bc, fl) in ress:
        res_b += struct.pack('<8I', base + S(n), t, rt, dm, ns, bp, bc, fl)
    for k, (r, n) in enumerate(sorted(cbs.items())):
        vo = var_off + k * nvar * 4; to = typ_off + k * 16
        cb_b += struct.pack('<6I', base + S(f'cb{r}'), 1, vo, n * 16, 0, 0)
        v = [base + S(f'cb{r}_data'), 0, n * 16, 2, to, 0]
        if sm5: v += [0xffffffff, 0, 0xffffffff, 0]
        var_b += struct.pack('<%dI' % nvar, *v)
        typ_b += struct.pack('<HHHHHH', 1, 3, 1, 4, n, 0) + struct.pack('<I', 0) + struct.pack('<I', 0)
        # (class vector, type float, 1 row, 4 cols, n elements, 0 members) + memberOffset + pad
    # fix: type desc is class/type, rows/cols, elements/members, memberOffset => 4 dwords
    typ_b = bytearray()
    for k, (r, n) in enumerate(sorted(cbs.items())):
        typ_b += struct.pack('<6HI', 1, 3, 1, 4, n, 0, 0)
    head = struct.pack('<7I', len(cbs), cb_off, len(ress), res_off, (major << 8) | minor, 0, base + creator)
    data = head + bytes(res_b) + bytes(cb_b) + bytes(var_b) + bytes(typ_b)
    assert len(data) == str_off, (len(data), str_off)
    data += bytes(strs); data += b'\0' * (-len(data) % 4)
    return data

def add_rdef(dx, min_registers=None, *, inline_samplers=()):
    """Rebuild reflection with register relocations and Unity inline sampler states."""
    if min_registers is not None and not isinstance(min_registers, dict):
        raise ValueError('min_registers must map constant-buffer slots to register counts')
    ch = chunks(dx)
    if any(f == b'RDEF' for f, _ in ch):
        if min_registers or inline_samplers:
            raise ValueError('Cannot expand an existing RDEF chunk')
        return dx
    shdr = next(d for f, d in ch if f in (b'SHDR', b'SHEX'))
    decls = parse_decls(shdr)
    cbs = decls[2]
    for slot, minimum in (min_registers or {}).items():
        if type(slot) is not int or slot not in cbs:
            raise ValueError(f'Missing constant buffer cb{slot}')
        if type(minimum) is not int or not 0 <= minimum <= 4096 or cbs[slot] > 4096:
            raise ValueError(f'Invalid cb{slot} size, expected at most 4096 registers')
        cbs[slot] = max(minimum, cbs[slot])
    rdef = (b'RDEF', build_rdef(*decls, inline_samplers=inline_samplers))
    new = [rdef] + [(f, d) for f, d in ch]
    n = len(new); off = 32 + 4 * n; body = b''; offs = []
    for f, d in new:
        offs.append(off + len(body)); pad = b'\0' * (-len(d) % 4)
        body += f + struct.pack('<I', len(d) + len(pad)) + d + pad
    total = off + len(body)
    return b'DXBC' + dx[4:20] + struct.pack('<III', 1, total, n) + struct.pack('<%dI' % n, *offs) + body

if __name__ == '__main__':
    import sys
    dx = open(sys.argv[1], 'rb').read()
    open(sys.argv[2], 'wb').write(add_rdef(dx))
    print(parse_decls(next(d for f, d in chunks(dx) if f in (b'SHDR', b'SHEX'))))
