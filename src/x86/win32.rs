//! The Windows and C library functions plugins can call, written from their public
//! documentation. Files go through the game's save folder; there is no network, no other
//! programs, no registry and no windows (those calls answer "not there").

use super::cpu::{EAX, EBP, EBX, ECX, EDI, EDX, ESI, ESP};
use super::{Fault, Machine};

type R<T> = Result<T, Fault>;

pub struct Def {
    pub name: &'static str,
    /// Arguments the function takes off the stack itself (0 for the C library's, whose
    /// callers do that).
    pub args: i32,
    pub run: fn(&mut Machine) -> R<u32>,
}

pub struct OpenFile {
    path: String,
    data: Vec<u8>,
    pos: usize,
    writes: bool,
    changed: bool,
    eof: bool,
}

pub fn find(name: &str) -> Option<&'static Def> {
    static INDEX: std::sync::OnceLock<std::collections::HashMap<&'static str, &'static Def>> = std::sync::OnceLock::new();
    INDEX.get_or_init(|| DEFS.iter().map(|d| (d.name, d)).collect()).get(name).copied()
}

/// Windows-1252, the character set of non-Unicode plugins in Western versions.
const HIGH: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–',
    '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

pub fn from_ansi(b: &[u8]) -> String {
    b.iter().map(|&c| if (0x80..0xa0).contains(&c) { HIGH[c as usize - 0x80] } else { c as char }).collect()
}

pub fn ansi(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| match c as u32 {
            v @ (0..=0x7f | 0xa0..=0xff) => v as u8,
            _ => HIGH.iter().position(|&h| h == c).map_or(b'?', |i| 0x80 + i as u8),
        })
        .collect()
}

fn lower(c: u8) -> u8 {
    c.to_ascii_lowercase()
}

/// Order of two strings as C compares them.
fn order<T: Ord>(a: &[T], b: &[T]) -> u32 {
    a.cmp(b) as i32 as u32
}

/// The number at the start of a string, as atoi / strtol read it, and how long it was.
fn leading_int(s: &str, base: u32) -> (i64, usize) {
    let t = s.trim_start();
    let mut at = s.len() - t.len();
    let neg = t.starts_with('-');
    if t.starts_with(['-', '+']) {
        at += 1;
    }
    let mut base = base;
    let hex = s[at..].starts_with("0x") || s[at..].starts_with("0X");
    if hex && (base == 0 || base == 16) {
        at += 2;
        base = 16;
    } else if base == 0 {
        base = if s[at..].starts_with('0') { 8 } else { 10 };
    }
    let mut v = 0i64;
    let mut n = 0;
    for c in s[at..].chars() {
        let Some(d) = c.to_digit(base.clamp(2, 36)) else { break };
        v = v.saturating_mul(base as i64).saturating_add(d as i64);
        n += 1;
    }
    (if neg { -v } else { v }, if n == 0 { 0 } else { at + n })
}

fn leading_float(s: &str) -> (f64, usize) {
    let t = s.trim_start();
    let skip = s.len() - t.len();
    let b = t.as_bytes();
    let mut n = usize::from(matches!(b.first(), Some(b'-' | b'+')));
    while b.get(n).is_some_and(u8::is_ascii_digit) {
        n += 1;
    }
    if b.get(n) == Some(&b'.') {
        n += 1;
        while b.get(n).is_some_and(u8::is_ascii_digit) {
            n += 1;
        }
    }
    if matches!(b.get(n), Some(b'e' | b'E')) {
        let mut k = n + 1 + usize::from(matches!(b.get(n + 1), Some(b'-' | b'+')));
        if b.get(k).is_some_and(u8::is_ascii_digit) {
            while b.get(k).is_some_and(u8::is_ascii_digit) {
                k += 1;
            }
            n = k;
        }
    }
    match t[..n].parse() {
        Ok(v) => (v, skip + n),
        Err(_) => (0.0, 0),
    }
}

fn digits(mut v: u64, base: u32) -> String {
    let mut out = Vec::new();
    loop {
        out.push(char::from_digit((v % base as u64) as u32, base).unwrap_or('0'));
        v /= base as u64;
        if v == 0 {
            return out.iter().rev().collect();
        }
    }
}

/// `%g`: the shorter of the plain and exponent forms.
fn general(v: f64, precision: usize, keep_zeros: bool) -> String {
    let p = precision.max(1);
    if v == 0.0 {
        return "0".into();
    }
    let e = format!("{:.*e}", p - 1, v);
    let x: i32 = e.split_once('e').and_then(|(_, x)| x.parse().ok()).unwrap_or(0);
    let trim = |s: String| {
        if keep_zeros || !s.contains('.') { s } else { s.trim_end_matches('0').trim_end_matches('.').to_string() }
    };
    if x < -4 || x >= p as i32 {
        let (m, _) = e.split_once('e').unwrap_or((&e, ""));
        format!("{}e{}{:03}", trim(m.to_string()), if x < 0 { '-' } else { '+' }, x.abs())
    } else {
        trim(format!("{:.*}", (p as i32 - 1 - x).max(0) as usize, v))
    }
}

/// How a message is laid out: `printf`'s rules, arguments from `at` on.
fn format(m: &Machine, f: &str, mut at: u32, unicode: bool) -> R<String> {
    let mut out = String::new();
    let mut c = f.chars().peekable();
    let next = |m: &Machine, at: &mut u32| -> R<u32> {
        let v = m.mem.r32(*at)?;
        *at += 4;
        Ok(v)
    };
    while let Some(ch) = c.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let (mut left, mut zero, mut plus, mut space, mut alt) = (false, false, false, false, false);
        while let Some(&x) = c.peek() {
            match x {
                '-' => left = true,
                '0' => zero = true,
                '+' => plus = true,
                ' ' => space = true,
                '#' => alt = true,
                _ => break,
            }
            c.next();
        }
        let number = |c: &mut std::iter::Peekable<std::str::Chars>, at: &mut u32| -> R<Option<i32>> {
            if c.peek() == Some(&'*') {
                c.next();
                return next(m, at).map(|v| Some(v as i32));
            }
            let mut n = None;
            while let Some(d) = c.peek().and_then(|d| d.to_digit(10)) {
                n = Some((n.unwrap_or(0) * 10 + d as i32).min(10_000));
                c.next();
            }
            Ok(n)
        };
        let width = number(&mut c, &mut at)?.unwrap_or(0);
        left |= width < 0;
        let precision = if c.peek() == Some(&'.') {
            c.next();
            Some(number(&mut c, &mut at)?.unwrap_or(0).max(0) as usize)
        } else {
            None
        };
        let (mut long64, mut wide) = (false, None);
        loop {
            match c.peek() {
                Some('l') => {
                    if wide == Some(true) {
                        long64 = true;
                    }
                    wide = Some(true);
                }
                Some('h') => wide = Some(false),
                Some('w') => wide = Some(true),
                Some('I') => {
                    let rest: String = c.clone().take(3).collect();
                    if rest == "I64" || rest == "I32" {
                        c.next();
                        c.next();
                        long64 = rest == "I64";
                    }
                }
                Some('L' | 'z' | 'j' | 't') => {}
                _ => break,
            }
            c.next();
        }
        let Some(kind) = c.next() else { break };
        let wide64 = |at: &mut u32| -> R<u64> {
            let v = m.mem.r64(*at)?;
            *at += 8;
            Ok(v)
        };
        let sign = |neg: bool| if neg { "-" } else if plus { "+" } else if space { " " } else { "" };
        let (prefix, body, numeric) = match kind {
            '%' => ("".into(), "%".into(), false),
            'd' | 'i' => {
                let v = if long64 { wide64(&mut at)? as i64 } else { m.mem.r32(at).map(|v| { at += 4; v as i32 as i64 })? };
                (sign(v < 0).to_string(), format!("{:0>1$}", v.unsigned_abs(), precision.unwrap_or(1)), true)
            }
            'u' | 'x' | 'X' | 'o' | 'p' => {
                let v = if long64 { wide64(&mut at)? } else { m.mem.r32(at).map(|v| { at += 4; v as u64 })? };
                let base = match kind { 'u' => 10, 'o' => 8, _ => 16 };
                let mut s = digits(v, base);
                if matches!(kind, 'X' | 'p') {
                    s = s.to_uppercase();
                }
                let p = if kind == 'p' { 8 } else { precision.unwrap_or(1) };
                let pre = if alt && base == 16 && v != 0 { format!("0{kind}") } else { String::new() };
                (pre, format!("{s:0>p$}"), true)
            }
            'f' | 'e' | 'E' | 'g' | 'G' => {
                let v = f64::from_bits(wide64(&mut at)?);
                let p = precision.unwrap_or(6);
                let a = v.abs();
                let mut s = match kind {
                    _ if !v.is_finite() => "1.#INF".to_string(),
                    'f' => format!("{a:.p$}"),
                    'g' | 'G' => general(a, p, alt),
                    _ => {
                        let e = format!("{a:.p$e}");
                        let (mant, x) = e.split_once('e').unwrap_or((&e, "0"));
                        let x: i32 = x.parse().unwrap_or(0);
                        format!("{mant}e{}{:03}", if x < 0 { '-' } else { '+' }, x.abs())
                    }
                };
                if kind.is_uppercase() {
                    s = s.to_uppercase();
                }
                (sign(v < 0.0).to_string(), s, true)
            }
            'c' | 'C' => {
                let v = m.mem.r32(at)?;
                at += 4;
                let u = wide.unwrap_or(unicode == (kind == 'c'));
                (String::new(), if u { char::from_u32(v & 0xffff).unwrap_or('?').to_string() } else { from_ansi(&[v as u8]) }, false)
            }
            's' | 'S' => {
                let v = m.mem.r32(at)?;
                at += 4;
                let u = wide.unwrap_or(unicode == (kind == 's'));
                let s = if v == 0 { "(null)".into() } else { m.text(v, u)? };
                (String::new(), s.chars().take(precision.unwrap_or(usize::MAX)).collect(), false)
            }
            other => (String::new(), other.to_string(), false),
        };
        let pad = (width.unsigned_abs() as usize).saturating_sub(prefix.chars().count() + body.chars().count());
        if left {
            out += &prefix;
            out += &body;
            out.extend(std::iter::repeat_n(' ', pad));
        } else if zero && numeric && precision.is_none() || zero && matches!(kind, 'f' | 'e' | 'g' | 'E' | 'G') {
            out += &prefix;
            out.extend(std::iter::repeat_n('0', pad));
            out += &body;
        } else {
            out.extend(std::iter::repeat_n(' ', pad));
            out += &prefix;
            out += &body;
        }
    }
    Ok(out)
}

/// A UTC moment as Windows counts it: 100 ns steps since 1601.
fn file_time() -> u64 {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    d.as_nanos() as u64 / 100 + 116_444_736_000_000_000
}

/// The value of `key` in `[section]`, ignoring case.
fn ini_find(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for l in text.lines().map(str::trim) {
        if let Some(name) = l.strip_prefix('[').and_then(|l| l.split(']').next()) {
            inside = name.trim().eq_ignore_ascii_case(section);
        } else if inside && !l.starts_with(';') {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    let v = v.trim();
                    let quoted = v.len() >= 2 && (v.starts_with('"') && v.ends_with('"') || v.starts_with('\'') && v.ends_with('\''));
                    return Some(if quoted { v[1..v.len() - 1].to_string() } else { v.to_string() });
                }
            }
        }
    }
    None
}

