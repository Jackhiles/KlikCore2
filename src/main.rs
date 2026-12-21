//! KlikCore: a clean-room, open-source runtime for Clickteam Fusion games.
//!
//! This binary contains no game data. Point it at a game you own:
//!     cargo run --release -- path/to/game.exe              (open the frame viewer)
//!     cargo run --release -- path/to/game.exe --dump-info  (print a summary)

use klikcore::{ctf_loader, render, runtime};
mod dump;
mod extract;

use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser, Debug)]
#[command(
    version,
    about = "Clean-room Clickteam Fusion 2.5 runtime (bring your own game files)"
)]
struct Cli {
    /// Path to a Fusion game: a built .exe or a .ccn / .dat data file.
    /// Without one, the game library (launcher) opens.
    game: Option<PathBuf>,

    /// List the Clickteam Fusion games installed through Steam (read-only).
    #[arg(long)]
    find_steam: bool,

    /// Write KlikCore's icon as a PNG (used when packaging, e.g. the AppImage).
    #[arg(long, value_name = "FILE", hide = true)]
    write_icon: Option<PathBuf>,

    /// Add a game file, or every Fusion game in a folder, to the launcher's library; repeatable.
    #[arg(long, value_name = "FILE|DIR")]
    add: Vec<PathBuf>,

    /// Create a desktop shortcut that starts GAME with KlikCore, then exit.
    #[arg(long, requires = "game")]
    shortcut: bool,

    /// Add GAME to Steam as a shortcut that starts it with KlikCore (with the game's Steam
    /// artwork if it has any), then exit. Steam is closed and restarted if it's running.
    #[arg(long, requires = "game")]
    add_to_steam: bool,

    /// Write the library artwork KlikCore makes for GAME (or, without a game, for itself)
    /// into DIR (a preview), then exit.
    #[arg(long, hide = true)]
    make_art: Option<PathBuf>,

    /// Print a summary of the parsed application, frames, objects and assets (no window).
    #[arg(long)]
    dump_info: bool,

    /// With --dump-info: also list every object, frame layer, chunk and warning.
    #[arg(short, long)]
    verbose: bool,

    /// Extract decoded images (PNG) and sounds into this directory (no window).
    #[arg(long, value_name = "DIR")]
    extract: Option<PathBuf>,

    /// Frame index to open first in the viewer.
    #[arg(long, default_value_t = 0)]
    frame: usize,

    /// Start zoomed out so the whole frame is visible.
    #[arg(long)]
    fit: bool,

    /// Also draw objects that start hidden.
    #[arg(long)]
    show_hidden: bool,

    /// Hide this layer index (0-based) of the first frame; repeatable.
    #[arg(long, value_name = "N")]
    hide_layer: Vec<usize>,

    /// Render the chosen frame to this PNG file and exit.
    #[arg(long, value_name = "PNG")]
    screenshot: Option<PathBuf>,

    /// With --screenshot: run this many game ticks first.
    #[arg(long, value_name = "N", default_value_t = 0)]
    ticks: u32,

    /// Don't run events: show frames in their static start-of-frame state.
    #[arg(long = "static")]
    static_view: bool,

    /// Folder for the game's save files (default: %APPDATA%\\KlikCore\\<game>).
    #[arg(long, value_name = "DIR")]
    save_dir: Option<PathBuf>,

    /// Disable sound.
    #[arg(long)]
    mute: bool,

    /// Report data the runtime may show differently from the original, then exit.
    #[arg(long)]
    audit: bool,

    /// Print the event sheet of frame N and exit.
    #[arg(long, value_name = "N")]
    dump_events: Option<usize>,

    /// Run N game ticks without a window, then print frame changes and unimplemented features.
    #[arg(long, value_name = "N")]
    headless: Option<u64>,

    /// Start in fullscreen (Alt+Enter or F11 toggles while playing).
    #[arg(long, conflicts_with = "windowed")]
    fullscreen: bool,

