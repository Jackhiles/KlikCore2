//! The frame around every page: the sidebar (icons only on smaller windows, a bar at the
//! bottom on phones held upright), its places, the update button and the "more" menu.

use super::ui::{self, alpha, icon, inset, panel, Icon, Layer, ON_ACCENT};
use super::view::{mix, rrect, MenuAction};
use super::*;

/// What the pages in the sidebar show when nothing else is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Home,
    Library,
}

/// The places in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Place {
    Home,
    Library,
    Activity,
    Devices,
    Steam,
    Settings,
}

const WIDE: f32 = 216.0;
const RAIL: f32 = 72.0;
const BAR: f32 = 62.0;

impl Launcher {
    fn places(&self) -> Vec<(Place, Icon, &'static str)> {
        let mut v = vec![(Place::Home, Icon::Home, "Home"), (Place::Library, Icon::Library, "Library"), (Place::Activity, Icon::Activity, "Activity")];
        if self.sync.is_some() {
            v.push((Place::Devices, Icon::Devices, "Devices"));
        }
        if self.has_steam {
            v.push((Place::Steam, Icon::Steam, "Steam games"));
        }
        v.push((Place::Settings, Icon::Settings, "Settings"));
        v
    }

    fn place(&self) -> Place {
        if self.show_log {
            Place::Activity
        } else if self.devices_page {
            Place::Devices
        } else if self.steam_panel {
            Place::Steam
        } else if self.app_settings.is_some() {
            Place::Settings
        } else if self.tab == Tab::Home && self.game_page.is_none() {
            Place::Home
        } else {
            Place::Library
        }
    }

    /// Close whatever page is open, back to the tab (or game page) under it.
    pub(super) fn close_pages(&mut self) {
        self.devices_page = false;
        self.games_chooser = false;
        self.games_from_menu = false;
        self.remote_games_for = None;
        self.steam_panel = false;
        self.settings_panel = None;
        self.app_settings = None;
        self.show_log = false;
        self.extra = None;
        self.collection_input = None;
        self.focused_field = None;
        self.jump_to(0.0);
    }

    pub(super) fn jump_to(&mut self, y: f32) {
        self.scroll = y;
        self.nav.velocity = 0.0;
    }

    pub(super) fn go(&mut self, p: Place) {
        self.close_pages();
        self.game_page = None;
        match p {
            Place::Home => self.tab = Tab::Home,
            Place::Library => self.tab = Tab::Library,
            Place::Activity => self.show_log = true,
            Place::Devices => self.devices_page = true,
            Place::Steam => self.steam_panel = true,
            Place::Settings => self.app_settings = Some(Settings::defaults()),
        }
    }

    /// The controller's shoulder buttons: the place before / after.
    pub(super) fn go_next(&mut self, d: isize) {
        let v = self.places();
        let now = v.iter().position(|p| p.0 == self.place()).unwrap_or(0) as isize;
        self.go(v[(now + d).rem_euclid(v.len() as isize) as usize].0);
        self.nav.focus = None;
    }

    /// Set aside room for the sidebar (or the bottom bar).
    pub(super) fn shell_inset(&self) {
        let (w, h) = (screen_width() / ui_scale(), screen_height() / ui_scale());
        if w < 620.0 && h > w {
            ui::set_inset(0.0, BAR);
        } else {
            ui::set_inset(if w >= 1040.0 { WIDE } else { RAIL }, 0.0);
        }
    }

    fn side_colour() -> Color {
        if light() { Color::new(0.965, 0.967, 0.975, 1.0) } else { Color::new(0.052, 0.055, 0.070, 1.0) }
    }

    /// Drawn after the page, with the camera on the whole window.
    pub(super) fn draw_shell(&mut self) {
        let (left, bottom) = inset();
        ui::set_inset(0.0, 0.0);
        ui::set_ui_camera();
        self.nav.layer.set(Layer::Fixed);
        if bottom > 0.0 {
            self.draw_bottom_bar(bottom);
        } else {
            self.nav.layer.set(Layer::Side);
            self.draw_sidebar(left);
        }
        self.nav.layer.set(Layer::Page);
    }

