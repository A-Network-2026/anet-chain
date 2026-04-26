use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use sled::Db;
use tokio::sync::RwLock;

use crate::{
    activation::{GenesisConfig, ANTS_PER_ANET},
    block::Block,
    transaction::Transaction,
};

pub const SYSTEM_FEE_RESERVE_ADDRESS: &str = "__tpow_fee_reserve__";
const MAX_MEMPOOL_TRANSACTIONS: usize = 10_000;
const LAST_HASH_KEY: &[u8] = b"LAST_HASH";
const BLOCK_KEY_PREFIX: &[u8] = b"BLOCK:";

pub type SharedState = Arc<RwLock<NodeState>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountState {
    pub address: String,
    pub ants_balance: u64,
    pub activated_ants: u64,
    pub total_activated_ants: u64,
    pub sessions: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountView {
    pub address: String,
    pub ants_balance: u64,
    pub anet_balance: String,
    pub sessions: u64,
    pub is_validator: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkSummary {
    pub chain_id: String,
    pub epoch_seconds: u64,
    pub total_ants: u64,
    pub total_anet: String,
    pub used_supply_history_fallback: bool,
    pub active_miners: usize,
    pub used_validator_history_fallback: bool,
    pub latest_block_height: Option<u64>,
    pub current_epoch_start: DateTime<Utc>,
    pub current_epoch_end: DateTime<Utc>,
    pub seconds_until_epoch_end: i64,
    pub mempool_depth: u64,
    pub pending_activated_supply_ants: u64,
    pub has_pending_block_work: bool,
    pub last_web2_sync_at: Option<DateTime<Utc>>,
    pub last_web2_sync_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChainStore {
    chain_id: String,
    genesis_time: DateTime<Utc>,
    blocks: Vec<Block>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActivationSyncResult {
    pub accounts_updated: usize,
    pub credited_ants: u64,
}

#[derive(Debug)]
pub struct NodeState {
    pub chain_id: String,
    pub genesis_time: DateTime<Utc>,
    pub accounts: HashMap<String, AccountState>,
    pub eligible_miners: Vec<String>,
    pub mempool: Vec<Transaction>,
    pub blocks: Vec<Block>,
    pub chain_db: Db,
    pub pending_activated_supply_ants: u64,
    pub genesis_path: PathBuf,
    pub chain_path: PathBuf,
    pub epoch_seconds: u64,
    pub last_web2_sync_at: Option<DateTime<Utc>>,
    pub last_web2_sync_error: Option<String>,
}

impl NodeState {
    pub fn from_genesis(
        genesis: GenesisConfig,
        genesis_path: PathBuf,
        chain_path: PathBuf,
        epoch_seconds: u64,
    ) -> Result<Self> {
        let mut accounts = HashMap::new();
        for account in genesis.accounts {
            let total_activated_ants = account.total_activated_ants.max(account.ants_balance);
            accounts.insert(
                account.address.clone(),
                AccountState {
                    address: account.address,
                    ants_balance: account.ants_balance,
                    activated_ants: account.ants_balance,
                    total_activated_ants,
                    sessions: account.sessions,
                },
            );
        }

        let db_path = resolve_chain_db_path(&chain_path);
        let chain_db = open_blockchain_db(&db_path)?;
        migrate_legacy_chain_json_if_needed(&chain_path, &chain_db, &genesis.chain_id, genesis.genesis_time)?;
        ensure_chain_initialized(&chain_db, &genesis.chain_id, genesis.genesis_time)?;
        let blocks = load_blockchain(&chain_db)?;
        let mut eligible_miners = accounts
            .values()
            .filter(|account| account.sessions >= crate::activation::MIN_SESSIONS_FOR_ANET)
            .map(|account| account.address.clone())
            .collect::<Vec<_>>();
        eligible_miners.sort();
        eligible_miners.dedup();

        replay_blocks(&mut accounts, &blocks)?;

        Ok(Self {
            chain_id: genesis.chain_id,
            genesis_time: genesis.genesis_time,
            accounts,
            eligible_miners,
            mempool: Vec::new(),
            blocks,
            chain_db,
            pending_activated_supply_ants: 0,
            genesis_path,
            chain_path: db_path,
            epoch_seconds,
            last_web2_sync_at: None,
            last_web2_sync_error: None,
        })
    }

    pub fn mark_web2_sync_success(&mut self) {
        self.last_web2_sync_at = Some(Utc::now());
        self.last_web2_sync_error = None;
    }

    pub fn mark_web2_sync_failure(&mut self, error: impl Into<String>) {
        self.last_web2_sync_error = Some(error.into());
    }

    pub fn replace_validators(&mut self, validators: Vec<String>) {
        let mut validators = validators;
        validators.sort();
        validators.dedup();
        self.eligible_miners = validators;
        for validator in &self.eligible_miners {
            self.accounts.entry(validator.clone()).or_insert(AccountState {
                address: validator.clone(),
                ants_balance: 0,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 0,
            });
        }
    }

    pub fn sync_activated_accounts(
        &mut self,
        activated_accounts: Vec<crate::activation::GenesisAccount>,
    ) -> Result<ActivationSyncResult> {
        let mut accounts_updated = 0_usize;
        let mut credited_ants = 0_u64;
        let mut removed_ants = 0_u64;
        let mut metadata_changed = false;

        let mut active_addresses = std::collections::HashSet::new();

        for activated in activated_accounts {
            active_addresses.insert(activated.address.clone());
            let entry = self
                .accounts
                .entry(activated.address.clone())
                .or_insert(AccountState {
                    address: activated.address.clone(),
                    ants_balance: 0,
                    activated_ants: 0,
                    total_activated_ants: 0,
                    sessions: 0,
                });

            if activated.sessions > entry.sessions {
                entry.sessions = activated.sessions;
                metadata_changed = true;
            }

            if activated.ants_balance > entry.total_activated_ants {
                let delta = activated
                    .ants_balance
                    .checked_sub(entry.total_activated_ants)
                    .ok_or_else(|| anyhow!("activation delta underflowed"))?;
                entry.ants_balance = entry
                    .ants_balance
                    .checked_add(delta)
                    .ok_or_else(|| anyhow!("account activation overflowed"))?;
                entry.activated_ants = entry
                    .activated_ants
                    .checked_add(delta)
                    .ok_or_else(|| anyhow!("account activation remainder overflowed"))?;
                entry.total_activated_ants = activated.ants_balance;
                credited_ants = credited_ants
                    .checked_add(delta)
                    .ok_or_else(|| anyhow!("credited activation total overflowed"))?;
                self.pending_activated_supply_ants = self
                    .pending_activated_supply_ants
                    .checked_add(delta)
                    .ok_or_else(|| anyhow!("pending activation total overflowed"))?;
                accounts_updated += 1;
                metadata_changed = true;
            }
        }

        for entry in self.accounts.values_mut() {
            if entry.sessions < crate::activation::MIN_SESSIONS_FOR_ANET
                && entry.activated_ants > 0
                && !active_addresses.contains(&entry.address)
            {
                entry.ants_balance = entry
                    .ants_balance
                    .checked_sub(entry.activated_ants)
                    .ok_or_else(|| anyhow!("retroactive activation clawback underflowed"))?;
                removed_ants = removed_ants
                    .checked_add(entry.activated_ants)
                    .ok_or_else(|| anyhow!("removed activation total overflowed"))?;
                entry.activated_ants = 0;
                entry.total_activated_ants = 0;
                metadata_changed = true;
            }
        }

        if metadata_changed {
            self.persist_genesis_snapshot()?;
        }

        if removed_ants > 0 {
            tracing::info!(
                accounts_updated = accounts_updated,
                credited_ants = credited_ants,
                removed_ants = removed_ants,
                min_sessions = crate::activation::MIN_SESSIONS_FOR_ANET,
                "removed legacy Web2-derived ANET from under-threshold wallets"
            );
        }

        Ok(ActivationSyncResult {
            accounts_updated,
            credited_ants,
        })
    }

    pub fn last_epoch_start(&self) -> Option<DateTime<Utc>> {
        self.blocks.last().map(|block| block.epoch_start)
    }

    pub fn all_blocks(&self) -> Vec<Block> {
        self.blocks.clone()
    }

    pub fn latest_blocks(&self, limit: usize) -> Vec<Block> {
        self.blocks.iter().rev().take(limit).cloned().collect()
    }

    pub fn block_by_id(&self, id: &str) -> Option<Block> {
        if let Ok(height) = id.parse::<u64>() {
            return self
                .blocks
                .iter()
                .find(|block| block.block_height == height)
                .cloned();
        }

        self.blocks.iter().find(|block| block.hash == id).cloned()
    }

    pub fn account_view(&self, address: &str) -> Option<AccountView> {
        self.accounts.get(address).map(|account| AccountView {
            address: account.address.clone(),
            ants_balance: account.ants_balance,
            anet_balance: format_anet_fixed(account.ants_balance),
            sessions: account.sessions,
            is_validator: self.eligible_miners.iter().any(|miner| miner == address),
        })
    }

    pub fn network_summary(&self) -> NetworkSummary {
        let now = Utc::now();
        let (current_epoch_start, current_epoch_end) = crate::consensus::current_epoch_window(now, self.epoch_seconds);
        let accounts_total_ants: u64 = self.accounts.values().map(|account| account.ants_balance).sum();
        let chain_activated_ants: u64 = self
            .blocks
            .iter()
            .map(|block| block.activated_supply_ants)
            .sum();
        // If runtime account state is empty after restart/sync drift, preserve a stable
        // supply display from finalized block history instead of showing a false zero.
        let total_ants = if accounts_total_ants == 0 && chain_activated_ants > 0 {
            chain_activated_ants
        } else {
            accounts_total_ants
        };
        let used_supply_history_fallback = accounts_total_ants == 0 && chain_activated_ants > 0;
        let active_miners = if self.eligible_miners.is_empty() {
            self.blocks
                .last()
                .map(|block| block.miners.len())
                .unwrap_or(0)
        } else {
            self.eligible_miners.len()
        };
        let used_validator_history_fallback = self.eligible_miners.is_empty()
            && self
                .blocks
                .last()
                .map(|block| !block.miners.is_empty())
                .unwrap_or(false);
        let has_pending_block_work = self.has_pending_block_work();

        NetworkSummary {
            chain_id: self.chain_id.clone(),
            epoch_seconds: self.epoch_seconds,
            total_ants,
            total_anet: format_anet_fixed(total_ants),
            used_supply_history_fallback,
            active_miners,
            used_validator_history_fallback,
            latest_block_height: self.blocks.last().map(|block| block.block_height),
            current_epoch_start,
            current_epoch_end,
            seconds_until_epoch_end: (current_epoch_end - now).num_seconds().max(0),
            mempool_depth: self.mempool.len() as u64,
            pending_activated_supply_ants: self.pending_activated_supply_ants,
            has_pending_block_work,
            last_web2_sync_at: self.last_web2_sync_at,
            last_web2_sync_error: self.last_web2_sync_error.clone(),
        }
    }

    pub fn queue_transaction(&mut self, transaction: Transaction) -> Result<String> {
        transaction.validate()?;

        if self.mempool.len() >= MAX_MEMPOOL_TRANSACTIONS {
            return Err(anyhow!("mempool is full"));
        }

        let sender = self
            .accounts
            .get(&transaction.from)
            .ok_or_else(|| anyhow!("sender account not found in state"))?;

        if sender.sessions < crate::activation::MIN_SESSIONS_FOR_ANET {
            return Err(anyhow!(
                "sender must complete at least {} Web2 sessions before transferring ANET",
                crate::activation::MIN_SESSIONS_FOR_ANET
            ));
        }

        let recipient = self
            .accounts
            .get(&transaction.to)
            .ok_or_else(|| anyhow!("recipient must complete at least 1000 Web2 sessions before receiving ANET"))?;

        if recipient.sessions < crate::activation::MIN_SESSIONS_FOR_ANET {
            return Err(anyhow!(
                "recipient must complete at least {} Web2 sessions before receiving ANET",
                crate::activation::MIN_SESSIONS_FOR_ANET
            ));
        }

        let transaction_id = transaction.id()?;
        if self
            .mempool
            .iter()
            .any(|queued| queued.id().map(|id| id == transaction_id).unwrap_or(false))
        {
            return Err(anyhow!("duplicate transaction already queued"));
        }

        let pending_outgoing = self
            .mempool
            .iter()
            .filter(|tx| tx.from == transaction.from)
            .try_fold(0_u64, |sum, tx| {
                sum.checked_add(tx.total_debit()?)
                    .ok_or_else(|| anyhow!("pending debit overflowed"))
            })?;

        let required = transaction.total_debit()?;
        let available = sender
            .ants_balance
            .checked_sub(pending_outgoing)
            .ok_or_else(|| anyhow!("sender has no spendable balance left"))?;

        if available < required {
            return Err(anyhow!("insufficient ANTS balance for transaction and fee"));
        }

        self.mempool.push(transaction);
        Ok(transaction_id)
    }

    pub fn has_pending_block_work(&self) -> bool {
        !self.mempool.is_empty() || self.pending_activated_supply_ants > 0
    }

    pub fn has_block_in_epoch(&self, epoch_start: DateTime<Utc>) -> bool {
        self.blocks
            .last()
            .map(|block| block.epoch_start == epoch_start)
            .unwrap_or(false)
    }

    pub fn create_block(
        &mut self,
        epoch_start: DateTime<Utc>,
        epoch_end: DateTime<Utc>,
    ) -> Result<Block> {
        let block_height = self
            .blocks
            .last()
            .map(|block| block.block_height.saturating_add(1))
            .unwrap_or(0);
        let previous_hash = get_latest_hash(&self.chain_db)?.unwrap_or_else(|| "GENESIS".to_owned());
        let miners = self.eligible_miners.clone();
        let transactions = std::mem::take(&mut self.mempool);
        let activated_supply_ants = std::mem::take(&mut self.pending_activated_supply_ants);

        let block = Block::new(
            block_height,
            epoch_start,
            epoch_end,
            previous_hash,
            transactions,
            activated_supply_ants,
            miners,
        )?;

        apply_block(&mut self.accounts, &block)?;

        if !block.validate_hash()? {
            return Err(anyhow!("generated block hash failed validation"));
        }

        persist_block_to_db(&self.chain_db, &block)?;
        self.blocks.push(block.clone());
        self.persist()?;

        tracing::info!(
            block_height = block.block_height,
            hash = %block.hash,
            tx_count = block.transactions.len(),
            activated_supply_ants = block.activated_supply_ants,
            miners = block.miners.len(),
            total_fees_ants = block.total_fees_ants,
            "created TPoW block"
        );

        Ok(block)
    }

    pub fn persist(&self) -> Result<()> {
        self.chain_db
            .flush()
            .with_context(|| format!("failed to flush chain database at {}", self.chain_path.display()))?;
        Ok(())
    }

    fn persist_genesis_snapshot(&self) -> Result<()> {
        let mut accounts = self
            .accounts
            .values()
            .filter(|account| account.activated_ants > 0 || account.sessions > 0)
            .map(|account| crate::activation::GenesisAccount {
                address: account.address.clone(),
                ants_balance: account.activated_ants,
                sessions: account.sessions,
                total_activated_ants: account.total_activated_ants,
            })
            .collect::<Vec<_>>();
        accounts.sort_by(|left, right| left.address.cmp(&right.address));

        crate::activation::write_genesis(
            &self.genesis_path,
            &crate::activation::GenesisConfig {
                chain_id: self.chain_id.clone(),
                genesis_time: self.genesis_time,
                accounts,
            },
        )
    }
}

pub fn bootstrap_chain_store(genesis: &GenesisConfig, chain_path: &Path) -> Result<()> {
    let db_path = resolve_chain_db_path(chain_path);
    let chain_db = open_blockchain_db(&db_path)?;
    migrate_legacy_chain_json_if_needed(chain_path, &chain_db, &genesis.chain_id, genesis.genesis_time)?;
    ensure_chain_initialized(&chain_db, &genesis.chain_id, genesis.genesis_time)?;
    chain_db
        .flush()
        .with_context(|| format!("failed to flush chain database at {}", db_path.display()))?;
    Ok(())
}

pub fn init_blockchain(db_path: &Path, chain_id: &str, genesis_time: DateTime<Utc>) -> Result<Db> {
    let chain_db = open_blockchain_db(db_path)?;
    ensure_chain_initialized(&chain_db, chain_id, genesis_time)?;
    Ok(chain_db)
}

pub fn load_blockchain(chain_db: &Db) -> Result<Vec<Block>> {
    let mut blocks = Vec::new();
    let mut current_hash = match get_latest_hash(chain_db)? {
        Some(hash) => hash,
        None => return Ok(blocks),
    };

    loop {
        let key = block_key(&current_hash);
        let block_bytes = chain_db
            .get(&key)
            .with_context(|| format!("failed to load block by hash {current_hash}"))?
            .ok_or_else(|| anyhow!("chain tip references missing block hash {current_hash}"))?;

        let block: Block = bincode::deserialize(&block_bytes)
            .with_context(|| format!("failed to decode block for hash {current_hash}"))?;
        blocks.push(block.clone());

        if block.previous_hash == "GENESIS" {
            break;
        }
        current_hash = block.previous_hash;
    }

    blocks.reverse();
    validate_block_sequence(&blocks)?;
    Ok(blocks)
}

pub fn add_block(chain_db: &Db, data: &str) -> Result<Block> {
    let now = Utc::now();
    let blocks = load_blockchain(chain_db)?;
    let block_height = blocks
        .last()
        .map(|block| block.block_height.saturating_add(1))
        .unwrap_or(0);
    let previous_hash = get_latest_hash(chain_db)?.unwrap_or_else(|| "GENESIS".to_owned());

    let block = Block::new(
        block_height,
        now,
        now + ChronoDuration::seconds(1),
        previous_hash,
        Vec::new(),
        0,
        Vec::new(),
    )?;

    persist_block_to_db(chain_db, &block)?;
    tracing::info!(
        block_height = block.block_height,
        hash = %block.hash,
        data_len = data.len(),
        "added block through add_block(data)"
    );
    Ok(block)
}

pub fn get_latest_hash(chain_db: &Db) -> Result<Option<String>> {
    chain_db
        .get(LAST_HASH_KEY)
        .context("failed to read LAST_HASH from blockchain DB")
        .and_then(|maybe_hash| {
            maybe_hash
                .map(|bytes| {
                    String::from_utf8(bytes.to_vec())
                        .context("LAST_HASH contains invalid UTF-8 data")
                })
                .transpose()
        })
}

fn open_blockchain_db(db_path: &Path) -> Result<Db> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!("failed to create blockchain DB parent directory {}", parent.display())
        })?;
    }

    sled::open(db_path).with_context(|| format!("failed to open blockchain DB at {}", db_path.display()))
}

