#!/usr/bin/env python3
"""Lists every #[private] callback of the trading account at a git revision, one per line as
name(param:Type, ...) with whitespace removed from types (the format of
trading-account/tests/fixtures/private_callbacks_v1_6_0.txt, read by src/tests/v170.rs).
Usage, from the repo root: python3 contracts/scripts/private-callbacks.py <rev>
"""
import sys, subprocess
rev = sys.argv[1]
files = subprocess.run(["git","ls-tree","-r","--name-only",rev,"--","contracts/trading-account/src"],capture_output=True,text=True,check=True).stdout.split()
out = []
for f in sorted(files):
    if not f.endswith(".rs") or "/tests" in f or f.endswith("tests.rs"): continue
    src = subprocess.run(["git","show",f"{rev}:{f}"],capture_output=True,text=True,check=True).stdout
    pos = 0
    for line in src.splitlines(keepends=True):
        start = pos; pos += len(line)
        if line.strip() != "#[private]": continue
        j = src.find("fn ", pos); k = src.find("(", j)
        name = src[j+3:k].strip()
        depth = 0; p = k
        while True:
            c = src[p]
            if c == "(": depth += 1
            elif c == ")":
                depth -= 1
                if depth == 0: break
            p += 1
        parts, d, cur = [], 0, ""
        for c in src[k+1:p]:
            if c in "(<[": d += 1
            if c in ")>]": d -= 1
            if c == "," and d == 0: parts.append(cur); cur = ""
            else: cur += c
        parts.append(cur)
        ps = ["".join(x.split()) for x in parts]
        ps = [x for x in ps if x and x not in ("&mutself", "&self", "self", "mutself")]
        out.append(f"{name}({', '.join(ps)})")
print("\n".join(out))
