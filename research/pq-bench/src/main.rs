//! Isolated post-quantum benchmark for ANET research. It is NOT part of ANET
//! Core: nothing here is linked into the node and no consensus code changes.
//!
//! `cargo run --release` measures key generation, signing, verification and
//! KEM encapsulation on this machine, prints encoded sizes, and runs
//! self-checks and cross-implementation checks (RustCrypto vs libcrux for
//! ML-DSA/ML-KEM, libsecp256k1 vs k256 for ECDSA). `--quick` is a smoke run.
#![allow(deprecated)] // legacy expanded-key encodings are used only to report their sizes

use std::hint::black_box;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use getrandom::{SysRng, rand_core::UnwrapErr};
use ripemd::Ripemd160;
use sha2::{Digest, Sha256};

/// Distinct keys/messages cycled through by the signing and verification loops.
const SET: usize = 64;
/// FIPS 204/205 context string a v2 ANET authorization could use (domain separation).
const CTX: &[u8] = b"anet-tx-v2";
/// Every operation's calls are spread over this many rounds, and each round
/// visits every operation, so a slow spell of a shared, battery-powered or
/// thermally limited machine affects all operations alike.
const ROUNDS: usize = 10;

// ───────────────────────────── measurement ─────────────────────────────

#[derive(Clone, Copy)]
struct Stats {
    n: usize,
    median: f64, // microseconds
    mean: f64,
    p10: f64,
    p90: f64,
}

fn summarize(mut v: Vec<f64>) -> Stats {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = v.len();
    let pct = |p: f64| v[((n - 1) as f64 * p).round() as usize];
    let median = if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    };
    Stats {
        n,
        median,
        mean: v.iter().sum::<f64>() / n as f64,
        p10: pct(0.10),
        p90: pct(0.90),
    }
}

struct Op {
    scheme: String,
    op: String,
    calls: usize,
    /// Operations per timed call (only for very short operations).
    per_call: usize,
    work: Box<dyn FnMut(usize)>,
    samples: Vec<f64>,
}

struct Bench {
    quick: bool,
    ops: Vec<Op>,
}

impl Bench {
    fn add(&mut self, scheme: &str, op: &str, calls: usize, work: impl FnMut(usize) + 'static) {
        self.add_batched(scheme, op, calls, 1, work);
    }

    fn add_batched(
        &mut self,
        scheme: &str,
        op: &str,
        calls: usize,
        per_call: usize,
        work: impl FnMut(usize) + 'static,
    ) {
        let calls = if self.quick { (calls / 20).max(ROUNDS) } else { calls };
        self.ops.push(Op {
            scheme: scheme.to_owned(),
            op: op.to_owned(),
            calls,
            per_call,
            work: Box::new(work),
            samples: Vec::with_capacity(calls),
        });
    }

    /// Warms every operation up, then times each call on its own, in
    /// `ROUNDS` rounds that each visit every operation (in a rotating order).
    fn run(&mut self) {
        for op in &mut self.ops {
            for i in 0..(op.calls / 10).clamp(2, 50) {
                (op.work)(i);
            }
        }
        let count = self.ops.len();
        for round in 0..ROUNDS {
            for j in 0..count {
                let op = &mut self.ops[(j + round) % count];
                let per_round = op.calls.div_ceil(ROUNDS);
                for c in 0..per_round {
                    let i = round * per_round + c;
                    let start = Instant::now();
                    (op.work)(i);
                    op.samples.push(
                        start.elapsed().as_nanos() as f64 / 1_000.0 / op.per_call as f64,
                    );
                }
            }
        }
    }
}

/// Aggregate operations per second with `threads` threads running `work` for `dur`.
fn throughput(threads: usize, dur: Duration, work: &(dyn Fn(usize) + Sync)) -> f64 {
    let stop = AtomicBool::new(false);
    let total = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for t in 0..threads {
            let (stop, total) = (&stop, &total);
            scope.spawn(move || {
                prefer_performance_cores();
                let mut i = t * 7919;
                let mut done = 0_u64;
                while !stop.load(Ordering::Relaxed) {
                    work(i);
                    i += 1;
                    done += 1;
                }
                total.fetch_add(done, Ordering::Relaxed);
            });
        }
        std::thread::sleep(dur);
        stop.store(true, Ordering::Relaxed);
    });
    total.load(Ordering::Relaxed) as f64 / dur.as_secs_f64()
}

/// Median and best of three throughput rounds: background load on a shared
/// machine only ever lowers a round, so the best round is the closer estimate
/// of capacity and the median shows what was typical.
fn throughput_rounds(threads: usize, dur: Duration, work: &(dyn Fn(usize) + Sync)) -> (f64, f64) {
    let mut rounds: Vec<f64> = (0..3).map(|_| throughput(threads, dur, work)).collect();
    rounds.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (rounds[1], rounds[2])
}

/// Ask macOS to schedule this thread on performance cores where possible.
fn prefer_performance_cores() {
    #[cfg(target_vendor = "apple")]
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

#[derive(Default)]
struct Report {
    rows: Vec<(String, String, Stats)>,
    sizes: Vec<(String, String, usize)>,
    checks: Vec<String>,
}

impl Report {
    fn size(&mut self, scheme: &str, what: &str, bytes: usize) {
        self.sizes.push((scheme.to_owned(), what.to_owned(), bytes));
    }

    fn pass(&mut self, check: String) {
        println!("  [PASS] {check}");
        self.checks.push(check);
    }
}

// ───────────────────────────── inputs ─────────────────────────────

fn rng() -> UnwrapErr<SysRng> {
    UnwrapErr(SysRng)
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).expect("OS random number generator");
    bytes
}

