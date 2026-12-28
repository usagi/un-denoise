//! A small web server for programs on this PC: a page for streaming software, the text as JSON,
//! and the same JSON over a WebSocket at every change. Nothing can be changed through it.
use serde::Serialize;
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

/// Ordered, live-only captions. Clients must blank their display on disconnect.
pub const TOPIC: &str = "captions/v1";
pub struct CaptionsLink {
    sender: Option<tokio::sync::mpsc::UnboundedSender<(String, bool)>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl CaptionsLink {
    pub fn open(name: &str) -> io::Result<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let feed = un_link::Feed::default();
        let mut routes = un_link::Routes::default();
        routes.expose(TOPIC, &feed, None)?;
        let server = {
            let _entered = rt.enter();
            un_link::local::serve(name, routes)?
        };
        let (sender, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, bool)>();
        let worker = thread::Builder::new()
            .name("Caption link".into())
            .spawn(move || {
                rt.block_on(async move {
                    let mut visible = false;
                    loop {
                        let next = if visible {
                            tokio::time::timeout(Duration::from_secs(5), rx.recv())
                                .await
                                .unwrap_or_else(|_| Some((String::new(), true)))
                        } else {
                            rx.recv().await
                        };
                        let Some((text, last)) = next else { break };
                        visible = !text.is_empty();
                        let kind = if !visible {
                            "clear"
                        } else if last {
                            "final"
                        } else {
                            "partial"
                        };
                        let data = serde_json::json!({"v":1,"kind":kind,"text":text});
                        if feed.event(data.to_string()).is_err() {
                            break;
                        }
                    }
                    let _ = server.shutdown().await;
                })
            })?;
        Ok(Self {
            sender: Some(sender),
            worker: Some(worker),
        })
    }
    pub fn write(&self, text: &str, last: bool) {
        if let Some(tx) = &self.sender {
            let _ = tx.send((text.to_owned(), last));
        }
    }
}
impl Drop for CaptionsLink {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

const PAGE: &str = include_str!("page.html");
/// Finished sentences that are kept, in memory only.
const KEPT: usize = 4;
const MOST_GUESTS: usize = 16;
const LONGEST_HEAD: usize = 8192;

#[derive(Default, Serialize)]
struct Text {
    v: u32,
    /// Finished sentences since the start. It tells a new one that reads like the last.
    count: u64,
    lines: VecDeque<String>,
    /// The sentence that is being spoken. It may still change.
    now: String,
}
#[derive(Default)]
struct Inner {
    text: Mutex<(u64, Text)>,
    changed: Condvar,
    guests: AtomicUsize,
}
#[derive(Clone, Default)]
pub struct Board(Arc<Inner>);
impl Board {
    fn lock(&self) -> MutexGuard<'_, (u64, Text)> {
        self.0.text.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn write(&self, text: &str, last: bool) {
        let mut g = self.lock();
        g.0 += 1;
        if last {
            g.1.now.clear();
            if !text.is_empty() {
                g.1.count += 1;
                g.1.lines.push_back(text.into());
                if g.1.lines.len() > KEPT {
                    g.1.lines.pop_front();
                }
            }
        } else {
            g.1.now = text.into();
        }
        self.0.changed.notify_all();
    }
    fn json(&self) -> (u64, String) {
        let mut g = self.lock();
        g.1.v = 1;
        (g.0, serde_json::to_string(&g.1).unwrap_or_default())
    }
    /// Waits for something newer. None after a while without any.
    fn newer(&self, than: u64) -> Option<(u64, String)> {
        let wait = |g: &mut (u64, Text)| g.0 == than;
        let limit = Duration::from_secs(5);
        let (g, _) = (self.0.changed)
            .wait_timeout_while(self.lock(), limit, wait)
            .unwrap_or_else(|e| e.into_inner());
        let new = g.0 != than;
        drop(g);
        new.then(|| self.json())
    }
}

/// Listens in the background. Zero takes any free port.
pub fn serve(port: u16, board: Board) -> io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let port = listener.local_addr()?.port();
    thread::Builder::new().name("Web".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            if board.0.guests.fetch_add(1, Relaxed) >= MOST_GUESTS {
                board.0.guests.fetch_sub(1, Relaxed);
                continue;
            }
            let guest = board.clone();
            let started = thread::Builder::new().name("Guest".into()).spawn(move || {
                let _ = answer(stream, port, &guest);
                guest.0.guests.fetch_sub(1, Relaxed);
            });
            if started.is_err() {
                board.0.guests.fetch_sub(1, Relaxed);
            }
        }
    })?;
    Ok(port)
}

