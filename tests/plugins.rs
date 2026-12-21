//! KlikCore's own versions of plugins against the plugin files themselves, run in the
//! emulator. Needs games of your own: set KLIKCORE_TEST_PLUGINS to a game file that
//! includes the plugin (several: separated by `;`); without it these tests do nothing.

use klikcore::ctf_loader::{self, events::Comparison, GameData, ObjectProperties};
use klikcore::runtime::ext;
use klikcore::runtime::files::SaveFs;
use klikcore::runtime::plugin::{Arg, Kind, Plugins};
use klikcore::runtime::value::Value;

fn games_with(plugin: &str) -> Vec<GameData> {
    std::env::var("KLIKCORE_TEST_PLUGINS")
        .unwrap_or_default()
        .split(';')
        .filter(|p| !p.is_empty())
        .map(|p| GameData::load(p).expect("game loads"))
        .filter(|g| g.extensions.iter().any(|e| e.name.eq_ignore_ascii_case(plugin)))
        .collect()
}

/// The stored settings of the first object of a plugin.
fn settings(game: &GameData, plugin: &str) -> (Vec<u8>, u32) {
    let e = game.extensions.iter().find(|e| e.name.eq_ignore_ascii_case(plugin)).expect("listed");
    game.objects
        .iter()
        .find_map(|o| match (&o.kind, &o.props) {
            (ctf_loader::ObjectKind::Extension(t), ObjectProperties::Common(c)) if *t as i32 - 32 == e.handle as i32 => {
                Some((c.extension_data.clone().unwrap_or_default(), c.extension_version))
            }
            _ => None,
        })
        .unwrap_or_default()
}

struct Random(u32);

impl Random {
    fn below(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) % n
    }
}

/// Kinds of parameters: g group, i item, s text, n number, 0 / 1 that number.
fn value(kind: char, r: &mut Random) -> Value {
    let pick = |r: &mut Random, l: &[&str]| Value::Str(l[r.below(l.len() as u32) as usize].to_string());
    match kind {
        'g' => pick(r, &["Night", "options", "Player One"]),
        'i' => pick(r, &["score", "Name", "volume level"]),
        's' => pick(r, &["hello", "a b=c", "12", "", "3.5", "[x]"]),
        'n' => Value::Int([0, 1, 7, -3, 1000][r.below(5) as usize]),
        'k' => Value::Int(r.below(4) as i32),
        d => Value::Int(d.to_digit(10).unwrap_or(0) as i32),
    }
}

