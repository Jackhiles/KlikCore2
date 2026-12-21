//! The launcher's drawing kit (smooth rounded shapes, artwork, shadows, icons), small
//! animations, momentum scrolling, and the focus that keyboard and controller move between
//! everything that can be clicked.

use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

/// The area pages are drawn in, inside the window: its left edge and the strip under it
/// (the sidebar, or the bar at the bottom on narrow screens). `sw`, `sh` and `mouse` are
/// relative to it, so pages needn't know.
static INSET_LEFT: AtomicU32 = AtomicU32::new(0);
static INSET_BOTTOM: AtomicU32 = AtomicU32::new(0);

pub(super) fn set_inset(left: f32, bottom: f32) {
    INSET_LEFT.store(left.to_bits(), Ordering::Relaxed);
    INSET_BOTTOM.store(bottom.to_bits(), Ordering::Relaxed);
}

pub(super) fn inset() -> (f32, f32) {
    (f32::from_bits(INSET_LEFT.load(Ordering::Relaxed)), f32::from_bits(INSET_BOTTOM.load(Ordering::Relaxed)))
}

/// Draw relative to the current inset, in interface units.
pub(super) fn set_ui_camera() {
    let (w, h) = (screen_width() / ui_scale(), screen_height() / ui_scale());
    let left = inset().0;
    set_camera(&Camera2D { target: vec2(w / 2.0 - left, h / 2.0), zoom: vec2(2.0 / w, 2.0 / h), ..Default::default() });
}

pub(super) fn alpha(c: Color, a: f32) -> Color {
    Color::new(c.r, c.g, c.b, c.a * a)
}

/// Text on the accent colour.
pub(super) const ON_ACCENT: Color = Color::new(0.03, 0.09, 0.08, 1.0);

/// The outline of a rounded rectangle grown by `grow`: always the same number of points
/// for the same `steps`.
fn outline(r: Rect, radius: f32, grow: f32, steps: usize) -> Vec<Vec2> {
    let (x, y, w, h) = (r.x - grow, r.y - grow, (r.w + 2.0 * grow).max(0.0), (r.h + 2.0 * grow).max(0.0));
    let rad = (radius + grow).clamp(0.0, w.min(h) / 2.0);
    let mut v = Vec::with_capacity(4 * (steps + 1));
    for (k, (cx, cy)) in [(x + w - rad, y + rad), (x + w - rad, y + h - rad), (x + rad, y + h - rad), (x + rad, y + rad)].into_iter().enumerate() {
        for s in 0..=steps {
            let a = (k as f32 - 1.0 + s as f32 / steps as f32) * std::f32::consts::FRAC_PI_2;
            v.push(vec2(cx + rad * a.cos(), cy + rad * a.sin()));
        }
    }
    v
}

/// A convex shape and rings around it. `rings`: how far out, and how solid there (the
/// first is the filled part's edge). `colour` and `uv` give each point's.
fn rings(r: Rect, radius: f32, rings: &[(f32, f32)], texture: Option<&Texture2D>, colour: impl Fn(Vec2) -> Color, uv: impl Fn(Vec2) -> Vec2) {
    let steps = ((radius * 0.6) as usize).clamp(4, 12);
    let n = 4 * (steps + 1);
    let mut vertices = Vec::with_capacity(n * rings.len());
    let mut indices: Vec<u16> = Vec::with_capacity(3 * n * 2 * rings.len());
    for &(grow, solid) in rings {
        for p in outline(r, radius, grow, steps) {
            let q = uv(p);
            vertices.push(Vertex::new(p.x, p.y, 0.0, q.x, q.y, alpha(colour(p), solid)));
        }
    }
    for k in 1..n as u16 - 1 {
        indices.extend([0, k, k + 1]);
    }
    for ring in 0..rings.len() as u16 - 1 {
        let (a, b) = (ring * n as u16, (ring + 1) * n as u16);
        for k in 0..n as u16 {
            let m = (k + 1) % n as u16;
            indices.extend([a + k, b + k, b + m, a + k, b + m, a + m]);
        }
    }
    draw_mesh(&Mesh { vertices, indices, texture: texture.cloned() });
}

/// Half a pixel in and out: edges fade over one pixel.
fn soft_edge() -> [(f32, f32); 2] {
    let h = 0.5 / ui_scale();
    [(-h, 1.0), (h, 0.0)]
}

