#!/usr/bin/env bash
# The testnet's Web2 ledger: the two tables its producer activates ANET from (users,
# mining_sessions; scripts/devnet/schema.sql), in the testnet's own PostgreSQL database
# (DATABASE_URL). Test ANET is created exactly as on a devnet: completed sessions with
# rewards, which the producer credits on its next sync and seals in a block that every
# follower verifies.
#
#   init                 creates the tables in an empty database and marks it as the
#                        testnet's; any database that already holds another ledger or chain
#                        (such as the A Network backend's) is refused
#   fund ADDRESS ANET    credits ADDRESS with sessions until the ANET it mined in total
#                        reaches ANET (a whole number); does nothing if it already has
#   show ADDRESS         sessions and ANET credited to ADDRESS
#   has-chain            exit 0 if the database holds testnet blocks, 1 if not
#
# Every command refuses a database that is not marked as anet-testnet-1, and every write
# checks the mark again in its own transaction. Any database error stops the script (exit 2).
set -eu

CHAIN=anet-testnet-1
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SCHEMA="$ROOT/scripts/devnet/schema.sql"
MAX_SESSION_ANTS=4882812 # the most a session may credit (activation::max_activation_for_sessions)
MIN_SESSIONS=1000        # activation::MIN_SESSIONS_FOR_ANET
MAX_FUND_ANET=1000000

case "${1:-}" in
init | fund | show | has-chain) ;;
*)
  sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'
  exit 2
  ;;
esac
die() { echo "ledger.sh: $*" >&2; exit 2; }
: "${DATABASE_URL:?set DATABASE_URL to the testnet database}"
[ "${ANET_CHAIN_ID:-$CHAIN}" = "$CHAIN" ] || die "ANET_CHAIN_ID is ${ANET_CHAIN_ID}, not $CHAIN"

q() { psql "$DATABASE_URL" -X -q -t -A -v ON_ERROR_STOP=1 "$@"; }
# A single value; a database error stops the script instead of reading as "none".
value() {
  local out
  out="$(q -c "$1")" || die "cannot read the database"
  printf '%s' "$out"
}
has_table() {
  local found
  found="$(q -c "SELECT to_regclass('public.$1') IS NOT NULL")" || die "cannot read the database"
  [ "$found" = t ]
}
# Runs first in every write transaction: nothing is written unless the database is marked as the
# testnet's ledger and holds no other chain at that moment.
GUARD="DO \$\$ DECLARE chain TEXT; BEGIN
  IF to_regclass('public.testnet_chain') IS NULL THEN
    RAISE EXCEPTION 'this database is not the $CHAIN ledger: nothing was written';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM testnet_chain WHERE chain_id = '$CHAIN') THEN
    RAISE EXCEPTION 'this database is not the $CHAIN ledger: nothing was written';
  END IF;
  IF to_regclass('public.meta') IS NOT NULL THEN
    EXECUTE 'SELECT value FROM meta WHERE key = ''CHAIN_ID''' INTO chain;
    IF chain IS NOT NULL AND chain <> '$CHAIN' THEN
      RAISE EXCEPTION 'this database holds the chain %, not $CHAIN: nothing was written', chain;
    END IF;
  END IF;
END \$\$;"

marked() {
  has_table testnet_chain || return 1
  local chain
  chain="$(value "SELECT chain_id FROM testnet_chain")" || exit 2
  [ "$chain" = "$CHAIN" ] || return 1
  if has_table meta; then
    chain="$(value "SELECT value FROM meta WHERE key = 'CHAIN_ID'")" || exit 2
    [ -z "$chain" ] || [ "$chain" = "$CHAIN" ] || die "this database holds the chain $chain, not $CHAIN"
  fi
}
require_marked() { marked || die "this database is not the $CHAIN ledger (run init on an empty database first)"; }
address() {
  [[ "${1:-}" =~ ^ANET[0-9A-F]{36}$ ]] || die "not an ANET address: '${1:-}'"
  echo "$1"
}