/// A transfer preimage shaped like ANET Core's `canonical_signing_bytes` (v1).
fn tx_preimage(i: usize) -> Vec<u8> {
    format!(
        "v1|transfer|ANET{:036X}|ANET{:036X}|{}|1000|{}|{}|anet-private-mainnet-1|{{\"memo\":\"bench\"}}",
        i as u128 * 7_919,
        i as u128 * 104_729 + 1,
        100_000_000 + i,
        i + 1,
        1_766_000_000_000_u64 + i as u64
    )
    .into_bytes()
}

/// The 32-byte `tx_hash` (SHA-256 of the preimage) that wallets sign today.
fn tx_hash(i: usize) -> [u8; 32] {
    Sha256::digest(tx_preimage(i)).into()
}

fn messages(count: usize) -> Rc<Vec<[u8; 32]>> {
    Rc::new((0..count).map(tx_hash).collect())
}

// ───────────────── ECDSA secp256k1: libsecp256k1 (as in ANET Core) ─────────────────

const SECP256K1_HALF_N_BE: [u8; 32] = [
    0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFE,
    0xBA, 0xAE, 0xDC, 0xE6, 0xAF, 0x48, 0xA0, 0x3B, 0xBF, 0xD2, 0x5E, 0x8C, 0xD0, 0x36, 0x41, 0x40,
];

/// ANET address: `ANET` + first 36 hex chars of RIPEMD-160(compressed public key).
fn anet_address(compressed: &[u8]) -> String {
    let hash = hex::encode_upper(Ripemd160::digest(compressed));
    format!("ANET{}", &hash[..36])
}

/// Replica of ANET Core's `transaction::recover_address_from_signature`, the
/// check every node runs per signed transfer, action and block signature.
fn node_recover_address(hash_hex: &str, signature_hex: &str) -> Result<String, String> {
    use secp256k1::{
        Message, Secp256k1,
        ecdsa::{RecoverableSignature, RecoveryId},
    };
    let hash = hex::decode(hash_hex.trim()).map_err(|e| e.to_string())?;
    if hash.len() != 32 {
        return Err("hash length".into());
    }
    let signature = hex::decode(signature_hex.trim()).map_err(|e| e.to_string())?;
    if signature.len() != 65 {
        return Err("signature length".into());
    }
    if signature[32..64] > SECP256K1_HALF_N_BE[..] {
        return Err("high-s".into());
    }
    let recovery_id = match signature[64] {
        raw @ (27 | 28) => RecoveryId::from_i32(i32::from(raw - 27)),
        raw @ 0..=3 => RecoveryId::from_i32(i32::from(raw)),
        _ => return Err("recovery id".into()),
    }
    .map_err(|e| e.to_string())?;
    let recoverable = RecoverableSignature::from_compact(&signature[..64], recovery_id)
        .map_err(|e| e.to_string())?;
    let message = Message::from_digest_slice(&hash).map_err(|e| e.to_string())?;
    let secp = Secp256k1::new(); // the node builds a context per call
    let public_key = secp
        .recover_ecdsa(&message, &recoverable)
        .map_err(|e| e.to_string())?;
    Ok(anet_address(&public_key.serialize()))
}

fn new_secp_key() -> secp256k1::SecretKey {
    loop {
        if let Ok(key) = secp256k1::SecretKey::from_slice(&random_bytes::<32>()) {
            return key;
        }
    }
}

#[derive(Clone)]
struct EcdsaFixture {
    hashes_hex: Vec<String>,
    signatures_hex: Vec<String>,
    addresses: Vec<String>,
}

fn ecdsa_libsecp(b: &mut Bench, r: &mut Report) -> EcdsaFixture {
    use secp256k1::{Message, PublicKey, Secp256k1};
    let name = "ECDSA secp256k1 (libsecp256k1 0.29.1)";
    let secp = Rc::new(Secp256k1::new());
    let keys: Rc<Vec<_>> = Rc::new((0..SET).map(|_| new_secp_key()).collect());
    let public: Rc<Vec<PublicKey>> = Rc::new(
        keys.iter()
            .map(|k| PublicKey::from_secret_key(&secp, k))
            .collect(),
    );
    let hashes = messages(SET);
    let recoverable: Rc<Vec<_>> = Rc::new(
        (0..SET)
            .map(|i| secp.sign_ecdsa_recoverable(&Message::from_digest(hashes[i]), &keys[i]))
            .collect(),
    );
    let standard: Rc<Vec<_>> = Rc::new(recoverable.iter().map(|s| s.to_standard()).collect());

    let s = secp.clone();
    b.add(name, "keygen (secret + compressed public key)", 3_000, move |_| {
        black_box(PublicKey::from_secret_key(&s, &new_secp_key()).serialize());
    });
    let (s, k, h) = (secp.clone(), keys.clone(), hashes.clone());
    b.add(name, "sign tx_hash (RFC 6979, recoverable, low-s)", 3_000, move |i| {
        black_box(s.sign_ecdsa_recoverable(&Message::from_digest(h[i % SET]), &k[i % SET]));
    });
    let (s, h, sig, p) = (secp.clone(), hashes.clone(), standard, public.clone());
    b.add(name, "verify (public key known)", 3_000, move |i| {
        let message = Message::from_digest(h[i % SET]);
        assert!(s.verify_ecdsa(&message, &sig[i % SET], &p[i % SET]).is_ok());
    });
    let (s, h, sig) = (secp.clone(), hashes.clone(), recoverable.clone());
    b.add(name, "recover public key", 3_000, move |i| {
        let message = Message::from_digest(h[i % SET]);
        black_box(s.recover_ecdsa(&message, &sig[i % SET]).unwrap());
    });

    let fixture = EcdsaFixture {
        signatures_hex: recoverable
            .iter()
            .map(|s| {
                let (id, compact) = s.serialize_compact();
                let mut bytes = compact.to_vec();
                bytes.push(id.to_i32() as u8);
                hex::encode(bytes)
            })
            .collect(),
        hashes_hex: hashes.iter().map(hex::encode).collect(),
        addresses: public
            .iter()
            .map(|p| anet_address(&p.serialize()))
            .collect(),
    };
    let f = fixture.clone();
    b.add(name, "node path: recover_address_from_signature()", 3_000, move |i| {
        let address = node_recover_address(&f.hashes_hex[i % SET], &f.signatures_hex[i % SET]);
        assert_eq!(address.unwrap(), f.addresses[i % SET]);
    });

    r.size(name, "secret key", 32);
    r.size(name, "public key (compressed)", public[0].serialize().len());
    r.size(
        name,
        "public key (uncompressed)",
        public[0].serialize_uncompressed().len(),
    );
    r.size(
        name,
        "signature as sent by ANET (r||s||v)",
        hex::decode(&fixture.signatures_hex[0]).unwrap().len(),
    );
    r.size(
        name,
        "ANET address string (ANET + 36 hex = 18-byte hash)",
        fixture.addresses[0].len(),
    );
    fixture
}

