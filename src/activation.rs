use std::{fs, path::Path};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::db;

pub const CHAIN_ID: &str = "anet-private-mainnet-1";
pub const ANTS_PER_SESSION: u64 = 4_882_812;
pub const ANTS_PER_ANET: u64 = 100_000_000;
pub const MIN_SESSIONS_FOR_ANET: u64 = 1_000;

/// THE single source-of-truth eligibility predicate.
///
/// "A wallet is eligible once it has completed at least
/// `MIN_SESSIONS_FOR_ANET` sessions." This rule is referenced by the chain's
/// validator selection (`state::compute_validators_from_accounts`) AND must be
/// mirrored *byte-for-byte* by the Web2 backend's `is_eligible` computation and
/// by the signed session-oracle (`oracle::SignedSessionSnapshot`). Defining it
/// in one place is what keeps Web2 logic and on-chain consensus consistent:
/// neither side may invent its own threshold.
#[inline]
pub fn is_session_eligible(sessions: u64) -> bool {
    sessions >= MIN_SESSIONS_FOR_ANET
}

/// Hard cap on the size of the active validator set.
///
/// Bitcoin-aligned design choice: small, deterministic, ungovernable.
/// 2,100 is chosen as a nod to Bitcoin's "21" magic number (21M supply
/// cap; 210,000 blocks per halving era). It is large enough for global
/// geographic decentralization while keeping per-block fee distribution
/// economically meaningful for each seated validator.
///
/// Selection when more than `MAX_VALIDATORS` accounts are eligible is
/// deterministic: sessions DESC, then address ASC (see
/// `state::compute_validators_from_accounts`).
pub const MAX_VALIDATORS: usize = 2_100;

// ─────────────────────────────────────────────────────────────────────────────
// Bitcoin-style capped emission schedule
// ─────────────────────────────────────────────────────────────────────────────
//
// ANET issuance mirrors Bitcoin's monetary policy: a fixed, ungovernable
// schedule with a hard supply ceiling that any node can verify independently.
// Unlike Bitcoin — whose subsidy halves on BLOCK HEIGHT — ANET halves on
// CUMULATIVE NETWORK SESSIONS, because a session is this chain's unit of
// proof-of-work and blocks here are produced on-demand (an idle network mints
// no blocks, so height is not a usable clock).
//
// The schedule is defined ONCE here and MUST be mirrored byte-for-byte by the
// Web2 backend (`rmp-site/backend/services/miningEngine.js`). Neither side may
// invent its own numbers — that is what keeps Web2-credited balances and
// on-chain supply consistent.
//
// Two eras:
//   1. Launch tranche — the first `LAUNCH_TRANCHE_SESSIONS` sessions pay the
//      generous bootstrap reward `LAUNCH_REWARD_ANTS` (the rate every existing
//      wallet was already credited at). This is the high-subsidy early era.
//   2. Post-launch — the reward resets to `POST_LAUNCH_BASE_REWARD_ANTS` and
//      halves every `HALVING_INTERVAL_SESSIONS` sessions, tapering to exactly 0
//      (the base is a power of two, so integer halving reaches 0 at stage 19).
//
// The geometric series is bounded, so total issuance converges to a finite cap
// at or below `MAX_SUPPLY_ANTS` (21,000,000 ANET); `capped_session_reward_ants`
// additionally enforces that ceiling as a hard invariant.

/// Permanent hard supply ceiling, in whole ANET. Bitcoin's "21 million".
pub const MAX_SUPPLY_ANET: u64 = 21_000_000;

/// Permanent hard supply ceiling, in ANTS (`MAX_SUPPLY_ANET * ANTS_PER_ANET`).
/// No schedule or admin path may ever mint ANET beyond this total.
pub const MAX_SUPPLY_ANTS: u64 = MAX_SUPPLY_ANET * ANTS_PER_ANET;

/// Length of the launch tranche (high-subsidy bootstrap era), in cumulative
/// network sessions. While `total_sessions < LAUNCH_TRANCHE_SESSIONS`, every
/// session pays `LAUNCH_REWARD_ANTS`.
pub const LAUNCH_TRANCHE_SESSIONS: u64 = 500_000;

/// Per-session reward during the launch tranche, in ANTS. Identical to the
/// historical `ANTS_PER_SESSION`, so existing balances are unaffected.
pub const LAUNCH_REWARD_ANTS: u64 = ANTS_PER_SESSION;

/// First post-launch per-session reward, in ANTS. A power of two (2^18) so the
/// halving series reaches exactly 0.
pub const POST_LAUNCH_BASE_REWARD_ANTS: u64 = 262_144;

/// Sessions between post-launch halvings. Chosen so the bounded geometric
/// series (launch tranche + post-launch halvings) converges just under the
/// 21,000,000 ANET ceiling.
pub const HALVING_INTERVAL_SESSIONS: u64 = 4_000_000_000;

/// Final halving stage. `POST_LAUNCH_BASE_REWARD_ANTS >> 19 == 0`, so issuance
/// has fully tapered to zero by this stage. The stage is clamped here so the
/// bit-shift in `session_reward_ants` can never overflow.
pub const MAX_HALVING_STAGE: u64 = 19;

