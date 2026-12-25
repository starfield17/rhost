//! Bounded streaming literal and POSIX ERE matcher for Run log wakeup.
use super::ere::Nfa;
use crate::{domain::Recovery, remote::Error};
use serde_json::{Value, json};

pub(crate) const MAX_PATTERN_BYTES: usize = 4096;
pub(crate) const MAX_LINE_BYTES: usize = 1024;
const MAX_PENDING_BYTES: usize = 65536;
const PENDING_OVERLAP_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MatchMode {
    Fixed,
    Regex,
}

impl MatchMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Regex => "regex",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "fixed" => Ok(Self::Fixed),
            "regex" => Ok(Self::Regex),
            _ => Err(usage("match_mode must be fixed or regex")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MatchStream {
    Stdout,
    Stderr,
    Both,
}

impl MatchStream {
    pub(crate) fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "stdout" => Ok(Self::Stdout),
            "stderr" => Ok(Self::Stderr),
            "both" => Ok(Self::Both),
            _ => Err(usage("match_stream must be stdout, stderr, or both")),
        }
    }

    pub(crate) fn includes(self, which: u8) -> bool {
        matches!(
            (self, which),
            (Self::Stdout, 1) | (Self::Stderr, 2) | (Self::Both, 1 | 2)
        )
    }
}

pub(crate) fn usage(message: impl Into<String>) -> Error {
    Error::new("USAGE_ERROR", message).with_recovery(Recovery::invalid())
}

#[derive(Clone)]
pub(crate) struct MatchSpec {
    pattern: String,
    mode: MatchMode,
    stream: MatchStream,
    compiled: Compiled,
}

#[derive(Clone)]
enum Compiled {
    Fixed(Vec<u8>),
    Regex(Nfa),
}

impl MatchSpec {
    pub(crate) fn parse(
        pattern: &str,
        mode: Option<&str>,
        stream: Option<&str>,
    ) -> Result<Self, Error> {
        if pattern.is_empty()
            || pattern.len() > MAX_PATTERN_BYTES
            || pattern.contains(['\0', '\r', '\n'])
        {
            return Err(usage(
                "until_match must be 1..=4096 bytes without NUL, CR, or LF",
            ));
        }
        let mode = match mode {
            Some(raw) => MatchMode::parse(raw)?,
            None => MatchMode::Fixed,
        };
        let stream = match stream {
            Some(raw) => MatchStream::parse(raw)?,
            None => MatchStream::Both,
        };
        let compiled = match mode {
            MatchMode::Fixed => Compiled::Fixed(pattern.as_bytes().to_vec()),
            MatchMode::Regex => Compiled::Regex(Nfa::compile(pattern)?),
        };
        Ok(Self {
            pattern: pattern.to_owned(),
            mode,
            stream,
            compiled,
        })
    }

    pub(super) fn includes(&self, which: u8) -> bool {
        self.stream.includes(which)
    }

    #[cfg(test)]
    pub(crate) fn has_end_anchor(&self) -> bool {
        match &self.compiled {
            Compiled::Fixed(_) => false,
            Compiled::Regex(nfa) => nfa.has_end_anchor(),
        }
    }

    #[cfg(test)]
    pub(crate) fn find(&self, line: &[u8]) -> Option<(usize, usize)> {
        match &self.compiled {
            Compiled::Fixed(needle) => find_fixed(line, needle),
            Compiled::Regex(nfa) => nfa
                .progress()
                .scan(nfa, line, true, &|| false)
                .ok()
                .flatten(),
        }
    }

