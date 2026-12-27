# Post-quantum threat model

| Field | Value |
|---|---|
| Status | Published 26 December 2026. Describes the live network at release v0.11.1 (commit `0dd27bf`) and the approved design in [PQC_ARCHITECTURE.md](PQC_ARCHITECTURE.md), whose Phase 1 runs on the public testnet since 27 December 2026 (ANET Core 0.12.0) |
| Adversary | A cryptographically relevant quantum computer (CRQC): large and fault-tolerant enough to run Shor's algorithm on 256-bit elliptic curves. **No such computer exists today** |

## 1. What a CRQC changes

| Primitive | Today | With a CRQC | A Network use |
|---|---|---|---|
| secp256k1 ECDSA, Ed25519, X25519, P-256, RSA | Secure | **Broken**: the private key follows from the public key (Shor) | Every Layer 1 signature; the genesis attestation (Ed25519); TLS certificates and classical key exchange |
| SHA-256, double SHA-256 | 256-bit preimage, 128-bit collision | About 2^128 sequential work for a preimage (Grover); no practical collision speed-up | Block hashes, the hash chain, Merkle commitments, transaction ids, HTLC hashlocks: **remain sound** |
| RIPEMD-160 truncated to 144 bits | 144-bit preimage | About 2^72 sequential work for a preimage: impractical, but below the 128-bit target | Version-1 addresses. Version-2 addresses use 256 bits |
| AES-256-GCM, HMAC-SHA256, Argon2id, PBKDF2 | Secure | About 128-bit security; password entropy stays the weak point | Wallet keystores, session tokens |

A quantum attacker cannot rewrite history: forging a signature does not change a hash, every node holds
the hash-chained history, and the daily public archive is an independent copy. The risk is **new**
signatures made with recovered keys.

## 2. Exposed keys

| Key | Exposure today | Consequence with a CRQC | Mitigation |
|---|---|---|---|
| Producer key `ANET42B8…C2B0` | A hot key in the producer's hosting environment; its public key is recoverable from more than 7,500 block signatures since position 44,684 | Forged producer signatures: equivocation, censorship, reordering. Followers still reject blocks that break the ledger rules, but the attacker could also forge every exposed account | Phase 1: hybrid ECDSA + SLH-DSA block signatures. Separately: move the key into a hardware module |
| Designated successor `ANET6B2A…8E` | Address only; it has never signed | None while it signs nothing | Keep it unused; give it an SLH-DSA key in Phase 1 |
| Accounts that have signed | Public key recoverable from any signature (transfers, actions, NFT Identity claims, DEX trades, off-chain sign-ins) | Their balances can be spent by the attacker | Phase 2 migration to hybrid accounts, before a CRQC exists |
| Accounts that never signed | Only the 144-bit hash is public | Protected until their first signature, when a fast CRQC could race the spend | Migrate during the window; version-2 addresses use 256 bits |
| Legacy (pre-secp256k1) addresses | Their only path to move reveals the private key, and it closes at block 58,000 (AIP-4) | Balances left there cannot move after 58,000 by any path | AIP-9 must state what happens to them; how many remain is not yet measured |
| Hosted app wallets (created before app 1.0.137, or that kept a server copy) | The server holds an encrypted phrase; phrases have crossed the network | See §4 | Their post-quantum key comes from a fresh phrase created on the device |
| EVM keys from the same phrase | Exposed when used on BNB Chain or Ethereum | Depends entirely on those chains | Outside this roadmap |

## 3. Attack scenarios

| # | Scenario | Today | After Phase 1 | After Phase 2 |
|---|---|---|---|---|
| S1 | Forge a block with the producer's recovered key | Possible with a CRQC | Refused: the SLH-DSA signature cannot be forged | Same |
| S2 | Spend from an account whose public key is known | Possible with a CRQC | Still possible | Refused for migrated accounts; the old address accepts no signature |
| S3 | Strip a hybrid record down to its ECDSA signature | n/a | Refused: the scheme id is signed | Refused |
| S4 | Replay a signature on another chain or record type | Refused: chain id signed | Refused: chain id and context string | Same |
| S5 | Race an owner's migration with a recovered key | n/a | n/a | Possible once a CRQC exists: migrate early. Recovering unmigrated accounts afterwards is research, not a promise |
| S6 | Denial of service with oversized or expensive post-quantum records | n/a | Refused before verification by byte caps and the verification budget | Same |
| S7 | A bug or weakness in the young post-quantum code | n/a | Hybrid: ECDSA still holds | Hybrid accounts: ECDSA still holds until the sunset |

## 4. Harvest now, decrypt later

The chain is public, so there is nothing on Layer 1 to decrypt later. What can be recorded now and
decrypted later is **traffic**. Phrases and keys have crossed the network: hosted-wallet exports,
device backups of phrases, and the legacy migration that sends a private key. Any such session that
used only classical key exchange could be decrypted by a future CRQC, revealing the phrase, and with it
the ANET key, the EVM key and any post-quantum key derived from that phrase.

Consequences: (1) stop sending phrases and keys over the network; (2) use hybrid `X25519MLKEM768` TLS
end to end, clients included; (3) derive post-quantum keys from **fresh entropy** for any account
whose phrase has ever left its device.

## 5. Out of scope

- **Consensus decentralization.** One operator-run producer signs every block. Post-quantum signatures
  make blocks harder to forge; they do not change who produces them
  ([CONSENSUS_TRANSITION_PROPOSAL.md](CONSENSUS_TRANSITION_PROPOSAL.md)).
- **External contracts.** wANET, AnetBridgeVault, AnetAtomicSwap and the fee router on BNB Chain and
  Ethereum depend on those chains' cryptography.
- **Operational security** of the producer's hosting environment and of signer machines, beyond the
  hardware-module recommendation above.

## 6. Timeline assumptions

- NIST FIPS 203, 204 and 205 have been final since August 2024. Under NIST standards, NIST IR 8547
  (final) deprecates quantum-vulnerable signatures such as ECDSA after 2030 and disallows them after
  2035.
- Public estimates of when a CRQC could exist vary widely and keep moving earlier. A chain migration
  takes years (wallets, exchanges, offline users), so the plan finishes before 2030
  ([QUANTUM_PLAN.md](QUANTUM_PLAN.md)). The dates are engineering targets, not commitments.
