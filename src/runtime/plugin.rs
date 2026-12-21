//! Runs the plugins a game brings along, for the features KlikCore doesn't have itself.
//!
//! The plugin's code runs in the emulator (`crate::x86`); this side plays the part of the
//! Fusion runtime for it, following the published extension SDK: it creates the plugin's
//! "run objects" from their saved settings, calls conditions, actions and expressions
//! through the plugin's tables, hands over parameters, and collects raised events.

use super::files::SaveFs;
use super::value::Value;
use crate::ctf_loader::GameData;
use crate::x86::{Fault, Machine, Param};
use std::collections::{BTreeMap, HashMap};

/// Places in the run header and run object (from the SDK's structures, as compiled into
/// every plugin).
const RH_APP: u32 = 0x18;
const RH_FUNCTIONS: u32 = 0x360;
const HO_RUN_HEADER: u32 = 0x08;
const HO_X: u32 = 0x4c;
const HO_Y: u32 = 0x54;
const HO_WIDTH: u32 = 0x60;
const HO_HEIGHT: u32 = 0x64;
const HO_FLAGS: u32 = 0x7c;
/// Set by an expression that gives back a string / a decimal number.
const HOF_STRING: u16 = 0x8000;
const HOF_FLOAT: u16 = 0x4000;
/// The editor's data starts with its size (twice), version, id and a private number.
/// Flag of a condition that is checked on every loop. One without it is an event: true
/// only while the plugin raises it.
const POLLED: u16 = 0x20;
const EDIT_HEADER: usize = 20;
const MV_GET_DATA: u32 = 0x124;
const MV_SET_DATA: u32 = 0x128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Condition,
    Action,
    Expression,
}

struct Loaded {
    module: usize,
    /// (address, entries) of the condition, action and expression tables.
    tables: [(u32, u32); 3],
    unicode: bool,
    /// Which conditions are events the plugin raises (as far as known).
    events: std::collections::HashSet<usize>,
    /// Why it can't be used.
    failed: Option<String>,
}

/// Something handed to a plugin's condition, action or expression.
#[derive(Debug, Clone)]
pub enum Arg {
    Value(Value),
    /// An object of the game: the plugin gets a stand-in it can read and move.
    Object { id: u32, oi: u16, x: i32, y: i32, w: i32, h: i32 },
}

impl Arg {
    pub fn shown(&self) -> String {
        match self {
            Arg::Value(v) if v.is_str() => format!("{:?}", v.to_string()),
            Arg::Value(v) => v.to_string(),
            Arg::Object { oi, .. } => format!("object {oi}"),
        }
    }
}

/// One condition, action or expression, as the plugin describes it.
#[derive(Debug, Clone, Default)]
pub struct Feature {
    /// The plugin had an answer (most have these functions emptied in a built game).
    pub described: bool,
    pub title: String,
    pub flags: u16,
    pub params: Vec<u16>,
}

struct RunObject {
    plugin: String,
    rd: u32,
    ed: u32,
    /// Its every-tick routine asked not to be called again.
    idle: bool,
    size: (i32, i32),
}

/// What the plugins a game carries call their features: read from their files, and asked of
/// the plugins themselves where the files hold no names.
pub fn names(game: &GameData) -> crate::ctf_loader::plugins::Plugins {
    let mut known = crate::ctf_loader::plugins::Plugins::read(game);
    let files = SaveFs::new(&game.path, std::env::temp_dir().join("klikcore-plugins"));
    if game.extensions.iter().any(|e| !known.0.iter().any(|p| p.name.eq_ignore_ascii_case(&e.name))) {
        if let Some(mut p) = Plugins::new(game, files) {
            p.add_names(&mut known);
        }
    }
    known
}

/// An event a plugin raised: the object's instance, the condition's number.
pub type Raised = (u32, i16);

