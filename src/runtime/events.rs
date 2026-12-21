//! Event interpreter: evaluates conditions with Fusion's object selection rules and
//! runs actions on the selected instances.
//!
//! Selection: each event starts with nothing selected. A condition on an object type
//! filters that type's instances (all of them the first time); the event fires if every
//! condition holds, and its actions apply to the instances that survived the filters.
//! Object types not mentioned by any condition act on all their instances.

use super::audio;
use super::expr::Eval;
use super::input::Input;
use super::instance::{angle_to_dir, dir_from_mask, dir_to_angle};
use super::value::Value;
use super::{FrameChange, Runtime};
use crate::ctf_loader::events::{position_flags, Ace, Comparison, EventGroup, Param, Position};
use crate::ctf_loader::properties::MovementKind;
use crate::ctf_loader::{ObjectKind, ObjectProperties};
use crate::render::scene::Visual;
use crate::fxhash::{FxHashMap as HashMap, FxHashSet as HashSet};

/// Music lengths share the sound duration cache, keyed with this bit set.
const MUSIC_KEY: u32 = 0x8000_0000;

/// Selected instance indices per object-info handle (or qualifier).
pub type Sel = HashMap<u16, Vec<usize>>;

/// Collision geometry: an axis-aligned bounding box, optionally refined by the
/// image's pixel mask and/or its rotation and scale.
struct CollisionShape {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    local: Option<LocalShape>,
}

struct LocalShape {
    /// Hotspot position in the frame.
    x: f64,
    y: f64,
    hot: (f64, f64),
    scale: (f64, f64),
    sin: f64,
    cos: f64,
    size: (f64, f64),
    mask: Option<std::rc::Rc<super::Mask>>,
}

impl CollisionShape {
    fn boxed(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self {
            x,
            y,
            w,
            h,
            local: None,
        }
    }

    /// Whether the frame point (px, py) is solid.
    fn contains(&self, px: f64, py: f64) -> bool {
        let Some(l) = &self.local else {
            return px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h;
        };
        // Undo the rotation (counter-clockwise on screen) and scale around the hotspot.
        let (dx, dy) = (px - l.x, py - l.y);
        let rx = dx * l.cos - dy * l.sin;
        let ry = dx * l.sin + dy * l.cos;
        let lx = rx / if l.scale.0 == 0.0 { 1.0 } else { l.scale.0 } + l.hot.0;
        let ly = ry / if l.scale.1 == 0.0 { 1.0 } else { l.scale.1 } + l.hot.1;
        if lx < 0.0 || ly < 0.0 || lx >= l.size.0 || ly >= l.size.1 {
            return false;
        }
        l.mask
            .as_ref()
            .is_none_or(|m| m.solid(lx as usize, ly as usize))
    }
}

/// How one shape covers the pixel grid when it isn't rotated or scaled: pixel (x, y) of
/// the frame (sampled at its centre) maps to mask column x + kx and row y + ky.
struct GridShape<'a> {
    /// Frame pixel ranges it can cover.
    cols: (i64, i64),
    rows: (i64, i64),
    /// Mask and the frame-to-mask offset (None: solid everywhere in range).
    mask: Option<(&'a super::Mask, i64, i64)>,
}

impl CollisionShape {
    fn grid(&self) -> Option<GridShape<'_>> {
        // Pixel centres x + 0.5 inside [a, b): x in [ceil(a - 0.5), ceil(b - 0.5)).
        let span = |a: f64, b: f64| ((a - 0.5).ceil() as i64, (b - 0.5).ceil() as i64);
        match &self.local {
            None => Some(GridShape { cols: span(self.x, self.x + self.w), rows: span(self.y, self.y + self.h), mask: None }),
            Some(l) if l.scale == (1.0, 1.0) && l.sin == 0.0 && l.cos == 1.0 => {
                // Column = floor(x + 0.5 - l.x + hot.x) = x + floor(0.5 - l.x + hot.x).
                let kx = (0.5 - l.x + l.hot.0).floor() as i64;
                let ky = (0.5 - l.y + l.hot.1).floor() as i64;
                let (w, h) = (l.size.0 as i64, l.size.1 as i64);
                Some(GridShape {
                    cols: (-kx, w - kx),
                    rows: (-ky, h - ky),
                    mask: l.mask.as_deref().map(|m| (m, kx, ky)),
                })
            }
            Some(_) => None,
        }
    }
}

/// Exact overlap of two unrotated, unscaled shapes, 64 pixels at a time; None when either
/// is rotated or scaled (the caller samples pixel by pixel then).
fn overlap_unrotated(a: &CollisionShape, b: &CollisionShape, x0: f64, y0: f64, x1: f64, y1: f64) -> Option<bool> {
    let (ga, gb) = (a.grid()?, b.grid()?);
    let c0 = (x0.floor() as i64).max(ga.cols.0).max(gb.cols.0);
    let c1 = (x1.ceil() as i64).min(ga.cols.1).min(gb.cols.1);
    let r0 = (y0.floor() as i64).max(ga.rows.0).max(gb.rows.0);
    let r1 = (y1.ceil() as i64).min(ga.rows.1).min(gb.rows.1);
    if c0 >= c1 || r0 >= r1 {
        return Some(false);
    }
    for y in r0..r1 {
        let hit = match (ga.mask, gb.mask) {
            (None, None) => true,
            (Some((m, kx, ky)), None) | (None, Some((m, kx, ky))) => {
                m.row_chunks((y + ky) as usize, (c0 + kx) as usize, (c1 + kx) as usize, |_, bits| bits != 0)
            }
            (Some((ma, ax, ay)), Some((mb, bx, by))) => {
                let (rb, sb) = ((y + by) as usize, (c0 + bx) as usize);
                ma.row_chunks((y + ay) as usize, (c0 + ax) as usize, (c1 + ax) as usize, |off, bits| {
                    let n = (c1 - c0) as usize - off;
                    bits & mb_bits(mb, rb, sb + off, n.min(64)) != 0
                })
            }
        };
        if hit {
            return Some(true);
        }
    }
    Some(false)
}

fn mb_bits(m: &super::Mask, row: usize, col: usize, n: usize) -> u64 {
    let mut out = 0;
    m.row_chunks(row, col, col + n, |_, bits| {
        out = bits;
        true
    });
    out
}

/// Per-event runtime bookkeeping.
#[derive(Debug, Clone, Default)]
pub struct EventState {
    pub last_true_tick: Option<u64>,
    /// How many times the actions ran, and the tick they last did (debug panels, tests).
    pub fired: u32,
    pub last_fired: Option<u64>,
    pub once_fired: bool,
    pub repeat_count: u32,
    pub restrict_until: f64,
    /// Next fire time for "every" conditions, keyed by condition index.
    pub every_next: HashMap<usize, f64>,
    /// "Every" conditions: (ms left, unused, tick last counted down).
    pub after: HashMap<usize, (f64, u32, u64)>,
    /// Instance-id pairs that were colliding last time, keyed by condition index.
    pub collisions: HashMap<usize, HashSet<(u32, u32)>>,
}

const SYS: i16 = -1;
const SOUND: i16 = -2;
const GAME: i16 = -3;
const TIMER: i16 = -4;
const CREATE: i16 = -5;
const MOUSE: i16 = -6;
const PLAYER: i16 = -7;

fn cond_is(c: &Ace, t: i16, n: i16) -> bool {
    c.object_type == t && c.num == n
}

impl Runtime {
    // ---------- selection helpers ----------

    /// All live instances of an object-info handle; handles with bit 15 set are qualifiers.
    pub fn instances_of(&self, oi: u16) -> Vec<usize> {
        let members: Option<&Vec<u16>> = if oi & 0x8000 != 0 {
            self.qualifiers.get(&(oi & 0x7FFF))
        } else {
            None
        };
        let mut found: Vec<usize> = match members {
            Some(m) => m.iter().flat_map(|&o| self.indices_of(o)).collect(),
            None => self.indices_of(oi),
        };
        if members.is_some() {
            found.sort_unstable();
        }
        found
            .into_iter()
            .filter(|&k| !self.instances[k].destroyed && !self.instances[k].pasted)
            .collect()
    }

    pub fn candidates(&self, oi: u16, sel: &Sel) -> Vec<usize> {
        match sel.get(&oi) {
            Some(v) => v
                .iter()
                .copied()
                .filter(|&i| !self.instances[i].destroyed)
                .collect(),
            None => self.instances_of(oi),
        }
    }

    /// The instance an expression about `oi` refers to.
    pub fn pick(&self, oi: u16, sel: &Sel, cur: Option<(u16, usize)>) -> Option<usize> {
        if let Some((coi, idx)) = cur {
            if coi == oi || self.instances.get(idx).is_some_and(|i| i.oi == oi) {
                return Some(idx);
            }
            // An action running for the k-th selected instance of its object, reading
            // another object the event selected several of, reads that object's k-th
            // instance (wrapping), as Fusion does: e.g. "box overlaps label: set label to
            // box's value" gives each label its own box's value, not the first box's.
            if let (Some(others), Some(mine)) = (sel.get(&oi), sel.get(&coi)) {
                let others: Vec<usize> = others.iter().copied().filter(|&i| !self.instances[i].destroyed).collect();
                if others.len() > 1 {
                    if let Some(k) = mine.iter().copied().filter(|&i| !self.instances[i].destroyed).position(|i| i == idx) {
                        return Some(others[k % others.len()]);
                    }
                }
            }
        }
        self.candidates(oi, sel).first().copied()
    }

    /// Filter `oi`'s candidates by `pred` (inverted when `neg`), store the selection and
    /// report whether any instance remains.
    pub(super) fn filter(
        &self,
        oi: u16,
        sel: &mut Sel,
        neg: bool,
        pred: impl Fn(&Self, &Sel, usize) -> bool,
    ) -> bool {
        let kept: Vec<usize> = self
            .candidates(oi, sel)
            .into_iter()
            .filter(|&i| pred(self, sel, i) != neg)
            .collect();
        let any = !kept.is_empty();
        sel.insert(oi, kept);
        any
    }

    pub fn bounds_of(&self, idx: usize) -> (f64, f64, f64, f64) {
        let inst = &self.instances[idx];
        match self.game.object(inst.oi) {
            Some(obj) => super::instance::bounds(&self.game, inst, obj),
            None => (inst.x, inst.y, 1.0, 1.0),
        }
    }

    /// How an instance occupies space for collision purposes.
    fn collision_shape(&self, idx: usize) -> CollisionShape {
        use crate::ctf_loader::properties::oc_new_flags;
        let inst = &self.instances[idx];
        let (bx, by, bw, bh) = self.bounds_of(idx);
        let mut shape = CollisionShape::boxed(bx, by, bw, bh);
        let Some(obj) = self.game.object(inst.oi) else {
            return shape;
        };
        let (handle, fine) = match (&obj.props, &inst.visual) {
            (ObjectProperties::Common(c), _) if inst.kind == ObjectKind::Active && !inst.pasted => {
                match inst.current_image(obj) {
                    Some(h) => (h, c.new_flags & oc_new_flags::COLLISION_BOX == 0),
                    None => return shape,
                }
            }
            // Backdrops: collision mode 0 = fine (pixel), 1 = box.
            (ObjectProperties::Backdrop(b), Visual::Image { handle }) => {
                (*handle, b.collision == 0)
            }
            (_, Visual::Image { handle }) if inst.pasted => (*handle, true),
            _ => return shape,
        };
        let Some(e) = self.game.images.get(handle) else {
            return shape;
        };
        let transformed = inst.scale_x != 1.0 || inst.scale_y != 1.0 || inst.angle != 0.0;
        if !fine && !transformed {
            return shape;
        }
        let (s, c) = inst.angle.to_radians().sin_cos();
        shape.local = Some(LocalShape {
            x: inst.x,
            y: inst.y,
            hot: if inst.background { (0.0, 0.0) } else { (e.hotspot.0 as f64, e.hotspot.1 as f64) },
            scale: (inst.scale_x, inst.scale_y),
            sin: s,
            cos: c,
            size: (e.width as f64, e.height as f64),
            mask: if fine { self.mask(handle) } else { None },
        });
        shape
    }

    pub(crate) fn overlaps_pub(&self, a: usize, b: usize) -> bool {
        self.overlaps(a, b)
    }

    fn overlaps(&self, a: usize, b: usize) -> bool {
        if a == b {
            return false;
        }
        // Cheap bounding-box rejection before building pixel shapes.
        let (ax, ay, aw, ah) = self.bounds_of(a);
        let (bx, by, bw, bh) = self.bounds_of(b);
        if !(ax < bx + bw && bx < ax + aw && ay < by + bh && by < ay + ah) {
            return false;
        }
        let (sa, sb) = (self.collision_shape(a), self.collision_shape(b));
        let (x0, y0) = (sa.x.max(sb.x), sa.y.max(sb.y));
        let (x1, y1) = (
            (sa.x + sa.w).min(sb.x + sb.w),
            (sa.y + sa.h).min(sb.y + sb.h),
        );
        if x0 >= x1 || y0 >= y1 {
            return false;
        }
        if sa.local.is_none() && sb.local.is_none() {
            return true;
        }
        if let Some(hit) = overlap_unrotated(&sa, &sb, x0, y0, x1, y1) {
            return hit;
        }
        // Sample pixel centres over the intersection of the two bounding boxes.
        for y in y0.floor() as i64..y1.ceil() as i64 {
            for x in x0.floor() as i64..x1.ceil() as i64 {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                if sa.contains(px, py) && sb.contains(px, py) {
                    return true;
                }
            }
        }
        false
    }

    /// Mouse hit test. `x, y` are frame coordinates at full scroll; objects on layers that
    /// scroll less (e.g. a fixed HUD layer) are tested in their own layer's coordinates.
    fn point_in(&self, idx: usize, x: f64, y: f64) -> bool {
        self.mouse_over(idx, x, y)
    }

    /// Mouse position in the instance's coordinates: frame coordinates for every object
    /// (screen-fixed objects and partially scrolling layers move with the camera, see
    /// `Runtime::center_display`).
    pub(super) fn layer_mouse(&self, _idx: usize, x: f64, y: f64) -> (f64, f64) {
        (x, y)
    }

    /// The topmost visible object (not a backdrop) whose solid pixels or box contain the frame
    /// point, for the viewer's inspector.
    pub fn object_at(&self, x: f64, y: f64) -> Option<usize> {
        self.instances
            .iter()
            .enumerate()
            .filter(|(_, i)| !i.destroyed && !i.background && i.visible)
            .filter(|(k, _)| self.mouse_over(*k, x, y))
            .max_by_key(|(k, i)| (i.layer, i.z, *k))
            .map(|(k, _)| k)
    }

    /// Mouse over an object: its solid pixels (or its box, for box-collision objects), like
    /// the original runtime.
    pub(super) fn mouse_over(&self, idx: usize, x: f64, y: f64) -> bool {
        let (x, y) = self.layer_mouse(idx, x, y);
        let (bx, by, bw, bh) = self.bounds_of(idx);
        if !(x >= bx && x < bx + bw && y >= by && y < by + bh) {
            return false;
        }
        self.collision_shape(idx).contains(x, y)
    }

    // ---------- parameter helpers ----------

