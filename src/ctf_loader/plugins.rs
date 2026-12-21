//! What a game's plugins (`.mfx` extensions) call their own conditions, actions and
//! expressions.
//!
//! A built game carries its plugins: 32-bit Windows libraries. Those KlikCore has no version
//! of are run in an emulator (`runtime/plugin.rs`); this module only reads them. Most still hold the labels and numbered tables the Fusion editor showed
//! in its menus, as plain data. Reading those says exactly what "action 93" of a plugin is
//! ("Set jump strength to %0") and which parameters it takes.
//!
//! Two forms are understood:
//! - classic plugins: string resources, and tables of 16-bit numbers
//!   `menu id, string id, code (0, 1, 2...), flags, parameter count n, n types, n string ids`
//!   for conditions, actions and expressions, stored one after the other;
//! - newer ones (made with DarkEdif): a JSON resource listing the same.
//! Plugins protected or stripped by their author have neither and stay unnamed.

use super::chunk::inflate;
use super::GameData;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    pub title: String,
    pub params: Vec<String>,
    pub flags: u16,
}

#[derive(Debug, Clone, Default)]
pub struct Plugin {
    /// File name without `.mfx`.
    pub name: String,
    pub conditions: Vec<Entry>,
    pub actions: Vec<Entry>,
    pub expressions: Vec<Entry>,
}

impl Plugin {
    fn is_empty(&self) -> bool {
        self.conditions.is_empty() && self.actions.is_empty() && self.expressions.is_empty()
    }

    /// The entry behind an event's number: conditions count down from -81, actions and
    /// expressions up from 80.
    pub fn entry(&self, kind: &str, num: i32) -> Option<&Entry> {
        let (list, i) = match kind {
            "cond" => (&self.conditions, -81 - num),
            "act" => (&self.actions, num - 80),
            "expr" => (&self.expressions, num - 80),
            _ => return None,
        };
        list.get(usize::try_from(i).ok()?)
    }
}

/// Every plugin of a game that names its features.
#[derive(Debug, Clone, Default)]
pub struct Plugins(pub Vec<Plugin>);

impl Plugins {
    pub fn read(game: &GameData) -> Self {
        let mut out = Vec::new();
        for (name, dll) in libraries(game) {
            let mut p = read_plugin(&dll).unwrap_or_default();
            p.name = name;
            if !p.is_empty() {
                out.push(p);
            }
        }
        Self(out)
    }

    /// `act ext:Layer/130` -> `act ext:Layer/130 "Set alpha-blending coefficient of layer
    /// %0 to %1"`; anything that isn't a named plugin feature comes back as it is.
    pub fn describe(&self, feature: &str) -> String {
        match self.lookup(feature) {
            Some(e) => format!("{feature} \"{}\"", e.title),
            None => feature.to_string(),
        }
    }

    fn lookup(&self, feature: &str) -> Option<&Entry> {
        let (kind, rest) = feature.split_once(' ')?;
        let (name, num) = rest.strip_prefix("ext:")?.rsplit_once('/')?;
        self.0.iter().find(|p| p.name.eq_ignore_ascii_case(name))?.entry(kind, num.parse().ok()?)
    }
}

/// The plugin libraries a game carries: (name without `.mfx`, contents).
pub fn libraries(game: &GameData) -> Vec<(String, Vec<u8>)> {
    let Ok(file) = std::fs::File::open(&game.path) else { return Vec::new() };
    // SAFETY: read-only view of a file nothing here writes to (as the loader's own map).
    let Ok(data) = (unsafe { memmap2::Mmap::map(&file) }) else { return Vec::new() };
    game.pack_files
        .iter()
        .filter_map(|f| {
            let name = strip_mfx(&f.name)?;
            let raw = data.get(f.offset..f.offset + f.size as usize)?;
            let dll = if raw.starts_with(b"MZ") { raw.to_vec() } else { inflate(raw, raw.len() * 3).unwrap_or_default() };
            Some((name.to_string(), dll))
        })
        .collect()
}

fn strip_mfx(name: &str) -> Option<&str> {
    let cut = name.len().checked_sub(4)?;
    name.get(cut..)?.eq_ignore_ascii_case(".mfx").then(|| &name[..cut])
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o.checked_add(2)?).map(|x| u16::from_le_bytes([x[0], x[1]]))
}

fn u32_at(b: &[u8], o: usize) -> Option<usize> {
    b.get(o..o.checked_add(4)?).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize)
}

