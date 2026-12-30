//! Creating a new world.
//!
//! The game has no usable way to do it: an unknown name loads another world and
//! `DSNewGame` crashes. Without any saves it does create one, so give it an empty
//! directory and save the result under the name we want.

use crate::{
    Paths, Result,
    control::Control,
    game::Game,
    log, saves,
    server::{SAVES_LINK, relink},
    settings, sys,
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

pub fn create(paths: &Paths, control: &Control, name: &str) -> Result<()> {
    if !name.is_ascii() {
        return Err("the game's console accepts only plain English letters, digits and punctuation".into());
    }
    log!("creating the world '{name}', this takes one extra start of the game");
    let dir = paths.new_world();
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;
    relink(&paths.game_saves(), "../../../state/new-world")?;
    let created = Game::start(paths, control).and_then(|game| {
        let saved = save_as(&game, &dir, name);
        if game.shut_down() { saved } else { Err("the game could not be stopped".into()) }
    });
    relink(&paths.game_saves(), SAVES_LINK)?;
    created?;
    // The game may save once more while it shuts down, so look only now.
    let file = find(&dir, name)?.ok_or("its save has disappeared")?;
    fs::rename(&file, paths.saves().join(file.file_name().unwrap_or_default()))?;
    fs::remove_dir_all(&dir)?;
    settings::select_world(paths, name)?;
    settings::apply_pending(paths)
}

fn find(dir: &Path, name: &str) -> Result<Option<PathBuf>> {
    let files = fs::read_dir(dir)?.flatten().map(|e| e.path()).filter(|p| {
        p.extension().is_some_and(|e| e == "savegame")
            && p.file_name().is_some_and(|f| saves::world(&f.to_string_lossy()) == name)
    });
    Ok(files.max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok()))
}

fn save_as(game: &Game, dir: &Path, name: &str) -> Result<()> {
    while game.rcon.players().is_err() {
        if sys::stop_requested() || game.started.elapsed() > Duration::from_secs(180) || sys::reap(game.pid).is_some() {
            return Err("the game did not start".into());
        }
        sys::pause(Duration::from_secs(2));
    }
    // Saving in the first moments can be refused or even crash the game.
    sys::pause(Duration::from_secs(10));
    for _ in 0..6 {
        if sys::stop_requested() {
            break;
        }
        game.rcon.send(&format!("DSSaveGame {name}"), Duration::from_secs(1))?;
        sys::pause(Duration::from_secs(4));
        if find(dir, name)?.is_some() {
            return Ok(());
        }
    }
    Err("the game did not save it".into())
}
