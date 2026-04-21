use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, TimeDelta, TimeZone, Utc};

use crate::state::SharedState;

pub const DEFAULT_EPOCH_SECONDS: u64 = 2;
pub const DEFAULT_WORKER_SESSION_SECONDS: u64 = 21_600;

pub fn current_epoch_window(now: DateTime<Utc>, epoch_seconds: u64) -> (DateTime<Utc>, DateTime<Utc>) {
    let epoch_seconds = epoch_seconds as i64;
    let epoch_start_ts = now.timestamp() - now.timestamp().rem_euclid(epoch_seconds);
    let epoch_end_ts = epoch_start_ts + epoch_seconds;

    (
        Utc.timestamp_opt(epoch_start_ts, 0).single().expect("valid epoch start"),
        Utc.timestamp_opt(epoch_end_ts, 0).single().expect("valid epoch end"),
    )
}

pub fn epoch_window_from_start(
    epoch_start: DateTime<Utc>,
    epoch_seconds: u64,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let epoch_end = epoch_start
        + TimeDelta::seconds(i64::try_from(epoch_seconds).expect("epoch seconds fit in i64"));
    (epoch_start, epoch_end)
}

pub async fn run_consensus(state: SharedState, epoch_seconds: u64) -> Result<()> {
    loop {
        let now = Utc::now();
        let (current_epoch_start, _) = current_epoch_window(now, epoch_seconds);

        {
            let mut state = state.write().await;
            let epoch_delta = TimeDelta::seconds(
                i64::try_from(epoch_seconds).expect("epoch seconds fit in i64"),
            );
            let mut next_epoch_start = state
                .last_epoch_start()
                .map(|last_epoch_start| last_epoch_start + epoch_delta)
                .unwrap_or(current_epoch_start);

            while next_epoch_start <= current_epoch_start {
                let (epoch_start, epoch_end) = epoch_window_from_start(next_epoch_start, epoch_seconds);
                state.create_block(epoch_start, epoch_end)?;
                next_epoch_start = epoch_end;
            }
        }

        tokio::time::sleep(consensus_poll_interval(epoch_seconds)).await;
    }
}

fn consensus_poll_interval(epoch_seconds: u64) -> Duration {
    if epoch_seconds <= 2 {
        Duration::from_millis(200)
    } else if epoch_seconds <= 5 {
        Duration::from_millis(400)
    } else if epoch_seconds <= 30 {
        Duration::from_millis(800)
    } else {
        Duration::from_secs(1)
    }
}