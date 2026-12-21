//! The Get object (`Get`): downloads a web page as text. Games use it to check for a newer
//! version: action 0 requests a URL, condition 0 is "request completed" and expression 0
//! the page's text (inferred from use).
//!
//! The request runs on a thread. Plain `http://` addresses are fetched (with HTTP/1.0, so
//! the reply is never chunked, following up to three redirects); `https://` and failed
//! requests never complete, as the original behaves offline. The "completed" event fires
//! for the whole tick the reply arrives in (a game tests it in more than one event).

use super::Extension;
use crate::ctf_loader::events::Comparison;
use crate::runtime::files::SaveFs;
use crate::runtime::value::Value;
use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

pub struct Get {
    tick: Rc<Cell<u64>>,
    pending: RefCell<Option<Receiver<String>>>,
    content: RefCell<String>,
    done_at: Cell<Option<u64>>,
}

impl Get {
    pub fn new(tick: Rc<Cell<u64>>) -> Self {
        Self { tick, pending: RefCell::new(None), content: RefCell::new(String::new()), done_at: Cell::new(None) }
    }

    /// Pick up a finished request.
    fn poll(&self) {
        let got = self.pending.borrow().as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(text) = got {
            *self.pending.borrow_mut() = None;
            *self.content.borrow_mut() = text;
            self.done_at.set(Some(self.tick.get()));
        }
    }
}

/// `http://host[:port]/path` -> (host, port, path).
fn split_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.trim().strip_prefix("http://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (hostport, 80),
    };
    (!host.is_empty()).then(|| (host.to_string(), port, path.to_string()))
}

/// Fetch a page's body (None on any failure).
pub fn http_get(url: &str) -> Option<String> {
    use std::net::ToSocketAddrs;
    let mut url = url.to_string();
    for _ in 0..4 {
        let (host, port, path) = split_url(&url)?;
        let addr = (host.as_str(), port).to_socket_addrs().ok()?.next()?;
        let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(10)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(15))).ok()?;
        let req = format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: KlikCore\r\nAccept: */*\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).ok()?;
        let mut buf = Vec::new();
        s.take(4 << 20).read_to_end(&mut buf).ok()?;
        let split = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&buf[..split]).to_string();
        let status: u16 = head.split_whitespace().nth(1)?.parse().ok()?;
        if (300..400).contains(&status) {
            let loc = head.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case("location").then(|| v.trim().to_string())
            })?;
            url = if loc.starts_with('/') { format!("http://{host}:{port}{loc}") } else { loc };
            continue;
        }
        if status != 200 {
            return None;
        }
        return Some(String::from_utf8_lossy(&buf[split + 4..]).to_string());
    }
    None
}

impl Extension for Get {
    fn condition(&self, idx: usize, _: &[Value], _: Comparison, _: &SaveFs) -> Option<bool> {
        self.poll();
        match idx {
            0 => Some(self.done_at.get() == Some(self.tick.get())),
            1 => Some(self.pending.borrow().is_some()),
            // Timeout: a request that fails stays pending, as when offline.
            2 => Some(false),
            _ => None,
        }
    }

    fn action(&mut self, idx: usize, args: &[Value], _: &SaveFs) -> bool {
        // 2-6: headers, user, password, timeout, user agent: not sent. (1, POST data, isn't done.)
        if (2..=6).contains(&idx) {
            return true;
        }
        if idx != 0 {
            return false;
        }
        let url = args.first().map(Value::as_string).unwrap_or_default();
        let (tx, rx) = channel();
        *self.pending.borrow_mut() = Some(rx);
        std::thread::spawn(move || {
            if let Some(text) = http_get(&url) {
                let _ = tx.send(text);
            }
        });
        true
    }

    fn expression(&self, idx: usize, args: &[Value], _: &SaveFs) -> Option<Value> {
        self.poll();
        match idx {
            0 => Some(Value::Str(self.content.borrow().clone())),
            1 => {
                let text = args.first().map(Value::as_string).unwrap_or_default();
                let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
                Some(Value::Str(text.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()))
            }
            // Only successful replies are kept.
            2 => Some(Value::Int(if self.done_at.get().is_some() { 200 } else { 0 })),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_split() {
        assert_eq!(split_url("http://a.b/c.html"), Some(("a.b".into(), 80, "/c.html".into())));
        assert_eq!(split_url("http://a.b:8080"), Some(("a.b".into(), 8080, "/".into())));
        assert_eq!(split_url("https://a.b/"), None);
    }
}
