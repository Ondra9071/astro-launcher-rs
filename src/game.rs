use crate::{
    Paths, Result,
    control::{Action, Control, State},
    install::APP_ID,
    log,
    rcon::Rcon,
    saves, sys, warn,
};
use std::{
    fs,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const EXE_NAME: &str = "AstroServer-Win64-Shipping.exe";
const PROTON: &str = "/opt/proton/proton";
const MINUTE: Duration = Duration::from_secs(60);
const PAGE_OUT_EVERY: Duration = Duration::from_secs(30 * 60);

pub enum End {
    /// The container is stopping.
    Exit,
    Restart,
    Update,
    Stopped,
    Restore(String),
    Died(i32),
}

pub struct Game<'a> {
    paths: &'a Paths,
    control: &'a Control,
    pub pid: i32,
    pub rcon: Rcon,
    pub started: Instant,
    /// When the world was loaded.
    ready: Option<Instant>,
}

impl<'a> Game<'a> {
    pub fn start(paths: &'a Paths, control: &'a Control) -> Result<Self> {
        let rcon = Rcon::from_ini(paths)?;
        // Only for the log, Proton finds it by itself.
        let ntsync = fs::File::open("/dev/ntsync").is_ok();
        log!("starting the game (ntsync {})", if ntsync { "on" } else { "off" });
        let pid = Command::new(PROTON)
            .arg("run")
            .arg(paths.exe())
            .current_dir(paths.server())
            .env("HOME", paths.home())
            .env("USER", "astroneer")
            .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", paths.steam())
            .env("STEAM_COMPAT_DATA_PATH", paths.compat())
            .env("STEAM_COMPAT_INSTALL_PATH", paths.server())
            .env("STEAM_COMPAT_APP_ID", APP_ID)
            .env("SteamAppId", APP_ID)
            .env("PROTON_USE_XALIA", "0")
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| format!("{PROTON}: {e}"))?
            .id() as i32;
        Ok(Self { paths, control, pid, rcon, started: Instant::now(), ready: None })
    }

    pub fn supervise(&mut self) -> End {
        let mut players = None;
        let mut empty_since: Option<Instant> = None;
        let mut answering_since: Option<Instant> = None;
        let mut paged_out: Option<Instant> = None;
        let mut can_page_out = true;
        let mut played_since_backup = false;
        let (mut last_poll, mut last_backup, mut last_stats) = (Instant::now(), Instant::now(), Instant::now());
        let mut last_cpu = sys::cpu_usec();

        loop {
            std::thread::sleep(Duration::from_millis(500));
            let config = self.control.config();
            if let Some(code) = sys::reap(self.pid) {
                return if sys::stop_requested() { End::Exit } else { End::Died(code) };
            }
            if sys::stop_requested() {
                self.stop(played_since_backup);
                return End::Exit;
            }
            match self.control.take_action() {
                Some(Action::Stop) => {
                    self.stop(played_since_backup);
                    return End::Stopped;
                }
                Some(Action::Restart) => {
                    self.stop(played_since_backup);
                    return End::Restart;
                }
                Some(Action::Update) => {
                    self.stop(played_since_backup);
                    return End::Update;
                }
                Some(Action::Restore(name)) => {
                    if self.stop(false) {
                        return End::Restore(name);
                    }
                    warn!("the game is still running, {name} was not restored");
                }
                Some(Action::Backup) => {
                    self.save();
                    self.backup();
                    log!("backup finished");
                }
                Some(Action::Start) | None => {}
            }

            let poll_every = Duration::from_secs(if self.ready.is_some() { 30 } else { 5 });
            if last_poll.elapsed() >= poll_every {
                last_poll = Instant::now();
                let mut now = self.rcon.players().ok().map(|p| p.iter().filter(|p| p.in_game).count());
                if self.ready.is_none() && now.is_some() {
                    let since = *answering_since.get_or_insert_with(Instant::now);
                    // The limit is there in case the game changes what it reports.
                    if !self.rcon.query("DSServerStatistics").is_ok_and(|s| loaded(&s)) && since.elapsed() < MINUTE {
                        now = None;
                    }
                }
                if now.is_some() && self.ready.is_none() {
                    self.ready = Some(Instant::now());
                    self.control.set_state(State::Running);
                    log!("the server is up after {}s", self.started.elapsed().as_secs());
                }
                if let Some(n) = now
                    && n != players.unwrap_or(0)
                {
                    log!("players online: {n}");
                }
                players = now;
                self.control.set_players(players);
                // Unknown must never count as empty.
                if players == Some(0) {
                    empty_since = empty_since.or(Some(Instant::now()));
                } else {
                    (empty_since, paged_out) = (None, None);
                }
                played_since_backup |= players.is_some_and(|n| n > 0);
            }

            if last_stats.elapsed() >= 10 * MINUTE {
                let cpu = sys::cpu_usec();
                let load = cpu.zip(last_cpu).map_or("?".into(), |(now, then)| {
                    format!("{:.1}", now.saturating_sub(then) as f64 / last_stats.elapsed().as_micros() as f64 * 100.0)
                });
                let (ram, swap) = sys::memory_mb();
                let online = players.map_or("?".into(), |n| n.to_string());
                log!("RAM {ram} MB, swapped out {swap} MB, CPU {load}% of one core, players {online}");
                (last_stats, last_cpu) = (Instant::now(), cpu);
            }

            if config.backup_minutes > 0 && last_backup.elapsed() >= config.backup_minutes * MINUTE {
                last_backup = Instant::now();
                if played_since_backup {
                    self.save();
                    self.backup();
                    played_since_backup = players.is_some_and(|n| n > 0);
                }
            }

            if can_page_out
                && config.idle_minutes > 0
                && empty_since.is_some_and(|t| t.elapsed() >= config.idle_minutes * MINUTE)
                && paged_out.is_none_or(|t| t.elapsed() >= PAGE_OUT_EVERY)
            {
                let before = sys::memory_mb().0;
                match sys::page_out_others() {
                    Ok(()) if paged_out.is_none() => {
                        log!("nobody is playing, RAM reduced from {before} to {} MB", sys::memory_mb().0);
                    }
                    Ok(()) => {}
                    Err(e) => {
                        can_page_out = false;
                        warn!(
                            "cannot reduce the memory of an empty server: {e}. It needs SYS_NICE, SYS_PTRACE and rootful Docker"
                        );
                    }
                }
                paged_out = Some(Instant::now());
            }
        }
    }

    fn save(&self) -> bool {
        let Some(ready) = self.ready else {
            log!("the game has not finished starting, there is nothing to save");
            return false;
        };
        // Saving in the first moments can be refused or even crash the game.
        std::thread::sleep(Duration::from_secs(10).saturating_sub(ready.elapsed()));
        let before = saves::snapshot(self.paths);
        for _ in 0..6 {
            match self.rcon.send("DSSaveGame", Duration::from_secs(1)) {
                Err(e) => {
                    warn!("could not save: {e}");
                    return false;
                }
                Ok(reply) if refused(&reply) => std::thread::sleep(Duration::from_secs(3)),
                Ok(_) => {
                    if saves::wait_for_change(self.paths, &before, Duration::from_secs(10)) {
                        return true;
                    }
                }
            }
        }
        warn!("the game did not write a new save");
        false
    }

    fn backup(&self) {
        if let Err(e) = saves::backup(self.paths, self.control.config().keep) {
            warn!("backup failed: {e}");
        }
    }

    /// Save, then shut down. Returns whether the game is gone.
    fn stop(&self, backup: bool) -> bool {
        self.control.set_state(State::Stopping);
        log!("saving the world and stopping the game");
        if self.save() {
            log!("world saved");
        }
        let gone = self.shut_down();
        if gone && backup && self.control.config().backup_minutes > 0 {
            self.backup();
        }
        gone
    }

    pub fn shut_down(&self) -> bool {
        let _ = self.rcon.send("DSServerShutdown", Duration::from_secs(1));
        for (signal, seconds) in [(None, 90), (Some(libc::SIGTERM), 20), (Some(libc::SIGKILL), 5)] {
            if let Some(signal) = signal {
                warn!("the game is still running, sending signal {signal}");
                sys::pids_running(EXE_NAME).into_iter().for_each(|p| sys::kill(p, signal));
            }
            let end = Instant::now() + Duration::from_secs(seconds);
            while Instant::now() < end {
                sys::reap(self.pid);
                if sys::pids_running(EXE_NAME).is_empty() {
                    log!("the game has stopped");
                    return true;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        warn!("the game could not be stopped");
        false
    }
}

/// The console answers with garbage before the world is loaded.
fn loaded(statistics: &serde_json::Value) -> bool {
    statistics["saveGameName"].as_str().is_some_and(|n| !n.is_empty())
        && statistics["averageFPS"].as_f64().is_some_and(|fps| fps >= 1.0)
}

/// The console answers a refused command with `"status":false`.
fn refused(reply: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(reply).is_ok_and(|v| v["status"] == false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn recognises_a_refused_save() {
        assert!(super::refused(r#"{"_message":"save game ","status":false}"#));
        assert!(!super::refused(r#"{"_message":"save game ","status":true}"#));
        assert!(!super::refused(""));
    }

    #[test]
    fn waits_for_the_world() {
        use serde_json::json;
        assert!(!super::loaded(&json!({"saveGameName": "", "averageFPS": 5.6e-6, "maxInGamePlayers": -46893520})));
        assert!(!super::loaded(&json!({"saveGameName": "SAVE_1", "averageFPS": 1.3e-5})));
        assert!(super::loaded(&json!({"saveGameName": "SAVE_1", "averageFPS": 3.1})));
    }
}
