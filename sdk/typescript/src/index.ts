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
/** Fixed network fee from the v4.9 amendment height (`GET /network/fee`). */
export const FIXED_NETWORK_FEE_ANTS = 25_000;
export const NETWORK_FEE_KEY = "network_fee_ants";
/** Signed actions that pay the fixed fee once it is active. */
export const FEE_ROUTES: readonly string[] = [
  "dex_wrap", "dex_unwrap", "dex_create_pool", "dex_add_liquidity", "dex_remove_liquidity", "dex_swap",
  "bridge_burn", "portal_lock", "anrc20_create", "anrc20_mint", "anrc20_transfer",
  "ant_register", "ant_transfer", "ant_set_resolver", "ant_set_primary", "ant_list", "ant_cancel",
  "ant_buy", "ant_bid", "ant_settle", "htlc_lock", "native_burn",
];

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
  /** True once the fixed network fee applies (`GET /network/fee` → `active`). */
  networkFeeActive?: boolean;
}

/** Adds the signed fee to a fee-route payload once active; never otherwise. */
export function withNetworkFee(route: string, payload: { [key: string]: Json }, active = false): { [key: string]: Json } {
  const out = { ...payload };
  delete out[NETWORK_FEE_KEY];
  if (active && FEE_ROUTES.includes(route)) out[NETWORK_FEE_KEY] = FIXED_NETWORK_FEE_ANTS;
  return out;
}

export interface NetworkFeeInfo {
  active: boolean;
  fixed_fee_ants: number;
  activation_height: number | null;
  next_block_height?: number;
  fee_routes?: string[];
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
  const fee = request.feeAnts ?? (options.networkFeeActive ? FIXED_NETWORK_FEE_ANTS : MIN_FEE_ANTS);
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
  const payload = withNetworkFee("anrc20_create", { route: "anrc20_create", symbol, name, decimals: request.decimals, initial_supply, mintable: request.mintable }, options.networkFeeActive);
  return { auth: signAction(key, "anrc20_create", payload, options), symbol, name, decimals: request.decimals, initial_supply, mintable: request.mintable };
}

/** Body for `POST /tokens/anrc20/transfer` (`kind` = transfer) or `/mint` (owner only). */
export function tokenMoveRequest(key: PrivateKey, kind: "transfer" | "mint", symbol: string, to: string, amount: Amount, options: SignOptions) {
  const route = `anrc20_${kind}`;
  const normalized = { symbol: normalizeSymbol(symbol), to: to.trim().toUpperCase(), amount: exactAmount(amount) };
  return { auth: signAction(key, route, withNetworkFee(route, { route, ...normalized }, options.networkFeeActive), options), ...normalized };
}

// ── AIP-5 hash time-locked transfers (docs/aips/aip-5.md), from block 60,000 ──────────

/** 64 lowercase hex characters (a lock id, hashlock or 32-byte secret), `0x` optional. */
export function normalizeHex32(value: string): string {
  const text = value.trim().toLowerCase().replace(/^0x/, "");
  if (!/^[0-9a-f]{64}$/.test(text)) throw new Error("expected 64 hex characters");
  return text;
}

export interface HtlcLockRequest {
  recipient: string;
  amountAnts: Amount;
  /** SHA-256 of the 32-byte secret. */
  hashlock: string;
  /** 12 to 2,016 blocks above the block that seals the lock. */
  expiryHeight: number;
  /** RFC 3339: the producer takes no claim from then on (`null`: none). */
  deadline?: string | null;
  /** Metadata binding the lock to another chain; not interpreted. */
  counter?: Json;
}

/** A lock as nodes report it. `preimage` shows once its claim is sealed (ANET Core 0.12.2); `pending` on the producer only. */
export interface HtlcLock {
  id: string;
  sender: string;
  recipient: string;
  amount_ants: number;
  hashlock: string;
  expiry_height: number;
  deadline: string | null;
  counter: Json;
  status: "open" | "claimed" | "refunded";
  locked_height: number;
  settled_height: number | null;
  preimage: string | null;
  unlocks: Array<{ unlock_ms: number; ants: number }> | null;
  pending?: boolean;
}

