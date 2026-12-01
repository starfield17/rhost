use super::{invalid, transfer_error, tree::Tree};
use crate::remote::Error;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

const BLOCK: usize = 512;

fn numeric(field: &mut [u8], n: u64) -> io::Result<()> {
    let digits = format!("{n:0width$o}", width = field.len() - 1);
    if digits.len() >= field.len() {
        return Err(io::Error::other("tar numeric field overflow"));
    }
    field[..digits.len()].copy_from_slice(digits.as_bytes());
    Ok(())
}

fn header(out: &mut impl Write, path: &str, size: u64, mode: u64, kind: u8) -> io::Result<()> {
    let mut header = [0; BLOCK];
    header[..path.len()].copy_from_slice(path.as_bytes());
    numeric(&mut header[100..108], mode)?;
    numeric(&mut header[108..116], 0)?;
    numeric(&mut header[116..124], 0)?;
    numeric(&mut header[124..136], size)?;
    numeric(&mut header[136..148], 0)?;
    header[148..156].fill(b' ');
    header[156] = kind;
    header[257..265].copy_from_slice(b"ustar\x0000");
    let checksum: u64 = header.iter().map(|b| u64::from(*b)).sum();
    header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
    out.write_all(&header)
}

fn pad(size: u64) -> usize {
    ((BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64) as usize
}

fn pax(out: &mut String, key: &str, value: &str) {
    let body = format!(" {key}={value}\n");
    let mut size = body.len() + 1;
    loop {
        let actual = body.len() + size.to_string().len();
        if size == actual {
            out.push_str(&format!("{size}{body}"));
            break;
        }
        size = actual;
    }
}

pub(super) fn pack(
    tree: &Tree,
    mut out: impl Write,
    check: &dyn Fn() -> Result<(), Error>,
) -> Result<(), Error> {
    let zeroes = [0; BLOCK * 2];
    for (index, entry) in tree.entries.iter().enumerate() {
        check()?;
        let long = entry.path.len() > 100 || !entry.path.is_ascii();
        let large = entry.size >= 1 << 33;
        let mut extra = String::new();
        if long {
            pax(&mut extra, "path", &entry.path);
        }
        if large {
            pax(&mut extra, "size", &entry.size.to_string());
        }
        if !extra.is_empty() {
            let size = extra.len() as u64;
            header(&mut out, &format!("PaxHeaders/{index}"), size, 0o644, b'x')
                .map_err(transfer_error)?;
            out.write_all(extra.as_bytes()).map_err(transfer_error)?;
            out.write_all(&zeroes[..pad(size)])
                .map_err(transfer_error)?;
        }
        let path = if long { "PaxFile" } else { &entry.path };
        let mode = if entry.executable { 0o755 } else { 0o644 };
        header(
            &mut out,
            path,
            if large { 0 } else { entry.size },
            mode,
            b'0',
        )
        .map_err(transfer_error)?;
        let mut file = File::open(tree.root.path().join(&entry.path)).map_err(transfer_error)?;
        copy(&mut file, &mut out, entry.size, check)?;
        out.write_all(&zeroes[..pad(entry.size)])
            .map_err(transfer_error)?;
    }
    out.write_all(&zeroes).map_err(transfer_error)
}

fn copy(
    input: &mut impl Read,
    output: &mut impl Write,
    mut left: u64,
    check: &dyn Fn() -> Result<(), Error>,
) -> Result<(), Error> {
    let mut buffer = [0; 64 * 1024];
    while left > 0 {
        check()?;
        let n = left.min(buffer.len() as u64) as usize;
        input.read_exact(&mut buffer[..n]).map_err(transfer_error)?;
        output.write_all(&buffer[..n]).map_err(transfer_error)?;
        left -= n as u64;
    }
    Ok(())
}

fn string(bytes: &[u8]) -> Result<&str, Error> {
    std::str::from_utf8(bytes.split(|b| *b == 0).next().unwrap_or_default()).map_err(transfer_error)
}

fn number(bytes: &[u8]) -> Result<u64, Error> {
    if bytes.first() == Some(&0x80) {
        return bytes[1..].iter().try_fold(0u64, |value, byte| {
            value
                .checked_mul(256)
                .and_then(|value| value.checked_add(u64::from(*byte)))
                .ok_or_else(|| transfer_error("tar number overflows"))
        });
    }
    let value = string(bytes)?.trim();
    if value.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(value, 8).map_err(transfer_error)
}

#[derive(Default)]
struct Extended {
    path: Option<String>,
    size: Option<u64>,
}

impl Extended {
    fn read(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let mut left = bytes;
        while !left.is_empty() {
            let space = left
                .iter()
                .position(|b| *b == b' ')
                .ok_or_else(|| transfer_error("invalid PAX length"))?;
            let size = std::str::from_utf8(&left[..space])
                .map_err(transfer_error)?
                .parse::<usize>()
                .map_err(transfer_error)?;
            if size <= space + 2 || size > left.len() || left[size - 1] != b'\n' {
                return Err(transfer_error("invalid PAX record"));
            }
            let record = std::str::from_utf8(&left[space + 1..size - 1]).map_err(transfer_error)?;
            match record.split_once('=') {
                Some(("path", value)) => self.path = Some(value.into()),
                Some(("size", value)) => self.size = Some(value.parse().map_err(transfer_error)?),
                _ => {}
            }
            left = &left[size..];
        }
        Ok(())
    }
}

pub(super) fn unpack(
    mut input: impl Read,
    root: &Path,
    check: &dyn Fn() -> Result<(), Error>,
) -> Result<(), Error> {
    let mut block = [0u8; BLOCK];
    let mut extra = Extended::default();
    loop {
        check()?;
        input.read_exact(&mut block).map_err(transfer_error)?;
        if block.iter().all(|b| *b == 0) {
            input.read_exact(&mut block).map_err(transfer_error)?;
            if block.iter().all(|b| *b == 0) {
                return Ok(());
            }
            return Err(transfer_error("invalid tar end marker"));
        }
        let checksum = number(&block[148..156])?;
        let actual: u64 = block
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    u64::from(*b)
                }
            })
            .sum();
        if actual != checksum {
            return Err(transfer_error("invalid tar checksum"));
        }
        let mut size = number(&block[124..136])?;
        let kind = block[156];
        if matches!(kind, b'x' | b'g' | b'L' | b'K') {
            if size > 1024 * 1024 {
                return Err(transfer_error("tar extended header exceeds 1 MiB"));
            }
            let mut data = vec![0; size as usize];
            input.read_exact(&mut data).map_err(transfer_error)?;
            match kind {
                b'x' => extra.read(&data)?,
                b'L' => extra.path = Some(string(&data)?.to_owned()),
                b'g' => {
                    let mut global = Extended::default();
                    global.read(&data)?;
                    if global.path.is_some() || global.size.is_some() {
                        return Err(transfer_error("global PAX path or size is unsupported"));
                    }
                }
                _ => {}
            }
        } else {
            let path = match extra.path.take() {
                Some(path) => path,
                None => {
                    let name = string(&block[..100])?;
                    let prefix = if &block[257..263] == b"ustar\0" {
                        string(&block[345..500])?
                    } else {
                        ""
                    };
                    if prefix.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{prefix}/{name}")
                    }
                }
            };
            size = extra.size.take().unwrap_or(size);
            let rel = super::relative(&path, true)
                .map_err(|_| invalid("archive path escapes the destination"))?;
            let destination = root.join(&rel);
            match kind {
                b'5' if size == 0 => fs::create_dir_all(destination).map_err(transfer_error)?,
                0 | b'0' if !rel.is_empty() => {
                    if let Some(parent) = destination.parent() {
                        fs::create_dir_all(parent).map_err(transfer_error)?;
                    }
                    let mode = if number(&block[100..108])? & 0o111 != 0 {
                        0o755
                    } else {
                        0o644
                    };
                    let mut file = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(mode)
                        .open(&destination)
                        .map_err(transfer_error)?;
                    copy(&mut input, &mut file, size, check)?;
                    file.set_permissions(fs::Permissions::from_mode(mode))
                        .map_err(transfer_error)?;
                }
                _ => copy(&mut input, &mut io::sink(), size, check)?,
            }
        }
        input
            .read_exact(&mut block[..pad(size)])
            .map_err(transfer_error)?;
    }
}
