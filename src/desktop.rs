//! Desktop mode: with no arguments the binary runs a mainnet follower for the
//! signed-in user, like `bitcoind`, and opens its dashboard in the browser.

use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anet_private_mainnet::{
    archive,
    authority::MAINNET_CHAIN_ID,
    follower::{self, FollowerConfig, MAINNET_PEERS},
};
use anyhow::{anyhow, bail, Context, Result};

/// The block checks of the oldest blocks log a line each; a console is the
/// whole interface here, so it shows only problems.
pub const LOG_FILTER: &str = "info,anet_private_mainnet::block=error";

pub async fn run(interval: Duration) -> Result<()> {
    let result = start(interval).await;
    // A console window opened by a double-click closes on exit: keep the
    // error readable.
    if cfg!(windows) && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        if let Err(error) = &result {
            eprintln!("Error: {error:#}\n\nPress Enter to close this window.");
            let _ = std::io::stdin().read_line(&mut String::new());
            std::process::exit(1);
        }
    }
    result
}

async fn start(interval: Duration) -> Result<()> {
    let store = env_value("ANET_FOLLOWER_STORE")
        .map(PathBuf::from)
        .or_else(store_dir)
        .ok_or_else(|| anyhow!("no home directory found; set ANET_FOLLOWER_STORE"))?;
    let bind: SocketAddr = env_value("ANET_FOLLOWER_RPC_BIND")
        .unwrap_or_else(|| "127.0.0.1:9090".to_owned())
        .parse()
        .context("invalid ANET_FOLLOWER_RPC_BIND")?;
    let dashboard = format!("http://{bind}/");

    if std::net::TcpListener::bind(bind).is_err() {
        if is_anet_node(bind).await {
            println!("An A Network node is already running: {dashboard}");
            open_browser(&dashboard).await;
            return Ok(());
        }
        let program = std::env::args().next().unwrap_or_default();
        bail!(
            "{bind} is used by another program. Close it, or run the node on another port:\n  \
             \"{program}\" --follow-peer {} --follower-store \"{}\" --rpc-bind 127.0.0.1:9091\n\
             and open http://127.0.0.1:9091/",
            MAINNET_PEERS.join(","),
            store.display()
        );
    }

    println!("A Network node {}", anet_private_mainnet::VERSION);
    println!("Dashboard: {dashboard}");
    println!("Data:      {}", store.display());
    println!("It checks every block and keeps a copy; it never mines or earns.");
    println!("Closing this window stops the node.\n");
    tokio::spawn(async move {
        while tokio::net::TcpStream::connect(bind).await.is_err() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        open_browser(&dashboard).await;
    });

    let mut config = FollowerConfig::mainnet(store, bind);
    config.interval = interval;
    config.archive_url = archive::url_from_env();
    follower::run(config).await
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The node's store in the per-user data directory.
fn store_dir() -> Option<PathBuf> {
    let dir = |name: &str| env_value(name).map(PathBuf::from);
    let base = if cfg!(windows) {
        dir("LOCALAPPDATA").map(|dir| dir.join("A Network"))
    } else if cfg!(target_os = "macos") {
        dir("HOME").map(|home| home.join("Library/Application Support/A Network"))
    } else {
        dir("XDG_DATA_HOME")
            .or_else(|| dir("HOME").map(|home| home.join(".local/share")))
            .map(|dir| dir.join("a-network"))
    };
    base.map(|dir| dir.join("node").join("store"))
}

/// Whether an A Network follower answers on `bind` (an empty one has no chain id yet).
async fn is_anet_node(bind: SocketAddr) -> bool {
    let health = async {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()?;
        let body: serde_json::Value = client
            .get(format!("http://{bind}/health"))
            .send()
            .await?
            .json()
            .await?;
        anyhow::Ok(body)
    };
    health.await.is_ok_and(|body| {
        body["role"] == "follower"
            && matches!(body["chain_id"].as_str(), Some(MAINNET_CHAIN_ID | ""))
    })
}

/// Open the dashboard in the default browser, unless `ANET_NO_BROWSER=1`.
async fn open_browser(url: &str) {
    if env_value("ANET_NO_BROWSER").as_deref() == Some("1") {
        return;
    }
    let mut command = if cfg!(windows) {
        let mut command = tokio::process::Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    } else if cfg!(target_os = "macos") {
        tokio::process::Command::new("open")
    } else {
        tokio::process::Command::new("xdg-open")
    };
    if !command
        .arg(url)
        .status()
        .await
        .is_ok_and(|status| status.success())
    {
        println!("Open {url} in a browser to see the node.");
    }
}