/// Section names, or one section's keys.
fn ini_names(text: &str, section: Option<&str>) -> Vec<String> {
    let mut inside = false;
    let mut out = Vec::new();
    for l in text.lines().map(str::trim) {
        if let Some(name) = l.strip_prefix('[').and_then(|l| l.split(']').next()) {
            match section {
                None => out.push(name.trim().to_string()),
                Some(s) => inside = name.trim().eq_ignore_ascii_case(s),
            }
        } else if inside && !l.is_empty() && !l.starts_with(';') {
            out.push(l.split('=').next().unwrap_or(l).trim().to_string());
        }
    }
    out
}

/// Set (`value` Some) or remove a key; without a key, remove the section.
fn ini_set(text: &str, section: &str, key: Option<&str>, value: Option<&str>) -> String {
    let mut out: Vec<String> = Vec::new();
    let (mut inside, mut found, mut done) = (false, false, false);
    // Where a new key goes: after the section's last line with something on it.
    let mut end = None;
    for l in text.lines() {
        let t = l.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|l| l.split(']').next()) {
            inside = !found && name.trim().eq_ignore_ascii_case(section);
            found |= inside;
        }
        if inside {
            let Some(key) = key else { continue };
            if !t.starts_with('[') && t.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key)) {
                if let (Some(v), false) = (value, done) {
                    out.push(format!("{key}={v}"));
                }
                done = true;
                end = Some(out.len());
                continue;
            }
        }
        out.push(l.to_string());
        if inside && !t.is_empty() {
            end = Some(out.len());
        }
    }
    if let (Some(k), Some(v), false) = (key, value, done) {
        match end {
            Some(at) => out.insert(at, format!("{k}={v}")),
            None => out.extend([format!("[{section}]"), format!("{k}={v}")]),
        }
    }
    out.iter().flat_map(|l| [l.as_str(), "\r\n"]).collect()
}

impl Machine {
    /// Argument `i` as text.
    fn s(&self, i: u32, unicode: bool) -> R<String> {
        self.text(self.arg(i)?, unicode)
    }

    fn b(&self, i: u32) -> R<Vec<u8>> {
        self.mem.cstr(self.arg(i)?)
    }

    fn w(&self, i: u32) -> R<Vec<u16>> {
        self.mem.wstr(self.arg(i)?)
    }

    /// Write text into a buffer of `room` characters (cut to fit); gives back its length.
    fn fill(&mut self, at: u32, room: u32, s: &str, unicode: bool) -> R<u32> {
        if at == 0 || room == 0 {
            return Ok(0);
        }
        if unicode {
            let u: Vec<u16> = s.encode_utf16().take(room as usize - 1).collect();
            let b: Vec<u8> = u.iter().chain(&[0]).flat_map(|c| c.to_le_bytes()).collect();
            self.mem.write_bytes(at, &b)?;
            Ok(u.len() as u32)
        } else {
            let mut b = ansi(s);
            b.truncate(room as usize - 1);
            let n = b.len() as u32;
            b.push(0);
            self.mem.write_bytes(at, &b)?;
            Ok(n)
        }
    }

    fn put_wide(&mut self, at: u32, s: &[u16], end: bool) -> R<()> {
        let b: Vec<u8> = s.iter().chain(end.then_some(&0)).flat_map(|c| c.to_le_bytes()).collect();
        self.mem.write_bytes(at, &b)
    }

    fn set_error(&mut self, e: u32) -> R<()> {
        self.mem.w32(super::TEB + 0x34, e)
    }

    fn open_file(&mut self, path: String, read: bool, writes: bool, clear: bool, must_exist: bool) -> Option<u32> {
        let old = if clear { None } else { self.files.read(&path) };
        if old.is_none() && must_exist && !(clear && self.files.exists(&path)) || !read && !writes {
            return None;
        }
        // Writing starts by making the file, as on Windows.
        let changed = writes && (clear || old.is_none());
        let h = self.next_handle;
        self.next_handle += 4;
        self.open.insert(h, OpenFile { path, data: old.unwrap_or_default(), pos: 0, writes, changed, eof: false });
        Some(h)
    }

    fn close_file(&mut self, h: u32) -> bool {
        let Some(f) = self.open.remove(&h) else { return false };
        if f.changed {
            let _ = self.files.write(&f.path, &f.data);
        }
        true
    }

    fn file_read(&mut self, h: u32, n: usize) -> Option<Vec<u8>> {
        let f = self.open.get_mut(&h)?;
        let from = f.pos.min(f.data.len());
        let to = (from + n).min(f.data.len());
        f.eof |= to - from < n;
        f.pos = to;
        Some(f.data[from..to].to_vec())
    }

    fn file_write(&mut self, h: u32, d: &[u8]) -> Option<()> {
        let f = self.open.get_mut(&h).filter(|f| f.writes)?;
        let end = f.pos.checked_add(d.len()).filter(|&e| e < 64 << 20)?;
        if f.data.len() < end {
            f.data.resize(end, 0);
        }
        f.data[f.pos..end].copy_from_slice(d);
        f.pos = end;
        f.changed = true;
        Some(())
    }

    fn file_seek(&mut self, h: u32, by: i64, from: u32) -> Option<u32> {
        let f = self.open.get_mut(&h)?;
        let base = match from {
            0 => 0,
            1 => f.pos as i64,
            _ => f.data.len() as i64,
        };
        f.pos = usize::try_from(base + by).ok()?;
        f.eof = false;
        Some(f.pos as u32)
    }

    fn ini_text(&self, path: &str) -> String {
        self.files.read(path).map(|b| match b.as_slice() {
            [0xff, 0xfe, ..] | [0xef, 0xbb, 0xbf, ..] => crate::runtime::files::decode_text(&b),
            _ => from_ansi(&b),
        }).unwrap_or_default()
    }

    fn millis(&self) -> u32 {
        self.started.elapsed().as_millis() as u32 + 100_000
    }

    fn return_float(&mut self, v: f64) -> R<u32> {
        self.cpu.fpush(v);
        Ok(self.cpu.r[EAX])
    }

    fn double(&self, i: u32) -> R<f64> {
        self.mem.r64(self.cpu.r[ESP] + 4 + i * 4).map(f64::from_bits)
    }

    /// The system time structure: year, month, weekday, day, hour, minute, second, ms.
    fn put_time(&mut self, at: u32, t: impl chrono::Datelike + chrono::Timelike) -> R<u32> {
        let v = [t.year() as u32, t.month(), t.weekday().num_days_from_sunday(), t.day(), t.hour(), t.minute(), t.second(), t.nanosecond() / 1_000_000 % 1000];
        for (i, v) in v.into_iter().enumerate() {
            self.mem.w16(at + i as u32 * 2, v as u16)?;
        }
        Ok(0)
    }

    fn library(&self, name: &str) -> u32 {
        let file = name.rsplit(['\\', '/']).next().unwrap_or(name);
        let stem = |s: &str| s.to_ascii_lowercase().trim_end_matches(".dll").trim_end_matches(".mfx").to_string();
        self.modules.iter().find(|m| stem(&m.name) == stem(file)).map_or(0, |m| m.base)
    }

    /// A program resource: (address, size). `kind` and `id` are numbers (names: not found).
    fn resource(&self, module: u32, kind: u32, id: u32) -> R<Option<(u32, u32)>> {
        let base = if module == 0 { self.modules.last().map_or(0, |m| m.base) } else { module };
        if base == 0 {
            return Ok(None);
        }
        let pe = base + self.mem.r32(base + 0x3c)?;
        let root = self.mem.r32(pe + 24 + 96 + 16)?;
        if root == 0 {
            return Ok(None);
        }
        let root = base + root;
        let mut at = root;
        for want in [Some(kind), Some(id), None] {
            let n = self.mem.r16(at + 12)? as u32 + self.mem.r16(at + 14)? as u32;
            let mut found = None;
            for i in 0..n {
                let e = at + 16 + i * 8;
                if want.is_none_or(|w| self.mem.r32(e).is_ok_and(|v| v == w)) {
                    found = Some(self.mem.r32(e + 4)?);
                    break;
                }
            }
            let Some(f) = found else { return Ok(None) };
            at = root + (f & 0x7fff_ffff);
        }
        Ok(Some((base + self.mem.r32(at)?, self.mem.r32(at + 4)?)))
    }

    fn load_string(&self, module: u32, id: u32) -> R<String> {
        let Some((mut at, _)) = self.resource(module, 6, id / 16 + 1)? else { return Ok(String::new()) };
        for _ in 0..id % 16 {
            at += 2 + self.mem.r16(at)? as u32 * 2;
        }
        let n = self.mem.r16(at)? as u32;
        let u: Vec<u16> = (0..n).map(|i| self.mem.r16(at + 2 + i * 2)).collect::<R<_>>()?;
        Ok(String::from_utf16_lossy(&u))
    }

    fn token(&mut self) -> R<u32> {
        let delims = self.b(1)?;
        let mut at = match self.arg(0)? {
            0 => self.strtok,
            s => s,
        };
        if at == 0 {
            return Ok(0);
        }
        while self.mem.r8(at)? != 0 && delims.contains(&self.mem.r8(at)?) {
            at += 1;
        }
        if self.mem.r8(at)? == 0 {
            self.strtok = 0;
            return Ok(0);
        }
        let start = at;
        while self.mem.r8(at)? != 0 && !delims.contains(&self.mem.r8(at)?) {
            at += 1;
        }
        self.strtok = if self.mem.r8(at)? == 0 {
            0
        } else {
            self.mem.w8(at, 0)?;
            at + 1
        };
        Ok(start)
    }
}

fn printed(m: &mut Machine, to: u32, room: u32, f: &str, args: u32, unicode: bool) -> R<u32> {
    let s = format(m, f, args, unicode)?;
    let n = s.encode_utf16().count() as u32;
    m.fill(to, room, &s, unicode)?;
    Ok(if n >= room { u32::MAX } else { n })
}

fn wsprintf(m: &mut Machine, unicode: bool) -> R<u32> {
    let f = m.s(1, unicode)?;
    printed(m, m.arg(0)?, 1024, &f, m.cpu.r[ESP] + 12, unicode)
}

fn sprintf(m: &mut Machine, unicode: bool, sized: bool, list: bool) -> R<u32> {
    let k = sized as u32;
    let (to, room) = (m.arg(0)?, if sized { m.arg(1)? } else { 1 << 24 });
    let f = m.s(1 + k, unicode)?;
    let args = if list { m.arg(2 + k)? } else { m.cpu.r[ESP] + 4 + (2 + k) * 4 };
    printed(m, to, room, &f, args, unicode)
}