/// Cumulative sessions elapsed since the end of the launch tranche.
#[inline]
pub fn post_launch_sessions(total_sessions: u64) -> u64 {
    total_sessions.saturating_sub(LAUNCH_TRANCHE_SESSIONS)
}

/// Current halving stage for a given cumulative network session count. Stage 0
/// covers the launch tranche and the first post-launch interval; each further
/// `HALVING_INTERVAL_SESSIONS` advances the stage by one, clamped at
/// `MAX_HALVING_STAGE` (where the reward is already 0).
pub fn halving_stage(total_sessions: u64) -> u64 {
    if total_sessions < LAUNCH_TRANCHE_SESSIONS {
        return 0;
    }
    (post_launch_sessions(total_sessions) / HALVING_INTERVAL_SESSIONS).min(MAX_HALVING_STAGE)
}

/// Per-session reward (ANTS) for the NEXT session, given how many sessions the
/// network has already completed — the pure schedule, before the global supply
/// clamp. Flat `LAUNCH_REWARD_ANTS` during the launch tranche; afterwards it
/// halves geometrically to 0.
pub fn session_reward_ants(total_sessions_completed: u64) -> u64 {
    if total_sessions_completed < LAUNCH_TRANCHE_SESSIONS {
        return LAUNCH_REWARD_ANTS;
    }
    // `stage` is clamped to `MAX_HALVING_STAGE` (19), so the shift never
    // overflows and the reward floors at 0.
    let stage = halving_stage(total_sessions_completed);
    POST_LAUNCH_BASE_REWARD_ANTS >> stage
}

/// Per-session reward (ANTS) clamped by the hard supply ceiling. Returns 0 once
/// `MAX_SUPPLY_ANTS` has been minted, and trims the final reward so cumulative
/// issuance lands exactly on the cap — the same rule the Web2 crediting path
/// enforces. This is the Bitcoin invariant: no node mints past 21,000,000 ANET.
///
/// Reserved canonical API: the live L1 issuance path (`state::sync_activated_accounts`)
/// currently enforces the same ceiling on activation *deltas*, but this
/// per-session form is verified by tests and mirrored by the Web2 backend.
#[allow(dead_code)]
pub fn capped_session_reward_ants(total_sessions_completed: u64, total_minted_ants: u64) -> u64 {
    if total_minted_ants >= MAX_SUPPLY_ANTS {
        return 0;
    }
    let remaining = MAX_SUPPLY_ANTS - total_minted_ants;
    session_reward_ants(total_sessions_completed).min(remaining)
}

