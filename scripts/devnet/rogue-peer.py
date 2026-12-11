#!/usr/bin/env python3
"""Adversarial peer for devnet tests. Copies the chain from an honest node and
serves a corrupted version of it on the follower sync endpoints.

  tamper  edit a balance without re-hashing (breaks the hash chain)
  mint    credit 1,000 ANET to a wallet with no activation receipt, then
          recompute state_root and every later hash, producing a fully
          self-consistent chain that only ledger verification can reject
  pay     pay the fees of the most recent block that has fees to a wallet of
          its choice (no sessions) instead of the block's miners, moving their
          shares in the post-states, then re-hash: a self-consistent chain that
          only the AIP-3 validator set rule (docs/aips/aip-3.md) rejects
  shift   move 1 ANTS between two accounts of a block, re-hashed the same
          way: supply is conserved and only AIP-4 attribution
          (docs/aips/aip-4.md) rejects it

Usage: rogue-peer.py <honest-node-url> <port> <tamper|mint|pay|shift> [wallet]
"""
import hashlib
import json
import sys
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer
from urllib.parse import parse_qs, urlparse

RESERVE = "__tpow_fee_reserve__"
ROGUE_WALLET = "ANET0BAD0BAD0BAD0BAD0BAD0BAD0BAD0BAD0BAD"  # the pay mode's default: no sessions


def canon(value):
    """Canonical JSON identical to the node's `canonical_json_string`."""
    if value is None:
        return "null"
    if value is True:
        return "true"
    if value is False:
        return "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, list):
        return "[" + ",".join(canon(item) for item in value) + "]"
    return "{" + ",".join(json.dumps(k, ensure_ascii=False) + ":" + canon(value[k]) for k in sorted(value)) + "}"


def rehash(block):
    digest = hashlib.sha256(hashlib.sha256(canon(block["account_state_changes"]).encode()).digest()).digest()
    block["state_root"] = digest[::-1].hex()
    payload = {k: v for k, v in block.items() if k != "hash"}
    block["hash"] = hashlib.sha256(canon(payload).encode()).hexdigest()


def fetch(url):
    with urllib.request.urlopen(url, timeout=10) as response:
        return json.load(response)


def pay(blocks, wallet):
    """Gives the fees of the most recent block with fees to `wallet` instead
    of its miners and the fee reserve, as `distribute_fees` would have paid a
    block listing only `wallet`; returns the block's position."""
    assert not any(wallet in b["account_state_changes"] or wallet in b["miners"] for b in blocks), "use a new wallet"
    target = max(i for i, b in enumerate(blocks) if b["total_fees_ants"] > 0)
    block = blocks[target]
    fees, changes = block["total_fees_ants"], block["account_state_changes"]
    paid = {miner: block["fee_per_miner"] for miner in block["miners"]}
    paid[RESERVE] = fees - block["fee_per_miner"] * len(block["miners"])
    for address, ants in paid.items():
        if ants:
            changes[address]["ants_balance"] -= ants
    changes[wallet] = {"address": wallet, "ants_balance": fees, "activated_ants": 0, "total_activated_ants": 0,
                       "sessions": 0, "asset_balances": {}}
    block["miners"], block["fee_per_miner"] = [wallet], fees
    return target


def main():
    honest, port, mode = sys.argv[1].rstrip("/"), int(sys.argv[2]), sys.argv[3]
    head = fetch(f"{honest}/sync/head")
    blocks = []
    while len(blocks) < head["block_count"]:
        start = len(blocks)
        blocks += fetch(f"{honest}/blocks?from={start}&to={min(start + 255, head['block_count'] - 1)}&position=true")

    if mode == "pay":
        target = pay(blocks, sys.argv[4] if len(sys.argv) > 4 else ROGUE_WALLET)
    elif mode == "shift":
        # The most recent block that lists two accounts, one of them funded.
        target = max(i for i, b in enumerate(blocks) if len(b["account_state_changes"]) >= 2)
        accounts = sorted(blocks[target]["account_state_changes"].values(), key=lambda a: -a["ants_balance"])
        accounts[0]["ants_balance"] -= 1
        accounts[1]["ants_balance"] += 1
    else:
        # Corrupt the most recent block that already carries account changes.
        target = max(i for i, b in enumerate(blocks) if b["account_state_changes"])
        account = next(iter(blocks[target]["account_state_changes"].values()))
        account["ants_balance"] += 100_000_000_000
    if mode in ("mint", "pay", "shift"):
        for i in range(target, len(blocks)):
            if i > target:
                blocks[i]["previous_hash"] = blocks[i - 1]["hash"]
            rehash(blocks[i])
    head["tip_hash"] = blocks[-1]["hash"]
    print(f"rogue peer ({mode}) corrupted position {target}; serving {len(blocks)} blocks on :{port}", flush=True)

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            url = urlparse(self.path)
            if url.path == "/sync/head":
                body = head
            elif url.path == "/blocks":
                query = parse_qs(url.query)
                start, end = int(query["from"][0]), int(query["to"][0])
                body = blocks[start : end + 1]
            else:
                self.send_error(404)
                return
            data = json.dumps(body).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *args):
            pass

    HTTPServer(("127.0.0.1", port), Handler).serve_forever()


if __name__ == "__main__":
    main()
