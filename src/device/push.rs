use super::{
    Budget, Options, host, invalid, present,
    remote::{Meta, Reference, Remote},
    tar, transfer_error,
    tree::{Scratch, Tree},
};
use crate::{
    domain::TreeName,
    remote::Error,
    shell::quote,
    transport::{Client, Recorder, StdinSource},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Push {
    local_path: String,
    #[serde(default, deserialize_with = "present")]
    name: Option<String>,
    #[serde(default)]
    excludes: Vec<String>,
    #[serde(default = "yes")]
    respect_gitignore: bool,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    delete: bool,
    #[serde(default)]
    checksum: bool,
    #[serde(default, deserialize_with = "present")]
    timeout_ms: Option<u64>,
}

fn yes() -> bool {
    true
}

pub(super) fn execute(
    client: &Client,
    target: &str,
    push: Push,
    cancelled: &dyn Fn() -> bool,
    guard: Option<&crate::domain::BootId>,
) -> Result<Value, Error> {
    host(target)?;
    let name = push
        .name
        .as_deref()
        .map(TreeName::new)
        .transpose()
        .map_err(invalid)?;
    if push.local_path.is_empty()
        || push
            .excludes
            .iter()
            .any(|s| s.is_empty() || s.contains('\0'))
    {
        return Err(invalid("invalid local path or exclude pattern"));
    }
    crate::policy::for_host(target)?.check_operation("device.push")?;
    let options = Options {
        dry_run: push.dry_run,
        delete: push.delete,
        checksum: push.checksum,
        timeout_ms: push.timeout_ms,
    };
    let budget = Budget::new(options.timeout_ms, cancelled);
    let remote = Remote {
        client,
        host: target,
        budget: &budget,
    };
    let tree = Tree::snapshot(
        &push.local_path,
        push.respect_gitignore,
        &push.excludes,
        &|| budget.check(),
    )?;
    if let Some(expected) = guard {
        crate::remote::exec::verify_boot_id(client, target, expected, cancelled)?;
    }
    let named = name.is_some();
    let reference = name.map_or_else(|| Reference::ByHash(tree.hash.clone()), Reference::Named);
    let base = remote.base()?;
    let (path, sidecar) = reference.paths(&base);
    crate::policy::check_file(target, "device.push", &path)?;
    let rsync = named && remote.has_rsync()?;
    let mut reused = !named
        && !options.dry_run
        && match remote.resolve_at(&reference, &base) {
            Ok(_) => true,
            Err(e) if e.code == "TREE_NOT_FOUND" => false,
            Err(e) => return Err(e),
        };
    if !reused {
        let metadata = Meta {
            tree_hash: tree.hash.as_str().to_owned(),
            name: push.name.clone(),
            remote_path: path.clone(),
            files: tree.entries.len() as u64,
            bytes: tree.bytes,
            updated_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(transfer_error)?
                .as_secs(),
        };
        if !options.dry_run {
            let stage = Stage::new(&remote, &path, &sidecar)?;
            stage.prepare(named && !options.delete)?;
            stage.upload(&tree, rsync, options.checksum)?;
            if let Err(error) = stage.publish(&metadata) {
                if !named
                    && error.code == "TREE_MISMATCH"
                    && remote.resolve_at(&reference, &base).is_ok()
                {
                    reused = true;
                } else {
                    return Err(error);
                }
            }
        }
    }
    Ok(json!({
        "local_path":push.local_path,"remote_path":path,"name":push.name,
        "tree_hash":tree.hash.as_str(),"reused":reused,"dry_run":options.dry_run,
        "delete":options.delete,"transport":if rsync {"rsync"} else {"tar"},
        "files":tree.entries.len(),"bytes":tree.bytes,"skipped_symlinks":tree.skipped_symlinks,
        "duration_ms":budget.elapsed()
    }))
}

struct Stage<'a> {
    remote: &'a Remote<'a>,
    path: &'a str,
    sidecar: &'a str,
    staging: String,
    lock: String,
}

impl<'a> Stage<'a> {
    fn new(remote: &'a Remote<'a>, path: &'a str, sidecar: &'a str) -> Result<Self, Error> {
        let (parent, _) = path
            .rsplit_once('/')
            .ok_or_else(|| invalid("tree path has no parent"))?;
        Ok(Self {
            remote,
            path,
            sidecar,
            staging: format!(
                "{parent}/.pending-{}",
                crate::random::hex(16).map_err(transfer_error)?
            ),
            lock: format!("{sidecar}.lock"),
        })
    }

    fn script(&self, source: &str) -> String {
        format!(
            "set -eu\numask 077\npath={}; meta={}; stage={}; lock={}\n{source}",
            quote(self.path),
            quote(self.sidecar),
            quote(&self.staging),
            quote(&self.lock)
        )
    }

