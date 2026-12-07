#!/usr/bin/env python3
"""Rhea classic pool-list check (ta-final-plan §5.15 CS-I8): every pool id's tokens at an old block equal its tokens
now, and the pool count never fell. Evidence for the pair index of packages/fire-terms; re-run after any code change
on v2.ref-finance.near. Read-only, public RPC (FastNEAR live + archival, paced).

    python3 contracts/scripts/rhea-pool-index-check.py <old_block_height>
"""
import json,base64,urllib.request,time,sys
def q(url, params):
    body=json.dumps({"jsonrpc":"2.0","id":1,"method":"query","params":params}).encode()
    for t in range(8):
        try:
            r=json.load(urllib.request.urlopen(urllib.request.Request(url,body,{"content-type":"application/json"}),timeout=60))
            if 'result' in r: return r['result']
            err=r.get('error')
        except Exception as e: err=str(e)
        time.sleep(2*(t+1))
    raise SystemExit(f"fail {params} {err}")
def view(url, method, args, block=None):
    p={"request_type":"call_function","account_id":"v2.ref-finance.near","method_name":method,"args_base64":base64.b64encode(json.dumps(args).encode()).decode()}
    if block: p["block_id"]=block
    else: p["finality"]="final"
    r=q(url,p); return json.loads(bytes(r['result']).decode()), r['block_height']
def pools(url, block):
    n,h=view(url,"get_number_of_pools",{},block); out=[]
    for s in range(0,n,500):
        page,_=view(url,"get_pools",{"from_index":s,"limit":500},block); out+= [tuple(p['token_account_ids']) for p in page]; time.sleep(2.5 if block else 0.3)
    return n,h,out
ARCH="https://archival-rpc.mainnet.fastnear.com"; LIVE="https://rpc.mainnet.fastnear.com"
old=int(sys.argv[1])
n0,h0,p0=pools(ARCH,old); n1,h1,p1=pools(LIVE,None)
diff=[i for i in range(min(n0,n1)) if p0[i]!=p1[i]]
print(f"block {h0}: {n0} pools; block {h1}: {n1} pools; count fell: {n1<n0}; ids with changed tokens: {len(diff)} {diff[:10]}")
