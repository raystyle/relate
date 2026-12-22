#!/usr/bin/env python3
"""Assert every PT_LOAD segment of each given ELF64 shared library is
16 KB aligned (ADR-0750): Google Play rejects native code that cannot run on
16 KB-page devices. Pure stdlib, so the release legs need no binutils.

usage: check_elf_alignment.py LIB.so [LIB.so ...]
"""
import struct
import sys

PT_LOAD = 1
PAGE_16K = 16384


def load_alignments(data: bytes) -> list[int]:
    """The p_align of every PT_LOAD segment; ValueError unless ELF64 little-endian."""
    if data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        raise ValueError("not a little-endian ELF64 file")
    e_phoff, = struct.unpack_from("<Q", data, 0x20)
    e_phentsize, e_phnum = struct.unpack_from("<HH", data, 0x36)
    aligns = []
    for i in range(e_phnum):
        off = e_phoff + i * e_phentsize
        p_type, = struct.unpack_from("<I", data, off)
        if p_type == PT_LOAD:
            p_align, = struct.unpack_from("<Q", data, off + 0x30)
            aligns.append(p_align)
    return aligns


def violations(data: bytes) -> list[int]:
    return [a for a in load_alignments(data) if a == 0 or a % PAGE_16K != 0]


def main(paths: list[str]) -> int:
    if not paths:
        print(__doc__, file=sys.stderr)
        return 2
    failed = False
    for path in paths:
        with open(path, "rb") as f:
            data = f.read()
        bad = violations(data)
        if bad or not load_alignments(data):
            print(f"{path}: PT_LOAD alignment not a multiple of 16384: {bad}", file=sys.stderr)
            failed = True
        else:
            print(f"{path}: 16 KB aligned")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
