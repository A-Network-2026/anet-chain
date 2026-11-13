/**
 * TypeScript SDK for the A Network Layer 1.
 *
 * Signing mirrors the node byte for byte (`anet-chain/src/transaction.rs`):
 * canonical JSON with sorted keys, SHA-256 preimages, and 65-byte low-s
 * secp256k1 recoverable signatures. Keys never leave the caller.
 */
import { secp256k1 } from "@noble/curves/secp256k1.js";
import { ripemd160 } from "@noble/hashes/legacy.js";
import { sha256 } from "@noble/hashes/sha2.js";
import { bytesToHex, hexToBytes, utf8ToBytes } from "@noble/hashes/utils.js";

export const MAINNET_CHAIN_ID = "anet-private-mainnet-1";
export const MAINNET_RPC = "https://explorer.a-network.net";
export const ANTS_PER_ANET = 100_000_000n;
export const MIN_FEE_ANTS = 1_000;

export type Json = null | boolean | number | bigint | string | Json[] | { [key: string]: Json };
export type Amount = bigint | number | string;
export type PrivateKey = Uint8Array | string;

export interface SignedAction {
  wallet: string;
  nonce: number;
  timestamp: string;
  chain_id: string;
  payload: Json;
  signature: string;
  action_hash: string;
}

export interface SignedTransfer {
  tx_type: "transfer";
  from: string;
  to: string;
  amount_ants: number;
  fee_ants: number;
  nonce: number;
  timestamp: string;
  chain_id: string;
  payload: Json;
  signature: string;
  tx_hash: string;
}

export interface SignOptions {
  chainId: string;
  nonce?: number;
  timestamp?: Date;
}

