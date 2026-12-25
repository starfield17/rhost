//! A private waited channel authorizes one destination. Never dial a host
//! supplied by a peer, even if the peer speaks valid RH02.
use super::{Frame, Helper, LISTEN, TCP_CLOSE, TCP_DATA, TCP_OPEN, Writer, codec};
use crate::remote::Error;
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::Duration,
};
const TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn destination_valid(value: &str) -> bool {
    value.rsplit_once(':').is_some_and(|(host, port)| {
        !host.is_empty()
            && host.len() <= 253
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            && port.parse::<u16>().is_ok_and(|n| n != 0)
    })
}

impl Helper<'_> {
    pub(crate) fn egress(
        &self,
        mut body: Writer,
        wait: u32,
        destination: String,
        isolated: bool,
    ) -> Result<Vec<u8>, Error> {
        let channel = self.open_mux(true)?;
        let mut reverse = channel
            .routing
            .reverse
            .lock()
            .map_err(|_| super::unanswered())?;
        *reverse = Some(Proxy {
            destination,
            writer: channel.writer.clone(),
            streams: HashMap::new(),
            active: Arc::new(AtomicBool::new(true)),
        });
        drop(reverse);
        let mut listen = Writer::default();
        if isolated {
            listen.byte(1);
        }
        let reply = channel.request(LISTEN, listen, 15000, self.cancelled, |_, _| {
            Err(super::unanswered())
        })?;
        let mut reader = codec::Reader::new(&reply);
        let port = reader.int()?;
        reader.done()?;
        if !(1..=65535).contains(&port) {
            return Err(codec::protocol("invalid proxy listener"));
        }
        body.int(port);
        channel.request(2, body, wait + 15000, self.cancelled, |_, _| {
            Err(super::unanswered())
        })
    }
}

pub(super) struct Proxy {
    destination: String,
    writer: SyncSender<Vec<u8>>,
    streams: HashMap<u64, SyncSender<Frame>>,
    active: Arc<AtomicBool>,
}
impl Drop for Proxy {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}
struct Peer {
    id: u64,
    writer: SyncSender<Vec<u8>>,
    active: Arc<AtomicBool>,
}
impl Peer {
    fn send(&self, kind: u32, bytes: &[u8]) -> io::Result<()> {
        if !self.active.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        for chunk in bytes.chunks(16384) {
            let frame = Frame::encode(self.id, kind, chunk.to_vec())
                .map_err(|_| io::ErrorKind::InvalidData)?;
            self.writer
                .send(frame)
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        Ok(())
    }
}
impl Proxy {
    pub(super) fn route(&mut self, frame: Frame) {
        let id = frame.id;
        if frame.kind == TCP_OPEN
            && frame.body.is_empty()
            && self.streams.len() < 64
            && !self.streams.contains_key(&id)
        {
            let (tx, rx) = mpsc::sync_channel(64);
            let peer = Peer {
                id,
                writer: self.writer.clone(),
                active: self.active.clone(),
            };
            let target = self.destination.clone();
            if std::thread::Builder::new()
                .spawn(move || {
                    let _ = serve(&peer, &target, rx);
                    let _ = peer.send(TCP_CLOSE, &[1]);
                })
                .is_ok()
            {
                self.streams.insert(id, tx);
                return;
            }
        } else if let Some(tx) = self.streams.get(&id) {
            let closed = frame.kind == TCP_CLOSE && frame.body.first() != Some(&1);
            if tx.try_send(frame).is_ok() {
                if closed {
                    self.streams.remove(&id);
                }
                return;
            }
        }
        self.streams.remove(&id);
        if let Ok(close) = Frame::encode(id, TCP_CLOSE, vec![0]) {
            let _ = self.writer.try_send(close);
        }
    }
}

// CONNECT switches to raw bytes. Plain HTTP uses origin form and asks the
// server to close after this request. Strip proxy-only headers.
fn request(header: &[u8], target: &str) -> Option<Vec<u8>> {
    let mut lines = std::str::from_utf8(header).ok()?.split("\r\n");
    let mut line = lines.next()?.split(' ');
    let (method, url, version) = (line.next()?, line.next()?, line.next()?);
    if line.next().is_some() || !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return None;
    }
    if method == "CONNECT" {
        return url.eq_ignore_ascii_case(target).then(Vec::new);
    }
    let uri = url.strip_prefix("http://")?;
    let split = uri.find(['/', '?']).unwrap_or(uri.len());
    let host = &uri[..split];
    if !host.eq_ignore_ascii_case(target) && !format!("{host}:80").eq_ignore_ascii_case(target) {
        return None;
    }
    let path = &uri[split..];
    let slash = if path.starts_with('/') { "" } else { "/" };
    let mut out =
        format!("{method} {slash}{path} {version}\r\nHost: {target}\r\nConnection: close\r\n");
    for line in lines.take_while(|s| !s.is_empty()) {
        let (name, _) = line.split_once(':')?;
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "host" | "proxy-authorization" | "proxy-connection" | "connection"
        ) {
            out.push_str(line);
            out.push_str("\r\n");
        }
    }
    out.push_str("\r\n");
    Some(out.into_bytes())
}

