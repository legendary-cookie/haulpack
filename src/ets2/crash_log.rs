use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::ets2::mod_sources::is_symlink_or_reparse_point;
use crate::types::{
    ClearCrashLogMode, ClearCrashLogResult, CrashFileSummary, CrashLogEntry, CrashLogReport,
    ModInfo, SuspectMod,
};

/// Safely removes `game.crash.txt` (and `game.log.txt` when `AllLogs` is selected) inside
/// `docs_dir`, refusing symlinks/junctions and non-regular files. Collects per-file errors
/// instead of short-circuiting so callers can always refresh UI state after partial success.
pub fn clear_crash_logs(
    docs_dir: &Path,
    mode: ClearCrashLogMode,
) -> Result<ClearCrashLogResult, String> {
    let docs_canon = fs::canonicalize(docs_dir)
        .map_err(|e| format!("Cannot resolve game documents directory: {e}"))?;
    if !docs_canon.is_dir() {
        return Err("Game documents directory is not a valid folder.".into());
    }

    let remove_one = |file_name: &str| -> Result<bool, String> {
        let target = docs_canon.join(file_name);
        let meta = match fs::symlink_metadata(&target) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("Cannot inspect {file_name}: {e}")),
        };
        if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
            return Err(format!(
                "Refused to remove {file_name} because it is a symlink or non-regular file."
            ));
        }
        fs::remove_file(&target).map_err(|e| {
            format!("Failed removing {file_name} (make sure the game is closed): {e}")
        })?;
        Ok(true)
    };

    let mut errors = Vec::new();
    let removed_crash = match remove_one("game.crash.txt") {
        Ok(removed) => removed,
        Err(e) => {
            errors.push(e);
            false
        }
    };
    let removed_log = match mode {
        ClearCrashLogMode::CrashFileOnly => false,
        ClearCrashLogMode::AllLogs => match remove_one("game.log.txt") {
            Ok(removed) => removed,
            Err(e) => {
                errors.push(e);
                false
            }
        },
    };

    Ok(ClearCrashLogResult {
        removed_log,
        removed_crash,
        errors,
    })
}

pub fn analyze_crash_log(
    docs_dir: Option<&Path>,
    mods_by_id: &HashMap<String, ModInfo>,
) -> CrashLogReport {
    let Some(docs) = docs_dir else {
        return CrashLogReport::default();
    };

    let log_path = docs.join("game.log.txt");
    let crash_path = docs.join("game.crash.txt");
    let log_exists = log_path.is_file();
    let crash_file_exists = crash_path.is_file();
    let crash_summary = if crash_file_exists {
        parse_crash_file(&crash_path, mods_by_id)
    } else {
        None
    };

    if !log_exists {
        return CrashLogReport {
            log_exists,
            crash_file_exists,
            crash_summary,
            ..Default::default()
        };
    }

    let (base_line_number, content) = read_tail_utf8_with_offset(&log_path, 512 * 1024);
    let local_index = build_local_id_index(mods_by_id);
    let mut entries = Vec::new();
    let mut error_count = 0usize;
    let mut warning_count = 0usize;
    let mut suspect_counts: HashMap<String, (usize, usize)> = HashMap::new();

    for (idx, line) in content.lines().enumerate() {
        let level = if line.contains("<ERROR>") {
            error_count += 1;
            "ERROR"
        } else if line.contains("<WARNING>") {
            warning_count += 1;
            "WARNING"
        } else {
            continue;
        };

        let lower_line = line.to_lowercase();
        let matched_pkg = match_line_to_mod_indexed(line, &lower_line, mods_by_id, &local_index);
        if let Some(ref pkg_id) = matched_pkg {
            let counts = suspect_counts.entry(pkg_id.clone()).or_insert((0, 0));
            if level == "ERROR" {
                counts.0 += 1;
            } else {
                counts.1 += 1;
            }
        }

        entries.push(CrashLogEntry {
            line_number: base_line_number + idx + 1,
            level: level.to_string(),
            text: line.to_string(),
            matched_package_id: matched_pkg,
        });
    }

    if entries.len() > 250 {
        let keep_from = entries.len() - 250;
        entries.drain(0..keep_from);
    }

    let mut suspects: Vec<SuspectMod> = suspect_counts
        .into_iter()
        .map(|(pkg_id, (err_c, warn_c))| {
            let display_name = mods_by_id
                .get(&pkg_id)
                .map(|m| m.display_name.clone())
                .unwrap_or_else(|| pkg_id.clone());
            SuspectMod {
                package_id: pkg_id,
                display_name,
                error_count: err_c,
                warning_count: warn_c,
            }
        })
        .collect();

    suspects.sort_by(|a, b| {
        (b.error_count, b.warning_count)
            .cmp(&(a.error_count, a.warning_count))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });

    CrashLogReport {
        log_exists,
        crash_file_exists,
        error_count,
        warning_count,
        suspects,
        entries,
        crash_summary,
    }
}