    /// Start in a window even if the game or your last choice was fullscreen.
    #[arg(long)]
    windowed: bool,

    /// With --screenshot DIR: drive the game with an input script (press / hold / mouse / click)
    /// and save a PNG into DIR at every `shot TICK name.png` line.
    #[arg(long, value_name = "FILE")]
    script: Option<PathBuf>,

    /// Run a scenario script (or every *.scn in a folder) and report pass / fail.
    #[arg(long, value_name = "FILE|DIR")]
    scenario: Option<PathBuf>,

    /// Sum up an event log (events.log): objects that pile up, values that flip back and
    /// forth, events undoing each other.
    #[arg(long, value_name = "FILE")]
    analyze_log: Option<PathBuf>,

    /// Run every frame for N ticks (Enter pressed now and then) and report unsupported features.
    #[arg(long, value_name = "N")]
    sweep: Option<u64>,

    /// Save manager: `status` lists the game's save files; `import` replaces KlikCore's
    /// saves with the original game's, `export` the other way round (backups are kept).
    #[arg(long, value_name = "status|import|export")]
    saves: Option<String>,

    /// Make an AI upscale pack for the game with Real-ESRGAN (downloaded on first use):
    /// `auto` to tell from the game's images, `art` for drawn art, `render` for 3D renders and
    /// photos (`guess` prints which `auto` would pick), `repair` to redo only the
    /// images of an existing pack that are missing or came out wrong, `remove` to delete it.
    #[arg(long, value_name = "auto|art|render|repair|remove")]
    upscale: Option<String>,

    /// With --upscale: 2, 3 or 4 (default: whatever brings the game to about 1080p).
    #[arg(long, value_name = "N", default_value_t = 0)]
    upscale_scale: u32,

    /// Devices on the local network (no game needed): `list` shows nearby and paired
    /// devices, `pair ID` pairs with one (confirming the code here), `sync` syncs saves with
    /// every paired device that's online, `games ID` lists a paired device's games (copy one
    /// with `fetch ID` and KLIKCORE_FETCH=<number>), `serve` stays online and accepts pairing.
    #[arg(long, num_args = 1..=2, value_names = ["COMMAND", "ID"])]
    sync: Option<Vec<String>>,

    /// Visit every event of every frame once (conditions, actions, expressions) and list what
    /// is unsupported, with the frames that use it.
    #[arg(long)]
    probe: bool,

    /// List what the game's plugins (.mfx) call their conditions, actions and expressions,
    /// with their numbers and how often the game uses each (read as data; nothing is run).
    #[arg(long)]
    plugins: bool,

