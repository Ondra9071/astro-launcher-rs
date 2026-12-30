use crate::Result;
use std::{
    fs, io,
    io::{Read, Write},
    mem,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

pub fn install_signal_handlers() {
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        let mut action: libc::sigaction = mem::zeroed();
        action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGQUIT] {
            libc::sigaction(sig, &action, std::ptr::null_mut());
        }
    }
}

pub fn stop_requested() -> bool {
    STOP.load(Ordering::Relaxed)
}

/// Collect every finished child, including orphans we inherit as PID 1.
/// Returns the exit code of `pid` if it was among them.
pub fn reap(pid: i32) -> Option<i32> {
    let mut found = None;
    loop {
        let mut status = 0;
        let got = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if got <= 0 {
            return found;
        }
        if got == pid {
            found =
                Some(if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 128 + libc::WTERMSIG(status) });
        }
    }
}

pub fn kill(pid: i32, sig: i32) {
    unsafe { libc::kill(pid, sig) };
}

/// If we are root, give the data directory to the unprivileged user and become
/// that user. Keeps CAP_SYS_NICE for page_out_others(); the game does not inherit it.
pub fn drop_root(data: &Path, take_ownership: bool) -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let meta = fs::metadata(data)?;
    let id = |name: &str, owner: u32| -> Result<u32> {
        match std::env::var(name) {
            Ok(v) if !v.is_empty() => v.parse().map_err(|_| format!("{name}={v} is not a number").into()),
            _ if owner != 0 => Ok(owner),
            _ => Ok(1000),
        }
    };
    let (uid, gid) = (id("PUID", meta.uid())?, id("PGID", meta.gid())?);
    if uid == 0 {
        return Err("refusing to run the server as root, change PUID".into());
    }
    if take_ownership && (meta.uid(), meta.gid()) != (uid, gid) {
        crate::log!("changing the owner of {} to {uid}:{gid}", data.display());
        chown_tree(data, uid, gid)?;
    }
    unsafe {
        libc::prctl(libc::PR_SET_KEEPCAPS, 1, 0, 0, 0);
        if libc::setgroups(0, std::ptr::null()) != 0
            || libc::setgid(gid) != 0
            || libc::setuid(uid) != 0
            || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
        {
            return Err(format!("cannot switch to user {uid}: {}", io::Error::last_os_error()).into());
        }
        // Version 3 header, then {effective, permitted, inheritable} twice.
        let header = [0x2008_0522u32, 0];
        let nice = 1u32 << 23;
        if libc::syscall(libc::SYS_capset, header.as_ptr(), [nice, nice, 0, 0, 0, 0].as_ptr()) != 0
            && libc::syscall(libc::SYS_capset, header.as_ptr(), [0u32; 6].as_ptr()) != 0
        {
            return Err(format!("cannot drop capabilities: {}", io::Error::last_os_error()).into());
        }
    }
    Ok(())
}

/// For the calling thread only.
pub fn drop_capabilities() {
    let header = [0x2008_0522u32, 0];
    // SAFETY: the pointers match the version 3 layout.
    unsafe { libc::syscall(libc::SYS_capset, header.as_ptr(), [0u32; 6].as_ptr()) };
}

fn chown_tree(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        for entry in fs::read_dir(path)? {
            chown_tree(&entry?.path(), uid, gid)?;
        }
    }
    // The directory comes last, so an interrupted run is repeated.
    std::os::unix::fs::lchown(path, Some(uid), Some(gid))
}

pub fn random_hex(bytes: usize) -> io::Result<String> {
    let mut buf = vec![0; bytes];
    fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Readable by the owner only, the files can hold passwords.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?.write_all(data)?;
    fs::rename(tmp, path)
}