/** Body for `POST /htlc/lock`; its `auth.action_hash` is the lock's id. */
export function htlcLockRequest(key: PrivateKey, request: HtlcLockRequest, options: SignOptions) {
  const fields = {
    wallet: addressFromPrivateKey(key),
    recipient: request.recipient.trim().toUpperCase(),
    amount_ants: exactAmount(request.amountAnts),
    hashlock: normalizeHex32(request.hashlock),
    expiry_height: request.expiryHeight,
    deadline: request.deadline ?? null,
    counter: request.counter ?? null,
  };
  const payload = withNetworkFee("htlc_lock", { route: "htlc_lock", ...fields }, options.networkFeeActive);
  return { ...fields, auth: signAction(key, "htlc_lock", payload, options) };
}

// ── .ant names (docs/ANT_DOMAINS_SPEC.md) ───────────────────────────────────

export const DOMAIN_ROUTES = {
  ant_register: "/domains/register",
  ant_transfer: "/domains/transfer",
  ant_set_resolver: "/domains/resolver",
  ant_set_primary: "/domains/primary",
  ant_list: "/domains/market/list",
  ant_cancel: "/domains/market/cancel",
  ant_buy: "/domains/market/buy",
  ant_bid: "/domains/market/bid",
  ant_settle: "/domains/market/settle",
} as const;
export type DomainAction = keyof typeof DOMAIN_ROUTES;
export type DomainListingKind = "fixed" | "auction" | "domain-auction";

export interface DomainListing {
  listing_id: number;
  name: string;
  kind: DomainListingKind;
  seller: string;
  price_ants: number;
  listed_at: string;
  ends_at: string | null;
  ended: boolean;
  highest_bidder: string | null;
  highest_bid_ants: number;
  min_next_bid_ants: number | null;
}

export interface DomainView {
  name: string;
  reserved: boolean;
  registered: boolean;
  available: boolean;
  owner: string | null;
  resolver: string | null;
  is_primary: boolean;
  registered_at: string | null;
  updated_at: string | null;
  listing: DomainListing | null;
  /** Producer only: accepted but not yet sealed in a block. */
  pending: boolean;
}

export interface DomainFields {
  to?: string;
  address?: string;
  kind?: DomainListingKind;
  priceAnts?: Amount;
  amountAnts?: Amount;
  durationHours?: number;
  listingId?: Amount;
}

/** Same rules as the node's `domain::normalize_name`: ASCII only, so look-alike names are rejected. */
export function normalizeDomain(name: string): string {
  const lower = name.trim().replace(/[A-Z]/g, (ch) => ch.toLowerCase());
  const label = lower.endsWith(".ant") ? lower.slice(0, -4) : lower;
  if (!/^[a-z0-9-]{1,62}$/.test(label) || label.startsWith("-") || label.endsWith("-") || label.includes("--")) {
    throw new Error("a .ant name needs 1-62 of a-z, 0-9 and single inner hyphens");
  }
  return `${label}.ant`;
}

/** True when `input` should be resolved as a `.ant` name rather than used as an address. */
export function isDomainName(input: string): boolean {
  return input.trim().toLowerCase().endsWith(".ant");
}

function required<T>(value: T | undefined, field: string): T {
  if (value === undefined) throw new Error(`${field} is required`);
  return value;
}

