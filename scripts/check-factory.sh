#!/bin/sh
# Read-only factory deploy check (docs/mainnet-runbook.md §2, V170-MAINNET-ROLLOUT-RUNBOOK.md).
# Fails closed (exit 1) unless ALL of:
#  - the factory account's own code hash == expected factory_code_hash (the audited factory.wasm),
#  - get_config().code_hash == the expected file's account_code_hash (the audited
#    trading_account.wasm build record; v1.4.6: pinned, so passing get_config's own hash can't
#    pass by definition). An <account_code_hash> argument, if given, must ALSO equal it,
#  - admin, wrap, fee_recipient, the exact fee_bps and the exact dex_allowlist (ids + kinds, any
#    order) == expected,
#  - at most TWO RheaDcl entries (the factory 1.3.0 rule),
#  - fee_bps <= max_fee_bps, and the factory id is <= 47 chars (else every account name is invalid),
#  - get_admin_state: no pending code/admin/verifier/allowlist/fee proposals, creation not paused,
#    nothing revoked, and code_timelock_ns == explicitly pinned expected code_timelock_ns
#    ("0" for Factory 1.4.0+, "86400000000000" for Factory 1.3.0; UNR-FS-10: no silent 24 h default),
#  - get_approved_code_hashes == [account_code_hash] when expected says "signed_code": true, else [],
#  - get_signed_config().verifier == expected verifier (default "intents.near"; UNR-FS-11),
#  - Factory 1.4.0+ (UNR-FS-11):
#      * get_factory_code_state(): version == expected factory_version (default "1.4.0"),
#        pending == null, staged == false, lever_timelock_ns == expected (default "0"),
#      * get_code_kind() == expected code_kind ({"platform":true,"lazy":false} on mainnet) &
#        min_funding() == expected min_funding ("200000000000000000000000" = 0.2 NEAR on mainnet),
#      * get_platform_pages(["venues:0".."venues:7","cosign"]) & get_platform_index("overlay_rows"):
#        zero DexKind::Adapter overlay venues (unless allow_adapter_overlays: true),
#        cosign disabled at launch (unless cosign_enabled: true), expected restrict array (default []),
#  - Sputnik DAO policy (UNR-FS-11): when admin == admin_multisig, admin_multisig::get_policy()
#    is live with >= 2 council members, approve permission, and threshold in [2, len(council)].
# Usage: RPC=https://rpc.mainnet.near.org ./check-factory.sh <factory> <expected.json> [account_code_hash|-]
#   <expected.json>: the pinned values (required; kept OUTSIDE this published tree, e.g. the
#   monorepo's deploy/contracts/mainnet.expected.json, because it holds this tree's own build
#   hashes). EXPECTED_ADMIN overrides its admin.
# Offline: FACTORY_CONFIG_JSON=<file with get_config output> FACTORY_ACCOUNT_CODE_HASH=<hash> \
#   FACTORY_ADMIN_STATE_JSON=<file> FACTORY_APPROVED_JSON=<file> \
#   [FACTORY_CODE_STATE_JSON=<file>] [FACTORY_CODE_KIND_JSON=<file>] \
#   [FACTORY_MIN_FUNDING_JSON=<file>] [FACTORY_SIGNED_CONFIG_JSON=<file>] \
#   [FACTORY_PLATFORM_PAGES_JSON=<file>] [FACTORY_OVERLAY_ROWS_JSON=<file>] \
#   [FACTORY_DAO_POLICY_JSON=<file>] ./check-factory.sh - <expected.json> [hash]
set -e
fail() { echo "FAIL: $*"; exit 1; }
factory=$1
[ -n "$factory" ] || fail "usage: check-factory.sh <factory> <expected.json> [account_code_hash|-]"
expected=$2
[ -n "$expected" ] || fail "missing <expected.json> (the pinned deploy values)"
account_hash=${3:--}
[ -f "$expected" ] || fail "expected-values file not found: $expected"
offline=0
has_offline_env=0
for _v in "$FACTORY_CONFIG_JSON" "$FACTORY_ACCOUNT_CODE_HASH" "$FACTORY_ADMIN_STATE_JSON" \
  "$FACTORY_APPROVED_JSON" "$FACTORY_CODE_STATE_JSON" "$FACTORY_CODE_KIND_JSON" \
  "$FACTORY_MIN_FUNDING_JSON" "$FACTORY_SIGNED_CONFIG_JSON" "$FACTORY_PLATFORM_PAGES_JSON" \
  "$FACTORY_OVERLAY_ROWS_JSON" "$FACTORY_DAO_POLICY_JSON"; do
  [ -n "$_v" ] && has_offline_env=1