/// The flags of a plugin's conditions, in order (empty if its file doesn't list them).
pub fn condition_flags(dll: &[u8]) -> Vec<u16> {
    read_plugin(dll).unwrap_or_default().conditions.iter().map(|c| c.flags).collect()
}

fn read_plugin(dll: &[u8]) -> Option<Plugin> {
    let res = resources(dll)?;
    let mut strings = HashMap::new();
    for (ty, id, data) in &res {
        if *ty == Some(6) {
            string_block(*id, data, &mut strings);
        }
    }
    let p = tables(dll, &strings);
    if !p.is_empty() {
        return Some(p);
    }
    res.iter().find_map(|(_, _, d)| from_json(d))
}

/// Every resource of a 32-bit library: (type id if it has a number, name id, data).
fn resources(b: &[u8]) -> Option<Vec<(Option<u32>, u32, &[u8])>> {
    let pe = u32_at(b, 0x3c)?;
    if b.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let sections = u16_at(b, pe + 6)? as usize;
    let table = pe + 24 + u16_at(b, pe + 20)? as usize;
    // The data directories follow 96 (PE32) or 112 (PE32+) bytes of optional header.
    let dirs = pe + 24 + if u16_at(b, pe + 24)? == 0x20b { 112 } else { 96 };
    let offset = |rva: usize| {
        (0..sections).find_map(|k| {
            let s = table + 40 * k;
            let (va, raw, ptr) = (u32_at(b, s + 12)?, u32_at(b, s + 16)?, u32_at(b, s + 20)?);
            (rva >= va && rva - va < raw).then(|| rva - va + ptr)
        })
    };
    let root = offset(u32_at(b, dirs + 16)?)?;
    let mut out = Vec::new();
    // Three levels: type, name, language.
    let mut todo = vec![(root, 0, None, 0u32)];
    while let Some((dir, level, ty, id)) = todo.pop() {
        let n = u16_at(b, dir + 12)? as usize + u16_at(b, dir + 14)? as usize;
        for k in 0..n.min(4096) {
            let (Some(name), Some(to)) = (u32_at(b, dir + 16 + 8 * k), u32_at(b, dir + 20 + 8 * k)) else { break };
            let number = (name >> 31 == 0).then_some(name as u32);
            let (ty, id) = match level {
                0 => (number, 0),
                1 => (ty, number.unwrap_or(0)),
                _ => (ty, id),
            };
            if to >> 31 == 1 {
                if level < 3 {
                    todo.push((root + (to & 0x7fff_ffff), level + 1, ty, id));
                }
            } else if let (Some(rva), Some(size)) = (u32_at(b, root + to), u32_at(b, root + to + 4)) {
                if let Some(d) = offset(rva).and_then(|o| b.get(o..o.checked_add(size)?)) {
                    out.push((ty, id, d));
                }
            }
        }
    }
    Some(out)
}

/// A string resource holds 16 length-prefixed UTF-16 strings; block n starts at id (n-1)*16.
fn string_block(block: u32, d: &[u8], out: &mut HashMap<u16, String>) {
    let mut o = 0;
    for k in 0..16 {
        let Some(len) = u16_at(d, o) else { return };
        o += 2;
        let end = o + 2 * len as usize;
        let Some(raw) = d.get(o..end) else { return };
        o = end;
        if len > 0 {
            let s: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            out.insert((block.saturating_sub(1) * 16 + k) as u16, String::from_utf16_lossy(&s));
        }
    }
}

/// Follow a table from byte `at`: its entries and where it ends.
fn chain(b: &[u8], mut at: usize, strings: &HashMap<u16, String>) -> (Vec<Entry>, usize) {
    let mut out = Vec::new();
    while let (Some(title), Some(code), Some(n)) =
        (u16_at(b, at + 2).and_then(|s| strings.get(&s)), u16_at(b, at + 4), u16_at(b, at + 8))
    {
        let n = n as usize;
        if code as usize != out.len() || n > 16 {
            break;
        }
        let params = (0..n).map(|k| u16_at(b, at + 10 + 2 * (n + k)).and_then(|s| strings.get(&s)).cloned().unwrap_or_default()).collect();
        out.push(Entry { title: clean(title), params, flags: u16_at(b, at + 6).unwrap_or(0) });
        at += 10 + 4 * n;
    }
    (out, at)
}

