"""Fill the reserved ELF slot in the assembled Type 2 image without moving SquashFS."""
from pathlib import Path
import struct
import sys


def embed(path, arch):
    if arch not in ("arm64", "x64"):
        raise ValueError(arch)
    url = f"https://github.com/leaker/pinpaste/releases/latest/download/PinPaste-linux-{arch}.AppImage.zsync"
    value = f"zsync|{url}".encode()
    with path.open("r+b") as f:
        header = f.read(64)
        if header[:6] != b"\x7fELF\x02\x01" or header[8:11] != b"AI\x02":
            raise ValueError("Expected a little-endian ELF64 AppImage")
        table, = struct.unpack_from("<Q", header, 40)
        stride, count, index = struct.unpack_from("<HHH", header, 58)
        if stride != 64 or index >= count:
            raise ValueError("Invalid section table")
        f.seek(table)
        sections = list(struct.iter_unpack("<IIQQQQIIQQ", f.read(count * stride)))
        offset, size = sections[index][4:6]
        f.seek(offset)
        names = f.read(size)
        for section in sections:
            if names[section[0]:].split(b"\0", 1)[0] == b".upd_info":
                offset, size = section[4:6]
                if size != 1024 or section[1] != 1:
                    raise ValueError("Unexpected update information slot")
                f.seek(offset)
                f.write(value.ljust(size, b"\0"))
                return
        raise ValueError("Runtime lacks .upd_info")


if __name__ == "__main__":
    embed(Path(sys.argv[1]), sys.argv[2])
