//! Save files are called `<World>$<flags><YYYY.MM.DD-HH.MM.SS>.savegame`, where the
//! flags are letters, such as `c` for a creative world.

use crate::{Paths, Result, config::Keep, ini::Ini, ini::SETTINGS, log, settings, sys};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

fn list(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "savegame"))
        .collect();
    files.sort();
    files
}

const DEFAULT_WORLD: &str = "SAVE_1";

pub fn world(name: &str) -> &str {
    name.rsplit_once('$').map_or(name, |(world, _)| world)
}

/// Without the flags, so that it sorts by time.
fn date(name: &str) -> &str {
    name.rsplit_once('$').map_or("", |(_, rest)| rest.trim_start_matches(|c: char| c.is_ascii_alphabetic()))
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// (name, size) of the files in `saves` or `backups`, newest first.
pub fn listing(paths: &Paths, kind: &str) -> Vec<(String, u64)> {
    let dir = match kind {
        "saves" => paths.saves(),
        "backups" => paths.backups(),
        _ => return Vec::new(),
    };
    let mut files: Vec<_> =
        list(&dir).iter().filter_map(|p| Some((file_name(p), fs::metadata(p).ok()?.len()))).collect();
    files.sort_by(|a, b| date(&b.0).cmp(date(&a.0)));
    files
}

type State = Vec<(PathBuf, SystemTime, u64)>;

pub fn snapshot(paths: &Paths) -> State {
    list(&paths.saves())
        .into_iter()
        .filter_map(|p| {
            let m = fs::metadata(&p).ok()?;
            Some((p, m.modified().ok()?, m.len()))
        })
        .collect()
}

/// Wait for the game to finish writing a save it was asked for.
pub fn wait_for_change(paths: &Paths, before: &State, limit: Duration) -> bool {
    let start = Instant::now();
    let mut last = snapshot(paths);
    while start.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(500));
        let now = snapshot(paths);
        if now != *before && now == last && !now.is_empty() {
            return true;
        }
        last = now;
    }
    false
}

