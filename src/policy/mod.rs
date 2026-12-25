//! Local request guard. Paths are compared lexically on the client.
mod parse;

use crate::domain::Recovery;
use crate::remote::Error;
use std::io::{ErrorKind, Read};
use std::path::PathBuf;

#[derive(Default)]
struct Policy {
    defaults: Rule,
    hosts: Vec<(String, Rule)>,
}

#[derive(Default)]
pub(crate) struct Rule {
    read_only: bool,
    allow_paths: Option<Vec<String>>,
    deny_paths: Vec<String>,
    deny_commands: Vec<String>,
}

const MAX_POLICY_BYTES: u64 = 1024 * 1024;

fn location() -> Option<(PathBuf, bool)> {
    let env = |key| {
        std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(path) = env("RHOST_POLICY") {
        return Some((path, true));
    }
    let base =
        env("XDG_CONFIG_HOME").or_else(|| crate::config::home_dir().map(|p| p.join(".config")));
    base.map(|p| (p.join("rhost/policy.toml"), false))
}

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::new("CONFIG_INVALID", format!("local policy: {reason}"))
        .with_recovery(Recovery::invalid())
}

fn denied(reason: &str) -> Error {
    Error::new("POLICY_DENIED", reason).with_recovery(Recovery::policy_denied())
}

pub(crate) fn for_host(host: &str) -> Result<Rule, Error> {
    let Some((path, explicit)) = location() else {
        return Ok(Rule::default());
    };
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if !explicit && error.kind() == ErrorKind::NotFound => {
            return Ok(Rule::default());
        }
        Err(error) => return Err(invalid(error)),
    };
    if !metadata.is_file() {
        return Err(invalid("expected a regular policy file"));
    }
    let file = std::fs::File::open(path).map_err(invalid)?;
    let mut source = String::new();
    file.take(MAX_POLICY_BYTES + 1)
        .read_to_string(&mut source)
        .map_err(invalid)?;
    if source.len() as u64 > MAX_POLICY_BYTES {
        return Err(invalid("policy file exceeds 1 MiB"));
    }
    let policy = parse::parse(&source).map_err(invalid)?;
    Ok(policy.for_host(host))
}

impl Policy {
    fn for_host(self, host: &str) -> Rule {
        let mut combined = self.defaults;
        // Globs are merged in file order, then an exact match takes precedence
        // for allow_paths. All matching deny rules remain in force.
        let (exact, globs): (Vec<_>, Vec<_>) =
            self.hosts.into_iter().partition(|(name, _)| name == host);
        for (pattern, rule) in globs.into_iter().chain(exact) {
            if pattern == host || pattern.contains('*') && glob(&pattern, host) {
                combined.read_only |= rule.read_only;
                if rule.allow_paths.is_some() {
                    combined.allow_paths = rule.allow_paths;
                }
                combined.deny_paths.extend(rule.deny_paths);
                combined.deny_commands.extend(rule.deny_commands);
            }
        }
        combined
    }
}

pub(crate) fn check_exec(host: &str, cwd: Option<&str>, command: &str) -> Result<(), Error> {
    let policy = for_host(host)?;
    policy.check_operation("exec")?;
    policy.check_path(cwd.unwrap_or("~"))?;
    policy.check_command(command)
}

pub(crate) fn check_file(host: &str, operation: &str, path: &str) -> Result<(), Error> {
    let policy = for_host(host)?;
    policy.check_operation(operation)?;
    policy.check_path(path)
}

impl Rule {
    pub(crate) fn check_operation(&self, operation: &str) -> Result<(), Error> {
        if self.read_only
            && matches!(
                operation,
                "exec"
                    | "run.start"
                    | "run.matrix"
                    | "device.push"
                    | "run.signal"
                    | "run.apply"
                    | "run.discard"
                    | "run.prune"
                    | "fs.write"
                    | "fs.patch"
                    | "fs.put"
                    | "fs.sync"
                    | "fs.changeset.apply"
                    | "fs.changeset.recover"
                    | "fs.changeset.prune"
                    | "session.create"
                    | "session.exec"
                    | "session.send"
                    | "session.recover"
                    | "session.close"
                    | "state.prune"
            )
        {
            return Err(denied("operation blocked by local read-only policy"));
        }
        Ok(())
    }

