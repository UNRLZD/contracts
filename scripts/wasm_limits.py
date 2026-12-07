#!/usr/bin/env python3
"""wasm_limits.py <wasm> <max_bytes> <max_blocks>: refuses (exit 1) a wasm past the protocol's compile limits.

A deploy never checks these: a contract past them publishes, burns its N, and then every call fails
(`TooManyBlocksPerContract`; docs/contracts/ta-170-size-feasibility.md §1, protocol 86, nearcore 44f7ae6c). Checked:
- the size, <= max_bytes;
- `block` + `loop` + `if` operators, summed over the functions, <= max_blocks (the protocol's 50,000 is
  `max_blocks_per_contract`; we gate below it), and <= 5,000 per function (`max_blocks_per_function`);
- each function body <= 196,608 B (`max_function_body_size`);
- functions (imported + defined) <= 10,000 (`max_functions_number_per_contract`).
An operator this decoder doesn't know fails closed (exit 2). Prints one line: bytes, blocks, functions.
"""
import sys

MAX_BLOCKS_PER_FUNCTION = 5_000
MAX_FUNCTION_BODY = 196_608
MAX_FUNCTIONS = 10_000


class Bad(Exception):
    pass


def u(b, i):
    """An unsigned (or signed: only skipped) LEB128 at i: (value, next i)."""
    v = s = 0
    while True:
        x = b[i]
        i += 1
        v |= (x & 0x7F) << s
        s += 7
        if x < 0x80:
            return v, i


def blocktype(b, i):
    """Empty (0x40) or one value type (0x6F-0x7F): one byte; else a type index (LEB)."""
    return i + 1 if b[i] == 0x40 or 0x6F <= b[i] <= 0x7F else u(b, i)[1]


def count_blocks(b, i, end):
    """block/loop/if operators in one function body's code [i, end)."""
    n = 0
    while i < end:
        op = b[i]
        i += 1
        if op in (0x02, 0x03, 0x04):
            n += 1
            i = blocktype(b, i)
        elif op in (0x00, 0x01, 0x05, 0x0B, 0x0F, 0x1A, 0x1B, 0xD1) or 0x45 <= op <= 0xC4:
            pass
        elif op in (0x0C, 0x0D, 0x10, 0x12, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x3F, 0x40, 0x41, 0x42, 0xD2):
            i = u(b, i)[1]
        elif op in (0x11, 0x13) or 0x28 <= op <= 0x3E:
            i = u(b, u(b, i)[1])[1]
        elif op == 0x0E:
            k, i = u(b, i)
            for _ in range(k + 1):
                i = u(b, i)[1]
        elif op == 0x1C:
            k, i = u(b, i)
            i += k
        elif op == 0x43:
            i += 4
        elif op == 0x44:
            i += 8
        elif op == 0xD0:
            i += 1
        elif op == 0xFC:
            sub, i = u(b, i)
            imms = {8: 2, 9: 1, 10: 2, 11: 1, 12: 2, 13: 1, 14: 2, 15: 1, 16: 1, 17: 1}.get(sub, 0 if sub <= 7 else None)
            if imms is None:
                raise Bad(f"0xFC {sub}")
            for _ in range(imms):
                i = u(b, i)[1]
        else:
            raise Bad(f"opcode 0x{op:02X}")
    return n


def check(b):
    """(blocks, functions, the largest function's blocks, the largest body) of a wasm module."""
    if b[:4] != b"\0asm":
        raise Bad("not a wasm module")
    i, imported, defined, blocks, worst, body = 8, 0, 0, 0, 0, 0
    while i < len(b):
        sid = b[i]
        size, i = u(b, i + 1)
        end = i + size
        if sid == 2:  # imports: count the functions
            k, j = u(b, i)
            for _ in range(k):
                for _ in range(2):
                    n, j = u(b, j)
                    j += n
                kind = b[j]
                j += 1
                if kind == 0:
                    imported += 1
                    j = u(b, j)[1]
                elif kind == 1:
                    j += 1
                    flag = b[j]
                    j = u(b, j + 1)[1]
                    j = u(b, j)[1] if flag & 1 else j
                elif kind == 2:
                    flag = b[j]
                    j = u(b, j + 1)[1]
                    j = u(b, j)[1] if flag & 1 else j
                elif kind == 3:
                    j += 2
                else:
                    raise Bad(f"import kind {kind}")
        elif sid == 10:  # code
            k, j = u(b, i)
            defined = k
            for _ in range(k):
                n, j = u(b, j)
                stop = j + n
                body = max(body, n)
                locals_, j = u(b, j)
                for _ in range(locals_):
                    j = u(b, j)[1] + 1
                c = count_blocks(b, j, stop)
                blocks += c
                worst = max(worst, c)
                j = stop
        i = end
    return blocks, imported + defined, worst, body


def main():
    path, max_bytes, max_blocks = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    b = open(path, "rb").read()
    try:
        blocks, funcs, worst, body = check(b)
    except (Bad, IndexError) as e:
        print(f"FAIL {path}: can't count its blocks ({e})", file=sys.stderr)
        sys.exit(2)
    fails = [
        f"{len(b)} B > {max_bytes} B" if len(b) > max_bytes else "",
        f"{blocks} blocks > {max_blocks}" if blocks > max_blocks else "",
        f"a function of {worst} blocks > {MAX_BLOCKS_PER_FUNCTION}" if worst > MAX_BLOCKS_PER_FUNCTION else "",
        f"a function body of {body} B > {MAX_FUNCTION_BODY} B" if body > MAX_FUNCTION_BODY else "",
        f"{funcs} functions > {MAX_FUNCTIONS}" if funcs > MAX_FUNCTIONS else "",
    ]
    fails = [f for f in fails if f]
    line = f"{path}: {len(b)} B, {blocks} blocks (max {worst} per function), {funcs} functions, largest body {body} B"
    if fails:
        print(f"FAIL {line}: " + "; ".join(fails), file=sys.stderr)
        sys.exit(1)
    print(f"limits ok: {line} (<= {max_bytes} B, <= {max_blocks} blocks)")


if __name__ == "__main__":
    main()
