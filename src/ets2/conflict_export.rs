use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;

#[cfg(windows)]
use crate::ets2::engine::shell_execute_open;
use crate::ets2::engine::{write_bytes_atomic, Engine};
use crate::ets2::hashfs::{is_symlink_or_reparse_meta, HashFsArchive};
use crate::ets2::mod_scanner::{
    parse_permissive_zip_central_dir, read_permissive_zip_entry, safe_resolve_under,
};

pub const MOD_TEXT_PREVIEW_LIMIT: usize = 512 * 1024;
pub const MOD_EXTERNAL_DIFF_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ModFileTextRead {
    pub text: String,
    pub bytes_read: usize,
    pub total_bytes: Option<u64>,
    pub truncated: bool,
    pub byte_limit: usize,
    pub raw_sha256: String,
    pub has_invalid_utf8: bool,
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn read_mod_file_bytes_with_meta(
    engine: &Engine,
    package_id: &str,
    internal_path: &str,
    max_bytes: usize,
) -> Result<(Vec<u8>, Option<u64>, bool), String> {
    let mod_info = engine
        .mods_by_id
        .get(package_id)
        .ok_or_else(|| "Mod not found in scanned library.".to_string())?;
    let cleaned = internal_path.replace('\\', "/");
    let cleaned = cleaned.trim_start_matches('/');
    if cleaned.is_empty() || cleaned.contains("..") {
        return Err("Invalid internal file path.".into());
    }
    let read_cap = max_bytes.saturating_add(1);
    let (mut bytes, total_bytes) = match mod_info.archive_type {
        crate::types::ArchiveType::Directory => {
            let abs = safe_resolve_under(Path::new(&mod_info.file_path), cleaned)
                .ok_or_else(|| "Path escapes mod directory.".to_string())?;
            let f = File::open(&abs).map_err(|e| e.to_string())?;
            let total = f.metadata().ok().map(|m| m.len());
            let mut buf = Vec::new();
            f.take(read_cap as u64)
                .read_to_end(&mut buf)
                .map_err(|e| e.to_string())?;
            (buf, total)
        }
        crate::types::ArchiveType::Zip => {
            let file = File::open(&mod_info.file_path).map_err(|e| e.to_string())?;
            match zip::ZipArchive::new(file) {
                Ok(mut archive) => {
                    let mut found_idx = None;
                    for i in 0..archive.len() {
                        if let Ok(entry) = archive.by_index_raw(i) {
                            if let Ok(n) = entry.name() {
                                if n.replace('\\', "/").eq_ignore_ascii_case(cleaned) {
                                    found_idx = Some(i);
                                    break;
                                }
                            }
                        }
                    }
                    let idx =
                        found_idx.ok_or_else(|| format!("File not found in ZIP: {cleaned}"))?;
                    let entry = archive.by_index(idx).map_err(|e| e.to_string())?;
                    let total = Some(entry.size());
                    let mut buf = Vec::new();
                    entry
                        .take(read_cap as u64)
                        .read_to_end(&mut buf)
                        .map_err(|e| e.to_string())?;
                    (buf, total)
                }
                Err(zip_err) => {
                    let mut fallback =
                        File::open(&mod_info.file_path).map_err(|e| e.to_string())?;
                    let entries = parse_permissive_zip_central_dir(&mut fallback)
                        .ok_or_else(|| zip_err.to_string())?;
                    let entry = entries
                        .iter()
                        .find(|e| e.name.eq_ignore_ascii_case(cleaned))
                        .ok_or_else(|| format!("File not found in ZIP: {cleaned}"))?;
                    let total = (entry.uncomp_size > 0).then_some(entry.uncomp_size);
                    let buf = read_permissive_zip_entry(&mut fallback, entry, read_cap)
                        .ok_or_else(|| format!("Failed reading locked ZIP entry: {cleaned}"))?;
                    (buf, total)
                }
            }
        }
        crate::types::ArchiveType::Hashfs => {
            let mut arc = HashFsArchive::open(Path::new(&mod_info.file_path))?;
            let total = arc.entry_uncompressed_size(cleaned);
            let buf = arc
                .read_file_bytes(cleaned, read_cap)
                .ok_or_else(|| format!("File not found or unreadable in HashFS: {cleaned}"))?;
            (buf, total)
        }
    };
    let truncated =
        bytes.len() > max_bytes || total_bytes.map(|t| t > max_bytes as u64).unwrap_or(false);
    if bytes.len() > max_bytes {
        bytes.truncate(max_bytes);
    }
    Ok((bytes, total_bytes, truncated))
}

pub fn read_mod_file_text_info(
    engine: &Engine,
    package_id: &str,
    internal_path: &str,
) -> Result<ModFileTextRead, String> {
    let (bytes, total_bytes, truncated) =
        read_mod_file_bytes_with_meta(engine, package_id, internal_path, MOD_TEXT_PREVIEW_LIMIT)?;
    let bytes_read = bytes.len();
    let raw_sha256 = sha256_hex_bytes(&bytes);
    let has_invalid_utf8 = std::str::from_utf8(&bytes).is_err();
    Ok(ModFileTextRead {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        bytes_read,
        total_bytes,
        truncated,
        byte_limit: MOD_TEXT_PREVIEW_LIMIT,
        raw_sha256,
        has_invalid_utf8,
    })
}

pub fn export_full_conflict_comparison(
    engine: &Engine,
    winner_package_id: &str,
    overridden_package_id: &str,
    internal_path: &str,
) -> Result<(PathBuf, PathBuf, bool), String> {
    let (w_bytes, w_total, w_trunc) = read_mod_file_bytes_with_meta(
        engine,
        winner_package_id,
        internal_path,
        MOD_EXTERNAL_DIFF_LIMIT,
    )?;
    let (o_bytes, o_total, o_trunc) = read_mod_file_bytes_with_meta(
        engine,
        overridden_package_id,
        internal_path,
        MOD_EXTERNAL_DIFF_LIMIT,
    )?;

    let winner_name = engine
        .mods_by_id
        .get(winner_package_id)
        .map(|m| m.display_name.clone())
        .unwrap_or_else(|| winner_package_id.to_string());
    let overridden_name = engine
        .mods_by_id
        .get(overridden_package_id)
        .map(|m| m.display_name.clone())
        .unwrap_or_else(|| overridden_package_id.to_string());

    let base_name: String = Path::new(internal_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("conflict.txt")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let base_name = if base_name.is_empty() || base_name == "." || base_name == ".." {
        "conflict.txt".to_string()
    } else {
        base_name
    };

    let exports_root = engine.store.data_dir.join("diff_exports");
    if let Ok(meta) = fs::symlink_metadata(&exports_root) {
        if is_symlink_or_reparse_meta(&meta) {
            return Err(
                "Refusing to write external diff into a symlinked diff_exports directory.".into(),
            );
        }
    }
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let short_id = &Uuid::new_v4().to_string()[..8];
    let export_dir = exports_root.join(format!("{stamp}_{short_id}"));
    fs::create_dir_all(&export_dir).map_err(|e| e.to_string())?;
    let canon_root = fs::canonicalize(&exports_root).map_err(|e| e.to_string())?;
    let canon_export = fs::canonicalize(&export_dir).map_err(|e| e.to_string())?;
    if !canon_export.starts_with(&canon_root) {
        return Err("Export path escaped diff_exports directory.".into());
    }

    let overridden_file = export_dir.join(format!("overridden_{base_name}"));
    let winner_file = export_dir.join(format!("winner_{base_name}"));
    write_bytes_atomic(&overridden_file, &o_bytes)?;
    write_bytes_atomic(&winner_file, &w_bytes)?;

    const MAX_REPORT_LINES_PER_SIDE: usize = 20_000;
    let o_text = String::from_utf8_lossy(&o_bytes);
    let w_text = String::from_utf8_lossy(&w_bytes);
    let o_lines: Vec<&str> = o_text.lines().take(MAX_REPORT_LINES_PER_SIDE + 1).collect();
    let w_lines: Vec<&str> = w_text.lines().take(MAX_REPORT_LINES_PER_SIDE + 1).collect();
    let report_lines_capped =
        o_lines.len() > MAX_REPORT_LINES_PER_SIDE || w_lines.len() > MAX_REPORT_LINES_PER_SIDE;
    let o_cmp = &o_lines[..o_lines.len().min(MAX_REPORT_LINES_PER_SIDE)];
    let w_cmp = &w_lines[..w_lines.len().min(MAX_REPORT_LINES_PER_SIDE)];

    let mut report = String::new();
    use std::fmt::Write as _;
    let _ = writeln!(report, "ALL TS Mod Manager Full Conflict Comparison");
    let _ = writeln!(report, "===========================================");
    let _ = writeln!(report, "Internal Path : {internal_path}");
    let _ = writeln!(
        report,
        "Overridden (-): {overridden_name} [{overridden_package_id}] ({} bytes{})",
        o_total.unwrap_or(o_bytes.len() as u64),
        if o_trunc {
            ", TRUNCATED at 32 MiB cap"
        } else {
            ""
        }
    );
    let _ = writeln!(
        report,
        "Winner     (+): {winner_name} [{winner_package_id}] ({} bytes{})",
        w_total.unwrap_or(w_bytes.len() as u64),
        if w_trunc {
            ", TRUNCATED at 32 MiB cap"
        } else {
            ""
        }
    );
    let _ = writeln!(report, "Raw Overridden: {}", overridden_file.display());
    let _ = writeln!(report, "Raw Winner    : {}", winner_file.display());
    let _ = writeln!(report, "---------------------------------");

    let valid_utf8 = std::str::from_utf8(&o_bytes).is_ok() && std::str::from_utf8(&w_bytes).is_ok();
    if o_bytes == w_bytes && !o_trunc && !w_trunc {
        let _ = writeln!(report, "(Files are byte-for-byte identical.)");
    } else if !valid_utf8 && o_cmp == w_cmp && !report_lines_capped {
        let _ = writeln!(
            report,
            "(Lossy UTF-8 text matches, but raw binary / non-UTF-8 bytes differ — compare the raw exported files above in a hex or binary diff tool.)"
        );
    } else if o_cmp == w_cmp && !o_trunc && !w_trunc && !report_lines_capped && valid_utf8 {
        let _ = writeln!(
            report,
            "(Line contents match; files differ only in line endings (CRLF/LF) or trailing newline.)"
        );
    } else {
        if report_lines_capped {
            let _ = writeln!(
                report,
                "NOTE: Inline report summary capped at {MAX_REPORT_LINES_PER_SIDE} lines per side; compare the raw exported files above in your external diff tool for all lines."
            );
        }
        let max_len = o_cmp.len().max(w_cmp.len());
        let mut prefix = 0usize;
        while prefix < o_cmp.len() && prefix < w_cmp.len() && o_cmp[prefix] == w_cmp[prefix] {
            prefix += 1;
        }
        let mut suffix = 0usize;
        while suffix + prefix < o_cmp.len()
            && suffix + prefix < w_cmp.len()
            && o_cmp[o_cmp.len() - 1 - suffix] == w_cmp[w_cmp.len() - 1 - suffix]
        {
            suffix += 1;
        }
        let _ = writeln!(
            report,
            "Identical prefix lines: {prefix}, identical suffix lines: {suffix}, compared max lines: {max_len}"
        );
        let _ = writeln!(report);
        let ctx_start = prefix.saturating_sub(3);
        for (idx, line) in o_cmp.iter().enumerate().take(prefix).skip(ctx_start) {
            let _ = writeln!(report, " {:>6} |   {line}", idx + 1);
        }
        let mid_o_end = o_cmp.len() - suffix;
        let mid_w_end = w_cmp.len() - suffix;
        for (idx, line) in o_cmp.iter().enumerate().take(mid_o_end).skip(prefix) {
            let _ = writeln!(report, "-{:>6} | - {line}", idx + 1);
        }
        for (idx, line) in w_cmp.iter().enumerate().take(mid_w_end).skip(prefix) {
            let _ = writeln!(report, "+{:>6} | + {line}", idx + 1);
        }
        let tail_end = (mid_o_end + 3).min(o_cmp.len());
        for (idx, line) in o_cmp.iter().enumerate().take(tail_end).skip(mid_o_end) {
            let _ = writeln!(report, " {:>6} |   {line}", idx + 1);
        }
    }

    let diff_path = export_dir.join("full_comparison.diff.txt");
    write_bytes_atomic(&diff_path, report.as_bytes())?;
    Ok((diff_path, export_dir, w_trunc || o_trunc))
}

pub fn open_exported_diff_file(engine: &Engine, path: &Path) -> Result<(), String> {
    let exports_root = engine.store.data_dir.join("diff_exports");
    let canon_root = fs::canonicalize(&exports_root).map_err(|e| e.to_string())?;
    let canon_target = fs::canonicalize(path).map_err(|e| e.to_string())?;
    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return Err(
            "Refusing to open path outside ALL TS Mod Manager diff_exports directory.".into(),
        );
    }
    #[cfg(windows)]
    {
        let target_str = canon_target.to_string_lossy();
        let cleaned = target_str.strip_prefix(r"\\?\").unwrap_or(&target_str);
        shell_execute_open(cleaned)?;
    }
    #[cfg(target_os = "macos")]
    {
        let mut child = std::process::Command::new("open")
            .arg(&canon_target)
            .spawn()
            .map_err(|e| e.to_string())?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut child = std::process::Command::new("xdg-open")
            .arg(&canon_target)
            .spawn()
            .map_err(|e| e.to_string())?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    use crate::ets2::discovery::discover_ets2_paths;
    use crate::ets2::mod_scanner::scan_all_mods;
    use crate::store::PackStore;
    use crate::types::{AppSettings, GameId, GamePathOverrides};

    #[test]
    fn exact_512kib_boundary_and_lossy_non_utf8_raw_byte_difference_detected() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let mod_dir = docs.join("mod");
        let empty_ws = docs.join("ws");
        let mod_a = mod_dir.join("mod_a");
        let mod_b = mod_dir.join("mod_b");
        fs::create_dir_all(mod_a.join("def")).unwrap();
        fs::create_dir_all(mod_b.join("def")).unwrap();
        fs::create_dir_all(&empty_ws).unwrap();

        // Exact 512 KiB (not truncated) vs 512 KiB + 1 byte (truncated)
        fs::write(
            mod_a.join("def").join("exact.sii"),
            vec![b'x'; MOD_TEXT_PREVIEW_LIMIT],
        )
        .unwrap();
        fs::write(
            mod_b.join("def").join("exact.sii"),
            vec![b'x'; MOD_TEXT_PREVIEW_LIMIT + 1],
        )
        .unwrap();

        // Different invalid UTF-8 bytes that decode to the exact same lossy UTF-8 string ("\u{FFFD}")
        fs::write(mod_a.join("def").join("badutf8.sii"), [b'a', 0x80, b'\n']).unwrap();
        fs::write(mod_b.join("def").join("badutf8.sii"), [b'a', 0x81, b'\n']).unwrap();

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                steam_workshop_dir: Some(empty_ws.to_string_lossy().into_owned()),
            },
            ..Default::default()
        };
        store.save_settings(settings.clone()).unwrap();
        let paths = discover_ets2_paths(&settings);
        let mut scan_cache = HashMap::new();
        let (mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
        let mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
        let engine = Engine {
            store,
            paths,
            mods,
            mods_by_id,
            internal_paths_by_pkg,
            scan_cache,
            verified_identities: HashMap::new(),
            scan_warnings,
        };

        let exact = engine
            .read_mod_file_text_info("mod_a", "def/exact.sii")
            .unwrap();
        assert!(
            !exact.truncated,
            "Exact 512 KiB must not be marked truncated"
        );
        assert_eq!(exact.bytes_read, MOD_TEXT_PREVIEW_LIMIT);

        let plus_one = engine
            .read_mod_file_text_info("mod_b", "def/exact.sii")
            .unwrap();
        assert!(
            plus_one.truncated,
            "512 KiB + 1 byte must be marked truncated"
        );
        assert_eq!(plus_one.bytes_read, MOD_TEXT_PREVIEW_LIMIT);

        let bad_a = engine
            .read_mod_file_text_info("mod_a", "def/badutf8.sii")
            .unwrap();
        let bad_b = engine
            .read_mod_file_text_info("mod_b", "def/badutf8.sii")
            .unwrap();
        assert_eq!(bad_a.text, bad_b.text, "Lossy text collides on U+FFFD");
        assert!(bad_a.has_invalid_utf8 && bad_b.has_invalid_utf8);
        assert_ne!(
            bad_a.raw_sha256, bad_b.raw_sha256,
            "Raw SHA-256 must distinguish differing invalid UTF-8 bytes"
        );

        let (diff_path, _, _) = engine
            .export_full_conflict_comparison("mod_a", "mod_b", "def/badutf8.sii")
            .unwrap();
        let report = fs::read_to_string(&diff_path).unwrap();
        assert!(
            report.contains("non-UTF-8 bytes differ"),
            "External report must flag differing non-UTF-8 bytes, got:\n{report}"
        );
    }
}