    fn draw_sidebar(&mut self, w: f32) {
        let h = sh();
        let wide = w > 120.0;
        draw_rectangle(0.0, 0.0, w, h, Self::side_colour());
        draw_line(w - 0.5, 0.0, w - 0.5, h, 1.0, mix(BG(), TEXT(), 0.07));
        if let Some(t) = self.logo() {
            let s = 34.0;
            let x = if wide { 20.0 } else { (w - s) / 2.0 };
            draw_texture_ex(&t, x, 18.0, WHITE, DrawTextureParams { dest_size: Some(vec2(s, s)), ..Default::default() });
        }
        if wide {
            self.bold_text("KlikCore", 64.0, 42.0, 21, TEXT());
        }
        let pad = if wide { 12.0 } else { 10.0 };
        let mut y = 74.0;
        let now = self.place();
        let mut go = None;
        for (p, i, label) in self.places() {
            // Settings sits at the bottom with the rest of the housekeeping.
            let r = if p == Place::Settings { Rect::new(pad, h - 104.0, w - 2.0 * pad, 40.0) } else { Rect::new(pad, y, w - 2.0 * pad, 42.0) };
            if p != Place::Settings {
                y += 46.0;
            }
            if self.nav_item(r, i, label, p == now, wide) {
                go = Some(p);
            }
        }
        if let Some(p) = go {
            self.go(p);
        }
        let more = Rect::new(pad, h - 60.0, w - 2.0 * pad, 40.0);
        if self.nav_item(more, Icon::More, "More", false, wide) {
            self.more_menu(more.x + more.w + 8.0, more.y + more.h);
        }
        // Add games.
        let add = Rect::new(pad, y + 14.0, w - 2.0 * pad, 42.0);
        if self.busy.is_none() || !wide {
            let hover = self.anim(("add", wide), (self.hover(add) || self.focused(add)) as u8 as f32);
            rrect(add.x, add.y, add.w, add.h, 12.0, mix(mix(Self::side_colour(), ACCENT(), 0.16), ACCENT(), hover * 0.18));
            let fg = if light() { mix(ACCENT(), BLACK, 0.45) } else { ACCENT() };
            icon(Icon::Plus, if wide { add.x + 23.0 } else { add.x + add.w / 2.0 }, add.y + 21.0, fg);
            if wide {
                self.bold_text("Add games", add.x + 44.0, add.y + 26.5, 15, fg);
            }
            if self.tap(add) && self.busy.is_none() {
                self.add_menu(add.x + add.w + 8.0, add.y);
            }
        }
        // A newer release.
        if let Some(r) = self.update.clone() {
            let b = Rect::new(pad, h - 164.0, w - 2.0 * pad, 46.0);
            let label = if self.updating { "Updating...".to_string() } else { format!("Update to {}", r.version) };
            rrect(b.x, b.y, b.w, b.h, 12.0, if self.updating { mix(BG(), ACCENT(), 0.4) } else { ACCENT() });
            icon(Icon::Update, if wide { b.x + 23.0 } else { b.x + b.w / 2.0 }, b.y + 23.0, ON_ACCENT);
            if wide {
                let l = self.fit(&label, 15, b.w - 54.0);
                self.bold_text(&l, b.x + 44.0, b.y + 28.5, 15, ON_ACCENT);
            }
            if self.tap(b) && !self.updating {
                self.start_update(r);
            }
        }
        let version = format!("v{}", update::current_version());
        let vw = self.text_width(&version, 11);
        self.text(&version, if wide { 24.0 } else { (w - vw) / 2.0 }, h - 7.0, 11, alpha(MUTED(), 0.8));
    }

    fn nav_item(&self, r: Rect, i: Icon, label: &str, on: bool, wide: bool) -> bool {
        let hover = self.anim(("nav", label), (self.hover(r) || self.focused(r)) as u8 as f32);
        let active = self.anim(("nav-on", label), on as u8 as f32);
        if active > 0.01 || hover > 0.01 {
            rrect(r.x, r.y, r.w, r.h, 11.0, alpha(TEXT(), active * 0.09 + hover * 0.05));
        }
        if active > 0.01 {
            let bh = 20.0 * active;
            rrect(r.x, r.y + (r.h - bh) / 2.0, 3.5, bh, 1.75, alpha(ACCENT(), active));
        }
        let c = mix(mix(MUTED(), TEXT(), 0.25 + 0.5 * hover), TEXT(), active);
        icon(i, if wide { r.x + 24.0 } else { r.x + r.w / 2.0 }, r.y + r.h / 2.0, if on { ACCENT() } else { c });
        if wide {
            let t = |s: &str| self.fit(s, 15, r.w - 56.0);
            if on { self.bold_text(&t(label), r.x + 46.0, r.y + r.h / 2.0 + 5.5, 15, c) } else { self.text(&t(label), r.x + 46.0, r.y + r.h / 2.0 + 5.5, 15, c) }
        }
        self.tap(r)
    }

