//! Translate push and pull flags into their closed structured requests.
use crate::{
    cli::{self, FlagSpec, JSON},
    runs::command::{Input, Invocation},
};
use serde_json::json;

pub(crate) const FLAGS: &[FlagSpec] = &[
    JSON,
    FlagSpec::value("name", true, "Publish to a named remote tree"),
    FlagSpec::value("exclude", false, "Exclude a working tree pattern"),
    FlagSpec::long("no-gitignore", "Include ignored working files"),
    FlagSpec::long("dry-run", "Report the transfer without publishing it"),
    FlagSpec::long("delete", "Remove extra files within the destination"),
    FlagSpec::long("checksum", "Use rsync checksums"),
    FlagSpec::value("timeout", true, "Local transfer timeout"),
    FlagSpec::value("at", true, "Anchor to a pushed tree"),
    FlagSpec::value("run", true, "Anchor to a recoverable Run"),
    FlagSpec::value("generation", true, "Run namespace generation"),
];

pub(crate) fn parse(operation: &str, argv: &[String], json: bool) -> Invocation {
    let parsed = cli::parse(argv, FLAGS);
    let help = parsed.as_ref().is_ok_and(|p| p.bool_flag("help"));
    let push = operation == "push";
    let help_text = if push {
        "Usage: rhost push <local_dir> <host> [--name <project>] [--exclude <pattern>]... [--no-gitignore] [--delete] [--dry-run] [--checksum] [--timeout <dur>] [--json]\n"
    } else {
        "Usage: rhost pull <host> <remote_rel_path> <local_dst> (--at <tree> | --run <run_id> [--generation <gen>]) [--dry-run] [--delete] [--checksum] [--timeout <dur>] [--json]\n"
    }.to_owned();
    let input = (|| {
        let p = parsed?;
        if help || p.operands.len() != if push { 2 } else { 3 } {
            return Err(help_text.trim().to_owned());
        }
        let disallowed: &[&str] = if push {
            &["at", "run", "generation"]
        } else {
            &["name", "exclude", "no-gitignore"]
        };
        if let Some(flag) = disallowed.iter().find(|f| p.occurrences(f) > 0) {
            return Err(format!("--{flag} is not valid for {operation}"));
        }
        let mut params = json!({
            "dry_run":p.bool_flag("dry-run"),"delete":p.bool_flag("delete"),"checksum":p.bool_flag("checksum")
        });
        if let Some(timeout) = p.value("timeout") {
            params["timeout_ms"] = crate::runs::command::milliseconds(Some(timeout))?.into();
        }
        let host = if push {
            params["local_path"] = p.operands[0].clone().into();
            params["respect_gitignore"] = (!p.bool_flag("no-gitignore")).into();
            params["excludes"] = json!(p.all("exclude"));
            if let Some(name) = p.value("name") {
                params["name"] = name.into();
            }
            &p.operands[1]
        } else {
            params["remote_rel_path"] = p.operands[1].clone().into();
            params["local_path"] = p.operands[2].clone().into();
            for (flag, key) in [
                ("at", "tree"),
                ("run", "run_id"),
                ("generation", "generation"),
            ] {
                if let Some(value) = p.value(flag) {
                    params[key] = value.into();
                }
            }
            &p.operands[0]
        };
        Ok(Input::Document(json!({"schema_version":crate::SCHEMA_VERSION,"operation":format!("device.{operation}"),"host":host,"params":params}).to_string()))
    })();
    Invocation {
        input,
        json,
        stream: false,
        help,
        help_text,
    }
}
