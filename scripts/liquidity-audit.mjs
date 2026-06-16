#!/usr/bin/env node

const L1_URL = (process.env.L1_URL || 'https://explorer.a-network.net').replace(/\/$/, '');
const BSC_RPC_URL = process.env.BSC_RPC_URL || 'https://bsc-dataseed.bnbchain.org';
const BSC_SWAP_CONTRACT = (process.env.BSC_SWAP_CONTRACT
  || '0x1a1afe5bf1ffdb64ac10958cce2d06b22fb47fb8').toLowerCase();
const BSC_USDC = (process.env.BSC_USDC
  || '0x8ac76a51cc950d9822d68b83fe1ad97b32cd580d').toLowerCase();
const BSC_ANET = (process.env.BSC_ANET
  || '0x791055a7d52aa392eae8de04250497f33807e46a').toLowerCase();
const BSC_USDT = (process.env.BSC_USDT
  || '0x55d398326f99059ff775485246999027b3197955').toLowerCase();
const L1_RESERVE_TREASURY_EVM_ADDRESS = (process.env.L1_RESERVE_TREASURY_EVM_ADDRESS
  || '0x9C7C1058fdc9b710f688ECb7562924D9AE771417').trim().toLowerCase();
const L1_EXECUTION_WALLET = (process.env.ANET_L1_TREASURY_ADDRESS
  || process.env.LIQUIDITY_TREASURY_WALLET
  || '').trim().toUpperCase();
const BITCOIN_TREASURY_ADDRESS = (process.env.ANET_L1_BITCOIN_TREASURY_ADDRESS
  || '').trim();
const BITCOIN_PROOF_TXID = (process.env.ANET_L1_BITCOIN_PROOF_TXID || '').trim().toLowerCase();
const BITCOIN_ASSET_SYMBOL = (process.env.ANET_L1_BITCOIN_ASSET_SYMBOL
  || 'BTC_BTC').trim().toUpperCase();
const BITCOIN_API_URL = (process.env.BITCOIN_API_URL
  || 'https://mempool.space/api').replace(/\/$/, '');

function formatUnits(value, decimals) {
  const units = BigInt(value);
  const negative = units < 0n;
  const absoluteUnits = negative ? -units : units;
  const scale = 10n ** BigInt(decimals);
  const whole = absoluteUnits / scale;
  const fraction = (absoluteUnits % scale).toString().padStart(decimals, '0').replace(/0+$/, '');
  const formatted = fraction ? `${whole}.${fraction}` : whole.toString();
  return negative ? `-${formatted}` : formatted;
}

function encodeBalanceOf(address) {
  return `0x70a08231${address.slice(2).padStart(64, '0')}`;
}

function isValidAnetWallet(address) {
  return /^ANET[0-9A-F]{36}$/.test(address);
}

function looksLikeBitcoinMainnetAddress(address) {
  const legacy = /^[13][a-km-zA-HJ-NP-Z1-9]{25,34}$/.test(address);
  const bech32 = /^bc1[ac-hj-np-z02-9]{11,71}$/i.test(address)
    && (address === address.toLowerCase() || address === address.toUpperCase());
  return legacy || bech32;
}

async function getJson(path) {
  const response = await fetch(`${L1_URL}${path}`, {
    headers: { accept: 'application/json' },
  });
  if (!response.ok) {
    throw new Error(`GET ${path} failed: HTTP ${response.status}`);
  }
  return response.json();
}

async function rpc(method, params) {
  const response = await fetch(BSC_RPC_URL, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ jsonrpc: '2.0', id: method, method, params }),
  });
  if (!response.ok) {
    throw new Error(`BSC RPC ${method} failed: HTTP ${response.status}`);
  }
  const body = await response.json();
  if (body.error) {
    throw new Error(`BSC RPC ${method} failed: ${body.error.message || JSON.stringify(body.error)}`);
  }
  return body.result;
}

async function tokenBalance(token, holder) {
  const result = await rpc('eth_call', [
    { to: token, data: encodeBalanceOf(holder) },
    'latest',
  ]);
  return BigInt(result);
}