    fn draw_bottom_bar(&mut self, bh: f32) {
        let (w, h) = (sw(), sh());
        draw_rectangle(0.0, h - bh, w, bh, Self::side_colour());
        draw_line(0.0, h - bh, w, h - bh, 1.0, mix(BG(), TEXT(), 0.08));
        let mut v: Vec<(Option<Place>, Icon, &str)> = self.places().into_iter().filter(|p| p.0 != Place::Steam).map(|(p, i, l)| (Some(p), i, l)).collect();
        v.push((None, Icon::More, "More"));
        let cell = w / v.len() as f32;
        let now = self.place();
        let mut hit = None;
        for (k, (p, i, label)) in v.iter().enumerate() {
            let r = Rect::new(k as f32 * cell, h - bh, cell, bh);
            let on = *p == Some(now);
            let c = if on { ACCENT() } else { MUTED() };
            icon(*i, r.x + cell / 2.0, r.y + 22.0, c);
            let t = self.fit(label, 11, cell - 4.0);
            self.text(&t, r.x + (cell - self.text_width(&t, 11)) / 2.0, r.y + 48.0, 11, c);
            if self.tap(r) {
                hit = Some((*p, r));
            }
        }
        match hit {
            Some((Some(p), _)) => self.go(p),
            Some((None, r)) => self.more_menu(r.x, r.y),
            None => {}
        }
    }

    pub(super) fn add_menu(&mut self, x: f32, y: f32) {
        let mut items = if cfg!(target_os = "android") {
            vec![("Get games from a paired device", MenuAction::GetGames)]
        } else {
            vec![("Add a game...", MenuAction::AddGame), ("Add a folder of games...", MenuAction::AddFolder)]
        };
        if !cfg!(target_os = "android") && self.sync.is_some() {
            items.push(("Get games from a paired device", MenuAction::GetGames));
        }
        if self.has_steam {
            items.push(("Find games in Steam", MenuAction::SteamGames));
        }
        self.open_menu(x, y, items, false);
    }

    fn more_menu(&mut self, x: f32, y: f32) {
        let mut items = Vec::new();
        if inset().1 > 0.0 || sh() > sw() {
            items.push(("Add games from another device", MenuAction::GetGames));
        }
        if !cfg!(target_os = "android") {
            items.push(("Check all games' compatibility", MenuAction::CheckAllCompat));
            items.push(("Tests", MenuAction::Tests));
            items.push(("Open data folder", MenuAction::DataFolder));
        }
        items.push((if self.config.light { "Dark theme" } else { "Light theme" }, MenuAction::Theme));
        self.open_menu(x, y, items, false);
    }

    fn start_update(&mut self, r: update::Release) {
        self.updating = true;
        self.busy = Some(format!("Downloading KlikCore v{}...", r.version));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            #[cfg(target_os = "android")]
            let result = {
                let status = tx.clone();
                update::install_android(&r, move |s| {
                    let _ = status.send(Msg::Status(s));
                })
                .map(|_| std::path::PathBuf::new())
            };
            #[cfg(not(target_os = "android"))]
            let result = update::install(&r);
            let _ = tx.send(Msg::UpdateInstalled(result));
        });
    }

    /// With a controller: what its buttons do here, at the bottom right of the page.
    pub(super) fn draw_pad_hints(&self) {
        if !self.nav.on || self.pad_seen + 30.0 < get_time() || self.menu.is_some() {
            return;
        }
        let games = self.library_view() || self.home_view();
        let mut hints = vec![("A", "Select")];
        if games {
            hints.push(("X", "Play"));
            hints.push(("Y", "Settings"));
        }
        hints.push(("B", "Back"));
        hints.push(("LB RB", "Switch page"));
        let w: f32 = hints.iter().map(|(b, l)| self.bold_width(b, 12) + 16.0 + self.text_width(l, 13) + 22.0).sum::<f32>() + 6.0;
        let r = Rect::new(sw() - w - 16.0, sh() - 46.0, w, 34.0);
        panel(r, 17.0);
        let mut x = r.x + 12.0;
        for (b, l) in hints {
            let bw = self.bold_width(b, 12) + 12.0;
            rrect(x, r.y + 7.0, bw, 20.0, 10.0, mix(CARD(), TEXT(), 0.18));
            self.bold_text(b, x + 6.0, r.y + 21.5, 12, TEXT());
            x += bw + 6.0;
            self.text(l, x, r.y + 21.5, 13, MUTED());
            x += self.text_width(l, 13) + 20.0;
        }
    }
}
