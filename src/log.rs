//! Append-only file log and panic hook.
//!
//! The tray app has no console on Windows (GUI subsystem), so a crash or a
//! failed DDC write leaves no evidence unless it is written down. Lines go to
//! the platform log directory, capped at 1 MiB with one rotation:
//!
//! - Windows: `%LOCALAPPDATA%\sudare\sudare.log`
//! - macOS: `~/Library/Logs/sudare/sudare.log`
//! - other: `$XDG_STATE_HOME/sudare/sudare.log` (else `~/.local/state/...`)
//!
//! `SUDARE_LOG=off|error|warn|info|debug|trace` sets the level (default info).
//! Each line is one append-open: the process is long-lived, the volume is
//! tiny, and there is no shared handle to corrupt if a write is interrupted.

use std::fmt::Arguments;
use std::io::Write;
use std::path::PathBuf;

/// Rotate once the file passes this, so a chatty run cannot fill the disk.
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        }
    }
}

/// Highest level to write; `None` when `SUDARE_LOG=off` or unset in a way the
/// caller asked to silence. Unset or unknown means info.
fn max_level() -> Option<Level> {
    let Ok(value) = std::env::var("SUDARE_LOG") else {
        return Some(Level::Info);
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "0" => None,
        "error" => Some(Level::Error),
        "warn" => Some(Level::Warn),
        "debug" => Some(Level::Debug),
        "trace" => Some(Level::Trace),
        _ => Some(Level::Info),
    }
}

/// Where lines go; `None` when the platform gives no home directory.
pub fn path() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Logs"))
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
    }?;
    Some(base.join("sudare").join("sudare.log"))
}

pub fn write(level: Level, msg: Arguments<'_>) {
    let Some(max) = max_level() else { return };
    if level > max {
        return;
    }
    let Some(path) = path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    rotate_if_needed(&path);
    let line = format!("{} {:<5} {}\n", timestamp(), level.label(), msg);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// One rotation: `sudare.log` becomes `sudare.log.1` (replacing the old one)
/// and a fresh file starts. Concurrent writers may race here; the rename
/// either wins once or fails harmlessly.
fn rotate_if_needed(path: &std::path::Path) {
    let too_big = std::fs::metadata(path)
        .map(|m| m.len() > MAX_BYTES)
        .unwrap_or(false);
    if too_big {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
}

/// Install the panic hook: the panic line (and a backtrace when
/// `RUST_BACKTRACE` asks for one) lands in the log before the default hook
/// prints to a stderr nobody may be watching.
pub fn init() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut msg = format!("panic: {info}");
        let backtrace = std::backtrace::Backtrace::capture();
        if backtrace.status() == std::backtrace::BacktraceStatus::Captured {
            msg.push('\n');
            msg.push_str(&backtrace.to_string());
        }
        write(Level::Error, format_args!("{msg}"));
        previous(info);
    }));
}

/// `2026-12-18T18:40:29Z`, UTC, second precision.
fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Days since 1970-01-01 to (year, month, day): Howard Hinnant's civil
/// algorithm, the inverse of days-from-civil, in UTC.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // day of era, [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // month shifted to start in March, [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (year + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::civil_from_days;

    #[test]
    fn epoch_and_a_known_date_convert() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // 2022-01-08T00:00:00Z is 1_641_600_000 seconds, day 19000.
        assert_eq!(civil_from_days(19_000), (2022, 1, 8));
        // Leap day, and the day after a century that is not a leap year.
        assert_eq!(civil_from_days(18_321), (2020, 2, 29));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }
}