fn read_tail_utf8_with_offset(path: &Path, max_bytes: u64) -> (usize, String) {
    let Ok(mut file) = File::open(path) else {
        return (0, String::new());
    };
    let Ok(meta) = fs::metadata(path) else {
        return (0, String::new());
    };
    let len = meta.len();
    let mut base_line = 0usize;
    if len > max_bytes {
        let start_off = len - max_bytes;
        // Only count preceding newlines on logs <= 4 MiB so giant 500 MB logs never stall the UI
        if len <= 4 * 1024 * 1024 {
            let mut remaining = start_off;
            let mut chunk = [0u8; 65_536];
            while remaining > 0 {
                let to_read = (remaining as usize).min(chunk.len());
                let Ok(n) = file.read(&mut chunk[..to_read]) else {
                    break;
                };
                if n == 0 {
                    break;
                }
                base_line += chunk[..n].iter().filter(|&&b| b == b'\n').count();
                remaining -= n as u64;
            }
        }
        let _ = file.seek(SeekFrom::Start(start_off));
    }
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    if len > max_bytes {
        if let Some(nl_pos) = buf.iter().position(|&b| b == b'\n') {
            buf.drain(0..=nl_pos);
            base_line += 1;
        } else {
            buf.clear();
        }
    }
    (base_line, String::from_utf8_lossy(&buf).into_owned())
}