/// A filled rectangle with rounded corners.
pub(super) fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
    rings(Rect::new(x, y, w, h), r, &soft_edge(), None, |_| c, |_| Vec2::ZERO);
}

/// The same, from one colour at the top to another at the bottom.
pub(super) fn rgradient(r: Rect, radius: f32, top: Color, bottom: Color) {
    let c = |p: Vec2| {
        let t = ((p.y - r.y) / r.h.max(1.0)).clamp(0.0, 1.0);
        Color::new(top.r + (bottom.r - top.r) * t, top.g + (bottom.g - top.g) * t, top.b + (bottom.b - top.b) * t, top.a + (bottom.a - top.a) * t)
    };
    rings(r, radius, &soft_edge(), None, c, |_| Vec2::ZERO);
}

/// Left to right instead.
pub(super) fn rgradient_h(r: Rect, radius: f32, left: Color, right: Color) {
    let c = |p: Vec2| {
        let t = ((p.x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
        Color::new(left.r + (right.r - left.r) * t, left.g + (right.g - left.g) * t, left.b + (right.b - left.b) * t, left.a + (right.a - left.a) * t)
    };
    rings(r, radius, &soft_edge(), None, c, |_| Vec2::ZERO);
}

/// A soft shadow under a rounded rectangle.
pub(super) fn shadow(r: Rect, radius: f32, size: f32, strength: f32) {
    let s = if light() { strength * 0.45 } else { strength };
    let r = Rect::new(r.x, r.y + size * 0.3, r.w, r.h);
    rings(r, radius, &[(-size * 0.4, 1.0), (0.0, 0.62), (size * 0.4, 0.22), (size, 0.0)], None, |_| Color::new(0.0, 0.0, 0.0, s), |_| Vec2::ZERO);
}

/// A panel: the card colour with a faint lighter rim.
pub(super) fn panel(r: Rect, radius: f32) {
    rrect(r.x, r.y, r.w, r.h, radius, view::mix(CARD(), TEXT(), if light() { 0.07 } else { 0.05 }));
    rrect(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0, radius - 1.0, CARD());
}

/// An outline of `w` units around a rounded rectangle.
pub(super) fn ring(r: Rect, radius: f32, w: f32, c: Color) {
    let steps = ((radius * 0.6) as usize).clamp(4, 12);
    let h = 0.5 / ui_scale();
    let n = 4 * (steps + 1);
    let mut vertices = Vec::with_capacity(4 * n);
    let mut indices: Vec<u16> = Vec::new();
    for (grow, a) in [(-h, 0.0), (h, 1.0), (w - h, 1.0), (w + h, 0.0)] {
        for p in outline(r, radius, grow, steps) {
            vertices.push(Vertex::new(p.x, p.y, 0.0, 0.0, 0.0, alpha(c, a)));
        }
    }
    for k in 0..3 * n as u16 {
        let (row, i) = (k / n as u16, k % n as u16);
        let (a, b, m) = (row * n as u16, (row + 1) * n as u16, (i + 1) % n as u16);
        indices.extend([a + i, b + i, b + m, a + i, b + m, a + m]);
    }
    draw_mesh(&Mesh { vertices, indices, texture: None });
}

/// A picture filling a rounded rectangle, cropped to its shape around the centre.
pub(super) fn picture(t: &Texture2D, r: Rect, radius: f32, tint: Color) {
    let (tw, th) = (t.width().max(1.0), t.height().max(1.0));
    let k = (r.w / tw).max(r.h / th);
    let (uw, uh) = (r.w / (tw * k), r.h / (th * k));
    let uv = |p: Vec2| vec2(0.5 + ((p.x - r.x) / r.w - 0.5) * uw, 0.5 + ((p.y - r.y) / r.h - 0.5) * uh);
    rings(r, radius, &soft_edge(), Some(t), |_| tint, uv);
}

/// Icons, drawn with lines in a 20-unit box around (cx, cy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Icon {
    Home,
    Library,
    Activity,
    Devices,
    Steam,
    Settings,
    More,
    Plus,
    Search,
    Star,
    Back,
    Play,
    Grid,
    List,
    Update,
    Close,
}

pub(super) fn icon(i: Icon, cx: f32, cy: f32, c: Color) {
    let t = 1.8;
    let line = |x1: f32, y1: f32, x2: f32, y2: f32| {
        draw_line(cx + x1, cy + y1, cx + x2, cy + y2, t, c);
        draw_circle(cx + x1, cy + y1, t / 2.0, c);
        draw_circle(cx + x2, cy + y2, t / 2.0, c);
    };
    let path = |pts: &[(f32, f32)]| {
        for w in pts.windows(2) {
            line(w[0].0, w[0].1, w[1].0, w[1].1);
        }
    };
    let round = |x: f32, y: f32, w: f32, h: f32, r: f32| ring(Rect::new(cx + x + t / 2.0, cy + y + t / 2.0, w - t, h - t), r, t / 2.0, c);
    let circle = |x: f32, y: f32, r: f32| round(x - r, y - r, 2.0 * r, 2.0 * r, r);
    match i {
        Icon::Home => {
            path(&[(-9.0, -0.5), (0.0, -8.5), (9.0, -0.5)]);
            path(&[(-6.5, -2.0), (-6.5, 8.0), (6.5, 8.0), (6.5, -2.0)]);
            path(&[(-1.8, 8.0), (-1.8, 2.5), (1.8, 2.5), (1.8, 8.0)]);
        }
        Icon::Library | Icon::Grid => {
            for (x, y) in [(-8.5, -8.5), (1.2, -8.5), (-8.5, 1.2), (1.2, 1.2)] {
                round(x, y, 7.3, 7.3, 1.8);
            }
        }
        Icon::Activity => {
            path(&[(-9.0, 8.0), (9.0, 8.0)]);
            for (x, h) in [(-6.0, 6.0), (0.0, 14.0), (6.0, 10.0)] {
                draw_rectangle(cx + x - 1.6, cy + 5.0 - h, 3.2, h, c);
            }
        }
        Icon::Devices => {
            round(-9.5, -7.5, 15.0, 11.0, 2.0);
            path(&[(-6.0, 7.5), (1.0, 7.5)]);
            draw_rectangle(cx + 2.6, cy - 2.2, 8.0, 11.0, Color::new(0.0, 0.0, 0.0, 0.0));
            round(3.5, -1.5, 6.5, 10.0, 1.8);
        }
        Icon::Steam => {
            circle(0.0, 0.0, 9.0);
            circle(3.0, -2.5, 3.2);
            line(1.0, 0.0, -2.6, 3.4);
            draw_circle(cx - 3.4, cy + 4.0, 2.2, c);
        }
        Icon::Settings => {
            circle(0.0, 0.0, 6.2);
            circle(0.0, 0.0, 2.4);
            for k in 0..8 {
                let (s, co) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                draw_line(cx + co * 6.0, cy + s * 6.0, cx + co * 9.0, cy + s * 9.0, 3.0, c);
            }
        }
        Icon::More => {
            for x in [-6.5, 0.0, 6.5] {
                draw_circle(cx + x, cy, 2.0, c);
            }
        }
        Icon::Plus => {
            line(-6.5, 0.0, 6.5, 0.0);
            line(0.0, -6.5, 0.0, 6.5);
        }
        Icon::Search => {
            circle(-1.5, -1.5, 6.2);
            line(3.2, 3.2, 7.5, 7.5);
        }
        Icon::Star => view::draw_star(cx, cy + 0.5, 9.5, c),
        Icon::Back => {
            line(-7.0, 0.0, 7.0, 0.0);
            path(&[(-1.5, -6.0), (-7.5, 0.0), (-1.5, 6.0)]);
        }
        Icon::Play => {
            draw_triangle(vec2(cx - 4.5, cy - 7.5), vec2(cx - 4.5, cy + 7.5), vec2(cx + 8.0, cy), c);
        }
        Icon::List => {
            for y in [-6.0, 0.0, 6.0] {
                draw_circle(cx - 7.5, cy + y, 1.5, c);
                line(-3.0, y, 8.5, y);
            }
        }
        Icon::Update => {
            line(0.0, -8.0, 0.0, 3.0);
            path(&[(-4.5, -1.5), (0.0, 3.2), (4.5, -1.5)]);
            path(&[(-8.0, 4.0), (-8.0, 8.0), (8.0, 8.0), (8.0, 4.0)]);
        }
        Icon::Close => {
            line(-5.5, -5.5, 5.5, 5.5);
            line(-5.5, 5.5, 5.5, -5.5);
        }
    }
}

/// Where something clickable was drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Layer {
    /// On the page: moves when it scrolls.
    Page,
    /// The sidebar: reached sideways only.
    Side,
    /// A bar or button that stays put.
    Fixed,
    /// A menu or question over everything: only these can be chosen while there are any.
    Over,
}

