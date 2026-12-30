//! The game's console: plain TCP, password on the first line, then commands.
//! Replies are JSON with no length or terminator.

use crate::{Paths, Result, control::lock, ini::Ini, ini::SETTINGS};
use serde_json::Value;
use std::{
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    sync::Mutex,
    time::{Duration, Instant},
};

pub struct Rcon {
    addr: SocketAddr,
    password: String,
}

pub struct Player {
    pub guid: String,
    pub name: String,
    pub category: String,
    pub in_game: bool,
}

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

impl Rcon {
    pub fn from_ini(paths: &Paths) -> Result<Self> {
        let ini = Ini::load(&paths.settings_ini())?;
        Self::from_settings(&ini)
    }

    fn from_settings(ini: &Ini) -> Result<Self> {
        // The game leaves out keys that equal its defaults.
        let port: u16 = ini.get(SETTINGS, "ConsolePort").unwrap_or("1234").parse()?;
        let password =
            ini.get(SETTINGS, "ConsolePassword").filter(|p| !p.is_empty()).ok_or("no console password")?.to_owned();
        Ok(Self { addr: (Ipv4Addr::LOCALHOST, port).into(), password })
    }

    /// Waits for a complete JSON value, `wait` at most: some commands never answer.
    pub fn send(&self, command: &str, wait: Duration) -> Result<String> {
        let _turn = lock(&ONE_AT_A_TIME);
        let mut sock = TcpStream::connect_timeout(&self.addr, Duration::from_secs(2))
            .map_err(|e| format!("cannot reach the game console: {e}"))?;
        sock.set_write_timeout(Some(Duration::from_secs(2)))?;
        sock.write_all(format!("{}\n{command}\n", self.password).as_bytes())?;
        let deadline = Instant::now() + wait;
        let (mut reply, mut buf) = (Vec::new(), [0u8; 4096]);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            sock.set_read_timeout(Some(left))?;
            match sock.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    reply.extend_from_slice(&buf[..n]);
                    if serde_json::from_slice::<Value>(&reply).is_ok() {
                        break;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(String::from_utf8_lossy(&reply).trim().to_owned())
    }

    pub fn query(&self, command: &str) -> Result<Value> {
        let reply = self.send(command, Duration::from_secs(5))?;
        serde_json::from_str(&reply).map_err(|_| format!("unexpected reply to {command}: '{reply}'").into())
    }

    pub fn players(&self) -> Result<Vec<Player>> {
        let reply = self.query("DSListPlayers")?;
        let list = reply["playerInfo"].as_array().ok_or("DSListPlayers reply has no playerInfo")?;
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        Ok(list
            .iter()
            .map(|p| Player {
                guid: text(&p["playerGuid"]),
                name: text(&p["playerName"]),
                category: text(&p["playerCategory"]),
                in_game: p["inGame"] == true,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn default_port_may_be_missing() {
        let ini = Ini::parse("[/Script/Astro.AstroServerSettings]\nConsolePassword=x\n");
        assert_eq!(Rcon::from_settings(&ini).unwrap().addr.port(), 1234);
        assert!(Rcon::from_settings(&Ini::default()).is_err());
    }

    #[test]
    fn talks_to_a_console_and_stops_at_complete_json() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 128];
            let mut got = Vec::new();
            while !got.ends_with(b"DSListPlayers\n") {
                let n = s.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            s.write_all(br#"{"playerInfo":[{"playerGuid":"1","playerCategory":"Admin","#).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            s.write_all(br#""playerName":"A","inGame":true},{"inGame":false}]}"#).unwrap();
            std::thread::sleep(Duration::from_secs(3)); // the socket stays open
            got
        });
        let start = Instant::now();
        let players = Rcon { addr, password: "pw".into() }.players().unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(players.iter().filter(|p| p.in_game).count(), 1);
        assert_eq!((players[0].name.as_str(), players[0].guid.as_str()), ("A", "1"));
        assert_eq!(server.join().unwrap(), b"pw\nDSListPlayers\n");
    }
}
