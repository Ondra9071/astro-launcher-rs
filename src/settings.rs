//! Settings that can be changed in the web panel.
//!
//! The game rewrites its files while it runs, so changes for it wait in a separate
//! file until the next start. Those for the launcher apply at once.

use crate::{Paths, Result, ini::Ini, ini::SETTINGS, saves, sys};
use serde_json::{Map, Value, json};
use std::{fs, io};

enum Kind {
    Text,
    World,
    Bool,
    Int(i64, i64),
}
use Kind::*;

pub const WORLD: &str = "ActiveSaveFileDescriptiveName";
const LAUNCHER_SECTION: &str = "Launcher";

/// (group, key, label, default, kind)
type Field = (&'static str, &'static str, &'static str, &'static str, Kind);

const GAME: &[Field] = &[
    ("Server", "ServerName", "Server name", "", Text),
    ("Server", "OwnerName", "Owner (Steam name)", "", Text),
    ("Server", "ServerPassword", "Server password", "", Text),
    ("Server", "MaximumPlayerCount", "Maximum players", "8", Int(1, 8)),
    ("Server", "DenyUnlistedPlayers", "Whitelisted players only", "False", Bool),
    ("Server", "PlayerActivityTimeout", "Kick when idle (seconds, 0 = off)", "0", Int(0, 1_000_000)),
    ("World", WORLD, "World", "SAVE_1", World),
    ("World", "AutoSaveGameInterval", "Autosave every (seconds)", "900", Int(60, 1_000_000)),
    ("World", "BackupSaveGamesInterval", "In-game backup every (seconds)", "7200", Int(60, 1_000_000)),
    ("World", "bLoadAutoSave", "Load autosaves", "True", Bool),
    ("Advanced", "MaxServerFramerate", "Tick rate with players", "30", Int(5, 120)),
    ("Advanced", "MaxServerIdleFramerate", "Tick rate when empty", "3", Int(1, 120)),
    ("Advanced", "bDisableServerTravel", "Disable server travel", "False", Bool),
    ("Advanced", "bWaitForPlayersBeforeShutdown", "Wait for players before shutdown", "False", Bool),
    ("Advanced", "VerbosePlayerProperties", "Verbose player properties", "False", Bool),
];

const LAUNCHER: &[Field] = &[
    ("Backups", "BackupMinutes", "Back up every (minutes, 0 = off)", "30", Int(0, 10_080)),
    ("Backups", "KeepAllHours", "Keep all backups for (hours)", "24", Int(0, 100_000)),
    ("Backups", "KeepDailyDays", "Then one a day for (days)", "14", Int(0, 10_000)),
    ("Backups", "KeepWeeklyWeeks", "Then one a week for (weeks)", "8", Int(0, 1_000)),
    ("Launcher", "UpdateOnStart", "Update the game when the container starts", "True", Bool),
    ("Launcher", "IdleMinutes", "Free memory when empty for (minutes, 0 = off)", "1", Int(0, 10_080)),
];

/// The value in the form the game expects, or what is wrong with it.
fn normalize(kind: &Kind, value: &str) -> std::result::Result<String, String> {
    let value = value.trim();
    match kind {
        Text if value.chars().count() <= 100 && !value.contains(char::is_control) => Ok(value.to_owned()),
        Text => Err("at most 100 characters on one line".into()),
        World
            if (1..=60).contains(&value.chars().count())
                && !value.starts_with('.')
                && !value.contains(|c: char| c.is_control() || "/\\:*?\"<>|$".contains(c)) =>
        {
            Ok(value.to_owned())
        }
        World => Err("1-60 characters, without / \\ : * ? \" < > | $ and not starting with a dot".into()),
        Bool => match value.to_ascii_lowercase().as_str() {
            "true" => Ok("True".into()),
            "false" => Ok("False".into()),
            _ => Err("must be True or False".into()),
        },
        Int(min, max) => match value.parse::<f64>() {
            Ok(n) if n.fract() == 0.0 && n >= *min as f64 && n <= *max as f64 => Ok(format!("{n:.0}")),
            _ => Err(format!("must be a whole number between {min} and {max}")),
        },
    }
}