pub fn parse_crash_file(
    path: &Path,
    mods_by_id: &HashMap<String, ModInfo>,
) -> Option<CrashFileSummary> {
    let (_, tail) = read_tail_utf8_with_offset(path, 128 * 1024);
    let trimmed = tail.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Isolate the most recent crash entry
    let block = if let Some(idx) = trimmed.rfind("Crash log created on:") {
        &trimmed[idx..]
    } else if let Some(idx) = trimmed.rfind("-----------------------------------------") {
        trimmed[idx..].trim_start_matches('-').trim()
    } else {
        trimmed
    };

    let local_index = build_local_id_index(mods_by_id);
    let mut timestamp = None;
    let mut exception_code = None;
    let mut exception_address = None;
    let mut fault_module = None;
    let mut mod_refs = Vec::new();

    for line in block.lines() {
        let t = line.trim();
        if timestamp.is_none() {
            if let Some(rest) = t.strip_prefix("Crash log created on:") {
                let ts = rest.trim();
                if !ts.is_empty() {
                    timestamp = Some(ts.to_string());
                }
            }
        }
        if exception_code.is_none() {
            if let Some(rest) = t.strip_prefix("Exception code:") {
                let code = rest.trim();
                if !code.is_empty() {
                    exception_code = Some(code.to_string());
                }
            }
        }
        if exception_address.is_none() {
            if let Some(rest) = t
                .strip_prefix("Crash address:")
                .or_else(|| t.strip_prefix("Exception address:"))
            {
                let addr = rest.trim();
                if !addr.is_empty() {
                    exception_address = Some(addr.to_string());
                }
            } else if let Some(idx) = t.find("Fault address:") {
                let addr = t[idx + "Fault address:".len()..].trim();
                if !addr.is_empty() {
                    exception_address = Some(addr.to_string());
                }
            }
        }
        if fault_module.is_none() {
            if let Some(rest) = t
                .strip_prefix("Fault address:")
                .or_else(|| t.strip_prefix("Crash address:"))
                .or_else(|| t.strip_prefix("Exception address:"))
            {
                if let Some(tok) = rest.split_whitespace().rev().find(|w| {
                    let lw = w.to_lowercase();
                    lw.ends_with(".exe") || lw.ends_with(".dll")
                }) {
                    fault_module = Some(tok.to_string());
                }
            }
        }
        if fault_module.is_none() {
            if let Some(rest) = t
                .strip_prefix("Fault module:")
                .or_else(|| t.strip_prefix("Exception module:"))
            {
                let m = rest.trim();
                if !m.is_empty() {
                    fault_module = Some(m.to_string());
                }
            } else if t.starts_with("0000") && (t.contains(".exe") || t.contains(".dll")) {
                if let Some(tok) = t.split_whitespace().find(|w| {
                    let lw = w.to_lowercase();
                    lw.ends_with(".exe") || lw.ends_with(".dll")
                }) {
                    fault_module = Some(tok.to_string());
                }
            }
        }
        let lower_t = t.to_lowercase();
        if let Some(pkg) = match_line_to_mod_indexed(t, &lower_t, mods_by_id, &local_index) {
            if !mod_refs.contains(&pkg) {
                mod_refs.push(pkg);
            }
        }
    }

    let excerpt: String = block.lines().take(20).collect::<Vec<_>>().join("\n");
    Some(CrashFileSummary {
        timestamp,
        exception_code,
        exception_address,
        fault_module,
        mod_references: mod_refs,
        excerpt,
    })
}

fn is_pkg_boundary_char(c: char) -> bool {
    matches!(
        c,
        '/' | '\\' | ' ' | '\t' | '\'' | '"' | '(' | ')' | '[' | ']' | ':' | ',' | ';'
    )
}

const VANILLA_SEGMENT_BLOCKLIST: &[&str] = &[
    "truck", "sound", "volvo", "scania", "man", "daf", "iveco", "renault", "mercedes", "interior",
    "exterior", "lights", "weather", "traffic", "trailer", "cargo", "wheel", "cabin", "chassis",
    "engine", "paint", "model", "material", "prefab", "vehicle", "def", "unit", "base", "map",
    "city", "company",
];

fn has_delimited_pkg_match(lower_line: &str, lower_pkg: &str) -> bool {
    if lower_pkg.is_empty() {
        return false;
    }
    let is_blocklisted = VANILLA_SEGMENT_BLOCKLIST.contains(&lower_pkg);
    let mut search_from = 0;

    while let Some(rel) = lower_line[search_from..].find(lower_pkg) {
        let start = search_from + rel;
        let end = start + lower_pkg.len();
        let before_slice = &lower_line[..start];
        let before = before_slice.chars().next_back();
        let after_slice = &lower_line[end..];
        let after = after_slice.chars().next();

        // Explicit mount/archive context always matches regardless of length or blocklist
        let has_archive_ext = after_slice.starts_with(".scs") || after_slice.starts_with(".zip");
        let left_ok = before.map(is_pkg_boundary_char).unwrap_or(true);
        let right_ok = after.map(is_pkg_boundary_char).unwrap_or(true) || has_archive_ext;
        let has_explicit_mount = (left_ok && has_archive_ext)
            || before_slice.ends_with("[/mod/")
            || before_slice.ends_with("[zipfs] ")
            || before_slice.ends_with("[hashfs] ")
            || before_slice.ends_with("mounted package '")
            || (before == Some('\'') && after == Some('\''));

        if has_explicit_mount {
            return true;
        }
        if lower_pkg.len() >= 8 && !is_blocklisted && left_ok && right_ok {
            return true;
        }
        search_from = end;
    }
    false
}