    /// With --headless: press a key (Windows VK code) at a tick, e.g. 100:13 for Enter; repeatable.
    #[arg(long, value_name = "TICK:VK")]
    press: Vec<String>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    klikcore::log::install_panic_hook();
    if let Some(f) = &cli.analyze_log {
        let bytes = std::fs::read(f)?;
        print!("{}", runtime::eventlog::analyze(&String::from_utf8_lossy(&bytes)));
        return Ok(());
    }
    if let Some(target) = &cli.scenario {
        return run_scenarios(target);
    }
    if let Some(args) = &cli.sync {
        return sync_cli(args);
    }
    if cli.find_steam {
        use klikcore::launcher::steam;
        let roots = steam::steam_roots();
        if roots.is_empty() {
            println!("No Steam installation found.");
        }
        for r in &roots {
            println!("Steam: {}", r.display());
            for lib in steam::libraries(r) {
                println!("  library: {} ({} games)", lib.display(), steam::installed(&lib).len());
            }
        }
        let t = Instant::now();
        let games = steam::find_fusion_games(|_| {});
        for g in &games {
            println!("{} (app {}): {}", g.name, g.app_id, g.files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", "));
        }
        println!("{} Clickteam game(s) found in {:.1?}", games.len(), t.elapsed());
        return Ok(());
    }
    if let Some(out) = &cli.write_icon {
        std::fs::write(out, klikcore::launcher::ICON_PNG)?;
        return Ok(());
    }
    if !cli.add.is_empty() {
        use klikcore::launcher::library;
        let mut lib = library::load();
        for p in &cli.add {
            let files = if p.is_dir() { library::find_games(p) } else { vec![p.clone()] };
            for f in files {
                let f = std::path::absolute(&f).unwrap_or(f);
                if let Some(e) = library::inspect(&f) {
                    let title = e.title.clone();
                    if library::add(&mut lib, e) {
                        println!("added {title} ({})", f.display());
                    }
                }
            }
        }
        library::save(&lib);
        return Ok(());
    }
    if let (None, Some(dir)) = (&cli.game, &cli.make_art) {
        for p in klikcore::launcher::steam_shortcuts::preview_brand_art(dir) {
            println!("{}", p.display());
        }
        return Ok(());
    }
    let Some(game_path) = cli.game.clone() else {
        macroquad::Window::from_config(klikcore::launcher::window_conf(), klikcore::launcher::run());
        return Ok(());
    };
    if let Some(dir) = &cli.make_art {
        let entry = klikcore::launcher::library::inspect(&game_path)
            .ok_or_else(|| anyhow::anyhow!("{} is not a Fusion game", game_path.display()))?;
        for p in klikcore::launcher::steam_shortcuts::preview_art(&entry.path, &entry.title, dir) {
            println!("{}", p.display());
        }
        return Ok(());
    }
    if cli.add_to_steam {
        let entry = klikcore::launcher::library::inspect(&game_path)
            .ok_or_else(|| anyhow::anyhow!("{} is not a Fusion game", game_path.display()))?;
        match klikcore::launcher::steam_shortcuts::add_game(&entry.path, &entry.title, true, |s| println!("{s}")) {
            Ok(msg) => println!("{msg}"),
            Err(e) => anyhow::bail!("could not add it to Steam: {e}"),
        }
        return Ok(());
    }
    if cli.shortcut {
        let entry = klikcore::launcher::library::inspect(&game_path)
            .ok_or_else(|| anyhow::anyhow!("{} is not a Fusion game", game_path.display()))?;
        match klikcore::launcher::library::create_shortcut(&entry.path, &entry.title) {
            Ok(p) => println!("Created {}", p.display()),
            Err(e) => anyhow::bail!("could not create the shortcut: {e}"),
        }
        return Ok(());
    }
    let t = Instant::now();
    let game = ctf_loader::GameData::load(&game_path)?;
    eprintln!("Loaded {} in {:.2?}", game_path.display(), t.elapsed());

    if cli.dump_info {
        dump::print_info(&game, cli.verbose);
    }
    if let Some(dir) = &cli.extract {
        extract::extract_all(&game, dir)?;
    }
    if cli.dump_info || cli.extract.is_some() {
        return Ok(());
    }

    if cli.audit {
        dump::print_audit(&game);
        return Ok(());
    }
    if let Some(f) = cli.dump_events {
        dump::print_events(&game, f);
        return Ok(());
    }
    if let Some(style) = &cli.upscale {
        use klikcore::launcher::upscale;
        if style == "remove" {
            match upscale::remove_pack(&game_path) {
                Ok(()) => println!("removed {}", upscale::pack_dir(&game_path).display()),
                Err(e) => println!("nothing removed: {e}"),
            }
            return Ok(());
        }
        // Progress repeats while counting: print a line only when it changes.
        let last = std::cell::RefCell::new(String::new());
        let progress = |s: String, done: Option<f32>| {
            if *last.borrow() != s {
                match done {
                    Some(f) => eprintln!("[{:3.0}%] {s}", f * 100.0),
                    None => eprintln!("{s}"),
                }
                *last.borrow_mut() = s;
            }
        };
        if style == "guess" {
            println!("{}", upscale::guess_style_for(&game_path).map_err(anyhow::Error::msg)?);
            return Ok(());
        }
        let r = if style == "repair" {
            upscale::repair_pack(&game_path, &progress)
        } else {
            let Some(style) = upscale::Style::parse(style) else {
                anyhow::bail!("--upscale takes auto, art, render, repair or remove");
            };
            upscale::make_pack(&game_path, style, cli.upscale_scale, &progress)
        };
        match r {
            Ok(msg) => println!("{msg}\n{}", upscale::pack_dir(&game_path).display()),
            Err(e) => anyhow::bail!(e),
        }
        return Ok(());
    }
    if let Some(cmd) = &cli.saves {
        use klikcore::runtime::save_sync::{self, Direction};
        let fs = runtime::files::SaveFs::new(&game_path, runtime::files::save_root_for(&game_path, &game.name))
            .with_prefix(klikcore::launcher::steam_shortcuts::proton_prefix(&game_path));
        println!("KlikCore saves: {}", fs.save_root.display());
        if let Some(p) = &fs.prefix {
            println!("original game's Proton prefix: {}", p.display());
        }
        match cmd.as_str() {
            "import" | "export" => {
                let dir = if cmd == "import" { Direction::Import } else { Direction::Export };
                let r = save_sync::copy(&fs, dir);
                println!("{} copied, {} removed", r.copied, r.removed);
                if let Some(b) = r.backup {
                    println!("backup: {}", b.display());
                }
                for e in &r.errors {
                    println!("error: {e}");
                }
            }
            _ => {
                for f in save_sync::list(&fs) {
                    println!(
                        "  klikcore {:>14}  original {:>14}  {}",
                        save_sync::age(f.klikcore_time),
                        save_sync::age(f.original_time),
                        f.original.display()
                    );
                }
                println!("{}", save_sync::status(&fs).line());
            }
        }
        return Ok(());
    }
    if cli.plugins {
        print!("{}", ctf_loader::plugins::report(&game));
        let nowhere = std::env::temp_dir().join("klikcore-plugins");
        let files = klikcore::runtime::files::SaveFs::new(&game.path, nowhere);
        if let Some(mut p) = klikcore::runtime::plugin::Plugins::new(&game, files) {
            println!("\nRunning the game's own plugin files:");
            for (name, r) in p.report() {
                match r {
                    Ok(s) => println!("  {name}: starts ({s})"),
                    Err(e) => println!("  {name}: can't be run, {e}"),
                }
            }
        }
        return Ok(());
    }
    if cli.probe {
        run_probe(game, cli.save_dir.clone());
        return Ok(());
    }
    if let Some(n) = cli.sweep {
        run_sweep(game, n, cli.save_dir.clone());
        return Ok(());
    }
    if let Some(n) = cli.headless {
        let presses: Vec<(u64, u16)> = cli
            .press
            .iter()
            .filter_map(|s| {
                let (t, k) = s.split_once(':')?;
                Some((t.parse().ok()?, k.parse().ok()?))
            })
            .collect();
        run_headless(game, cli.frame, n, &presses, cli.save_dir.clone());
        return Ok(());
    }

    let opts = render::ViewerOptions {
        start_frame: cli.frame,
        screenshot: cli.screenshot.clone(),
        fit: cli.fit,
        show_hidden: cli.show_hidden,
        hidden_layers: cli.hide_layer,
        run_events: !cli.static_view,
        screenshot_ticks: cli.ticks,
        mute: cli.mute,
        // Screenshot / scripted runs are tests: keep them away from the player's saves.
        game_path: Some(game_path.clone()),
        settings: if cli.screenshot.is_some() {
            // Test captures: default look, and ignore any connected controller.
            let mut s = render::settings::Settings::default().with_env_overrides();
            s.pad = false;
            s
        } else {
            let legacy = klikcore::runtime::files::default_save_root(&game.name);
            render::settings::Settings::for_game(&game_path, Some(&legacy))
        },
        save_dir: cli.save_dir.or_else(|| {
            cli.screenshot
                .as_ref()
                .map(|_| std::env::temp_dir().join(format!("klikcore-test-{}", std::process::id())))
        }),
        fullscreen: if cli.fullscreen {
            Some(true)
        } else if cli.windowed {
            Some(false)
        } else {
            None
        },
        script: match &cli.script {
            Some(p) => Some(
                runtime::script::InputScript::parse(&std::fs::read_to_string(p)?)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?,
            ),
            None => None,
        },
    };
    // A real play session (not a test capture / scripted run): one copy per game.
    let test_run = opts.screenshot.is_some() || opts.script.is_some() || std::env::var_os("KLIKCORE_WALK_FRAMES").is_some();
    if !test_run && !render::claim_single_instance(&game_path) {
        eprintln!("{} is already running.", game_path.display());
        return Ok(());
    }
    let conf = render::window_conf(&game, &opts.settings);
    macroquad::Window::from_config(conf, render::run(game, opts));
    Ok(())
}