/// Focus for keyboard and controller, animations and scrolling.
pub(super) struct Nav {
    /// Everything clickable drawn this frame, in window coordinates.
    spots: std::cell::RefCell<Vec<(Rect, Layer)>>,
    pub layer: std::cell::Cell<Layer>,
    pub focus: Option<(Rect, Layer)>,
    /// Focus shows (the last input was keys or a controller, not the mouse).
    pub on: bool,
    /// "Press" the focused spot this frame.
    pub activate: std::cell::Cell<bool>,
    /// Where focus starts on this page, if something asked for it.
    prefer: std::cell::Cell<Option<(Rect, Layer)>>,
    /// The next move, from the keys and the controller.
    pub step: Option<(f32, f32)>,
    last_mouse: Vec2,
    anims: std::cell::RefCell<HashMap<u64, (f32, u64)>>,
    frame: u64,
    pub velocity: f32,
    last_scroll: f32,
}

impl Default for Nav {
    fn default() -> Self {
        Self {
            spots: Default::default(),
            layer: std::cell::Cell::new(Layer::Page),
            focus: None,
            on: false,
            activate: Default::default(),
            prefer: Default::default(),
            step: None,
            last_mouse: Vec2::ZERO,
            anims: Default::default(),
            frame: 0,
            velocity: 0.0,
            last_scroll: 0.0,
        }
    }
}

