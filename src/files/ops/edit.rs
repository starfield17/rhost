//! Editing a file where it lives: read a bounded page, write or patch behind a
//! hash precondition.
//!
//! The work happens in an embedded helper on the remote host, because a
//! compare-and-swap replacement is only worth anything if it happens next to the
//! file it guards, under the same lock (FS-004). The helper's own reading and
//! writing limits are enforced here too, so a hopeless request fails before it is
//! encoded and sent.

use super::super::backend::{DEFAULT_HELPER_BYTES, Edit, ReadResult, Request, WriteResult};
use super::remote::{helper, validation};
use super::{HELPER_TIMEOUT, MAX_HELPER_BYTES, Read, ReadOptions, Write, WriteOptions};
use crate::remote::Error;
use crate::remote::exec;
use crate::transport::Client;
use serde_json::json;
use std::time::Duration;

/// Resolves the hash a mutation is guarded by without ever guessing one.
///
/// An explicit hash is used verbatim. Without one, a new file (`create`) is
/// allowed, while replacing or patching an existing file uses the hash this
/// client observed for it. No observation means the edit fails closed before
/// SSH rather than becoming an unguarded blind write.
pub(crate) fn edit_hash(
    host: &str,
    path: &str,
    supplied: Option<&str>,
    create: bool,
) -> Result<String, Error> {
    if let Some(hash) = supplied {
        // An explicitly supplied hash is never treated as "absent": an empty or
        // malformed value is a request error, not a reason to guess.
        crate::domain::Sha256::new(hash.to_string()).map_err(|error| {
            Error::new("CONFIG_INVALID", error.to_string())
                .with_recovery(crate::domain::Recovery::invalid())
        })?;
        return Ok(hash.to_string());
    }
    if create {
        return Ok(String::new());
    }
    crate::caller::file_hash(host, path).ok_or_else(|| precondition_required(path))
}

/// The refusal a caller can fix locally by reading the file first.
pub(crate) fn precondition_required(path: &str) -> Error {
    Error::new(
        "PRECONDITION_REQUIRED",
        format!("no observed SHA-256 for {path}; read the file first or create it explicitly"),
    )
    .with_recovery(crate::domain::Recovery::invalid())
}

/// Records both the resolved target and the spelling the caller used.
pub(crate) fn observe_write(host: &str, requested: &str, result: &WriteResult) {
    crate::caller::observe_files(
        host,
        &json!({
            "path": result.path,
            "requested_path": requested,
            "sha256": result.sha256,
        }),
    );
}

/// A bounded page of a remote text file, plus the hash of the whole file.
pub fn read(client: &Client, options: &ReadOptions<'_>) -> Result<Read, Error> {
    crate::policy::check_file(options.host, "fs.read", options.path)?;
    super::super::backend::validate_remote_path(options.path).map_err(validation)?;
    if options.max_bytes == 0 || options.max_bytes > MAX_HELPER_BYTES {
        return Err(Error::new(
            "CONFIG_INVALID",
            format!("--max-bytes must be between 1 and {MAX_HELPER_BYTES}"),
        ));
    }
    if options.start < 1 || options.lines < 1 {
        return Err(Error::new(
            "CONFIG_INVALID",
            "--start and --lines must be positive",
        ));
    }
    let page: ReadResult = helper(
        client,
        options.host,
        &Request::Read {
            path: options.path,
            start: options.start,
            lines: options.lines,
            max_bytes: options.max_bytes,
        },
        options.timeout.unwrap_or(HELPER_TIMEOUT),
        options.max_bytes,
    )?;
    Ok(Read {
        path: page.path,
        sha256: page.sha256,
        content: page.content,
        start: page.start,
        lines: page.lines,
        total_lines: page.total_lines,
        truncated: page.truncated,
    })
}

/// The permission syntax the helper accepts: three or four octal digits.
pub(crate) fn is_octal_mode(mode: &str) -> bool {
    matches!(mode.len(), 3 | 4) && mode.bytes().all(|byte| (b'0'..=b'7').contains(&byte))
}

/// Creates, or hash-guarded replaces, a remote text file.
pub fn write(client: &Client, options: &WriteOptions<'_>) -> Result<Write, Error> {
    crate::policy::check_file(options.host, "fs.write", options.path)?;
    super::super::backend::validate_remote_path(options.path).map_err(validation)?;
    if options.content.len() > MAX_HELPER_BYTES {
        return Err(Error::new(
            "FILE_TOO_LARGE",
            "input exceeds the 8 MiB editing limit",
        ));
    }
    // The helper enforces this too; checking here costs nothing and saves a
    // round trip on a request that cannot succeed.
    if let Some(mode) = &options.mode
        && !is_octal_mode(mode)
    {
        return Err(Error::new(
            "CONFIG_INVALID",
            "--mode must be an octal permission such as 0644",
        ));
    }
    let expected = edit_hash(
        options.host,
        options.path,
        options.if_hash.as_deref(),
        options.create,
    )?;
    let answer: WriteResult = helper(
        client,
        options.host,
        &Request::Write {
            path: options.path,
            content: crate::base64::encode(&options.content),
            if_hash: &expected,
            parents: options.parents,
            file_mode: options.mode.as_deref(),
            max_bytes: DEFAULT_HELPER_BYTES,
        },
        options.timeout.unwrap_or(HELPER_TIMEOUT),
        exec::DEFAULT_JSON_CAPTURE,
    )?;
    observe_write(options.host, options.path, &answer);
    Ok(Write {
        path: answer.path,
        sha256: answer.sha256,
        bytes: answer.bytes,
    })
}

pub fn patch(
    client: &Client,
    host: &str,
    path: &str,
    edits: Vec<Edit>,
    if_hash: Option<String>,
    max_bytes: usize,
    timeout: Option<Duration>,
) -> Result<Write, Error> {
    crate::policy::check_file(host, "fs.patch", path)?;
    super::super::backend::validate_remote_path(path).map_err(validation)?;
    if edits.is_empty() {
        return Err(Error::new("CONFIG_INVALID", "patch document has no edits"));
    }
    let expected = edit_hash(host, path, if_hash.as_deref(), false)?;
    let answer: WriteResult = helper(
        client,
        host,
        &Request::Patch {
            path,
            edits,
            if_hash: &expected,
            max_bytes,
        },
        timeout.unwrap_or(HELPER_TIMEOUT),
        max_bytes,
    )?;
    observe_write(host, path, &answer);
    Ok(Write {
        path: answer.path,
        sha256: answer.sha256,
        bytes: answer.bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octal_modes_are_the_only_permissions_that_travel() {
        assert!(is_octal_mode("0644"));
        assert!(is_octal_mode("755"));
        assert!(is_octal_mode("0000"));
        assert!(is_octal_mode("7777"));
        assert!(!is_octal_mode("abc"));
        assert!(!is_octal_mode("08"));
        assert!(!is_octal_mode("07555"));
        assert!(!is_octal_mode(""));
    }
}
