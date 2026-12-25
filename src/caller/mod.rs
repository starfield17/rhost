//! Best-effort observations scoped to a local SSH target string.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Ledger {
    host_meta: HostMeta,
    file_hashes: BTreeMap<String, FileHash>,
    run_intents: BTreeMap<String, Intent>,
    run_cursors: BTreeMap<String, Entry<RunCursor>>,
    session_cursors: BTreeMap<String, Entry<u64>>,
    brief_static: Option<Value>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct HostMeta {
    pub generation: Option<String>,
    pub boot_id: Option<String>,
    pub remote_time_unix: Option<u64>,
    pub observed_local_unix: Option<u64>,
}

impl HostMeta {
    pub fn elapsed(&self) -> Option<u64> {
        now().checked_sub(self.observed_local_unix?)
    }

    pub fn remote_now(&self) -> Option<u64> {
        self.remote_time_unix?.checked_add(self.elapsed()?)
    }
}

#[derive(Deserialize, Serialize)]
struct FileHash {
    sha256: String,
    boot_id: Option<String>,
    observed_unix: u64,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Intent {
    pub generation: String,
    pub key: String,
    pub expires_unix: u64,
    pub payload_sha256: String,
    pub run_id: Option<String>,
}

impl Intent {
    fn valid(&self) -> bool {
        valid_hash(&self.generation, 32)
            && valid_hash(&self.payload_sha256, 64)
            && self.key.split_once('-').is_some_and(|(expiry, random)| {
                expiry == self.expires_unix.to_string() && valid_hash(random, 64)
            })
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
pub(crate) struct RunCursor {
    pub stdout_next: u64,
    pub stderr_next: u64,
}

#[derive(Deserialize, Serialize)]
struct Entry<T> {
    value: T,
    observed_unix: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn path(host: &str) -> PathBuf {
    crate::config::v7_caller_dir().join(format!("{}.json", digest(host.as_bytes())))
}

fn load(path: &Path) -> Ledger {
    let read = || {
        let dir = fs::symlink_metadata(path.parent()?).ok()?;
        if !dir.is_dir() || dir.permissions().mode() & 0o7777 != 0o700 {
            return None;
        }
        let info = fs::symlink_metadata(path).ok()?;
        if !info.is_file() || info.len() > 8 * 1024 * 1024 {
            return None;
        }
        let file = File::open(path).ok()?;
        let mut ledger: Ledger = serde_json::from_reader(file.take(8 * 1024 * 1024)).ok()?;
        if ledger
            .host_meta
            .generation
            .as_deref()
            .is_some_and(|g| !valid_hash(g, 32))
        {
            ledger.host_meta = HostMeta::default();
        }
        ledger.run_intents.retain(|_, intent| intent.valid());
        Some(ledger)
    };
    read().unwrap_or_default()
}

struct Lock(PathBuf);

impl Lock {
    fn acquire(path: &Path) -> Option<Self> {
        let lock = path.with_extension("lock");
        for _ in 0..40 {
            match fs::create_dir(&lock) {
                Ok(()) => return Some(Self(lock)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if fs::symlink_metadata(&lock)
                        .and_then(|info| info.modified())
                        .ok()
                        .and_then(|created| created.elapsed().ok())
                        .is_some_and(|age| age > Duration::from_secs(60))
                    {
                        let _ = fs::remove_dir(&lock);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return None,
            }
        }
        None
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

fn update<T>(host: &str, edit: impl FnOnce(&mut Ledger) -> T) -> T {
    let path = path(host);
    let dir = crate::config::v7_caller_dir();
    let lock = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .and_then(|()| crate::config::ensure_private_dir(&dir))
        .ok()
        .and_then(|()| Lock::acquire(&path));
    let mut ledger = load(&path);
    let result = edit(&mut ledger);
    if lock.is_some() {
        trim(&mut ledger.file_hashes, 512, |hash| hash.observed_unix);
        trim(&mut ledger.run_intents, 128, |intent| intent.expires_unix);
        trim(&mut ledger.run_cursors, 128, |cursor| cursor.observed_unix);
        trim(&mut ledger.session_cursors, 128, |cursor| {
            cursor.observed_unix
        });
        let _ = save(&path, &ledger);
    }
    result
}

fn save(path: &Path, ledger: &Ledger) -> std::io::Result<()> {
    let temp = path.with_extension(crate::random::hex(16)?);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    let result = serde_json::to_writer(file, ledger)
        .map_err(std::io::Error::from)
        .and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn trim<T>(items: &mut BTreeMap<String, T>, max: usize, timestamp: impl Fn(&T) -> u64) {
    if items.len() > max {
        let mut order: Vec<_> = items
            .iter()
            .map(|(key, val)| (timestamp(val), key.clone()))
            .collect();
        order.sort_unstable();
        for (_, key) in order.into_iter().take(items.len() - max) {
            items.remove(&key);
        }
    }
}

pub(crate) fn host_meta(host: &str) -> HostMeta {
    load(&path(host)).host_meta
}

pub(crate) fn observe_host(host: &str, data: &Value) -> HostMeta {
    let meta = HostMeta {
        generation: data["generation"].as_str().map(str::to_owned),
        boot_id: data["context"]["boot_id"].as_str().map(str::to_owned),
        remote_time_unix: data["remote_time_unix"].as_u64(),
        observed_local_unix: Some(now()),
    };
    update(host, |ledger| {
        if ledger.host_meta.boot_id != meta.boot_id && ledger.host_meta.boot_id.is_some() {
            ledger.file_hashes.clear();
            ledger.session_cursors.clear();
            ledger.brief_static = None;
        }
        ledger.host_meta = meta.clone();
    });
    meta
}

pub(crate) fn intent(host: &str, tag: &str) -> Option<Intent> {
    load(&path(host)).run_intents.remove(tag)
}

pub(crate) fn reserve_intent(host: &str, tag: &str, remote_now: u64, intent: Intent) -> Intent {
    update(host, |ledger| {
        let entry = ledger
            .run_intents
            .entry(tag.to_owned())
            .or_insert_with(|| intent.clone());
        if entry.expires_unix <= remote_now {
            *entry = intent;
        }
        entry.clone()
    })
}

pub(crate) fn observe_intent(host: &str, tag: &str, key: &str, run_id: &str) {
    update(host, |ledger| {
        if let Some(intent) = ledger.run_intents.get_mut(tag).filter(|i| i.key == key) {
            intent.run_id = Some(run_id.to_owned());
        }
    });
}

pub(crate) fn rebind_intent(host: &str, tag: &str, key: &str, generation: &str) {
    update(host, |ledger| {
        if let Some(intent) = ledger
            .run_intents
            .get_mut(tag)
            .filter(|intent| intent.key == key && intent.run_id.is_none())
        {
            intent.generation = generation.to_owned();
        }
    });
}

pub(crate) fn file_hash(host: &str, path_name: &str) -> Option<String> {
    load(&path(host))
        .file_hashes
        .remove(path_name)
        .map(|hash| hash.sha256)
        .filter(|hash| valid_hash(hash, 64))
}

fn valid_hash(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub(crate) fn observe_files(host: &str, data: &Value) {
    fn collect<'a>(value: &'a Value, files: &mut BTreeMap<&'a str, &'a str>) {
        if let (Some(path), Some(hash)) = (value["path"].as_str(), value["sha256"].as_str())
            && valid_hash(hash, 64)
        {
            files.insert(path, hash);
            if let Some(requested) = value["requested_path"].as_str() {
                files.insert(requested, hash);
            }
        }
        match value {
            Value::Object(object) => {
                for child in object.values().filter(|v| v.is_object() || v.is_array()) {
                    collect(child, files);
                }
            }
            Value::Array(items) => {
                for child in items {
                    collect(child, files);
                }
            }
            _ => {}
        }
    }
    let mut files = BTreeMap::new();
    collect(data, &mut files);
    if !files.is_empty() {
        update(host, |ledger| {
            for (path, hash) in files {
                ledger.file_hashes.insert(
                    path.to_owned(),
                    FileHash {
                        sha256: hash.to_owned(),
                        boot_id: ledger.host_meta.boot_id.clone(),
                        observed_unix: now(),
                    },
                );
            }
        });
    }
}

pub(crate) fn run_cursor(host: &str, id: &str) -> RunCursor {
    load(&path(host))
        .run_cursors
        .get(id)
        .map_or_else(RunCursor::default, |entry| entry.value)
}

pub(crate) fn observe_run(host: &str, id: &str, stdout: Option<u64>, stderr: Option<u64>) {
    update(host, |ledger| {
        let entry = ledger
            .run_cursors
            .entry(id.to_owned())
            .or_insert_with(|| Entry {
                value: RunCursor::default(),
                observed_unix: now(),
            });
        if let Some(next) = stdout {
            entry.value.stdout_next = next;
        }
        if let Some(next) = stderr {
            entry.value.stderr_next = next;
        }
        entry.observed_unix = now();
    });
}

pub(crate) fn session_cursor(host: &str, id: &str) -> u64 {
    load(&path(host))
        .session_cursors
        .get(id)
        .map_or(0, |entry| entry.value)
}

pub(crate) fn observe_session(host: &str, id: &str, next: u64) {
    update(host, |ledger| {
        ledger.session_cursors.insert(
            id.to_owned(),
            Entry {
                value: next,
                observed_unix: now(),
            },
        );
    });
}

/// The cached static host card for a boot, or `None` when the ledger has none.
pub(crate) fn brief_static(host: &str) -> Option<Value> {
    load(&path(host)).brief_static
}

/// Replaces the static host card. The card carries its own `boot_id`, which is
/// what makes a warm read safe to reuse.
pub(crate) fn observe_brief_static(host: &str, card: &Value) {
    update(host, |ledger| {
        ledger.brief_static = Some(card.clone());
    });
}