// ───────────────── ECDSA secp256k1: k256 (RustCrypto, pure Rust) ─────────────────

fn ecdsa_k256(b: &mut Bench) {
    use k256::ecdsa::{SigningKey, VerifyingKey, signature::hazmat::PrehashVerifier};
    let name = "ECDSA secp256k1 (k256 0.14.0)";

    b.add(name, "keygen (secret + compressed public key)", 3_000, |_| {
        let key = SigningKey::random(&mut rng());
        black_box(key.verifying_key().to_sec1_point(true));
    });
    let keys: Rc<Vec<SigningKey>> =
        Rc::new((0..SET).map(|_| SigningKey::random(&mut rng())).collect());
    let hashes = messages(SET);
    let signed: Rc<Vec<_>> = Rc::new(
        (0..SET)
            .map(|i| keys[i].sign_prehash_recoverable(&hashes[i]))
            .collect(),
    );
    let (k, h) = (keys.clone(), hashes.clone());
    b.add(name, "sign tx_hash (RFC 6979, recoverable, low-s)", 3_000, move |i| {
        black_box(k[i % SET].sign_prehash_recoverable(&h[i % SET]));
    });
    let (k, h, s) = (keys.clone(), hashes.clone(), signed.clone());
    b.add(name, "verify (public key known)", 3_000, move |i| {
        let key = k[i % SET].verifying_key();
        assert!(key.verify_prehash(&h[i % SET], &s[i % SET].0).is_ok());
    });
    let (h, s) = (hashes, signed);
    b.add(name, "recover public key", 3_000, move |i| {
        let (signature, id) = &s[i % SET];
        black_box(VerifyingKey::recover_from_prehash(&h[i % SET], signature, *id).unwrap());
    });
}

/// Same key and digest must give byte-identical RFC 6979 signatures, recovery
/// ids, public keys and ANET addresses in both independent implementations.
fn ecdsa_cross_check(r: &mut Report, fixture: &EcdsaFixture) {
    use k256::ecdsa::{SigningKey, VerifyingKey};
    use secp256k1::{Message, PublicKey, Secp256k1};
    let secp = Secp256k1::new();
    let rounds = 256;
    for i in 0..rounds {
        let secret = new_secp_key();
        let hash = tx_hash(1_000 + i);
        let (id, compact) = secp
            .sign_ecdsa_recoverable(&Message::from_digest(hash), &secret)
            .serialize_compact();
        let public = PublicKey::from_secret_key(&secp, &secret).serialize();

        let k_key = SigningKey::from_slice(&secret.secret_bytes()).unwrap();
        let (k_sig, k_id) = k_key.sign_prehash_recoverable(&hash);
        assert_eq!(k_sig.to_bytes().as_slice(), &compact[..], "r||s differ");
        assert_eq!(i32::from(k_id.to_byte()), id.to_i32(), "recovery id differs");
        let k_public = k_key.verifying_key().to_sec1_point(true);
        assert_eq!(k_public.as_bytes(), &public[..], "public key differs");
        let recovered = VerifyingKey::recover_from_prehash(&hash, &k_sig, k_id).unwrap();
        assert_eq!(
            anet_address(recovered.to_sec1_point(true).as_bytes()),
            anet_address(&public)
        );
    }
    r.pass(format!(
        "ECDSA: libsecp256k1 and k256 give byte-identical RFC 6979 signatures, recovery ids, public keys and ANET addresses ({rounds} random keys)"
    ));

    let tampered = {
        let mut bytes = hex::decode(&fixture.signatures_hex[0]).unwrap();
        bytes[10] ^= 1;
        hex::encode(bytes)
    };
    assert_ne!(
        node_recover_address(&fixture.hashes_hex[0], &tampered).ok(),
        Some(fixture.addresses[0].clone())
    );
    let mut high_s = hex::decode(&fixture.signatures_hex[0]).unwrap();
    high_s[32] = 0xFF;
    assert!(node_recover_address(&fixture.hashes_hex[0], &hex::encode(high_s)).is_err());
    r.pass(
        "ECDSA node path: tampered signature recovers a different address; high-s rejected"
            .into(),
    );
}

// ───────────────────────────── ML-DSA (FIPS 204) ─────────────────────────────

#[derive(Clone)]
struct MlDsaWire {
    verifying_keys: Vec<Vec<u8>>,
    signatures: Vec<Vec<u8>>,
    messages: Vec<[u8; 32]>,
}

