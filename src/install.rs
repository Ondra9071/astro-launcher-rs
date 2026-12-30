use crate::{Paths, Result, log, sys, warn};
use std::{
    fs,
    process::{Command, Stdio},
    time::Duration,
};

pub const APP_ID: &str = "728470";
const STEAMCMD: &str = "/opt/steamcmd";

/// Install or update through SteamCMD. `false` means we were told to stop.
pub fn install(paths: &Paths) -> Result<bool> {
    let steam = paths.steam();
    // SteamCMD updates itself in place, so it cannot run from the image.
    if !steam.join("steamcmd.sh").exists() {
        let ok = Command::new("cp").args(["-rT", STEAMCMD]).arg(&steam).status()?.success();
        if !ok {
            return Err("cannot copy SteamCMD into the data directory".into());
        }
    }
    let first = !paths.server().join(format!("steamapps/appmanifest_{APP_ID}.acf")).exists();
    log!("{} the game through Steam", if first { "downloading" } else { "updating" });
    for attempt in 1..=3 {
        let mut cmd = Command::new(steam.join("steamcmd.sh"));
        cmd.args(["+@ShutdownOnFailedCommand", "1", "+@NoPromptForPassword", "1"])
            .args(["+@sSteamCmdForcePlatformType", "windows", "+force_install_dir"])
            .arg(paths.server())
            .args(["+login", "anonymous", "+app_update", APP_ID])
            .args(first.then_some("validate"))
            .arg("+quit")
            .env("HOME", paths.home())
            .stdin(Stdio::null());
        if !fs::read_to_string("/proc/cpuinfo").is_ok_and(|c| c.contains("cpu MHz")) {
            cmd.env("CPU_MHZ", "1500.000");
        }
        let mut child = cmd.spawn()?;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if sys::stop_requested() {
                sys::kill(child.id() as i32, libc::SIGTERM);
                child.wait()?;
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        if status.success() && paths.exe().exists() {
            return Ok(true);
        }
        warn!("SteamCMD attempt {attempt} failed ({status})");
        sys::pause(Duration::from_secs(5));
    }
    if first {
        return Err("SteamCMD could not install the game".into());
    }
    warn!("could not update, starting the installed version");
    Ok(true)
}
