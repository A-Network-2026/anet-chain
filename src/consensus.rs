use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, TimeZone, Utc};

use crate::state::SharedState;

pub const DEFAULT_EPOCH_SECONDS: u64 = 21_600;

pub fn current_epoch_window(now: DateTime<Utc>, epoch_seconds: u64) -> (DateTime<Utc>, DateTime<Utc>) {
    let epoch_seconds = epoch_seconds as i64;
    let epoch_start_ts = now.timestamp() - now.timestamp().rem_euclid(epoch_seconds);
    let epoch_end_ts = epoch_start_ts + epoch_seconds;

    (
        Utc.timestamp_opt(epoch_start_ts, 0).single().expect("valid epoch start"),
        Utc.timestamp_opt(epoch_end_ts, 0).single().expect("valid epoch end"),
    )
}

pub async fn run_consensus(state: SharedState, epoch_seconds: u64) -> Result<()> {
    loop {
        let now = Utc::now();
        let (epoch_start, epoch_end) = current_epoch_window(now, epoch_seconds);

        let needs_block = {
            let state = state.read().await;
            state
                .last_epoch_start()
                .map(|last_epoch_start| last_epoch_start < epoch_start)
                .unwrap_or(true)
        };

        if needs_block {
            let mut state = state.write().await;
            let should_still_create = state
                .last_epoch_start()
                .map(|last_epoch_start| last_epoch_start < epoch_start)
                .unwrap_or(true);
            if should_still_create {
                state.create_block(epoch_start, epoch_end)?;
            }
        }

        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}