//! Key canaries. Each test plants a random seed (and with it the PKCS#8
//! DER of its private key) and scans the text of every output channel for
//! it in several encodings (hex, base64, a `Debug` byte list): `Debug` and
//! `{:#?}` of the key types, `Display` and `Debug` of errors from real
//! failing calls, panic payloads and the panic hook, and the files the
//! `KeyStore` writes. The kernel's `Grant::Token` is scanned for its
//! token bytes and grant reference. A scanning global allocator checks
//! that no freed heap block still holds a seed (zeroize on drop).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use h7_identity::{
    IdentityError, KeyKind, KeyStore, Keypair, Level, Limits, LimitsError, PublicKey, Tools,
    WorkspaceScope,
};
use h7_kernel::{Address, Envelope, Grant, Kind};
use zeroize::Zeroizing;

// ---------------------------------------------------------------------
// Canaries and the scan
// ---------------------------------------------------------------------

fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).unwrap();
    out
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

fn base64(bytes: &[u8], url: bool) -> String {
    let table: &[u8; 64] = if url {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    };
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(chunk[0]) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        for i in 0..=chunk.len() {
            out.push(char::from(table[((n >> (18 - 6 * i)) & 63) as usize]));
        }
    }
    out
}

/// Every spelling of `bytes` a leak could take.
fn encodings_of(what: &'static str, bytes: &[u8], out: &mut Vec<(String, String)>) {
    let h = hex(bytes);
    let list = format!("{:?}", &bytes[..6]);
    for (label, enc) in [
        ("hex", h.clone()),
        ("hex prefix", h[..16].to_owned()),
        ("HEX", h.to_uppercase()),
        ("base64", base64(bytes, false)),
        ("base64 prefix", base64(bytes, false)[..16].to_owned()),
        ("base64url", base64(bytes, true)),
        ("Debug byte list", list.trim_end_matches(']').to_owned()),
    ] {
        out.push((format!("{what} {label}"), enc));
    }
}

/// A planted key: its seed, and the encodings of the seed and of the
/// key's PKCS#8 DER.
struct KeyCanary {
    seed: [u8; 32],
    der: Vec<u8>,
    encodings: Vec<(String, String)>,
}

fn key_canary() -> KeyCanary {
    let seed = random::<32>();
    let der = Keypair::from_seed(KeyKind::Node, &seed)
        .pkcs8_der()
        .unwrap()
        .to_vec();
    let mut encodings = Vec::new();
    encodings_of("seed", &seed, &mut encodings);
    // The DER's first 16 bytes are a fixed ASN.1 header: only whole-DER
    // spellings are distinctive.
    let h = hex(&der);
    encodings.push(("der hex".into(), h.clone()));
    encodings.push(("der HEX".into(), h.to_uppercase()));
    encodings.push(("der base64".into(), base64(&der, false)));
    encodings.push(("der base64url".into(), base64(&der, true)));
    KeyCanary {
        seed,
        der,
        encodings,
    }
}

impl KeyCanary {
    fn keypair(&self, kind: KeyKind) -> Keypair {
        Keypair::from_seed(kind, &self.seed)
    }
}

/// Fails if `text` holds any encoding. The message masks them, so a
/// failing run prints no planted value.
#[track_caller]
fn assert_clean(encodings: &[(String, String)], channel: &str, text: &str) {
    for (label, enc) in encodings {
        if text.contains(enc.as_str()) {
            let mut masked = text.to_owned();
            for (_, e) in encodings {
                masked = masked.replace(e.as_str(), "<CANARY>");
            }
            panic!("{channel}: leaks the canary ({label}): {masked}");
        }
    }
}

fn shown<E: std::fmt::Display + std::fmt::Debug>(e: &E) -> String {
    format!("{e}\n{e:?}\n{e:#?}")
}

// ---------------------------------------------------------------------
// Panic capture: one hook at a time, restored afterwards
// ---------------------------------------------------------------------

static HOOK_LOCK: Mutex<()> = Mutex::new(());

/// A named closure that must panic.
type PanicCase<'a> = (&'static str, Box<dyn FnOnce() + 'a>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs `f`, which must panic, under a hook that records what the
/// default hook would print. Returns (payload, hook output).
fn capture_panic(f: impl FnOnce()) -> (String, String) {
    let _guard = lock(&HOOK_LOCK);
    let seen = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&seen);
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let mut s = lock(&sink);
        s.push_str(&info.to_string());
        s.push('\n');
    }));
    let result = panic::catch_unwind(AssertUnwindSafe(f));
    panic::set_hook(previous);
    let payload = match result {
        Ok(()) => panic!("the closure was expected to panic"),
        Err(p) => p
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default(),
    };
    let hook = lock(&seen).clone();
    (payload, hook)
}

