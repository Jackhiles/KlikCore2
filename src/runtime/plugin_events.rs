//! Connects a game's own plugins (`plugin.rs`) to its events: which objects they serve,
//! how their conditions, actions and expressions are asked, and the events they raise.

use super::events::Sel;
use super::input::Input;
use super::plugin::{Arg, Kind, Plugins};
use super::value::Value;
use super::{ext, widgets, Runtime};
use crate::ctf_loader::events::{Ace, Param};
use crate::ctf_loader::{ObjectKind, ObjectProperties};
use crate::render::scene::Visual;

/// Which objects the game's own plugin files serve.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Use {
    /// Those KlikCore has no version of its own of.
    #[default]
    Missing,
    /// None.
    Never,
    /// Those with these names, besides the missing ones.
    Also(Vec<String>),
}

impl Use {
    /// `KLIKCORE_PLUGINS`: `off`, or names separated by commas to run instead of
    /// KlikCore's own versions (to compare the two).
    pub fn from_env() -> Self {
        match std::env::var("KLIKCORE_PLUGINS") {
            Ok(v) if v.eq_ignore_ascii_case("off") => Use::Never,
            Ok(v) if !v.trim().is_empty() => Use::Also(v.split(',').map(|n| n.trim().to_ascii_lowercase()).collect()),
            _ => Use::Missing,
        }
    }
}

/// Events set off by events raised while one runs, at most this deep.
const DEPTH: u32 = 16;

/// Up to 2.0.16 KlikCore's own INI++ kept a game's file as plain text and, unlike the
/// plugin, always next to the game. Hand such a file to the plugin the first time.
fn carry_over_ini(p: &mut Plugins, id: u32, data: &[u8], files: &super::files::SaveFs) {
    let Some(name) = ext::ini::IniPlus::file_name(data) else { return };
    let old = files.sandboxed(&ext::ini::Ini::resolve(&name, files));
    let Some(Value::Str(now)) = p.run(id, Kind::Expression, 40, &[], false) else { return };
    let new = files.sandboxed(&now);
    if new == old || std::fs::metadata(&new).is_ok_and(|m| m.len() > 0) {
        return;
    }
    let Ok(text) = std::fs::read(&old) else { return };
    let text = super::files::decode_text(&text);
    if text.trim_start().starts_with('[') {
        p.run(id, Kind::Action, 48, &[Arg::Value(Value::Str(text)), Arg::Value(Value::Int(0))], false);
        p.run(id, Kind::Action, 44, &[], false);
    }
}

impl Runtime {
    /// The name of the plugin that serves an object type, if a plugin file does.
    fn plugin_name(&self, object_type: i16) -> Option<&str> {
        let name = &self.game.extensions.iter().find(|e| e.handle as i32 == object_type as i32 - 32)?.name;
        let own = widgets::WidgetKind::from_ext_name(name).is_some() || ext::has_own(name);
        let used = match &self.plugin_use {
            Use::Missing => !own,
            Use::Never => false,
            Use::Also(names) => !own || names.iter().any(|n| n.eq_ignore_ascii_case(name)),
        };
        used.then_some(name.as_str())
    }

    /// Create the plugin's side of a new instance. True if a plugin serves it.
    pub(super) fn create_plugin_object(&mut self, idx: usize) -> bool {
        let (oi, id, at) = (self.instances[idx].oi, self.instances[idx].id, (self.instances[idx].x, self.instances[idx].y));
        let Some(ObjectKind::Extension(t)) = self.game.object(oi).map(|o| o.kind) else { return false };
        let Some(name) = self.plugin_name(t).map(str::to_string) else { return false };
        if self.plugins.get_mut().is_none() {
            if self.plugins_tried {
                return false;
            }
            self.plugins_tried = true;
            *self.plugins.get_mut() = Plugins::new(&self.game, self.files.clone()).map(Box::new);
        }
        let Some(p) = self.plugins.get_mut() else { return false };
        let (data, version): (&[u8], u32) = match self.game.object(oi).map(|o| &o.props) {
            Some(ObjectProperties::Common(c)) => (c.extension_data.as_deref().unwrap_or(&[]), c.extension_version),
            _ => (&[], 0),
        };
        p.set_isolated(self.files.isolated);
        if !p.create(id, &name, data, version, at) {
            return false;
        }
        if name.eq_ignore_ascii_case("ini++15") {
            carry_over_ini(p, id, data, &self.files);
        }
        if let Some((w, h)) = p.size(id).filter(|s| s.0 > 0 && s.1 > 0) {
            self.instances[idx].visual = Visual::Placeholder { w: w as f32, h: h as f32 };
        }
        true
    }