    pub fn eval_param(&self, a: &Ace, i: usize, sel: &Sel, cur: Option<(u16, usize)>) -> Value {
        match a.params.get(i).map(|p| &p.value) {
            Some(Param::Expression { tokens, .. }) => Eval::new(self, sel, cur, tokens).run(),
            Some(Param::Short(v)) => Value::Int(*v as i32),
            Some(Param::Int(v)) => Value::Int(*v),
            Some(Param::String(s)) => Value::Str(s.clone()),
            Some(Param::Key(k)) => Value::Int(*k as i32),
            Some(Param::Time { ms, .. }) | Some(Param::Every { ms }) => Value::Int(*ms),
            _ => Value::Int(0),
        }
    }

    fn param_cmp(
        &self,
        a: &Ace,
        i: usize,
        sel: &Sel,
        cur: Option<(u16, usize)>,
    ) -> (Comparison, Value) {
        let cmp = match a.params.get(i).map(|p| &p.value) {
            Some(Param::Expression { comparison, .. }) => *comparison,
            Some(Param::CompareTime { comparison, .. }) => *comparison,
            _ => Comparison::Equal,
        };
        (cmp, self.eval_param(a, i, sel, cur))
    }

    fn param_i(&self, a: &Ace, i: usize, sel: &Sel, cur: Option<(u16, usize)>) -> i32 {
        self.eval_param(a, i, sel, cur).as_i32()
    }

    /// Index parameter for alterable/global values: shorts are 0-based.
    fn param_index(&self, a: &Ace, i: usize, sel: &Sel, cur: Option<(u16, usize)>) -> usize {
        self.param_i(a, i, sel, cur).max(0) as usize
    }

    fn param_colour(a: &Ace, i: usize) -> Option<[u8; 4]> {
        match a.params.get(i).map(|p| &p.value) {
            Some(Param::Colour(c)) => Some(*c),
            _ => None,
        }
    }

    /// A colour given as an expression (0xBBGGRR, as RGB() produces).
    fn colour_value(&self, a: &Ace, i: usize, sel: &Sel, cur: Option<(u16, usize)>) -> [u8; 4] {
        let v = self.param_i(a, i, sel, cur);
        [
            (v & 255) as u8,
            ((v >> 8) & 255) as u8,
            ((v >> 16) & 255) as u8,
            255,
        ]
    }

    /// One pass of a music bank tune, in ms (read from the MIDI file once).
    fn music_length_ms(&mut self, handle: u32) -> f64 {
        if let Some(&ms) = self.audio.durations.get(&(handle | MUSIC_KEY)) {
            return ms;
        }
        let ms = self
            .game
            .music
            .get(handle)
            .and_then(|e| e.data().ok())
            .and_then(|d| crate::midi::parse(&d))
            .map_or(60_000.0, |s| s.duration * 1000.0);
        self.audio.durations.insert(handle | MUSIC_KEY, ms);
        ms
    }

    fn param_sample(a: &Ace, i: usize) -> Option<u32> {
        match a.params.get(i).map(|p| &p.value) {
            Some(Param::Sample { handle, .. }) => Some(*handle as u32),
            _ => None,
        }
    }

    /// Is `oi` one of the Windows-control widgets?
    pub(super) fn is_widget_oi(&self, oi: u16) -> bool {
        self.oi_has_widget(oi)
    }

    fn param_object(a: &Ace, i: usize) -> Option<u16> {
        match a.params.get(i).map(|p| &p.value) {
            Some(Param::Object { object_info, .. }) => Some(*object_info),
            _ => None,
        }
    }

    // ---------- event loop ----------

    /// Run the event sheet once. With `loop_name`, only "On loop" events for that loop run.
    /// Coverage probe (`--probe`): evaluate every condition, run every action and evaluate
    /// every expression of the current frame's events once, whether or not the game would
    /// reach them, so everything unsupported ends up in `unimplemented`. The runtime's state
    /// afterwards is meaningless; load a frame again before using it.
    pub fn probe_events(&mut self) {
        self.probing = true;
        let events = self.events.clone();
        let input = Input::default();
        // One instance of every object the events name, so actions and conditions on
        // objects that are created later are tested too.
        let mut named: Vec<u16> = events
            .groups
            .iter()
            .flat_map(|g| g.conditions.iter().chain(g.actions.iter()))
            .filter(|a| a.object_type >= 0)
            .map(|a| a.object_info)
            .collect();
        named.sort_unstable();
        named.dedup();
        for oi in named {
            if self.instances_of(oi).is_empty() {
                let _ = self.create_instance(oi, 0.0, 0.0, 0);
            }
        }
        for (gi, g) in events.groups.iter().enumerate() {
            for (ci, c) in g.conditions.iter().enumerate() {
                // Group start / end and OR are structure, handled by run_events / run_group.
                if [-10, -11, -24, -25].iter().any(|&n| cond_is(c, SYS, n)) {
                    continue;
                }
                let mut sel = Sel::default();
                for i in 0..c.params.len() {
                    let _ = self.eval_param(c, i, &sel, None);
                }
                let _ = self.eval_condition(gi, ci, c, &mut sel, &input);
            }
            for a in &g.actions {
                let mut sel = Sel::default();
                for i in 0..a.params.len() {
                    let _ = self.eval_param(a, i, &sel, None);
                }
                self.exec_action(a, &mut sel, &input);
                self.pending = None;
                self.finished = false;
                self.transition = None;
            }
        }
        self.probing = false;
    }

    /// Where the "on loop" events are: by (lower-cased) constant loop name, those whose
    /// name is an expression, and for every event the groups it is inside.
    fn loop_events_index(&self) -> std::rc::Rc<LoopIndex> {
        if let Some(ix) = self.loop_index.borrow().as_ref() {
            return ix.clone();
        }
        let mut ix = LoopIndex::default();
        let mut stack: Vec<Option<u16>> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        for (gi, group) in self.events.groups.iter().enumerate() {
            ix.parents.push(stack.iter().flatten().copied().collect());
            if let Some(first) = group.conditions.first() {
                if cond_is(first, SYS, -10) {
                    let id = match first.params.first().map(|p| &p.value) {
                        Some(Param::Group { id, .. }) => Some(*id),
                        _ => None,
                    };
                    stack.push(id);
                    open.push(gi);
                    // The matching end is filled in when it's reached.
                    ix.info.push(GroupInfo::Header { id, end: usize::MAX });
                    continue;
                }
                if cond_is(first, SYS, -11) {
                    stack.pop();
                    if let Some(h) = open.pop() {
                        if let GroupInfo::Header { end, .. } = &mut ix.info[h] {
                            *end = gi;
                        }
                    }
                    ix.info.push(GroupInfo::End);
                    continue;
                }
            }
            let on_loop = group.conditions.iter().find(|c| cond_is(c, SYS, -16));
            ix.info.push(GroupInfo::Event {
                end_of_frame: group.conditions.iter().any(|c| cond_is(c, GAME, -2)),
                trigger: trigger_kind(group),
                on_loop: on_loop.is_some(),
                child: group.flags & CHILD_EVENT != 0,
            });
            let Some(c) = on_loop else { continue };
            match c.params.first().map(|p| &p.value) {
                Some(Param::Expression { tokens, .. })
                    if tokens.len() == 1 && matches!(tokens[0].value, crate::ctf_loader::events::TokenValue::String(_)) =>
                {
                    let crate::ctf_loader::events::TokenValue::String(name) = &tokens[0].value else { unreachable!() };
                    ix.by_name.entry(name.to_lowercase()).or_default().push(gi);
                }
                _ => ix.dynamic.push(gi),
            }
        }
        // Child events (Fusion 2.5): a parent ends with system action 43; its children
        // follow (flag CHILD_EVENT) up to the event that is only condition -42. Blocks nest.
        ix.block_end = vec![usize::MAX; self.events.groups.len()];
        let mut parents: Vec<usize> = Vec::new();
        for (gi, g) in self.events.groups.iter().enumerate() {
            if g.conditions.first().is_some_and(|c| cond_is(c, SYS, -42)) {
                if let Some(p) = parents.pop() {
                    ix.block_end[p] = gi;
                }
                continue;
            }
            if g.actions.iter().any(|a| a.object_type == SYS && a.num == 43) {
                parents.push(gi);
            }
        }
        let ix = std::rc::Rc::new(ix);
        *self.loop_index.borrow_mut() = Some(ix.clone());
        ix
    }

    /// One pass of fast loop `name`: only its "on loop" events (in sheet order), through
    /// the index instead of the whole sheet (loops run many times a tick).
    fn run_loop_events(&mut self, input: &Input, name: &str) {
        let ix = self.loop_events_index();
        let named: &[usize] = ix.by_name.get(&name.to_lowercase()).map_or(&[], Vec::as_slice);
        // Both lists are in sheet order: merge them.
        let (mut a, mut b) = (0, 0);
        let events = self.events.clone();
        while a < named.len() || b < ix.dynamic.len() {
            let gi = if b >= ix.dynamic.len() || a < named.len() && named[a] < ix.dynamic[b] {
                a += 1;
                named[a - 1]
            } else {
                b += 1;
                ix.dynamic[b - 1]
            };
            if !ix.parents[gi].iter().all(|&id| self.group_enabled(id)) {
                continue;
            }
            if matches!(ix.info[gi], GroupInfo::Event { child: true, .. }) {
                continue;
            }
            let group = &events.groups[gi];
            let end_of_frame = group.conditions.iter().any(|c| cond_is(c, GAME, -2));
            if end_of_frame != self.end_of_frame_pass {
                continue;
            }
            if b > 0 && ix.dynamic.get(b - 1) == Some(&gi) {
                let Some(c) = group.conditions.iter().find(|c| cond_is(c, SYS, -16)) else { continue };
                if !self.eval_param(c, 0, &Sel::default(), None).as_string().eq_ignore_ascii_case(name) {
                    continue;
                }
            }
            let started = self.profile.as_ref().map(|_| std::time::Instant::now());
            self.run_group(gi, group, input);
            if let (Some(p), Some(t)) = (&self.profile, started) {
                let mut map = p.borrow_mut();
                let e = map.entry((self.frame_index, gi)).or_default();
                e.0 += t.elapsed();
                e.1 += 1;
            }
            if self.pending.is_some() {
                break;
            }
        }
    }

    pub(super) fn run_events(&mut self, input: &Input, loop_name: Option<&str>) {
        if let Some(name) = loop_name {
            return self.run_loop_events(input, name);
        }
        let events = self.events.clone();
        let ix = self.loop_events_index();
        let mut gi = 0;
        // Input-triggered events ("upon pressing a key", clicks) run last to first: in
        // the original, one Enter press passes a screen whose first "Enter + flag 0 on"
        // event needs the flag the next "Enter + flag 0 off" event sets (inferred from a
        // game's original runtime; no other game in the test library depends on the order).
        let reversed = self.triggered_pass == Trigger::Input && !self.end_of_frame_pass;
        let mut queued: Vec<usize> = Vec::new();
        while gi < events.groups.len() {
            let group = &events.groups[gi];
            match ix.info[gi] {
                // A disabled group: skip to its end (nested groups and all).
                GroupInfo::Header { id, end } => {
                    gi = if !id.is_some_and(|id| !self.group_enabled(id)) { gi + 1 } else if end == usize::MAX { events.groups.len() } else { end + 1 };
                    continue;
                }
                GroupInfo::End => {
                    gi += 1;
                    continue;
                }
                GroupInfo::Event { end_of_frame, trigger, on_loop, child } => {
                    if child || on_loop || end_of_frame != self.end_of_frame_pass || !self.end_of_frame_pass && trigger != self.triggered_pass {
                        gi += 1;
                        continue;
                    }
                }
            }
            if reversed {
                queued.push(gi);
                gi += 1;
                continue;
            }
            let started = self.profile.as_ref().map(|_| std::time::Instant::now());
            self.run_group(gi, group, input);
            if let (Some(p), Some(t)) = (&self.profile, started) {
                let mut map = p.borrow_mut();
                let e = map.entry((self.frame_index, gi)).or_default();
                e.0 += t.elapsed();
                e.1 += 1;
            }
            if self.pending.is_some() {
                break;
            }
            gi += 1;
        }
        for gi in queued.into_iter().rev() {
            self.run_group(gi, &events.groups[gi], input);
            if self.pending.is_some() {
                break;
            }
        }
    }

    /// Events that start with condition `num` of object `oi`, in groups that are on.
    pub(super) fn events_raised_by(&self, oi: u16, num: i16) -> Vec<usize> {
        let ix = self.loop_events_index();
        let serves = |c: &Ace| {
            c.num == num
                && c.object_type >= 32
                && (c.object_info == oi || c.object_info & 0x8000 != 0 && self.qualifiers.get(&(c.object_info & 0x7fff)).is_some_and(|m| m.contains(&oi)))
        };
        let groups = self.events.groups.iter().enumerate();
        groups
            .filter(|(gi, g)| {
                matches!(ix.info[*gi], GroupInfo::Event { child: false, .. })
                    && g.conditions.iter().any(serves)
                    && ix.parents[*gi].iter().all(|&id| self.group_enabled(id))
            })
            .map(|(gi, _)| gi)
            .collect()
    }

    /// Run (now) the events of Platform Movement object `oi` that test for obstacles,
    /// skipping those in disabled groups.
    pub(super) fn run_pmo_tests(&mut self, oi: u16, input: &Input) {
        let events = self.events.clone();
        let mut stack: Vec<bool> = Vec::new();
        for (gi, group) in events.groups.iter().enumerate() {
            if let Some(first) = group.conditions.first() {
                if cond_is(first, SYS, -10) {
                    let enabled = match first.params.first().map(|p| &p.value) {
                        Some(Param::Group { id, .. }) => self.group_enabled(*id),
                        _ => true,
                    };
                    let parent = stack.last().copied().unwrap_or(true);
                    stack.push(parent && enabled);
                    continue;
                }
                if cond_is(first, SYS, -11) {
                    stack.pop();
                    continue;
                }
            }
            if !stack.last().copied().unwrap_or(true) {
                continue;
            }
            let test = if self.pmo_platform_test { -82 } else { -81 };
            if group.conditions.iter().any(|c| c.object_info == oi && c.object_type >= 32 && c.num == test) {
                self.run_group(gi, group, input);
            }
        }
    }

    /// Platform Movement object conditions: -81 obstacle test and -82 jump-through
    /// platform test (true only while testing), -83 on the ground, -84 jumping, -85
    /// falling, -86 paused, -87 moving.
    fn pmo_condition(&mut self, c: &Ace, neg: bool) -> Option<bool> {
        let oi = c.object_info;
        let p = self.pmo(oi);
        let r = match c.num {
            -81 => return Some(self.pmo_testing == Some(oi)),
            // Jump-through platforms block only while falling onto them, so the
            // test runs with the obstacle test when the object is not rising.
            -82 => return Some(self.pmo_testing == Some(oi) && self.pmo_platform_test),
            -86 => p.paused,
            -83 => p.on_ground,
            -84 => p.jumping(),
            -85 => p.falling(),
            -87 => p.moving(),
            _ => return None,
        };
        Some(r != neg)
    }