async function bitcoinAddressSnapshot(address) {
  const response = await fetch(`${BITCOIN_API_URL}/address/${encodeURIComponent(address)}`, {
    headers: { accept: 'application/json' },
  });
  if (!response.ok) {
    throw new Error(`Bitcoin address audit failed: HTTP ${response.status}`);
  }
  const body = await response.json();
  const confirmedSats = BigInt(body.chain_stats.funded_txo_sum)
    - BigInt(body.chain_stats.spent_txo_sum);
  const unconfirmedSats = BigInt(body.mempool_stats.funded_txo_sum)
    - BigInt(body.mempool_stats.spent_txo_sum);

  return {
    address,
    network: 'bitcoin_mainnet',
    confirmed_balance_sats: confirmedSats.toString(),
    confirmed_balance_btc: formatUnits(confirmedSats, 8),
    unconfirmed_balance_delta_sats: unconfirmedSats.toString(),
    unconfirmed_balance_delta_btc: formatUnits(unconfirmedSats, 8),
    confirmed_transaction_count: body.chain_stats.tx_count,
    mempool_transaction_count: body.mempool_stats.tx_count,
    audit_source: BITCOIN_API_URL,
  };
}

async function bitcoinControlProof(address, txid) {
  if (!/^[0-9a-f]{64}$/.test(txid)) {
    throw new Error('ANET_L1_BITCOIN_PROOF_TXID is not a 64-character transaction ID.');
  }
  const response = await fetch(`${BITCOIN_API_URL}/tx/${txid}`, {
    headers: { accept: 'application/json' },
  });
  if (!response.ok) {
    throw new Error(`Bitcoin proof transaction audit failed: HTTP ${response.status}`);
  }
  const transaction = await response.json();
  const spendsFromTreasury = transaction.vin.some(
    (input) => input.prevout?.scriptpubkey_address === address,
  );

  return {
    txid,
    confirmed: transaction.status?.confirmed === true,
    block_height: transaction.status?.block_height ?? null,
    spends_from_declared_treasury: spendsFromTreasury,
    valid: transaction.status?.confirmed === true && spendsFromTreasury,
  };
}

const [health, investor, pools, tokens, blocks, usdcAudit] = await Promise.all([
  getJson('/health'),
  getJson('/stats/investor'),
  getJson('/dex/pools'),
  getJson('/tokens/anrc20'),
  getJson('/blocks'),
  getJson('/dex/pools/USDC/audit').catch(() => null),
]);

const pool = pools.find((item) => item.token_symbol === 'USDC') || null;
let creationBlock = null;
let poolWasPresent = false;
if (pool) {
  for (const block of blocks) {
    const poolIsPresent = Object.hasOwn(block.dex_pools || {}, pool.pair_id);
    if (poolIsPresent && !poolWasPresent) {
      creationBlock = block;
    }
    poolWasPresent = poolIsPresent;
  }
}
const creationPool = creationBlock?.dex_pools?.[pool?.pair_id] || null;
const lpProviders = Object.keys(creationPool?.lp_positions || {});
const creationSource = creationBlock?.block_event === 'Genesis: Bootstrap DEX Pool'
  ? 'bootstrap_admin_generated'
  : creationBlock?.block_event === 'DEX: Create Pool'
    ? 'wallet_debited'
    : usdcAudit?.creation_source
      || (pool
      ? 'unknown'
      : 'none');

const [
  swapUsdc,
  swapAnet,
  swapBnb,
  treasuryUsdc,
  treasuryUsdt,
  treasuryAnet,
  treasuryBnb,
  treasuryNonce,
] = await Promise.all([
  tokenBalance(BSC_USDC, BSC_SWAP_CONTRACT),
  tokenBalance(BSC_ANET, BSC_SWAP_CONTRACT),
  rpc('eth_getBalance', [BSC_SWAP_CONTRACT, 'latest']).then(BigInt),
  tokenBalance(BSC_USDC, L1_RESERVE_TREASURY_EVM_ADDRESS),
  tokenBalance(BSC_USDT, L1_RESERVE_TREASURY_EVM_ADDRESS),
  tokenBalance(BSC_ANET, L1_RESERVE_TREASURY_EVM_ADDRESS),
  rpc('eth_getBalance', [L1_RESERVE_TREASURY_EVM_ADDRESS, 'latest']).then(BigInt),
  rpc('eth_getTransactionCount', [L1_RESERVE_TREASURY_EVM_ADDRESS, 'latest']).then(BigInt),
]);

