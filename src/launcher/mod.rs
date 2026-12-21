//! The game launcher shown when KlikCore is started without a game: a library of game
//! files with Play, desktop-shortcut and remove buttons. Games run in their own process.

mod about;
mod covers;
mod devices;
pub mod library;
pub mod steam;
pub mod steam_shortcuts;
mod art;
pub mod update;
pub mod upscale;
mod extras;
mod game_page;
mod home;
mod meta;
mod pages;
mod pointer;
mod shell;
mod ui;
mod view;
use view::Menu;

/// File / folder pickers.
mod dialogs {
    use std::path::PathBuf;

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn pick_game() -> Option<PathBuf> {
        rfd::FileDialog::new()
            .set_title("Choose a Fusion game")
            .add_filter("Fusion games", &["exe", "ccn", "dat"])
            .pick_file()
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn pick_image() -> Option<PathBuf> {
        rfd::FileDialog::new().set_title("Choose a picture").add_filter("Pictures", &["png", "jpg", "jpeg"]).pick_file()
    }

    #[cfg(target_os = "android")]
    pub fn pick_image() -> Option<PathBuf> {
        None
    }

    #[cfg(target_os = "linux")]
    pub fn pick_image() -> Option<PathBuf> {
        run(
            &["--title", "Choose a picture", "--getopenfilename", ".", "*.png *.jpg *.jpeg"],
            &["--file-selection", "--title=Choose a picture", "--file-filter=Pictures | *.png *.jpg *.jpeg"],
        )
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub fn pick_folder() -> Option<PathBuf> {
        rfd::FileDialog::new().set_title("Choose a folder with games").pick_folder()
    }

    /// Android has no file picker: games are found in `library::game_folders()` instead.
    #[cfg(target_os = "android")]
    pub fn pick_game() -> Option<PathBuf> {
        None
    }

    #[cfg(target_os = "android")]
    pub fn pick_folder() -> Option<PathBuf> {
        None
    }

    /// Ask the desktop's own picker: kdialog (KDE, e.g. Steam Deck desktop mode) or zenity.
    #[cfg(target_os = "linux")]
    fn run(kdialog: &[&str], zenity: &[&str]) -> Option<PathBuf> {
        for (cmd, args) in [("kdialog", kdialog), ("zenity", zenity)] {
            if let Ok(out) = std::process::Command::new(cmd).args(args).output() {
                let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return (out.status.success() && !p.is_empty()).then(|| PathBuf::from(p));
            }
        }
        None
    }

    #[cfg(target_os = "linux")]
    pub fn pick_game() -> Option<PathBuf> {
        run(
            &["--title", "Choose a Fusion game", "--getopenfilename", ".", "*.exe *.ccn *.dat"],
            &["--file-selection", "--title=Choose a Fusion game", "--file-filter=Fusion games | *.exe *.ccn *.dat"],
        )
    }

    #[cfg(target_os = "linux")]
    pub fn pick_folder() -> Option<PathBuf> {
        run(
            &["--title", "Choose a folder with games", "--getexistingdirectory", "."],
            &["--file-selection", "--directory", "--title=Choose a folder with games"],
        )
    }
}
pub mod playlog;

use crate::render::settings::{Filter, Scaling, Settings};
use library::Entry;
use macroquad::prelude::*;
use pointer::{is_mouse_button_down, is_mouse_button_pressed, is_mouse_button_released, mouse_position};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

/// Launcher colours: dark or light, with an accent colour (Settings).
static THEME_LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static THEME_ACCENT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Accent colours offered in Settings (mint matches the icon).
const ACCENTS: [(&str, Color); 5] = [
    ("Mint", Color::new(0.24, 0.86, 0.68, 1.0)),
    ("Blue", Color::new(0.38, 0.62, 1.0, 1.0)),
    ("Purple", Color::new(0.66, 0.50, 1.0, 1.0)),
    ("Orange", Color::new(1.0, 0.62, 0.28, 1.0)),
    ("Pink", Color::new(1.0, 0.50, 0.72, 1.0)),
];

fn light() -> bool {
    THEME_LIGHT.load(std::sync::atomic::Ordering::Relaxed)
}

#[allow(non_snake_case)]
fn BG() -> Color {
    if light() { Color::new(0.935, 0.94, 0.955, 1.0) } else { Color::new(0.038, 0.041, 0.054, 1.0) }
}
/// Panels and the details pane.
#[allow(non_snake_case)]
fn CARD() -> Color {
    if light() { Color::new(1.0, 1.0, 1.0, 1.0) } else { Color::new(0.078, 0.083, 0.105, 1.0) }
}
#[allow(non_snake_case)]
fn TEXT() -> Color {
    if light() { Color::new(0.09, 0.09, 0.12, 1.0) } else { Color::new(0.94, 0.94, 0.96, 1.0) }
}
#[allow(non_snake_case)]
fn MUTED() -> Color {
    if light() { Color::new(0.40, 0.41, 0.47, 1.0) } else { Color::new(0.55, 0.58, 0.66, 1.0) }
}
#[allow(non_snake_case)]
fn ACCENT() -> Color {
    let a = ACCENTS[THEME_ACCENT.load(std::sync::atomic::Ordering::Relaxed) as usize % ACCENTS.len()].1;
    // A little deeper on white, so text and bars on it stay readable.
    if light() { Color::new(a.r * 0.85, a.g * 0.85, a.b * 0.85, 1.0) } else { a }
}
#[allow(non_snake_case)]
fn BUTTON() -> Color {
    if light() { Color::new(0.86, 0.86, 0.89, 1.0) } else { Color::new(0.135, 0.143, 0.178, 1.0) }
}
/// Pop-up menus and toasts.
#[allow(non_snake_case)]
fn MENU() -> Color {
    if light() { Color::new(0.98, 0.98, 0.99, 1.0) } else { Color::new(0.115, 0.122, 0.155, 1.0) }
}
#[allow(non_snake_case)]
fn DANGER() -> Color {
    Color::new(0.94, 0.38, 0.35, 1.0)
}
#[allow(non_snake_case)]
fn WARN() -> Color {
    if light() { Color::new(0.86, 0.55, 0.10, 1.0) } else { Color::new(0.96, 0.73, 0.30, 1.0) }
}

/// Space kept free at the bottom of panels (toasts appear there).
const STATUS_H: f32 = 30.0;

/// Interface scale: phones draw the launcher larger (about 432 units on the short side,
/// rendered at full resolution so text stays sharp); 1 on desktops.
/// `KLIKCORE_UI_SCALE` overrides it (testing).
pub(crate) fn ui_scale() -> f32 {
    if let Some(s) = std::env::var("KLIKCORE_UI_SCALE").ok().and_then(|v| v.parse::<f32>().ok()) {
        return s.clamp(0.5, 4.0);
    }
    let base = if cfg!(target_os = "android") {
        (screen_width().min(screen_height()) / 432.0).clamp(1.0, 3.0)
    } else {
        1.0
    };
    // The "Interface size" setting (percent; 100 = automatic), and TV mode on top.
    let tv = if TV_MODE.load(std::sync::atomic::Ordering::Relaxed) { 1.6 } else { 1.0 };
    base * UI_SIZE.load(std::sync::atomic::Ordering::Relaxed) as f32 / 100.0 * tv
}

/// TV mode is on (big interface, fullscreen; for a TV or the Steam Deck's Gaming Mode).
static TV_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The launcher's "Interface size" setting, in percent.
static UI_SIZE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);

/// Interface sizes offered in Settings (percent).
const UI_SIZES: [u32; 4] = [100, 125, 150, 175];

/// The page's size (the window without the sidebar), and the pointer on it, in interface
/// units.
pub(crate) fn sw() -> f32 {
    screen_width() / ui_scale() - ui::inset().0
}

pub(crate) fn sh() -> f32 {
    screen_height() / ui_scale() - ui::inset().1
}

pub(crate) fn mouse() -> Vec2 {
    pointer_at() - vec2(ui::inset().0, 0.0)
}

/// The pointer from the window's corner, whatever is being drawn.
fn pointer_at() -> Vec2 {
    Vec2::from(mouse_position()) / ui_scale()
}

/// KlikCore's icon (assets/icon, drawn by make_icon.py) and the launcher's UI font
/// (Inter, SIL Open Font License; see assets/fonts).
pub const ICON_PNG: &[u8] = include_bytes!("../../assets/icon/klikcore-256.png");
pub(crate) const FONT_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");
pub(crate) const FONT_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");

/// The icon decoded to 256 x 256 RGBA.
pub fn icon_image() -> Option<crate::ctf_loader::icon::IconImage> {
    let dec = png::Decoder::new(std::io::Cursor::new(ICON_PNG));
    let mut r = dec.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).ok()?;
    (info.color_type == png::ColorType::Rgba).then(|| crate::ctf_loader::icon::IconImage {
        width: info.width,
        height: info.height,
        rgba: buf[..(info.width * info.height * 4) as usize].to_vec(),
    })
}

