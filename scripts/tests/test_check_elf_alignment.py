import struct
import unittest

from script_loader import ROOT, load

mod = load("check_elf_alignment", ROOT / "scripts" / "check_elf_alignment.py")


def elf(aligns):
    """A minimal ELF64 LE image with one PT_LOAD program header per alignment."""
    ehdr = bytearray(64)
    ehdr[:4] = b"\x7fELF"
    ehdr[4], ehdr[5] = 2, 1
    struct.pack_into("<Q", ehdr, 0x20, 64)
    struct.pack_into("<HH", ehdr, 0x36, 56, len(aligns))
    out = bytearray(ehdr)
    for a in aligns:
        ph = bytearray(56)
        struct.pack_into("<I", ph, 0, 1)
        struct.pack_into("<Q", ph, 0x30, a)
        out += ph
    return bytes(out)


class AlignmentTest(unittest.TestCase):
    def test_16k_and_64k_pass(self):
        self.assertEqual(mod.violations(elf([16384, 65536])), [])

    def test_4k_fails(self):
        self.assertEqual(mod.violations(elf([16384, 4096])), [4096])

    def test_non_elf_rejected(self):
        with self.assertRaises(ValueError):
            mod.load_alignments(b"MZ" + bytes(100))


if __name__ == "__main__":
    unittest.main()