fn create_file(m: &mut Machine, unicode: bool) -> R<u32> {
    let path = m.s(0, unicode)?;
    let (access, how) = (m.arg(1)?, m.arg(4)?);
    let (read, writes) = (access & 0x8000_0000 != 0 || access & 0x1000_0000 != 0, access & 0x4000_0000 != 0 || access & 0x1000_0000 != 0);
    if how == 1 && m.files.exists(&path) {
        m.set_error(80)?;
        return Ok(u32::MAX);
    }
    // 1 new, 2 always new, 3 existing, 4 either, 5 existing, emptied.
    match m.open_file(path, read, writes, matches!(how, 1 | 2 | 5), matches!(how, 3 | 5)) {
        Some(h) => Ok(h),
        None => {
            m.set_error(2)?;
            Ok(u32::MAX)
        }
    }
}

fn fopen(m: &mut Machine, unicode: bool) -> R<u32> {
    let (path, mode) = (m.s(0, unicode)?, m.s(1, unicode)?);
    let plus = mode.contains('+');
    let h = match mode.chars().next() {
        Some('r') => m.open_file(path, true, plus, false, true),
        Some('w') => m.open_file(path, plus, true, true, false),
        Some('a') => m.open_file(path, plus, true, false, false),
        _ => None,
    };
    if let (Some(h), Some('a')) = (h, mode.chars().next()) {
        m.file_seek(h, 0, 2);
    }
    Ok(h.unwrap_or(0))
}

fn profile_string(m: &mut Machine, unicode: bool) -> R<u32> {
    let text = m.ini_text(&m.s(5, unicode)?);
    let (section, key) = (m.arg(0)?, m.arg(1)?);
    let (to, room) = (m.arg(3)?, m.arg(4)?);
    if section == 0 || key == 0 {
        let s = m.s(0, unicode)?;
        // A list: names one after the other, each ended by a zero, and one more.
        let mut all = String::new();
        for n in ini_names(&text, (section != 0).then_some(&s)) {
            if all.len() + n.len() + 2 < room as usize {
                all += &n;
                all.push('\0');
            }
        }
        let n = m.fill(to, room, &all, unicode)?;
        return Ok(n);
    }
    let v = match ini_find(&text, &m.s(0, unicode)?, &m.s(1, unicode)?) {
        Some(v) => v,
        None => m.s(2, unicode)?,
    };
    m.fill(to, room, &v, unicode)
}

fn profile_int(m: &mut Machine, unicode: bool) -> R<u32> {
    let text = m.ini_text(&m.s(3, unicode)?);
    Ok(ini_find(&text, &m.s(0, unicode)?, &m.s(1, unicode)?).map_or(m.arg(2)?, |v| leading_int(&v, 10).0 as u32))
}

fn write_profile(m: &mut Machine, unicode: bool) -> R<u32> {
    if m.arg(0)? == 0 {
        return Ok(1);
    }
    let path = m.s(3, unicode)?;
    let text = m.ini_text(&path);
    let (key, value) = (m.s(1, unicode)?, m.s(2, unicode)?);
    let new = ini_set(&text, &m.s(0, unicode)?, (m.arg(1)? != 0).then_some(&key), (m.arg(2)? != 0).then_some(&value));
    let ok = m.files.write(&path, &ansi(&new)).is_ok();
    Ok(ok as u32)
}

fn change_case(m: &mut Machine, unicode: bool, up: bool) -> R<u32> {
    let at = m.arg(0)?;
    let turn = |c: char| if up { c.to_uppercase().next().unwrap_or(c) } else { c.to_lowercase().next().unwrap_or(c) };
    if at >> 16 == 0 {
        return Ok(char::from_u32(at).map_or(at, |c| turn(c) as u32));
    }
    let s: String = m.text(at, unicode)?.chars().map(turn).collect();
    let room = s.encode_utf16().count() as u32 + 1;
    m.fill(at, room, &s, unicode)?;
    Ok(at)
}

fn compare_text(m: &mut Machine, unicode: bool, first: u32) -> R<u32> {
    // CompareString: 1 less, 2 equal, 3 greater.
    let get = |m: &Machine, i: u32| -> R<String> {
        let (at, n) = (m.arg(i)?, m.arg(i + 1)? as i32);
        let s = m.text(at, unicode)?;
        Ok(if n < 0 { s } else { s.chars().take(n as usize).collect() })
    };
    let (mut a, mut b) = (get(m, first)?, get(m, first + 2)?);
    if m.arg(first - 1)? & 1 != 0 {
        (a, b) = (a.to_lowercase(), b.to_lowercase());
    }
    Ok((a.cmp(&b) as i32 + 2) as u32)
}

