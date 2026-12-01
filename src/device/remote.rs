use super::{Budget, host, invalid, transfer_error};
use crate::{
    domain::{Recovery, TreeHash, TreeName},
    remote::{Error, pre_execution},
    shell::quote,
    transport::{Client, Recorder, Run, Spec, StdinSource, Stream, Streams},
};
use serde::{Deserialize, Serialize};
use std::{io, time::Instant};

const BASE: &str = r#"base=${XDG_STATE_HOME:-$HOME/.local/state}/rhost/trees
case "$base" in /*) ;; *) exit 43;; esac"#;

#[derive(Clone)]
pub(super) enum Reference {
    ByHash(TreeHash),
    Named(TreeName),
}

impl Reference {
    pub fn parse(text: &str) -> Result<Self, Error> {
        TreeHash::new(text)
            .map(Self::ByHash)
            .or_else(|_| TreeName::new(text).map(Self::Named))
            .map_err(invalid)
    }

    pub fn paths(&self, base: &str) -> (String, String) {
        let (directory, key) = match self {
            Self::ByHash(hash) => ("by-hash", hash.as_str()),
            Self::Named(name) => ("named", name.as_str()),
        };
        (
            format!("{base}/{directory}/{key}"),
            format!("{base}/.meta/{directory}-{key}.json"),
        )
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Meta {
    pub tree_hash: String,
    pub name: Option<String>,
    pub remote_path: String,
    pub files: u64,
    pub bytes: u64,
    pub updated_unix: u64,
}

pub(super) struct Remote<'a> {
    pub client: &'a Client,
    pub host: &'a str,
    pub budget: &'a Budget<'a>,
}

impl Remote<'_> {
    pub fn base(&self) -> Result<String, Error> {
        let base = self.text(&format!("{BASE}\nprintf '%s' \"$base\""))?;
        if !base.starts_with('/')
            || base.contains(['\0', '\n', '\r'])
            || base.split('/').any(|part| part == ".." || part == ".")
        {
            return Err(invalid("invalid remote tree state path"));
        }
        Ok(format!(
            "/{}",
            base.split('/')
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("/")
        ))
    }

    pub fn resolve(&self, reference: &Reference) -> Result<Meta, Error> {
        let base = self.base()?;
        self.resolve_at(reference, &base)
    }

    pub fn resolve_at(&self, reference: &Reference, base: &str) -> Result<Meta, Error> {
        let (path, metadata) = reference.paths(base);
        let command = format!(
            r#"
path={path}; meta={meta}
[ ! -L "$meta" ] && [ -f "$meta" ] && [ -d "$path" ] || exit 44
[ "$(cd -P -- "$path" && pwd -P)" = "$path" ] || exit 44
[ "$(cd -P -- "${{meta%/*}}" && pwd -P)" = "${{meta%/*}}" ] || exit 44
cat "$meta"
"#,
            path = quote(&path),
            meta = quote(&metadata)
        );
        let mut out = Recorder::new(64 * 1024);
        let code = self.ssh(&command, StdinSource::Closed, &mut out)?;
        if code == 44 {
            return Err(
                Error::new("TREE_NOT_FOUND", "pushed tree is unavailable on the target")
                    .with_recovery(Recovery::invalid()),
            );
        }
        if code != 0 || out.total() > 64 * 1024 {
            return Err(transfer_error("could not read tree metadata"));
        }
        let metadata: Meta = serde_json::from_slice(&out.body())
            .map_err(|_| mismatch("invalid remote tree metadata"))?;
        let hash = TreeHash::new(metadata.tree_hash.as_str())
            .map_err(|_| mismatch("invalid remote tree hash"))?;
        let matches = match reference {
            Reference::ByHash(pinned) => pinned == &hash && metadata.name.is_none(),
            Reference::Named(name) => metadata.name.as_deref() == Some(name.as_str()),
        };
        if !matches || metadata.remote_path != path {
            return Err(mismatch(
                "remote tree metadata does not match the requested tree",
            ));
        }
        Ok(metadata)
    }

    pub fn text(&self, source: &str) -> Result<String, Error> {
        let mut out = Recorder::new(64 * 1024);
        let code = self.ssh(source, StdinSource::Closed, &mut out)?;
        if code != 0 || out.total() > 64 * 1024 {
            return Err(transfer_error(format!(
                "remote Device Mode command exited {code}"
            )));
        }
        String::from_utf8(out.body()).map_err(transfer_error)
    }

    pub fn ssh(
        &self,
        source: &str,
        input: StdinSource<'_>,
        out: &mut dyn Stream,
    ) -> Result<i32, Error> {
        host(self.host)?;
        self.budget.check()?;
        let mut stderr = Recorder::new(8192);
        let run = self
            .client
            .run_streams(
                &Streams {
                    target: self.host,
                    remote_command: &format!("sh -c {}", quote(source)),
                    timeout: self.budget.remaining(),
                    stdin: input,
                    fresh: false,
                    cancelled: self.budget.cancelled,
                },
                out,
                &mut stderr,
            )
            .map_err(invalid)?;
        finish(run, &stderr)
    }

    pub fn has_rsync(&self) -> Result<bool, Error> {
        let mut remote = Recorder::new(32 * 1024);
        if self.ssh("rsync --help", StdinSource::Closed, &mut remote)? != 0
            || !supports_secluded(&remote.body())
        {
            return Ok(false);
        }
        let mut out = Recorder::new(32 * 1024);
        let mut err = Recorder::new(0);
        let args = ["--help".to_owned()];
        let run = crate::transport::run(
            &Spec {
                program: "rsync",
                args: &args,
                stdin: StdinSource::Closed,
                deadline: Some(
                    Instant::now()
                        + self
                            .budget
                            .remaining()
                            .unwrap_or(std::time::Duration::from_secs(15)),
                ),
                cancelled: self.budget.cancelled,
                group: true,
            },
            &mut out,
            &mut err,
        );
        self.budget.check()?;
        Ok(run.exit == Some(0) && supports_secluded(&out.body()))
    }

    pub fn rsync(&self, args: &[String], input: StdinSource<'_>) -> Result<(), Error> {
        self.budget.check()?;
        let mut stderr = Recorder::new(8192);
        let mut stdout = Recorder::new(0);
        crate::config::ensure_control_dir().map_err(invalid)?;
        let ssh = std::iter::once(self.client.ssh_bin().to_owned())
            .chain(self.client.ssh_options())
            .map(|arg| quote(&arg))
            .collect::<Vec<_>>()
            .join(" ");
        let args = ["-e".to_owned(), ssh]
            .into_iter()
            .chain(args.iter().cloned())
            .collect::<Vec<_>>();
        let run = crate::transport::run(
            &Spec {
                program: "rsync",
                args: &args,
                stdin: input,
                deadline: self.budget.remaining().map(|time| Instant::now() + time),
                cancelled: self.budget.cancelled,
                group: true,
            },
            &mut stdout,
            &mut stderr,
        );
        match finish(run, &stderr)? {
            0 => Ok(()),
            code => Err(transfer_error(format!(
                "rsync exited {code}: {}",
                String::from_utf8_lossy(&stderr.body())
            ))),
        }
    }

    pub fn rsync_path(&self, path: &str) -> String {
        let (user, name) = self
            .host
            .rsplit_once('@')
            .map_or(("", self.host), |(user, name)| (user, name));
        if name.contains(':') && !name.starts_with('[') {
            let prefix = if user.is_empty() {
                String::new()
            } else {
                format!("{user}@")
            };
            format!("{prefix}[{name}]:{path}")
        } else {
            format!("{}:{path}", self.host)
        }
    }
}

fn supports_secluded(help: &[u8]) -> bool {
    let help = String::from_utf8_lossy(help);
    help.contains("--secluded-args") || help.contains("--protect-args")
}

fn finish(run: Run, stderr: &Recorder) -> Result<i32, Error> {
    use crate::domain::PreExecFailure as Pre;
    if run.cancelled || run.timed_out {
        let (code, message) = if run.cancelled {
            (
                "REMOTE_COMMAND_CANCELLED",
                "local transfer observation cancelled",
            )
        } else {
            (
                "REMOTE_COMMAND_TIMEOUT",
                "local transfer observation timed out",
            )
        };
        return Err(Error::new(code, message));
    }
    if let Some(error) = run.failure {
        return Err(transfer_error(format!("{error:?}")));
    }
    let diagnostic = stderr.body();
    let diagnostic = String::from_utf8_lossy(&diagnostic);
    if let Some(failure) = pre_execution(&diagnostic, run.exit) {
        let code = match failure {
            Pre::HostUnknown => "HOST_UNKNOWN",
            Pre::Authentication => "SSH_AUTH_FAILED",
            Pre::HostKey => "HOST_KEY_FAILED",
            Pre::Connection => "SSH_UNREACHABLE",
            Pre::DependencyMissing => "REMOTE_DEPENDENCY_MISSING",
            Pre::Config => "CONFIG_INVALID",
            Pre::Usage => "USAGE_ERROR",
        };
        return Err(Error::new(code, diagnostic.to_string()).with_recovery(Recovery::preparation()));
    }
    match run.exit {
        Some(255) | None => Err(Error::new(
            "REMOTE_EXECUTION_UNKNOWN",
            "remote transfer completion is unavailable",
        )),
        Some(code) => Ok(code),
    }
}

pub(super) fn mismatch(message: &str) -> Error {
    Error::new("TREE_MISMATCH", message).with_recovery(Recovery::invalid())
}

pub(super) struct Output<'a>(pub &'a mut std::fs::File);

impl Stream for Output<'_> {
    fn feed(&mut self, bytes: &[u8]) -> io::Result<()> {
        use io::Write;
        self.0.write_all(bytes)
    }
}
