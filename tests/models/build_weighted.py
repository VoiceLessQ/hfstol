#!/usr/bin/env python3
"""Build the committed `toy_weighted` fixture and its expected output.

The other fixtures come from lexc and carry no weights. This one is assembled
byte by byte so it pins what weighted lookup must get right:

  * path weights summed with the final weight,
  * both final-weight encodings (a transition-table final entry, and an
    index-table final whose `f32` sits in the target field), and
  * the output order: `hfst-optimized-lookup` prints weighted analyses lowest
    weight first, and ties keep traversal order (`V` is reached after `Y`).

Input `a` maps to X (2.0), Y (1.0) or V (1.0), each ending in a final state of
weight 0.5, or to Z (3.0), ending in an index-table final of weight 0.25.
Every index state keeps a slot for each input symbol and every transition list
ends in a `NO_SYMBOL` entry, because the reference reads unchecked and crashes
on input like `aa` if a table stops short.

The expected `.tsv` is `input<TAB>output<TAB>weight` (or `input<TAB>+?`), from
the reference run with `-w`. It is rewritten only when the reference binary is
found: `HFST_OL_BIN`, else `hfst-optimized-lookup` on PATH. No other HFST tool
is needed.
"""
import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
NAME = "toy_weighted"

NO_SYMBOL = 0xFFFF
NO_TARGET = 0xFFFFFFFF
TARGET_TABLE = 1 << 31  # targets at or above this address the transition table

SYMBOLS = ["@_EPSILON_SYMBOL_@", "a", "V", "X", "Y", "Z"]
INPUT_SYMBOLS = 2  # epsilon and "a"
EPS, A, V, X, Y, Z = range(len(SYMBOLS))


def f32_bits(w: float) -> int:
    return struct.unpack("<I", struct.pack("<f", w))[0]


# (input, target). State 0 is the start; state 3 is final with weight 0.25.
INDEX = [
    (NO_SYMBOL, NO_TARGET),  # state 0: not final
    (NO_SYMBOL, NO_TARGET),  # state 0, epsilon slot: none
    (A, TARGET_TABLE + 1),  # state 0, slot for "a"
    (NO_SYMBOL, f32_bits(0.25)),  # state 3: final, weight 0.25
    (NO_SYMBOL, NO_TARGET),  # state 3, epsilon slot: none
    (NO_SYMBOL, NO_TARGET),  # state 3, slot for "a": none
]

# (input, output, target, weight). Entry 5 is a final state of weight 0.5.
TRANSITIONS = [
    (NO_SYMBOL, NO_SYMBOL, NO_TARGET, 0.0),
    (A, X, TARGET_TABLE + 5, 2.0),
    (A, Y, TARGET_TABLE + 5, 1.0),
    (A, V, TARGET_TABLE + 5, 1.0),
    (A, Z, 3, 3.0),
    (NO_SYMBOL, NO_SYMBOL, 1, 0.5),
    (NO_SYMBOL, NO_SYMBOL, NO_TARGET, 0.0),  # ends state 5's empty transition list
]


def build() -> bytes:
    ol = struct.pack("<HHIIII", INPUT_SYMBOLS, len(SYMBOLS), len(INDEX), len(TRANSITIONS), 3, 4)
    ol += struct.pack("<9I", 1, 0, 0, 0, 0, 0, 0, 0, 0)  # weighted, other properties off
    ol += b"".join(s.encode("utf-8") + b"\0" for s in SYMBOLS)
    ol += b"".join(struct.pack("<HI", i, t) for i, t in INDEX)
    ol += b"".join(struct.pack("<HHIf", i, o, t, w) for i, o, t, w in TRANSITIONS)
    props = b"version\x003.3\x00type\x00HFST_OLW\x00name\x00" + NAME.encode() + b"\x00"
    return b"HFST\x00" + struct.pack("<H", len(props)) + b"\x00" + props + ol


def expected_rows(ol_bin: str, hfstol: Path, words: list[str]) -> list[str]:
    p = subprocess.run(
        [ol_bin, "-w", str(hfstol)],
        input=("\n".join(words) + "\n").encode("utf-8"),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if p.returncode != 0:
        sys.stderr.write(p.stderr.decode("utf-8", "replace"))
        raise SystemExit(f"reference failed on {hfstol}")
    rows = []
    for line in p.stdout.decode("utf-8").splitlines():
        if not line.strip():
            continue
        fields = line.split("\t")
        if "+?" in line or len(fields) < 3:
            rows.append(f"{fields[0]}\t+?")
        else:
            rows.append("\t".join(fields[:3]))
    return rows


def main() -> int:
    hfstol = HERE / f"{NAME}.hfstol"
    hfstol.write_bytes(build())
    print(f"wrote {hfstol.name}")

    ol_bin = os.environ.get("HFST_OL_BIN") or shutil.which("hfst-optimized-lookup")
    if not ol_bin:
        print("reference binary not found; expected output left as is", file=sys.stderr)
        return 0
    words = [w.strip() for w in (HERE / f"words_{NAME}.txt").read_text(
        encoding="utf-8").splitlines() if w.strip()]
    rows = expected_rows(ol_bin, hfstol, words)
    (HERE / f"{NAME}.expected.tsv").write_text("\n".join(rows) + "\n", encoding="utf-8")
    print(f"wrote {NAME}.expected.tsv ({len(rows)} rows)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
