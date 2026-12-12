//! `session` grammar: the flag tables, the per-leaf budgets and the mapping from
//! argv to one [`Session`].

use crate::cli::{
    CommandText, FlagSpec, Help, JSON, PLAIN_FLAGS, Parsed, ParsedCommand, Scope, parse,
    parse_duration,
};
use crate::session;
use std::time::Duration;

/// Every session operation the parser can hand to [`run`].
pub enum Session {
    Create {
        host: String,
        name: String,
        cwd: String,
        shell: String,
        timeout_nanos: i64,
    },
    List {
        host: String,
        timeout_nanos: i64,
    },
    Exec {
        max_bytes: usize,
        host: String,
        session: String,
        program: CommandText,
        timeout_nanos: i64,
    },
    Send {
        host: String,
        session: String,
        data: Option<String>,
        key: Option<String>,
        enter: bool,
        guard: session::Guard,
    },
    Read {
        until: Option<u64>,
        contains: Option<String>,
        host: String,
        session: String,
        mode: session::ReadMode,
        offset: Option<session::ReadOffset>,
        max_bytes: usize,
        timeout_nanos: i64,
    },
    Recover {
        host: String,
        session: String,
        timeout_nanos: i64,
    },
    Close {
        host: String,
        session: String,
    },
}

static CREATE_FLAGS: &[FlagSpec] = &[
    JSON,
    FlagSpec::value("name", false, "session name; empty allocates one"),
    FlagSpec::value(
        "cwd",
        false,
        "remote working directory; resolved to an absolute path",
    ),
    FlagSpec::value("shell", false, "managed pane shell (bash only)"),
    FlagSpec::value(
        "timeout",
        false,
        "operation deadline; 0 uses the 60-second default",
    ),
];
static LIST_FLAGS: &[FlagSpec] = &[
    JSON,
    FlagSpec::value(
        "timeout",
        false,
        "operation deadline; 0 uses the 30-second default",
    ),
];
static EXEC_FLAGS: &[FlagSpec] = &[
    FlagSpec::value(
        "max-bytes",
        false,
        "exec output bytes; default 4096, max 2097152",
    ),
    JSON,
    FlagSpec::value("command", true, "shell program to run in the session"),
    FlagSpec::value("command-file", true, "read the program from a local file"),
    FlagSpec::value(
        "timeout",
        false,
        "execution deadline; 0 uses the 60-second default",
    ),
];
static SEND_FLAGS: &[FlagSpec] = &[
    JSON,
    FlagSpec::value("data", false, "text to paste into the session"),
    FlagSpec::value("key", false, "control key to send, e.g. C-c"),
    FlagSpec::long("enter", "press Enter after the data"),
    FlagSpec::value(
        "if-cursor",
        true,
        "require the returned pane_id:next cursor",
    ),
    FlagSpec::value("if-screen", true, "require the returned screen digest"),
    FlagSpec::value(
        "if-tail-contains",
        true,
        "require literal text in the last 4096 bytes",
    ),
];
static READ_FLAGS: &[FlagSpec] = &[
    FlagSpec::value(
        "contains",
        true,
        "wait for literal text in the bounded raw tail",
    ),
    FlagSpec::value("until", false, "exclusive source-byte end"),
    JSON,
    FlagSpec::value(
        "mode",
        false,
        "raw byte log (default) or the rendered screen",
    ),
    FlagSpec::value(
        "since",
        false,
        "byte offset or 'last' to resume from the caller cursor",
    ),
    FlagSpec::value(
        "tail",
        false,
        "read at most the last N bytes of available output",
    ),
    FlagSpec::value(
        "max-bytes",
        false,
        "raw bytes per page; default 4096 (raw) or 65536 (screen)",
    ),
    FlagSpec::value(
        "timeout",
        false,
        "operation deadline; 0 uses the 30-second default",
    ),
];
static RECOVER_FLAGS: &[FlagSpec] = &[
    JSON,
    FlagSpec::value(
        "timeout",
        false,
        "operation deadline; 0 uses the 30-second default",
    ),
];

