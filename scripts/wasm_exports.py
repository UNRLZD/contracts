#!/usr/bin/env python3
"""wasm_exports.py <wasm> <method list>: refuses (exit 1) a wasm whose function exports are not exactly the methods its
sources define, named one per line in <method list> (scripts/exports/<crate>.txt; `#` starts a comment). Prints the
missing names (a stale wasm, built before they existed: 2026-11-25, a factory without get_platform_pages_gen) and the
extra ones (built from other sources). Exit 2: the wasm or the list can't be read.

Only function exports are compared. Not methods: memory, __data_end and __heap_base (the memory and two globals every
wasm build.sh makes exports, read 2026-11-25). Allowed beyond the list: contract_source_metadata, the NEP-330 view
near-sdk generates for #[near(contract_metadata)] (near-sdk-macros 5.29.1 src/lib.rs:298-306), in every wasm build.sh
makes.

Why a list, not `cargo near abi` (read 2026-11-25, not run): the ABI pass compiles a host build that needs a JSON
schema for every JSON argument (near-sdk-macros 5.29.1 src/core_impl/abi/abi_generator.rs:251, `subschema_for`), and
owner-auth's MultiPayload (owner-auth/src/lib.rs:54) derives serde only; it is a JSON argument of trading-account's
owner_signed (src/owner.rs:538) and the factory's create_via_intents and check_create (src/lib.rs:1078, 1112).
build.sh builds with --no-abi.
"""
import sys

from wasm_limits import Bad, u

ALLOWED = {"contract_source_metadata"}


def function_exports(b):
    """The names of a wasm module's function exports (export kind 0)."""
    if b[:4] != b"\0asm":
        raise Bad("not a wasm module")
    i, out = 8, set()
    while i < len(b):
        sid = b[i]
        size, i = u(b, i + 1)
        if sid == 7:
            k, j = u(b, i)
            for _ in range(k):
                n, j = u(b, j)
                name = b[j:j + n].decode()
                kind = b[j + n]
                j = u(b, j + n + 1)[1]
                if kind == 0:
                    out.add(name)
        i += size
    return out


def main():
    wasm, lst = sys.argv[1], sys.argv[2]
    try:
        got = function_exports(open(wasm, "rb").read())
        want = {ln.split("#")[0].strip() for ln in open(lst)} - {""}
    except (OSError, Bad, IndexError, UnicodeDecodeError) as e:
        print(f"FAIL {wasm}: can't compare its exports with {lst} ({e})", file=sys.stderr)
        sys.exit(2)
    missing, extra = sorted(want - got), sorted(got - want - ALLOWED)
    if missing or extra:
        print(f"FAIL {wasm}: its exports are not {lst} (a wasm built from other sources?)"
              + (f"\n  missing: {' '.join(missing)}" if missing else "")
              + (f"\n  extra: {' '.join(extra)}" if extra else ""), file=sys.stderr)
        sys.exit(1)
    print(f"exports ok: {wasm}: the {len(want)} methods of {lst}")


if __name__ == "__main__":
    main()