fn build_local_id_index(mods_by_id: &HashMap<String, ModInfo>) -> Vec<(String, String)> {
    let mut local_ids: Vec<(String, String)> = mods_by_id
        .keys()
        .filter(|id| !id.starts_with("mod_workshop_package.") && !id.is_empty())
        .map(|id| (id.clone(), id.to_lowercase()))
        .collect();
    local_ids.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
    local_ids
}

fn match_line_to_mod_indexed(
    line: &str,
    lower_line: &str,
    mods_by_id: &HashMap<String, ModInfo>,
    local_index: &[(String, String)],
) -> Option<String> {
    if let Some(after) = line.split("mod_workshop_package.").nth(1) {
        let hex: String = after.chars().take(16).collect();
        if hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let pkg = format!("mod_workshop_package.{}", hex.to_uppercase());
            if mods_by_id.contains_key(&pkg) {
                return Some(pkg);
            }
        }
    }

    for marker in ["workshop/content/227300/", "workshop/content/270880/"] {
        if let Some(after) = line.split(marker).nth(1) {
            let id_str: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(id_num) = id_str.parse::<u64>() {
                let pkg = format!("mod_workshop_package.{id_num:016X}");
                if mods_by_id.contains_key(&pkg) {
                    return Some(pkg);
                }
            }
        }
    }

    for (pkg_id, lower_pkg) in local_index {
        if has_delimited_pkg_match(lower_line, lower_pkg) {
            return Some(pkg_id.clone());
        }
    }

    None
}

