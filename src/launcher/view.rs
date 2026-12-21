//! The library: search, sorting and filters over a grid (or list) of games; the covers
//! shown everywhere; pop-up menus and toasts.

use super::ui::{alpha, icon, panel, picture, rgradient, shadow, Icon, Layer, ON_ACCENT};
pub(super) use super::ui::rrect;
use super::*;

/// What a pop-up menu entry does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuAction {
    AddGame,
    AddFolder,
    SteamGames,
    DataFolder,
    Devices,
    GetGames,
    ToSteam(usize),
    Shortcut(usize),
    Mods(usize),
    GameFolder(usize),
    RefreshArt(usize),
    Upscale(usize, super::upscale::Style),
    Theme,
    Sort(u8),
    GameSettings(usize),
    Favourite(usize),
    Collections(usize),
    CheckCompat(usize),
    Screenshots(usize),
    Report(usize),
    Tests,
    CheckAllCompat,
    /// Your own cover ("cover") or banner ("hero") picture for a game, or remove them.
    CustomArt(usize, &'static str),
    RemoveCustomArt(usize),
    RemoveUpscale(usize),
    RepairUpscale(usize),
    Remove(usize),
}

#[derive(Debug, Clone)]
pub(super) struct Menu {
    pub x: f32,
    pub y: f32,
    pub items: Vec<(&'static str, MenuAction)>,
    /// Opened this frame (the click that opened it must not close it).
    pub fresh: bool,
}

/// Game actions shared by buttons, menus and the controller.
pub(super) const ACT_PLAY: u8 = 0;
pub(super) const ACT_SETTINGS: u8 = 4;

const GAP: f32 = 20.0;
/// Narrower on phones, so more covers fit across.
const MIN_CARD_W: f32 = if cfg!(target_os = "android") { 118.0 } else { 152.0 };
/// Two lines of title and the play time.
const TITLE_SPACE: f32 = 66.0;
/// The library's title, search and filters, which stay at the top.
const BAR_H: f32 = 124.0;
const SORTS: [&str; 3] = ["Recently played", "Name", "Most played"];

/// What was asked of a game's cover.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum CardHit {
    Open,
    Play,
    Star,
    Menu(f32, f32),
}

/// A five-pointed star (favourites).
pub(super) fn draw_star(cx: f32, cy: f32, r: f32, c: Color) {
    let pt = |k: usize, rad: f32| {
        let a = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::PI / 5.0;
        vec2(cx + rad * a.cos(), cy + rad * a.sin())
    };
    let centre = vec2(cx, cy);
    for k in 0..10 {
        let (r1, r2) = if k % 2 == 0 { (r, r * 0.42) } else { (r * 0.42, r) };
        draw_triangle(centre, pt(k, r1), pt(k + 1, r2), c);
    }
}

/// `a` blended towards `b` by t (opaque result).
pub(super) fn mix(a: Color, b: Color, t: f32) -> Color {
    Color::new(a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t, 1.0)
}

impl Launcher {
    /// Indices of the games matching the search, in library order.
    pub(super) fn visible(&self) -> Vec<usize> {
        let q = self.search.trim().to_lowercase();
        let f = self.config.filter.as_str();
        let mut v: Vec<usize> = (0..self.entries.len())
            .filter(|&i| q.is_empty() || self.entries[i].title.to_lowercase().contains(&q))
            .filter(|&i| {
                let p = &self.entries[i].path;
                match f {
                    "" => true,
                    "fav" => self.meta.is_favourite(p),
                    "steam" => p.to_string_lossy().to_lowercase().contains("steamapps"),
                    c => c.strip_prefix("c:").is_some_and(|c| self.meta.in_collection(p, c)),
                }
            })
            .collect();
        // Versions of one game: only the chosen one (or the first in the list) gets a card.
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for &i in &v {
            groups.entry(super::meta::version_group(&self.entries[i].title)).or_default().push(i);
        }
        v.retain(|&i| {
            let g = super::meta::version_group(&self.entries[i].title);
            let members = &groups[&g];
            if members.len() < 2 {
                return true;
            }
            let pick = self.meta.preferred(&g).and_then(|p| members.iter().copied().find(|&k| self.entries[k].path.to_string_lossy().to_lowercase() == p));
            pick.unwrap_or(members[0]) == i
        });
        // Favourites first, then the chosen order.
        let played = |i: usize| self.totals.get(&self.entries[i].path.to_string_lossy().to_lowercase()).cloned();
        v.sort_by(|&a, &b| {
            let fav = self.meta.is_favourite(&self.entries[b].path).cmp(&self.meta.is_favourite(&self.entries[a].path));
            let name = || self.entries[a].title.to_lowercase().cmp(&self.entries[b].title.to_lowercase());
            fav.then_with(|| match self.config.sort {
                0 => played(b).map(|t| t.1).cmp(&played(a).map(|t| t.1)).then_with(name),
                2 => played(b).map_or(0, |t| t.0).cmp(&played(a).map_or(0, |t| t.0)).then_with(name),
                _ => name(),
            })
        });
        v
    }

    /// Every library entry that is a version of game `i` (including it), in library order.
    pub(super) fn versions_of(&self, i: usize) -> Vec<usize> {
        let g = super::meta::version_group(&self.entries[i].title);
        (0..self.entries.len()).filter(|&k| super::meta::version_group(&self.entries[k].title) == g).collect()
    }

