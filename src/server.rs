//! The main loop. Only this thread starts and collects child processes, because
//! as PID 1 it also has to collect orphans.

use crate::{
    Paths, Result, config,
    config::Config,
    control::{Action, Control, State},
    game::{End, Game},
    install::install,
    log,
    rcon::Rcon,
    saves, sys, warn,
    web::{self, WebConfig},
    world,
};
use std::{fs, path::Path, sync::Arc, time::Duration};

pub const SAVES_LINK: &str = "../../../saves";

pub fn run(paths: &Paths) -> Result<()> {
    sys::install_signal_handlers();
    for dir in [paths.server(), paths.steam(), paths.state(), paths.home(), paths.compat()] {
        fs::create_dir_all(dir)?;
    }
    link_dir(&paths.game_config(), &paths.config(), "../../../../config")?;
    link_dir(&paths.game_saves(), &paths.saves(), SAVES_LINK)?;
    // Wine wants a machine id; the image links /etc/machine-id here.
    let machine_id = paths.state().join("machine-id");
    if !machine_id.exists() {
        fs::write(machine_id, sys::random_hex(16)? + "\n")?;
    }

    let _ = fs::remove_file(paths.stopped_marker());

    let control = Arc::new(Control::new(Config::load(paths)?));
    if let Some(web) = WebConfig::from_env()? {
        web::start(web, paths.clone(), control.clone())?;
    }

    let mut quick_deaths = 0;
    let mut update = control.config().update;
    while !sys::stop_requested() {
        control.set_state(State::Updating);
        if (update || !paths.exe().exists()) && !install(paths)? {
            break;
        }
        update = false;
        control.set_state(State::Starting);
        config::prepare_ini(paths)?;
        if let Some(name) = saves::missing_world(paths)? {
            match world::create(paths, &control, &name) {
                Ok(()) => log!("created the world '{name}'"),
                Err(_) if sys::stop_requested() => break,
                Err(e) => warn!("could not create the world '{name}', the game will load another one: {e}"),
            }
        }
        let mut game = Game::start(paths, &control)?;
        match game.supervise() {
            End::Exit => break,
            End::Restart => quick_deaths = 0,
            End::Update => (quick_deaths, update) = (0, true),
            End::Stopped => {
                quick_deaths = 0;
                update = wait_for_start(paths, &control)?;
            }
            End::Restore(name) => {
                quick_deaths = 0;
                restore(paths, &control, &name);
            }
            End::Died(code) => {
                control.set_state(State::Starting);
                let ran = game.started.elapsed();
                warn!("the game ended by itself after {}s with status {code}", ran.as_secs());
                quick_deaths = if ran < Duration::from_secs(300) { quick_deaths + 1 } else { 1 };
                if quick_deaths >= 3 {
                    return Err("the game keeps ending right after it starts. Check PublicIP and that the \
                                container has internet access"
                        .into());
                }
                sys::pause(Duration::from_secs(10));
            }
        }
    }
    log!("stopped");
    Ok(())
}

/// Stopped from the web panel. Returns whether to update before the next start.
fn wait_for_start(paths: &Paths, control: &Control) -> Result<bool> {
    control.set_state(State::Stopped);
    // Tells the health check that this is on purpose.
    fs::write(paths.stopped_marker(), "")?;
    let mut update = false;
    while !sys::stop_requested() {
        match control.take_action() {
            Some(Action::Start) => break,
            Some(Action::Update) => {
                update = true;
                break;
            }
            Some(Action::Restore(name)) => restore(paths, control, &name),
            Some(Action::Backup) => match saves::backup(paths, control.config().keep) {
                Ok(0) => log!("the backups are already up to date"),
                Ok(_) => {}
                Err(e) => warn!("backup failed: {e}"),
            },
            _ => std::thread::sleep(Duration::from_millis(500)),
        }
    }
    fs::remove_file(paths.stopped_marker())?;
    Ok(update)
}

fn restore(paths: &Paths, control: &Control, name: &str) {
    if let Err(e) = saves::restore(paths, name, control.config().keep) {
        warn!("could not restore {name}: {e}");
    }
}

/// Keep a directory of the game outside its installation.
fn link_dir(game: &Path, ours: &Path, relative: &str) -> Result<()> {
    if game.is_symlink() {
        fs::create_dir_all(ours)?;
        return relink(game, relative);
    }
    if game.exists() {
        fs::rename(game, ours).map_err(|e| {
            format!("{} and {} both contain files, merge them by hand: {e}", game.display(), ours.display())
        })?;
    }
    fs::create_dir_all(ours)?;
    fs::create_dir_all(game.parent().unwrap_or(game))?;
    std::os::unix::fs::symlink(relative, game)?;
    Ok(())
}

pub fn relink(link: &Path, target: &str) -> Result<()> {
    if fs::read_link(link)? != Path::new(target) {
        fs::remove_file(link)?;
        std::os::unix::fs::symlink(target, link)?;
    }
    Ok(())
}

pub fn health(paths: &Paths) -> Result<()> {
    if paths.stopped_marker().exists() {
        return Ok(());
    }
    Rcon::from_ini(paths)?.query("DSServerStatistics").map(|_| ())
}
