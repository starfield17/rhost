use super::{
    Budget, Options, host, invalid, present, relative,
    remote::{Output, Reference, Remote},
    tar, transfer_error,
    tree::Scratch,
};
use crate::{
    remote::Error,
    shell::quote,
    transport::{Client, Recorder, StdinSource},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pull {
    remote_rel_path: String,
    local_path: String,
    #[serde(default, deserialize_with = "present")]
    tree: Option<String>,
    #[serde(default, deserialize_with = "present")]
    run_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    generation: Option<String>,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    delete: bool,
    #[serde(default)]
    checksum: bool,
    #[serde(default, deserialize_with = "present")]
    timeout_ms: Option<u64>,
}

enum Anchor {
    Tree(Reference),
    Run(String, Option<String>),
}

pub(super) fn execute(
    client: &Client,
    target: &str,
    pull: Pull,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&crate::domain::BootId>,
) -> Result<Value, Error> {
    host(target)?;
    let anchor = match (pull.tree, pull.run_id, pull.generation) {
        (Some(tree), None, None) => Anchor::Tree(Reference::parse(&tree)?),
        (None, Some(run), generation) => Anchor::Run(run, generation),
        _ => return Err(invalid("pull requires exactly one tree or Run anchor")),
    };
    let path = relative(&pull.remote_rel_path, true)?;
    let destination = destination(&pull.local_path, pull.delete)?;
    crate::policy::for_host(target)?.check_operation("device.pull")?;
    let options = Options {
        dry_run: pull.dry_run,
        delete: pull.delete,
        checksum: pull.checksum,
        timeout_ms: pull.timeout_ms,
    };
    let budget = Budget::new(options.timeout_ms, cancelled);
    let remote = Remote {
        client,
        host: target,
        budget: &budget,
    };
    if let Some(expected) = guard {
        crate::remote::exec::verify_boot_id(client, target, expected, cancelled)?;
    }
    let (root, hash, run) = match anchor {
        Anchor::Tree(reference) => {
            let tree = remote.resolve(&reference)?;
            (tree.remote_path, Some(tree.tree_hash), None)
        }
        Anchor::Run(run, generation) => {
            let cwd = crate::runs::cwd(client, target, &run, generation.as_deref(), &|| {
                budget.check().is_err()
            })?;
            (cwd, None, Some(run))
        }
    };
    let path = if path.is_empty() {
        root.clone()
    } else {
        format!("{}/{path}", root.trim_end_matches('/'))
    };
    crate::policy::check_file(target, "device.pull", &path)?;
    let directory = remote_kind(&remote, &path)?;
    let rsync = remote.has_rsync()?;
    let stage = Scratch::in_dir(&std::env::temp_dir())?;
    let incoming = stage.path().join("incoming");
    fs::create_dir(&incoming).map_err(transfer_error)?;
    let local = receive(
        &remote,
        &path,
        &incoming,
        directory,
        rsync,
        options.checksum,
    )?;
    let (files, bytes) = stats(&local, &budget)?;
    if !options.dry_run {
        let destination = if !directory && destination.is_dir() {
            destination.join(
                path.rsplit('/')
                    .next()
                    .ok_or_else(|| invalid("missing report filename"))?,
            )
        } else {
            destination
        };
        apply(&local, &destination, options.delete, &budget)?;
    }
    Ok(json!({
        "source_kind":if hash.is_some() {"tree"} else {"run"},
        "tree_hash":hash,"run_id":run,"remote_root":root,"remote_path":path,"local_path":pull.local_path,
        "kind":if directory {"directory"} else {"file"},"dry_run":options.dry_run,"delete":options.delete,
        "transport":if rsync {"rsync"} else {"tar"},"files":files,"bytes":bytes,"duration_ms":budget.elapsed()
    }))
}

fn remote_kind(remote: &Remote<'_>, path: &str) -> Result<bool, Error> {
    let script = format!(
        r#"
path={}
if [ -d "$path" ]; then
    [ "$(cd -P -- "$path" && pwd -P)" = "$path" ] || exit 45
    printf directory
elif [ ! -L "$path" ] && [ -f "$path" ]; then
    parent=${{path%/*}}; parent=${{parent:-/}}
    [ "$(cd -P -- "$parent" && pwd -P)" = "$parent" ] || exit 45
    printf file
elif [ -L "$path" ]; then exit 45
else exit 44; fi
"#,
        quote(path)
    );
    let mut out = Recorder::new(16);
    match remote.ssh(&script, StdinSource::Closed, &mut out)? {
        0 => match out.body().as_slice() {
            b"directory" => Ok(true),
            b"file" => Ok(false),
            _ => Err(transfer_error("invalid remote file kind")),
        },
        44 => Err(Error::new(
            "FILE_NOT_FOUND",
            "remote pull source does not exist",
        )),
        45 => Err(invalid(
            "remote pull source must have a canonical path inside its anchor",
        )),
        _ => Err(transfer_error("could not resolve remote file kind")),
    }
}

fn receive(
    remote: &Remote<'_>,
    path: &str,
    incoming: &Path,
    directory: bool,
    rsync: bool,
    checksum: bool,
) -> Result<PathBuf, Error> {
    let (parent, name) = path
        .rsplit_once('/')
        .ok_or_else(|| invalid("remote path is not absolute"))?;
    let local = if directory {
        incoming.to_owned()
    } else {
        incoming.join(name)
    };
    if rsync {
        let mut args = vec!["-rpts".to_owned()];
        if checksum {
            args.push("--checksum".into());
        }
        args.push("--".into());
        let source = if directory && path != "/" {
            format!("{path}/")
        } else {
            path.to_owned()
        };
        args.push(remote.rsync_path(&source));
        args.push(
            local
                .to_str()
                .ok_or_else(|| invalid("local staging path is not UTF-8"))?
                .to_owned(),
        );
        remote.rsync(&args, StdinSource::Closed)?;
    } else {
        let file = incoming.with_extension("tar");
        let command = if directory {
            format!("cd -P -- {} && COPYFILE_DISABLE=1 tar -cf - .", quote(path))
        } else {
            format!(
                "cd -P -- {} && COPYFILE_DISABLE=1 tar -cf - {}",
                quote(if parent.is_empty() { "/" } else { parent }),
                quote(&format!("./{name}"))
            )
        };
        let mut archive = File::create(&file).map_err(transfer_error)?;
        if remote.ssh(&command, StdinSource::Closed, &mut Output(&mut archive))? != 0 {
            return Err(transfer_error("remote tar creation failed"));
        }
        tar::unpack(
            File::open(&file).map_err(transfer_error)?,
            incoming,
            &|| remote.budget.check(),
        )?;
    }
    Ok(local)
}

fn destination(path: &str, delete: bool) -> Result<PathBuf, Error> {
    if path.is_empty() || path.contains('\0') {
        return Err(invalid("invalid local destination"));
    }
    let raw = std::path::absolute(path).map_err(invalid)?;
    let mut existing = raw.as_path();
    let mut missing = Vec::new();
    let mut result = loop {
        match fs::symlink_metadata(existing) {
            Ok(info) if info.is_symlink() => {
                return Err(invalid("local destination contains a symlink"));
            }
            Ok(_) => break fs::canonicalize(existing).map_err(invalid)?,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                missing.push(
                    existing
                        .file_name()
                        .ok_or_else(|| invalid("invalid local destination"))?,
                );
                existing = existing
                    .parent()
                    .ok_or_else(|| invalid("invalid local destination"))?;
            }
            Err(e) => return Err(invalid(e)),
        }
    };
    for part in missing.into_iter().rev() {
        result.push(part);
    }
    if delete
        && (result.parent().is_none()
            || crate::config::home_dir()
                .and_then(|home| fs::canonicalize(home).ok())
                .as_ref()
                == Some(&result))
    {
        return Err(invalid(
            "--delete refuses the filesystem root and the home directory",
        ));
    }
    Ok(result)
}

fn stats(path: &Path, budget: &Budget<'_>) -> Result<(u64, u64), Error> {
    budget.check()?;
    let info = fs::symlink_metadata(path).map_err(transfer_error)?;
    if info.is_file() {
        Ok((1, info.len()))
    } else if info.is_dir() {
        fs::read_dir(path)
            .map_err(transfer_error)?
            .try_fold((0, 0), |(files, bytes), row| {
                let (n, len) = stats(&row.map_err(transfer_error)?.path(), budget)?;
                Ok((files + n, bytes + len))
            })
    } else {
        Err(transfer_error("received a non-regular pull entry"))
    }
}

fn apply(
    source: &Path,
    destination: &Path,
    delete: bool,
    budget: &Budget<'_>,
) -> Result<(), Error> {
    budget.check()?;
    if source.is_dir() {
        let existing = fs::symlink_metadata(destination);
        if existing.as_ref().is_ok_and(|m| !m.is_dir()) {
            fs::remove_file(destination).map_err(transfer_error)?;
        }
        fs::create_dir_all(destination).map_err(transfer_error)?;
        for row in fs::read_dir(source).map_err(transfer_error)? {
            let row = row.map_err(transfer_error)?;
            apply(
                &row.path(),
                &destination.join(row.file_name()),
                delete,
                budget,
            )?;
        }
        if delete {
            for row in fs::read_dir(destination).map_err(transfer_error)? {
                budget.check()?;
                let row = row.map_err(transfer_error)?;
                if !source.join(row.file_name()).exists() {
                    if row.file_type().map_err(transfer_error)?.is_dir() {
                        fs::remove_dir_all(row.path()).map_err(transfer_error)?;
                    } else {
                        fs::remove_file(row.path()).map_err(transfer_error)?;
                    }
                }
            }
        }
    } else {
        let parent = destination
            .parent()
            .ok_or_else(|| invalid("file destination has no parent"))?;
        fs::create_dir_all(parent).map_err(transfer_error)?;
        let temp = Scratch::in_dir(parent)?;
        let file = temp.path().join("entry");
        fs::copy(source, &file).map_err(transfer_error)?;
        match fs::symlink_metadata(destination) {
            Ok(info) if info.is_dir() && delete => {
                fs::remove_dir_all(destination).map_err(transfer_error)?
            }
            Ok(info) if info.is_dir() => {
                return Err(invalid(
                    "local file would replace a directory; use --delete",
                ));
            }
            _ => {}
        }
        fs::rename(file, destination).map_err(transfer_error)?;
    }
    Ok(())
}