/// Simulate the game with no input and report what happened.
fn run_headless(
    game: ctf_loader::GameData,
    start: usize,
    ticks: u64,
    presses: &[(u64, u16)],
    save_dir: Option<PathBuf>,
) {
    // A test run: its saves go to a temporary folder unless --save-dir says otherwise.
    let temp = std::env::temp_dir().join(format!("klikcore-headless-{}", std::process::id()));
    let mut rt = runtime::Runtime::with_save_root(game, start, Some(save_dir.unwrap_or_else(|| temp.clone())));
    println!("saves: {}", rt.files.save_root.display());
    let mut input = runtime::Input::default();
    let t = Instant::now();
    let mut last = rt.frame_log.len();
    for n in 0..ticks {
        input.down.clear();
        for &(t, k) in presses {
            if t == n {
                input.pressed.insert(k);
                println!("tick {n:6}: press VK {k}");
            }
            if (t..t + 3).contains(&n) {
                input.down.insert(k);
            }
        }
        rt.tick(&input);
        input.consume_edges();
        if rt.frame_log.len() != last {
            println!(
                "tick {n:6}: -> frame {} \"{}\"",
                rt.frame_index,
                rt.frame().name
            );
            last = rt.frame_log.len();
        }
        if rt.finished {
            println!("tick {n:6}: game ended");
            break;
        }
    }
    println!(
        "ran {ticks} ticks in {:.2?}; now on frame {} \"{}\" with {} objects, timer {:.1}s",
        t.elapsed(),
        rt.frame_index,
        rt.frame().name,
        rt.instances.len(),
        rt.timer_ms / 1000.0
    );
    if let Some(p) = &rt.profile {
        let p = p.borrow();
        let mut v: Vec<_> = p.iter().collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.1 .0));
        let total: std::time::Duration = p.values().map(|e| e.0).sum();
        println!("all events: {total:.2?} over {} groups", p.len());
        println!("slowest events (frame, event): total time / runs");
        for ((f, g), (d, n)) in v.iter().take(12) {
            println!("  frame {f} event #{g}: {d:.2?} / {n}");
        }
    }
    if let Some(p) = &rt.ace_profile {
        let p = p.borrow();
        let mut v: Vec<_> = p.iter().collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.1 .0));
        println!("slowest conditions (c) / actions (a) by kind (type >= 32 = extensions; loops count inside the action that starts them):");
        for ((k, t, n), (d, c)) in v.iter().take(20) {
            println!("  {k} {t}/{n}: {d:.2?} / {c}");
        }
    }
    let un = rt.unimplemented.borrow();
    let mut v: Vec<_> = un.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    println!("unimplemented features hit ({}):", v.len());
    for (k, n) in v.iter().take(25) {
        println!("  {n:8}  {k}");
    }
    drop(un);
    if let Some(r) = rt.save_event_log() {
        match r {
            Ok(p) => println!("event log: {}", p.display()),
            Err(e) => println!("event log not saved: {e}"),
        }
    }
    let _ = std::fs::remove_dir_all(&temp);
}