done
# UNR-FS-55: strict separation between offline fixture mode (factory="-" and RPC unset) and live RPC mode
if [ "$factory" = "-" ]; then
  [ -z "$RPC" ] || fail "offline fixture mode (factory='-') must not be combined with RPC"
  [ -n "$FACTORY_CONFIG_JSON" ] || fail "offline fixture mode requires FACTORY_CONFIG_JSON"
  offline=1
else
  [ "$has_offline_env" -eq 0 ] || fail "FACTORY_*_JSON / FACTORY_ACCOUNT_CODE_HASH offline overrides are forbidden when checking live factory '$factory'"
fi
if [ "$offline" -eq 1 ]; then
  cfg=$(cat "$FACTORY_CONFIG_JSON") || fail "cannot read $FACTORY_CONFIG_JSON"
  code=${FACTORY_ACCOUNT_CODE_HASH:-}
  adm=$(cat "${FACTORY_ADMIN_STATE_JSON:-/dev/null}" 2>/dev/null || true)
  appr=$(cat "${FACTORY_APPROVED_JSON:-/dev/null}" 2>/dev/null || true)
  fcs=$(cat "${FACTORY_CODE_STATE_JSON:-/dev/null}" 2>/dev/null || true)
  ck=$(cat "${FACTORY_CODE_KIND_JSON:-/dev/null}" 2>/dev/null || true)
  mf=$(cat "${FACTORY_MIN_FUNDING_JSON:-/dev/null}" 2>/dev/null || true)
  sc=$(cat "${FACTORY_SIGNED_CONFIG_JSON:-/dev/null}" 2>/dev/null || true)
  pp=$(cat "${FACTORY_PLATFORM_PAGES_JSON:-/dev/null}" 2>/dev/null || true)
  ov=$(cat "${FACTORY_OVERLAY_ROWS_JSON:-/dev/null}" 2>/dev/null || true)
  dp=$(cat "${FACTORY_DAO_POLICY_JSON:-/dev/null}" 2>/dev/null || true)
else
  [ -n "$RPC" ] || fail "set RPC to the network RPC URL"
  fin=${FINALITY:-final}
  case "$fin" in
    final | optimistic) ;;
    *) fail "FINALITY must be 'final' or 'optimistic' (got '$fin')" ;;
  esac
  if [ "$fin" != "final" ]; then
    RPC_CHECK="$RPC" python3 -c '
