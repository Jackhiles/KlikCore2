//! The Home page: the game to go on with, recent and favourite games, the week's play.

use super::shell::Tab;
use super::ui::{alpha, icon, panel, picture, rgradient, rgradient_h, shadow, Icon, ON_ACCENT};
use super::view::{mix, rrect, CardHit, ACT_PLAY};
use super::*;

const PAD: f32 = 32.0;

/// Seconds played on each of the last `N` days, today last.
pub(super) fn per_day<const N: usize>(sessions: &[playlog::Session], game: Option<&Path>) -> [u64; N] {
    let today = chrono::Local::now().date_naive();
    let key = game.map(|g| g.to_string_lossy().to_lowercase());
    let mut days = [0u64; N];
    for s in sessions.iter().filter(|s| key.as_ref().is_none_or(|k| s.path.to_string_lossy().to_lowercase() == *k)) {
        if let Ok(d) = chrono::NaiveDate::parse_from_str(s.started.get(..10).unwrap_or(""), "%Y-%m-%d") {
            let ago = (today - d).num_days();
            if (0..N as i64).contains(&ago) {
                days[N - 1 - ago as usize] += s.seconds;
            }
        }
    }
    days
}

/// "today", "yesterday", "3 days ago", or the date.
pub(super) fn when(started: &str) -> String {
    let Ok(d) = chrono::NaiveDate::parse_from_str(started.get(..10).unwrap_or(""), "%Y-%m-%d") else { return started.to_string() };
    match (chrono::Local::now().date_naive() - d).num_days() {
        0 => "today".into(),
        1 => "yesterday".into(),
        n @ 2..=13 => format!("{n} days ago"),
        _ => d.format("%-d %B %Y").to_string(),
    }
}

impl Launcher {
    pub(super) fn draw_home(&mut self) {
        // Typing looks for a game.
        if !self.block_input {
            let mut typed = String::new();
            while let Some(c) = get_char_pressed() {
                if !c.is_control() && !(c == ' ' && typed.is_empty()) {
                    typed.push(c);
                }
            }
            if !typed.is_empty() {
                self.search = typed;
                self.tab = Tab::Library;
                self.jump_to(0.0);
            }
        }
        if self.entries.is_empty() {
            return self.draw_empty(sw(), sh());
        }
        let filter = std::mem::take(&mut self.config.filter);
        let search = std::mem::take(&mut self.search);
        let sort = std::mem::replace(&mut self.config.sort, 0);
        let all = self.visible();
        self.config.filter = filter;
        self.search = search;
        self.config.sort = sort;
        let last = |i: usize| self.totals.get(&self.entries[i].path.to_string_lossy().to_lowercase()).map(|t| t.1.clone());
        let mut played: Vec<usize> = all.iter().copied().filter(|&i| last(i).is_some()).collect();
        played.sort_by_key(|&i| std::cmp::Reverse(last(i)));
        let fresh: Vec<usize> = all.iter().copied().filter(|&i| last(i).is_none()).collect();
        let favourites: Vec<usize> = all.iter().copied().filter(|&i| self.meta.is_favourite(&self.entries[i].path)).collect();

        let (sw, sh) = (sw(), sh());
        let pad = if sw < 620.0 { 16.0 } else { PAD };
        let w = sw - 2.0 * pad;
        let mut y = 24.0 - self.scroll;
        let mut action = None;
        if let Some(&i) = played.first().or(all.first()) {
            let r = Rect::new(pad, y, w, (sh * 0.46).clamp(230.0, 380.0));
            action = action.or(self.hero(i, r, !played.is_empty()));
            y += r.h + 34.0;
        }
        for (title, list) in [("Jump back in", played.get(1..).unwrap_or(&[])), ("Favourites", &favourites[..]), ("Not played yet", &fresh[..])] {
            if list.is_empty() {
                continue;
            }
            action = action.or(self.shelf(title, list, pad, &mut y, w));
        }
        self.week(pad, &mut y, w);
        self.page_scroll(0.0, y - 16.0);
        if let Some((i, a)) = action {
            self.card_action(i, a);
        }
    }

    pub(super) fn card_action(&mut self, i: usize, a: CardHit) {
        self.selected = Some(i);
        match a {
            CardHit::Open => self.open_game(i),
            CardHit::Play => self.game_action(i, ACT_PLAY),
            CardHit::Star => {
                let p = self.entries[i].path.clone();
                self.meta.toggle_favourite(&p);
            }
            CardHit::Menu(x, y) => self.game_menu(i, x, y),
        }
    }

