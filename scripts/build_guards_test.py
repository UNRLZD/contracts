#!/usr/bin/env python3
"""build_guards_test.py: build.sh builds only into this tree's own target, and fails when the trading account was not
compiled in the run (2026-11-05: a gate passed on a stale TA wasm that another tree had built into a shared
CARGO_TARGET_DIR; cargo's fingerprints for workspace members do not depend on the tree's path, so that build looked
fresh here). Run: python3 scripts/build_guards_test.py"""
import os, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
GUARDS = os.path.join(HERE, "build_guards.sh")
fails = []


def check(name, ok, detail=""):
    print(("ok   " if ok else "FAIL ") + name + (f": {detail}" if detail and not ok else ""))
    if not ok:
        fails.append(name)


# 1. build.sh refuses a CARGO_TARGET_DIR outside this tree, before any cargo step (so within seconds, exit 2)
with tempfile.TemporaryDirectory() as t:
    env = dict(os.environ, CARGO_TARGET_DIR=os.path.join(t, "shared-target"))
    # its own process group, so a build that does start (the red case) is stopped whole, cargo included
    p = subprocess.Popen(["./build.sh"], cwd=ROOT, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                         text=True, start_new_session=True)
    try:
        _, err = p.communicate(timeout=30)
        check("build.sh refuses a target outside this tree", p.returncode == 2 and "refused" in err,
              f"rc={p.returncode} stderr={err[-300:]!r}")
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, 9)
        p.wait()
        check("build.sh refuses a target outside this tree", False, "it started building (no refusal in 30 s)")


def guard(fn, *args, env=None):
    cmd = f'. "{GUARDS}" && {fn} "$@"'
    return subprocess.run(["sh", "-c", cmd, "guard", *args], cwd=ROOT, env=env, capture_output=True, text=True)


# 2. the target check itself: unset and this tree's own target pass, anything else is refused
own = os.path.join(os.path.realpath(ROOT), "target")
base = {k: v for k, v in os.environ.items() if k != "CARGO_TARGET_DIR"}
if os.path.exists(GUARDS):
    check("unset CARGO_TARGET_DIR passes", guard("own_target", env=base).returncode == 0)
    check("this tree's own target passes", guard("own_target", env=dict(base, CARGO_TARGET_DIR=own)).returncode == 0)
    check("relative 'target' passes", guard("own_target", env=dict(base, CARGO_TARGET_DIR="target")).returncode == 0)
    with tempfile.TemporaryDirectory() as t:
        r = guard("own_target", env=dict(base, CARGO_TARGET_DIR=t))
        check("another directory is refused", r.returncode == 2 and "refused" in r.stderr, r.stderr)
        r = guard("own_target", env=dict(base, CARGO_TARGET_DIR=os.path.join(own, "..", "..", "target")))
        check("a sibling tree's target is refused", r.returncode == 2, r.stderr)

    # 3. every crate must have compiled in this run: its build log names it, else its wasm in out/ may be stale
    # (2026-11-25: a factory wasm from an older commit, lacking the by-generation page read, was measured on)
    with tempfile.TemporaryDirectory() as t:
        log = os.path.join(t, "b.log")
        for crate in ["trading-account", "factory", "mock-ft", "global-deployer", "mock-plach", "gas-burner",
                      "mock-venue", "mock-adapter"]:
            open(log, "w").write("    Finished `release` profile [optimized] target(s) in 0.15s\n")
            r = guard("compiled", crate, log, env=base)
            check(f"a run that did not compile {crate} fails", r.returncode == 2 and "not compiled" in r.stderr,
                  f"rc={r.returncode} {r.stderr}")
            open(log, "w").write(f" |    Compiling {crate} v1.7.0 (/x/contracts/{crate})\n")
            check(f"a run that compiled {crate} passes", guard("compiled", crate, log, env=base).returncode == 0)
        # another crate's compile line does not count (the factory's build compiles owner-auth, never the TA)
        open(log, "w").write(" |    Compiling owner-auth v1.7.0 (/x/contracts/owner-auth)\n"
                             " |    Compiling trading-account v1.7.0 (/x/contracts/trading-account)\n")
        r = guard("compiled", "factory", log, env=base)
        check("another crate's compile line does not pass the factory", r.returncode == 2, r.stderr)
else:
    check("scripts/build_guards.sh exists", False, "missing")