fn module_file(m: &mut Machine, unicode: bool) -> R<u32> {
    let base = m.arg(0)?;
    let dir = m.files.app_path();
    let file = match m.modules.iter().find(|x| x.base == base) {
        Some(x) => format!("{}.mfx", x.name),
        None => m.files.app_file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    m.fill(m.arg(1)?, m.arg(2)?, &(dir + &file), unicode)
}

fn full_path(m: &mut Machine, unicode: bool) -> R<u32> {
    let p = m.s(0, unicode)?;
    let absolute = p.starts_with(['\\', '/']) || p.as_bytes().get(1) == Some(&b':');
    let full = if absolute { p } else { m.files.app_path() + &p };
    let n = m.fill(m.arg(2)?, m.arg(1)?, &full, unicode)?;
    let name = full.rfind(['\\', '/']).map_or(0, |i| full[..=i].encode_utf16().count() as u32);
    if m.arg(3)? != 0 {
        m.mem.w32(m.arg(3)?, m.arg(2)? + name * if unicode { 2 } else { 1 })?;
    }
    Ok(n)
}

fn folder(m: &mut Machine, id: u32) -> String {
    match (id & 0xff, &m.files.appdata) {
        (0x1a | 0x1c | 0x23, Some(a)) => a.to_string_lossy().into_owned(),
        _ => m.files.app_path().trim_end_matches(['\\', '/']).to_string(),
    }
}

/// qsort: a merge sort that asks the plugin's own comparison function.
fn qsort(m: &mut Machine) -> R<u32> {
    let (at, n, w, f) = (m.arg(0)?, m.arg(1)?, m.arg(2)?, m.arg(3)?);
    if n < 2 || w == 0 {
        return Ok(0);
    }
    let len = n.checked_mul(w).ok_or(Fault::OutOfMemory)?;
    let copy = m.alloc(len, false)?;
    let data = m.mem.bytes(at, len)?;
    m.mem.write_bytes(copy, &data)?;
    let mut order: Vec<u32> = (0..n).collect();
    let mut width = 1;
    while width < order.len() {
        let mut next = Vec::with_capacity(order.len());
        for pair in order.chunks(width * 2) {
            let (a, b) = pair.split_at(width.min(pair.len()));
            let (mut i, mut j) = (0, 0);
            while i < a.len() && j < b.len() {
                if m.nested(f, &[copy + a[i] * w, copy + b[j] * w])? as i32 <= 0 {
                    next.push(a[i]);
                    i += 1;
                } else {
                    next.push(b[j]);
                    j += 1;
                }
            }
            next.extend(&a[i..]);
            next.extend(&b[j..]);
        }
        order = next;
        width *= 2;
    }
    let sorted: Vec<u8> = order.iter().flat_map(|&i| &data[(i * w) as usize..((i + 1) * w) as usize]).copied().collect();
    m.mem.write_bytes(at, &sorted)?;
    m.free(copy);
    Ok(0)
}

fn setjmp(m: &mut Machine) -> R<u32> {
    let at = m.arg(0)?;
    let r = m.cpu.r;
    let v = [r[EBP], r[EBX], r[EDI], r[ESI], r[ESP], m.mem.r32(r[ESP])?, m.mem.r32(super::TEB)?];
    for (i, v) in v.into_iter().enumerate() {
        m.mem.w32(at + i as u32 * 4, v)?;
    }
    Ok(0)
}

fn cpp_alloc(m: &mut Machine) -> R<u32> {
    m.alloc(m.arg(0)?, false)
}

fn release(m: &mut Machine) -> R<u32> {
    m.free(m.arg(0)?);
    Ok(0)
}

fn copy_bytes(m: &mut Machine) -> R<u32> {
    let d = m.mem.bytes(m.arg(1)?, m.arg(2)?)?;
    m.mem.write_bytes(m.arg(0)?, &d)?;
    m.arg(0)
}

fn initterm(m: &mut Machine) -> R<u32> {
    let (mut at, end) = (m.arg(0)?, m.arg(1)?);
    while at < end {
        let f = m.mem.r32(at)?;
        if f != 0 {
            m.nested(f, &[])?;
        }
        at += 4;
    }
    Ok(0)
}

/// Search a string; the address of the first match or 0.
fn find_in<T: PartialEq>(at: u32, hay: &[T], needle: &[T], width: u32) -> u32 {
    if needle.is_empty() {
        return at;
    }
    hay.windows(needle.len()).position(|w| w == needle).map_or(0, |i| at + i as u32 * width)
}

macro_rules! defs {
    ($($name:literal $args:literal $f:expr;)*) => { &[$(Def { name: $name, args: $args, run: $f }),*] };
}

static DEFS: &[Def] = defs! {
    // --- Memory ---
    "HeapAlloc" 3 |m| m.alloc(m.arg(2)?, m.arg(1)? & 8 != 0);
    "HeapFree" 3 |m| Ok(m.free(m.arg(2)?) as u32);
    "HeapReAlloc" 4 |m| m.realloc(m.arg(2)?, m.arg(3)?, m.arg(1)? & 8 != 0);
    "HeapSize" 3 |m| Ok(m.block_size(m.arg(2)?).unwrap_or(u32::MAX));
    "HeapCreate" 3 |_| Ok(0x50000);
    "HeapDestroy" 1 |_| Ok(1);
    "HeapValidate" 3 |_| Ok(1);
    "HeapSetInformation" 4 |_| Ok(1);
    "GetProcessHeap" 0 |_| Ok(0x50000);
    "GlobalAlloc" 2 |m| m.alloc(m.arg(1)?, m.arg(0)? & 0x40 != 0);
    "GlobalReAlloc" 3 |m| m.realloc(m.arg(0)?, m.arg(1)?, m.arg(2)? & 0x40 != 0);
    "GlobalFree" 1 release;
    "GlobalLock" 1 |m| m.arg(0);
    "GlobalUnlock" 1 |_| Ok(1);
    "GlobalSize" 1 |m| Ok(m.block_size(m.arg(0)?).unwrap_or(0));
    "GlobalHandle" 1 |m| m.arg(0);
    "LocalAlloc" 2 |m| m.alloc(m.arg(1)?, m.arg(0)? & 0x40 != 0);
    "LocalReAlloc" 3 |m| m.realloc(m.arg(0)?, m.arg(1)?, m.arg(2)? & 0x40 != 0);
    "LocalFree" 1 release;
    "LocalLock" 1 |m| m.arg(0);
    "LocalUnlock" 1 |_| Ok(1);
    "LocalSize" 1 |m| Ok(m.block_size(m.arg(0)?).unwrap_or(0));
    "VirtualAlloc" 4 |m| m.alloc(m.arg(1)?.next_multiple_of(4096), true);
    "VirtualFree" 3 |m| { m.free(m.arg(0)?); Ok(1) };
    "VirtualProtect" 4 |m| { m.mem.w32(m.arg(3)?, 4)?; Ok(1) };
    "CoTaskMemAlloc" 1 cpp_alloc;
    "CoTaskMemFree" 1 release;
    "IsBadReadPtr" 2 |m| Ok(!m.mem.is_mapped(m.arg(0)?) as u32);
    "IsBadWritePtr" 2 |m| Ok(!m.mem.is_mapped(m.arg(0)?) as u32);
    "RtlMoveMemory" 3 copy_bytes;
    // --- Threads (there is one) and locks ---
    "EnterCriticalSection" 1 |_| Ok(0);
    "LeaveCriticalSection" 1 |_| Ok(0);
    "TryEnterCriticalSection" 1 |_| Ok(1);
    "DeleteCriticalSection" 1 |_| Ok(0);
    "InitializeCriticalSection" 1 |_| Ok(0);
    "InitializeCriticalSectionAndSpinCount" 2 |_| Ok(1);
    "InitializeCriticalSectionEx" 3 |_| Ok(1);
    "InitializeSListHead" 1 |m| { m.mem.w64(m.arg(0)?, 0)?; Ok(0) };
    "InterlockedPushEntrySList" 2 |m| {
        let (h, e) = (m.arg(0)?, m.arg(1)?);
        let old = m.mem.r32(h)?;
        m.mem.w32(e, old)?;
        m.mem.w32(h, e)?;
        Ok(old)
    };
    "InterlockedFlushSList" 1 |m| { let h = m.arg(0)?; let old = m.mem.r32(h)?; m.mem.w64(h, 0)?; Ok(old) };
    "InterlockedIncrement" 1 |m| { let v = m.mem.r32(m.arg(0)?)?.wrapping_add(1); m.mem.w32(m.arg(0)?, v)?; Ok(v) };
    "InterlockedDecrement" 1 |m| { let v = m.mem.r32(m.arg(0)?)?.wrapping_sub(1); m.mem.w32(m.arg(0)?, v)?; Ok(v) };
    "InterlockedExchange" 2 |m| { let v = m.mem.r32(m.arg(0)?)?; m.mem.w32(m.arg(0)?, m.arg(1)?)?; Ok(v) };
    "InterlockedExchangeAdd" 2 |m| { let v = m.mem.r32(m.arg(0)?)?; m.mem.w32(m.arg(0)?, v.wrapping_add(m.arg(1)?))?; Ok(v) };
    "InterlockedCompareExchange" 3 |m| {
        let v = m.mem.r32(m.arg(0)?)?;
        if v == m.arg(2)? {
            m.mem.w32(m.arg(0)?, m.arg(1)?)?;
        }
        Ok(v)
    };
    "TlsAlloc" 0 |m| {
        let i = m.tls.iter().position(Option::is_none).unwrap_or_else(|| { m.tls.push(None); m.tls.len() - 1 });
        m.tls[i] = Some(0);
        Ok(i as u32)
    };
    "TlsFree" 1 |m| { let i = m.arg(0)? as usize; if let Some(t) = m.tls.get_mut(i) { *t = None; } Ok(1) };
    "TlsGetValue" 1 |m| { m.set_error(0)?; Ok(m.tls.get(m.arg(0)? as usize).copied().flatten().unwrap_or(0)) };
    "TlsSetValue" 2 |m| {
        let (i, v) = (m.arg(0)? as usize, m.arg(1)?);
        Ok(match m.tls.get_mut(i) { Some(t @ Some(_)) => { *t = Some(v); 1 } _ => 0 })
    };
    // A thread runs from start to end right here, so waiting for one is over at once.
    "CreateThread" 6 |m| {
        if m.arg(5)? != 0 { m.mem.w32(m.arg(5)?, 0x1008)?; }
        m.nested(m.arg(2)?, &[m.arg(3)?])?;
        Ok(0x9000)
    };
    "_beginthreadex" 0 |m| { m.nested(m.arg(2)?, &[m.arg(3)?])?; Ok(0x9000) };
    "ResumeThread" 1 |_| Ok(1);
    "SuspendThread" 1 |_| Ok(0);
    "TerminateThread" 2 |_| Ok(1);
    "SetThreadPriority" 2 |_| Ok(1);
    "GetExitCodeThread" 2 |m| { m.mem.w32(m.arg(1)?, 0)?; Ok(1) };
    "CreateEventA" 4 |_| Ok(0x9004);
    "CreateEventW" 4 |_| Ok(0x9004);
    "CreateMutexA" 3 |_| Ok(0x9008);
    "CreateMutexW" 3 |_| Ok(0x9008);
    "ReleaseMutex" 1 |_| Ok(1);
    "SetEvent" 1 |_| Ok(1);
    "ResetEvent" 1 |_| Ok(1);
    "WaitForSingleObject" 2 |_| Ok(0);
    "WaitForSingleObjectEx" 3 |_| Ok(0);
    "Sleep" 1 |_| Ok(0);
    // --- Program and errors ---
    "GetLastError" 0 |m| m.mem.r32(super::TEB + 0x34);
    "SetLastError" 1 |m| { m.set_error(m.arg(0)?)?; Ok(0) };
    "GetCurrentThreadId" 0 |_| Ok(0x1004);
    "GetCurrentProcessId" 0 |_| Ok(0x1000);
    "GetCurrentProcess" 0 |_| Ok(u32::MAX);
    "GetCurrentThread" 0 |_| Ok(u32::MAX - 1);
    "ExitProcess" 1 |_| Err(Fault::Exit);
    "TerminateProcess" 2 |_| Err(Fault::Exit);
    "exit" 0 |_| Err(Fault::Exit);
    "_exit" 0 |_| Err(Fault::Exit);
    "abort" 0 |_| Err(Fault::Exit);
    "RaiseException" 4 |m| {
        let (n, at) = (m.arg(2)?.min(15), m.arg(3)?);
        let p: Vec<u32> = (0..n).map(|i| m.mem.r32(at + i * 4)).collect::<R<_>>()?;
        m.raise(m.arg(0)?, m.arg(1)?, &p)
    };
    "RtlUnwind" 4 |m| { let v = m.arg(3)?; m.unwind(m.arg(0)?, m.arg(2)?)?; Ok(v) };
    "UnhandledExceptionFilter" 1 |_| Ok(1);
    "SetUnhandledExceptionFilter" 1 |_| Ok(0);
    "IsDebuggerPresent" 0 |_| Ok(0);
    "IsProcessorFeaturePresent" 1 |m| Ok((m.arg(0)? == 10) as u32);
    "EncodePointer" 1 |m| m.arg(0);
    "DecodePointer" 1 |m| m.arg(0);
    "OutputDebugStringA" 1 |_| Ok(0);
    "OutputDebugStringW" 1 |_| Ok(0);
    "SetErrorMode" 1 |_| Ok(0);
    "SetConsoleCtrlHandler" 2 |_| Ok(1);
    "GetCommandLineA" 0 |m| { if m.command_line == 0 { m.command_line = m.put_text("game.exe", false)?; } Ok(m.command_line) };
    "GetCommandLineW" 0 |m| m.put_text("game.exe", true);
    "GetEnvironmentStringsW" 0 |m| m.alloc(16, true);
    "GetEnvironmentStrings" 0 |m| m.alloc(16, true);
    "FreeEnvironmentStringsW" 1 |m| { m.free(m.arg(0)?); Ok(1) };
    "FreeEnvironmentStringsA" 1 |m| { m.free(m.arg(0)?); Ok(1) };
    "GetEnvironmentVariableA" 3 |_| Ok(0);
    "GetEnvironmentVariableW" 3 |_| Ok(0);
    "GetStartupInfoA" 1 |m| { m.mem.write_bytes(m.arg(0)?, &[0; 68])?; m.mem.w32(m.arg(0)?, 68)?; Ok(0) };
    "GetStartupInfoW" 1 |m| { m.mem.write_bytes(m.arg(0)?, &[0; 68])?; m.mem.w32(m.arg(0)?, 68)?; Ok(0) };
    "GetVersion" 0 |_| Ok(0x23f0_0206);
    "GetVersionExA" 1 |m| { let a = m.arg(0)?; for (i, v) in [6, 2, 9200, 2].into_iter().enumerate() { m.mem.w32(a + 4 + i as u32 * 4, v)?; } Ok(1) };
    "GetVersionExW" 1 |m| { let a = m.arg(0)?; for (i, v) in [6, 2, 9200, 2].into_iter().enumerate() { m.mem.w32(a + 4 + i as u32 * 4, v)?; } Ok(1) };
    "GetModuleHandleA" 1 |m| Ok(match m.arg(0)? { 0 => 0x40_0000, _ => m.library(&m.s(0, false)?) });
    "GetModuleHandleW" 1 |m| Ok(match m.arg(0)? { 0 => 0x40_0000, _ => m.library(&m.s(0, true)?) });
    "GetModuleHandleExW" 3 |m| { m.mem.w32(m.arg(2)?, 0)?; Ok(0) };
    "GetModuleFileNameA" 3 |m| module_file(m, false);
    "GetModuleFileNameW" 3 |m| module_file(m, true);
    "GetProcAddress" 2 |m| {
        // Only what a loaded plugin exports: newer Windows functions are looked up like
        // this, and callers do without the ones that aren't there.
        let (base, name) = (m.arg(0)?, m.arg(1)?);
        if name >> 16 == 0 { return Ok(0); }
        let name = m.text(name, false)?;
        Ok(m.modules.iter().find(|x| x.base == base).and_then(|x| x.exports.get(&name)).copied().unwrap_or(0))
    };
    "LoadLibraryA" 1 |m| Ok(m.library(&m.s(0, false)?));
    "LoadLibraryW" 1 |m| Ok(m.library(&m.s(0, true)?));
    "LoadLibraryExA" 3 |m| Ok(m.library(&m.s(0, false)?));
    "LoadLibraryExW" 3 |m| Ok(m.library(&m.s(0, true)?));
    "FreeLibrary" 1 |_| Ok(1);
    "DisableThreadLibraryCalls" 1 |_| Ok(1);
    // --- Time ---
    "GetTickCount" 0 |m| Ok(m.millis());
    "timeGetTime" 0 |m| Ok(m.millis());
    "timeBeginPeriod" 1 |_| Ok(0);
    "timeEndPeriod" 1 |_| Ok(0);
    "QueryPerformanceCounter" 1 |m| { let t = m.started.elapsed().as_nanos() as u64 / 100 + 1; m.mem.w64(m.arg(0)?, t)?; Ok(1) };
    "QueryPerformanceFrequency" 1 |m| { m.mem.w64(m.arg(0)?, 10_000_000)?; Ok(1) };
    "GetSystemTimeAsFileTime" 1 |m| { m.mem.w64(m.arg(0)?, file_time())?; Ok(0) };
    "GetLocalTime" 1 |m| m.put_time(m.arg(0)?, chrono::Local::now());
    "GetSystemTime" 1 |m| m.put_time(m.arg(0)?, chrono::Utc::now());
    "GetTimeZoneInformation" 1 |m| { m.mem.write_bytes(m.arg(0)?, &[0; 172])?; Ok(0) };
    "time" 0 |m| {
        let t = chrono::Utc::now().timestamp() as u32;
        if m.arg(0)? != 0 { m.mem.w32(m.arg(0)?, t)?; }
        m.cpu.r[EDX] = 0;
        Ok(t)
    };
    "clock" 0 |m| Ok(m.millis());
    // --- Text ---
    "MultiByteToWideChar" 6 |m| {
        let (page, from, n, to, room) = (m.arg(0)?, m.arg(2)?, m.arg(3)? as i32, m.arg(4)?, m.arg(5)?);
        let b = if n < 0 { let mut b = m.mem.cstr(from)?; b.push(0); b } else { m.mem.bytes(from, n as u32)? };
        let u: Vec<u16> = if page == 65001 { String::from_utf8_lossy(&b).encode_utf16().collect() } else { from_ansi(&b).encode_utf16().collect() };
        if room == 0 { return Ok(u.len() as u32); }
        if u.len() > room as usize { m.set_error(122)?; return Ok(0); }
        m.put_wide(to, &u, false)?;
        Ok(u.len() as u32)
    };
    "WideCharToMultiByte" 8 |m| {
        let (page, from, n, to, room) = (m.arg(0)?, m.arg(2)?, m.arg(3)? as i32, m.arg(4)?, m.arg(5)?);
        let u = if n < 0 { let mut u = m.mem.wstr(from)?; u.push(0); u } else { (0..n as u32).map(|i| m.mem.r16(from + i * 2)).collect::<R<_>>()? };
        let s = String::from_utf16_lossy(&u);
        let b = if page == 65001 { s.into_bytes() } else { ansi(&s) };
        if m.arg(7)? != 0 { m.mem.w32(m.arg(7)?, 0)?; }
        if room == 0 { return Ok(b.len() as u32); }
        if b.len() > room as usize { m.set_error(122)?; return Ok(0); }
        m.mem.write_bytes(to, &b)?;
        Ok(b.len() as u32)
    };
    "GetACP" 0 |_| Ok(1252);
    "GetOEMCP" 0 |_| Ok(1252);
    "IsValidCodePage" 1 |m| Ok(matches!(m.arg(0)?, 1252 | 65001) as u32);
    "GetCPInfo" 2 |m| { m.mem.write_bytes(m.arg(1)?, &[0; 18])?; m.mem.w32(m.arg(1)?, 1)?; m.mem.w8(m.arg(1)? + 4, b'?')?; Ok(1) };
    "GetStringTypeW" 4 |m| {
        let (from, n, to) = (m.arg(1)?, m.arg(2)? as i32, m.arg(3)?);
        let n = if n < 0 { m.mem.wstr(from)?.len() as u32 + 1 } else { n as u32 };
        for i in 0..n {
            let c = char::from_u32(m.mem.r16(from + i * 2)? as u32).unwrap_or('\0');
            let t = c.is_uppercase() as u16 | (c.is_lowercase() as u16) << 1 | (c.is_ascii_digit() as u16) << 2 | (c.is_whitespace() as u16) << 3
                | ((c.is_ascii_punctuation()) as u16) << 4 | (c.is_control() as u16) << 5 | (matches!(c, ' ' | '\t') as u16) << 6
                | (c.is_ascii_hexdigit() as u16) << 7 | (c.is_alphabetic() as u16) << 8;
            m.mem.w16(to + i * 2, t)?;
        }
        Ok(1)
    };
    "LCMapStringW" 6 |m| {
        let (flags, from, n, to, room) = (m.arg(1)?, m.arg(2)?, m.arg(3)? as i32, m.arg(4)?, m.arg(5)?);
        let u: Vec<u16> = if n < 0 { let mut u = m.mem.wstr(from)?; u.push(0); u } else { (0..n as u32).map(|i| m.mem.r16(from + i * 2)).collect::<R<_>>()? };
        let turn = |c: u16| char::from_u32(c as u32).map_or(c, |c| (if flags & 0x200 != 0 { c.to_uppercase().next() } else if flags & 0x100 != 0 { c.to_lowercase().next() } else { None }).unwrap_or(c) as u16);
        if room == 0 { return Ok(u.len() as u32); }
        let u: Vec<u16> = u.into_iter().map(turn).take(room as usize).collect();
        m.put_wide(to, &u, false)?;
        Ok(u.len() as u32)
    };
    "CompareStringA" 6 |m| compare_text(m, false, 2);
    "CompareStringW" 6 |m| compare_text(m, true, 2);
    "GetLocaleInfoA" 4 |_| Ok(0);
    "GetLocaleInfoW" 4 |_| Ok(0);
    "IsValidLocale" 2 |_| Ok(1);
    "GetUserDefaultLCID" 0 |_| Ok(1033);
    "GetUserDefaultLangID" 0 |_| Ok(1033);
    "GetSystemDefaultLangID" 0 |_| Ok(1033);
    "lstrlenA" 1 |m| if m.arg(0)? == 0 { Ok(0) } else { Ok(m.b(0)?.len() as u32) };
    "lstrlenW" 1 |m| if m.arg(0)? == 0 { Ok(0) } else { Ok(m.w(0)?.len() as u32) };
    "lstrcpyA" 2 |m| { let mut b = m.b(1)?; b.push(0); m.mem.write_bytes(m.arg(0)?, &b)?; m.arg(0) };
    "lstrcpyW" 2 |m| { let u = m.w(1)?; m.put_wide(m.arg(0)?, &u, true)?; m.arg(0) };
    "lstrcpynA" 3 |m| { let s = m.s(1, false)?; m.fill(m.arg(0)?, m.arg(2)?, &s, false)?; m.arg(0) };
    "lstrcpynW" 3 |m| { let s = m.s(1, true)?; m.fill(m.arg(0)?, m.arg(2)?, &s, true)?; m.arg(0) };
    "lstrcatA" 2 |m| { let at = m.arg(0)? + m.b(0)?.len() as u32; let mut b = m.b(1)?; b.push(0); m.mem.write_bytes(at, &b)?; m.arg(0) };
    "lstrcatW" 2 |m| { let at = m.arg(0)? + m.w(0)?.len() as u32 * 2; let u = m.w(1)?; m.put_wide(at, &u, true)?; m.arg(0) };
    "lstrcmpA" 2 |m| Ok(order(&m.b(0)?, &m.b(1)?));
    "lstrcmpW" 2 |m| Ok(order(&m.w(0)?, &m.w(1)?));
    "lstrcmpiA" 2 |m| Ok(m.s(0, false)?.to_lowercase().cmp(&m.s(1, false)?.to_lowercase()) as i32 as u32);
    "lstrcmpiW" 2 |m| Ok(m.s(0, true)?.to_lowercase().cmp(&m.s(1, true)?.to_lowercase()) as i32 as u32);
    "CharLowerA" 1 |m| change_case(m, false, false);
    "CharLowerW" 1 |m| change_case(m, true, false);
    "CharUpperA" 1 |m| change_case(m, false, true);
    "CharUpperW" 1 |m| change_case(m, true, true);
    "wsprintfA" 0 |m| wsprintf(m, false);
    "wsprintfW" 0 |m| wsprintf(m, true);
    "wvsprintfA" 3 |m| { let f = m.s(1, false)?; printed(m, m.arg(0)?, 1024, &f, m.arg(2)?, false) };
    "wvsprintfW" 3 |m| { let f = m.s(1, true)?; printed(m, m.arg(0)?, 1024, &f, m.arg(2)?, true) };
    // --- Files ---
    "CreateFileA" 7 |m| create_file(m, false);
    "CreateFileW" 7 |m| create_file(m, true);
    "CloseHandle" 1 |m| { m.close_file(m.arg(0)?); Ok(1) };
    "ReadFile" 5 |m| {
        let d = m.file_read(m.arg(0)?, m.arg(2)? as usize);
        if m.arg(3)? != 0 { m.mem.w32(m.arg(3)?, d.as_ref().map_or(0, Vec::len) as u32)?; }
        let Some(d) = d else { return Ok(0) };
        m.mem.write_bytes(m.arg(1)?, &d)?;
        Ok(1)
    };
    "WriteFile" 5 |m| {
        let d = m.mem.bytes(m.arg(1)?, m.arg(2)?)?;
        let ok = m.file_write(m.arg(0)?, &d).is_some();
        if m.arg(3)? != 0 { m.mem.w32(m.arg(3)?, if ok { d.len() as u32 } else { 0 })?; }
        Ok(ok as u32)
    };
    "SetFilePointer" 4 |m| Ok(m.file_seek(m.arg(0)?, m.arg(1)? as i32 as i64, m.arg(3)?).unwrap_or(u32::MAX));
    "SetFilePointerEx" 5 |m| {
        let by = (m.arg(1)? as u64 | (m.arg(2)? as u64) << 32) as i64;
        let Some(p) = m.file_seek(m.arg(0)?, by, m.arg(4)?) else { return Ok(0) };
        if m.arg(3)? != 0 { m.mem.w64(m.arg(3)?, p as u64)?; }
        Ok(1)
    };
    "SetEndOfFile" 1 |m| { let h = m.arg(0)?; Ok(m.open.get_mut(&h).map(|f| { f.data.resize(f.pos.min(64 << 20), 0); f.changed = f.writes; }).is_some() as u32) };
    "GetFileSize" 2 |m| { if m.arg(1)? != 0 { m.mem.w32(m.arg(1)?, 0)?; } Ok(m.open.get(&m.arg(0)?).map_or(u32::MAX, |f| f.data.len() as u32)) };
    "GetFileSizeEx" 2 |m| match m.open.get(&m.arg(0)?).map(|f| f.data.len()) { Some(n) => { m.mem.w64(m.arg(1)?, n as u64)?; Ok(1) } None => Ok(0) };
    "GetFileType" 1 |m| Ok(m.open.contains_key(&m.arg(0)?) as u32);
    "FlushFileBuffers" 1 |_| Ok(1);
    "GetStdHandle" 1 |_| Ok(0);
    "SetStdHandle" 2 |_| Ok(1);
    "SetHandleCount" 1 |m| m.arg(0);
    "GetConsoleMode" 2 |_| Ok(0);
    "GetConsoleCP" 0 |_| Ok(1252);
    "WriteConsoleA" 5 |_| Ok(1);
    "WriteConsoleW" 5 |_| Ok(1);
    "ReadConsoleW" 5 |_| Ok(0);
    "AreFileApisANSI" 0 |_| Ok(1);
    "DeleteFileA" 1 |m| { let p = m.s(0, false)?; let was = m.files.exists(&p); m.files.delete(&p); Ok(was as u32) };
    "DeleteFileW" 1 |m| { let p = m.s(0, true)?; let was = m.files.exists(&p); m.files.delete(&p); Ok(was as u32) };
    "CopyFileA" 3 |m| Ok(m.files.read(&m.s(0, false)?).is_some_and(|d| m.s(1, false).is_ok_and(|to| m.files.write(&to, &d).is_ok())) as u32);
    "CopyFileW" 3 |m| Ok(m.files.read(&m.s(0, true)?).is_some_and(|d| m.s(1, true).is_ok_and(|to| m.files.write(&to, &d).is_ok())) as u32);
    "CreateDirectoryA" 2 |m| Ok(m.files.create_dir(&m.s(0, false)?).is_ok() as u32);
    "CreateDirectoryW" 2 |m| Ok(m.files.create_dir(&m.s(0, true)?).is_ok() as u32);
    "GetFileAttributesA" 1 |m| { let p = m.s(0, false)?; Ok(if m.files.dir_exists(&p) { 0x10 } else if m.files.exists(&p) { 0x80 } else { u32::MAX }) };
    "GetFileAttributesW" 1 |m| { let p = m.s(0, true)?; Ok(if m.files.dir_exists(&p) { 0x10 } else if m.files.exists(&p) { 0x80 } else { u32::MAX }) };
    "PathFileExistsA" 1 |m| { let p = m.s(0, false)?; Ok((m.files.dir_exists(&p) || m.files.exists(&p)) as u32) };
    "PathFileExistsW" 1 |m| { let p = m.s(0, true)?; Ok((m.files.dir_exists(&p) || m.files.exists(&p)) as u32) };
    "FindFirstFileA" 2 |m| { m.set_error(2)?; Ok(u32::MAX) };
    "FindFirstFileW" 2 |m| { m.set_error(2)?; Ok(u32::MAX) };
    "FindNextFileA" 2 |_| Ok(0);
    "FindNextFileW" 2 |_| Ok(0);
    "FindClose" 1 |_| Ok(1);
    "GetCurrentDirectoryA" 2 |m| { let d = m.files.app_path(); m.fill(m.arg(1)?, m.arg(0)?, d.trim_end_matches(['\\', '/']), false) };
    "GetCurrentDirectoryW" 2 |m| { let d = m.files.app_path(); m.fill(m.arg(1)?, m.arg(0)?, d.trim_end_matches(['\\', '/']), true) };
    "SetCurrentDirectoryA" 1 |_| Ok(1);
    "SetCurrentDirectoryW" 1 |_| Ok(1);
    "GetWindowsDirectoryA" 2 |m| m.fill(m.arg(0)?, m.arg(1)?, "C:\\Windows", false);
    "GetWindowsDirectoryW" 2 |m| m.fill(m.arg(0)?, m.arg(1)?, "C:\\Windows", true);
    "GetSystemDirectoryA" 2 |m| m.fill(m.arg(0)?, m.arg(1)?, "C:\\Windows\\System32", false);
    "GetSystemDirectoryW" 2 |m| m.fill(m.arg(0)?, m.arg(1)?, "C:\\Windows\\System32", true);
    "GetTempPathA" 2 |m| m.fill(m.arg(1)?, m.arg(0)?, "C:\\Temp\\", false);
    "GetTempPathW" 2 |m| m.fill(m.arg(1)?, m.arg(0)?, "C:\\Temp\\", true);
    "GetFullPathNameA" 4 |m| full_path(m, false);
    "GetFullPathNameW" 4 |m| full_path(m, true);
    "GetDriveTypeA" 1 |_| Ok(3);
    "GetDriveTypeW" 1 |_| Ok(3);
    "SHGetSpecialFolderPathA" 4 |m| { let d = folder(m, m.arg(2)?); m.fill(m.arg(1)?, 260, &d, false)?; Ok(1) };
    "SHGetSpecialFolderPathW" 4 |m| { let d = folder(m, m.arg(2)?); m.fill(m.arg(1)?, 260, &d, true)?; Ok(1) };
    "SHGetFolderPathA" 5 |m| { let d = folder(m, m.arg(1)?); m.fill(m.arg(4)?, 260, &d, false)?; Ok(0) };
    "SHGetFolderPathW" 5 |m| { let d = folder(m, m.arg(1)?); m.fill(m.arg(4)?, 260, &d, true)?; Ok(0) };
    // An "item list" here is a block holding the folder's number.
    "SHGetSpecialFolderLocation" 3 |m| { let at = m.alloc(4, false)?; m.mem.w32(at, m.arg(1)?)?; m.mem.w32(m.arg(2)?, at)?; Ok(0) };
    "SHGetPathFromIDListA" 2 |m| { let d = folder(m, m.mem.r32(m.arg(0)?)?); m.fill(m.arg(1)?, 260, &d, false)?; Ok(1) };
    "SHGetPathFromIDListW" 2 |m| { let d = folder(m, m.mem.r32(m.arg(0)?)?); m.fill(m.arg(1)?, 260, &d, true)?; Ok(1) };
    "SHGetMalloc" 1 |_| Ok(0x8000_4005);
    "GetPrivateProfileStringA" 6 |m| profile_string(m, false);
    "GetPrivateProfileStringW" 6 |m| profile_string(m, true);
    "GetPrivateProfileIntA" 4 |m| profile_int(m, false);
    "GetPrivateProfileIntW" 4 |m| profile_int(m, true);
    "WritePrivateProfileStringA" 4 |m| write_profile(m, false);
    "WritePrivateProfileStringW" 4 |m| write_profile(m, true);
    "PathIsRelativeA" 1 |m| { let b = m.b(0)?; Ok(!(matches!(b.first(), Some(b'\\' | b'/')) || b.get(1) == Some(&b':')) as u32) };
    "PathIsRelativeW" 1 |m| { let p = m.s(0, true)?; Ok(!(p.starts_with(['\\', '/']) || p.as_bytes().get(1) == Some(&b':')) as u32) };
    "PathRemoveFileSpecA" 1 |m| { let b = m.b(0)?; match b.iter().rposition(|c| matches!(c, b'\\' | b'/')) { Some(i) => { m.mem.w8(m.arg(0)? + i as u32, 0)?; Ok(1) } None => Ok(0) } };
    "PathRemoveFileSpecW" 1 |m| { let b = m.w(0)?; match b.iter().rposition(|&c| c == 92 || c == 47) { Some(i) => { m.mem.w16(m.arg(0)? + i as u32 * 2, 0)?; Ok(1) } None => Ok(0) } };
    "PathFindNextComponentA" 1 |m| { let b = m.b(0)?; Ok(if b.is_empty() { 0 } else { m.arg(0)? + b.iter().position(|&c| c == b'\\').map_or(b.len(), |i| i + 1) as u32 }) };
    "PathSkipRootA" 1 |m| { let b = m.b(0)?; Ok(if b.get(1) == Some(&b':') && b.get(2) == Some(&b'\\') { m.arg(0)? + 3 } else if b.first() == Some(&b'\\') { m.arg(0)? + 1 } else { 0 }) };
    "PathStripToRootA" 1 |m| { let b = m.b(0)?; if b.get(1) == Some(&b':') { m.mem.w8(m.arg(0)? + 3, 0)?; Ok(1) } else { m.mem.w8(m.arg(0)?, 0)?; Ok(0) } };
    "PathCanonicalizeA" 2 |m| {
        let p = m.s(1, false)?;
        let mut out: Vec<&str> = Vec::new();
        for part in p.split('\\') {
            match part { "." => {} ".." => { if out.len() > 1 { out.pop(); } } x => out.push(x) }
        }
        m.fill(m.arg(0)?, 260, &out.join("\\"), false)?;
        Ok(1)
    };
    // --- Resources ---
    "FindResourceA" 3 |m| Ok(m.resource(m.arg(0)?, m.arg(2)?, m.arg(1)?)?.map_or(0, |r| r.0));
    "FindResourceW" 3 |m| Ok(m.resource(m.arg(0)?, m.arg(2)?, m.arg(1)?)?.map_or(0, |r| r.0));
    "LoadResource" 2 |m| m.arg(1);
    "LockResource" 1 |m| m.arg(0);
    "FreeResource" 1 |_| Ok(0);
    "LoadStringA" 4 |m| { let s = m.load_string(m.arg(0)?, m.arg(1)?)?; m.fill(m.arg(2)?, m.arg(3)?, &s, false) };
    "LoadStringW" 4 |m| { let s = m.load_string(m.arg(0)?, m.arg(1)?)?; m.fill(m.arg(2)?, m.arg(3)?, &s, true) };
    // --- Keyboard, mouse, windows ---
    "GetAsyncKeyState" 1 |m| Ok(if m.out.keys.contains(&(m.arg(0)? as u16)) { 0xffff_8001 } else { 0 });
    "GetKeyState" 1 |m| Ok(if m.out.keys.contains(&(m.arg(0)? as u16)) { 0xffff_8000 } else { 0 });
    "GetKeyboardState" 1 |m| { for k in 0..256u32 { let d = m.out.keys.contains(&(k as u16)); m.mem.w8(m.arg(0)? + k, if d { 0x80 } else { 0 })?; } Ok(1) };
    "MapVirtualKeyA" 2 |_| Ok(0);
    "MapVirtualKeyW" 2 |_| Ok(0);
    "GetCursorPos" 1 |m| { let (x, y) = m.out.mouse; m.mem.w32(m.arg(0)?, x as u32)?; m.mem.w32(m.arg(0)? + 4, y as u32)?; Ok(1) };
    "SetCursorPos" 2 |_| Ok(1);
    "ScreenToClient" 2 |_| Ok(1);
    "ClientToScreen" 2 |_| Ok(1);
    "ShowCursor" 1 |m| m.arg(0);
    "GetSystemMetrics" 1 |m| Ok(match m.arg(0)? { 0 | 16 | 61 | 78 => 1920, 1 | 17 | 62 | 79 => 1080, 80 => 1, 19 | 75 => 1, _ => 0 });
    "MessageBoxA" 4 |m| { let s = m.s(1, false)?; m.out.notes.push(s); Ok(1) };
    "MessageBoxW" 4 |m| { let s = m.s(1, true)?; m.out.notes.push(s); Ok(1) };
    "MessageBeep" 1 |_| Ok(1);
    "GetActiveWindow" 0 |_| Ok(0);
    "GetForegroundWindow" 0 |_| Ok(0);
    "GetFocus" 0 |_| Ok(0);
    "GetDesktopWindow" 0 |_| Ok(0);
    "SetFocus" 1 |_| Ok(0);
    "GetParent" 1 |_| Ok(0);
    "IsWindow" 1 |_| Ok(0);
    "IsIconic" 1 |_| Ok(0);
    "IsZoomed" 1 |_| Ok(0);
    "IsWindowVisible" 1 |_| Ok(1);
    "FindWindowA" 2 |_| Ok(0);
    "FindWindowW" 2 |_| Ok(0);
    "SendMessageA" 4 |_| Ok(0);
    "SendMessageW" 4 |_| Ok(0);
    "PostMessageA" 4 |_| Ok(1);
    "PostMessageW" 4 |_| Ok(1);
    "PeekMessageA" 5 |_| Ok(0);
    "PeekMessageW" 5 |_| Ok(0);
    "GetPropA" 2 |_| Ok(0);
    "GetPropW" 2 |_| Ok(0);
    "SetPropA" 3 |_| Ok(1);
    "SetPropW" 3 |_| Ok(1);
    "InvalidateRect" 3 |_| Ok(1);
    "GetClientRect" 2 |m| { m.mem.write_bytes(m.arg(1)?, &[0; 16])?; Ok(1) };
    "GetWindowRect" 2 |m| { m.mem.write_bytes(m.arg(1)?, &[0; 16])?; Ok(1) };
    "SetTimer" 4 |_| Ok(1);
    "KillTimer" 2 |_| Ok(1);
    "GetDC" 1 |_| Ok(0);
    "ReleaseDC" 2 |_| Ok(1);
    "joyGetPosEx" 2 |_| Ok(167);
    "joyGetDevCapsA" 3 |_| Ok(167);
    "joyGetDevCapsW" 3 |_| Ok(167);
    "joyGetNumDevs" 0 |_| Ok(0);
    "RegOpenKeyA" 3 |_| Ok(2);
    "RegOpenKeyW" 3 |_| Ok(2);
    "RegOpenKeyExA" 5 |_| Ok(2);
    "RegOpenKeyExW" 5 |_| Ok(2);
    "RegQueryValueExA" 6 |_| Ok(2);
    "RegQueryValueExW" 6 |_| Ok(2);
    "RegCreateKeyExA" 9 |_| Ok(5);
    "RegCreateKeyExW" 9 |_| Ok(5);
    "RegCloseKey" 1 |_| Ok(0);
    // --- C library: memory and start-up ---
    "malloc" 0 cpp_alloc;
    "??2@YAPAXI@Z" 0 cpp_alloc;
    "??_U@YAPAXI@Z" 0 cpp_alloc;
    "free" 0 release;
    "??3@YAXPAX@Z" 0 release;
    "??_V@YAXPAX@Z" 0 release;
    "calloc" 0 |m| m.alloc(m.arg(0)?.checked_mul(m.arg(1)?).ok_or(Fault::OutOfMemory)?, true);
    "realloc" 0 |m| m.realloc(m.arg(0)?, m.arg(1)?, false);
    "_msize" 0 |m| Ok(m.block_size(m.arg(0)?).unwrap_or(0));
    "_initterm" 0 initterm;
    "_initterm_e" 0 initterm;
    "_onexit" 0 |m| m.arg(0);
    "__dllonexit" 0 |m| m.arg(0);
    "atexit" 0 |_| Ok(0);
    "_lock" 0 |_| Ok(0);
    "_unlock" 0 |_| Ok(0);
    "_purecall" 0 |_| Err(Fault::Exit);
    "_errno" 0 |_| Ok(super::TEB + 0x700);
    "_setjmp3" 0 setjmp;
    "_setjmp" 0 setjmp;
    "longjmp" 0 |m| {
        let (at, v) = (m.arg(0)?, m.arg(1)?.max(1));
        let g = |m: &Machine, i: u32| m.mem.r32(at + i * 4);
        let frame = g(m, 6)?;
        if m.mem.r32(super::TEB)? != frame { m.unwind(frame, 0)?; }
        // Land just after the setjmp call: its return address is popped on the way out.
        m.cpu.r[EBP] = g(m, 0)?;
        m.cpu.r[EBX] = g(m, 1)?;
        m.cpu.r[EDI] = g(m, 2)?;
        m.cpu.r[ESI] = g(m, 3)?;
        m.cpu.r[ESP] = g(m, 4)?;
        let back = g(m, 5)?;
        m.mem.w32(m.cpu.r[ESP], back)?;
        Ok(v)
    };
    "memcpy" 0 copy_bytes;
    "memmove" 0 copy_bytes;
    "memset" 0 |m| { let d = vec![m.arg(1)? as u8; m.arg(2)?.min(1 << 28) as usize]; m.mem.write_bytes(m.arg(0)?, &d)?; m.arg(0) };
    "memcmp" 0 |m| Ok(order(&m.mem.bytes(m.arg(0)?, m.arg(2)?)?, &m.mem.bytes(m.arg(1)?, m.arg(2)?)?));
    "memchr" 0 |m| { let c = m.arg(1)? as u8; Ok(m.mem.bytes(m.arg(0)?, m.arg(2)?)?.iter().position(|&b| b == c).map_or(0, |i| m.arg(0).unwrap_or(0) + i as u32)) };
    "qsort" 0 qsort;
    // --- C library: strings ---
    "strlen" 0 |m| Ok(m.b(0)?.len() as u32);
    "wcslen" 0 |m| Ok(m.w(0)?.len() as u32);
    "strcpy" 0 |m| { let mut b = m.b(1)?; b.push(0); m.mem.write_bytes(m.arg(0)?, &b)?; m.arg(0) };
    "wcscpy" 0 |m| { let u = m.w(1)?; m.put_wide(m.arg(0)?, &u, true)?; m.arg(0) };
    "strcat" 0 |m| { let at = m.arg(0)? + m.b(0)?.len() as u32; let mut b = m.b(1)?; b.push(0); m.mem.write_bytes(at, &b)?; m.arg(0) };
    "wcscat" 0 |m| { let at = m.arg(0)? + m.w(0)?.len() as u32 * 2; let u = m.w(1)?; m.put_wide(at, &u, true)?; m.arg(0) };
    "strncpy" 0 |m| { let mut b = m.b(1)?; b.resize(m.arg(2)?.min(1 << 26) as usize, 0); m.mem.write_bytes(m.arg(0)?, &b)?; m.arg(0) };
    "wcsncpy" 0 |m| { let mut u = m.w(1)?; u.resize(m.arg(2)?.min(1 << 26) as usize, 0); m.put_wide(m.arg(0)?, &u, false)?; m.arg(0) };
    "strncat" 0 |m| { let at = m.arg(0)? + m.b(0)?.len() as u32; let mut b = m.b(1)?; b.truncate(m.arg(2)? as usize); b.push(0); m.mem.write_bytes(at, &b)?; m.arg(0) };
    "wcsncat" 0 |m| { let at = m.arg(0)? + m.w(0)?.len() as u32 * 2; let mut u = m.w(1)?; u.truncate(m.arg(2)? as usize); m.put_wide(at, &u, true)?; m.arg(0) };
    "strcmp" 0 |m| Ok(order(&m.b(0)?, &m.b(1)?));
    "wcscmp" 0 |m| Ok(order(&m.w(0)?, &m.w(1)?));
    "strncmp" 0 |m| { let n = m.arg(2)? as usize; let (mut a, mut b) = (m.b(0)?, m.b(1)?); a.truncate(n); b.truncate(n); Ok(order(&a, &b)) };
    "wcsncmp" 0 |m| { let n = m.arg(2)? as usize; let (mut a, mut b) = (m.w(0)?, m.w(1)?); a.truncate(n); b.truncate(n); Ok(order(&a, &b)) };
    "_stricmp" 0 |m| Ok(order(&m.b(0)?.to_ascii_lowercase(), &m.b(1)?.to_ascii_lowercase()));
    "_strcmpi" 0 |m| Ok(order(&m.b(0)?.to_ascii_lowercase(), &m.b(1)?.to_ascii_lowercase()));
    "_wcsicmp" 0 |m| Ok(m.s(0, true)?.to_lowercase().cmp(&m.s(1, true)?.to_lowercase()) as i32 as u32);
    "_strnicmp" 0 |m| { let n = m.arg(2)? as usize; let (mut a, mut b) = (m.b(0)?.to_ascii_lowercase(), m.b(1)?.to_ascii_lowercase()); a.truncate(n); b.truncate(n); Ok(order(&a, &b)) };
    "strchr" 0 |m| { let c = m.arg(1)? as u8; let mut b = m.b(0)?; b.push(0); Ok(find_in(m.arg(0)?, &b, &[c], 1)) };
    "wcschr" 0 |m| { let c = m.arg(1)? as u16; let mut b = m.w(0)?; b.push(0); Ok(find_in(m.arg(0)?, &b, &[c], 2)) };
    "strrchr" 0 |m| { let c = m.arg(1)? as u8; let mut b = m.b(0)?; b.push(0); Ok(b.iter().rposition(|&x| x == c).map_or(0, |i| m.arg(0).unwrap_or(0) + i as u32)) };
    "wcsrchr" 0 |m| { let c = m.arg(1)? as u16; let mut b = m.w(0)?; b.push(0); Ok(b.iter().rposition(|&x| x == c).map_or(0, |i| m.arg(0).unwrap_or(0) + i as u32 * 2)) };
    "strstr" 0 |m| Ok(find_in(m.arg(0)?, &m.b(0)?, &m.b(1)?, 1));
    "wcsstr" 0 |m| Ok(find_in(m.arg(0)?, &m.w(0)?, &m.w(1)?, 2));
    "strtok" 0 |m| m.token();
    "_strdup" 0 |m| { let mut b = m.b(0)?; b.push(0); let at = m.alloc(b.len() as u32, false)?; m.mem.write_bytes(at, &b)?; Ok(at) };
    "_wcsdup" 0 |m| { let u = m.w(0)?; let at = m.alloc(u.len() as u32 * 2 + 2, false)?; m.put_wide(at, &u, true)?; Ok(at) };
    "_strlwr" 0 |m| { let b = m.b(0)?.to_ascii_lowercase(); m.mem.write_bytes(m.arg(0)?, &b)?; m.arg(0) };
    "_strupr" 0 |m| { let b = m.b(0)?.to_ascii_uppercase(); m.mem.write_bytes(m.arg(0)?, &b)?; m.arg(0) };
    "_wcslwr" 0 |m| change_case(m, true, false);
    "_wcsupr" 0 |m| change_case(m, true, true);
    "_strrev" 0 |m| { let mut b = m.b(0)?; b.reverse(); m.mem.write_bytes(m.arg(0)?, &b)?; m.arg(0) };
    "atoi" 0 |m| Ok(leading_int(&m.s(0, false)?, 10).0.clamp(i32::MIN as i64, i32::MAX as i64) as u32);
    "atol" 0 |m| Ok(leading_int(&m.s(0, false)?, 10).0.clamp(i32::MIN as i64, i32::MAX as i64) as u32);
    "_wtoi" 0 |m| Ok(leading_int(&m.s(0, true)?, 10).0.clamp(i32::MIN as i64, i32::MAX as i64) as u32);
    "_wtol" 0 |m| Ok(leading_int(&m.s(0, true)?, 10).0.clamp(i32::MIN as i64, i32::MAX as i64) as u32);
    "atof" 0 |m| { let v = leading_float(&m.s(0, false)?).0; m.return_float(v) };
    "_wtof" 0 |m| { let v = leading_float(&m.s(0, true)?).0; m.return_float(v) };
    "strtol" 0 |m| { let (v, n) = leading_int(&m.s(0, false)?, m.arg(2)?); if m.arg(1)? != 0 { m.mem.w32(m.arg(1)?, m.arg(0)? + n as u32)?; } Ok(v.clamp(i32::MIN as i64, i32::MAX as i64) as u32) };
    "strtoul" 0 |m| { let (v, n) = leading_int(&m.s(0, false)?, m.arg(2)?); if m.arg(1)? != 0 { m.mem.w32(m.arg(1)?, m.arg(0)? + n as u32)?; } Ok(v.min(u32::MAX as i64) as u32) };
    "strtod" 0 |m| { let (v, n) = leading_float(&m.s(0, false)?); if m.arg(1)? != 0 { m.mem.w32(m.arg(1)?, m.arg(0)? + n as u32)?; } m.return_float(v) };
    "_itoa" 0 |m| { let (v, b) = (m.arg(0)?, m.arg(2)?.clamp(2, 36)); let s = if b == 10 { (v as i32).to_string() } else { digits(v as u64, b) }; m.fill(m.arg(1)?, 40, &s, false)?; m.arg(1) };
    "_ltoa" 0 |m| { let (v, b) = (m.arg(0)?, m.arg(2)?.clamp(2, 36)); let s = if b == 10 { (v as i32).to_string() } else { digits(v as u64, b) }; m.fill(m.arg(1)?, 40, &s, false)?; m.arg(1) };
    "_itow" 0 |m| { let (v, b) = (m.arg(0)?, m.arg(2)?.clamp(2, 36)); let s = if b == 10 { (v as i32).to_string() } else { digits(v as u64, b) }; m.fill(m.arg(1)?, 40, &s, true)?; m.arg(1) };
    "sprintf" 0 |m| sprintf(m, false, false, false);
    "vsprintf" 0 |m| sprintf(m, false, false, true);
    "_snprintf" 0 |m| sprintf(m, false, true, false);
    "_vsnprintf" 0 |m| sprintf(m, false, true, true);
    "swprintf" 0 |m| sprintf(m, true, false, false);
    "_snwprintf" 0 |m| sprintf(m, true, true, false);
    "_vsnwprintf" 0 |m| sprintf(m, true, true, true);
    "toupper" 0 |m| { let c = m.arg(0)?; Ok(if c < 128 { (c as u8).to_ascii_uppercase() as u32 } else { c }) };
    "tolower" 0 |m| { let c = m.arg(0)?; Ok(if c < 128 { lower(c as u8) as u32 } else { c }) };
    "isalpha" 0 |m| Ok((m.arg(0)? as u8).is_ascii_alphabetic() as u32);
    "isdigit" 0 |m| Ok((m.arg(0)? as u8).is_ascii_digit() as u32);
    "isalnum" 0 |m| Ok((m.arg(0)? as u8).is_ascii_alphanumeric() as u32);
    "isspace" 0 |m| Ok(matches!(m.arg(0)?, 9..=13 | 32) as u32);
    "isupper" 0 |m| Ok((m.arg(0)? as u8).is_ascii_uppercase() as u32);
    "islower" 0 |m| Ok((m.arg(0)? as u8).is_ascii_lowercase() as u32);
    "isprint" 0 |m| Ok(matches!(m.arg(0)?, 32..=126) as u32);
    // --- C library: numbers ---
    "rand" 0 |m| { m.rand = m.rand.wrapping_mul(214_013).wrapping_add(2_531_011); Ok(m.rand >> 16 & 0x7fff) };
    "srand" 0 |m| { m.rand = m.arg(0)?; Ok(0) };
    "abs" 0 |m| Ok((m.arg(0)? as i32).wrapping_abs() as u32);
    "labs" 0 |m| Ok((m.arg(0)? as i32).wrapping_abs() as u32);
    "_ftol" 0 |m| { let v = m.cpu.fpop(); let n = if v.abs() < 9.2e18 { v as i64 } else { i64::MIN }; m.cpu.r[EDX] = (n >> 32) as u32; Ok(n as u32) };
    "sin" 0 |m| { let v = m.double(0)?.sin(); m.return_float(v) };
    "cos" 0 |m| { let v = m.double(0)?.cos(); m.return_float(v) };
    "tan" 0 |m| { let v = m.double(0)?.tan(); m.return_float(v) };
    "asin" 0 |m| { let v = m.double(0)?.asin(); m.return_float(v) };
    "acos" 0 |m| { let v = m.double(0)?.acos(); m.return_float(v) };
    "atan" 0 |m| { let v = m.double(0)?.atan(); m.return_float(v) };
    "atan2" 0 |m| { let v = m.double(0)?.atan2(m.double(2)?); m.return_float(v) };
    "sinh" 0 |m| { let v = m.double(0)?.sinh(); m.return_float(v) };
    "cosh" 0 |m| { let v = m.double(0)?.cosh(); m.return_float(v) };
    "tanh" 0 |m| { let v = m.double(0)?.tanh(); m.return_float(v) };
    "sqrt" 0 |m| { let v = m.double(0)?.sqrt(); m.return_float(v) };
    "exp" 0 |m| { let v = m.double(0)?.exp(); m.return_float(v) };
    "log" 0 |m| { let v = m.double(0)?.ln(); m.return_float(v) };
    "log10" 0 |m| { let v = m.double(0)?.log10(); m.return_float(v) };
    "pow" 0 |m| { let v = m.double(0)?.powf(m.double(2)?); m.return_float(v) };
    "fmod" 0 |m| { let v = m.double(0)? % m.double(2)?; m.return_float(v) };
    "floor" 0 |m| { let v = m.double(0)?.floor(); m.return_float(v) };
    "ceil" 0 |m| { let v = m.double(0)?.ceil(); m.return_float(v) };
    "fabs" 0 |m| { let v = m.double(0)?.abs(); m.return_float(v) };
    "_CIpow" 0 |m| { let y = m.cpu.fpop(); let x = m.cpu.fpop(); m.return_float(x.powf(y)) };
    "_CIfmod" 0 |m| { let y = m.cpu.fpop(); let x = m.cpu.fpop(); m.return_float(x % y) };
    "_CIacos" 0 |m| { let x = m.cpu.fpop(); m.return_float(x.acos()) };
    "_CIasin" 0 |m| { let x = m.cpu.fpop(); m.return_float(x.asin()) };
    "_CIsinh" 0 |m| { let x = m.cpu.fpop(); m.return_float(x.sinh()) };
    "_CIcosh" 0 |m| { let x = m.cpu.fpop(); m.return_float(x.cosh()) };
    "_CItanh" 0 |m| { let x = m.cpu.fpop(); m.return_float(x.tanh()) };
    "_controlfp" 0 |_| Ok(0x9001f);
    // --- C library: files ---
    "fopen" 0 |m| fopen(m, false);
    "_wfopen" 0 |m| fopen(m, true);
    "fclose" 0 |m| Ok(if m.close_file(m.arg(0)?) { 0 } else { u32::MAX });
    "fflush" 0 |_| Ok(0);
    "fread" 0 |m| {
        let w = m.arg(1)?.max(1);
        let d = m.file_read(m.arg(3)?, w.saturating_mul(m.arg(2)?) as usize).unwrap_or_default();
        m.mem.write_bytes(m.arg(0)?, &d)?;
        Ok(d.len() as u32 / w)
    };
    "fwrite" 0 |m| { let d = m.mem.bytes(m.arg(0)?, m.arg(1)?.saturating_mul(m.arg(2)?))?; Ok(if m.file_write(m.arg(3)?, &d).is_some() { m.arg(2)? } else { 0 }) };
    "fseek" 0 |m| Ok(if m.file_seek(m.arg(0)?, m.arg(1)? as i32 as i64, m.arg(2)?).is_some() { 0 } else { u32::MAX });
    "ftell" 0 |m| Ok(m.open.get(&m.arg(0)?).map_or(u32::MAX, |f| f.pos as u32));
    "rewind" 0 |m| { m.file_seek(m.arg(0)?, 0, 0); Ok(0) };
    "feof" 0 |m| Ok(m.open.get(&m.arg(0)?).is_none_or(|f| f.eof) as u32);
    "ferror" 0 |_| Ok(0);
    "fgetc" 0 |m| Ok(m.file_read(m.arg(0)?, 1).and_then(|d| d.first().copied()).map_or(u32::MAX, u32::from));
    "fputc" 0 |m| { let c = m.arg(0)? as u8; Ok(if m.file_write(m.arg(1)?, &[c]).is_some() { c as u32 } else { u32::MAX }) };
    "fputs" 0 |m| { let b = m.b(0)?; Ok(if m.file_write(m.arg(1)?, &b).is_some() { 0 } else { u32::MAX }) };
    "fgets" 0 |m| {
        let (to, room, h) = (m.arg(0)?, m.arg(1)? as usize, m.arg(2)?);
        let mut line = Vec::new();
        while line.len() + 1 < room {
            match m.file_read(h, 1).and_then(|d| d.first().copied()) { Some(c) => { line.push(c); if c == b'\n' { break; } } None => break }
        }
        if line.is_empty() { return Ok(0); }
        line.push(0);
        m.mem.write_bytes(to, &line)?;
        Ok(to)
    };
    "fprintf" 0 |m| { let f = m.s(1, false)?; let s = format(m, &f, m.cpu.r[ESP] + 12, false)?; let b = ansi(&s); m.file_write(m.arg(0)?, &b); Ok(b.len() as u32) };
    "remove" 0 |m| { let p = m.s(0, false)?; let was = m.files.exists(&p); m.files.delete(&p); Ok(if was { 0 } else { u32::MAX }) };
    "_mkdir" 0 |m| Ok(if m.files.create_dir(&m.s(0, false)?).is_ok() { 0 } else { u32::MAX });
    "_wmkdir" 0 |m| Ok(if m.files.create_dir(&m.s(0, true)?).is_ok() { 0 } else { u32::MAX });
    "_chdir" 0 |_| Ok(0);
    "_wchdir" 0 |_| Ok(0);
    "_access" 0 |m| { let p = m.s(0, false)?; Ok(if m.files.exists(&p) || m.files.dir_exists(&p) { 0 } else { u32::MAX }) };
    // --- The runtime's store of one value per plugin (its library is the key) ---
    "mv:get" 2 |m| Ok(m.user_data.get(&m.arg(1)?).copied().unwrap_or(0));
    "mv:set" 3 |m| { let (k, v) = (m.arg(1)?, m.arg(2)?); m.user_data.insert(k, v); Ok(0) };
    // C++ objects whose methods are called through a register: `type_info`'s destructor.
    "??1type_info@@UAE@XZ" 0 |m| Ok(m.cpu.r[ECX]);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_files_are_edited_in_place() {
        let t = "[a]\r\nx=1\r\n\r\n[b]\r\ny=2\r\n";
        assert_eq!(ini_find(t, "A", "X").as_deref(), Some("1"));
        assert_eq!(ini_set(t, "a", Some("z"), Some("3")), "[a]\r\nx=1\r\nz=3\r\n\r\n[b]\r\ny=2\r\n");
        assert_eq!(ini_set(t, "b", Some("Y"), Some("5")), "[a]\r\nx=1\r\n\r\n[b]\r\nY=5\r\n");
        assert_eq!(ini_set(t, "a", None, None), "[b]\r\ny=2\r\n");
        assert_eq!(ini_set("", "n", Some("k"), Some("v")), "[n]\r\nk=v\r\n");
        assert_eq!(ini_names(t, None), ["a", "b"]);
        assert_eq!(ini_names(t, Some("b")), ["y"]);
    }

    #[test]
    fn numbers_at_the_start_of_text() {
        assert_eq!(leading_int(" -12ab", 10), (-12, 4));
        assert_eq!(leading_int("0x1f", 0), (31, 4));
        assert_eq!(leading_int("zz", 10), (0, 0));
        assert_eq!(leading_float("3.5e2x"), (350.0, 5));
        assert_eq!(general(0.0001, 6, false), "0.0001");
        assert_eq!(general(1234567.0, 6, false), "1.23457e+006");
        assert_eq!(general(2.5, 6, false), "2.5");
    }

    #[test]
    fn ansi_text_both_ways() {
        assert_eq!(ansi("é€漢"), [0xe9, 0x80, b'?']);
        assert_eq!(from_ansi(&[0xe9, 0x80]), "é€");
    }
}