    /// The big banner of one game.
    fn hero(&mut self, i: usize, r: Rect, played: bool) -> Option<(usize, CardHit)> {
        let path = self.entries[i].path.clone();
        shadow(r, 20.0, 26.0, 0.35);
        rrect(r.x, r.y, r.w, r.h, 20.0, CARD());
        let (cover, hero) = self.art_for(i);
        if let Some(t) = hero.or(cover) {
            picture(&t, r, 20.0, WHITE);
        }
        // Dark towards the words, whatever the theme: they are white.
        rgradient_h(r, 20.0, Color::new(0.02, 0.02, 0.035, 0.88), Color::new(0.02, 0.02, 0.035, 0.05));
        rgradient(r, 20.0, Color::new(0.02, 0.02, 0.035, 0.0), Color::new(0.02, 0.02, 0.035, 0.6));
        let x = r.x + if r.w < 520.0 { 22.0 } else { 38.0 };
        let inner = (r.w - 2.0 * (x - r.x)).min(620.0);
        let lines = self.wrap(&self.entries[i].title, 38, inner, 2);
        let stats = match self.totals.get(&path.to_string_lossy().to_lowercase()) {
            Some((secs, last)) => format!("{} played, last {}", playlog::duration(*secs), when(last)),
            None => "Not played yet".to_string(),
        };
        let mut ty = r.y + r.h - 112.0 - lines.len() as f32 * 44.0;
        self.bold_text(if played { "CONTINUE PLAYING" } else { "START HERE" }, x, ty - 8.0, 13, ACCENTS[self.config.accent as usize % ACCENTS.len()].1);
        for l in &lines {
            ty += 44.0;
            self.bold_text(l, x, ty - 8.0, 38, WHITE);
        }
        self.text(&stats, x, ty + 16.0, 15, Color::new(1.0, 1.0, 1.0, 0.72));
        let by = r.y + r.h - 70.0;
        let play = Rect::new(x, by, 150.0, 48.0);
        self.prefer_focus(play);
        let hit = self.play_button(play, &path);
        let more = Rect::new(x + 162.0, by, 118.0, 48.0);
        let h = self.anim("hero-more", (self.hover(more) || self.focused(more)) as u8 as f32);
        rrect(more.x, more.y, more.w, more.h, 13.0, Color::new(1.0, 1.0, 1.0, 0.14 + 0.1 * h));
        self.bold_text("Details", more.x + (more.w - self.bold_width("Details", 16)) / 2.0, more.y + 30.0, 16, WHITE);
        if hit {
            Some((i, CardHit::Play))
        } else if self.tap(more) || self.tap_area(r) {
            Some((i, CardHit::Open))
        } else {
            None
        }
    }

    /// The Play button (or why it can't be).
    pub(super) fn play_button(&mut self, r: Rect, path: &Path) -> bool {
        let missing = !self.exists(path);
        let running = self.running.iter().any(|(p, _)| p == path);
        let label = if missing { "File missing" } else if running { "Running" } else { "Play" };
        let able = !missing && !running;
        let h = self.anim(("play", path), (able && (self.hover(r) || self.focused(r))) as u8 as f32);
        if able {
            shadow(r, 13.0, 14.0 + 6.0 * h, 0.35);
            let c = mix(ACCENT(), WHITE, 0.14 * h);
            rgradient(r, 13.0, mix(c, WHITE, 0.10), c);
        } else {
            rrect(r.x, r.y, r.w, r.h, 13.0, mix(BUTTON(), MUTED(), 0.15));
        }
        let size = if r.w < 130.0 { 15 } else { 17 };
        let tw = self.bold_width(label, size);
        let x = r.x + (r.w - tw - if able { 22.0 } else { 0.0 }) / 2.0;
        if able {
            icon(Icon::Play, x + 5.0, r.y + r.h / 2.0, ON_ACCENT);
        }
        self.bold_text(label, x + if able { 22.0 } else { 0.0 }, r.y + r.h / 2.0 + 6.0, size, if able { ON_ACCENT } else { MUTED() });
        self.tap(r) && able
    }

    /// A titled row of covers: as many as fit, with "See all" for the rest.
    fn shelf(&mut self, title: &str, list: &[usize], x: f32, y: &mut f32, w: f32) -> Option<(usize, CardHit)> {
        self.bold_text(title, x, *y + 18.0, 21, TEXT());
        let gap = 18.0;
        let min = if w < 560.0 { 112.0 } else { 148.0 };
        let cols = (((w + gap) / (min + gap)).floor() as usize).clamp(2, 9);
        let cw = ((w - gap * (cols - 1) as f32) / cols as f32).min(190.0);
        if list.len() > cols {
            let all = Rect::new(x + w - 76.0, *y - 2.0, 76.0, 28.0);
            let h = self.anim(("see", title), (self.hover(all) || self.focused(all)) as u8 as f32);
            rrect(all.x, all.y, all.w, all.h, 14.0, alpha(TEXT(), 0.05 + 0.06 * h));
            self.bold_text("See all", all.x + (all.w - self.bold_width("See all", 13)) / 2.0, all.y + 18.5, 13, mix(MUTED(), TEXT(), h));
            if self.tap(all) {
                self.config.filter = if title == "Favourites" { "fav".into() } else { String::new() };
                self.config.save();
                self.search.clear();
                self.tab = Tab::Library;
                self.jump_to(0.0);
            }
        }
        *y += 36.0;
        let ch = (cw * 1.5).round();
        let mut hit = None;
        for (k, &i) in list.iter().take(cols).enumerate() {
            let r = Rect::new(x + k as f32 * (cw + gap), *y, cw, ch);
            if let Some(a) = self.cover_card(i, r, title) {
                hit = Some((i, a));
            }
        }
        *y += ch + 80.0;
        hit
    }