/// Total ANTS the schedule will ever emit if run to exhaustion (reward 0). This
/// is the emergent cap — analogous to Bitcoin's 20,999,999.97 BTC — and is
/// guaranteed `<= MAX_SUPPLY_ANTS`.
///
/// Reserved canonical API: verified by tests as a hard invariant on the tuned
/// schedule constants; not called on a hot path.
#[allow(dead_code)]
pub fn lifetime_emission_ants() -> u64 {
    let launch = LAUNCH_TRANCHE_SESSIONS.saturating_mul(LAUNCH_REWARD_ANTS);
    let mut post = 0_u64;
    let mut stage = 0_u64;
    while stage < MAX_HALVING_STAGE {
        let reward = POST_LAUNCH_BASE_REWARD_ANTS >> stage;
        post = post.saturating_add(HALVING_INTERVAL_SESSIONS.saturating_mul(reward));
        stage += 1;
    }
    launch.saturating_add(post)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenesisAccount {
    pub address: String,
    pub ants_balance: u64,
    pub sessions: u64,
    #[serde(default)]
    pub total_activated_ants: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenesisConfig {
    pub chain_id: String,
    pub genesis_time: DateTime<Utc>,
    pub accounts: Vec<GenesisAccount>,
}

pub async fn activate_genesis(path: &Path) -> Result<GenesisConfig> {
    let client = db::connect().await?;
    let ant_ledger_accounts = db::load_genesis_accounts(&client).await?;

    let accounts = ant_ledger_accounts
        .into_iter()
        .map(|row| GenesisAccount {
            address: row.wallet_address,
            ants_balance: row
                .ants_balance
                .max(row.sessions.saturating_mul(ANTS_PER_SESSION)),
            sessions: row.sessions,
            total_activated_ants: row
                .ants_balance
                .max(row.sessions.saturating_mul(ANTS_PER_SESSION)),
        })
        .collect();

    let genesis = GenesisConfig {
        chain_id: CHAIN_ID.to_owned(),
        genesis_time: Utc::now(),
        accounts,
    };

    write_genesis(path, &genesis)?;
    Ok(genesis)
}

pub fn load_genesis(path: &Path) -> Result<GenesisConfig> {
    let contents = fs::read_to_string(path)
        .with_context(|| format!("failed to read genesis file at {}", path.display()))?;
    let genesis = serde_json::from_str(&contents)
        .with_context(|| format!("failed to parse genesis file at {}", path.display()))?;
    Ok(genesis)
}

pub fn write_genesis(path: &Path, genesis: &GenesisConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create config directory {}", parent.display()))?;
    }

    let encoded = serde_json::to_string_pretty(genesis)?;
    fs::write(path, encoded)
        .with_context(|| format!("failed to write genesis file at {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod emission_tests {
    use super::*;

    #[test]
    fn max_supply_is_21_million_anet() {
        assert_eq!(MAX_SUPPLY_ANTS, 2_100_000_000_000_000);
        assert_eq!(MAX_SUPPLY_ANTS, MAX_SUPPLY_ANET * ANTS_PER_ANET);
    }

    #[test]
    fn launch_tranche_pays_legacy_reward() {
        assert_eq!(session_reward_ants(0), LAUNCH_REWARD_ANTS);
        assert_eq!(session_reward_ants(1), LAUNCH_REWARD_ANTS);
        assert_eq!(
            session_reward_ants(LAUNCH_TRANCHE_SESSIONS - 1),
            LAUNCH_REWARD_ANTS
        );
        assert_eq!(halving_stage(LAUNCH_TRANCHE_SESSIONS - 1), 0);
        // The launch reward must equal the historical flat rate so no existing
        // balance changes.
        assert_eq!(LAUNCH_REWARD_ANTS, ANTS_PER_SESSION);
    }

    #[test]
    fn post_launch_starts_at_base_then_halves() {
        // First post-launch session pays the post-launch base.
        assert_eq!(
            session_reward_ants(LAUNCH_TRANCHE_SESSIONS),
            POST_LAUNCH_BASE_REWARD_ANTS
        );
        // One full interval in -> stage 1 -> base / 2.
        let one_interval = LAUNCH_TRANCHE_SESSIONS + HALVING_INTERVAL_SESSIONS;
        assert_eq!(halving_stage(one_interval), 1);
        assert_eq!(
            session_reward_ants(one_interval),
            POST_LAUNCH_BASE_REWARD_ANTS / 2
        );
        // Two intervals -> stage 2 -> base / 4.
        let two_intervals = LAUNCH_TRANCHE_SESSIONS + 2 * HALVING_INTERVAL_SESSIONS;
        assert_eq!(halving_stage(two_intervals), 2);
        assert_eq!(
            session_reward_ants(two_intervals),
            POST_LAUNCH_BASE_REWARD_ANTS / 4
        );
    }

    #[test]
    fn reward_tapers_to_exactly_zero() {
        // Base is 2^18, so the reward is 1 at stage 18 and 0 from stage 19 on.
        let at_stage_18 = LAUNCH_TRANCHE_SESSIONS + 18 * HALVING_INTERVAL_SESSIONS;
        assert_eq!(session_reward_ants(at_stage_18), 1);
        let at_stage_19 = LAUNCH_TRANCHE_SESSIONS + 19 * HALVING_INTERVAL_SESSIONS;
        assert_eq!(session_reward_ants(at_stage_19), 0);
        // Stays 0 far past the final stage (clamped, no shift overflow / panic).
        let far_future = LAUNCH_TRANCHE_SESSIONS + 1_000 * HALVING_INTERVAL_SESSIONS;
        assert_eq!(session_reward_ants(far_future), 0);
        assert_eq!(session_reward_ants(u64::MAX), 0);
    }

    #[test]
    fn reward_is_monotonically_non_increasing() {
        let mut prev = session_reward_ants(LAUNCH_TRANCHE_SESSIONS);
        for stage in 1..=MAX_HALVING_STAGE {
            let reward =
                session_reward_ants(LAUNCH_TRANCHE_SESSIONS + stage * HALVING_INTERVAL_SESSIONS);
            assert!(
                reward <= prev,
                "reward increased at stage {stage}: {reward} > {prev}"
            );
            prev = reward;
        }
    }

    #[test]
    fn lifetime_emission_within_hard_cap() {
        let total = lifetime_emission_ants();
        assert!(
            total <= MAX_SUPPLY_ANTS,
            "lifetime emission {total} exceeds cap {MAX_SUPPLY_ANTS}"
        );
        // Sanity: the series converges close to 21M (within 0.1% of the cap),
        // like Bitcoin's 20,999,999.97 BTC.
        let floor = MAX_SUPPLY_ANTS - MAX_SUPPLY_ANTS / 1000;
        assert!(
            total >= floor,
            "lifetime emission {total} is unexpectedly far below cap {MAX_SUPPLY_ANTS}"
        );
    }

    #[test]
    fn cap_clamp_trims_final_reward_then_stops() {
        // One reward short of the cap -> reward trimmed to exactly the remainder.
        let near = MAX_SUPPLY_ANTS - 10;
        assert_eq!(capped_session_reward_ants(0, near), 10);
        // At/over the cap -> issuance has ended.
        assert_eq!(capped_session_reward_ants(0, MAX_SUPPLY_ANTS), 0);
        assert_eq!(capped_session_reward_ants(0, MAX_SUPPLY_ANTS + 1), 0);
        // Below the cap, the clamp is a no-op on the normal schedule.
        assert_eq!(capped_session_reward_ants(0, 0), LAUNCH_REWARD_ANTS);
    }
}