// ---------------------------------------------------------------------
// Debug of the key types
// ---------------------------------------------------------------------

#[test]
fn debug_of_key_types_never_shows_the_secret() {
    let c = key_canary();
    let home = tempfile::tempdir().unwrap();
    let kp = c.keypair(KeyKind::Node);
    let public = kp.public();
    let fp = kp.fingerprint();
    let store = KeyStore::open(home.path());
    let boxed = Box::new(c.keypair(KeyKind::Client));
    let list: Vec<Keypair> = std::iter::once(c.keypair(KeyKind::Agent)).collect();
    let some = Some(c.keypair(KeyKind::Node));
    let ok: Result<Keypair, IdentityError> = Ok(c.keypair(KeyKind::Node));
    for (what, text) in [
        ("Keypair Debug", format!("{kp:?}")),
        ("Keypair {:#?}", format!("{kp:#?}")),
        ("PublicKey Debug", format!("{public:?} {public:#?}")),
        ("PublicKey hex", public.to_hex()),
        ("Fingerprint", format!("{fp} {fp:?} {fp:#?} {}", fp.short())),
        ("KeyStore", format!("{store:?} {store:#?}")),
        ("Box<Keypair>", format!("{boxed:#?}")),
        ("Vec<Keypair>", format!("{list:?}")),
        ("Option<Keypair>", format!("{some:#?}")),
        ("Result<Keypair, _>", format!("{ok:?}")),
    ] {
        assert_clean(&c.encodings, what, &text);
    }
}

// ---------------------------------------------------------------------
// Errors from real failing calls
// ---------------------------------------------------------------------