/** Canonical JSON identical to the node's `canonical_json_string`. */
export function canonicalJson(value: Json): string {
  if (value === null) return "null";
  switch (typeof value) {
    case "boolean":
      return value ? "true" : "false";
    case "bigint":
      return value.toString();
    case "number":
      if (!Number.isSafeInteger(value)) {
        throw new Error("numbers must be safe integers; pass larger amounts as strings or bigint");
      }
      return String(value);
    case "string":
      return JSON.stringify(value);
  }
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(",")}]`;
  const keys = Object.keys(value).sort();
  return `{${keys.map((key) => `${JSON.stringify(key)}:${canonicalJson(value[key] as Json)}`).join(",")}}`;
}

function keyBytes(key: PrivateKey): Uint8Array {
  const bytes = typeof key === "string" ? hexToBytes(key.replace(/^0x/, "")) : key;
  if (bytes.length !== 32) throw new Error("private key must be 32 bytes");
  return bytes;
}

/** `ANET` + first 36 uppercase hex chars of RIPEMD160(compressed public key). */
export function addressFromPublicKey(compressed: Uint8Array): string {
  return `ANET${bytesToHex(ripemd160(compressed)).toUpperCase().slice(0, 36)}`;
}

export function addressFromPrivateKey(key: PrivateKey): string {
  return addressFromPublicKey(secp256k1.getPublicKey(keyBytes(key), true));
}

export function isValidAddress(address: string): boolean {
  return /^ANET[0-9A-F]{36}$/.test(address);
}

/** Same rules as the node's `normalize_token_symbol`. */
export function normalizeSymbol(symbol: string): string {
  const normalized = symbol.trim().toUpperCase();
  if (!/^[A-Z0-9_-]{1,16}$/.test(normalized) || normalized === "ANET") {
    throw new Error("token symbol must be 1-16 of A-Z, 0-9, _ or - and not ANET");
  }
  return normalized;
}

export function formatAnet(ants: Amount): string {
  const value = BigInt(ants);
  return `${value / ANTS_PER_ANET}.${(value % ANTS_PER_ANET).toString().padStart(8, "0")}`;
}

export function parseAnet(anet: string): bigint {
  const match = /^(\d+)(?:\.(\d{1,8}))?$/.exec(anet.trim());
  if (!match) throw new Error("invalid ANET amount");
  return BigInt(match[1] ?? "0") * ANTS_PER_ANET + BigInt((match[2] ?? "").padEnd(8, "0") || "0");
}

function exactAmount(amount: Amount): string {
  const value = BigInt(amount);
  if (value < 0n || value > 18_446_744_073_709_551_615n) throw new Error("amount must be a u64");
  return value.toString();
}

let lastNonce = 0;
/** Millisecond nonce, strictly increasing within this process. */
function nextNonce(): number {
  lastNonce = Math.max(Date.now(), lastNonce + 1);
  return lastNonce;
}

function sign(hash: Uint8Array, key: PrivateKey): string {
  const signature = secp256k1.sign(hash, keyBytes(key)); // RFC 6979, low-s
  return bytesToHex(signature.toCompactRawBytes()) + signature.recovery.toString(16).padStart(2, "0");
}

/** Sign an action envelope (`auth`) for DEX, bridge and ANRC-20 routes. */
export function signAction(key: PrivateKey, actionType: string, payload: Json, options: SignOptions): SignedAction {
  const wallet = addressFromPrivateKey(key);
  const nonce = options.nonce ?? nextNonce();
  const timestamp = options.timestamp ?? new Date();
  const preimage = `action-v1|${actionType}|${wallet}|${nonce}|${timestamp.getTime()}|${options.chainId}|${canonicalJson(payload)}`;
  const hash = sha256(utf8ToBytes(preimage));
  return {
    wallet,
    nonce,
    timestamp: timestamp.toISOString(),
    chain_id: options.chainId,
    payload,
    signature: sign(hash, key),
    action_hash: bytesToHex(hash),
  };
}

/** Recompute and check an action exactly like a follower node does; returns the signer. */
export function verifyAction(action: SignedAction, actionType: string): string {
  const preimage = `action-v1|${actionType}|${action.wallet}|${action.nonce}|${Date.parse(action.timestamp)}|${action.chain_id}|${canonicalJson(action.payload)}`;
  const hash = sha256(utf8ToBytes(preimage));
  if (bytesToHex(hash) !== action.action_hash) throw new Error("action_hash mismatch");
  const raw = hexToBytes(action.signature);
  if (raw.length !== 65) throw new Error("signature must be 65 bytes");
  const recovery = raw[64] ?? 0;
  const signature = secp256k1.Signature.fromCompact(raw.slice(0, 64)).addRecoveryBit(recovery >= 27 ? recovery - 27 : recovery);
  if (signature.hasHighS()) throw new Error("high-s signature");
  const signer = addressFromPublicKey(signature.recoverPublicKey(hash).toRawBytes(true));
  if (signer !== action.wallet) throw new Error("signature does not match wallet");
  return signer;
}

export interface TransferRequest {
  to: string;
  amountAnts: number;
  nonce: number;
  feeAnts?: number;
  memo?: string;
}

/** Sign a native ANET transfer. `nonce` must be the sender's `next_nonce`. */
export function signTransfer(key: PrivateKey, request: TransferRequest, options: SignOptions): SignedTransfer {
  const from = addressFromPrivateKey(key);
  const to = request.to.trim().toUpperCase();
  const fee = request.feeAnts ?? MIN_FEE_ANTS;
  const payload: Json = request.memo ? { memo: request.memo } : {};
  const timestamp = options.timestamp ?? new Date();
  const preimage = `v1|transfer|${from}|${to}|${request.amountAnts}|${fee}|${request.nonce}|${timestamp.getTime()}|${options.chainId}|${canonicalJson(payload)}`;
  const hash = sha256(utf8ToBytes(preimage));
  return {
    tx_type: "transfer",
    from,
    to,
    amount_ants: request.amountAnts,
    fee_ants: fee,
    nonce: request.nonce,
    timestamp: timestamp.toISOString(),
    chain_id: options.chainId,
    payload,
    signature: sign(hash, key),
    tx_hash: bytesToHex(hash),
  };
}

export interface CreateTokenRequest {
  symbol: string;
  name: string;
  decimals: number;
  initialSupply: Amount;
  mintable: boolean;
}

/** Body for `POST /tokens/anrc20/create`. The signer becomes the owner. */
export function createTokenRequest(key: PrivateKey, request: CreateTokenRequest, options: SignOptions) {
  const symbol = normalizeSymbol(request.symbol);
  const name = request.name.trim();
  const initial_supply = exactAmount(request.initialSupply);
  const payload = { route: "anrc20_create", symbol, name, decimals: request.decimals, initial_supply, mintable: request.mintable };
  return { auth: signAction(key, "anrc20_create", payload, options), symbol, name, decimals: request.decimals, initial_supply, mintable: request.mintable };
}

/** Body for `POST /tokens/anrc20/transfer` (`kind` = transfer) or `/mint` (owner only). */
export function tokenMoveRequest(key: PrivateKey, kind: "transfer" | "mint", symbol: string, to: string, amount: Amount, options: SignOptions) {
  const route = `anrc20_${kind}`;
  const normalized = { symbol: normalizeSymbol(symbol), to: to.trim().toUpperCase(), amount: exactAmount(amount) };
  return { auth: signAction(key, route, { route, ...normalized }, options), ...normalized };
}

export class AnetError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** Minimal JSON client for producer and follower RPC endpoints. */
export class AnetClient {
  readonly baseUrl: string;
  readonly chainId: string;

  constructor(baseUrl: string = MAINNET_RPC, chainId: string = MAINNET_CHAIN_ID) {
    this.baseUrl = baseUrl.replace(/\/+$/, "");
    this.chainId = chainId;
  }

  async get<T>(path: string): Promise<T> {
    return this.request<T>(path, { headers: { accept: "application/json" } });
  }

  async post<T>(path: string, body: unknown): Promise<T> {
    return this.request<T>(path, {
      method: "POST",
      headers: { "content-type": "application/json", accept: "application/json" },
      body: JSON.stringify(body),
    });
  }

  private async request<T>(path: string, init: RequestInit): Promise<T> {
    const response = await fetch(`${this.baseUrl}${path}`, init);
    const text = await response.text();
    if (!response.ok) {
      let message = text;
      try {
        message = (JSON.parse(text) as { error?: string }).error ?? text;
      } catch {
        // keep the raw body
      }
      throw new AnetError(response.status, message || response.statusText);
    }
    return JSON.parse(text) as T;
  }

  health() {
    return this.get<Record<string, unknown>>("/health");
  }
  syncHead() {
    return this.get<{ chain_id: string; genesis_hash: string; tip_height: number | null; tip_hash: string; block_count: number }>("/sync/head");
  }
  /** Blocks by contiguous chain position (inclusive, at most 256). */
  blocks(from: number, to: number) {
    return this.get<unknown[]>(`/blocks?from=${from}&to=${to}&position=true`);
  }
  account(address: string) {
    return this.get<Record<string, unknown>>(`/accounts/${address.trim().toUpperCase()}`);
  }
  async nextNonce(address: string): Promise<number> {
    const activity = await this.get<{ next_nonce: number }>(`/accounts/${address.trim().toUpperCase()}/activity?limit=1`);
    return activity.next_nonce;
  }
  tokens() {
    return this.get<Array<Record<string, unknown>>>("/tokens/anrc20");
  }
  token(symbol: string) {
    return this.get<Record<string, unknown>>(`/tokens/anrc20/${normalizeSymbol(symbol)}`);
  }
  /** Follower nodes only: verification report, peers and ledger invariants. */
  nodeStatus() {
    return this.get<Record<string, unknown>>("/node/status");
  }

  async transfer(key: PrivateKey, to: string, amountAnts: number, memo?: string) {
    const nonce = await this.nextNonce(addressFromPrivateKey(key));
    const request: TransferRequest = memo === undefined ? { to, amountAnts, nonce } : { to, amountAnts, nonce, memo };
    return this.post<{ tx_hash?: string }>("/transactions", signTransfer(key, request, { chainId: this.chainId }));
  }
  createToken(key: PrivateKey, request: CreateTokenRequest) {
    return this.post<Record<string, unknown>>("/tokens/anrc20/create", createTokenRequest(key, request, { chainId: this.chainId }));
  }
  mintToken(key: PrivateKey, symbol: string, to: string, amount: Amount) {
    return this.post<Record<string, unknown>>("/tokens/anrc20/mint", tokenMoveRequest(key, "mint", symbol, to, amount, { chainId: this.chainId }));
  }
  transferToken(key: PrivateKey, symbol: string, to: string, amount: Amount) {
    return this.post<Record<string, unknown>>("/tokens/anrc20/transfer", tokenMoveRequest(key, "transfer", symbol, to, amount, { chainId: this.chainId }));
  }
}
