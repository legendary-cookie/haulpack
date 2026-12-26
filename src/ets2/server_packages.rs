use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};
use uuid::Uuid;
use zip::write::SimpleFileOptions;

use crate::ets2::hashfs::is_symlink_or_reparse_meta;
use crate::ets2::mod_scanner::workshop_id_to_package_id;
use crate::ets2::share_codec::{sanitize_single_line, MAX_CONVOY_SERVER_MODS};
use crate::ets2::sii_crypto::decrypt_sii_bytes_with_limit;
use crate::ets2::sii_parser::{brace_delta_outside_quotes, strip_line_comment, unquote};
use crate::types::{GameId, ModInfo, Modpack};

const MAX_SERVER_SII_BYTES: u64 = 4 * 1024 * 1024;
const MIN_SERVER_DAT_BYTES: u64 = 64;
const MAX_SERVER_DAT_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SERVER_DLC_COUNT: usize = 256;
const MAX_SERVER_UNIT_ID_LEN: usize = 128;
const MAX_SERVER_PACKAGE_NAME_LEN: usize = 512;
const MAX_SERVER_TOTAL_MOD_BYTES: usize = 64 * 1024;
const MAX_PAIR_TIMESTAMP_SKEW_SECS: u64 = 300;
const DAT_VERIFICATION_SCOPE_NOTE: &str = "server_packages.dat checked for presence, readability, minimum size (>= 64 B), non-plaintext binary header, and export timestamp pairing. SCS proprietary binary road/map internals are packaged verbatim and verified by the dedicated server at startup.";

#[derive(Debug, Clone)]
pub struct ParsedServerPackagesSii {
    pub map_name: Option<String>,
    #[allow(dead_code)]
    pub time_stamp: Option<u64>,
    pub roads_data_file_name: Option<String>,
    pub essential_dlcs: Vec<String>,
    pub non_essential_dlcs: Vec<String>,
    /// Combined deduplicated DLC list (essential + non-essential + legacy dlc_packages/dlc_list).
    pub dlc_packages: Vec<String>,
    /// UI priority order (index 0 = highest priority, reversed from SCS mount index 0..N-1).
    pub mod_package_ids: Vec<String>,
    pub is_haulpack_preview: bool,
}

#[derive(Debug, Clone)]
pub struct ServerExportValidation {
    #[allow(dead_code)]
    pub source_dir: PathBuf,
    pub sii_path: PathBuf,
    pub dat_path: PathBuf,
    pub sii_exists: bool,
    pub dat_exists: bool,
    pub sii_size_bytes: u64,
    pub dat_size_bytes: u64,
    pub map_name: Option<String>,
    pub essential_dlcs: Vec<String>,
    pub non_essential_dlcs: Vec<String>,
    pub dlc_packages: Vec<String>,
    pub exported_mod_ids: Vec<String>,
    pub missing_from_export: Vec<String>,
    pub extra_in_export: Vec<String>,
    pub order_mismatch: bool,
    #[allow(dead_code)]
    pub timestamp_skew_secs: Option<u64>,
    pub dat_verification_note: String,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl ServerExportValidation {
    pub fn can_package(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Rejects saving a planning preview over genuine SCS server files (`server_packages.sii` / `.dat`)
/// or with `.sii`/`.dat` extensions, including path aliases.
pub fn ensure_safe_preview_save_path(path: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if is_symlink_or_reparse_meta(&meta) {
            return Err("Refusing to write preview through a symlink or reparse point.".into());
        }
    }
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid destination file name.".to_string())?;
    let lower = file_name.to_ascii_lowercase();
    if lower == "server_packages.sii"
        || lower == "server_packages.dat"
        || lower.ends_with(".sii")
        || lower.ends_with(".dat")
    {
        return Err(
            "Refusing to overwrite or create a .sii/.dat file with a planning preview. Save as a .txt file instead."
                .into(),
        );
    }
    if let Ok(canon) = fs::canonicalize(path) {
        if let Some(canon_name) = canon.file_name().and_then(|s| s.to_str()) {
            let cl = canon_name.to_ascii_lowercase();
            if cl == "server_packages.sii"
                || cl == "server_packages.dat"
                || cl.ends_with(".sii")
                || cl.ends_with(".dat")
            {
                return Err(
                    "Destination resolves to a protected .sii/.dat server file; refusing to overwrite."
                        .into(),
                );
            }
        }
    }
    Ok(())
}

/// Safely saves a planning preview by validating the destination path, writing to a brand-new
/// exclusive temporary file, fsyncing, and atomically replacing the directory entry so existing
/// hard-linked server files can never be truncated in place.
pub fn write_safe_preview_file(path: &Path, content: &str) -> Result<(), String> {
    ensure_safe_preview_save_path(path)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(".haulpack-preview-{}.tmp", Uuid::new_v4()));
    let write_res = (|| -> Result<(), String> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        f.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = ensure_safe_preview_save_path(path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}
/// (directly or via path aliases/symlinks).
fn ensure_safe_bundle_dest_path(
    dest_zip: &Path,
    sii_path: &Path,
    dat_path: &Path,
) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(dest_zip) {
        if is_symlink_or_reparse_meta(&meta) {
            return Err(
                "Refusing to write server bundle through a symlink or reparse point.".into(),
            );
        }
    }
    let file_name = dest_zip
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid bundle destination filename.".to_string())?;
    let lower = file_name.to_ascii_lowercase();
    if lower == "server_packages.sii" || lower == "server_packages.dat" || !lower.ends_with(".zip")
    {
        return Err(
            "Dedicated server bundle must be saved as a .zip file (cannot overwrite server_packages.sii or server_packages.dat)."
                .into(),
        );
    }
    if let Ok(dest_canon) = fs::canonicalize(dest_zip) {
        for protected in [sii_path, dat_path] {
            if let Ok(p_canon) = fs::canonicalize(protected) {
                if dest_canon == p_canon {
                    return Err(
                        "Destination resolves to a source server_packages file; refusing to overwrite."
                            .into(),
                    );
                }
            }
        }
    }
    Ok(())
}

fn looks_like_hash_token(tok: &str) -> bool {
    let t = tok.trim();
    if t.starts_with("sha256:") || t.starts_with("q1:") {
        return true;
    }
    matches!(t.len(), 16 | 32 | 40 | 64) && t.bytes().all(|b| b.is_ascii_hexdigit())
}

fn starts_with_ascii_ignore_case(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn strip_prefix_ascii_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if starts_with_ascii_ignore_case(s, prefix) {
        // `prefix` is ASCII and matched verbatim at byte offsets `0..prefix.len()`,
        // so `prefix.len()` is guaranteed to fall on a valid UTF-8 character boundary.
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn ends_with_ascii_ignore_case(s: &str, suffix: &str) -> bool {
    let bytes = s.as_bytes();
    bytes
        .len()
        .checked_sub(suffix.len())
        .is_some_and(|start| bytes[start..].eq_ignore_ascii_case(suffix.as_bytes()))
}

fn normalize_mod_package_token(raw: &str) -> Cow<'_, str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Cow::Borrowed("");
    }
    let mut first: Option<&str> = None;
    let mut second: Option<&str> = None;
    let mut ws_pkg: Option<&str> = None;
    for part in trimmed.split('|').map(str::trim) {
        if first.is_none() {
            first = Some(part);
        } else if second.is_none() {
            second = Some(part);
        }
        if ws_pkg.is_none() && starts_with_ascii_ignore_case(part, "mod_workshop_package.") {
            ws_pkg = Some(part);
        }
    }
    let first = first.unwrap_or("");
    let candidate = if let Some(wp) = ws_pkg {
        wp
    } else if let Some(sec) = second.filter(|s| !s.is_empty() && looks_like_hash_token(first)) {
        sec
    } else {
        first
    };

    if let Some(ws_num) = strip_prefix_ascii_ignore_case(candidate, "steam_workshop_id:")
        .or_else(|| strip_prefix_ascii_ignore_case(candidate, "workshop_"))
    {
        if let Some(pkg) = workshop_id_to_package_id(ws_num.trim()) {
            return Cow::Owned(pkg);
        }
    }
    if ends_with_ascii_ignore_case(candidate, ".scs")
        || ends_with_ascii_ignore_case(candidate, ".zip")
    {
        Cow::Borrowed(&candidate[..candidate.len() - 4])
    } else {
        Cow::Borrowed(candidate)
    }
}

fn normalize_dlc_token(raw: &str) -> Cow<'_, str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Cow::Borrowed("");
    }
    let mut first: Option<&str> = None;
    let mut second: Option<&str> = None;
    let mut dlc_tok: Option<&str> = None;
    for part in trimmed.split('|').map(str::trim) {
        if first.is_none() {
            first = Some(part);
        } else if second.is_none() {
            second = Some(part);
        }
        if dlc_tok.is_none() && starts_with_ascii_ignore_case(part, "dlc_") {
            dlc_tok = Some(part);
        }
    }
    if let Some(dlc) = dlc_tok {
        return Cow::Borrowed(dlc);
    }
    let first = first.unwrap_or("");
    if let Some(sec) = second.filter(|s| !s.is_empty() && looks_like_hash_token(first)) {
        return Cow::Borrowed(sec);
    }
    Cow::Borrowed(first)
}

