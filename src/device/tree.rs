use super::{invalid, transfer_error};
use crate::{domain::TreeHash, remote::Error};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, DirBuilder, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

pub(super) struct Scratch(PathBuf);

impl Scratch {
    pub fn in_dir(parent: &Path) -> Result<Self, Error> {
        let root = parent.join(format!(
            ".rhost-device-{}",
            crate::random::hex(16).map_err(transfer_error)?
        ));
        DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .map_err(transfer_error)?;
        Ok(Self(root))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) struct Tree {
    pub root: Scratch,
    pub entries: Vec<Entry>,
    pub hash: TreeHash,
    pub bytes: u64,
    pub skipped_symlinks: u64,
}

pub(super) struct Entry {
    pub path: String,
    pub size: u64,
    pub executable: bool,
}

impl Tree {
    pub fn snapshot(
        dir: &str,
        respect_gitignore: bool,
        excludes: &[String],
        cancelled: &dyn Fn() -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let dir = fs::canonicalize(dir).map_err(invalid)?;
        if !dir.is_dir() {
            return Err(invalid("local_path must be a readable directory"));
        }
        let rules = excludes
            .iter()
            .filter_map(|s| Rule::parse("", s))
            .collect::<Vec<_>>();
        let mut candidates = BTreeSet::new();
        if let Some(paths) = respect_gitignore.then(|| git_paths(&dir)).flatten() {
            candidates = paths?;
        } else {
            walk(
                &dir,
                "",
                respect_gitignore,
                &mut Vec::new(),
                &mut candidates,
            )?;
        }
        let root = Scratch::in_dir(&std::env::temp_dir())?;
        let mut entries = Vec::new();
        let mut bytes = 0;
        let mut skipped_symlinks = 0;
        let mut hash = Sha256::new();
        for path in candidates {
            cancelled()?;
            if path
                .split('/')
                .any(|name| name.eq_ignore_ascii_case(".git") || name.starts_with("._"))
                || ignored(&rules, &path, false, true)
            {
                continue;
            }
            let source = dir.join(&path);
            let metadata = match fs::symlink_metadata(&source) {
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(invalid(e)),
            };
            if metadata.is_dir() {
                continue;
            }
            if !metadata.is_file() || fs::canonicalize(&source).map_err(invalid)? != source {
                skipped_symlinks += 1;
                continue;
            }
            let executable = metadata.permissions().mode() & 0o111 != 0;
            let destination = root.path().join(&path);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(transfer_error)?;
            }
            let mut input = File::open(&source).map_err(invalid)?;
            let mut output = File::create(&destination).map_err(transfer_error)?;
            let mut file_hash = Sha256::new();
            let mut size = 0;
            let mut buffer = vec![0; 64 * 1024];
            loop {
                cancelled()?;
                let n = input.read(&mut buffer).map_err(invalid)?;
                if n == 0 {
                    break;
                }
                file_hash.update(&buffer[..n]);
                output.write_all(&buffer[..n]).map_err(transfer_error)?;
                size += n as u64;
            }
            let mode = if executable { 0o755 } else { 0o644 };
            output
                .set_permissions(fs::Permissions::from_mode(mode))
                .map_err(transfer_error)?;
            let digest = hex(file_hash.finalize().as_slice());
            hash.update(format!("100{mode:o} {digest} {size} {path}\0"));
            bytes += size;
            entries.push(Entry {
                path,
                size,
                executable,
            });
        }
        let hash = TreeHash::new(hex(hash.finalize().as_slice())).map_err(invalid)?;
        Ok(Self {
            root,
            entries,
            hash,
            bytes,
            skipped_symlinks,
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for value in bytes {
        let _ = write!(result, "{value:02x}");
    }
    result
}

fn git_paths(root: &Path) -> Option<Result<BTreeSet<String>, Error>> {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
    };
    let check = git(&["rev-parse", "--is-inside-work-tree"])?;
    if !check.status.success() || check.stdout != b"true\n" {
        return None;
    }
    Some((|| {
        let ls = git(&[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .filter(|ls| ls.status.success())
        .ok_or_else(|| invalid("could not enumerate Git working tree"))?;
        ls.stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| {
                let p = std::str::from_utf8(p).map_err(invalid)?;
                if !Path::new(p)
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
                {
                    return Err(invalid("Git returned a non-relative working tree path"));
                }
                Ok(p.to_owned())
            })
            .collect()
    })())
}

fn walk(
    root: &Path,
    parent: &str,
    respect: bool,
    rules: &mut Vec<Rule>,
    files: &mut BTreeSet<String>,
) -> Result<(), Error> {
    let here = root.join(parent);
    let before = rules.len();
    if respect {
        let ignore = here.join(".gitignore");
        match fs::symlink_metadata(&ignore) {
            Ok(meta) if meta.is_file() => {
                let input = fs::read_to_string(ignore).map_err(invalid)?;
                rules.extend(input.lines().filter_map(|s| Rule::parse(parent, s)));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(invalid(e)),
        }
    }
    for row in fs::read_dir(&here).map_err(invalid)? {
        let row = row.map_err(invalid)?;
        let name = row
            .file_name()
            .into_string()
            .map_err(|_| invalid("working tree path is not UTF-8"))?;
        if name.eq_ignore_ascii_case(".git") || name.starts_with("._") {
            continue;
        }
        let path = if parent.is_empty() {
            name
        } else {
            format!("{parent}/{name}")
        };
        let dir = row.file_type().map_err(invalid)?.is_dir();
        if ignored(rules, &path, dir, false) {
            continue;
        }
        if dir {
            walk(root, &path, respect, rules, files)?;
        } else {
            files.insert(path);
        }
    }
    rules.truncate(before);
    Ok(())
}

struct Rule {
    base: String,
    pattern: String,
    negated: bool,
    directory: bool,
    anchored: bool,
}

impl Rule {
    fn parse(base: &str, line: &str) -> Option<Self> {
        let line = line.trim_end_matches(' ');
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (line, negated) = line.strip_prefix('!').map_or((line, false), |s| (s, true));
        let directory = line.ends_with('/');
        let line = line.trim_end_matches('/');
        let anchored = line.contains('/');
        let pattern = line.trim_start_matches('/').to_owned();
        (!pattern.is_empty()).then(|| Self {
            base: base.to_owned(),
            pattern,
            negated,
            directory,
            anchored,
        })
    }

    fn matches(&self, path: &str, dir: bool) -> bool {
        if self.directory && !dir {
            return false;
        }
        let path = if self.base.is_empty() {
            path
        } else if let Some(rest) = path
            .strip_prefix(&self.base)
            .and_then(|p| p.strip_prefix('/'))
        {
            rest
        } else {
            return false;
        };
        let subject = if self.anchored {
            path
        } else {
            path.rsplit('/').next().unwrap_or(path)
        };
        glob(self.pattern.as_bytes(), subject.as_bytes())
    }
}

fn ignored(rules: &[Rule], path: &str, dir: bool, ancestors: bool) -> bool {
    rules
        .iter()
        .rev()
        .find(|rule| {
            rule.matches(path, dir)
                || ancestors
                    && path
                        .match_indices('/')
                        .any(|(n, _)| rule.matches(&path[..n], true))
        })
        .is_some_and(|r| !r.negated)
}

fn glob(pattern: &[u8], path: &[u8]) -> bool {
    let mut previous = vec![false; path.len() + 1];
    previous[0] = true;
    let mut chars = pattern.iter().copied().peekable();
    while let Some(ch) = chars.next() {
        let mut next = vec![false; previous.len()];
        if ch == b'*' {
            let recursive = chars.next_if_eq(&b'*').is_some();
            next[0] = previous[0];
            for (i, byte) in path.iter().enumerate() {
                next[i + 1] = previous[i + 1] || next[i] && (recursive || *byte != b'/');
            }
        } else {
            let literal = if ch == b'\\' {
                chars.next().unwrap_or(ch)
            } else {
                ch
            };
            for (i, byte) in path.iter().enumerate() {
                next[i + 1] = previous[i] && (*byte == literal || ch == b'?' && *byte != b'/');
            }
        }
        previous = next;
    }
    previous[path.len()]
}
