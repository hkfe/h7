//! Secret canaries for the vault. Each test plants a unique value
//! (`CANARY-<random hex>`) and scans the text of every output channel for
//! it in several encodings: `Debug` and `{:#?}`, the `Display` and `Debug`
//! of errors from real failing calls, panic payloads and the panic hook,
//! and the sinks secrets go to. A scanning global allocator checks that
//! no freed heap block still holds a planted value (zeroize on drop).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use h7_warden::{
    MAX_VAULT_BYTES, RedactedCommand, SecretName, SecretSink, SecretValue, Vault, VaultError,
};
use zeroize::Zeroizing;

// ---------------------------------------------------------------------
// Canaries and the scan
// ---------------------------------------------------------------------

fn random_bytes<const N: usize>() -> [u8; N] {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let state = RandomState::new();
    let mut out = [0u8; N];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let h = state.hash_one((n, i, std::process::id(), std::time::SystemTime::now()));
        chunk.copy_from_slice(&h.to_le_bytes()[..chunk.len()]);
    }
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

/// A planted secret and every spelling of it a leak could take.
struct Canary {
    value: String,
    encodings: Vec<(&'static str, String)>,
}

fn canary() -> Canary {
    let random = hex(&random_bytes::<16>());
    let value = format!("CANARY-{random}");
    let bytes = value.as_bytes();
    let debug_bytes = format!("{:?}", &bytes[7..13]);
    let encodings = vec![
        ("raw", value.clone()),
        ("random part", random.clone()),
        ("random prefix", random[..12].to_owned()),
        ("random suffix", random[20..].to_owned()),
        ("hex", hex(bytes)),
        ("HEX", hex(bytes).to_uppercase()),
        ("base64", base64(bytes, false)),
        ("base64url", base64(bytes, true)),
        ("base64 of random part", base64(random.as_bytes(), false)),
        (
            "Debug byte list",
            debug_bytes.trim_end_matches(']').to_owned(),
        ),
    ];
    Canary { value, encodings }
}

/// Fails if `text` holds the canary in any encoding. The message masks
/// the canary, so even a failing run prints no planted value.
#[track_caller]
fn assert_clean(c: &Canary, channel: &str, text: &str) {
    for (label, enc) in &c.encodings {
        if text.contains(enc.as_str()) {
            let mut masked = text.to_owned();
            for (_, e) in &c.encodings {
                masked = masked.replace(e.as_str(), "<CANARY>");
            }
            panic!("{channel}: leaks the canary ({label}): {masked}");
        }
    }
}

fn shown_err(e: &VaultError) -> String {
    format!("{e}\n{e:?}\n{e:#?}")
}

fn name(n: &str) -> SecretName {
    SecretName::new(n).unwrap()
}

fn vault_with(c: &Canary) -> Vault {
    let mut v = Vault::new();
    v.insert(name("API_KEY"), SecretValue::new(c.value.clone()));
    v.insert(name("OTHER.key-2"), SecretValue::new(c.value.clone()));
    v
}

fn write_file(path: &Path, bytes: &[u8], mode: u32) {
    std::fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = mode;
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
        if let Some(loc) = info.location() {
            s.push_str(&loc.to_string());
        }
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
// Debug of the vault types
// ---------------------------------------------------------------------

#[test]
fn debug_of_vault_and_values_never_shows_a_value() {
    let c = canary();
    let v = vault_with(&c);
    assert_clean(&c, "Vault Debug", &format!("{v:?}"));
    assert_clean(&c, "Vault {:#?}", &format!("{v:#?}"));
    let names: Vec<&SecretName> = v.names().collect();
    assert_clean(&c, "names Debug", &format!("{names:?}"));
    let value = SecretValue::new(c.value.clone());
    assert_clean(&c, "SecretValue Debug", &format!("{value:?}"));
    assert_clean(&c, "SecretValue {:#?}", &format!("{value:#?}"));
    // Inside containers: derived Debug of a holder reaches ours.
    let boxed = Box::new(vault_with(&c));
    let some = Some(SecretValue::new(c.value.clone()));
    let list: Vec<SecretValue> = std::iter::once(SecretValue::new(c.value.clone())).collect();
    let res: Result<Vault, VaultError> = Ok(vault_with(&c));
    for (what, text) in [
        ("Box<Vault>", format!("{boxed:#?}")),
        ("Option<SecretValue>", format!("{some:#?}")),
        ("Vec<SecretValue>", format!("{list:?}")),
        ("Result<Vault, _>", format!("{res:?}")),
    ] {
        assert_clean(&c, what, &text);
    }
}

// ---------------------------------------------------------------------
// Errors from real failing calls
// ---------------------------------------------------------------------

/// A vault file whose loading fails. `{V}` is replaced by the canary.
const BAD_FILES: &[(&str, &str)] = &[
    ("unterminated basic string", "[secrets]\nAPI = \"{V}\n"),
    ("unterminated at end of file", "[secrets]\nAPI = \"{V}"),
    ("bare value", "[secrets]\nAPI = {V}\n"),
    ("trailing junk", "[secrets]\nAPI = \"{V}\" junk\n"),
    ("bad escape", "[secrets]\nAPI = \"{V}\\q\"\n"),
    ("bad unicode escape", "[secrets]\nAPI = \"{V}\\uZZZZ\"\n"),
    ("control char", "[secrets]\nAPI = \"{V}\u{7}\"\n"),
    ("duplicate key", "[secrets]\nAPI = \"{V}\"\nAPI = \"{V}\"\n"),
    (
        "duplicate table",
        "[secrets]\nAPI = \"{V}\"\n[secrets]\nB = \"{V}\"\n",
    ),
    ("unterminated multi-line", "[secrets]\nAPI = \"\"\"{V}\n"),
    ("unterminated literal", "[secrets]\nAPI = '{V}\n"),
    ("value as key", "[secrets]\n{V}\n"),
    ("key redefined as table", "API = \"{V}\"\n[API]\n"),
    (
        "inline table unterminated",
        "[secrets]\nAPI = { v = \"{V}\"\n",
    ),
    ("array unterminated", "[secrets]\nAPI = [\"{V}\"\n"),
    ("secrets not a table", "secrets = \"{V}\"\n"),
    ("value not a string: array", "[secrets]\nAPI = [\"{V}\"]\n"),
    (
        "value not a string: table",
        "[secrets]\nAPI = { v = \"{V}\" }\n",
    ),
    ("value not a string: int", "[secrets]\nA = \"{V}\"\nB = 7\n"),
    (
        "bad name next to the value",
        "[secrets]\n\"bad name\" = \"{V}\"\n",
    ),
    (
        "bad name after a good one",
        "[secrets]\nA = \"{V}\"\n\"x/y\" = \"{V}\"\n",
    ),
    ("empty name", "[secrets]\n\"\" = \"{V}\"\n"),
];

#[test]
fn every_load_error_is_clean() {
    let dir = tempfile::tempdir().unwrap();
    let c = canary();
    for (i, (case, template)) in BAD_FILES.iter().enumerate() {
        let path = dir.path().join(format!("bad-{i}.toml"));
        write_file(&path, template.replace("{V}", &c.value).as_bytes(), 0o600);
        let err = Vault::load(&path).expect_err(case);
        let shown = shown_err(&err);
        assert_clean(&c, &format!("load error ({case})"), &shown);
        assert!(shown.starts_with("h7/vault_"), "{case}: {shown}");
    }
}

#[test]
fn a_value_outside_the_secrets_table_never_shows() {
    let dir = tempfile::tempdir().unwrap();
    let c = canary();
    let path = dir.path().join("vault.toml");
    let text = format!(
        "API_KEY = \"{}\"\n[other]\nX = [\"{}\"]\n",
        c.value, c.value
    );
    write_file(&path, text.as_bytes(), 0o600);
    let v = Vault::load(&path).unwrap();
    assert_eq!(v.names().count(), 0);
    assert_clean(&c, "Vault Debug", &format!("{v:#?}"));
}

#[test]
fn not_utf8_too_large_and_not_a_file_errors_are_clean() {
    let dir = tempfile::tempdir().unwrap();
    let c = canary();

    let path = dir.path().join("latin1.toml");
    let mut bytes = format!("[secrets]\nAPI = \"{}", c.value).into_bytes();
    bytes.extend_from_slice(b"\xff\"\n");
    write_file(&path, &bytes, 0o600);
    let err = Vault::load(&path).unwrap_err();
    assert!(matches!(err, VaultError::Parse(_)));
    assert_clean(&c, "not UTF-8", &shown_err(&err));

    let path = dir.path().join("huge.toml");
    let mut big = format!("[secrets]\nAPI = \"{}\"\n", c.value).into_bytes();
    big.resize(MAX_VAULT_BYTES + 1, b'#');
    write_file(&path, &big, 0o600);
    let err = Vault::load(&path).unwrap_err();
    assert!(matches!(err, VaultError::Io(_)), "{err}");
    assert_clean(&c, "over the size cap", &shown_err(&err));

    let err = Vault::load(dir.path()).unwrap_err();
    assert_clean(&c, "a folder", &shown_err(&err));
}

#[cfg(unix)]
#[test]
fn a_too_open_file_error_is_clean() {
    let dir = tempfile::tempdir().unwrap();
    let c = canary();
    for mode in [0o644, 0o640, 0o604, 0o660, 0o666, 0o602, 0o620] {
        let path = dir.path().join(format!("open-{mode:o}.toml"));
        let text = format!("[secrets]\nAPI = \"{}\"\n", c.value);
        write_file(&path, text.as_bytes(), mode);
        let err = Vault::load(&path).unwrap_err();
        assert!(matches!(err, VaultError::TooOpen(_)), "{mode:o}: {err}");
        assert_clean(&c, &format!("too open {mode:o}"), &shown_err(&err));
    }
    // Owner-only modes load.
    for mode in [0o600, 0o400, 0o700] {
        let path = dir.path().join(format!("private-{mode:o}.toml"));
        let text = format!("[secrets]\nAPI = \"{}\"\n", c.value);
        write_file(&path, text.as_bytes(), mode);
        let v = Vault::load(&path).unwrap();
        assert!(v.contains(&name("API")), "{mode:o}");
    }
}

#[test]
fn inject_and_name_errors_are_clean() {
    let c = canary();
    let v = vault_with(&c);
    let mut cmd = Command::new("true");
    let errs = [
        v.inject(&[("A=B", &name("API_KEY"))], &mut cmd)
            .unwrap_err(),
        v.inject(&[("", &name("API_KEY"))], &mut cmd).unwrap_err(),
        v.inject(&[("A\0B", &name("API_KEY"))], &mut cmd)
            .unwrap_err(),
        v.inject(
            &[("OK", &name("API_KEY")), ("OK2", &name("NOPE"))],
            &mut cmd,
        )
        .unwrap_err(),
        SecretName::new("bad name").unwrap_err(),
        SecretName::new(&"x".repeat(65)).unwrap_err(),
    ];
    for err in &errs {
        assert_clean(&c, "inject error", &shown_err(err));
    }
    assert_eq!(cmd.get_envs().count(), 0, "all or nothing");
}

// ---------------------------------------------------------------------
// Panics while holding a vault
// ---------------------------------------------------------------------

#[test]
fn panic_payloads_and_hook_output_are_clean() {
    let dir = tempfile::tempdir().unwrap();
    let c = canary();
    let bad = dir.path().join("bad.toml");
    write_file(
        &bad,
        format!("[secrets]\nAPI = \"{}\n", c.value).as_bytes(),
        0o600,
    );
    let shape = dir.path().join("shape.toml");
    write_file(
        &shape,
        format!("[secrets]\nAPI = [\"{}\"]\n", c.value).as_bytes(),
        0o600,
    );

    let cases: [PanicCase<'_>; 7] = [
        (
            "panic! with the vault",
            Box::new(|| {
                let v = vault_with(&c);
                panic!("boom {v:?} {v:#?}");
            }),
        ),
        (
            "panic! with a value",
            Box::new(|| {
                let s = SecretValue::new(c.value.clone());
                panic!("boom {s:?}");
            }),
        ),
        (
            "assert! with the vault",
            Box::new(|| {
                let v = vault_with(&c);
                assert!(v.contains(&name("NOPE")), "vault was {v:#?}");
            }),
        ),
        (
            "unwrap of a bad TOML load",
            Box::new(|| {
                Vault::load(&bad).unwrap();
            }),
        ),
        (
            "expect of a bad shape load",
            Box::new(|| {
                Vault::load(&shape).expect("load the vault");
            }),
        ),
        (
            "unwrap of a failed inject",
            Box::new(|| {
                let v = vault_with(&c);
                let mut cmd = Command::new("true");
                v.inject(&[("A=B", &name("API_KEY"))], &mut cmd).unwrap();
            }),
        ),
        (
            "unwrap_err of a good load",
            Box::new(|| {
                let good = dir.path().join("good.toml");
                write_file(
                    &good,
                    format!("[secrets]\nAPI = \"{}\"\n", c.value).as_bytes(),
                    0o600,
                );
                Vault::load(&good).unwrap_err();
            }),
        ),
    ];
    for (case, f) in cases {
        let (payload, hook) = capture_panic(f);
        assert_clean(&c, &format!("panic payload ({case})"), &payload);
        assert_clean(&c, &format!("panic hook ({case})"), &hook);
        assert!(!hook.is_empty(), "{case}: the hook ran");
    }
}

// ---------------------------------------------------------------------
// Sinks: std::process::Command's Debug (SEC-secret-canary-01)
// ---------------------------------------------------------------------

fn injected_command(c: &Canary) -> Command {
    let mut cmd = Command::new("true");
    cmd.arg("--flag").current_dir(std::env::temp_dir());
    cmd.env("PLAIN", "visible").env_remove("GONE");
    vault_with(c)
        .inject(&[("ANTHROPIC_API_KEY", &name("API_KEY"))], &mut cmd)
        .unwrap();
    cmd
}

/// SEC-secret-canary-01, confirmed: std's `Command` `Debug` prints the
/// value of every variable set with `env`, so `{cmd:?}` in any log,
/// error or panic message leaks what `Vault::inject` put there. This
/// pins std's behaviour; `RedactedCommand` is the fix.
#[test]
fn std_command_debug_prints_injected_secrets() {
    let c = canary();
    let cmd = injected_command(&c);
    let plain = format!("{cmd:?}");
    let alternate = format!("{cmd:#?}");
    let (_, hook) = capture_panic(|| panic!("spawn failed: {cmd:?}"));
    if cfg!(unix) {
        assert!(
            plain.contains(&c.value),
            "std Debug no longer shows env values"
        );
        assert!(alternate.contains(&c.value));
        assert!(hook.contains(&c.value));
    }
}

#[test]
fn redacted_command_shows_names_never_values() {
    let c = canary();
    let cmd = injected_command(&c);
    for text in [
        format!("{:?}", RedactedCommand::new(&cmd)),
        format!("{:#?}", RedactedCommand::new(&cmd)),
    ] {
        assert_clean(&c, "RedactedCommand", &text);
        for shown in ["true", "--flag", "ANTHROPIC_API_KEY", "PLAIN", "GONE"] {
            assert!(text.contains(shown), "{shown} missing from {text}");
        }
        assert!(!text.contains("visible"), "plain values are hidden too");
        assert!(text.contains("[redacted]") && text.contains("[removed]"));
    }
    let (payload, hook) =
        capture_panic(|| panic!("spawn failed: {:?}", RedactedCommand::new(&cmd)));
    assert_clean(&c, "panic with RedactedCommand", &payload);
    assert_clean(&c, "hook with RedactedCommand", &hook);
}

#[cfg(feature = "tokio")]
#[test]
fn tokio_command_debug_leaks_and_redacts_the_same_way() {
    let c = canary();
    let mut cmd = tokio::process::Command::new("true");
    vault_with(&c)
        .inject(&[("ANTHROPIC_API_KEY", &name("API_KEY"))], &mut cmd)
        .unwrap();
    if cfg!(unix) {
        assert!(format!("{cmd:?}").contains(&c.value));
    }
    let red = format!("{:#?}", RedactedCommand::new(cmd.as_std()));
    assert_clean(&c, "RedactedCommand(tokio)", &red);
    assert!(red.contains("ANTHROPIC_API_KEY"));
}

// ---------------------------------------------------------------------
// No Clone, Display, Serialize or getter (compile time)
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

assert_not_impl!(SecretValue: Clone, Copy, std::fmt::Display, AsRef<str>, AsRef<[u8]>,
    std::ops::Deref, std::borrow::Borrow<str>, Into<String>, PartialEq, std::hash::Hash);
assert_not_impl!(Vault: Clone, Copy, std::fmt::Display, PartialEq, std::ops::Deref);

/// Serialize cannot be checked the same way: h7-warden has no serde
/// dependency, so the orphan rule leaves no crate able to implement
/// `serde::Serialize` for `Vault` or `SecretValue`. This guard keeps it
/// so: adding a serde-family dependency fails here, and whoever adds it
/// must then add `serde::Serialize` to the asserts above.
#[test]
fn warden_has_no_serialization_dependency() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    let table: toml::Table = manifest.parse().unwrap();
    let deps = table
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .unwrap();
    for banned in [
        "serde",
        "serde_core",
        "serde_derive",
        "serde_json",
        "bincode",
        "postcard",
        "ciborium",
        "rmp-serde",
    ] {
        assert!(
            !deps.contains_key(banned),
            "h7-warden now depends on {banned}: assert SecretValue and Vault do not implement serde::Serialize"
        );
    }
}

// ---------------------------------------------------------------------
// Zeroize: a scanning allocator checks every freed block
// ---------------------------------------------------------------------

const NEEDLE_LEN: usize = 12;

/// Wraps the system allocator. Every block is handed out zeroed (so all
/// its bytes are initialized and may be read), and while `ARMED`, each
/// freed block is scanned for `NEEDLE` before it goes back. `realloc` is
/// the default (alloc, copy, dealloc), so a moved-from old buffer is
/// scanned too.
struct ScanningAlloc;

static ARMED: AtomicBool = AtomicBool::new(false);
static NEEDLE: [AtomicU8; NEEDLE_LEN] = [const { AtomicU8::new(0) }; NEEDLE_LEN];
static HITS: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static GLOBAL: ScanningAlloc = ScanningAlloc;

fn holds_needle(ptr: *const u8, len: usize) -> bool {
    let mut needle = [0u8; NEEDLE_LEN];
    for (slot, b) in needle.iter_mut().zip(&NEEDLE) {
        *slot = b.load(Ordering::Relaxed);
    }
    if len < NEEDLE_LEN {
        return false;
    }
    'outer: for start in 0..=len - NEEDLE_LEN {
        for (k, want) in needle.iter().enumerate() {
            // SAFETY: start + k < len, inside the live block being freed;
            // every byte was initialized by alloc_zeroed.
            let got = unsafe { std::ptr::read_volatile(ptr.add(start + k)) };
            if got != *want {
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
        if ARMED.load(Ordering::Acquire) && holds_needle(ptr, layout.size()) {
            HITS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

static ZERO_LOCK: Mutex<()> = Mutex::new(());

/// The planted value for a zeroize case: `ZC` and 12 random hex digits,
/// on the stack. Only zeroize cases ever hold these bytes.
type Planted = [u8; NEEDLE_LEN + 2];

/// Runs `f` with a fresh planted value and returns how many freed heap
/// blocks still held it. Builds nothing on the heap itself.
fn freed_copies(f: impl FnOnce(&Planted)) -> usize {
    let _guard = lock(&ZERO_LOCK);
    let random = random_bytes::<{ NEEDLE_LEN / 2 }>();
    let mut planted: Planted = [0; NEEDLE_LEN + 2];
    planted[0] = b'Z';
    planted[1] = b'C';
    for (i, b) in random.iter().enumerate() {
        planted[2 + 2 * i] = HEX[usize::from(b >> 4)];
        planted[3 + 2 * i] = HEX[usize::from(b & 0x0f)];
    }
    for (slot, b) in NEEDLE.iter().zip(&planted[2..]) {
        slot.store(*b, Ordering::Relaxed);
    }
    HITS.store(0, Ordering::Relaxed);
    ARMED.store(true, Ordering::Release);
    f(&planted);
    ARMED.store(false, Ordering::Release);
    HITS.load(Ordering::Relaxed)
}

/// `parts` joined into one zeroized buffer allocated once.
fn doc(parts: &[&[u8]]) -> Zeroizing<Vec<u8>> {
    let len = parts.iter().map(|p| p.len()).sum();
    let mut out = Zeroizing::new(Vec::with_capacity(len));
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

fn value_of(planted: &Planted) -> SecretValue {
    let mut s = String::with_capacity(planted.len());
    s.push_str(std::str::from_utf8(planted).unwrap());
    SecretValue::new(s)
}

fn load_case(dir: &Path, file: &str, parts: &[&[u8]], mode: u32) -> Result<Vault, VaultError> {
    let path: PathBuf = dir.join(file);
    let text = doc(parts);
    write_file(&path, &text, mode);
    Vault::load(&path)
}

/// Files that load or fail cleanly, each holding the planted value once.
/// Every heap copy of it must be zeroed before it is freed.
#[test]
fn vault_load_leaves_no_unzeroed_copy() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    type Case = (&'static str, &'static [u8], &'static [u8]);
    let cases: &[Case] = &[
        ("basic string", b"[secrets]\nAPI = \"", b"\"\n"),
        ("with an escape", b"[secrets]\nAPI = \"\\t", b"\\n\"\n"),
        ("literal string", b"[secrets]\nAPI = '", b"'\n"),
        (
            "multi-line string",
            b"[secrets]\nAPI = \"\"\"\n",
            b"\n\"\"\"\n",
        ),
        ("outside [secrets]", b"API = \"", b"\"\n[secrets]\n"),
        ("in another table", b"[other]\nAPI = \"", b"\"\n"),
        ("not a string: array", b"[secrets]\nAPI = [\"", b"\"]\n"),
        (
            "not a string: table",
            b"[secrets]\nAPI = { v = \"",
            b"\" }\n",
        ),
        ("after a non-string", b"[secrets]\nA = 1\nB = \"", b"\"\n"),
        (
            "after a bad name",
            b"[secrets]\n\"a b\" = \"x\"\nB = \"",
            b"\"\n",
        ),
        ("[secrets] not a table", b"secrets = \"", b"\"\n"),
    ];
    let mut leaks = Vec::new();
    for (case, before, after) in cases {
        let hits = freed_copies(|p| {
            let result = load_case(d, "z.toml", &[*before, &p[..], *after], 0o600);
            drop(result);
        });
        if hits > 0 {
            leaks.push(format!("{case}: {hits} block(s)"));
        }
    }
    assert!(leaks.is_empty(), "freed without zeroing: {leaks:?}");
}

#[test]
fn refused_files_are_never_read() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let hits = freed_copies(|p| {
        let mut padded = Zeroizing::new(Vec::with_capacity(MAX_VAULT_BYTES + 1));
        padded.extend_from_slice(b"[secrets]\nAPI = \"");
        padded.extend_from_slice(p);
        padded.extend_from_slice(b"\"\n");
        padded.resize(MAX_VAULT_BYTES + 1, b'#');
        let path = d.join("big.toml");
        write_file(&path, &padded, 0o600);
        assert!(Vault::load(&path).is_err());
    });
    assert_eq!(hits, 0, "over the size cap");

    let hits = freed_copies(|p| {
        let err = load_case(
            d,
            "latin1.toml",
            &[b"[secrets]\nAPI = \"", &p[..], b"\xff\"\n"],
            0o600,
        );
        assert!(err.is_err());
    });
    assert_eq!(hits, 0, "not UTF-8");

    #[cfg(unix)]
    {
        let hits = freed_copies(|p| {
            let err = load_case(
                d,
                "open.toml",
                &[b"[secrets]\nAPI = \"", &p[..], b"\"\n"],
                0o644,
            );
            assert!(matches!(err, Err(VaultError::TooOpen(_))));
        });
        assert_eq!(hits, 0, "too open");
    }
}

/// Known gap, documented in vault.rs: on a TOML syntax error the `toml`
/// crate copies the whole file into its error (`Arc<str>`), which is
/// freed unzeroed. Pinned so a toml upgrade that fixes it is noticed.
#[test]
fn known_gap_a_toml_syntax_error_copies_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let hits = freed_copies(|p| {
        let err = load_case(
            dir.path(),
            "bad.toml",
            &[b"[secrets]\nAPI = \"", &p[..], b"\n"],
            0o600,
        );
        assert!(matches!(err, Err(VaultError::Parse(_))));
    });
    assert!(
        hits >= 1,
        "toml no longer copies the input: update vault.rs docs and this test"
    );
}

#[test]
fn values_held_inserted_removed_and_injected_are_zeroed() {
    let hits = freed_copies(|p| {
        let mut v = Vault::new();
        v.insert(name("A"), value_of(p));
        v.insert(name("A"), value_of(p)); // replaces, dropping the first
        v.insert(name("B"), value_of(p));
        assert!(v.remove(&name("B")));
        let boxed = Box::new(v);
        drop(boxed);
    });
    assert_eq!(hits, 0, "vault values");

    /// A sink that zeroes what it was given.
    struct ZeroSink(Vec<(String, Zeroizing<String>)>);
    impl SecretSink for ZeroSink {
        fn put_secret(&mut self, key: &str, value: &str) {
            let mut v = Zeroizing::new(String::with_capacity(value.len()));
            v.push_str(value);
            self.0.push((key.to_owned(), v));
        }
    }
    let hits = freed_copies(|p| {
        let mut v = Vault::new();
        v.insert(name("A"), value_of(p));
        let mut sink = ZeroSink(Vec::with_capacity(4));
        v.inject(&[("K1", &name("A")), ("K2", &name("A"))], &mut sink)
            .unwrap();
        drop(sink);
    });
    assert_eq!(hits, 0, "inject into a zeroizing sink");

    let hits = freed_copies(|p| {
        let _hook = lock(&HOOK_LOCK);
        let previous = panic::take_hook();
        panic::set_hook(Box::new(|_| {}));
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            let mut v = Vault::new();
            v.insert(name("A"), value_of(p));
            panic!("unwinding with a vault held");
        }));
        panic::set_hook(previous);
        assert!(result.is_err());
    });
    assert_eq!(hits, 0, "unwinding drops and zeroes the vault");
}

/// SEC-secret-canary-02 (info): `Command::env` keeps its own `OsString`
/// copy, freed unzeroed when the command drops. Inherent to std (the
/// child needs the value); pinned for the report.
#[test]
fn std_command_keeps_an_unzeroed_copy() {
    let hits = freed_copies(|p| {
        let mut v = Vault::new();
        v.insert(name("A"), value_of(p));
        let mut cmd = Command::new("true");
        v.inject(&[("K", &name("A"))], &mut cmd).unwrap();
        drop(cmd);
    });
    assert!(hits >= 1, "std Command now zeroes env values");
}