fn write_key_file(store: &KeyStore, kind: KeyKind, name: &str, bytes: &[u8]) -> PathBuf {
    let path = store.path(kind, name).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn identity_errors_from_corrupt_key_files_are_clean() {
    let c = key_canary();
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let seed_hex = hex(&c.seed);
    let mut long = c.seed.to_vec();
    long.push(0);
    let twice = [c.seed, c.seed].concat();
    let corrupt: [(&str, &[u8]); 6] = [
        ("31 bytes", &c.seed[..31]),
        ("33 bytes", &long),
        ("seed as hex text", seed_hex.as_bytes()),
        ("pkcs8 der", &c.der),
        ("empty", b""),
        ("seed twice", &twice),
    ];
    for (i, (case, bytes)) in corrupt.iter().enumerate() {
        let name = format!("bad-{i}");
        write_key_file(&store, KeyKind::Node, &name, bytes);
        let err = store.load(KeyKind::Node, &name).unwrap_err();
        assert!(
            matches!(err, IdentityError::BadKeyFile { .. }),
            "{case}: {err}"
        );
        assert_clean(&c.encodings, &format!("corrupt key ({case})"), &shown(&err));
        let err = store.load_or_create(KeyKind::Node, &name).unwrap_err();
        assert_clean(
            &c.encodings,
            &format!("load_or_create ({case})"),
            &shown(&err),
        );
    }

    // A key path that is a folder: open or read fails with an io error.
    let dir = store.path(KeyKind::Client, "folder").unwrap();
    std::fs::create_dir_all(dir).unwrap();
    let err = store.load(KeyKind::Client, "folder").unwrap_err();
    assert_clean(&c.encodings, "key path is a folder", &shown(&err));

    // Saving over a folder fails at the rename.
    let err = store
        .save(&c.keypair(KeyKind::Client), "folder")
        .unwrap_err();
    assert!(matches!(err, IdentityError::Io { .. }), "{err}");
    assert_clean(&c.encodings, "save over a folder", &shown(&err));

    let err = store.load(KeyKind::Node, "../escape").unwrap_err();
    assert_clean(&c.encodings, "bad name", &shown(&err));
}

#[test]
fn public_key_and_signature_errors_are_clean() {
    let c = key_canary();
    let kp = c.keypair(KeyKind::Node);
    let mut errs = Vec::new();
    // A secret where a public key was expected.
    if let Err(e) = PublicKey::from_hex(&hex(&c.seed)) {
        errs.push(e);
    }
    if let Err(e) = PublicKey::from_bytes(&c.seed) {
        errs.push(e);
    }
    errs.push(PublicKey::from_hex(&hex(&c.der)).unwrap_err());
    errs.push(PublicKey::from_hex(&hex(&c.seed).to_uppercase()).unwrap_err());
    errs.push(PublicKey::from_spki_der(&c.der).unwrap_err());
    errs.push(kp.public().verify(b"msg", &c.seed).unwrap_err());
    errs.push(
        kp.public()
            .verify(b"msg", &[c.seed, c.seed].concat())
            .unwrap_err(),
    );
    for e in &errs {
        assert_clean(&c.encodings, "public key error", &shown(e));
    }
}

/// Every `LimitsError` from a real failing call. Limits hold no key
/// material; the scan proves no error path reaches one.
#[test]
fn limits_errors_are_clean() {
    let c = key_canary();
    let good = || Limits {
        owner: "you".into(),
        tools: Tools::All,
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I1,
        expires_at: 1_000,
    };
    let mut errs: Vec<LimitsError> = vec![
        WorkspaceScope::new("nope", "", false).unwrap_err(),
        WorkspaceScope::new("ws://you/laptop/h7", "../up", false).unwrap_err(),
        WorkspaceScope::new("ws://you/laptop/h7", "a//b", false).unwrap_err(),
    ];
    let mut bad = good();
    bad.owner = String::new();
    errs.push(bad.validate().unwrap_err());
    let mut bad = good();
    bad.owner = "a b".into();
    errs.push(bad.validate().unwrap_err());
    let mut bad = good();
    bad.tools = Tools::only([""]);
    errs.push(bad.validate().unwrap_err());
    let mut bad = good();
    bad.workspace = Some(WorkspaceScope::new("ws://them/laptop/h7", "", false).unwrap());
    errs.push(bad.validate().unwrap_err());
    let mut bad = good();
    bad.token_budget = Some(u64::MAX);
    errs.push(bad.validate().unwrap_err());
    let mut bad = good();
    bad.expires_at = u64::MAX;
    errs.push(bad.validate().unwrap_err());
    assert_eq!(errs.len(), 9);
    for e in &errs {
        assert!(e.to_string().starts_with("h7/"), "{e}");
        assert_clean(&c.encodings, "limits error", &shown(e));
    }
}

// ---------------------------------------------------------------------
// Panics while holding keys
// ---------------------------------------------------------------------

#[test]
fn panic_payloads_and_hook_output_are_clean() {
    let c = key_canary();
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    write_key_file(&store, KeyKind::Node, "corrupt", &c.seed[..31]);
    let cases: [PanicCase<'_>; 5] = [
        (
            "panic! with the keypair",
            Box::new(|| {
                let kp = c.keypair(KeyKind::Node);
                panic!("boom {kp:?} {kp:#?}");
            }),
        ),
        (
            "unwrap of a corrupt key file",
            Box::new(|| {
                store.load(KeyKind::Node, "corrupt").unwrap();
            }),
        ),
        (
            "unwrap_err of a good keypair",
            Box::new(|| {
                let ok: Result<Keypair, IdentityError> = Ok(c.keypair(KeyKind::Node));
                std::hint::black_box(ok).unwrap_err();
            }),
        ),
        (
            "unwrap of a pkcs8 der read as a public key",
            Box::new(|| {
                PublicKey::from_spki_der(&c.der).unwrap();
            }),
        ),
        (
            "assert_eq! on public keys",
            Box::new(|| {
                let other = Keypair::from_seed(KeyKind::Node, &[9u8; 32]);
                assert_eq!(c.keypair(KeyKind::Node).public(), other.public());
            }),
        ),
    ];
    for (case, f) in cases {
        let (payload, hook) = capture_panic(f);
        assert_clean(&c.encodings, &format!("panic payload ({case})"), &payload);
        assert_clean(&c.encodings, &format!("panic hook ({case})"), &hook);
        assert!(!hook.is_empty(), "{case}: the hook ran");
    }
}

// ---------------------------------------------------------------------
// The files the KeyStore writes
// ---------------------------------------------------------------------

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        out.push(path.clone());
        if path.is_dir() {
            walk(&path, out);
        }
    }
}

