use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::ets2::mod_sources::is_symlink_or_reparse_point;
use crate::types::{CrashLogReport, GameId, SystemStatus};

const MAX_LOG_FILE_BYTES: u64 = 1024 * 1024;
const MAX_PANIC_READ_BYTES: u64 = 16 * 1024;
const MAX_LOG_TAIL_READ_BYTES: u64 = 64 * 1024;
const MAX_DIAGNOSTIC_LOG_LINES: usize = 64;

static LOG_WRITE_LOCK: Mutex<()> = Mutex::new(());

pub fn app_logs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

fn ensure_safe_logs_dir(data_dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("Cannot create data dir: {e}"))?;
    let logs_dir = app_logs_dir(data_dir);
    match fs::symlink_metadata(&logs_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse_point(&meta) || !meta.is_dir() {
                return Err("App logs path is a symlink or non-directory; refusing write.".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&logs_dir)
                .map_err(|err| format!("Cannot create logs dir: {err}"))?;
        }
        Err(e) => return Err(format!("Cannot inspect logs dir: {e}")),
    }
    Ok(logs_dir)
}

fn ensure_safe_regular_or_missing(path: &Path) -> Result<Option<u64>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
                return Err(format!(
                    "Refusing symlink or non-regular file at {}",
                    path.display()
                ));
            }
            Ok(Some(meta.len()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Cannot inspect {}: {e}", path.display())),
    }
}

/// Appends a timestamped log line to `data_dir/logs/app.log`, rotating to `app.log.1`
/// once the active log reaches 1 MiB (falling back to truncation / hard 2 MiB cap if
/// rotation fails due to a locked `app.log.1`). Refuses symlinks/reparse points.
pub fn append_app_log(data_dir: &Path, level: &str, message: &str) {
    let _guard = LOG_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    append_app_log_unlocked(data_dir, level, message);
}

fn append_app_log_nonblocking(data_dir: &Path, level: &str, message: &str) {
    // Non-blocking lock acquisition for panic hooks so a panic raised while the same
    // thread already holds LOG_WRITE_LOCK can never self-deadlock.
    let _guard = LOG_WRITE_LOCK.try_lock().ok();
    append_app_log_unlocked(data_dir, level, message);
}

fn append_app_log_unlocked(data_dir: &Path, level: &str, message: &str) {
    let Ok(logs_dir) = ensure_safe_logs_dir(data_dir) else {
        return;
    };
    let log_path = logs_dir.join("app.log");
    let rotated_path = logs_dir.join("app.log.1");
    let existing_len = match ensure_safe_regular_or_missing(&log_path) {
        Ok(len) => len,
        Err(_) => return,
    };
    if existing_len.is_some_and(|len| len >= MAX_LOG_FILE_BYTES) {
        let mut rotated = false;
        if ensure_safe_regular_or_missing(&rotated_path).is_ok() {
            let _ = fs::remove_file(&rotated_path);
            if fs::rename(&log_path, &rotated_path).is_ok() {
                rotated = true;
            }
        }
        if !rotated {
            // Fallback: truncate in place when app.log.1 is locked/unreplaceable; if truncation
            // also fails and the log already exceeds 2x cap, refuse further appends.
            let truncated = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&log_path)
                .is_ok();
            if !truncated && existing_len.is_some_and(|len| len >= MAX_LOG_FILE_BYTES * 2) {
                return;
            }
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let clean_msg = message.replace('\r', "");
        let _ = writeln!(f, "[{ts}] [{level}] {clean_msg}");
    }
}

fn write_last_panic_file(data_dir: &Path, text: &str) {
    // Use try_lock so a panic occurring while the same thread holds LOG_WRITE_LOCK
    // can never self-deadlock inside the panic hook.
    let _guard = LOG_WRITE_LOCK.try_lock().ok();
    let Ok(logs_dir) = ensure_safe_logs_dir(data_dir) else {
        return;
    };
    let panic_path = logs_dir.join("last_panic.txt");
    if ensure_safe_regular_or_missing(&panic_path).is_err() {
        return;
    }
    let _ = fs::write(&panic_path, text.as_bytes());
}