/// Compatibility sweep: every frame, N ticks each, then the unsupported features hit overall.
/// `--sync`: pairing and save sync from the command line.
fn sync_cli(args: &[String]) -> Result<()> {
    use klikcore::sync::Service;
    use std::time::Duration;
    let svc = Service::start();
    svc.shared.lock().unwrap().library = klikcore::launcher::library::load().into_iter().map(|e| (e.title, e.path)).collect();
    println!("this device: {} ({}), port {}", svc.me.name, svc.me.id, svc.port);
    let shared = svc.shared.clone();
    let wait_for = |secs: u64, done: &dyn Fn(&klikcore::sync::Shared) -> bool| {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(secs) {
            if done(&shared.lock().unwrap()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    };
    let print_messages = || {
        for m in std::mem::take(&mut shared.lock().unwrap().messages) {
            println!("{m}");
        }
    };
    // The prompt in a terminal: show the code and accept (the user ran this command).
    let confirm_pairing = || {
        let mut s = shared.lock().unwrap();
        if let Some(p) = s.pair.as_mut() {
            if p.decision.is_none() && p.result.is_none() {
                if let Some(code) = &p.code {
                    println!("pairing with {}: code {code} (accepting)", p.peer_name);
                    p.decision = Some(true);
                }
            }
            if let Some(r) = p.result.take() {
                match r {
                    Ok(n) => println!("paired with {n}"),
                    Err(e) => println!("pairing failed: {e}"),
                }
                s.pair = None;
                return true;
            }
        }
        false
    };
    match args[0].as_str() {
        "list" => {
            std::thread::sleep(Duration::from_secs(5));
            let s = shared.lock().unwrap();
            println!("nearby:");
            for n in s.nearby.values() {
                let paired = if s.peers.iter().any(|p| p.id == n.id) { " (paired)" } else { "" };
                println!("  {}  {}  {}  {}{paired}", n.id, n.name, n.os, n.addr);
            }
            println!("paired:");
            for p in &s.peers {
                println!("  {}  {}  last sync {}", p.id, p.name, p.last_sync);
            }
        }
        "pair" => {
            let id = args.get(1).cloned().unwrap_or_default();
            if !wait_for(10, &|s| s.nearby.contains_key(&id)) {
                anyhow::bail!("device {id} not found on the network");
            }
            svc.pair_with(&id);
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(130) && !confirm_pairing() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        "sync" => {
            let peers: Vec<String> = shared.lock().unwrap().peers.iter().map(|p| p.id.clone()).collect();
            wait_for(6, &|s| peers.iter().all(|p| s.nearby.contains_key(p)));
            svc.sync_all(None);
            std::thread::sleep(Duration::from_millis(300));
            wait_for(300, &|s| s.syncing.is_empty());
            let s = shared.lock().unwrap();
            for p in &s.peers {
                println!("{}: {}", p.name, s.status.get(&p.id).map_or("not on the network", |v| v.as_str()));
            }
        }
        "games" | "fetch" => {
            let id = args.get(1).cloned().unwrap_or_default();
            wait_for(10, &|s| s.nearby.contains_key(&id));
            svc.request_library(&id);
            wait_for(30, &|s| s.remote_library.contains_key(&id));
            let list = shared.lock().unwrap().remote_library.get(&id).cloned();
            let games = match list {
                Some(Ok(g)) => g,
                Some(Err(e)) => anyhow::bail!("{e}"),
                None => anyhow::bail!("no answer from {id}"),
            };
            if args[0] == "games" {
                for g in &games {
                    println!("  {}  {}  ({} files, {} bytes)", g.index, g.title, g.files, g.size);
                }
            } else {
                let n: usize = std::env::var("KLIKCORE_FETCH").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
                let g = games.iter().find(|g| g.index == n).ok_or_else(|| anyhow::anyhow!("no game {n}"))?;
                svc.fetch_game(&id, g);
                wait_for(3600, &|s| s.transfers.iter().all(|t| t.result.is_some()));
                for t in &shared.lock().unwrap().transfers {
                    match &t.result {
                        Some(Ok(p)) => println!("copied {} ({} bytes) to {}", t.title, t.done, p.display()),
                        Some(Err(e)) => println!("copy of {} failed: {e}", t.title),
                        None => println!("copy of {} still running", t.title),
                    }
                }
            }
        }
        "serve" => loop {
            confirm_pairing();
            print_messages();
            std::thread::sleep(Duration::from_millis(200));
        },
        other => anyhow::bail!("unknown --sync command {other} (list, pair ID, sync, serve)"),
    }
    print_messages();
    Ok(())
}

fn run_probe(game: ctf_loader::GameData, save_dir: Option<PathBuf>) {
    use std::collections::BTreeMap;
    let frames = game.frames.len();
    let names: Vec<String> = game.frames.iter().map(|f| f.name.clone()).collect();
    let plugins = runtime::plugin::names(&game);
    let save_dir = save_dir.unwrap_or_else(|| std::env::temp_dir().join(format!("klikcore-probe-{}", std::process::id())));
    let mut rt = runtime::Runtime::with_save_root(game, 0, Some(save_dir));
    rt.files.isolated = true;
    // feature -> (uses, frames)
    let mut found: BTreeMap<String, (u64, Vec<usize>)> = BTreeMap::new();
    let mut crashed = Vec::new();
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for f in 0..frames {
        rt.unimplemented.borrow_mut().clear();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rt.load_frame(f);
            rt.probe_events();
        }));
        if let Err(e) = r {
            let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            crashed.push((f, msg));
        }
        for (k, n) in rt.unimplemented.borrow().iter() {
            let e = found.entry(k.clone()).or_default();
            e.0 += n;
            e.1.push(f);
        }
    }
    std::panic::set_hook(quiet);
    let mut v: Vec<_> = found.into_iter().collect();
    v.sort_by(|a, b| b.1 .1.len().cmp(&a.1 .1.len()).then(a.0.cmp(&b.0)));
    println!("probed {frames} frames; unsupported features: {}", v.len());
    for (k, (_, fr)) in &v {
        let list: Vec<String> = fr.iter().take(6).map(|f| format!("{f} \"{}\"", names[*f])).collect();
        let more = if fr.len() > 6 { format!(" +{}", fr.len() - 6) } else { String::new() };
        println!("  {:3} frames  {}  [{}{more}]", fr.len(), plugins.describe(k), list.join(", "));
    }
    for p in rt.plugin_problems() {
        println!("  {p}");
    }
    for (f, m) in &crashed {
        println!("  PANIC in frame {f} \"{}\": {m}", names[*f]);
    }
}

fn run_sweep(game: ctf_loader::GameData, ticks: u64, save_dir: Option<PathBuf>) {
    let save_dir = save_dir.unwrap_or_else(|| std::env::temp_dir().join("klikcore-sweep"));
    print!("{}", runtime::scenario::sweep(game, ticks, save_dir));
}

fn run_scenarios(target: &std::path::Path) -> Result<()> {
    use klikcore::runtime::scenario::{find_scenarios, run_scenario};
    let files = if target.is_dir() { find_scenarios(target) } else { vec![target.to_path_buf()] };
    let mut failed = 0;
    for f in &files {
        let t = Instant::now();
        match run_scenario(f) {
            Ok(r) => {
                let status = if r.passed() { "PASS" } else { "FAIL" };
                println!("{status} {} ({:.1?})", r.name, t.elapsed());
                for l in &r.log {
                    println!("     {l}");
                }
                for e in &r.failures {
                    println!("  !! {e}");
                }
                failed += (!r.passed()) as usize;
            }
            Err(e) => {
                println!("ERROR {}: {e:#}", f.display());
                failed += 1;
            }
        }
    }
    println!("{} passed, {failed} failed", files.len() - failed);
    if failed > 0 {
        std::process::exit(1);
    }
    Ok(())
}
