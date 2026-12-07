# Sourced by build.sh (POSIX sh, run from contracts/). A wasm in out/ must come from this tree's sources in this run.
# 2026-11-05: a gate passed on a stale trading-account wasm that another tree had built into a shared
# CARGO_TARGET_DIR. Cargo's fingerprints for workspace members do not depend on the tree's path, so that build looked
# fresh here and was not recompiled. Test: scripts/build_guards_test.py.

# own_target: refuse (exit 2) a CARGO_TARGET_DIR that is not this tree's own contracts/target.
own_target() {
  [ -z "${CARGO_TARGET_DIR:-}" ] && return 0
  own="$(pwd -P)/target"
  if [ -d "$CARGO_TARGET_DIR" ]; then
    given="$(cd "$CARGO_TARGET_DIR" && pwd -P)"
  else
    given="$CARGO_TARGET_DIR"
  fi
  [ "$given" = "$own" ] && return 0
  echo "build.sh: CARGO_TARGET_DIR=$CARGO_TARGET_DIR refused: only this tree's own target ($own). A target shared with another tree can hand this build that tree's wasm as fresh." >&2
  exit 2
}

# compiled <crate> <build log>: fail (exit 2) unless the log shows <crate> compiled in this run. build.sh's b() cleans
# the crate's wasm artifacts first, so a run that did not compile it built nothing from these sources. Every crate b()
# builds: 2026-11-25, a factory wasm built from an older commit into the same target (plain `cargo near build`, past
# build.sh) was reused and measured on; only the TA was checked then.
compiled() {
  grep -qF "Compiling $1 " "$2" && return 0
  echo "build.sh: $1 was not compiled in this run ($2): its wasm may be stale" >&2
  exit 2
}