/// Titles start with "%o: " (the object's icon) or, in old plugins, two digits and "%s: ".
fn clean(title: &str) -> String {
    let t = title.trim();
    let t = t.strip_prefix("%o:").unwrap_or(t);
    let t = match t.as_bytes() {
        [a, b, ..] if a.is_ascii_digit() && b.is_ascii_digit() => &t[2..],
        _ => t,
    };
    t.strip_prefix("%s:").unwrap_or(t).trim().to_string()
}

fn tables(b: &[u8], strings: &HashMap<u16, String>) -> Plugin {
    // Every place a table could start, longest first. Short chance matches abound, so the
    // longest table anchors the search; the others lie right before and after it.
    let mut found: Vec<(usize, usize, Vec<Entry>)> = Vec::new();
    let mut at = 0;
    while at + 10 <= b.len() {
        if u16_at(b, at + 4) == Some(0) && u16_at(b, at + 2).is_some_and(|s| strings.contains_key(&s)) {
            let (list, end) = chain(b, at, strings);
            if !list.is_empty() {
                found.push((at, end, list));
            }
        }
        at += 2;
    }
    let Some(best) = found.iter().max_by_key(|f| f.2.len()).filter(|f| f.2.len() >= 2).cloned() else {
        return Plugin::default();
    };
    const GAP: usize = 16;
    let longest = |it: &mut dyn Iterator<Item = &(usize, usize, Vec<Entry>)>| it.max_by_key(|f| f.2.len()).cloned();
    let mut run = vec![best];
    while run.len() < 3 {
        let (start, end) = (run[0].0, run[run.len() - 1].1);
        let before = longest(&mut found.iter().filter(|f| f.1 <= start && start - f.1 <= GAP));
        let after = longest(&mut found.iter().filter(|f| f.0 >= end && f.0 - end <= GAP));
        match (before, after) {
            (Some(f), _) => run.insert(0, f),
            (None, Some(f)) => run.push(f),
            (None, None) => break,
        }
    }
    // Stored as conditions, actions, expressions; expressions are named like functions.
    let mut p = Plugin::default();
    let mut rest = Vec::new();
    for (at, _, list) in run {
        if list.iter().all(|e| e.title.ends_with('(')) {
            p.expressions = list;
        } else {
            rest.push((at, list));
        }
    }
    let is_condition = |at: usize| {
        let title = u16_at(b, at + 2).and_then(|s| strings.get(&s)).map_or("", |s| s.as_str());
        title.starts_with("%o") || title.contains("%s:")
    };
    match rest.len() {
        1 if !is_condition(rest[0].0) => p.actions = rest.remove(0).1,
        0 => {}
        _ => {
            let mut lists = rest.into_iter().map(|r| r.1);
            p.conditions = lists.next().unwrap_or_default();
            p.actions = lists.next().unwrap_or_default();
        }
    }
    p
}

/// DarkEdif's JSON: `{ language: { "Actions": [{ "Title": .., "Parameters": [[type, name]] }], .. } }`.
fn from_json(d: &[u8]) -> Option<Plugin> {
    let text = std::str::from_utf8(d).ok()?.trim_start_matches('\u{feff}').trim_end_matches('\0').trim();
    if !text.starts_with('{') {
        return None;
    }
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let langs = json.as_object()?;
    let lang = langs
        .iter()
        .find(|(k, _)| k.starts_with("English"))
        .map(|(_, v)| v)
        .or_else(|| langs.values().find(|v| v.get("Actions").is_some() || v.get("Conditions").is_some()))?;
    let list = |key: &str| -> Vec<Entry> {
        let items = lang.get(key).and_then(|v| v.as_array());
        items.into_iter().flatten().map(|e| Entry {
            title: clean(e.get("Title").and_then(|t| t.as_str()).unwrap_or("?")),
            params: e
                .get("Parameters")
                .and_then(|p| p.as_array())
                .into_iter()
                .flatten()
                .map(|p| p.get(1).and_then(|n| n.as_str()).unwrap_or("").to_string())
                .collect(),
            // As in the tables: 0x20 for a condition checked on every loop.
            flags: if e.get("Triggered").and_then(|t| t.as_bool()).unwrap_or(true) { 0 } else { 0x20 },
        }).collect()
    };
    let p = Plugin { name: String::new(), conditions: list("Conditions"), actions: list("Actions"), expressions: list("Expressions") };
    (!p.is_empty()).then_some(p)
}

