//! The whole-argv parser and the subcommand inventory.
//!
//! The root owns only the flags it can interpret before it knows the
//! subcommand: `--json`, `--version`, `--help`. Everything else is handed to a
//! capability's parser unchanged, in the original order, so a flag written
//! before the command works exactly as one written after it.

use super::Command;
use super::commands;
use crate::cli::{Help, ParsedCommand, Rejection, Scope, find_command, parse, wants_json};
pub(super) const MCP_FLAGS: &[crate::cli::FlagSpec] = &[
    crate::cli::FlagSpec::long("help", "Show MCP stdio help"),
    crate::cli::FlagSpec::value("profile", true, "Expose core, admin, or full tools"),
    crate::cli::FlagSpec::long("with-output-schema", "Include compact MCP result schemas"),
    crate::cli::FlagSpec::value("tools", true, "Retired flag"),
];

/// Parses a whole argv. `--json` is recognised before anything can fail, because
/// a parse failure has to be delivered in the form the caller asked for.
pub fn parse_invocation(argv: &[String]) -> super::Invocation {
    let routing_flags = super::usage::routing_flags();
    let json = wants_json(argv, &routing_flags);
    let Some(at) = find_command(argv, &routing_flags) else {
        return super::Invocation {
            command: root(argv, json),
            json,
        };
    };
    let group = match argv.get(at) {
        Some(token) => token.clone(),
        None => {
            return super::Invocation {
                command: Command::Usage(Rejection::new(Scope::Root, "rhost needs a subcommand")),
                json,
            };
        }
    };
    // The subcommand parses everything except its own name, in the original
    // order, so a flag written before the command works exactly as one written
    // after it.
    let rest: Vec<String> = argv
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != at)
        .map(|(_, token)| token.clone())
        .collect();
    let command = match group.as_str() {
        "mcp" => match parse(&rest, MCP_FLAGS) {
            _ if rest
                .iter()
                .take_while(|flag| *flag != "--")
                .any(|flag| flag == "--tools" || flag.starts_with("--tools=")) =>
            {
                Command::Usage(Rejection::new(
                    Scope::Root,
                    "--tools is retired; use --profile core|admin|full",
                ))
            }
            Ok(p) if p.operands.is_empty() && !json => {
                match crate::mcp::Profile::parse(p.value("profile").unwrap_or("core")) {
                    Ok(profile) => Command::Mcp {
                        help: p.bool_flag("help"),
                        profile,
                        with_output_schema: p.bool_flag("with-output-schema"),
                    },
                    Err(e) => Command::Usage(Rejection::new(Scope::Root, e)),
                }
            }
            _ => Command::Usage(Rejection::new(
                Scope::Root,
                "rhost mcp accepts --help, --profile and --with-output-schema; MCP messages use stdin/stdout",
            )),
        },
        "observe" | "wait" => {
            let (input, help, help_text) = crate::connection::boot_document(&group, &rest);
            Command::Request(crate::runs::Invocation {
                input: input.map(crate::runs::command::Input::Document),
                json,
                help,
                help_text,
                stream: false,
            })
        }
        "request" | "run" | "helper" => Command::Request(crate::runs::parse(&group, &rest, json)),
        "push" | "pull" => Command::Request(crate::device::command::parse(&group, &rest, json)),
        "exec" => wrap(crate::exec::command(&rest, json)),
        "doctor" => wrap(crate::doctor::command(&rest, json)),
        "brief" => wrap(crate::brief::command::command(&rest, json)),
        "hosts" => wrap(crate::hosts::command(&rest, json)),
        "version" => commands::version_command(&rest, json),
        "connection" => wrap(crate::connection::command(&rest, json)),
        "session" => wrap(crate::session::command(&rest, json)),
        "tunnel" => wrap(crate::tunnel::command(&rest, json)),
        "fs" => wrap(crate::files::command(&rest, json)),
        "audit" => wrap(crate::audit::command(&rest, json)),
        other => Command::Usage(Rejection::new(
            Scope::Root,
            format!("unknown command {other} for \"rhost\""),
        )),
    };
    super::Invocation { command, json }
}

/// The root flags on their own: no subcommand, so this either explains itself,
/// prints the version, or refuses.
fn root(argv: &[String], json: bool) -> Command {
    match parse(argv, crate::cli::ROOT_FLAGS_ALL) {
        Err(message) => Command::Usage(Rejection::new(Scope::Root, message)),
        Ok(parsed) if parsed.bool_flag("version") => Command::Version,
        Ok(parsed) if parsed.bool_flag("help") || !json && parsed.operands.is_empty() => {
            if json {
                match ParsedCommand::<()>::help_or_error(Scope::Root, Help::Root, json) {
                    ParsedCommand::Reject(rejection) => Command::Usage(rejection),
                    ParsedCommand::Help(help) => Command::Help(help),
                    _ => unreachable!("help_or_error only returns Help or Reject"),
                }
            } else {
                Command::Help(Help::Root)
            }
        }
        Ok(_) => Command::Usage(Rejection::new(Scope::Root, "rhost needs a subcommand")),
    }
}

/// Lifts a capability's parse result into one dispatch command, preserving the
/// help/refusal distinction the capability reported.
fn wrap<T>(parsed: ParsedCommand<T>) -> Command
where
    T: Into<Command>,
{
    match parsed {
        ParsedCommand::Run(value) => value.into(),
        ParsedCommand::Help(help) => Command::Help(help),
        ParsedCommand::HelpLeaf(scope, leaf) => Command::HelpLeaf(scope, leaf),
        ParsedCommand::Reject(rejection) => Command::Usage(rejection),
        ParsedCommand::Refused { operation, message } => Command::Refused { operation, message },
    }
}