fn ml_dsa<P: ml_dsa::MlDsaParams + 'static>(
    b: &mut Bench,
    r: &mut Report,
    name: &str,
    both_modes: bool,
) -> MlDsaWire {
    use ml_dsa::{
        B32, EncodedVerifyingKey, ExpandedSigningKey, Keypair, Signature, SigningKey,
        VerifyingKey,
    };

    b.add(name, "keygen (seed -> key pair, encode public key)", 1_500, |_| {
        let key = SigningKey::<P>::from_seed(&B32::from(random_bytes::<32>()));
        black_box(Keypair::verifying_key(&key).encode());
    });

    // `ExpandedSigningKey` exposes FIPS 204 signing with a context string.
    let keys: Rc<Vec<ExpandedSigningKey<P>>> = Rc::new(
        (0..SET)
            .map(|_| ExpandedSigningKey::<P>::from_seed(&B32::from(random_bytes::<32>())))
            .collect(),
    );
    let msgs = messages(SET);
    let (k, m) = (keys.clone(), msgs.clone());
    b.add(name, "sign tx_hash (hedged, ctx)", 1_500, move |i| {
        black_box(
            k[i % SET]
                .sign_randomized(&m[i % SET], CTX, &mut rng())
                .unwrap(),
        );
    });
    if both_modes {
        let (k, m) = (keys.clone(), msgs.clone());
        b.add(name, "sign tx_hash (deterministic, ctx)", 1_500, move |i| {
            black_box(k[i % SET].sign_deterministic(&m[i % SET], CTX).unwrap());
        });
    }

    let signatures: Rc<Vec<Signature<P>>> = Rc::new(
        (0..SET)
            .map(|i| {
                keys[i]
                    .sign_randomized(&msgs[i], CTX, &mut rng())
                    .unwrap()
            })
            .collect(),
    );
    let verifying: Rc<Vec<VerifyingKey<P>>> =
        Rc::new(keys.iter().map(|k| k.verifying_key()).collect());
    let (v, m, s) = (verifying.clone(), msgs.clone(), signatures.clone());
    b.add(name, "verify (parsed key)", 1_500, move |i| {
        assert!(v[i % SET].verify_with_context(&m[i % SET], CTX, &s[i % SET]));
    });

    let wire = MlDsaWire {
        verifying_keys: verifying.iter().map(|v| v.encode().to_vec()).collect(),
        signatures: signatures.iter().map(|s| s.encode().to_vec()).collect(),
        messages: msgs.to_vec(),
    };
    let w = wire.clone();
    b.add(name, "verify from bytes (decode key+sig, verify)", 1_500, move |i| {
        assert!(ml_dsa_verify_bytes::<P>(&w, i % SET));
    });

    // Self-checks: determinism, encoding round trip, and rejection of bad input.
    let seed = B32::from(random_bytes::<32>());
    let (a, a2) = (
        ExpandedSigningKey::<P>::from_seed(&seed),
        ExpandedSigningKey::<P>::from_seed(&seed),
    );
    assert_eq!(
        Keypair::verifying_key(&SigningKey::<P>::from_seed(&seed)).encode(),
        a.verifying_key().encode()
    );
    assert_eq!(a.verifying_key().encode(), a2.verifying_key().encode());
    let m = tx_hash(7);
    assert_eq!(
        a.sign_deterministic(&m, CTX).unwrap().encode(),
        a2.sign_deterministic(&m, CTX).unwrap().encode()
    );
    let decoded = VerifyingKey::<P>::decode(
        &EncodedVerifyingKey::<P>::try_from(&wire.verifying_keys[0][..]).unwrap(),
    );
    assert!(decoded.verify_with_context(&wire.messages[0], CTX, &signatures[0]));
    assert!(
        !decoded.verify_with_context(&wire.messages[1], CTX, &signatures[0]),
        "wrong message"
    );
    assert!(
        !decoded.verify_with_context(&wire.messages[0], b"other", &signatures[0]),
        "wrong context"
    );
    assert!(
        !verifying[1].verify_with_context(&wire.messages[0], CTX, &signatures[0]),
        "wrong key"
    );
    let mut corrupt = wire.signatures[0].clone();
    corrupt[100] ^= 0x01;
    let rejected = match Signature::<P>::try_from(&corrupt[..]) {
        Ok(sig) => !decoded.verify_with_context(&wire.messages[0], CTX, &sig),
        Err(_) => true,
    };
    assert!(rejected, "corrupted signature");
    r.pass(format!(
        "{name}: deterministic keygen/signing reproducible; wrong message, context, key and corrupted signature all rejected"
    ));

    r.size(
        name,
        "private key (32-byte seed, FIPS 204 xi)",
        SigningKey::<P>::from_seed(&seed).to_seed().len(),
    );
    r.size(name, "private key (expanded encoding)", a.to_expanded().len());
    r.size(name, "public key", wire.verifying_keys[0].len());
    r.size(name, "signature", wire.signatures[0].len());
    wire
}

fn ml_dsa_verify_bytes<P: ml_dsa::MlDsaParams>(wire: &MlDsaWire, i: usize) -> bool {
    use ml_dsa::{EncodedVerifyingKey, Signature, VerifyingKey};
    let key = VerifyingKey::<P>::decode(
        &EncodedVerifyingKey::<P>::try_from(&wire.verifying_keys[i][..]).unwrap(),
    );
    let signature = Signature::<P>::try_from(&wire.signatures[i][..]).unwrap();
    key.verify_with_context(&wire.messages[i], CTX, &signature)
}