    fn prepare(&self, preserve: bool) -> Result<(), Error> {
        self.remote.text(&self.script(&format!(
            r#"
parent=${{path%/*}}
meta_dir=${{meta%/*}}
ensure_dir() (
    dir=$1
    [ "$dir" != / ] || exit 0
    if [ ! -d "$dir" ]; then
        parent=${{dir%/*}}
        ensure_dir "${{parent:-/}}" || exit 1
        mkdir -- "$dir" || [ -d "$dir" ] || exit 1
    fi
    [ "$(cd -P -- "$dir" && pwd -P)" = "$dir" ]
)
ensure_dir "$parent"
ensure_dir "$meta_dir"
mkdir -- "$lock"
trap 'rmdir -- "$lock"' EXIT
trap 'exit 1' HUP INT TERM
[ ! -L "$path" ] && [ ! -L "$meta" ]
mkdir -- "$stage" "$stage/tree"
if [ -e "$path" ]; then
    [ -d "$path" ]
    # Preserve remote Git state by refusing to replace any tree containing it.
    git_files=$(find "$path" -iname .git -print)
    [ -z "$git_files" ]
    : > "$stage/existed"
    if {preserve}; then cp -RP -- "$path/." "$stage/tree"; fi
fi
if [ -e "$meta" ]; then
    [ -f "$meta" ]
    cp -- "$meta" "$stage/previous"
fi
"#,
            preserve = if preserve { "true" } else { "false" }
        )))?;
        Ok(())
    }

    fn upload(&self, tree: &Tree, rsync: bool, checksum: bool) -> Result<(), Error> {
        if rsync {
            self.remote
                .text(&self.script("mkdir -- \"$stage/incoming\""))?;
            let mut list = Vec::new();
            for entry in &tree.entries {
                list.extend_from_slice(entry.path.as_bytes());
                list.push(0);
            }
            let mut args = vec!["-rpts".into(), "--from0".into(), "--files-from=-".into()];
            if checksum {
                args.push("--checksum".into());
            }
            args.extend([
                "--".into(),
                format!("{}/", tree.root.path().display()),
                self.remote
                    .rsync_path(&format!("{}/incoming/", self.staging)),
            ]);
            self.remote.rsync(&args, StdinSource::Payload(&list))?;
        } else {
            let tmp = Scratch::in_dir(&std::env::temp_dir())?;
            let archive = tmp.path().join("archive");
            tar::pack(
                tree,
                File::create(&archive).map_err(transfer_error)?,
                &|| self.remote.budget.check(),
            )?;
            let archive = File::open(archive).map_err(transfer_error)?;
            let code = self.remote.ssh(
                &self.script(
                    r#"
mkdir -- "$stage/incoming"
cd -- "$stage/incoming"
COPYFILE_DISABLE=1 tar -xf -
"#,
                ),
                StdinSource::File(&archive),
                &mut Recorder::new(0),
            )?;
            if code != 0 {
                return Err(transfer_error(format!(
                    "remote tar extraction exited {code}"
                )));
            }
        }
        Ok(())
    }

    fn publish(&self, metadata: &Meta) -> Result<(), Error> {
        let payload = serde_json::to_vec(metadata).map_err(transfer_error)?;
        let code = self.remote.ssh(
            &self.script(
                r#"
cat > "$stage/next"
cd -- "$stage/incoming"
find . -type d -exec sh -eu -c '
    root=$1; shift
    for p do
        dest=$root/$p
        if [ -L "$dest" ] || [ ! -d "$dest" ]; then
            rm -rf -- "$dest"
            mkdir -- "$dest"
        fi
    done
' sh "$stage/tree" {} +
find . -type f -exec sh -eu -c '
    root=$1; shift
    for p do
        dest=$root/$p
        rm -rf -- "$dest"
        cp -p -- "$p" "$dest"
    done
' sh "$stage/tree" {} +
cd /
mkdir -- "$lock" || exit 45
rollback() {
    if [ -d "$stage/old" ] && [ ! -e "$path" ]; then
        mv -- "$stage/old" "$path"
    fi
    rmdir -- "$lock"
}
trap rollback EXIT
trap 'exit 1' HUP INT TERM
[ ! -L "$path" ] && [ ! -L "$meta" ] || exit 45
if [ -f "$stage/previous" ]; then
    cmp -s "$stage/previous" "$meta" || exit 45
else
    [ ! -e "$meta" ] || exit 45
fi
if [ -e "$path" ]; then
    [ -f "$stage/existed" ] && [ -d "$path" ] || exit 45
    git_files=$(find "$path" -iname .git -print)
    [ -z "$git_files" ] || exit 45
    mv -- "$path" "$stage/old"
fi
if ! mv -- "$stage/tree" "$path"; then exit 46; fi
if ! mv -- "$stage/next" "$meta"; then
    mv -- "$path" "$stage/tree"
    exit 46
fi
"#,
            ),
            StdinSource::Payload(&payload),
            &mut Recorder::new(0),
        )?;
        match code {
            0 => Ok(()),
            45 => Err(super::remote::mismatch("remote tree changed during push")),
            _ => Err(transfer_error(format!(
                "publishing remote tree exited {code}"
            ))),
        }
    }
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        // Cleanup uses its own short observation budget, including after local cancellation.
        let budget = Budget::new(Some(3000), &|| false);
        let remote = Remote {
            budget: &budget,
            ..*self.remote
        };
        let _ = remote.text(&self.script(
            r#"
[ -d "$stage" ] || exit 0
# Keep the backup if the publishing channel ended between its two renames.
[ ! -d "$stage/old" ] || [ -f "$meta" ] && [ -d "$path" ] || exit 0
rm -rf -- "$stage"
"#,
        ));
    }
}