pub struct Plugins {
    machine: Machine,
    files: BTreeMap<String, Vec<u8>>,
    loaded: HashMap<String, Loaded>,
    /// Instance id -> its run object.
    objects: HashMap<u32, RunObject>,
    by_address: HashMap<u32, u32>,
    run_header: u32,
    app: u32,
    mv: u32,
    raised: Vec<Raised>,
    /// Stand-ins for the game's objects: instance id -> address, and those moved.
    others: HashMap<u32, u32>,
    moved: Vec<(u32, i32, i32)>,
    /// Features that never came back: not tried again.
    endless: std::collections::HashSet<(String, Kind, usize)>,
    /// What went wrong, once each.
    pub problems: Vec<String>,
}

impl Plugins {
    /// Ready the plugins of a game (nothing runs until an object needs one).
    pub fn new(game: &GameData, files: SaveFs) -> Option<Self> {
        let dlls = crate::ctf_loader::plugins::libraries(game);
        if dlls.is_empty() {
            return None;
        }
        let mut machine = Machine::new(files);
        let run_header = machine.alloc(0x1000, true).ok()?;
        for n in 0..32 {
            let f = machine.runtime_function(n);
            machine.mem.w32(run_header + RH_FUNCTIONS + n * 4, f).ok()?;
        }
        // The application and frame records (all zero: no parent application).
        let app = machine.alloc(0x1000, true).ok()?;
        machine.mem.w32(run_header + RH_APP, app).ok()?;
        let frame = machine.alloc(0x1000, true).ok()?;
        machine.mem.w32(run_header + RH_APP + 4, frame).ok()?;
        let mv = machine.alloc(0x400, true).ok()?;
        for (at, name) in [(MV_GET_DATA, "mv:get"), (MV_SET_DATA, "mv:set")] {
            let f = machine.api(name);
            machine.mem.w32(mv + at, f).ok()?;
        }
        Some(Self {
            machine,
            files: dlls.into_iter().map(|(n, d)| (n.to_ascii_lowercase(), d)).collect(),
            loaded: HashMap::new(),
            objects: HashMap::new(),
            by_address: HashMap::new(),
            run_header,
            app,
            mv,
            raised: Vec::new(),
            others: HashMap::new(),
            moved: Vec::new(),
            endless: Default::default(),
            problems: Vec::new(),
        })
    }

    /// Names for the features of plugins whose file holds none, asked of the plugins.
    pub fn add_names(&mut self, known: &mut crate::ctf_loader::plugins::Plugins) {
        use crate::ctf_loader::plugins::{Entry, Plugin};
        for name in self.names() {
            if known.0.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) || self.load(&name).is_err() {
                continue;
            }
            let mut list = |kind: Kind| -> Vec<Entry> {
                (0..self.loaded[&name].tables[kind as usize].1 as usize)
                    .map(|i| Entry { title: self.describe(&name, kind, i).unwrap_or_default().title.replace("%o:", "").trim().to_string(), ..Default::default() })
                    .collect()
            };
            let p = Plugin { conditions: list(Kind::Condition), actions: list(Kind::Action), expressions: list(Kind::Expression), name: name.clone() };
            if [&p.conditions, &p.actions, &p.expressions].iter().any(|l| l.iter().any(|e| !e.title.is_empty())) {
                known.0.push(p);
            }
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
    }