fn serve(peer: &Peer, target: &str, rx: Receiver<Frame>) -> io::Result<()> {
    let mut input = Vec::new();
    let offset = loop {
        let frame = rx
            .recv_timeout(TIMEOUT)
            .map_err(|_| io::ErrorKind::TimedOut)?;
        if frame.kind != TCP_DATA {
            return Ok(());
        }
        input.extend(frame.body);
        if let Some(n) = input.windows(4).position(|s| s == b"\r\n\r\n") {
            break n + 4;
        }
        if input.len() > 32768 {
            return Ok(());
        }
    };
    let Some(header) = request(&input[..offset], target) else {
        return peer.send(
            TCP_DATA,
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
        );
    };
    let mut socket = target
        .to_socket_addrs()?
        .find_map(|addr| {
            if !peer.active.load(Ordering::Acquire) {
                return None;
            }
            TcpStream::connect_timeout(&addr, TIMEOUT).ok()
        })
        .ok_or(io::ErrorKind::ConnectionRefused)?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    if header.is_empty() {
        peer.send(TCP_DATA, b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    } else {
        socket.write_all(&header)?;
    }
    socket.write_all(&input[offset..])?;
    let mut upstream = socket.try_clone()?;
    let done = Arc::new(AtomicBool::new(false));
    let stopped = done.clone();
    std::thread::Builder::new().spawn(move || {
        while !stopped.load(Ordering::Acquire) {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(f) if f.kind == TCP_DATA => {
                    if upstream.write_all(&f.body).is_err() {
                        break;
                    }
                }
                Ok(f) if f.kind == TCP_CLOSE && f.body.first() == Some(&1) => {
                    let _ = upstream.shutdown(Shutdown::Write);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ => break,
            }
        }
        let _ = upstream.shutdown(Shutdown::Both);
    })?;
    let mut buf = [0; 16384];
    while peer.active.load(Ordering::Acquire) {
        match socket.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if peer.send(TCP_DATA, &buf[..n]).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
    done.store(true, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authority_is_pinned_for_http_and_connect() {
        let host = "example.org:80";
        assert_eq!(
            request(b"CONNECT example.org:80 HTTP/1.1\r\n\r\n", host),
            Some(vec![])
        );
        assert!(request(b"CONNECT other:80 HTTP/1.1\r\n\r\n", host).is_none());
        assert!(request(b"GET http://example.org@other/ HTTP/1.1\r\n\r\n", host).is_none());
        assert_eq!(
            request(
                b"GET http://example.org/x HTTP/1.1\r\nProxy-Authorization: secret\r\n\r\n",
                host
            ),
            Some(b"GET /x HTTP/1.1\r\nHost: example.org:80\r\nConnection: close\r\n\r\n".to_vec())
        );
    }
}