/// Every file under the home: only `<kind>/<name>.key` files, each the
/// 32 raw seed bytes of a known key, owner-only on Unix, and no text
/// encoding of any seed or DER anywhere. No temporary file is left.
fn check_home(home: &Path, keys: &[(PathBuf, [u8; 32])], encodings: &[(String, String)]) {
    let mut all = Vec::new();
    walk(home, &mut all);
    for path in &all {
        let shown = path.display().to_string();
        assert!(!shown.contains(".tmp-"), "temporary file left: {shown}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            let under_identity = path.starts_with(home.join("identity"));
            if under_identity && path.is_dir() {
                assert_eq!(mode, 0o700, "{shown}");
            } else if under_identity {
                assert_eq!(mode, 0o600, "{shown}");
            }
        }
        if path.is_dir() {
            continue;
        }
        let bytes = std::fs::read(path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert_clean(encodings, &format!("file {shown}"), &text);
        match keys.iter().find(|(p, _)| p == path) {
            Some((_, seed)) => assert_eq!(&bytes[..], &seed[..], "{shown}"),
            None => panic!("unexpected file {shown}"),
        }
    }
}

#[test]
fn keystore_files_hold_raw_seeds_only_and_no_leftovers() {
    let c = key_canary();
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let node = c.keypair(KeyKind::Node);
    store.save(&node, "laptop").unwrap();
    store.save(&node, "laptop").unwrap(); // replace in place
    let client = store.load_or_create(KeyKind::Client, "c1").unwrap();

    // Racing creators all end up with one key and no temporary files.
    let racers: Vec<_> = (0..8)
        .map(|_| {
            let store = store.clone();
            std::thread::spawn(move || store.load_or_create(KeyKind::Agent, "a1").unwrap())
        })
        .collect();
    let agents: Vec<Keypair> = racers.into_iter().map(|t| t.join().unwrap()).collect();
    for a in &agents {
        assert_eq!(a.public(), agents[0].public());
    }

    // A failed save (the target is a folder) cleans up its temporary file.
    let blocked = store.path(KeyKind::Node, "blocked").unwrap();
    std::fs::create_dir_all(&blocked).unwrap();
    assert!(store.save(&node, "blocked").is_err());
    std::fs::remove_dir(blocked).unwrap();

    let mut encodings = c.encodings.clone();
    let client_seed = *client.seed();
    let agent_seed = *agents[0].seed();
    encodings_of("client seed", &client_seed, &mut encodings);
    encodings_of("agent seed", &agent_seed, &mut encodings);
    let keys = [
        (store.path(KeyKind::Node, "laptop").unwrap(), c.seed),
        (store.path(KeyKind::Client, "c1").unwrap(), client_seed),
        (store.path(KeyKind::Agent, "a1").unwrap(), agent_seed),
    ];
    check_home(home.path(), &keys, &encodings);
}

// ---------------------------------------------------------------------
// The kernel's grant: token bytes and the grant reference
// ---------------------------------------------------------------------

/// A planted token: printable canary text then random bytes, and the
/// encodings of the bytes and of their grant reference (Plan 4: the
/// first 8 bytes of blake3 of the token, big-endian).
struct TokenCanary {
    bytes: Vec<u8>,
    reference: u64,
    encodings: Vec<(String, String)>,
}

fn token_canary() -> TokenCanary {
    let mut bytes = format!("GRANTCANARY-{}", hex(&random::<16>())).into_bytes();
    bytes.extend_from_slice(&random::<32>());
    let hash = blake3::hash(&bytes);
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash.as_bytes()[..8]);
    let reference = u64::from_be_bytes(first);
    let mut encodings = Vec::new();
    encodings_of("token", &bytes, &mut encodings);
    encodings.push((
        "token text".into(),
        String::from_utf8_lossy(&bytes[..44]).into_owned(),
    ));
    encodings.push(("token tail hex".into(), hex(&bytes[44..])));
    encodings.push(("grant_ref decimal".into(), reference.to_string()));
    encodings.push(("grant_ref hex".into(), format!("{reference:016x}")));
    encodings.push(("grant_ref HEX".into(), format!("{reference:016X}")));
    TokenCanary {
        bytes,
        reference,
        encodings,
    }
}

fn envelope(grant: Grant) -> Envelope {
    let from = Address::new("you", "laptop").unwrap();
    let to = Address::new("you", "desk").unwrap();
    Envelope::new(Kind::Call, from, to, Vec::<u8>::new().into()).with_grant(grant)
}