/// What follows the name of a header.
fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}
/// The text is what the user says. A web site opened in a browser on this PC must not read it,
/// neither directly nor through a name that it lets point here.
fn trusted(head: &str, port: u16) -> bool {
    let own = |host: &str| {
        let name = host.strip_suffix(&format!(":{port}"));
        name.is_some_and(|n| n == "127.0.0.1" || n.eq_ignore_ascii_case("localhost"))
    };
    let from = |o: &str| {
        // The second one is a page that OBS opened from a file.
        o.strip_prefix("http://").is_some_and(own) || o == "http://absolute"
    };
    header(head, "host").is_some_and(own)
        && header(head, "origin").is_none_or(from)
        && header(head, "sec-fetch-site").is_none_or(|s| s != "cross-site")
}

fn answer(mut stream: TcpStream, port: u16, board: &Board) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        if head.len() == LONGEST_HEAD || stream.read(&mut byte)? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut words = head.split_whitespace();
    let (method, target) = (words.next(), words.next().unwrap_or_default());
    let path = target.split('?').next().unwrap_or_default();
    let (status, kind, body) = match path {
        _ if !trusted(&head, port) => ("403 Forbidden", "text/plain", "not from here".into()),
        _ if method != Some("GET") => ("405 Method Not Allowed", "text/plain", String::new()),
        "/" => ("200 OK", "text/html; charset=utf-8", PAGE.to_string()),
        "/v1/captions" => ("200 OK", "application/json", board.json().1),
        "/v1/live" => match header(&head, "sec-websocket-key") {
            Some(key) => return live(stream, key, board),
            None => ("426 Upgrade Required", "text/plain", "a WebSocket".into()),
        },
        _ => ("404 Not Found", "text/plain", String::new()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn live(mut stream: TcpStream, key: &str, board: &Board) -> io::Result<()> {
    let accept = base64(&sha1(
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ));
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    )?;
    stream.set_nodelay(true)?;
    // What a guest sends is only read to notice that it left.
    let mut ears = stream.try_clone()?;
    ears.set_read_timeout(Some(Duration::from_millis(1)))?;
    let mut now = Some(board.json());
    let mut seen = 0;
    loop {
        match &now {
            Some((at, text)) => {
                seen = *at;
                stream.write_all(&frame(1, text.as_bytes()))?;
            }
            None => stream.write_all(&frame(9, b""))?,
        }
        let mut sent = [0u8; 512];
        match ears.read(&mut sent) {
            Ok(0) => return Ok(()),
            // Closing.
            Ok(_) if sent[0] & 15 == 8 => return stream.write_all(&frame(8, b"")),
            Err(e)
                if !matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(e);
            }
            _ => {}
        }
        now = board.newer(seen);
    }
}
fn frame(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0x80 | kind];
    match data.len() {
        n @ 0..126 => f.push(n as u8),
        n @ 126..=0xffff => {
            f.push(126);
            f.extend((n as u16).to_be_bytes());
        }
        n => {
            f.push(127);
            f.extend((n as u64).to_be_bytes());
        }
    }
    f.extend(data);
    f
}