    pub(crate) fn unmatched_json(&self) -> Value {
        json!({
            "matched": false,
            "pattern": self.pattern,
            "mode": self.mode.as_str(),
            "stream": Value::Null,
            "offset": Value::Null,
            "next": Value::Null,
            "line": Value::Null,
            "truncated": false,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MatchHit {
    pub stream: &'static str,
    pub offset: u64,
    pub next: u64,
    pub line: String,
    pub truncated: bool,
}

impl MatchHit {
    pub(crate) fn to_json(&self, spec: &MatchSpec) -> Value {
        json!({
            "matched": true,
            "pattern": spec.pattern,
            "mode": spec.mode.as_str(),
            "stream": self.stream,
            "offset": self.offset,
            "next": self.next,
            "line": self.line,
            "truncated": self.truncated,
        })
    }
}

pub(crate) struct StreamScanner<'a> {
    spec: &'a MatchSpec,
    streams: [LineBuffer; 2],
}

struct LineBuffer {
    start: u64,
    dropped: usize,
    bytes: Vec<u8>,
    progress: Option<super::ere::Progress>,
}

impl LineBuffer {
    fn new(spec: &MatchSpec, start: u64) -> Self {
        Self {
            start,
            dropped: 0,
            bytes: Vec::new(),
            progress: match &spec.compiled {
                Compiled::Fixed(_) => None,
                Compiled::Regex(nfa) => Some(nfa.progress()),
            },
        }
    }

    fn reset(&mut self, start: u64) {
        self.start = start;
        self.dropped = 0;
        self.bytes.clear();
        if let Some(p) = &mut self.progress {
            p.reset();
        }
    }

    fn trim_overflow(&mut self) {
        if self.bytes.len() > MAX_PENDING_BYTES {
            let drop = self.bytes.len() - PENDING_OVERLAP_BYTES;
            self.bytes.drain(..drop);
            self.dropped += drop;
        }
    }

    fn pending(&self) -> usize {
        self.progress
            .as_ref()
            .map_or(0, |p| self.dropped + self.bytes.len() - p.offset)
    }

    fn evaluate(
        &mut self,
        spec: &MatchSpec,
        which: u8,
        end: bool,
        next: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<MatchHit>, Error> {
        let line = strip_cr(&self.bytes);
        let found = match (&spec.compiled, &mut self.progress) {
            (Compiled::Regex(nfa), Some(progress)) => {
                progress.scan(nfa, &line[progress.offset - self.dropped..], end, cancelled)?
            }
            (Compiled::Fixed(needle), _) => {
                find_fixed(line, needle).map(|(a, b)| (a + self.dropped, b + self.dropped))
            }
            _ => return Err(crate::helper::codec::protocol("missing matcher state")),
        };
        Ok(found.map(|(a, b)| {
            let pending = if end { 0 } else { self.pending() };
            let visible = &line[..line.len().min(self.bytes.len() - pending)];
            let (line, truncated) = bounded_snippet(
                visible,
                a.saturating_sub(self.dropped),
                b.saturating_sub(self.dropped),
            );
            MatchHit {
                stream: if which == 1 { "stdout" } else { "stderr" },
                offset: self.start + a as u64,
                next: next - pending as u64,
                line,
                truncated: truncated || self.dropped > 0,
            }
        }))
    }
}

impl<'a> StreamScanner<'a> {
    pub(crate) fn new(spec: &'a MatchSpec, stdout_from: u64, stderr_from: u64) -> Self {
        Self {
            spec,
            streams: [
                LineBuffer::new(spec, stdout_from),
                LineBuffer::new(spec, stderr_from),
            ],
        }
    }

    pub(super) fn pending(&self, index: usize) -> usize {
        self.streams[index].pending()
    }

    #[cfg(test)]
    pub(crate) fn push(&mut self, which: u8, chunk_from: u64, bytes: &[u8]) -> Option<MatchHit> {
        self.push_checked(which, chunk_from, bytes, &|| false)
            .unwrap_or_else(|e| panic!("{e:?}"))
    }

    pub(super) fn push_checked(
        &mut self,
        which: u8,
        mut chunk_from: u64,
        bytes: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<MatchHit>, Error> {
        if !self.spec.includes(which) {
            return Ok(None);
        }
        let buf = &mut self.streams[usize::from(which - 1)];
        for piece in bytes.split_inclusive(|&b| b == b'\n') {
            if cancelled() {
                return Err(super::wait::interrupted("REMOTE_COMMAND_CANCELLED"));
            }
            let next = chunk_from + piece.len() as u64;
            let end = piece.ends_with(b"\n");
            buf.bytes
                .extend_from_slice(piece.strip_suffix(b"\n").unwrap_or(piece));
            if let Some(hit) = buf.evaluate(self.spec, which, end, next, cancelled)? {
                return Ok(Some(hit));
            }
            if end {
                buf.reset(next);
            } else {
                buf.trim_overflow();
            }
            chunk_from = next;
        }
        Ok(None)
    }

    pub(crate) fn finish_eof(&mut self, out_eof: bool, err_eof: bool) -> Option<MatchHit> {
        for (idx, eof) in [out_eof, err_eof].into_iter().enumerate() {
            let buf = &mut self.streams[idx];
            let which = idx as u8 + 1;
            if eof && self.spec.includes(which) && !buf.bytes.is_empty() {
                let next = buf.start + (buf.dropped + buf.bytes.len()) as u64;
                let hit = buf
                    .evaluate(self.spec, which, true, next, &|| false)
                    .ok()
                    .flatten();
                buf.reset(next);
                if hit.is_some() {
                    return hit;
                }
            }
        }
        None
    }
}

fn strip_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn find_fixed(haystack: &[u8], needle: &[u8]) -> Option<(usize, usize)> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|pos| (pos, pos + needle.len()))
}

fn bounded_snippet(line: &[u8], match_start: usize, match_end: usize) -> (String, bool) {
    let raw = String::from_utf8_lossy(line);
    if raw.len() <= MAX_LINE_BYTES {
        return (raw.into_owned(), false);
    }
    let lo_byte = if match_end <= MAX_LINE_BYTES {
        0
    } else {
        match_start
            .saturating_sub(MAX_LINE_BYTES / 4)
            .min(line.len().saturating_sub(MAX_LINE_BYTES))
    };
    let mut lo = lo_byte;
    while lo < line.len() && (line[lo] & 0xc0) == 0x80 {
        lo += 1;
    }
    let hi_raw = (lo + MAX_LINE_BYTES).min(line.len());
    let mut slice = &line[lo..hi_raw];
    let cut = crate::shell::incomplete_utf8_suffix(slice);
    slice = &slice[..slice.len().saturating_sub(cut)];
    let mut text = String::from_utf8_lossy(slice).into_owned();
    while text.len() > MAX_LINE_BYTES {
        text.pop();
    }
    (text, true)
}
