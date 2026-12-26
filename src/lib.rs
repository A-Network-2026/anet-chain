//! ANET Core, the reference node of A Network, as a library. The node binary
//! (`src/main.rs`) and the phone library (`mobile/`) are built on it.

pub mod activation;
pub mod archive;
mod attribution;
pub mod authority;
mod bitcoin;
pub mod block;
mod bridge_vault;
mod burn;
mod chain_index;
pub mod consensus;
mod creator_nft;
pub mod db;
mod dex;
mod domain;
mod events;
mod fee;
pub mod follower;
mod htlc;
mod ledger;
mod nft_identity;
mod oracle;
pub mod pq;
pub mod restore;
pub mod rpc;
mod session_commit;
pub mod state;
mod support;
pub mod sync;
mod token;
mod transaction;
pub mod validator_set;
mod vesting;
mod wallet;
pub mod wallet_cli;

/// Version of this release (`Cargo.toml`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn consensus_enabled() -> bool {
    std::env::var("ANET_ENABLE_CONSENSUS")
        .map(|value| {
            let normalized = value.trim().to_ascii_lowercase();
            !(normalized == "0"
                || normalized == "false"
                || normalized == "no"
                || normalized == "off")
        })
        .unwrap_or(true)
}