#[test]
fn grant_token_debug_never_shows_the_token_or_its_reference() {
    let t = token_canary();
    let grant = Grant::Token(t.bytes.clone().into());
    assert_clean(&t.encodings, "Grant::Token Debug", &format!("{grant:?}"));
    assert_clean(&t.encodings, "Grant::Token {:#?}", &format!("{grant:#?}"));
    let env = envelope(grant);
    assert_clean(&t.encodings, "Envelope Debug", &format!("{env:?}"));
    assert_clean(&t.encodings, "Envelope {:#?}", &format!("{env:#?}"));
    let (payload, hook) = capture_panic(|| panic!("refused {env:?}"));
    assert_clean(&t.encodings, "panic with an envelope", &payload);
    assert_clean(&t.encodings, "hook with an envelope", &hook);
}

/// SEC-secret-canary-03 (low): `Grant::Ref` `Debug` prints the reference
/// value in full, so `{envelope:?}` in a log carries it. Plan 4 keeps
/// reference values out of audit entries so a leaked log cannot be
/// replayed; envelope `Debug` does not follow that rule. Pinned.
#[test]
fn finding_grant_ref_debug_prints_the_reference() {
    let t = token_canary();
    let shown = format!("{:?}", envelope(Grant::Ref(t.reference)));
    assert!(shown.contains(&t.reference.to_string()));
}

/// SEC-secret-canary-04 (info): `Grant::Token` `Debug` shows the first 8
/// hex digits of blake3 of the token, which are the top 32 bits of its
/// grant reference. Pinned.
#[test]
fn finding_grant_token_debug_shows_half_the_reference() {
    let t = token_canary();
    let shown = format!("{:?}", Grant::Token(t.bytes.clone().into()));
    let top = format!("{:016x}", t.reference);
    assert!(shown.contains(&top[..8]), "{shown}");
}

/// SEC-secret-canary-05 (medium): the canonical JSON (`h7 wire dump`)
/// writes the whole grant token as hex. A dump pasted into an issue or a
/// log hands out a bearer grant. Pinned.
#[test]
fn finding_canonical_json_writes_the_token() {
    let t = token_canary();
    let json = envelope(Grant::Token(t.bytes.clone().into())).to_canonical_json();
    assert!(json.contains(&hex(&t.bytes)));
}

// ---------------------------------------------------------------------
// No Clone, Display or Serialize for secret keys (compile time)
// ---------------------------------------------------------------------

/// Compiles only if `$ty` implements none of the traits: with an impl,
/// `AmbiguousIfImpl<_>` has two candidates and inference fails (the
/// `static_assertions::assert_not_impl_any` trick, stable Rust).
macro_rules! assert_not_impl {
    ($ty:ty: $($tr:path),+ $(,)?) => {$(
        const _: fn() = || {
            trait AmbiguousIfImpl<A> {
                fn some_item() {}
            }
            impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
            #[allow(dead_code)]
            struct Invalid;
            impl<T: ?Sized + $tr> AmbiguousIfImpl<Invalid> for T {}
            let _ = <$ty as AmbiguousIfImpl<_>>::some_item;
        };
    )+};
}

assert_not_impl!(Keypair: Clone, Copy, std::fmt::Display, serde::Serialize,
    serde::de::DeserializeOwned, PartialEq, AsRef<[u8]>, std::ops::Deref);
assert_not_impl!(KeyStore: serde::Serialize, std::fmt::Display);

// ---------------------------------------------------------------------
// Zeroize: a scanning allocator checks every freed block
// ---------------------------------------------------------------------

const RAW_LEN: usize = 12;
const HEX_LEN: usize = 24;

/// Wraps the system allocator. Every block is handed out zeroed (so all
/// its bytes are initialized and may be read), and while `ARMED`, each
/// freed block is scanned for the first 12 seed bytes, raw and as hex,
/// before it goes back. `realloc` is the default (alloc, copy, dealloc),
/// so a moved-from old buffer is scanned too.
struct ScanningAlloc;

static ARMED: AtomicBool = AtomicBool::new(false);
static RAW: [AtomicU8; RAW_LEN] = [const { AtomicU8::new(0) }; RAW_LEN];
static HEXED: [AtomicU8; HEX_LEN] = [const { AtomicU8::new(0) }; HEX_LEN];
static HITS: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static GLOBAL: ScanningAlloc = ScanningAlloc;

