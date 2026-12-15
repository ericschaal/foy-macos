"""Store one complete translation bound to its compiler and input key."""
from hashlib import sha256

from metal_check import atomic_write


def _checksum(path, payload):
    digest = sha256(bytes.fromhex(path.name))
    digest.update(payload)
    return digest.digest()


def read(path):
    try:
        record = path.read_bytes()
    except FileNotFoundError:
        return None
    data = record[32:]
    if data and _checksum(path, data) == record[:32]:
        return data
    return None


def write(path, data):
    atomic_write(path, _checksum(path, data) + data)