/// Returns true only when `raw` (or its normalized form) carries an explicit Steam Workshop
/// package identity (`mod_workshop_package.*`, `steam_workshop_id:*`, or `workshop_<digits>`),
/// preserving ordinary non-numeric display/package names such as `"workshop_display"`.
fn is_explicit_workshop_identity_token(raw: &str, normalized: &str) -> bool {
    if starts_with_ascii_ignore_case(normalized, "mod_workshop_package.") {
        return true;
    }
    for part in raw.trim().split('|').map(str::trim) {
        if starts_with_ascii_ignore_case(part, "mod_workshop_package.")
            || starts_with_ascii_ignore_case(part, "steam_workshop_id:")
        {
            return true;
        }
        if let Some(suffix) = strip_prefix_ascii_ignore_case(part, "workshop_") {
            let trimmed_suffix = suffix.trim();
            if !trimmed_suffix.is_empty() && trimmed_suffix.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn resolve_server_mod_detail_package_id(
    unit_id: &str,
    package_name: Option<&str>,
    mod_id: Option<&str>,
    workshop_mod: Option<bool>,
) -> Result<String, String> {
    if workshop_mod == Some(true) {
        let raw_id = mod_id.ok_or_else(|| {
            format!(
                "Workshop server_mod_detail '{unit_id}' is missing mod_id in server_packages.sii."
            )
        })?;
        let canonical_ws = parse_nonzero_workshop_package_id(raw_id)?;
        if let Some(raw_pkg) = package_name {
            let norm = normalize_mod_package_token(raw_pkg);
            if is_explicit_workshop_identity_token(raw_pkg, &norm)
                && !norm.eq_ignore_ascii_case(&canonical_ws)
            {
                return Err(format!(
                    "Contradictory Workshop identity in server_mod_detail '{unit_id}': package_name '{raw_pkg}' conflicts with mod_id '{raw_id}'."
                ));
            }
        }
        Ok(canonical_ws)
    } else {
        let raw_pkg = package_name.ok_or_else(|| {
            format!("server_mod_detail '{unit_id}' is missing package_name in server_packages.sii.")
        })?;
        let norm = normalize_mod_package_token(raw_pkg);
        if norm.is_empty() || norm.len() > MAX_SERVER_PACKAGE_NAME_LEN {
            return Err(format!(
                "Invalid package_name in server_mod_detail '{unit_id}' in server_packages.sii."
            ));
        }
        Ok(norm.into_owned())
    }
}

fn is_valid_sii_unit_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SERVER_UNIT_ID_LEN
        && id
            .chars()
            .all(|c| !c.is_whitespace() && !matches!(c, '"' | '{' | '}' | ':' | ';'))
}

fn parse_recognized_unit_header(line: &str) -> Result<Option<(&str, String)>, String> {
    let Some((unit_type, rhs)) = line.split_once(':') else {
        return Ok(None);
    };
    let ut = unit_type.trim();
    if !matches!(
        ut,
        "server_packages_info" | "server_packages" | "server_mod_detail"
    ) {
        return Ok(None);
    }
    if has_brace_outside_quotes(line, b'}') {
        return Err(format!(
            "Malformed {ut} unit header (unexpected closing brace) in server_packages.sii."
        ));
    }
    let Some((raw_id, after_open)) = rhs.split_once('{') else {
        return Err(format!(
            "Malformed {ut} unit header (missing '{{') in server_packages.sii."
        ));
    };
    if !after_open.trim().is_empty() || after_open.contains('{') {
        return Err(format!(
            "Unexpected trailing tokens after '{{' on {ut} unit header in server_packages.sii."
        ));
    }
    let unit_id = raw_id.trim();
    if !is_valid_sii_unit_id(unit_id) {
        return Err(format!(
            "Invalid or missing unit identifier '{unit_id}' on {ut} block in server_packages.sii."
        ));
    }
    Ok(Some((ut, unit_id.to_string())))
}

fn parse_nonzero_workshop_package_id(raw_id: &str) -> Result<String, String> {
    let trimmed = raw_id.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "Invalid non-decimal Workshop mod_id '{trimmed}' in server_packages.sii."
        ));
    }
    let id: u64 = trimmed
        .parse()
        .map_err(|_| format!("Out-of-range Workshop mod_id '{trimmed}' in server_packages.sii."))?;
    if id == 0 {
        return Err(
            "Workshop server_mod_detail has invalid zero mod_id in server_packages.sii.".into(),
        );
    }
    workshop_id_to_package_id(trimmed)
        .ok_or_else(|| format!("Invalid Workshop mod_id '{trimmed}' in server_packages.sii."))
}

enum ArrayEntryParse {
    NotMatched,
    Parsed(Option<usize>, String, bool),
    Invalid(String),
}

fn parse_strict_array_entry(line: &str, prefixes: &[&str]) -> ArrayEntryParse {
    for prefix in prefixes {
        let Some(rest) = line.strip_prefix(prefix) else {
            continue;
        };
        let Some(after_open) = rest.strip_prefix('[') else {
            continue;
        };
        let Some((idx_str, rhs)) = after_open.split_once("]:") else {
            return ArrayEntryParse::Invalid(format!(
                "Malformed array entry in server_packages.sii: {line}"
            ));
        };
        let idx_trim = idx_str.trim();
        let idx = if idx_trim.is_empty() {
            None
        } else {
            match idx_trim.parse::<usize>() {
                Ok(n) => Some(n),
                Err(_) => {
                    return ArrayEntryParse::Invalid(format!(
                        "Invalid array index '{idx_trim}' in server_packages.sii."
                    ));
                }
            }
        };
        let rhs_trim = rhs.trim();
        let is_quoted = rhs_trim.len() >= 2 && rhs_trim.starts_with('"') && rhs_trim.ends_with('"');
        let val = unquote(rhs);
        if val.trim().is_empty() {
            return ArrayEntryParse::Invalid(format!(
                "Empty entry value for {prefix} in server_packages.sii."
            ));
        }
        return ArrayEntryParse::Parsed(idx, val, is_quoted);
    }
    ArrayEntryParse::NotMatched
}

fn finalize_strict_array<T>(
    label: &str,
    entries: Vec<(Option<usize>, T)>,
    declared_count: Option<usize>,
    max_allowed: usize,
) -> Result<Vec<T>, String> {
    if entries.len() > max_allowed {
        return Err(format!(
            "server_packages.sii {label} count ({}) exceeds limit ({max_allowed}).",
            entries.len()
        ));
    }
    if let Some(decl) = declared_count {
        if decl > max_allowed {
            return Err(format!(
                "server_packages.sii declares {label}: {decl}, exceeding limit ({max_allowed})."
            ));
        }
        if decl != entries.len() {
            return Err(format!(
                "server_packages.sii declared {label}: {decl}, but parsed {} entries.",
                entries.len()
            ));
        }
    }
    let has_indexed = entries.iter().any(|(idx, _)| idx.is_some());
    let has_unindexed = entries.iter().any(|(idx, _)| idx.is_none());
    if has_indexed && has_unindexed {
        return Err(format!(
            "server_packages.sii mixes indexed and unindexed {label} entries."
        ));
    }
    if has_indexed && declared_count.is_none() {
        return Err(format!(
            "server_packages.sii uses indexed {label}[i] entries without a '{label}: <count>' header."
        ));
    }
    if has_indexed {
        let mut seen = HashSet::with_capacity(entries.len());
        let mut indexed: Vec<(usize, T)> = Vec::with_capacity(entries.len());
        for (idx_opt, val) in entries {
            let idx = idx_opt.unwrap();
            if !seen.insert(idx) {
                return Err(format!(
                    "Duplicate index {label}[{idx}] in server_packages.sii."
                ));
            }
            indexed.push((idx, val));
        }
        indexed.sort_by_key(|(idx, _)| *idx);
        for (expected_idx, (actual_idx, _)) in indexed.iter().enumerate() {
            if *actual_idx != expected_idx {
                return Err(format!(
                    "Discontinuous indices in {label}: expected index {expected_idx}, found {actual_idx}."
                ));
            }
        }
        Ok(indexed.into_iter().map(|(_, v)| v).collect())
    } else {
        Ok(entries.into_iter().map(|(_, v)| v).collect())
    }
}

fn has_brace_outside_quotes(line: &str, target: u8) -> bool {
    let mut in_quotes = false;
    let mut backslashes = 0usize;
    for b in line.bytes() {
        if in_quotes {
            if b == b'\\' {
                backslashes += 1;
            } else {
                if b == b'"' && backslashes.is_multiple_of(2) {
                    in_quotes = false;
                }
                backslashes = 0;
            }
        } else if b == b'"' {
            in_quotes = true;
            backslashes = 0;
        } else if b == target {
            return true;
        }
    }
    false
}