    /// Platform Movement object actions (see `pmo.rs`): 80 / 81 set obstacle / platform
    /// overlap, 82 set the object, 83 / 84 / 85 right / left / jump, 86 / 87 set X / Y
    /// velocity, 88-95 set the settings in their stored order (max X velocity, X
    /// acceleration, X deceleration, gravity, jump strength, max Y velocity, jump hold
    /// height, step up), 96 jump hold, 97 / 98 pause / unpause, 99 slope correction,
    /// 100 / 101 set the added X / Y velocity. (Inferred: a game restores max Y velocity
    /// to its stored value with 93 and raises jump hold height by one with 94.)
    fn pmo_action(&mut self, a: &Ace, sel: &Sel, cur: Option<(u16, usize)>) -> bool {
        let oi = a.object_info;
        let v = matches!(a.num, 86..=95 | 99..=101).then(|| self.eval_param(a, 0, sel, cur).as_f64());
        let target = if a.num == 82 { Self::param_object(a, 0) } else { None };
        let p = self.pmo(oi);
        let v = v.unwrap_or(0.0);
        let n = v.max(0.0) as u32;
        match a.num {
            80 => p.overlap = true,
            81 => p.platform_overlap = true,
            82 => p.target = target.or(p.target),
            83 => p.right = true,
            84 => p.left = true,
            85 => p.jump_pressed = true,
            86 => p.vx = v,
            87 => p.vy = v,
            88 => p.max_vx = v,
            89 => p.max_vy = v,
            90 => p.accel = v,
            91 => p.decel = v,
            92 => p.gravity = v,
            93 => p.jump = v,
            94 => p.jump_hold = v,
            95 => p.step_up = n,
            96 => p.hold_now = true,
            97 => p.paused = true,
            98 => p.paused = false,
            99 => p.slope = n,
            100 => p.add_vx = v,
            101 => p.add_vy = v,
            _ => return false,
        }
        true
    }

    /// Layer object actions (names and numbers are the plugin's own). Layers count from 1.
    fn layer_action(&mut self, a: &Ace, sel: &Sel, cur: Option<(u16, usize)>) -> bool {
        use super::Move;
        let num = |rt: &Self, i: usize| rt.eval_param(a, i, sel, cur).as_f64();
        // An object, by fixed value (80-91) or picked from the frame (96-105).
        let object = |rt: &Self, i: usize| match Self::param_object(a, i) {
            Some(oi) => rt.pick(oi, sel, cur),
            None => {
                let id = rt.eval_param(a, i, sel, cur).as_i32();
                rt.instances.iter().position(|x| !x.destroyed && x.id as i32 == id)
            }
        };
        match a.num {
            80 | 81 | 84..=87 | 96 | 97 | 99..=102 => {
                let Some(i) = object(self, 0) else { return true };
                let steps = if a.params.len() > 1 { num(self, 1).max(0.0) as usize } else { 1 };
                self.reorder(i, match a.num {
                    80 | 96 | 86 | 101 => Move::Back(steps),
                    81 | 97 | 87 | 102 => Move::Forward(steps),
                    84 | 99 => Move::Front,
                    _ => Move::Bottom,
                });
            }
            82 | 98 | 89 | 90 | 103 | 104 => {
                let (Some(i), Some(j)) = (object(self, 0), object(self, 1)) else { return true };
                match a.num {
                    82 | 98 => {
                        let z = self.instances[i].z;
                        self.instances[i].z = self.instances[j].z;
                        self.instances[j].z = z;
                    }
                    89 | 103 => self.reorder(i, Move::Above(j)),
                    _ => self.reorder(i, Move::Below(j)),
                }
            }
            // Sorts. "Decreasing Y" puts objects lower on screen in front (seen in top-down
            // games, which run it always); the others follow from it.
            88 => self.sort_z(|i| -(i.z as f64)),
            92 => self.sort_z(|i| -i.x),
            93 => self.sort_z(|i| -i.y),
            94 => self.sort_z(|i| i.x),
            95 => self.sort_z(|i| i.y),
            108..=117 | 126 | 127 | 130 | 131 => {
                let named = matches!(a.num, 113..=117 | 130 | 131);
                let layer = if named {
                    let name = self.eval_param(a, 0, sel, cur).as_string();
                    match self.layer_named(&name) {
                        Some(l) => l,
                        None => return true,
                    }
                } else {
                    (num(self, 0) - 1.0).max(0.0) as usize
                };
                let v = if a.params.len() > 1 { num(self, 1) } else { 0.0 };
                let v2 = if a.params.len() > 2 { num(self, 2) } else { 0.0 };
                let fx = self.layer_fx.entry(layer).or_default();
                match a.num {
                    108 | 113 => fx.offset[0] = v as f32,
                    109 | 114 => fx.offset[1] = v as f32,
                    110 | 115 => fx.offset = [v as f32, v2 as f32],
                    111 | 116 => fx.visible = Some(true),
                    112 | 117 => fx.visible = Some(false),
                    // Alpha-blending coefficient, as for objects: 0 opaque, 255 invisible.
                    126 | 130 => fx.alpha = 255 - (v as i32).clamp(0, 255) as u8,
                    _ => {
                        let c = v as i64 as u32;
                        fx.rgb = [c as u8, (c >> 8) as u8, (c >> 16) as u8];
                    }
                }
            }
            // The current layer (118 / 119) only matters to the level-number actions, which
            // aren't done; a layer's shader parameters (125 / 129): shaders aren't run.
            118 | 119 | 125 | 129 => {}
            _ => return false,
        }
        true
    }

