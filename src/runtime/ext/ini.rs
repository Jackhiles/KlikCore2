//! The standard "Ini" object (kcini.mfx): reads and writes Windows-style INI files.
//!
//! Index mapping (from the object's menu order, verified against how games call it):
//! actions 0 set group, 1 set item, 2 set value, 3/4 save/load object position (unsupported),
//! 5 set string, 6 set current file, 7 set value (item), 8 set value (group, item),
//! 9 set string (item), 10 set string (group, item), 11 delete item, 12 delete (group, item),
//! 13 delete group; expressions 0 value, 1 string, 2 value (item), 3 value (group, item),
//! 4 string (item), 5 string (group, item).

use super::{arg_i, arg_s, Extension};
use crate::ctf_loader::events::Comparison;
use crate::runtime::files::SaveFs;
use crate::runtime::value::Value;

#[derive(Default)]
pub struct Ini {
    /// Game-visible path of the current file.
    path: Option<String>,
    group: String,
    item: String,
    /// (group, [(item, value)]) in file order.
    data: Vec<(String, Vec<(String, String)>)>,
}

fn parse(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.push((name.to_string(), Vec::new()));
        } else if let Some((k, v)) = line.split_once('=') {
            if out.is_empty() {
                out.push((String::new(), Vec::new()));
            }
            out.last_mut()
                .expect("non-empty")
                .1
                .push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

impl Ini {
    /// File names without a folder live in %APPDATA%\MMFApplications, like the original object.
    pub(crate) fn resolve(name: &str, fs: &SaveFs) -> String {
        if name.contains(['\\', '/', ':']) {
            name.to_string()
        } else {
            let appdata = fs
                .appdata
                .as_ref()
                .map_or_else(String::new, |a| a.to_string_lossy().into_owned());
            format!("{appdata}\\MMFApplications\\{name}")
        }
    }

    fn load(&mut self, fs: &SaveFs) {
        self.data = self
            .path
            .as_ref()
            .and_then(|p| fs.read(p))
            .map(|b| parse(&crate::runtime::files::decode_text(&b)))
            .unwrap_or_default();
    }

    fn save(&self, fs: &SaveFs) {
        let Some(p) = &self.path else { return };
        let mut text = String::new();
        for (g, items) in &self.data {
            text.push_str(&format!("[{g}]\r\n"));
            for (k, v) in items {
                text.push_str(&format!("{k}={v}\r\n"));
            }
        }
        if let Err(e) = fs.write(p, text.as_bytes()) {
            // The sandboxed copy (the game's own path is never written).
            eprintln!("ini: cannot write {} (for {p}): {e}", fs.sandboxed(p).display());
        }
    }

    fn get(&self, group: &str, item: &str) -> Option<&str> {
        let (_, items) = self
            .data
            .iter()
            .find(|(g, _)| g.eq_ignore_ascii_case(group))?;
        items
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(item))
            .map(|(_, v)| v.as_str())
    }

    fn set(&mut self, group: &str, item: &str, value: String, fs: &SaveFs) {
        let gi = match self
            .data
            .iter()
            .position(|(g, _)| g.eq_ignore_ascii_case(group))
        {
            Some(i) => i,
            None => {
                self.data.push((group.to_string(), Vec::new()));
                self.data.len() - 1
            }
        };
        let items = &mut self.data[gi].1;
        match items.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(item)) {
            Some(entry) => entry.1 = value,
            None => items.push((item.to_string(), value)),
        }
        self.save(fs);
    }

    fn delete(&mut self, group: &str, item: Option<&str>, fs: &SaveFs) {
        match item {
            Some(item) => {
                if let Some((_, items)) = self
                    .data
                    .iter_mut()
                    .find(|(g, _)| g.eq_ignore_ascii_case(group))
                {
                    items.retain(|(k, _)| !k.eq_ignore_ascii_case(item));
                }
            }
            None => self.data.retain(|(g, _)| !g.eq_ignore_ascii_case(group)),
        }
        self.save(fs);
    }

    /// The Ini object's values are whole numbers: the plugin reads the digits the text
    /// starts with ("3.5" is 3, "a" is 0).
    fn whole(&self, group: &str, item: &str) -> Value {
        let s = self.get(group, item).unwrap_or("").trim_start();
        let (sign, digits) = match s.strip_prefix('-') {
            Some(d) => (-1, d),
            None => (1, s.strip_prefix('+').unwrap_or(s)),
        };
        let n = digits.bytes().take_while(u8::is_ascii_digit).fold(0i64, |n, d| (n * 10 + (d - b'0') as i64).min(1 << 32));
        Value::Int((sign * n).clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    }

    fn value(&self, group: &str, item: &str) -> Value {
        let s = self.get(group, item).unwrap_or("0").trim();
        match s.parse::<i32>() {
            Ok(i) => Value::Int(i),
            Err(_) => Value::Float(s.parse::<f64>().unwrap_or(0.0)),
        }
    }

    fn string(&self, group: &str, item: &str) -> Value {
        Value::Str(self.get(group, item).unwrap_or("").to_string())
    }
}

