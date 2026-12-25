//! `connection` grammar: `status` and `reset` each take exactly one host.

use super::Connection;
use crate::cli::{Help, PLAIN_FLAGS, ParsedCommand, Scope, parse};

pub fn command(argv: &[String], json: bool) -> ParsedCommand<Connection> {
    let parsed = match parse(argv, PLAIN_FLAGS) {
        Ok(parsed) => parsed,
        Err(message) => return ParsedCommand::usage(Scope::Connection, message),
    };
    let Some(leaf) = parsed.operand(0).map(str::to_string) else {
        return if parsed.bool_flag("help") {
            ParsedCommand::help_or_error(Scope::Connection, Help::Group(Scope::Connection), json)
        } else {
            ParsedCommand::usage(Scope::Connection, "rhost connection needs a subcommand")
        };
    };
    if parsed.bool_flag("help") {
        if json {
            return ParsedCommand::help_or_error(
                Scope::Connection,
                Help::Group(Scope::Connection),
                json,
            );
        }
        return ParsedCommand::HelpLeaf(Scope::Connection, leaf);
    }
    let build: fn(String) -> Connection = match leaf.as_str() {
        "status" => |host| Connection::Status { host },
        "reset" => |host| Connection::Reset { host },
        other => {
            return ParsedCommand::usage(
                Scope::Root,
                format!("unknown command {other} for \"rhost connection\""),
            );
        }
    };
    if parsed.operands.len() != 2 {
        return ParsedCommand::usage(
            Scope::Root,
            format!(
                "rhost connection {leaf} accepts 1 arg(s), received {}",
                parsed.operands.len().saturating_sub(1)
            ),
        );
    }
    match parsed.operand(1) {
        Some(host) => ParsedCommand::Run(build(host.to_string())),
        None => ParsedCommand::usage(
            Scope::Root,
            format!("rhost connection {leaf} requires <host>"),
        ),
    }
}

use crate::cli::{FlagSpec, JSON};
pub(crate) const BOOT_FLAGS: &[FlagSpec] = &[
    JSON,
    FlagSpec::value("timeout", true, "local observation budget"),
    FlagSpec::value("after-boot", true, "boot_id from observe"),
    FlagSpec::value(
        "expect-host-key",
        true,
        "require this OpenSSH SHA256 fingerprint",
    ),
    FlagSpec::value("until", true, "ssh, shell (default), or helper"),
];

pub(crate) fn boot_document(
    group: &str,
    argv: &[String],
) -> (Result<String, String>, bool, String) {
    let flags = if group == "observe" {
        &BOOT_FLAGS[..2]
    } else {
        BOOT_FLAGS
    };
    let mut usage = format!("rhost {group} <host> [flags]\n");
    for flag in flags {
        usage.push_str(&format!("  --{:<18} {}\n", flag.name, flag.help));
    }
    let mut help = false;
    let document = (|| {
        let p = parse(argv, flags)?;
        help = p.bool_flag("help");
        if help || p.dash || p.operands.len() != 1 {
            return Err(format!("{group} needs one host"));
        }
        let mut params = serde_json::json!({});
        for name in ["after-boot", "expect-host-key", "until"] {
            if let Some(value) = p.value(name) {
                params[name.replace('-', "_")] = value.into();
            }
        }
        if group == "wait" && p.value("after-boot").is_none() {
            return Err("wait needs --after-boot".into());
        }
        if let Some(raw) = p.value("timeout") {
            let ns = crate::cli::parse_duration(raw)
                .filter(|n| *n > 0)
                .ok_or("invalid timeout")?;
            params["timeout_ms"] = (ns as u64).div_ceil(1_000_000).into();
        }
        Ok(serde_json::json!({"schema_version":crate::SCHEMA_VERSION,"operation":format!("connection.{group}"),"host":p.operand(0),"params":params}).to_string())
    })();
    (document, help, usage)
}
