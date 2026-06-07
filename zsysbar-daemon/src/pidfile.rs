/// Single-instance enforcement via pidfile + Unix socket.
///
/// On startup:
///
/// 1. Compute socket path from `$XDG_RUNTIME_DIR/zsysbar.sock` or
///    `$TMPDIR/zsysbar-<uid>.sock`.
/// 2. Try to bind the socket. If bind fails (AddressAlreadyInUse) — read the
///    pidfile. If the pid is dead (kill(pid, 0) → ESRCH), unlink stale files
///    and retry bind. If the pid is alive, exit cleanly.
/// 3. On success, write our own pid to the pidfile.
/// 4. On graceful shutdown, unlink socket + pidfile.
use anyhow::{bail, Context, Result};
use log::{debug, info, warn};
use std::fs;
use std::path::PathBuf;

pub struct PidfileGuard {
    pub pidfile_path: PathBuf,
    pub socket_path: PathBuf,
}

impl PidfileGuard {
    pub fn new(socket_path: PathBuf, pidfile_path: PathBuf) -> Self {
        Self {
            socket_path,
            pidfile_path,
        }
    }
}

impl Drop for PidfileGuard {
    fn drop(&mut self) {
        cleanup_files(&self.socket_path, &self.pidfile_path);
    }
}

fn cleanup_files(socket_path: &PathBuf, pidfile_path: &PathBuf) {
    if socket_path.exists() {
        if let Err(e) = fs::remove_file(socket_path) {
            warn!("cleanup: failed to remove socket {:?}: {}", socket_path, e);
        } else {
            debug!("cleanup: removed socket {:?}", socket_path);
        }
    }
    if pidfile_path.exists() {
        if let Err(e) = fs::remove_file(pidfile_path) {
            warn!(
                "cleanup: failed to remove pidfile {:?}: {}",
                pidfile_path, e
            );
        } else {
            debug!("cleanup: removed pidfile {:?}", pidfile_path);
        }
    }
}

/// Compute the socket and pidfile paths from the environment.
pub fn compute_paths() -> (PathBuf, PathBuf) {
    let uid = unsafe { libc::getuid() };

    let socket_path = if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        PathBuf::from(xdg).join("zsysbar.sock")
    } else {
        let tmpdir = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(tmpdir).join(format!("zsysbar-{}.sock", uid))
    };

    let pidfile_path = socket_path.with_extension("pid");
    (socket_path, pidfile_path)
}

/// Attempt to bind the Unix socket. Handles stale sockets from dead daemons.
///
/// Returns `Ok(listener)` + a `PidfileGuard` if we are the new owner, or an
/// error if another live daemon already owns the slot.
pub fn bind_with_stale_cleanup(
    socket_path: &PathBuf,
    pidfile_path: &PathBuf,
) -> Result<std::os::unix::net::UnixListener> {
    use std::os::unix::net::UnixListener;

    // First attempt.
    match UnixListener::bind(socket_path) {
        Ok(listener) => {
            write_pidfile(pidfile_path)?;
            return Ok(listener);
        }
        Err(e) if e.raw_os_error() == Some(libc::EADDRINUSE) => {
            info!("socket bind failed (EADDRINUSE) — checking for stale owner");
        }
        Err(e) => {
            return Err(e).context("failed to bind Unix socket");
        }
    }

    // Check pidfile to see if owner is alive.
    match read_pidfile(pidfile_path) {
        Ok(pid) => {
            if is_pid_alive(pid) {
                bail!(
                    "zsysbar-daemon is already running (pid {}). Exiting.",
                    pid
                );
            } else {
                warn!("stale pidfile for dead pid {} — cleaning up", pid);
                let _ = fs::remove_file(socket_path);
                let _ = fs::remove_file(pidfile_path);
            }
        }
        Err(e) => {
            warn!("no valid pidfile ({}) — removing stale socket", e);
            let _ = fs::remove_file(socket_path);
        }
    }

    // Retry bind after cleanup.
    let listener =
        UnixListener::bind(socket_path).context("failed to bind Unix socket after cleanup")?;
    write_pidfile(pidfile_path)?;
    Ok(listener)
}

/// Write our PID to the pidfile.
fn write_pidfile(path: &PathBuf) -> Result<()> {
    let pid = std::process::id();
    fs::write(path, format!("{}\n", pid))
        .with_context(|| format!("failed to write pidfile {:?}", path))?;
    debug!("wrote pidfile {:?} with pid {}", path, pid);
    Ok(())
}

/// Read the pid from the pidfile.
fn read_pidfile(path: &PathBuf) -> Result<u32> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("could not read pidfile {:?}", path))?;
    content
        .trim()
        .parse::<u32>()
        .with_context(|| format!("invalid pid in pidfile {:?}", path))
}

/// Check if a pid is alive using `kill(pid, 0)`.
///
/// Returns `true` if the process exists (even if we can't signal it due to
/// permissions — EPERM means it exists), `false` if ESRCH (no such process).
fn is_pid_alive(pid: u32) -> bool {
    let ret = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if ret == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EPERM) => true,  // Exists, we just can't signal it.
        Some(libc::ESRCH) => false, // No such process.
        _ => false,
    }
}
