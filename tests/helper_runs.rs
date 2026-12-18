//! Independent process-level acceptance of remote-owned Run primitives.
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
static SEQUENCE: AtomicU64 = AtomicU64::new(1);
struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let parent = std::env::temp_dir()
            .canonicalize()
            .unwrap_or_else(|e| panic!("temporary directory: {e}"));
        Self(parent.join(format!(
            "run-test-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        )))
    }
    fn call(&self, kind: u32, body: &[u8]) -> Vec<u8> {
        let helper =
            std::env::var("RHOST_HELPER_BIN").unwrap_or_else(|_| panic!("set RHOST_HELPER_BIN"));
        let mut child = Command::new(helper)
            .env("RHOST_REMOTE_STATE", &self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("helper: {e}"));
        let mut frame = b"RH01".to_vec();
        frame.extend(kind.to_be_bytes());
        frame.extend((body.len() as u64).to_be_bytes());
        frame.extend(body);
        child
            .stdin
            .take()
            .unwrap_or_else(|| panic!("stdin"))
            .write_all(&frame)
            .unwrap_or_else(|e| panic!("input: {e}"));
        let result = child
            .wait_with_output()
            .unwrap_or_else(|e| panic!("wait: {e}"));
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty(), "{result:?}");
        assert!(result.stdout.len() >= 17, "missing response");
        assert_eq!(&result.stdout[..4], b"RH01");
        assert_eq!(&result.stdout[4..8], &(kind | 0x80000000).to_be_bytes());
        assert_eq!(
            u64::from_be_bytes(
                result.stdout[8..16]
                    .try_into()
                    .unwrap_or_else(|_| panic!("length"))
            ),
            (result.stdout.len() - 16) as u64
        );
        result.stdout[16..].to_vec()
    }
    fn prepare(&self) -> String {
        let reply = self.call(7, &[]);
        let mut r = Reader(&reply);
        assert_eq!(r.byte(), 0, "{reply:?}");
        let generation = r.text();
        assert_eq!(generation.len(), 32);
        assert!(r.long() > 0);
        assert!(matches!(r.text().len(), 0 | 36));
        assert!(r.0.is_empty());
        generation
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn text(b: &mut Vec<u8>, s: &str) {
    b.extend((s.len() as u32).to_be_bytes());
    b.extend(s.as_bytes());
}
fn key() -> (String, u64) {
    let expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|e| panic!("time: {e}"))
        .as_secs()
        + 3600;
    (format!("{expiry}-{}", "b".repeat(64)), expiry)
}
fn start(
    generation: &str,
    key: &str,
    expiry: u64,
    script: &str,
    wait: u32,
    deadline: u64,
) -> Vec<u8> {
    let mut b = Vec::new();
    text(&mut b, generation);
    text(&mut b, key);
    b.extend(expiry.to_be_bytes());
    text(&mut b, "/tmp");
    b.push(1);
    b.extend(3u32.to_be_bytes());
    for a in ["/bin/sh", "-c", script] {
        text(&mut b, a);
    }
    b.push(0);
    b.extend(0u32.to_be_bytes());
    b.extend(0u32.to_be_bytes());
    b.extend(wait.to_be_bytes());
    b.extend(deadline.to_be_bytes());
    b
}
fn poll(g: &str, k: &str, wait: u32, out: u64) -> Vec<u8> {
    poll_streams(g, k, wait, out, 0)
}
fn poll_streams(g: &str, k: &str, wait: u32, out: u64, err: u64) -> Vec<u8> {
    let mut b = Vec::new();
    text(&mut b, g);
    text(&mut b, k);
    b.extend(wait.to_be_bytes());
    b.extend(out.to_be_bytes());
    b.extend(err.to_be_bytes());
    b.extend(4096u32.to_be_bytes());
    b
}
struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        assert!(self.0.len() >= n);
        let b = self.0[..n].to_vec();
        self.0 = &self.0[n..];
        b
    }
    fn byte(&mut self) -> u8 {
        self.bytes(1)[0]
    }
    fn int(&mut self) -> u32 {
        u32::from_be_bytes(
            self.bytes(4)
                .try_into()
                .unwrap_or_else(|_| panic!("integer")),
        )
    }
    fn long(&mut self) -> u64 {
        u64::from_be_bytes(
            self.bytes(8)
                .try_into()
                .unwrap_or_else(|_| panic!("integer")),
        )
    }
    fn blob(&mut self) -> Vec<u8> {
        let n = self.int() as usize;
        self.bytes(n)
    }
    fn text(&mut self) -> String {
        String::from_utf8(self.blob()).unwrap_or_else(|e| panic!("UTF8: {e}"))
    }
    fn resources(&mut self) {
        assert_eq!(self.int(), 7, "PGID records carry wait4 evidence only");
        let (_user, _system, _rss) = (self.long(), self.long(), self.long());
    }
    fn stream(&mut self) -> (u64, Vec<u8>, bool) {
        let from = self.long();
        let next = self.long();
        let bytes = self.long();
        let content = self.blob();
        assert_eq!(next - from, content.len() as u64);
        assert!(next <= bytes);
        let open = self.byte();
        assert!(open <= 1);
        assert!(self.byte() <= 1);
        (from, content, open == 1)
    }
}
fn completed(reply: &[u8], g: &str, k: &str, code: u32) -> (Vec<u8>, Vec<u8>) {
    let mut r = Reader(reply);
    assert_eq!(r.byte(), 0, "{reply:?}");
    assert_eq!(r.text(), g);
    assert_eq!(r.text(), k);
    assert_eq!(r.byte(), 4);
    assert_eq!(r.byte(), 1);
    assert_eq!(r.int(), code);
    r.resources();
    let (_, out, _) = r.stream();
    let (_, err, _) = r.stream();
    assert!(r.0.is_empty());
    (out, err)
}
#[test]
fn runs_persist_and_retry_wait_does_not_resubmit() {
    let s = Sandbox::new();
    let g = s.prepare();
    let (k, expiry) = key();
    let script = "printf hello; printf error >&2; exit 7";
    let reply = s.call(2, &start(&g, &k, expiry, script, 3000, 0));
    let (out, err) = completed(&reply, &g, &k, 7);
    assert_eq!(out, b"hello");
    assert_eq!(err, b"error");
    let again = s.call(2, &start(&g, &k, expiry, script, 1, 0));
    completed(&again, &g, &k, 7);
    let changed = s.call(2, &start(&g, &k, expiry, "exit 0", 1, 0));
    let mut r = Reader(&changed);
    assert_eq!(r.byte(), 1);
    assert_eq!(r.text(), "IDEMPOTENCY_CONFLICT");
    let page = s.call(3, &poll(&g, &k, 0, 2));
    let (out, err) = completed(&page, &g, &k, 7);
    assert_eq!(out, b"llo");
    assert_eq!(err, b"error");
}
#[test]
fn independent_calls_observe_a_detached_run() {
    let s = Sandbox::new();
    let g = s.prepare();
    let (k, expiry) = key();
    let script = "sleep 0.2; printf done; printf error >&2";
    let reply = s.call(2, &start(&g, &k, expiry, script, 0, 0));
    assert_eq!(reply[0], 0);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let started = Instant::now();
    // Poll can return on output before exit, and exit can precede stream EOF.
    loop {
        let result = s.call(
            3,
            &poll_streams(&g, &k, 100, out.len() as u64, err.len() as u64),
        );
        let mut r = Reader(&result);
        assert_eq!(r.byte(), 0, "{result:?}");
        assert_eq!(r.text(), g);
        assert_eq!(r.text(), k);
        let state = r.byte();
        assert!(matches!(state, 1..=4), "unexpected Run state {state}");
        if state == 4 {
            assert_eq!(r.byte(), 1);
            assert_eq!(r.int(), 0);
            r.resources();
        }
        let (out_from, out_page, out_open) = r.stream();
        let (err_from, err_page, err_open) = r.stream();
        assert_eq!(out_from, out.len() as u64);
        assert_eq!(err_from, err.len() as u64);
        out.extend(out_page);
        err.extend(err_page);
        assert!(r.0.is_empty());
        if state == 4 && !out_open && !err_open {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "Run did not exit and drain both streams: state {state}, stdout {out:?}, stderr {err:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(out, b"done");
    assert_eq!(err, b"error");
}

#[test]
fn malformed_and_read_only_requests_do_not_initialize_state() {
    let s = Sandbox::new();
    let reply = s.call(8, &[]);
    let mut r = Reader(&reply);
    assert_eq!(r.byte(), 1);
    assert_eq!(r.text(), "STATE_UNAVAILABLE");
    assert!(!s.0.exists());
    let reply = s.call(2, b"invalid");
    let mut r = Reader(&reply);
    assert_eq!(r.byte(), 1);
    assert_eq!(r.text(), "PROTOCOL_ERROR");
    assert!(!s.0.exists());
}

#[test]
fn metadata_observes_clock_high_water_without_rewriting_it() {
    let s = Sandbox::new();
    let generation = s.prepare();
    let future = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_else(|e| panic!("clock: {e}"))
        .as_secs()
        + 86400;
    let clock = s.0.join("clock");
    std::fs::write(&clock, future.to_be_bytes()).unwrap_or_else(|e| panic!("seed clock: {e}"));
    let before = std::fs::metadata(&clock)
        .and_then(|m| m.modified())
        .unwrap_or_else(|e| panic!("clock metadata: {e}"));
    let reply = s.call(8, &[]);
    let mut r = Reader(&reply);
    assert_eq!(r.byte(), 0);
    assert_eq!(r.text(), generation);
    assert_eq!(r.long(), future);
    assert!(matches!(r.text().len(), 0 | 36));
    assert!(r.0.is_empty());
    assert_eq!(
        std::fs::metadata(&clock)
            .and_then(|m| m.modified())
            .unwrap_or_else(|e| panic!("clock after: {e}")),
        before
    );
}

#[test]
fn signals_use_the_live_monitor_and_deadlines_are_remote() {
    let s = Sandbox::new();
    let g = s.prepare();
    let (k, expiry) = key();
    let reply = s.call(2, &start(&g, &k, expiry, "sleep 15", 0, 5000));
    assert_eq!(reply[0], 0);
    let mut active = false;
    for _ in 0..100 {
        let reply = s.call(3, &poll(&g, &k, 0, 0));
        let mut r = Reader(&reply);
        assert_eq!(r.byte(), 0);
        assert_eq!(r.text(), g);
        assert_eq!(r.text(), k);
        if r.byte() == 3 {
            active = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(active, "monitor never became ready");
    let mut signal = Vec::new();
    text(&mut signal, &g);
    text(&mut signal, &k);
    signal.push(2);
    let reply = s.call(5, &signal);
    let mut r = Reader(&reply);
    assert_eq!(r.byte(), 0);
    assert_eq!(r.text(), k);
    assert_eq!(r.byte(), 1);
    assert!(r.0.is_empty());
    let reply = s.call(3, &poll(&g, &k, 3000, 0));
    let mut r = Reader(&reply);
    assert_eq!(r.byte(), 0);
    assert_eq!(r.text(), g);
    assert_eq!(r.text(), k);
    assert_eq!(r.byte(), 4);
    assert_eq!(r.byte(), 2);
    assert_eq!(r.int(), 15);
    r.resources();

    let s = Sandbox::new();
    let g = s.prepare();
    let (k, expiry) = key();
    let reply = s.call(2, &start(&g, &k, expiry, "sleep 15", 3000, 100));
    let mut r = Reader(&reply);
    assert_eq!(r.byte(), 0);
    assert_eq!(r.text(), g);
    assert_eq!(r.text(), k);
    assert_eq!(r.byte(), 4);
    assert_eq!(r.byte(), 2);
    assert_eq!(r.int(), 15);
    r.resources();
}

#[test]
fn installing_a_bad_candidate_preserves_the_working_executable() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    let s = Sandbox::new();
    let _ = s.prepare();
    let helper =
        std::env::var("RHOST_HELPER_BIN").unwrap_or_else(|_| panic!("set RHOST_HELPER_BIN"));
    let cache = s.0.join("cache");
    let installed = Command::new(&helper)
        .arg("--install-cache")
        .arg(&cache)
        .output()
        .unwrap_or_else(|e| panic!("install: {e}"));
    assert!(installed.status.success(), "{installed:?}");
    let original =
        std::fs::read(cache.join("rhost-helper")).unwrap_or_else(|e| panic!("cache: {e}"));
    let bad = s.0.join("bad-candidate");
    std::fs::write(&bad, b"#!/bin/sh\nprintf wrong-answer\n")
        .unwrap_or_else(|e| panic!("candidate: {e}"));
    std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("mode: {e}"));
    let rejected = Command::new(&helper)
        .arg0(&bad)
        .arg("--install-cache")
        .arg(&cache)
        .output()
        .unwrap_or_else(|e| panic!("install: {e}"));
    assert!(!rejected.status.success());
    assert_eq!(
        std::fs::read(cache.join("rhost-helper")).unwrap_or_else(|e| panic!("cache: {e}")),
        original
    );
}

#[test]
fn installer_rejects_wrong_binary_digest_before_replacing_a_working_image() {
    let s = Sandbox::new();
    let cache = s.0.join("cache");
    let helper =
        std::env::var("RHOST_HELPER_BIN").unwrap_or_else(|_| panic!("set RHOST_HELPER_BIN"));
    let installed = Command::new(&helper)
        .arg("--install-cache")
        .arg(&cache)
        .output()
        .unwrap_or_else(|e| panic!("install: {e}"));
    assert!(installed.status.success(), "{installed:?}");
    use sha2::Digest;
    let bytes = std::fs::read(&helper).unwrap_or_else(|e| panic!("candidate: {e}"));
    let digest = sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let verified = Command::new(&helper)
        .arg("--install-cache")
        .arg(&cache)
        .arg(rhost::helper::source_digest())
        .arg(&digest)
        .output()
        .unwrap_or_else(|e| panic!("verified: {e}"));
    assert!(verified.status.success(), "{verified:?}");
    let before = std::fs::read(cache.join("rhost-helper")).unwrap_or_else(|e| panic!("read: {e}"));
    let refused = Command::new(helper)
        .arg("--install-cache")
        .arg(&cache)
        .arg(rhost::helper::source_digest())
        .arg("f".repeat(64))
        .output()
        .unwrap_or_else(|e| panic!("bad hash: {e}"));
    assert!(!refused.status.success());
    assert_eq!(
        std::fs::read(cache.join("rhost-helper")).unwrap_or_else(|e| panic!("preserved: {e}")),
        before
    );
}

#[path = "helper_runs/install.rs"]
mod install;

#[path = "helper_runs/watch.rs"]
mod watch;

#[path = "support/helper_v6.rs"]
mod helper_v6;

#[test]
fn historical_exit_is_readable_without_fabricated_resources() {
    let s = Sandbox::new();
    let g = s.prepare();
    let (k, expiry) = key();
    let reply = s.call(2, &start(&g, &k, expiry, "exit 0", 3000, 0));
    completed(&reply, &g, &k, 0);
    let directory = s.0.join("runs").join(&k);
    let until = Instant::now() + Duration::from_secs(3);
    while directory.join("control.sock").exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    let file = directory.join("status");
    let mut record = std::fs::read(&file).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(&record[..8], b"RHST0003");
    record.truncate(49);
    record[..8].copy_from_slice(b"RHST0001");
    std::fs::write(file, record).unwrap_or_else(|e| panic!("{e}"));
    let reply = s.call(3, &poll(&g, &k, 0, 0));
    let mut r = Reader(&reply);
    assert_eq!(r.byte(), 0);
    assert_eq!(r.text(), g);
    assert_eq!(r.text(), k);
    assert_eq!((r.byte(), r.byte(), r.int()), (4, 1, 0));
    assert_eq!(r.int(), 0, "no counter mask on historical exit");
    assert!(!r.stream().2);
    assert!(!r.stream().2);
    assert!(r.0.is_empty());
}