/// Window / taskbar icon in the sizes the window system wants.
pub fn window_icon() -> Option<macroquad::miniquad::conf::Icon> {
    let img = icon_image()?;
    let mut icon = macroquad::miniquad::conf::Icon::miniquad_logo();
    icon.small.copy_from_slice(&img.resized(16));
    icon.medium.copy_from_slice(&img.resized(32));
    icon.big.copy_from_slice(&img.resized(64));
    Some(icon)
}

pub fn window_conf() -> Conf {
    let icon = window_icon();
    // Testing: KLIKCORE_LAUNCHER_SIZE=<width>x<height>.
    let asked = std::env::var("KLIKCORE_LAUNCHER_SIZE").ok();
    let size = asked.and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))).unwrap_or((1200, 760));
    Conf {
        window_title: "KlikCore 2".into(),
        icon,
        window_width: size.0,
        window_height: size.1,
        // Smooth edges on the icons' lines and circles.
        sample_count: 4,
        window_resizable: true,
        high_dpi: false,
        ..Default::default()
    }
}

/// Command-line options typed in a game's launch options: split on spaces, with "double
/// quotes" around options that contain spaces.
fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Launcher-wide options in `<data dir>\KlikCore\launcher.ini`.
#[derive(Debug, Clone)]
struct LauncherConfig {
    /// Copy Steam games into `storage` instead of linking them where Steam installed them.
    steam_copy: bool,
    storage: PathBuf,
    /// Don't offer to add KlikCore itself to Steam.
    steam_self_never: bool,
    /// Show the game being played in Discord (Rich Presence).
    discord: bool,
    /// Look for a newer KlikCore when the launcher opens.
    update_check: bool,
    /// Interface size in percent (one of `UI_SIZES`).
    ui_size: u32,
    /// Library order: 0 recently played, 1 name, 2 most played.
    sort: u8,
    /// Library filter: "" all, "fav", "steam", or "c:<collection>".
    filter: String,
    /// The version whose "what's new" was shown.
    last_seen_version: String,
    /// TV mode: 0 off, 1 on, 2 in Steam's Gaming Mode.
    tv: u8,
    /// The tests page's folder (default: Ctrl+R recordings).
    tests_dir: Option<PathBuf>,
    /// Folders scanned for new games when the launcher starts.
    watch_dirs: Vec<PathBuf>,
    /// Light theme, and the accent colour (index into `ACCENTS`).
    light: bool,
    accent: u8,
    /// The library as a list instead of covers.
    list: bool,
}

impl LauncherConfig {
    /// TV mode applies now.
    fn tv_active(&self) -> bool {
        self.tv == 1 || (self.tv == 2 && steam_shortcuts::in_gaming_mode())
    }
}

impl LauncherConfig {
    fn file() -> PathBuf {
        library::data_dir().join("launcher.ini")
    }

    fn load() -> Self {
        let mut c = Self {
            steam_copy: false,
            storage: library::games_storage_dir(),
            steam_self_never: false,
            discord: true,
            update_check: true,
            ui_size: 100,
            sort: 0,
            filter: String::new(),
            last_seen_version: String::new(),
            tv: 2,
            tests_dir: None,
            watch_dirs: Vec::new(),
            light: false,
            accent: 0,
            list: false,
        };
        if let Ok(text) = std::fs::read_to_string(Self::file()) {
            for line in text.lines() {
                match line.split_once('=') {
                    Some(("steam_mode", v)) => c.steam_copy = v.trim() == "copy",
                    Some(("storage", v)) if !v.trim().is_empty() => c.storage = PathBuf::from(v.trim()),
                    Some(("add_self_to_steam", v)) => c.steam_self_never = v.trim() == "never",
                    Some(("discord", v)) => c.discord = v.trim() != "off",
                    Some(("update_check", v)) => c.update_check = v.trim() != "off",
                    Some(("ui_size", v)) => c.ui_size = v.trim().parse::<u32>().ok().filter(|s| UI_SIZES.contains(s)).unwrap_or(100),
                    Some(("sort", v)) => c.sort = v.trim().parse::<u8>().unwrap_or(0).min(2),
                    Some(("filter", v)) => c.filter = v.trim().to_string(),
                    Some(("last_seen_version", v)) => c.last_seen_version = v.trim().to_string(),
                    Some(("tv_mode", v)) => c.tv = v.trim().parse::<u8>().unwrap_or(2).min(2),
                    Some(("tests_dir", v)) if !v.trim().is_empty() => c.tests_dir = Some(PathBuf::from(v.trim())),
                    Some(("theme", v)) => c.light = v.trim() == "light",
                    Some(("accent", v)) => c.accent = v.trim().parse::<u8>().unwrap_or(0) % ACCENTS.len() as u8,
                    Some(("view", v)) => c.list = v.trim() == "list",
                    Some(("watch_dirs", v)) => c.watch_dirs = v.split('|').map(str::trim).filter(|d| !d.is_empty()).map(PathBuf::from).collect(),
                    _ => {}
                }
            }
        }
        UI_SIZE.store(c.ui_size, std::sync::atomic::Ordering::Relaxed);
        TV_MODE.store(c.tv_active(), std::sync::atomic::Ordering::Relaxed);
        c.apply_theme();
        c
    }