let executionTreasury = null;
if (L1_EXECUTION_WALLET) {
  try {
    executionTreasury = await getJson(`/accounts/${encodeURIComponent(L1_EXECUTION_WALLET)}`);
  } catch (error) {
    executionTreasury = { address: L1_EXECUTION_WALLET, error: error.message };
  }
}

let bitcoinReserve = {
  configured: false,
  address: null,
  network: 'bitcoin_mainnet',
};
if (BITCOIN_TREASURY_ADDRESS) {
  bitcoinReserve = {
    configured: true,
    address: BITCOIN_TREASURY_ADDRESS,
    network: 'bitcoin_mainnet',
  };
  if (looksLikeBitcoinMainnetAddress(BITCOIN_TREASURY_ADDRESS)) {
    try {
      bitcoinReserve = {
        configured: true,
        ...await bitcoinAddressSnapshot(BITCOIN_TREASURY_ADDRESS),
      };
      bitcoinReserve.control_proof = BITCOIN_PROOF_TXID
        ? await bitcoinControlProof(BITCOIN_TREASURY_ADDRESS, BITCOIN_PROOF_TXID)
        : null;
    } catch (error) {
      bitcoinReserve.error = error.message;
    }
  } else {
    bitcoinReserve.error = 'Address does not match a recognized Bitcoin mainnet format.';
  }
}

const commonReasons = [];
if (creationSource === 'bootstrap_admin_generated' || usdcAudit?.status === 'bootstrap_not_real') {
  commonReasons.push('The legacy ANET/USDC pool was created by admin bootstrap; it is excluded from L1 market listings and its reserves were not wallet-debited.');
}
if (!L1_EXECUTION_WALLET) {
  commonReasons.push('ANET_L1_TREASURY_ADDRESS is not set, so native L1 ANET controlled by the liquidity signer cannot be proven.');
} else if (!isValidAnetWallet(L1_EXECUTION_WALLET)) {
  commonReasons.push('ANET_L1_TREASURY_ADDRESS is not a valid native L1 ANET wallet.');
} else if (executionTreasury?.error) {
  commonReasons.push(`The native L1 treasury wallet could not be audited: ${executionTreasury.error}`);
} else if (!executionTreasury || BigInt(executionTreasury.ants_balance || 0) === 0n) {
  commonReasons.push('The native L1 treasury wallet has no spendable ANET.');
}

const stablecoinReasons = [...commonReasons];
if (pool && !tokens.some((token) => token.symbol === pool.token_symbol)) {
  stablecoinReasons.push('The live USDC asset is absent from the ANRC-20 registry.');
}
if (treasuryUsdc === 0n && treasuryUsdt === 0n) {
  stablecoinReasons.push('The declared external reserve treasury has no USDC or USDT available.');
}

const bitcoinReasons = [...commonReasons];
const bitcoinAsset = tokens.find((token) => token.symbol === BITCOIN_ASSET_SYMBOL) || null;
if (!bitcoinReserve.configured) {
  bitcoinReasons.push('ANET_L1_BITCOIN_TREASURY_ADDRESS is not set.');
} else if (bitcoinReserve.error) {
  bitcoinReasons.push(`The Bitcoin reserve could not be audited: ${bitcoinReserve.error}`);
} else if (BigInt(bitcoinReserve.confirmed_balance_sats) === 0n) {
  bitcoinReasons.push('The declared Bitcoin reserve has no confirmed BTC.');
}
if (!BITCOIN_PROOF_TXID) {
  bitcoinReasons.push('ANET_L1_BITCOIN_PROOF_TXID is not set, so treasury control is not proven.');
} else if (bitcoinReserve.control_proof && !bitcoinReserve.control_proof.valid) {
  bitcoinReasons.push('The Bitcoin proof transaction is not confirmed or does not spend from the declared treasury.');
}
if (!bitcoinAsset) {
  bitcoinReasons.push(`The reserve-backed ${BITCOIN_ASSET_SYMBOL} asset is absent from the ANRC-20 registry.`);
}

