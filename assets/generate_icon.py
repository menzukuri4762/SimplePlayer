import math
import os
import struct
import zlib

def make_png(width, height, rgba_bytes):
    def chunk(chunk_type, data):
        c = chunk_type + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)

    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)
        raw.extend(rgba_bytes[y * stride : (y + 1) * stride])

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )

def sd_rounded_box(px, py, bx, by, r):
    qx = abs(px) - bx + r
    qy = abs(py) - by + r
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r

def sd_segment(px, py, ax, ay, bx, by):
    pax, pay = px - ax, py - ay
    bax, bay = bx - ax, by - ay
    h = max(0.0, min(1.0, (pax * bax + pay * bay) / (bax * bax + bay * bay + 1e-9)))
    return math.hypot(pax - bax * h, pay - bay * h)

def sd_triangle(px, py, p0, p1, p2):
    d0 = sd_segment(px, py, p0[0], p0[1], p1[0], p1[1])
    d1 = sd_segment(px, py, p1[0], p1[1], p2[0], p2[1])
    d2 = sd_segment(px, py, p2[0], p2[1], p0[0], p0[1])
    d = min(d0, d1, d2)

    def cross(a, b, c):
        return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])

    s0 = cross(p0, p1, (px, py))
    s1 = cross(p1, p2, (px, py))
    s2 = cross(p2, p0, (px, py))
    inside = (s0 >= 0 and s1 >= 0 and s2 >= 0) or (s0 <= 0 and s1 <= 0 and s2 <= 0)
    return -d if inside else d

def clamp01(v):
    return 0.0 if v < 0.0 else (1.0 if v > 1.0 else v)

def smoothstep(e0, e1, x):
    t = clamp01((x - e0) / (e1 - e0 + 1e-9))
    return t * t * (3.0 - 2.0 * t)

def render_icon(size):
    buf = bytearray(size * size * 4)
    aa = 1.6 / size
    # Rounded triangle vertices (slightly shifted right for optical centering)
    t0 = (-0.21, -0.32)
    t1 = (-0.21, 0.32)
    t2 = (0.34, 0.0)
    tri_r = 0.065

    for y in range(size):
        ny = ((y + 0.5) / size) * 2.0 - 1.0
        for x in range(size):
            nx = ((x + 0.5) / size) * 2.0 - 1.0

            # Outer rounded glass squircle
            d_box = sd_rounded_box(nx, ny, 0.86, 0.86, 0.36)
            box_alpha = 1.0 - smoothstep(-aa, aa, d_box)

            if box_alpha <= 0.001:
                continue

            # Dark smoked liquid-glass background gradient
            diag = clamp01((nx * 0.45 + ny * 0.85 + 1.0) * 0.5)
            r = 22.0 + (1.0 - diag) * 22.0
            g = 26.0 + (1.0 - diag) * 26.0
            b = 34.0 + (1.0 - diag) * 34.0

            # Subtle specular top-left glass sheen
            sheen = math.exp(-((nx + 0.35) ** 2 * 1.4 + (ny + 0.55) ** 2 * 3.0)) * 0.24
            # Soft ambient cool glow near center
            glow = math.exp(-(nx * nx + ny * ny) * 2.4) * 0.14
            r += sheen * 210.0 + glow * 110.0
            g += sheen * 225.0 + glow * 155.0
            b += sheen * 255.0 + glow * 220.0

            # Subtle specular inner rim highlight (liquid glass edge)
            rim_band = 1.0 - smoothstep(0.0, 0.055, abs(d_box + 0.025))
            rim_dir = clamp01(0.55 - ny * 0.55 - nx * 0.25)
            rim_strength = rim_band * (0.14 + 0.34 * rim_dir)
            r = r * (1.0 - rim_strength) + 230.0 * rim_strength
            g = g * (1.0 - rim_strength) + 240.0 * rim_strength
            b = b * (1.0 - rim_strength) + 255.0 * rim_strength

            # Play glyph (rounded triangle)
            d_tri = sd_triangle(nx, ny, t0, t1, t2) - tri_r
            # Subtle drop shadow behind play glyph
            d_tri_sh = sd_triangle(nx, ny - 0.04, t0, t1, t2) - tri_r
            sh = (1.0 - smoothstep(-0.02, 0.12, d_tri_sh)) * 0.32
            r *= (1.0 - sh)
            g *= (1.0 - sh)
            b *= (1.0 - sh)

            tri_alpha = 1.0 - smoothstep(-aa, aa, d_tri)
            if tri_alpha > 0.0:
                tg = clamp01((ny + 0.4) / 0.8)
                tr = 248.0 - tg * 24.0
                tb_g = 251.0 - tg * 16.0
                tb = 255.0 - tg * 6.0
                r = r * (1.0 - tri_alpha) + tr * tri_alpha
                g = g * (1.0 - tri_alpha) + tb_g * tri_alpha
                b = b * (1.0 - tri_alpha) + tb * tri_alpha

            idx = (y * size + x) * 4
            buf[idx] = int(max(0, min(255, round(r))))
            buf[idx + 1] = int(max(0, min(255, round(g))))
            buf[idx + 2] = int(max(0, min(255, round(b))))
            buf[idx + 3] = int(max(0, min(255, round(box_alpha * 255.0))))
    return bytes(buf)

def write_ico(path, sizes=(16, 24, 32, 48, 64, 128, 256)):
    pngs = []
    for s in sizes:
        rgba = render_icon(s)
        pngs.append((s, make_png(s, s, rgba)))

    header = struct.pack("<HHH", 0, 1, len(pngs))
    offset = 6 + 16 * len(pngs)
    entries = bytearray()
    blobs = bytearray()
    for s, blob in pngs:
        w = 0 if s >= 256 else s
        h = 0 if s >= 256 else s
        entries.extend(struct.pack("<BBBBHHII", w, h, 0, 0, 1, 32, len(blob), offset))
        blobs.extend(blob)
        offset += len(blob)

    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(header)
        f.write(entries)
        f.write(blobs)

if __name__ == "__main__":
    out = os.path.join(os.path.dirname(__file__), "app.ico")
    write_ico(out)
    print(f"Generated {out} ({os.path.getsize(out)} bytes)")
