mod config;
mod control;
mod game;
mod ini;
mod install;
mod rcon;
mod saves;
mod server;
mod settings;
mod sys;
mod web;
mod world;

use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { $crate::control::log_line(format!("[{}] {}", $crate::sys::timestamp(), format_args!($($t)*))) };
}
#[macro_export]
macro_rules! warn {
    ($($t:tt)*) => { $crate::log!("WARNING: {}", format_args!($($t)*)) };
}

#[derive(Clone)]
pub struct Paths {
    data: PathBuf,
}

#[rustfmt::skip]
impl Paths {
    pub fn new(data: &Path) -> Self { Self { data: data.to_owned() } }
    pub fn config(&self) -> PathBuf { self.data.join("config") }
    pub fn saves(&self) -> PathBuf { self.data.join("saves") }
    pub fn backups(&self) -> PathBuf { self.data.join("backups") }
    pub fn settings_ini(&self) -> PathBuf { self.config().join("AstroServerSettings.ini") }
    pub fn launcher_ini(&self) -> PathBuf { self.config().join("Launcher.ini") }
    pub fn engine_ini(&self) -> PathBuf { self.config().join("Engine.ini") }
    // Can be deleted and recreated at any time
    pub fn server(&self) -> PathBuf { self.data.join("server") }
    pub fn steam(&self) -> PathBuf { self.data.join("steam") }
    pub fn home(&self) -> PathBuf { self.data.join("home") }
    pub fn compat(&self) -> PathBuf { self.data.join("compat") }
    pub fn state(&self) -> PathBuf { self.data.join("state") }
    pub fn stopped_marker(&self) -> PathBuf { self.state().join("stopped") }
    pub fn pending_settings(&self) -> PathBuf { self.state().join("pending-settings.json") }
    pub fn new_world(&self) -> PathBuf { self.state().join("new-world") }
    pub fn exe(&self) -> PathBuf { self.server().join("Astro/Binaries/Win64/AstroServer-Win64-Shipping.exe") }
    // Links to config() and saves()
    pub fn game_config(&self) -> PathBuf { self.server().join("Astro/Saved/Config/WindowsServer") }
    pub fn game_saves(&self) -> PathBuf { self.server().join("Astro/Saved/SaveGames") }
}

fn dispatch() -> Result<()> {
    let data = PathBuf::from(env::var_os("ASTRO_DATA").unwrap_or_else(|| "/data".into()));
    let paths = Paths::new(&data);
    match env::args().nth(1).as_deref() {
        None => {
            sys::drop_root(&data, true)?;
            server::run(&paths)
        }
        Some("health") => {
            sys::drop_root(&data, false)?;
            server::health(&paths)
        }
        Some(other) => Err(format!("unknown argument '{other}'").into()),
    }
}

fn main() -> ExitCode {
    match dispatch() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log!("ERROR: {e}");
            ExitCode::FAILURE
        }
    }
}
