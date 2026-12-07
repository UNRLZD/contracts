#!/usr/bin/env python3
"""state_snapshot.py <account>... | --all: snapshots mainnet contract state for the sandbox venue tests.

Writes contracts/tests/fixtures/venues/<account>.state.json: every key of the account's state (view_state, prefix ""),
with the account, the block height and hash it was read at, the account's storage_usage at that block, the RPC that
served it and the command that refreshes it. `--all` re-snapshots every fixture this script wrote (those with an
"account_id"), one after the other.

Why snapshots (2026-10-08): the public RPCs refuse view_state for an account whose state (storage_usage minus its
own code) is over 50,000 B, for EVERY prefix (the check is on the account, before the prefix is read):
patata.gaypad.j1-racing.near (51,053 B, a global-contract user) is refused by free.rpc.fastnear.com,
rpc.mainnet.fastnear.com, archival-rpc.mainnet.fastnear.com and rpc.mainnet.near.org; rpc.intea.rs served it. A
factory and its tokens are read together, so a snapshot of one next to a live read of another would be an
inconsistent pair: the venue tests' imports are snapshotted together. Each provider is tried in turn.
"""
import json
import os
import sys
import time
import urllib.request

RPCS = [
    "https://free.rpc.fastnear.com",
    "https://rpc.mainnet.fastnear.com",
    "https://rpc.intea.rs",
    "https://rpc.mainnet.near.org",
]
DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests", "fixtures", "venues")
CMD = "python3 contracts/scripts/state_snapshot.py --all"


def call(url, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "query", "params": params}).encode()
    req = urllib.request.Request(url, body, {"content-type": "application/json", "user-agent": "unrlzd-tests"})
    with urllib.request.urlopen(req, timeout=60) as r:
        return json.load(r)


def snapshot(account):
    errs = []
    for url in RPCS:
        try:
            st = call(url, {"request_type": "view_state", "finality": "final", "account_id": account, "prefix_base64": ""})
            if "result" not in st:
                errs.append(f"{url}: {st.get('error', {}).get('cause', {}).get('name', st)}")
                continue
            r = st["result"]
            acc = call(url, {"request_type": "view_account", "block_id": r["block_hash"], "account_id": account})
            if "result" not in acc:
                errs.append(f"{url} view_account: {acc.get('error')}")
                continue
            out = {
                "account_id": account,
                "block_height": r["block_height"],
                "block_hash": r["block_hash"],
                "storage_usage": acc["result"]["storage_usage"],
                "rpc": url,
                "refresh": CMD,
                "values": r["values"],
            }
            path = os.path.join(DIR, f"{account}.state.json")
            with open(path, "w") as f:
                json.dump(out, f, indent=0)
                f.write("\n")
            print(f"{account}: {len(r['values'])} keys at block {r['block_height']} from {url}")
            return
        except Exception as e:  # a provider down or slow: the next one
            errs.append(f"{url}: {e}")
        finally:
            time.sleep(1.2)
    sys.exit(f"{account}: no RPC served its state: {errs}")


def main():
    args = sys.argv[1:]
    if args == ["--all"]:
        args = []
        for name in sorted(os.listdir(DIR)):
            if name.endswith(".state.json"):
                with open(os.path.join(DIR, name)) as f:
                    if "account_id" in json.load(f):
                        args.append(name[: -len(".state.json")])
    if not args:
        sys.exit(__doc__)
    for a in args:
        snapshot(a)


if __name__ == "__main__":
    main()
