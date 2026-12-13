"""Builds res/melon.ico (the application icon) from res/logo.png.

    python scripts/make_icon.py [logo.png] [melon.ico]

The logo is scaled with area averaging (premultiplied alpha) into square
frames of the sizes Windows asks for (16 to 256 px), centered with a small
transparent margin, and every frame is stored as PNG inside the .ico.
build.rs embeds the .ico into melon.exe. Standard library only.
"""

import os
import struct
import sys
import zlib

SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]


def read_png(path):
    """8-bit RGB or RGBA, non-interlaced PNG -> (width, height, RGBA bytes)."""
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("not a PNG file")
    pos, idat, header = 8, [], None
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        kind = data[pos + 4 : pos + 8]
        body = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            idat.append(body)
        elif kind == b"IEND":
            break
    w, h, depth, ctype, _, _, interlace = header
    if depth != 8 or ctype not in (2, 6) or interlace != 0:
        raise ValueError("only 8-bit RGB/RGBA non-interlaced PNG is supported")
    bpp = 4 if ctype == 6 else 3
    raw = zlib.decompress(b"".join(idat))
    stride = w * bpp
    out = bytearray()
    prev = bytearray(stride)
    i = 0
    for _ in range(h):
        f = raw[i]
        row = bytearray(raw[i + 1 : i + 1 + stride])
        i += 1 + stride
        for x in range(stride):
            a = row[x - bpp] if x >= bpp else 0
            b = prev[x]
            c = prev[x - bpp] if x >= bpp else 0
            if f == 1:
                row[x] = (row[x] + a) & 255
            elif f == 2:
                row[x] = (row[x] + b) & 255
            elif f == 3:
                row[x] = (row[x] + ((a + b) >> 1)) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                row[x] = (row[x] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        prev = row
        if bpp == 4:
            out += row
        else:
            for x in range(w):
                out += row[x * 3 : x * 3 + 3] + b"\xff"
    return w, h, bytes(out)


def write_png(w, h, rgba):
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body) & 0xFFFFFFFF)

    stride = w * 4
    raw = bytearray()
    for y in range(h):
        row = rgba[y * stride : (y + 1) * stride]
        # Sub filter: neighbouring pixels of flat-colored artwork compress well.
        sub = bytearray(stride)
        for x in range(stride):
            sub[x] = (row[x] - (row[x - 4] if x >= 4 else 0)) & 255
        raw += b"\x01" + sub
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )


def _weights(src, dst):
    """For each destination index: [(source index, weight)], weights summing to 1."""
    scale = src / dst
    out = []
    for i in range(dst):
        lo, hi = i * scale, (i + 1) * scale
        ws = []
        j = int(lo)
        while j < hi and j < src:
            ws.append((j, (min(hi, j + 1) - max(lo, j)) / scale))
            j += 1
        out.append(ws)
    return out


def resize(w, h, rgba, dw, dh):
    """Area-average downscale with premultiplied alpha -> RGBA bytes."""
    pm = []
    for i in range(0, len(rgba), 4):
        a = rgba[i + 3] / 255.0
        pm.append((rgba[i] * a, rgba[i + 1] * a, rgba[i + 2] * a, rgba[i + 3]))
    wx, wy = _weights(w, dw), _weights(h, dh)
    rows = []
    for y in range(h):
        base = y * w
        row = []
        for ws in wx:
            r = g = b = a = 0.0
            for j, f in ws:
                p = pm[base + j]
                r += p[0] * f
                g += p[1] * f
                b += p[2] * f
                a += p[3] * f
            row.append((r, g, b, a))
        rows.append(row)
    out = bytearray()
    for ws in wy:
        for x in range(dw):
            r = g = b = a = 0.0
            for j, f in ws:
                p = rows[j][x]
                r += p[0] * f
                g += p[1] * f
                b += p[2] * f
                a += p[3] * f
            if a <= 0.5:
                out += b"\0\0\0\0"
                continue
            k = 255.0 / a
            out += bytes((min(255, round(r * k)), min(255, round(g * k)), min(255, round(b * k)), min(255, round(a))))
    return bytes(out)


def frame(w, h, rgba, size):
    """The logo fitted into a size x size square, centered."""
    margin = size // 32
    box = size - 2 * margin
    if w >= h:
        dw, dh = box, max(1, round(h * box / w))
    else:
        dw, dh = max(1, round(w * box / h)), box
    small = resize(w, h, rgba, dw, dh)
    canvas = bytearray(size * size * 4)
    ox, oy = (size - dw) // 2, (size - dh) // 2
    for y in range(dh):
        start = ((oy + y) * size + ox) * 4
        canvas[start : start + dw * 4] = small[y * dw * 4 : (y + 1) * dw * 4]
    return write_png(size, size, bytes(canvas))


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    src = sys.argv[1] if len(sys.argv) > 1 else os.path.join(here, "..", "res", "logo.png")
    dst = sys.argv[2] if len(sys.argv) > 2 else os.path.join(here, "..", "res", "melon.ico")
    w, h, rgba = read_png(src)
    images = [(size, frame(w, h, rgba, size)) for size in SIZES]
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries, blobs = b"", b""
    for size, png in images:
        dim = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png), offset)
        blobs += png
        offset += len(png)
    with open(dst, "wb") as f:
        f.write(header + entries + blobs)
    print(f"{dst}: {len(images)} frames ({', '.join(str(s) for s in SIZES)}), {offset} bytes")


if __name__ == "__main__":
    main()
