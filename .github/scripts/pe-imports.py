"""Prints the DLLs a 64-bit Windows executable imports, one per line.

    python .github/scripts/pe-imports.py dist/h7-server.exe

build.yml uses it to check that h7-server.exe does not need the Visual
C++ runtime DLLs. Standard library only."""

import struct
import sys


def imports(data: bytes) -> list[str]:
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file")
    sections, optional_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    optional = pe + 24
    if struct.unpack_from("<H", data, optional)[0] != 0x20B:
        raise ValueError("not a 64-bit (PE32+) executable")
    import_rva = struct.unpack_from("<I", data, optional + 112 + 8)[0]
    table = optional + optional_size
    spans = []
    for i in range(sections):
        at = table + 40 * i
        size, rva, raw_size, raw = struct.unpack_from("<IIII", data, at + 8)
        spans.append((rva, max(size, raw_size), raw))

    def offset(rva: int) -> int:
        for start, size, raw in spans:
            if start <= rva < start + size:
                return raw + rva - start
        raise ValueError(f"RVA {rva:#x} is in no section")

    names = []
    at = offset(import_rva) if import_rva else None
    while at is not None:
        name_rva = struct.unpack_from("<I", data, at + 12)[0]
        if name_rva == 0:
            break
        start = offset(name_rva)
        names.append(data[start : data.index(b"\0", start)].decode("ascii"))
        at += 20
    return names


if __name__ == "__main__":
    with open(sys.argv[1], "rb") as f:
        for name in imports(f.read()):
            print(name)
