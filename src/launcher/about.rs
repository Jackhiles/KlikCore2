//! What a game is made of, read in the background for its page: engine version, size,
//! screens, and which plugins it uses and how they run.

use std::path::Path;

/// How a plugin's features are provided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Served {
    /// KlikCore has its own version.
    BuiltIn,
    /// The game's own plugin file runs, in the emulator.
    Itself,
    /// Neither.
    Missing,
}

#[derive(Debug, Clone, Default)]
pub struct About {
    pub engine: String,
    pub author: String,
    pub size: (u32, u32),
    pub screens: usize,
    pub bytes: u64,
    /// Name and how it runs, the ones that don't first.
    pub plugins: Vec<(String, Served)>,
}

pub fn read(path: &Path) -> Option<About> {
    use crate::runtime::{ext, files::SaveFs, plugin::Plugins, widgets::WidgetKind};
    let game = crate::ctf_loader::GameData::load(path).ok()?;
    let own = |n: &str| WidgetKind::from_ext_name(n).is_some() || ext::has_own(n);
    let mut host = None;
    let mut plugins: Vec<(String, Served)> = Vec::new();
    for e in &game.extensions {
        let served = if own(&e.name) {
            Served::BuiltIn
        } else {
            let host = host.get_or_insert_with(|| Plugins::new(&game, SaveFs::new(path, std::env::temp_dir().join("klikcore-about"))));
            let runs = host.as_mut().is_some_and(|p| p.load(&e.name).is_ok());
            match runs {
                true => Served::Itself,
                _ if ext::create(&e.name, None, &Default::default()).is_some() => Served::BuiltIn,
                _ => Served::Missing,
            }
        };
        plugins.push((e.name.clone(), served));
    }
    plugins.sort_by_key(|(n, s)| (*s != Served::Missing, *s != Served::Itself, n.to_lowercase()));
    let engine = if game.old {
        "Multimedia Fusion 1.5 or older".to_string()
    } else if game.product_build >= 280 {
        format!("Clickteam Fusion 2.5 (build {})", game.product_build)
    } else {
        format!("Multimedia Fusion 2 (build {})", game.product_build)
    };
    Some(About {
        engine,
        author: game.author.trim().to_string(),
        size: (game.header.window_width as u32, game.header.window_height as u32),
        screens: game.frames.len(),
        bytes: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        plugins,
    })
}