    fn apply_theme(&self) {
        THEME_LIGHT.store(self.light, std::sync::atomic::Ordering::Relaxed);
        THEME_ACCENT.store(self.accent, std::sync::atomic::Ordering::Relaxed);
    }

    fn save(&self) {
        let text = format!(
            "[launcher]\nsteam_mode={}\nstorage={}\nadd_self_to_steam={}\ndiscord={}\nupdate_check={}\nui_size={}\nsort={}\nfilter={}\nlast_seen_version={}\ntv_mode={}\ntests_dir={}\nwatch_dirs={}\ntheme={}\naccent={}\nview={}\n",
            if self.steam_copy { "copy" } else { "link" },
            self.storage.display(),
            if self.steam_self_never { "never" } else { "ask" },
            if self.discord { "on" } else { "off" },
            if self.update_check { "on" } else { "off" },
            self.ui_size,
            self.sort,
            self.filter,
            self.last_seen_version,
            self.tv,
            self.tests_dir.as_ref().map(|d| d.display().to_string()).unwrap_or_default(),
            self.watch_dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join("|"),
            if self.light { "light" } else { "dark" },
            self.accent,
            if self.list { "list" } else { "covers" }
        );
        self.apply_theme();
        TV_MODE.store(self.tv_active(), std::sync::atomic::Ordering::Relaxed);
        UI_SIZE.store(self.ui_size, std::sync::atomic::Ordering::Relaxed);
        let _ = std::fs::create_dir_all(library::data_dir());
        let _ = std::fs::write(Self::file(), text);
    }
}

enum Msg {
    Found(Entry),
    Status(String),
    Done(String),
    /// AI upscale progress: the status line and how far through (0-1) when known.
    UpscaleProgress(String, Option<f32>),
    UpdateAvailable(update::Release),
    /// An AI upscale pack finished (or failed): the message to show.
    Upscaled(String),
    /// Steam is open and has no KlikCore shortcut: offer to add one.
    OfferSteamShortcut,
    /// A line for the Steam panel's results.
    SteamLine(String),
    UpdateInstalled(Result<PathBuf, String>),
    /// Cover / hero images decoded by the art worker.
    Art(covers::Art),
    /// What a game is made of, for its page (None: it couldn't be read).
    About(PathBuf, Option<about::About>),
    /// A compatibility check finished (None: it couldn't run).
    Compat(PathBuf, Option<meta::Compat>),
    /// This version's release notes, to show once.
    WhatsNew(String),
    /// A scenario ran: passed, output.
    TestResult(PathBuf, bool, String),
}

struct Launcher {
    entries: Vec<Entry>,
    icons: HashMap<PathBuf, Option<Texture2D>>,
    font: Option<Font>,
    /// Title and button labels.
    bold: Option<Font>,
    logo: Option<Texture2D>,
    scroll: f32,
    status: Option<(String, f64)>,
    busy: Option<String>,
    /// The AI upscale job: how far through (0-1) and when it started (for time left).
    upscale_progress: Option<(f32, f64)>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    /// The tab showing, and the game whose page is open over it.
    tab: shell::Tab,
    game_page: Option<usize>,
    /// When the game page opened (a second click right after plays).
    opened_at: f64,
    /// The open game page's screenshots.
    page_shots: Vec<PathBuf>,
    about: HashMap<PathBuf, Option<about::About>>,
    /// Where the library was scrolled to when a game was opened.
    library_scroll: f32,
    nav: ui::Nav,
    /// Files seen on disk, and when they were looked for.
    present: HashMap<PathBuf, (bool, f64)>,
    /// When a controller was last used.
    pad_seen: f64,
    script: Vec<String>,
    script_next: f64,
    solid: Option<Material>,
    /// The page showing, and since when.
    page_was: (u8, usize),
    page_since: f64,
    /// Play sessions (re-read when the log file changes).
    sessions: Vec<playlog::Session>,
    totals: HashMap<String, (u64, String)>,
    log_stamp: Option<std::time::SystemTime>,
    next_log_check: f64,
    /// Showing the play log instead of the library.
    show_log: bool,
    /// Settings panel open for a game: (library index, its settings).
    settings_panel: Option<(usize, Settings)>,
    /// Settings panel save row: cached status line, and a copy waiting for a second click.
    saves_status: Option<(usize, String)>,
    saves_confirm: Option<crate::runtime::save_sync::Direction>,
    /// The Settings page is open: the game defaults being edited.
    app_settings: Option<Settings>,
    /// The Steam games panel is open.
    steam_panel: bool,
    steam_lines: Vec<String>,
    config: LauncherConfig,
    /// A newer release, once the background check found one.
    update: Option<update::Release>,
    updating: bool,
    /// The game an AI upscale pack is being made for (one at a time).
    upscaling: Option<PathBuf>,
    /// Gamepad navigation: selected card, and this frame's button presses.
    pad: crate::render::pad_source::PadReader,
    pad_held: std::collections::HashSet<gilrs::Button>,
    selected: Option<usize>,
    pad_back: bool,
    pad_a: bool,
    /// Games started from here that are still running. While one is, the controller
    /// belongs to the game (gilrs sees it even when this window is in the background).
    running: Vec<(PathBuf, std::process::Child)>,
    /// Steam is installed (offer "Add to Steam").
    has_steam: bool,
    /// Asking to restart Steam before adding this library entry to it.
    steam_confirm: Option<usize>,
    /// Offering (in the status bar) to add KlikCore itself to Steam.
    steam_offer: bool,
    /// Library artwork: (cover, hero) per game file, and games already asked for.
    art: HashMap<PathBuf, (Option<Texture2D>, Option<Texture2D>)>,
    art_requested: std::collections::HashSet<PathBuf>,
    art_tx: Sender<(PathBuf, String)>,
    /// Typed filter for the library.
    search: String,
    menu: Option<Menu>,
    /// A pop-up menu is open: other buttons ignore the mouse.
    block_input: bool,
    /// Pairing and save sync with other devices on the network.
    sync: Option<crate::sync::Service>,
    devices_page: bool,
    /// Showing a paired device's games (its id).
    remote_games_for: Option<String>,
    /// "Unpair" waiting for a second click (device id).
    unpair_confirm: Option<String>,
    /// Typing a device address on the Devices page.
    addr_input: Option<String>,
    /// "Get games": choosing which paired device to copy from.
    games_chooser: bool,
    /// The games page was opened straight from "Get games" (Back returns to the library).
    games_from_menu: bool,
    /// Where the current press / touch started, whether it became a drag (which scrolls
    /// and cancels taps), and the scroll position when it started.
    /// Where the button went down, from the window's corner: the sidebar and the page
    /// measure from different places.
    press_pos: Option<Vec2>,
    dragging: bool,
    drag_scroll: f32,
    /// Save folders of games running at the last check (to sync when they close).
    sync_running: Vec<String>,
    sync_started: bool,
    /// Android: the game to run in this window (there are no separate processes).
    /// Favourites, collections, compatibility results.
    meta: meta::Meta,
    /// One of the extra pages (collections, screenshots, report, what's new, tests).
    extra: Option<extras::Extra>,
    /// The "new collection" field.
    collection_input: Option<String>,
    /// The text field being typed in (its name) on a settings page.
    focused_field: Option<&'static str>,
    /// Games whose compatibility check is running.
    checking: std::collections::HashSet<PathBuf>,
    /// "Check all games" in progress.
    compat_batch: Option<extras::CompatBatch>,
    tests: extras::Tests,
    /// Screenshot thumbnails, and one waiting for "Delete" to be clicked again.
    shot_textures: HashMap<PathBuf, Option<Texture2D>>,
    shot_delete: Option<PathBuf>,
    /// A snapshot waiting for "Restore" to be clicked again.
    snapshot_confirm: Option<PathBuf>,
    #[cfg(target_os = "android")]
    play_request: Option<PathBuf>,
    /// Android: when to next ask whether a home-screen shortcut requested a game.
    #[cfg(target_os = "android")]
    next_shortcut_check: f64,
}

