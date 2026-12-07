#!/usr/bin/env python3
"""wasm_limits_test.py: wasm_limits.py on synthetic modules at each limit and one past it (build.sh runs it first).
`--old` runs the same cases through the gate build.sh had before (size only) to show what it let through."""
import os, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
MAX_BYTES, MAX_BLOCKS = 2_000_000, 40_000


def leb(n):
    out = bytearray()
    while True:
        x = n & 0x7F
        n >>= 7
        out.append(x | (0x80 if n else 0))
        if not n:
            return bytes(out)


def sec(sid, payload):
    return bytes([sid]) + leb(len(payload)) + payload


def module(bodies, pad=0):
    """257 types () -> () (so type index 256 exists); a function per body, of type 0, no locals; `pad` bytes of a
    custom section."""
    code = b"".join(leb(len(x) + 1) + b"\x00" + x for x in bodies)
    m = b"\0asm\x01\0\0\0" + sec(1, leb(257) + b"\x60\x00\x00" * 257) + sec(3, leb(len(bodies)) + b"\x00" * len(bodies))
    m += sec(10, leb(len(bodies)) + code)
    return m + (sec(0, b"\x01p" + b"\0" * pad) if pad else b"")


OPS = {"block": b"\x02\x40\x0b", "loop": b"\x03\x40\x0b", "if": b"\x41\x00\x04\x40\x0b"}


def body(blocks=0, nops=0, typed=False, op="block"):
    """`blocks` empty `op`s (block, loop, or if after an i32.const 0; a block may be typed by type index 256: LEB
    0x80 0x02, whose second byte is also the `block` opcode, so a decoder that reads it as an operator counts double),
    `nops` nops, end."""
    one = b"\x02\x80\x02\x0b" if typed else OPS[op]
    return one * blocks + b"\x01" * nops + b"\x0b"


CASES = [
    # (name, module, exit code wanted)
    ("40,000 blocks over 10 functions", module([body(4_000)] * 10), 0),
    ("40,001 blocks", module([body(4_000)] * 10 + [body(1)]), 1),
    ("a function of 5,000 blocks", module([body(5_000)]), 0),
    ("a function of 5,001 blocks", module([body(5_001)]), 1),
    ("2,501 blocks typed by a type index count once each", module([body(2_501, typed=True)]), 0),
    ("40,000 of block, loop and if", module([body(4_000)] * 4 + [body(4_000, op="loop")] * 3 + [body(4_000, op="if")] * 3), 0),
    ("40,001 of block, loop and if", module([body(4_000)] * 4 + [body(4_000, op="loop")] * 3 + [body(4_000, op="if")] * 3
                                           + [body(1, op="if")]), 1),
    ("a function of 5,001 loops", module([body(5_001, op="loop")]), 1),
    ("a function of 5,001 ifs", module([body(5_001, op="if")]), 1),
    ("a body of 196,608 B", module([body(nops=196_608 - 2)]), 0),
    ("a body of 196,609 B", module([body(nops=196_608 - 1)]), 1),
    ("10,000 functions", module([body()] * 10_000), 0),
    ("10,001 functions", module([body()] * 10_001), 1),
    ("2,000,001 B", module([body()], pad=MAX_BYTES), 1),
    ("an operator it can't read (SIMD)", module([b"\xfd\x0c" + b"\0" * 16 + b"\x1a\x0b"]), 2),
]


def main():
    old = "--old" in sys.argv
    bad = 0
    with tempfile.TemporaryDirectory() as d:
        for name, m, want in CASES:
            p = os.path.join(d, "m.wasm")
            open(p, "wb").write(m)
            if old:  # build.sh before: refuse only past one transaction (1,572,864 B - 4 KiB)
                got = 1 if len(m) > 1_572_864 - 4_096 else 0
            else:
                got = subprocess.run([sys.executable, os.path.join(HERE, "wasm_limits.py"), p, str(MAX_BYTES), str(MAX_BLOCKS)],
                                     capture_output=True).returncode
            ok = got == want
            bad += not ok
            print(f"{'ok  ' if ok else 'FAIL'} {name}: exit {got} (want {want})")
    if bad:
        print(f"{bad} case(s) wrong", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