# 4. build.sh builds every wasm through b(), and b() cleans the crate, checks it compiled and (contracts) its exports:
# a second `cargo near build` call site is a build that skips them (before 2026-11-25 the mocks, factory and its
# lever variant did)
sh = open(os.path.join(ROOT, "build.sh")).read()
code = [ln for ln in sh.splitlines() if not ln.lstrip().startswith("#")]
check("build.sh has one `cargo near build` call site", sum(ln.count("cargo near build") for ln in code) == 1,
      f"{sum(ln.count('cargo near build') for ln in code)} sites")
start = sh.find("\nb() {")
bfn = sh[start:sh.find("\n}\n", start)] if start >= 0 else ""
for part, why in [("cargo near build", "the build"), ("cargo clean", "the clean"), ("compiled ", "the compile check"),
                  ("wasm_exports.py", "the export check")]:
    check(f"b() runs {why}", part in bfn, "not in b()")

# 5. a contract's function exports must be its source's method set (scripts/exports/<crate>.txt): a wasm lacking one
# (stale: built before the method existed) or with one more (built from other sources) fails, naming them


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


def wasm(funcs):
    """A module whose export section names `funcs` (kind 0) plus what every build.sh wasm also exports (memory, the
    __data_end and __heap_base globals, contract_source_metadata), after a type section and a custom section."""
    ex = [(f, 0) for f in funcs] + [("contract_source_metadata", 0), ("memory", 2), ("__data_end", 3),
                                    ("__heap_base", 3)]
    body = leb(len(ex)) + b"".join(leb(len(n)) + n.encode() + bytes([k]) + leb(i) for i, (n, k) in enumerate(ex))
    return (b"\0asm\x01\0\0\0" + sec(1, leb(1) + b"\x60\x00\x00") + sec(0, b"\x04name" + b"\0" * 9)
            + sec(7, body))


EXPORTS = os.path.join(HERE, "wasm_exports.py")
SOURCE = ["get_platform_pages", "get_platform_pages_gen", "new", "on_create"]
with tempfile.TemporaryDirectory() as t:
    names = os.path.join(t, "factory.txt")
    open(names, "w").write("# the factory's methods\n" + "\n".join(SOURCE) + "\n")

    def exports(m, lst=names):
        p = os.path.join(t, "m.wasm")
        open(p, "wb").write(m)
        return subprocess.run([sys.executable, EXPORTS, p, lst], capture_output=True, text=True)

    r = exports(wasm(SOURCE))
    check("a wasm exporting exactly its source's methods passes", r.returncode == 0, f"rc={r.returncode} {r.stderr}")
    r = exports(wasm([f for f in SOURCE if f != "get_platform_pages_gen"]))
    check("a wasm lacking a source method fails, naming it",
          r.returncode == 1 and "missing: get_platform_pages_gen" in r.stderr, f"rc={r.returncode} {r.stderr}")
    r = exports(wasm(SOURCE + ["get_platform_index_v0"]))
    check("a wasm with an export the source lacks fails, naming it",
          r.returncode == 1 and "extra: get_platform_index_v0" in r.stderr, f"rc={r.returncode} {r.stderr}")
    r = exports(b"not a wasm")
    check("a file that is not a wasm fails closed", r.returncode == 2, f"rc={r.returncode} {r.stderr}")
    r = exports(wasm(SOURCE), os.path.join(t, "absent.txt"))
    check("a missing method list fails closed", r.returncode == 2, f"rc={r.returncode} {r.stderr}")

# 6. the committed method lists name real methods: each is a `pub fn` in its crate's sources
for crate in ["trading-account", "factory"]:
    lst = os.path.join(HERE, "exports", f"{crate}.txt")
    if not os.path.exists(lst):
        check(f"scripts/exports/{crate}.txt exists", False, "missing")
        continue
    want = [ln.strip() for ln in open(lst) if ln.strip() and not ln.lstrip().startswith("#")]
    src = ""
    for d, _, fs in os.walk(os.path.join(ROOT, crate, "src")):
        src += "".join(open(os.path.join(d, f)).read() for f in fs if f.endswith(".rs"))
    unknown = [n for n in want if f"pub fn {n}(" not in src and f"pub fn {n}<" not in src]
    check(f"every name in scripts/exports/{crate}.txt is a pub fn of {crate}", want and not unknown, str(unknown))

