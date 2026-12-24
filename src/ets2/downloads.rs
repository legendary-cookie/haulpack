use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use uuid::Uuid;
use zip::ZipArchive;

use crate::ets2::discovery::hidden_command;
use crate::types::ModInfo;

const MAX_EXTRACT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_TOTAL_EXTRACT_BYTES: u64 = 8 * 1024 * 1024 * 1024;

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

fn is_mod_zip_file(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let Ok(mut archive) = ZipArchive::new(file) else {
        return false;
    };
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

fn has_glob_meta(path: &str) -> bool {
    path.contains('*') || path.contains('?') || path.contains('[') || path.contains(']')
}

const SCS_TOP_LEVEL_DIRS: &[&str] = &["def/", "vehicle/", "map/", "material/", "sound/", "ui/"];

fn find_zip_entry_index_normalized(
    archive: &mut ZipArchive<File>,
    norm_name: &str,
) -> Result<usize, String> {
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(i) {
            if let Ok(raw_name) = entry.name() {
                if raw_name.replace('\\', "/") == norm_name {
                    return Ok(i);
                }
            }
        }
    }
    Err(format!("Entry not found in ZIP archive: {norm_name}"))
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

pub fn validate_tar_entries(
    stdout: &str,
    requested_entries: &[String],
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<(), String> {
    let validated = parse_tar_verbose_listing(stdout, max_file_bytes, max_total_bytes)?;
    let valid_set: HashMap<String, u64> = validated.into_iter().collect();
    for req in requested_entries {
        let norm = normalize_tar_entry(req);
        if has_glob_meta(&norm) {
            return Err(format!(
                "Blocked archive entry containing glob metacharacters: {norm}"
            ));
        }
        if !valid_set.contains_key(&norm) {
            return Err(format!(
                "Archive preflight could not validate requested entry: {norm}"
            ));
        }
    }
    Ok(())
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
        {
            return Err(format!("Unsafe archive entry filename: {entry_path}"));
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

pub fn commit_staged_files(staged: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut committed: Vec<PathBuf> = Vec::new();

    for (tmp, dest) in staged {
        if dest.exists() {
            let bak = dest.with_extension(format!("rollback.{}", Uuid::new_v4()));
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
}

#[derive(Debug, Clone)]
pub struct DownloadCandidate {
    pub file_name: String,
    pub file_path: PathBuf,
    pub size_bytes: u64,
    pub kind: DownloadKind,
    pub existing_package_ids: Vec<String>,
}

pub fn scan_downloads_dir(
    dir: &Path,
    existing_mods: &HashMap<String, ModInfo>,
) -> Vec<DownloadCandidate> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut files: Vec<(u64, PathBuf, String, u64)> = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        let lower = name.to_lowercase();
        if !lower.ends_with(".scs")
            && !lower.ends_with(".zip")
            && !lower.ends_with(".7z")
            && !lower.ends_with(".rar")
        {
            continue;
        }
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        files.push((mtime, path, name, meta.len()));
    }

    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.truncate(50);

    let mut candidates = Vec::new();
    for (_, path, file_name, size_bytes) in files {
        let lower = file_name.to_lowercase();
        if lower.ends_with(".scs") {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let existing = if existing_mods.contains_key(&stem) {
                vec![stem]
            } else {
                Vec::new()
            };
            candidates.push(DownloadCandidate {
                file_name,
                file_path: path,
                size_bytes,
                kind: DownloadKind::ScsMod,
                existing_package_ids: existing,
            });
        } else if lower.ends_with(".zip") {
            let Ok(file) = File::open(&path) else {
                continue;
            };
            let Ok(mut archive) = ZipArchive::new(file) else {
                continue;
            };
            let mut has_manifest = false;
            let mut has_scs_folder = false;
            let mut inner_scs = Vec::new();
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
                    if ename.ends_with('/') {
                        continue;
                    }
                    if ename.eq_ignore_ascii_case("manifest.sii") {
                        has_manifest = true;
                        break;
                    }
                    if lower_e.ends_with(".scs") {
                        inner_scs.push(ename);
                    }
                }
            }
            if has_manifest || (inner_scs.is_empty() && has_scs_folder) {
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let existing = if existing_mods.contains_key(&stem) {
                    vec![stem]
                } else {
                    Vec::new()
                };
                candidates.push(DownloadCandidate {
                    file_name,
                    file_path: path,
                    size_bytes,
                    kind: DownloadKind::ZipMod,
                    existing_package_ids: existing,
                });
            } else if !inner_scs.is_empty() {
                let existing = inner_scs
                    .iter()
                    .filter_map(|p| {
                        Path::new(p)
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                    })
                    .filter(|stem| existing_mods.contains_key(stem))
                    .collect();
                candidates.push(DownloadCandidate {
                    file_name,
                    file_path: path,
                    size_bytes,
                    kind: DownloadKind::ZipWithScs(inner_scs),
                    existing_package_ids: existing,
                });
            }
        } else if lower.ends_with(".7z") || lower.ends_with(".rar") {
            if let Ok(out) = hidden_command("tar")
                .env("LC_ALL", "C")
                .env("LANG", "C")
                .arg("-tf")
                .arg(&path)
                .output()
            {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let mut inner_scs = Vec::new();
                    for line in stdout.lines() {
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
                    if !inner_scs.is_empty() {
                        let existing = inner_scs
                            .iter()
                            .filter_map(|p| {
                                Path::new(p)
                                    .file_stem()
                                    .map(|s| s.to_string_lossy().into_owned())
                            })
                            .filter(|stem| existing_mods.contains_key(stem))
                            .collect();
                        candidates.push(DownloadCandidate {
                            file_name,
                            file_path: path,
                            size_bytes,
                            kind: DownloadKind::ArchiveWithScs(inner_scs),
                            existing_package_ids: existing,
                        });
                    }
                }
            }
        }
    }

    candidates
}

pub fn install_download_candidate(
    cand: &DownloadCandidate,
    local_mod_dir: &Path,
) -> Result<Vec<String>, String> {
    fs::create_dir_all(local_mod_dir).map_err(|e| e.to_string())?;
    let mut installed_stems = Vec::new();

    match &cand.kind {
        DownloadKind::ScsMod | DownloadKind::ZipMod => {
            let dest = local_mod_dir.join(&cand.file_name);
            let tmp = local_mod_dir.join(format!("{}.{}.tmp", cand.file_name, Uuid::new_v4()));
            fs::copy(&cand.file_path, &tmp).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                e.to_string()
            })?;
            commit_staged_files(&[(tmp, dest.clone())])?;
            if let Some(stem) = dest.file_stem().and_then(|s| s.to_str()) {
                installed_stems.push(stem.to_string());
            }
        }
        DownloadKind::ZipWithScs(entries) => {
            check_duplicate_destinations(entries)?;
            let file = File::open(&cand.file_path).map_err(|e| e.to_string())?;
            let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
            let mut declared_total: u64 = 0;
            let mut entry_indices: Vec<(String, usize)> = Vec::with_capacity(entries.len());
            for entry_path in entries {
                let norm = entry_path.replace('\\', "/");
                let idx = find_zip_entry_index_normalized(&mut archive, &norm)?;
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
                let dest = local_mod_dir.join(base_name);
                let tmp = local_mod_dir.join(format!("{base_name}.{}.tmp", Uuid::new_v4()));
                let copy_res = (|| -> Result<u64, String> {
                    let mut out = File::create(&tmp).map_err(|e| e.to_string())?;
                    let mut limited = (&mut zf).take(cap + 1);
                    io::copy(&mut limited, &mut out).map_err(|e| e.to_string())
                })();
                match copy_res {
                    Ok(n) if n <= cap => {
                        total_written = total_written.saturating_add(n);
                        staged.push((tmp, dest));
                    }
                    Ok(_) => {
                        let _ = fs::remove_file(&tmp);
                        rollback_staged(&staged, &[], &[]);
                        return Err(format!(
                            "Archive entry {base_name} exceeds extraction size limit."
                        ));
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        rollback_staged(&staged, &[], &[]);
                        return Err(e);
                    }
                }
            }
            commit_staged_files(&staged)?;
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
            let list_out = hidden_command("tar")
                .env("LC_ALL", "C")
                .env("LANG", "C")
                .arg("-tvf")
                .arg(&cand.file_path)
                .output()
                .map_err(|e| format!("Failed to inspect archive with tar.exe: {e}"))?;
            if !list_out.status.success() {
                let err = String::from_utf8_lossy(&list_out.stderr);
                return Err(format!("Failed to inspect archive: {}", err.trim()));
            }
            let stdout = String::from_utf8_lossy(&list_out.stdout);
            validate_tar_entries(&stdout, entries, MAX_EXTRACT_BYTES, MAX_TOTAL_EXTRACT_BYTES)?;

            let extract_dir = local_mod_dir.join(format!(".hp_extract_{}", Uuid::new_v4()));
            fs::create_dir_all(&extract_dir).map_err(|e| e.to_string())?;
            let out = hidden_command("tar")
                .env("LC_ALL", "C")
                .env("LANG", "C")
                .arg("-xf")
                .arg(&cand.file_path)
                .arg("-C")
                .arg(&extract_dir)
                .arg("--")
                .args(entries)
                .output();

            let res = (|| -> Result<(), String> {
                let out = out.map_err(|e| format!("Failed to run tar.exe: {e}"))?;
                if !out.status.success() {
                    let err = String::from_utf8_lossy(&out.stderr);
                    return Err(format!("Failed to extract archive: {}", err.trim()));
                }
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
                    let extracted = extract_dir.join(norm_entry.replace('/', "\\"));
                    let meta = fs::symlink_metadata(&extracted).map_err(|_| {
                        rollback_staged(&staged, &[], &[]);
                        format!("Expected archive entry was not extracted: {entry_path}")
                    })?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        rollback_staged(&staged, &[], &[]);
                        return Err(format!("Blocked non-regular/symlink file: {base_name}"));
                    }
                    if base_name.to_lowercase().ends_with(".zip") && !is_mod_zip_file(&extracted) {
                        // Skip non-mod helper .zip files bundled inside .7z/.rar archives
                        continue;
                    }
                    let size = meta.len();
                    total_written = total_written.saturating_add(size);
                    if size > MAX_EXTRACT_BYTES || total_written > MAX_TOTAL_EXTRACT_BYTES {
                        rollback_staged(&staged, &[], &[]);
                        return Err(format!(
                            "Archive entry {base_name} exceeds extraction size limit."
                        ));
                    }
                    let dest = local_mod_dir.join(base_name);
                    let tmp = local_mod_dir.join(format!("{base_name}.{}.tmp", Uuid::new_v4()));
                    if let Err(e) = fs::copy(&extracted, &tmp) {
                        let _ = fs::remove_file(&tmp);
                        rollback_staged(&staged, &[], &[]);
                        return Err(e.to_string());
                    }
                    staged.push((tmp, dest));
                }
                commit_staged_files(&staged)?;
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
    }

    Ok(installed_stems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn detects_scs_zipmod_zipwithscs_and_ignores_unrelated_zips() {
        let dl_dir = tempfile::tempdir().unwrap();
        let mod_dir = tempfile::tempdir().unwrap();

        // 1. Direct .scs
        fs::write(dl_dir.path().join("cool_truck.scs"), b"SCS#dummy").unwrap();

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
            zw.write_all(b"SCS#def").unwrap();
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
            zw.write_all(b"SCS#win").unwrap();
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
}