impl Extension for Ini {
    fn condition(
        &self,
        _idx: usize,
        _args: &[Value],
        _cmp: Comparison,
        _fs: &SaveFs,
    ) -> Option<bool> {
        None
    }

    fn action(&mut self, idx: usize, args: &[Value], fs: &SaveFs) -> bool {
        let (g, i) = (self.group.clone(), self.item.clone());
        match idx {
            0 => self.group = arg_s(args, 0),
            1 => self.item = arg_s(args, 0),
            2 => self.set(&g, &i, arg_i(args, 0).to_string(), fs),
            5 => self.set(&g, &i, arg_s(args, 0), fs),
            6 => {
                self.path = Some(Self::resolve(&arg_s(args, 0), fs));
                self.load(fs);
            }
            7 => self.set(&g, &arg_s(args, 0), arg_i(args, 1).to_string(), fs),
            8 => self.set(
                &arg_s(args, 0),
                &arg_s(args, 1),
                arg_i(args, 2).to_string(),
                fs,
            ),
            9 => self.set(&g, &arg_s(args, 0), arg_s(args, 1), fs),
            10 => self.set(&arg_s(args, 0), &arg_s(args, 1), arg_s(args, 2), fs),
            11 => self.delete(&g, Some(&arg_s(args, 0)), fs),
            12 => self.delete(&arg_s(args, 0), Some(&arg_s(args, 1)), fs),
            13 => self.delete(&arg_s(args, 0), None, fs),
            _ => return false,
        }
        true
    }

    fn expression(&self, idx: usize, args: &[Value], _fs: &SaveFs) -> Option<Value> {
        let (g, i) = (&self.group, &self.item);
        Some(match idx {
            0 => self.whole(g, i),
            1 => self.string(g, i),
            2 => self.whole(g, &arg_s(args, 0)),
            3 => self.whole(&arg_s(args, 0), &arg_s(args, 1)),
            4 => self.string(g, &arg_s(args, 0)),
            5 => self.string(&arg_s(args, 0), &arg_s(args, 1)),
            _ => return None,
        })
    }
}

/// "Ini++ v1.5" (INI++15.mfx). The plugin itself is preferred (`ext::PREFER_PLUGIN`); this
/// simpler version serves games whose copy can't be run. Names and numbers are the plugin's own (`--plugins` lists
/// them). Changes are always saved. Not done: its dialog, search, undo, global values,
/// saved objects, hashing, compression and encryption, CSV and charts. The object's settings
/// can name a file (no folder: it lives in MMFApplications, like the standard Ini object's;
/// unconfirmed), loaded when first used.
#[derive(Default)]
pub struct IniPlus {
    ini: std::cell::RefCell<Ini>,
    /// File named in the object's settings, not loaded yet.
    pending: std::cell::RefCell<Option<String>>,
}

impl IniPlus {
    /// The file the object's settings name.
    pub fn file_name(data: &[u8]) -> Option<String> {
        let name: String = data.get(2..)?.iter().take(260).take_while(|&&b| b != 0).map(|&b| b as char).collect();
        (!name.trim().is_empty()).then(|| name.trim().to_string())
    }

    pub fn from_data(data: Option<&[u8]>) -> Self {
        let name = data.and_then(Self::file_name);
        let ini = Ini { group: String::new(), ..Default::default() };
        IniPlus { ini: std::cell::RefCell::new(ini), pending: std::cell::RefCell::new(name) }
    }

    /// Load the file the settings name, the first time the object is used.
    fn ready(&self, fs: &SaveFs) {
        if let Some(name) = self.pending.borrow_mut().take() {
            let mut ini = self.ini.borrow_mut();
            if ini.path.is_none() {
                ini.path = Some(Ini::resolve(&name, fs));
                ini.load(fs);
            }
        }
    }

