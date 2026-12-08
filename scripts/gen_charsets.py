"""Generate the Rust reader's character set tables from Python's codecs.

pydicom decodes text with Python's codecs, so the Rust reader decodes with
tables taken from those codecs: one-byte tables and two-byte grids for the
codecs pydicom maps DICOM character sets to, and the GB18030 four-byte ranges.

    python scripts/gen_charsets.py crates/core/data/charsets

Format (little-endian): one-byte table = 256 x u32 (0xFFFFFFFF: not a single
byte character); two-byte grid = u8 lead_lo, lead_hi, trail_lo, trail_hi,
then (lead span x trail span) x u16 (0xFFFF: none; all are BMP characters).
"""
import os
import struct
import sys

out = sys.argv[1]
os.makedirs(out, exist_ok=True)
NONE = 0xFFFFFFFF
NONE16 = 0xFFFF


def one_byte(codec):
    t = []
    for b in range(256):
        try:
            s = bytes([b]).decode(codec)
            t.append(ord(s) if len(s) == 1 else NONE)
        except UnicodeDecodeError:
            t.append(NONE)
    return t


def write_one(name, t):
    with open(os.path.join(out, name + ".1"), "wb") as f:
        f.write(struct.pack("<256I", *t))


def write_two(name, decode, leads, trails):
    found = {}
    for a in leads:
        for b in trails:
            try:
                s = decode(bytes([a, b]))
            except UnicodeDecodeError:
                continue
            if len(s) == 1:
                assert ord(s) < 0xFFFF
                found[(a, b)] = ord(s)
    lo, hi = min(a for a, _ in found), max(a for a, _ in found)
    tlo, thigh = min(b for _, b in found), max(b for _, b in found)
    cells = [found.get((a, b), NONE16) for a in range(lo, hi + 1) for b in range(tlo, thigh + 1)]
    with open(os.path.join(out, name + ".2"), "wb") as f:
        f.write(bytes([lo, hi, tlo, thigh]))
        f.write(struct.pack(f"<{len(cells)}H", *cells))
    print(name, "two-byte characters:", len(found))


for codec in ("iso8859_2", "iso8859_3", "iso8859_4", "iso_ir_126", "iso_ir_127", "iso_ir_138",
              "iso_ir_144", "iso_ir_148", "iso_ir_166"):
    write_one(codec, one_byte(codec))

for codec in ("shift_jis", "euc_kr", "gb2312", "gbk", "gb18030"):
    single = one_byte(codec)
    write_one(codec, single)
    leads = [b for b in range(0x80, 0x100) if single[b] == NONE]
    write_two(codec, lambda bb, c=codec: bb.decode(c), leads, range(0x30, 0x100))

# JIS X 0208 and JIS X 0212 as the ISO 2022 codecs decode them (7-bit pairs).
write_two("jisx0208", lambda bb: (b"\x1b$B" + bb).decode("iso2022_jp"), range(0x21, 0x7F), range(0x21, 0x7F))
write_two("jisx0212", lambda bb: (b"\x1b$(D" + bb).decode("iso2022_jp_2"), range(0x21, 0x7F), range(0x21, 0x7F))

# GB18030 four-byte sequences: linear index -> code point, as runs.
runs = []
for idx in range(0, 39420):
    b1, r = divmod(idx, 10 * 126 * 10)
    b2, r = divmod(r, 126 * 10)
    b3, b4 = divmod(r, 10)
    seq = bytes([0x81 + b1, 0x30 + b2, 0x81 + b3, 0x30 + b4])
    try:
        s = seq.decode("gb18030")
        cp = ord(s) if len(s) == 1 else None
    except UnicodeDecodeError:
        cp = None
    if cp is None:
        continue
    if runs and runs[-1][0] + runs[-1][2] == idx and runs[-1][1] + runs[-1][2] == cp:
        runs[-1][2] += 1
    else:
        runs.append([idx, cp, 1])
with open(os.path.join(out, "gb18030.4"), "wb") as f:
    for r in runs:
        f.write(struct.pack("<3I", *r))
print("gb18030 four-byte runs:", len(runs))
# Supplementary planes: check the linear formula the Rust side uses.
for cp in (0x10000, 0x10FFFF, 0x20000):
    lin = cp - 0x10000
    b4 = lin % 10; lin //= 10
    b3 = lin % 126; lin //= 126
    b2 = lin % 10; b1 = lin // 10
    assert bytes([0x90 + b1, 0x30 + b2, 0x81 + b3, 0x30 + b4]).decode("gb18030") == chr(cp)