/// Installs a global panic hook that records panic details + captured backtrace to
/// `data_dir/logs/app.log` and `data_dir/logs/last_panic.txt` without ever deadlocking
/// or double-printing to stderr.
pub fn install_panic_hook(data_dir: PathBuf) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let bt = std::backtrace::Backtrace::force_capture();
        let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let report = format!(
            "ALL TS Mod Manager v{} ({}/{}) PANIC at {ts}\nThread: {thread_name}\nLocation: {location}\nMessage: {payload}\n\nBacktrace:\n{bt}\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        write_last_panic_file(&data_dir, &report);
        append_app_log_nonblocking(
            &data_dir,
            "PANIC",
            &format!("thread={thread_name} at {location}: {payload}"),
        );
        prev(info);
    }));
}

pub fn read_last_panic_excerpt(data_dir: &Path) -> Option<String> {
    let path = app_logs_dir(data_dir).join("last_panic.txt");
    ensure_safe_regular_or_missing(&path).ok()??;
    let f = fs::File::open(&path).ok()?;
    let mut buf = Vec::new();
    f.take(MAX_PANIC_READ_BYTES).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

pub fn has_recorded_panic(data_dir: &Path) -> bool {
    let path = app_logs_dir(data_dir).join("last_panic.txt");
    ensure_safe_regular_or_missing(&path)
        .ok()
        .flatten()
        .is_some_and(|len| len > 0)
}

fn read_app_log_tail(data_dir: &Path, max_lines: usize) -> Option<String> {
    let path = app_logs_dir(data_dir).join("app.log");
    let len = ensure_safe_regular_or_missing(&path).ok()??;
    let mut f = fs::File::open(&path).ok()?;
    if len > MAX_LOG_TAIL_READ_BYTES {
        use std::io::{Seek, SeekFrom};
        let _ = f.seek(SeekFrom::Start(len - MAX_LOG_TAIL_READ_BYTES));
    }
    let mut buf = Vec::new();
    f.take(MAX_LOG_TAIL_READ_BYTES).read_to_end(&mut buf).ok()?;
    let raw = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let joined = lines[start..].join("\n");
    if joined.trim().is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn is_path_boundary_after(s: &str, byte_idx: usize) -> bool {
    if byte_idx >= s.len() {
        return true;
    }
    matches!(
        s.as_bytes()[byte_idx],
        b'\\' | b'/' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b')' | b']'
    )
}

fn replace_path_prefix_boundary_aware(
    haystack: &str,
    needle: &str,
    replacement: &str,
    case_insensitive: bool,
) -> String {
    if needle.is_empty() || needle.len() > haystack.len() {
        return haystack.to_string();
    }
    let h_bytes = haystack.as_bytes();
    let n_bytes = needle.as_bytes();
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0usize;
    while i <= h_bytes.len().saturating_sub(n_bytes.len()) {
        let matched = if case_insensitive {
            h_bytes[i..i + n_bytes.len()].eq_ignore_ascii_case(n_bytes)
        } else {
            &h_bytes[i..i + n_bytes.len()] == n_bytes
        };
        if matched && is_path_boundary_after(haystack, i + n_bytes.len()) {
            out.push_str(replacement);
            i += n_bytes.len();
        } else {
            let ch = haystack[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    if i < haystack.len() {
        out.push_str(&haystack[i..]);
    }
    out
}

/// Redacts `<marker><segment>` (such as `Users\<name>`, `/home/<name>`, `userdata/<steam_id>`,
/// or `OneDrive - <Org>`) stopping at the next path separator or newline.
fn redact_segment_after_marker(
    input: &str,
    marker: &str,
    replacement_segment: &str,
    digits_only: bool,
) -> String {
    let mut out = String::with_capacity(input.len());
    let h_bytes = input.as_bytes();
    let m_bytes = marker.as_bytes();
    let mut i = 0usize;
    while i < h_bytes.len() {
        if i + m_bytes.len() <= h_bytes.len()
            && h_bytes[i..i + m_bytes.len()].eq_ignore_ascii_case(m_bytes)
        {
            let seg_start = i + m_bytes.len();
            let mut seg_end = seg_start;
            while seg_end < h_bytes.len() {
                let b = h_bytes[seg_end];
                if matches!(
                    b,
                    b'\\' | b'/' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b')' | b']'
                ) {
                    break;
                }
                if digits_only && !b.is_ascii_digit() {
                    break;
                }
                seg_end += 1;
            }
            let seg = &input[seg_start..seg_end];
            if !seg.is_empty() && seg != replacement_segment && seg != "<HOME>" {
                out.push_str(&input[i..seg_start]);
                out.push_str(replacement_segment);
                i = seg_end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Redacts personal paths and identifiers so diagnostics can be safely pasted in public
/// GitHub issues:
/// - Exact boundary-aware home directory prefix (`C:\Users\Al` never mangles `C:\Users\Alice`)
/// - Arbitrary OS user segments (`Users\<name>`, `/home/<name>`) on redirected drives
/// - Organization/personal `OneDrive - <Org>` folder names
/// - Steam account IDs under `userdata\<SteamID3>` / `userdata/<SteamID3>`
pub fn redact_home_paths(input: &str, home_dir: Option<&Path>) -> String {
    let mut out = input.to_string();
    if let Some(home) = home_dir {
        let home_str = home.to_string_lossy();
        let trimmed = home_str.trim_end_matches(['\\', '/']);
        if !trimmed.is_empty() {
            let variants = [trimmed.replace('/', "\\"), trimmed.replace('\\', "/")];
            for var in variants {
                if !var.is_empty() {
                    out = replace_path_prefix_boundary_aware(&out, &var, "<HOME>", cfg!(windows));
                }
            }
        }
    }
    for marker in ["Users\\", "Users/", "/home/"] {
        out = redact_segment_after_marker(&out, marker, "<USER>", false);
    }
    out = redact_segment_after_marker(&out, "OneDrive - ", "<REDACTED>", false);
    for marker in ["userdata\\", "userdata/"] {
        out = redact_segment_after_marker(&out, marker, "<STEAM_ID>", true);
    }
    out
}

pub struct DiagnosticsSnapshot<'a> {
    pub data_dir: &'a Path,
    pub active_game: GameId,
    pub status: &'a SystemStatus,
    pub compat_verified: usize,
    pub compat_outdated: usize,
    pub compat_universal: usize,
    pub compat_unknown: usize,
    pub pack_count: usize,
    pub backup_count: usize,
    pub scan_warnings: &'a [String],
    pub crash_log: &'a CrashLogReport,
    pub sanitize_paths: bool,
}

pub fn build_diagnostics_report(snap: &DiagnosticsSnapshot<'_>) -> String {
    let home = if snap.sanitize_paths {
        dirs::home_dir()
    } else {
        None
    };
    let clean = |s: &str| redact_home_paths(s, home.as_deref());
    let opt_path = |p: &Option<String>| {
        p.as_deref()
            .map(&clean)
            .unwrap_or_else(|| "<not detected>".to_string())
    };
    let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

    let mut out = String::new();
    out.push_str(&format!(
        "=== ALL TS Mod Manager Diagnostics Report ===\n\
         Generated (UTC): {ts}\n\
         App Version: v{}\n\
         Platform: {}/{}\n\
         Data Dir: {}\n\
         Active Game: {}\n\
         Detected Game Version: {}\n\
         Game Running: {}\n\
         Mods Scanned: {} (verified: {}, outdated: {}, any-version: {}, ver-unknown: {})\n\
         Profiles: {} | Saved Modpacks: {} | Backups: {}\n\n\
         --- Discovered Paths ---\n\
         Documents Dir: {}\n\
         Local Mod Dir: {}\n\
         Steam Workshop Dir: {}\n\
         Steam Userdata Dir: {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        clean(&snap.data_dir.to_string_lossy()),
        snap.active_game.short_name(),
        snap.status.ets2_version.as_deref().unwrap_or("<unknown>"),
        snap.status.ets2_running,
        snap.status.mod_count,
        snap.compat_verified,
        snap.compat_outdated,
        snap.compat_universal,
        snap.compat_unknown,
        snap.status.profile_count,
        snap.pack_count,
        snap.backup_count,
        opt_path(&snap.status.ets2_docs_dir),
        opt_path(&snap.status.local_mod_dir),
        opt_path(&snap.status.steam_workshop_dir),
        opt_path(&snap.status.steam_userdata_dir),
    ));

    if !snap.scan_warnings.is_empty() {
        out.push_str(&format!(
            "\n--- Active Warnings ({}) ---\n",
            snap.scan_warnings.len()
        ));
        for w in snap.scan_warnings.iter().take(20) {
            out.push_str(&format!("- {}\n", clean(w)));
        }
        if snap.scan_warnings.len() > 20 {
            out.push_str(&format!(
                "... ({} more warnings omitted)\n",
                snap.scan_warnings.len() - 20
            ));
        }
    }

    out.push_str(&format!(
        "\n--- Game Log Status ---\n\
         game.log.txt present: {} (errors: {}, warnings: {}, suspects: {})\n\
         game.crash.txt present: {}\n",
        snap.crash_log.log_exists,
        snap.crash_log.error_count,
        snap.crash_log.warning_count,
        snap.crash_log.suspects.len(),
        snap.crash_log.crash_file_exists,
    ));
    if let Some(ref cs) = snap.crash_log.crash_summary {
        if let Some(ref t) = cs.timestamp {
            out.push_str(&format!("Last game crash time: {t}\n"));
        }
        if let Some(ref ex) = cs.exception_code {
            out.push_str(&format!("Exception: {ex}\n"));
        }
        if let Some(ref fm) = cs.fault_module {
            out.push_str(&format!("Fault module: {}\n", clean(fm)));
        }
    }

    if let Some(panic_txt) = read_last_panic_excerpt(snap.data_dir) {
        out.push_str("\n--- Last Recorded App Panic ---\n");
        out.push_str(&clean(&panic_txt));
        out.push('\n');
    }

    if let Some(log_tail) = read_app_log_tail(snap.data_dir, MAX_DIAGNOSTIC_LOG_LINES) {
        out.push_str("\n--- Recent App Log ---\n");
        out.push_str(&clean(&log_tail));
        out.push('\n');
    }

    out
}

pub fn build_cli_version_line() -> String {
    format!(
        "ALL TS Mod Manager {} ({}/{})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

pub fn build_cli_help_text() -> String {
    format!(
        "{}\n\n\
         Usage: ALL-TS-Mod-Manager [OPTIONS]\n\n\
         Options:\n\
           -V, --version                Print version information and exit\n\
           -h, --help                   Print this help message and exit\n\
               --portable               Store app data next to the executable (./haulpack_data)\n\
               --smoke-test             Run headless discovery/engine self-check and exit\n\
               --initial-tab <TAB>      Open a specific tab (pack, library, getmods, profiles, crashlog, settings)\n\n\
         Environment:\n\
           HAULPACK_DATA_DIR            Override app data directory\n",
        build_cli_version_line()
    )
}

/// Logs a fatal GUI startup error (such as an OpenGL/GPU driver initialization failure) and
/// notifies the user via native dialog on Windows so release GUI builds never exit silently.
pub fn show_fatal_startup_error(data_dir: &Path, err_msg: &str) {
    append_app_log(data_dir, "FATAL", &format!("GUI startup failed: {err_msg}"));
    let log_file = app_logs_dir(data_dir).join("app.log");
    let full_msg = format!(
        "ALL TS Mod Manager could not start the desktop window.\n\n\
         Error: {err_msg}\n\n\
         Tip: Make sure your GPU/OpenGL drivers are up to date (or run on a local desktop display rather than an unaccelerated remote session).\n\n\
         Diagnostic log: {}",
        log_file.display()
    );
    eprintln!("{full_msg}");

    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(
                hwnd: *mut std::ffi::c_void,
                text: *const u16,
                caption: *const u16,
                u_type: u32,
            ) -> i32;
        }
        const MB_OK: u32 = 0x0000_0000;
        const MB_ICONERROR: u32 = 0x0000_0010;
        let title_w: Vec<u16> = "ALL TS Mod Manager — Startup Error\0"
            .encode_utf16()
            .collect();
        let body_w: Vec<u16> = format!("{full_msg}\0").encode_utf16().collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body_w.as_ptr(),
                title_w.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_log_rotates_and_redacts_home_paths_in_diagnostics() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let logs_dir = app_logs_dir(&data_dir);
        fs::create_dir_all(&logs_dir).unwrap();

        // Seed app.log right at MAX_LOG_FILE_BYTES to verify rotation to app.log.1
        let big = "A".repeat(MAX_LOG_FILE_BYTES as usize);
        fs::write(logs_dir.join("app.log"), &big).unwrap();
        append_app_log(&data_dir, "INFO", "fresh line after rotation");

        assert!(logs_dir.join("app.log.1").is_file());
        let active = fs::read_to_string(logs_dir.join("app.log")).unwrap();
        assert!(active.contains("fresh line after rotation"));
        assert!((active.len() as u64) < MAX_LOG_FILE_BYTES);

        // Verify boundary-aware home redaction, redirected drives, OneDrive org names, and Steam IDs
        let fake_home = Path::new("C:\\Users\\Al");
        let redacted = redact_home_paths(
            "Home: C:\\Users\\Al\\Documents\\ETS2 | Other: D:\\Users\\Alice\\OneDrive - Contoso Corp\\ETS2 | Steam: C:\\Steam\\userdata\\367352261\\227300",
            Some(fake_home),
        );
        assert!(redacted.contains("Home: <HOME>\\Documents\\ETS2"));
        assert!(!redacted.contains("<HOME>ice"));
        assert!(redacted.contains("D:\\Users\\<USER>\\OneDrive - <REDACTED>\\ETS2"));
        assert!(redacted.contains("userdata\\<STEAM_ID>\\227300"));
        assert!(!redacted.contains("Alice"));
        assert!(!redacted.contains("Contoso"));
        assert!(!redacted.contains("367352261"));
        assert_eq!(
            replace_path_prefix_boundary_aware("c:/users/al/mods", "C:/Users/Al", "<HOME>", true),
            "<HOME>/mods"
        );

        // Verify diagnostics report includes last_panic.txt and CLI help/version strings
        fs::write(logs_dir.join("last_panic.txt"), "PANIC test trace").unwrap();
        assert!(has_recorded_panic(&data_dir));
        let status = SystemStatus {
            ets2_docs_dir: Some("C:\\Docs\\ETS2".into()),
            local_mod_dir: None,
            steam_workshop_dir: None,
            steam_userdata_dir: None,
            ets2_version: Some("1.62.4.2".into()),
            ets2_running: false,
            mod_count: 10,
            profile_count: 2,
        };
        let report = build_diagnostics_report(&DiagnosticsSnapshot {
            data_dir: &data_dir,
            active_game: GameId::Ets2,
            status: &status,
            compat_verified: 4,
            compat_outdated: 1,
            compat_universal: 5,
            compat_unknown: 0,
            pack_count: 1,
            backup_count: 3,
            scan_warnings: &["sample warning".to_string()],
            crash_log: &CrashLogReport::default(),
            sanitize_paths: true,
        });
        assert!(report.contains("ALL TS Mod Manager Diagnostics Report"));
        assert!(report.contains("verified: 4, outdated: 1, any-version: 5"));
        assert!(report.contains("PANIC test trace"));
        assert!(report.contains("fresh line after rotation"));
        assert!(build_cli_version_line().contains(env!("CARGO_PKG_VERSION")));
        assert!(build_cli_help_text().contains("--portable"));
    }
}
