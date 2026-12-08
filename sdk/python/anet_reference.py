"""Reference implementation of native ANET addresses and transfer signing for
exchanges and wallets (docs/EXCHANGE_INTEGRATION_KIT.md). Byte-for-byte the
same as the node (src/transaction.rs) and the TypeScript SDK
(sdk/typescript/src/index.ts); test_anet_reference.py checks the shared
test vector.

Requires: Python 3.9+, coincurve (libsecp256k1). RIPEMD-160 comes from
hashlib (OpenSSL) or, when OpenSSL lacks it, pycryptodome.
"""

import hashlib
import json
import re
from datetime import datetime, timezone

from coincurve import PrivateKey, PublicKey

MAINNET_CHAIN_ID = "anet-private-mainnet-1"
ANTS_PER_ANET = 100_000_000
MIN_FEE_ANTS = 1_000
FIXED_NETWORK_FEE_ANTS = 25_000  # required once GET /network/fee reports "active": true
ADDRESS_RE = re.compile(r"^ANET[0-9A-F]{36}$")


def _ripemd160(data: bytes) -> bytes:
    try:
        return hashlib.new("ripemd160", data).digest()
    except ValueError:
        from Crypto.Hash import RIPEMD160  # pycryptodome

        return RIPEMD160.new(data).digest()


def address_from_public_key(compressed: bytes) -> str:
    """`ANET` + first 36 uppercase hex characters of RIPEMD160(compressed public key)."""
    return "ANET" + _ripemd160(compressed).hex().upper()[:36]


def address_from_private_key(key_hex: str) -> str:
    return address_from_public_key(PrivateKey(bytes.fromhex(key_hex)).public_key.format(compressed=True))


def is_valid_address(address: str) -> bool:
    """Format check only: addresses carry no checksum, so confirm the recipient out of band."""
    return bool(ADDRESS_RE.match(address))


def canonical_json(value) -> str:
    """Sorted keys, no spaces, exact integers: the node's canonical_json_string."""
    if isinstance(value, bool) or value is None:
        return json.dumps(value)
    if isinstance(value, int):
        return str(value)
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, list):
        return "[" + ",".join(canonical_json(item) for item in value) + "]"
    if isinstance(value, dict):
        return "{" + ",".join(json.dumps(k, ensure_ascii=False) + ":" + canonical_json(value[k]) for k in sorted(value)) + "}"
    raise TypeError(f"unsupported JSON value {value!r}")


def _iso_millis(at: datetime) -> str:
    return at.astimezone(timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")


def sign_transfer(key_hex: str, to: str, amount_ants: int, nonce: int, *, chain_id: str = MAINNET_CHAIN_ID,
                  fee_ants: int = MIN_FEE_ANTS, memo: str = "", at: datetime = None) -> dict:
    """Signs a native transfer offline. Returns the JSON body for POST /transactions.

    `nonce` is the sender's next_nonce (GET /accounts/{address}/activity on the
    producer); `fee_ants` must be FIXED_NETWORK_FEE_ANTS while the network fee is active.
    """
    if not (isinstance(amount_ants, int) and 0 < amount_ants < 2**64):
        raise ValueError("amount_ants must be a positive u64")
    to = to.strip().upper()
    if not is_valid_address(to):
        raise ValueError("invalid recipient address")
    sender = address_from_private_key(key_hex)
    at = at or datetime.now(timezone.utc)
    millis = int(at.timestamp() * 1000)
    payload = {"memo": memo} if memo else {}
    preimage = f"v1|transfer|{sender}|{to}|{amount_ants}|{fee_ants}|{nonce}|{millis}|{chain_id}|{canonical_json(payload)}"
    digest = hashlib.sha256(preimage.encode()).digest()
    signature = PrivateKey(bytes.fromhex(key_hex)).sign_recoverable(digest, hasher=None)  # r || s || recovery id, low-s
    return {
        "tx_type": "transfer",
        "from": sender,
        "to": to,
        "amount_ants": amount_ants,
        "fee_ants": fee_ants,
        "nonce": nonce,
        "timestamp": _iso_millis(at),
        "chain_id": chain_id,
        "payload": payload,
        "signature": signature.hex(),
        "tx_hash": digest.hex(),
    }


def recover_signer(transfer: dict) -> str:
    """Recomputes the hash and recovers the signing address, as a node does before accepting a transfer."""
    millis = int(datetime.fromisoformat(transfer["timestamp"].replace("Z", "+00:00")).timestamp() * 1000)
    preimage = (f"v1|transfer|{transfer['from']}|{transfer['to']}|{transfer['amount_ants']}|{transfer['fee_ants']}|"
                f"{transfer['nonce']}|{millis}|{transfer['chain_id']}|{canonical_json(transfer['payload'])}")
    digest = hashlib.sha256(preimage.encode()).digest()
    if digest.hex() != transfer["tx_hash"]:
        raise ValueError("tx_hash does not match the transfer")
    public_key = PublicKey.from_signature_and_message(bytes.fromhex(transfer["signature"]), digest, hasher=None)
    return address_from_public_key(public_key.format(compressed=True))