fn ensure_chain_initialized(chain_db: &Db, chain_id: &str, genesis_time: DateTime<Utc>) -> Result<()> {
    if get_latest_hash(chain_db)?.is_some() {
        let blocks = load_blockchain(chain_db)?;
        let height = blocks.last().map(|block| block.block_height).unwrap_or(0);
        tracing::info!(height, "Loaded existing chain at height {}", height);
        return Ok(());
    }

    let genesis_block = Block::new(
        0,
        genesis_time,
        genesis_time + ChronoDuration::seconds(1),
        "GENESIS".to_owned(),
        Vec::new(),
        0,
        Vec::new(),
    )?;
    persist_block_to_db(chain_db, &genesis_block)?;
    chain_db
        .insert(b"CHAIN_ID", chain_id.as_bytes())
        .context("failed to persist CHAIN_ID metadata")?;
    chain_db
        .insert(b"GENESIS_TIME", genesis_time.to_rfc3339().as_bytes())
        .context("failed to persist GENESIS_TIME metadata")?;
    chain_db.flush().context("failed to flush new genesis block to DB")?;
    tracing::info!("Created genesis block");
    Ok(())
}

fn persist_block_to_db(chain_db: &Db, block: &Block) -> Result<()> {
    let key = block_key(&block.hash);
    if chain_db
        .contains_key(&key)
        .with_context(|| format!("failed to check existing block hash {}", block.hash))?
    {
        return Err(anyhow!("refusing to overwrite existing block hash {}", block.hash));
    }

    let encoded = bincode::serialize(block)
        .with_context(|| format!("failed to serialize block {}", block.block_height))?;
    chain_db
        .insert(&key, encoded)
        .with_context(|| format!("failed to store block {}", block.block_height))?;
    chain_db
        .insert(LAST_HASH_KEY, block.hash.as_bytes())
        .context("failed to update LAST_HASH")?;
    Ok(())
}