    pub(super) fn run_group(&mut self, gi: usize, group: &EventGroup, input: &Input) {
        // Debug: KLIKCORE_TRACE=<event number> prints each condition's result.
        let trace = trace_event() == Some(gi);
        // OR conditions split the event into blocks; the first block that holds wins.
        // Each block is tested up to its OR (no lists built: this runs for every event,
        // every tick).
        let is_or = |c: &Ace| cond_is(c, SYS, -24) || cond_is(c, SYS, -25);
        let mut chosen: Option<Sel> = None;
        let mut start = 0;
        let n = group.conditions.len();
        while start <= n {
            let end = group.conditions[start..].iter().position(is_or).map_or(n, |k| start + k);
            let mut sel = Sel::default();
            if group.conditions[start..end].iter().enumerate().all(|(k, c)| {
                let ci = start + k;
                let t0 = self.ace_profile.as_ref().map(|_| std::time::Instant::now());
                let r = self.eval_condition(gi, ci, c, &mut sel, input);
                if let (Some(p), Some(t0)) = (&self.ace_profile, t0) {
                    let mut p = p.borrow_mut();
                    let e = p.entry(('c', c.object_type.min(32), c.num)).or_default();
                    e.0 += t0.elapsed();
                    e.1 += 1;
                }
                if trace {
                    eprintln!("frame {} tick {} event #{gi} cond {ci} ({}/{}): {r}", self.frame_index, self.tick, c.object_type, c.num);
                }
                r
            }) {
                chosen = Some(sel);
                break;
            }
            start = end + 1;
        }
        let Some(mut sel) = chosen else { return };

        // Event-level gates that depend on history.
        let tick = self.tick;
        let timer = self.timer_ms;
        let st = self.event_state.entry(gi).or_default();
        let prev = st.last_true_tick.replace(tick);
        for c in &group.conditions {
            if c.object_type != SYS {
                continue;
            }
            match c.num {
                -7 if prev.is_some_and(|p| p + 1 >= tick) => return,
                -6 => {
                    if st.once_fired {
                        return;
                    }
                    st.once_fired = true;
                }
                // "Repeat N times": counted here, compared against N below.
                -5 => st.repeat_count += 1,
                // "Restrict actions for": skip while the restriction window is open.
                -4 if timer < st.restrict_until => return,
                _ => {}
            }
        }
        for c in &group.conditions {
            if cond_is(c, SYS, -5) {
                let n = self.param_i(c, 0, &sel, None).max(0) as u32;
                if self.event_state.get(&gi).map_or(0, |s| s.repeat_count) > n {
                    return;
                }
            }
            if cond_is(c, SYS, -4) {
                let ms = self.eval_param(c, 0, &sel, None).as_f64();
                self.event_state.entry(gi).or_default().restrict_until = timer + ms;
            }
        }

        {
            let st = self.event_state.entry(gi).or_default();
            st.fired += 1;
            st.last_fired = Some(tick);
        }
        // Repeats of an event within a tick are counted, not logged (see `eventlog`).
        let was_muted = self.event_log.as_ref().is_some_and(|l| l.muted);
        let logging = match &mut self.event_log {
            Some(log) => log.event_fired(gi),
            None => false,
        };
        // An event's lines are written once one of its actions has an effect (events
        // that run every tick without changing anything would fill the log).
        let mut deferred: Vec<String> = Vec::new();
        if logging {
            let mut picked: Vec<String> = sel
                .iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(&oi, v)| {
                    let name = self.game.object(oi).map_or_else(|| format!("#{oi}"), |o| o.name.clone());
                    let ids: Vec<String> = v.iter().take(6).map(|&i| format!("#{}", self.instances[i].id)).collect();
                    format!("\"{name}\" x{} ({}{})", v.len(), ids.join(" "), if v.len() > 6 { " ..." } else { "" })
                })
                .collect();
            picked.sort();
            let conds = self.describe_conditions(gi);
            let picked = if picked.is_empty() { String::new() } else { format!("  picked {}", picked.join(", ")) };
            deferred.push(format!("  event #{gi}: {conds}{picked}"));
        }
        for a in &group.actions {
            let snap = if logging {
                let owner = if a.object_type < 0 {
                    self.ace_owner_label(a.object_type)
                } else {
                    self.game.object(a.object_info).map_or_else(|| format!("#{}", a.object_info), |o| format!("\"{}\"", o.name))
                };
                deferred.push(format!("    {owner} action {}", a.num));
                // System and extension actions always count (their effects aren't on
                // objects: loops, sounds, frame changes, an extension's own data).
                let opaque = a.object_type < 0
                    || self.game.object(a.object_info).is_some_and(|o| matches!(o.kind, ObjectKind::Extension(_)));
                if opaque {
                    for l in deferred.drain(..) {
                        self.elog(l);
                    }
                }
                let targets = if a.object_type >= 0 { self.candidates(a.object_info, &sel) } else { Vec::new() };
                Some(self.snapshot(&targets))
            } else {
                None
            };
            let t0 = self.ace_profile.as_ref().map(|_| std::time::Instant::now());
            self.exec_action(a, &mut sel, input);
            if let (Some(p), Some(t0)) = (&self.ace_profile, t0) {
                let mut p = p.borrow_mut();
                let e = p.entry(('a', a.object_type.min(32), a.num)).or_default();
                e.0 += t0.elapsed();
                e.1 += 1;
            }
            // Events this action ran (a loop) may have muted the log: this event's own
            // lines go on as they started.
            if let Some(log) = &mut self.event_log {
                log.muted = !logging;
            }
            if let Some(snap) = snap {
                let changes = self.change_lines(&snap);
                if !changes.is_empty() {
                    for l in deferred.drain(..).chain(changes) {
                        self.elog(l);
                    }
                }
            }
            if self.pending.is_some() {
                break;
            }
        }
        if let Some(log) = &mut self.event_log {
            log.muted = was_muted;
        }
        if self.pending.is_none() {
            self.run_children(gi, sel, input);
        }
    }

    /// A "for each" loop (Fusion 2.5): for each instance in turn, run the events whose
    /// condition -41 has this loop number, with only that instance selected.
    fn run_for_each(&mut self, id: i16, targets: Vec<usize>, input: &Input) {
        let events = self.events.clone();
        let ix = self.loop_events_index();
        let wanted: Vec<usize> = (0..events.groups.len())
            .filter(|&gi| {
                matches!(ix.info[gi], GroupInfo::Event { child: false, .. })
                    && events.groups[gi].conditions.iter().any(|c| c.object_type >= 0 && c.num == -41 && matches!(c.params.first().map(|p| &p.value), Some(Param::Short(n)) if *n == id))
            })
            .collect();
        for (turn, idx) in targets.into_iter().enumerate() {
            if self.instances.get(idx).is_none_or(|i| i.destroyed) {
                continue;
            }
            self.for_each.push((id, idx, turn as i32));
            for &gi in &wanted {
                if !ix.parents[gi].iter().all(|&g| self.group_enabled(g)) {
                    continue;
                }
                self.run_group(gi, &events.groups[gi], input);
                if self.pending.is_some() {
                    break;
                }
            }
            self.for_each.pop();
            if self.pending.is_some() {
                break;
            }
        }
    }

    /// The (0-based) number of an instance among those of `oi` (its object, or a group it
    /// belongs to) in placement order: by frame handle for objects placed in the editor,
    /// then created ones in creation order (expression 46, condition -49; checked against
    /// the original runtime: three buttons labelled by it come out in its order).
    pub(crate) fn instance_number(&self, oi: u16, idx: usize) -> i32 {
        let me = self.instances[idx].placement;
        self.instances_of(oi).iter().filter(|&&i| self.instances[i].placement < me).count() as i32
    }

    pub(crate) fn movement_kind(&self, idx: usize) -> Option<&crate::ctf_loader::properties::MovementKind> {
        let inst = &self.instances[idx];
        match &self.game.object(inst.oi)?.props {
            ObjectProperties::Common(c) => c.movements.get(inst.movement.index).map(|m| &m.kind),
            _ => None,
        }
    }

    /// An object's acceleration (or deceleration), as set by the game or its movement.
    pub(crate) fn movement_rate(&self, idx: usize, up: bool) -> f64 {
        use crate::ctf_loader::properties::MovementKind as M;
        let m = &self.instances[idx].movement;
        let own = match self.movement_kind(idx) {
            Some(M::Race { acceleration, deceleration, .. } | M::EightDirections { acceleration, deceleration, .. } | M::Platform { acceleration, deceleration, .. }) => {
                if up { *acceleration } else { *deceleration }
            }
            Some(M::Ball { deceleration, .. }) if !up => *deceleration,
            _ => 0,
        };
        if up { m.acceleration } else { m.deceleration }.unwrap_or(own as f64)
    }

    /// Run the child events of parent `parent` (if it is one), in order, each able to take
    /// over the parent's selection (condition -43); a "break" (action 44) ends the block.
    fn run_children(&mut self, parent: usize, sel: Sel, input: &Input) {
        let ix = self.loop_events_index();
        let end = ix.block_end.get(parent).copied().unwrap_or(usize::MAX);
        if end == usize::MAX {
            return;
        }
        let events = self.events.clone();
        self.child_sel.push(sel);
        let mut k = parent + 1;
        while k < end {
            match ix.info[k] {
                GroupInfo::Header { id, end: gend } => {
                    k = if id.is_some_and(|id| !self.group_enabled(id)) && gend != usize::MAX { gend + 1 } else { k + 1 };
                    continue;
                }
                GroupInfo::End => {
                    k += 1;
                    continue;
                }
                GroupInfo::Event { .. } => {}
            }
            let group = &events.groups[k];
            if group.conditions.first().is_some_and(|c| cond_is(c, SYS, -42)) {
                k += 1;
                continue;
            }
            self.run_group(k, group, input);
            if self.pending.is_some() || std::mem::take(&mut self.child_break) {
                break;
            }
            // A child that is a parent itself ran its own children.
            k = match ix.block_end[k] {
                usize::MAX => k + 1,
                e => e + 1,
            };
        }
        self.child_break = false;
        self.child_sel.pop();
    }

    // ---------- conditions ----------

    fn eval_condition(
        &mut self,
        gi: usize,
        ci: usize,
        c: &Ace,
        sel: &mut Sel,
        input: &Input,
    ) -> bool {
        let neg = c.negated();
        if c.object_type >= 0 {
            return self.object_condition(gi, ci, c, sel, input, neg);
        }
        let r = match (c.object_type, c.num) {
            (SYS, -1) => true,
            (SYS, -2) => false,
            // Child events: -43 takes over the parent's selection of the listed objects;
            // -42 closes a block of children (never runs).
            (SYS, -43) => {
                if let (Some(Param::Raw(b)), Some(parent)) = (c.params.first().map(|p| &p.value), self.child_sel.last()) {
                    let n = b.get(0..4).map_or(0, |x| u32::from_le_bytes([x[0], x[1], x[2], x[3]])) as usize;
                    for k in 0..n.min(256) {
                        let Some(x) = b.get(4 + k * 4..8 + k * 4) else { break };
                        let oi = u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as u16;
                        if let Some(list) = parent.get(&oi) {
                            sel.insert(oi, list.clone());
                        }
                    }
                }
                true
            }
            (SYS, -42) => false,
            (SYS, -3) => {
                let lhs = self.eval_param(c, 0, sel, None);
                let (cmp, rhs) = self.param_cmp(c, 1, sel, None);
                lhs.compare(cmp, &rhs)
            }
            // History-dependent gates are applied in run_group.
            (SYS, -4) | (SYS, -5) | (SYS, -6) | (SYS, -7) | (SYS, -9) | (SYS, -16) => true,
            (SYS, -8) | (SYS, -39..=-28) => {
                let idx = self.param_index(c, 0, sel, None);
                let (cmp, rhs) = self.param_cmp(c, 1, sel, None);
                self.global_value(idx).compare(cmp, &rhs)
            }
            // "Menu option selected": there is no menu bar.
            (SYS, -14) => false,
            // "Running on runtime N": this is the Windows runtime (0).
            (SYS, -40) => match c.params.first().map(|p| &p.value) {
                Some(Param::Raw(b)) if b.len() >= 4 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0,
                Some(Param::Int(v)) => *v == 0,
                Some(Param::Short(v)) => *v == 0,
                _ => false,
            },
            (SYS, -12) => match c.params.first().map(|p| &p.value) {
                Some(Param::GroupPointer { id }) => self.group_enabled(*id as u16),
                _ => true,
            },
            (SYS, -20) => {
                let idx = self.param_index(c, 0, sel, None);
                let (cmp, rhs) = self.param_cmp(c, 1, sel, None);
                Value::Str(self.global_string(idx)).compare(cmp, &rhs)
            }
            (SYS, -23) => self.group_just_activated.contains(&(gi as u32)),
            (SYS, -26) => {
                let chance = self.param_i(c, 0, sel, None).max(0) as u32;
                let out_of = self.param_i(c, 1, sel, None).max(1) as u32;
                self.random(out_of) < chance
            }
            (GAME, -1) => self.tick == 0,
            (GAME, -2) => self.end_of_frame_pass,
            (GAME, -4) => false,
            // "On timer event NAME": a named timer started by action 1 has fired.
            (TIMER, -6) => {
                let name = self.eval_param(c, 0, sel, None).as_string().to_lowercase();
                self.timers_fired.contains(&name)
            }
            (TIMER, -1) => self.timer_ms > self.eval_param(c, 0, sel, None).as_f64(),
            (TIMER, -2) => self.timer_ms < self.eval_param(c, 0, sel, None).as_f64(),
            (TIMER, -3) | (TIMER, -7) => {
                let t = self.eval_param(c, 0, sel, None).as_f64();
                self.prev_timer_ms < t && t <= self.timer_ms || (self.tick == 0 && t <= 0.0)
            }
            // "Every X": like the original runtime, the countdown only runs while the event
            // reaches this condition (its earlier conditions are true), one step per tick.
            // So "won and every 3 s" fires 3 s after the win, not 3 s after the frame began.
            (TIMER, -4) | (TIMER, -8) => {
                let ms = match c.params.first().map(|p| &p.value) {
                    Some(Param::Time { ms, .. }) => *ms as f64,
                    _ => self.eval_param(c, 0, sel, None).as_f64(),
                }
                .max(1.0);
                let dt = 1000.0 / self.frame_rate.max(1) as f64;
                let tick = self.tick;
                let st = self.event_state.entry(gi).or_default();
                let e = st.after.entry(ci).or_insert((ms, 0, u64::MAX));
                if e.2 != tick {
                    e.2 = tick;
                    e.0 -= dt;
                }
                if e.0 <= 0.0 {
                    e.0 += ms;
                    if e.0 <= 0.0 {
                        e.0 = ms;
                    }
                    true
                } else {
                    false
                }
            }
            (MOUSE, -1) => {
                matches!(c.params.first().map(|p| &p.value), Some(Param::Key(k)) if input.pressed.contains(k))
            }
            (MOUSE, -2) | (MOUSE, -8) => {
                matches!(c.params.first().map(|p| &p.value), Some(Param::Key(k)) if input.down.contains(k))
            }
            (MOUSE, -9) => !input.pressed.is_empty(),
            // Mouse wheel moved up / down.
            (MOUSE, -11) => input.wheel > 0.0,
            (MOUSE, -12) => input.wheel < 0.0,
            (MOUSE, -5) | (MOUSE, -6) => {
                let (button, double) = match c.params.first().map(|p| &p.value) {
                    Some(Param::Click { button, double }) => (*button as usize, *double),
                    _ => (0, false),
                };
                let clicked = if double {
                    input.double_clicked
                } else {
                    input.clicked
                };
                let hit = clicked.get(button).copied().unwrap_or(false);
                hit && (c.num == -5 || self.mouse_in_zone(c, 1, input))
            }
            (MOUSE, -3) => self.mouse_in_zone(c, 0, input),
            // Like collisions, mouse tests also hit hidden objects (games use invisible hover zones).
            // "Mouse over object" belongs to the mouse, so NOT means "over none of them"
            // (not "some instance isn't under it"); negated, the selection is left alone.
            (MOUSE, -4) => {
                let Some(oi) = Self::param_object(c, 0) else {
                    return false;
                };
                let (mx, my) = input.mouse;
                if neg {
                    return !self.candidates(oi, sel).into_iter().any(|i| self.point_in(i, mx, my));
                }
                return self.filter(oi, sel, false, |rt, _, i| {
                    rt.point_in(i, mx, my)
                });
            }
            (MOUSE, -7) => {
                let (button, double) = match c.params.first().map(|p| &p.value) {
                    Some(Param::Click { button, double }) => (*button as usize, *double),
                    _ => (0, false),
                };
                let clicked = if double {
                    input.double_clicked
                } else {
                    input.clicked
                };
                if !clicked.get(button).copied().unwrap_or(false) {
                    return neg;
                }
                let Some(oi) = Self::param_object(c, 1) else {
                    return false;
                };
                let (mx, my) = input.mouse;
                if neg {
                    return !self.candidates(oi, sel).into_iter().any(|i| self.point_in(i, mx, my));
                }
                return self.filter(oi, sel, false, |rt, _, i| {
                    rt.point_in(i, mx, my)
                });
            }
            (MOUSE, -10) => self.cursor_visible,
            (CREATE, -3) | (CREATE, -15) => {
                let (cmp, rhs) = self.param_cmp(c, 0, sel, None);
                Value::Int(self.instances.iter().filter(|i| !i.destroyed).count() as i32)
                    .compare(cmp, &rhs)
            }
            (PLAYER, -4) | (PLAYER, -6) => {
                // Joystick-direction mask (up, down, left, right, fire1, fire2, ...) on the
                // player's keys (none while the player's controls are ignored).
                let mask = self.param_i(c, 0, sel, None) as u32;
                let p = player_index(c.object_info);
                if self.controls_ignored[p] {
                    return neg;
                }
                let keys = self.controls[p].keys;
                let set = if c.num == -4 {
                    &input.pressed
                } else {
                    &input.down
                };
                // Like the original runtime, the left and right mouse buttons also work as
                // fire 1 and fire 2 (games click their buttons through "fire 1").
                let mouse = |button: usize, vk: u16| {
                    if c.num == -4 {
                        input.clicked.get(button).copied().unwrap_or(false)
                    } else {
                        input.down.contains(&vk)
                    }
                };
                (0..8)
                    .filter(|b| mask & (1 << b) != 0)
                    .all(|b| {
                        set.contains(&keys[b])
                            || (b == 4 && mouse(0, 1))
                            || (b == 5 && mouse(2, 2))
                    })
                    && mask != 0
            }
            (PLAYER, -2) => {
                let (cmp, rhs) = self.param_cmp(c, 0, sel, None);
                Value::Int(self.score[player_index(c.object_info)]).compare(cmp, &rhs)
            }
            (PLAYER, -3) => {
                let (cmp, rhs) = self.param_cmp(c, 0, sel, None);
                Value::Int(self.lives[player_index(c.object_info)]).compare(cmp, &rhs)
            }
            // The player has no lives left.
            (PLAYER, -5) => self.lives[player_index(c.object_info)] <= 0,
            (SOUND, -1) => {
                Self::param_sample(c, 0).is_none_or(|h| !self.audio.is_sample_playing(h))
            }
            (SOUND, -3) => !self.audio.any_playing(),
            (SOUND, -6) => Self::param_sample(c, 0).is_some_and(|h| self.audio.is_sample_paused(h)),
            (SOUND, -8) => !self
                .audio
                .is_channel_playing(self.param_i(c, 0, sel, None).max(0) as usize),
            (SOUND, -9) => self
                .audio
                .is_channel_paused(self.param_i(c, 0, sel, None).max(0) as usize),
            // Music bank: no music playing (-2), this tune not playing (-4), music paused
            // (-5), this tune paused (-7).
            (SOUND, -2) => !self.audio.music_playing(None),
            (SOUND, -4) => !self.audio.music_playing(Self::param_sample(c, 0)),
            (SOUND, -5) => self.audio.music_paused(None),
            (SOUND, -7) => self.audio.music_paused(Self::param_sample(c, 0)),
            (t, n) => {
                self.note_unimplemented(format!("cond {}/{}", self.ace_owner_label(t), n), ());
                false
            }
        };
        r != neg
    }

    fn mouse_in_zone(&self, c: &Ace, i: usize, input: &Input) -> bool {
        match c.params.get(i).map(|p| &p.value) {
            Some(Param::Zone { x1, y1, x2, y2 }) => {
                let (mx, my) = input.mouse;
                mx >= *x1 as f64 && mx < *x2 as f64 && my >= *y1 as f64 && my < *y2 as f64
            }
            _ => false,
        }
    }

    /// Evaluate all parameters of an extension condition/action, plus its comparison operator.
    fn ext_args(&self, a: &Ace, sel: &Sel, cur: Option<(u16, usize)>) -> (Vec<Value>, Comparison) {
        let args = (0..a.params.len())
            .map(|i| self.eval_param(a, i, sel, cur))
            .collect();
        let cmp = a
            .params
            .iter()
            .find_map(|p| match &p.value {
                Param::Expression { comparison, .. } if matches!(p.code, 23 | 46) => {
                    Some(*comparison)
                }
                _ => None,
            })
            .unwrap_or(Comparison::Equal);
        (args, cmp)
    }

    fn object_condition(
        &mut self,
        gi: usize,
        ci: usize,
        c: &Ace,
        sel: &mut Sel,
        input: &Input,
        neg: bool,
    ) -> bool {
        let oi = c.object_info;
        if let Some(r) = self.plugin_condition(c, sel, neg) {
            return r;
        }
        if c.object_type >= 32 && c.num <= -81 && self.is_widget_oi(oi) {
            let idx = (-(c.num as i32) - 81) as usize;
            return self.filter(oi, sel, neg, |rt, _, i| {
                rt.instances[i].widget.as_ref().and_then(|w| w.condition(idx)).unwrap_or(false)
            });
        }
        // Select object: pick the object (of a group) with the lowest alterable value N.
        if c.object_type >= 32 && c.num == -83 && self.ace_owner_label(c.object_type).eq_ignore_ascii_case("ext:select") {
            let Some(target) = Self::param_object(c, 0) else { return neg };
            let n = self.param_i(c, 1, sel, None).max(0) as usize;
            let best = self
                .candidates(target, sel)
                .into_iter()
                .min_by(|&a, &b| self.instances[a].value(n).as_f64().total_cmp(&self.instances[b].value(n).as_f64()));
            return match best {
                Some(k) => {
                    sel.insert(target, vec![k]);
                    !neg
                }
                None => neg,
            };
        }
        // Layer object: is layer N (1-based) shown?
        if c.object_type >= 32 && c.num == -91 && self.ace_owner_label(c.object_type).eq_ignore_ascii_case("ext:layer") {
            let n = (self.param_i(c, 0, sel, None) - 1).max(0) as usize;
            return self.layer_visible(n) != neg;
        }
        // Layer object: is the layer called NAME shown?
        if c.object_type >= 32 && c.num == -92 && self.ace_owner_label(c.object_type).eq_ignore_ascii_case("ext:layer") {
            let name = self.eval_param(c, 0, sel, None).as_string();
            let shown = self.layer_named(&name).is_some_and(|l| self.layer_visible(l));
            return shown != neg;
        }
        if c.object_type >= 32 && c.num <= -81 && self.ace_owner_label(c.object_type).eq_ignore_ascii_case("ext:platform") {
            if let Some(r) = self.pmo_condition(c, neg) {
                return r;
            }
        }
        // Text Blitter: transparent (-81), text functions (-82), word wrapped (-83), multiline (-84).
        if c.object_type >= 32 && (-84..=-81).contains(&c.num) && self.ace_owner_label(c.object_type).eq_ignore_ascii_case("ext:txtblt") {
            let wrap = self.pick(oi, sel, None).and_then(|i| self.instances[i].blit.as_ref()).is_some_and(|f| f.wrap);
            return (c.num != -83 || wrap) != neg;
        }
        if c.object_type >= 32 && c.num <= -81 && self.ace_owner_label(c.object_type).eq_ignore_ascii_case("ext:multipletouch") {
            return self.touch_condition(c, sel, input, neg);
        }
        if c.object_type >= 32 && c.num <= -81 {
            let idx = (-(c.num as i32) - 81) as usize;
            let (args, cmp) = self.ext_args(c, sel, None);
            let r = self
                .exts
                .get(&oi)
                .and_then(|e| e.condition(idx, &args, cmp, &self.files));
            let Some(r) = r else {
                self.note_unimplemented(
                    format!("cond {}/{}", self.ace_owner_label(c.object_type), c.num),
                    (),
                );
                return false;
            };
            return self.filter(oi, sel, neg, |_, _, _| r);
        }
        let cur = |i: usize| Some((oi, i));
        match c.num {
            -1 => self.filter(oi, sel, neg, |rt, s, i| {
                let (cmp, v) = rt.param_cmp(c, 0, s, cur(i));
                let inst = &rt.instances[i];
                Value::Int(inst.anim.forced_frame.unwrap_or(inst.anim.frame) as i32)
                    .compare(cmp, &v)
            }),
            -2 => {
                let a = self.param_i(c, 0, sel, None).max(0) as usize;
                self.filter(oi, sel, neg, |rt, _, i| {
                    rt.instances[i].anim.finished_anim == Some(a)
                })
            }
            -3 => {
                let a = self.param_i(c, 0, sel, None).max(0) as usize;
                self.filter(oi, sel, neg, |rt, _, i| {
                    rt.instances[i].current_anim_id() == a
                })
            }
            -4 | -14 => {
                let Some(other) = Self::param_object(c, 0) else {
                    return false;
                };
                let mine = self.candidates(oi, sel);
                let edge = c.num == -14;
                // Nothing of this object is left to test (earlier conditions removed every
                // instance): nothing can overlap, and the other side (often thousands of
                // tiles) needn't be measured.
                if mine.is_empty() && !edge {
                    sel.insert(oi, Vec::new());
                    return false;
                }
                let others = self.candidates(other, sel);
                // Bounding boxes once per instance; only touching boxes get the full test.
                let boxes = |list: &[usize]| -> Vec<(f64, f64, f64, f64)> {
                    list.iter().map(|&k| self.bounds_of(k)).collect()
                };
                let (mine_b, others_b) = (boxes(&mine), boxes(&others));
                let mut hit_m = vec![false; mine.len()];
                let mut hit_o = vec![false; others.len()];
                // "Collision" (-14) fires only for pairs that weren't touching last time.
                let mut pairs: Option<HashSet<(u32, u32)>> = edge.then(HashSet::default);
                for (a_k, (&i, a)) in mine.iter().zip(&mine_b).enumerate() {
                    for (b_k, (&j, b)) in others.iter().zip(&others_b).enumerate() {
                        let touching = a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3;
                        if touching && self.overlaps(i, j) {
                            match &mut pairs {
                                Some(p) => {
                                    p.insert((self.instances[i].id, self.instances[j].id));
                                }
                                None => {
                                    hit_m[a_k] = true;
                                    hit_o[b_k] = true;
                                }
                            }
                        }
                    }
                }
                if let Some(pairs) = pairs {
                    let st = self.event_state.entry(gi).or_default();
                    let prev = st.collisions.insert(ci, pairs.clone()).unwrap_or_default();
                    for (a_k, &i) in mine.iter().enumerate() {
                        for (b_k, &j) in others.iter().enumerate() {
                            let key = (self.instances[i].id, self.instances[j].id);
                            if pairs.contains(&key) && !prev.contains(&key) {
                                hit_m[a_k] = true;
                                hit_o[b_k] = true;
                            }
                        }
                    }
                }
                let kept: Vec<usize> = mine.iter().zip(&hit_m).filter(|(_, &h)| h != neg).map(|(&i, _)| i).collect();
                let r = !kept.is_empty();
                sel.insert(oi, kept);
                if !neg {
                    let kept: Vec<usize> = others.iter().zip(&hit_o).filter(|(_, &h)| h).map(|(&j, _)| j).collect();
                    sel.insert(other, kept);
                }
                r
            }
            -7 => self.filter(oi, sel, neg, |rt, _, i| {
                rt.instances[i].current_speed() == 0.0
            }),
            // "On each one of the object" in for each loop N (see run_for_each).
            -41 => {
                let Some(Param::Short(id)) = c.params.first().map(|p| &p.value) else { return false };
                let Some(&(_, idx, _)) = self.for_each.iter().rev().find(|(n, ..)| n == id) else { return neg };
                let owned = self.candidates(oi, sel).contains(&idx);
                if owned != neg {
                    if owned {
                        sel.insert(oi, vec![idx]);
                    }
                    return true;
                }
                return false;
            }
            // Compare the object's layer (1-based, like the layer expression).
            -46 => {
                let (cmp, rhs) = self.param_cmp(c, 0, sel, None);
                self.filter(oi, sel, neg, |rt, _, i| Value::Int(rt.instances[i].layer as i32 + 1).compare(cmp, &rhs))
            }
            // Compare the instance's number (see instance_number).
            -49 => {
                let (cmp, rhs) = self.param_cmp(c, 0, sel, None);
                self.filter(oi, sel, neg, |rt, _, i| Value::Int(rt.instance_number(oi, i)).compare(cmp, &rhs))
            }
            -8 => {
                let mask = self.param_i(c, 0, sel, None) as u32;
                self.filter(oi, sel, neg, |rt, _, i| {
                    mask & (1 << rt.instances[i].direction()) != 0
                })
            }
            -9 | -10 => {
                let (fw, fh) = (self.frame().width as f64, self.frame().height as f64);
                let inside = c.num == -9;
                self.filter(oi, sel, neg, |rt, _, i| {
                    let (x, y, w, h) = rt.bounds_of(i);
                    let within = x + w > 0.0 && y + h > 0.0 && x < fw && y < fh;
                    within == inside
                })
            }
            -11 | -12 => {
                // Entering / leaving the playfield on the borders in a mask (1 left, 2 right, 4 top, 8 bottom).
                let mask = match c.params.first().map(|p| &p.value) {
                    Some(Param::Short(m)) => *m as u16,
                    _ => 15,
                };
                let (fw, fh) = (self.frame().width as f64, self.frame().height as f64);
                self.filter(oi, sel, neg, |rt, _, i| {
                    let (x, y, w, h) = rt.bounds_of(i);
                    (mask & 1 != 0 && x < 0.0)
                        || (mask & 2 != 0 && x + w > fw)
                        || (mask & 4 != 0 && y < 0.0)
                        || (mask & 8 != 0 && y + h > fh)
                })
            }
            -13 | -23 => self.filter(oi, sel, neg, |rt, _, i| rt.obstacle_hit(i, true).is_some()),
            -15 => self.filter(oi, sel, neg, |rt, s, i| {
                let (cmp, v) = rt.param_cmp(c, 0, s, cur(i));
                Value::Int(rt.instances[i].current_speed() as i32).compare(cmp, &v)
            }),
            -16 | -17 => self.filter(oi, sel, neg, |rt, s, i| {
                let (cmp, v) = rt.param_cmp(c, 0, s, cur(i));
                let inst = &rt.instances[i];
                let p = if c.num == -16 { inst.y } else { inst.x };
                Value::Int(p as i32).compare(cmp, &v)
            }),
            // Compare the acceleration / deceleration.
            -18 | -19 => self.filter(oi, sel, neg, |rt, s, i| {
                let (cmp, v) = rt.param_cmp(c, 0, s, cur(i));
                Value::Int(rt.movement_rate(i, c.num == -18) as i32).compare(cmp, &v)
            }),
            // Arrived at a node of its path; with a name (-35), at that one.
            -20 => self.filter(oi, sel, neg, |rt, _, i| rt.instances[i].movement.node_reached.is_some()),
            -35 => self.filter(oi, sel, neg, |rt, s, i| {
                let inst = &rt.instances[i];
                let Some(at) = inst.movement.node_reached else { return false };
                let name = rt.eval_param(c, 0, s, cur(i)).as_string();
                rt.game.object(inst.oi).and_then(|o| super::instance::path_node(o, inst.movement.index, &name)) == Some(at)
            }),
            -22 => {
                let d = self.eval_param(c, 0, sel, None).as_f64();
                let (sx, sy) = self.scroll;
                let (vw, vh) = self.view_size;
                self.filter(oi, sel, neg, |rt, _, i| {
                    let (x, y, w, h) = rt.bounds_of(i);
                    x < sx + d || y < sy + d || x + w > sx + vw - d || y + h > sy + vh - d
                })
            }
            -21 => self.filter(oi, sel, neg, |rt, _, i| {
                rt.instances[i].movement.path_finished
            }),
            -24 | -25 => self.filter(oi, sel, neg, |rt, s, i| {
                let bit = rt.param_i(c, 0, s, cur(i)) & 31;
                let on = rt.instances[i].flags & (1 << bit) != 0;
                on == (c.num == -25)
            }),
            -26 => self.filter(oi, sel, neg, |rt, s, i| {
                let (cmp, v) = rt.param_cmp(c, 0, s, cur(i));
                Value::Int(rt.instances[i].id as i32).compare(cmp, &v)
            }),
            -27 | -42 | -43 => self.filter(oi, sel, neg, |rt, s, i| {
                let idx = rt.param_index(c, 0, s, cur(i));
                let (cmp, v) = rt.param_cmp(c, 1, s, cur(i));
                rt.instances[i].value(idx).compare(cmp, &v)
            }),
            -28 => self.filter(oi, sel, neg, |rt, _, i| !rt.instances[i].visible),
            -29 => self.filter(oi, sel, neg, |rt, _, i| rt.instances[i].visible),
            -30 | -31 => {
                let Some(Param::Zone { x1, y1, x2, y2 }) = c.params.first().map(|p| &p.value)
                else {
                    return false;
                };
                let (x1, y1, x2, y2) = (*x1 as f64, *y1 as f64, *x2 as f64, *y2 as f64);
                let n = self
                    .candidates(oi, sel)
                    .into_iter()
                    .filter(|&i| {
                        let p = &self.instances[i];
                        p.x >= x1 && p.x < x2 && p.y >= y1 && p.y < y2
                    })
                    .count();
                let r = if c.num == -31 {
                    n == 0
                } else {
                    let (cmp, v) = self.param_cmp(c, 1, sel, None);
                    Value::Int(n as i32).compare(cmp, &v)
                };
                r != neg
            }
            -32 => {
                let n = self.candidates(oi, sel).len();
                let (cmp, v) = self.param_cmp(c, 0, sel, None);
                Value::Int(n as i32).compare(cmp, &v) != neg
            }
            -33 => self.instances_of(oi).is_empty() != neg,
            -34 => {
                let all = self.candidates(oi, sel);
                if all.is_empty() {
                    return neg;
                }
                let pick = all[self.random(all.len() as u32) as usize];
                sel.insert(oi, vec![pick]);
                !neg
            }
            -36 => self.filter(oi, sel, neg, |rt, s, i| {
                let idx = rt.param_index(c, 0, s, cur(i));
                let (cmp, v) = rt.param_cmp(c, 1, s, cur(i));
                Value::Str(rt.instances[i].string(idx)).compare(cmp, &v)
            }),
            // Compare an expression (usually about the object itself) with a value.
            -45 => self.filter(oi, sel, neg, |rt, s, i| {
                let v = rt.eval_param(c, 0, s, cur(i));
                let (cmp, rhs) = rt.param_cmp(c, 1, s, cur(i));
                v.compare(cmp, &rhs)
            }),
            // Active: compare the angle (with "set angle", 88, and the angle expression, 83).
            -82 if c.object_type == 2 => self.filter(oi, sel, neg, |rt, s, i| {
                let (cmp, v) = rt.param_cmp(c, 0, s, cur(i));
                Value::Float(rt.instances[i].angle).compare(cmp, &v)
            }),
            -81 if c.object_type == 7 => self.filter(oi, sel, neg, |rt, s, i| {
                let (cmp, v) = rt.param_cmp(c, 0, s, cur(i));
                rt.instances[i].counter.compare(cmp, &v)
            }),
            -81 if c.object_type == 2 => {
                // "Object clicked" on an Active.
                let button = match c.params.first().map(|p| &p.value) {
                    Some(Param::Click { button, .. }) => *button as usize,
                    _ => 0,
                };
                if !input.clicked.get(button).copied().unwrap_or(false) {
                    return neg;
                }
                let (mx, my) = input.mouse;
                self.filter(oi, sel, neg, |rt, _, i| {
                    rt.instances[i].visible && rt.point_in(i, mx, my)
                })
            }
            n => {
                self.note_unimplemented(
                    format!("cond {}/{}", self.ace_owner_label(c.object_type), n),
                    (),
                );
                false
            }
        }
    }

    // ---------- actions ----------

    fn exec_action(&mut self, a: &Ace, sel: &mut Sel, input: &Input) {
        // "Start a for each loop" (76): once per action, not once per object.
        if a.object_type >= 0 && a.object_type < 32 && a.num == 76 {
            if let Some(Param::Short(id)) = a.params.first().map(|p| &p.value) {
                let targets = self.candidates(a.object_info, sel);
                self.run_for_each(*id, targets, input);
            }
            return;
        }
        if a.object_type >= 0 {
            let targets = self.candidates(a.object_info, sel);
            for idx in targets {
                if !self.instances[idx].destroyed {
                    self.object_action(a, idx, sel);
                }
            }
            // Events a plugin raised meanwhile run now, within the action.
            if a.object_type >= 32 && a.num >= 80 {
                self.run_raised(input);
            }
            return;
        }
        let _ = input;
        match (a.object_type, a.num) {
            (SYS, 0) => {}
            // Child events: 43 ends a parent (its children run after its actions), 44 is
            // "break" (the rest of the block's children don't run).
            (SYS, 43) => {}
            (SYS, 44) => self.child_break = true,
            // Execute external program (path, command line, flags).
            // Load a font from a file: text uses installed fonts (or the default) instead.
            (SYS, 25) => {}
            (SYS, 22) => {
                let path = self.eval_param(a, 0, sel, None).as_string();
                let args = self.eval_param(a, 1, sel, None).as_string();
                if !path.trim().is_empty() {
                    let p = std::path::PathBuf::from(path.trim().replace('\\', std::path::MAIN_SEPARATOR_STR));
                    let p = if p.is_absolute() { p } else { self.files.app_dir.join(p) };
                    self.launch_requests.push((p, args));
                }
            }
            (SYS, 3) | (SYS, 27..=30) => {
                let i = self.param_index(a, 0, sel, None);
                let v = self.eval_param(a, 1, sel, None);
                self.set_global_value(i, v);
            }
            (SYS, 4) | (SYS, 35..=38) | (SYS, 5) | (SYS, 31..=34) => {
                let i = self.param_index(a, 0, sel, None);
                let v = self.eval_param(a, 1, sel, None);
                let old = self.global_value(i);
                let sub = a.num == 4 || (35..=38).contains(&a.num);
                self.set_global_value(i, if sub { old.arith(4, &v) } else { old.add(&v) });
            }
            (SYS, 6) | (SYS, 7) => {
                if let Some(Param::GroupPointer { id }) = a.params.first().map(|p| &p.value) {
                    self.set_group_enabled(*id as u16, a.num == 6);
                }
            }
            (SYS, 14) => {
                let name = self.eval_param(a, 0, sel, None).as_string();
                let times = self.eval_param(a, 1, sel, None).as_i32();
                self.run_fast_loop(&name, times, input);
            }
            (SYS, 15) => {
                let name = self.eval_param(a, 0, sel, None).as_string().to_lowercase();
                if let Some(l) = self.loops.get_mut(&name) {
                    l.stop = true;
                }
            }
            (SYS, 16) => {
                let name = self.eval_param(a, 0, sel, None).as_string().to_lowercase();
                let v = self.eval_param(a, 1, sel, None).as_i32();
                self.loops.entry(name).or_default().index = v;
            }
            (SYS, 17) => {
                let seed = self.eval_param(a, 0, sel, None).as_i32() as u64;
                self.rng.set(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            }
            (SYS, 19) => {
                let i = self.param_index(a, 0, sel, None);
                let v = self.eval_param(a, 1, sel, None).as_string();
                self.set_global_string(i, v);
            }
            (SOUND, n) => self.sound_action(a, n, sel),
            (GAME, 0) => self.pending = Some(FrameChange::Jump(self.frame_index + 1)),
            (GAME, 1) => self.pending = Some(FrameChange::Jump(self.frame_index.saturating_sub(1))),
            (GAME, 2) => {
                let target = match a.params.first().map(|p| &p.value) {
                    Some(Param::Short(h)) => self
                        .game
                        .frame_handles
                        .get(*h as usize)
                        .map(|&f| f as usize)
                        .unwrap_or(*h as usize),
                    _ => (self.eval_param(a, 0, sel, None).as_i32() - 1).max(0) as usize,
                };
                self.pending = Some(FrameChange::Jump(target));
            }
            (GAME, 4) => self.pending = Some(FrameChange::End),
            (GAME, 5) => self.pending = Some(FrameChange::Jump(0)),
            (GAME, 6) => self.pending = Some(FrameChange::Restart),
            (GAME, 7) => {
                if let Some(Param::Position(p)) = a.params.first().map(|p| &p.value) {
                    if let Some((x, y, _, _)) = self.resolve_position(p, sel, None) {
                        self.center_display(Some(x), Some(y));
                    }
                }
            }
            (GAME, 8) => {
                let x = self.eval_param(a, 0, sel, None).as_f64();
                self.center_display(Some(x), None);
            }
            (GAME, 9) => {
                let y = self.eval_param(a, 0, sel, None).as_f64();
                self.center_display(None, Some(y));
            }
            (GAME, 16) => {
                self.frame_rate = self.eval_param(a, 0, sel, None).as_i32().clamp(1, 1000) as u32
            }
            // Parameterless display options (vsync / window mode): the viewer's own
            // settings decide those.
            (GAME, 19) | (GAME, 20) => {}
            // Set a frame shader parameter: shaders aren't run.
            (GAME, 33) => {}
            // Fullscreen on (14) / off (15): the viewer applies it.
            (GAME, 14) => self.fullscreen_request = Some(true),
            (GAME, 15) => self.fullscreen_request = Some(false),
            // The frame's colour tint (0xBBGGRR), over everything drawn.
            (GAME, 36) => {
                let v = self.param_i(a, 0, sel, None);
                self.frame_tint = [(v & 255) as u8, ((v >> 8) & 255) as u8, ((v >> 16) & 255) as u8];
            }
            (GAME, 23) => {
                if let Some(Param::Colour(c)) = a.params.first().map(|p| &p.value) {
                    self.background_color = *c;
                }
            }
            (TIMER, 0) => self.timer_ms = self.eval_param(a, 0, sel, None).as_f64(),
            // Start a named timer event: after the time (param 0), "on timer event NAME"
            // (param 1) fires; the time's loop count repeats it.
            (TIMER, 1) => {
                let (ms, loops) = match a.params.first().map(|p| &p.value) {
                    Some(Param::Time { ms, loops }) => (*ms as f64, *loops),
                    _ => (self.eval_param(a, 0, sel, None).as_f64(), 0),
                };
                let name = self.eval_param(a, 1, sel, None).as_string();
                self.start_named_timer(&name, ms, loops);
            }
            (CREATE, 0) => {
                if let Some(Param::Create {
                    position,
                    object_info,
                    ..
                }) = a.params.first().map(|p| &p.value)
                {
                    // Relative to an object: one new object per selected instance of it
                    // (e.g. a child at each of several spawn points).
                    let parents: Vec<Option<(u16, usize)>> = if position.parent_object_info != 0xFFFF && position.parent_type != 0 {
                        let oi = position.parent_object_info;
                        self.candidates(oi, sel).into_iter().map(|i| Some((oi, i))).collect()
                    } else {
                        vec![None]
                    };
                    let mut created = Vec::new();
                    for cur in parents {
                        if let Some((x, y, layer, dir)) = self.resolve_position(position, sel, cur) {
                            if let Some(idx) = self.create_instance(*object_info, x, y, layer) {
                                if let Some(d) = dir {
                                    self.instances[idx].anim.dir = d;
                                }
                                created.push(idx);
                            }
                        }
                    }
                    if !created.is_empty() {
                        sel.insert(*object_info, created);
                    }
                }
            }
            // Create an object at (x, y) on a layer (1-based), all given as expressions.
            (CREATE, 2) => {
                if let Some(oi) = Self::param_object(a, 0) {
                    let x = self.eval_param(a, 1, sel, None).as_f64();
                    let y = self.eval_param(a, 2, sel, None).as_f64();
                    let layer = (self.param_i(a, 3, sel, None) - 1).max(0) as usize;
                    if let Some(idx) = self.create_instance(oi, x, y, layer) {
                        sel.insert(oi, vec![idx]);
                    }
                }
            }
            (MOUSE, 0) => self.cursor_visible = false,
            (MOUSE, 1) => self.cursor_visible = true,
            (PLAYER, n @ (0 | 4 | 6)) => {
                let v = self.eval_param(a, 0, sel, None).as_i32();
                let p = player_index(a.object_info);
                self.score[p] = match n {
                    0 => v,
                    4 => self.score[p] + v,
                    _ => self.score[p] - v,
                };
            }
            (PLAYER, n @ (1 | 5 | 7)) => {
                let v = self.eval_param(a, 0, sel, None).as_i32();
                let p = player_index(a.object_info);
                self.lives[p] = match n {
                    1 => v,
                    5 => self.lives[p] + v,
                    _ => self.lives[p] - v,
                };
            }
            // Ignore (2) / restore (3) the player's controls: their movements and joystick
            // conditions stop seeing the keys.
            (PLAYER, n @ (2 | 3)) => self.controls_ignored[player_index(a.object_info)] = n == 2,
            // Set one of the player's control keys (0-3 up, down, left, right, 4-7 fire).
            (PLAYER, 9) => {
                let k = self.eval_param(a, 0, sel, None).as_i32();
                if let (Some(Param::Key(vk)), 0..=7) = (a.params.get(1).map(|p| &p.value), k) {
                    self.controls[player_index(a.object_info)].keys[k as usize] = *vk;
                }
            }
            (t, n) => self.note_unimplemented(format!("act {}/{}", self.ace_owner_label(t), n), ()),
        }
    }

    fn sound_action(&mut self, a: &Ace, n: i16, sel: &Sel) {
        let sample = Self::param_sample(a, 0);
        let int = |rt: &Self, i: usize| rt.param_i(a, i, sel, None);
        match n {
            0 => {
                if let Some(h) = sample {
                    self.play_sample(h, None, 1);
                }
            }
            4 => {
                if let Some(h) = sample {
                    let loops = int(self, 1).max(0) as u32;
                    self.play_sample(h, None, loops);
                }
            }
            11 | 12 => {
                if let Some(h) = sample {
                    let ch = int(self, 1).clamp(1, audio::CHANNELS as i32) as usize;
                    let loops = if n == 12 {
                        int(self, 2).max(0) as u32
                    } else {
                        1
                    };
                    self.play_sample(h, Some(ch), loops);
                }
            }
            1 => self.audio.stop_all(),
            6 => {
                if let Some(h) = sample {
                    self.audio.stop_sample(h);
                }
            }
            7 | 8 => {
                if let Some(h) = sample {
                    self.audio.set_paused(|s, _| s == h, n == 7);
                }
            }
            13 | 14 => {
                let ch = int(self, 0).max(0) as usize;
                self.audio.set_paused(|_, c| c == Some(ch), n == 13);
            }
            15 => {
                let ch = int(self, 0).max(0) as usize;
                self.audio.stop_channel(ch);
            }
            17 => {
                let ch = int(self, 0).clamp(0, audio::CHANNELS as i32) as usize;
                self.audio.channel_volume[ch] =
                    self.eval_param(a, 1, sel, None).as_f64().clamp(0.0, 100.0);
                self.audio.refresh_volumes();
            }
            20 => {
                self.audio.main_volume =
                    self.eval_param(a, 0, sel, None).as_f64().clamp(0.0, 100.0);
                self.audio.refresh_volumes();
            }
            21 => {
                if let Some(h) = sample {
                    let v = self.eval_param(a, 1, sel, None).as_f64().clamp(0.0, 100.0);
                    self.audio.sample_volume.insert(h, v);
                    self.audio.refresh_volumes();
                }
            }
            24 | 25 => self.audio.set_paused(|_, _| true, n == 24),
            // Play a sound file on a channel (28), or loop it (29; 0 loops = forever).
            28 | 29 => {
                let path = self.eval_param(a, 0, sel, None).as_string();
                if let Some(h) = self.file_sound_handle(&path) {
                    let ch = int(self, 1).clamp(1, audio::CHANNELS as i32) as usize;
                    let loops = if n == 29 { int(self, 2).max(0) as u32 } else { 1 };
                    self.play_sample(h, Some(ch), loops);
                }
            }
            // Play a sample (or one named by an expression) with settings (inferred from use):
            // channel (0 = any), whether the volume applies, volume. The last two settings
            // (probably pan and frequency) aren't used yet.
            36 => {
                let h = sample.or_else(|| {
                    let name = self.eval_param(a, 0, sel, None).as_string();
                    self.game.sounds.sounds.iter().find(|s| s.name.eq_ignore_ascii_case(name.trim())).map(|s| s.handle)
                });
                if let Some(h) = h {
                    let ch = int(self, 1);
                    if self.eval_param(a, 2, sel, None).as_i32() != 0 {
                        let v = self.eval_param(a, 3, sel, None).as_f64().clamp(0.0, 100.0);
                        self.audio.sample_volume.insert(h, v);
                        self.audio.refresh_volumes();
                    }
                    let ch = (ch > 0).then(|| (ch as usize).min(audio::CHANNELS));
                    self.play_sample(h, ch, 1);
                }
            }
            // Lock / unlock a channel: keeps automatic channel choice off it. Sounds played
            // without a channel never take one here, so there is nothing to reserve.
            30 | 31 => {}
            // Music bank (MIDI): play (2), stop (3), play N times (5; 0 = forever), pause
            // (9) / resume (10).
            2 | 5 => {
                if let Some(h) = sample {
                    let loops = if n == 5 { int(self, 1).max(0) as u32 } else { 1 };
                    let length = self.music_length_ms(h);
                    self.audio.play_music(h, loops, length);
                }
            }
            3 => self.audio.stop_music(),
            9 | 10 => self.audio.pause_music(n == 9),
            // Set the frequency (Hz) of what plays on a channel (32) or of a sample (33).
            32 => {
                let ch = int(self, 0).max(0) as usize;
                let hz = self.eval_param(a, 1, sel, None).as_f64();
                self.audio.set_frequency(|_, c| c == Some(ch), hz);
            }
            33 => {
                if let Some(h) = sample {
                    let hz = self.eval_param(a, 1, sel, None).as_f64();
                    self.audio.set_frequency(|s, _| s == h, hz);
                }
            }
            16 => {
                let ch = int(self, 0).max(0) as usize;
                let ms = self.eval_param(a, 1, sel, None).as_f64();
                self.audio.set_position(|_, c| c == Some(ch), ms);
            }
            19 => {
                if let Some(h) = sample {
                    let ms = self.eval_param(a, 1, sel, None).as_f64();
                    self.audio.set_position(|s, _| s == h, ms);
                }
            }
            18 => {
                let ch = int(self, 0).clamp(0, audio::CHANNELS as i32) as usize;
                self.audio.channel_pan[ch] = self.eval_param(a, 1, sel, None).as_f64().clamp(-100.0, 100.0);
                self.audio.refresh_pans(|_, c| c == Some(ch));
            }
            22 => {
                self.audio.main_pan = self.eval_param(a, 0, sel, None).as_f64().clamp(-100.0, 100.0);
                self.audio.refresh_pans(|_, _| true);
            }
            23 => {
                if let Some(h) = sample {
                    let v = self.eval_param(a, 1, sel, None).as_f64().clamp(-100.0, 100.0);
                    self.audio.sample_pan.insert(h, v);
                    self.audio.refresh_pans(|s, _| s == h);
                }
            }
            n => self.note_unimplemented(format!("act Sound/{n}"), ()),
        }
    }

    fn run_fast_loop(&mut self, name: &str, times: i32, input: &Input) {
        if self.probing {
            return;
        }
        let key = name.to_lowercase();
        let saved = self.loops.remove(&key);
        self.loops.insert(key.clone(), Default::default());
        let mut i = 0;
        while times < 0 || i < times {
            if let Some(l) = self.loops.get_mut(&key) {
                l.index = i;
            }
            self.run_events(input, Some(name));
            let l = self.loops.get(&key).cloned().unwrap_or_default();
            if l.stop || self.pending.is_some() || i > 1_000_000 {
                break;
            }
            i = l.index + 1;
        }
        match saved {
            Some(s) => {
                self.loops.insert(key, s);
            }
            None => {
                self.loops.remove(&key);
            }
        }
    }

    fn object_action(&mut self, a: &Ace, idx: usize, sel: &mut Sel) {
        let oi = self.instances[idx].oi;
        let cur = Some((a.object_info, idx));
        let kind = self.instances[idx].kind;
        if self.plugin_action(a, idx, sel).is_some() {
            return;
        }
        if a.num >= 80 && matches!(self.instances[idx].visual, Visual::Effect { .. }) {
            // Perspective object (names from the plugin's own menus): 80 zoom; the effect: 81
            // panorama, 82 perspective, 83 sine wave, 96 sine offset (84 custom and 97 custom
            // offset, shaped by a table set with 91, aren't drawn); 85 number of waves, 86
            // offset; 87 / 88 horizontal / vertical; 89 / 90 magnify the left-top / right-bottom
            // side; 94 / 95 resampling (smoothing) on / off.
            let value = matches!(a.num, 80 | 85 | 86).then(|| self.eval_param(a, 0, sel, cur).as_f64() as f32);
            let mut handled = true;
            if let Visual::Effect { params, .. } = &mut self.instances[idx].visual {
                match a.num {
                    80 => params.zoom = value.unwrap_or(params.zoom),
                    81..=83 => params.effect = (a.num - 81) as u8,
                    85 => params.waves = value.unwrap_or(params.waves),
                    86 => params.offset = value.unwrap_or(params.offset),
                    96 => params.effect = 3,
                    87 => params.vertical = false,
                    88 => params.vertical = true,
                    89 => params.reversed = true,
                    90 => params.reversed = false,
                    94 | 95 => {}
                    _ => handled = false,
                }
            }
            if !handled {
                self.note_unimplemented(format!("act {}/{}", self.ace_owner_label(a.object_type), a.num), ());
            }
            return;
        }
        if let ObjectKind::Extension(t) = kind {
            let ext_name = self.ace_owner_label(t);
            if ext_name.eq_ignore_ascii_case("ext:kccursor") && a.num == 104 {
                // Cursor object: use an Active object's image as the mouse pointer.
                let name = self.eval_param(a, 0, sel, cur).as_string();
                self.cursor_object = if name.is_empty() { None } else { Some(name) };
                return;
            }
        }
        if let ObjectKind::Extension(_) = kind {
            let label = self.ace_owner_label(a.object_type);
            // Select object: its other action (no parameters) has nothing to do here.
            if label.eq_ignore_ascii_case("ext:select") {
                return;
            }
            // Crasher: "crashes" the game on purpose (a scare); it closes.
            if label.eq_ignore_ascii_case("ext:crasher") && a.num == 80 {
                self.finished = true;
                return;
            }
            if label.eq_ignore_ascii_case("ext:platform") && self.pmo_action(a, sel, cur) {
                return;
            }
            if label.eq_ignore_ascii_case("ext:layer") && self.layer_action(a, sel, cur) {
                return;
            }
            // Mouse object: moving the real pointer (80 / 81) isn't done.
            if label.eq_ignore_ascii_case("ext:kcmouse") && matches!(a.num, 80 | 81) {
                return;
            }
            // Text Blitter: the text (80 set, 129 append); 99-104 transparency and vertical
            // text, 105-107 its text functions, 108-110 debug, 126-128 multiline: the text is
            // always drawn transparent, across and on several lines.
            if self.instances[idx].blit.is_some() {
                match a.num {
                    80 | 129 => {
                        let t = self.eval_param(a, 0, sel, cur).as_string();
                        let text = &mut self.instances[idx].text;
                        if a.num == 80 {
                            text.clear();
                        }
                        text.push_str(&t);
                        return;
                    }
                    81..=83 => {
                        let v = self.eval_param(a, 0, sel, cur).as_f64();
                        let (x, y) = (self.instances[idx].x, self.instances[idx].y);
                        let (x, y) = match a.num {
                            81 => (v, self.eval_param(a, 1, sel, cur).as_f64()),
                            82 => (v, y),
                            _ => (x, v),
                        };
                        self.instances[idx].set_position(x, y);
                        return;
                    }
                    87 => {
                        let map = self.eval_param(a, 0, sel, cur).as_string();
                        std::sync::Arc::make_mut(self.instances[idx].blit.as_mut().expect("checked")).set_map(&map);
                        return;
                    }
                    99 | 103 | 105..=110 | 126 => return,
                    n => {
                        let arg = |i: usize| if a.params.len() > i { self.eval_param(a, i, sel, cur).as_f64() } else { 0.0 };
                        let (v, v2) = (arg(0), arg(1));
                        let inst = &mut self.instances[idx];
                        let font = std::sync::Arc::make_mut(inst.blit.as_mut().expect("checked"));
                        if font.action(n, v, v2) {
                            inst.visual = Visual::Placeholder { w: font.w, h: font.h };
                            return;
                        }
                    }
                }
            }
            if (a.num == 104 || a.num == 108) && self.instances[idx].widget.as_ref().is_some_and(|w| w.kind == super::widgets::WidgetKind::Edit) {
                if a.num == 104 {
                    if let Some(Param::Position(p)) = a.params.first().map(|p| &p.value) {
                        if let Some((x, y, _, _)) = self.resolve_position(p, sel, cur) {
                            self.instances[idx].set_position(x, y);
                        }
                    }
                } else {
                    let w = self.eval_param(a, 0, sel, cur).as_f64().max(1.0) as f32;
                    if let Some(widget) = self.instances[idx].widget.as_mut() {
                        widget.w = w;
                    }
                }
                return;
            }
            if a.num >= 80 && self.instances[idx].widget.is_some() {
                let (args, _) = self.ext_args(a, sel, cur);
                let files = &self.files;
                let w = self.instances[idx].widget.as_mut().expect("checked");
                let handled = w.action((a.num - 80) as usize, &args, files);
                let shown = w.visible;
                self.instances[idx].visible = shown;
                if !handled {
                    self.note_unimplemented(format!("act {}/{}", self.ace_owner_label(a.object_type), a.num), ());
                }
                return;
            }
            if a.num >= 80 {
                let (args, _) = self.ext_args(a, sel, cur);
                // Extensions keep their own data, so the log shows what they were given.
                if self.event_log.is_some() && !args.is_empty() {
                    let shown: Vec<String> = args.iter().map(|v| if v.is_str() { format!("{:?}", v.to_string()) } else { v.to_string() }).collect();
                    self.elog(format!("      with ({})", shown.join(", ")));
                }
                let oi = self.instances[idx].oi;
                let handled = match self.exts.get_mut(&oi) {
                    Some(e) => e.action((a.num - 80) as usize, &args, &self.files),
                    None => false,
                };
                if !handled {
                    self.note_unimplemented(
                        format!("act {}/{}", self.ace_owner_label(a.object_type), a.num),
                        (),
                    );
                }
                return;
            }
        }
        match (kind, a.num) {
            (_, 1) => {
                if let Some(Param::Position(p)) = a.params.first().map(|p| &p.value) {
                    if let Some((x, y, _, _)) = self.resolve_position(p, sel, cur) {
                        self.instances[idx].set_position(x, y);
                    }
                }
            }
            (_, 2) => {
                let x = self.eval_param(a, 0, sel, cur).as_f64();
                let y = self.instances[idx].y;
                self.instances[idx].set_position(x, y);
            }
            (_, 3) => {
                let y = self.eval_param(a, 0, sel, cur).as_f64();
                let x = self.instances[idx].x;
                self.instances[idx].set_position(x, y);
            }
            (_, 4) => {
                // "Stop" in a collision event moves the object back out of the obstacle
                // (only relevant if it moved this tick).
                let inst = &self.instances[idx];
                let moved = (inst.x, inst.y) != inst.movement.prev;
                if moved && self.obstacle_hit(idx, true).is_some() {
                    let (px, py) = self.instances[idx].movement.prev;
                    let inst = &mut self.instances[idx];
                    inst.x = px;
                    inst.y = py;
                    inst.movement.vx = 0.0;
                }
                let m = &mut self.instances[idx].movement;
                m.stopped = true;
                if m.speed > 0.0 {
                    m.resume_speed = Some(m.speed);
                }
                m.speed = 0.0;
            }
            // "Start" resumes at the speed the object had before it was stopped (or its
            // movement's own speed, if it never moved): a ball stopped at the start of the
            // frame and started later must not stay at speed 0.
            (_, 5) => {
                let own = self.game.object(self.instances[idx].oi).and_then(|o| match &o.props {
                    ObjectProperties::Common(c) => c.movements.get(self.instances[idx].movement.index).map(|m| super::instance::initial_speed(&m.kind)),
                    _ => None,
                });
                let m = &mut self.instances[idx].movement;
                m.stopped = false;
                if m.speed == 0.0 {
                    m.speed = m.resume_speed.take().or(own).unwrap_or(0.0);
                }
            }
            (_, 6) => self.instances[idx].movement.speed = self.eval_param(a, 0, sel, cur).as_f64(),
            (_, 7) => self.instances[idx].movement.max_speed = Some(self.eval_param(a, 0, sel, cur).as_f64()),
            (_, 8) => {
                // Wrap around the play area.
                let (fw, fh) = (self.frame().width as f64, self.frame().height as f64);
                let inst = &mut self.instances[idx];
                if fw > 0.0 {
                    inst.x = inst.x.rem_euclid(fw);
                }
                if fh > 0.0 {
                    inst.y = inst.y.rem_euclid(fh);
                }
            }
            (_, 9) | (_, 10) => {
                let inst = &mut self.instances[idx];
                inst.anim.dir = (inst.direction() + 16) % 32;
                inst.anim.forced_dir = None;
                inst.movement.reversed = !inst.movement.reversed;
            }
            (_, 14) => {
                if let Some(Param::Position(p)) = a.params.first().map(|p| &p.value) {
                    if let Some((x, y, _, _)) = self.resolve_position(p, sel, cur) {
                        let inst = &mut self.instances[idx];
                        inst.anim.dir = angle_to_dir(x - inst.x, y - inst.y);
                    }
                }
            }
            (_, 15) => self.instances[idx].anim.stopped = true,
            (_, 16) => self.instances[idx].anim.stopped = false,
            (_, 17) => {
                let n = self.param_i(a, 0, sel, cur).max(0) as usize;
                self.instances[idx].force_anim(n);
            }
            (_, 18) => {
                let d = self.direction_param(a, 0, sel, cur);
                self.instances[idx].anim.forced_dir = Some(d);
            }
            (_, 19) => {
                self.instances[idx].movement.forced_speed =
                    Some(self.eval_param(a, 0, sel, cur).as_f64())
            }
            (_, 20) => {
                let inst = &mut self.instances[idx];
                inst.anim.forced_anim = None;
                inst.restart_anim();
            }
            (_, 21) => self.instances[idx].anim.forced_dir = None,
            (_, 22) => self.instances[idx].movement.forced_speed = None,
            (_, 23) => {
                let d = self.direction_param(a, 0, sel, cur);
                self.instances[idx].anim.dir = d;
            }
            (_, 24) => self.instances[idx].destroyed = true,
            // Only one game uses 25: on a shot leaving the play area (with the playfield
            // condition, -10), where removing it is what the event is for. Inferred, so
            // treated like destroy.
            (_, 25) => self.instances[idx].destroyed = true,
            // Set an alterable value by a computed index (selector 1 = value).
            (_, 0) if a.params.len() >= 3 => {
                let i = self.param_i(a, 1, sel, cur).max(0) as usize;
                let v = self.eval_param(a, 2, sel, cur);
                self.instances[idx].set_value(i, v);
            }
            (_, 26) => {
                self.instances[idx].visible = false;
                self.instances[idx].flash = None;
            }
            (_, 27) => {
                self.instances[idx].visible = true;
                self.instances[idx].flash = None;
            }
            // Flash: show / hide the object in turn, every N ms, until shown or hidden.
            (_, 28) => {
                let ms = self.eval_param(a, 0, sel, cur).as_f64().max(1.0);
                self.instances[idx].flash = Some((ms, 0.0));
            }
            (_, 29) | (_, 30) => {
                if let Some(Param::Shoot {
                    position,
                    object_info,
                    speed,
                    ..
                }) = a.params.first().map(|p| &p.value)
                {
                    if let Some((x, y, layer, dir)) = self.resolve_position(position, sel, cur) {
                        let mut d = dir.unwrap_or(self.instances[idx].direction());
                        if a.num == 30 {
                            if let Some(Param::Position(t)) = a.params.get(1).map(|p| &p.value) {
                                if let Some((tx, ty, _, _)) = self.resolve_position(t, sel, cur) {
                                    d = angle_to_dir(tx - x, ty - y);
                                }
                            }
                        }
                        if let Some(n) = self.create_instance(*object_info, x, y, layer) {
                            let b = &mut self.instances[n];
                            b.anim.dir = d;
                            b.movement.speed = *speed as f64;
                            b.movement.stopped = false;
                            b.movement.index = usize::MAX; // shot objects use a straight bullet path
                            self.bullets.insert(b.id);
                            sel.insert(*object_info, vec![n]);
                        }
                    }
                }
            }
            (_, 31) | (_, 32) | (_, 33) => {
                let i = self.param_index(a, 0, sel, cur);
                let v = self.eval_param(a, 1, sel, cur);
                let inst = &mut self.instances[idx];
                let nv = match a.num {
                    31 => v,
                    32 => inst.value(i).add(&v),
                    _ => inst.value(i).arith(4, &v),
                };
                inst.set_value(i, nv);
            }
            (_, 35) | (_, 36) | (_, 37) => {
                let bit = self.param_i(a, 0, sel, cur) & 31;
                let f = &mut self.instances[idx].flags;
                match a.num {
                    35 => *f |= 1 << bit,
                    36 => *f &= !(1 << bit),
                    _ => *f ^= 1 << bit,
                }
            }
            (_, 38) => {
                // Set ink effect: (effect, parameter).
                if let Some(Param::TwoShorts(effect, param)) = a.params.first().map(|p| &p.value) {
                    let inst = &mut self.instances[idx];
                    inst.ink_effect = *effect as u16;
                    if *effect == 1 {
                        let t = (*param).clamp(0, 128) as u32;
                        inst.tint[3] = (255 * (128 - t) / 128) as u8;
                    }
                }
            }
            (_, 39) => {
                let t = self.eval_param(a, 0, sel, cur).as_f64().clamp(0.0, 128.0);
                self.instances[idx].tint[3] = (255.0 * (128.0 - t) / 128.0) as u8;
            }
            (_, 40) => {
                let f = self.param_i(a, 0, sel, cur).max(0) as usize;
                self.instances[idx].anim.forced_frame = Some(f);
            }
            (_, 41) => self.instances[idx].anim.forced_frame = None,
            (_, 42) => self.instances[idx].movement.acceleration = Some(self.eval_param(a, 0, sel, cur).as_f64()),
            (_, 43) => self.instances[idx].movement.deceleration = Some(self.eval_param(a, 0, sel, cur).as_f64()),
            (_, 44) => self.instances[idx].movement.rotation_speed = Some(self.eval_param(a, 0, sel, cur).as_f64()),
            (_, 47) => self.instances[idx].movement.gravity = Some(self.eval_param(a, 0, sel, cur).as_f64()),
            // Path: carry on from a named node (46), or go to it and carry on from there (48).
            (_, 46) | (_, 48) => {
                let name = self.eval_param(a, 0, sel, cur).as_string();
                let inst = &self.instances[idx];
                let Some(obj) = self.game.object(inst.oi) else { return };
                let Some(node) = super::instance::path_node(obj, inst.movement.index, &name) else { return };
                let offset = match &obj.props {
                    ObjectProperties::Common(c) => match c.movements.get(inst.movement.index).map(|m| &m.kind) {
                        Some(MovementKind::Path { steps, .. }) => {
                            steps[..node].iter().fold((0.0, 0.0), |(x, y), s| (x + s.dx as f64, y + s.dy as f64))
                        }
                        _ => return,
                    },
                    _ => return,
                };
                let inst = &mut self.instances[idx];
                if a.num == 48 {
                    inst.x = inst.movement.start.0 + offset.0;
                    inst.y = inst.movement.start.1 + offset.1;
                }
                let m = &mut inst.movement;
                (m.step, m.step_progress, m.pause_ticks, m.path_finished) = (node, 0.0, 0, false);
            }
            // Set the directions an eight-direction movement may take.
            (_, 45) => {
                let mask = match a.params.first().map(|p| &p.value) {
                    Some(Param::Int(m)) => *m as u32,
                    _ => self.eval_param(a, 0, sel, cur).as_i32() as u32,
                };
                self.instances[idx].movement.allowed_dirs = Some(mask);
            }
            (_, 49) => {
                let i = self.param_index(a, 0, sel, cur);
                let v = self.eval_param(a, 1, sel, cur).as_string();
                self.instances[idx].set_string(i, v);
            }
            (_, 57) => {
                self.next_z += 1;
                self.instances[idx].z = self.next_z;
            }
            // Move in front of / behind another object.
            (_, 59) | (_, 60) => {
                let Some(other) = Self::param_object(a, 0) else { return };
                let Some(&t) = self.candidates(other, sel).first() else { return };
                if t == idx {
                    return;
                }
                let tz = self.instances[t].z;
                // Open a gap next to the target and put the object in it.
                let (new_z, from) = if a.num == 59 { (tz + 1, tz + 1) } else { (tz, tz) };
                for (k, inst) in self.instances.iter_mut().enumerate() {
                    if k != idx && inst.z >= from {
                        inst.z += 1;
                    }
                }
                self.instances[idx].z = new_z;
                self.next_z = self.next_z.max(self.instances.iter().map(|i| i.z).max().unwrap_or(0));
            }
            // Spread value: alterable value N of the selected objects = start, start + 1, ...
            (_, 34) => {
                let i = self.param_index(a, 0, sel, cur);
                let start = self.eval_param(a, 1, sel, cur).as_i32();
                let order = self.candidates(a.object_info, sel);
                let k = order.iter().position(|&j| j == idx).unwrap_or(0) as i32;
                self.instances[idx].set_value(i, Value::Int(start + k));
            }
            (_, 58) => {
                self.min_z -= 1;
                self.instances[idx].z = self.min_z;
            }
            // "Add to debugger": nothing to do.
            (_, 62) => {}
            (_, 61) => {
                let l = (self.param_i(a, 0, sel, cur) - 1).max(0) as usize;
                let max = self.frame().layers.len().saturating_sub(1);
                self.instances[idx].layer = l.min(max);
            }
            // Set effect by name: Fusion's built-in effects, and a few common shader files
            // (.fx) drawn natively (mirror, glitch, waving flag); other shaders aren't run.
            // Older games use 63 without parameters (on an enemy whose health ran out);
            // what it did there is unknown, so it does nothing, as before set-effect support.
            (_, 63) if a.params.is_empty() => {}
            (_, 63) => {
                let name = self.eval_param(a, 0, sel, cur).as_string();
                let effect = super::instance::effect_by_name(&name);
                match effect {
                    Some(e) => self.instances[idx].ink_effect = e,
                    None => self.note_unimplemented(format!("effect {name}"), ()),
                }
            }
            // Replace colour (from, to): recolours the object's images where they're drawn.
            (ObjectKind::Active, 84) => {
                let col = |k: usize| match a.params.get(k).map(|p| &p.value) {
                    Some(Param::Colour(c)) => Some([c[0], c[1], c[2]]),
                    _ => None,
                };
                if let (Some(from), Some(to)) = (col(0), col(1)) {
                    let r = &mut self.instances[idx].recolor;
                    if from != to && r.last() != Some(&(from, to)) {
                        r.retain(|(f, _)| *f != from);
                        r.push((from, to));
                    }
                }
            }
            // Shader parameters (only for .fx effects): kept, so games can read them back.
            (_, 64) => {
                let name = self.eval_param(a, 0, sel, cur).as_string();
                let v = self.eval_param(a, 1, sel, cur);
                let p = &mut self.instances[idx].shader_params;
                match p.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                    Some(e) => e.1 = v,
                    None => p.push((name, v)),
                }
            }
            (_, 11) | (_, 12) | (_, 13) => {
                let count =
                    self.game
                        .object(self.instances[idx].oi)
                        .map_or(0, |o| match &o.props {
                            crate::ctf_loader::ObjectProperties::Common(c) => c.movements.len(),
                            _ => 0,
                        });
                if count > 0 {
                    let m = &mut self.instances[idx].movement;
                    let target = match a.num {
                        11 => (m.index + 1).min(count - 1),
                        12 => m.index.saturating_sub(1),
                        _ => (self.param_i(a, 0, sel, cur).max(0) as usize).min(count - 1),
                    };
                    let m = &mut self.instances[idx].movement;
                    if target != m.index {
                        m.index = target;
                        m.step = 0;
                        m.step_progress = 0.0;
                        m.path_finished = false;
                        m.reversed = false;
                        // The new movement has its own.
                        (m.acceleration, m.deceleration, m.rotation_speed, m.gravity) = (None, None, None, None);
                    }
                }
            }
            (_, 50) => {
                let face = self.eval_param(a, 0, sel, cur).as_string();
                self.instances[idx].font_face = (!face.trim().is_empty()).then_some(face);
            }
            (_, 51) => {
                self.instances[idx].font_size =
                    Some(self.eval_param(a, 0, sel, cur).as_f64().abs().max(1.0) as f32)
            }
            (_, 56) => {
                if let Some(c) =
                    Self::param_colour(a, 0).or_else(|| Some(self.colour_value(a, 0, sel, cur)))
                {
                    self.instances[idx].text_color = Some(c);
                }
            }
            (_, 65) => {
                let v = self.eval_param(a, 0, sel, cur).as_f64().clamp(0.0, 255.0);
                self.instances[idx].tint[3] = 255 - v as u8;
            }
            (_, 66) => {
                let v = self.eval_param(a, 0, sel, cur).as_i32();
                let t = &mut self.instances[idx].tint;
                t[0] = (v & 255) as u8;
                t[1] = ((v >> 8) & 255) as u8;
                t[2] = ((v >> 16) & 255) as u8;
            }
            (ObjectKind::Active, 85) => {
                let v = self.eval_param(a, 0, sel, cur).as_f64();
                let inst = &mut self.instances[idx];
                inst.scale_x = v;
                inst.scale_y = v;
            }
            (ObjectKind::Active, 86) => {
                self.instances[idx].scale_x = self.eval_param(a, 0, sel, cur).as_f64()
            }
            (ObjectKind::Active, 87) => {
                self.instances[idx].scale_y = self.eval_param(a, 0, sel, cur).as_f64()
            }
            (ObjectKind::Active, 88) => {
                self.instances[idx].angle =
                    self.eval_param(a, 0, sel, cur).as_f64().rem_euclid(360.0)
            }
            (ObjectKind::Active, 81) => {
                self.next_z += 1;
                self.instances[idx].z = self.next_z;
            }
            (ObjectKind::Active, 82) => {
                self.min_z -= 1;
                self.instances[idx].z = self.min_z;
            }
            (ObjectKind::Active, 80) | (ObjectKind::Active, 83) => {
                let obstacle = self.param_i(a, 0, sel, cur).max(0) as u16;
                self.paste_into_background(idx, obstacle);
            }
            (ObjectKind::Counter, 85) | (ObjectKind::Counter, 86) | (ObjectKind::Text, 83) => {
                let c =
                    Self::param_colour(a, 0).unwrap_or_else(|| self.colour_value(a, 0, sel, cur));
                self.instances[idx].text_color = Some(c);
            }
            (ObjectKind::Counter, n @ 80..=84) => {
                let v = self.eval_param(a, 0, sel, cur);
                let inst = &mut self.instances[idx];
                match n {
                    80 => inst.set_counter(v),
                    81 => inst.set_counter(inst.counter.add(&v)),
                    82 => inst.set_counter(inst.counter.arith(4, &v)),
                    83 => {
                        inst.counter_min = v.as_f64();
                        inst.set_counter(inst.counter.clone());
                    }
                    _ => {
                        inst.counter_max = v.as_f64();
                        inst.set_counter(inst.counter.clone());
                    }
                }
            }
            (ObjectKind::Text, 80) => self.instances[idx].text.clear(),
            // Display paragraph N (the paragraph parameter, as 1.5 data stores it).
            (ObjectKind::Text, 84) => {
                let n = self.param_index(a, 0, sel, cur);
                self.show_paragraph(idx, n);
            }
            // Display the text at a position, showing paragraph N.
            (ObjectKind::Text, 81) => {
                if let Some(Param::Position(p)) = a.params.first().map(|p| &p.value) {
                    if let Some((x, y, _, _)) = self.resolve_position(p, sel, cur) {
                        self.instances[idx].set_position(x, y);
                    }
                }
                let n = self.param_index(a, 1, sel, cur);
                self.instances[idx].visible = true;
                self.show_paragraph(idx, n);
            }
            // Previous / next paragraph.
            (ObjectKind::Text, 85) => {
                let n = self.instances[idx].paragraph.saturating_sub(1);
                self.show_paragraph(idx, n);
            }
            (ObjectKind::Text, 86) => {
                let n = self.instances[idx].paragraph + 1;
                self.show_paragraph(idx, n);
            }
            // Bold, italic, underline.
            (_, n @ 52..=54) => {
                let on = self.eval_param(a, 0, sel, cur).as_i32() != 0;
                self.instances[idx].font_style[(n - 52) as usize] = Some(on);
            }
            (ObjectKind::Text, 88) => {
                self.instances[idx].text = self.eval_param(a, 0, sel, cur).as_string()
            }
            (ObjectKind::Text, 87) => {
                let i = self.param_index(a, 0, sel, cur);
                self.instances[idx].text = self.instances[idx].string(i);
            }
            (_, n) => {
                let _ = oi;
                self.note_unimplemented(
                    format!("act {}/{}", self.ace_owner_label(a.object_type), n),
                    (),
                );
            }
        }
    }

    /// Show paragraph `n` of a text object (if it has that many).
    fn show_paragraph(&mut self, idx: usize, n: usize) {
        if let Some(ObjectProperties::Common(c)) = self.game.object(self.instances[idx].oi).map(|o| &o.props) {
            if let Some(p) = c.text.as_ref().and_then(|t| t.paragraphs.get(n)) {
                self.instances[idx].text = p.text.clone();
                self.instances[idx].paragraph = n;
            }
        }
    }

    /// Touch extensions on a computer: the mouse is touch number 0 (pressed = a new touch,
    /// held = touching, released = the touch ended).
    fn touch_condition(&mut self, c: &Ace, sel: &mut Sel, input: &Input, neg: bool) -> bool {
        let (mx, my) = input.mouse;
        let held = input.down.contains(&1);
        let first = |rt: &Self, sel: &Sel| rt.param_i(c, 0, sel, None) == 0;
        let on_object = |rt: &mut Self, sel: &mut Sel, i: usize, active: bool| {
            let Some(target) = Self::param_object(c, i) else { return false };
            if !active {
                return neg;
            }
            rt.filter(target, sel, neg, |rt, _, k| rt.instances[k].visible && rt.point_in(k, mx, my))
        };
        let r = match c.num {
            // Touch N is new (81), moved (85), or ended (82).
            -81 => (input.clicked[0] || input.double_clicked[0]) && first(self, sel),
            -85 => held && self.mouse_moved && first(self, sel),
            -82 => self.mouse_released && first(self, sel),
            // A new touch.
            -83 => input.clicked[0] || input.double_clicked[0],
            // Any touch ended.
            -84 => self.mouse_released,
            // Touch N is active.
            -86 => held && first(self, sel),
            // A new touch on an object.
            -87 => return on_object(self, sel, 0, input.clicked[0] || input.double_clicked[0]),
            // Touch N is on an object.
            -88 => {
                let active = held && first(self, sel);
                return on_object(self, sel, 1, active);
            }
            n => {
                self.note_unimplemented(format!("cond {}/{}", self.ace_owner_label(c.object_type), n), ());
                false
            }
        };
        r != neg
    }

    /// Direction parameter: a 32-bit mask (code 29) or an expression giving 0..31.
    fn direction_param(&self, a: &Ace, i: usize, sel: &Sel, cur: Option<(u16, usize)>) -> usize {
        match a.params.get(i).map(|p| &p.value) {
            Some(Param::Int(mask)) => dir_from_mask(*mask as u32, self.random(32)),
            _ => self.eval_param(a, i, sel, cur).as_i32().rem_euclid(32) as usize,
        }
    }

    /// Resolve a position parameter to (x, y, layer, direction).
    /// A position's chosen direction. It is stored as a 32-bit mask with one bit per
    /// direction (bit 0 right, 8 up, 16 left, 24 down); several bits pick one at random.
    fn position_direction(&self, p: &Position) -> Option<usize> {
        let mask = p.direction as u32;
        match mask.count_ones() {
            0 => None,
            1 => Some(mask.trailing_zeros() as usize),
            _ => Some(dir_from_mask(mask, self.random(32))),
        }
    }

    pub(super) fn resolve_position(
        &self,
        p: &Position,
        sel: &Sel,
        cur: Option<(u16, usize)>,
    ) -> Option<(f64, f64, usize, Option<usize>)> {
        let max_layer = self.frame().layers.len().saturating_sub(1);
        if p.parent_object_info == 0xFFFF || p.parent_type == 0 {
            let layer = if p.layer < 0 {
                0
            } else {
                (p.layer as usize).min(max_layer)
            };
            let dir = if p.flags & position_flags::DEFAULT_DIRECTION == 0 {
                self.position_direction(p)
            } else {
                None
            };
            return Some((p.x as f64, p.y as f64, layer, dir));
        }
        let parent = self.pick(p.parent_object_info, sel, cur)?;
        let pi = &self.instances[parent];
        let (mut dx, mut dy) = (p.x as f64, p.y as f64);
        if p.flags & position_flags::DIRECTION != 0 {
            let a = dir_to_angle(pi.direction());
            let (s, c) = a.sin_cos();
            (dx, dy) = (dx * c + dy * s, -dx * s + dy * c);
        }
        let (mut ox, mut oy) = (pi.x, pi.y);
        if p.flags & position_flags::ACTION_POINT != 0 {
            if let Some(obj) = self.game.object(pi.oi) {
                if let Some(e) = pi.current_image(obj).and_then(|h| self.game.images.get(h)) {
                    ox += (e.action_point.0 - e.hotspot.0) as f64;
                    oy += (e.action_point.1 - e.hotspot.1) as f64;
                }
            }
        }
        // Relative to an object: Fusion uses the parent's layer, not the parameter's.
        let layer = pi.layer.min(max_layer);
        // Direction: the parent's ("initial direction"), the object's default, or the one
        // chosen in the parameter.
        let dir = if p.flags & position_flags::INITIAL_DIRECTION != 0 {
            Some(pi.direction())
        } else if p.flags & position_flags::DEFAULT_DIRECTION == 0 {
            self.position_direction(p)
        } else {
            None
        };
        Some((ox + dx, oy + dy, layer, dir))
    }
}

