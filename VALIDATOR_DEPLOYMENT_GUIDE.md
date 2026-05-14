# A Network Validator Deployment Guide

## 1. Prerequisites
- Docker Engine 24+
- Public HTTPS endpoint for RPC
- Domain name for your validator
- Firewall rule: allow inbound 8080 and outbound 443

## 2. Configure Environment
1. Copy `.env.example` to `.env`.
2. Set production values:
   - `ANET_ENV=production`
   - `ANET_CHAIN_ID=anet-mainnet`
   - `ANET_WEB2_SYNC_SECONDS=0`
   - `ANET_SEED_NODES` to at least three independent endpoints
   - `ANET_PUBLIC_RPC_ENDPOINTS` to your public endpoint plus community peers

## 3. Bootstrap Validator
Run:

```bash
./scripts/bootstrap-validator.sh
```

Health checks:

```bash
curl -fsS http://127.0.0.1:8080/health
curl -fsS http://127.0.0.1:8080/network/discovery
curl -fsS http://127.0.0.1:8080/validators/heartbeats
```

## 4. Validator Heartbeat API
Validators should send signed heartbeat payloads every 30 seconds:

- Endpoint: `POST /validators/heartbeat`
- Required fields:
  - `wallet`
  - `auth` signed action (`validator_heartbeat`)
  - optional `node_endpoint`
  - optional `client_version`

## 5. Outage Recovery
If node data is corrupted or host is replaced:

```bash
./scripts/recover-node.sh /path/to/snapshot.tar.gz
```

Then validate:

```bash
curl -fsS http://127.0.0.1:8080/ready
curl -fsS http://127.0.0.1:8080/network/discovery
```

## 6. Rollback
To rollback application code:
1. Checkout previous stable git commit.
2. Rebuild and restart compose stack.
3. Verify `/health`, `/ready`, and `/network/discovery`.

## 7. Security Baseline
- Terminate TLS at edge proxy and only expose HTTPS publicly.
- Keep admin flags disabled in production.
- Restrict SSH by IP allowlist.
- Rotate host keys and secrets every 30 days.
- Monitor repeated 401/429 spikes for abuse patterns.