# 7. the real build.sh, in a copy of this tree with a fake `cargo` on PATH: the workspace crate linked into the TA and
# the factory (owner-auth) is cleaned with them and must compile in each of their builds, else a stale owner-auth
# rlib links into a freshly compiled contract and both checks above pass
FAKE_CARGO = """#!/bin/sh
echo "$*" >> "$FAKE_CALLS"
[ "$1" = clean ] && exit 0
pkg=$(basename "$PWD")
while [ $# -gt 0 ]; do [ "$1" = --out-dir ] && out=$2; shift; done
case $pkg in trading-account|factory) crates="owner-auth $pkg" ;; *) crates=$pkg ;; esac
for c in $crates; do [ "$c" = "$FAKE_SKIP" ] || echo " |    Compiling $c v0.0.0 (/x/$c)" >&2; done
mkdir -p "$out" && cp "$FAKE_WASMS/$pkg.wasm" "$out/$(echo "$pkg" | tr - _).wasm"
"""
MOCKS = ["mock-ft", "global-deployer", "mock-plach", "gas-burner", "mock-venue", "mock-adapter"]


def lst(crate):
    return [ln.strip() for ln in open(os.path.join(HERE, "exports", f"{crate}.txt"))
            if ln.strip() and not ln.lstrip().startswith("#")]


def fake_build(skip=""):
    with tempfile.TemporaryDirectory() as t:
        tree = os.path.join(t, "contracts")
        os.makedirs(tree)
        subprocess.run(["cp", "-R", os.path.join(ROOT, "build.sh"), os.path.join(ROOT, "scripts"), tree], check=True)
        for d in ["trading-account", "factory"] + [f"mocks/{m}" for m in MOCKS]:
            os.makedirs(os.path.join(tree, d))
        wasms, fbin = os.path.join(t, "wasms"), os.path.join(t, "bin")
        os.makedirs(wasms)
        os.makedirs(fbin)
        for crate in ["trading-account", "factory"]:
            open(os.path.join(wasms, f"{crate}.wasm"), "wb").write(wasm(lst(crate)))
        for m in MOCKS:
            open(os.path.join(wasms, f"{m}.wasm"), "wb").write(wasm([]))
        open(os.path.join(fbin, "cargo"), "w").write(FAKE_CARGO)
        os.chmod(os.path.join(fbin, "cargo"), 0o755)
        calls = os.path.join(t, "calls")
        env = dict(base, PATH=fbin + os.pathsep + base["PATH"], FAKE_CALLS=calls, FAKE_WASMS=wasms, FAKE_SKIP=skip)
        r = subprocess.run(["sh", os.path.join(tree, "build.sh")], env=env, capture_output=True, text=True)
        return r, open(calls).read().splitlines() if os.path.exists(calls) else []


r, calls = fake_build()
# one export check per contract build, counted from build.sh's own `b <dir> <name>` lines outside mocks/ (b() checks a
# contract's exports, never a mock's): a build added there is expected here (W41: a fixed 4 went red when efe001b1f
# added the strand-test TA, the fifth)
builds = [ln.split()[2] for ln in code if ln.split()[:1] == ["b"] and not ln.split()[1].lstrip('"').startswith("mocks/")]
check(f"build.sh with every crate compiled passes, one export check per contract build {builds}",
      builds and r.returncode == 0 and r.stdout.count("exports ok") == len(builds),
      f"rc={r.returncode} exports ok x{r.stdout.count('exports ok')} {r.stderr[-400:]}")
for crate in ["trading-account", "factory"]:
    cleans = [c for c in calls if c.startswith("clean") and f"-p {crate}" in c]
    check(f"the {crate} build cleans owner-auth with it", cleans and all("-p owner-auth" in c for c in cleans), str(cleans))
mock_cleans = [c for c in calls if c.startswith("clean") and "-p mock-ft" in c]
check("a mock build does not clean owner-auth", mock_cleans and not any("owner-auth" in c for c in mock_cleans),
      str(mock_cleans))
r, _ = fake_build(skip="owner-auth")
check("a TA build whose log lacks the owner-auth compile line fails",
      r.returncode == 2 and "owner-auth was not compiled" in r.stderr and "build-trading_account.log" in r.stderr,
      f"rc={r.returncode} {r.stderr[-400:]}")
r, _ = fake_build(skip="factory")
check("a factory build whose log lacks its own compile line fails",
      r.returncode == 2 and "factory was not compiled" in r.stderr, f"rc={r.returncode} {r.stderr[-400:]}")

if fails:
    print(f"{len(fails)} failed")
    sys.exit(1)
print("all passed")
