import argparse
import json
import struct
import sys
import zlib


def paeth_predictor(a, b, c):
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def decode_png_rgba(path):
    with open(path, "rb") as f:
        data = f.read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("not a PNG file")
    pos = 8
    width = height = bit_depth = color_type = interlace = 0
    palette = None
    trns = None
    idat = bytearray()
    while pos < len(data):
        length, ctype = struct.unpack(">I4s", data[pos : pos + 8])
        chunk = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, _, _, interlace = struct.unpack(
                ">IIBBBBB", chunk
            )
            if interlace != 0:
                raise ValueError("interlaced PNG is not supported")
            if bit_depth != 8:
                raise ValueError(f"unsupported bit depth: {bit_depth}")
        elif ctype == b"PLTE":
            palette = [
                (chunk[i], chunk[i + 1], chunk[i + 2])
                for i in range(0, len(chunk), 3)
            ]
        elif ctype == b"tRNS":
            trns = chunk
        elif ctype == b"IDAT":
            idat.extend(chunk)
        elif ctype == b"IEND":
            break

    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[color_type]
    raw = zlib.decompress(bytes(idat))
    stride = width * channels
    bpp = channels
    recon = bytearray(height * stride)
    src = 0
    for y in range(height):
        flt = raw[src]
        src += 1
        row_off = y * stride
        for x in range(stride):
            v = raw[src]
            src += 1
            a = recon[row_off + x - bpp] if x >= bpp else 0
            b = recon[row_off - stride + x] if y > 0 else 0
            c = recon[row_off - stride + x - bpp] if (y > 0 and x >= bpp) else 0
            if flt == 0:
                r = v
            elif flt == 1:
                r = (v + a) & 0xFF
            elif flt == 2:
                r = (v + b) & 0xFF
            elif flt == 3:
                r = (v + ((a + b) >> 1)) & 0xFF
            elif flt == 4:
                r = (v + paeth_predictor(a, b, c)) & 0xFF
            else:
                raise ValueError(f"unknown PNG filter: {flt}")
            recon[row_off + x] = r

    rgba = bytearray(width * height * 4)
    dst = 0
    for i in range(0, len(recon), channels):
        if color_type == 6:
            rgba[dst : dst + 4] = recon[i : i + 4]
        elif color_type == 2:
            rgba[dst] = recon[i]
            rgba[dst + 1] = recon[i + 1]
            rgba[dst + 2] = recon[i + 2]
            rgba[dst + 3] = 255
        elif color_type == 4:
            g, a = recon[i], recon[i + 1]
            rgba[dst : dst + 4] = bytes((g, g, g, a))
        elif color_type == 0:
            g = recon[i]
            rgba[dst : dst + 4] = bytes((g, g, g, 255))
        elif color_type == 3:
            idx = recon[i]
            r, g, b = palette[idx]
            a = trns[idx] if (trns is not None and idx < len(trns)) else 255
            rgba[dst : dst + 4] = bytes((r, g, b, a))
        dst += 4
    return width, height, rgba


def build_foreground_field(width, height, rgba, bg_mode):
    corners = [
        (0, 0),
        (width - 1, 0),
        (0, height - 1),
        (width - 1, height - 1),
    ]
    corner_px = []
    for cx, cy in corners:
        off = (cy * width + cx) * 4
        corner_px.append(tuple(rgba[off : off + 4]))

    if bg_mode == "auto":
        use_alpha = all(p[3] < 32 for p in corner_px)
    else:
        use_alpha = bg_mode == "alpha"

    bg_rgb = corner_px[0][:3]
    field = [0.0] * (width * height)
    if use_alpha:
        for i in range(width * height):
            field[i] = rgba[i * 4 + 3] / 255.0
        mode_desc = "alpha"
    else:
        max_dist = 1.0
        dists = [0.0] * (width * height)
        for i in range(width * height):
            r, g, b, a = rgba[i * 4 : i * 4 + 4]
            if a < 16:
                d = 0.0
            else:
                d = (
                    (r - bg_rgb[0]) ** 2
                    + (g - bg_rgb[1]) ** 2
                    + (b - bg_rgb[2]) ** 2
                ) ** 0.5
            dists[i] = d
            if d > max_dist:
                max_dist = d
        norm = min(max_dist, 120.0)
        for i, d in enumerate(dists):
            field[i] = min(1.0, d / norm) if norm > 0 else 0.0
        mode_desc = f"corner_rgb({bg_rgb[0]},{bg_rgb[1]},{bg_rgb[2]})"
    return field, mode_desc