/// RustCrypto `ml-dsa` against Cryspen's independent `libcrux-ml-dsa`.
fn ml_dsa_65_cross_check(r: &mut Report) {
    use libcrux_ml_dsa::ml_dsa_65 as lc;
    use ml_dsa::{B32, EncodedVerifyingKey, ExpandedSigningKey, MlDsa65, Signature, VerifyingKey};
    let rounds = 64;
    for i in 0..rounds {
        let xi = random_bytes::<32>();
        let ours = ExpandedSigningKey::<MlDsa65>::from_seed(&B32::from(xi));
        let theirs = lc::generate_key_pair(xi);
        assert_eq!(
            ours.verifying_key().encode().as_slice(),
            theirs.verification_key.as_slice()
        );
        assert_eq!(ours.to_expanded().as_slice(), theirs.signing_key.as_slice());

        let m = tx_hash(2_000 + i);
        let det_ours = ours.sign_deterministic(&m, CTX).unwrap();
        let det_theirs = lc::sign(&theirs.signing_key, &m, CTX, [0_u8; 32]).unwrap();
        assert_eq!(
            det_ours.encode().as_slice(),
            det_theirs.as_slice(),
            "deterministic signature"
        );

        let hedged_ours = ours.sign_randomized(&m, CTX, &mut rng()).unwrap();
        let mut sig_bytes = [0_u8; 3309];
        sig_bytes.copy_from_slice(hedged_ours.encode().as_slice());
        assert!(
            lc::verify(
                &theirs.verification_key,
                &m,
                CTX,
                &lc::MLDSA65Signature::new(sig_bytes)
            )
            .is_ok()
        );

        let hedged_theirs = lc::sign(&theirs.signing_key, &m, CTX, random_bytes::<32>()).unwrap();
        let key = VerifyingKey::<MlDsa65>::decode(
            &EncodedVerifyingKey::<MlDsa65>::try_from(theirs.verification_key.as_slice()).unwrap(),
        );
        let sig = Signature::<MlDsa65>::try_from(hedged_theirs.as_slice()).unwrap();
        assert!(key.verify_with_context(&m, CTX, &sig));
    }
    r.pass(format!(
        "ML-DSA-65: RustCrypto ml-dsa 0.1.3 and libcrux-ml-dsa 0.0.13 derive identical keys from the same seed, produce identical deterministic signatures, and verify each other's hedged signatures ({rounds} random seeds)"
    ));
}

/// The same ML-DSA-65 operations with libcrux-ml-dsa, for comparison.
fn ml_dsa_65_libcrux(b: &mut Bench) {
    use libcrux_ml_dsa::ml_dsa_65 as lc;
    let name = "ML-DSA-65 (libcrux-ml-dsa 0.0.13)";
    b.add(name, "keygen", 1_500, |_| {
        black_box(lc::generate_key_pair(random_bytes::<32>()));
    });
    let pairs: Rc<Vec<_>> = Rc::new(
        (0..SET)
            .map(|_| lc::generate_key_pair(random_bytes::<32>()))
            .collect(),
    );
    let msgs = messages(SET);
    let (p, m) = (pairs.clone(), msgs.clone());
    b.add(name, "sign tx_hash (hedged, ctx)", 1_500, move |i| {
        black_box(
            lc::sign(&p[i % SET].signing_key, &m[i % SET], CTX, random_bytes::<32>()).unwrap(),
        );
    });
    let signatures: Rc<Vec<_>> = Rc::new(
        (0..SET)
            .map(|i| lc::sign(&pairs[i].signing_key, &msgs[i], CTX, random_bytes::<32>()).unwrap())
            .collect(),
    );
    b.add(name, "verify from bytes", 1_500, move |i| {
        assert!(
            lc::verify(
                &pairs[i % SET].verification_key,
                &msgs[i % SET],
                CTX,
                &signatures[i % SET]
            )
            .is_ok()
        );
    });
}

// ───────────────────────────── SLH-DSA (FIPS 205) ─────────────────────────────

type SlhWire = (Vec<Vec<u8>>, Vec<Vec<u8>>, Vec<[u8; 32]>);