    fn plugin_serves(&self, idx: usize) -> bool {
        self.plugins.borrow().as_ref().is_some_and(|p| p.has(self.instances[idx].id))
    }

    /// Does a plugin serve object `oi` (or a member of the group it stands for)?
    pub(super) fn plugin_serves_oi(&self, oi: u16) -> bool {
        self.plugins.borrow().as_ref().is_some_and(|p| !p.is_empty()) && self.instances_of(oi).iter().any(|&i| self.plugin_serves(i))
    }

    /// Ask a plugin object, keeping its position and the instance's the same.
    fn ask_plugin(&self, idx: usize, kind: Kind, n: usize, args: &[Arg], text: bool) -> (Option<Value>, Option<(i32, i32)>) {
        let inst = &self.instances[idx];
        let mut plugins = self.plugins.borrow_mut();
        let Some(p) = plugins.as_mut() else { return (None, None) };
        p.set_isolated(self.files.isolated);
        let before = (inst.x as i32, inst.y as i32);
        p.set_position(inst.id, before);
        let v = p.run(inst.id, kind, n, args, text);
        (v, p.position(inst.id).filter(|&at| at != before))
    }

    fn plugin_args(&self, a: &Ace, sel: &Sel, cur: Option<(u16, usize)>) -> Vec<Arg> {
        a.params
            .iter()
            .enumerate()
            .map(|(i, p)| match &p.value {
                Param::Object { object_info, .. } => match self.pick(*object_info, sel, cur) {
                    Some(k) => {
                        let o = &self.instances[k];
                        let (_, _, w, h) = self.bounds_of(k);
                        Arg::Object { id: o.id, oi: o.oi, x: o.x as i32, y: o.y as i32, w: w as i32, h: h as i32 }
                    }
                    None => Arg::Value(Value::Int(0)),
                },
                _ => Arg::Value(self.eval_param(a, i, sel, cur)),
            })
            .collect()
    }

    /// Objects the plugin was handed may have been moved by it.
    fn take_moved(&mut self) {
        let moved = self.plugins.get_mut().as_mut().map(|p| p.take_moved()).unwrap_or_default();
        for (id, x, y) in moved {
            if let Some(i) = self.instances.iter_mut().find(|i| i.id == id && !i.destroyed) {
                i.set_position(x as f64, y as f64);
            }
        }
    }

    /// An action on a plugin's object. `None`: no plugin serves it.
    pub(super) fn plugin_action(&mut self, a: &Ace, idx: usize, sel: &Sel) -> Option<()> {
        if a.num < 80 || !self.plugin_serves(idx) {
            return None;
        }
        let args = self.plugin_args(a, sel, Some((a.object_info, idx)));
        if self.event_log.is_some() && !args.is_empty() {
            let shown: Vec<String> = args.iter().map(Arg::shown).collect();
            self.elog(format!("      with ({})", shown.join(", ")));
        }
        let (v, moved) = self.ask_plugin(idx, Kind::Action, (a.num - 80) as usize, &args, false);
        if v.is_none() {
            self.note_unimplemented(format!("act {}/{}", self.ace_owner_label(a.object_type), a.num), ());
        }
        if let Some((x, y)) = moved {
            self.instances[idx].set_position(x as f64, y as f64);
        }
        self.take_moved();
        Some(())
    }

