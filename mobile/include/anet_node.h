/* C ABI of the A Network node for the A Network phone app (mobile/src/lib.rs).
 * A mainnet follower: it downloads every block, verifies it and keeps a copy,
 * serving it read-only on 127.0.0.1. It never produces blocks and cannot create
 * ANET. Status: GET http://127.0.0.1:<rpc_port>/node/status (and /sync/head, /health). */
#ifndef ANET_NODE_H
#define ANET_NODE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Start the mainnet follower on a background thread (mainnet peers, first sync
 * from the chain archive). data_dir: absolute UTF-8 path of a writable
 * directory (created if missing); the verified chain lives in <data_dir>/store.
 * rpc_port: TCP port on 127.0.0.1 for the read-only RPC.
 * Returns 0 started, 1 already running, -1 invalid arguments, -2 could not start. */
int32_t anet_node_start(const char *data_dir, uint16_t rpc_port);

/* Stop and wait up to 10 s. Returns 0 if not running afterwards, -1 on timeout. */
int32_t anet_node_stop(void);

/* 1 while running, 0 otherwise (also after a fatal error). */
int32_t anet_node_is_running(void);

/* Copy the last fatal error (UTF-8, NUL-terminated, cut to fit) into buf;
 * returns its full length in bytes (0 if none). */
int32_t anet_node_last_error(char *buf, int32_t len);

/* Static NUL-terminated version string, e.g. "0.8.0". */
const char *anet_node_version(void);

#ifdef __cplusplus
}
#endif

#endif