/// Play the same random actions to both and compare all answers after each.
fn compare(plugin: &str, setup: &[(usize, &[Value])], conditions: &[(usize, &str)], actions: &[(usize, &str)], expressions: &[(usize, &str)]) {
    for game in games_with(plugin) {
        let (data, version) = settings(&game, plugin);
        let dir = std::env::temp_dir().join(format!("klikcore-compare-{plugin}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut wrong = std::collections::BTreeMap::new();
        for seed in 0..40 {
            let mut r = Random(seed * 77 + 5);
            let fs = |n: &str| {
                let mut f = SaveFs::new(&dir.join("game").join("game.exe"), dir.join(format!("{n}{seed}")));
                f.isolated = true;
                f
            };
            let own_fs = fs("own");
            let mut own = ext::create(plugin, Some(&data), &ext::Shared::default()).expect("has its own version");
            let mut theirs = Plugins::new(&game, fs("plugin")).expect("the game has plugins");
            assert!(theirs.create(1, plugin, &data, version, (0.0, 0.0)), "{:?}", theirs.problems);
            let pass = |v: &[Value]| v.iter().cloned().map(Arg::Value).collect::<Vec<_>>();
            for (n, v) in setup {
                assert!(own.action(*n, v, &own_fs));
                theirs.run(1, Kind::Action, *n, &pass(v), false).expect("runs");
            }
            let mut history = Vec::new();
            let before = wrong.len();
            for _ in 0..60 {
                // After a difference the two only drift apart.
                if wrong.len() > before {
                    break;
                }
                let (n, kinds) = actions[r.below(actions.len() as u32) as usize];
                let v: Vec<Value> = kinds.chars().map(|k| value(k, &mut r)).collect();
                own.action(n, &v, &own_fs);
                history.push(format!("{n}{v:?}"));
                assert!(theirs.run(1, Kind::Action, n, &pass(&v), false).is_some(), "{:?}", theirs.problems);
                for (n, kinds) in expressions {
                    let v: Vec<Value> = kinds.chars().map(|k| value(k, &mut r)).collect();
                    let a = own.expression(*n, &v, &own_fs);
                    let b = theirs.run(1, Kind::Expression, *n, &pass(&v), false);
                    let same = match (&a, &b) {
                        (Some(a), Some(b)) if a.is_str() == b.is_str() => a == b || !a.is_str() && (a.as_f64() - b.as_f64()).abs() < 1e-4,
                        _ => false,
                    };
                    if !same {
                        let last = history[history.len().saturating_sub(4)..].join(" ");
                        wrong.entry(format!("expression {n}")).or_insert(format!("{v:?}: own {a:?}, plugin {b:?} after {last}"));
                    }
                }
                for (n, kinds) in conditions {
                    let v: Vec<Value> = kinds.chars().map(|k| value(k, &mut r)).collect();
                    let a = own.condition(*n, &v, Comparison::Equal, &own_fs);
                    let b = theirs.run(1, Kind::Condition, *n, &pass(&v), false).map(|v| v.as_i32() != 0);
                    if a != b {
                        let last = history[history.len().saturating_sub(4)..].join(" ");
                        wrong.entry(format!("condition {n}")).or_insert(format!("{v:?}: own {a:?}, plugin {b:?} after {last}"));
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        let list: Vec<String> = wrong.iter().map(|(k, v)| format!("{k} {v}")).collect();
        assert!(list.is_empty(), "{plugin} in {}:\n{}", game.name, list.join("\n"));
    }
}

/// INI++ is run from the plugin itself; KlikCore's simpler version only has to agree on
/// everyday reading and writing.
#[test]
fn ini_plus_plus() {
    compare(
        "INI++15",
        &[(42, &[Value::Str("test.ini".into()), Value::Int(1)]), (0, &[Value::Str("Night".into()), Value::Int(0)])],
        &[(0, ""), (1, "i"), (3, "g"), (4, "gi")],
        &[(0, "g0"), (1, "i0n"), (2, "is"), (9, ""), (10, "i"), (14, "gi0n"), (15, "gis"), (28, "g"), (29, "gi"), (30, "i"), (32, "")],
        &[(0, "in"), (1, "is"), (7, ""), (8, "gin"), (9, "gis"), (16, ""), (17, "g"), (18, ""), (38, "")],
    );
}

#[test]
fn ini_object() {
    compare(
        "kcini",
        &[(6, &[Value::Str("test.ini".into())])],
        &[],
        &[
            (0, "g"), (1, "i"), (2, "n"), (5, "s"), (7, "in"), (8, "gin"), (9, "is"), (10, "gis"), (11, "i"), (12, "gi"), (13, "g"),
        ],
        &[(0, ""), (1, ""), (2, "i"), (3, "gi"), (4, "i"), (5, "gi")],
    );
}

/// A plugin can raise its own events: INI++ says "on new item" (-93).
#[test]
fn raised_events() {
    for game in games_with("INI++15") {
        let (data, version) = settings(&game, "INI++15");
        let dir = std::env::temp_dir().join(format!("klikcore-raised-{}", std::process::id()));
        let mut fs = SaveFs::new(&dir.join("game.exe"), dir.join("save"));
        fs.isolated = true;
        let mut p = Plugins::new(&game, fs).expect("the game has plugins");
        assert!(p.create(7, "INI++15", &data, version, (0.0, 0.0)));
        p.take_raised();
        let args = [Value::Str("new".into()), Value::Str("text".into())].map(Arg::Value);
        p.run(7, Kind::Action, 2, &args, false).expect("runs");
        assert!(p.take_raised().contains(&(7, -93)));
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A save KlikCore's own INI++ wrote (up to 2.0.16) is handed to the plugin once.
#[test]
fn old_ini_saves_are_carried_over() {
    for game in games_with("INI++15") {
        let (data, version) = settings(&game, "INI++15");
        let Some(name) = ext::ini::IniPlus::file_name(&data) else { continue };
        let dir = std::env::temp_dir().join(format!("klikcore-carry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut fs = SaveFs::new(&game.path, dir.clone());
        fs.isolated = true;
        let old = fs.sandboxed(&name);
        std::fs::create_dir_all(old.parent().expect("in a folder")).unwrap();
        std::fs::write(&old, "[kept]\r\nnight=5\r\n").unwrap();
        // The frame with the object: the first that makes the plugin write its file.
        let path = game.path.clone();
        for f in 0..game.frames.len() {
            let mut rt = klikcore::runtime::Runtime::with_save_root(GameData::load(&path).unwrap(), f, Some(dir.clone()));
            rt.files.isolated = true;
            rt.load_frame(f);
        }
        let mut p = Plugins::new(&game, fs).expect("the game has plugins");
        assert!(p.create(1, "INI++15", &data, version, (0.0, 0.0)));
        let args = [Value::Str("kept".into()), Value::Str("night".into()), Value::Int(0)].map(Arg::Value);
        assert_eq!(p.run(1, Kind::Expression, 8, &args, false).map(|v| v.as_i32()), Some(5));
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// An event a plugin raises runs the game's own events for it, at once and only then.
#[test]
fn raised_events_run_the_games_events() {
    use klikcore::ctf_loader::events::{Ace, EventGroup, Param, ParamEntry};
    use klikcore::runtime::Runtime;
    for mut game in games_with("INI++15") {
        let (data, version) = settings(&game, "INI++15");
        let handle = game.extensions.iter().find(|e| e.name.eq_ignore_ascii_case("INI++15")).unwrap().handle as i16 + 32;
        let is_ini = |o: &&ctf_loader::ObjectInfo| matches!(o.kind, ctf_loader::ObjectKind::Extension(t) if t == handle);
        let ini = game.objects.iter().find(is_ini).unwrap().handle;
        let ace = |object_type: i16, num: i16, text: &[&str]| Ace {
            object_type,
            num,
            object_info: ini,
            object_info_list: 0,
            flags: 0,
            other_flags: 0,
            def_type: 0,
            identifier: 0,
            params: text.iter().map(|t| ParamEntry { code: 45, value: Param::String(t.to_string()) }).collect(),
        };
        let frame = game.frames.iter().position(|f| f.instances.iter().any(|i| i.object_info == ini)).expect("used in a frame");
        game.frames[frame].event_sheet = ctf_loader::events::Events {
            groups: vec![
                EventGroup { flags: 0, conditions: vec![ace(handle, -93, &[])], actions: vec![ace(handle, 95, &["log", "raised", "yes"])] },
                EventGroup { flags: 0, conditions: vec![ace(handle, -92, &[])], actions: vec![ace(handle, 95, &["log", "never", "yes"])] },
                EventGroup {
                    flags: 0,
                    conditions: vec![ace(-3, -1, &[])],
                    actions: vec![ace(handle, 95, &["log", "first", "yes"]), ace(handle, 124, &[])],
                },
            ],
        };
        let dir = std::env::temp_dir().join(format!("klikcore-events-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut fs = SaveFs::new(&game.path, dir.clone());
        fs.isolated = true;
        let original = GameData::load(&game.path).unwrap();
        let mut rt = Runtime::with_save_root(game, frame, Some(dir.clone()));
        rt.files.isolated = true;
        rt.load_frame(frame);
        for _ in 0..3 {
            rt.tick(&Default::default());
        }
        assert_eq!(rt.plugin_problems(), Vec::<String>::new());
        let mut p = Plugins::new(&original, fs).expect("the game has plugins");
        assert!(p.create(1, "INI++15", &data, version, (0.0, 0.0)));
        let mut read = |item: &str| {
            let args = [Value::Str("log".into()), Value::Str(item.into()), Value::Str("no".into())].map(Arg::Value);
            p.run(1, Kind::Expression, 9, &args, false).map(|v| v.to_string()).unwrap_or_default()
        };
        assert_eq!((read("first"), read("raised")), ("yes".into(), "yes".into()));
        println!("saved event: {}", read("never"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