/// The flags the group knows so a leaf can be found, exactly as for `fs`: a flag
/// belonging to a sibling leaf is then refused by that leaf's own table. The help
/// text is unused here — this table only locates the leaf.
static ANY_FLAGS: &[FlagSpec] = &[
    JSON,
    FlagSpec::value("name", false, ""),
    FlagSpec::value("cwd", false, ""),
    FlagSpec::value("shell", false, ""),
    FlagSpec::value("command", false, ""),
    FlagSpec::value("command-file", false, ""),
    FlagSpec::value("data", false, ""),
    FlagSpec::value("key", false, ""),
    FlagSpec::value("mode", false, ""),
    FlagSpec::value("since", false, ""),
    FlagSpec::value("tail", false, ""),
    FlagSpec::value("max-bytes", false, ""),
    FlagSpec::value("timeout", false, ""),
    FlagSpec::long("enter", ""),
    FlagSpec::value("if-cursor", true, ""),
    FlagSpec::value("if-screen", true, ""),
    FlagSpec::value("if-tail-contains", true, ""),
    FlagSpec::value("contains", true, ""),
    FlagSpec::value("until", true, ""),
];

/// Each operation's own budget. A create waits for a shell to come up, while a
/// list or a close is one short round trip; a caller who says nothing gets the
/// reference's default rather than "no deadline at all".
use super::application::{
    CREATE_TIMEOUT, EXEC_TIMEOUT, LIST_TIMEOUT, READ_TIMEOUT, RECOVER_TIMEOUT,
};