impl Launcher {
    fn new() -> Self {
        let (tx, rx) = channel();
        let art_out = tx.clone();
        let art_tx = covers::worker(move |a| {
            let _ = art_out.send(Msg::Art(a));
        });
        let font = load_ttf_font_from_bytes(FONT_REGULAR).ok();
        let bold = load_ttf_font_from_bytes(FONT_SEMIBOLD).ok();
        Self {
            entries: library::load(),
            icons: HashMap::new(),
            font,
            bold,
            logo: None,
            scroll: 0.0,
            status: None,
            busy: None,
            upscale_progress: None,
            tx,
            rx,
            tab: shell::Tab::Home,
            game_page: None,
            opened_at: -10.0,
            page_shots: Vec::new(),
            about: HashMap::new(),
            library_scroll: 0.0,
            nav: ui::Nav::default(),
            present: HashMap::new(),
            pad_seen: -100.0,
            script: std::env::var("KLIKCORE_LAUNCHER_STEPS").map(|s| s.split(',').map(str::to_string).collect()).unwrap_or_default(),
            script_next: 1.5,
            solid: ui::solid_material(),
            page_was: (0, 0),
            page_since: 0.0,
            sessions: Vec::new(),
            totals: HashMap::new(),
            log_stamp: None,
            next_log_check: 0.0,
            show_log: false,
            settings_panel: None,
            saves_status: None,
            saves_confirm: None,
            app_settings: None,
            steam_panel: false,
            steam_lines: Vec::new(),
            config: LauncherConfig::load(),
            update: None,
            updating: false,
            upscaling: None,
            pad: crate::render::pad_source::PadReader::new(),
            pad_held: Default::default(),
            selected: None,
            pad_back: false,
            pad_a: false,
            running: Vec::new(),
            has_steam: !steam::steam_roots().is_empty(),
            steam_confirm: None,
            steam_offer: false,
            art: HashMap::new(),
            art_requested: Default::default(),
            art_tx,
            search: String::new(),
            menu: None,
            block_input: false,
            sync: (std::env::var_os("KLIKCORE_NO_SYNC").is_none()).then(crate::sync::Service::start),
            devices_page: false,
            remote_games_for: None,
            unpair_confirm: None,
            addr_input: None,
            games_chooser: false,
            games_from_menu: false,
            press_pos: None,
            dragging: false,
            drag_scroll: 0.0,
            sync_running: Vec::new(),
            sync_started: false,
            meta: meta::Meta::load(),
            extra: None,
            collection_input: None,
            focused_field: None,
            checking: Default::default(),
            compat_batch: None,
            tests: Default::default(),
            shot_textures: HashMap::new(),
            shot_delete: None,
            snapshot_confirm: None,
            #[cfg(target_os = "android")]
            play_request: None,
            #[cfg(target_os = "android")]
            next_shortcut_check: 0.0,
        }
    }

    /// The controller: the D-pad / left stick move the focus, A presses it, X plays the
    /// game it's on, Y opens its settings, B goes back, LB / RB switch pages.
    fn pad_nav(&mut self) -> Option<(usize, u8)> {
        use gilrs::Button;
        self.pad_back = false;
        self.pad_a = false;
        self.running.retain_mut(|(_, c)| matches!(c.try_wait(), Ok(None)));
        let game_running = !self.running.is_empty();
        let p = self.pad.poll()?;
        let (lx, ly) = (p.left.x, p.left.y);
        let mut now = std::collections::HashSet::new();
        for b in [Button::DPadUp, Button::DPadDown, Button::DPadLeft, Button::DPadRight, Button::South, Button::East, Button::North, Button::West, Button::LeftTrigger, Button::RightTrigger] {
            if p.pressed(b) {
                now.insert(b);
            }
        }
        for (on, b) in [(ly > 0.6, Button::DPadUp), (ly < -0.6, Button::DPadDown), (lx < -0.6, Button::DPadLeft), (lx > 0.6, Button::DPadRight)] {
            if on {
                now.insert(b);
            }
        }
        if game_running {
            // Buttons pressed in the game are not for the launcher; also don't act on them
            // when the game closes while they're still held.
            self.pad_held = now;
            return None;
        }
        let pressed = |b: Button| now.contains(&b) && !self.pad_held.contains(&b);
        let moves = [(Button::DPadLeft, (-1.0, 0.0)), (Button::DPadRight, (1.0, 0.0)), (Button::DPadUp, (0.0, -1.0)), (Button::DPadDown, (0.0, 1.0))];
        if let Some((_, d)) = moves.iter().find(|(b, _)| pressed(*b)) {
            self.nav.step = Some(*d);
        }
        let on = |b| pressed(b);
        let (a, b, x, y) = (on(Button::South), on(Button::East), on(Button::West), on(Button::North));
        let turn = on(Button::RightTrigger) as isize - on(Button::LeftTrigger) as isize;
        if !now.is_empty() {
            self.pad_seen = get_time();
        }
        self.pad_held = now;
        self.pad_back = b;
        self.pad_a = a;
        if self.menu.is_some() || self.steam_confirm.is_some() {
            return None;
        }
        if turn != 0 {
            self.go_next(turn);
        }
        if !self.library_view() && !self.home_view() && self.game_page.is_none() {
            return None;
        }
        let i = self.game_page.or(self.selected).filter(|&i| i < self.entries.len())?;
        if x {
            Some((i, view::ACT_PLAY))
        } else if y {
            Some((i, view::ACT_SETTINGS))
        } else {
            None
        }
    }