    /// The library's fixed top: title, search, sort, grid or list, filters.
    fn draw_library_bar(&mut self, pad: f32, count: usize) {
        let sw = sw();
        draw_rectangle(0.0, 0.0, sw, BAR_H, BG());
        rgradient(Rect::new(0.0, BAR_H, sw, 16.0), 0.0, BG(), alpha(BG(), 0.0));
        self.nav.layer.set(Layer::Fixed);
        self.bold_text("Library", pad, 48.0, 28, TEXT());
        let tw = self.bold_width("Library", 28);
        let narrow = sw < 620.0;
        if !narrow {
            self.text(&count.to_string(), pad + tw + 12.0, 47.0, 17, MUTED());
        }
        // Grid or list.
        let toggle = Rect::new(sw - pad - 42.0, 22.0, 42.0, 40.0);
        if self.icon_button(toggle, |x, y, c| icon(if self.config.list { Icon::Grid } else { Icon::List }, x, y, c)) {
            self.config.list = !self.config.list;
            self.config.save();
            self.jump_to(0.0);
        }
        // Search: typing anywhere in the library filters it.
        let right = toggle.x - 10.0;
        let w = (right - pad - tw - 70.0).min(340.0);
        let r = Rect::new(right - w, 22.0, w, 40.0);
        // Phones: tapping the search box brings up the on-screen keyboard.
        #[cfg(target_os = "android")]
        if self.tap_area(r) {
            macroquad::miniquad::window::show_keyboard(true);
        }
        let on = self.anim("search", !self.search.is_empty() as u8 as f32);
        rrect(r.x, r.y, r.w, r.h, 12.0, mix(mix(CARD(), TEXT(), 0.05), ACCENT(), on * 0.7));
        rrect(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0, 11.0, CARD());
        icon(Icon::Search, r.x + 21.0, r.y + 20.0, MUTED());
        if self.search.is_empty() {
            self.text(if w > 180.0 { "Type to search" } else { "Search" }, r.x + 40.0, r.y + 25.5, 15, MUTED());
        } else {
            let shown = self.fit(&self.search, 15, r.w - 84.0);
            self.text(&shown, r.x + 40.0, r.y + 25.5, 15, TEXT());
            if (get_time() * 2.0) as i64 % 2 == 0 {
                let cx = r.x + 40.0 + self.text_width(&shown, 15) + 2.0;
                draw_rectangle(cx, r.y + 11.0, 1.5, 18.0, TEXT());
            }
            let clear = Rect::new(r.x + r.w - 36.0, r.y + 4.0, 32.0, 32.0);
            icon(Icon::Close, clear.x + 16.0, clear.y + 16.0, if self.hover(clear) { TEXT() } else { MUTED() });
            if self.tap(clear) {
                self.search.clear();
                self.jump_to(0.0);
            }
        }
        // Sort and filters.
        let y = 78.0;
        let sort = Rect::new(pad, y, self.text_width(SORTS[self.config.sort.min(2) as usize], 14) + 48.0, 32.0);
        rrect(sort.x, sort.y, sort.w, sort.h, 10.0, if self.hover(sort) { mix(BUTTON(), TEXT(), 0.08) } else { BUTTON() });
        self.text(SORTS[self.config.sort.min(2) as usize], sort.x + 14.0, sort.y + 21.0, 14, TEXT());
        let (ax, ay) = (sort.x + sort.w - 19.0, sort.y + 14.5);
        draw_line(ax - 4.0, ay, ax, ay + 4.0, 1.8, MUTED());
        draw_line(ax, ay + 4.0, ax + 4.0, ay, 1.8, MUTED());
        if self.tap(sort) {
            self.open_menu(sort.x, sort.y + sort.h + 6.0, SORTS.iter().enumerate().map(|(k, s)| (*s, MenuAction::Sort(k as u8))).collect(), false);
        }
        let mut chips: Vec<(String, String)> = vec![("All".into(), String::new()), ("Favourites".into(), "fav".into())];
        if self.entries.iter().any(|e| e.path.to_string_lossy().to_lowercase().contains("steamapps")) {
            chips.push(("Steam".into(), "steam".into()));
        }
        for c in self.meta.collections() {
            chips.push((c.clone(), format!("c:{c}")));
        }
        let mut cx = sort.x + sort.w + 14.0;
        let mut clicked = None;
        for (label, key) in &chips {
            let w = self.bold_width(label, 14) + 28.0;
            if cx + w > sw - pad {
                break;
            }
            let r = Rect::new(cx, y, w, 32.0);
            let on = self.anim(("chip", key), (*key == self.config.filter) as u8 as f32);
            let hover = self.anim(("chip-h", key), self.hover(r) as u8 as f32);
            rrect(r.x, r.y, r.w, r.h, 16.0, mix(mix(BG(), TEXT(), 0.05 + 0.07 * hover), ACCENT(), on));
            self.bold_text(label, r.x + 14.0, r.y + 21.0, 14, mix(mix(MUTED(), TEXT(), 0.4), ON_ACCENT, on));
            if self.tap(r) {
                clicked = Some(key.clone());
            }
            cx += w + 7.0;
        }
        if let Some(k) = clicked {
            self.config.filter = k;
            self.config.save();
            self.jump_to(0.0);
        }
        self.nav.layer.set(Layer::Page);
    }

