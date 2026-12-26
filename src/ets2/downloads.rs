use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use uuid::Uuid;
use zip::ZipArchive;

use crate::ets2::discovery::hidden_command;
use crate::ets2::hashfs::{probe_file_identity, DiskProbe, FileIdentity, HashFsArchive};
use crate::ets2::mod_sources::is_symlink_or_reparse_point;
use crate::types::ModInfo;

const MAX_EXTRACT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_TOTAL_EXTRACT_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_MOD_FOLDER_FILES: usize = 100_000;
pub(crate) const MAX_ARCHIVE_ENTRIES: usize = 50_000;
pub(crate) const MAX_TAR_LISTING_BYTES: usize = 16 * 1024 * 1024;
const MAX_INNER_ZIP_PEEK_BYTES: u64 = 32 * 1024 * 1024;
const MAX_INNER_ZIP_PEEK_COUNT: usize = 16;
const MAX_INNER_ZIP_PEEK_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
const ARCHIVE_LIST_TIMEOUT: Duration = Duration::from_secs(60);
const ARCHIVE_EXTRACT_MIN_TIMEOUT: Duration = Duration::from_secs(300);
const ARCHIVE_EXTRACT_MAX_TIMEOUT: Duration = Duration::from_secs(3600);
const ORPHAN_STAGING_MAX_AGE: Duration = Duration::from_secs(24 * 3600);

/// Rejects leading-dot hidden names and application-reserved staging/rollback patterns
/// so installed mods can never collide with internal staging filters in `mod_scanner`.
pub(crate) fn is_reserved_or_hidden_mod_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with('.')
        || lower.starts_with(".hp_")
        || lower.starts_with(".haulpack_")
        || lower.ends_with(".tmp")
        || lower.contains(".rollback.")
}

fn extract_timeout_for_bytes(declared_bytes: u64) -> Duration {
    // Allow at least 5 min plus 1s per 4 MiB of declared uncompressed payload (capped at 1h).
    let extra_secs = declared_bytes / (4 * 1024 * 1024);
    let secs = ARCHIVE_EXTRACT_MIN_TIMEOUT
        .as_secs()
        .saturating_add(extra_secs)
        .min(ARCHIVE_EXTRACT_MAX_TIMEOUT.as_secs());
    Duration::from_secs(secs)
}

struct CommitFlagGuard<'a>(Option<&'a AtomicBool>);

impl<'a> CommitFlagGuard<'a> {
    fn enter(flag: Option<&'a AtomicBool>) -> Self {
        if let Some(c) = flag {
            c.store(true, Ordering::SeqCst);
        }
        Self(flag)
    }
}

impl Drop for CommitFlagGuard<'_> {
    fn drop(&mut self) {
        if let Some(c) = self.0 {
            c.store(false, Ordering::SeqCst);
        }
    }
}

/// Sweeps stale orphaned `.hp_*` staging entries older than `max_age` from `.haulpack_staging`
/// next to `local_mod_dir` at startup without following symlinks or touching active staging.
pub(crate) fn cleanup_orphan_mod_staging(local_mod_dir: &Path) {
    cleanup_orphan_mod_staging_with_age(local_mod_dir, ORPHAN_STAGING_MAX_AGE);
}

pub(crate) fn cleanup_orphan_mod_staging_with_age(local_mod_dir: &Path, max_age: Duration) {
    let Ok(canon) = fs::canonicalize(local_mod_dir) else {
        return;
    };
    let Some(parent) = canon.parent() else {
        return;
    };
    let staging = parent.join(".haulpack_staging");
    let Ok(st_meta) = fs::symlink_metadata(&staging) else {
        return;
    };
    if is_symlink_or_reparse_point(&st_meta) || !st_meta.is_dir() {
        return;
    }
    let now = SystemTime::now();
    let Ok(entries) = fs::read_dir(&staging) else {
        return;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with(".hp_") {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse_point(&meta) {
            continue;
        }
        let is_stale = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age >= max_age);
        if is_stale {
            if meta.is_dir() {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

static MOD_DIR_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

/// Serializes filesystem commits and deletions per canonical `local_mod_dir` so concurrent
/// background downloads, foreground drag-and-drop/Downloads installs, and uninstalls never race.
pub(crate) fn with_mod_dir_lock<T, F>(local_mod_dir: &Path, f: F) -> Result<T, String>
where
    F: FnOnce(&Path) -> Result<T, String>,
{
    fs::create_dir_all(local_mod_dir).map_err(|e| e.to_string())?;
    let canon = fs::canonicalize(local_mod_dir)
        .map_err(|e| format!("Cannot resolve local mod directory: {e}"))?;
    let dir_lock = {
        let map_mutex = MOD_DIR_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut map = map_mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(
            map.entry(canon.clone())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    };
    let _guard = dir_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&canon)
}

/// Returns a same-volume staging directory outside `local_mod_dir` (`.haulpack_staging` sibling)
/// when available so in-flight staging never pollutes `mod/`. Falls back to `local_mod_dir`
/// (where `mod_scanner::is_internal_staging_name` still excludes all `.hp_*`/`.haulpack_*` paths).
pub(crate) fn staging_root_for_local_mod_dir(local_mod_dir: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(local_mod_dir) {
        if let Some(parent) = canon.parent() {
            let sibling = parent.join(".haulpack_staging");
            let safe_sibling = match fs::symlink_metadata(&sibling) {
                Ok(m) => !is_symlink_or_reparse_point(&m) && m.is_dir(),
                Err(_) => fs::create_dir_all(&sibling).is_ok(),
            };
            if safe_sibling {
                return sibling;
            }
        }
    }
    local_mod_dir.to_path_buf()
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        Err("Installation cancelled.".into())
    } else {
        Ok(())
    }
}

fn copy_reader_cancellable<R: Read>(
    reader: &mut R,
    out: &mut File,
    max_bytes: u64,
    cancel: Option<&AtomicBool>,
) -> Result<u64, String> {
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        check_cancelled(cancel)?;
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err("Archive entry exceeds extraction size limit.".into());
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    Ok(total)
}

fn copy_file_cancellable(
    src: &Path,
    dst: &Path,
    max_bytes: u64,
    cancel: Option<&AtomicBool>,
) -> Result<u64, String> {
    let mut r = File::open(src).map_err(|e| e.to_string())?;
    let mut w = File::create(dst).map_err(|e| e.to_string())?;
    copy_reader_cancellable(&mut r, &mut w, max_bytes, cancel)
}

/// Validates that a `.scs` file is either a structurally valid SCS# HashFS v1/v2 container
/// or a valid non-empty ZIP archive within `MAX_ARCHIVE_ENTRIES`.
pub fn validate_scs_archive_file(path: &Path) -> Result<(), String> {
    let mut file = File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|_| {
        format!(
            "'{}' is too small to be a valid .scs mod archive.",
            path.file_name().unwrap_or_default().to_string_lossy()
        )
    })?;
    drop(file);

    if &magic == b"SCS#" {
        HashFsArchive::open(path).map(|_| ()).map_err(|e| {
            format!(
                "'{}' is not a valid SCS# HashFS archive: {e}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )
        })
    } else if &magic == b"PK\x03\x04" || &magic == b"PK\x05\x06" {
        let f = File::open(path).map_err(|e| e.to_string())?;
        let archive = ZipArchive::new(f).map_err(|e| {
            format!(
                "'{}' is not a valid ZIP-based .scs archive: {e}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )
        })?;
        if archive.is_empty() {
            return Err(format!(
                "'{}' is an empty archive.",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        if archive.len() > MAX_ARCHIVE_ENTRIES {
            return Err(format!(
                "'{}' contains too many entries ({}; max {MAX_ARCHIVE_ENTRIES}).",
                path.file_name().unwrap_or_default().to_string_lossy(),
                archive.len()
            ));
        }
        Ok(())
    } else {
        Err(format!(
            "'{}' is not a valid .scs archive (expected SCS# HashFS or ZIP container).",
            path.file_name().unwrap_or_default().to_string_lossy()
        ))
    }
}

fn select_archive_tool() -> &'static str {
    #[cfg(windows)]
    {
        "tar"
    }
    #[cfg(not(windows))]
    {
        static TOOL: OnceLock<&'static str> = OnceLock::new();
        TOOL.get_or_init(|| {
            if hidden_command("bsdtar")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
            {
                "bsdtar"
            } else {
                "tar"
            }
        })
    }
}

fn run_archive_tool_bounded(
    args: &[&std::ffi::OsStr],
    max_stdout: usize,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<String, String> {
    check_cancelled(cancel)?;
    let tool = select_archive_tool();
    let mut child = hidden_command(tool)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to launch archive tool '{tool}': {e}"))?;

    let stderr_handle = child.stderr.take().map(|err_pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err_pipe.take(64 * 1024).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    });

    let stdout_exceeded = Arc::new(AtomicBool::new(false));
    let exceeded_bg = Arc::clone(&stdout_exceeded);
    let stdout_handle = child.stdout.take().map(|mut out_pipe| {
        std::thread::spawn(move || -> Result<Vec<u8>, String> {
            let mut out_bytes = Vec::new();
            let mut chunk = [0u8; 32 * 1024];
            loop {
                match out_pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        if out_bytes.len().saturating_add(n) > max_stdout {
                            exceeded_bg.store(true, Ordering::SeqCst);
                            break;
                        }
                        out_bytes.extend_from_slice(&chunk[..n]);
                    }
                    Err(e) => {
                        return Err(format!("Failed reading archive listing: {e}"));
                    }
                }
            }
            Ok(out_bytes)
        })
    });

    let started = Instant::now();
    let mut timed_out = false;
    let mut was_cancelled = false;
    let status = loop {
        if stdout_exceeded.load(Ordering::SeqCst) {
            let _ = child.kill();
            break child
                .wait()
                .map_err(|e| format!("Failed waiting for '{tool}': {e}"))?;
        }
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            was_cancelled = true;
            let _ = child.kill();
            break child
                .wait()
                .map_err(|e| format!("Failed waiting for '{tool}': {e}"))?;
        }
        if started.elapsed() > timeout {
            timed_out = true;
            let _ = child.kill();
            break child
                .wait()
                .map_err(|e| format!("Failed waiting for '{tool}': {e}"))?;
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed polling archive tool '{tool}': {e}"));
            }
        }
    };

    let out_bytes = match stdout_handle {
        Some(h) => h
            .join()
            .unwrap_or_else(|_| Err(format!("Archive reader thread panicked for '{tool}'.")))?,
        None => Vec::new(),
    };
    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if was_cancelled {
        return Err("Installation cancelled.".into());
    }
    if timed_out {
        return Err(format!(
            "Archive operation timed out after {}s.",
            timeout.as_secs()
        ));
    }
    if stdout_exceeded.load(Ordering::SeqCst) {
        return Err(format!(
            "Archive listing exceeded {} MiB safety cap.",
            max_stdout / (1024 * 1024)
        ));
    }
    if !status.success() {
        let trimmed_err = stderr_text.trim();
        #[cfg(not(windows))]
        if tool == "tar" {
            return Err(format!(
                "Could not inspect/extract .7z/.rar with system 'tar' ({trimmed_err}). Install 'bsdtar' (libarchive-tools) or unpack the archive and drop the .scs files directly."
            ));
        }
        return Err(format!("Archive tool '{tool}' failed: {trimmed_err}"));
    }
    Ok(String::from_utf8_lossy(&out_bytes).into_owned())
}

fn strip_date_punct(tok: &str) -> &str {
    tok.trim_end_matches(['.', ','])
}

fn is_month_name(tok: &str) -> bool {
    matches!(
        strip_date_punct(tok),
        "Jan"
            | "Feb"
            | "Mar"
            | "Apr"
            | "May"
            | "Jun"
            | "Jul"
            | "Aug"
            | "Sep"
            | "Oct"
            | "Nov"
            | "Dec"
    )
}

fn is_iso_date(tok: &str) -> bool {
    let b = strip_date_punct(tok).as_bytes();
    b.len() == 10
        && (b[4] == b'-' || b[4] == b'.' || b[4] == b'/')
        && b[7] == b[4]
        && b[0..4].iter().all(|c| c.is_ascii_digit())
        && b[5..7].iter().all(|c| c.is_ascii_digit())
        && b[8..10].iter().all(|c| c.is_ascii_digit())
}

fn is_dmy_date(tok: &str) -> bool {
    let b = strip_date_punct(tok).as_bytes();
    b.len() == 10
        && (b[2] == b'.' || b[2] == b'/' || b[2] == b'-')
        && b[5] == b[2]
        && b[0..2].iter().all(|c| c.is_ascii_digit())
        && b[3..5].iter().all(|c| c.is_ascii_digit())
        && b[6..10].iter().all(|c| c.is_ascii_digit())
}

fn is_time_or_year(tok: &str) -> bool {
    let b = strip_date_punct(tok).as_bytes();
    (b.len() == 5
        && b[2] == b':'
        && b[0..2].iter().all(|c| c.is_ascii_digit())
        && b[3..5].iter().all(|c| c.is_ascii_digit()))
        || (b.len() == 4 && b.iter().all(|c| c.is_ascii_digit()))
}

fn normalize_tar_entry(path: &str) -> String {
    let s = path.trim().replace('\\', "/");
    let s = s.strip_prefix("./").unwrap_or(&s);
    s.to_string()
}

fn is_mod_zip_archive<R: Read + io::Seek>(archive: &mut ZipArchive<R>) -> bool {
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return false;
    }
    let mut has_manifest = false;
    let mut has_scs_folder = false;
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(i) {
            let Ok(raw_name) = entry.name() else {
                continue;
            };
            let ename = raw_name.replace('\\', "/");
            if ename.contains("..") {
                continue;
            }
            let lower_e = ename.to_lowercase();
            if SCS_TOP_LEVEL_DIRS.iter().any(|p| lower_e.starts_with(p)) {
                has_scs_folder = true;
            }
            if !ename.ends_with('/') && ename.eq_ignore_ascii_case("manifest.sii") {
                has_manifest = true;
                break;
            }
        }
    }
    has_manifest || has_scs_folder
}