/// Player-object conditions, actions and expressions keep the player number (0-3) in
/// their object field.
pub(super) fn player_index(object_info: u16) -> usize {
    if object_info < 4 {
        object_info as usize
    } else {
        0
    }
}

/// Which pass runs an event. Fusion runs events that start with a triggered condition
/// when the trigger happens, before the main pass through the event list:
/// "start of frame" when the frame begins, and input conditions ("upon pressing a key",
/// "user clicks", "user clicks on an object") when the input arrives.
fn trigger_kind(group: &EventGroup) -> Trigger {
    match group.conditions.first() {
        Some(c) if c.negated() => Trigger::None,
        Some(c) if c.object_type == MOUSE && matches!(c.num, -1 | -5 | -6 | -7 | -9) => Trigger::Input,
        Some(c) if c.object_type == GAME && c.num == -1 => Trigger::StartOfFrame,
        // "Animation N is over" fires when the animation ends, before the main pass.
        Some(c) if c.object_type >= 0 && c.num == -2 => Trigger::AnimationEnd,
        _ => Trigger::None,
    }
}

/// See `Runtime::loop_events_index`.
#[derive(Debug, Default)]
pub(crate) struct LoopIndex {
    by_name: HashMap<String, Vec<usize>>,
    dynamic: Vec<usize>,
    /// Per event: the ids of the groups it is inside.
    parents: Vec<Vec<u16>>,
    /// Per event: what the main pass needs to know about it.
    info: Vec<GroupInfo>,
    /// Per event: for a parent of child events, the index of the event closing its block.
    block_end: Vec<usize>,
}