/// `--plugins`: each plugin's named features, and how often the game's events use them.
pub fn report(game: &GameData) -> String {
    let plugins = Plugins::read(game);
    let uses = uses(game);
    let mut out = String::new();
    for ext in &game.extensions {
        let of = |kind: &str, num: i32| uses.get(&(ext.handle as i32 + 32, kind.to_string(), num)).copied().unwrap_or(0);
        let Some(p) = plugins.0.iter().find(|p| p.name.eq_ignore_ascii_case(&ext.name)) else {
            out += &format!("== {} (its file names nothing)\n", ext.name);
            continue;
        };
        out += &format!("== {}\n", p.name);
        for (kind, list) in [("cond", &p.conditions), ("act", &p.actions), ("expr", &p.expressions)] {
            for (i, e) in list.iter().enumerate() {
                let num = if kind == "cond" { -81 - i as i32 } else { 80 + i as i32 };
                let used = match of(kind, num) {
                    0 => String::new(),
                    n => format!("   [used {n}x]"),
                };
                let params = if e.params.is_empty() { String::new() } else { format!("   ({})", e.params.join("; ")) };
                out += &format!("  {kind:4} {num:4}  {}{params}{used}\n", e.title);
            }
        }
    }
    out
}

/// How often each plugin feature appears in the events: (object type, kind, number).
fn uses(game: &GameData) -> BTreeMap<(i32, String, i32), u32> {
    use super::events::Param;
    let mut out = BTreeMap::new();
    let mut add = |t: i32, kind: &str, num: i32| {
        if t >= 32 {
            *out.entry((t, kind.to_string(), num)).or_insert(0) += 1;
        }
    };
    for f in &game.frames {
        for g in &f.event_sheet.groups {
            for (kind, aces) in [("cond", &g.conditions), ("act", &g.actions)] {
                for a in aces.iter() {
                    add(a.object_type as i32, kind, a.num as i32);
                    for p in &a.params {
                        if let Param::Expression { tokens, .. } = &p.value {
                            for t in tokens {
                                add(t.object_type as i32, "expr", t.num as i32);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[(u16, &[u16])]) -> Vec<u8> {
        let mut v = Vec::new();
        for (code, (title, params)) in rows.iter().enumerate() {
            v.extend([9000 + code as u16, *title, code as u16, 0, params.len() as u16]);
            v.extend(params.iter().map(|_| 22u16));
            v.extend(params.iter());
        }
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn classic_tables_are_found_and_told_apart() {
        let strings: HashMap<u16, String> =
            [(100, "%o: Is ready"), (200, "Start"), (201, "Set speed to %0"), (202, "Speed"), (300, "GetSpeed(")]
                .map(|(k, v)| (k, v.to_string())).into();
        let mut b = vec![0xffu8; 40];
        b.extend(table(&[(100, &[])]));
        b.extend([0, 0]);
        b.extend(table(&[(200, &[]), (201, &[202])]));
        b.extend([0, 0]);
        b.extend(table(&[(300, &[])]));
        b.extend([0xff; 40]);
        let p = Plugin { name: "Demo".into(), ..tables(&b, &strings) };
        assert_eq!(p.entry("cond", -81).unwrap().title, "Is ready");
        assert_eq!(p.entry("act", 81).unwrap(), &Entry { title: "Set speed to %0".into(), params: vec!["Speed".into()], ..p.entry("act", 81).unwrap().clone() });
        assert_eq!(p.entry("expr", 80).unwrap().title, "GetSpeed(");
        assert!(p.entry("act", 82).is_none() && p.entry("cond", 80).is_none());
        let all = Plugins(vec![p]);
        assert_eq!(all.describe("act ext:demo/81"), "act ext:demo/81 \"Set speed to %0\"");
        assert_eq!(all.describe("act Active/81"), "act Active/81");
    }

    #[test]
    fn json_plugins_are_read() {
        let j = br#"{"English (United States)":{"Actions":[{"Title":"Play %0","Parameters":[["Text","File"]]}],"Conditions":[{"Title":"%o: Playing"}],"Expressions":[]}}"#;
        let p = from_json(j).unwrap();
        assert_eq!(p.entry("act", 80).unwrap().params, vec!["File".to_string()]);
        assert_eq!(p.entry("cond", -81).unwrap().title, "Playing");
    }

    #[test]
    fn garbage_is_harmless() {
        assert!(read_plugin(b"MZ").is_none());
        assert!(read_plugin(&[0xff; 400]).is_none());
        assert!(from_json(b"{]").is_none());
    }
}