    /// Load a plugin if it isn't yet. An error says why it can't be used.
    pub fn load(&mut self, name: &str) -> Result<(), String> {
        let name = name.to_ascii_lowercase();
        if !self.loaded.contains_key(&name) {
            let l = self.start(&name);
            if let Some(e) = &l.failed {
                self.problems.push(format!("plugin {name} can't be run: {e}"));
            }
            let conditions = l.tables[0].1 as usize;
            let ok = l.failed.is_none();
            self.loaded.insert(name.clone(), l);
            if ok {
                // From the plugin itself, else from the table kept in its file.
                let kept = self.files.get(&name).map(|d| crate::ctf_loader::plugins::condition_flags(d)).unwrap_or_default();
                let events = (0..conditions).filter(|&i| {
                    match self.describe(&name, Kind::Condition, i).filter(|f| f.described) {
                        Some(f) => f.flags & POLLED == 0,
                        None => kept.len() == conditions && kept[i] & POLLED == 0,
                    }
                });
                let events = events.collect::<Vec<_>>();
                self.loaded.get_mut(&name).expect("just added").events = events.into_iter().collect();
            }
        }
        match &self.loaded[&name].failed {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }

    fn start(&mut self, name: &str) -> Loaded {
        let mut l = Loaded { module: 0, tables: [(0, 0); 3], unicode: false, events: Default::default(), failed: None };
        let mut go = || -> Result<(), String> {
            let dll = self.files.get(name).ok_or("the game doesn't include it")?;
            l.module = self.machine.load(name, dll)?;
            let get = |m: &Machine, f: &str| m.modules[l.module].exports.get(f).copied();
            let say = |e: Fault| e.to_string();
            let m = &mut self.machine;
            // GetInfos(8): made for Unicode? (Older plugins don't have the question.)
            if let Some(f) = get(m, "GetInfos") {
                l.unicode = m.call(f, &[8]).map_err(say)? != 0;
            }
            if let Some(f) = get(m, "Initialize") {
                m.call(f, &[self.mv, 1]).map_err(say)?;
            }
            let f = get(m, "GetRunObjectInfos").ok_or("it isn't a Fusion plugin")?;
            let info = m.alloc(64, true).map_err(say)?;
            m.call(f, &[self.mv, info]).map_err(say)?;
            let r = |m: &Machine, o: u32| m.mem.r32(info + o).map_err(say);
            let counts = [r(m, 12)? & 0xffff, r(m, 12)? >> 16, r(m, 16)? & 0xffff];
            for i in 0..3 {
                l.tables[i] = (r(m, i as u32 * 4)?, counts[i]);
            }
            for (f, args) in [("StartApp", vec![self.mv, self.app]), ("StartFrame", vec![self.mv, 0, 0])] {
                if let Some(at) = get(m, f) {
                    m.call(at, &args).map_err(say)?;
                }
            }
            Ok(())
        };
        if let Err(e) = go() {
            l.failed = Some(e);
        }
        l
    }

    fn call_export(&mut self, plugin: &str, f: &str, args: &[u32]) -> Result<Option<u32>, Fault> {
        let Some(at) = self.loaded.get(plugin).and_then(|l| self.machine.modules[l.module].exports.get(f)).copied() else { return Ok(None) };
        self.machine.call(at, args).map(Some)
    }

    /// Create the plugin's object for a new instance. False: this one can't be run.
    pub fn create(&mut self, instance: u32, plugin: &str, data: &[u8], version: u32, at: (f64, f64)) -> bool {
        let plugin = plugin.to_ascii_lowercase();
        if self.load(&plugin).is_err() {
            return false;
        }
        match self.create_object(&plugin, data, version, at) {
            Ok(o) => {
                self.by_address.insert(o.rd, instance);
                self.objects.insert(instance, o);
                self.collect();
                true
            }
            Err(e) => {
                self.problem(format!("plugin {plugin} can't create its object: {e}"));
                false
            }
        }
    }

    fn create_object(&mut self, plugin: &str, data: &[u8], version: u32, (x, y): (f64, f64)) -> Result<RunObject, Fault> {
        let m = &mut self.machine;
        let size = (data.len() + EDIT_HEADER) as u32;
        // Room to spare: a plugin may read a little further than an older version saved.
        let ed = m.alloc(size + 4096, true)?;
        for (i, v) in [size, size, version, 0, 0].into_iter().enumerate() {
            m.mem.w32(ed + i as u32 * 4, v)?;
        }
        m.mem.write_bytes(ed + EDIT_HEADER as u32, data)?;
        let n = self.call_export(plugin, "GetRunObjectDataSize", &[self.run_header, ed])?.unwrap_or(0x200);
        let m = &mut self.machine;
        let rd = m.alloc(n.clamp(0x200, 1 << 24) + 0x100, true)?;
        for (o, v) in [(4, n), (HO_RUN_HEADER, self.run_header), (HO_X, x as i32 as u32), (HO_Y, y as i32 as u32)] {
            m.mem.w32(rd + o, v)?;
        }
        let cob = m.alloc(64, true)?;
        m.mem.w32(cob + 4, x as i32 as u32)?;
        m.mem.w32(cob + 8, y as i32 as u32)?;
        self.call_export(plugin, "CreateRunObject", &[rd, ed, cob])?;
        let m = &mut self.machine;
        m.free(cob);
        let size = (m.mem.r32(rd + HO_WIDTH)? as i32, m.mem.r32(rd + HO_HEIGHT)? as i32);
        Ok(RunObject { plugin: plugin.to_string(), rd, ed, idle: false, size })
    }

    pub fn has(&self, instance: u32) -> bool {
        self.objects.contains_key(&instance)
    }

    pub fn size(&self, instance: u32) -> Option<(i32, i32)> {
        self.objects.get(&instance).map(|o| o.size)
    }

    pub fn destroy(&mut self, instance: u32) {
        let Some(o) = self.objects.remove(&instance) else { return };
        self.by_address.remove(&o.rd);
        let r = self.call_export(&o.plugin, "DestroyRunObject", &[o.rd, 0]);
        self.note(&o.plugin, "DestroyRunObject", r.map(|_| 0));
        self.machine.free(o.rd);
        self.machine.free(o.ed);
    }

    fn problem(&mut self, p: String) {
        if !self.problems.contains(&p) && self.problems.len() < 200 {
            self.problems.push(p);
        }
    }

    fn note(&mut self, plugin: &str, what: &str, r: Result<u32, Fault>) -> Option<u32> {
        r.map_err(|e| self.problem(format!("plugin {plugin}, {what}: {e}"))).ok()
    }

    /// Take in the events raised since the last time.
    fn collect(&mut self) {
        for (rd, n) in std::mem::take(&mut self.machine.out.events) {
            if let (Some(&i), Ok(n)) = (self.by_address.get(&rd), i16::try_from(-81 - n)) {
                self.raised.push((i, n));
            }
        }
    }

    /// The game objects plugins moved since the last time: (instance, x, y).
    pub fn take_moved(&mut self) -> Vec<(u32, i32, i32)> {
        std::mem::take(&mut self.moved)
    }

    /// A run object standing for one of the game's own: number, type, place and size.
    fn stand_in(&mut self, id: u32, oi: u16, (x, y, w, h): (i32, i32, i32, i32)) -> Result<u32, Fault> {
        let m = &mut self.machine;
        let at = match self.others.get(&id) {
            Some(&at) => at,
            None => {
                let at = m.alloc(0x400, true)?;
                self.others.insert(id, at);
                m.mem.w16(at, id as u16)?;
                m.mem.w32(at + 4, 0x400)?;
                m.mem.w32(at + HO_RUN_HEADER, self.run_header)?;
                m.mem.w16(at + 0x0e, oi)?;
                m.mem.w16(at + 0x14, 2)?;
                at
            }
        };
        for (o, v) in [(HO_X, x), (HO_Y, y), (HO_WIDTH, w), (HO_HEIGHT, h)] {
            m.mem.w32(at + o, v as u32)?;
        }
        Ok(at)
    }

    pub fn take_raised(&mut self) -> Vec<Raised> {
        std::mem::take(&mut self.raised)
    }

    /// Once a tick: input, and the objects' own routines.
    pub fn tick(&mut self, keys: impl Iterator<Item = u16>, mouse: (f64, f64)) {
        if self.objects.is_empty() {
            return;
        }
        self.machine.out.keys = keys.collect();
        self.machine.out.mouse = (mouse.0 as i32, mouse.1 as i32);
        let mut all: Vec<u32> = self.objects.iter().filter(|(_, o)| !o.idle).map(|(&i, _)| i).collect();
        all.sort_unstable();
        for i in all {
            let (rd, plugin) = (self.objects[&i].rd, self.objects[&i].plugin.clone());
            let r = self.call_export(&plugin, "HandleRunObject", &[rd]);
            // Bit 0 of the answer: once was enough. A routine that fails isn't asked again.
            let done = match self.note(&plugin, "HandleRunObject", r.map(|v| v.unwrap_or(1))) {
                Some(v) => v & 1 != 0,
                None => true,
            };
            if let Some(o) = self.objects.get_mut(&i) {
                o.idle = done;
            }
        }
        self.collect();
    }

    /// Does the plugin have this feature? (Its tables say how many there are.)
    pub fn knows(&mut self, plugin: &str, kind: Kind, idx: usize) -> bool {
        self.load(plugin).is_ok()
            && self.loaded.get(&plugin.to_ascii_lowercase()).is_some_and(|l| {
                let (at, n) = l.tables[kind as usize];
                (idx as u32) < n && self.machine.mem.r32(at + idx as u32 * 4).is_ok_and(|f| f != 0)
            })
    }

    /// Is this condition an event the plugin raises (not a question it answers)?
    pub fn is_event(&self, instance: u32, idx: usize) -> bool {
        self.objects.get(&instance).is_some_and(|o| self.loaded[&o.plugin].events.contains(&idx))
    }

    pub fn position(&self, instance: u32) -> Option<(i32, i32)> {
        let rd = self.objects.get(&instance)?.rd;
        let m = &self.machine.mem;
        Some((m.r32(rd + HO_X).ok()? as i32, m.r32(rd + HO_Y).ok()? as i32))
    }

    pub fn set_position(&mut self, instance: u32, (x, y): (i32, i32)) {
        if let Some(rd) = self.objects.get(&instance).map(|o| o.rd) {
            let _ = self.machine.mem.w32(rd + HO_X, x as u32);
            let _ = self.machine.mem.w32(rd + HO_Y, y as u32);
        }
    }

    /// Tests and checks: keep to the save folder (see `SaveFs::isolated`).
    pub fn set_isolated(&mut self, on: bool) {
        self.machine.files.isolated = on;
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// Drop the objects of instances that are gone.
    pub fn keep(&mut self, alive: impl Fn(u32) -> bool) {
        let gone: Vec<u32> = self.objects.keys().copied().filter(|&i| !alive(i)).collect();
        for i in gone {
            self.destroy(i);
        }
        let machine = &mut self.machine;
        self.others.retain(|&id, &mut at| alive(id) || !machine.free(at));
    }

    /// Run one condition, action or expression of an instance's object. `None`: it couldn't
    /// be run (the reason is in `problems`).
    pub fn run(&mut self, instance: u32, kind: Kind, idx: usize, args: &[Arg], text: bool) -> Option<Value> {
        let o = self.objects.get(&instance)?;
        let (rd, plugin) = (o.rd, o.plugin.clone());
        let feature = (plugin.clone(), kind, idx);
        if self.endless.contains(&feature) {
            return None;
        }
        let what = format!("{kind:?} {idx}");
        let r = self.run_function(rd, &plugin, kind, idx, args, text);
        // Strings lent to the plugin for this call aren't needed any more.
        for at in std::mem::take(&mut self.machine.out.strings) {
            self.machine.free(at);
        }
        self.machine.out.params.clear();
        self.collect();
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                if matches!(e, Fault::TooLong) {
                    // Once is enough: trying again would freeze the game again.
                    self.endless.insert(feature);
                }
                self.problem(format!("plugin {plugin}, {what}: {e}"));
                None
            }
        }
    }

