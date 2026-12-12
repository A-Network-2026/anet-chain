# A Network node for phones

The A Network app (Android and iOS) runs a verifying node with this library: a mainnet follower, the same
code as `anet-node --follow-peer`, that downloads every block, checks it and keeps a copy. It never
produces blocks, has no way to create ANET, and running it earns nothing. Mining stays the 6-hour session.

The app starts the node only when the user turns it on, and only while the app is in the foreground. The
first sync downloads the public chain archive from GitHub (about 12 MB) and verifies every block; after
that the node fetches only new blocks, checking at most 3 peers per pass, every 60 seconds.

## C ABI (`include/anet_node.h`)

| Function | Returns |
|---|---|
| `int32_t anet_node_start(const char *data_dir, uint16_t rpc_port)` | 0 started, 1 already running, -1 invalid arguments, -2 could not start |
| `int32_t anet_node_stop(void)` | 0 when stopped (waits up to 10 s), -1 on timeout |
| `int32_t anet_node_is_running(void)` | 1 while running, 0 otherwise, also after a fatal error |
| `int32_t anet_node_last_error(char *buf, int32_t len)` | full length of the last fatal error; copies it, NUL-terminated and cut to fit |
| `const char *anet_node_version(void)` | ANET Core version, for example `0.8.1` |

The verified chain lives in `<data_dir>/store`; the app uses its cache directory, which is not backed up
and can always be downloaded again. Status comes from the node's read-only RPC on
`http://127.0.0.1:<rpc_port>`: `/node/status` (`head`, `peers`, `target_block_count`, `last_error`,
`version`), `/sync/head` and `/health`.

## Build

| Platform | Command | Output (`target/mobile-dist/`) | App loads it with |
|---|---|---|---|
| Android | `mobile/build-android.sh` (NDK and `cargo-ndk`) | `android/jniLibs/<abi>/libanet_node.so` for arm64-v8a, armeabi-v7a, x86_64, 16 KB aligned | `DynamicLibrary.open('libanet_node.so')` |
| iOS | `mobile/build-ios.sh` (Xcode) | `ios/AnetNode.xcframework`, a dynamic framework for devices and the simulator, iOS 15+ | `DynamicLibrary.open('AnetNode.framework/AnetNode')` |

Each ANET Core release publishes both as `anet-node-mobile-<tag>-android.tar.gz` and
`anet-node-mobile-<tag>-ios.zip`, listed in `SHA256SUMS` with signed build provenance
(`docs/RELEASE_VERIFICATION.md`). The app's `tool/fetch_anet_node.sh` downloads and checks them.

`cargo test -p anet-node-mobile` starts, stops and restarts the node on the computer it runs on.