#[cfg(test)]
fn match_line_to_mod(line: &str, mods_by_id: &HashMap<String, ModInfo>) -> Option<String> {
    let lower = line.to_lowercase();
    let idx = build_local_id_index(mods_by_id);
    match_line_to_mod_indexed(line, &lower, mods_by_id, &idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ArchiveType, ModSource};

    #[test]
    fn attributes_errors_and_warnings_to_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let log_txt = "\
00:00:01.000 : <WARNING> [mods] No valid categories defined for mod_workshop_package.000000003F423FAF. Setting defaults.\n\
00:00:02.000 : <ERROR> [fs] Failed to open file '/def/bad.sii' in mod_workshop_package.000000003F423FAF\n\
00:00:03.000 : <ERROR> [unit] File '/def/truck.sii' from my_local_mod has syntax error\n";
        fs::write(tmp.path().join("game.log.txt"), log_txt).unwrap();

        let mut mods = HashMap::new();
        mods.insert(
            "mod_workshop_package.000000003F423FAF".into(),
            ModInfo {
                package_id: "mod_workshop_package.000000003F423FAF".into(),
                display_name: "Test WS Mod".into(),
                author: "A".into(),
                version: "1.0".into(),
                categories: vec![],
                compatible_versions: vec![],
                description: String::new(),
                source: ModSource::Workshop,
                workshop_id: Some("1061306287".into()),
                workshop_url: None,
                file_path: "/ws".into(),
                has_icon: false,
                icon_rel_path: None,
                archive_type: ArchiveType::Directory,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
                content_fingerprint: None,
                dlc_dependencies: vec![],
            },
        );
        mods.insert(
            "my_local_mod".into(),
            ModInfo {
                package_id: "my_local_mod".into(),
                display_name: "My Local Mod".into(),
                author: "B".into(),
                version: "1.0".into(),
                categories: vec![],
                compatible_versions: vec![],
                description: String::new(),
                source: ModSource::Local,
                workshop_id: None,
                workshop_url: None,
                file_path: "/local".into(),
                has_icon: false,
                icon_rel_path: None,
                archive_type: ArchiveType::Zip,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
                content_fingerprint: None,
                dlc_dependencies: vec![],
            },
        );

        let report = analyze_crash_log(Some(tmp.path()), &mods);
        assert!(report.log_exists);
        assert_eq!(report.error_count, 2);
        assert_eq!(report.warning_count, 1);
        assert_eq!(report.suspects.len(), 2);
        assert_eq!(report.suspects[0].display_name, "Test WS Mod");
        assert_eq!(report.suspects[0].error_count, 1);
        assert_eq!(report.suspects[0].warning_count, 1);
    }

    #[test]
    fn parses_game_crash_txt_and_avoids_false_short_id_matches() {
        let tmp = tempfile::tempdir().unwrap();
        let crash_txt = "\
-----------------------------------------\n\
Crash log created on: Mon Dec 21 10:00:00 2026\n\
Exception code: C0000005 ACCESS_VIOLATION\n\
-----------------------------------------\n\
Crash log created on: Thu Dec 24 14:22:01 2026\n\
Exception code: C0000005 ACCESS_VIOLATION\n\
Crash address: 00007FF7A1234567\n\
Fault module: eurotrucks2.exe\n\
Loaded mod_workshop_package.000000003F423FAF\n";
        fs::write(tmp.path().join("game.crash.txt"), crash_txt).unwrap();

        let mut mods = HashMap::new();
        mods.insert(
            "map".into(),
            ModInfo {
                package_id: "map".into(),
                display_name: "Tiny Map".into(),
                author: "A".into(),
                version: "1.0".into(),
                categories: vec![],
                compatible_versions: vec![],
                description: String::new(),
                source: ModSource::Local,
                workshop_id: None,
                workshop_url: None,
                file_path: "/map".into(),
                has_icon: false,
                icon_rel_path: None,
                archive_type: ArchiveType::Zip,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
                content_fingerprint: None,
                dlc_dependencies: vec![],
            },
        );
        mods.insert(
            "mod_workshop_package.000000003F423FAF".into(),
            ModInfo {
                package_id: "mod_workshop_package.000000003F423FAF".into(),
                display_name: "WS Crash Mod".into(),
                author: "A".into(),
                version: "1.0".into(),
                categories: vec![],
                compatible_versions: vec![],
                description: String::new(),
                source: ModSource::Workshop,
                workshop_id: Some("1061306287".into()),
                workshop_url: None,
                file_path: "/ws".into(),
                has_icon: false,
                icon_rel_path: None,
                archive_type: ArchiveType::Directory,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
                content_fingerprint: None,
                dlc_dependencies: vec![],
            },
        );

        let report = analyze_crash_log(Some(tmp.path()), &mods);
        assert!(report.crash_file_exists);
        let summary = report
            .crash_summary
            .expect("crash_summary should be parsed");
        assert_eq!(
            summary.timestamp.as_deref(),
            Some("Thu Dec 24 14:22:01 2026")
        );
        assert_eq!(
            summary.exception_code.as_deref(),
            Some("C0000005 ACCESS_VIOLATION")
        );
        assert_eq!(
            summary.exception_address.as_deref(),
            Some("00007FF7A1234567")
        );
        assert_eq!(summary.fault_module.as_deref(), Some("eurotrucks2.exe"));
        assert_eq!(
            summary.mod_references,
            vec!["mod_workshop_package.000000003F423FAF".to_string()]
        );

        // Short ID "map" must NOT match arbitrary words like "mapping" or "bitmap"
        assert_eq!(
            match_line_to_mod("<ERROR> Failed to load bitmap texture", &mods),
            None
        );
        assert_eq!(
            match_line_to_mod("<ERROR> Failed in map.scs", &mods),
            Some("map".to_string())
        );
        // Empty package ID must immediately return false without looping
        assert!(!has_delimited_pkg_match("<error> anything", ""));
    }

    #[test]
    fn computes_real_line_numbers_beyond_512kib() {
        let tmp = tempfile::tempdir().unwrap();
        let pad_line = "00:00:00.000 : info line for padding purpose 1234567890\n";
        let pad_count = 11_000usize; // > 512 KiB
        let mut content = pad_line.repeat(pad_count);
        content.push_str("00:10:00.000 : <ERROR> Tail error here\n");
        fs::write(tmp.path().join("game.log.txt"), content).unwrap();

        let report = analyze_crash_log(Some(tmp.path()), &HashMap::new());
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].line_number, pad_count + 1);
    }

    #[test]
    fn avoids_blaming_vanilla_segment_mods_and_parses_fault_address_module() {
        let mut mods = HashMap::new();
        for id in ["volvo", "sound"] {
            mods.insert(
                id.into(),
                ModInfo {
                    package_id: id.into(),
                    display_name: id.into(),
                    author: "A".into(),
                    version: "1.0".into(),
                    categories: vec![],
                    compatible_versions: vec![],
                    description: String::new(),
                    source: ModSource::Local,
                    workshop_id: None,
                    workshop_url: None,
                    file_path: format!("/{id}.scs"),
                    has_icon: false,
                    icon_rel_path: None,
                    archive_type: ArchiveType::Zip,
                    size_bytes: 1,
                    modified_at: String::new(),
                    local_mtime_secs: 0,
                    mp_optional: None,
                    workshop_updated_at: None,
                    content_fingerprint: None,
                    dlc_dependencies: vec![],
                },
            );
        }
        assert_eq!(
            match_line_to_mod(
                "<ERROR> Failed to open '/def/vehicle/truck/volvo.fh16/sound/interior.sii'",
                &mods
            ),
            None
        );
        assert_eq!(
            match_line_to_mod("<ERROR> Failed in sound.scs", &mods),
            Some("sound".into())
        );

        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("game.crash.txt"),
            "Crash log created on: Thu Dec 24 14:22:01 2026\nException code: C0000005\nFault address: 00007FF7A1234567 0001:00012345 C:\\Games\\ETS2\\bin\\win_x64\\eurotrucks2.exe\n",
        )
        .unwrap();
        let summary = parse_crash_file(&tmp.path().join("game.crash.txt"), &mods).unwrap();
        assert_eq!(
            summary.fault_module.as_deref(),
            Some("C:\\Games\\ETS2\\bin\\win_x64\\eurotrucks2.exe")
        );
    }

    #[test]
    fn clear_crash_logs_supports_crash_only_and_all_logs_safely() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        fs::create_dir_all(&docs).unwrap();
        let crash_path = docs.join("game.crash.txt");
        let log_path = docs.join("game.log.txt");
        fs::write(&crash_path, "Crash log created on: Fri\n").unwrap();
        fs::write(&log_path, "00:00:01.000 : <ERROR> bad mod\n").unwrap();

        // 1. CrashFileOnly removes game.crash.txt while preserving game.log.txt
        let res1 = clear_crash_logs(&docs, ClearCrashLogMode::CrashFileOnly).unwrap();
        assert!(res1.removed_crash);
        assert!(!res1.removed_log);
        assert!(!crash_path.exists());
        assert!(log_path.is_file());

        // 2. Re-create crash file and test AllLogs clears both cleanly
        fs::write(&crash_path, "Crash log created on: Sat\n").unwrap();
        let res2 = clear_crash_logs(&docs, ClearCrashLogMode::AllLogs).unwrap();
        assert!(res2.removed_crash);
        assert!(res2.removed_log);
        assert!(!crash_path.exists());
        assert!(!log_path.exists());

        // 3. Clearing when already empty succeeds cleanly as no-op
        let res3 = clear_crash_logs(&docs, ClearCrashLogMode::AllLogs).unwrap();
        assert!(!res3.removed_crash);
        assert!(!res3.removed_log);
        assert!(res3.errors.is_empty());

        // 4. Partial failure (regular crash file + non-regular directory at game.log.txt)
        // removes the valid file and reports the failed one instead of hiding partial progress.
        fs::write(&crash_path, "Crash log created on: Sun\n").unwrap();
        fs::create_dir_all(&log_path).unwrap();
        let res4 = clear_crash_logs(&docs, ClearCrashLogMode::AllLogs).unwrap();
        assert!(res4.removed_crash);
        assert!(!res4.removed_log);
        assert_eq!(res4.errors.len(), 1);
        assert!(!crash_path.exists());
        assert!(log_path.is_dir());
    }
}