    /// Look for a newer release in the background (not for developer builds).
    fn start_update_check(&self) {
        update::cleanup();
        // Android updates come as a new APK, not a replaced program file.
        if update::is_dev_build() || !self.config.update_check || std::env::var_os("KLIKCORE_NO_UPDATE_CHECK").is_some() {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            if let Ok(Some(r)) = update::check() {
                let _ = tx.send(Msg::UpdateAvailable(r));
            }
        });
    }

    fn refresh_log(&mut self) {
        if get_time() < self.next_log_check {
            return;
        }
        self.next_log_check = get_time() + 2.0;
        let stamp = std::fs::metadata(playlog::file()).and_then(|m| m.modified()).ok();
        if stamp != self.log_stamp || self.log_stamp.is_none() {
            self.log_stamp = stamp;
            self.sessions = playlog::load();
            self.totals = playlog::totals(&self.sessions);
        }
    }

    /// Open the KlikCore data folder (saves, play log, error logs) in the file manager.
    fn open_data_folder(&mut self) {
        let dir = library::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        if let Err(e) = std::process::Command::new(opener).arg(&dir).spawn() {
            self.say(format!("Could not open {}: {e}", dir.display()));
        }
    }

    /// The play log view: newest sessions first.
    fn say(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), get_time() + 6.0));
    }

    fn text(&self, s: &str, x: f32, y: f32, size: u16, color: Color) {
        let k = ui_scale();
        let params = TextParams { font: self.font.as_ref(), font_size: (size as f32 * k).round() as u16, font_scale: 1.0 / k, color, ..Default::default() };
        draw_text_ex(s, x, y, params);
    }

    fn text_width(&self, s: &str, size: u16) -> f32 {
        let k = ui_scale();
        measure_text(s, self.font.as_ref(), (size as f32 * k).round() as u16, 1.0 / k).width
    }

    /// `s` shortened with "..." to fit `max_w` pixels.
    fn fit(&self, s: &str, size: u16, max_w: f32) -> String {
        if self.text_width(s, size) <= max_w {
            return s.to_string();
        }
        let mut chars: Vec<char> = s.chars().collect();
        while !chars.is_empty() && self.text_width(&format!("{}...", chars.iter().collect::<String>()), size) > max_w {
            chars.pop();
        }
        format!("{}...", chars.iter().collect::<String>().trim_end())
    }

    fn bold_text(&self, s: &str, x: f32, y: f32, size: u16, color: Color) {
        let k = ui_scale();
        let params = TextParams { font: self.bold.as_ref().or(self.font.as_ref()), font_size: (size as f32 * k).round() as u16, font_scale: 1.0 / k, color, ..Default::default() };
        draw_text_ex(s, x, y, params);
    }

    fn bold_width(&self, s: &str, size: u16) -> f32 {
        let k = ui_scale();
        measure_text(s, self.bold.as_ref().or(self.font.as_ref()), (size as f32 * k).round() as u16, 1.0 / k).width
    }

    fn logo(&mut self) -> Option<Texture2D> {
        if self.logo.is_none() {
            let t = Texture2D::from_file_with_format(ICON_PNG, Some(ImageFormat::Png));
            t.set_filter(FilterMode::Linear);
            self.logo = Some(t);
        }
        self.logo.clone()
    }

    /// A button; returns true when clicked.
    fn button(&self, r: Rect, label: &str, accent: bool, enabled: bool) -> bool {
        let hover = enabled && (self.hover(r) || self.focused(r));
        let base = if accent { ACCENT() } else { BUTTON() };
        let color = if !enabled {
            view::mix(BG(), base, 0.45)
        } else if hover {
            view::mix(base, Color::new(1.0, 1.0, 1.0, 1.0), 0.1)
        } else {
            base
        };
        ui::rrect(r.x, r.y, r.w, r.h, 10.0, color);
        let tw = self.bold_width(label, 16);
        let fg = if !enabled { MUTED() } else if accent { ui::ON_ACCENT } else { TEXT() };
        self.bold_text(label, r.x + (r.w - tw) / 2.0, r.y + r.h / 2.0 + 6.0, 16, fg);
        self.tap(r)
    }

    /// A tap / click on `r`: pressed and released inside it, without dragging in between
    /// (on a phone, starting a swipe on a button must not press it).
    /// The keyboard and controller can press it too.
    fn tap(&self, r: Rect) -> bool {
        let pressed = self.spot(r);
        pressed || self.tap_area(r)
    }

    /// A click, for places inside something else that the focus shouldn't stop at.
    fn tap_area(&self, r: Rect) -> bool {
        let from = vec2(ui::inset().0, 0.0);
        // Only what shows: a page goes on beneath the bar at the bottom.
        let shown = Rect::new(0.0, 0.0, sw(), sh());
        !self.block_input
            && !self.dragging
            && is_mouse_button_released(MouseButton::Left)
            && self.press_pos.is_some_and(|p| r.contains(p - from) && shown.contains(p - from))
            && r.contains(mouse())
    }

    /// Track presses and drags: dragging vertically scrolls whatever page is open.
    fn track_drag(&mut self) {
        let m = pointer_at();
        if is_mouse_button_pressed(MouseButton::Left) {
            self.press_pos = Some(m);
            self.dragging = false;
            self.drag_scroll = self.scroll;
        }
        if let Some(p) = self.press_pos {
            if is_mouse_button_down(MouseButton::Left) && !self.block_input && (m.y - p.y).abs() > 12.0 {
                self.dragging = true;
            }
            if self.dragging {
                let to = self.drag_scroll - (m.y - p.y);
                // Let go while moving and the page glides on.
                let v = (to - self.scroll) / get_frame_time().max(0.004);
                self.nav.velocity = self.nav.velocity * 0.6 + v * 0.4;
                self.scroll = to;
            }
        }
    }

    /// After a frame: a released press is over.
    fn end_press(&mut self) {
        if !is_mouse_button_down(MouseButton::Left) {
            self.press_pos = None;
            self.dragging = false;
        }
    }

    fn icon(&mut self, game: &Path) -> Option<Texture2D> {
        self.icons
            .entry(game.to_path_buf())
            .or_insert_with(|| {
                let bytes = std::fs::read(library::icon_path(game)).ok()?;
                let t = Texture2D::from_file_with_format(&bytes, Some(ImageFormat::Png));
                t.set_filter(FilterMode::Linear);
                Some(t)
            })
            .clone()
    }

    fn has(&self, p: &Path) -> bool {
        let key = p.to_string_lossy().to_lowercase();
        self.entries.iter().any(|e| e.path.to_string_lossy().to_lowercase() == key)
    }

    /// Inspect files on a worker thread and send back the games found.
    fn add_paths(&mut self, files: Vec<PathBuf>, what: String) {
        let files: Vec<PathBuf> = files.into_iter().filter(|f| !self.has(f)).collect();
        if files.is_empty() {
            self.say("No new games to add.");
            return;
        }
        self.busy = Some(format!("Adding {what}..."));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut found = 0;
            let n = files.len();
            let single = (n == 1).then(|| files[0].clone());
            for (i, f) in files.into_iter().enumerate() {
                let name = f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let _ = tx.send(Msg::Status(format!("Checking {name} ({}/{n})", i + 1)));
                if let Some(e) = library::inspect(&f) {
                    found += 1;
                    let _ = tx.send(Msg::Found(e));
                }
            }
            let _ = tx.send(Msg::Done(match found {
                0 if single.is_some() => library::why_not(single.as_deref().expect("checked")),
                0 => "No Fusion games found there.".into(),
                1 => "Added 1 game.".into(),
                k => format!("Added {k} games."),
            }));
        });
    }

    fn is_running(&mut self, path: &Path) -> bool {
        self.running.retain_mut(|(_, c)| matches!(c.try_wait(), Ok(None)));
        self.running.iter().any(|(p, _)| p == path)
    }

    #[cfg_attr(target_os = "android", allow(unreachable_code))]
    fn play(&mut self, i: usize) {
        let e = self.entries[i].clone();
        if !e.path.is_file() {
            self.say(format!("Can't find {} any more.", e.path.display()));
            return;
        }
        // Android: `run` plays it in this window.
        #[cfg(target_os = "android")]
        {
            self.play_request = Some(e.path.clone());
            return;
        }
        if self.is_running(&e.path) {
            self.say(format!("{} is already running.", e.title));
            return;
        }
        // Launch options from the game's settings: a start frame and extra options.
        let s = Settings::for_game(&e.path, None);
        let mut args: Vec<String> = Vec::new();
        if s.start_frame > 0 {
            args.push("--frame".into());
            args.push(s.start_frame.to_string());
        }
        args.extend(split_args(&s.launch_args));
        match update::program_path().and_then(|exe| {
            std::process::Command::new(exe)
                .arg(&e.path)
                .args(&args)
                .current_dir(e.path.parent().unwrap_or(Path::new(".")))
                .spawn()
        }) {
            Ok(child) => {
                self.running.push((e.path.clone(), child));
                self.say(format!("Starting {}...", e.title));
            }
            Err(err) => self.say(format!("Could not start the game: {err}")),
        }
    }

    fn update(&mut self) {
        self.update_sync();
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Found(e) => {
                    self.icons.remove(&e.path);
                    if library::add(&mut self.entries, e) {
                        library::save(&self.entries);
                    }
                }
                Msg::Status(s) => self.busy = Some(s),
                Msg::Compat(path, c) => {
                    self.checking.remove(&path);
                    let title = self.entries.iter().find(|e| e.path == path).map(|e| e.title.clone()).unwrap_or_default();
                    if self.batch_result(c.as_ref(), &title) {
                        if let Some(c) = c {
                            self.meta.set_compat(&path, c);
                        }
                        continue;
                    }
                    match c {
                        Some(c) => {
                            let msg = if c.unsupported == 0 { format!("{title}: every screen ran with nothing unsupported.") } else { format!("{title}: {} unsupported feature{}.", c.unsupported, if c.unsupported == 1 { "" } else { "s" }) };
                            self.meta.set_compat(&path, c);
                            self.say(msg);
                        }
                        None => self.say(format!("Couldn't check {title} (it didn't load).")),
                    }
                }
                Msg::WhatsNew(notes) => {
                    if self.library_view() || self.home_view() {
                        self.open_extra(extras::Extra::WhatsNew(notes));
                    }
                }
                Msg::TestResult(f, ok, text) => {
                    self.tests.running.remove(&f);
                    self.tests.results.insert(f, (ok, text));
                }
                Msg::UpscaleProgress(s, f) => {
                    self.busy = Some(s);
                    if let Some(f) = f {
                        let started = self.upscale_progress.map_or(get_time(), |p| p.1);
                        self.upscale_progress = Some((f, started));
                    }
                }
                Msg::Done(s) => {
                    self.busy = None;
                    self.say(s);
                }
                Msg::UpdateAvailable(r) => self.update = Some(r),
                Msg::Upscaled(s) => {
                    self.upscaling = None;
                    self.upscale_progress = None;
                    self.busy = None;
                    self.say(s);
                }
                Msg::OfferSteamShortcut => self.steam_offer = true,
                Msg::SteamLine(l) => self.steam_lines.push(l),
                // Android: the system's install prompt is up; the app restarts as the new
                // version once the player confirms.
                Msg::UpdateInstalled(Ok(exe)) if cfg!(target_os = "android") => {
                    let _ = exe;
                    self.updating = false;
                    self.busy = None;
                    self.say("Confirm the update in Android's prompt".to_string());
                }
                Msg::UpdateInstalled(Ok(exe)) => {
                    // Start the new version and close this one.
                    match std::process::Command::new(&exe).spawn() {
                        Ok(_) => std::process::exit(0),
                        Err(e) => {
                            self.updating = false;
                            self.say(format!("Updated; please restart KlikCore ({e})"));
                        }
                    }
                }
                Msg::About(p, a) => {
                    self.about.insert(p, a);
                }
                Msg::Art(a) => {
                    let tex = |img: Option<covers::Rgba>| {
                        img.map(|i| {
                            let t = Texture2D::from_rgba8(i.w, i.h, &i.px);
                            t.set_filter(FilterMode::Linear);
                            t
                        })
                    };
                    self.art.insert(a.game, (tex(a.cover), tex(a.hero)));
                }
                Msg::UpdateInstalled(Err(e)) => {
                    self.updating = false;
                    self.busy = None;
                    self.say(format!("Update failed: {e}"));
                }
            }
        }
    }

    fn draw(&mut self) {
        pointer::step();
        self.shell_inset();
        let (sw, sh) = (sw(), sh());
        clear_background(BG());
        ui::set_ui_camera();
        let pairing = self.sync.as_ref().is_some_and(|s| s.shared.lock().map(|g| g.pair.is_some()).unwrap_or(false));
        // The second click of a double click on a game plays it.
        let just_opened = get_time() - self.opened_at < 0.4;
        self.block_input = self.menu.is_some() || pairing || just_opened;
        if just_opened && self.game_page.is_some() && is_mouse_button_released(MouseButton::Left) && get_time() > self.opened_at {
            self.opened_at = -10.0;
            if let Some(i) = self.game_page {
                self.play(i);
            }
        }
        self.track_drag();
        // Read the controller every frame (panels use B / A from it too).
        let pad_action = self.pad_nav().or(self.scripted());
        // Android's Back button closes panels and menus like B on a controller.
        // On the tabs it clears the search, then goes to Home, then leaves the app.
        #[cfg(target_os = "android")]
        if is_key_pressed(KeyCode::Back) {
            if self.home_view() && self.menu.is_none() && !pairing {
                crate::android::go_home();
            } else if self.library_view() && self.menu.is_none() && !pairing && !self.search.is_empty() {
                self.search.clear();
                macroquad::miniquad::window::show_keyboard(false);
            } else {
                self.pad_back = true;
            }
        }
        self.nav_begin(pairing || self.steam_confirm.is_some());
        if self.menu.is_some() {
            self.nav.layer.set(ui::Layer::Page);
        }
        let shown = self.shown_page();
        // Two games' pages, two settings pages: each comes in anew.
        if shown != self.page_was {
            self.page_was = shown;
            self.page_since = get_time();
            self.nav.focus = None;
        }
        if let Some(i) = self.steam_confirm {
            self.draw_steam_confirm(0.0, i);
        } else if self.steam_panel {
            self.draw_steam_panel(0.0);
        } else if self.settings_panel.is_some() {
            self.draw_settings_panel(0.0, sh - STATUS_H);
        } else if self.show_log {
            self.draw_log(0.0, sh - STATUS_H);
        } else if self.devices_page {
            self.draw_devices_page(0.0);
        } else if self.app_settings.is_some() {
            self.draw_app_settings(0.0);
        } else if self.extra.is_some() {
            self.draw_extra(0.0);
        } else if self.game_page.is_some() {
            self.draw_game_page();
        } else if self.tab == shell::Tab::Library {
            self.draw_library();
        } else {
            self.draw_home();
        }
        if !self.library_view() && !self.home_view() {
            while get_char_pressed().is_some() {}
        }
        // A new page fades in.
        let t = ((get_time() - self.page_since) / 0.16) as f32;
        if t < 1.0 {
            draw_rectangle(0.0, 0.0, sw, sh, ui::alpha(BG(), (1.0 - t) * (1.0 - t)));
        }
        if let Some((i, a)) = pad_action {
            self.game_action(i, a);
        }
        self.draw_pad_hints();
        self.draw_toasts(sw, sh);
        self.draw_shell();
        // (The whole window from here on.)
        let (sw, sh) = (screen_width() / ui_scale(), screen_height() / ui_scale());
        self.draw_overlays(sw, sh);
        self.nav_end();
        self.draw_pair_prompt(sw, sh);
        if let Some(m) = &self.solid {
            gl_use_material(m);
            draw_rectangle(0.0, 0.0, sw, sh, WHITE);
            gl_use_default_material();
        }
        self.end_press();
        set_default_camera();
    }

    /// Testing: the next step of KLIKCORE_LAUNCHER_STEPS, one every third of a second:
    /// l r u d (move the focus), a b x y lb rb (the controller's buttons), or the mouse (see
    /// pointer.rs): "click 60:130".
    fn scripted(&mut self) -> Option<(usize, u8)> {
        if self.script.is_empty() || get_time() < self.script_next {
            return None;
        }
        let step = self.script.remove(0);
        let by_mouse = pointer::script(&step, ui_scale());
        self.script_next = get_time() + if by_mouse { 0.8 } else { 0.35 };
        if !by_mouse {
            self.pad_seen = get_time();
        }
        println!("{step}: page {:?}, focus {:?}", self.shown_page(), self.nav.focus.map(|f| f.0));
        match step.as_str() {
            "l" => self.nav.step = Some((-1.0, 0.0)),
            "r" => self.nav.step = Some((1.0, 0.0)),
            "u" => self.nav.step = Some((0.0, -1.0)),
            "d" => self.nav.step = Some((0.0, 1.0)),
            "a" => self.pad_a = true,
            "b" => self.pad_back = true,
            "lb" => self.go_next(-1),
            "rb" => self.go_next(1),
            "y" => return self.game_page.or(self.selected).map(|i| (i, view::ACT_SETTINGS)),
            _ => {}
        }
        None
    }

    /// Which page is showing, to notice when it changes.
    fn shown_page(&self) -> (u8, usize) {
        let extra = |e: &extras::Extra| match e {
            extras::Extra::Collections(i) => (10, *i),
            extras::Extra::Screenshots(i) => (11, *i),
            extras::Extra::Report(i) => (12, *i),
            extras::Extra::WhatsNew(_) => (13, 0),
            extras::Extra::Tests => (14, 0),
        };
        if let Some(i) = self.steam_confirm {
            (1, i)
        } else if self.steam_panel {
            (2, 0)
        } else if let Some((i, _)) = &self.settings_panel {
            (3, *i)
        } else if self.show_log {
            (4, 0)
        } else if self.devices_page {
            (5, self.games_chooser as usize + 2 * self.remote_games_for.is_some() as usize)
        } else if self.app_settings.is_some() {
            (6, 0)
        } else if let Some(e) = &self.extra {
            extra(e)
        } else if let Some(i) = self.game_page {
            (7, i)
        } else {
            (8, (self.tab == shell::Tab::Library) as usize)
        }
    }

    /// Find Fusion games in Steam and add them (linked in place, or copied to storage).
    fn scan_steam(&mut self) {
        self.steam_lines.clear();
        self.busy = Some("Looking for Clickteam games in Steam...".into());
        let tx = self.tx.clone();
        let copy = self.config.steam_copy;
        let storage = self.config.storage.clone();
        let known: Vec<String> = self.entries.iter().map(|e| e.path.to_string_lossy().to_lowercase()).collect();
        std::thread::spawn(move || {
            if steam::steam_roots().is_empty() {
                let _ = tx.send(Msg::Done("Steam isn't installed (or its folder wasn't found).".into()));
                return;
            }
            let games = steam::find_fusion_games(|name| {
                let _ = tx.send(Msg::Status(format!("Checking {name}...")));
            });
            let (mut added, mut skipped) = (0, 0);
            for g in &games {
                let folder = if copy {
                    let _ = tx.send(Msg::Status(format!("Copying {}...", g.name)));
                    match steam::copy_into(g, &storage) {
                        Ok(d) => d,
                        Err(e) => {
                            let _ = tx.send(Msg::SteamLine(format!("{}: copy failed ({e})", g.name)));
                            continue;
                        }
                    }
                } else {
                    g.folder.clone()
                };
                for f in &g.files {
                    let path = folder.join(f.strip_prefix(&g.folder).unwrap_or(f));
                    if known.contains(&path.to_string_lossy().to_lowercase()) {
                        skipped += 1;
                        let _ = tx.send(Msg::SteamLine(format!("{}: already in the library", g.name)));
                        continue;
                    }
                    if let Some(e) = library::inspect(&path) {
                        added += 1;
                        let how = if copy { "copied and added" } else { "added" };
                        let _ = tx.send(Msg::SteamLine(format!("{} ({}): {how}", e.title, g.name)));
                        let _ = tx.send(Msg::Found(e));
                    }
                }
            }
            let _ = tx.send(Msg::Done(match (games.len(), added) {
                (0, _) => "No Clickteam games found in your Steam libraries.".into(),
                (_, 0) => format!("Found {} Clickteam game(s); all were already in the library ({skipped}).", games.len()),
                (_, n) => format!("Added {n} game(s) from Steam."),
            }));
        });
    }

    /// Add any new games found in `library::game_folders()` (Android has no file picker).
    #[cfg(target_os = "android")]
    fn scan_game_folders(&mut self) {
        let mut files = Vec::new();
        for dir in library::game_folders() {
            let _ = std::fs::create_dir_all(&dir);
            files.extend(library::find_games(&dir).into_iter().filter(|f| !self.has(f)));
        }
        if !files.is_empty() {
            self.add_paths(files, "games".into());
        }
    }

    /// Add a library entry to Steam in the background (restarting Steam if it's running).
    fn add_to_steam(&mut self, i: usize) {
        let Some(e) = self.entries.get(i).cloned() else { return };
        self.busy = Some(format!("Adding {} to Steam...", e.title));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let progress = |s: &str| {
                let _ = tx.send(Msg::Status(s.to_string()));
            };
            let msg = match steam_shortcuts::add_game(&e.path, &e.title, true, progress) {
                Ok(m) => m,
                Err(err) => format!("Could not add {} to Steam: {err}", e.title),
            };
            let _ = tx.send(Msg::Done(msg));
        });
    }

    /// On start: make sure Steam has a shortcut to KlikCore. Added quietly when Steam is
    /// closed; when it's open (adding means restarting it) the status bar asks first.
    fn check_steam_shortcut(&self) {
        if !self.has_steam || update::is_dev_build() {
            return;
        }
        let tx = self.tx.clone();
        let offer = !self.config.steam_self_never && !steam_shortcuts::in_gaming_mode();
        std::thread::spawn(move || {
            if steam_shortcuts::user_config_dir().is_none() {
                return;
            }
            if steam_shortcuts::has_launcher_shortcut() {
                // In gaming mode too: Steam is always open there, so only the artwork.
                let open = steam_shortcuts::in_gaming_mode() || steam_shortcuts::steam_running();
                if let Some(msg) = steam_shortcuts::refresh_launcher(open) {
                    let _ = tx.send(Msg::Done(msg));
                }
                return;
            }
            if !offer {
                return;
            }
            if steam_shortcuts::steam_running() {
                let _ = tx.send(Msg::OfferSteamShortcut);
            } else if let Ok(msg) = steam_shortcuts::add_launcher(false, |_| {}) {
                let _ = tx.send(Msg::Done(msg));
            }
        });
    }
}