    pub(crate) fn has_path_rules(&self) -> bool {
        self.allow_paths.is_some() || !self.deny_paths.is_empty()
    }

    pub(crate) fn check_path(&self, path: &str) -> Result<(), Error> {
        if self.allow_paths.is_none() && self.deny_paths.is_empty() {
            return Ok(());
        }
        let path = normalize(path);
        let matches = |prefix: &String| {
            let prefix = normalize(prefix);
            path.starts_with(&prefix) && path.get(prefix.len()).is_none_or(|part| *part != "..")
        };
        if self.deny_paths.iter().any(matches)
            || self
                .allow_paths
                .as_ref()
                .is_some_and(|rules| !rules.iter().any(matches))
        {
            return Err(denied("remote path blocked by local policy"));
        }
        Ok(())
    }

    pub(crate) fn check_subtree(
        &self,
        cwd: &str,
        lexical: &str,
        home: &str,
        filter: &str,
    ) -> Result<(), Error> {
        // A lexical alias (including a symlink) cannot silently change policy roots.
        let mut root = normalize(cwd);
        if !cwd.starts_with('/') || lexical.is_empty() || diff_path(lexical, home)? != root {
            return Err(denied("cannot reconcile Run working directories"));
        }
        root.extend(filter.split('/').filter(|part| !part.is_empty()));
        for deny in &self.deny_paths {
            let prefix = diff_path(deny, home)?;
            if root.starts_with(&prefix) || prefix.starts_with(&root) {
                return Err(denied("remote subtree intersects a denied path"));
            }
        }
        if let Some(rules) = &self.allow_paths {
            for allow in rules {
                if root.starts_with(&diff_path(allow, home)?) {
                    return Ok(());
                }
            }
            return Err(denied("remote subtree outside allowed paths"));
        }
        Ok(())
    }

    pub(crate) fn check_command(&self, command: &str) -> Result<(), Error> {
        if self.deny_commands.iter().any(|pattern| {
            if pattern.contains('*') {
                glob(pattern, command)
            } else {
                command.contains(pattern)
            }
        }) {
            return Err(denied("command blocked by local policy"));
        }
        Ok(())
    }
}

fn diff_path<'a>(path: &'a str, home: &'a str) -> Result<Vec<&'a str>, Error> {
    let parts = normalize(path);
    match parts.as_slice() {
        ["/", ..] => Ok(parts),
        ["~", rest @ ..] if home.starts_with('/') && !rest.starts_with(&[".."]) => {
            let mut absolute = normalize(home);
            absolute.extend_from_slice(rest);
            Ok(absolute)
        }
        _ => Err(denied("cannot resolve remote path for diff policy")),
    }
}

fn normalize(path: &str) -> Vec<&str> {
    let (root, rest) = if let Some(rest) = path.strip_prefix('/') {
        ("/", rest)
    } else if path.starts_with('~') {
        path.split_once('/').unwrap_or((path, ""))
    } else {
        ("~", path)
    };
    let mut parts = vec![root];
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.len() > 1 && parts.last() != Some(&"..") => {
                parts.pop();
            }
            ".." if root == "/" => {}
            _ => parts.push(part),
        }
    }
    parts
}

fn glob(pattern: &str, text: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(first) else {
        return false;
    };
    let Some((middle, last)) = rest.rsplit_once('*') else {
        return text.ends_with(rest);
    };
    let Some(body) = text.strip_suffix(last) else {
        return false;
    };
    text = body;
    for part in middle.split('*').filter(|part| !part.is_empty()) {
        let Some((_, after)) = text.split_once(part) else {
            return false;
        };
        text = after;
    }
    true
}
