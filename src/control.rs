//! State shared by the main loop and the web panel.

use crate::config::Config;
use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard},
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Updating,
    Starting,
    Running,
    Stopping,
    Stopped,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Updating => "updating",
            State::Starting => "starting",
            State::Running => "running",
            State::Stopping => "stopping",
            State::Stopped => "stopped",
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Start,
    Stop,
    Restart,
    Update,
    Backup,
    /// The name of a backup.
    Restore(String),
}

struct Inner {
    state: State,
    since: Instant,
    players: Option<usize>,
    action: Option<Action>,
    config: Config,
}

pub struct Control(Mutex<Inner>);

/// Ignores poisoning: a panic in a web request must not stop the server.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Control {
    pub fn new(config: Config) -> Self {
        let (state, since) = (State::Updating, Instant::now());
        Self(Mutex::new(Inner { state, since, players: None, action: None, config }))
    }

    pub fn config(&self) -> Config {
        lock(&self.0).config
    }

    pub fn set_config(&self, config: Config) {
        lock(&self.0).config = config;
    }

    pub fn set_state(&self, state: State) {
        let mut inner = lock(&self.0);
        if inner.state != state {
            (inner.state, inner.since) = (state, Instant::now());
        }
        if state != State::Running {
            inner.players = None;
        }
    }

    pub fn set_players(&self, players: Option<usize>) {
        lock(&self.0).players = players;
    }

    /// (state, seconds in it, players)
    pub fn status(&self) -> (State, u64, Option<usize>) {
        let inner = lock(&self.0);
        (inner.state, inner.since.elapsed().as_secs(), inner.players)
    }

    pub fn request(&self, action: Action) -> Result<(), &'static str> {
        let mut inner = lock(&self.0);
        let allowed = match action {
            Action::Start => inner.state == State::Stopped,
            Action::Stop | Action::Restart => matches!(inner.state, State::Starting | State::Running),
            Action::Update | Action::Backup | Action::Restore(_) => {
                matches!(inner.state, State::Running | State::Stopped)
            }
        };
        if !allowed {
            return Err("Not possible while the server is in this state.");
        }
        if inner.action.is_some() {
            return Err("The previous request is still waiting.");
        }
        inner.action = Some(action);
        Ok(())
    }

    pub fn take_action(&self) -> Option<Action> {
        lock(&self.0).action.take()
    }
}

static LOG: Mutex<(u64, VecDeque<String>)> = Mutex::new((0, VecDeque::new()));
const LOG_LINES: usize = 500;

pub fn log_line(line: String) {
    println!("{line}");
    let mut log = lock(&LOG);
    log.0 += 1;
    if log.1.len() == LOG_LINES {
        log.1.pop_front();
    }
    log.1.push_back(line);
}

/// (number of the last line, lines after `after`)
pub fn log_after(after: u64) -> (u64, Vec<String>) {
    let log = lock(&LOG);
    let new = log.0.saturating_sub(after).min(log.1.len() as u64) as usize;
    (log.0, log.1.iter().skip(log.1.len() - new).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_sensible_actions() {
        let c = Control::new(Config::default());
        assert!(c.request(Action::Stop).is_err());
        c.set_state(State::Running);
        assert!(c.request(Action::Start).is_err());
        c.request(Action::Stop).unwrap();
        assert!(c.request(Action::Restart).is_err());
        assert_eq!(c.take_action(), Some(Action::Stop));
        assert_eq!(c.take_action(), None);
    }
}
