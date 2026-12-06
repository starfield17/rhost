//! The human view of a file operation.
//!
//! Every fact printed here also appears in the envelope, and the JSON path is
//! the one agents read: this exists so a person piping `fs read` into a file
//! gets the page and nothing else (AGENTS.md §6).

use super::backend::Action as SyncAction;
use super::ops;
use crate::cli::{Sink, warn};

/// Display-only size; the envelope keeps the integer byte count.
pub(crate) fn human_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", units[unit])
}

pub(crate) fn transfer(sink: &mut Sink, result: &ops::Transfer) {
    sink.line(&format!(
        "transferred {} via {}",
        human_bytes(result.size),
        result.backend
    ));
    sink.line(&format!("  {}", result.source));
    sink.line(&format!("  -> {}", result.destination));
    if result.checksum_verified {
        // Say so out loud: the point of asking for a verified copy is to see the
        // two ends agree, and silence would read as "not verified".
        warn("  verified: identical SHA-256 at both ends");
    }
    if result.resume_enabled {
        warn("  resumable: rsync partial files in .rhost-partial");
    }
}

/// The plan the envelope carries, one action per line. `mirror` reuses both the
/// result and the format, so the verbs are supplied rather than assumed.
pub(crate) fn sync(sink: &mut Sink, result: &ops::Sync, applied: &str, preview: &str) {
    let head = if result.dry_run { preview } else { applied };
    let delete_note = if result.delete {
        " (with --delete enabled)"
    } else {
        ""
    };
    sink.line(&format!(
        "{head} via rsync{delete_note}{}",
        if result.dry_run {
            " (dry run, nothing copied)"
        } else {
            ""
        }
    ));
    sink.line(&format!("  {} -> {}", result.source, result.destination));
    for change in &result.changes {
        let symbol = match change.action {
            SyncAction::Delete => "-",
            SyncAction::Directory => "d",
            SyncAction::Skip => "s",
            _ => "+",
        };
        sink.line(&format!("  {symbol} {}", change.path));
    }
    for note in &result.notes {
        sink.line(&format!("  ! {note}"));
    }
    if result.changes.is_empty() {
        warn("no files changed");
    } else {
        warn(&format!(
            "{} file action(s), {} directory action(s), {} deletion(s)",
            result.files, result.directories, result.deletes
        ));
    }
    if !result.multiplexed {
        warn("note: rsync could not reuse the multiplexed connection and opened its own");
    }
}

pub(crate) fn write(_sink: &mut Sink, result: &ops::Write) {
    warn(&format!(
        "wrote {} ({} bytes, sha256 {}...)",
        result.path,
        result.bytes,
        &result.sha256[..result.sha256.len().min(12)]
    ));
}

pub(crate) fn batch(sink: &mut Sink, result: &ops::Batch) {
    for item in &result.items {
        match (&item.data, &item.error) {
            (Some(data), None) => sink.line(&format!(
                "{}  {} -> {}  ({})",
                item.operation,
                item.source,
                item.destination,
                human_bytes(data.size)
            )),
            (None, Some(error)) => sink.line(&format!(
                "{}  {} -> {}  {}: {}",
                item.operation, item.source, item.destination, error.code, error.message
            )),
            // Neither is impossible: `batch` builds every item with exactly one
            // of the two, and the line is here so a future change cannot print a
            // success that was never reported.
            _ => sink.line(&format!(
                "{}  {} -> {}  no result",
                item.operation, item.source, item.destination
            )),
        }
    }
    warn(&format!(
        "{} transferred, {} failed",
        result.succeeded, result.failed
    ));
}

#[cfg(test)]
mod tests {
    use super::human_bytes;

    #[test]
    fn human_bytes_formats_binary_units() {
        let cases = [
            (0, "0 B"),
            (1, "1 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (1024_u64.pow(2), "1.0 MiB"),
            (1024_u64.pow(3), "1.0 GiB"),
            (1024_u64.pow(4), "1.0 TiB"),
        ];
        for (bytes, expected) in cases {
            assert_eq!(human_bytes(bytes), expected, "input: {bytes} bytes");
        }
    }

    #[test]
    fn human_bytes_caps_the_unit_at_tib() {
        assert_eq!(human_bytes(2 * 1024_u64.pow(5)), "2048.0 TiB");
        assert_eq!(human_bytes(u64::MAX), "16777216.0 TiB");
    }
}