/// Only for the greeting of a WebSocket, which asks for it. It protects nothing.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h = [
        0x67452301u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    let mut all = data.to_vec();
    all.push(0x80);
    while all.len() % 64 != 56 {
        all.push(0);
    }
    all.extend((data.len() as u64 * 8).to_be_bytes());
    for block in all.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (w, b) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *w = u32::from_be_bytes(*b);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, w) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => (b & c | !b & d, 0x5a827999),
                1 => (b ^ c ^ d, 0x6ed9eba1),
                2 => (b & c | b & d | c & d, 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6u32),
            };
            let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e);
            (e, d, c, b, a) = (
                d,
                c,
                b.rotate_left(30),
                a,
                next.wrapping_add(k).wrapping_add(*w),
            );
        }
        for (h, x) in h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(x);
        }
    }
    let mut out = [0; 20];
    for (out, h) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *out = h.to_be_bytes();
    }
    out
}
fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for part in data.chunks(3) {
        let at = |i: usize| u32::from(part.get(i).copied().unwrap_or(0));
        let bits = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            text.push(if i <= part.len() {
                LETTERS[(bits >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_captions_keep_repeated_finals_and_withdrawals_in_order() {
        let name = format!("undenoise-test-{}", std::process::id());
        let link = CaptionsLink::open(&name).unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let wait = Duration::from_secs(3);
                let mut sub = un_link::local::subscribe(&name, TOPIC, wait).await.unwrap();
                let steps = [
                    ("あ", "partial"),
                    ("あい", "final"),
                    ("あい", "final"),
                    ("x", "partial"),
                    ("", "clear"),
                ];
                for (text, kind) in steps {
                    link.write(text, kind != "partial");
                }
                for (i, (text, kind)) in steps.into_iter().enumerate() {
                    let msg = tokio::time::timeout(wait, sub.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(msg.sequence, i as u64 + 1);
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&msg.data).unwrap(),
                        serde_json::json!({"v":1,"kind":kind,"text":text})
                    );
                }
            });
    }
    fn ask(port: u16, head: &str) -> String {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(head.replace("PORT", &port.to_string()).as_bytes())
            .unwrap();
        let mut all = String::new();
        s.read_to_string(&mut all).unwrap();
        all
    }
    #[test]
    fn programs_here_read_the_text_and_web_sites_do_not() {
        let board = Board::default();
        let port = serve(0, board.clone()).unwrap();
        for i in 0..6 {
            board.write("途中", false);
            board.write(&format!("文\"{i}"), true);
        }
        board.write("いま", false);
        let good = "GET /v1/captions HTTP/1.1\r\nHost: 127.0.0.1:PORT\r\n\r\n";
        let all = ask(port, good);
        let body = all.split_once("\r\n\r\n").unwrap().1;
        let json: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!((&json["count"], &json["now"]), (&6.into(), &"いま".into()));
        assert_eq!(
            json["lines"],
            serde_json::json!(["文\"2", "文\"3", "文\"4", "文\"5"])
        );
        assert!(
            ask(
                port,
                "GET /?size=9 HTTP/1.1\r\nhost: LocalHost:PORT\r\n\r\n"
            )
            .contains("<html")
        );
        for (bad, status) in [
            ("GET / HTTP/1.1\r\nHost: evil.example:PORT\r\n\r\n", "403"),
            ("GET / HTTP/1.1\r\n\r\n", "403"),
            (
                "GET /v1/live HTTP/1.1\r\nHost: 127.0.0.1:PORT\r\nOrigin: https://evil.example\r\nSec-WebSocket-Key: x\r\n\r\n",
                "403",
            ),
            (
                "GET /v1/live HTTP/1.1\r\nHost: 127.0.0.1:PORT\r\nOrigin: null\r\nSec-WebSocket-Key: x\r\n\r\n",
                "403",
            ),
            ("POST / HTTP/1.1\r\nHost: 127.0.0.1:PORT\r\n\r\n", "405"),
            ("GET /x HTTP/1.1\r\nHost: 127.0.0.1:PORT\r\n\r\n", "404"),
        ] {
            assert!(
                ask(port, bad).starts_with(&format!("HTTP/1.1 {status}")),
                "{bad}"
            );
        }
        assert!(serve(port, board).is_err());
    }
    #[test]
    fn a_web_socket_gets_every_change() {
        let board = Board::default();
        let port = serve(0, board.clone()).unwrap();
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(s, "GET /v1/live HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            s.read_exact(&mut b).unwrap();
            head.push(b[0]);
        }
        // The example of RFC 6455.
        assert!(
            String::from_utf8(head)
                .unwrap()
                .contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
        );
        let mut next = || {
            let mut b = [0; 2];
            s.read_exact(&mut b).unwrap();
            assert_eq!(b[0], 0x81);
            let mut n = usize::from(b[1]);
            if n == 126 {
                s.read_exact(&mut b).unwrap();
                n = usize::from(u16::from_be_bytes(b));
            }
            let mut text = vec![0; n];
            s.read_exact(&mut text).unwrap();
            String::from_utf8(text).unwrap()
        };
        assert!(next().contains(r#""now":"""#));
        board.write("こんにちは", false);
        assert!(next().contains(r#""now":"こんにちは""#));
        board.write(&"長".repeat(60), true);
        assert!(next().contains(r#""count":1"#));
        // Masked close.
        s.write_all(&[0x88, 0x80, 0, 0, 0, 0]).unwrap();
        board.write("a", false);
        let mut rest = Vec::new();
        s.read_to_end(&mut rest).unwrap();
        assert_eq!(rest[rest.len() - 2..], [0x88, 0]);
    }
}