fn migrate_legacy_chain_json_if_needed(
    legacy_chain_path: &Path,
    chain_db: &Db,
    chain_id: &str,
    genesis_time: DateTime<Utc>,
) -> Result<()> {
    if get_latest_hash(chain_db)?.is_some() {
        return Ok(());
    }

    if !legacy_chain_path.exists() || legacy_chain_path.extension().and_then(|ext| ext.to_str()) != Some("json") {
        return Ok(());
    }

    let contents = fs::read_to_string(legacy_chain_path)
        .with_context(|| format!("failed to read legacy chain file {}", legacy_chain_path.display()))?;
    let chain: ChainStore = serde_json::from_str(&contents)
        .with_context(|| format!("failed to parse legacy chain file {}", legacy_chain_path.display()))?;

    if chain.chain_id != chain_id {
        return Err(anyhow!(
            "legacy chain file {} belongs to chain_id {} instead of {}",
            legacy_chain_path.display(),
            chain.chain_id,
            chain_id
        ));
    }
    if chain.genesis_time != genesis_time {
        return Err(anyhow!(
            "legacy chain file {} genesis_time does not match genesis.json",
            legacy_chain_path.display()
        ));
    }

    validate_block_sequence(&chain.blocks)?;
    for block in &chain.blocks {
        persist_block_to_db(chain_db, block)?;
    }

    if let Some(height) = chain.blocks.last().map(|block| block.block_height) {
        tracing::info!(height, "migrated legacy JSON chain into sled at height {}", height);
    }

    chain_db.flush().context("failed to flush migrated legacy blocks")?;
    Ok(())
}

