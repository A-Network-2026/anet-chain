mod activation;
mod block;
mod consensus;
mod db;
mod rpc;
mod state;
mod transaction;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser};
use tokio::sync::RwLock;

#[derive(Debug, Parser)]
#[command(author, version, about = "ANET Layer 1 TPoW testnet node with Genesis Activation")]
struct Cli {
    #[arg(long)]
    init_genesis: bool,

    #[arg(long)]
    start_node: bool,

    #[arg(long)]
    bootstrap: bool,

    #[arg(long, default_value = "config/genesis.json")]
    genesis_path: PathBuf,

    #[arg(long, default_value = "data/chain.json")]
    chain_path: PathBuf,

    #[arg(long)]
    bind: Option<String>,

    #[arg(long)]
    epoch_seconds: Option<u64>,
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    init_tracing();

    let cli = Cli::parse();
    if !cli.init_genesis && !cli.start_node && !cli.bootstrap {
        Cli::command().print_help()?;
        println!();
        return Ok(());
    }

    let mut genesis = None;

    if cli.init_genesis {
        let generated = activation::activate_genesis(&cli.genesis_path).await?;
        tracing::info!(path = %cli.genesis_path.display(), accounts = generated.accounts.len(), "completed Genesis Activation from the Ant Ledger");
        genesis = Some(generated);
    }

    if cli.bootstrap {
        let loaded = match genesis.clone() {
            Some(genesis) => genesis,
            None if cli.genesis_path.exists() => activation::load_genesis(&cli.genesis_path)?,
            None => activation::activate_genesis(&cli.genesis_path).await?,
        };
        state::bootstrap_chain_store(&loaded, &cli.chain_path)?;
        tracing::info!(path = %cli.chain_path.display(), "bootstrapped local chain storage");
        genesis = Some(loaded);
    }

    if cli.start_node {
        let loaded = match genesis {
            Some(genesis) => genesis,
            None if cli.genesis_path.exists() => activation::load_genesis(&cli.genesis_path)?,
            None => activation::activate_genesis(&cli.genesis_path).await?,
        };

        let epoch_seconds = resolve_epoch_seconds(cli.epoch_seconds)?;

        let mut node_state = state::NodeState::from_genesis(loaded, cli.chain_path.clone(), epoch_seconds)?;
        if let Ok(client) = db::connect().await {
            match db::load_eligible_validators(&client).await {
                Ok(validators) if !validators.is_empty() => node_state.replace_validators(validators),
                Ok(_) => tracing::warn!("no eligible validators were returned by PostgreSQL"),
                Err(error) => tracing::warn!(?error, "failed to refresh validator set from PostgreSQL"),
            }
        } else {
            tracing::warn!("postgres is unavailable; starting with validators from genesis.json");
        }

        let shared_state = Arc::new(RwLock::new(node_state));
        let consensus_state = shared_state.clone();
        tokio::spawn(async move {
            if let Err(error) = consensus::run_consensus(consensus_state, epoch_seconds).await {
                tracing::error!(?error, "consensus loop exited");
            }
        });

        let bind_addr = resolve_bind_addr(cli.bind)?;
        rpc::run_server(shared_state, bind_addr).await?;
    }

    Ok(())
}

fn resolve_bind_addr(bind: Option<String>) -> Result<SocketAddr> {
    let default_port = std::env::var("PORT").unwrap_or_else(|_| "8080".to_owned());
    let bind = bind.unwrap_or_else(|| format!("0.0.0.0:{default_port}"));
    bind.parse()
        .with_context(|| format!("failed to parse bind address {bind}"))
}

fn resolve_epoch_seconds(epoch_seconds: Option<u64>) -> Result<u64> {
    if let Some(epoch_seconds) = epoch_seconds {
        return validate_epoch_seconds(epoch_seconds);
    }

    let value = std::env::var("ANET_EPOCH_SECONDS")
        .ok()
        .filter(|value| !value.trim().is_empty());

    match value {
        Some(value) => {
            let parsed = value
                .parse::<u64>()
                .with_context(|| format!("failed to parse ANET_EPOCH_SECONDS value {value}"))?;
            validate_epoch_seconds(parsed)
        }
        None => Ok(consensus::DEFAULT_EPOCH_SECONDS),
    }
}

fn validate_epoch_seconds(epoch_seconds: u64) -> Result<u64> {
    if epoch_seconds == 0 {
        anyhow::bail!("epoch seconds must be greater than zero")
    }

    Ok(epoch_seconds)
}

fn init_tracing() {
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| "info,anet_testnet=info".to_owned());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();
}