pub fn command(argv: &[String], json: bool) -> ParsedCommand<Session> {
    let scanned = match parse(argv, ANY_FLAGS) {
        Ok(parsed) => parsed,
        Err(message) => return ParsedCommand::usage(Scope::Session, message),
    };
    let leaf = scanned.operand(0).map(str::to_string);
    if scanned.bool_flag("help") {
        if json {
            return ParsedCommand::help_or_error(Scope::Session, Help::Group(Scope::Session), json);
        }
        return match &leaf {
            Some(leaf) => ParsedCommand::HelpLeaf(Scope::Session, leaf.clone()),
            None => ParsedCommand::Help(Help::Group(Scope::Session)),
        };
    }
    let Some(leaf) = leaf else {
        return ParsedCommand::usage(
            Scope::Session,
            "rhost session needs a subcommand".to_string(),
        );
    };
    let parsed = match parse(argv, leaf_flags(&leaf)) {
        Ok(parsed) => parsed,
        Err(message) => return ParsedCommand::usage(Scope::Session, message),
    };
    let operands = &parsed.operands[1.min(parsed.operands.len())..];
    let value = |name: &str| parsed.value(name).map(str::to_string);
    let exact = |count: usize, names: &str| -> Result<(), String> {
        if operands.len() == count {
            return Ok(());
        }
        Err(format!(
            "rhost session {leaf} accepts {count} arg(s) {names}, received {}",
            operands.len()
        ))
    };
    match leaf.as_str() {
        "create" => {
            if let Err(message) = exact(1, "<host>") {
                return ParsedCommand::usage(Scope::Session, message);
            }
            let shell = value("shell").unwrap_or_else(|| session::DEFAULT_SHELL.to_string());
            ParsedCommand::Run(Session::Create {
                host: operands[0].clone(),
                name: value("name").unwrap_or_default(),
                cwd: value("cwd").unwrap_or_default(),
                shell,
                timeout_nanos: match timeout(&parsed, CREATE_TIMEOUT) {
                    Ok(nanos) => nanos,
                    Err(message) => return ParsedCommand::usage(Scope::Session, message),
                },
            })
        }
        "list" => {
            if let Err(message) = exact(1, "<host>") {
                return ParsedCommand::usage(Scope::Session, message);
            }
            ParsedCommand::Run(Session::List {
                host: operands[0].clone(),
                timeout_nanos: match timeout(&parsed, LIST_TIMEOUT) {
                    Ok(nanos) => nanos,
                    Err(message) => return ParsedCommand::usage(Scope::Session, message),
                },
            })
        }
        "exec" => {
            if let Err(message) = exact(2, "<host> <session>") {
                return ParsedCommand::usage(Scope::Session, message);
            }
            if parsed.dash {
                return ParsedCommand::usage(
                    Scope::Session,
                    "rhost session exec does not accept a command after --; use --command or --command-file"
                        .to_string(),
                );
            }
            let inline = parsed.occurrences("command") > 0;
            let file = parsed.occurrences("command-file") > 0;
            if inline == file {
                return ParsedCommand::usage(
                    Scope::Session,
                    "rhost session exec requires exactly one of --command or --command-file",
                );
            }
            if inline && parsed.value("command") == Some("") {
                return ParsedCommand::usage(Scope::Session, "--command must not be empty");
            }
            if file && matches!(parsed.value("command-file"), Some("") | Some("-")) {
                return ParsedCommand::usage(
                    Scope::Session,
                    "--command-file requires a local file path, not stdin",
                );
            }
            let program = if inline {
                CommandText::Inline(parsed.value("command").unwrap_or_default().to_string())
            } else {
                CommandText::File(parsed.value("command-file").unwrap_or_default().to_string())
            };
            let max_bytes = match parsed
                .value("max-bytes")
                .map(str::parse::<usize>)
                .transpose()
            {
                Ok(n) => n.unwrap_or(4096),
                Err(_) => return ParsedCommand::usage(Scope::Session, "invalid output budget"),
            };
            if !(4..=session::EXEC_OUTPUT_LIMIT).contains(&max_bytes) {
                return ParsedCommand::usage(Scope::Session, "invalid output budget");
            }
            ParsedCommand::Run(Session::Exec {
                max_bytes,
                host: operands[0].clone(),
                session: operands[1].clone(),
                program,
                timeout_nanos: match timeout(&parsed, EXEC_TIMEOUT) {
                    Ok(nanos) => nanos,
                    Err(message) => return ParsedCommand::usage(Scope::Session, message),
                },
            })
        }
        "send" => {
            if let Err(message) = exact(2, "<host> <session>") {
                return ParsedCommand::usage(Scope::Session, message);
            }
            ParsedCommand::Run(Session::Send {
                host: operands[0].clone(),
                session: operands[1].clone(),
                data: value("data"),
                key: value("key"),
                enter: parsed.bool_flag("enter"),
                guard: session::Guard {
                    cursor: value("if-cursor"),
                    screen: value("if-screen"),
                    tail: value("if-tail-contains"),
                },
            })
        }
        "read" => {
            if let Err(message) = exact(2, "<host> <session>") {
                return ParsedCommand::usage(Scope::Session, message);
            }
            let mode = match value("mode").as_deref() {
                None | Some("raw") => session::ReadMode::Raw,
                Some("screen") => session::ReadMode::Screen,
                Some(other) => {
                    return ParsedCommand::usage(
                        Scope::Session,
                        format!("--mode must be raw or screen, not {other:?}"),
                    );
                }
            };
            let since_raw = value("since");
            let tail_raw = value("tail");
            let offset = match (since_raw, tail_raw) {
                (Some(_), Some(_)) => {
                    return ParsedCommand::usage(
                        Scope::Session,
                        "--since and --tail are mutually exclusive",
                    );
                }
                (Some(raw), None) if raw == "last" => Some(session::ReadOffset::Last),
                (Some(raw), None) => match raw.parse::<u64>() {
                    Ok(value) => Some(session::ReadOffset::Since(value)),
                    Err(_) => {
                        return ParsedCommand::usage(
                            Scope::Session,
                            format!(
                                "--since must be a byte offset, not {raw:?}. Use last to resume."
                            ),
                        );
                    }
                },
                (None, Some(raw)) => match raw.parse::<u64>() {
                    Ok(value) => Some(session::ReadOffset::Tail(value)),
                    Err(_) => {
                        return ParsedCommand::usage(
                            Scope::Session,
                            format!("--tail must be a byte count, not {raw:?}"),
                        );
                    }
                },
                (None, None) => None,
            };
            let (default_max, limit) = match mode {
                session::ReadMode::Raw => (4096, session::MAX_READ_BYTES),
                session::ReadMode::Screen => (
                    session::DEFAULT_SCREEN_READ_BYTES,
                    session::MAX_SCREEN_READ_BYTES,
                ),
            };
            let max_bytes = match parsed.value("max-bytes") {
                None => default_max,
                Some(raw) => match raw.parse::<usize>() {
                    Ok(value) if (4..=limit).contains(&value) => value,
                    _ => {
                        return ParsedCommand::usage(
                            Scope::Session,
                            format!("--max-bytes must be between 4 and {limit}"),
                        );
                    }
                },
            };
            let until = match parsed.value("until").map(str::parse::<u64>).transpose() {
                Ok(v) => v,
                Err(_) => return ParsedCommand::usage(Scope::Session, "invalid output end"),
            };
            ParsedCommand::Run(Session::Read {
                contains: value("contains"),
                until,
                host: operands[0].clone(),
                session: operands[1].clone(),
                mode,
                offset,
                max_bytes,
                timeout_nanos: match timeout(&parsed, READ_TIMEOUT) {
                    Ok(nanos) => nanos,
                    Err(message) => return ParsedCommand::usage(Scope::Session, message),
                },
            })
        }
        "recover" => {
            if let Err(message) = exact(2, "<host> <session>") {
                return ParsedCommand::usage(Scope::Session, message);
            }
            ParsedCommand::Run(Session::Recover {
                host: operands[0].clone(),
                session: operands[1].clone(),
                timeout_nanos: match timeout(&parsed, RECOVER_TIMEOUT) {
                    Ok(nanos) => nanos,
                    Err(message) => return ParsedCommand::usage(Scope::Session, message),
                },
            })
        }
        "close" => {
            if let Err(message) = exact(2, "<host> <session>") {
                return ParsedCommand::usage(Scope::Session, message);
            }
            ParsedCommand::Run(Session::Close {
                host: operands[0].clone(),
                session: operands[1].clone(),
            })
        }
        // Attaching needs a terminal, so there is no envelope it could honestly
        // carry; v2 reports it as a usage error under its real operation name.
        "attach" => {
            if let Err(message) = exact(2, "<host> <session>") {
                return ParsedCommand::usage(Scope::Session, message);
            }
            ParsedCommand::Refused {
                operation: "session.attach",
                message: "session attach is interactive and is not implemented by this build"
                    .to_string(),
            }
        }
        other => ParsedCommand::usage(
            Scope::Session,
            format!("unknown command {other} for \"rhost session\""),
        ),
    }
}

/// The flags each leaf accepts, so its `--help` page and its parse read one table.
pub fn leaf_flags(leaf: &str) -> &'static [FlagSpec] {
    match leaf {
        "create" => CREATE_FLAGS,
        "list" => LIST_FLAGS,
        "exec" => EXEC_FLAGS,
        "send" => SEND_FLAGS,
        "read" => READ_FLAGS,
        "recover" => RECOVER_FLAGS,
        // `close` and `attach` take operands only.
        _ => PLAIN_FLAGS,
    }
}

/// `0` means the operation's own default, and a negative budget is a
/// configuration error rather than an instant deadline.
fn timeout(parsed: &Parsed, default: Duration) -> Result<i64, String> {
    match parsed.value("timeout") {
        None => Ok(i64::try_from(default.as_nanos()).unwrap_or(i64::MAX)),
        Some(raw) => match parse_duration(raw) {
            Some(nanos) if nanos >= 0 => Ok(if nanos == 0 {
                i64::try_from(default.as_nanos()).unwrap_or(i64::MAX)
            } else {
                nanos
            }),
            _ => Err(format!("invalid duration for --timeout: {raw}")),
        },
    }
}

pub(super) fn budget(nanos: i64) -> Duration {
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(0))
}
