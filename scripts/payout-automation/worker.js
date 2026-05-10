const fs = require('fs');
const path = require('path');
const { execSync } = require('child_process');

const CONFIG_PATH = process.env.CONFIG_PATH || './config.json';
const QUEUE_PATH = process.env.QUEUE_PATH || './queue.json';
const STATE_PATH = process.env.STATE_PATH || './state.json';
const BASE_URL = process.env.BASE_URL || 'https://anet-private-mainnet.onrender.com';
const PAYOUT_EXECUTOR_URL = process.env.PAYOUT_EXECUTOR_URL || 'https://anet-payout-executor.onrender.com/execute';
const PAYOUT_EXECUTOR_API_KEY = process.env.PAYOUT_EXECUTOR_API_KEY || '';

function ensureConfigExists() {
  if (!fs.existsSync(CONFIG_PATH)) {
    const defaultConfig = {
      base_url: BASE_URL,
      payout_executor_url: PAYOUT_EXECUTOR_URL,
      payout_executor_api_key: PAYOUT_EXECUTOR_API_KEY,
      dry_run: false,
      min_sessions: 1000,
      max_payout_usdc_per_user_per_day: 5,
      max_total_payout_usdc_per_hour: 25,
      reserve_ratio_min: 1.2,
      current_reserve_usdc: 100,
      current_pending_liabilities_usdc: 0,
      max_retries: 3,
      chain_activity_enabled: true,
      chain_activity_source: 'inapp'
    };
    fs.writeFileSync(CONFIG_PATH, JSON.stringify(defaultConfig, null, 2));
    console.log(`Created default config at ${CONFIG_PATH}`);
  }
}

function ensureQueueExists() {
  if (!fs.existsSync(QUEUE_PATH)) {
    const defaultQueue = { items: [] };
    fs.writeFileSync(QUEUE_PATH, JSON.stringify(defaultQueue, null, 2));
    console.log(`Created default queue at ${QUEUE_PATH}`);
  }
}

function ensureStateExists() {
  if (!fs.existsSync(STATE_PATH)) {
    const defaultState = {
      processed_request_ids: [],
      processed_swap_references: [],
      hourly_window_start: new Date().toISOString(),
      hourly_paid_total_usdc: 0,
      user_daily_paid_usdc: {}
    };
    fs.writeFileSync(STATE_PATH, JSON.stringify(defaultState, null, 2));
    console.log(`Created default state at ${STATE_PATH}`);
  }
}

function runWorker() {
  console.log(`[${new Date().toISOString()}] Starting payout worker cycle...`);

  try {
    ensureConfigExists();
    ensureQueueExists();
    ensureStateExists();

    const workerScript = path.join(__dirname, 'auto_payout_worker.ps1');
    if (!fs.existsSync(workerScript)) {
      console.error(`Worker script not found: ${workerScript}`);
      process.exit(1);
    }

    // Run PowerShell worker
    const cmd = `powershell.exe -NoProfile -ExecutionPolicy Bypass -File "${workerScript}" -ConfigPath "${CONFIG_PATH}" -QueuePath "${QUEUE_PATH}" -StatePath "${STATE_PATH}"`;
    
    try {
      const output = execSync(cmd, { encoding: 'utf8' });
      console.log(output);
      console.log(`[${new Date().toISOString()}] Payout worker cycle completed successfully`);
    } catch (err) {
      console.error(`[${new Date().toISOString()}] Worker execution error:`);
      console.error(err.message);
      if (err.stdout) console.log('STDOUT:', err.stdout);
      if (err.stderr) console.log('STDERR:', err.stderr);
      process.exit(1);
    }
  } catch (err) {
    console.error(`[${new Date().toISOString()}] Unexpected error:`, err.message);
    process.exit(1);
  }
}

// Run immediately on start
runWorker();

// Schedule recurring runs (optional, for local testing)
if (process.env.SCHEDULE_INTERVAL_MINUTES) {
  const interval = parseInt(process.env.SCHEDULE_INTERVAL_MINUTES, 10) * 60 * 1000;
  console.log(`Scheduling worker to run every ${interval / 1000 / 60} minutes`);
  setInterval(runWorker, interval);
}