fn slh_dsa<P: slh_dsa::ParameterSet + 'static>(
    b: &mut Bench,
    r: &mut Report,
    name: &str,
    keygen_calls: usize,
    sign_calls: usize,
) -> SlhWire {
    use slh_dsa::{Signature, SigningKey, VerifyingKey, signature::Keypair};

    b.add(name, "keygen", keygen_calls, |_| {
        black_box(SigningKey::<P>::new(&mut rng()));
    });
    let set = 8;
    let keys: Rc<Vec<SigningKey<P>>> =
        Rc::new((0..set).map(|_| SigningKey::<P>::new(&mut rng())).collect());
    let msgs = messages(set);
    // opt_rand is n bytes; the verifying key is PK.seed || PK.root = 2n bytes.
    let n = keys[0].verifying_key().to_bytes().len() / 2;

    let (k, m) = (keys.clone(), msgs.clone());
    b.add(name, "sign tx_hash (hedged, ctx)", sign_calls, move |i| {
        let opt_rand = random_bytes::<32>();
        black_box(
            k[i % set]
                .try_sign_with_context(&m[i % set], CTX, Some(&opt_rand[..n]))
                .unwrap(),
        );
    });
    let signatures: Rc<Vec<Signature<P>>> = Rc::new(
        (0..set)
            .map(|i| {
                keys[i]
                    .try_sign_with_context(&msgs[i], CTX, Some(&random_bytes::<32>()[..n]))
                    .unwrap()
            })
            .collect(),
    );
    let verifying: Rc<Vec<VerifyingKey<P>>> =
        Rc::new(keys.iter().map(|k| k.verifying_key()).collect());
    let (v, m, s) = (verifying.clone(), msgs.clone(), signatures.clone());
    b.add(name, "verify", 1_000, move |i| {
        assert!(
            v[i % set]
                .try_verify_with_context(&m[i % set], CTX, &s[i % set])
                .is_ok()
        );
    });

    let vk_bytes: Vec<Vec<u8>> = verifying.iter().map(|v| v.to_bytes().to_vec()).collect();
    let sig_bytes: Vec<Vec<u8>> = signatures.iter().map(|s| s.to_bytes().to_vec()).collect();
    let decoded = VerifyingKey::<P>::try_from(&vk_bytes[0][..]).unwrap();
    let sig0 = Signature::<P>::try_from(&sig_bytes[0][..]).unwrap();
    assert!(decoded.try_verify_with_context(&msgs[0], CTX, &sig0).is_ok());
    assert!(
        decoded.try_verify_with_context(&msgs[1], CTX, &sig0).is_err(),
        "wrong message"
    );
    assert!(
        decoded
            .try_verify_with_context(&msgs[0], b"other", &sig0)
            .is_err(),
        "wrong context"
    );
    let mut corrupt = sig_bytes[0].clone();
    corrupt[200] ^= 0x01;
    let corrupt = Signature::<P>::try_from(&corrupt[..]).unwrap();
    assert!(
        decoded
            .try_verify_with_context(&msgs[0], CTX, &corrupt)
            .is_err(),
        "corrupted"
    );
    r.pass(format!(
        "{name}: encode/decode round trip; wrong message, context and corrupted signature rejected"
    ));

    r.size(name, "private key", keys[0].to_bytes().len());
    r.size(name, "public key", vk_bytes[0].len());
    r.size(name, "signature", sig_bytes[0].len());
    (vk_bytes, sig_bytes, msgs.to_vec())
}

fn slh_verify_bytes<P: slh_dsa::ParameterSet>(wire: &SlhWire, i: usize) -> bool {
    let i = i % wire.0.len();
    let key = slh_dsa::VerifyingKey::<P>::try_from(&wire.0[i][..]).unwrap();
    let sig = slh_dsa::Signature::<P>::try_from(&wire.1[i][..]).unwrap();
    key.try_verify_with_context(&wire.2[i], CTX, &sig).is_ok()
}

// ───────────────────────────── ML-KEM (FIPS 203) ─────────────────────────────

fn ml_kem_768(b: &mut Bench, r: &mut Report) {
    use ml_kem::{
        ExpandedKeyEncoding, MlKem768, Seed,
        kem::{Decapsulate, Encapsulate, Kem, KeyExport},
        ml_kem_768::{Ciphertext, DecapsulationKey, EncapsulationKey},
    };
    let name = "ML-KEM-768 (ml-kem 0.3.8)";

    b.add(name, "keygen (encode encapsulation key)", 3_000, |_| {
        let (_dk, ek) = MlKem768::generate_keypair_from_rng(&mut rng());
        black_box(ek.to_bytes());
    });
    let pairs: Rc<Vec<(DecapsulationKey, EncapsulationKey)>> = Rc::new(
        (0..SET)
            .map(|_| MlKem768::generate_keypair_from_rng(&mut rng()))
            .collect(),
    );
    let p = pairs.clone();
    b.add(name, "encapsulate (parsed key)", 3_000, move |i| {
        black_box(p[i % SET].1.encapsulate_with_rng(&mut rng()));
    });
    let ek_bytes: Vec<_> = pairs.iter().map(|(_, ek)| ek.to_bytes()).collect();
    b.add(name, "encapsulate from bytes (decode key, encapsulate)", 3_000, move |i| {
        let ek = EncapsulationKey::new(&ek_bytes[i % SET]).unwrap();
        black_box(ek.encapsulate_with_rng(&mut rng()));
    });
    let encapsulated: Rc<Vec<(Ciphertext, _)>> = Rc::new(
        pairs
            .iter()
            .map(|(_, ek)| ek.encapsulate_with_rng(&mut rng()))
            .collect(),
    );
    let (p, e) = (pairs.clone(), encapsulated.clone());
    b.add(name, "decapsulate", 3_000, move |i| {
        assert_eq!(p[i % SET].0.decapsulate(&e[i % SET].0), e[i % SET].1);
    });

    // Self-checks: seed determinism and implicit rejection of a modified ciphertext.
    let seed = Seed::from(random_bytes::<64>());
    let (a, a2) = (
        DecapsulationKey::from_seed(seed.clone()),
        DecapsulationKey::from_seed(seed),
    );
    assert_eq!(
        a.encapsulation_key().to_bytes(),
        a2.encapsulation_key().to_bytes()
    );
    let mut modified = encapsulated[0].0.clone();
    modified[5] ^= 0x01;
    assert_ne!(pairs[0].0.decapsulate(&modified), encapsulated[0].1);
    r.pass(format!(
        "{name}: seed-deterministic keygen; decapsulation matches encapsulation; a modified ciphertext yields an unrelated key (implicit rejection)"
    ));

    // Cross-implementation check against libcrux-ml-kem.
    use libcrux_ml_kem::mlkem768 as lc;
    let rounds = 256;
    for _ in 0..rounds {
        let seed = random_bytes::<64>();
        let ours = DecapsulationKey::from_seed(Seed::from(seed));
        let theirs = lc::generate_key_pair(seed);
        let ek = ours.encapsulation_key().to_bytes();
        assert_eq!(
            ek.as_slice(),
            theirs.public_key().as_slice(),
            "encapsulation key"
        );
        assert_eq!(
            ours.to_expanded_bytes().as_slice(),
            theirs.private_key().as_slice(),
            "expanded dk"
        );

        let (ct, shared) = ours.encapsulation_key().encapsulate_with_rng(&mut rng());
        let mut ct_bytes = [0_u8; 1088];
        ct_bytes.copy_from_slice(ct.as_slice());
        let theirs_shared = lc::decapsulate(
            theirs.private_key(),
            &lc::MlKem768Ciphertext::from(ct_bytes),
        );
        assert_eq!(shared.as_slice(), &theirs_shared[..]);

        let (lc_ct, lc_shared) = lc::encapsulate(theirs.public_key(), random_bytes::<32>());
        let ct = Ciphertext::try_from(lc_ct.as_slice().as_slice()).unwrap();
        assert_eq!(ours.decapsulate(&ct).as_slice(), &lc_shared[..]);
    }
    r.pass(format!(
        "ML-KEM-768: RustCrypto ml-kem 0.3.8 and libcrux-ml-kem 0.0.13 derive identical encapsulation and expanded decapsulation keys from the same seed and decapsulate each other's ciphertexts to the same shared key ({rounds} random seeds)"
    ));

    let lc_name = "ML-KEM-768 (libcrux-ml-kem 0.0.13)";
    b.add(lc_name, "keygen", 3_000, |_| {
        black_box(lc::generate_key_pair(random_bytes::<64>()));
    });
    let lc_pairs: Rc<Vec<_>> = Rc::new(
        (0..SET)
            .map(|_| lc::generate_key_pair(random_bytes::<64>()))
            .collect(),
    );
    let p = lc_pairs.clone();
    b.add(lc_name, "encapsulate from bytes", 3_000, move |i| {
        black_box(lc::encapsulate(p[i % SET].public_key(), random_bytes::<32>()));
    });
    let lc_cts: Vec<_> = lc_pairs
        .iter()
        .map(|p| lc::encapsulate(p.public_key(), random_bytes::<32>()))
        .collect();
    b.add(lc_name, "decapsulate", 3_000, move |i| {
        let shared = lc::decapsulate(lc_pairs[i % SET].private_key(), &lc_cts[i % SET].0);
        assert_eq!(shared, lc_cts[i % SET].1);
    });

    r.size(
        name,
        "decapsulation key (64-byte seed d||z)",
        a.to_seed().unwrap().len(),
    );
    r.size(
        name,
        "decapsulation key (expanded encoding)",
        a.to_expanded_bytes().len(),
    );
    r.size(name, "encapsulation key", a.encapsulation_key().to_bytes().len());
    r.size(name, "ciphertext", encapsulated[0].0.len());
    r.size(name, "shared secret", encapsulated[0].1.len());
}

