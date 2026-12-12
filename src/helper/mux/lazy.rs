//! A private channel grants numeric capabilities only. Names come exclusively
//! from the pinned root, never from the peer. Index metadata, never file data.
use super::{FETCH, Frame, Helper, LAZY, Writer, before, codec};
use crate::remote::Error;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
};

const BLOCK: usize = 65536;
struct Entry {
    name: String,
    parent: usize,
    children: Vec<usize>,
    info: Metadata,
}
struct Index {
    root: File,
    entries: Vec<Entry>,
    files: u64,
    bytes: u64,
}

fn directory(fd: &File) -> PathBuf {
    format!("/proc/self/fd/{}", fd.as_raw_fd()).into()
}
// Linux x86-64 and arm64 use these flags. Pin files with O_PATH first
// so a racing replacement cannot make the provider open a device or FIFO.
const NOFOLLOW: i32 = if cfg!(target_arch = "aarch64") {
    0x8000
} else {
    0x20000
};
const DIRECTORY: i32 = if cfg!(target_arch = "aarch64") {
    0x4000
} else {
    0x10000
};
const PATH_ONLY: i32 = 0x200000;
fn open_child(dir: &File, name: &str, is_dir: bool) -> io::Result<File> {
    if name.is_empty() || matches!(name, "." | "..") || name.contains('/') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW | if is_dir { DIRECTORY } else { PATH_ONLY })
        .open(directory(dir).join(name))
}
fn same(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
        && a.len() == b.len()
}
impl Index {
    fn new(path: &str, cancel: &dyn Fn() -> bool) -> io::Result<Self> {
        let root = OpenOptions::new()
            .read(true)
            .custom_flags(DIRECTORY | NOFOLLOW)
            .open(path)?;
        let info = root.metadata()?;
        let mut index = Self {
            root,
            entries: vec![Entry {
                name: String::new(),
                parent: 0,
                children: vec![],
                info,
            }],
            files: 0,
            bytes: 0,
        };
        index.scan(&index.root.try_clone()?, 0, 0, 0, cancel)?;
        Ok(index)
    }
    fn scan(
        &mut self,
        dir: &File,
        parent: usize,
        depth: usize,
        length: usize,
        cancel: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        for item in fs::read_dir(directory(dir))? {
            if cancel() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| io::ErrorKind::InvalidData)?;
            if matches!(name.as_str(), ".env" | ".ssh" | ".aws") || name.ends_with(".pem") {
                continue;
            }
            let info = item.metadata()?;
            if !info.is_dir() && !info.is_file() {
                continue;
            }
            let len = length + 1 + name.len();
            if depth >= 128 || len > 4096 || self.entries.len() >= 1_000_000 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let id = self.entries.len();
            let child = if info.is_dir() {
                let file = open_child(dir, &name, true)?;
                if !same(&file.metadata()?, &info) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Some(file)
            } else {
                self.files += 1;
                self.bytes = self
                    .bytes
                    .checked_add(info.len())
                    .ok_or(io::ErrorKind::InvalidData)?;
                None
            };
            self.entries.push(Entry {
                name,
                parent,
                children: vec![],
                info,
            });
            self.entries[parent].children.push(id);
            if let Some(child) = child {
                self.scan(&child, id, depth + 1, len, cancel)?;
            }
        }
        Ok(())
    }
    fn open(&self, id: usize) -> io::Result<File> {
        if id == 0 {
            return self.root.try_clone();
        }
        let e = &self.entries[id];
        let file = open_child(&self.open(e.parent)?, &e.name, e.info.is_dir())?;
        if !same(&file.metadata()?, &e.info) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if e.info.is_file() {
            if !file.metadata()?.is_file() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return File::open(directory(&file));
        }
        Ok(file)
    }
    fn reply(&self, request: &[u8]) -> Result<Vec<u8>, Error> {
        let mut r = codec::Reader::new(request);
        let op = r.byte()?;
        let id = r.int()? as usize;
        let offset = r.long()?;
        r.done()?;
        let invalid = || codec::protocol("invalid workspace fetch");
        let e = self.entries.get(id).ok_or_else(invalid)?;
        let mut out = Writer::default();
        out.byte(0);
        match op {
            1 if e.info.is_dir() && offset <= e.children.len() as u64 => {
                let page = &e.children[offset as usize..];
                out.int(page.len().min(128) as u32);
                for &child in page.iter().take(128) {
                    let row = &self.entries[child];
                    out.int(child as u32);
                    out.text(&row.name)?;
                    out.int(row.info.mode());
                    out.long(if row.info.is_file() {
                        row.info.len()
                    } else {
                        0
                    });
                    out.long(row.info.mtime().max(0) as u64);
                }
            }
            2 if e.info.is_file() && offset < e.info.len() && offset % BLOCK as u64 == 0 => {
                let n = (e.info.len() - offset).min(BLOCK as u64) as usize;
                let mut bytes = vec![0; n];
                let read = self.open(id).and_then(|file| {
                    file.read_exact_at(&mut bytes, offset)?;
                    if !same(&file.metadata()?, &e.info) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    Ok(())
                });
                if read.is_err() {
                    return Ok(vec![1]);
                }
                out.0.extend(bytes);
            }
            _ => return Err(invalid()),
        }
        Ok(out.0)
    }
}
impl Helper<'_> {
    pub(crate) fn lazy(&self, mut body: Writer, wait: u32, path: &str) -> Result<Vec<u8>, Error> {
        if !cfg!(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )) {
            return Err(before(Error::new(
                "UNSUPPORTED",
                "lazy provider requires Linux descriptor paths",
            )));
        }
        let index = Index::new(path, self.cancelled).map_err(|e| {
            before(if (self.cancelled)() {
                super::cancelled()
            } else {
                Error::new("CONFIG_INVALID", format!("cannot index workspace: {e}"))
            })
        })?;
        let root = &index.entries[0].info;
        body.0.extend(Sha256::digest(format!(
            "{}:{}:{path}",
            root.dev(),
            root.ino()
        )));
        body.long(index.files);
        body.long(index.bytes);
        let channel = self.open_mux(true)?;
        channel.request(LAZY, body, wait + 15000, self.cancelled, |_, bytes| {
            let reply = Frame::encode(1, FETCH, index.reply(bytes)?)?;
            channel
                .writer
                .try_send(reply)
                .map_err(|_| super::unanswered())
        })
    }
}