/** Body for a `.ant` route; the signed payload is exactly what the node rebuilds from it. */
export function domainRequest(key: PrivateKey, action: DomainAction, name: string, fields: DomainFields, options: SignOptions) {
  const body: Record<string, Json> = {
    name: action === "ant_set_primary" && name.trim() === "" ? "" : normalizeDomain(name),
  };
  if (action === "ant_transfer") body.to = required(fields.to, "to").trim().toUpperCase();
  if (action === "ant_set_resolver") body.address = required(fields.address, "address").trim().toUpperCase();
  if (action === "ant_list") {
    body.kind = required(fields.kind, "kind");
    body.price_ants = exactAmount(required(fields.priceAnts, "priceAnts"));
    body.duration_hours = fields.durationHours ?? 0;
  }
  if (action === "ant_cancel" || action === "ant_settle" || action === "ant_buy" || action === "ant_bid") {
    body.listing_id = exactAmount(required(fields.listingId, "listingId"));
  }
  if (action === "ant_buy") body.price_ants = exactAmount(required(fields.priceAnts, "priceAnts"));
  if (action === "ant_bid") body.amount_ants = exactAmount(required(fields.amountAnts, "amountAnts"));
  return { auth: signAction(key, action, withNetworkFee(action, { route: action, ...body }, options.networkFeeActive), options), ...body };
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
  /** Fixed network fee rules; `active: false` on nodes older than 0.4.0. */
  async networkFee(): Promise<NetworkFeeInfo> {
    try {
      return await this.get<NetworkFeeInfo>("/network/fee");
    } catch (error) {
      if (error instanceof AnetError && error.status === 404) {
        return { active: false, fixed_fee_ants: FIXED_NETWORK_FEE_ANTS, activation_height: null };
      }
      throw error;
    }
  }
  private async signOptions(): Promise<SignOptions> {
    return { chainId: this.chainId, networkFeeActive: (await this.networkFee()).active };
  }
  /** Follower nodes only: verification report, peers and ledger invariants. */
  nodeStatus() {
    return this.get<Record<string, unknown>>("/node/status");
  }

  async transfer(key: PrivateKey, to: string, amountAnts: number, memo?: string) {
    const nonce = await this.nextNonce(addressFromPrivateKey(key));
    const request: TransferRequest = memo === undefined ? { to, amountAnts, nonce } : { to, amountAnts, nonce, memo };
    return this.post<{ transaction_id: string; status: string }>("/transactions", signTransfer(key, request, await this.signOptions()));
  }
  async createToken(key: PrivateKey, request: CreateTokenRequest) {
    return this.post<Record<string, unknown>>("/tokens/anrc20/create", createTokenRequest(key, request, await this.signOptions()));
  }
  async mintToken(key: PrivateKey, symbol: string, to: string, amount: Amount) {
    return this.post<Record<string, unknown>>("/tokens/anrc20/mint", tokenMoveRequest(key, "mint", symbol, to, amount, await this.signOptions()));
  }
  async transferToken(key: PrivateKey, symbol: string, to: string, amount: Amount) {
    return this.post<Record<string, unknown>>("/tokens/anrc20/transfer", tokenMoveRequest(key, "transfer", symbol, to, amount, await this.signOptions()));
  }

  domain(name: string) {
    return this.get<DomainView>(`/domains/name/${normalizeDomain(name)}`);
  }
  domainHistory(name: string) {
    return this.get<{ name: string; tip_height: number | null; events: Array<Record<string, unknown>> }>(`/domains/name/${normalizeDomain(name)}/history`);
  }
  reverseDomain(address: string) {
    return this.get<{ address: string; name: string | null }>(`/domains/reverse/${address.trim().toUpperCase()}`);
  }
  domainsOwnedBy(address: string) {
    return this.get<{ address: string; domains: DomainView[] }>(`/domains/owner/${address.trim().toUpperCase()}`);
  }
  domainMarket(kind?: DomainListingKind) {
    return this.get<{ listings: DomainListing[]; escrow_ants: number; open_bids_ants: string }>(`/domains/market${kind ? `?kind=${kind}` : ""}`);
  }
  /** The wallet a `.ant` name resolves to right now. Sign transfers to this address, never to the name. */
  async resolveDomain(name: string): Promise<string> {
    const view = await this.domain(name);
    if (!view.registered || !view.resolver) throw new AnetError(404, `${view.name} is not registered`);
    return view.resolver;
  }
  async domainAction(key: PrivateKey, action: DomainAction, name: string, fields: DomainFields = {}) {
    return this.post<DomainView>(DOMAIN_ROUTES[action], domainRequest(key, action, name, fields, await this.signOptions()));
  }

  /** AIP-5: a lock by id (followers show sealed data only). */
  htlc(id: string) {
    return this.get<HtlcLock>(`/htlc/${normalizeHex32(id)}`);
  }
  htlcsOf(wallet: string, status?: HtlcLock["status"]) {
    return this.get<{ locks: HtlcLock[] }>(`/htlc?wallet=${wallet.trim().toUpperCase()}${status ? `&status=${status}` : ""}`);
  }
  /** Producer only. Signed; pays the network fee. */
  async htlcLock(key: PrivateKey, request: HtlcLockRequest) {
    return this.post<HtlcLock>("/htlc/lock", htlcLockRequest(key, request, await this.signOptions()));
  }
  /** Producer only. Unsigned and free; pays only the lock's recipient, before its deadline and expiry. */
  htlcClaim(id: string, preimage: string) {
    return this.post<HtlcLock>("/htlc/claim", { id: normalizeHex32(id), preimage: normalizeHex32(preimage) });
  }
  /** Producer only. Unsigned and free, from the expiry height; pays only the lock's sender. */
  htlcRefund(id: string) {
    return this.post<HtlcLock>("/htlc/refund", { id: normalizeHex32(id) });
  }
}