pub(crate) fn resolve_chain_db_path(chain_path: &Path) -> PathBuf {
    if chain_path.extension().and_then(|ext| ext.to_str()) == Some("json") {
        chain_path.with_extension("sled")
    } else {
        chain_path.to_path_buf()
    }
}

fn block_key(hash: &str) -> Vec<u8> {
    let mut key = Vec::with_capacity(BLOCK_KEY_PREFIX.len() + hash.len());
    key.extend_from_slice(BLOCK_KEY_PREFIX);
    key.extend_from_slice(hash.as_bytes());
    key
}

fn replay_blocks(accounts: &mut HashMap<String, AccountState>, blocks: &[Block]) -> Result<()> {
    for block in blocks {
        apply_block(accounts, block)?;
    }

    Ok(())
}

fn validate_block_sequence(blocks: &[Block]) -> Result<()> {
    let mut previous_hash = "GENESIS".to_owned();
    let mut previous_epoch_end = None;

    for (index, block) in blocks.iter().enumerate() {
        block.validate_structure()?;
        if !block.validate_hash()? {
            return Err(anyhow!("stored block {} failed hash validation", block.block_height));
        }
        if block.block_height != index as u64 {
            return Err(anyhow!(
                "stored block height {} is out of sequence at position {}",
                block.block_height,
                index
            ));
        }
        if block.previous_hash != previous_hash {
            return Err(anyhow!(
                "stored block {} has invalid previous hash linkage",
                block.block_height
            ));
        }
        if let Some(previous_epoch_end) = previous_epoch_end {
            if block.epoch_start < previous_epoch_end {
                return Err(anyhow!(
                    "stored block {} overlaps an earlier epoch",
                    block.block_height
                ));
            }
        }

        previous_hash = block.hash.clone();
        previous_epoch_end = Some(block.epoch_end);
    }

    Ok(())
}