case "$1" in
init)
  if marked; then
    exit 0
  fi
  q -1 \
    -c "DO \$\$ BEGIN
          IF to_regclass('public.users') IS NOT NULL OR to_regclass('public.mining_sessions') IS NOT NULL
            OR to_regclass('public.meta') IS NOT NULL OR to_regclass('public.blocks') IS NOT NULL
            OR to_regclass('public.testnet_chain') IS NOT NULL THEN
            RAISE EXCEPTION 'this database already holds a ledger or a chain: use an empty database for the $CHAIN ledger';
          END IF;
        END \$\$" \
    -c "CREATE TABLE testnet_chain (chain_id TEXT PRIMARY KEY CHECK (chain_id = '$CHAIN'), created_at TIMESTAMPTZ NOT NULL DEFAULT NOW())" \
    -c "INSERT INTO testnet_chain (chain_id) VALUES ('$CHAIN')" \
    -f "$SCHEMA" \
    -c "CREATE TABLE IF NOT EXISTS nft_identity_issuance (id BIGSERIAL PRIMARY KEY, user_id BIGINT NOT NULL,
          owner_wallet TEXT NOT NULL, identity_id TEXT UNIQUE NOT NULL, metadata_hash TEXT NOT NULL,
          artwork_hash TEXT NOT NULL, claim_auth JSONB NOT NULL, status TEXT NOT NULL DEFAULT 'ready',
          failure_reason TEXT, issued_block_height BIGINT, created_at TIMESTAMPTZ DEFAULT NOW(),
          updated_at TIMESTAMPTZ DEFAULT NOW())" \
    || die "init refused: nothing was written"
  echo "ledger.sh: $CHAIN ledger created"
  ;;
fund)
  require_marked
  wallet="$(address "${2:-}")"
  [[ "${3:-}" =~ ^[1-9][0-9]*$ ]] && [ "${#3}" -le 7 ] && [ "$3" -le "$MAX_FUND_ANET" ] \
    || die "ANET must be a whole number from 1 to $MAX_FUND_ANET"
  target=$(($3 * 100000000))
  where="FROM mining_sessions ms JOIN users u ON u.id = ms.user_id WHERE u.wallet_address = '$wallet'"
  credited="$(value "SELECT COALESCE(SUM(ROUND(ms.reward * 100000000)), 0)::bigint $where")" || exit 2
  sessions="$(value "SELECT COUNT(*) $where")" || exit 2
  add=$((target - credited))
  if [ "$add" -le 0 ]; then
    echo "ledger.sh: $wallet already has $((credited / 100000000)) test ANET credited"
    exit 0
  fi
  full=$((add / MAX_SESSION_ANTS)) rest=$((add % MAX_SESSION_ANTS))
  rows=$((full + (rest > 0 ? 1 : 0)))
  pad=$((MIN_SESSIONS - sessions - rows))
  [ "$pad" -gt 0 ] || pad=0
  reward() { printf '%d.%08d' $(($1 / 100000000)) $(($1 % 100000000)); }
  session_rows() { # count, reward in ANTS
    echo "INSERT INTO mining_sessions (user_id, is_completed, status, reward)
      SELECT u.id, TRUE, 'completed', $(reward "$2") FROM users u, generate_series(1, $1) WHERE u.wallet_address = '$wallet';"
  }
  {
    echo "$GUARD"
    echo "INSERT INTO users (wallet_address) SELECT '$wallet' WHERE NOT EXISTS (SELECT 1 FROM users WHERE wallet_address = '$wallet');"
    [ "$full" -eq 0 ] || session_rows "$full" "$MAX_SESSION_ANTS"
    [ "$rest" -eq 0 ] || session_rows 1 "$rest"
    [ "$pad" -eq 0 ] || session_rows "$pad" 0
    echo "UPDATE users SET ants_balance = ants_balance + $add, total_sessions = total_sessions + $((rows + pad)),
      successful_sessions = successful_sessions + $((rows + pad)) WHERE wallet_address = '$wallet';"
  } | q -1 -f - || die "fund failed: nothing was written"
  echo "ledger.sh: $wallet credited $add ANTS in $((rows + pad)) sessions ($3 test ANET in total); the producer activates them on its next sync"
  ;;
show)
  require_marked
  wallet="$(address "${2:-}")"
  value "SELECT COUNT(*) || ' sessions, ' || (COALESCE(SUM(ROUND(ms.reward * 100000000)), 0) / 100000000)::numeric(20, 8) || ' test ANET credited'
    FROM mining_sessions ms JOIN users u ON u.id = ms.user_id WHERE u.wallet_address = '$wallet'"
  echo
  ;;
has-chain)
  require_marked
  has_table meta || exit 1
  last="$(value "SELECT value FROM meta WHERE key = 'LAST_HASH'")" || exit 2
  [ -n "$last" ] || exit 1
  ;;
esac
