//! Evidence from the actual strict OpenSSH handshake. Never forward debug logs.
use super::{Client, Recorder, Stream};
use std::os::unix::fs::{FileTypeExt, MetadataExt};

pub(crate) fn fingerprint(stderr: &[u8]) -> Result<Option<&str>, ()> {
    let text = std::str::from_utf8(stderr).map_err(|_| ())?;
    if text.contains("Host key verification failed")
        || text.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
    {
        return Err(());
    }
    let mut keys = text
        .lines()
        .filter_map(|line| {
            line.strip_prefix("debug1: Server host key: ")
                .or_else(|| line.strip_prefix("debug1: Server host certificate: "))
        })
        .filter_map(|line| {
            line.split_whitespace()
                .find(|word| word.starts_with("SHA256:"))
        });
    let key = keys.next();
    if keys.any(|other| Some(other) != key) {
        return Err(());
    }
    Ok(key)
}
/// Stop the child on the first complete mismatching diagnostic. A remote
/// command that hangs after authentication must not turn a bad pin into timeout.
pub(crate) struct Handshake<'a> {
    pub stderr: Recorder,
    pub expected: Option<&'a str>,
}
impl Stream for Handshake<'_> {
    fn feed(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.stderr.feed(bytes)?;
        if let Some(expected) = self.expected
            && bytes.contains(&b'\n')
        {
            let data = self.stderr.body();
            if let Some(end) = data.iter().rposition(|b| *b == b'\n')
                && !fingerprint(&data[..end]).is_ok_and(|key| key.is_none_or(|key| key == expected))
            {
                return Err(std::io::Error::other("host key mismatch"));
            }
        }
        Ok(())
    }
}

impl Client {
    /// Withdraw the old listener without terminating any accepted channel.
    pub(crate) fn retire_master(&self, host: &str, stop: &dyn Fn() -> bool) -> &'static str {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let bounded = || stop() || std::time::Instant::now() >= deadline;
        let mut args = self.options(false);
        let verb = args.len() + 1;
        args.extend(["-O".into(), "stop".into(), "--".into(), host.into()]);
        let (msg, exit) = self.control_probe_observed(&args, &bounded);
        if exit == Some(0) {
            return "stopped";
        }
        if msg.contains("No such file or directory") || msg.contains("No ControlMaster") {
            return "absent";
        }
        // OpenSSH refuses -O stop for an orphan inode. Restrict cleanup to its
        // expanded %C in our private directory and verify refusal independently.
        if let Some(path) = msg
            .strip_prefix("Control socket connect(")
            .and_then(|s| s.strip_suffix("): Connection refused"))
            && self.control_path() == crate::config::control_path()
            && let Some(hash) = std::path::Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
            && hash.len() == 40
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && crate::config::control_dir().join(hash) == std::path::Path::new(path)
            && crate::config::ensure_control_dir().is_ok()
            && let Ok(before) = std::fs::symlink_metadata(path)
            && before.file_type().is_socket()
            && {
                args[verb] = "check".into();
                self.control_probe_observed(&args, &bounded).0 == msg
            }
            && std::fs::symlink_metadata(path)
                .is_ok_and(|after| after.ino() == before.ino() && after.dev() == before.dev())
            && std::fs::remove_file(path).is_ok()
        {
            return "removed";
        }
        "unknown"
    }
}

/// Format the kernel's 16 random bytes identically to helper/host.c.
/// A wall-clock boot timestamp can change without a reboot.
pub(crate) const FREEBSD_ID: &str = r#"sysctl -b kern.boot_id 2>/dev/null | od -An -v -tx1 | awk '
{ for (i=1; i<=NF; i++) hex=hex $i }
END {
    if (length(hex)==32 && hex ~ /^[0-9a-f]+$/ && hex ~ /[1-9a-f]/)
        print substr(hex,1,8) "-" substr(hex,9,4) "-" substr(hex,13,4) "-" substr(hex,17,4) "-" substr(hex,21)
}'"#;
