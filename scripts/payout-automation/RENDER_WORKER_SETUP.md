# ANET Payout Worker Deployment Guide (Render)

## Overview

The payout worker can run on Render as a background cron job instead of on your local machine.

This provides:
- ✅ 99.9% uptime (no local machine dependency)
- ✅ Automatic restarts on failure
- ✅ Centralized logs
- ✅ Scheduled runs via cron (every 5 minutes)

## Prerequisites

1. Render account with access to your existing services
2. Your anet-chain repo connected to Render
3. PAYOUT_EXECUTOR_API_KEY (from payout-executor service)

## Setup Instructions

### Option A: Add to Existing Render Project (Recommended)

1. **In Render Dashboard**:
   - Go to your A Network project
   - Click "New" → "Background Worker"
   - Connect your anet-chain repo
   - Branch: main

2. **Configure Worker**:
   - Name: `anet-payout-worker`
   - Root Directory: `scripts/payout-automation`
   - Build Command: `npm install`
   - Start Command: `node worker.js`
   - Instance Type: Starter
   - Plan: $7/month

3. **Set Environment Variables**:
   ```
   CONFIG_PATH=./config.json
   QUEUE_PATH=./queue.json
   STATE_PATH=./state.json
   BASE_URL=https://anet-private-mainnet.onrender.com
   PAYOUT_EXECUTOR_URL=https://anet-payout-executor.onrender.com/execute
   PAYOUT_EXECUTOR_API_KEY=<your-secret-key>
   SCHEDULE_INTERVAL_MINUTES=5
   ```

4. **Deploy** and watch logs for first run

### Option B: Use render-worker.yaml

1. In your Render dashboard, import `scripts/payout-automation/render-worker.yaml` as a service blueprint

2. Fill in secrets (PAYOUT_EXECUTOR_API_KEY)

3. Deploy

## Shared Storage (Important)

The worker reads/writes:
- `config.json` (configuration)
- `queue.json` (pending payouts)
- `state.json` (processed tracking)

For these to persist across worker restarts, you have two options:

### Option 1: Use Render Persistent Disk (Recommended for Production)
- In Render dashboard, add a Persistent Disk to the worker
- Mount path: `/var/data`
- Set file paths to `/var/data/config.json`, etc.

### Option 2: Use Remote State (Advanced)
- Store config/queue/state in a database or remote S3
- Worker fetches state on start, writes back after run

## Monitoring

1. **Logs**: Check Render dashboard "Logs" tab for worker output
2. **Status**: `GET https://anet-payout-executor.onrender.com/status` shows payout counts
3. **Failures**: Render sends alerts if worker crashes

## Disabling Local Machine Task

Once worker is running reliably on Render:

```powershell
# Stop and remove Windows task
Unregister-ScheduledTask -TaskName ANET_AutoPayoutWorker -Confirm:$false
```

## Testing Before Production

1. Deploy worker with `PAYOUT_EXECUTOR_API_KEY` set
2. Add a test payout to queue.json
3. Wait 5 minutes or manually trigger worker
4. Check executor /status for payout count increase
5. Verify logs show successful run

## Rollback

If issues arise:
1. Keep local Windows task running as fallback
2. Pause the Render worker (don't delete)
3. Investigate logs
4. Re-enable when fixed

## Cost Impact

- Payout Worker (Starter): $7/month
- Payout Executor (already deployed): $7/month
- **Total**: $14/month for both services

---

**Status**: Ready for production deployment