    /// A small square button with a drawn icon; returns true when clicked.
    pub(super) fn icon_button(&self, r: Rect, draw_icon: impl Fn(f32, f32, Color)) -> bool {
        let hover = self.anim(("icon", r.x as i32, r.w as i32), (self.hover(r) || self.focused(r)) as u8 as f32);
        rrect(r.x, r.y, r.w, r.h, 11.0, mix(BUTTON(), TEXT(), 0.08 * hover));
        draw_icon(r.x + r.w / 2.0, r.y + r.h / 2.0, TEXT());
        self.tap(r)
    }

    /// No page is open over the tabs.
    fn no_page(&self) -> bool {
        self.steam_confirm.is_none() && !self.steam_panel && self.settings_panel.is_none() && !self.show_log && !self.devices_page && self.app_settings.is_none() && self.extra.is_none()
    }

    /// The library is showing (no page open).
    pub(super) fn library_view(&self) -> bool {
        self.no_page() && self.game_page.is_none() && self.tab == super::shell::Tab::Library
    }

    pub(super) fn home_view(&self) -> bool {
        self.no_page() && self.game_page.is_none() && self.tab == super::shell::Tab::Home
    }

    pub(super) fn open_menu(&mut self, right: f32, y: f32, items: Vec<(&'static str, MenuAction)>, align_right: bool) {
        let w = self.menu_width(&items);
        let x = if align_right { right - w } else { right };
        // Menus are drawn over the whole window.
        self.menu = Some(Menu { x: x + super::ui::inset().0, y, items, fresh: true });
        self.nav.focus = None;
    }

    fn menu_width(&self, items: &[(&str, MenuAction)]) -> f32 {
        items.iter().map(|(l, _)| self.text_width(l, 16)).fold(0.0, f32::max).max(160.0) + 44.0
    }

    /// Keyboard in the library: type to search.
    fn library_keys(&mut self) {
        if self.block_input {
            while get_char_pressed().is_some() {}
            return;
        }
        while let Some(c) = get_char_pressed() {
            if !c.is_control() && !(c == ' ' && self.search.is_empty()) {
                self.search.push(c);
                self.jump_to(0.0);
            }
        }
        if is_key_pressed(KeyCode::Backspace) {
            self.search.pop();
        }
        if is_key_pressed(KeyCode::Escape) {
            self.search.clear();
            #[cfg(target_os = "android")]
            macroquad::miniquad::window::show_keyboard(false);
        }
        if self.pad_back {
            self.go(super::shell::Place::Home);
        }
    }

    /// Whether a game's file is there (asked of the disk every few seconds, not every frame).
    pub(super) fn exists(&mut self, path: &Path) -> bool {
        let now = get_time();
        match self.present.get(path) {
            Some((there, at)) if now - at < 4.0 => *there,
            _ => {
                let there = path.is_file();
                self.present.insert(path.to_path_buf(), (there, now));
                there
            }
        }
    }

    pub(super) fn draw_library(&mut self) {
        self.library_keys();
        let (sw, sh) = (sw(), sh());
        if self.entries.is_empty() {
            return self.draw_empty(sw, sh);
        }
        let pad = if sw < 620.0 { 16.0 } else { 32.0 };
        let vis = self.visible();
        let w = sw - 2.0 * pad;
        let mut action = None;
        if vis.is_empty() {
            let msg = if self.search.trim().is_empty() { "No games here yet: choose another filter, or add some.".to_string() } else { format!("No games match \"{}\"", self.search.trim()) };
            let msg = self.fit(&msg, 17, w);
            self.text(&msg, pad + (w - self.text_width(&msg, 17)) / 2.0, BAR_H + 120.0, 17, MUTED());
        }
        let top = BAR_H + 14.0 - self.scroll;
        let end;
        if self.config.list {
            let row = 72.0;
            for (k, &i) in vis.iter().enumerate() {
                let r = Rect::new(pad, top + k as f32 * row, w, row - 8.0);
                // A little beyond the window, for the focus to move to.
                if r.y + r.h < BAR_H - 120.0 || r.y > sh + 120.0 {
                    continue;
                }
                if let Some(a) = self.list_row(i, r) {
                    action = Some((i, a));
                }
            }
            end = top + vis.len() as f32 * row;
        } else {
            let cols = (((w + GAP) / (MIN_CARD_W + GAP)).floor() as usize).max(1);
            let card_w = ((w - GAP * (cols - 1) as f32) / cols as f32).min(210.0);
            let card_h = (card_w * 1.5).round();
            let cell_h = card_h + TITLE_SPACE + GAP;
            for (k, &i) in vis.iter().enumerate() {
                let r = Rect::new(pad + (k % cols) as f32 * (card_w + GAP), top + (k / cols) as f32 * cell_h, card_w, card_h);
                if r.y + cell_h < BAR_H - 200.0 || r.y > sh + 200.0 {
                    continue;
                }
                if let Some(a) = self.cover_card(i, r, "grid") {
                    action = Some((i, a));
                }
            }
            end = top + vis.len().div_ceil(cols) as f32 * cell_h;
        }
        // Clicks on the bar aren't for the games under it.
        if mouse().y < BAR_H && !self.nav.on {
            action = None;
        }
        self.draw_library_bar(pad, vis.len());
        self.page_scroll(0.0, end - 10.0);
        self.library_scroll = self.scroll;
        if let Some((i, a)) = action {
            self.card_action(i, a);
        }
    }

    /// Labels on a cover: missing, running, versions, compatibility.
    fn badges(&mut self, i: usize) -> Vec<(String, Color, Color)> {
        let path = self.entries[i].path.clone();
        let mut v = Vec::new();
        let dark = Color::new(0.0, 0.0, 0.0, 0.66);
        if !self.exists(&path) {
            v.push(("File missing".to_string(), DANGER(), WHITE));
        }
        if self.running.iter().any(|(p, _)| *p == path) {
            v.push(("Running".to_string(), ACCENT(), ON_ACCENT));
        }
        let versions = self.versions_of(i).len();
        if versions > 1 {
            v.push((format!("{versions} versions"), dark, WHITE));
        }
        if let Some(c) = self.meta.get(&path).compat.filter(|c| c.unsupported > 0) {
            v.push((format!("{} unsupported", c.unsupported), dark, WARN()));
        }
        v
    }

    /// A game's cover with its title: everything a game list shows. `list` tells apart the
    /// same game shown twice.
    pub(super) fn cover_card(&mut self, i: usize, r: Rect, list: &str) -> Option<CardHit> {
        let path = self.entries[i].path.clone();
        let m = mouse();
        let over = self.hover(r);
        let focused = self.focused(r);
        if focused {
            self.selected = Some(i);
        }
        let h = self.anim(("card", list, &path), (over || focused) as u8 as f32);
        // Rises a little under the pointer.
        let g = 3.0 * h;
        let c = Rect::new(r.x - g, r.y - g * 1.5 - 2.0 * h, r.w + 2.0 * g, r.h + 3.0 * g);
        shadow(c, 12.0, 12.0 + 16.0 * h, 0.30 + 0.2 * h);
        match self.art_for(i).0 {
            Some(t) => picture(&t, c, 12.0, WHITE),
            None => {
                rgradient(c, 12.0, mix(CARD(), TEXT(), 0.09), CARD());
                if let Some(t) = self.icon(&path) {
                    let s = (c.w * 0.42).min(76.0);
                    draw_texture_ex(&t, c.x + (c.w - s) / 2.0, c.y + (c.h - s) / 2.0, WHITE, DrawTextureParams { dest_size: Some(vec2(s, s)), ..Default::default() });
                }
            }
        }
        super::ui::ring(Rect::new(c.x + 1.0, c.y + 1.0, c.w - 2.0, c.h - 2.0), 11.0, 1.0, Color::new(1.0, 1.0, 1.0, 0.07 + 0.12 * h));
        let missing = !self.exists(&path);
        if missing {
            rrect(c.x, c.y, c.w, c.h, 12.0, Color::new(0.0, 0.0, 0.0, 0.55));
        }
        let mut by = c.y + 9.0;
        for (label, bg, fg) in self.badges(i) {
            let label = self.fit(&label, 12, c.w - 56.0);
            let w = self.bold_width(&label, 12) + 16.0;
            rrect(c.x + 9.0, by, w, 21.0, 10.5, bg);
            self.bold_text(&label, c.x + 17.0, by + 15.0, 12, fg);
            by += 25.0;
        }
        let mut hit = None;
        // The star: always on favourites, on others when pointed at.
        let fav = self.meta.is_favourite(&path);
        let star = Rect::new(c.x + c.w - 37.0, c.y + 7.0, 30.0, 30.0);
        if fav || h > 0.02 {
            let a = if fav { 1.0 } else { h };
            draw_circle(star.x + 15.0, star.y + 15.0, 14.0, Color::new(0.0, 0.0, 0.0, 0.55 * a));
            draw_star(star.x + 15.0, star.y + 15.5, 8.5, if fav { Color::new(0.98, 0.76, 0.30, 1.0) } else { Color::new(1.0, 1.0, 1.0, 0.75 * a) });
            if over && self.tap_area(star) {
                hit = Some(CardHit::Star);
            }
        }
        // Play straight away.
        if h > 0.02 && !missing && !focused {
            let p = Rect::new(c.x + c.w - 52.0, c.y + c.h - 52.0, 42.0, 42.0);
            let hot = p.contains(m);
            shadow(p, 21.0, 10.0, 0.4 * h);
            rrect(p.x, p.y, p.w, p.h, 21.0, alpha(if hot { mix(ACCENT(), WHITE, 0.2) } else { ACCENT() }, h));
            icon(Icon::Play, p.x + 20.5, p.y + 21.0, alpha(ON_ACCENT, h));
            if self.tap_area(p) {
                hit = Some(CardHit::Play);
            }
        }
        let mut ty = r.y + r.h + 5.0;
        for l in self.wrap(&self.entries[i].title, 15, r.w, 2) {
            ty += 18.0;
            self.bold_text(&l, r.x, ty, 15, mix(mix(TEXT(), MUTED(), 0.25), TEXT(), h));
        }
        let sub = match self.totals.get(&path.to_string_lossy().to_lowercase()) {
            Some((secs, _)) => playlog::duration(*secs),
            None => "Not played".to_string(),
        };
        self.text(&sub, r.x, ty + 18.0, 13, MUTED());
        self.card_clicks(i, r).filter(|_| hit.is_none()).or(hit)
    }

    /// Clicks on a game wherever it's listed: open it, or its menu with the right button.
    fn card_clicks(&mut self, _i: usize, r: Rect) -> Option<CardHit> {
        let m = mouse();
        if self.tap(r) {
            return Some(CardHit::Open);
        }
        (self.hover(r) && is_mouse_button_pressed(MouseButton::Right)).then_some(CardHit::Menu(m.x, m.y))
    }

    fn list_row(&mut self, i: usize, r: Rect) -> Option<CardHit> {
        let path = self.entries[i].path.clone();
        let focused = self.focused(r);
        if focused {
            self.selected = Some(i);
        }
        let h = self.anim(("row", &path), (self.hover(r) || focused) as u8 as f32);
        panel(r, 13.0);
        rrect(r.x, r.y, r.w, r.h, 13.0, alpha(TEXT(), 0.045 * h));
        let c = Rect::new(r.x + 9.0, r.y + 8.0, 48.0, 48.0);
        match self.art_for(i).0 {
            Some(t) => picture(&t, c, 9.0, WHITE),
            None => {
                if let Some(t) = self.icon(&path) {
                    picture(&t, c, 9.0, WHITE);
                }
            }
        }
        let mut hit = None;
        let play = Rect::new(r.x + r.w - 52.0, r.y + 12.0, 40.0, 40.0);
        if self.exists(&path) {
            rrect(play.x, play.y, play.w, play.h, 20.0, mix(BUTTON(), ACCENT(), h));
            icon(Icon::Play, play.x + 19.5, play.y + 20.0, mix(TEXT(), ON_ACCENT, h));
            if self.tap_area(play) {
                hit = Some(CardHit::Play);
            }
        }
        let star = Rect::new(play.x - 44.0, r.y + 16.0, 32.0, 32.0);
        let fav = self.meta.is_favourite(&path);
        if fav || h > 0.02 {
            draw_star(star.x + 16.0, star.y + 16.5, 9.0, if fav { WARN() } else { alpha(MUTED(), 0.6 * h) });
            if self.tap_area(star) {
                hit = Some(CardHit::Star);
            }
        }
        let mut right = star.x - 14.0;
        if r.w > 620.0 {
            for (label, _, fg) in self.badges(i) {
                let w = self.bold_width(&label, 12) + 18.0;
                right -= w;
                rrect(right, r.y + 21.0, w, 22.0, 11.0, alpha(TEXT(), 0.07));
                self.bold_text(&label, right + 9.0, r.y + 36.5, 12, if fg == WHITE { MUTED() } else if fg == ON_ACCENT { ACCENT() } else { fg });
                right -= 8.0;
            }
        }
        let title = self.fit(&self.entries[i].title, 16, right - c.x - c.w - 20.0);
        self.bold_text(&title, c.x + c.w + 16.0, r.y + 28.0, 16, TEXT());
        let sub = match self.totals.get(&path.to_string_lossy().to_lowercase()) {
            Some((secs, last)) => format!("{} played, last {}", playlog::duration(*secs), super::home::when(last)),
            None => "Not played yet".to_string(),
        };
        let sub = self.fit(&sub, 13, right - c.x - c.w - 20.0);
        self.text(&sub, c.x + c.w + 16.0, r.y + 48.0, 13, MUTED());
        self.card_clicks(i, r).filter(|_| hit.is_none()).or(hit)
    }

    /// `s` over at most `max` lines; the last is shortened if there is more.
    pub(super) fn wrap(&self, s: &str, size: u16, w: f32, max: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut line = String::new();
        for word in s.split_whitespace() {
            let longer = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if !line.is_empty() && lines.len() + 1 < max && self.bold_width(&longer, size) > w {
                lines.push(std::mem::replace(&mut line, word.to_string()));
            } else {
                line = longer;
            }
        }
        lines.push(line);
        lines.iter().map(|l| self.fit(l, size, w * 0.97)).collect()
    }

    /// No games yet: what to do.
    pub(super) fn draw_empty(&mut self, sw: f32, sh: f32) {
        let cy = sh / 2.0 - 30.0;
        if let Some(t) = self.logo() {
            draw_texture_ex(&t, sw / 2.0 - 36.0, cy - 110.0, WHITE, DrawTextureParams { dest_size: Some(vec2(72.0, 72.0)), ..Default::default() });
        }
        let title = "Your library is empty";
        self.bold_text(title, (sw - self.bold_width(title, 26)) / 2.0, cy, 26, TEXT());
        let hint = if cfg!(target_os = "android") {
            "Copy games from KlikCore on your PC: pair it under Devices, then open its Games."
        } else {
            "Add Clickteam Fusion games (.exe, .ccn or .dat), a folder of them, or the ones you own on Steam."
        };
        let hint = self.fit(hint, 16, sw - 48.0);
        self.text(&hint, (sw - self.text_width(&hint, 16)) / 2.0, cy + 32.0, 16, MUTED());
        let mut buttons: Vec<(&str, MenuAction, bool)> = if cfg!(target_os = "android") {
            vec![("Get games from a PC", MenuAction::GetGames, true), ("Pair a device", MenuAction::Devices, false)]
        } else {
            vec![("Add a game", MenuAction::AddGame, true), ("Add a folder", MenuAction::AddFolder, false)]
        };
        if self.has_steam {
            buttons.push(("Find Steam games", MenuAction::SteamGames, false));
        }
        let widths: Vec<f32> = buttons.iter().map(|(l, _, _)| self.bold_width(l, 16) + 40.0).collect();
        let total = widths.iter().sum::<f32>() + 12.0 * (buttons.len() - 1) as f32;
        let mut x = (sw - total) / 2.0;
        let idle = self.busy.is_none();
        let mut clicked = None;
        for ((label, act, accent), w) in buttons.into_iter().zip(widths) {
            if self.button(Rect::new(x, cy + 60.0, w, 42.0), label, accent, idle) {
                clicked = Some(act);
            }
            x += w + 12.0;
        }
        if let Some(a) = clicked {
            self.run_menu(a);
        }
    }

    /// Everything that can be done with a game.
    pub(super) fn game_menu(&mut self, i: usize, x: f32, y: f32) {
        let path = self.entries[i].path.clone();
        let missing = !path.is_file();
        let mut items = vec![("Settings", MenuAction::GameSettings(i))];
        items.push((if self.meta.is_favourite(&path) { "Remove from favourites" } else { "Add to favourites" }, MenuAction::Favourite(i)));
        items.push(("Collections...", MenuAction::Collections(i)));
        if !missing {
            items.push(("Check compatibility", MenuAction::CheckCompat(i)));
        }
        items.push(("Screenshots", MenuAction::Screenshots(i)));
        items.push(("Report a problem", MenuAction::Report(i)));
        if self.has_steam && !missing {
            items.push(("Add to Steam", MenuAction::ToSteam(i)));
        }
        if !missing {
            items.push((if cfg!(target_os = "android") { "Add to home screen" } else { "Desktop shortcut" }, MenuAction::Shortcut(i)));
        }
        if !cfg!(target_os = "android") {
            items.push(("Mods folder", MenuAction::Mods(i)));
            items.push(("Open game folder", MenuAction::GameFolder(i)));
        }
        if !missing && super::upscale::supported() && self.upscaling.is_none() {
            if super::upscale::has_pack(&path) {
                items.push(("Repair AI upscale pack", MenuAction::RepairUpscale(i)));
                items.push(("Remove AI upscale pack", MenuAction::RemoveUpscale(i)));
            } else {
                items.push(("Make AI upscale pack", MenuAction::Upscale(i, super::upscale::Style::Auto)));
            }
        }
        if !cfg!(target_os = "android") {
            items.push(("Choose cover picture...", MenuAction::CustomArt(i, "cover")));
            items.push(("Choose banner picture...", MenuAction::CustomArt(i, "hero")));
            if super::covers::has_custom(&path) {
                items.push(("Remove my pictures", MenuAction::RemoveCustomArt(i)));
            }
        }
        items.push(("Refresh artwork", MenuAction::RefreshArt(i)));
        items.push(("Remove from library", MenuAction::Remove(i)));
        self.open_menu(x, y, items, false);
    }

    /// `s` shortened at the start ("...end") to fit `max_w` pixels.
    pub(super) fn fit_left(&self, s: &str, size: u16, max_w: f32) -> String {
        let mut p = s.to_string();
        while self.text_width(&p, size) > max_w && p.chars().count() > 8 {
            p = format!("...{}", p.chars().skip(4).collect::<String>());
        }
        p
    }

    /// Cover and hero textures for a game; asks the art worker the first time.
    pub(super) fn art_for(&mut self, i: usize) -> (Option<Texture2D>, Option<Texture2D>) {
        let path = self.entries[i].path.clone();
        if let Some(a) = self.art.get(&path) {
            return a.clone();
        }
        if self.art_requested.insert(path.clone()) && path.is_file() {
            let _ = self.art_tx.send((path, self.entries[i].title.clone()));
        }
        (None, None)
    }

    /// Run a game action: play, settings, or a menu entry's.
    pub(super) fn game_action(&mut self, i: usize, a: u8) {
        match a {
            ACT_PLAY => self.play(i),
            ACT_SETTINGS => {
                let path = self.entries[i].path.clone();
                let legacy = crate::runtime::files::default_save_root(&self.entries[i].title);
                self.settings_panel = Some((i, Settings::for_game(&path, Some(&legacy))));
                self.jump_to(0.0);
                self.saves_status = None;
            }
            _ => {}
        }
    }

    pub(super) fn run_menu(&mut self, a: MenuAction) {
        let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        match a {
            MenuAction::AddGame => {
                if let Some(f) = dialogs::pick_game() {
                    self.add_paths(vec![f], "game".into());
                }
            }
            MenuAction::AddFolder => {
                if let Some(dir) = dialogs::pick_folder() {
                    let files = library::find_games(&dir);
                    self.add_paths(files, "games from folder".into());
                }
            }
            MenuAction::SteamGames => self.go(super::shell::Place::Steam),
            MenuAction::DataFolder => self.open_data_folder(),
            MenuAction::GetGames => {
                self.close_pages();
                self.open_get_games();
            }
            MenuAction::Devices => self.go(super::shell::Place::Devices),
            MenuAction::ToSteam(i) => {
                if steam_shortcuts::steam_running() && !steam_shortcuts::in_gaming_mode() {
                    self.steam_confirm = Some(i);
                } else {
                    self.add_to_steam(i);
                }
            }
            #[cfg(target_os = "android")]
            MenuAction::Shortcut(i) => self.home_screen_shortcut(i),
            #[cfg(not(target_os = "android"))]
            MenuAction::Shortcut(i) => {
                let e = self.entries[i].clone();
                match library::create_shortcut(&e.path, &e.title) {
                    Ok(p) => self.say(format!("Shortcut created: {}", p.display())),
                    Err(err) => self.say(format!("Could not create the shortcut: {err}")),
                }
            }
            MenuAction::Mods(i) => {
                let path = self.entries[i].path.clone();
                match crate::mods::Mods::ensure_dir(&path) {
                    Ok(dir) => {
                        let _ = std::process::Command::new(opener).arg(&dir).spawn();
                        self.say(format!("Mods folder: {} (see README.txt inside)", dir.display()));
                    }
                    Err(err) => self.say(format!("Could not create the mods folder: {err}")),
                }
            }
            MenuAction::GameFolder(i) => {
                if let Some(dir) = self.entries[i].path.parent() {
                    let _ = std::process::Command::new(opener).arg(dir).spawn();
                }
            }
            MenuAction::CustomArt(i, which) => {
                let path = self.entries[i].path.clone();
                if let Some(pic) = dialogs::pick_image() {
                    match covers::set_custom(&path, which, &pic) {
                        Ok(()) => {
                            self.art.remove(&path);
                            self.art_requested.remove(&path);
                            self.say(if which == "cover" { "Cover changed." } else { "Banner changed." });
                        }
                        Err(e) => self.say(format!("Couldn't use that picture: {e}")),
                    }
                }
            }
            MenuAction::RemoveCustomArt(i) => {
                let path = self.entries[i].path.clone();
                covers::remove_custom(&path);
                self.art.remove(&path);
                self.art_requested.remove(&path);
                self.say("Back to the game's own artwork.");
            }
            MenuAction::RefreshArt(i) => {
                let path = self.entries[i].path.clone();
                covers::clear(&path);
                self.art.remove(&path);
                self.art_requested.remove(&path);
                self.say("Making new artwork...");
            }
            MenuAction::Upscale(i, style) => {
                let path = self.entries[i].path.clone();
                self.upscaling = Some(path.clone());
                self.busy = Some("Starting the AI upscale...".into());
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let status = tx.clone();
                    let r = super::upscale::make_pack(&path, style, 0, &move |s, f| {
                        let _ = status.send(Msg::UpscaleProgress(s, f));
                    });
                    let _ = tx.send(Msg::Upscaled(r.unwrap_or_else(|e| format!("AI upscale failed: {e}"))));
                });
            }
            MenuAction::Favourite(i) => {
                if let Some(e) = self.entries.get(i).cloned() {
                    let on = self.meta.toggle_favourite(&e.path);
                    self.say(if on { format!("{} is a favourite.", e.title) } else { format!("{} is no longer a favourite.", e.title) });
                }
            }
            MenuAction::Collections(i) => self.open_extra(super::extras::Extra::Collections(i)),
            MenuAction::CheckCompat(i) => self.check_compat(i),
            MenuAction::Screenshots(i) => self.open_extra(super::extras::Extra::Screenshots(i)),
            MenuAction::Report(i) => self.open_extra(super::extras::Extra::Report(i)),
            MenuAction::Tests => self.open_extra(super::extras::Extra::Tests),
            MenuAction::CheckAllCompat => self.check_all_compat(),
            MenuAction::Theme => {
                self.config.light = !self.config.light;
                self.config.save();
            }
            MenuAction::Sort(k) => {
                self.config.sort = k;
                self.config.save();
                self.jump_to(0.0);
            }
            MenuAction::GameSettings(i) => self.game_action(i, ACT_SETTINGS),
            MenuAction::RepairUpscale(i) => {
                let path = self.entries[i].path.clone();
                self.upscaling = Some(path.clone());
                self.busy = Some("Checking the AI upscale pack...".into());
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let status = tx.clone();
                    let r = super::upscale::repair_pack(&path, &move |s, f| {
                        let _ = status.send(Msg::UpscaleProgress(s, f));
                    });
                    let _ = tx.send(Msg::Upscaled(r.unwrap_or_else(|e| format!("AI upscale repair failed: {e}"))));
                });
            }
            MenuAction::RemoveUpscale(i) => {
                let path = self.entries[i].path.clone();
                match super::upscale::remove_pack(&path) {
                    Ok(()) => self.say("Removed the AI upscale pack (the game uses its original images again)."),
                    Err(e) => self.say(format!("Could not remove the pack: {e}")),
                }
            }
            MenuAction::Remove(i) => {
                let e = self.entries.remove(i);
                library::save(&self.entries);
                self.selected = None;
                self.game_page = None;
                self.jump_to(0.0);
                self.say(format!("Removed {} from the library (the game files are untouched).", e.title));
            }
        }
    }

    /// The pop-up menu, drawn over everything.
    pub(super) fn draw_overlays(&mut self, sw: f32, sh: f32) {
        let Some(mut m) = self.menu.clone() else { return };
        let w = self.menu_width(&m.items);
        // Shorter when there are many for the window.
        let item_h = ((sh - 28.0) / m.items.len() as f32).min(37.0);
        let h = m.items.len() as f32 * item_h + 12.0;
        m.x = m.x.clamp(8.0, (sw - w - 8.0).max(8.0));
        if m.y + h > sh - 8.0 {
            m.y = (sh - 8.0 - h).max(8.0);
        }
        let area = Rect::new(m.x, m.y, w, h);
        shadow(area, 14.0, 26.0, 0.5);
        rrect(m.x, m.y, w, h, 14.0, mix(MENU(), TEXT(), 0.08));
        rrect(m.x + 1.0, m.y + 1.0, w - 2.0, h - 2.0, 13.0, MENU());
        let mouse = mouse();
        let mut chosen = None;
        self.nav.layer.set(Layer::Over);
        for (k, (label, act)) in m.items.iter().enumerate() {
            let r = Rect::new(m.x + 6.0, m.y + 6.0 + k as f32 * item_h, w - 12.0, item_h);
            let hover = r.contains(mouse) && !self.nav.on;
            if hover {
                rrect(r.x, r.y, r.w, r.h, 9.0, mix(MENU(), TEXT(), 0.09));
            }
            let c = if matches!(act, MenuAction::Remove(_)) { DANGER() } else { TEXT() };
            self.text(label, r.x + 14.0, r.y + item_h / 2.0 + 5.5, 15, c);
            let pressed = self.spot(r);
            if (pressed || hover && is_mouse_button_released(MouseButton::Left)) && !m.fresh {
                chosen = Some(*act);
            }
        }
        self.nav.layer.set(Layer::Page);
        let inside = Rect::new(m.x, m.y, w, h).contains(mouse);
        let close = chosen.is_some()
            || is_key_pressed(KeyCode::Escape)
            || self.pad_back
            || (!m.fresh && !inside && is_mouse_button_pressed(MouseButton::Left));
        m.fresh = false;
        self.menu = if close { None } else { Some(m) };
        if self.menu.is_none() {
            self.nav.focus = None;
        }
        if let Some(a) = chosen {
            self.run_menu(a);
        }
    }

    pub(super) fn draw_toasts(&mut self, sw: f32, sh: f32) {
        if self.steam_offer && self.busy.is_none() {
            self.draw_steam_offer(sh);
            return;
        }
        let line = match (&self.busy, &self.status) {
            (Some(b), _) => Some(b.clone()),
            (None, Some((s, until))) if get_time() < *until => Some(s.clone()),
            _ => None,
        };
        // The AI upscale job: a card with its step, a progress bar, percent and time left.
        if let (Some(s), Some((f, started))) = (&self.busy, self.upscale_progress) {
            let w = (sw - 40.0).min(460.0);
            let r = Rect::new(20.0, sh - 20.0 - 74.0, w, 74.0);
            shadow(r, 14.0, 22.0, 0.4);
            rrect(r.x, r.y, r.w, r.h, 14.0, MENU());
            let title = self.fit(&self.upscale_title(), 15, w - 120.0);
            self.bold_text(&title, r.x + 16.0, r.y + 24.0, 15, TEXT());
            let pct = format!("{:.0}%", f * 100.0);
            self.bold_text(&pct, r.x + w - 16.0 - self.bold_width(&pct, 15), r.y + 24.0, 15, ACCENT());
            let (bx, by, bw) = (r.x + 16.0, r.y + 36.0, w - 32.0);
            rrect(bx, by, bw, 8.0, 4.0, BG());
            if f > 0.0 {
                rrect(bx, by, (bw * f).max(8.0), 8.0, 4.0, ACCENT());
            }
            let elapsed = get_time() - started;
            let left = if f > 0.03 && elapsed > 20.0 { (elapsed * (1.0 - f as f64) / f as f64) as u64 } else { u64::MAX };
            let eta = match left {
                u64::MAX => String::new(),
                l if l < 90 => " - under 2 min left".into(),
                l if l < 5400 => format!(" - about {} min left", (l + 30) / 60),
                l => format!(" - about {:.1} h left", l as f64 / 3600.0),
            };
            let line = self.fit(&format!("{s}{eta}"), 13, w - 32.0);
            self.text(&line, r.x + 16.0, r.y + 63.0, 13, MUTED());
            return;
        }
        if let Some(s) = line {
            let s = self.fit(&s, 15, sw - 80.0);
            let w = self.text_width(&s, 15) + 32.0;
            let r = Rect::new(20.0, sh - 20.0 - 36.0, w, 36.0);
            shadow(r, 18.0, 18.0, 0.4);
            rrect(r.x, r.y, r.w, r.h, 18.0, MENU());
            self.text(&s, r.x + 16.0, r.y + 23.0, 15, TEXT());
        }
    }

    /// "AI upscale: <game>" for the progress card.
    fn upscale_title(&self) -> String {
        let name = self.upscaling.as_ref().and_then(|p| self.entries.iter().find(|e| &e.path == p)).map(|e| e.title.clone()).unwrap_or_default();
        if name.is_empty() { "AI upscale".into() } else { format!("AI upscale: {name}") }
    }
}
