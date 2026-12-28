//! One request to a program on this PC. HTTP/1.0 keeps the answer in one piece.
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};

/// Windows tries a closed port again for two seconds. An open one answers at once.
const KNOCK: Duration = Duration::from_millis(400);
const PATIENCE: Duration = Duration::from_secs(30);
/// Longer than any sentence.
const MOST: u64 = 64 << 20;

pub fn get(port: u16, path: &str) -> io::Result<Vec<u8>> {
    ask(port, "GET", path, &[])
}
pub fn post(port: u16, path: &str, body: &[u8]) -> io::Result<Vec<u8>> {
    ask(port, "POST", path, body)
}

fn ask(port: u16, method: &str, path: &str, body: &[u8]) -> io::Result<Vec<u8>> {
    let place = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut line = TcpStream::connect_timeout(&place, KNOCK)?;
    line.set_read_timeout(Some(PATIENCE))?;
    line.set_write_timeout(Some(PATIENCE))?;
    line.set_nodelay(true)?;
    let mut whole = format!(
        "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    whole.extend(body);
    line.write_all(&whole)?;
    answer(line)
}
fn answer(line: impl Read) -> io::Result<Vec<u8>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "an answer that is not HTTP");
    let mut all = Vec::new();
    let mut line = line.take(MOST);
    let mut block = [0; 16 << 10];
    let end = loop {
        if let Some(at) = all.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let n = line.read(&mut block)?;
        if n == 0 || all.len() > 64 << 10 {
            return Err(bad());
        }
        all.extend(&block[..n]);
    };
    let head = String::from_utf8_lossy(&all[..end]).into_owned();
    let mut lines = head.lines();
    let code = lines.next().and_then(|l| l.split(' ').nth(1));
    let code: u16 = code.and_then(|c| c.parse().ok()).ok_or_else(bad)?;
    let length = lines.find_map(|l| {
        let (name, value) = l.split_once(':')?;
        let named = name.eq_ignore_ascii_case("content-length");
        named.then(|| value.trim().parse::<usize>().ok())?
    });
    all.drain(..end + 4);
    // Not every program closes the connection by itself.
    while length.is_none_or(|l| all.len() < l) {
        let n = line.read(&mut block)?;
        if n == 0 {
            break;
        }
        all.extend(&block[..n]);
    }
    if length.is_some_and(|l| all.len() < l) {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if let Some(l) = length {
        all.truncate(l);
    }
    if code != 200 {
        let why: String = String::from_utf8_lossy(&all).chars().take(200).collect();
        return Err(io::Error::other(format!("HTTP {code} {why}")));
    }
    Ok(all)
}

/// For a value in an address.
pub fn escape(text: &str) -> String {
    let one = |b: u8| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(b).into(),
        _ => format!("%{b:02X}"),
    };
    text.bytes().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn answers_are_taken_whole_or_not_at_all() {
        let ok = b"HTTP/1.1 200 OK\r\ncontent-LENGTH: 3\r\n\r\nabcdef";
        assert_eq!(answer(&ok[..]).unwrap(), b"abc");
        assert_eq!(answer(&b"HTTP/1.0 200 OK\r\n\r\nabc"[..]).unwrap(), b"abc");
        assert!(answer(&ok[..ok.len() - 4]).is_err());
        let no = answer(&b"HTTP/1.1 422 No\r\nContent-Length: 5\r\n\r\nvoice"[..]);
        assert_eq!(no.unwrap_err().to_string(), "HTTP 422 voice");
        assert!(answer(&b"SSH-2.0\r\n"[..]).is_err());
        assert_eq!(escape("声 a"), "%E5%A3%B0%20a");
    }
}
