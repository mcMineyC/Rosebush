"""Makes QR codes of up to 106 bytes as PNG files: versions 1 to 5 with error correction L, which need only one block."""

import struct
import zlib

SIZES = [(19, 7), (34, 10), (55, 15), (80, 20), (108, 26)]
"""Bytes for data and for error correction, by version."""
QUIET = 4
"""The white edge, in modules."""


def _product(a, b):
    """In the field of 256 elements that QR codes use."""
    result = 0
    while b:
        if b & 1:
            result ^= a
        a = a << 1 ^ (0x11D if a & 0x80 else 0)
        b >>= 1
    return result


def _correction(data, length):
    divisor, root = [1], 1
    for _ in range(length):
        divisor = [a ^ _product(b, root) for a, b in zip(divisor + [0], [0] + divisor)]
        root = _product(root, 2)
    rest = list(data) + [0] * length
    for at in range(len(data)):
        factor = rest[at]
        for place, value in enumerate(divisor):
            rest[at + place] ^= _product(value, factor)
    return rest[len(data):]


def _codewords(content, room, correction):
    bits = f"0100{len(content):08b}" + "".join(f"{byte:08b}" for byte in content)
    bits += "0" * min(4, room * 8 - len(bits))
    bits += "0" * (-len(bits) % 8)
    data = [int(bits[at:at + 8], 2) for at in range(0, len(bits), 8)]
    data += [0xEC if at % 2 == 0 else 0x11 for at in range(room - len(data))]
    return data + _correction(data, correction)


def modules(text):
    """Rows of booleans, where `True` is dark."""
    content = text.encode()
    version = next((number for number, (room, _) in enumerate(SIZES, 1) if len(content) + 2 <= room), None)
    if not version:
        raise ValueError("Too long for a QR code")
    side = 17 + 4 * version
    grid = [[None] * side for _ in range(side)]

    def square(middle_x, middle_y, radius, light):
        for y in range(max(0, middle_y - radius), min(side, middle_y + radius + 1)):
            for x in range(max(0, middle_x - radius), min(side, middle_x + radius + 1)):
                grid[y][x] = max(abs(x - middle_x), abs(y - middle_y)) not in light

    for x, y in ((3, 3), (side - 4, 3), (3, side - 4)):
        square(x, y, 4, (2, 4))
    if version > 1:
        square(side - 7, side - 7, 2, (1,))
    for at in range(8, side - 8):
        grid[6][at] = grid[at][6] = at % 2 == 0

    # Error correction L (01) and mask 0, with their own error correction.
    form = 0b01000 << 10
    for bit in range(14, 9, -1):
        if form >> bit & 1:
            form ^= 0b10100110111 << bit - 10
    form = (0b01000 << 10 | form) ^ 0b101010000010010
    around = [(8, y) for y in (0, 1, 2, 3, 4, 5, 7, 8)] + [(x, 8) for x in (7, 5, 4, 3, 2, 1, 0)]
    beside = [(side - 1 - at, 8) for at in range(8)] + [(8, side - 7 + at) for at in range(7)]
    for places in (around, beside):
        for bit, (x, y) in enumerate(places):
            grid[y][x] = bool(form >> bit & 1)
    grid[side - 8][8] = True

    bits = iter("".join(f"{word:08b}" for word in _codewords(content, *SIZES[version - 1])))
    upwards = True
    for right in [*range(side - 1, 6, -2), 5, 3, 1]:
        for y in range(side - 1, -1, -1) if upwards else range(side):
            for x in (right, right - 1):
                if grid[y][x] is None:
                    grid[y][x] = (next(bits, "0") == "1") != ((x + y) % 2 == 0)
        upwards = not upwards
    return grid


def png(text, scale=8):
    grid = modules(text)
    side = (len(grid) + 2 * QUIET) * scale
    blank = b"\0" + b"\xff" * side
    edge = b"\xff" * (QUIET * scale)
    rows = [blank] * (QUIET * scale)
    for line in grid:
        rows += [b"\0" + edge + b"".join((b"\0" if dark else b"\xff") * scale for dark in line) + edge] * scale
    rows += [blank] * (QUIET * scale)

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", side, side, 8, 0, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(b"".join(rows))) + chunk(b"IEND", b"")