const notes = [
  'AnetSwap balances are bridge liabilities or pending/refund inventory and must not be pledged again as DEX backing.',
  'L2 is a separate market; L2 balances and prices are not counted as L1 liquidity.',
  'Bitcoin reserves count only for an ANET/BTC reserve-backed market, never for stablecoin liquidity.',
];

const report = {
  snapshot_at: new Date().toISOString(),
  l1: {
    url: L1_URL,
    chain_id: health.chain_id,
    latest_block_height: health.latest_block_height,
    activated_supply_ants: investor.activated_supply_ants,
    activated_supply_anet: investor.activated_supply_anet,
    execution_wallet: executionTreasury,
    market_scope: 'native_anet_l1_only',
  },
  current_pool: pool
    ? {
        ...pool,
        creation_block_height: creationBlock?.block_height ?? null,
        creation_block_hash: creationBlock?.hash ?? null,
        creation_event: creationBlock?.block_event ?? null,
        creation_source: creationSource,
        lp_providers: lpProviders,
        token_registered: tokens.some((token) => token.symbol === pool.token_symbol),
      }
    : null,
  legacy_usdc_pool_audit: usdcAudit,
  bsc_custody_observation: {
    swap_contract: BSC_SWAP_CONTRACT,
    usdc_contract: BSC_USDC,
    anet_contract: BSC_ANET,
    swap_contract_usdc: formatUnits(swapUsdc, 18),
    swap_contract_anet: formatUnits(swapAnet, 18),
    swap_contract_bnb: formatUnits(swapBnb, 18),
    classification: 'bridge_liability_or_pending_inventory_not_free_liquidity',
  },
  l1_reserve_treasury: {
    address: L1_RESERVE_TREASURY_EVM_ADDRESS,
    reserve_chain: 'BNB Smart Chain',
    reserve_chain_id: 56,
    role: 'declared_external_reserve_and_custody_for_l1_market',
    bnb_balance: formatUnits(treasuryBnb, 18),
    usdc_contract: BSC_USDC,
    usdc_balance: formatUnits(treasuryUsdc, 18),
    usdt_contract: BSC_USDT,
    usdt_balance: formatUnits(treasuryUsdt, 18),
    anet_contract: BSC_ANET,
    anet_balance: formatUnits(treasuryAnet, 18),
    outgoing_transaction_count: treasuryNonce.toString(),
    anet_balance_classification: 'external_evm_inventory_not_native_l1_anet',
  },
  l1_bitcoin_reserve_treasury: {
    ...bitcoinReserve,
    role: 'optional_external_bitcoin_reserve_for_l1_anet_btc_market',
    reserve_backed_l1_asset_symbol: BITCOIN_ASSET_SYMBOL,
    reserve_backed_l1_asset_registered: bitcoinAsset !== null,
    confirmed_balance_required: true,
    confirmed_control_proof_required: true,
    counts_as_stablecoin_liquidity: false,
  },
  l2_market: {
    separate: true,
    balances_counted_as_l1_liquidity: false,
    pricing_shared_with_l1: false,
  },
  verdict: {
    market: 'ANET/stablecoin',
    can_launch_real_auditable_liquidity: stablecoinReasons.length === 0,
    reasons: stablecoinReasons,
    notes,
  },
  bitcoin_market_verdict: {
    market: 'ANET/BTC',
    can_launch_real_auditable_liquidity: bitcoinReasons.length === 0,
    reasons: bitcoinReasons,
    notes,
  },
};

process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
process.exitCode = stablecoinReasons.length === 0 && bitcoinReasons.length === 0 ? 0 : 2;