fn holds<const N: usize>(ptr: *const u8, len: usize, needle: &[AtomicU8; N]) -> bool {
    let mut want = [0u8; N];
    for (slot, b) in want.iter_mut().zip(needle) {
        *slot = b.load(Ordering::Relaxed);
    }
    if len < N {
        return false;
    }
    'outer: for start in 0..=len - N {
        for (k, w) in want.iter().enumerate() {
            // SAFETY: start + k < len, inside the live block being freed;
            // every byte was initialized by alloc_zeroed.
            let got = unsafe { std::ptr::read_volatile(ptr.add(start + k)) };
            if got != *w {
                continue 'outer;
            }
        }
        return true;
    }
    false
}

// SAFETY: defers every allocation to `System`; `dealloc` only reads the
// block before freeing it.
unsafe impl GlobalAlloc for ScanningAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ARMED.load(Ordering::Acquire)
            && (holds(ptr, layout.size(), &RAW) || holds(ptr, layout.size(), &HEXED))
        {
            HITS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

static ZERO_LOCK: Mutex<()> = Mutex::new(());

/// Runs `f` with a fresh seed (on the stack) and returns how many freed
/// heap blocks still held it.
fn freed_copies(f: impl FnOnce(&[u8; 32])) -> usize {
    let _guard = lock(&ZERO_LOCK);
    let seed = Zeroizing::new(random::<32>());
    for (slot, b) in RAW.iter().zip(seed.iter()) {
        slot.store(*b, Ordering::Relaxed);
    }
    for (i, b) in seed[..RAW_LEN].iter().enumerate() {
        HEXED[2 * i].store(HEX[usize::from(b >> 4)], Ordering::Relaxed);
        HEXED[2 * i + 1].store(HEX[usize::from(b & 0x0f)], Ordering::Relaxed);
    }
    HITS.store(0, Ordering::Relaxed);
    ARMED.store(true, Ordering::Release);
    f(&seed);
    ARMED.store(false, Ordering::Release);
    HITS.load(Ordering::Relaxed)
}

#[test]
fn keys_are_zeroed_on_drop() {
    let hits = freed_copies(|seed| {
        let kp = Box::new(Keypair::from_seed(KeyKind::Node, seed));
        let _ = kp.sign(b"msg");
        let _ = format!("{kp:?}");
        drop(kp);
    });
    assert_eq!(hits, 0, "Box<Keypair>");

    let hits = freed_copies(|seed| {
        let kp = Keypair::from_seed(KeyKind::Node, seed);
        let der = kp.pkcs8_der().unwrap();
        let copy = Box::new(kp.seed());
        drop(der);
        drop(copy);
    });
    assert_eq!(hits, 0, "pkcs8_der and seed()");
}

#[test]
fn keystore_round_trips_are_zeroed() {
    let home = tempfile::tempdir().unwrap();
    let store = KeyStore::open(home.path());
    let hits = freed_copies(|seed| {
        let kp = Keypair::from_seed(KeyKind::Node, seed);
        store.save(&kp, "n1").unwrap();
        let loaded = Box::new(store.load(KeyKind::Node, "n1").unwrap().unwrap());
        let again = Box::new(store.load_or_create(KeyKind::Node, "n1").unwrap());
        assert_eq!(loaded.public(), again.public());
    });
    assert_eq!(hits, 0, "save, load, load_or_create");

    let hits = freed_copies(|seed| {
        let mut long = [0u8; 33];
        long[..32].copy_from_slice(seed);
        let path = store.path(KeyKind::Node, "long").unwrap();
        std::fs::write(path, long).unwrap();
        assert!(store.load(KeyKind::Node, "long").is_err());
        long.fill(0);
    });
    assert_eq!(hits, 0, "a too-long key file");
}

/// SEC-secret-canary-06 (info): zeroize on drop cannot cover moves. A
/// `Vec<Keypair>` that grows copies its keys to a new buffer and frees
/// the old one unzeroed. Hold keys in one place (a `Box` or `Arc`),
/// never in a growing collection. Pinned.
#[test]
#[allow(
    clippy::vec_init_then_push,
    reason = "the second push must grow the Vec"
)]
fn known_gap_moving_keys_leaves_copies() {
    let hits = freed_copies(|seed| {
        let mut keys = Vec::with_capacity(1);
        keys.push(Keypair::from_seed(KeyKind::Node, seed));
        keys.push(Keypair::from_seed(KeyKind::Node, &[1u8; 32]));
        drop(keys);
    });
    assert!(hits >= 1, "Vec growth no longer leaves a copy");
}