pub fn backup(paths: &Paths, keep: Keep) -> Result<usize> {
    let dir = paths.backups();
    fs::create_dir_all(&dir)?;
    let mut copied = 0;
    for src in list(&paths.saves()) {
        let dest = dir.join(file_name(&src));
        let meta = fs::metadata(&src)?;
        if fs::metadata(&dest).is_ok_and(|d| d.len() == meta.len() && d.modified().ok() >= meta.modified().ok()) {
            continue;
        }
        let part = dest.with_extension("part");
        match fs::copy(&src, &part) {
            Ok(_) => fs::rename(&part, &dest)?,
            // The game replaces old saves while we read the directory.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
        copied += 1;
    }
    if copied > 0 {
        log!("backed up {copied} save file(s)");
    }
    prune(&dir, keep, to_seconds(sys::now()))?;
    Ok(copied)
}

fn prune(dir: &Path, keep: Keep, now: i64) -> io::Result<()> {
    let mut worlds: BTreeMap<String, Vec<(i64, PathBuf)>> = BTreeMap::new();
    for file in list(dir) {
        let name = file_name(&file);
        // Files we cannot date are left alone.
        if let Some(time) = seconds(date(&name)) {
            worlds.entry(world(&name).to_owned()).or_default().push((time, file));
        }
    }
    for mut files in worlds.into_values() {
        files.sort();
        let newest = files.last().map_or(now, |f| f.0);
        // Counted from the last backup, so nothing expires while nobody plays.
        let now = now.min(newest);
        let (mut last_day, mut last_week) = (None, None);
        for (time, file) in files.iter().rev() {
            let (day, week) = (day_of(*time), week_of(*time));
            let of_day = last_day.replace(day) != Some(day) && day_of(now) - day < keep.days.into();
            let of_week = last_week.replace(week) != Some(week) && week_of(now) - week < keep.weeks.into();
            let recent = now - time <= i64::from(keep.hours) * 3600;
            if !(recent || of_day || of_week || *time == newest) {
                fs::remove_file(file)?;
            }
        }
    }
    Ok(())
}

fn day_of(seconds: i64) -> i64 {
    seconds.div_euclid(24 * 3600)
}

/// Weeks start on Monday; day 0 was a Thursday.
fn week_of(seconds: i64) -> i64 {
    (day_of(seconds) + 3).div_euclid(7)
}

/// `YYYY.MM.DD-HH.MM.SS` as seconds since 1970, ignoring time zones.
fn seconds(date: &str) -> Option<i64> {
    let date = date.strip_suffix(".savegame").unwrap_or(date);
    let parts: Vec<i64> = date.split(['.', '-']).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok().map(to_seconds)
}

fn to_seconds([year, month, day, hour, minute, second]: [i64; 6]) -> i64 {
    // Years start in March here, which puts the leap day at the end.
    let year = if month <= 2 { year - 1 } else { year };
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = 365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + day_of_year - 719_468;
    ((days * 24 + hour) * 60 + minute) * 60 + second
}

/// The selected world, if it has no save yet.
pub fn missing_world(paths: &Paths) -> Result<Option<String>> {
    let mut ini = Ini::load(&paths.settings_ini())?;
    let name = ini.get(SETTINGS, settings::WORLD).filter(|n| !n.is_empty()).unwrap_or(DEFAULT_WORLD).to_owned();
    let worlds: Vec<_> = listing(paths, "saves").iter().map(|(n, _)| world(n).to_owned()).collect();
    if worlds.contains(&name) || (worlds.is_empty() && name == DEFAULT_WORLD) {
        return Ok(None);
    }
    // File names are not case sensitive for the game.
    if let Some(same) = worlds.iter().find(|w| w.to_lowercase() == name.to_lowercase()) {
        ini.set(SETTINGS, settings::WORLD, same);
        ini.save(&paths.settings_ini())?;
        return Ok(None);
    }
    Ok(Some(name))
}

pub fn delete_backup(paths: &Paths, name: &str) -> Result<()> {
    find_backup(paths, name)?;
    fs::remove_file(paths.backups().join(name))?;
    Ok(())
}

fn find_backup(paths: &Paths, name: &str) -> Result<()> {
    let found = listing(paths, "backups").iter().any(|(n, _)| n == name);
    if found { Ok(()) } else { Err(format!("there is no backup {name}").into()) }
}

/// Replace a world with a backup and select it. The current state is backed up
/// first. The game must not be running.
pub fn restore(paths: &Paths, name: &str, keep: Keep) -> Result<()> {
    find_backup(paths, name)?;
    // Copied first, because backup() may delete it.
    let part = paths.saves().join("restore.part");
    fs::copy(paths.backups().join(name), &part)?;
    backup(paths, keep)?;
    for old in list(&paths.saves()).iter().filter(|p| world(&file_name(p)) == world(name)) {
        fs::remove_file(old)?;
    }
    fs::rename(part, paths.saves().join(name))?;
    settings::select_world(paths, world(name))?;
    log!("restored {name}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Keep = Keep { hours: 0, days: 0, weeks: 0 };

    fn day(n: i64) -> i64 {
        to_seconds([2026, 1, 1, 0, 0, 0]) + n * 24 * 3600
    }

    fn name(world: &str, time: i64) -> String {
        let (mut date, mut left) = ([2026, 1, 1, 0, 0, 0], time);
        while to_seconds([date[0], date[1] + 1, 1, 0, 0, 0]) <= time {
            date[1] += 1;
        }
        left -= to_seconds(date);
        date[2] += left / 86400;
        let (h, m, s) = (left / 3600 % 24, left / 60 % 60, left % 60);
        format!("{world}$c{}.{:02}.{:02}-{h:02}.{m:02}.{s:02}.savegame", date[0], date[1], date[2])
    }

    fn temp(name: &str) -> Paths {
        let root = std::env::temp_dir().join(format!("astro-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = Paths::new(&root);
        for dir in [paths.saves(), paths.backups(), paths.config(), paths.state()] {
            fs::create_dir_all(dir).unwrap();
        }
        paths
    }

    fn names(paths: &Paths) -> Vec<String> {
        listing(paths, "backups").into_iter().map(|(n, _)| n).collect()
    }

    #[test]
    fn dates() {
        assert_eq!(seconds("1970.01.01-00.00.00"), Some(0));
        assert_eq!(seconds("2026.12.30-21.24.43.savegame"), Some(1_798_665_883));
        assert_eq!(day(59), to_seconds([2026, 3, 1, 0, 0, 0]));
        assert_eq!(seconds("2026.12.30"), None);
        assert_eq!(week_of(to_seconds([2026, 12, 27, 23, 0, 0])) + 1, week_of(to_seconds([2026, 12, 28, 0, 0, 0])));
    }

    #[test]
    fn thins_out_old_backups() {
        let paths = temp("thin");
        let keep = Keep { hours: 24, days: 14, weeks: 8 };
        // Three hours of play every evening for 100 days.
        for d in 0..100 {
            for half_hour in 0..6 {
                let now = day(d) + 18 * 3600 + half_hour * 1800;
                fs::write(paths.backups().join(name("A", now)), "").unwrap();
                prune(&paths.backups(), keep, now).unwrap();
            }
        }
        let times: Vec<_> = names(&paths).iter().map(|n| seconds(date(n)).unwrap()).collect();
        let last = day(99) + 20 * 3600 + 1800;
        // All of today plus yesterday's last one.
        assert_eq!(times.iter().filter(|t| last - **t <= 24 * 3600).count(), 7);
        let days: Vec<_> = times.iter().map(|t| day_of(*t)).collect();
        for d in 0..14 {
            assert!(days.contains(&(day_of(last) - d)), "day {d} is missing");
        }
        let mut weeks: Vec<_> = times.iter().map(|t| week_of(*t)).collect();
        weeks.dedup();
        assert_eq!(weeks, (0..8).map(|w| week_of(last) - w).collect::<Vec<_>>());
        // The days already cover three of the weeks.
        assert_eq!(times.len(), 6 + 13 + 5);

        // A year without playing changes nothing.
        prune(&paths.backups(), keep, last + 365 * 86400).unwrap();
        assert_eq!(names(&paths).len(), times.len());
        fs::remove_dir_all(paths.config().parent().unwrap()).unwrap();
    }

    #[test]
    fn never_deletes_the_last_backup_or_unknown_files() {
        let paths = temp("last");
        let files =
            [name("A", day(1)), name("A", day(2)), name("B", day(0)), "A$old.savegame".into(), "x.savegame".into()];
        for f in &files {
            fs::write(paths.backups().join(f), "").unwrap();
        }
        prune(&paths.backups(), NONE, day(300)).unwrap();
        let mut left = names(&paths);
        left.sort();
        let mut expected = files[1..].to_vec();
        expected.sort();
        assert_eq!(left, expected);

        // One bad date in the future must not push out the others.
        fs::write(paths.backups().join("A$2099.01.01-00.00.00.savegame"), "").unwrap();
        prune(&paths.backups(), Keep { hours: 24, days: 0, weeks: 0 }, day(2)).unwrap();
        assert!(names(&paths).contains(&files[1]));
        fs::remove_dir_all(paths.config().parent().unwrap()).unwrap();
    }

    #[test]
    fn notices_a_world_that_does_not_exist() {
        let root = std::env::temp_dir().join(format!("astro-missing-{}", std::process::id()));
        let paths = Paths::new(&root);
        fs::create_dir_all(paths.saves()).unwrap();
        fs::create_dir_all(paths.config()).unwrap();
        let missing = |name: &str| {
            fs::write(paths.settings_ini(), format!("[{SETTINGS}]\n{}={name}\n", settings::WORLD)).unwrap();
            missing_world(&paths).unwrap()
        };
        assert_eq!(missing("SAVE_1"), None);
        assert_eq!(missing("Base"), Some("Base".into()));
        fs::write(paths.saves().join("Base$c2026.01.01-00.00.00.savegame"), "").unwrap();
        assert_eq!(missing("Base"), None);
        assert_eq!(missing("SAVE_1"), Some("SAVE_1".into()));
        assert_eq!(missing("base"), None);
        assert!(fs::read_to_string(paths.settings_ini()).unwrap().contains("=Base"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restores_even_the_backup_about_to_be_pruned() {
        let root = std::env::temp_dir().join(format!("astro-restore-{}", std::process::id()));
        let paths = Paths::new(&root);
        for dir in [paths.saves(), paths.backups(), paths.config(), paths.state()] {
            fs::create_dir_all(dir).unwrap();
        }
        let old = "A$c2026.01.01-00.00.00.savegame";
        fs::write(paths.backups().join(old), "old").unwrap();
        fs::write(paths.saves().join("A$2026.01.05-00.00.00.savegame"), "now").unwrap();
        fs::write(paths.saves().join("B$2026.01.01-00.00.00.savegame"), "other").unwrap();

        assert!(restore(&paths, "../saves/B$2026.01.01-00.00.00.savegame", NONE).is_err());
        assert!(delete_backup(&paths, "../saves/B$2026.01.01-00.00.00.savegame").is_err());
        restore(&paths, old, NONE).unwrap();

        let saves: Vec<_> = listing(&paths, "saves").into_iter().map(|(n, _)| n).collect();
        assert_eq!(saves.len(), 2);
        assert_eq!(fs::read(paths.saves().join(old)).unwrap(), b"old");
        assert_eq!(fs::read(paths.backups().join("A$2026.01.05-00.00.00.savegame")).unwrap(), b"now");
        settings::apply_pending(&paths).unwrap();
        assert!(fs::read_to_string(paths.settings_ini()).unwrap().contains("ActiveSaveFileDescriptiveName=A\r\n"));

        delete_backup(&paths, "A$2026.01.05-00.00.00.savegame").unwrap();
        assert!(!paths.backups().join("A$2026.01.05-00.00.00.savegame").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