fn is_mod_zip_file(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let Ok(mut archive) = ZipArchive::new(file) else {
        return false;
    };
    is_mod_zip_archive(&mut archive)
}

fn has_glob_meta(path: &str) -> bool {
    path.contains('*') || path.contains('?') || path.contains('[') || path.contains(']')
}

const SCS_TOP_LEVEL_DIRS: &[&str] = &["def/", "vehicle/", "map/", "material/", "sound/", "ui/"];

fn build_zip_normalized_index(
    archive: &mut ZipArchive<File>,
) -> Result<HashMap<String, usize>, String> {
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "ZIP archive contains too many entries ({}; max {MAX_ARCHIVE_ENTRIES}).",
            archive.len()
        ));
    }
    let mut map = HashMap::with_capacity(archive.len());
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(i) {
            if let Ok(raw_name) = entry.name() {
                map.entry(raw_name.replace('\\', "/")).or_insert(i);
            }
        }
    }
    Ok(map)
}

fn collect_extracted_paths(root: &Path) -> Result<Vec<(String, bool)>, String> {
    let mut out = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        let abs = if rel.is_empty() {
            root.to_path_buf()
        } else {
            root.join(&rel)
        };
        let entries = fs::read_dir(&abs).map_err(|e| e.to_string())?;
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let meta = fs::symlink_metadata(ent.path()).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Blocked symlink created by archive extraction: {child_rel}"
                ));
            }
            if meta.is_dir() {
                stack.push(child_rel);
            } else {
                out.push((child_rel, meta.is_file()));
            }
        }
    }
    Ok(out)
}

pub fn parse_tar_verbose_listing(
    stdout: &str,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<Vec<(String, u64)>, String> {
    let mut entries = Vec::new();
    let mut total: u64 = 0;

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let first_ch = line.chars().next().unwrap_or(' ');
        if matches!(first_ch, 'l' | 'h' | 'b' | 'c' | 'p') || line.contains(" -> ") {
            return Err(format!("Blocked unsafe archive link/device entry: {line}"));
        }
        if first_ch == 'd' {
            continue;
        }

        let mut tok_spans: Vec<(usize, usize, &str)> = Vec::new();
        let mut idx = 0;
        let bytes = line.as_bytes();
        while idx < bytes.len() {
            while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if idx >= bytes.len() {
                break;
            }
            let start = idx;
            while idx < bytes.len() && !bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            tok_spans.push((start, idx, &line[start..idx]));
        }
        if tok_spans.len() < 6 {
            continue;
        }

        let (size_tok_idx, name_tok_idx) =
            if let Some(m_pos) = tok_spans.iter().position(|(_, _, t)| is_month_name(t)) {
                if m_pos == 0 || m_pos + 3 >= tok_spans.len() {
                    continue;
                }
                (m_pos - 1, m_pos + 3)
            } else if let Some(d_pos) = tok_spans
                .iter()
                .position(|(_, _, t)| is_iso_date(t) || is_dmy_date(t))
            {
                if d_pos == 0 || d_pos + 2 >= tok_spans.len() {
                    continue;
                }
                (d_pos - 1, d_pos + 2)
            } else if let Some(pos) = (3..tok_spans.len().saturating_sub(2)).find(|&i| {
                // Locale-independent fallback: <numeric_size> <localized_month> <day> <HH:MM|YYYY> <name>
                tok_spans[i - 1].2.bytes().all(|b| b.is_ascii_digit())
                    && !strip_date_punct(tok_spans[i].2)
                        .bytes()
                        .all(|b| b.is_ascii_digit())
                    && strip_date_punct(tok_spans[i + 1].2)
                        .bytes()
                        .all(|b| b.is_ascii_digit())
                    && !strip_date_punct(tok_spans[i + 1].2).is_empty()
                    && is_time_or_year(tok_spans[i + 2].2)
            }) {
                (pos - 1, pos + 3)
            } else if let Some(pos) = (2..tok_spans.len().saturating_sub(2)).find(|&i| {
                // Locale-independent fallback: <numeric_size> <day> <localized_month> <HH:MM|YYYY> <name>
                tok_spans[i - 1].2.bytes().all(|b| b.is_ascii_digit())
                    && strip_date_punct(tok_spans[i].2)
                        .bytes()
                        .all(|b| b.is_ascii_digit())
                    && !strip_date_punct(tok_spans[i].2).is_empty()
                    && !strip_date_punct(tok_spans[i + 1].2)
                        .bytes()
                        .all(|b| b.is_ascii_digit())
                    && is_time_or_year(tok_spans[i + 2].2)
            }) {
                (pos - 1, pos + 3)
            } else {
                continue;
            };

        let name = normalize_tar_entry(&line[tok_spans[name_tok_idx].0..]);
        if name.is_empty()
            || name.contains("..")
            || name.contains(':')
            || name.starts_with('/')
            || name.ends_with('/')
        {
            continue;
        }
        let lower_name = name.to_lowercase();
        if !lower_name.ends_with(".scs") && !lower_name.ends_with(".zip") {
            continue;
        }
        let size = tok_spans[size_tok_idx]
            .2
            .parse::<u64>()
            .map_err(|_| format!("Could not determine archive entry size for {name}"))?;
        if size > max_file_bytes {
            return Err(format!(
                "Archive entry {name} ({size} bytes) exceeds per-file extraction limit."
            ));
        }
        total = total.saturating_add(size);
        if total > max_total_bytes {
            return Err(format!(
                "Archive aggregate size ({total} bytes) exceeds extraction limit."
            ));
        }
        entries.push((name, size));
    }

    Ok(entries)
}