pub fn parse_server_packages_sii(raw_bytes: &[u8]) -> Result<ParsedServerPackagesSii, String> {
    if raw_bytes.len() as u64 > MAX_SERVER_SII_BYTES {
        return Err("server_packages.sii exceeds the 4 MiB safety limit.".into());
    }
    let dec = decrypt_sii_bytes_with_limit(raw_bytes, MAX_SERVER_SII_BYTES)
        .map_err(|e| format!("Failed to read server_packages.sii: {e}"))?;
    let text = dec.text;
    if !text.contains("SiiNunit") {
        return Err("server_packages.sii does not contain valid SiiNunit data.".into());
    }

    let is_haulpack_preview = text.contains("_nameless.haulpack")
        || text.contains("ALL TS Mod Manager Server Mod List Preview")
        || text.contains("HaulPack Server Mod List Preview")
        || text.contains("HaulPack Convoy export");

    let mut saw_sii_header = false;
    let mut server_unit_count = 0usize;
    #[derive(Default)]
    struct ServerModDetail {
        package_name: Option<String>,
        mod_id: Option<String>,
        workshop_mod: Option<bool>,
    }
    enum ActiveUnit {
        None,
        ServerInfo,
        ModDetail {
            unit_id: String,
            detail: ServerModDetail,
        },
    }
    let mut active_unit = ActiveUnit::None;
    let mut unit_depth = 0i32;
    let mut total_depth = 0i32;

    let mut saw_map_name = false;
    let mut map_name: Option<String> = None;
    let mut time_stamp: Option<u64> = None;
    let mut roads_data_file_name: Option<String> = None;
    let mut declared_essential_dlc_count: Option<usize> = None;
    let mut declared_non_essential_dlc_count: Option<usize> = None;
    let mut declared_dlc_count: Option<usize> = None;
    let mut declared_mod_count: Option<usize> = None;
    let mut essential_dlc_entries: Vec<(Option<usize>, String)> = Vec::new();
    let mut non_essential_dlc_entries: Vec<(Option<usize>, String)> = Vec::new();
    let mut dlc_entries: Vec<(Option<usize>, String)> = Vec::new();
    let mut mod_entries: Vec<(Option<usize>, (String, bool))> = Vec::new();
    let mut declared_unit_ids: HashSet<String> = HashSet::new();
    let mut mod_details: HashMap<String, String> = HashMap::new();

    for raw_line in text.lines() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let depth_before = total_depth;
        let delta = brace_delta_outside_quotes(line);
        total_depth += delta;
        if total_depth < 0 {
            return Err("Unbalanced closing brace in server_packages.sii.".into());
        }

        if !saw_sii_header {
            let valid_header = line == "SiiNunit"
                || line
                    .strip_prefix("SiiNunit")
                    .map(|rest| rest.trim() == "{")
                    .unwrap_or(false);
            if valid_header {
                saw_sii_header = true;
                continue;
            }
            return Err("server_packages.sii must begin with exact SiiNunit header.".into());
        }

        if matches!(active_unit, ActiveUnit::None) {
            if let Some((ut, unit_id)) = parse_recognized_unit_header(line)? {
                if depth_before != 1 || delta != 1 {
                    return Err(format!(
                        "Improperly nested {ut} unit header in server_packages.sii."
                    ));
                }
                if !declared_unit_ids.insert(unit_id.clone()) {
                    return Err(format!(
                        "Duplicate SiiNunit identifier '{unit_id}' in server_packages.sii."
                    ));
                }
                if matches!(ut, "server_packages_info" | "server_packages") {
                    server_unit_count += 1;
                    if server_unit_count > 1 {
                        return Err(
                            "Multiple server_packages blocks found in server_packages.sii.".into(),
                        );
                    }
                    active_unit = ActiveUnit::ServerInfo;
                    unit_depth = 1;
                } else {
                    if mod_details.len() >= MAX_CONVOY_SERVER_MODS {
                        return Err(format!(
                            "server_packages.sii exceeds the {MAX_CONVOY_SERVER_MODS}-mod server_mod_detail limit."
                        ));
                    }
                    active_unit = ActiveUnit::ModDetail {
                        unit_id,
                        detail: ServerModDetail::default(),
                    };
                    unit_depth = 1;
                }
            }
            continue;
        }

        if has_brace_outside_quotes(line, b'{') {
            return Err(
                "Unexpected nested block inside server_packages unit in server_packages.sii."
                    .into(),
            );
        }
        unit_depth += delta;
        if unit_depth < 0 {
            return Err("Unbalanced braces inside server_packages unit.".into());
        }
        if unit_depth == 0 {
            if line != "}" {
                return Err(
                    "Unexpected trailing tokens on closing brace line in server_packages.sii."
                        .into(),
                );
            }
            let finished = std::mem::replace(&mut active_unit, ActiveUnit::None);
            if let ActiveUnit::ModDetail { unit_id, detail } = finished {
                let resolved_pkg = resolve_server_mod_detail_package_id(
                    &unit_id,
                    detail.package_name.as_deref(),
                    detail.mod_id.as_deref(),
                    detail.workshop_mod,
                )?;
                mod_details.insert(unit_id, resolved_pkg);
            }
            continue;
        }

        if let ActiveUnit::ModDetail {
            ref unit_id,
            ref mut detail,
        } = active_unit
        {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                let val = unquote(v);
                let val_trim = val.trim();
                match key {
                    "package_name" => {
                        if detail.package_name.is_some() {
                            return Err(format!(
                                "Duplicate package_name in server_mod_detail '{unit_id}' in server_packages.sii."
                            ));
                        }
                        if val_trim.is_empty() {
                            return Err(format!(
                                "Empty package_name in server_mod_detail '{unit_id}' in server_packages.sii."
                            ));
                        }
                        if val_trim.len() > MAX_SERVER_PACKAGE_NAME_LEN {
                            return Err(format!(
                                "package_name in server_mod_detail '{unit_id}' exceeds {MAX_SERVER_PACKAGE_NAME_LEN} bytes."
                            ));
                        }
                        detail.package_name = Some(val_trim.to_string());
                    }
                    "mod_id" => {
                        if detail.mod_id.is_some() {
                            return Err(format!(
                                "Duplicate mod_id in server_mod_detail '{unit_id}' in server_packages.sii."
                            ));
                        }
                        if val_trim.is_empty() || val_trim.len() > 64 {
                            return Err(format!(
                                "Invalid mod_id in server_mod_detail '{unit_id}' in server_packages.sii."
                            ));
                        }
                        detail.mod_id = Some(val_trim.to_string());
                    }
                    "workshop_mod" => {
                        if detail.workshop_mod.is_some() {
                            return Err(format!(
                                "Duplicate workshop_mod in server_mod_detail '{unit_id}' in server_packages.sii."
                            ));
                        }
                        if val_trim.eq_ignore_ascii_case("true") {
                            detail.workshop_mod = Some(true);
                        } else if val_trim.eq_ignore_ascii_case("false") {
                            detail.workshop_mod = Some(false);
                        } else {
                            return Err(format!(
                                "Invalid workshop_mod value '{val_trim}' in server_mod_detail '{unit_id}' in server_packages.sii."
                            ));
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }

        match parse_strict_array_entry(line, &["dlc_essential_list"]) {
            ArrayEntryParse::Parsed(idx, val, _) => {
                let norm = normalize_dlc_token(&val).into_owned();
                if norm.is_empty() {
                    return Err("Empty dlc_essential_list entry in server_packages.sii.".into());
                }
                if essential_dlc_entries.len() >= MAX_SERVER_DLC_COUNT {
                    return Err(format!(
                        "server_packages.sii exceeds maximum {MAX_SERVER_DLC_COUNT} essential DLC entries."
                    ));
                }
                essential_dlc_entries.push((idx, norm));
                continue;
            }
            ArrayEntryParse::Invalid(e) => return Err(e),
            ArrayEntryParse::NotMatched => {}
        }

        match parse_strict_array_entry(line, &["dlc_non_essential_list"]) {
            ArrayEntryParse::Parsed(idx, val, _) => {
                let norm = normalize_dlc_token(&val).into_owned();
                if norm.is_empty() {
                    return Err("Empty dlc_non_essential_list entry in server_packages.sii.".into());
                }
                if non_essential_dlc_entries.len() >= MAX_SERVER_DLC_COUNT {
                    return Err(format!(
                        "server_packages.sii exceeds maximum {MAX_SERVER_DLC_COUNT} non-essential DLC entries."
                    ));
                }
                non_essential_dlc_entries.push((idx, norm));
                continue;
            }
            ArrayEntryParse::Invalid(e) => return Err(e),
            ArrayEntryParse::NotMatched => {}
        }

        match parse_strict_array_entry(line, &["dlc_packages", "dlc_list"]) {
            ArrayEntryParse::Parsed(idx, val, _) => {
                let norm = normalize_dlc_token(&val).into_owned();
                if norm.is_empty() {
                    return Err("Empty DLC entry in server_packages.sii.".into());
                }
                if dlc_entries.len() >= MAX_SERVER_DLC_COUNT {
                    return Err(format!(
                        "server_packages.sii exceeds maximum {MAX_SERVER_DLC_COUNT} DLC entries."
                    ));
                }
                dlc_entries.push((idx, norm));
                continue;
            }
            ArrayEntryParse::Invalid(e) => return Err(e),
            ArrayEntryParse::NotMatched => {}
        }

        match parse_strict_array_entry(line, &["mod_packages", "mod_list"]) {
            ArrayEntryParse::Parsed(idx, val, is_quoted) => {
                let raw_tok = val.trim();
                if raw_tok.is_empty() {
                    return Err("Empty mod entry in server_packages.sii.".into());
                }
                if raw_tok.len() > MAX_SERVER_PACKAGE_NAME_LEN {
                    return Err(format!(
                        "Mod entry in server_packages.sii exceeds {MAX_SERVER_PACKAGE_NAME_LEN} bytes."
                    ));
                }
                if mod_entries.len() >= MAX_CONVOY_SERVER_MODS {
                    return Err(format!(
                        "Exported server_packages.sii exceeds the {MAX_CONVOY_SERVER_MODS}-mod Convoy limit."
                    ));
                }
                mod_entries.push((idx, (raw_tok.to_string(), is_quoted)));
                continue;
            }
            ArrayEntryParse::Invalid(e) => return Err(e),
            ArrayEntryParse::NotMatched => {}
        }

        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = unquote(v);
            match key {
                "map_name" => {
                    if saw_map_name {
                        return Err("Duplicate map_name declaration in server_packages.sii.".into());
                    }
                    saw_map_name = true;
                    if val.trim().is_empty() {
                        return Err("Empty map_name declaration in server_packages.sii.".into());
                    }
                    map_name = Some(val);
                }
                "roads_data_file_name" => {
                    if roads_data_file_name.is_some() {
                        return Err(
                            "Duplicate roads_data_file_name declaration in server_packages.sii."
                                .into(),
                        );
                    }
                    if val.trim().is_empty() {
                        return Err(
                            "Empty roads_data_file_name declaration in server_packages.sii.".into(),
                        );
                    }
                    roads_data_file_name = Some(val);
                }
                "time_stamp" => {
                    if time_stamp.is_some() {
                        return Err(
                            "Duplicate time_stamp declaration in server_packages.sii.".into()
                        );
                    }
                    let ts = val.parse::<u64>().map_err(|_| {
                        format!("Invalid time_stamp '{val}' in server_packages.sii.")
                    })?;
                    if ts == 0 {
                        return Err("Invalid zero time_stamp in server_packages.sii.".into());
                    }
                    time_stamp = Some(ts);
                }
                "dlc_essential_list" => {
                    if declared_essential_dlc_count.is_some() {
                        return Err(
                            "Duplicate dlc_essential_list count declaration in server_packages.sii."
                                .into(),
                        );
                    }
                    let count = val.parse::<usize>().map_err(|_| {
                        format!("Invalid dlc_essential_list count '{val}' in server_packages.sii.")
                    })?;
                    if count > MAX_SERVER_DLC_COUNT {
                        return Err(format!(
                            "server_packages.sii declares {count} essential DLCs (limit {MAX_SERVER_DLC_COUNT})."
                        ));
                    }
                    declared_essential_dlc_count = Some(count);
                }
                "dlc_non_essential_list" => {
                    if declared_non_essential_dlc_count.is_some() {
                        return Err(
                            "Duplicate dlc_non_essential_list count declaration in server_packages.sii."
                                .into(),
                        );
                    }
                    let count = val.parse::<usize>().map_err(|_| {
                        format!(
                            "Invalid dlc_non_essential_list count '{val}' in server_packages.sii."
                        )
                    })?;
                    if count > MAX_SERVER_DLC_COUNT {
                        return Err(format!(
                            "server_packages.sii declares {count} non-essential DLCs (limit {MAX_SERVER_DLC_COUNT})."
                        ));
                    }
                    declared_non_essential_dlc_count = Some(count);
                }
                "dlc_packages" | "dlc_list" => {
                    if declared_dlc_count.is_some() {
                        return Err(format!(
                            "Duplicate {key} count declaration in server_packages.sii."
                        ));
                    }
                    let count = val.parse::<usize>().map_err(|_| {
                        format!("Invalid {key} count '{val}' in server_packages.sii.")
                    })?;
                    if count > MAX_SERVER_DLC_COUNT {
                        return Err(format!(
                            "server_packages.sii declares {count} DLCs (limit {MAX_SERVER_DLC_COUNT})."
                        ));
                    }
                    declared_dlc_count = Some(count);
                }
                "mod_packages" | "mod_list" => {
                    if declared_mod_count.is_some() {
                        return Err(format!(
                            "Duplicate {key} count declaration in server_packages.sii."
                        ));
                    }
                    let count = val.parse::<usize>().map_err(|_| {
                        format!("Invalid {key} count '{val}' in server_packages.sii.")
                    })?;
                    if count > MAX_CONVOY_SERVER_MODS {
                        return Err(format!(
                            "Exported server_packages.sii declares {count} mods, exceeding the {MAX_CONVOY_SERVER_MODS}-mod Convoy limit."
                        ));
                    }
                    declared_mod_count = Some(count);
                }
                _ => {}
            }
        }
    }

    if server_unit_count == 0 {
        return Err(
            "server_packages.sii does not contain a valid server_packages_info / server_packages block."
                .into(),
        );
    }
    if !matches!(active_unit, ActiveUnit::None) || total_depth != 0 {
        return Err("Unclosed braces in server_packages.sii.".into());
    }

    let essential_dlcs = finalize_strict_array(
        "dlc_essential_list",
        essential_dlc_entries,
        declared_essential_dlc_count,
        MAX_SERVER_DLC_COUNT,
    )?;
    let non_essential_dlcs = finalize_strict_array(
        "dlc_non_essential_list",
        non_essential_dlc_entries,
        declared_non_essential_dlc_count,
        MAX_SERVER_DLC_COUNT,
    )?;
    let legacy_dlcs = finalize_strict_array(
        "dlc_packages",
        dlc_entries,
        declared_dlc_count,
        MAX_SERVER_DLC_COUNT,
    )?;

    let mut dlc_packages = Vec::new();
    let mut seen_dlcs: HashSet<String> = HashSet::new();
    for d in essential_dlcs
        .iter()
        .chain(non_essential_dlcs.iter())
        .chain(legacy_dlcs.iter())
    {
        if seen_dlcs.insert(d.to_ascii_lowercase()) {
            dlc_packages.push(d.clone());
        }
    }

    let raw_mod_mount_order = finalize_strict_array(
        "mod_packages",
        mod_entries,
        declared_mod_count,
        MAX_CONVOY_SERVER_MODS,
    )?;
    let mut mod_mount_order = Vec::with_capacity(raw_mod_mount_order.len());
    let mut used_detail_ids: HashSet<String> = HashSet::new();
    let mut total_mod_bytes = 0usize;
    for (raw, is_quoted) in raw_mod_mount_order {
        let resolved = if is_quoted {
            // Quoted flat-string entries (e.g. "hash|pkg" or legacy "_nameless.custom") are
            // literal package specs and must never be reinterpreted as SiiNunit unit pointers.
            normalize_mod_package_token(&raw).into_owned()
        } else if let Some(detail_pkg) = mod_details.get(&raw) {
            if !used_detail_ids.insert(raw.clone()) {
                return Err(format!(
                    "Duplicate server_mod_detail reference '{raw}' in server_packages.sii."
                ));
            }
            detail_pkg.clone()
        } else if !mod_details.is_empty() || raw.starts_with("_nameless.") || raw.starts_with('.') {
            return Err(format!(
                "Dangling server_mod_detail reference '{raw}' in server_packages.sii."
            ));
        } else {
            normalize_mod_package_token(&raw).into_owned()
        };
        if resolved.is_empty() || resolved.len() > MAX_SERVER_PACKAGE_NAME_LEN {
            return Err(format!(
                "Empty or invalid mod entry '{raw}' in server_packages.sii."
            ));
        }
        total_mod_bytes = total_mod_bytes.saturating_add(resolved.len());
        if total_mod_bytes > MAX_SERVER_TOTAL_MOD_BYTES {
            return Err(format!(
                "Resolved mod entries in server_packages.sii exceed {MAX_SERVER_TOTAL_MOD_BYTES}-byte safety limit."
            ));
        }
        mod_mount_order.push(resolved);
    }
    // Reverse SCS mount order (0 = bottom/lowest priority) into UI order (0 = top/highest priority)
    let mod_package_ids: Vec<String> = mod_mount_order.into_iter().rev().collect();

    Ok(ParsedServerPackagesSii {
        map_name,
        time_stamp,
        roads_data_file_name,
        essential_dlcs,
        non_essential_dlcs,
        dlc_packages,
        mod_package_ids,
        is_haulpack_preview,
    })
}

struct BoundedFileRead {
    size: u64,
    mtime_secs: Option<u64>,
    head_bytes: Vec<u8>,
    bytes: Option<Vec<u8>>,
}

struct LoadedServerPair {
    sii_bytes: Vec<u8>,
    dat_bytes: Vec<u8>,
}

fn read_regular_file_bounded(
    path: &Path,
    max_bytes: u64,
    load_full_bytes: bool,
) -> Result<BoundedFileRead, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if is_symlink_or_reparse_meta(&meta) {
        return Err(format!(
            "{} is a symlink or reparse point (refused for security).",
            path.file_name().and_then(|s| s.to_str()).unwrap_or("file")
        ));
    }
    if !meta.file_type().is_file() {
        return Err("Not a regular file.".into());
    }
    let f = File::open(path).map_err(|e| format!("Unreadable file: {e}"))?;
    let handle_meta = f.metadata().map_err(|e| e.to_string())?;
    if is_symlink_or_reparse_meta(&handle_meta) || !handle_meta.is_file() {
        return Err("Opened file handle is not a regular file (symlink/reparse refused).".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if handle_meta.dev() != meta.dev() || handle_meta.ino() != meta.ino() {
            return Err("File path changed during open (possible symlink race).".into());
        }
    }
    let post_meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if is_symlink_or_reparse_meta(&post_meta) || !post_meta.file_type().is_file() {
        return Err("Path changed to a symlink or non-file during open.".into());
    }
    let size = handle_meta.len();
    let mtime_secs = handle_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());

    if size == 0 {
        return Ok(BoundedFileRead {
            size: 0,
            mtime_secs,
            head_bytes: Vec::new(),
            bytes: Some(Vec::new()),
        });
    }
    if size > max_bytes {
        return Err(format!(
            "Exceeds {} MiB safety limit ({size} bytes).",
            max_bytes / (1024 * 1024)
        ));
    }

    if load_full_bytes {
        let mut buf = Vec::with_capacity(size as usize);
        f.take(max_bytes + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed reading file: {e}"))?;
        if buf.len() as u64 > max_bytes {
            return Err(format!(
                "File grew past {} MiB safety limit during read.",
                max_bytes / (1024 * 1024)
            ));
        }
        let head_bytes = buf[..buf.len().min(64)].to_vec();
        Ok(BoundedFileRead {
            size: buf.len() as u64,
            mtime_secs,
            head_bytes,
            bytes: Some(buf),
        })
    } else {
        // Read up to 64 header bytes without allocating up to 128 MiB during UI inspection
        let mut head = Vec::with_capacity(64);
        f.take(64)
            .read_to_end(&mut head)
            .map_err(|e| format!("Unreadable file contents: {e}"))?;
        Ok(BoundedFileRead {
            size,
            mtime_secs,
            head_bytes: head,
            bytes: None,
        })
    }
}

fn validate_server_dat_header(size: u64, head: &[u8]) -> Result<(), String> {
    if size == 0 {
        return Err(
            "server_packages.dat is empty (0 bytes). Re-run 'export_server_packages' while spawned in the driving world."
                .into(),
        );
    }
    if size < MIN_SERVER_DAT_BYTES {
        return Err(format!(
            "server_packages.dat is implausibly small ({size} bytes; minimum {MIN_SERVER_DAT_BYTES} bytes). Re-run 'export_server_packages' while spawned in the driving world."
        ));
    }
    let trimmed = head.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(head);
    let head_str = String::from_utf8_lossy(trimmed);
    let head_trim = head_str.trim_start();
    if head_trim.starts_with("SiiNunit")
        || head_trim.starts_with("server_packages_info")
        || head_trim.starts_with("//")
    {
        return Err(
            "server_packages.dat appears to contain plain SII/text data instead of binary SCS map data. Re-run 'export_server_packages' in-game."
                .into(),
        );
    }
    let all_printable_ascii = !trimmed.is_empty()
        && trimmed
            .iter()
            .all(|&b| matches!(b, b'\t' | b'\n' | b'\r' | 0x20..=0x7E));
    if all_printable_ascii {
        return Err(
            "server_packages.dat header contains only printable ASCII text instead of binary SCS road/map data. Re-run 'export_server_packages' in-game."
                .into(),
        );
    }
    Ok(())
}

fn validate_and_optionally_load(
    dir: &Path,
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
    load_dat_bytes: bool,
) -> (ServerExportValidation, Option<LoadedServerPair>) {
    let sii_path = dir.join("server_packages.sii");
    let dat_path = dir.join("server_packages.dat");

    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if let Ok(dir_meta) = fs::symlink_metadata(dir) {
        if is_symlink_or_reparse_meta(&dir_meta) {
            errors.push("Export directory is a symlink or reparse point (refused).".into());
        }
    }

    let enabled_items: Vec<_> = pack.items.iter().filter(|i| i.enabled).collect();
    if enabled_items.len() > MAX_CONVOY_SERVER_MODS {
        errors.push(format!(
            "Selected pack has {} active mods, exceeding the {MAX_CONVOY_SERVER_MODS}-mod Convoy dedicated server limit.",
            enabled_items.len()
        ));
    }

    let (sii_exists, sii_size_bytes, sii_mtime, sii_bytes) = match fs::symlink_metadata(&sii_path) {
        Ok(_) => match read_regular_file_bounded(&sii_path, MAX_SERVER_SII_BYTES, true) {
            Ok(read) => {
                if read.size == 0 {
                    errors.push("server_packages.sii is empty (0 bytes).".into());
                }
                (true, read.size, read.mtime_secs, read.bytes)
            }
            Err(e) => {
                errors.push(format!("Invalid server_packages.sii: {e}"));
                (true, 0, None, None)
            }
        },
        Err(_) => {
            errors.push(format!(
                    "Missing server_packages.sii in {}. Run 'export_server_packages' in the in-game console.",
                    dir.display()
                ));
            (false, 0, None, None)
        }
    };

    let (dat_exists, dat_size_bytes, dat_mtime, dat_bytes) = match fs::symlink_metadata(&dat_path) {
        Ok(_) => match read_regular_file_bounded(&dat_path, MAX_SERVER_DAT_BYTES, load_dat_bytes) {
            Ok(read) => {
                if let Err(e) = validate_server_dat_header(read.size, &read.head_bytes) {
                    errors.push(e);
                }
                (true, read.size, read.mtime_secs, read.bytes)
            }
            Err(e) => {
                errors.push(format!("Invalid server_packages.dat: {e}"));
                (true, 0, None, None)
            }
        },
        Err(_) => {
            errors.push(format!(
                    "Missing server_packages.dat in {}. SCS Dedicated Server requires both server_packages.sii and server_packages.dat.",
                    dir.display()
                ));
            (false, 0, None, None)
        }
    };

    let timestamp_skew_secs = match (sii_mtime, dat_mtime) {
        (Some(a), Some(b)) => {
            let diff = a.abs_diff(b);
            if diff > MAX_PAIR_TIMESTAMP_SKEW_SECS {
                errors.push(format!(
                    "server_packages.sii and server_packages.dat modification times differ by {diff}s (limit {MAX_PAIR_TIMESTAMP_SKEW_SECS}s). Re-run 'export_server_packages' so both files come from the same export."
                ));
            }
            Some(diff)
        }
        _ => None,
    };

    let mut map_name = None;
    let mut essential_dlcs = Vec::new();
    let mut non_essential_dlcs = Vec::new();
    let mut dlc_packages = Vec::new();
    let mut exported_mod_ids = Vec::new();
    let mut missing_from_export = Vec::new();
    let mut extra_in_export = Vec::new();
    let mut order_mismatch = false;

    if let Some(ref bytes) = sii_bytes {
        if !bytes.is_empty() {
            match parse_server_packages_sii(bytes) {
                Ok(parsed) => {
                    map_name = parsed.map_name.clone();
                    essential_dlcs = parsed.essential_dlcs.clone();
                    non_essential_dlcs = parsed.non_essential_dlcs.clone();
                    dlc_packages = parsed.dlc_packages.clone();
                    exported_mod_ids = parsed.mod_package_ids.clone();

                    if let Some(ref roads_file) = parsed.roads_data_file_name {
                        let clean_roads = roads_file.trim();
                        if !clean_roads.eq_ignore_ascii_case("server_packages.dat")
                            && !clean_roads.eq_ignore_ascii_case("/home/server_packages.dat")
                        {
                            errors.push(format!(
                                "server_packages.sii references roads_data_file_name \"{clean_roads}\" instead of \"server_packages.dat\" or \"/home/server_packages.dat\"."
                            ));
                        }
                    }

                    if parsed.is_haulpack_preview {
                        errors.push(
                            "server_packages.sii is an ALL TS Mod Manager planning preview, not a genuine game export. Generate it in-game using 'export_server_packages'."
                                .into(),
                        );
                    }
                    if parsed
                        .map_name
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                    {
                        errors.push(
                            "server_packages.sii is missing map_name. Run 'export_server_packages' after loading into the driving world."
                                .into(),
                        );
                    } else if let Some(ref m_name) = parsed.map_name {
                        let ml = m_name.trim().to_ascii_lowercase();
                        let is_ats_stock = ml == "/map/usa.mbd" || ml.ends_with("/usa.mbd");
                        let is_ets2_stock = ml == "/map/europe.mbd" || ml.ends_with("/europe.mbd");
                        match (pack.game, is_ets2_stock, is_ats_stock) {
                            (GameId::Ets2, _, true) => {
                                errors.push(format!(
                                    "Cross-game server export mismatch: server_packages.sii targets ATS map \"{m_name}\", but the selected modpack is for ETS2."
                                ));
                            }
                            (GameId::Ats, true, _) => {
                                errors.push(format!(
                                    "Cross-game server export mismatch: server_packages.sii targets ETS2 map \"{m_name}\", but the selected modpack is for ATS."
                                ));
                            }
                            (_, false, false) => {
                                warnings.push(format!(
                                    "Custom map \"{m_name}\" detected — confirm this server export was generated in {} before deploying.",
                                    pack.game.short_name()
                                ));
                            }
                            _ => {}
                        }
                    }
                    if parsed.mod_package_ids.len() > MAX_CONVOY_SERVER_MODS {
                        errors.push(format!(
                            "Exported server_packages.sii lists {} mods, exceeding the {MAX_CONVOY_SERVER_MODS}-mod Convoy limit.",
                            parsed.mod_package_ids.len()
                        ));
                    }

                    let exported_set: HashSet<String> = parsed
                        .mod_package_ids
                        .iter()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                    let pack_set: HashSet<String> = enabled_items
                        .iter()
                        .map(|i| i.package_id.to_ascii_lowercase())
                        .collect();

                    for item in &enabled_items {
                        if !exported_set.contains(&item.package_id.to_ascii_lowercase()) {
                            let is_opt =
                                mods_by_id.get(&item.package_id).and_then(|m| m.mp_optional)
                                    == Some(true);
                            let label = if is_opt {
                                format!("{} (optional)", item.package_id)
                            } else {
                                item.package_id.clone()
                            };
                            missing_from_export.push(label);
                        }
                    }
                    for exp_id in &parsed.mod_package_ids {
                        if !pack_set.contains(&exp_id.to_ascii_lowercase()) {
                            extra_in_export.push(exp_id.clone());
                        }
                    }

                    if !missing_from_export.is_empty() {
                        errors.push(format!(
                            "Exported server_packages.sii is missing {} active mod(s) from this pack.",
                            missing_from_export.len()
                        ));
                    }
                    if !extra_in_export.is_empty() {
                        errors.push(format!(
                            "Exported server_packages.sii includes {} mod(s) not active in this pack.",
                            extra_in_export.len()
                        ));
                    }
                    if missing_from_export.is_empty() && extra_in_export.is_empty() {
                        let expected_order: Vec<String> = enabled_items
                            .iter()
                            .map(|i| i.package_id.to_ascii_lowercase())
                            .collect();
                        let exported_order: Vec<String> = parsed
                            .mod_package_ids
                            .iter()
                            .map(|s| s.to_ascii_lowercase())
                            .collect();
                        if expected_order != exported_order {
                            order_mismatch = true;
                            errors.push(
                                "Exported server_packages.sii load order differs from this pack. Re-apply this pack and re-run 'export_server_packages'."
                                    .into(),
                            );
                        }
                    }
                }
                Err(e) => errors.push(e),
            }
        }
    }

    let validation = ServerExportValidation {
        source_dir: dir.to_path_buf(),
        sii_path,
        dat_path,
        sii_exists,
        dat_exists,
        sii_size_bytes,
        dat_size_bytes,
        map_name,
        essential_dlcs,
        non_essential_dlcs,
        dlc_packages,
        exported_mod_ids,
        missing_from_export,
        extra_in_export,
        order_mismatch,
        timestamp_skew_secs,
        dat_verification_note: DAT_VERIFICATION_SCOPE_NOTE.to_string(),
        errors,
        warnings,
    };

    let loaded_pair = if validation.can_package() {
        match (sii_bytes, dat_bytes) {
            (Some(s), Some(d)) if !s.is_empty() && !d.is_empty() => Some(LoadedServerPair {
                sii_bytes: s,
                dat_bytes: d,
            }),
            _ => None,
        }
    } else {
        None
    };

    (validation, loaded_pair)
}

pub fn validate_server_packages_dir(
    dir: &Path,
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
) -> ServerExportValidation {
    validate_and_optionally_load(dir, pack, mods_by_id, false).0
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn package_validated_server_bundle(
    dir: &Path,
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
    dest_zip: &Path,
) -> Result<ServerExportValidation, String> {
    let (validation, loaded_pair) = validate_and_optionally_load(dir, pack, mods_by_id, true);
    if !validation.can_package() {
        return Err(format!(
            "Cannot package dedicated server bundle: {}",
            validation.errors.join(" ")
        ));
    }
    ensure_safe_bundle_dest_path(dest_zip, &validation.sii_path, &validation.dat_path)?;

    let LoadedServerPair {
        sii_bytes,
        dat_bytes,
    } = loaded_pair
        .ok_or_else(|| "Validated server package bytes unavailable for packaging.".to_string())?;

    let sii_sha = sha256_hex(&sii_bytes);
    let dat_sha = sha256_hex(&dat_bytes);
    let dlc_summary =
        if !validation.essential_dlcs.is_empty() || !validation.non_essential_dlcs.is_empty() {
            format!(
                "Essential ({}): {} | Non-essential ({}): {}",
                validation.essential_dlcs.len(),
                if validation.essential_dlcs.is_empty() {
                    "none".to_string()
                } else {
                    validation.essential_dlcs.join(", ")
                },
                validation.non_essential_dlcs.len(),
                if validation.non_essential_dlcs.is_empty() {
                    "none".to_string()
                } else {
                    validation.non_essential_dlcs.join(", ")
                }
            )
        } else if validation.dlc_packages.is_empty() {
            "none".to_string()
        } else {
            validation.dlc_packages.join(", ")
        };
    let readme = format!(
        "ALL TS Mod Manager Dedicated Server Bundle\n\
         ==========================================\n\
         Pack: {}\n\
         Game: {}\n\
         Map: {}\n\
         DLCs ({}): {}\n\
         Active Mods: {}/{MAX_CONVOY_SERVER_MODS}\n\
         \n\
         Files included:\n\
         - server_packages.sii ({} bytes, sha256:{sii_sha})\n\
         - server_packages.dat ({} bytes, sha256:{dat_sha})\n\
         \n\
         Verification Scope:\n\
         - server_packages.sii: Verified SII structure, map_name, DLC declarations, <= {MAX_CONVOY_SERVER_MODS}-mod limit, exact modpack ID & load-order match, and non-preview origin.\n\
         - server_packages.dat: Verified presence, readability, minimum size (>= {MIN_SERVER_DAT_BYTES} B), non-SII header, and export timestamp pairing.\n\
         - NOTE: SCS's proprietary binary road/map payload inside server_packages.dat is packaged verbatim from your game export and is NOT deeply parsed; final runtime verification occurs when the SCS Dedicated Server boots.\n\
         \n\
         Deployment:\n\
         1. Stop your dedicated server.\n\
         2. Copy BOTH server_packages.sii and server_packages.dat into your dedicated server home directory (next to server_config.sii).\n\
         3. Start your dedicated server.\n",
        sanitize_single_line(&pack.name),
        pack.game.short_name(),
        validation.map_name.as_deref().unwrap_or("unknown"),
        validation.dlc_packages.len(),
        dlc_summary,
        validation.exported_mod_ids.len(),
        sii_bytes.len(),
        dat_bytes.len(),
    );

    let tmp_path = dest_zip.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let write_res = (|| -> Result<(), String> {
        let f = File::create(&tmp_path).map_err(|e| e.to_string())?;
        let mut zw = zip::ZipWriter::new(f);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("server_packages.sii", opts)
            .map_err(|e| e.to_string())?;
        zw.write_all(&sii_bytes).map_err(|e| e.to_string())?;
        zw.start_file("server_packages.dat", opts)
            .map_err(|e| e.to_string())?;
        zw.write_all(&dat_bytes).map_err(|e| e.to_string())?;
        zw.start_file("README-DEPLOY.txt", opts)
            .map_err(|e| e.to_string())?;
        zw.write_all(readme.as_bytes()).map_err(|e| e.to_string())?;
        let file = zw.finish().map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    fs::rename(&tmp_path, dest_zip).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        e.to_string()
    })?;

    Ok(validation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{GameId, ModpackItem};

    fn make_pack(ids: &[&str]) -> Modpack {
        Modpack {
            id: "srv1".into(),
            game: GameId::Ets2,
            name: "Convoy Pack".into(),
            description: String::new(),
            game_version: Some("1.58".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: ids
                .iter()
                .map(|id| ModpackItem {
                    package_id: (*id).into(),
                    display_name: (*id).into(),
                    enabled: true,
                    source: None,
                    workshop_id: None,
                    version: None,
                    note: None,
                })
                .collect(),
        }
    }

    fn sample_binary_dat() -> Vec<u8> {
        let mut dat = vec![0x01, 0x00, 0x00, 0x00, 0xDE, 0xAD, 0xBE, 0xEF];
        dat.extend_from_slice(&[0x42u8; 120]);
        dat
    }

    #[test]
    fn validates_and_packages_complete_game_generated_server_pair() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        fs::create_dir_all(&docs).unwrap();

        let pack = make_pack(&["top_fix", "base_map"]);
        let sii = "\
SiiNunit
{
server_packages_info : _nameless.1a2b {
 time_stamp: 1790000000
 map_name: \"/map/europe.mbd\"
 roads_data_file_name: \"server_packages.dat\"
 dlc_packages: 2
 dlc_packages[0]: \"dlc_east\"
 dlc_packages[1]: \"dlc_north\"
 mod_packages: 2
 mod_packages[0]: \"0123456789abcdef0123456789abcdef|base_map|Base Map\"
 mod_packages[1]: \"fedcba9876543210fedcba9876543210|top_fix|Top Fix\"
}
}
";
        let dat = sample_binary_dat();
        fs::write(docs.join("server_packages.sii"), sii).unwrap();
        fs::write(docs.join("server_packages.dat"), &dat).unwrap();

        let val = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(val.can_package(), "errors: {:?}", val.errors);
        assert_eq!(val.map_name.as_deref(), Some("/map/europe.mbd"));
        assert_eq!(val.dlc_packages, vec!["dlc_east", "dlc_north"]);
        assert_eq!(val.exported_mod_ids, vec!["top_fix", "base_map"]);

        let bundle_zip = tmp.path().join("bundle.zip");
        package_validated_server_bundle(&docs, &pack, &HashMap::new(), &bundle_zip).unwrap();
        let f = File::open(&bundle_zip).unwrap();
        let mut arc = zip::ZipArchive::new(f).unwrap();
        assert_eq!(arc.len(), 3);
        let mut s_buf = Vec::new();
        std::io::Read::read_to_end(&mut arc.by_name("server_packages.sii").unwrap(), &mut s_buf)
            .unwrap();
        assert_eq!(s_buf, sii.as_bytes());
        let mut d_buf = Vec::new();
        std::io::Read::read_to_end(&mut arc.by_name("server_packages.dat").unwrap(), &mut d_buf)
            .unwrap();
        assert_eq!(d_buf, dat);
    }

    #[test]
    fn rejects_missing_dat_haulpack_preview_mismatched_order_and_over_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        fs::create_dir_all(&docs).unwrap();
        let pack = make_pack(&["top_fix", "base_map"]);

        // 1. Missing .dat blocks packaging
        let sii = "\
SiiNunit
{
server_packages_info : _nameless.1 {
 map_name: \"/map/europe.mbd\"
 mod_packages: 2
 mod_packages[0]: \"base_map|Base Map\"
 mod_packages[1]: \"top_fix|Top Fix\"
}
}
";
        fs::write(docs.join("server_packages.sii"), sii).unwrap();
        let v1 = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(!v1.can_package());
        assert!(v1.errors.iter().any(|e| e.contains("server_packages.dat")));

        // 2. Reversed order in server_packages.sii vs pack blocks packaging
        fs::write(docs.join("server_packages.dat"), sample_binary_dat()).unwrap();
        let wrong_order_sii = "\
SiiNunit
{
server_packages_info : _nameless.1 {
 map_name: \"/map/europe.mbd\"
 mod_packages: 2
 mod_packages[0]: \"top_fix|Top Fix\"
 mod_packages[1]: \"base_map|Base Map\"
}
}
";
        fs::write(docs.join("server_packages.sii"), wrong_order_sii).unwrap();
        let v2 = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(!v2.can_package());
        assert!(v2.order_mismatch);

        // 3. HaulPack's own planning preview must NEVER validate as a genuine game export
        let (preview_sii, _) =
            crate::ets2::share_codec::export_convoy_server_packages(&pack, &HashMap::new());
        fs::write(docs.join("server_packages.sii"), preview_sii).unwrap();
        let v3 = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(!v3.can_package());
        assert!(v3.errors.iter().any(|e| e.contains("planning preview")));

        // 4. Over-100-mod pack blocks packaging even if files exist
        let over_ids: Vec<String> = (0..101).map(|i| format!("m{i}")).collect();
        let over_refs: Vec<&str> = over_ids.iter().map(String::as_str).collect();
        let over_pack = make_pack(&over_refs);
        let out_zip = tmp.path().join("blocked.zip");
        assert!(
            package_validated_server_bundle(&docs, &over_pack, &HashMap::new(), &out_zip).is_err()
        );
        assert!(!out_zip.exists());
    }

    #[test]
    fn rejects_structurally_invalid_sii_stale_dat_and_protected_destinations() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        fs::create_dir_all(&docs).unwrap();
        let pack = make_pack(&["top_fix", "base_map"]);
        fs::write(docs.join("server_packages.dat"), sample_binary_dat()).unwrap();

        // 1. Discontinuous / duplicate indices or count mismatch must fail
        for bad_sii in [
            // Count mismatch (declares 1, provides 2)
            "SiiNunit {\nserver_packages_info : _nameless.1 {\n map_name: \"/map/europe.mbd\"\n mod_packages: 1\n mod_packages[0]: \"base_map\"\n mod_packages[1]: \"top_fix\"\n}\n}\n",
            // Discontinuous index (0 and 2)
            "SiiNunit {\nserver_packages_info : _nameless.1 {\n map_name: \"/map/europe.mbd\"\n mod_packages: 2\n mod_packages[0]: \"base_map\"\n mod_packages[2]: \"top_fix\"\n}\n}\n",
            // Duplicate index (0 and 0)
            "SiiNunit {\nserver_packages_info : _nameless.1 {\n map_name: \"/map/europe.mbd\"\n mod_packages: 2\n mod_packages[0]: \"base_map\"\n mod_packages[0]: \"top_fix\"\n}\n}\n",
            // Wrong unit type prefix (not exact server_packages / server_packages_info)
            "SiiNunit {\nserver_packages_fake : _nameless.1 {\n map_name: \"/map/europe.mbd\"\n mod_packages: 2\n mod_packages[0]: \"base_map\"\n mod_packages[1]: \"top_fix\"\n}\n}\n",
            // Fields outside block
            "SiiNunit {\n map_name: \"/map/europe.mbd\"\nserver_packages_info : _nameless.1 {\n mod_packages: 2\n mod_packages[0]: \"base_map\"\n mod_packages[1]: \"top_fix\"\n}\n}\n",
            // Nested child block inside server_packages_info must be rejected
            "SiiNunit {\nserver_packages_info : _nameless.1 {\n unrelated : _nameless.2 {\n  map_name: \"/map/europe.mbd\"\n  mod_packages: 2\n  mod_packages[0]: \"base_map\"\n  mod_packages[1]: \"top_fix\"\n }\n}\n}\n",
            // Duplicate mod_packages count declaration must be rejected
            "SiiNunit {\nserver_packages_info : _nameless.1 {\n map_name: \"/map/europe.mbd\"\n mod_packages: 1\n mod_packages: 2\n mod_packages[0]: \"base_map\"\n mod_packages[1]: \"top_fix\"\n}\n}\n",
            // Indexed entries without declared count header must be rejected
            "SiiNunit {\nserver_packages_info : _nameless.1 {\n map_name: \"/map/europe.mbd\"\n mod_packages[0]: \"base_map\"\n mod_packages[1]: \"top_fix\"\n}\n}\n",
            // Empty map_name followed by duplicate map_name must be rejected
            "SiiNunit {\nserver_packages_info : _nameless.1 {\n map_name: \"\"\n map_name: \"/map/europe.mbd\"\n mod_packages: 2\n mod_packages[0]: \"base_map\"\n mod_packages[1]: \"top_fix\"\n}\n}\n",
            // Same-line nested block inside unit must be rejected
            "SiiNunit {\nserver_packages_info : _nameless.1 {\n nested : .x { map_name: \"/map/europe.mbd\" }\n mod_packages: 2\n mod_packages[0]: \"base_map\"\n mod_packages[1]: \"top_fix\"\n}\n}\n",
            // Trailing garbage on SiiNunit header must be rejected
            "SiiNunit garbage {\nserver_packages_info : _nameless.1 {\n map_name: \"/map/europe.mbd\"\n mod_packages: 2\n mod_packages[0]: \"base_map\"\n mod_packages[1]: \"top_fix\"\n}\n}\n",
        ] {
            assert!(
                parse_server_packages_sii(bad_sii.as_bytes()).is_err()
                    || validate_server_packages_dir_from_str(&docs, bad_sii, &pack),
                "Expected invalid SII to be rejected: {bad_sii}"
            );
        }

        // 2. Stale .dat (> 5 min timestamp skew) must fail validation
        let good_sii = "SiiNunit {\nserver_packages_info : _nameless.1 {\n map_name: \"/map/europe.mbd\"\n mod_packages: 2\n mod_packages[0]: \"base_map\"\n mod_packages[1]: \"top_fix\"\n}\n}\n";
        fs::write(docs.join("server_packages.sii"), good_sii).unwrap();
        let old_time = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let new_time = UNIX_EPOCH + std::time::Duration::from_secs(1_700_001_000);
        File::options()
            .write(true)
            .open(docs.join("server_packages.sii"))
            .unwrap()
            .set_modified(new_time)
            .unwrap();
        File::options()
            .write(true)
            .open(docs.join("server_packages.dat"))
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let skew_val = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(!skew_val.can_package());
        assert!(skew_val.errors.iter().any(|e| e.contains("differ by")));

        // 3. Preview save & bundle destination protection must reject server_packages.sii/.dat
        assert!(ensure_safe_preview_save_path(&docs.join("server_packages.sii")).is_err());
        assert!(ensure_safe_preview_save_path(&docs.join("server_packages.dat")).is_err());
        assert!(ensure_safe_preview_save_path(&docs.join("custom.sii")).is_err());
        assert!(ensure_safe_preview_save_path(&docs.join("preview.txt")).is_ok());

        File::options()
            .write(true)
            .open(docs.join("server_packages.dat"))
            .unwrap()
            .set_modified(new_time)
            .unwrap();
        assert!(package_validated_server_bundle(
            &docs,
            &pack,
            &HashMap::new(),
            &docs.join("server_packages.sii")
        )
        .is_err());
        assert!(package_validated_server_bundle(
            &docs,
            &pack,
            &HashMap::new(),
            &docs.join("server_packages.dat")
        )
        .is_err());
    }

    fn validate_server_packages_dir_from_str(dir: &Path, sii: &str, pack: &Modpack) -> bool {
        fs::write(dir.join("server_packages.sii"), sii).unwrap();
        !validate_server_packages_dir(dir, pack, &HashMap::new()).can_package()
    }

    #[test]
    fn parses_real_scs_essential_and_non_essential_dlcs_and_rejects_fake_dat_and_boundary_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ats_docs");
        fs::create_dir_all(&docs).unwrap();

        // 1. Real SCS ATS server_packages.sii with dlc_essential_list, dlc_non_essential_list,
        //    map_dimensions, roads_data_file_name, and Steam Workshop mod entry
        let real_ats_sii = "\
SiiNunit
{
server_packages_info : _nameless.237.6540.3d10 {
 time_stamp: 1735001234
 map_name: \"/map/usa.mbd\"
 map_dimensions: (120000, 80000)
 roads_data_file_name: \"server_packages.dat\"
 dlc_essential_list: 2
 dlc_essential_list[0]: \"dlc_ca\"
 dlc_essential_list[1]: \"dlc_nv\"
 dlc_non_essential_list: 2
 dlc_non_essential_list[0]: \"dlc_volvo_vnl\"
 dlc_non_essential_list[1]: \"dlc_kenworth_w900\"
 mod_list: 1
 mod_list[0]: \"0123456789abcdef0123456789abcdef|steam_workshop_id:2661499223|Belka\"
}
}
";
        let ws_pkg = workshop_id_to_package_id("2661499223").unwrap();
        let mut pack = make_pack(&[&ws_pkg]);
        pack.game = GameId::Ats;

        // 1a. 1-byte dummy .dat MUST be rejected
        fs::write(docs.join("server_packages.sii"), real_ats_sii).unwrap();
        fs::write(docs.join("server_packages.dat"), b"X").unwrap();
        let v_tiny = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(!v_tiny.can_package(), "1-byte .dat must be rejected");
        assert!(v_tiny
            .errors
            .iter()
            .any(|e| e.contains("implausibly small")));

        // 1b. SII text or 64-byte ASCII text copied over .dat MUST be rejected
        fs::write(docs.join("server_packages.dat"), real_ats_sii).unwrap();
        let v_txt = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(!v_txt.can_package(), "SII text .dat must be rejected");
        assert!(v_txt.errors.iter().any(|e| e.contains("plain SII/text")));

        fs::write(docs.join("server_packages.dat"), vec![b'A'; 128]).unwrap();
        let v_ascii = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(
            !v_ascii.can_package(),
            "Pure ASCII dummy .dat must be rejected"
        );
        assert!(v_ascii.errors.iter().any(|e| e.contains("printable ASCII")));

        let mut bom_ascii = vec![0xEF, 0xBB, 0xBF];
        bom_ascii.extend_from_slice(&[b'B'; 128]);
        fs::write(docs.join("server_packages.dat"), bom_ascii).unwrap();
        let v_bom_ascii = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(
            !v_bom_ascii.can_package(),
            "UTF-8 BOM + printable ASCII dummy .dat must be rejected"
        );
        assert!(v_bom_ascii
            .errors
            .iter()
            .any(|e| e.contains("printable ASCII")));

        // 1c. Plausible binary .dat passes for ATS pack & parses BOTH essential and non-essential DLC lists
        fs::write(docs.join("server_packages.dat"), sample_binary_dat()).unwrap();
        let v_ok = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(v_ok.can_package(), "errors: {:?}", v_ok.errors);
        assert_eq!(v_ok.essential_dlcs, vec!["dlc_ca", "dlc_nv"]);
        assert_eq!(
            v_ok.non_essential_dlcs,
            vec!["dlc_volvo_vnl", "dlc_kenworth_w900"]
        );
        assert_eq!(v_ok.dlc_packages.len(), 4);
        assert!(v_ok.dat_verification_note.contains("packaged verbatim"));

        // 1d. Cross-game mismatch: ETS2 pack MUST reject /map/usa.mbd, ATS pack MUST reject /map/europe.mbd
        let ets2_pack = make_pack(&[&ws_pkg]);
        let v_xgame_ets2 = validate_server_packages_dir(&docs, &ets2_pack, &HashMap::new());
        assert!(
            !v_xgame_ets2.can_package(),
            "ETS2 pack must reject ATS /map/usa.mbd"
        );
        assert!(v_xgame_ets2.errors.iter().any(|e| e.contains("Cross-game")));

        let ets2_sii = real_ats_sii.replace("/map/usa.mbd", "/map/europe.mbd");
        fs::write(docs.join("server_packages.sii"), &ets2_sii).unwrap();
        let v_xgame_ats = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(
            !v_xgame_ats.can_package(),
            "ATS pack must reject ETS2 /map/europe.mbd"
        );
        assert!(v_xgame_ats.errors.iter().any(|e| e.contains("Cross-game")));
        fs::write(docs.join("server_packages.sii"), real_ats_sii).unwrap();

        // 1d. Mismatched roads_data_file_name or invalid time_stamp MUST fail
        let bad_roads = real_ats_sii.replace("server_packages.dat", "other.dat");
        fs::write(docs.join("server_packages.sii"), &bad_roads).unwrap();
        assert!(!validate_server_packages_dir(&docs, &pack, &HashMap::new()).can_package());
        let bad_ts = real_ats_sii.replace("1735001234", "not_a_number");
        assert!(parse_server_packages_sii(bad_ts.as_bytes()).is_err());

        // 2. Exact boundary: 100 mods allowed, 101 mods blocked
        let ids_100: Vec<String> = (0..100).map(|i| format!("m{i:03}")).collect();
        let refs_100: Vec<&str> = ids_100.iter().map(String::as_str).collect();
        let pack_100 = make_pack(&refs_100);
        let mut sii_100 = String::from(
            "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1735001234\n map_name: \"/map/europe.mbd\"\n mod_packages: 100\n",
        );
        for (idx, id) in ids_100.iter().rev().enumerate() {
            sii_100.push_str(&format!(" mod_packages[{idx}]: \"{id}|{id}\"\n"));
        }
        sii_100.push_str("}\n}\n");
        fs::write(docs.join("server_packages.sii"), &sii_100).unwrap();
        let v_100 = validate_server_packages_dir(&docs, &pack_100, &HashMap::new());
        assert!(
            v_100.can_package(),
            "100-mod exact boundary must pass: {:?}",
            v_100.errors
        );

        let ids_101: Vec<String> = (0..101).map(|i| format!("m{i:03}")).collect();
        let refs_101: Vec<&str> = ids_101.iter().map(String::as_str).collect();
        let pack_101 = make_pack(&refs_101);
        assert!(!validate_server_packages_dir(&docs, &pack_101, &HashMap::new()).can_package());
    }

    #[test]
    fn parses_real_ets2_server_mod_detail_units_and_home_roads_path() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        fs::create_dir_all(&docs).unwrap();

        let ws_id = "2950904973";
        let ws_pkg = workshop_id_to_package_id(ws_id).unwrap();
        let real_export_sii = format!(
            "SiiNunit\n{{\nserver_packages_info : _nameless.177.b0a1.27d8 {{\n version: 1\n dlc_essential_list: 0\n dlc_non_essential_list: 0\n mod_list: 3\n mod_list[0]: _nameless.177.b7e3.e058\n mod_list[1]: _nameless.177.b7e3.d158\n mod_list[2]: _nameless.177.b7e3.f220\n map_name: \"/map/europe.mbd\"\n map_dimensions: (-41984000, -16384000, 17408000, 32768000)\n roads_data_file_name: \"/home/server_packages.dat\"\n time_stamp: 1798202894\n time_compression: 15.560001\n}}\n\nserver_mod_detail : _nameless.177.b7e3.e058 {{\n package_name: wf_ets2_test\n mod_name: \"WorldForge: wf_ets2_test\"\n checksum: 14724326271861534598\n mod_id: 1540802886311102121\n workshop_mod: false\n optional_mod: false\n full_name: true\n}}\n\nserver_mod_detail : _nameless.177.b7e3.d158 {{\n package_name: zurich\n mod_name: \"WorldForge: zurich\"\n checksum: 5297983338499546955\n mod_id: 4885862578819382502\n workshop_mod: false\n optional_mod: false\n full_name: true\n}}\n\nserver_mod_detail : _nameless.177.b7e3.f220 {{\n package_name: \"workshop_display\"\n mod_name: \"Waze Navigation\"\n checksum: 9999\n mod_id: {ws_id}\n workshop_mod: true\n optional_mod: false\n full_name: true\n}}\n}}\n"
        );
        fs::write(docs.join("server_packages.sii"), &real_export_sii).unwrap();
        fs::write(docs.join("server_packages.dat"), sample_binary_dat()).unwrap();

        // UI priority order (index 0 = highest priority, reversed from mod_list[0..2])
        let pack = make_pack(&[&ws_pkg, "zurich", "wf_ets2_test"]);
        let val = validate_server_packages_dir(&docs, &pack, &HashMap::new());
        assert!(
            val.can_package(),
            "Real ETS2 server_mod_detail + /home/server_packages.dat export must validate cleanly, got errors: {:?}",
            val.errors
        );
        assert_eq!(
            val.exported_mod_ids,
            vec![
                ws_pkg.clone(),
                "zurich".to_string(),
                "wf_ets2_test".to_string()
            ]
        );
        assert!(!val.order_mismatch);

        // Matching explicit workshop_<digits> package_name is also accepted cleanly
        let matching_explicit_ws_sii =
            real_export_sii.replace("\"workshop_display\"", &format!("\"workshop_{ws_id}\""));
        let parsed_explicit = parse_server_packages_sii(matching_explicit_ws_sii.as_bytes())
            .expect("matching explicit workshop_<digits> should parse cleanly");
        assert_eq!(
            parsed_explicit.mod_package_ids,
            vec![ws_pkg, "zurich".to_string(), "wf_ets2_test".to_string()]
        );
    }

    #[test]
    fn rejects_dangling_duplicate_and_oversized_server_mod_details() {
        let dangling_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.2\n}\nserver_mod_detail : _nameless.999 {\n package_name: zurich\n workshop_mod: false\n}\n}\n";
        let err = parse_server_packages_sii(dangling_sii.as_bytes()).unwrap_err();
        assert!(
            err.contains("Dangling server_mod_detail"),
            "Expected dangling reference error, got: {err}"
        );

        let dup_ref_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 2\n mod_list[0]: _nameless.2\n mod_list[1]: _nameless.2\n}\nserver_mod_detail : _nameless.2 {\n package_name: zurich\n workshop_mod: false\n}\n}\n";
        assert!(parse_server_packages_sii(dup_ref_sii.as_bytes())
            .unwrap_err()
            .contains("Duplicate server_mod_detail reference"));

        let huge_pkg = "a".repeat(MAX_SERVER_PACKAGE_NAME_LEN + 10);
        let huge_sii = format!(
            "SiiNunit\n{{\nserver_packages_info : _nameless.1 {{\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.2\n}}\nserver_mod_detail : _nameless.2 {{\n package_name: \"{huge_pkg}\"\n workshop_mod: false\n}}\n}}\n"
        );
        assert!(parse_server_packages_sii(huge_sii.as_bytes()).is_err());
    }

    #[test]
    fn rejects_malformed_and_contradictory_workshop_server_mod_details() {
        let conflict_hex_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.2\n}\nserver_mod_detail : _nameless.2 {\n package_name: \"mod_workshop_package.0000000000000001\"\n mod_id: 2\n workshop_mod: true\n}\n}\n";
        assert!(parse_server_packages_sii(conflict_hex_sii.as_bytes())
            .unwrap_err()
            .contains("Contradictory Workshop identity"));

        let conflict_ws_num_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.2\n}\nserver_mod_detail : _nameless.2 {\n package_name: \"workshop_999\"\n mod_id: 2\n workshop_mod: true\n}\n}\n";
        assert!(parse_server_packages_sii(conflict_ws_num_sii.as_bytes())
            .unwrap_err()
            .contains("Contradictory Workshop identity"));

        let conflict_ws_zero_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.2\n}\nserver_mod_detail : _nameless.2 {\n package_name: \"workshop_0\"\n mod_id: 2\n workshop_mod: true\n}\n}\n";
        assert!(parse_server_packages_sii(conflict_ws_zero_sii.as_bytes())
            .unwrap_err()
            .contains("Contradictory Workshop identity"));

        let conflict_steam_ws_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.2\n}\nserver_mod_detail : _nameless.2 {\n package_name: \"steam_workshop_id:999\"\n mod_id: 2\n workshop_mod: true\n}\n}\n";
        assert!(parse_server_packages_sii(conflict_steam_ws_sii.as_bytes())
            .unwrap_err()
            .contains("Contradictory Workshop identity"));

        let bad_ws_id_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.2\n}\nserver_mod_detail : _nameless.2 {\n package_name: \"local_mod\"\n mod_id: garbage\n workshop_mod: true\n}\n}\n";
        assert!(parse_server_packages_sii(bad_ws_id_sii.as_bytes()).is_err());

        let bad_bool_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.2\n}\nserver_mod_detail : _nameless.2 {\n package_name: \"local_mod\"\n workshop_mod: maybe\n}\n}\n";
        assert!(parse_server_packages_sii(bad_bool_sii.as_bytes()).is_err());
    }

    #[test]
    fn rejects_duplicate_unit_ids_and_trailing_header_tokens() {
        let shared_uid_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.1\n}\nserver_mod_detail : _nameless.1 {\n package_name: zurich\n workshop_mod: false\n}\n}\n";
        assert!(parse_server_packages_sii(shared_uid_sii.as_bytes())
            .unwrap_err()
            .contains("Duplicate SiiNunit identifier"));

        let trailing_tok_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_list: 1\n mod_list[0]: _nameless.2\n}\nserver_mod_detail : _nameless.2 { extra_garbage\n package_name: zurich\n}\n}\n";
        assert!(parse_server_packages_sii(trailing_tok_sii.as_bytes()).is_err());
    }

    #[test]
    fn preserves_quoted_flat_mod_packages_as_literals() {
        let quoted_flat_sii = "SiiNunit\n{\nserver_packages_info : _nameless.1 {\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n mod_packages: 2\n mod_packages[0]: \"_nameless.custom\"\n mod_packages[1]: \"foo\"\n}\nserver_mod_detail : foo {\n package_name: hijacked_mod\n workshop_mod: false\n}\n}\n";
        let parsed_flat = parse_server_packages_sii(quoted_flat_sii.as_bytes()).unwrap();
        assert_eq!(
            parsed_flat.mod_package_ids,
            vec!["foo".to_string(), "_nameless.custom".to_string()]
        );
    }

    #[test]
    fn handles_multibyte_utf8_in_mod_and_dlc_token_normalizers() {
        // 20 ASCII chars + 2-byte 'é' straddles byte offset 21 ("mod_workshop_package.".len())
        let boundary_mod = "12345678901234567890\u{00E9}";
        assert_eq!(normalize_mod_package_token(boundary_mod), boundary_mod);
        // 3 ASCII chars + 2-byte 'é' straddles byte offset 4 ("dlc_".len())
        let boundary_dlc = "abc\u{00E9}";
        assert_eq!(normalize_dlc_token(boundary_dlc), boundary_dlc);
        // End-to-end SII parse with both multibyte tokens must never panic
        let utf8_sii = format!(
            "SiiNunit\n{{\nserver_packages_info : _nameless.1 {{\n time_stamp: 1798202894\n map_name: \"/map/europe.mbd\"\n dlc_essential_list: 1\n dlc_essential_list[0]: \"{boundary_dlc}\"\n mod_packages: 1\n mod_packages[0]: \"{boundary_mod}.scs\"\n}}\n}}\n"
        );
        let parsed = parse_server_packages_sii(utf8_sii.as_bytes()).unwrap();
        assert_eq!(parsed.essential_dlcs, vec![boundary_dlc.to_string()]);
        assert_eq!(parsed.mod_package_ids, vec![boundary_mod.to_string()]);
    }
}