fn close_to(a: Rect, b: Rect, d: f32) -> bool {
    (a.center() - b.center()).length() < d && (a.w - b.w).abs() < 24.0 && (a.h - b.h).abs() < 24.0
}

/// The spot to go to from `from` in direction (dx, dy): the nearest that way, favouring
/// those straight ahead.
pub(super) fn next_spot(from: Rect, (dx, dy): (f32, f32), spots: &[(Rect, Layer)]) -> Option<(Rect, Layer)> {
    let gap = |a0: f32, a1: f32, b0: f32, b1: f32| (b0 - a1).max(a0 - b1).max(0.0);
    let score = |r: &Rect| {
        let (ahead, aside, off) = if dx != 0.0 {
            let edge = if dx > 0.0 { r.x - (from.x + from.w) } else { from.x - (r.x + r.w) };
            let centre = (r.center().x - from.center().x) * dx;
            if centre < 4.0 || edge < -0.5 * from.w.min(r.w) {
                return None;
            }
            (edge.max(0.0), gap(from.y, from.y + from.h, r.y, r.y + r.h), (r.center().y - from.center().y).abs())
        } else {
            let edge = if dy > 0.0 { r.y - (from.y + from.h) } else { from.y - (r.y + r.h) };
            let centre = (r.center().y - from.center().y) * dy;
            if centre < 4.0 || edge < -0.5 * from.h.min(r.h) {
                return None;
            }
            (edge.max(0.0), gap(from.x, from.x + from.w, r.x, r.x + r.w), (r.center().x - from.center().x).abs())
        };
        Some(ahead + aside * 3.0 + off * 0.12)
    };
    spots.iter().filter_map(|s| score(&s.0).map(|k| (k, *s))).min_by(|a, b| a.0.total_cmp(&b.0)).map(|s| s.1)
}

/// Drawing see-through things leaves the window itself a little see-through, which some
/// window systems show. This makes every pixel solid again.
pub(super) fn solid_material() -> Option<Material> {
    use macroquad::miniquad::{BlendFactor, BlendState, Equation, PipelineParams};
    let vertex = "#version 100
attribute vec3 position;
uniform mat4 Model;
uniform mat4 Projection;
void main() { gl_Position = Projection * Model * vec4(position, 1); }";
    let fragment = "#version 100
void main() { gl_FragColor = vec4(1.0); }";
    let pipeline_params = PipelineParams {
        color_blend: Some(BlendState::new(Equation::Add, BlendFactor::Zero, BlendFactor::One)),
        alpha_blend: Some(BlendState::new(Equation::Add, BlendFactor::One, BlendFactor::Zero)),
        ..Default::default()
    };
    load_material(ShaderSource::Glsl { vertex, fragment }, MaterialParams { pipeline_params, ..Default::default() }).ok()
}