    fn run_function(&mut self, rd: u32, plugin: &str, kind: Kind, idx: usize, args: &[Arg], text: bool) -> Result<Value, Fault> {
        let mut objects = Vec::new();
        for a in args {
            if let Arg::Object { id, oi, x, y, w, h } = a {
                objects.push((*id, self.stand_in(*id, *oi, (*x, *y, *w, *h))?, *x, *y));
            }
        }
        let l = &self.loaded[plugin];
        let (table, n) = l.tables[kind as usize];
        if idx as u32 >= n {
            return Err(Fault::Missing("a feature it doesn't have".into()));
        }
        let unicode = l.unicode;
        let m = &mut self.machine;
        let f = m.mem.r32(table + idx as u32 * 4)?;
        let mut params = Vec::with_capacity(args.len());
        for a in args {
            params.push(match a {
                Arg::Object { id, .. } => Param::Int(objects.iter().find(|o| o.0 == *id).map_or(0, |o| o.1)),
                Arg::Value(Value::Int(v)) => Param::Int(*v as u32),
                Arg::Value(Value::Float(v)) => Param::Float(*v as f32),
                Arg::Value(Value::Str(s)) => {
                    let at = m.put_text(s, unicode)?;
                    m.out.strings.push(at);
                    Param::Int(at)
                }
            });
        }
        let first = |i: usize| match params.get(i) {
            Some(Param::Int(v)) => *v,
            Some(Param::Float(v)) => *v as i32 as u32,
            None => 0,
        };
        // Conditions and actions get their first two parameters directly; plugins that want
        // more (or decimals) fetch them all in order. Expressions always fetch.
        let direct = [rd, first(0), first(1)];
        m.out.params = params.iter().copied().collect();
        let flags = m.mem.r32(rd + HO_FLAGS)? as u16;
        m.mem.w16(rd + HO_FLAGS, flags & !(HOF_STRING | HOF_FLOAT))?;
        let v = match kind {
            Kind::Expression => m.call(f, &[rd, 0])?,
            _ => m.call(f, &direct)?,
        };
        for (id, at, x, y) in objects {
            let now = (m.mem.r32(at + HO_X)? as i32, m.mem.r32(at + HO_Y)? as i32);
            if now != (x, y) {
                self.moved.push((id, now.0, now.1));
            }
        }
        match kind {
            // (Actions and conditions are declared to give back 16 and 32 bits.)
            Kind::Action => Ok(Value::Int(v as i16 as i32)),
            Kind::Condition if text => Ok(Value::Str(m.text(v, unicode)?)),
            Kind::Condition => Ok(Value::Int(v as i32)),
            Kind::Expression => {
                let flags = m.mem.r16(rd + HO_FLAGS)?;
                Ok(if flags & HOF_STRING != 0 {
                    Value::Str(m.text(v, unicode)?)
                } else if flags & HOF_FLOAT != 0 {
                    Value::Float(f32::from_bits(v) as f64)
                } else {
                    Value::Int(v as i32)
                })
            }
        }
    }