// ───────────────────────────── main ─────────────────────────────

fn main() {
    let quick = std::env::args().any(|a| a == "--quick");
    prefer_performance_cores();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!("# ANET pq-bench raw output");
    println!(
        "target: {}-{} | neon: {} | threads available: {threads} | mode: {} | build: {}",
        std::env::consts::ARCH,
        std::env::consts::OS,
        cfg!(target_feature = "neon"),
        if quick { "quick" } else { "full" },
        if cfg!(debug_assertions) {
            "DEBUG (numbers invalid)"
        } else {
            "release"
        }
    );
    println!(
        "message signed by every scheme: 32-byte SHA-256 tx_hash of an ANET-style transfer preimage; FIPS 204/205 context = {:?}",
        String::from_utf8_lossy(CTX)
    );
    println!(
        "timing: every call timed on its own; each operation's calls spread over {ROUNDS} interleaved rounds\n"
    );

    let mut r = Report::default();
    let mut b = Bench {
        quick,
        ops: Vec::new(),
    };
    println!("## Self-checks and cross-implementation checks");
    let fixture = ecdsa_libsecp(&mut b, &mut r);
    ecdsa_k256(&mut b);
    ecdsa_cross_check(&mut r, &fixture);
    ml_dsa::<ml_dsa::MlDsa44>(&mut b, &mut r, "ML-DSA-44 (ml-dsa 0.1.3)", false);
    let w65 = ml_dsa::<ml_dsa::MlDsa65>(&mut b, &mut r, "ML-DSA-65 (ml-dsa 0.1.3)", true);
    ml_dsa::<ml_dsa::MlDsa87>(&mut b, &mut r, "ML-DSA-87 (ml-dsa 0.1.3)", false);
    ml_dsa_65_cross_check(&mut r);
    ml_dsa_65_libcrux(&mut b);
    let s128f = slh_dsa::<slh_dsa::Sha2_128f>(
        &mut b,
        &mut r,
        "SLH-DSA-SHA2-128f (slh-dsa 0.2.0)",
        200,
        100,
    );
    let s128s = slh_dsa::<slh_dsa::Sha2_128s>(
        &mut b,
        &mut r,
        "SLH-DSA-SHA2-128s (slh-dsa 0.2.0)",
        30,
        20,
    );
    ml_kem_768(&mut b, &mut r);

    let pk = w65.verifying_keys[0].clone();
    b.add_batched(
        "SHA-256 (sha2 0.10)",
        "hash a 1,952-byte ML-DSA-65 public key (address v2)",
        2_000,
        100,
        move |_| {
            for _ in 0..100 {
                black_box(Sha256::digest(black_box(&pk)));
            }
        },
    );
    let (f, w) = (fixture.clone(), w65.clone());
    b.add(
        "Hybrid ECDSA + ML-DSA-65",
        "verify both from bytes (node ECDSA path + ML-DSA)",
        1_500,
        move |i| {
            let i = i % SET;
            node_recover_address(&f.hashes_hex[i], &f.signatures_hex[i]).unwrap();
            assert!(ml_dsa_verify_bytes::<ml_dsa::MlDsa65>(&w, i));
        },
    );

    println!("\n## Timings (single thread, per call)");
    b.run();
    for op in b.ops {
        let s = summarize(op.samples);
        println!(
            "  {:<38} {:<52} n={:<6} median {:>10.2} µs | mean {:>10.2} | p10 {:>10.2} | p90 {:>10.2}",
            op.scheme, op.op, s.n, s.median, s.mean, s.p10, s.p90
        );
        r.rows.push((op.scheme, op.op, s));
    }

    println!(
        "\n## Verification throughput ({threads} hardware threads available; 3 rounds each, median and best)"
    );
    let dur = Duration::from_millis(if quick { 200 } else { 1_000 });
    let cool_down = || {
        if !quick {
            std::thread::sleep(Duration::from_secs(2));
        }
    };
    let ecdsa = |i: usize| {
        let i = i % SET;
        node_recover_address(&fixture.hashes_hex[i], &fixture.signatures_hex[i]).unwrap();
    };
    let mldsa = |i: usize| assert!(ml_dsa_verify_bytes::<ml_dsa::MlDsa65>(&w65, i % SET));
    let hybrid = |i: usize| {
        ecdsa(i);
        mldsa(i);
    };
    let slh_f = |i: usize| assert!(slh_verify_bytes::<slh_dsa::Sha2_128f>(&s128f, i));
    let slh_s = |i: usize| assert!(slh_verify_bytes::<slh_dsa::Sha2_128s>(&s128s, i));
    let workloads: [(&str, &(dyn Fn(usize) + Sync)); 5] = [
        ("ECDSA node path (recover + address)", &ecdsa),
        ("ML-DSA-65 verify from bytes", &mldsa),
        ("Hybrid ECDSA + ML-DSA-65 verify", &hybrid),
        ("SLH-DSA-SHA2-128f verify from bytes", &slh_f),
        ("SLH-DSA-SHA2-128s verify from bytes", &slh_s),
    ];
    let mut tput = Vec::new();
    for (what, work) in workloads {
        cool_down();
        let one = throughput_rounds(1, dur, work);
        cool_down();
        let all = throughput_rounds(threads, dur, work);
        println!(
            "  {what:<40} 1 thread: median {:>8.0} /s, best {:>8.0} /s   {threads} threads: median {:>8.0} /s, best {:>8.0} /s",
            one.0, one.1, all.0, all.1
        );
        tput.push((what, one, all));
    }

    println!("\n## Summary table (single thread)\n");
    println!("| Scheme | Operation | n | median µs | mean µs | p10 µs | p90 µs |");
    println!("|---|---|---:|---:|---:|---:|---:|");
    for (scheme, op, s) in &r.rows {
        println!(
            "| {scheme} | {op} | {} | {:.2} | {:.2} | {:.2} | {:.2} |",
            s.n, s.median, s.mean, s.p10, s.p90
        );
    }
    println!("\n## Encoded sizes (bytes, measured from the encodings)\n");
    println!("| Scheme | Item | bytes |");
    println!("|---|---|---:|");
    for (scheme, what, bytes) in &r.sizes {
        println!("| {scheme} | {what} | {bytes} |");
    }

    let size_of = |prefix: &str, what: &str| {
        r.sizes
            .iter()
            .find(|(s, w, _)| s.starts_with(prefix) && w == what)
            .map(|(_, _, b)| *b)
            .unwrap()
    };
    let (sig65, pk65) = (
        size_of("ML-DSA-65", "signature"),
        size_of("ML-DSA-65", "public key"),
    );
    println!("\n## Per-authorization bytes (derived from the sizes above)\n");
    println!(
        "| Authorization | signature | public key carried | total bytes | hex in JSON (chars) | vs today |"
    );
    println!("|---|---:|---:|---:|---:|---:|");
    let rows = [
        ("ECDSA recoverable (today; key recovered, not sent)", 65, 0),
        (
            "ML-DSA-44, key in every tx",
            size_of("ML-DSA-44", "signature"),
            size_of("ML-DSA-44", "public key"),
        ),
        ("ML-DSA-65, key in every tx", sig65, pk65),
        ("ML-DSA-65, key registered once on chain", sig65, 0),
        ("Hybrid ECDSA + ML-DSA-65, key in every tx", 65 + sig65, pk65),
        ("Hybrid ECDSA + ML-DSA-65, key registered once", 65 + sig65, 0),
        (
            "ML-DSA-87, key in every tx",
            size_of("ML-DSA-87", "signature"),
            size_of("ML-DSA-87", "public key"),
        ),
        (
            "SLH-DSA-SHA2-128s, key in every tx",
            size_of("SLH-DSA-SHA2-128s", "signature"),
            size_of("SLH-DSA-SHA2-128s", "public key"),
        ),
        (
            "SLH-DSA-SHA2-128f, key in every tx",
            size_of("SLH-DSA-SHA2-128f", "signature"),
            size_of("SLH-DSA-SHA2-128f", "public key"),
        ),
    ];
    for (what, sig, key) in rows {
        let total = sig + key;
        println!(
            "| {what} | {sig} | {key} | {total} | {} | {:.0}x |",
            total * 2,
            total as f64 / 65.0
        );
    }

    println!("\n## Verification throughput (wall clock, shared machine)\n");
    println!(
        "| Verification workload | 1 thread median (/s) | 1 thread best (/s) | {threads} threads median (/s) | {threads} threads best (/s) |"
    );
    println!("|---|---:|---:|---:|---:|");
    for (what, one, all) in &tput {
        println!(
            "| {what} | {:.0} | {:.0} | {:.0} | {:.0} |",
            one.0, one.1, all.0, all.1
        );
    }
    println!("\n{} self-checks passed.", r.checks.len());
}
