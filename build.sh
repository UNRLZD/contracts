#!/bin/sh
# Builds all wasm artifacts into contracts/out/ with cargo-near (strips, checks wasm
# features NEAR supports). Usage: ./build.sh
set -e
cd "$(dirname "$0")"
. scripts/build_guards.sh
own_target
mkdir -p out target
top=$(pwd -P)
# b <crate dir> <out name> [extra cargo-near args]: every wasm in out/ is built here, always compiled from these
# sources (build_guards.sh: a fresh-looking artifact may be another tree's or another commit's): the crate's wasm
# artifacts are cleaned, its build log must show it compiled, and a contract's function exports must be its methods,
# scripts/exports/<crate>.txt (mocks: the compile check only). A contract's workspace dependency (owner-auth) is cleaned
# and must compile with it, or a stale rlib of it links in. Its old out/ wasm goes first, so a failed run leaves none.
b() {
  dir=$1; name=$2; crate=${dir##*/}; log="target/build-$name.log"; shift 2
  case $dir in mocks/*) uses= ;; *) uses=owner-auth ;; esac
  rm -f "out/$name.wasm" out/.tmp/*.wasm
  cargo clean --release --target wasm32-unknown-unknown -p "$crate" ${uses:+-p $uses} >/dev/null 2>&1
  (cd "$dir" && cargo near build non-reproducible-wasm --no-abi --locked "$@" --out-dir "$top/out/.tmp" 2>"$top/$log" >/dev/null) ||
    { cat "$log" >&2; exit 1; }
  for c in "$crate" $uses; do compiled "$c" "$log"; done
  [ -z "$uses" ] || python3 scripts/wasm_exports.py out/.tmp/*.wasm "scripts/exports/$crate.txt"
  mv out/.tmp/*.wasm "out/$name.wasm"
}
b trading-account trading_account
b trading-account trading_account_upgrade_test --features upgrade-test
# card queue-contract WP5b (3): a TA whose ending callbacks never complete, for the strand rows (never deployed)
b trading-account trading_account_strand_test --features strand-test
b factory factory
# 1.3.1: a factory whose FACTORY_VERSION differs, for the lever hop in tests/tests/factory_lever.rs
b factory factory_lever_test --features lever-test
for m in mock-ft global-deployer mock-plach gas-burner mock-venue mock-adapter; do b "mocks/$m" "$(echo "$m" | tr - _)"; done
rm -f target/build-*.log
rmdir out/.tmp 2>/dev/null || true
# Gates (docs/contracts/ta-170-size-feasibility.md §1, §7). A deploy never checks the protocol's compile limits: a
# contract past them publishes, burns its N, then every call fails (TooManyBlocksPerContract). scripts/wasm_limits.py
# refuses a wasm past them (<= 5,000 blocks and 196,608 B per function, <= 10,000 functions) and past our caps (its
# self-test runs first). The TA: <= 2,000,000 B, the 1.7.0 target (past one transaction it is published through the
# staged publisher; lib.rs WASM_MAX_BYTES, the callback budgets' loading size, is this number), and <= 40,000 blocks
# (80% of the protocol's 50,000). The factory: one transaction, max_transaction_size 1,572,864 B (protocol 86, read
# 2026-10-05) - 4 KiB, because its lever stages it in one call; <= 40,000 blocks.
python3 scripts/wasm_limits_test.py >/dev/null || { python3 scripts/wasm_limits_test.py; exit 1; }
python3 scripts/wasm_limits.py out/trading_account.wasm 2000000 40000
python3 scripts/wasm_limits.py out/factory.wasm $((1572864 - 4096)) 40000
python3 scripts/wasm_exports.py out/global_deployer.wasm scripts/exports/global-deployer.txt
python3 scripts/wasm_limits.py out/global_deployer.wasm 100000 40000
for f in out/*.wasm; do
  printf '%-40s %8d bytes  sha256(bs58)=%s\n' "$f" "$(wc -c < "$f")" "$(python3 -c "import hashlib,sys;d=hashlib.sha256(open(sys.argv[1],'rb').read()).digest();A='123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';n=int.from_bytes(d,'big');s=''
while n: n,r=divmod(n,58); s=A[r]+s
for b in d:
    if b!=0: break
    s='1'+s
print(s)" "$f")"
done