import os, sys, urllib.parse
u = urllib.parse.urlparse(os.environ["RPC_CHECK"])
ok = (
    u.scheme == "http"
    and u.username is None
    and u.password is None
    and (u.hostname or "").lower() in ("127.0.0.1", "localhost", "::1")
)
sys.exit(0 if ok else 1)
' || fail "FINALITY=$fin is only allowed against loopback sandbox RPC URLs (got RPC=$RPC)"
  fi
  q() { curl -sf -H 'content-type: application/json' -d "$1" "$RPC" || fail "RPC request failed"; }
  cfg=$(q "$(printf '{"jsonrpc":"2.0","id":1,"method":"query","params":{"request_type":"call_function","finality":"%s","account_id":"%s","method_name":"get_config","args_base64":"e30="}}' "$fin" "$factory")" |
    python3 -c 'import json,sys; print(bytes(json.load(sys.stdin)["result"]["result"]).decode())') || fail "get_config failed"
  code=$(q "$(printf '{"jsonrpc":"2.0","id":1,"method":"query","params":{"request_type":"view_account","finality":"%s","account_id":"%s"}}' "$fin" "$factory")" |
    python3 -c 'import json,sys; print(json.load(sys.stdin)["result"]["code_hash"])') || fail "view_account failed"
  # 1.3.0+ / 1.4.0+ views; empty = missing or error (evaluated fail-closed below)
  view_acct() {
    acct=$1; meth=$2; args_b64=${3:-e30=}
    curl -sf -H 'content-type: application/json' -d "$(printf '{"jsonrpc":"2.0","id":1,"method":"query","params":{"request_type":"call_function","finality":"%s","account_id":"%s","method_name":"%s","args_base64":"%s"}}' "$fin" "$acct" "$meth" "$args_b64")" "$RPC" |
      python3 -c 'import json,sys; r=json.load(sys.stdin).get("result") or {}; print(bytes(r["result"]).decode() if "result" in r else "")' 2>/dev/null || true
  }
  view() { view_acct "$factory" "$1" "${2:-e30=}"; }
  adm=$(view get_admin_state)
  appr=$(view get_approved_code_hashes)
  fcs=$(view get_factory_code_state)
  ck=$(view get_code_kind)
  mf=$(view min_funding)
  sc=$(view get_signed_config)
  # {"pages":["venues:0","venues:1","venues:2","venues:3","venues:4","venues:5","venues:6","venues:7","cosign"]}
  pages_args=$(printf '{"pages":["venues:0","venues:1","venues:2","venues:3","venues:4","venues:5","venues:6","venues:7","cosign"]}' | base64 | tr -d '\n')
  pp=$(view get_platform_pages "$pages_args")
  ov_args=$(printf '{"table":"overlay_rows","limit":256}' | base64 | tr -d '\n')
  ov=$(view get_platform_index "$ov_args")
  dao_acct=$(EXPECTED_FILE="$expected" python3 -c '
import json, os
e = json.load(open(os.environ["EXPECTED_FILE"]))
ms = e.get("admin_multisig") or ""
admin = os.environ.get("EXPECTED_ADMIN") or e.get("admin") or ""
print(ms if ms and admin == ms else "")
')
  if [ -n "$dao_acct" ]; then
    dp=$(view_acct "$dao_acct" get_policy)
  else
    dp=""
  fi
fi
printf '%s' "$cfg" | \
  OFFLINE="$offline" \
  ADMIN_STATE="$adm" \
  APPROVED="$appr" \
  FACTORY_CODE_STATE="$fcs" \
  CODE_KIND="$ck" \
  MIN_FUNDING="$mf" \
  SIGNED_CONFIG="$sc" \
  PLATFORM_PAGES="$pp" \
  OVERLAY_ROWS="$ov" \
  DAO_POLICY="$dp" \
  FACTORY_ID="$factory" \
  ACCOUNT_HASH="$account_hash" \
  FACTORY_CODE="$code" \
  EXPECTED_FILE="$expected" \
  python3 -c '
import json, os, sys
c = json.load(sys.stdin)
e = json.load(open(os.environ["EXPECTED_FILE"]))
offline = os.environ.get("OFFLINE") == "1"
admin = os.environ.get("EXPECTED_ADMIN") or e.get("admin") or ""
ms = e.get("admin_multisig") or ""
problems = []

def parse_opt(env_name):
    raw = os.environ.get(env_name) or ""
    if not raw.strip():
        return None
    try:
        return json.loads(raw)
    except ValueError:
        return "__INVALID__"

factory = os.environ.get("FACTORY_ID", "")
if factory != "-" and len(factory) > 47:
    problems.append("factory id %s is %d chars (max 47: 16 hex + \".\" + id must fit 64)" % (factory, len(factory)))
def norm(lst):
    return sorted((d["id"], json.dumps(d["kind"], sort_keys=True)) for d in lst)
if not admin:
    problems.append("expected admin not set (fill it in the expected file or set EXPECTED_ADMIN)")
elif c.get("admin") != admin:
    problems.append("admin %s != expected %s" % (c.get("admin"), admin))
if c.get("wrap") != e["wrap"]:
    problems.append("wrap %s != expected %s" % (c.get("wrap"), e["wrap"]))
if norm(c["dex_allowlist"]) != norm(e["dex_allowlist"]):
    problems.append("dex_allowlist %s != expected %s" % (norm(c["dex_allowlist"]), norm(e["dex_allowlist"])))
n_dcl = sum(1 for d in c["dex_allowlist"] if d["kind"] == "RheaDcl")
if n_dcl > 2:
    problems.append("%d RheaDcl entries (max 2, the factory 1.3.0 rule)" % n_dcl)
fee = c["fee_config"]
if int(fee["fee_bps"]) > int(e.get("max_fee_bps", 100)):
    problems.append("fee_bps %s > %s" % (fee["fee_bps"], e.get("max_fee_bps", 100)))
# v1.4.6 (RA6-5): the expected fee_bps must be a JSON integer (no "75" / 75.9 coercion)
if type(e.get("fee_bps")) is not int or type(fee.get("fee_bps")) is not int or fee["fee_bps"] != e["fee_bps"]:
    problems.append("fee_bps %s != expected %s" % (fee["fee_bps"], e.get("fee_bps", "(not pinned)")))
if not e.get("fee_recipient") or fee["fee_recipient"] != e["fee_recipient"]:
    problems.append("fee_recipient %s != expected %s" % (fee["fee_recipient"], e.get("fee_recipient") or "(not pinned)"))
pinned = e.get("account_code_hash") or ""
arg = os.environ["ACCOUNT_HASH"]
if not pinned:
    problems.append("account_code_hash not pinned in the expected file (the audited build record)")
elif c.get("code_hash") != pinned:
    problems.append("account code_hash %s != pinned %s" % (c.get("code_hash"), pinned))
if arg != "-" and arg != pinned:
    problems.append("account code_hash argument %s != pinned %s" % (arg, pinned or "(none)"))

# UNR-FS-10: code_timelock_ns must be explicitly pinned (no silent 24 h default)
raw_tl = e.get("code_timelock_ns")
want_tl = None if (raw_tl is None or str(raw_tl).strip() == "") else str(raw_tl)
if want_tl is None:
    problems.append("code_timelock_ns not pinned in expected file (\"0\" for factory 1.4.0+, \"86400000000000\" for 1.3.0)")

# Determine whether this expected file targets Factory 1.4.0+
def ver_ge(a, b):
    try:
        return tuple(int(x) for x in str(a).split(".")[:3]) >= tuple(int(x) for x in str(b).split(".")[:3])
    except ValueError:
        return False

fcs = parse_opt("FACTORY_CODE_STATE")
is_v140 = (
    (e.get("factory_version") is not None and ver_ge(e.get("factory_version"), "1.4.0"))
    or want_tl == "0"
    or e.get("code_kind") is not None
    or e.get("min_funding") is not None
    or (isinstance(fcs, dict) and ver_ge(fcs.get("version", ""), "1.4.0"))
)

# factory 1.3.0+ admin state
st = parse_opt("ADMIN_STATE")
if not isinstance(st, dict):
    problems.append("get_admin_state unreadable (not a 1.3.0+ factory?)")
else:
    if want_tl is not None and str(st.get("code_timelock_ns")) != want_tl:
        problems.append("code_timelock_ns %s != expected %s" % (st.get("code_timelock_ns"), want_tl))
    if st.get("pending_code") is not None:
        problems.append("pending code proposal %s" % json.dumps(st.get("pending_code")))
    if st.get("pending_admin") is not None:
        problems.append("pending admin %s" % st.get("pending_admin"))
    if st.get("pending_verifier") is not None:
        problems.append("pending verifier %s" % json.dumps(st.get("pending_verifier")))
    for k in ("pending_dex_allowlist", "pending_fee_config", "resume_eta_ns", "revoked_code"):
        if k in st and st.get(k) is not None:
            problems.append("%s %s" % (k, json.dumps(st.get(k))))
    if st.get("creation_paused") is True:
        problems.append("creation_paused")

approved = parse_opt("APPROVED")
want_appr = [pinned] if e.get("signed_code") is True and pinned else []
if approved != want_appr:
    problems.append("approved code hashes %s != expected %s" % (json.dumps(approved), json.dumps(want_appr)))

if os.environ.get("FACTORY_CODE") != e["factory_code_hash"]:
    problems.append("factory code %s != audited factory.wasm %s" % (os.environ.get("FACTORY_CODE") or "(unknown)", e["factory_code_hash"]))

# UNR-FS-11 (1): Factory 1.4.0 code-upgrade lever state (get_factory_code_state)
if is_v140 and (not offline or fcs is not None or e.get("factory_version") is not None):
    if not isinstance(fcs, dict):
        problems.append("get_factory_code_state unreadable (not a 1.4.0 factory?)")
    else:
        want_ver = str(e.get("factory_version") or "1.4.0")
        if fcs.get("version") != want_ver:
            problems.append("factory version %s != expected %s" % (fcs.get("version"), want_ver))
        if fcs.get("pending") is not None:
            problems.append("armed factory code lever: pending %s" % json.dumps(fcs.get("pending")))
        if fcs.get("staged") is not False:
            problems.append("armed factory code lever: staged=%s" % json.dumps(fcs.get("staged")))
        want_ltl = str(e.get("lever_timelock_ns", "0"))
        if str(fcs.get("lever_timelock_ns")) != want_ltl:
            problems.append("lever_timelock_ns %s != expected %s" % (fcs.get("lever_timelock_ns"), want_ltl))
elif isinstance(fcs, dict):
    if fcs.get("pending") is not None:
        problems.append("armed factory code lever: pending %s" % json.dumps(fcs.get("pending")))
    if fcs.get("staged") is True:
        problems.append("armed factory code lever: staged=true")

# UNR-FS-11 (2): CodeKind & min_funding (Factory 1.4.0+)
ck = parse_opt("CODE_KIND")
mf = parse_opt("MIN_FUNDING")
enforce_kind = e.get("code_kind") is not None or (is_v140 and bool(ms))
if enforce_kind and (not offline or ck is not None or e.get("code_kind") is not None):
    want_ck = e.get("code_kind") if e.get("code_kind") is not None else {"platform": True, "lazy": False}
    if not isinstance(ck, dict) or ck != want_ck:
        problems.append("code_kind %s != expected %s" % (json.dumps(ck), json.dumps(want_ck)))
enforce_mf = e.get("min_funding") is not None or (is_v140 and bool(ms))
if enforce_mf and (not offline or mf is not None or e.get("min_funding") is not None):
    want_mf = str(e.get("min_funding") if e.get("min_funding") is not None else "200000000000000000000000")
    if mf is None or mf == "__INVALID__" or str(mf) != want_mf:
        problems.append("min_funding %s != expected %s" % (json.dumps(mf), want_mf))

# UNR-FS-11 (4): Active intents verifier (get_signed_config().verifier)
sc = parse_opt("SIGNED_CONFIG")
enforce_verifier = (not offline) or (sc is not None) or (e.get("verifier") is not None)
if enforce_verifier:
    want_verif = str(e.get("verifier") or "intents.near")
    if not isinstance(sc, dict):
        problems.append("get_signed_config unreadable (cannot verify active verifier)")
    elif sc.get("verifier") != want_verif:
        problems.append("active verifier %s != expected %s" % (sc.get("verifier"), want_verif))

# UNR-FS-11 (3): Platform config pages (venues:0..7, cosign, restrict) & overlay_rows
pp = parse_opt("PLATFORM_PAGES")
ov = parse_opt("OVERLAY_ROWS")
if is_v140 and (not offline or pp is not None or ov is not None):
    if not isinstance(pp, dict) or not isinstance(pp.get("pages"), dict) or not isinstance(pp.get("restrict"), list):
        problems.append("get_platform_pages unreadable (cannot verify venues:0..7 / cosign / restrict)")
    else:
        pages = pp["pages"]
        allow_adapters = e.get("allow_adapter_overlays") is True
        if not allow_adapters:
            for idx in range(8):
                pname = "venues:%d" % idx
                if pname not in pages:
                    problems.append("%s missing from get_platform_pages response" % pname)
                    continue
                raw_page = pages.get(pname)
                if raw_page is None:
                    continue
                if not isinstance(raw_page, str):
                    problems.append("%s page is not a JSON string" % pname)
                    continue
                try:
                    pobj = json.loads(raw_page)
                except ValueError:
                    problems.append("%s page contains invalid JSON" % pname)
                    continue
                if not isinstance(pobj, dict) or not isinstance(pobj.get("entries"), list):
                    problems.append("%s page missing entries list" % pname)
                else:
                    for ent in pobj["entries"]:
                        fam = ent.get("family") if isinstance(ent, dict) else None
                        if fam == "Adapter" or (isinstance(fam, dict) and "Adapter" in fam):
                            problems.append("unexpected Adapter overlay venue in %s: %s" % (pname, ent.get("id")))
        if "cosign" not in pages:
            problems.append("cosign missing from get_platform_pages response")
        cosign_raw = pages.get("cosign")
        if cosign_raw is not None and e.get("cosign_enabled") is not True:
            if not isinstance(cosign_raw, str):
                problems.append("cosign page is not a JSON string")
            else:
                try:
                    cobj = json.loads(cosign_raw)
                except ValueError:
                    problems.append("cosign page contains invalid JSON")
                    cobj = None
                if not isinstance(cobj, dict):
                    problems.append("cosign page is not a JSON object")
                else:
                    for role_name, rval in cobj.items():
                        if role_name == "max_age":
                            continue
                        if isinstance(rval, dict) and rval.get("on") is True:
                            problems.append("cosign role %s is enabled (expected off at launch)" % role_name)
        want_restrict = e.get("platform_restrictions") if isinstance(e.get("platform_restrictions"), list) else []
        if pp["restrict"] != want_restrict:
            problems.append("platform restrict %s != expected %s" % (json.dumps(pp["restrict"]), json.dumps(want_restrict)))
    if (not offline or ov is not None) and e.get("allow_adapter_overlays") is not True:
        if not isinstance(ov, dict) or not isinstance(ov.get("items"), list):
            problems.append("get_platform_index(overlay_rows) unreadable")
        else:
            if len(ov["items"]) >= 256 or ov.get("next") is not None or ov.get("cursor") is not None:
                problems.append("overlay_rows page limit reached (%d items); inspect all pages" % len(ov["items"]))
            for item in ov["items"]:
                if isinstance(item, list) and len(item) >= 3:
                    fam = item[2]
                    if fam == "Adapter" or (isinstance(fam, dict) and "Adapter" in fam):
                        problems.append("unexpected Adapter in overlay_rows: %s" % item[0])

# UNR-FS-11 (5) + UNR-FSG-10 + UNR-FSD-04 + UNR-FSD-49: Sputnik DAO policy liveness, role-wide audit, & full VotePolicy validation
dp = parse_opt("DAO_POLICY")
if ms and admin == ms and (not offline or dp is not None):
    if not isinstance(dp, dict) or not isinstance(dp.get("roles"), list):
        problems.append("DAO policy unreadable on %s (get_policy failed)" % ms)
    else:
        EXEC_LABELS = (
            "policy",
            "policy_add_or_update_role",
            "policy_remove_role",
            "policy_update_default_vote_policy",
            "policy_update_parameters",
            "add_member_to_role",
            "remove_member_from_role",
            "upgrade_self",
            "upgrade_remote",
            "config",
            "set_vote_token",
            "transfer",
            "factory_info_update",
            "add_bounty",
            "bounty_done",
        )

        def perm_matches(perms_list, lbl, act):
            if not isinstance(perms_list, list):
                return False
            for p in perms_list:
                if not isinstance(p, str) or ":" not in p:
                    continue
                kind_p, act_p = p.split(":", 1)
                if kind_p in ("*", lbl) and act_p in ("*", act):
                    return True
            return False

        def group_members(kind_val):
            if not isinstance(kind_val, dict) or set(kind_val.keys()) != {"Group"}:
                return None
            grp = kind_val.get("Group")
            if (
                not isinstance(grp, list)
                or not all(isinstance(m, str) and len(m) > 0 for m in grp)
                or len(set(grp)) != len(grp)
            ):
                return None
            return grp

        want_min_thr = 2
        if "dao_min_threshold" in e:
            raw_min_thr = e["dao_min_threshold"]
            if type(raw_min_thr) is not int or raw_min_thr < 2:
                problems.append("DAO %s expected dao_min_threshold invalid: %s (must be integer >= 2)" % (ms, json.dumps(raw_min_thr)))
                want_min_thr = None
            else:
                want_min_thr = raw_min_thr

        def validate_vp(lbl, vp, role_size):
            if want_min_thr is None:
                return
            if not isinstance(vp, dict):
                problems.append("DAO %s vote_policy[%s] is not an object" % (ms, lbl))
                return
            if vp.get("weight_kind") != "RoleWeight":
                problems.append("DAO %s vote_policy[%s] weight_kind=%s != RoleWeight" % (ms, lbl, json.dumps(vp.get("weight_kind"))))
                return
            raw_q = vp.get("quorum")
            q = None
            if isinstance(raw_q, str) and raw_q.isascii() and raw_q.isdigit():
                q = int(raw_q)
            elif type(raw_q) is int and raw_q >= 0:
                q = raw_q
            if q is None or q < 0 or q > role_size:
                problems.append("DAO %s vote_policy[%s] quorum invalid: %s (role_size=%d)" % (ms, lbl, json.dumps(raw_q), role_size))
                return
            thr = vp.get("threshold")
            req = None
            if (
                isinstance(thr, list)
                and len(thr) == 2
                and all(type(x) is int for x in thr)
                and thr[1] > 0
                and 0 < thr[0] <= thr[1]
            ):
                req = min((thr[0] * role_size) // thr[1] + 1, role_size)
            elif isinstance(thr, str) and thr.isascii() and thr.isdigit():
                req = int(thr)
            elif type(thr) is int and thr >= 0:
                req = thr
            if req is None:
                problems.append("DAO %s vote_policy[%s] threshold invalid: raw=%s (role_size=%d)" % (ms, lbl, json.dumps(thr), role_size))
                return
            effective_req = max(q, req)
            if req < want_min_thr or effective_req > role_size:
                problems.append("DAO %s vote_policy[%s] threshold invalid: required=%s effective=%s (role_size=%d, quorum=%d, threshold=%s)" % (ms, lbl, req, effective_req, role_size, q, json.dumps(thr)))

        for role in dp["roles"]:
            if not isinstance(role, dict):
                problems.append("DAO %s has malformed role entry" % ms)
                continue
            r_name = role.get("name")
            if not isinstance(r_name, str) or not r_name:
                problems.append("DAO %s has role with missing/invalid name" % ms)
                continue
            if r_name != "council":
                r_perms = role.get("permissions")
                if r_perms is not None and not isinstance(r_perms, list):
                    problems.append("DAO %s non-council role %s has malformed permissions" % (ms, r_name))
                else:
                    for p in r_perms or []:
                        if not isinstance(p, str) or ":" not in p:
                            problems.append("DAO %s non-council role %s has malformed/wildcard permission (%s)" % (ms, r_name, json.dumps(p)))
                            break
                        kind_p, act_p = p.split(":", 1)
                        if act_p in ("*", "VoteApprove", "VoteReject", "VoteRemove"):
                            problems.append("DAO %s non-council role %s can vote (%s) on %s proposals (%s)" % (ms, r_name, act_p, kind_p, p))
                            break
                        if act_p != "AddProposal":
                            problems.append("DAO %s non-council role %s has disallowed action (%s) on %s proposals (%s)" % (ms, r_name, act_p, kind_p, p))
                            break
                r_members = group_members(role.get("kind"))
                if r_members is None or len(r_members) < 1:
                    problems.append("DAO %s non-council role %s has disallowed/empty kind %s (must be non-empty Group)" % (ms, r_name, json.dumps(role.get("kind"))))
                if "vote_policy" in role:
                    r_vp = role["vote_policy"]
                    if not isinstance(r_vp, dict):
                        problems.append("DAO %s non-council role %s vote_policy is not an object" % (ms, r_name))
                    else:
                        r_sz = len(r_members) if r_members is not None else 0
                        for vp_lbl, vp_val in r_vp.items():
                            validate_vp("role[%s].%s" % (r_name, vp_lbl), vp_val, r_sz)

        council_roles = [r for r in dp["roles"] if isinstance(r, dict) and r.get("name") == "council"]
        if len(council_roles) != 1:
            problems.append("DAO %s must have exactly 1 council role (got %d)" % (ms, len(council_roles)))
        council_role = council_roles[0] if len(council_roles) == 1 else None
        members = group_members((council_role or {}).get("kind"))
        if members is None or len(members) < 2:
            problems.append("DAO %s council must have >= 2 unique members in Group (got %s)" % (ms, json.dumps((council_role or {}).get("kind"))))
        else:
            raw_perms = (council_role or {}).get("permissions")
            if raw_perms is None:
                perms = []
            elif not isinstance(raw_perms, list) or not all(isinstance(p, str) for p in raw_perms):
                problems.append("DAO %s council has malformed permissions" % ms)
                perms = []
            else:
                perms = raw_perms
            if not perm_matches(perms, "call", "VoteApprove"):
                problems.append("DAO %s council lacks VoteApprove permission" % ms)
            if "vote_policy" in (council_role or {}):
                raw_vp_map = council_role["vote_policy"]
                if not isinstance(raw_vp_map, dict):
                    problems.append("DAO %s council vote_policy is not an object" % ms)
                    vp_map = None
                else:
                    vp_map = raw_vp_map
            else:
                vp_map = {}
            if vp_map is not None:
                n = len(members)
                checked_lbls = set()
                validate_vp("call", vp_map["call"] if "call" in vp_map else dp.get("default_vote_policy"), n)
                checked_lbls.add("call")
                for lbl in EXEC_LABELS:
                    if perm_matches(perms, lbl, "VoteApprove"):
                        validate_vp(lbl, vp_map[lbl] if lbl in vp_map else dp.get("default_vote_policy"), n)
                        checked_lbls.add(lbl)
                validate_vp("default_vote_policy", dp.get("default_vote_policy"), n)
                for vp_lbl, vp_val in vp_map.items():
                    if vp_lbl not in checked_lbls:
                        validate_vp(vp_lbl, vp_val, n)
            if "dao_council" in e:
                want_council = e["dao_council"]
                if (
                    not isinstance(want_council, list)
                    or len(want_council) < 2
                    or not all(isinstance(m, str) and len(m) > 0 for m in want_council)
                    or len(set(want_council)) != len(want_council)
                ):
                    problems.append("DAO %s expected dao_council invalid: %s" % (ms, json.dumps(want_council)))
                elif sorted(members) != sorted(want_council):
                    problems.append("DAO %s council %s != expected %s" % (ms, sorted(members), sorted(want_council)))

print("admin:", c.get("admin"), "| wrap:", c.get("wrap"), "| fee_bps:", c["fee_config"]["fee_bps"])
print("allowlist:", ", ".join(d["id"] + "=" + (d["kind"] if isinstance(d["kind"], str) else json.dumps(d["kind"], sort_keys=True)) for d in c["dex_allowlist"]))
print("account code_hash:", c.get("code_hash"), "| factory code:", os.environ.get("FACTORY_CODE"))
for p in problems:
    print("FAIL:", p)
sys.exit(1 if problems else 0)
' || exit 1
echo OK