    /// The last seven days: tiles and a bar for each day.
    fn week(&mut self, x: f32, y: &mut f32, w: f32) {
        let days = per_day::<14>(&self.sessions, None);
        let this: u64 = days[7..].iter().sum();
        let before: u64 = days[..7].iter().sum();
        let total: u64 = self.sessions.iter().map(|s| s.seconds).sum();
        self.bold_text("Your week", x, *y + 18.0, 21, TEXT());
        *y += 36.0;
        let r = Rect::new(x, *y, w, 150.0);
        panel(r, 16.0);
        let change = match (this, before) {
            (0, 0) => "Nothing played in two weeks".to_string(),
            (t, 0) if t > 0 => "Nothing the week before".to_string(),
            (t, b) if t >= b => format!("{} more than the week before", playlog::duration(t - b)),
            (t, b) => format!("{} less than the week before", playlog::duration(b - t)),
        };
        let narrow = w < 620.0;
        self.bold_text(&playlog::duration(this), r.x + 24.0, r.y + 56.0, 34, TEXT());
        self.text(&change, r.x + 24.0, r.y + 82.0, 14, MUTED());
        let line = format!("{} in all, {} games", playlog::duration(total), self.entries.len());
        self.text(&line, r.x + 24.0, r.y + 118.0, 14, MUTED());
        if !narrow {
            let area = Rect::new(r.x + r.w - 24.0 - 330.0, r.y + 22.0, 330.0, 84.0);
            self.day_bars(area, &days[7..]);
        }
        *y += r.h + 24.0;
    }

    /// One bar a day, with the weekday under it; today last.
    pub(super) fn day_bars(&self, r: Rect, days: &[u64]) {
        use chrono::Datelike;
        let peak = days.iter().copied().max().unwrap_or(0).max(60) as f32;
        let cell = r.w / days.len() as f32;
        let today = chrono::Local::now().date_naive();
        let bw = (cell * 0.56).min(26.0);
        for (k, &d) in days.iter().enumerate() {
            let cx = r.x + (k as f32 + 0.5) * cell;
            rrect(cx - bw / 2.0, r.y, bw, r.h, 5.0, alpha(TEXT(), 0.045));
            if d > 0 {
                let h = (r.h * d as f32 / peak).max(6.0);
                rrect(cx - bw / 2.0, r.y + r.h - h, bw, h, 5.0, ACCENT());
            }
            let date = today - chrono::Duration::days((days.len() - 1 - k) as i64);
            let l = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"][date.weekday().num_days_from_monday() as usize];
            let last = k + 1 == days.len();
            self.text(l, cx - self.text_width(l, 12) / 2.0, r.y + r.h + 18.0, 12, if last { TEXT() } else { MUTED() });
            if self.hover(Rect::new(cx - cell / 2.0, r.y, cell, r.h)) && d > 0 {
                let t = playlog::duration(d);
                let tw = self.bold_width(&t, 12) + 14.0;
                rrect(cx - tw / 2.0, r.y - 10.0, tw, 22.0, 7.0, mix(TEXT(), BG(), 0.05));
                self.bold_text(&t, cx - tw / 2.0 + 7.0, r.y + 5.5, 12, BG());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_dates() {
        let now = chrono::Local::now();
        let at = |ago: i64, secs, p: &str| playlog::Session {
            started: (now - chrono::Duration::days(ago)).format("%Y-%m-%d %H:%M").to_string(),
            seconds: secs,
            path: p.into(),
            title: String::new(),
        };
        let all = [at(0, 60, "/a"), at(0, 30, "/b"), at(2, 10, "/A"), at(9, 5, "/a")];
        assert_eq!(per_day::<3>(&all, None), [10, 0, 90]);
        assert_eq!(per_day::<3>(&all, Some(Path::new("/a"))), [10, 0, 60]);
        assert_eq!(when(&all[0].started), "today");
        assert_eq!(when(&all[2].started), "2 days ago");
        assert_eq!(when("2020-03-01 10:00"), "1 March 2020");
    }
}