    fn get_value(&self, group: &str, item: &str, default: Option<&Value>) -> Value {
        let ini = self.ini.borrow();
        match ini.get(group, item) {
            None => default.cloned().unwrap_or(Value::Int(0)),
            Some(_) => ini.value(group, item),
        }
    }
}

impl Extension for IniPlus {
    fn condition(&self, idx: usize, args: &[Value], _: Comparison, fs: &SaveFs) -> Option<bool> {
        self.ready(fs);
        let ini = self.ini.borrow();
        let group = |g: &str| ini.data.iter().any(|(n, _)| n.eq_ignore_ascii_case(g.trim()));
        match idx {
            0 => Some(group(&ini.group)),
            1 => Some(ini.get(&ini.group, arg_s(args, 0).trim()).is_some()),
            3 => Some(group(&arg_s(args, 0))),
            4 => Some(ini.get(arg_s(args, 0).trim(), arg_s(args, 1).trim()).is_some()),
            // Its dialog, search and undo events never happen.
            7..=9 | 13..=14 | 16..=19 => Some(false),
            _ => None,
        }
    }

    fn action(&mut self, idx: usize, args: &[Value], fs: &SaveFs) -> bool {
        if !matches!(idx, 42 | 43 | 78) {
            self.ready(fs);
        }
        let mut ini = self.ini.borrow_mut();
        let g = ini.group.clone();
        let text = |i: usize| args.get(i).map(|v| v.to_string()).unwrap_or_default();
        match idx {
            0 => ini.group = arg_s(args, 0),
            // (item, type, value)
            1 => ini.set(&g, &arg_s(args, 0), text(2), fs),
            2 => ini.set(&g, &arg_s(args, 0), arg_s(args, 1), fs),
            9 => ini.delete(&g, None, fs),
            10 => ini.delete(&g, Some(&arg_s(args, 0)), fs),
            // Rename the current group, an item of it, or a group by name.
            11 | 22 => {
                let (old, new) = if idx == 11 { (g, arg_s(args, 0)) } else { (arg_s(args, 0), arg_s(args, 1)) };
                if let Some(e) = ini.data.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&old)) {
                    e.0 = new.clone();
                }
                if ini.group.eq_ignore_ascii_case(&old) {
                    ini.group = new;
                }
                ini.save(fs);
            }
            12 => {
                let (old, new) = (arg_s(args, 0), arg_s(args, 1));
                if let Some(v) = ini.get(&g, &old).map(str::to_string) {
                    // Third setting: may it replace an item already called that?
                    if arg_i(args, 2) != 0 || ini.get(&g, &new).is_none() {
                        ini.delete(&g, Some(&old), fs);
                        ini.set(&g, &new, v, fs);
                    }
                }
            }
            // (group, item, type, value)
            14 => ini.set(&arg_s(args, 0), &arg_s(args, 1), text(3), fs),
            15 => ini.set(&arg_s(args, 0), &arg_s(args, 1), arg_s(args, 2), fs),
            27 => {
                if let Some(v) = ini.get(&arg_s(args, 0), &arg_s(args, 1)).map(str::to_string) {
                    ini.set(&arg_s(args, 2), &arg_s(args, 3), v, fs);
                }
            }
            28 => ini.delete(&arg_s(args, 0), None, fs),
            29 => ini.delete(&arg_s(args, 0), Some(&arg_s(args, 1)), fs),
            30 => {
                let item = arg_s(args, 0);
                for (_, items) in ini.data.iter_mut() {
                    items.retain(|(k, _)| !k.eq_ignore_ascii_case(&item));
                }
                ini.save(fs);
            }
            32 => {
                ini.data.clear();
                ini.save(fs);
            }
            // New file (keeping the data unless told to clear it), load a file, or one of the
            // two through the menu entry (78).
            42 => {
                self.pending.borrow_mut().take();
                let name = arg_s(args, 0);
                if !name.is_empty() {
                    ini.path = Some(Ini::resolve(&name, fs));
                }
                if arg_i(args, 1) != 0 {
                    ini.data.clear();
                }
                ini.save(fs);
            }
            43 | 78 => {
                self.pending.borrow_mut().take();
                ini.path = Some(Ini::resolve(&arg_s(args, 0), fs));
                ini.load(fs);
            }
            44 => ini.save(fs),
            45 => {
                ini.path = Some(Ini::resolve(&arg_s(args, 0), fs));
                ini.save(fs);
            }
            47 => {
                ini.path = None;
                ini.data.clear();
            }
            // Text in INI format: replace (0) or merge into (1) the data.
            48 => {
                if arg_i(args, 1) == 0 {
                    ini.data.clear();
                }
                for (group, items) in parse(&arg_s(args, 0)) {
                    for (k, v) in items {
                        ini.set(&group, &k, v, fs);
                    }
                }
                ini.save(fs);
            }
            // Settings with nothing to do here: autosave, letter case, quotes, undo.
            49 | 53 | 55 | 81..=83 => {}
            _ => return false,
        }
        true
    }

    fn expression(&self, idx: usize, args: &[Value], fs: &SaveFs) -> Option<Value> {
        self.ready(fs);
        let ini = self.ini.borrow();
        let g = ini.group.clone();
        let string = |group: &str, item: &str, default: Option<&Value>| {
            Value::Str(ini.get(group, item).map(str::to_string).unwrap_or_else(|| default.map(|v| v.to_string()).unwrap_or_default()))
        };
        let count = |group: &str| ini.data.iter().find(|(n, _)| n.eq_ignore_ascii_case(group)).map_or(0, |(_, i)| i.len()) as i32;
        Some(match idx {
            0 => self.get_value(&g, &arg_s(args, 0), args.get(1)),
            1 => string(&g, &arg_s(args, 0), args.get(1)),
            7 => Value::Int(count(&g)),
            8 => self.get_value(&arg_s(args, 0), &arg_s(args, 1), args.get(2)),
            9 => string(&arg_s(args, 0), &arg_s(args, 1), args.get(2)),
            16 => Value::Int(ini.data.len() as i32),
            17 => Value::Int(count(&arg_s(args, 0))),
            18 => Value::Int(ini.data.iter().map(|(_, i)| i.len()).sum::<usize>() as i32),
            38 => Value::Str(g),
            40 => Value::Str(ini.path.clone().unwrap_or_default()),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_lookup_is_case_insensitive() {
        let ini = Ini {
            data: parse("[Game]\r\nmoney=150\r\nname=Bob\r\n"),
            group: "game".into(),
            ..Default::default()
        };
        assert_eq!(ini.value("game", "MONEY"), Value::Int(150));
        assert_eq!(ini.string("GAME", "name"), Value::Str("Bob".into()));
        assert_eq!(ini.value("GAME", "missing"), Value::Int(0));
    }

    #[test]
    fn ini_values_are_whole_numbers() {
        let ini = Ini { data: parse("[g]\na=3.5\nb=-12x\nc=word\nd=99999999999\n"), ..Default::default() };
        let v = |i| ini.whole("g", i);
        assert_eq!((v("a"), v("b"), v("c"), v("d"), v("e")), (Value::Int(3), Value::Int(-12), Value::Int(0), Value::Int(i32::MAX), Value::Int(0)));
    }

    /// "Delete current group" (9) must leave the other groups alone; "clear all" is 32.
    #[test]
    fn ini_plus_deletes_only_what_it_is_told_to() {
        let dir = std::env::temp_dir().join(format!("klikcore-iniplus-{}", std::process::id()));
        let mut fs = SaveFs::new(&dir.join("game.exe"), dir.clone());
        fs.isolated = true;
        let mut p = IniPlus::from_data(None);
        let s = |t: &str| Value::Str(t.into());
        assert!(p.action(48, &[s("[a]\r\nx=1\r\ny=2\r\n[b]\r\nz=hi\r\n"), Value::Int(0)], &fs));
        assert!(p.action(0, &[s("a"), Value::Int(1)], &fs));
        assert_eq!(p.expression(7, &[], &fs), Some(Value::Int(2)));
        assert_eq!(p.condition(1, &[s("x")], Comparison::Equal, &fs), Some(true));
        assert!(p.action(9, &[], &fs));
        assert_eq!(p.condition(0, &[], Comparison::Equal, &fs), Some(false));
        assert_eq!(p.expression(9, &[s("b"), s("z"), s("")], &fs), Some(s("hi")));
        assert!(p.action(32, &[], &fs));
        assert_eq!(p.expression(16, &[], &fs), Some(Value::Int(0)));
        let _ = std::fs::remove_dir_all(dir);
    }
}