#[cfg(test)]
pub fn validate_tar_entries(
    stdout: &str,
    requested_entries: &[String],
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<(), String> {
    validate_tar_entries_with_total(stdout, requested_entries, max_file_bytes, max_total_bytes)
        .map(|_| ())
}

fn validate_tar_entries_with_total(
    stdout: &str,
    requested_entries: &[String],
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<u64, String> {
    let validated = parse_tar_verbose_listing(stdout, max_file_bytes, max_total_bytes)?;
    let valid_set: HashMap<String, u64> = validated.into_iter().collect();
    let mut requested_total: u64 = 0;
    for req in requested_entries {
        let norm = normalize_tar_entry(req);
        if has_glob_meta(&norm) {
            return Err(format!(
                "Blocked archive entry containing glob metacharacters: {norm}"
            ));
        }
        let Some(&sz) = valid_set.get(&norm) else {
            return Err(format!(
                "Archive preflight could not validate requested entry: {norm}"
            ));
        };
        requested_total = requested_total.saturating_add(sz);
    }
    Ok(requested_total)
}

pub fn check_duplicate_destinations(entries: &[String]) -> Result<(), String> {
    let mut seen: HashMap<String, String> = HashMap::new();
    for entry_path in entries {
        let Some(base_name) = Path::new(entry_path).file_name().and_then(|s| s.to_str()) else {
            return Err(format!("Invalid archive entry filename: {entry_path}"));
        };
        if base_name.is_empty()
            || base_name.contains("..")
            || base_name.contains(':')
            || base_name.contains('\\')
            || base_name.contains('/')
            || is_reserved_or_hidden_mod_name(base_name)
        {
            return Err(format!(
                "Unsafe or reserved archive entry filename: {entry_path}"
            ));
        }
        let key = base_name.to_lowercase();
        if let Some(prev) = seen.insert(key, entry_path.clone()) {
            return Err(format!(
                "Duplicate destination filename '{base_name}' in archive: '{prev}' and '{entry_path}'. Aborting to prevent silent overwrite."
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn commit_staged_files(staged: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    commit_staged_files_in(staged, None)
}

fn commit_staged_files_in(
    staged: &[(PathBuf, PathBuf)],
    backup_dir: Option<&Path>,
) -> Result<(), String> {
    let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut committed: Vec<PathBuf> = Vec::new();

    for (tmp, dest) in staged {
        if dest.exists() {
            let bak = if let Some(bdir) = backup_dir {
                let base = dest.file_name().and_then(|s| s.to_str()).unwrap_or("mod");
                bdir.join(format!(".hp_{base}.rollback.{}", Uuid::new_v4()))
            } else {
                dest.with_extension(format!("rollback.{}", Uuid::new_v4()))
            };
            if let Err(e) = fs::rename(dest, &bak) {
                rollback_staged(staged, &committed, &backups);
                return Err(format!(
                    "Failed to stage backup for {}: {e}",
                    dest.display()
                ));
            }
            backups.push((dest.clone(), bak));
        }
        if let Err(e) = fs::rename(tmp, dest) {
            rollback_staged(staged, &committed, &backups);
            return Err(format!("Failed to commit {}: {e}", dest.display()));
        }
        committed.push(dest.clone());
    }

    for (_, bak) in backups {
        let _ = fs::remove_file(bak);
    }
    Ok(())
}

fn rollback_staged(
    staged: &[(PathBuf, PathBuf)],
    committed: &[PathBuf],
    backups: &[(PathBuf, PathBuf)],
) {
    for (tmp, _) in staged {
        let _ = fs::remove_file(tmp);
    }
    for dest in committed {
        let _ = fs::remove_file(dest);
    }
    for (dest, bak) in backups {
        let _ = fs::rename(bak, dest);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadKind {
    ScsMod,
    ZipMod,
    ZipWithScs(Vec<String>),
    ArchiveWithScs(Vec<String>),
    ModFolder,
}

#[derive(Debug, Clone)]
pub struct DownloadCandidate {
    pub file_name: String,
    pub file_path: PathBuf,
    pub size_bytes: u64,
    pub kind: DownloadKind,
    pub existing_package_ids: Vec<String>,
    pub file_identity: Option<FileIdentity>,
}

/// Returns the exact destination file or directory basename(s) that `cand` will write inside
/// `local_mod_dir`, for batch-wide duplicate-destination and remote-collision planning.
pub fn planned_destination_names(cand: &DownloadCandidate) -> Result<Vec<String>, String> {
    match &cand.kind {
        DownloadKind::ScsMod | DownloadKind::ZipMod | DownloadKind::ModFolder => {
            if cand.file_name.is_empty()
                || cand.file_name.contains("..")
                || cand.file_name.contains(':')
                || cand.file_name.contains('\\')
                || cand.file_name.contains('/')
                || is_reserved_or_hidden_mod_name(&cand.file_name)
            {
                return Err(format!(
                    "Unsafe or reserved destination name: {}",
                    cand.file_name
                ));
            }
            Ok(vec![cand.file_name.clone()])
        }
        DownloadKind::ZipWithScs(entries) | DownloadKind::ArchiveWithScs(entries) => {
            check_duplicate_destinations(entries)?;
            let mut out = Vec::with_capacity(entries.len());
            for e in entries {
                let norm = normalize_tar_entry(e);
                let Some(base) = Path::new(&norm).file_name().and_then(|s| s.to_str()) else {
                    return Err(format!("Invalid archive entry filename: {e}"));
                };
                out.push(base.to_string());
            }
            Ok(out)
        }
    }
}

fn revalidate_candidate_before_install(cand: &DownloadCandidate) -> Result<(), String> {
    let meta = fs::symlink_metadata(&cand.file_path).map_err(|e| {
        format!(
            "Source '{}' is no longer readable on disk: {e}",
            cand.file_name
        )
    })?;
    if is_symlink_or_reparse_point(&meta) {
        return Err(format!(
            "Refused symlink or junction at install time: {}",
            cand.file_name
        ));
    }
    let expect_dir = matches!(cand.kind, DownloadKind::ModFolder);
    if expect_dir && !meta.is_dir() {
        return Err(format!(
            "Source '{}' changed from folder to non-folder on disk. Rescan and try again.",
            cand.file_name
        ));
    }
    if !expect_dir && !meta.is_file() {
        return Err(format!(
            "Source '{}' changed to a non-regular file on disk. Rescan and try again.",
            cand.file_name
        ));
    }
    if let Some(ref expected_id) = cand.file_identity {
        match probe_file_identity(&cand.file_path) {
            DiskProbe::Present(live_id) if live_id == *expected_id => {}
            DiskProbe::Present(_) => {
                return Err(format!(
                    "'{}' changed on disk since Downloads was scanned. Rescan Downloads and try again.",
                    cand.file_name
                ));
            }
            DiskProbe::Missing => {
                return Err(format!(
                    "'{}' is no longer present on disk.",
                    cand.file_name
                ));
            }
            DiskProbe::Unreadable(e) => {
                return Err(format!("Cannot verify '{}': {e}", cand.file_name));
            }
        }
    }
    Ok(())
}

fn inspect_mod_folder(dir: &Path) -> Result<u64, String> {
    let entries =
        fs::read_dir(dir).map_err(|e| format!("Cannot read folder {}: {e}", dir.display()))?;
    let mut has_manifest = false;
    let mut has_scs_dir = false;
    for ent in entries {
        let ent = ent.map_err(|e| e.to_string())?;
        let meta = fs::symlink_metadata(ent.path()).map_err(|e| e.to_string())?;
        if is_symlink_or_reparse_point(&meta) {
            return Err(format!(
                "Blocked symlink or junction inside dropped folder: {}",
                ent.file_name().to_string_lossy()
            ));
        }
        let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
        if meta.is_file() && name == "manifest.sii" {
            has_manifest = true;
        } else if meta.is_dir() {
            let dir_with_slash = format!("{name}/");
            if SCS_TOP_LEVEL_DIRS.iter().any(|p| *p == dir_with_slash) {
                has_scs_dir = true;
            }
        }
    }
    if !has_manifest && !has_scs_dir {
        return Err(format!(
            "Folder '{}' is not an unpacked ETS2/ATS mod (missing manifest.sii or def/vehicle/map/material/sound/ui folders).",
            dir.file_name().unwrap_or_default().to_string_lossy()
        ));
    }

    // Walk full tree to validate zero symlinks/reparse points and bounded size/file count.
    let mut total_bytes: u64 = 0;
    let mut total_files: usize = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        for ent in fs::read_dir(&cur).map_err(|e| e.to_string())? {
            let ent = ent.map_err(|e| e.to_string())?;
            let path = ent.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if is_symlink_or_reparse_point(&meta) {
                return Err(format!(
                    "Blocked symlink or junction inside dropped mod folder: {}",
                    path.display()
                ));
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                total_files += 1;
                if total_files > MAX_MOD_FOLDER_FILES {
                    return Err("Dropped mod folder exceeds maximum file count (100,000).".into());
                }
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > MAX_TOTAL_EXTRACT_BYTES {
                    return Err("Dropped mod folder exceeds 8 GiB installation limit.".into());
                }
            }
        }
    }
    Ok(total_bytes)
}

fn copy_mod_folder_recursive(
    src: &Path,
    dst: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let mut total_bytes: u64 = 0;
    let mut total_files: usize = 0;
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((cur_src, cur_dst)) = stack.pop() {
        check_cancelled(cancel)?;
        for ent in fs::read_dir(&cur_src).map_err(|e| e.to_string())? {
            check_cancelled(cancel)?;
            let ent = ent.map_err(|e| e.to_string())?;
            let name = ent.file_name();
            let src_child = ent.path();
            let dst_child = cur_dst.join(&name);
            let meta = fs::symlink_metadata(&src_child).map_err(|e| e.to_string())?;
            if is_symlink_or_reparse_point(&meta) {
                return Err(format!(
                    "Blocked symlink or junction while copying mod folder: {}",
                    src_child.display()
                ));
            }
            if meta.is_dir() {
                fs::create_dir_all(&dst_child).map_err(|e| e.to_string())?;
                stack.push((src_child, dst_child));
            } else if meta.is_file() {
                total_files += 1;
                if total_files > MAX_MOD_FOLDER_FILES {
                    return Err("Dropped mod folder exceeds maximum file count (100,000).".into());
                }
                let size = meta.len();
                if size > MAX_EXTRACT_BYTES {
                    return Err(format!(
                        "File '{}' exceeds 4 GiB per-file limit.",
                        name.to_string_lossy()
                    ));
                }
                total_bytes = total_bytes.saturating_add(size);
                if total_bytes > MAX_TOTAL_EXTRACT_BYTES {
                    return Err("Dropped mod folder exceeds 8 GiB installation limit.".into());
                }
                copy_file_cancellable(&src_child, &dst_child, MAX_EXTRACT_BYTES, cancel)?;
            }
        }
    }
    Ok(())
}

/// Classifies a single file or directory path (`.scs`, `.zip`, nested `.zip` bundle,
/// `.7z`, `.rar`, or unpacked SCS mod folder) into an installable `DownloadCandidate`.
pub fn classify_download_path(
    path: &Path,
    existing_mods: &HashMap<String, ModInfo>,
) -> Result<DownloadCandidate, String> {
    classify_download_path_cancellable(path, existing_mods, None, false)
}

pub(crate) fn classify_download_path_cancellable(
    path: &Path,
    existing_mods: &HashMap<String, ModInfo>,
    cancel: Option<&AtomicBool>,
    passive_scan: bool,
) -> Result<DownloadCandidate, String> {
    check_cancelled(cancel)?;
    let meta =
        fs::symlink_metadata(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    if is_symlink_or_reparse_point(&meta) {
        return Err(format!(
            "Refused symlink or junction: {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .ok_or_else(|| format!("Invalid filename: {}", path.display()))?;
    if is_reserved_or_hidden_mod_name(&file_name) {
        return Err(format!(
            "Blocked hidden or reserved mod filename: {file_name}"
        ));
    }

    if meta.is_dir() {
        let size_bytes = inspect_mod_folder(path)?;
        let existing = if existing_mods.contains_key(&file_name) {
            vec![file_name.clone()]
        } else {
            Vec::new()
        };
        return Ok(DownloadCandidate {
            file_name,
            file_path: path.to_path_buf(),
            size_bytes,
            kind: DownloadKind::ModFolder,
            existing_package_ids: existing,
            file_identity: None,
        });
    }

    if !meta.is_file() {
        return Err(format!("Not a regular file or mod folder: {file_name}"));
    }

    let file_identity = match probe_file_identity(path) {
        DiskProbe::Present(id) => Some(id),
        _ => None,
    };
    let size_bytes = meta.len();
    let lower = file_name.to_lowercase();
    if lower.ends_with(".scs") {
        validate_scs_archive_file(path)?;
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let existing = if existing_mods.contains_key(&stem) {
            vec![stem]
        } else {
            Vec::new()
        };
        return Ok(DownloadCandidate {
            file_name,
            file_path: path.to_path_buf(),
            size_bytes,
            kind: DownloadKind::ScsMod,
            existing_package_ids: existing,
            file_identity,
        });
    }

    if lower.ends_with(".zip") {
        let file = File::open(path).map_err(|e| format!("Cannot open {file_name}: {e}"))?;
        let mut archive = ZipArchive::new(file)
            .map_err(|e| format!("{file_name} is not a valid ZIP archive: {e}"))?;
        if archive.len() > MAX_ARCHIVE_ENTRIES {
            return Err(format!(
                "ZIP archive '{file_name}' contains too many entries ({}; max {MAX_ARCHIVE_ENTRIES}).",
                archive.len()
            ));
        }
        let mut has_manifest = false;
        let mut has_scs_folder = false;
        let mut inner_scs = Vec::new();
        let mut inner_zip_indices: Vec<(String, usize, u64)> = Vec::new();
        for i in 0..archive.len() {
            if i % 512 == 0 {
                check_cancelled(cancel)?;
            }
            if let Ok(entry) = archive.by_index_raw(i) {
                let Ok(raw_name) = entry.name() else {
                    continue;
                };
                let ename = raw_name.replace('\\', "/");
                if ename.contains("..") {
                    continue;
                }
                let lower_e = ename.to_lowercase();
                if SCS_TOP_LEVEL_DIRS.iter().any(|p| lower_e.starts_with(p)) {
                    has_scs_folder = true;
                }
                if ename.ends_with('/') {
                    continue;
                }
                if ename.eq_ignore_ascii_case("manifest.sii") {
                    has_manifest = true;
                    break;
                }
                if lower_e.ends_with(".scs") {
                    inner_scs.push(ename);
                } else if lower_e.ends_with(".zip") {
                    inner_zip_indices.push((ename, i, entry.size()));
                }
            }
        }
        let mut inner_mods = inner_scs;
        if !has_manifest {
            let mut peeked_count: usize = 0;
            let mut peeked_total_bytes: u64 = 0;
            for (zname, zidx, zsize) in inner_zip_indices {
                check_cancelled(cancel)?;
                let under_caps = peeked_count < MAX_INNER_ZIP_PEEK_COUNT
                    && zsize <= MAX_INNER_ZIP_PEEK_BYTES
                    && peeked_total_bytes.saturating_add(zsize) <= MAX_INNER_ZIP_PEEK_TOTAL_BYTES;
                if under_caps {
                    peeked_count += 1;
                    let remaining_budget =
                        MAX_INNER_ZIP_PEEK_TOTAL_BYTES.saturating_sub(peeked_total_bytes);
                    let entry_cap = MAX_INNER_ZIP_PEEK_BYTES.min(remaining_budget);
                    if let Ok(mut zf) = archive.by_index(zidx) {
                        let mut buf = Vec::with_capacity((zsize as usize).min(256 * 1024));
                        let mut chunk = [0u8; 32 * 1024];
                        let mut exceeded = false;
                        loop {
                            check_cancelled(cancel)?;
                            match zf.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(n) => {
                                    if (buf.len() as u64).saturating_add(n as u64) > entry_cap {
                                        exceeded = true;
                                        break;
                                    }
                                    buf.extend_from_slice(&chunk[..n]);
                                }
                                Err(_) => {
                                    exceeded = true;
                                    break;
                                }
                            }
                        }
                        peeked_total_bytes = peeked_total_bytes.saturating_add(buf.len() as u64);
                        if !exceeded {
                            if let Ok(mut nested) = ZipArchive::new(io::Cursor::new(buf)) {
                                if is_mod_zip_archive(&mut nested) {
                                    inner_mods.push(zname);
                                }
                            }
                        }
                    }
                } else if !passive_scan {
                    // Explicit user drop/URL: defer over-cap nested .zip inspection to install time.
                    inner_mods.push(zname);
                }
            }
        }
        if has_manifest || (inner_mods.is_empty() && has_scs_folder) {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let existing = if existing_mods.contains_key(&stem) {
                vec![stem]
            } else {
                Vec::new()
            };
            return Ok(DownloadCandidate {
                file_name,
                file_path: path.to_path_buf(),
                size_bytes,
                kind: DownloadKind::ZipMod,
                existing_package_ids: existing,
                file_identity,
            });
        }
        if !inner_mods.is_empty() {
            let existing = inner_mods
                .iter()
                .filter_map(|p| {
                    Path::new(p)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                })
                .filter(|stem| existing_mods.contains_key(stem))
                .collect();
            return Ok(DownloadCandidate {
                file_name,
                file_path: path.to_path_buf(),
                size_bytes,
                kind: DownloadKind::ZipWithScs(inner_mods),
                existing_package_ids: existing,
                file_identity,
            });
        }
        return Err(format!(
            "'{file_name}' is not an ETS2/ATS mod archive (no manifest.sii, SCS folders, or .scs/.zip mod files found)."
        ));
    }

    if lower.ends_with(".7z") || lower.ends_with(".rar") {
        let stdout = run_archive_tool_bounded(
            &[std::ffi::OsStr::new("-tf"), path.as_os_str()],
            MAX_TAR_LISTING_BYTES,
            ARCHIVE_LIST_TIMEOUT,
            cancel,
        )?;
        let mut inner_scs = Vec::new();
        for (line_idx, line) in stdout.lines().enumerate() {
            if line_idx >= MAX_ARCHIVE_ENTRIES {
                return Err(format!(
                    "Archive '{file_name}' exceeds maximum entry count ({MAX_ARCHIVE_ENTRIES})."
                ));
            }
            let ename = normalize_tar_entry(line);
            if ename.is_empty()
                || ename.contains("..")
                || ename.contains(':')
                || ename.starts_with('/')
                || ename.ends_with('/')
                || has_glob_meta(&ename)
            {
                continue;
            }
            let lower_e = ename.to_lowercase();
            if lower_e.ends_with(".scs") || lower_e.ends_with(".zip") {
                inner_scs.push(ename);
            }
        }
        if inner_scs.is_empty() {
            return Err(format!(
                "Archive '{file_name}' does not contain any .scs or .zip mod files."
            ));
        }
        let existing = inner_scs
            .iter()
            .filter_map(|p| {
                Path::new(p)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .filter(|stem| existing_mods.contains_key(stem))
            .collect();
        return Ok(DownloadCandidate {
            file_name,
            file_path: path.to_path_buf(),
            size_bytes,
            kind: DownloadKind::ArchiveWithScs(inner_scs),
            existing_package_ids: existing,
            file_identity,
        });
    }

    Err(format!(
        "Unsupported file '{file_name}'. Drop .scs, .zip, .7z, .rar archives or unpacked mod folders."
    ))
}

#[cfg(test)]
pub fn scan_downloads_dir(
    dir: &Path,
    existing_mods: &HashMap<String, ModInfo>,
) -> Vec<DownloadCandidate> {
    scan_downloads_dir_cancellable(dir, existing_mods, None).unwrap_or_default()
}

pub(crate) fn scan_downloads_dir_cancellable(
    dir: &Path,
    existing_mods: &HashMap<String, ModInfo>,
    cancel: Option<&AtomicBool>,
) -> Option<Vec<DownloadCandidate>> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return None;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Some(Vec::new());
    };

    let mut files: Vec<(u64, PathBuf)> = Vec::new();
    for ent in entries.flatten() {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return None;
        }
        let path = ent.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if is_reserved_or_hidden_mod_name(name) {
            continue;
        }
        let lower = name.to_lowercase();
        if !lower.ends_with(".scs")
            && !lower.ends_with(".zip")
            && !lower.ends_with(".7z")
            && !lower.ends_with(".rar")
        {
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        files.push((mtime, path));
    }

    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.truncate(50);

    let mut out = Vec::new();
    for (_, path) in files {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return None;
        }
        if let Ok(cand) = classify_download_path_cancellable(&path, existing_mods, cancel, true) {
            out.push(cand);
        }
    }
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return None;
    }
    Some(out)
}

#[cfg(test)]
pub fn install_download_candidate(
    cand: &DownloadCandidate,
    local_mod_dir: &Path,
) -> Result<Vec<String>, String> {
    install_download_candidate_cancellable(cand, local_mod_dir, true, None, None)
}

pub fn install_download_candidate_cancellable(
    cand: &DownloadCandidate,
    local_mod_dir: &Path,
    allow_overwrite: bool,
    cancel: Option<&AtomicBool>,
    committing: Option<&AtomicBool>,
) -> Result<Vec<String>, String> {
    check_cancelled(cancel)?;
    revalidate_candidate_before_install(cand)?;
    fs::create_dir_all(local_mod_dir).map_err(|e| e.to_string())?;
    let local_canon = fs::canonicalize(local_mod_dir)
        .map_err(|e| format!("Cannot resolve local mod directory: {e}"))?;
    let stage_root = staging_root_for_local_mod_dir(&local_canon);
    let mut installed_stems = Vec::new();

    match &cand.kind {
        DownloadKind::ScsMod | DownloadKind::ZipMod => {
            if matches!(cand.kind, DownloadKind::ScsMod) {
                validate_scs_archive_file(&cand.file_path)?;
            } else if !is_mod_zip_file(&cand.file_path) {
                return Err(format!(
                    "'{}' is no longer a valid ETS2/ATS ZIP mod.",
                    cand.file_name
                ));
            }
            let src_canon = fs::canonicalize(&cand.file_path)
                .map_err(|e| format!("Cannot resolve source mod path: {e}"))?;
            let dest = local_canon.join(&cand.file_name);
            let same_dest = fs::canonicalize(&dest).is_ok_and(|d| d == src_canon);
            if same_dest {
                if let Some(stem) = dest.file_stem().and_then(|s| s.to_str()) {
                    installed_stems.push(stem.to_string());
                }
                return Ok(installed_stems);
            }

            let tmp = stage_root.join(format!(".hp_{}.{}.tmp", cand.file_name, Uuid::new_v4()));
            if let Err(e) = copy_file_cancellable(&cand.file_path, &tmp, MAX_EXTRACT_BYTES, cancel)
            {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }

            let commit_res = with_mod_dir_lock(&local_canon, |locked_dir| {
                check_cancelled(cancel)?;
                let locked_dest = locked_dir.join(&cand.file_name);
                if let Ok(m) = fs::symlink_metadata(&locked_dest) {
                    if is_symlink_or_reparse_point(&m) {
                        return Err(format!(
                            "Refused to overwrite symlink/junction destination '{}'.",
                            cand.file_name
                        ));
                    }
                    if !allow_overwrite {
                        return Err(format!("OVERWRITE_COLLISION:{}", cand.file_name));
                    }
                }
                let _commit_guard = CommitFlagGuard::enter(committing);
                commit_staged_files_in(&[(tmp.clone(), locked_dest)], Some(&stage_root))
            });
            if let Err(e) = commit_res {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
            if let Some(stem) = dest.file_stem().and_then(|s| s.to_str()) {
                installed_stems.push(stem.to_string());
            }
        }
        DownloadKind::ZipWithScs(entries) => {
            check_duplicate_destinations(entries)?;
            let file = File::open(&cand.file_path).map_err(|e| e.to_string())?;
            let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
            let norm_index = build_zip_normalized_index(&mut archive)?;
            let mut declared_total: u64 = 0;
            let mut entry_indices: Vec<(String, usize)> = Vec::with_capacity(entries.len());
            for entry_path in entries {
                check_cancelled(cancel)?;
                let norm = entry_path.replace('\\', "/");
                let idx = *norm_index
                    .get(&norm)
                    .ok_or_else(|| format!("Entry not found in ZIP archive: {norm}"))?;
                let zf = archive.by_index(idx).map_err(|e| e.to_string())?;
                if zf
                    .unix_mode()
                    .map(|m| (m & 0o170000) == 0o120000)
                    .unwrap_or(false)
                {
                    return Err(format!("Blocked symlink entry in ZIP: {entry_path}"));
                }
                if zf.size() > MAX_EXTRACT_BYTES {
                    return Err(format!(
                        "Archive entry {entry_path} exceeds 4 GiB extraction limit."
                    ));
                }
                declared_total = declared_total.saturating_add(zf.size());
                if declared_total > MAX_TOTAL_EXTRACT_BYTES {
                    return Err("ZIP aggregate extraction size exceeds 8 GiB limit.".into());
                }
                entry_indices.push((norm, idx));
            }
            let mut total_written: u64 = 0;
            let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
            for (entry_path, idx) in &entry_indices {
                check_cancelled(cancel).inspect_err(|_| rollback_staged(&staged, &[], &[]))?;
                let Some(base_name) = Path::new(entry_path).file_name().and_then(|s| s.to_str())
                else {
                    continue;
                };
                if base_name.is_empty()
                    || base_name.contains("..")
                    || base_name.contains(':')
                    || base_name.contains('\\')
                    || base_name.contains('/')
                {
                    continue;
                }
                let mut zf = archive.by_index(*idx).map_err(|e| {
                    rollback_staged(&staged, &[], &[]);
                    e.to_string()
                })?;
                let remaining = MAX_TOTAL_EXTRACT_BYTES.saturating_sub(total_written);
                let cap = MAX_EXTRACT_BYTES.min(remaining);
                let dest = local_canon.join(base_name);
                let tmp = stage_root.join(format!(".hp_{base_name}.{}.tmp", Uuid::new_v4()));
                let copy_res = (|| -> Result<u64, String> {
                    let mut out = File::create(&tmp).map_err(|e| e.to_string())?;
                    copy_reader_cancellable(&mut zf, &mut out, cap, cancel)
                })();
                match copy_res {
                    Ok(n) => {
                        let lower_b = base_name.to_ascii_lowercase();
                        if lower_b.ends_with(".zip") {
                            if !is_mod_zip_file(&tmp) {
                                let _ = fs::remove_file(&tmp);
                                continue;
                            }
                        } else if lower_b.ends_with(".scs") {
                            if let Err(e) = validate_scs_archive_file(&tmp) {
                                let _ = fs::remove_file(&tmp);
                                rollback_staged(&staged, &[], &[]);
                                return Err(e);
                            }
                        }
                        total_written = total_written.saturating_add(n);
                        staged.push((tmp, dest));
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        rollback_staged(&staged, &[], &[]);
                        return Err(e);
                    }
                }
            }
            if staged.is_empty() {
                return Err(format!(
                    "Archive '{}' contained no valid ETS2/ATS mod payloads.",
                    cand.file_name
                ));
            }

            let commit_res = with_mod_dir_lock(&local_canon, |_| {
                check_cancelled(cancel)?;
                let mut collisions = Vec::new();
                for (_, dest) in &staged {
                    if let Ok(m) = fs::symlink_metadata(dest) {
                        if is_symlink_or_reparse_point(&m) {
                            return Err(format!(
                                "Refused to overwrite symlink/junction destination '{}'.",
                                dest.file_name().unwrap_or_default().to_string_lossy()
                            ));
                        }
                        if !allow_overwrite {
                            collisions.push(
                                dest.file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned(),
                            );
                        }
                    }
                }
                if !collisions.is_empty() {
                    return Err(format!("OVERWRITE_COLLISION:{}", collisions.join(", ")));
                }
                let _commit_guard = CommitFlagGuard::enter(committing);
                commit_staged_files_in(&staged, Some(&stage_root))
            });
            if let Err(e) = commit_res {
                rollback_staged(&staged, &[], &[]);
                return Err(e);
            }
            for (_, dest) in staged {
                if let Some(stem) = dest.file_stem().and_then(|s| s.to_str()) {
                    installed_stems.push(stem.to_string());
                }
            }
        }
        DownloadKind::ArchiveWithScs(entries) => {
            check_duplicate_destinations(entries)?;
            if entries.iter().any(|e| has_glob_meta(e)) {
                return Err("Blocked archive entry containing glob metacharacters.".into());
            }
            check_cancelled(cancel)?;
            let stdout = run_archive_tool_bounded(
                &[std::ffi::OsStr::new("-tvf"), cand.file_path.as_os_str()],
                MAX_TAR_LISTING_BYTES,
                ARCHIVE_LIST_TIMEOUT,
                cancel,
            )?;
            let declared_bytes = validate_tar_entries_with_total(
                &stdout,
                entries,
                MAX_EXTRACT_BYTES,
                MAX_TOTAL_EXTRACT_BYTES,
            )?;
            let extract_timeout = extract_timeout_for_bytes(declared_bytes);

            let extract_dir = stage_root.join(format!(".hp_extract_{}", Uuid::new_v4()));
            fs::create_dir_all(&extract_dir).map_err(|e| e.to_string())?;
            let res = (|| -> Result<(), String> {
                check_cancelled(cancel)?;
                let mut extract_args: Vec<&std::ffi::OsStr> = vec![
                    std::ffi::OsStr::new("-xf"),
                    cand.file_path.as_os_str(),
                    std::ffi::OsStr::new("-C"),
                    extract_dir.as_os_str(),
                    std::ffi::OsStr::new("--"),
                ];
                for e in entries {
                    extract_args.push(std::ffi::OsStr::new(e));
                }
                let _ = run_archive_tool_bounded(
                    &extract_args,
                    MAX_TAR_LISTING_BYTES,
                    extract_timeout,
                    cancel,
                )?;
                check_cancelled(cancel)?;

                let expected_set: std::collections::HashSet<String> =
                    entries.iter().map(|e| normalize_tar_entry(e)).collect();
                for (found_rel, is_regular) in collect_extracted_paths(&extract_dir)? {
                    if !is_regular {
                        return Err(format!(
                            "Blocked non-regular file extracted from archive: {found_rel}"
                        ));
                    }
                    let norm_found = normalize_tar_entry(&found_rel);
                    if !expected_set.contains(&norm_found) {
                        return Err(format!(
                            "Blocked unexpected extra file extracted from archive: {found_rel}"
                        ));
                    }
                }
                let mut total_written: u64 = 0;
                let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
                for entry_path in entries {
                    check_cancelled(cancel).inspect_err(|_| rollback_staged(&staged, &[], &[]))?;
                    let norm_entry = normalize_tar_entry(entry_path);
                    let Some(base_name) =
                        Path::new(&norm_entry).file_name().and_then(|s| s.to_str())
                    else {
                        continue;
                    };
                    if base_name.is_empty()
                        || base_name.contains("..")
                        || base_name.contains(':')
                        || base_name.contains('\\')
                        || base_name.contains('/')
                    {
                        continue;
                    }
                    let extracted = norm_entry
                        .split('/')
                        .fold(extract_dir.clone(), |acc, part| acc.join(part));
                    let meta = fs::symlink_metadata(&extracted).map_err(|_| {
                        rollback_staged(&staged, &[], &[]);
                        format!("Expected archive entry was not extracted: {entry_path}")
                    })?;
                    if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
                        rollback_staged(&staged, &[], &[]);
                        return Err(format!("Blocked non-regular/symlink file: {base_name}"));
                    }
                    let lower_b = base_name.to_ascii_lowercase();
                    if lower_b.ends_with(".zip") && !is_mod_zip_file(&extracted) {
                        continue;
                    }
                    if lower_b.ends_with(".scs") {
                        if let Err(e) = validate_scs_archive_file(&extracted) {
                            rollback_staged(&staged, &[], &[]);
                            return Err(e);
                        }
                    }
                    let size = meta.len();
                    total_written = total_written.saturating_add(size);
                    if size > MAX_EXTRACT_BYTES || total_written > MAX_TOTAL_EXTRACT_BYTES {
                        rollback_staged(&staged, &[], &[]);
                        return Err(format!(
                            "Archive entry {base_name} exceeds extraction size limit."
                        ));
                    }
                    let dest = local_canon.join(base_name);
                    let tmp = stage_root.join(format!(".hp_{base_name}.{}.tmp", Uuid::new_v4()));
                    if let Err(e) =
                        copy_file_cancellable(&extracted, &tmp, MAX_EXTRACT_BYTES, cancel)
                    {
                        let _ = fs::remove_file(&tmp);
                        rollback_staged(&staged, &[], &[]);
                        return Err(e);
                    }
                    staged.push((tmp, dest));
                }
                if staged.is_empty() {
                    return Err(format!(
                        "Archive '{}' contained no valid ETS2/ATS mod payloads.",
                        cand.file_name
                    ));
                }
                let commit_res = with_mod_dir_lock(&local_canon, |_| {
                    check_cancelled(cancel)?;
                    let mut collisions = Vec::new();
                    for (_, dest) in &staged {
                        if let Ok(m) = fs::symlink_metadata(dest) {
                            if is_symlink_or_reparse_point(&m) {
                                return Err(format!(
                                    "Refused to overwrite symlink/junction destination '{}'.",
                                    dest.file_name().unwrap_or_default().to_string_lossy()
                                ));
                            }
                            if !allow_overwrite {
                                collisions.push(
                                    dest.file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .into_owned(),
                                );
                            }
                        }
                    }
                    if !collisions.is_empty() {
                        return Err(format!("OVERWRITE_COLLISION:{}", collisions.join(", ")));
                    }
                    let _commit_guard = CommitFlagGuard::enter(committing);
                    commit_staged_files_in(&staged, Some(&stage_root))
                });
                if let Err(e) = commit_res {
                    rollback_staged(&staged, &[], &[]);
                    return Err(e);
                }
                for (_, dest) in staged {
                    if let Some(stem) = dest.file_stem().and_then(|s| s.to_str()) {
                        installed_stems.push(stem.to_string());
                    }
                }
                Ok(())
            })();

            let _ = fs::remove_dir_all(&extract_dir);
            res?;
        }
        DownloadKind::ModFolder => {
            if cand.file_name.is_empty()
                || cand.file_name.contains("..")
                || cand.file_name.contains(':')
                || cand.file_name.contains('\\')
                || cand.file_name.contains('/')
                || is_reserved_or_hidden_mod_name(&cand.file_name)
            {
                return Err(format!(
                    "Unsafe or reserved mod folder name: {}",
                    cand.file_name
                ));
            }
            let src_canon = fs::canonicalize(&cand.file_path)
                .map_err(|e| format!("Cannot resolve dropped mod folder path: {e}"))?;
            if local_canon.starts_with(&src_canon) {
                return Err(
                    "Cannot install a parent folder that contains the destination mod directory."
                        .into(),
                );
            }
            let dest = local_canon.join(&cand.file_name);
            if let Ok(dest_meta) = fs::symlink_metadata(&dest) {
                if is_symlink_or_reparse_point(&dest_meta) {
                    return Err(format!(
                        "Refused to replace symlink or junction at '{}'.",
                        dest.display()
                    ));
                }
                let dest_canon = fs::canonicalize(&dest)
                    .map_err(|e| format!("Cannot resolve destination mod folder: {e}"))?;
                if src_canon == dest_canon {
                    installed_stems.push(cand.file_name.clone());
                    return Ok(installed_stems);
                }
                if src_canon.starts_with(&dest_canon) || dest_canon.starts_with(&src_canon) {
                    return Err(format!(
                        "Refused to install '{}' because the source folder overlaps with its destination inside the mod directory.",
                        cand.file_name
                    ));
                }
            }

            let tmp = stage_root.join(format!(".hp_dir_{}.{}.tmp", cand.file_name, Uuid::new_v4()));
            if let Err(e) = copy_mod_folder_recursive(&cand.file_path, &tmp, cancel) {
                let _ = fs::remove_dir_all(&tmp);
                return Err(e);
            }

            let commit_res = with_mod_dir_lock(&local_canon, |locked_dir| {
                check_cancelled(cancel)?;
                let locked_dest = locked_dir.join(&cand.file_name);
                if let Ok(dm) = fs::symlink_metadata(&locked_dest) {
                    if is_symlink_or_reparse_point(&dm) {
                        return Err(format!(
                            "Refused to replace symlink or junction at '{}'.",
                            locked_dest.display()
                        ));
                    }
                    let dest_canon = fs::canonicalize(&locked_dest)
                        .map_err(|e| format!("Cannot resolve destination mod folder: {e}"))?;
                    if src_canon.starts_with(&dest_canon) || dest_canon.starts_with(&src_canon) {
                        return Err(format!(
                            "Refused to install '{}' because source and destination overlap.",
                            cand.file_name
                        ));
                    }
                    if !allow_overwrite {
                        let non_empty = !dm.is_dir()
                            || fs::read_dir(&locked_dest)
                                .map(|mut it| it.next().is_some())
                                .unwrap_or(true);
                        if non_empty {
                            return Err(format!("OVERWRITE_COLLISION:{}", cand.file_name));
                        }
                    }
                }
                let _commit_guard = CommitFlagGuard::enter(committing);
                let backup = if locked_dest.exists() {
                    let bak = stage_root.join(format!(
                        ".hp_dir_{}.rollback.{}",
                        cand.file_name,
                        Uuid::new_v4()
                    ));
                    fs::rename(&locked_dest, &bak).map_err(|e| {
                        format!("Failed to stage backup for {}: {e}", locked_dest.display())
                    })?;
                    Some(bak)
                } else {
                    None
                };
                if let Err(e) = fs::rename(&tmp, &locked_dest) {
                    if let Some(bak) = backup {
                        let _ = fs::rename(bak, &locked_dest);
                    }
                    return Err(format!(
                        "Failed to install mod folder {}: {e}",
                        locked_dest.display()
                    ));
                }
                if let Some(bak) = backup {
                    let _ = fs::remove_dir_all(bak);
                }
                Ok(())
            });
            if let Err(e) = commit_res {
                let _ = fs::remove_dir_all(&tmp);
                return Err(e);
            }
            installed_stems.push(cand.file_name.clone());
        }
    }

    Ok(installed_stems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn make_valid_zip_scs_bytes(label: &str) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            zw.start_file("manifest.sii", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                format!("SiiNunit\n{{\nmod_package : .m {{\n display_name: \"{label}\"\n}}\n}}\n")
                    .as_bytes(),
            )
            .unwrap();
            zw.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn detects_scs_zipmod_zipwithscs_and_ignores_unrelated_zips() {
        let dl_dir = tempfile::tempdir().unwrap();
        let mod_dir = tempfile::tempdir().unwrap();

        // 1. Direct .scs (valid ZIP-based .scs container)
        fs::write(
            dl_dir.path().join("cool_truck.scs"),
            make_valid_zip_scs_bytes("Cool Truck"),
        )
        .unwrap();

        // 2. ZipMod (manifest.sii at root)
        {
            let f = File::create(dl_dir.path().join("hud_mod.zip")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("manifest.sii", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"SiiNunit {}").unwrap();
            zw.finish().unwrap();
        }

        // 3. ZipWithScs (wrapper archive)
        {
            let f = File::create(dl_dir.path().join("promods_bundle.zip")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("nested/promods-def-v270.scs", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&make_valid_zip_scs_bytes("ProMods Def"))
                .unwrap();
            zw.finish().unwrap();
        }

        // 4. Unrelated zip
        {
            let f = File::create(dl_dir.path().join("random_docs.zip")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("readme.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"hello").unwrap();
            zw.finish().unwrap();
        }

        let cands = scan_downloads_dir(dl_dir.path(), &HashMap::new());
        assert_eq!(cands.len(), 3);
        assert!(cands
            .iter()
            .any(|c| c.file_name == "cool_truck.scs" && c.kind == DownloadKind::ScsMod));
        assert!(cands
            .iter()
            .any(|c| c.file_name == "hud_mod.zip" && c.kind == DownloadKind::ZipMod));
        let bundle = cands
            .iter()
            .find(|c| c.file_name == "promods_bundle.zip")
            .unwrap();
        assert_eq!(
            bundle.kind,
            DownloadKind::ZipWithScs(vec!["nested/promods-def-v270.scs".into()])
        );

        let installed = install_download_candidate(bundle, mod_dir.path()).unwrap();
        assert_eq!(installed, vec!["promods-def-v270".to_string()]);
        assert!(mod_dir.path().join("promods-def-v270.scs").is_file());
    }

    #[test]
    fn tar_verbose_listing_rejects_symlinks_and_oversized_aggregates() {
        let valid = "-rw-r--r--  0 0      0        12345 Dec 23 12:00 nested/mod.scs\n";
        let parsed = parse_tar_verbose_listing(valid, 100_000, 100_000).unwrap();
        assert_eq!(parsed, vec![("nested/mod.scs".to_string(), 12345)]);

        let symlink = "lrwxrwxrwx  0 0      0            0 Dec 23 12:00 bad.scs -> /etc/passwd\n";
        assert!(parse_tar_verbose_listing(symlink, 100_000, 100_000).is_err());

        let too_big = "-rw-r--r--  0 0      0          600 Dec 23 12:00 a.scs\n-rw-r--r--  0 0      0          600 Dec 23 12:00 b.scs\n";
        assert!(parse_tar_verbose_listing(too_big, 1000, 1000).is_err());

        let spaced = "-rw-r--r--  0 0      0        12345 Dec 23 12:00 My Cool Mod v2.scs\n";
        assert!(
            validate_tar_entries(spaced, &["My Cool Mod v2.scs".into()], 100_000, 100_000).is_ok()
        );
        assert!(validate_tar_entries(spaced, &["Missing.scs".into()], 100_000, 100_000).is_err());
    }

    #[test]
    fn commit_staged_files_rolls_back_on_partial_failure() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("mod1.scs");
        fs::write(&existing, b"original_v1").unwrap();
        let tmp1 = dir.path().join("mod1.scs.tmp");
        fs::write(&tmp1, b"updated_v2").unwrap();
        let missing_tmp2 = dir.path().join("does_not_exist.tmp");
        let dest2 = dir.path().join("mod2.scs");

        let res = commit_staged_files(&[(tmp1, existing.clone()), (missing_tmp2, dest2)]);
        assert!(res.is_err());
        assert_eq!(fs::read(&existing).unwrap(), b"original_v1");
    }

    #[test]
    fn rejects_zip_with_duplicate_destination_filenames_and_preserves_existing() {
        let dl_dir = tempfile::tempdir().unwrap();
        let mod_dir = tempfile::tempdir().unwrap();
        let existing = mod_dir.path().join("map.scs");
        fs::write(&existing, b"keep_me").unwrap();

        let zip_path = dl_dir.path().join("dup.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("a/map.scs", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"first").unwrap();
            zw.start_file("b/map.scs", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"second").unwrap();
            zw.finish().unwrap();
        }

        let cands = scan_downloads_dir(dl_dir.path(), &HashMap::new());
        assert_eq!(cands.len(), 1);
        let res = install_download_candidate(&cands[0], mod_dir.path());
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(err.contains("a/map.scs") && err.contains("b/map.scs"));
        assert_eq!(fs::read(&existing).unwrap(), b"keep_me");
    }

    #[test]
    fn extracts_windows_backslash_zip_and_detects_manifestless_scs_zip() {
        let dl_dir = tempfile::tempdir().unwrap();
        let mod_dir = tempfile::tempdir().unwrap();

        // 1. Windows-created ZIP with backslash path
        let win_zip = dl_dir.path().join("win_bundle.zip");
        {
            let f = File::create(&win_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file(r"subdir\win_mod.scs", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&make_valid_zip_scs_bytes("Win Mod")).unwrap();
            zw.finish().unwrap();
        }

        // 2. ZIP mod without manifest.sii but with top-level def/ folder
        let nomf_zip = dl_dir.path().join("def_only_mod.zip");
        {
            let f = File::create(&nomf_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("def/game_data.sii", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"SiiNunit {}").unwrap();
            zw.finish().unwrap();
        }

        let cands = scan_downloads_dir(dl_dir.path(), &HashMap::new());
        let win = cands
            .iter()
            .find(|c| c.file_name == "win_bundle.zip")
            .unwrap();
        let installed = install_download_candidate(win, mod_dir.path()).unwrap();
        assert_eq!(installed, vec!["win_mod".to_string()]);
        assert!(mod_dir.path().join("win_mod.scs").is_file());

        let nomf = cands
            .iter()
            .find(|c| c.file_name == "def_only_mod.zip")
            .unwrap();
        assert_eq!(nomf.kind, DownloadKind::ZipMod);
    }

    #[test]
    fn tar_validation_handles_localized_dates_and_blocks_globs() {
        let german = "-rw-r--r--  0 0      0        12345 23 Dez 12:00 nested/de_mod.scs\n";
        let parsed = parse_tar_verbose_listing(german, 100_000, 100_000).unwrap();
        assert_eq!(parsed, vec![("nested/de_mod.scs".to_string(), 12345)]);

        let german_dot = "-rw-r--r--  0 0      0        12345 24. Dez 12:00 ./nested/de_dot.zip\n";
        let parsed_dot = parse_tar_verbose_listing(german_dot, 100_000, 100_000).unwrap();
        assert_eq!(parsed_dot, vec![("nested/de_dot.zip".to_string(), 12345)]);
        assert!(validate_tar_entries(
            german_dot,
            &["./nested/de_dot.zip".into()],
            100_000,
            100_000
        )
        .is_ok());

        let localized_mdy = "-rw-r--r--  0 0      0        54321 Dez 23 2026 nested/de2_mod.scs\n";
        let parsed2 = parse_tar_verbose_listing(localized_mdy, 100_000, 100_000).unwrap();
        assert_eq!(parsed2, vec![("nested/de2_mod.scs".to_string(), 54321)]);

        let dmy = "-rw-r--r--  0 0      0         9999 23.12.2026 12:00 nested/dmy_mod.scs\n";
        let parsed3 = parse_tar_verbose_listing(dmy, 100_000, 100_000).unwrap();
        assert_eq!(parsed3, vec![("nested/dmy_mod.scs".to_string(), 9999)]);

        let glob_line = "-rw-r--r--  0 0      0          100 Dec 23 12:00 wild*.scs\n";
        assert!(validate_tar_entries(glob_line, &["wild*.scs".into()], 100_000, 100_000).is_err());
    }

    #[test]
    fn classifies_and_installs_unpacked_mod_folder_and_rejects_invalid_and_self_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let src_root = tmp.path().join("src");
        let mod_dir = tmp.path().join("mods");
        fs::create_dir_all(&src_root).unwrap();
        fs::create_dir_all(&mod_dir).unwrap();

        // 1. Valid unpacked mod folder
        let unpacked = src_root.join("my_unpacked_mod");
        fs::create_dir_all(unpacked.join("def")).unwrap();
        fs::write(
            unpacked.join("manifest.sii"),
            "SiiNunit\n{\nmod_package : .m {\n display_name: \"Unpacked Folder Mod\"\n}\n}\n",
        )
        .unwrap();
        fs::write(unpacked.join("def/test.sii"), "SiiNunit {}").unwrap();

        let cand = classify_download_path(&unpacked, &HashMap::new()).unwrap();
        assert_eq!(cand.kind, DownloadKind::ModFolder);
        let stems = install_download_candidate(&cand, &mod_dir).unwrap();
        assert_eq!(stems, vec!["my_unpacked_mod".to_string()]);
        assert!(mod_dir.join("my_unpacked_mod/manifest.sii").is_file());
        assert!(mod_dir.join("my_unpacked_mod/def/test.sii").is_file());

        // 2. Self-copy when already inside mod_dir must succeed without deleting the folder
        let already_cand =
            classify_download_path(&mod_dir.join("my_unpacked_mod"), &HashMap::new()).unwrap();
        let stems_same = install_download_candidate(&already_cand, &mod_dir).unwrap();
        assert_eq!(stems_same, vec!["my_unpacked_mod".to_string()]);
        assert!(mod_dir.join("my_unpacked_mod/manifest.sii").is_file());

        // 3. Invalid folder (no manifest.sii and no SCS dirs) must be rejected
        let random_dir = src_root.join("not_a_mod");
        fs::create_dir_all(&random_dir).unwrap();
        fs::write(random_dir.join("notes.txt"), "hello").unwrap();
        assert!(classify_download_path(&random_dir, &HashMap::new()).is_err());

        // 4. Unsupported file extension must be rejected with clear error
        let txt_file = src_root.join("readme.txt");
        fs::write(&txt_file, "hello").unwrap();
        let err = classify_download_path(&txt_file, &HashMap::new()).unwrap_err();
        assert!(err.contains("Unsupported file"));

        // 5. Parent directory containing local_mod_dir must be rejected
        let parent_mod = tmp.path().join("nested_parent");
        let child_mod_dir = parent_mod.join("mod");
        fs::create_dir_all(&child_mod_dir).unwrap();
        fs::write(parent_mod.join("manifest.sii"), "SiiNunit {}").unwrap();
        let parent_cand = classify_download_path(&parent_mod, &HashMap::new()).unwrap();
        let err_parent = install_download_candidate(&parent_cand, &child_mod_dir).unwrap_err();
        assert!(err_parent.contains("parent folder"));

        // 6. P1-04: Dropped folder nested INSIDE its own destination (`mod/Truck/Truck` -> `mod/Truck`)
        // MUST be rejected while preserving both `mod/Truck/original-assets` and `mod/Truck/Truck`!
        let outer_truck = mod_dir.join("Truck");
        let outer_assets = outer_truck.join("original-assets");
        let inner_truck = outer_truck.join("Truck");
        fs::create_dir_all(&outer_assets).unwrap();
        fs::write(outer_assets.join("keep.txt"), "precious").unwrap();
        fs::create_dir_all(inner_truck.join("def")).unwrap();
        fs::write(inner_truck.join("manifest.sii"), "SiiNunit {}").unwrap();
        let nested_cand = classify_download_path(&inner_truck, &HashMap::new()).unwrap();
        let err_nested = install_download_candidate(&nested_cand, &mod_dir).unwrap_err();
        assert!(err_nested.contains("overlaps"));
        assert_eq!(
            fs::read_to_string(outer_assets.join("keep.txt")).unwrap(),
            "precious"
        );
        assert!(inner_truck.join("manifest.sii").is_file());

        // 7. P1-05: Non-archive plain text named `bogus.scs` MUST be rejected
        let bogus_scs = src_root.join("bogus.scs");
        fs::write(&bogus_scs, b"plain text not an archive").unwrap();
        assert!(classify_download_path(&bogus_scs, &HashMap::new()).is_err());

        // 8. P2-04: Modifying a scanned candidate on disk before install MUST fail revalidation
        let mut_scs = src_root.join("mutable.scs");
        fs::write(&mut_scs, make_valid_zip_scs_bytes("V1")).unwrap();
        let scanned_cand = classify_download_path(&mut_scs, &HashMap::new()).unwrap();
        fs::write(&mut_scs, make_valid_zip_scs_bytes("V2 much longer payload")).unwrap();
        let err_stale = install_download_candidate(&scanned_cand, &mod_dir).unwrap_err();
        assert!(err_stale.contains("changed on disk"));

        // 9. P3-04: Wrapper ZIP containing a nested mod ZIP extracts the inner mod ZIP
        let inner_mod_zip = make_valid_zip_scs_bytes("Nested Zip Mod");
        let wrapper_zip = src_root.join("wrapper_with_zip.zip");
        {
            let f = File::create(&wrapper_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("mods/nested_mod.zip", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&inner_mod_zip).unwrap();
            zw.finish().unwrap();
        }
        let wrap_cand = classify_download_path(&wrapper_zip, &HashMap::new()).unwrap();
        let wrap_stems = install_download_candidate(&wrap_cand, &mod_dir).unwrap();
        assert_eq!(wrap_stems, vec!["nested_mod".to_string()]);
        assert!(mod_dir.join("nested_mod.zip").is_file());

        // 10. Non-mod nested ZIP inside a wrapper ZIP must NOT be classified as a mod
        let non_mod_inner = {
            let mut c = std::io::Cursor::new(Vec::new());
            let mut zw = zip::ZipWriter::new(&mut c);
            zw.start_file("notes.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"not a mod").unwrap();
            zw.finish().unwrap();
            c.into_inner()
        };
        let junk_wrap = src_root.join("junk_nested.zip");
        {
            let f = File::create(&junk_wrap).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("nested/notes.zip", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&non_mod_inner).unwrap();
            zw.finish().unwrap();
        }
        assert!(classify_download_path(&junk_wrap, &HashMap::new()).is_err());

        // 11. P1-04: Installing a folder over an existing non-empty folder with allow_overwrite=false
        // returns OVERWRITE_COLLISION and leaves existing folder untouched
        let existing_folder = mod_dir.join("existing_skin");
        fs::create_dir_all(&existing_folder).unwrap();
        fs::write(existing_folder.join("custom_file.txt"), "keep_original").unwrap();
        let incoming_folder = src_root.join("existing_skin");
        fs::create_dir_all(&incoming_folder).unwrap();
        fs::write(incoming_folder.join("manifest.sii"), "SiiNunit {}").unwrap();
        let inc_cand = classify_download_path(&incoming_folder, &HashMap::new()).unwrap();
        let err_ov = install_download_candidate_cancellable(&inc_cand, &mod_dir, false, None, None)
            .unwrap_err();
        assert!(err_ov.starts_with("OVERWRITE_COLLISION:"));
        assert_eq!(
            fs::read_to_string(existing_folder.join("custom_file.txt")).unwrap(),
            "keep_original"
        );

        // 12. N-6: Hidden/reserved filenames (.hp_*, *.rollback.*, leading dot) are rejected
        for bad in [".hp_hidden.scs", "foo.rollback.123.scs", ".dotmod.scs"] {
            let p = src_root.join(bad);
            fs::write(&p, make_valid_zip_scs_bytes("Bad")).unwrap();
            assert!(
                classify_download_path(&p, &HashMap::new()).is_err(),
                "reserved filename {bad} must be rejected"
            );
        }

        // 13. N-1: Cancelled scan_downloads_dir_cancellable exits immediately returning None
        let cancel_scan = AtomicBool::new(true);
        assert!(
            scan_downloads_dir_cancellable(&src_root, &HashMap::new(), Some(&cancel_scan))
                .is_none()
        );

        // 14. N-5: Orphan staging cleanup removes stale .hp_* entries while preserving fresh/unrelated files
        let staging_dir = tmp.path().join(".haulpack_staging");
        fs::create_dir_all(&staging_dir).unwrap();
        let stale_file = staging_dir.join(".hp_stale_part.tmp");
        let keep_unrelated = staging_dir.join("user_note.txt");
        fs::write(&stale_file, b"leftover").unwrap();
        fs::write(&keep_unrelated, b"keep").unwrap();
        cleanup_orphan_mod_staging_with_age(&mod_dir, Duration::from_secs(0));
        assert!(!stale_file.exists());
        assert!(keep_unrelated.is_file());
    }
}