#[cfg(all(
    test,
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod tests {
    use super::{BLOCK, Index, Writer, open_child};
    use std::os::unix::fs::symlink;
    use std::{fs, io};

    #[test]
    fn only_indexed_regular_files_survive_descriptor_checks() -> io::Result<()> {
        let base = std::env::temp_dir().join(format!("workspace-{}", crate::random::hex(16)?));
        let source = base.join("root");
        let dir = source.join("dir");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("file"), vec![7; BLOCK + 1])?;
        fs::write(base.join("file"), b"outside")?;
        symlink(&base, source.join("escape"))?;
        let index = Index::new(&source.to_string_lossy(), &|| false)?;
        assert_eq!(index.files, 1);
        for name in ["..", ".", "/", "dir/file", "../file"] {
            assert!(open_child(&index.root, name, false).is_err());
        }
        let fetch = |id, offset| {
            let mut w = Writer::default();
            w.byte(2);
            w.int(id);
            w.long(offset);
            index.reply(&w.0)
        };
        assert!(fetch(0, 0).is_err());
        assert!(fetch(3, 0).is_err());
        assert!(fetch(2, 1).is_err());
        assert!(fetch(2, u64::MAX).is_err());
        assert_eq!(fetch(2, 0).ok().map(|v| v.len()), Some(BLOCK + 1));
        assert_eq!(fetch(2, BLOCK as u64).ok(), Some(vec![0, 7]));
        fs::rename(&dir, base.join("moved"))?;
        symlink(&base, &dir)?;
        assert_eq!(fetch(2, 0).ok(), Some(vec![1]));
        fs::remove_dir_all(base)
    }
}
