//! C ABI of the A Network node for the A Network phone app (Android and iOS):
//! a mainnet follower that downloads every block, verifies it and keeps a copy,
//! serving it read-only on 127.0.0.1. It never produces blocks and cannot
//! create ANET. The app runs it only while it is in the foreground. See
//! README.md and include/anet_node.h.

use std::{
    ffi::{c_char, CStr, CString},
    net::{Ipv4Addr, SocketAddr},
    panic::{catch_unwind, AssertUnwindSafe},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anet_private_mainnet::follower::{self, FollowerConfig};
use tokio::sync::Notify;

/// Peers a phone checks per pass. History comes from the chain archive on
/// GitHub, so thousands of phones do not load the network's own nodes.
const PHONE_PEERS: usize = 3;
const STOP_WAIT: Duration = Duration::from_secs(10);

struct Running {
    stop: Arc<Notify>,
    thread: JoinHandle<()>,
}

static NODE: Mutex<Option<Running>> = Mutex::new(None);
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn phone_config(data_dir: &str, rpc_port: u16) -> FollowerConfig {
    let mut config = FollowerConfig::mainnet(
        PathBuf::from(data_dir).join("store"),
        SocketAddr::from((Ipv4Addr::LOCALHOST, rpc_port)),
    );
    config.max_peers = PHONE_PEERS;
    config
}

fn start(config: FollowerConfig) -> i32 {
    let mut node = lock(&NODE);
    if node
        .as_ref()
        .is_some_and(|running| !running.thread.is_finished())
    {
        return 1;
    }
    if let Some(finished) = node.take() {
        let _ = finished.thread.join();
    }
    lock(&LAST_ERROR).clear();
    let stop = Arc::new(Notify::new());
    let signal = stop.clone();
    let spawned = std::thread::Builder::new()
        .name("anet-node".to_owned())
        .spawn(move || {
            let error = match catch_unwind(AssertUnwindSafe(|| run(config, signal))) {
                Ok(Ok(())) => return,
                Ok(Err(error)) => format!("{error:#}"),
                Err(_) => "the node stopped after an internal error".to_owned(),
            };
            *lock(&LAST_ERROR) = error;
        });
    match spawned {
        Ok(thread) => {
            *node = Some(Running { stop, thread });
            0
        }
        Err(error) => {
            *lock(&LAST_ERROR) = format!("could not start the node thread: {error}");
            -2
        }
    }
}

fn run(config: FollowerConfig, stop: Arc<Notify>) -> anyhow::Result<()> {
    if let Some(dir) = config.store_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("anet-node-rt")
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        tokio::select! {
            result = follower::run(config) => result,
            () = stop.notified() => Ok(()),
        }
    });
    // Ends the RPC server and any download still running.
    runtime.shutdown_timeout(Duration::from_secs(5));
    result
}

fn stop() -> i32 {
    let Some(running) = lock(&NODE).take() else {
        return 0;
    };
    running.stop.notify_one();
    let deadline = Instant::now() + STOP_WAIT;
    while !running.thread.is_finished() {
        if Instant::now() >= deadline {
            *lock(&NODE) = Some(running);
            return -1;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = running.thread.join();
    0
}

/// Start the mainnet follower on a background thread. `data_dir` is the
/// absolute UTF-8 path of a writable directory (the verified chain goes in
/// `<data_dir>/store`); its read-only RPC listens on `127.0.0.1:<rpc_port>`.
/// Returns 0 started, 1 already running, -1 invalid arguments, -2 could not
/// start.
///
/// # Safety
/// `data_dir` must be null or point to a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn anet_node_start(data_dir: *const c_char, rpc_port: u16) -> i32 {
    catch_unwind(|| {
        if data_dir.is_null() || rpc_port == 0 {
            return -1;
        }
        match unsafe { CStr::from_ptr(data_dir) }.to_str() {
            Ok(dir) if !dir.is_empty() => start(phone_config(dir, rpc_port)),
            _ => -1,
        }
    })
    .unwrap_or(-2)
}

/// Stop the node and wait up to 10 s. Returns 0 if it is not running
/// afterwards, -1 on timeout.
#[no_mangle]
pub extern "C" fn anet_node_stop() -> i32 {
    catch_unwind(stop).unwrap_or(-1)
}

/// 1 while the node runs, 0 otherwise (also after a fatal error).
#[no_mangle]
pub extern "C" fn anet_node_is_running() -> i32 {
    catch_unwind(|| {
        i32::from(
            lock(&NODE)
                .as_ref()
                .is_some_and(|running| !running.thread.is_finished()),
        )
    })
    .unwrap_or(0)
}

/// Copy the last fatal error (UTF-8, NUL-terminated, cut to fit) into `buf`
/// and return its full length in bytes; 0 if there is none.
///
/// # Safety
/// `buf` must be null or point to at least `len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn anet_node_last_error(buf: *mut c_char, len: i32) -> i32 {
    catch_unwind(|| {
        let error = lock(&LAST_ERROR).clone();
        if !buf.is_null() && len > 0 {
            let mut end = error.len().min(len as usize - 1);
            while !error.is_char_boundary(end) {
                end -= 1;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(error.as_ptr(), buf.cast::<u8>(), end);
                *buf.add(end) = 0;
            }
        }
        i32::try_from(error.len()).unwrap_or(i32::MAX)
    })
    .unwrap_or(0)
}

