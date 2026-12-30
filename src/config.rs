//! The game's `.ini` files belong to the user. They are created once, later only
//! what the server cannot run without is filled in.

use crate::{Paths, Result, ini::Ini, ini::SETTINGS, log, settings, sys, warn};
use std::{env, net::Ipv4Addr, time::Duration};

const DEFAULT_SETTINGS: &str = "\
[/Script/Astro.AstroServerSettings]
ServerName=Astroneer Server
OwnerName=
OwnerGuid=0
ServerPassword=
MaximumPlayerCount=8
DenyUnlistedPlayers=False
ActiveSaveFileDescriptiveName=SAVE_1
AutoSaveGameInterval=900
BackupSaveGamesInterval=7200
PlayerActivityTimeout=0
MaxServerFramerate=30
MaxServerIdleFramerate=3
EnableAutoRestart=False
";
const DEFAULT_ENGINE: &str = "\
[URL]
Port=8777

[SystemSettings]
net.AllowEncryption=True
";

/// The launcher's own settings, from Launcher.ini.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Config {
    pub update: bool,
    pub backup_minutes: u32,
    pub keep: Keep,
    pub idle_minutes: u32,
}

/// Which backups to keep: all from the last `hours`, then the last one of each
/// day for `days`, then the last one of each week for `weeks`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Keep {
    pub hours: u32,
    pub days: u32,
    pub weeks: u32,
}

impl Config {
    pub fn load(paths: &Paths) -> Result<Self> {
        let get = settings::launcher(paths)?;
        let number = |key| get(key).parse().unwrap_or(0);
        Ok(Self {
            update: get("UpdateOnStart") == "True",
            backup_minutes: number("BackupMinutes"),
            keep: Keep {
                hours: number("KeepAllHours"),
                days: number("KeepDailyDays"),
                weeks: number("KeepWeeklyWeeks"),
            },
            idle_minutes: number("IdleMinutes"),
        })
    }
}

#[cfg(test)]
impl Default for Config {
    fn default() -> Self {
        Self { update: true, backup_minutes: 30, keep: Keep { hours: 24, days: 14, weeks: 8 }, idle_minutes: 1 }
    }
}

pub fn prepare_ini(paths: &Paths) -> Result<()> {
    for (path, content) in [(paths.settings_ini(), DEFAULT_SETTINGS), (paths.engine_ini(), DEFAULT_ENGINE)] {
        if !path.exists() {
            sys::write_atomic(&path, content.as_bytes())?;
            log!("created {}", path.display());
        }
    }
    settings::apply_pending(paths)?;
    let mut settings = Ini::load(&paths.settings_ini())?;
    let engine = Ini::load(&paths.engine_ini())?;
    let ip = match env::var("PUBLIC_IP").unwrap_or_default().as_str() {
        "" | "auto" => detect_public_ip()?.to_string(),
        "ini" => settings.get(SETTINGS, "PublicIP").unwrap_or("").to_owned(),
        ip => ip.to_owned(),
    };
    fill_in(&mut settings, &engine, &ip)?;
    settings.save(&paths.settings_ini())?;
    let get = |key| settings.get(SETTINGS, key).unwrap_or("");
    if get("OwnerName").is_empty() {
        warn!("OwnerName is empty in AstroServerSettings.ini, so nobody is set as the owner");
    }
    if get("ServerPassword").is_empty() {
        warn!("ServerPassword is empty in AstroServerSettings.ini: anyone who knows the address can join");
    }
    log!("'{}' will be reachable at {ip}:{}", get("ServerName"), get("Port"));
    Ok(())
}

fn fill_in(settings: &mut Ini, engine: &Ini, ip: &str) -> Result<()> {
    // The game starts, notices it cannot advertise such an address, and quits.
    if !ip.parse().is_ok_and(is_public) {
        return Err(format!("PublicIP '{ip}' is not a public IPv4 address, the game would quit").into());
    }
    settings.set(SETTINGS, "PublicIP", ip);
    settings.set(SETTINGS, "Port", engine.get("URL", "Port").unwrap_or("8777"));
    if settings.get(SETTINGS, "OwnerGuid").unwrap_or("").is_empty() {
        settings.set(SETTINGS, "OwnerGuid", "0");
    }
    // Without the console we could not save the world before stopping.
    if settings.get(SETTINGS, "ConsolePassword").unwrap_or("").is_empty() {
        settings.set(SETTINGS, "ConsolePassword", &sys::random_hex(24)?);
    }
    Ok(())
}

fn detect_public_ip() -> Result<Ipv4Addr> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .build()
        .into();
    for url in ["https://api.ipify.org", "https://icanhazip.com", "https://ifconfig.me/ip"] {
        match agent.get(url).call().and_then(|mut r| r.body_mut().with_config().limit(1024).read_to_string()) {
            Ok(text) => match text.trim().parse() {
                Ok(ip) if is_public(ip) => return Ok(ip),
                _ => warn!("{url} did not return a public IPv4 address"),
            },
            Err(e) => warn!("{url}: {e}"),
        }
    }
    Err("could not detect the public IP address, set PUBLIC_IP in compose.yml".into())
}

fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || a == 0
        || a >= 224
        || (a == 100 && (64..128).contains(&b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_in_only_what_is_needed() {
        let mut s = Ini::parse(DEFAULT_SETTINGS);
        s.set(SETTINGS, "ServerName", "Zoë’s server");
        s.set(SETTINGS, "OwnerGuid", "765");
        let before = s.text();
        fill_in(&mut s, &Ini::parse("[URL]\nPort=9000"), "8.8.8.8").unwrap();
        assert_eq!(s.get(SETTINGS, "Port"), Some("9000"));
        assert_eq!(s.get(SETTINGS, "PublicIP"), Some("8.8.8.8"));
        let password = s.get(SETTINGS, "ConsolePassword").unwrap().to_owned();
        assert_eq!(password.len(), 48);
        assert!(s.text().starts_with(&before));

        fill_in(&mut s, &Ini::default(), "8.8.4.4").unwrap();
        assert_eq!(s.get(SETTINGS, "ConsolePassword"), Some(password.as_str()));
        assert_eq!(s.get(SETTINGS, "OwnerGuid"), Some("765"));
    }

    #[test]
    fn refuses_private_addresses() {
        for ip in ["", "x", "10.1.1.1", "192.168.0.1", "127.0.0.1", "100.64.0.1", "172.16.0.1", "0.0.0.0"] {
            assert!(fill_in(&mut Ini::default(), &Ini::default(), ip).is_err(), "{ip}");
        }
    }

    #[test]
    #[ignore = "needs the internet"]
    fn finds_the_public_address() {
        assert!(is_public(detect_public_ip().unwrap()));
    }
}