impl Launcher {
    /// A value moving smoothly to `target`, remembered under `key`.
    pub(super) fn anim(&self, key: impl std::hash::Hash, target: f32) -> f32 {
        use std::hash::Hasher;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        let mut m = self.nav.anims.borrow_mut();
        let e = m.entry(h.finish()).or_insert((target, 0));
        // Not drawn last frame: it starts where it should be.
        if e.1 + 1 < self.nav.frame {
            e.0 = target;
        } else if e.1 != self.nav.frame {
            e.0 += (target - e.0) * (1.0 - (-get_frame_time() * 16.0).exp());
            if (target - e.0).abs() < 0.002 {
                e.0 = target;
            }
        }
        e.1 = self.nav.frame;
        e.0
    }

    pub(super) fn hover(&self, r: Rect) -> bool {
        !self.block_input && !self.nav.on && !self.dragging && r.contains(mouse())
    }

    /// Note a clickable place; true if the focus is on it and it was "pressed".
    pub(super) fn spot(&self, r: Rect) -> bool {
        let layer = self.nav.layer.get();
        let left = inset().0;
        let abs = Rect::new(r.x + left, r.y, r.w, r.h);
        self.nav.spots.borrow_mut().push((abs, layer));
        if self.nav.activate.get() && self.nav.focus.is_some_and(|(f, l)| l == layer && close_to(f, abs, 6.0)) {
            self.nav.activate.set(false);
            return true;
        }
        false
    }

    /// The focus is on `r`.
    pub(super) fn focused(&self, r: Rect) -> bool {
        let left = inset().0;
        self.nav.on && self.nav.focus.is_some_and(|(f, _)| close_to(f, Rect::new(r.x + left, r.y, r.w, r.h), 6.0))
    }

    /// Where the focus starts on this page.
    pub(super) fn prefer_focus(&self, r: Rect) {
        let left = inset().0;
        self.nav.prefer.set(Some((Rect::new(r.x + left, r.y, r.w, r.h), self.nav.layer.get())));
    }

    /// Typing in some field: arrows and Enter belong to it.
    fn typing(&self) -> bool {
        self.focused_field.is_some() || self.addr_input.is_some() || self.collection_input.as_ref().is_some_and(|t| !t.is_empty())
    }

    /// Start of a frame: read the keys that move or press the focus, and scroll.
    pub(super) fn nav_begin(&mut self, modal: bool) {
        self.nav.frame += 1;
        self.nav.spots.borrow_mut().clear();
        self.nav.prefer.set(None);
        self.nav.layer.set(Layer::Page);
        if self.nav.frame % 600 == 0 {
            let f = self.nav.frame;
            self.nav.anims.borrow_mut().retain(|_, a| a.1 + 60 > f);
        }
        let m = Vec2::from(mouse_position());
        if (m - self.nav.last_mouse).length() > 3.0 || is_mouse_button_pressed(MouseButton::Left) {
            self.nav.on = false;
        }
        self.nav.last_mouse = m;
        let mut press = self.pad_a;
        if !self.typing() && !modal {
            for (k, d) in [(KeyCode::Left, (-1.0, 0.0)), (KeyCode::Right, (1.0, 0.0)), (KeyCode::Up, (0.0, -1.0)), (KeyCode::Down, (0.0, 1.0))] {
                if is_key_pressed(k) {
                    self.nav.step = Some(d);
                }
            }
            press |= is_key_pressed(KeyCode::Enter) || is_key_pressed(KeyCode::KpEnter);
        }
        if modal {
            self.nav.step = None;
            press = false;
        }
        if press && !self.nav.on {
            // The first press only shows where the focus is.
            self.nav.on = true;
            press = false;
        }
        self.nav.activate.set(press);

        // Momentum: the wheel pushes the page, and a flick keeps going.
        let dt = get_frame_time().min(0.05);
        if !self.block_input {
            let w = mouse_wheel().1;
            // One notch is 120 on Windows, 1 on Linux.
            let notches = if w.abs() >= 20.0 { w / 120.0 } else { w };
            self.nav.velocity -= notches * 1100.0;
        }
        if !self.dragging {
            self.scroll += self.nav.velocity * dt;
            self.nav.velocity *= (-dt * 10.0).exp();
            if self.nav.velocity.abs() < 4.0 {
                self.nav.velocity = 0.0;
            }
        }
        // The page moved under the focus.
        let moved = self.scroll - self.nav.last_scroll;
        if let Some((f, Layer::Page)) = &mut self.nav.focus {
            f.y -= moved;
        }
        self.nav.last_scroll = self.scroll;
    }