/// The ANET Core version, NUL-terminated, valid for the life of the process.
#[no_mangle]
pub extern "C" fn anet_node_version() -> *const c_char {
    static VERSION: OnceLock<CString> = OnceLock::new();
    VERSION
        .get_or_init(|| CString::new(anet_private_mainnet::VERSION).unwrap_or_default())
        .as_ptr()
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpStream,
    };

    use super::*;

    fn health(port: u16) -> Option<String> {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .ok()?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).ok()?;
        Some(answer)
    }

    fn wait_for_health(port: u16) -> bool {
        (0..100).any(|_| {
            let answered =
                health(port).is_some_and(|answer| answer.contains("\"role\":\"follower\""));
            if !answered {
                std::thread::sleep(Duration::from_millis(100));
            }
            answered
        })
    }

    fn last_error() -> String {
        let mut buf = [0 as c_char; 256];
        let len = unsafe { anet_node_last_error(buf.as_mut_ptr(), buf.len() as i32) };
        assert!(len >= 0);
        unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn starts_stops_and_starts_again() {
        let dir = std::env::temp_dir().join(format!("anet-node-mobile-{}", std::process::id()));
        let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        // No archive and an unreachable peer: the node starts and serves its
        // RPC, but never syncs.
        let config = || {
            let mut config = phone_config(dir.to_str().unwrap(), port);
            config.peers = vec!["http://127.0.0.1:1".to_owned()];
            config.archive_url = None;
            config
        };

        assert_eq!(start(config()), 0);
        assert_eq!(start(config()), 1, "a second start while running");
        assert!(wait_for_health(port), "the RPC answers");
        assert_eq!(anet_node_is_running(), 1);
        assert_eq!(anet_node_stop(), 0);
        assert_eq!(anet_node_is_running(), 0);
        assert!(health(port).is_none(), "the RPC stopped with the node");
        assert_eq!(anet_node_stop(), 0, "stopping a stopped node");

        assert_eq!(start(config()), 0, "starts again after a stop");
        assert!(wait_for_health(port));
        assert_eq!(anet_node_stop(), 0);
        assert_eq!(last_error(), "");

        // A port that is taken: the node stops and reports why.
        let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut busy = config();
        busy.rpc_bind = Some(taken.local_addr().unwrap());
        assert_eq!(start(busy), 0);
        assert!((0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            anet_node_is_running() == 0
        }));
        assert!(
            last_error().contains("failed to bind follower RPC"),
            "{}",
            last_error()
        );
        assert_eq!(anet_node_stop(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_invalid_arguments() {
        assert_eq!(unsafe { anet_node_start(std::ptr::null(), 39091) }, -1);
        let empty = CString::new("").unwrap();
        assert_eq!(unsafe { anet_node_start(empty.as_ptr(), 39091) }, -1);
        let dir = CString::new("/tmp/anet-node-mobile-args").unwrap();
        assert_eq!(unsafe { anet_node_start(dir.as_ptr(), 0) }, -1);
        let version = unsafe { CStr::from_ptr(anet_node_version()) };
        assert_eq!(version.to_str().unwrap(), anet_private_mainnet::VERSION);
        // Null buffer: only the length (the other test may have set an error).
        assert!(unsafe { anet_node_last_error(std::ptr::null_mut(), 0) } >= 0);
    }
}