    /// What the plugin says about one of its features: its title, the kinds of its
    /// parameters and its flags (see `POLLED`).
    pub fn describe(&mut self, plugin: &str, kind: Kind, idx: usize) -> Option<Feature> {
        if !self.knows(plugin, kind, idx) {
            return None;
        }
        let plugin = plugin.to_ascii_lowercase();
        let unicode = self.loaded[&plugin].unicode;
        let word = match kind {
            Kind::Condition => "Condition",
            Kind::Action => "Action",
            Kind::Expression => "Expression",
        };
        let mut f = Feature::default();
        let at = self.call_export(&plugin, &format!("Get{word}Infos"), &[self.mv, idx as u32]).ok()??;
        if at != 0 {
            let r = |o: u32| self.machine.mem.r16(at + o);
            // The number itself, its flags, how many parameters, their kinds.
            if r(0) == Ok(idx as u16) {
                f.described = true;
                f.flags = r(2).ok()?;
                let n = r(4).ok()?.min(32) as u32;
                f.params = (0..n).map(|i| r(6 + i * 2)).collect::<Result<_, _>>().ok()?;
            }
        }
        let room = 1024;
        let buffer = self.machine.alloc(room * 2, true).ok()?;
        if self.call_export(&plugin, &format!("Get{word}String"), &[self.mv, idx as u32, buffer, room]).is_ok() {
            f.title = self.machine.text(buffer, unicode).unwrap_or_default();
        }
        self.machine.free(buffer);
        Some(f)
    }

    /// `--plugins`: which plugins start, and what each was missing.
    pub fn report(&mut self) -> Vec<(String, Result<String, String>)> {
        self.names()
            .into_iter()
            .map(|n| {
                let r = self.load(&n).map(|()| {
                    let (tables, unicode) = (self.loaded[&n].tables, self.loaded[&n].unicode);
                    let [c, a, e] = tables.map(|t| t.1);
                    format!("{c} conditions, {a} actions, {e} expressions{}", if unicode { ", Unicode" } else { "" })
                });
                (n, r)
            })
            .collect()
    }
}
