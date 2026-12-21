//! A game's own page: banner, Play, and cards with its play time, compatibility, plugins,
//! screenshots, versions and file.

use super::about::{About, Served};
use super::home::{per_day, when};
use super::ui::{alpha, icon, panel, picture, rgradient, rgradient_h, shadow, Icon};
use super::view::{mix, rrect, MenuAction, ACT_PLAY, ACT_SETTINGS};
use super::*;

impl Launcher {
    pub(super) fn open_game(&mut self, i: usize) {
        self.close_pages();
        self.selected = Some(i);
        self.game_page = Some(i);
        self.nav.focus = None;
        self.opened_at = get_time();
        let path = self.entries[i].path.clone();
        self.page_shots = super::extras::screenshots_for(&path, &self.entries[i].title);
        if !self.about.contains_key(&path) && path.is_file() {
            self.about.insert(path.clone(), None);
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let a = std::panic::catch_unwind(|| super::about::read(&path)).ok().flatten();
                let _ = tx.send(Msg::About(path, a));
            });
        }
    }

    pub(super) fn draw_game_page(&mut self) {
        let Some(i) = self.game_page.filter(|&i| i < self.entries.len()) else {
            self.game_page = None;
            return;
        };
        let (sw, sh) = (sw(), sh());
        let entry = self.entries[i].clone();
        let path = entry.path.clone();
        let narrow = sw < 640.0;
        let pad = if narrow { 18.0 } else { 36.0 };
        let hero_h = if narrow { 230.0 } else { (sh * 0.44).clamp(250.0, 380.0) };
        let y0 = -self.scroll;

        // The banner moves at half speed, and fades into the page.
        let banner = Rect::new(0.0, (y0 * 0.5).min(0.0), sw, hero_h);
        let (cover, hero) = self.art_for(i);
        if let Some(t) = hero.as_ref().or(cover.as_ref()) {
            picture(t, banner, 0.0, WHITE);
        }
        rgradient(Rect::new(0.0, banner.y, sw, hero_h + 1.0), 0.0, alpha(BG(), 0.25), BG());
        rgradient_h(Rect::new(0.0, banner.y, sw, hero_h + 1.0), 0.0, alpha(BG(), 0.55), alpha(BG(), 0.0));
        draw_rectangle(0.0, banner.y + hero_h, sw, sh, BG());

        let cover_w = if narrow { 0.0 } else { 168.0 };
        let cover_h = cover_w * 1.5;
        let bottom = y0 + hero_h + if narrow { 10.0 } else { 48.0 };
        let mut x = pad;
        if cover_w > 0.0 {
            let r = Rect::new(pad, bottom - cover_h, cover_w, cover_h);
            shadow(r, 12.0, 24.0, 0.5);
            rrect(r.x, r.y, r.w, r.h, 12.0, CARD());
            match &cover {
                Some(t) => picture(t, r, 12.0, WHITE),
                None => {
                    if let Some(t) = self.icon(&path) {
                        draw_texture_ex(&t, r.x + (r.w - 72.0) / 2.0, r.y + (r.h - 72.0) / 2.0, WHITE, DrawTextureParams { dest_size: Some(vec2(72.0, 72.0)), ..Default::default() });
                    }
                }
            }
            x += cover_w + 30.0;
        }
        let inner = sw - x - pad;
        let lines = self.wrap(&entry.title, 34, inner, 2);
        let mut ty = bottom - 92.0 - lines.len() as f32 * 40.0;
        for l in &lines {
            ty += 40.0;
            self.bold_text(l, x, ty, 34, TEXT());
        }
        let stats = match self.totals.get(&path.to_string_lossy().to_lowercase()) {
            Some((secs, last)) => format!("{} played, last {}", playlog::duration(*secs), when(last)),
            None => "Not played yet".to_string(),
        };
        let stats = match self.about.get(&path).and_then(|a| a.as_ref()).filter(|a| !a.author.is_empty()) {
            Some(a) => format!("{stats}   by {}", a.author),
            None => stats,
        };
        let stats = self.fit(&stats, 15, inner);
        self.text(&stats, x, ty + 25.0, 15, mix(TEXT(), MUTED(), 0.6));

        // Buttons.
        let by = bottom - 50.0;
        let play = Rect::new(x, by, 168.0, 50.0);
        self.prefer_focus(play);
        let mut action = self.play_button(play, &path).then_some(ACT_PLAY);
        let mut bx = play.x + play.w + 12.0;
        let settings = Rect::new(bx, by, 50.0, 50.0);
        if self.round_button(settings, Icon::Settings, TEXT(), "Settings") {
            action = Some(ACT_SETTINGS);
        }
        bx += 60.0;
        let fav = self.meta.is_favourite(&path);
        if self.round_button(Rect::new(bx, by, 50.0, 50.0), Icon::Star, if fav { WARN() } else { alpha(MUTED(), 0.7) }, if fav { "Favourite" } else { "Add to favourites" }) {
            self.meta.toggle_favourite(&path);
        }
        bx += 60.0;
        let more = Rect::new(bx, by, 50.0, 50.0);
        if self.round_button(more, Icon::More, TEXT(), "More") {
            self.game_menu(i, more.x, more.y + more.h + 6.0);
        }
        if is_mouse_button_pressed(MouseButton::Right) && !self.block_input {
            let m = mouse();
            self.game_menu(i, m.x, m.y);
        }

        // Cards, in one or two columns.
        let gap = 18.0;
        let y1 = bottom + 34.0;
        let w = sw - 2.0 * pad;
        let two = w > 760.0;
        let left_w = if two { ((w - gap) * 0.56).round() } else { w };
        let (rx, right_w) = if two { (pad + left_w + gap, w - gap - left_w) } else { (pad, w) };
        let mut ly = y1;
        self.versions_card(i, pad, &mut ly, left_w);
        self.time_card(&path, pad, &mut ly, left_w);
        self.shots_card(i, pad, &mut ly, left_w);
        let mut ry = if two { y1 } else { ly };
        self.compat_card(i, rx, &mut ry, right_w);
        self.about_card(&path, rx, &mut ry, right_w);
        self.page_scroll(0.0, ly.max(ry) - 12.0);

        // Back, over the banner.
        self.nav.layer.set(super::ui::Layer::Fixed);
        let back = Rect::new(18.0, 18.0, 42.0, 42.0);
        let h = self.anim("game-back", (self.hover(back) || self.focused(back)) as u8 as f32);
        rrect(back.x, back.y, back.w, back.h, 21.0, Color::new(0.0, 0.0, 0.0, 0.45 + 0.2 * h));
        icon(Icon::Back, back.x + 21.0, back.y + 21.0, WHITE);
        let back = self.tap(back);
        self.nav.layer.set(super::ui::Layer::Page);
        if back || self.pad_back || (!self.block_input && is_key_pressed(KeyCode::Escape)) {
            self.game_page = None;
            let y = self.library_scroll;
            self.jump_to(y);
            self.nav.focus = None;
            return;
        }
        if let Some(a) = action {
            self.game_action(i, a);
        }
    }

    /// A square button with an icon, and what it does when pointed at.
    fn round_button(&self, r: Rect, i: Icon, c: Color, hint: &str) -> bool {
        let over = self.hover(r) || self.focused(r);
        let h = self.anim(("round", hint), over as u8 as f32);
        rrect(r.x, r.y, r.w, r.h, 13.0, mix(BUTTON(), TEXT(), 0.10 * h));
        icon(i, r.x + r.w / 2.0, r.y + r.h / 2.0, c);
        if h > 0.5 {
            let w = self.text_width(hint, 13) + 18.0;
            let x = (r.x + (r.w - w) / 2.0).min(sw() - w - 8.0);
            rrect(x, r.y - 32.0, w, 25.0, 8.0, alpha(MENU(), (h - 0.5) * 2.0));
            self.text(hint, x + 9.0, r.y - 15.5, 13, alpha(TEXT(), (h - 0.5) * 2.0));
        }
        self.tap(r)
    }

    fn card_title(&self, r: Rect, title: &str) {
        self.bold_text(title, r.x + 22.0, r.y + 34.0, 17, TEXT());
    }

    fn versions_card(&mut self, i: usize, x: f32, y: &mut f32, w: f32) {
        let versions = self.versions_of(i);
        if versions.len() < 2 {
            return;
        }
        // Lay the chips out first, to know the card's height.
        let mut spots = Vec::new();
        let (mut cx, mut cy) = (x + 22.0, 52.0);
        for &k in &versions {
            let label = self.fit(&super::meta::version_label(&self.entries[k].title), 14, w - 80.0);
            let cw = self.bold_width(&label, 14) + 28.0;
            if cx + cw > x + w - 22.0 {
                cx = x + 22.0;
                cy += 42.0;
            }
            spots.push((k, label, Rect::new(cx, *y + cy, cw, 34.0)));
            cx += cw + 8.0;
        }
        let r = Rect::new(x, *y, w, cy + 34.0 + 22.0);
        panel(r, 16.0);
        self.card_title(r, "Versions");
        let mut chosen = None;
        for (k, label, c) in spots {
            let on = k == i;
            let h = self.anim(("version", k), (self.hover(c) || self.focused(c)) as u8 as f32);
            rrect(c.x, c.y, c.w, c.h, 17.0, if on { ACCENT() } else { mix(BUTTON(), TEXT(), 0.08 * h) });
            self.bold_text(&label, c.x + 14.0, c.y + 22.0, 14, if on { super::ui::ON_ACCENT } else { TEXT() });
            if self.tap(c) && !on {
                chosen = Some(k);
            }
        }
        if let Some(k) = chosen {
            let g = super::meta::version_group(&self.entries[k].title);
            let p = self.entries[k].path.clone();
            self.meta.set_preferred(&g, &p);
            self.open_game(k);
        }
        *y += r.h + 18.0;
    }

    fn time_card(&mut self, path: &Path, x: f32, y: &mut f32, w: f32) {
        let r = Rect::new(x, *y, w, 196.0);
        panel(r, 16.0);
        self.card_title(r, "Play time");
        let days = per_day::<14>(&self.sessions, Some(path));
        let key = path.to_string_lossy().to_lowercase();
        let n = self.sessions.iter().filter(|s| s.path.to_string_lossy().to_lowercase() == key).count();
        let two_weeks: u64 = days.iter().sum();
        let note = match n {
            0 => "No sessions yet".to_string(),
            1 => format!("1 session, {} in two weeks", playlog::duration(two_weeks)),
            n => format!("{n} sessions, {} in two weeks", playlog::duration(two_weeks)),
        };
        self.text(&note, r.x + r.w - 22.0 - self.text_width(&note, 14), r.y + 33.0, 14, MUTED());
        self.day_bars(Rect::new(r.x + 16.0, r.y + 60.0, r.w - 32.0, 94.0), &days);
        *y += r.h + 18.0;
    }

    fn shots_card(&mut self, i: usize, x: f32, y: &mut f32, w: f32) {
        let shots = self.page_shots.clone();
        let inner = w - 44.0;
        let gap = 12.0;
        let tw = (inner - 2.0 * gap) / 3.0;
        let th = (tw * 9.0 / 16.0).round();
        let r = Rect::new(x, *y, w, if shots.is_empty() { 88.0 } else { 56.0 + th + 22.0 });
        panel(r, 16.0);
        self.card_title(r, "Screenshots");
        if shots.is_empty() {
            self.text("None yet. Ctrl+F12 in the game takes one.", r.x + 22.0, r.y + 62.0, 14, MUTED());
        } else {
            let label = format!("All {}", shots.len());
            let bw = self.bold_width(&label, 14) + 26.0;
            if self.small_button(Rect::new(r.x + r.w - 22.0 - bw, r.y + 13.0, bw, 30.0), &label) {
                self.run_menu(MenuAction::Screenshots(i));
            }
            for (k, s) in shots.iter().take(3).enumerate() {
                let c = Rect::new(r.x + 22.0 + k as f32 * (tw + gap), r.y + 56.0, tw, th);
                rrect(c.x, c.y, c.w, c.h, 8.0, BG());
                if let Some(t) = self.shot_texture(s) {
                    let h = self.anim(("shot", k), (self.hover(c) || self.focused(c)) as u8 as f32);
                    picture(&t, c, 8.0, mix(Color::new(0.86, 0.86, 0.86, 1.0), WHITE, h));
                }
                if self.tap(c) {
                    super::extras::open_path(s);
                }
            }
        }
        *y += r.h + 18.0;
    }

    pub(super) fn small_button(&self, r: Rect, label: &str) -> bool {
        let h = self.anim(("small", label, r.x as i32), (self.hover(r) || self.focused(r)) as u8 as f32);
        rrect(r.x, r.y, r.w, r.h, 9.0, mix(BUTTON(), TEXT(), 0.08 * h));
        self.bold_text(label, r.x + (r.w - self.bold_width(label, 14)) / 2.0, r.y + r.h / 2.0 + 5.0, 14, TEXT());
        self.tap(r)
    }

    fn compat_card(&mut self, i: usize, x: f32, y: &mut f32, w: f32) {
        let path = self.entries[i].path.clone();
        let checking = self.checking.contains(&path);
        let compat = self.meta.get(&path).compat;
        let features: Vec<String> = compat.as_ref().filter(|c| c.unsupported > 0).map(|c| c.details.split(';').map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).collect()).unwrap_or_default();
        let shown = features.len().min(5);
        let r = Rect::new(x, *y, w, 128.0 + if shown > 0 { shown as f32 * 22.0 + 8.0 } else { 0.0 });
        panel(r, 16.0);
        self.card_title(r, "Compatibility");
        let (line, colour) = match (checking, &compat) {
            (true, _) => ("Trying every screen...".to_string(), ACCENT()),
            (_, Some(c)) if c.unsupported == 0 => (format!("Everything it uses is supported (checked {})", when(&c.checked)), ACCENT()),
            (_, Some(c)) => (format!("{} unsupported feature{} (checked {})", c.unsupported, if c.unsupported == 1 { "" } else { "s" }, when(&c.checked)), WARN()),
            _ => ("Not checked yet: tries every screen of the game".to_string(), MUTED()),
        };
        draw_circle(r.x + 27.0, r.y + 58.5, 4.5, colour);
        let line = self.fit(&line, 14, w - 62.0);
        self.text(&line, r.x + 40.0, r.y + 63.0, 14, mix(TEXT(), MUTED(), 0.35));
        let mut ty = r.y + 86.0;
        for f in features.iter().take(shown) {
            let f = self.fit(f, 13, w - 62.0);
            self.text(&f, r.x + 40.0, ty, 13, MUTED());
            ty += 22.0;
        }
        let by = r.y + r.h - 48.0;
        if self.exists(&path) && self.small_button(Rect::new(r.x + 22.0, by, 104.0, 32.0), if checking { "Checking" } else if compat.is_some() { "Check again" } else { "Check" }) && !checking {
            self.check_compat(i);
        }
        if self.small_button(Rect::new(r.x + 134.0, by, 138.0, 32.0), "Report a problem") {
            self.run_menu(MenuAction::Report(i));
        }
        *y += r.h + 18.0;
    }

    fn about_card(&mut self, path: &Path, x: f32, y: &mut f32, w: f32) {
        let about: Option<About> = self.about.get(path).cloned().flatten();
        let mut rows: Vec<(&str, String)> = Vec::new();
        if let Some(a) = &about {
            rows.push(("Made with", a.engine.clone()));
            rows.push(("Screen", format!("{} x {}, {} frame{}", a.size.0, a.size.1, a.screens, if a.screens == 1 { "" } else { "s" })));
            rows.push(("File size", format!("{:.1} MB", a.bytes as f64 / 1e6)));
        }
        rows.push(("File", path.display().to_string()));
        // Plugin chips, wrapped.
        let mut chips = Vec::new();
        let head = 56.0 + rows.len() as f32 * 26.0;
        let (mut cx, mut cy) = (x + 22.0, head + 38.0);
        if let Some(a) = &about {
            for (name, served) in &a.plugins {
                let name = self.fit(name, 13, w - 90.0);
                let cw = self.text_width(&name, 13) + 32.0;
                if cx + cw > x + w - 22.0 {
                    cx = x + 22.0;
                    cy += 34.0;
                }
                chips.push((name, *served, Rect::new(cx, *y + cy, cw, 27.0)));
                cx += cw + 7.0;
            }
        }
        let h = if chips.is_empty() { head + 8.0 } else { cy + 27.0 + 46.0 };
        let r = Rect::new(x, *y, w, h);
        panel(r, 16.0);
        self.card_title(r, "About");
        let mut ty = r.y + 66.0;
        for (label, value) in rows {
            self.text(label, r.x + 22.0, ty, 14, MUTED());
            let v = if label == "File" { self.fit_left(&value, 14, w - 144.0) } else { self.fit(&value, 14, w - 144.0) };
            self.text(&v, r.x + 118.0, ty, 14, TEXT());
            ty += 26.0;
        }
        if !chips.is_empty() {
            self.bold_text("Plugins", r.x + 22.0, r.y + head + 24.0, 14, TEXT());
            let colour = |s: Served| match s {
                Served::BuiltIn => ACCENT(),
                Served::Itself => Color::new(0.42, 0.62, 1.0, 1.0),
                Served::Missing => WARN(),
            };
            for (name, served, c) in &chips {
                rrect(c.x, c.y, c.w, c.h, 13.5, BUTTON());
                draw_circle(c.x + 13.0, c.y + 13.5, 3.5, colour(*served));
                self.text(name, c.x + 22.0, c.y + 18.0, 13, TEXT());
            }
            // What the colours mean, for those there are.
            let mut lx = r.x + 22.0;
            for (s, l) in [(Served::BuiltIn, "built in"), (Served::Itself, "runs from the game"), (Served::Missing, "not supported")] {
                if chips.iter().any(|c| c.1 == s) {
                    draw_circle(lx + 4.0, r.y + r.h - 22.5, 3.5, colour(s));
                    self.text(l, lx + 13.0, r.y + r.h - 18.0, 13, MUTED());
                    lx += self.text_width(l, 13) + 30.0;
                }
            }
        }
        *y += r.h + 18.0;
    }
}
