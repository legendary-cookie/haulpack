use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::types::{CrashLogEntry, CrashLogReport, ModInfo, SuspectMod};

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

    if !log_exists {
        return CrashLogReport {
            log_exists,
            crash_file_exists,
            ..Default::default()
        };
    }

    let content = read_tail_utf8(&log_path, 512 * 1024);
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

        let matched_pkg = match_line_to_mod(line, mods_by_id);
        if let Some(ref pkg_id) = matched_pkg {
            let counts = suspect_counts.entry(pkg_id.clone()).or_insert((0, 0));
            if level == "ERROR" {
                counts.0 += 1;
            } else {
                counts.1 += 1;
            }
        }

        entries.push(CrashLogEntry {
            line_number: idx + 1,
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
    }
}

fn read_tail_utf8(path: &Path, max_bytes: u64) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let Ok(meta) = fs::metadata(path) else {
        return String::new();
    };
    if meta.len() > max_bytes {
        let _ = file.seek(SeekFrom::End(-(max_bytes as i64)));
    }
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

fn match_line_to_mod(line: &str, mods_by_id: &HashMap<String, ModInfo>) -> Option<String> {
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

    for (pkg_id, m) in mods_by_id {
        if !pkg_id.starts_with("mod_workshop_package.") && line.contains(pkg_id) {
            return Some(m.package_id.clone());
        }
    }

    None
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
                archive_type: ArchiveType::Directory,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
                content_fingerprint: None,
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
                archive_type: ArchiveType::Zip,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
                content_fingerprint: None,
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
}
