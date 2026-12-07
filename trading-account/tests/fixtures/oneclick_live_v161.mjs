// Records contracts/trading-account/tests/fixtures/oneclick_live_v161.json: one LIVE 1Click withdraw
// quote (dry:false, never funded) bound to a trading account, signed message built as oneclick_vectors.mjs.
// usage: node oneclick_live_v161.mjs <trading-account-id>   (writes live-wd.json in the cwd)
import { createHash, createPublicKey, verify } from "node:crypto";
import { writeFileSync } from "node:fs";
const A = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const b58d = (s) => { let n = 0n; for (const c of s) n = n * 58n + BigInt(A.indexOf(c)); const h = n.toString(16); const b = Buffer.from(h.length % 2 ? "0" + h : h, "hex"); const z = s.match(/^1*/)[0].length; return Buffer.concat([Buffer.alloc(z), b]); };
const b58e = (buf) => { let n = BigInt("0x" + Buffer.from(buf).toString("hex")); let s = ""; while (n > 0n) { s = A[Number(n % 58n)] + s; n /= 58n; } for (const x of buf) { if (x) break; s = "1" + s; } return s; };
const stable = (v) => Array.isArray(v) ? "[" + v.map(stable).join(",") + "]" : v && typeof v === "object" ? "{" + Object.keys(v).sort().filter((k) => v[k] !== undefined).map((k) => JSON.stringify(k) + ":" + stable(v[k])).join(",") + "}" : JSON.stringify(v);
const MANAGER = "reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
const pk = createPublicKey({ key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), b58d(MANAGER)]), format: "der", type: "spki" });
const TA = process.argv[2];
const reqBody = { dry: false, swapType: "EXACT_INPUT", slippageTolerance: 100, originAsset: "nep141:wrap.near", depositType: "INTENTS",
  destinationAsset: "nep141:sol-5ce3bf3a31af18be40ba30f721101b4341690186.omft.near", amount: "1000000000000000000000000", refundTo: TA, refundType: "ORIGIN_CHAIN",
  recipient: "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM", recipientType: "DESTINATION_CHAIN", deadline: new Date(Date.now() + 3600e3).toISOString() };
const res = await fetch("https://1click.chaindefuser.com/v0/quote", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(reqBody) });
const r = await res.json();
if (!r.signature) { console.error(res.status, JSON.stringify(r)); process.exit(1); }
const q = r.quoteRequest, o = r.quote, u = (x) => x || undefined;
const req = { dry: q.dry, swapType: q.swapType, slippageTolerance: q.slippageTolerance, originAsset: q.originAsset, depositType: q.depositType, destinationAsset: q.destinationAsset, amount: q.amount, refundTo: q.refundTo, refundType: q.refundType, recipient: q.recipient, recipientType: q.recipientType, deadline: q.deadline, quoteWaitingTimeMs: u(q.quoteWaitingTimeMs), referral: u(q.referral), customRecipientMsg: u(q.customRecipientMsg) };
const base = { amountIn: o.amountIn, amountInFormatted: o.amountInFormatted, amountInUsd: o.amountInUsd, minAmountIn: o.minAmountIn, amountOut: o.amountOut, amountOutFormatted: o.amountOutFormatted, amountOutUsd: o.amountOutUsd, minAmountOut: o.minAmountOut };
const quote = { ...base, depositAddress: u(o.depositAddress), depositMemo: u(o.depositMemo), deadline: u(o.deadline), timeWhenInactive: u(o.timeWhenInactive), timeEstimate: u(o.timeEstimate), refundFee: u(o.refundFee), withdrawFee: u(o.withdrawFee) };
const signed_quote = stable({ ...req, ...quote, timestamp: r.timestamp });
const message = b58e(createHash("sha256").update(signed_quote).digest());
const okSig = verify(null, Buffer.from(message), pk, b58d(r.signature.replace("ed25519:", "")));
console.log("sig ok:", okSig);
console.log(signed_quote);
writeFileSync("live-wd.json", JSON.stringify({ name: "v161-live-wd-default-key", ta: TA, signed_quote, signature: r.signature, message, recorded: new Date().toISOString() }, null, 1));