    /// A condition on a plugin's objects. `None`: no plugin serves them.
    pub(super) fn plugin_condition(&mut self, c: &Ace, sel: &mut Sel, neg: bool) -> Option<bool> {
        if c.object_type < 32 || c.num > -81 || !self.plugin_serves_oi(c.object_info) {
            return None;
        }
        let n = (-81 - c.num as i32) as usize;
        let mut args = self.plugin_args(c, sel, None);
        // "Compare ... to": the plugin gives the number (or text), the comparison is ours.
        let compare = c.params.iter().position(|p| matches!(p.code, 23 | 46)).and_then(|i| match &c.params[i].value {
            Param::Expression { comparison, .. } => match args.remove(i) {
                Arg::Value(v) => Some((*comparison, v)),
                _ => None,
            },
            _ => None,
        });
        let text = c.params.iter().any(|p| p.code == 46);
        let failed = std::cell::Cell::new(false);
        let hit = self.filter(c.object_info, sel, neg, |rt, _, i| {
            if !rt.plugin_serves(i) {
                return neg;
            }
            let id = rt.instances[i].id;
            let event = rt.plugins.borrow().as_ref().is_some_and(|p| p.is_event(id, n));
            if event && !rt.probing && rt.plugin_event != Some((id, c.num)) {
                return neg;
            }
            match (rt.ask_plugin(i, Kind::Condition, n, &args, text).0, &compare) {
                (None, _) => {
                    failed.set(true);
                    neg
                }
                (Some(v), Some((cmp, with))) => v.compare(*cmp, with),
                (Some(v), None) => v != Value::Int(0),
            }
        });
        if failed.get() {
            self.note_unimplemented(format!("cond {}/{}", self.ace_owner_label(c.object_type), c.num), ());
        }
        self.take_moved();
        Some(hit)
    }

    /// An expression of a plugin's object. `None`: no plugin serves it.
    pub(super) fn plugin_expression(&self, idx: usize, object_type: i16, num: i16, args: &[Value]) -> Option<Value> {
        if num < 80 || !self.plugin_serves(idx) {
            return None;
        }
        let args: Vec<Arg> = args.iter().cloned().map(Arg::Value).collect();
        Some(self.ask_plugin(idx, Kind::Expression, (num - 80) as usize, &args, false).0.unwrap_or_else(|| {
            self.note_unimplemented(format!("expr {}/{}", self.ace_owner_label(object_type), num), Value::Int(0))
        }))
    }

    /// Once a tick: the plugins' own routines, then the events they raised.
    pub(super) fn update_plugins(&mut self, input: &Input) {
        let Some(p) = self.plugins.get_mut() else { return };
        if p.is_empty() {
            return;
        }
        for i in self.instances.iter().filter(|i| !i.destroyed) {
            p.set_position(i.id, (i.x as i32, i.y as i32));
        }
        p.tick(input.down.iter().copied(), input.mouse);
        let mut moved = Vec::new();
        for (k, i) in self.instances.iter().enumerate() {
            if let Some(at) = p.position(i.id).filter(|&at| at != (i.x as i32, i.y as i32)) {
                moved.push((k, at));
            }
        }
        for (k, (x, y)) in moved {
            self.instances[k].set_position(x as f64, y as f64);
        }
        self.run_raised(input);
    }

    /// Run the events set off by conditions plugins raised.
    pub(super) fn run_raised(&mut self, input: &Input) {
        let raised = match self.plugins.get_mut() {
            Some(p) => p.take_raised(),
            None => return,
        };
        if raised.is_empty() || self.plugin_depth >= DEPTH || self.end_of_frame_pass {
            return;
        }
        self.plugin_depth += 1;
        let outer = self.plugin_event;
        let events = self.events.clone();
        for (id, num) in raised {
            let Some(oi) = self.instances.iter().find(|i| i.id == id && !i.destroyed).map(|i| i.oi) else { continue };
            for gi in self.events_raised_by(oi, num) {
                self.plugin_event = Some((id, num));
                self.run_group(gi, &events.groups[gi], input);
                if self.pending.is_some() {
                    break;
                }
            }
        }
        self.plugin_event = outer;
        self.plugin_depth -= 1;
    }

    pub(super) fn drop_plugin_objects(&mut self) {
        if let Some(p) = self.plugins.get_mut() {
            let alive: std::collections::HashSet<u32> = self.instances.iter().filter(|i| !i.destroyed).map(|i| i.id).collect();
            p.keep(|id| alive.contains(&id));
        }
    }

    /// What went wrong with plugins so far.
    pub fn plugin_problems(&self) -> Vec<String> {
        self.plugins.borrow().as_ref().map(|p| p.problems.clone()).unwrap_or_default()
    }
}
