"""Converts the egui prototype's raw screenshot (binary PPM) to PNG, no dependencies."""
import struct
import sys
import zlib


def main(source, target):
    data = open(source, "rb").read()
    header, rest = data.split(b"\n255\n", 1)
    _, size = header.split(b"\n", 1)
    width, height = map(int, size.split())
    rows = b"".join(b"\x00" + rest[y * width * 3:(y + 1) * width * 3] for y in range(height))

    def chunk(kind, body):
        crc = zlib.crc32(kind + body) & 0xFFFFFFFF
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", crc)

    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(rows, 6))
    png += chunk(b"IEND", b"")
    open(target, "wb").write(png)
    print(f"{width}x{height} -> {target}")


main(sys.argv[1], sys.argv[2])