fn apply_block(accounts: &mut HashMap<String, AccountState>, block: &Block) -> Result<()> {
    for transaction in &block.transactions {
        let sender = accounts
            .get_mut(&transaction.from)
            .ok_or_else(|| anyhow!("sender account not found while applying block"))?;
        let debit = transaction.total_debit()?;
        sender.ants_balance = sender
            .ants_balance
            .checked_sub(debit)
            .ok_or_else(|| anyhow!("sender balance underflow while applying block"))?;
        sender.activated_ants = sender.activated_ants.saturating_sub(debit);

        let recipient = accounts.entry(transaction.to.clone()).or_insert(AccountState {
            address: transaction.to.clone(),
            ants_balance: 0,
            activated_ants: 0,
            total_activated_ants: 0,
            sessions: 0,
        });
        recipient.ants_balance = recipient
            .ants_balance
            .checked_add(transaction.amount_ants)
            .ok_or_else(|| anyhow!("recipient balance overflow while applying block"))?;
    }

    distribute_fees(accounts, block)
}

fn distribute_fees(accounts: &mut HashMap<String, AccountState>, block: &Block) -> Result<()> {
    if block.total_fees_ants == 0 {
        return Ok(());
    }

    if block.miners.is_empty() {
        let reserve = accounts
            .entry(SYSTEM_FEE_RESERVE_ADDRESS.to_owned())
            .or_insert(AccountState {
                address: SYSTEM_FEE_RESERVE_ADDRESS.to_owned(),
                ants_balance: 0,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 0,
            });
        reserve.ants_balance = reserve
            .ants_balance
            .checked_add(block.total_fees_ants)
            .ok_or_else(|| anyhow!("fee reserve overflowed"))?;
        return Ok(());
    }

    let remainder = block.total_fees_ants % block.miners.len() as u64;
    for miner in &block.miners {
        let account = accounts.entry(miner.clone()).or_insert(AccountState {
            address: miner.clone(),
            ants_balance: 0,
            activated_ants: 0,
            total_activated_ants: 0,
            sessions: 0,
        });
        account.ants_balance = account
            .ants_balance
            .checked_add(block.fee_per_miner)
            .ok_or_else(|| anyhow!("miner fee distribution overflowed"))?;
    }

    if remainder > 0 {
        let reserve = accounts
            .entry(SYSTEM_FEE_RESERVE_ADDRESS.to_owned())
            .or_insert(AccountState {
                address: SYSTEM_FEE_RESERVE_ADDRESS.to_owned(),
                ants_balance: 0,
                activated_ants: 0,
                total_activated_ants: 0,
                sessions: 0,
            });
        reserve.ants_balance = reserve
            .ants_balance
            .checked_add(remainder)
            .ok_or_else(|| anyhow!("fee reserve overflowed"))?;
    }

    Ok(())
}

pub fn format_anet_fixed(ants: u64) -> String {
    let whole = ants / ANTS_PER_ANET;
    let fractional = ants % ANTS_PER_ANET;
    format!("{whole}.{fractional:08}")
}