def extract_contour(width, height, field):
    cols = []
    for x in range(width):
        top = None
        bot = None
        for y in range(1, height):
            v0 = field[(y - 1) * width + x]
            v1 = field[y * width + x]
            if top is None and v0 < 0.5 and v1 >= 0.5:
                top = (y - 1) + (0.5 - v0) / max(1e-6, v1 - v0)
            if v0 >= 0.5 and v1 < 0.5:
                bot = (y - 1) + (v0 - 0.5) / max(1e-6, v0 - v1)
        if top is not None and bot is not None:
            cols.append({"x": x, "top": round(top, 3), "bot": round(bot, 3)})

    rows = []
    for y in range(height):
        lx = None
        rx = None
        row_off = y * width
        for x in range(1, width):
            v0 = field[row_off + x - 1]
            v1 = field[row_off + x]
            if lx is None and v0 < 0.5 and v1 >= 0.5:
                lx = (x - 1) + (0.5 - v0) / max(1e-6, v1 - v0)
            if v0 >= 0.5 and v1 < 0.5:
                rx = (x - 1) + (v0 - 0.5) / max(1e-6, v0 - v1)
        if lx is not None and rx is not None:
            rows.append({"y": y, "lx": round(lx, 3), "rx": round(rx, 3)})
    return {"width": width, "height": height, "cols": cols, "rows": rows}


def extract_bars(width, height, field):
    bars = []
    in_bar = False
    sx = 0
    bmin = height
    bmax = -1
    for x in range(width):
        cmin = height
        cmax = -1
        for y in range(height):
            if field[y * width + x] >= 0.5:
                if y < cmin:
                    cmin = y
                if y > cmax:
                    cmax = y
        if cmax >= 0:
            if not in_bar:
                in_bar = True
                sx = x
                bmin = cmin
                bmax = cmax
            else:
                bmin = min(bmin, cmin)
                bmax = max(bmax, cmax)
        elif in_bar:
            bars.append((sx, x - 1, x - sx, bmin, bmax, bmax - bmin + 1))
            in_bar = False
    if in_bar:
        bars.append((sx, width - 1, width - sx, bmin, bmax, bmax - bmin + 1))
    return bars


def main():
    parser = argparse.ArgumentParser(description="Measure favicon PNG geometry")
    parser.add_argument("png", help="Path to source favicon PNG")
    parser.add_argument(
        "--bg", choices=["auto", "alpha", "corner"], default="auto"
    )
    parser.add_argument("--bars", action="store_true")
    parser.add_argument("--contour", default=None)
    args = parser.parse_args()

    w, h, rgba = decode_png_rgba(args.png)
    field, mode = build_foreground_field(w, h, rgba, args.bg)

    min_x, max_x, min_y, max_y = w, -1, h, -1
    ink = 0.0
    for y in range(h):
        for x in range(w):
            v = field[y * w + x]
            if v >= 0.5:
                min_x = min(min_x, x)
                max_x = max(max_x, x)
                min_y = min(min_y, y)
                max_y = max(max_y, y)
            ink += v

    if max_x < 0:
        print("ERROR: no foreground pixels detected", file=sys.stderr)
        sys.exit(1)

    bw = max_x - min_x + 1
    bh = max_y - min_y + 1
    aspect = bw / bh
    fill_ratio = ink / (bw * bh)

    print(f"image: {w}x{h}  bg: {mode}")
    print(f"bbox: x={min_x}..{max_x} (w={bw})  y={min_y}..{max_y} (h={bh})")
    print(f"aspect: {aspect:.4f} (w/h)  bbox_ink_density: {fill_ratio:.3f}")
    print(f"center: ({(min_x + max_x) / 2:.2f}, {(min_y + max_y) / 2:.2f})")

    if args.bars:
        print("bars:")
        for sx, ex, cw, sy, ey, ch in extract_bars(w, h, field):
            print(f"  x={sx}..{ex} (w={cw})  y={sy}..{ey} (h={ch})")

    if args.contour:
        contour = extract_contour(w, h, field)
        with open(args.contour, "w", encoding="utf-8") as f:
            json.dump(contour, f, indent=2)
        print(
            f"contour: wrote {len(contour['cols'])} cols, {len(contour['rows'])} rows to {args.contour}"
        )


if __name__ == "__main__":
    main()