pub async fn run() {
    let mut l = Launcher::new();
    l.start_update_check();
    l.check_whats_new();
    l.scan_watched(false);
    if l.config.tv_active() {
        set_fullscreen(true);
    }
    l.check_steam_shortcut();
    #[cfg(target_os = "android")]
    l.scan_game_folders();
    // Testing: KLIKCORE_LAUNCHER_SHOT=<file.png> saves the window once artwork has loaded
    // (or after 20 s), then exits. KLIKCORE_LAUNCHER_SELECT=<n> selects the n-th game,
    // KLIKCORE_LAUNCHER_PAGE=library|game|settings|steam|log|devices|app|tests|screenshots|report|collections|whatsnew opens that page.
    let shot = std::env::var_os("KLIKCORE_LAUNCHER_SHOT").map(PathBuf::from);
    if let Some(n) = std::env::var("KLIKCORE_LAUNCHER_SELECT").ok().and_then(|v| v.parse::<usize>().ok()) {
        l.selected = Some(n);
    }
    match std::env::var("KLIKCORE_LAUNCHER_PAGE").as_deref() {
        Ok("settings") if !l.entries.is_empty() => l.game_action(l.selected.unwrap_or(0).min(l.entries.len() - 1), view::ACT_SETTINGS),
        Ok("library") => l.tab = shell::Tab::Library,
        Ok("game") if !l.entries.is_empty() => l.open_game(l.selected.unwrap_or(0).min(l.entries.len() - 1)),
        Ok("steam") => l.steam_panel = true,
        Ok("log") => l.show_log = true,
        Ok("devices") => l.devices_page = true,
        Ok("app") => l.app_settings = Some(Settings::defaults()),
        Ok("tests") => {
            l.open_extra(extras::Extra::Tests);
            if std::env::var_os("KLIKCORE_LAUNCHER_RUN_TESTS").is_some() {
                l.run_all_tests();
            }
        }
        Ok("screenshots") => l.open_extra(extras::Extra::Screenshots(l.selected.unwrap_or(0))),
        Ok("report") => l.open_extra(extras::Extra::Report(l.selected.unwrap_or(0))),
        Ok("collections") => l.open_extra(extras::Extra::Collections(l.selected.unwrap_or(0))),
        Ok("whatsnew") => l.open_extra(extras::Extra::WhatsNew(std::env::var("KLIKCORE_WHATS_NEW_TEXT").unwrap_or_default().replace("\\n", "\n"))),
        _ => {}
    }
    // Testing: KLIKCORE_LAUNCHER_SCROLL=<pixels> scrolls the page that opened.
    if let Some(y) = std::env::var("KLIKCORE_LAUNCHER_SCROLL").ok().and_then(|v| v.parse::<f32>().ok()) {
        l.scroll = y;
    }
    let started = get_time();
    loop {
        // Android: a home-screen shortcut opened the app (or brought it back) for a game.
        #[cfg(target_os = "android")]
        if get_time() >= l.next_shortcut_check {
            l.next_shortcut_check = get_time() + 0.4;
            if let Some(game) = crate::android::take_launch_game() {
                if game.is_file() {
                    if !l.has(&game) {
                        if let Some(e) = library::inspect(&game) {
                            if library::add(&mut l.entries, e) {
                                library::save(&l.entries);
                            }
                        }
                    }
                    l.play_request = Some(game);
                } else {
                    l.say(format!("{} isn't on this device any more.", game.display()));
                }
            }
        }
        // Android: play the chosen game in this window, then come back to the library.
        #[cfg(target_os = "android")]
        if let Some(game) = l.play_request.take() {
            // Games run inside this window here: tell the sync service so their saves aren't
            // synced mid-game, and sync them once the game is closed.
            let folder = l.save_folder_of(&game);
            l.set_sync_running(folder.clone());
            if let Err(e) = crate::android::play(&game).await {
                l.say(e);
            }
            l.set_sync_running(None);
            if let (Some(svc), Some(f)) = (l.sync.clone(), folder) {
                svc.sync_all(Some(f));
            }
            while get_char_pressed().is_some() {}
            l.next_log_check = 0.0;
            l.scan_game_folders();
        }
        l.update();
        l.refresh_log();
        l.draw();
        if let Some(p) = &shot {
            let settled = !l.art_requested.is_empty() && l.art_requested.iter().all(|g| l.art.contains_key(g));
            let settled = settled && l.script.is_empty() && get_time() > l.script_next + 0.6;
            if (settled && get_time() - started > 2.0) || get_time() - started > 20.0 {
                get_screen_data().export_png(&p.to_string_lossy());
                return;
            }
        }
        next_frame().await;
    }
}