fn pending(paths: &Paths) -> Map<String, Value> {
    fs::read(paths.pending_settings()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn list(paths: &Paths) -> Result<Value> {
    let pending = pending(paths);
    let game = Ini::load(&paths.settings_ini())?;
    let launcher = Ini::load(&paths.launcher_ini())?;
    let describe = |ini: &Ini, section, immediate: bool, (group, key, label, default, kind): &Field| {
        let current = ini.get(section, key).unwrap_or(default);
        let current = normalize(kind, current).unwrap_or_else(|_| current.to_owned());
        let waiting = pending.get(*key).and_then(Value::as_str);
        let value = waiting.unwrap_or(&current);
        let mut field = json!({
            "group": group,
            "key": key,
            "label": label,
            "type": match kind { Text => "text", World => "world", Bool => "bool", Int(..) => "number" },
            "value": value,
            "pending": waiting.is_some_and(|w| w != current),
            "immediate": immediate,
        });
        if matches!(kind, World) {
            let mut worlds: Vec<_> =
                saves::listing(paths, "saves").iter().map(|(n, _)| saves::world(n).to_owned()).collect();
            worlds.push(value.to_owned());
            worlds.sort();
            worlds.dedup();
            field["options"] = json!(worlds);
        }
        field
    };
    let mut fields: Vec<_> = GAME.iter().map(|f| describe(&game, SETTINGS, false, f)).collect();
    fields.extend(LAUNCHER.iter().map(|f| describe(&launcher, LAUNCHER_SECTION, true, f)));
    Ok(json!(fields))
}

pub fn change(paths: &Paths, changes: &Map<String, Value>) -> std::result::Result<(), String> {
    let (mut game, mut launcher) = (Vec::new(), Vec::new());
    for (key, value) in changes {
        let (list, field) = match GAME.iter().find(|f| f.1 == key) {
            Some(field) => (&mut game, field),
            None => {
                let field = LAUNCHER.iter().find(|f| f.1 == key);
                (&mut launcher, field.ok_or_else(|| format!("Unknown setting {key}."))?)
            }
        };
        let (_, key, label, _, kind) = field;
        let value = value.as_str().ok_or_else(|| format!("{label}: invalid value."))?;
        let value = normalize(kind, value).map_err(|e| format!("{label}: {e}."))?;
        // The game's console cannot create a world with any other name.
        if matches!(kind, World)
            && !value.is_ascii()
            && !saves::listing(paths, "saves").iter().any(|(n, _)| saves::world(n) == value)
        {
            return Err(format!("{label}: a new name can only use plain English letters, digits and punctuation."));
        }
        list.push((*key, value));
    }
    save(paths, game, launcher).map_err(|e| e.to_string())
}

fn save(paths: &Paths, game: Vec<(&str, String)>, launcher: Vec<(&str, String)>) -> io::Result<()> {
    if !game.is_empty() {
        let mut merged = pending(paths);
        merged.extend(game.into_iter().map(|(k, v)| (k.to_owned(), v.into())));
        sys::write_atomic(&paths.pending_settings(), Value::Object(merged).to_string().as_bytes())?;
    }
    if !launcher.is_empty() {
        let mut ini = Ini::load(&paths.launcher_ini())?;
        launcher.iter().for_each(|(k, v)| ini.set(LAUNCHER_SECTION, k, v));
        ini.save(&paths.launcher_ini())?;
    }
    Ok(())
}

/// Look up the launcher's settings. Missing or invalid ones are replaced by the
/// defaults, in the file as well.
pub fn launcher(paths: &Paths) -> Result<impl Fn(&str) -> String> {
    let mut ini = Ini::load(&paths.launcher_ini())?;
    let before = ini.text();
    for (_, key, _, default, kind) in LAUNCHER {
        if let Some(value) = ini.get(LAUNCHER_SECTION, key) {
            match normalize(kind, value) {
                Ok(_) => continue,
                Err(e) => crate::warn!("Launcher.ini: {key} {e}, using {default}"),
            }
        }
        ini.set(LAUNCHER_SECTION, key, default);
    }
    if ini.text() != before {
        ini.save(&paths.launcher_ini())?;
    }
    Ok(move |key: &str| {
        let field = LAUNCHER.iter().find(|f| f.1 == key);
        let value = ini.get(LAUNCHER_SECTION, key).unwrap_or_default();
        field.and_then(|f| normalize(&f.4, value).ok()).unwrap_or_default()
    })
}

pub fn select_world(paths: &Paths, name: &str) -> Result<()> {
    let change_world = Map::from_iter([(WORLD.to_owned(), name.into())]);
    change(paths, &change_world).map_err(Into::into)
}

/// Called while the game is not running.
pub fn apply_pending(paths: &Paths) -> Result<()> {
    let pending = pending(paths);
    if pending.is_empty() {
        return Ok(());
    }
    let mut ini = Ini::load(&paths.settings_ini())?;
    for (_, key, _, _, kind) in GAME {
        let Some(value) = pending.get(*key).and_then(Value::as_str) else { continue };
        let Ok(value) = normalize(kind, value) else { continue };
        // A new owner has to claim the server again.
        if *key == "OwnerName" && ini.get(SETTINGS, key).unwrap_or("") != value {
            ini.set(SETTINGS, "OwnerGuid", "0");
        }
        ini.set(SETTINGS, key, &value);
    }
    ini.save(&paths.settings_ini())?;
    fs::remove_file(paths.pending_settings())?;
    crate::log!("applied the settings changed in the web panel");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn changes_wait_and_are_applied_once() {
        let root = std::env::temp_dir().join(format!("astro-settings-{}", std::process::id()));
        let paths = Paths::new(&root);
        fs::create_dir_all(paths.config()).unwrap();
        fs::create_dir_all(paths.state()).unwrap();
        fs::create_dir_all(paths.saves()).unwrap();
        fs::write(paths.saves().join("Base$c2026.01.01-00.00.00.savegame"), "").unwrap();
        fs::write(
            paths.settings_ini(),
            "[/Script/Astro.AstroServerSettings]\nOwnerName=A\nOwnerGuid=7\nMaxServerFramerate=30.000000\nPlayerProperties=(x)\n",
        )
        .unwrap();

        change(&paths, &changes(json!({"OwnerName": "Zoë", "MaxServerFramerate": "30"}))).unwrap();
        assert!(!fs::read_to_string(paths.settings_ini()).unwrap().contains("Zoë"));
        let listed = list(&paths).unwrap();
        let find = |k: &str| listed.as_array().unwrap().iter().find(|f| f["key"] == k).unwrap().clone();
        assert_eq!((&find("OwnerName")["value"], &find("OwnerName")["pending"]), (&json!("Zoë"), &json!(true)));
        assert_eq!(find("MaxServerFramerate")["pending"], false);
        assert_eq!(find("MaximumPlayerCount")["value"], "8");
        assert_eq!(find(WORLD)["options"], json!(["Base", "SAVE_1"]));

        apply_pending(&paths).unwrap();
        let ini = Ini::load(&paths.settings_ini()).unwrap();
        assert_eq!(ini.get(SETTINGS, "OwnerName"), Some("Zoë"));
        assert_eq!(ini.get(SETTINGS, "OwnerGuid"), Some("0"));
        assert_eq!(ini.get(SETTINGS, "PlayerProperties"), Some("(x)"));
        assert!(!paths.pending_settings().exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn launcher_settings_apply_at_once() {
        use crate::config::Config;
        let root = std::env::temp_dir().join(format!("astro-launcher-{}", std::process::id()));
        let paths = Paths::new(&root);
        fs::create_dir_all(paths.config()).unwrap();
        fs::create_dir_all(paths.state()).unwrap();
        assert_eq!(Config::load(&paths).unwrap(), Config::default());

        change(&paths, &changes(json!({"KeepDailyDays": "30", "UpdateOnStart": "False"}))).unwrap();
        assert!(!paths.pending_settings().exists());
        let config = Config::load(&paths).unwrap();
        assert_eq!((config.keep.days, config.keep.hours, config.update), (30, 24, false));

        let mixed = changes(json!({"KeepDailyDays": "5", "MaximumPlayerCount": "99"}));
        assert!(change(&paths, &mixed).is_err());
        assert_eq!(Config::load(&paths).unwrap(), config);

        fs::write(paths.launcher_ini(), "[Launcher]\nKeepAllHours=lots\nupdateonstart=x\n").unwrap();
        assert_eq!(Config::load(&paths).unwrap(), Config::default());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_dangerous_values() {
        let paths = Paths::new(std::path::Path::new("/nonexistent"));
        for bad in [
            json!({"ServerName": "a\r\nConsolePassword=x"}),
            json!({"ConsolePassword": "x"}),
            json!({"MaximumPlayerCount": "9"}),
            json!({"MaximumPlayerCount": "NaN"}),
            json!({"ActiveSaveFileDescriptiveName": "../x"}),
            json!({"ActiveSaveFileDescriptiveName": "Zoë"}),
            json!({"bLoadAutoSave": "maybe"}),
            json!({"ServerName": 5}),
        ] {
            assert!(change(&paths, &changes(bad.clone())).is_err(), "{bad}");
        }
    }
}