    /// End of a frame: move the focus and show it.
    pub(super) fn nav_end(&mut self) {
        // Pages keep the scroll position in range while drawing: follow that too.
        let moved = self.scroll - self.nav.last_scroll;
        if let Some((f, Layer::Page)) = &mut self.nav.focus {
            f.y -= moved;
        }
        self.nav.last_scroll = self.scroll;
        let spots: Vec<(Rect, Layer)> = {
            let all = self.nav.spots.borrow();
            let over = all.iter().any(|s| s.1 == Layer::Over);
            all.iter().filter(|s| !over || s.1 == Layer::Over).copied().collect()
        };
        // Still there? (Something a little further on is the same one, moved.)
        if let Some((f, l)) = self.nav.focus {
            self.nav.focus = spots.iter().filter(|s| s.1 == l && close_to(s.0, f, 90.0)).min_by(|a, b| (a.0.center() - f.center()).length().total_cmp(&(b.0.center() - f.center()).length())).copied();
        }
        let step = self.nav.step.take();
        if step.is_some() || self.nav.on {
            let was_on = std::mem::replace(&mut self.nav.on, true);
            let start = || {
                let wanted = self.nav.prefer.get().filter(|p| spots.iter().any(|s| s.1 == p.1 && close_to(s.0, p.0, 6.0)));
                wanted.or_else(|| spots.iter().find(|s| matches!(s.1, Layer::Page | Layer::Over)).or(spots.first()).copied())
            };
            self.nav.focus = match (self.nav.focus, step) {
                (None, _) => start(),
                (Some(f), Some(d)) if was_on => {
                    let near: Vec<(Rect, Layer)> = spots.iter().filter(|s| d.1 == 0.0 || (s.1 == Layer::Side) == (f.1 == Layer::Side)).copied().collect();
                    let next = next_spot(f.0, d, &near);
                    if next.is_none() && d.1 != 0.0 && f.1 == Layer::Page {
                        // Nothing further that way: read on.
                        self.nav.velocity = d.1 * 2600.0;
                        self.nav.focus = Some(f);
                        return self.draw_focus();
                    }
                    next.or(Some(f))
                }
                (f, _) => f,
            };
            if let (Some((f, Layer::Page)), Some(_)) = (self.nav.focus, step) {
                // Bring it into view.
                let (top, bottom) = (84.0, sh() - 60.0);
                let off = if f.y + f.h > bottom { f.y + f.h - bottom } else { 0.0 };
                let off = if f.y - off < top { f.y - top } else { off };
                // Reached with this push (the velocity falls by e every tenth of a second).
                self.nav.velocity = off * 10.0;
            }
        }
        self.draw_focus();
    }

    fn draw_focus(&self) {
        if let Some((f, _)) = self.nav.focus.filter(|_| self.nav.on) {
            let left = inset().0;
            let r = Rect::new(f.x - left - 3.0, f.y - 3.0, f.w + 6.0, f.h + 6.0);
            let pulse = 0.75 + 0.25 * (get_time() as f32 * 4.0).sin();
            ring(r, (f.h * 0.5).min(13.0), 2.5, alpha(ACCENT(), pulse));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_moves_to_what_is_straight_ahead() {
        let at = |x: f32, y: f32| (Rect::new(x, y, 100.0, 40.0), Layer::Page);
        // Two rows of three, and something far below.
        let spots = [at(0.0, 0.0), at(120.0, 0.0), at(240.0, 0.0), at(0.0, 60.0), at(120.0, 60.0), at(500.0, 300.0)];
        let go = |from: usize, d| next_spot(spots[from].0, d, &spots).map(|s| spots.iter().position(|q| *q == s).unwrap());
        assert_eq!(go(0, (1.0, 0.0)), Some(1));
        assert_eq!(go(1, (0.0, 1.0)), Some(4));
        assert_eq!(go(4, (0.0, -1.0)), Some(1));
        assert_eq!(go(2, (0.0, 1.0)), Some(4));
        assert_eq!(go(0, (-1.0, 0.0)), None);
        assert_eq!(go(0, (0.0, -1.0)), None);
    }

    #[test]
    fn outlines_have_the_same_number_of_points_at_any_size() {
        let r = Rect::new(10.0, 10.0, 80.0, 30.0);
        let (a, b) = (outline(r, 8.0, -1.0, 5), outline(r, 8.0, 12.0, 5));
        assert_eq!(a.len(), b.len());
        assert!(b.iter().all(|p| p.x >= -2.01 && p.x <= 102.01 && p.y >= -2.01 && p.y <= 52.01));
    }
}
