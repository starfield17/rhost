//! The `fs` capability surface: the parsed request type and the names callers
//! use. Kept apart from the grammar so a neighbor imports `files::Fs`, not the
//! parser's internals.

/// Every file operation the parser can hand to the runner.
pub enum Fs {
    Native {
        host: String,
        operation: String,
        from: String,
        if_boot_id: Option<String>,
        /// `fs.find`/`fs.search` merge the built-in directory policy unless
        /// `--no-default-excludes` turned it off.
        default_excludes: Option<bool>,
    },
    Put {
        host: String,
        local: String,
        remote: String,
        timeout_nanos: i64,
        resume: bool,
        checksum: bool,
        parents: bool,
    },
    Get {
        host: String,
        remote: String,
        local: String,
        timeout_nanos: i64,
        resume: bool,
        checksum: bool,
    },
    /// `sync` pushes and `mirror` pulls; the direction is part of the operation
    /// name, never a flag a caller could get backwards.
    Sync {
        mirror: bool,
        host: String,
        source: String,
        destination: String,
        timeout_nanos: i64,
        delete: bool,
        dry_run: bool,
        checksum: bool,
        excludes: Vec<String>,
    },
    Batch {
        host: String,
        manifest: String,
        timeout_nanos: i64,
    },
    Read {
        offset_bytes: Option<u64>,
        if_hash: Option<String>,
        host: String,
        path: String,
        /// Supplied only when the caller named a line window; image and auto
        /// reads must not invent one.
        start: Option<u64>,
        lines: Option<u64>,
        /// `text` (default), `auto`, or `image`.
        format: String,
        max_bytes: Option<usize>,
        timeout_nanos: i64,
    },
    Write {
        host: String,
        path: String,
        /// `-` means stdin, read before anything is sent.
        from: String,
        if_hash: Option<String>,
        create: bool,
        parents: bool,
        mode: Option<String>,
        timeout_nanos: i64,
    },
    Patch {
        host: String,
        path: String,
        patch: String,
        if_hash: Option<String>,
        timeout_nanos: i64,
    },
}