/// Sleep that ends early when the container is stopping.
pub fn pause(time: Duration) {
    let end = Instant::now() + time;
    while !stop_requested() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn local_time() -> libc::tm {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as libc::time_t;
    unsafe {
        let mut tm = mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    }
}

pub fn timestamp() -> String {
    let [y, mo, d, h, mi, s] = now();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

pub fn now() -> [i64; 6] {
    let t = local_time();
    [t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec].map(i64::from)
}

fn pids() -> impl Iterator<Item = i32> {
    fs::read_dir("/proc").into_iter().flatten().filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
}

pub fn pids_running(needle: &str) -> Vec<i32> {
    let me = std::process::id() as i32;
    pids()
        .filter(|&p| p != me)
        .filter(|p| fs::read(format!("/proc/{p}/cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).contains(needle)))
        .collect()
}

/// (in RAM, swapped out) in MB, without the page cache.
pub fn memory_mb() -> (u64, u64) {
    let field = |status: &str, name: &str| -> u64 {
        status.lines().find_map(|l| l.strip_prefix(name)?.split_whitespace().next()?.parse().ok()).unwrap_or(0)
    };
    let (ram, swap) = pids()
        .filter_map(|p| fs::read_to_string(format!("/proc/{p}/status")).ok())
        .fold((0, 0), |(ram, swap), s| (ram + field(&s, "RssAnon:"), swap + field(&s, "VmSwap:")));
    (ram / 1024, swap / 1024)
}

/// Move the private memory of all other processes to swap.
pub fn page_out_others() -> io::Result<()> {
    let me = std::process::id() as i32;
    pids().filter(|&p| p != me).try_for_each(page_out)
}

fn page_out(pid: i32) -> io::Result<()> {
    let Ok(maps) = fs::read_to_string(format!("/proc/{pid}/maps")) else { return Ok(()) };
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32 };
    if fd < 0 {
        return Ok(());
    }
    // SAFETY: we have just opened it and nobody else owns it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // One range per call, so that a bad one does not stop the others.
    for range in maps.lines().filter_map(private_range) {
        // SAFETY: the kernel only reads `range` and memory contents do not change.
        let done =
            unsafe { libc::syscall(libc::SYS_process_madvise, fd.as_raw_fd(), &range, 1usize, libc::MADV_PAGEOUT, 0) };
        if done < 0 {
            let e = io::Error::last_os_error();
            if matches!(e.raw_os_error(), Some(libc::EPERM | libc::ENOSYS)) {
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Address range of a writable private mapping in /proc/<pid>/maps.
fn private_range(line: &str) -> Option<libc::iovec> {
    let mut fields = line.split_whitespace();
    let (start, end) = fields.next()?.split_once('-')?;
    if !matches!(fields.next()?, "rw-p" | "rwxp") {
        return None;
    }
    let (start, end) = (usize::from_str_radix(start, 16).ok()?, usize::from_str_radix(end, 16).ok()?);
    Some(libc::iovec { iov_base: start as *mut _, iov_len: end - start })
}

pub fn cpu_usec() -> Option<u64> {
    fs::read_to_string("/sys/fs/cgroup/cpu.stat")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("usage_usec ")?.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_out_and_keeps_the_contents() {
        let meminfo = fs::read_to_string("/proc/meminfo").unwrap();
        let swap_free =
            meminfo.lines().find_map(|l| l.strip_prefix("SwapFree:")?.split_whitespace().next()?.parse().ok());
        if swap_free.unwrap_or(0) < 256 * 1024 {
            return;
        }
        let ram = || -> u64 {
            let status = fs::read_to_string("/proc/self/status").unwrap();
            let line = status.lines().find_map(|l| l.strip_prefix("RssAnon:")).unwrap();
            line.split_whitespace().next().unwrap().parse::<u64>().unwrap() / 1024
        };
        let data: Vec<u32> = (0..32 << 20).collect(); // 128 MB
        let before = ram();
        page_out(std::process::id() as i32).unwrap();
        let after = ram();
        assert!(before >= 128 && after < before / 2, "{before} MB -> {after} MB");
        assert!(data.iter().enumerate().all(|(i, &v)| i as u32 == v));
    }

    #[test]
    fn picks_private_writable_ranges() {
        let r = private_range("7f00-8f00 rw-p 00000000 00:00 0 [heap]").unwrap();
        assert_eq!((r.iov_base as usize, r.iov_len), (0x7f00, 0x1000));
        assert!(private_range("7f00-8f00 rwxp 00000000 00:00 0").is_some());
        assert!(private_range("7f00-8f00 r-xp 00000000 00:00 0 /bin/x").is_none());
        assert!(private_range("7f00-8f00 rw-s 00000000 00:00 0 /dev/shm/x").is_none());
    }
}