/// Event flag of a child event (it runs only as part of its parent).
const CHILD_EVENT: u16 = 0x8000;

#[derive(Debug, Clone, Copy)]
enum GroupInfo {
    /// A group's start (`end`: the index of its end).
    Header { id: Option<u16>, end: usize },
    End,
    Event { end_of_frame: bool, trigger: Trigger, on_loop: bool, child: bool },
}

/// See [`trigger_kind`]. `None` = the main pass.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Trigger {
    #[default]
    None,
    StartOfFrame,
    Input,
    AnimationEnd,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rotated_square(angle_deg: f64) -> CollisionShape {
        let (s, c) = angle_deg.to_radians().sin_cos();
        CollisionShape {
            x: -100.0,
            y: -100.0,
            w: 200.0,
            h: 200.0,
            local: Some(LocalShape {
                x: 0.0,
                y: 0.0,
                hot: (0.0, 0.0),
                scale: (1.0, 1.0),
                sin: s,
                cos: c,
                size: (10.0, 4.0),
                mask: None,
            }),
        }
    }

    #[test]
    fn unrotated_shape_covers_its_rectangle() {
        let s = rotated_square(0.0);
        assert!(s.contains(9.5, 3.5));
        assert!(!s.contains(10.5, 1.0));
        assert!(!s.contains(1.0, -0.5));
    }

    #[test]
    fn rotation_is_counter_clockwise_on_screen() {
        // A 10x4 bar pointing right, rotated 90 degrees, points up (negative y).
        let s = rotated_square(90.0);
        assert!(s.contains(1.0, -8.0));
        assert!(!s.contains(8.0, 1.0));
    }

    #[test]
    fn scaling_grows_the_shape() {
        let mut s = rotated_square(0.0);
        if let Some(l) = &mut s.local {
            l.scale = (2.0, 2.0);
        }
        assert!(s.contains(19.0, 7.0));
        assert!(!s.contains(21.0, 1.0));
    }
}

/// KLIKCORE_TRACE=<event number>, read once (environment lookups are slow on Windows).
fn trace_event() -> Option<usize> {
    static T: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("KLIKCORE_TRACE").ok().and_then(|v| v.parse().ok()))
}

